#!/usr/bin/env python3
"""Offline suite for the optional MCP server (unifi_frontend_mcp.py).

Runs the JSON-RPC dispatcher directly and drives a real server bound to an
ephemeral localhost port, so no UniFi controller is ever contacted.

Run: python3 tests/test_unifi_mcp.py
"""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import unittest.mock
import urllib.error
import urllib.request
import http.client

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
SCRIPTS = os.path.join(ROOT, 'src', 'opnsense', 'scripts', 'OPNsense', 'UnifiFrontend')
sys.path.insert(0, SCRIPTS)

import unifi_frontend_mcp as unifi_mcp  # noqa: E402

TOKEN = 'unit-test-token'


def free_port():
    import socket
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        return sock.getsockname()[1]


def make_config(**overrides):
    config = {
        'enabled': True,
        'listen': '127.0.0.1',
        'port': 8201,
        'read_only': False,
        'token': TOKEN,
        'controller_config': os.path.join(HERE, 'does-not-exist.json'),
        'allow_cidrs': [],
    }
    config.update(overrides)
    return config


def make_app(**overrides):
    return unifi_mcp.McpServer(make_config(**overrides))


class _TestServer(object):
    """Real HTTP server on an ephemeral port, one per test that needs it."""

    def __init__(self, **overrides):
        overrides.setdefault('port', 0)  # ephemeral port
        self.httpd = unifi_mcp.build_server(make_config(**overrides))
        self.port = self.httpd.server_address[1]
        self.thread = threading.Thread(target=self.httpd.serve_forever,
                                       daemon=True)
        self.thread.start()

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.httpd.shutdown()
        self.httpd.server_close()
        self.httpd.app.stop()
        self.thread.join(timeout=5)
        return False

    def post(self, path, payload, headers=None):
        conn = http.client.HTTPConnection('127.0.0.1', self.port, timeout=10)
        body = payload if isinstance(payload, bytes) else json.dumps(payload).encode()
        conn.request('POST', path, body=body, headers=headers or {})
        response = conn.getresponse()
        data = response.read()
        conn.close()
        return response, data

    def get(self, path, headers=None):
        conn = http.client.HTTPConnection('127.0.0.1', self.port, timeout=10)
        conn.request('GET', path, headers=headers or {})
        response = conn.getresponse()
        data = response.read()
        conn.close()
        return response, data

    def auth_headers(self, token=TOKEN):
        return {'Authorization': 'Bearer ' + token,
                'Content-Type': 'application/json'}


class DispatchTests(unittest.TestCase):
    """JSON-RPC layer without sockets."""

    def setUp(self):
        self.app = make_app()

    def rpc(self, method, params=None, msg_id=1, app=None):
        app = app or self.app
        session = app.session_create()
        message = {'jsonrpc': '2.0', 'id': msg_id, 'method': method}
        if params is not None:
            message['params'] = params
        return app.handle_message(session, message), session

    def test_initialize_negotiates_known_version(self):
        response, _ = self.rpc('initialize', {'protocolVersion': '2025-03-26'})
        result = response['result']
        self.assertEqual(result['protocolVersion'], '2025-03-26')
        self.assertEqual(result['serverInfo']['name'], 'opnsense-unifi')
        self.assertIn('tools', result['capabilities'])

    def test_initialize_answers_unknown_version_with_latest(self):
        response, _ = self.rpc('initialize', {'protocolVersion': '1999-01-01'})
        self.assertEqual(response['result']['protocolVersion'],
                         unifi_mcp.LATEST_PROTOCOL)

    def test_initialized_notification_gets_no_response(self):
        session = self.app.session_create()
        message = {'jsonrpc': '2.0', 'method': 'notifications/initialized'}
        self.assertIsNone(self.app.handle_message(session, message))

    def test_tools_list_covers_generic_and_task_tools(self):
        response, _ = self.rpc('tools/list')
        names = [tool['name'] for tool in response['result']['tools']]
        for expected in ('unifi_registry', 'unifi_list', 'unifi_get',
                         'unifi_add', 'unifi_set', 'unifi_delete',
                         'unifi_device_command', 'unifi_client_command',
                         'unifi_raw'):
            self.assertIn(expected, names)
        for tool in response['result']['tools']:
            self.assertIn('inputSchema', tool)

    def test_registry_call_returns_every_resource(self):
        response, _ = self.rpc('tools/call',
                               {'name': 'unifi_registry', 'arguments': {}})
        result = response['result']
        self.assertFalse(result.get('isError'))
        data = result['structuredContent']
        self.assertIn('devices', data)
        self.assertIn('firewall_rules', data)
        self.assertEqual(json.loads(result['content'][0]['text']), data)

    def test_unknown_tool_is_invalid_params(self):
        response, _ = self.rpc('tools/call',
                               {'name': 'nope', 'arguments': {}})
        self.assertEqual(response['error']['code'], -32602)

    def test_client_command_passes_guest_minutes(self):
        app = make_app(read_only=False)
        calls = []

        class _FakeClient(object):
            def __init__(self, *args, **kwargs):
                pass

            def client_command(self, mac, action, minutes=None):
                calls.append((mac, action, minutes))
                return {'ok': True, 'data': {}}

        with unittest.mock.patch.object(unifi_mcp.unifi_api, 'read_json_file',
                                        lambda path: {'url': 'https://c',
                                                      'api_key': 'k'}):
            with unittest.mock.patch.object(unifi_mcp.unifi_api, 'UnifiClient',
                                            _FakeClient):
                session = app.session_create()
                for arguments in (
                    {'identifier': 'aa:bb:cc:dd:ee:ff',
                     'action': 'authorize-guest', 'minutes': 30},
                    {'identifier': 'aa:bb:cc:dd:ee:ff',
                     'action': 'authorize-guest'},
                ):
                    response = app.handle_message(session, {
                        'jsonrpc': '2.0', 'id': 1, 'method': 'tools/call',
                        'params': {'name': 'unifi_client_command',
                                   'arguments': arguments},
                    })
                    self.assertFalse(response['result'].get('isError'))
        self.assertEqual(calls[0], ('aa:bb:cc:dd:ee:ff', 'authorize-guest', 30))
        self.assertIsNone(calls[1][2], 'omitted minutes must stay None (helper defaults 480)')

    def test_missing_required_argument_is_invalid_params(self):
        response, _ = self.rpc('tools/call',
                               {'name': 'unifi_list', 'arguments': {}})
        self.assertEqual(response['error']['code'], -32602)
        self.assertIn('resource', response['error']['message'])

    def test_wrong_argument_type_is_invalid_params(self):
        response, _ = self.rpc('tools/call',
                               {'name': 'unifi_get',
                                'arguments': {'resource': 'devices',
                                              'identifier': ['a']}})
        self.assertEqual(response['error']['code'], -32602)

    def test_unknown_method_is_method_not_found(self):
        response, _ = self.rpc('resources/list')
        self.assertEqual(response['error']['code'], -32601)

    def test_non_dict_request_is_invalid_request(self):
        session = self.app.session_create()
        response = self.app.handle_message(session, ['nonsense'])
        self.assertEqual(response['error']['code'], -32600)

    def test_batch_returns_list_of_responses(self):
        session = self.app.session_create()
        batch = [
            {'jsonrpc': '2.0', 'id': 1, 'method': 'ping'},
            {'jsonrpc': '2.0', 'method': 'notifications/initialized'},
        ]
        response = self.app.handle_payload(session, batch)
        self.assertEqual(len(response), 1)
        self.assertEqual(response[0]['id'], 1)

    def test_ping(self):
        response, _ = self.rpc('ping')
        self.assertEqual(response['result'], {})


class ReadOnlyTests(unittest.TestCase):
    def setUp(self):
        self.app = make_app(read_only=True)

    def rpc_call(self, tool, arguments):
        session = self.app.session_create()
        response = self.app.handle_message(session, {
            'jsonrpc': '2.0', 'id': 1, 'method': 'tools/call',
            'params': {'name': tool, 'arguments': arguments},
        })
        return response['result']

    def test_mutating_tools_refuse_in_band(self):
        for tool, arguments in (
            ('unifi_add', {'resource': 'wlans', 'payload': {'name': 'x'}}),
            ('unifi_set', {'resource': 'wlans', 'identifier': '1',
                           'payload': {'name': 'x'}}),
            ('unifi_delete', {'resource': 'wlans', 'identifier': '1'}),
            ('unifi_device_command', {'identifier': 'aa:bb', 'action': 'restart'}),
            ('unifi_client_command', {'identifier': 'aa:bb', 'action': 'block-sta'}),
            ('unifi_raw', {'method': 'POST', 'path': 's/default/cmd/devmgr'}),
        ):
            result = self.rpc_call(tool, arguments)
            self.assertTrue(result.get('isError'), tool)
            self.assertIn('read-only', result['content'][0]['text'])

    def test_reads_still_work(self):
        result = self.rpc_call('unifi_registry', {})
        self.assertFalse(result.get('isError'))

    def test_resource_readonly_flag_blocks_writes_without_the_global_switch(self):
        app = make_app(read_only=False)
        session = app.session_create()
        response = app.handle_message(session, {
            'jsonrpc': '2.0', 'id': 1, 'method': 'tools/call',
            'params': {'name': 'unifi_add',
                       'arguments': {'resource': 'sites',
                                     'payload': {'name': 'x'}}},
        })
        result = response['result']
        self.assertTrue(result.get('isError'))
        self.assertIn('read-only', result['content'][0]['text'])


class ControllerConfigTests(unittest.TestCase):
    def test_missing_controller_config_reports_a_tool_error(self):
        app = make_app()
        session = app.session_create()
        response = app.handle_message(session, {
            'jsonrpc': '2.0', 'id': 1, 'method': 'tools/call',
            'params': {'name': 'unifi_describe', 'arguments': {}},
        })
        result = response['result']
        self.assertTrue(result.get('isError'))
        self.assertIn('does-not-exist.json', result['content'][0]['text'])

    def test_site_name_is_validated(self):
        app = make_app()
        session = app.session_create()
        response = app.handle_message(session, {
            'jsonrpc': '2.0', 'id': 1, 'method': 'tools/call',
            'params': {'name': 'unifi_list',
                       'arguments': {'resource': 'devices',
                                     'site': 'bad site'}},
        })
        self.assertEqual(response['error']['code'], -32602)


class StreamableHttpTests(unittest.TestCase):
    def setUp(self):
        self.server = _TestServer()
        self.base = {'Authorization': 'Bearer ' + TOKEN,
                     'Content-Type': 'application/json'}

    def tearDown(self):
        self.server.__exit__()

    def initialize(self):
        response, data = self.server.post('/mcp', {
            'jsonrpc': '2.0', 'id': 1, 'method': 'initialize',
            'params': {'protocolVersion': '2025-06-18',
                       'capabilities': {}, 'clientInfo': {'name': 't', 'version': '1'}},
        }, headers=dict(self.base))
        self.assertEqual(response.status, 200)
        session_id = response.getheader('Mcp-Session-Id')
        self.assertTrue(session_id)
        result = json.loads(data)['result']
        self.assertEqual(result['protocolVersion'], '2025-06-18')
        return session_id

    def test_health_is_open_but_mcp_needs_auth(self):
        response, data = self.server.get(unifi_mcp.HEALTH_PATH)
        self.assertEqual(response.status, 200)
        self.assertTrue(json.loads(data)['ok'])
        response, _ = self.server.post('/mcp', {'jsonrpc': '2.0', 'id': 1,
                                                'method': 'ping'})
        self.assertEqual(response.status, 401)
        bad = dict(self.base)
        bad['Authorization'] = 'Bearer wrong'
        response, _ = self.server.post('/mcp', {'jsonrpc': '2.0', 'id': 1,
                                                'method': 'ping'}, headers=bad)
        self.assertEqual(response.status, 401)

    def test_no_server_without_token_configured(self):
        with _TestServer(token='') as server:
            response, data = server.post('/mcp', {'jsonrpc': '2.0', 'id': 1,
                                                  'method': 'ping'},
                                         headers={'Authorization': 'Bearer x'})
            self.assertEqual(response.status, 503)

    def test_initialize_tools_call_and_session_flow(self):
        session_id = self.initialize()
        headers = dict(self.base)
        headers['Mcp-Session-Id'] = session_id

        response, _ = self.server.post('/mcp', {'jsonrpc': '2.0', 'id': 2,
                                                'method': 'notifications/initialized'},
                                       headers=headers)
        self.assertEqual(response.status, 202)

        response, data = self.server.post('/mcp', {
            'jsonrpc': '2.0', 'id': 3, 'method': 'tools/call',
            'params': {'name': 'unifi_registry', 'arguments': {}},
        }, headers=headers)
        self.assertEqual(response.status, 200)
        result = json.loads(data)['result']
        self.assertIn('devices', result['structuredContent'])

    def test_requests_without_session_are_rejected(self):
        response, _ = self.server.post('/mcp', {'jsonrpc': '2.0', 'id': 1,
                                                'method': 'ping'},
                                       headers=dict(self.base))
        self.assertEqual(response.status, 400)

    def test_unknown_session_is_404(self):
        headers = dict(self.base)
        headers['Mcp-Session-Id'] = 'bogus'
        response, _ = self.server.post('/mcp', {'jsonrpc': '2.0', 'id': 1,
                                                'method': 'ping'}, headers=headers)
        self.assertEqual(response.status, 404)

    def test_delete_terminates_the_session(self):
        session_id = self.initialize()
        headers = dict(self.base)
        headers['Mcp-Session-Id'] = session_id
        response, _ = self.server.post('/mcp', {'jsonrpc': '2.0', 'id': 2,
                                                'method': 'ping'}, headers=headers)
        self.assertEqual(response.status, 200)
        conn = http.client.HTTPConnection('127.0.0.1', self.server.port, timeout=10)
        conn.request('DELETE', '/mcp', headers=headers)
        response = conn.getresponse()
        response.read()
        conn.close()
        self.assertEqual(response.status, 200)
        response, _ = self.server.post('/mcp', {'jsonrpc': '2.0', 'id': 3,
                                                'method': 'ping'}, headers=headers)
        self.assertEqual(response.status, 404)

    def test_get_mcp_is_405(self):
        response, _ = self.server.get('/mcp', headers={'Authorization': 'Bearer ' + TOKEN})
        self.assertEqual(response.status, 405)

    def test_parse_error_is_400(self):
        response, data = self.server.post('/mcp', b'{broken', headers=dict(self.base))
        self.assertEqual(response.status, 400)
        self.assertEqual(json.loads(data)['error']['code'], -32700)


class LegacySseTests(unittest.TestCase):
    def setUp(self):
        self.server = _TestServer()

    def tearDown(self):
        self.server.__exit__()

    def test_sse_handshake_and_round_trip(self):
        conn = http.client.HTTPConnection('127.0.0.1', self.server.port, timeout=10)
        conn.request('GET', '/sse', headers={'Authorization': 'Bearer ' + TOKEN})
        response = conn.getresponse()
        self.assertEqual(response.status, 200)
        self.assertTrue(response.getheader('Content-Type').startswith('text/event-stream'))

        def read_event():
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

        endpoint_event = read_event()
        self.assertEqual(endpoint_event['event'], 'endpoint')
        self.assertIn('/message?sessionId=', endpoint_event['data'])

        # The initialize request travels over POST and its response over SSE.
        message_path = endpoint_event['data']
        conn2 = http.client.HTTPConnection('127.0.0.1', self.server.port, timeout=10)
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

        message_event = read_event()
        self.assertEqual(message_event['event'], 'message')
        payload = json.loads(message_event['data'])
        self.assertEqual(payload['id'], 1)
        self.assertEqual(payload['result']['protocolVersion'], '2024-11-05')

        # Unauthenticated POSTs to the message endpoint are refused.
        conn3 = http.client.HTTPConnection('127.0.0.1', self.server.port, timeout=10)
        conn3.request('POST', '/' + message_path.lstrip('/'),
                      body=json.dumps({'jsonrpc': '2.0', 'id': 2, 'method': 'ping'}),
                      headers={'Content-Type': 'application/json'})
        post_response = conn3.getresponse()
        post_response.read()
        conn3.close()
        self.assertEqual(post_response.status, 401)
        conn.close()

    def test_message_to_unknown_session_is_404(self):
        response, _ = self.server.post('/message?sessionId=nope',
                                       {'jsonrpc': '2.0', 'id': 1, 'method': 'ping'},
                                       headers={'Authorization': 'Bearer ' + TOKEN})
        self.assertEqual(response.status, 404)


class LifecycleTests(unittest.TestCase):
    def test_status_reports_config_shape(self):
        app = make_app()
        self.assertEqual(app.listen, '127.0.0.1')
        self.assertEqual(app.port, 8201)
        self.assertTrue(app.token)

    def test_session_store_round_trip(self):
        app = make_app()
        session = app.session_create(legacy=True)
        self.assertTrue(session.legacy)
        self.assertIs(app.session_get(session.id), session)
        self.assertTrue(app.session_drop(session.id))
        self.assertIsNone(app.session_get(session.id))
        # Dropping puts the close sentinel so a live SSE handler returns.
        self.assertIs(session.queue.get(timeout=1), unifi_mcp.SSE_CLOSE)

    def test_sweeper_drops_stale_sessions(self):
        app = make_app()
        session = app.session_create()
        session.last_seen -= (unifi_mcp.SESSION_TTL + 10)
        with unittest.mock.patch.object(unifi_mcp, 'SESSION_SWEEP', 0.01):
            app.start_sweeper()
            try:
                for _ in range(200):
                    if session.id not in app.sessions:
                        break
                    time.sleep(0.01)
            finally:
                app.stop()
        self.assertNotIn(session.id, app.sessions)


class MalformedRequestTests(unittest.TestCase):
    """Non-dict params and invalid ids must yield clean JSON-RPC errors."""

    def setUp(self):
        self.app = unifi_mcp.McpServer({
            'enabled': True,
            'listen': '127.0.0.1',
            'port': 0,
            'token': TOKEN,
            'controller_config': os.path.join(HERE, 'does-not-exist.json'),
        })
        self.session = self.app.session_create()

    def tearDown(self):
        self.app.stop()

    def test_non_dict_params_is_invalid_request(self):
        response = self.app.handle_message(
            self.session,
            {'jsonrpc': '2.0', 'id': 7, 'method': 'tools/call',
             'params': ['not', 'a', 'dict']})
        self.assertEqual(response['error']['code'], -32602)

    def test_notification_with_request_method_is_silent(self):
        # An id-less message is a notification and must not be answered.
        response = self.app.handle_message(
            self.session,
            {'jsonrpc': '2.0', 'method': 'initialize'})
        self.assertIsNone(response)

    def test_internal_errors_still_answer(self):
        with unittest.mock.patch.object(
                self.app.tools, 'descriptors',
                side_effect=RuntimeError('boom')):
            response = self.app.handle_message(
                self.session,
                {'jsonrpc': '2.0', 'id': 9, 'method': 'tools/list'})
        self.assertEqual(response['error']['code'], -32603)
        self.assertIn('boom', response['error']['message'])


class DaemonLifecycleTests(unittest.TestCase):
    """start/stop/status via the pidfile, exactly what configd calls."""

    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix='unifi-mcp-life-')
        self.script = os.path.join(
            ROOT, 'src', 'opnsense', 'scripts', 'OPNsense', 'UnifiFrontend',
            'unifi_frontend_mcp.py')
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
            [sys.executable, self.script, command, '--config', self.config,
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
        again = self.run_command('start')
        self.assertTrue(again['already_running'])
        stopped = self.run_command('stop')
        self.assertTrue(stopped['stopped'])
        self.assertFalse(os.path.exists(self.pidfile))
        after = self.run_command('status')
        self.assertFalse(after['running'])

    def test_disabled_config_refuses_to_start(self):
        self.write_config(enabled=False)
        result = self.run_command('start')
        self.assertFalse(result['ok'])
        self.assertIn('disabled', result['error'])



if __name__ == '__main__':
    unittest.main(verbosity=2)
