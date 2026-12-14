#!/usr/local/bin/python3
"""
Optional MCP (Model Context Protocol) server for the os-unifi-frontend plugin.

Lets MCP clients such as Claude Code, Claude Desktop or Cursor drive the same
UniFi resource registry the OPNsense GUI uses: listing devices, reading
clients, editing WLANs, firewall rules and so on. The daemon reuses
``unifi_api.py`` in-process, so it authenticates against the controller with
whatever the plugin settings hold (API key, falling back to a local account).

Two transports are served:

  * Streamable HTTP at ``/mcp`` (current MCP transports, 2025-03-26 onwards):
    one endpoint, POST JSON-RPC, sessions via the ``Mcp-Session-Id`` header.
  * The deprecated 2024-11-05 HTTP+SSE transport: ``GET /sse`` hands out a
    ``/message?sessionId=...`` POST endpoint in an ``endpoint`` event, and
    responses come back over the SSE stream.

Every MCP request must present ``Authorization: Bearer <token>``; requests
without a valid token are refused before the body is parsed. The listener
defaults to ``127.0.0.1`` and the whole daemon defaults to off, so enabling it
is always an explicit act in the plugin settings. ``read_only`` refuses every
mutating tool.

Commands: ``serve`` (foreground), ``start``/``stop``/``status`` (pidfile).
"""

import argparse
import errno
import hmac
import ipaddress
import json
import os
import queue
import re
import secrets
import signal
import socket
import sys
import threading
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

try:
    import unifi_api
except ImportError:  # pragma: no cover - both scripts install together
    unifi_api = None

DEFAULT_CONFIG = '/usr/local/etc/unifi-frontend/mcp.json'
DEFAULT_PIDFILE = '/var/run/unifi_frontend_mcp.pid'
DEFAULT_LOG = '/var/log/unifi_frontend_mcp.log'
MAX_BODY = 1024 * 1024
HEALTH_PATH = '/__unifi_frontend_mcp/health'
STREAMABLE_PATH = '/mcp'
SSE_PATH = '/sse'
MESSAGE_PATH = '/message'

# Protocol revisions this server can speak. `initialize` answers with the
# client's version when it is one of these, otherwise with the newest.
PROTOCOL_VERSIONS = ('2024-11-05', '2025-03-26', '2025-06-18', '2025-11-25')
LATEST_PROTOCOL = '2025-11-25'
SERVER_NAME = 'opnsense-unifi'
SERVER_VERSION = '1.0'
SESSION_TTL = 3600
SESSION_SWEEP = 60
SSE_PING = 15
SITE_RE = re.compile(r'^[A-Za-z0-9_-]{1,64}$')

# Pops a legacy SSE session out of its queue so the handler can return.
SSE_CLOSE = object()

SERVER_INSTRUCTIONS = (
    'Tools drive the UniFi controller behind an OPNsense firewall through the '
    'os-unifi-frontend plugin. Call unifi_registry first: it lists every resource type '
    'with its columns and editable fields, which is what the other tools '
    'expect in `resource`. Read-only resources reject add/set/delete. '
    'unifi_list pages results; use unifi_get with the `_id` from a row.'
)


class McpError(RuntimeError):
    """Configuration or lifecycle problem, reported as one JSON line."""


class RpcError(Exception):
    """JSON-RPC protocol error with a code for the error response."""

    def __init__(self, code, message):
        Exception.__init__(self, message)
        self.code = code
        self.message = message


class ToolRefused(Exception):
    """The tool exists but the call is refused (read-only mode and friends)."""


# ---------------------------------------------------------------------------
# Helpers shared with the proxy's approach
# ---------------------------------------------------------------------------

def client_allowed(peer, allow_cidrs):
    if not allow_cidrs:
        return True
    try:
        address = ipaddress.ip_address(peer)
    except ValueError:
        return False
    if isinstance(address, ipaddress.IPv6Address) and address.ipv4_mapped:
        # A dual-stack listener hands IPv4 peers over as ::ffff:a.b.c.d;
        # compare them against IPv4 CIDRs in their native form.
        address = address.ipv4_mapped
    for entry in allow_cidrs:
        try:
            if address in ipaddress.ip_network(entry, strict=False):
                return True
        except ValueError:
            continue
    return False


def token_matches(provided, expected):
    if not provided or not expected:
        return False
    return hmac.compare_digest(provided.encode('utf-8'), expected.encode('utf-8'))


def origin_ok(origin_header, host_header):
    """Browsers send Origin; desktop MCP clients do not. Reject mismatches."""
    if not origin_header:
        return True
    if not host_header:
        return False
    try:
        parsed = urllib.parse.urlsplit(origin_header)
    except ValueError:
        return False
    return (parsed.netloc or '') == host_header


def rpc_error(code, message, msg_id=None):
    return {'jsonrpc': '2.0', 'id': msg_id,
            'error': {'code': code, 'message': message}}


# ---------------------------------------------------------------------------
# Tools
#
# The generic tools mirror the CLI commands one to one; the registry carries
# every column and field an agent needs to build payloads. Tool handlers get
# the server, not a client, and create a short-lived UnifiClient per call so
# threads never share connection state.
# ---------------------------------------------------------------------------

def _schema(properties, required=()):
    return {
        'type': 'object',
        'properties': properties,
        'required': list(required),
    }


RESOURCE_ARG = {'type': 'string', 'description': 'Resource name from unifi_registry'}
SITE_ARG = {'type': 'string', 'description': 'Optional site short name; defaults to the plugin setting'}
IDENTIFIER_ARG = {'type': 'string', 'description': 'Object `_id` or name, as returned by unifi_list/unifi_get'}
PAYLOAD_ARG = {'type': 'object', 'description': 'Fields to write; check unifi_registry for the editable field names'}


def _registry_with_mode():
    registry = unifi_api.registry()
    for name, entry in registry.items():
        entry['api_key_ready'] = bool(entry.get('api_key_path'))
    return registry


READ_ONLY_TOOLS = {'unifi_registry', 'unifi_describe', 'unifi_health',
                   'unifi_list', 'unifi_get'}
DESTRUCTIVE_TOOLS = {'unifi_delete'}


def _check_read_only(table, name=None, resource=None):
    if table.read_only:
        raise ToolRefused('the MCP server runs in read-only mode; clear '
                          'read_only in the plugin settings to allow writes')
    if resource is not None and resource.get('readonly'):
        raise ToolRefused('resource %s is read-only' % name)


def _resource(table, name):
    return table.client_resource(name)


class ToolTable(object):
    """Tool descriptors plus the dispatcher behind tools/call."""

    def __init__(self, read_only, controller_config=None):
        self.read_only = bool(read_only)
        self.controller_config = controller_config
        self.tools = self._build()

    # -- client helpers -----------------------------------------------------

    def client_resource(self, name):
        resource = unifi_api.RESOURCES.get(name)
        if resource is None:
            raise RpcError(-32602, 'unknown resource %r (known: %s)'
                           % (name, ', '.join(sorted(unifi_api.RESOURCES))))
        return resource

    def new_client(self, arguments):
        site = arguments.get('site')
        if site is not None and not SITE_RE.match(str(site)):
            raise RpcError(-32602, 'site must match ^[A-Za-z0-9_-]{1,64}$')
        try:
            config = unifi_api.read_json_file(self.controller_config)
        except unifi_api.UnifiError as exc:
            raise ToolRefused(str(exc))
        if site:
            config['site'] = str(site)
        try:
            timeout = int(config.get('timeout') or 20)
        except (TypeError, ValueError):
            timeout = 20
        return unifi_api.UnifiClient(config, timeout=timeout)

    # -- schemas and handlers -----------------------------------------------

    def _build(self):
        device_actions = list(getattr(unifi_api, 'DEVICE_COMMANDS', ()))
        client_actions = list(getattr(unifi_api, 'CLIENT_COMMANDS', ()))
        tools = [
            {
                'name': 'unifi_registry',
                'description': 'List the UniFi resource types this plugin '
                               'exposes, with display columns and editable '
                               'fields. api_key_ready marks the resources '
                               'readable with an API key alone.',
                'inputSchema': _schema({}),
                'handler': lambda table, args: _registry_with_mode(),
            },
            {
                'name': 'unifi_describe',
                'description': 'Show the controller connection: URL, auth mode, sites.',
                'inputSchema': _schema({}),
                'handler': lambda table, args: table.new_client(args).describe(),
            },
            {
                'name': 'unifi_health',
                'description': 'Read UniFi site health (WAN, WLAN, LAN subsystems).',
                'inputSchema': _schema({}),
                'handler': lambda table, args: table.new_client(args).health(),
            },
            {
                'name': 'unifi_list',
                'description': 'List objects of one resource type. Returns the rows '
                               'the OPNsense GUI shows, capped by `limit`.',
                'inputSchema': _schema({
                    'resource': dict(RESOURCE_ARG),
                    'site': dict(SITE_ARG),
                    'limit': {'type': 'integer', 'minimum': 1, 'maximum': 1000,
                              'description': 'Maximum rows to return (default 100)'},
                }, required=['resource']),
                'handler': self._list,
            },
            {
                'name': 'unifi_get',
                'description': 'Fetch one object by `_id` or name.',
                'inputSchema': _schema({
                    'resource': dict(RESOURCE_ARG),
                    'identifier': dict(IDENTIFIER_ARG),
                    'site': dict(SITE_ARG),
                }, required=['resource', 'identifier']),
                'handler': self._get,
            },
            {
                'name': 'unifi_add',
                'description': 'Create an object, for example a WLAN or firewall rule.',
                'inputSchema': _schema({
                    'resource': dict(RESOURCE_ARG),
                    'payload': dict(PAYLOAD_ARG),
                    'site': dict(SITE_ARG),
                }, required=['resource', 'payload']),
                'handler': self._add,
            },
            {
                'name': 'unifi_set',
                'description': 'Update fields on an existing object.',
                'inputSchema': _schema({
                    'resource': dict(RESOURCE_ARG),
                    'identifier': dict(IDENTIFIER_ARG),
                    'payload': dict(PAYLOAD_ARG),
                    'site': dict(SITE_ARG),
                }, required=['resource', 'identifier', 'payload']),
                'handler': self._set,
            },
            {
                'name': 'unifi_delete',
                'description': 'Delete an object by `_id` or name.',
                'inputSchema': _schema({
                    'resource': dict(RESOURCE_ARG),
                    'identifier': dict(IDENTIFIER_ARG),
                    'site': dict(SITE_ARG),
                }, required=['resource', 'identifier']),
                'handler': self._delete,
            },
            {
                'name': 'unifi_device_command',
                'description': 'Run a device action: restart, locate, upgrade, adopt, '
                               'force-adopt, speedtest, speak or forget.',
                'inputSchema': _schema({
                    'identifier': {'type': 'string', 'description': 'Device MAC address'},
                    'action': {'type': 'string', 'enum': device_actions},
                    'site': dict(SITE_ARG),
                }, required=['identifier', 'action']),
                'handler': self._device_command,
            },
            {
                'name': 'unifi_client_command',
                'description': 'Run a client action: block-sta, unblock-sta, '
                               'kick-sta, forget-sta or authorize-guest.',
                'inputSchema': _schema({
                    'identifier': {'type': 'string', 'description': 'Client MAC address'},
                    'action': {'type': 'string', 'enum': client_actions},
                    'minutes': {'type': 'integer',
                                'description': 'Guest minutes for authorize-guest (default 480)'},
                    'site': dict(SITE_ARG),
                }, required=['identifier', 'action']),
                'handler': self._client_command,
            },
            {
                'name': 'unifi_raw',
                'description': 'Call any controller API path, for example '
                               '`s/default/stat/event`. Paths are API-root relative; '
                               'authentication endpoints are blocked.',
                'inputSchema': _schema({
                    'method': {'type': 'string', 'enum': ['GET', 'POST', 'PUT', 'DELETE'],
                               'description': 'HTTP method, default GET'},
                    'path': {'type': 'string'},
                    'payload': {'type': 'object'},
                }, required=['path']),
                'handler': self._raw,
            },
        ]
        self.by_name = dict((tool['name'], tool) for tool in tools)
        return tools

    # -- individual handlers -------------------------------------------------

    def _list(self, table, args):
        resource = _resource(table, args['resource'])
        client = table.new_client(args)
        rows = client.resource_list(args['resource'])
        limit = args.get('limit') or 100
        limit = max(1, min(int(limit), 1000))
        total = len(rows)
        return {
            'resource': args['resource'],
            'count': min(total, limit),
            'total': total,
            'truncated': total > limit,
            'items': rows[:limit],
        }

    def _get(self, table, args):
        client = table.new_client(args)
        return client.resource_get(args['resource'], str(args['identifier']))

    def _add(self, table, args):
        name = args['resource']
        resource = _resource(table, name)
        _check_read_only(table, name, resource)
        client = table.new_client(args)
        return client.resource_add(name, args['payload'])

    def _set(self, table, args):
        name = args['resource']
        resource = _resource(table, name)
        _check_read_only(table, name, resource)
        client = table.new_client(args)
        return client.resource_set(name, str(args['identifier']),
                                   args['payload'])

    def _delete(self, table, args):
        name = args['resource']
        resource = _resource(table, name)
        _check_read_only(table, name, resource)
        client = table.new_client(args)
        return client.resource_delete(name, str(args['identifier']))

    def _device_command(self, table, args):
        _check_read_only(table)
        client = table.new_client(args)
        return client.device_command(str(args['identifier']), str(args['action']))

    def _client_command(self, table, args):
        _check_read_only(table)
        client = table.new_client(args)
        minutes = args.get('minutes')
        return client.client_command(str(args['identifier']),
                                     str(args['action']),
                                     int(minutes) if minutes is not None else None)

    def _raw(self, table, args):
        method = str(args.get('method') or 'GET').upper()
        if method != 'GET':
            _check_read_only(table)
        client = table.new_client(args)
        return client.raw(method, str(args['path']), args.get('payload') or None)

    # -- tools/call surface --------------------------------------------------

    def descriptors(self):
        out = []
        for tool in self.tools:
            descriptor = {'name': tool['name'],
                          'description': tool['description'],
                          'inputSchema': tool['inputSchema']}
            annotations = {}
            if tool['name'] in READ_ONLY_TOOLS:
                annotations['readOnlyHint'] = True
            if tool['name'] in DESTRUCTIVE_TOOLS:
                annotations['destructiveHint'] = True
            if annotations:
                descriptor['annotations'] = annotations
            out.append(descriptor)
        return out

    def _validate(self, arguments, schema):
        required = schema.get('required') or []
        for key in required:
            if key not in arguments:
                raise RpcError(-32602, 'missing required argument %r' % key)
        kinds = {'string': str, 'integer': int, 'object': dict, 'boolean': bool}
        for key, spec in (schema.get('properties') or {}).items():
            if key not in arguments or arguments[key] is None:
                continue
            expected = kinds.get(spec.get('type'))
            if expected is not None and not isinstance(arguments[key], expected):
                raise RpcError(-32602, 'argument %r must be a %s'
                               % (key, spec['type']))
            enum = spec.get('enum')
            if enum is not None and arguments[key] not in enum:
                raise RpcError(-32602, 'argument %r must be one of: %s'
                               % (key, ', '.join(str(v) for v in enum)))

    def call(self, arguments, name):
        tool = self.by_name.get(name)
        if tool is None:
            raise RpcError(-32602, 'unknown tool %r' % name)
        if not isinstance(arguments, dict):
            arguments = {}
        self._validate(arguments, tool['inputSchema'])
        try:
            result = tool['handler'](self, arguments)
        except ToolRefused as exc:
            return {'content': [{'type': 'text', 'text': str(exc)}],
                    'isError': True}
        except unifi_api.UnifiError as exc:
            return {'content': [{'type': 'text', 'text': str(exc)}],
                    'isError': True}
        def sanitize(value):
            if isinstance(value, float) and (value != value or value in (float('inf'), float('-inf'))):
                return None
            if isinstance(value, dict):
                return {key: sanitize(item) for key, item in value.items()}
            if isinstance(value, list):
                return [sanitize(item) for item in value]
            return value

        result = sanitize(result)
        text = json.dumps(result)
        return {'content': [{'type': 'text', 'text': text}],
                'structuredContent': result}


# ---------------------------------------------------------------------------
# Sessions and JSON-RPC dispatch
# ---------------------------------------------------------------------------

class McpSession(object):
    __slots__ = ('id', 'legacy', 'protocol', 'queue', 'created', 'last_seen')

    def __init__(self, legacy=False):
        self.id = secrets.token_urlsafe(24)
        self.legacy = legacy
        self.protocol = LATEST_PROTOCOL
        self.queue = queue.Queue()
        self.created = time.time()
        self.last_seen = self.created

    def touch(self):
        self.last_seen = time.time()


class McpServer(object):
    """Shared state: sessions, tool table, and the JSON-RPC dispatcher."""

    def __init__(self, config):
        if unifi_api is None:
            raise McpError('unifi_api.py is missing next to unifi_frontend_mcp.py')
        self.listen = config.get('listen') or '127.0.0.1'
        # An explicit 0 binds an ephemeral port (used by the tests); only a
        # missing key falls back to the default.
        raw_port = config.get('port')
        if raw_port in (None, ''):
            self.port = 8201
        else:
            try:
                self.port = int(raw_port)
            except (TypeError, ValueError):
                raise McpError('port must be a number, got %r' % (raw_port,))
        self.token = (config.get('token') or '').strip()
        self.read_only = bool(config.get('read_only', False))
        self.allow_cidrs = config.get('allow_cidrs') or []
        self.controller_config = (config.get('controller_config')
                                  or '/usr/local/etc/unifi-frontend/config.json')
        self.tools = ToolTable(self.read_only)
        self.tools.controller_config = self.controller_config
        self.sessions = {}
        self.lock = threading.Lock()
        self.stopping = False
        self.sweeper = None

    # -- session store -------------------------------------------------------

    def session_create(self, legacy=False):
        session = McpSession(legacy=legacy)
        with self.lock:
            self.sessions[session.id] = session
        return session

    def session_get(self, session_id):
        with self.lock:
            session = self.sessions.get(session_id)
        if session is not None:
            session.touch()
        return session

    def session_drop(self, session_id):
        with self.lock:
            session = self.sessions.pop(session_id, None)
        if session is not None:
            session.queue.put(SSE_CLOSE)
        return session is not None

    def start_sweeper(self):
        def sweep():
            while not self.stopping:
                time.sleep(SESSION_SWEEP)
                if self.stopping:
                    return
                cutoff = time.time() - SESSION_TTL
                with self.lock:
                    stale = [sid for sid, session in self.sessions.items()
                             if session.last_seen < cutoff]
                for sid in stale:
                    self.session_drop(sid)

        self.sweeper = threading.Thread(target=sweep, name='mcp-sweeper')
        self.sweeper.daemon = True
        self.sweeper.start()

    def stop(self):
        self.stopping = True
        with self.lock:
            sessions = list(self.sessions.values())
            self.sessions.clear()
        for session in sessions:
            session.queue.put(SSE_CLOSE)

    # -- JSON-RPC ------------------------------------------------------------

    def handle_message(self, session, message):
        """Process one JSON-RPC message; returns a response dict or None."""
        if not isinstance(message, dict):
            return rpc_error(-32600, 'request must be a JSON-RPC object')
        method = message.get('method')
        if not isinstance(method, str):
            return rpc_error(-32600, 'missing JSON-RPC method')
        msg_id = message.get('id')
        session.touch()
        # Spec: a message without a valid id is a notification and must
        # never be answered, whatever its method claims to be.
        if msg_id is None or isinstance(msg_id, bool) \
                or not isinstance(msg_id, (str, int, float)):
            return None
        if method in ('notifications/initialized', 'initialized'):
            return None
        if method.startswith('notifications/'):
            return None
        params = message.get('params')
        if params is None:
            params = {}
        if not isinstance(params, dict):
            return rpc_error(-32602, 'params must be an object', msg_id)
        try:
            if method == 'ping':
                return self._result({}, msg_id)
            if method == 'initialize':
                return self._initialize(params, session, msg_id)
            if method == 'tools/list':
                return self._result({'tools': self.tools.descriptors()}, msg_id)
            if method == 'tools/call':
                result = self.tools.call(params.get('arguments'),
                                         params.get('name'))
                return self._result(result, msg_id)
            raise RpcError(-32601, 'method not found: %s' % method)
        except RpcError as exc:
            return rpc_error(exc.code, exc.message, msg_id)
        except unifi_api.UnifiError as exc:
            return rpc_error(-32603, 'controller error: %s' % exc, msg_id)
        except Exception as exc:  # internal errors still need a response
            return rpc_error(-32603, 'internal error: %s' % exc, msg_id)
    def handle_payload(self, session, payload):
        """Dispatch one POST body; returns a dict, a list of dicts, or None."""
        if isinstance(payload, list):
            responses = []
            for message in payload:
                response = self.handle_message(session, message)
                if response is not None:
                    responses.append(response)
            return responses or None
        return self.handle_message(session, payload)

    def _initialize(self, params, session, msg_id):
        version = params.get('protocolVersion')
        if version in PROTOCOL_VERSIONS:
            session.protocol = version
        else:
            session.protocol = LATEST_PROTOCOL
        return self._result({
            'protocolVersion': session.protocol,
            'capabilities': {'tools': {'listChanged': False}},
            'serverInfo': {'name': SERVER_NAME, 'version': SERVER_VERSION},
            'instructions': SERVER_INSTRUCTIONS,
        }, msg_id)

    @staticmethod
    def _result(result, msg_id):
        return {'jsonrpc': '2.0', 'id': msg_id, 'result': result}


# ---------------------------------------------------------------------------
# HTTP server
# ---------------------------------------------------------------------------

class McpHTTPServer(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True

    def __init__(self, address, handler, app):
        if ':' in address[0]:
            self.address_family = socket.AF_INET6
        self.app = app
        ThreadingHTTPServer.__init__(self, address, handler)

    def server_bind(self):
        if self.address_family == socket.AF_INET6:
            # Accept IPv4-mapped connections too, matching ``::`` listeners
            # elsewhere in OPNsense.
            try:
                self.socket.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 0)
            except OSError:
                pass
        ThreadingHTTPServer.server_bind(self)

    def handle_error(self, request, client_address):
        exc = sys.exc_info()[1]
        if isinstance(exc, (BrokenPipeError, ConnectionResetError, TimeoutError)):
            return
        sys.stderr.write('unifi_frontend_mcp: request from %s failed: %r\n'
                         % (client_address, exc))


class McpHandler(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'
    server_version = 'unifi-frontend-mcp'

    # -- plumbing ------------------------------------------------------

    def log_message(self, fmt, *args):
        # The legacy SSE transport carries the session id in the query
        # string; keep it out of the log.
        line = (fmt % args).split('?', 1)[0]
        sys.stderr.write('unifi_frontend_mcp: %s %s\n'
                         % (self.address_string(), line))

    @property
    def app(self):
        return self.server.app

    def _path(self):
        return urllib.parse.urlsplit(self.path).path

    def _query(self):
        return urllib.parse.parse_qs(urllib.parse.urlsplit(self.path).query)

    def _send_json(self, status, payload=None, extra_headers=()):
        body = b'' if payload is None else json.dumps(payload).encode('utf-8')
        self.send_response(status)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(body)))
        self.send_header('Cache-Control', 'no-store')
        self.send_header('X-Content-Type-Options', 'nosniff')
        for name, value in extra_headers:
            self.send_header(name, value)
        self.end_headers()
        if body:
            self.wfile.write(body)

    def _send_empty(self, status, extra_headers=()):
        self._send_json(status, None, extra_headers)

    def _read_body(self):
        if self.headers.get('Transfer-Encoding', '').lower() == 'chunked':
            self.close_connection = True
            return None, rpc_error(-32600, 'chunked bodies are not accepted')
        length = self.headers.get('Content-Length')
        if length is None:
            self.close_connection = True
            return None, rpc_error(-32600, 'missing Content-Length')
        try:
            remaining = int(length)
        except ValueError:
            self.close_connection = True
            return None, rpc_error(-32600, 'bad Content-Length')
        if remaining <= 0:
            return b'', None
        if remaining > MAX_BODY:
            # The body stays unread on the socket; closing the connection is
            # the only way to keep the next request from parsing garbage.
            self.close_connection = True
            return None, rpc_error(-32600, 'request body too large')
        return self.rfile.read(remaining), None

    def _parse_json(self, raw):
        try:
            return json.loads(raw.decode('utf-8')), None
        except (ValueError, UnicodeDecodeError) as exc:
            return None, rpc_error(-32700, 'parse error: %s' % exc)

    # -- guards --------------------------------------------------------

    def _guard(self):
        """Check CIDRs, Origin and the bearer token; sends the error itself."""
        peer = self.client_address[0] if self.client_address else ''
        if not client_allowed(peer, self.app.allow_cidrs):
            self._send_json(403, {'error': 'source address not allowed'})
            return False
        if not origin_ok(self.headers.get('Origin'), self.headers.get('Host')):
            self._send_json(403, {'error': 'Origin does not match Host'})
            return False
        if not self.app.token:
            self._send_json(503, {'error': 'no bearer token is configured; '
                                           'set it in the plugin settings'})
            return False
        auth = self.headers.get('Authorization') or ''
        scheme, _, value = auth.partition(' ')
        if scheme.lower() != 'bearer' or not token_matches(value.strip(),
                                                           self.app.token):
            self._send_json(401, {'error': 'unauthorized'},
                            (('WWW-Authenticate', 'Bearer'),))
            return False
        return True

    # -- routes --------------------------------------------------------

    def do_GET(self):
        path = self._path()
        if path == HEALTH_PATH:
            self._send_json(200, {'ok': True, 'pid': os.getpid(),
                                  'time': int(time.time())})
            return
        if path == STREAMABLE_PATH:
            if self._guard():
                # No server-initiated streams: this server only answers.
                self._send_json(405, {'error': 'POST JSON-RPC messages to '
                                               + STREAMABLE_PATH})
            return
        if path == SSE_PATH:
            if self._guard():
                self._run_legacy_sse()
            return
        self._send_json(404, {'error': 'not found'})

    def do_POST(self):
        path = self._path()
        if path not in (STREAMABLE_PATH, MESSAGE_PATH):
            self._send_json(404, {'error': 'not found'})
            return
        if not self._guard():
            return
        raw, error = self._read_body()
        if error is not None:
            self._send_json(400, error)
            return
        payload, error = self._parse_json(raw)
        if error is not None:
            self._send_json(400, error)
            return
        if path == STREAMABLE_PATH:
            self._post_streamable(payload)
        else:
            self._post_legacy(payload)

    def do_DELETE(self):
        if self._path() != STREAMABLE_PATH:
            self._send_json(404, {'error': 'not found'})
            return
        if not self._guard():
            return
        session_id = self.headers.get('Mcp-Session-Id')
        if session_id:
            self.app.session_drop(session_id)
        self._send_empty(200)

    # -- Streamable HTTP -------------------------------------------------

    def _post_streamable(self, payload):
        is_initialize = (isinstance(payload, dict)
                         and payload.get('method') == 'initialize')
        if is_initialize:
            session = self.app.session_create()
        else:
            session_id = self.headers.get('Mcp-Session-Id')
            if not session_id:
                self._send_json(400, rpc_error(-32600,
                                               'missing Mcp-Session-Id header'))
                return
            session = self.app.session_get(session_id)
            if session is None:
                self._send_json(404, rpc_error(-32001,
                                               'unknown or expired session'))
                return
        response = self.app.handle_payload(session, payload)
        if response is None:
            # Notification or client response only: nothing to send back.
            self._send_empty(202)
            return
        headers = (('Mcp-Session-Id', session.id),) if is_initialize else ()
        self._send_json(200, response, headers)

    # -- deprecated 2024-11-05 HTTP+SSE transport ------------------------

    def _post_legacy(self, payload):
        session_id = (self._query().get('sessionId') or [''])[0]
        session = self.app.session_get(session_id) if session_id else None
        if session is None or not session.legacy:
            self._send_json(404, {'error': 'unknown SSE session'})
            return
        responses = self.app.handle_payload(session, payload)
        if isinstance(responses, dict):
            responses = [responses]
        for response in responses or []:
            session.queue.put(response)
        self._send_json(202, None)

    def _run_legacy_sse(self):
        session = self.app.session_create(legacy=True)
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Cache-Control', 'no-store')
        self.send_header('Connection', 'close')
        self.end_headers()
        self.close_connection = True
        endpoint = MESSAGE_PATH + '?sessionId=' + session.id
        try:
            self.wfile.write(('event: endpoint\ndata: %s\n\n'
                              % endpoint).encode('utf-8'))
            self.wfile.flush()
            while not self.app.stopping:
                try:
                    item = session.queue.get(timeout=SSE_PING)
                except queue.Empty:
                    item = ': ping\n\n'
                    # An idle stream is still alive: keep the sweeper from
                    # expiring the session under it.
                    session.touch()
                if item is SSE_CLOSE:
                    return
                if isinstance(item, str):
                    self.wfile.write(item.encode('utf-8'))
                else:
                    self.wfile.write(('event: message\ndata: %s\n\n'
                                      % json.dumps(item)).encode('utf-8'))
                self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError, OSError):
            pass
        finally:
            self.app.session_drop(session.id)


# ---------------------------------------------------------------------------
# Lifecycle commands, mirroring unifi-frontend-proxy
# ---------------------------------------------------------------------------

def load_config(path):
    try:
        with open(path) as handle:
            config = json.load(handle)
    except OSError as exc:
        raise McpError('cannot read %s: %s' % (path, exc))
    except ValueError as exc:
        raise McpError('%s is not valid JSON: %s' % (path, exc))
    if not isinstance(config, dict):
        raise McpError('%s must contain a JSON object' % path)
    try:
        # The token lives here; the template engine writes with the system
        # umask, so tighten the mode on every run.
        os.chmod(path, 0o600)
    except OSError:
        pass
    return config


def read_pid(path):
    try:
        with open(path) as handle:
            return int(handle.read().strip())
    except (OSError, ValueError):
        return None


def process_alive(pid):
    try:
        os.kill(pid, 0)
    except OSError as exc:
        return exc.errno == errno.EPERM
    return True


def _report(write_fd, line):
    try:
        os.write(write_fd, line.encode('utf-8'))
    except OSError:
        pass


def daemonize(pidfile, logfile, validate=None):
    """Double fork; the original caller gets `ok:<pid>` once the daemon is
    about to serve, or `err:<message>` on any startup failure (including a
    `validate` callback that binds the server). Only the daemon child
    returns (with ''), and it keeps the report pipe open for its whole
    lifetime so the parent's single read stays correct."""
    read_fd, write_fd = os.pipe()
    first = os.fork()
    if first > 0:
        os.close(write_fd)
        import select
        reported = b''
        try:
            ready, _, _ = select.select([read_fd], [], [], 15)
            if ready:
                reported = os.read(read_fd, 512)
        except OSError:
            pass
        os.close(read_fd)
        os.waitpid(first, 0)
        return reported.decode('utf-8', 'replace').strip()
    os.close(read_fd)
    os.setsid()
    second = os.fork()
    if second > 0:
        # The grandchild reports for itself after validation; keep the
        # write end alive across this fork.
        os._exit(0)
    os.chdir('/')
    os.umask(0o022)
    for stream in ('stdin', 'stdout', 'stderr'):
        try:
            target = os.open(os.devnull if stream == 'stdin' else logfile,
                             os.O_RDONLY if stream == 'stdin'
                             else os.O_WRONLY | os.O_CREAT | os.O_APPEND,
                             0o640)
        except OSError as exc:
            _report(write_fd, 'err:%s' % exc)
            os._exit(1)
        os.dup2(target, {'stdin': 0, 'stdout': 1, 'stderr': 2}[stream])
        if target > 2:
            os.close(target)
    if validate is not None:
        try:
            validate()
        except Exception as exc:
            _report(write_fd, 'err:%s' % exc)
            os._exit(1)
    try:
        with open(pidfile, 'w') as handle:
            handle.write(str(os.getpid()))
        os.chmod(pidfile, 0o644)
    except OSError as exc:
        _report(write_fd, 'err:cannot write pidfile: %s' % exc)
        os._exit(1)
    _report(write_fd, 'ok:%d' % os.getpid())
    # Marker for the daemon child; the parent never reaches this point.
    return ''
    # Only the daemon child reaches this: an empty report tells command_start
    # to go on serving with the prepared server.
    return ''


def build_server(config, start_sweeper=True):
    app = McpServer(config)
    httpd = McpHTTPServer((app.listen, app.port), McpHandler, app)
    if start_sweeper:
        app.start_sweeper()
    return httpd


_PREPARED_SERVER = None


def _validate_prepared(config):
    """Runs in the daemon child after the fork; the server was already
    bound by the parent pre-fork (forks inherit the socket). The sweeper
    deliberately did not start pre-fork: fork with live threads can
    deadlock, so the child starts it when serving begins."""
    if _PREPARED_SERVER is None:
        raise RuntimeError('no prepared server')


def command_serve(args):
    config = load_config(args.config)
    if args.listen:
        config['listen'] = args.listen
    if args.port:
        config['port'] = args.port
    if not (config.get('token') or '').strip():
        sys.stderr.write('unifi_frontend_mcp: no token configured; MCP paths refuse '
                         'requests until one is set in the plugin settings\n')
    global _PREPARED_SERVER
    if _PREPARED_SERVER is not None:
        httpd = _PREPARED_SERVER
        _PREPARED_SERVER = None
        if not getattr(httpd.app, 'sweeper', None):
            httpd.app.start_sweeper()
    else:
        try:
            httpd = build_server(config)
        except OSError as exc:
            raise McpError('cannot listen on %s:%s: %s'
                           % (config.get('listen'), config.get('port'), exc))
    sys.stderr.write('unifi_frontend_mcp: listening on %s:%s (read_only=%s)\n'
                     % (httpd.app.listen, httpd.app.port, httpd.app.read_only))
    sys.stderr.flush()

    def shutdown(*_):
        threading.Thread(target=httpd.shutdown, daemon=True).start()

    for sig in (signal.SIGTERM, signal.SIGINT):
        try:
            signal.signal(sig, shutdown)
        except ValueError:
            pass
    try:
        signal.signal(signal.SIGHUP, make_log_reopener(args.logfile))
    except (AttributeError, ValueError):
        pass
    try:
        httpd.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        httpd.app.stop()
        httpd.server_close()
    return 0


def make_log_reopener(logfile):
    """Signal handler for SIGHUP: reopen stdout/stderr onto the log file.

    newsyslog rotates /var/log/unifi_frontend_mcp.log and signals the pidfile;
    without this the daemon keeps writing into the rotated-away inode.
    """
    def reopen(*_):
        try:
            fd = os.open(logfile, os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o640)
        except OSError:
            return
        os.dup2(fd, 1)
        os.dup2(fd, 2)
        if fd > 2:
            os.close(fd)
    return reopen


def command_start(args):
    pid = read_pid(args.pidfile)
    if pid and process_alive(pid):
        print(json.dumps({'ok': True, 'pid': pid, 'already_running': True}))
        return 0
    config = load_config(args.config)
    if not config.get('enabled', False):
        print(json.dumps({'ok': False, 'error': 'MCP server disabled in configuration'}))
        return 1
    global _PREPARED_SERVER
    try:
        # Bind before forking so bind failures reach the caller as a clean
        # error instead of a false "started".
        _PREPARED_SERVER = build_server(config)
    except OSError as exc:
        print(json.dumps({'ok': False,
                          'error': 'cannot listen on %s:%s: %s'
                                   % (config.get('listen'), config.get('port'), exc)}))
        return 1
    if not (config.get('token') or '').strip():
        print(json.dumps({'ok': False,
                          'error': 'no bearer token configured; rotate one in '
                                   'the plugin settings before starting'}))
        return 1
    report = daemonize(args.pidfile, args.logfile,
                       validate=lambda: _validate_prepared(config))
    if report.startswith('ok:'):
        print(json.dumps({'ok': True, 'pid': int(report[3:])}))
        return 0
    if report.startswith('err:'):
        print(json.dumps({'ok': False, 'error': report[4:]}))
        return 1
    # An empty report means daemonize returned in the daemon child: serve.
    return command_serve(args)


def command_stop(args):
    pid = read_pid(args.pidfile)
    if not pid:
        print(json.dumps({'ok': True, 'stopped': False, 'reason': 'no pidfile'}))
        return 0
    if not process_alive(pid):
        try:
            os.unlink(args.pidfile)
        except OSError:
            pass
        print(json.dumps({'ok': True, 'stopped': False, 'reason': 'stale pidfile'}))
        return 0
    os.kill(pid, signal.SIGTERM)
    for _ in range(50):
        if not process_alive(pid):
            break
        time.sleep(0.1)
    if process_alive(pid):
        try:
            os.kill(pid, signal.SIGKILL)
        except OSError:
            pass
        for _ in range(10):
            if not process_alive(pid):
                break
            time.sleep(0.1)
    if process_alive(pid):
        print(json.dumps({'ok': False, 'stopped': False,
                          'reason': 'process did not exit', 'pid': pid}))
        return 1
    try:
        os.unlink(args.pidfile)
    except OSError:
        pass
    print(json.dumps({'ok': True, 'stopped': True, 'pid': pid}))
    return 0


def command_status(args):
    pid = read_pid(args.pidfile)
    running = bool(pid and process_alive(pid))
    config = {}
    try:
        config = load_config(args.config)
    except McpError:
        pass
    print(json.dumps({
        'ok': True,
        'running': running,
        'pid': pid if running else None,
        'listen': config.get('listen'),
        'port': config.get('port'),
        'read_only': bool(config.get('read_only', False)),
        'has_token': bool((config.get('token') or '').strip()),
        'enabled': bool(config.get('enabled', False)),
    }))
    # Always exit 0: configd treats a non-zero status as a failed action and
    # would drop the JSON the UI needs.
    return 0


def build_parser():
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument('--config', default=DEFAULT_CONFIG)
    common.add_argument('--pidfile', default=DEFAULT_PIDFILE)
    common.add_argument('--logfile', default=DEFAULT_LOG)
    common.add_argument('--listen')
    common.add_argument('--port', type=int)
    parser = argparse.ArgumentParser(
        description='MCP server for the os-unifi-frontend plugin', parents=[common])
    sub = parser.add_subparsers(dest='command')
    # Repeat the common flags on each command so ``serve --config X`` also
    # works. The copies default to SUPPRESS (in a separate parents-parser, so
    # the shared Action objects do not reset the main defaults), which keeps
    # ``--config X serve`` working too.
    sub_flags = argparse.ArgumentParser(add_help=False)
    sub_flags.add_argument('--config', default=argparse.SUPPRESS)
    sub_flags.add_argument('--pidfile', default=argparse.SUPPRESS)
    sub_flags.add_argument('--logfile', default=argparse.SUPPRESS)
    sub_flags.add_argument('--listen', default=argparse.SUPPRESS)
    sub_flags.add_argument('--port', type=int, default=argparse.SUPPRESS)
    for name in ('serve', 'start', 'stop', 'status'):
        sub.add_parser(name, parents=[sub_flags])
    return parser


def main(argv=None):
    parser = build_parser()
    args = parser.parse_args(argv)
    commands = {'serve': command_serve, 'start': command_start,
                'stop': command_stop, 'status': command_status}
    if args.command not in commands:
        parser.print_help(sys.stderr)
        return 2
    try:
        return commands[args.command](args)
    except McpError as exc:
        json.dump({'ok': False, 'error': str(exc)}, sys.stdout)
        sys.stdout.write('\n')
        return 1
    except KeyboardInterrupt:
        return 130


if __name__ == '__main__':
    sys.exit(main())
