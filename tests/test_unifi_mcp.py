#!/usr/bin/env python3
"""Offline suite for the MCP server (unifi-frontend-mcp, Rust).

Drives the compiled daemon the way configd does (start/stop/status over a
pidfile) and the way MCP clients do (real HTTP against the bound port), so
no UniFi controller is ever contacted.

Run: python3 tests/test_unifi_mcp.py  (dev-check.sh stages the binary first)
"""

import http.client
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
TOKEN = 'unit-test-token'


def find_binary(name):
    candidates = [
        os.path.join(ROOT, 'src', 'opnsense', 'scripts', 'OPNsense', 'UnifiFrontend', name),
        os.path.join(ROOT, 'daemon', 'target', 'debug', name),
        os.path.join(ROOT, 'daemon', 'target', 'release', name),
    ]
    for candidate in candidates:
        if os.path.exists(candidate):
            return candidate
    raise SystemExit(
        'MCP binary %s not found; run ./scripts/dev-check.sh first' % name)


def free_port():
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        return sock.getsockname()[1]


class DaemonTestCase(unittest.TestCase):
    """One daemonized MCP server per test class, driven via the binary."""

    BINARY = None

    @classmethod
    def setUpClass(cls):
        cls.BINARY = find_binary('unifi-frontend-mcp')
        cls.tmp = tempfile.mkdtemp(prefix='unifi-mcp-http-')
        cls.config = os.path.join(cls.tmp, 'mcp.json')
        cls.pidfile = os.path.join(cls.tmp, 'mcp.pid')
        cls.logfile = os.path.join(cls.tmp, 'mcp.log')
        cls.controller_config = os.path.join(cls.tmp, 'does-not-exist.json')
        cls.port = free_port()
        with open(cls.config, 'w') as handle:
            json.dump({
                'enabled': True,
                'listen': '127.0.0.1',
                'port': cls.port,
                'read_only': True,
                'token': TOKEN,
                'controller_config': cls.controller_config,
                'allow_cidrs': [],
            }, handle)
        started = cls.run_command('start')
        if not started.get('ok'):
            raise AssertionError('daemon failed to start: %r' % started)
        deadline = time.time() + 15
        while time.time() < deadline:
            if cls.run_command('status').get('running'):
                break
            time.sleep(0.2)
        else:
            raise AssertionError('daemon never reported running')

    @classmethod
    def tearDownClass(cls):
        cls.run_command('stop')
        shutil.rmtree(cls.tmp, ignore_errors=True)

    @classmethod
    def run_command(cls, command, **config_overrides):
        if config_overrides:
            with open(cls.config) as handle:
                config = json.load(handle)
            config.update(config_overrides)
            with open(cls.config, 'w') as handle:
                json.dump(config, handle)
        result = subprocess.run(
            [cls.BINARY, command, '--config', cls.config,
             '--pidfile', cls.pidfile, '--logfile', cls.logfile],
            capture_output=True, text=True, timeout=30)
        return json.loads(result.stdout) if result.stdout.strip() else {}

    def request(self, method, path, payload=None, headers=None):
        conn = http.client.HTTPConnection('127.0.0.1', self.port, timeout=10)
        body = None
        if payload is not None:
            body = payload if isinstance(payload, bytes) else json.dumps(payload).encode()
        conn.request(method, path, body=body, headers=headers or {})
        response = conn.getresponse()
        data = response.read()
        session_id = response.getheader('Mcp-Session-Id')
        conn.close()
        return response, data, session_id

    def post_json(self, path, payload, headers=None):
        return self.request('POST', path, payload, headers)

    def auth_headers(self, token=TOKEN):
        return {'Authorization': 'Bearer ' + token,
                'Content-Type': 'application/json'}

    def initialize(self, version='2025-06-18'):
        response, data, session_id = self.post_json('/mcp', {
            'jsonrpc': '2.0', 'id': 1, 'method': 'initialize',
            'params': {'protocolVersion': version,
                       'capabilities': {}, 'clientInfo': {'name': 't', 'version': '1'}},
        }, headers=dict(self.auth_headers()))
        self.assertEqual(response.status, 200)
        self.assertTrue(session_id)
        result = json.loads(data)['result']
        self.assertEqual(result['protocolVersion'], version)
        self.assertEqual(result['serverInfo']['name'], 'opnsense-unifi')
        self.assertIn('tools', result['capabilities'])
        self.assertTrue(result.get('instructions'))
        return session_id

    def headers_with_session(self, session_id):
        headers = dict(self.auth_headers())
        headers['Mcp-Session-Id'] = session_id
        return headers

    def call(self, name, arguments, session_id=None):
        session_id = session_id or self.initialize()
        response, data, _ = self.post_json('/mcp', {
            'jsonrpc': '2.0', 'id': 1, 'method': 'tools/call',
            'params': {'name': name, 'arguments': arguments},
        }, headers=self.headers_with_session(session_id))
        return response, json.loads(data)


class ProtocolTests(DaemonTestCase):
    """Streamable HTTP transport: sessions, dispatch and errors."""

    def test_initialize_negotiates_known_version(self):
        session_id = self.initialize('2025-03-26')
        response, data, _ = self.post_json('/mcp', {
            'jsonrpc': '2.0', 'id': 2, 'method': 'ping'},
            headers=self.headers_with_session(session_id))
        self.assertEqual(response.status, 200)
        self.assertEqual(json.loads(data)['result'], {})

    def test_initialize_answers_unknown_version_with_latest(self):
        response, data, _ = self.post_json('/mcp', {
            'jsonrpc': '2.0', 'id': 1, 'method': 'initialize',
            'params': {'protocolVersion': '1999-01-01',
                       'capabilities': {}, 'clientInfo': {'name': 't', 'version': '1'}},
        }, headers=dict(self.auth_headers()))
        self.assertEqual(json.loads(data)['result']['protocolVersion'], '2025-11-25')

    def test_health_is_open_but_mcp_needs_auth(self):
        response, data, _ = self.request('GET', '/__unifi_frontend_mcp/health')
        self.assertEqual(response.status, 200)
        self.assertTrue(json.loads(data)['ok'])
        response, _, _ = self.post_json('/mcp', {'jsonrpc': '2.0', 'id': 1,
                                                 'method': 'ping'})
        self.assertEqual(response.status, 401)
        bad = dict(self.auth_headers())
        bad['Authorization'] = 'Bearer wrong'
        response, _, _ = self.post_json('/mcp', {'jsonrpc': '2.0', 'id': 1,
                                                 'method': 'ping'}, headers=bad)
        self.assertEqual(response.status, 401)

    def test_initialize_tools_call_and_session_flow(self):
        session_id = self.initialize()
        response, _, _ = self.post_json('/mcp', {
            'jsonrpc': '2.0', 'id': 2, 'method': 'notifications/initialized'},
            headers=self.headers_with_session(session_id))
        self.assertEqual(response.status, 202)
        response, data, _ = self.post_json('/mcp', {
            'jsonrpc': '2.0', 'id': 3, 'method': 'tools/call',
            'params': {'name': 'unifi_registry', 'arguments': {}},
        }, headers=self.headers_with_session(session_id))
        self.assertEqual(response.status, 200)
        result = json.loads(data)['result']
        self.assertIn('devices', result['structuredContent'])
        self.assertEqual(json.loads(result['content'][0]['text']),
                         result['structuredContent'])

    def test_requests_without_session_are_rejected(self):
        response, _, _ = self.post_json('/mcp', {'jsonrpc': '2.0', 'id': 1,
                                                 'method': 'ping'},
                                        headers=dict(self.auth_headers()))
        self.assertEqual(response.status, 400)

    def test_unknown_session_is_404(self):
        headers = dict(self.auth_headers())
        headers['Mcp-Session-Id'] = 'bogus'
        response, data, _ = self.post_json('/mcp', {'jsonrpc': '2.0', 'id': 1,
                                                    'method': 'ping'}, headers=headers)
        self.assertEqual(response.status, 404)
        self.assertEqual(json.loads(data)['error']['code'], -32001)

    def test_delete_terminates_the_session(self):
        session_id = self.initialize()
        headers = self.headers_with_session(session_id)
        response, _, _ = self.post_json('/mcp', {'jsonrpc': '2.0', 'id': 2,
                                                 'method': 'ping'}, headers=headers)
        self.assertEqual(response.status, 200)
        response, _, _ = self.request('DELETE', '/mcp', None, headers)
        self.assertEqual(response.status, 200)
        response, _, _ = self.post_json('/mcp', {'jsonrpc': '2.0', 'id': 3,
                                                 'method': 'ping'}, headers=headers)
        self.assertEqual(response.status, 404)

    def test_get_mcp_is_405(self):
        response, _, _ = self.request('GET', '/mcp', None,
                                      {'Authorization': 'Bearer ' + TOKEN})
        self.assertEqual(response.status, 405)

    def test_parse_error_is_400(self):
        response, data, _ = self.post_json('/mcp', b'{broken',
                                           headers=dict(self.auth_headers()))
        self.assertEqual(response.status, 400)
        self.assertEqual(json.loads(data)['error']['code'], -32700)

    def test_batch_returns_list_of_responses(self):
        session_id = self.initialize()
        response, data, _ = self.post_json('/mcp', [
            {'jsonrpc': '2.0', 'id': 1, 'method': 'ping'},
            {'jsonrpc': '2.0', 'method': 'notifications/initialized'},
        ], headers=self.headers_with_session(session_id))
        self.assertEqual(response.status, 200)
        responses = json.loads(data)
        self.assertEqual(len(responses), 1)
        self.assertEqual(responses[0]['id'], 1)


class ToolTests(DaemonTestCase):
    """The tools/list surface and the dispatch semantics clients rely on."""

    def call(self, name, arguments, session_id=None):
        session_id = session_id or self.initialize()
        response, data, _ = self.post_json('/mcp', {
            'jsonrpc': '2.0', 'id': 1, 'method': 'tools/call',
            'params': {'name': name, 'arguments': arguments},
        }, headers=self.headers_with_session(session_id))
        return response, json.loads(data)

    def test_tools_list_covers_generic_tools(self):
        session_id = self.initialize()
        response, data, _ = self.post_json('/mcp', {
            'jsonrpc': '2.0', 'id': 2, 'method': 'tools/list'},
            headers=self.headers_with_session(session_id))
        tools = json.loads(data)['result']['tools']
        names = [tool['name'] for tool in tools]
        for expected in ('unifi_registry', 'unifi_describe', 'unifi_health',
                         'unifi_list', 'unifi_get', 'unifi_add', 'unifi_set',
                         'unifi_delete', 'unifi_device_command',
                         'unifi_client_command', 'unifi_raw'):
            self.assertIn(expected, names)
        for tool in tools:
            self.assertIn('inputSchema', tool)
        annotations = {tool['name']: tool.get('annotations') or {} for tool in tools}
        self.assertTrue(annotations['unifi_list'].get('readOnlyHint'))
        self.assertTrue(annotations['unifi_delete'].get('destructiveHint'))

    def test_registry_call_returns_every_resource(self):
        _, payload = self.call('unifi_registry', {})
        result = payload['result']
        self.assertFalse(result.get('isError'))
        data = result['structuredContent']
        self.assertIn('devices', data)
        self.assertIn('firewall_rules', data)
        self.assertEqual(data['devices']['readonly'], True)
        self.assertEqual(data['wlans']['readonly'], False)

    def test_unknown_tool_is_invalid_params(self):
        response, payload = self.call('nope', {})
        self.assertEqual(payload['error']['code'], -32602)

    def test_missing_required_argument_is_invalid_params(self):
        response, payload = self.call('unifi_list', {})
        self.assertEqual(payload['error']['code'], -32602)
        self.assertIn('resource', payload['error']['message'])

    def test_wrong_argument_type_is_invalid_params(self):
        response, payload = self.call('unifi_get',
                                      {'resource': 'devices', 'identifier': ['a']})
        self.assertEqual(payload['error']['code'], -32602)

    def test_unknown_method_is_method_not_found(self):
        session_id = self.initialize()
        response, data, _ = self.post_json('/mcp', {
            'jsonrpc': '2.0', 'id': 1, 'method': 'resources/list'},
            headers=self.headers_with_session(session_id))
        self.assertEqual(json.loads(data)['error']['code'], -32601)

    def test_non_dict_request_is_invalid_request(self):
        session_id = self.initialize()
        response, data, _ = self.post_json('/mcp', ['nonsense'],
                                           headers=self.headers_with_session(session_id))
        # A batch containing only a non-dict message answers one error object.
        self.assertEqual(json.loads(data)[0]['error']['code'], -32600)

    def test_read_only_mode_refuses_mutating_tools_in_band(self):
        for tool, arguments in (
            ('unifi_add', {'resource': 'wlans', 'payload': {'name': 'x'}}),
            ('unifi_set', {'resource': 'wlans', 'identifier': '1',
                           'payload': {'name': 'x'}}),
            ('unifi_delete', {'resource': 'wlans', 'identifier': '1'}),
            ('unifi_device_command', {'identifier': 'aa:bb', 'action': 'restart'}),
            ('unifi_client_command', {'identifier': 'aa:bb', 'action': 'block-sta'}),
            ('unifi_raw', {'method': 'POST', 'path': 's/default/cmd/devmgr'}),
        ):
            _, payload = self.call(tool, arguments)
            self.assertTrue(payload['result'].get('isError'), tool)
            self.assertIn('read-only', payload['result']['content'][0]['text'])

    def test_reads_still_work_in_read_only_mode(self):
        _, payload = self.call('unifi_registry', {})
        self.assertFalse(payload['result'].get('isError'))

    def test_missing_controller_config_reports_a_tool_error(self):
        _, payload = self.call('unifi_describe', {})
        self.assertTrue(payload['result'].get('isError'))
        self.assertIn('does-not-exist.json', payload['result']['content'][0]['text'])

    def test_site_name_is_validated(self):
        response, payload = self.call('unifi_list',
                                      {'resource': 'devices', 'site': 'bad site'})
        self.assertEqual(payload['error']['code'], -32602)

    def test_unauthorized_message_posts_are_refused(self):
        session_id = self.initialize()
        response, _, _ = self.post_json(
            '/message?sessionId=' + session_id,
            {'jsonrpc': '2.0', 'id': 2, 'method': 'ping'},
            headers={'Content-Type': 'application/json'})
        self.assertEqual(response.status, 401)

    def test_message_to_unknown_session_is_404(self):
        response, data, _ = self.post_json('/message?sessionId=nope',
                                           {'jsonrpc': '2.0', 'id': 1, 'method': 'ping'},
                                           headers=dict(self.auth_headers()))
        self.assertEqual(response.status, 404)
        self.assertEqual(json.loads(data).get('error'), 'unknown SSE session')


class LegacySseTests(DaemonTestCase):
    """The deprecated 2024-11-05 HTTP+SSE transport."""

    def read_event(self, response):
        lines = []
        while True:
            line = response.fp.readline().decode().rstrip('\r\n')
            if line == '':
                break
            lines.append(line)
        event = {}
        for line in lines:
            key, _, value = line.partition(': ')
            event[key] = value
        return event

    def test_sse_handshake_and_round_trip(self):
        conn = http.client.HTTPConnection('127.0.0.1', self.port, timeout=10)
        conn.request('GET', '/sse', headers={'Authorization': 'Bearer ' + TOKEN})
        response = conn.getresponse()
        self.assertEqual(response.status, 200)
        self.assertTrue(response.getheader('Content-Type').startswith('text/event-stream'))

        endpoint_event = self.read_event(response)
        self.assertEqual(endpoint_event['event'], 'endpoint')
        self.assertIn('/message?sessionId=', endpoint_event['data'])

        # The initialize request travels over POST and its response over SSE.
        message_path = endpoint_event['data']
        conn2 = http.client.HTTPConnection('127.0.0.1', self.port, timeout=10)
        conn2.request('POST', '/' + message_path.lstrip('/'),
                      body=json.dumps({
                          'jsonrpc': '2.0', 'id': 1, 'method': 'initialize',
                          'params': {'protocolVersion': '2024-11-05',
                                     'capabilities': {},
                                     'clientInfo': {'name': 't', 'version': '1'}},
                      }),
                      headers={'Authorization': 'Bearer ' + TOKEN,
                               'Content-Type': 'application/json'})
        post_response = conn2.getresponse()
        post_response.read()
        conn2.close()
        self.assertEqual(post_response.status, 202)

        message_event = self.read_event(response)
        self.assertEqual(message_event['event'], 'message')
        payload = json.loads(message_event['data'])
        self.assertEqual(payload['id'], 1)
        self.assertEqual(payload['result']['protocolVersion'], '2024-11-05')
        conn.close()


class SweeperTests(unittest.TestCase):
    """Stale sessions expire; the TTL is env-overridable for tests."""

    def test_sweeper_drops_stale_sessions(self):
        binary = find_binary('unifi-frontend-mcp')
        tmp = tempfile.mkdtemp(prefix='unifi-mcp-sweep-')
        pidfile = os.path.join(tmp, 'mcp.pid')
        logfile = os.path.join(tmp, 'mcp.log')
        config_path = os.path.join(tmp, 'mcp.json')
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        with open(config_path, 'w') as handle:
            json.dump({'enabled': True, 'listen': '127.0.0.1', 'port': port,
                       'read_only': True, 'token': TOKEN,
                       'controller_config': os.path.join(tmp, 'nope.json'),
                       'allow_cidrs': []}, handle)
        env = dict(os.environ)
        env['UNIFI_FRONTEND_MCP_SESSION_TTL'] = '2'
        env['UNIFI_FRONTEND_MCP_SESSION_SWEEP'] = '0.5'
        started = subprocess.run(
            [binary, 'start', '--config', config_path, '--pidfile', pidfile,
             '--logfile', logfile],
            capture_output=True, text=True, timeout=30, env=env)
        self.assertTrue(json.loads(started.stdout)['ok'], started.stdout)
        try:
            conn = http.client.HTTPConnection('127.0.0.1', port, timeout=10)
            conn.request('POST', '/mcp', body=json.dumps({
                'jsonrpc': '2.0', 'id': 1, 'method': 'initialize',
                'params': {'protocolVersion': '2025-06-18', 'capabilities': {},
                           'clientInfo': {'name': 't', 'version': '1'}},
            }), headers={'Authorization': 'Bearer ' + TOKEN})
            response = conn.getresponse()
            session_id = response.getheader('Mcp-Session-Id')
            response.read()
            conn.close()
            self.assertTrue(session_id)
            headers = {'Authorization': 'Bearer ' + TOKEN,
                       'Mcp-Session-Id': session_id}
            conn = http.client.HTTPConnection('127.0.0.1', port, timeout=10)
            conn.request('POST', '/mcp', body=json.dumps(
                {'jsonrpc': '2.0', 'id': 2, 'method': 'ping'}), headers=headers)
            self.assertEqual(conn.getresponse().status, 200)
            conn.close()
            # Longer than TTL + sweep: the session must be gone. No polling
            # in between — every lookup refreshes last_seen, exactly like
            # the Python server's session_get.
            time.sleep(4)
            conn = http.client.HTTPConnection('127.0.0.1', port, timeout=10)
            conn.request('POST', '/mcp', body=json.dumps(
                {'jsonrpc': '2.0', 'id': 3, 'method': 'ping'}), headers=headers)
            response = conn.getresponse()
            status = response.status
            response.read()
            conn.close()
            self.assertEqual(status, 404, 'stale session was never swept')
        finally:
            subprocess.run([binary, 'stop', '--config', config_path,
                            '--pidfile', pidfile], capture_output=True, timeout=30)
            shutil.rmtree(tmp, ignore_errors=True)


class DaemonLifecycleTests(unittest.TestCase):
    """start/stop/status via the pidfile, exactly what configd calls."""

    def setUp(self):
        self.binary = find_binary('unifi-frontend-mcp')
        self.tmp = tempfile.mkdtemp(prefix='unifi-mcp-life-')
        self.config = os.path.join(self.tmp, 'mcp.json')
        self.pidfile = os.path.join(self.tmp, 'mcp.pid')
        self.logfile = os.path.join(self.tmp, 'mcp.log')

    def tearDown(self):
        self.run_command('stop')
        shutil.rmtree(self.tmp, ignore_errors=True)

    def write_config(self, **overrides):
        config = {
            'enabled': True,
            'listen': '127.0.0.1',
            'port': free_port(),
            'read_only': True,
            'token': TOKEN,
            'controller_config': os.path.join(HERE, 'does-not-exist.json'),
            'allow_cidrs': [],
        }
        config.update(overrides)
        with open(self.config, 'w') as handle:
            json.dump(config, handle)
        return config

    def run_command(self, command):
        result = subprocess.run(
            [self.binary, command, '--config', self.config,
             '--pidfile', self.pidfile, '--logfile', self.logfile],
            capture_output=True, timeout=30)
        if not result.stdout:
            return {}
        return json.loads(result.stdout.decode('utf-8'))

    def test_start_stop_status_lifecycle(self):
        config = self.write_config()
        started = self.run_command('start')
        self.assertTrue(started['ok'], started)
        self.assertIn('pid', started)
        self.assertFalse(os.path.exists(os.path.join(
            self.tmp, 'parent-check')))  # parent exited, no stray serves
        deadline = time.time() + 15
        status = {}
        while time.time() < deadline:
            status = self.run_command('status')
            if status.get('running'):
                break
            time.sleep(0.2)
        self.assertTrue(status.get('running'), status)
        self.assertEqual(status['pid'], started['pid'])
        self.assertEqual(status['port'], config['port'])
        self.assertTrue(status['has_token'])
        self.assertTrue(status['enabled'])
        again = self.run_command('start')
        self.assertTrue(again['already_running'])
        stopped = self.run_command('stop')
        self.assertTrue(stopped['stopped'])
        self.assertFalse(os.path.exists(self.pidfile))
        after = self.run_command('status')
        self.assertFalse(after['running'])
        # A stale pidfile is cleaned up, not fatal.
        with open(self.pidfile, 'w') as handle:
            handle.write('999999')
        stale = self.run_command('stop')
        self.assertEqual(stale.get('reason'), 'stale pidfile')
        self.assertFalse(os.path.exists(self.pidfile))

    def test_disabled_config_refuses_to_start(self):
        self.write_config(enabled=False)
        result = self.run_command('start')
        self.assertFalse(result['ok'])
        self.assertIn('disabled', result['error'])

    def test_disabled_config_refuses_to_serve(self):
        self.write_config(enabled=False)
        result = subprocess.run(
            [self.binary, 'serve', '--config', self.config,
             '--pidfile', self.pidfile, '--logfile', self.logfile],
            capture_output=True, text=True, timeout=30)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('disabled', result.stderr)

    def test_no_token_refuses_to_start(self):
        self.write_config(token='')
        result = self.run_command('start')
        self.assertFalse(result['ok'])
        self.assertIn('no bearer token', result['error'])

    def test_status_always_exits_zero(self):
        self.write_config()
        os.unlink(self.config)
        result = subprocess.run(
            [self.binary, 'status', '--config', self.config,
             '--pidfile', self.pidfile], capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 0)
        payload = json.loads(result.stdout)
        self.assertTrue(payload['ok'])
        self.assertFalse(payload['running'])
        self.assertIsNone(payload['pid'])


if __name__ == '__main__':
    unittest.main(verbosity=2)
