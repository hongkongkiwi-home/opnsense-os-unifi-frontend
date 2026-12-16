#!/usr/bin/env python3
"""Shared fake UniFi controller for the offline suites.

Serves both surfaces the plugin talks to:
  * the classic API (session mode) under /api/..., including the generic
    REST stores the resource registry writes to, and
  * the integration API (api-key mode) under /proxy/network/integration/v1.

test_unifi_api.py and test_unifi_mcp.py both run against this, so the MCP
server is verified through the exact same controller behaviour as the
plugin helper.
"""
import json
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class ControllerState(object):
    def __init__(self):
        self.api_key = 'good-key'
        self.logins = 0
        # Login behaviour: 'ok' (default), 'reject' (401 invalid
        # credentials), 'ban' (429 too many attempts), 'classic_only' (the
        # UniFi OS path answers 401 LoginRequired like a self-hosted auth
        # filter, so only /api/login works) or 'spa_200' (the UniFi OS path
        # answers 200 with the SPA's HTML page).
        self.login_mode = 'ok'
        self.requests = []
        self.wlans = [{'_id': 'w1', 'name': 'home'}]
        self.devices = [{'_id': 'd1', 'name': 'ap-1', 'model': 'U7PG2',
                         'state': 1, 'mac': 'aa:bb:cc:dd:ee:01',
                         'led_override': 'default'}]
        self.sites = [{'name': 'default', 'desc': 'Default'}]
        self.last_write = None
        self.last_query = ''
        self.send_csrf = True
        self.site_settings = [{'_id': 'site-1', 'name': 'default'}]
        # Generic classic-API stores the resource registry writes to.
        self.rest_stores = {
            'firewallgroup': [{'_id': 'fg1', 'name': 'lan-clients',
                                'group_type': 'address-group',
                                'group_members': ['10.0.0.5']}],
            'portforward': [{'_id': 'pf1', 'name': 'web', 'enabled': True,
                             'proto': 'tcp', 'dst': 'any', 'dst_port': '8080',
                             'fwd': '10.0.0.5', 'fwd_port': '80'}],
            'user': [{'_id': 'u1', 'name': 'laptop', 'hostname': 'laptop',
                      'mac': 'aa:bb:cc:00:00:01', 'blocked': False,
                      'use_fixedip': False, 'fixed_ip_addresses': []}],
        }
        self.admins = [{'_id': 'a1', 'name': 'admin', 'email': 'admin@lab.lan',
                        'role': 'superadmin'}]
        self.rogue_aps = [{'ssid': 'nextdoor', 'bssid': 'de:ad:be:ef:00:01',
                           'signal': -70, 'band': '5g', 'security': 'WPA2'}]
        self.daily_stats = [{'xtime': 1700000000, 'wan_rx_bytes': 1000,
                             'wan_tx_bytes': 500, 'num_sta': 3}]
        self.rest_stores['wlangroup'] = [{'_id': 'wg1', 'name': 'Default'}]
        self.rest_stores['routing'] = [{'_id': 'rt1', 'name': 'lab-route',
                                        'enabled': True, 'type': 'static-route',
                                        'static-route_network': '10.9.0.0/24',
                                        'static-route_nexthop': '10.0.0.254',
                                        'static-route_distance': '1',
                                        'static-route_type': 'nexthop-route'}]
        self.rest_stores['dynamicdns'] = [{'_id': 'dd1', 'service': 'dyndns',
                                           'host_name': 'home.example.org',
                                           'server': 'members.dyndns.org',
                                           'interface': 'wan'}]
        self.guests = [{'name': 'phone', 'mac': 'aa:bb:cc:dd:ee:02',
                        'start': 1700000000, 'end': 1700086400,
                        'authorized_by': 'admin'}]
        self.rest_stores['hotspotpackage'] = [
            {'_id': 'hp1', 'name': 'day-pass', 'hours': 24, 'amount': 5,
             'currency': 'USD'}]
        self.rest_stores['hotspotop'] = [
            {'_id': 'ho1', 'name': 'reception', 'x_password': 'op-secret'}]
        self.rest_stores['account'] = [
            {'_id': 'ac1', 'name': 'guest1', 'x_password': 'pw'}]
        self.vouchers = [{'_id': 'v1', 'code': '12345678', 'duration': 480,
                          'quota': 1, 'used': 0, 'note': ''}]
        self.alluser = [{'hostname': 'laptop', 'name': 'laptop',
                         'mac': 'aa:bb:cc:dd:ee:03', 'last_seen': 1700000000,
                         'rx_bytes': 100, 'tx_bytes': 200}]
        self.dpi = [{'cat': 'Streaming', 'apps': ['netflix', 'youtube']}]
        self.settings_sections = [
            {'_id': 'set-snmp', 'key': 'snmp', 'snmp_enabled': False,
             'community': 'public', 'location': '', 'contact': ''},
            {'_id': 'set-ntp', 'key': 'ntp', 'ntp_enabled': False,
             'ntp_servers': []},
            {'_id': 'set-rsyslogd', 'key': 'rsyslogd', 'enabled': False,
             'ip': '', 'contents': []},
            {'_id': 'set-mgmt', 'key': 'mgmt', 'ssh_enabled': True,
             'ssh_port': 22},
            {'_id': 'set-other', 'key': 'other', 'must_survive': True},
        ]
        self.traffic_rules = [{'_id': 'tr1', 'name': 'block-yt',
                               'enabled': True, 'action': 'block',
                               'domains': ['youtube.com']}]
        self.traffic_routes = [{'_id': 'trt1', 'name': 'vpn-route',
                                'enabled': True}]
        self.ap_groups = [{'_id': 'ag1', 'name': 'upstairs',
                           'device_macs': ['aa:bb:cc:dd:ee:01']}]
        self.ap_stats = [{'xtime': 1700000000, 'rx_bytes': 10, 'tx_bytes': 20}]
        self.integration_devices = [{'id': 'd1', 'name': 'ap-1',
                                     'mac': 'aa:bb:cc:dd:ee:01',
                                     'model': 'U7PG2'}]
        self.integration_clients = [{'id': 'c1', 'name': 'phone',
                                     'mac': 'aa:bb:cc:dd:ee:02'}]
        # A 200 that is not the integration API (SPA/proxy), and a redirect
        # instead of a list answer.
        self.integration_html = False
        self.redirect_api = False


class Handler(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def log_message(self, *args):
        pass

    # -- helpers -----------------------------------------------------------
    def _send(self, status, payload, headers=None):
        body = json.dumps(payload).encode('utf-8')
        self.send_response(status)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(body)))
        for key, value in (headers or {}).items():
            self.send_header(key, value)
        self.end_headers()
        self.wfile.write(body)

    def _send_raw(self, status, body, headers=None):
        body = body.encode('utf-8')
        self.send_response(status)
        self.send_header('Content-Length', str(len(body)))
        for key, value in (headers or {}).items():
            self.send_header(key, value)
        self.end_headers()
        self.wfile.write(body)

    def _body(self):
        length = int(self.headers.get('Content-Length') or 0)
        if not length:
            return None
        return json.loads(self.rfile.read(length).decode('utf-8'))

    def _path(self):
        path = self.path.split('?', 1)[0]
        if path.startswith('/proxy/network/api/'):
            path = '/api/' + path[len('/proxy/network/api/'):]
        return path

    def _query(self):
        return self.path.split('?', 1)[1] if '?' in self.path else ''

    def _authorized(self):
        cookie = self.headers.get('Cookie') or ''
        return 'TOKEN=abc' in cookie

    # -- verbs -------------------------------------------------------------
    def do_GET(self):
        self._dispatch('GET')

    def do_POST(self):
        self._dispatch('POST')

    def do_PUT(self):
        self._dispatch('PUT')

    def do_DELETE(self):
        self._dispatch('DELETE')

    def _dispatch(self, method):
        state = self.server.state
        path = self._path()
        body = self._body() if method in ('POST', 'PUT') else None
        state.requests.append((method, path, dict(self.headers)))
        state.last_query = self._query()
        if path.startswith('/proxy/network/integration/v1'):
            if self.headers.get('X-API-KEY') != state.api_key:
                return self._send(401, {'message': 'invalid API key'})
            if state.integration_html:
                return self._send_raw(200, '<!DOCTYPE html><html></html>',
                                      {'Content-Type': 'text/html'})
            if path.endswith('/sites'):
                return self._send(200, {'data': state.sites, 'totalCount': 1})
            if path == '/proxy/network/integration/v1/sites/default/devices':
                return self._send(200, {'data': state.integration_devices,
                                        'totalCount': 1})
            if path == '/proxy/network/integration/v1/sites/default/clients':
                return self._send(200, {'data': state.integration_clients,
                                        'totalCount': 1})
            return self._send(404, {'message': 'not found'})
        if path == '/api/auth/login' and method == 'POST':
            state.logins += 1
            if state.login_mode == 'classic_only':
                return self._send(401, {'meta': {'rc': 'error',
                                                 'msg': 'api.err.LoginRequired'}})
            if state.login_mode == 'cookie_only':
                return self._send_raw(200, '',
                                      {'Set-Cookie': 'TOKEN=abc; Path=/; HttpOnly',
                                       'Content-Type': 'text/plain'})
            if state.login_mode == 'spa_200':
                return self._send_raw(200, '<!DOCTYPE html><html><body>'
                                      '<div id="unifi-network-app-container">'
                                      '</div></body></html>',
                                      {'Content-Type': 'text/html'})
            if state.login_mode == 'ban':
                return self._send(429, {'meta': {'rc': 'error',
                                                 'msg': 'api.err.UserTempBanned'},
                                        'message': 'too many login attempts, '
                                                   'please try again later'})
            if state.login_mode == 'reject' or body != {'username': 'admin',
                                                        'password': 'secret'}:
                return self._send(401, {'meta': {'rc': 'error',
                                                 'msg': 'api.err.InvalidLogin'}})
            headers = {'Set-Cookie': 'TOKEN=abc; Path=/; HttpOnly'}
            if state.send_csrf:
                headers['X-CSRF-Token'] = 'tok-1'
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': []}, headers)
        if path == '/api/login' and method == 'POST':
            state.logins += 1
            if state.login_mode == 'ban':
                return self._send(429, {'meta': {'rc': 'error',
                                                 'msg': 'api.err.UserTempBanned'},
                                        'message': 'too many login attempts, '
                                                   'please try again later'})
            if body != {'username': 'admin', 'password': 'secret'}:
                return self._send(401, {'meta': {'rc': 'error',
                                                 'msg': 'api.err.Invalid'}})
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': []},
                              {'Set-Cookie': 'TOKEN=abc; Path=/; HttpOnly',
                               'X-CSRF-Token': 'tok-1'})
        if not self._authorized():
            return self._send(401, {'meta': {'rc': 'error', 'msg': 'api.err.LoginRequired'}})
        if method != 'GET' and self.headers.get('X-CSRF-Token') != 'tok-1':
            return self._send(403, {'meta': {'rc': 'error', 'msg': 'api.err.InvalidCSRF'}})
        if path == '/api/self/sites':
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': state.sites})
        if path == '/api/s/default/stat/device':
            if state.redirect_api:
                return self._send(302, {},
                                  {'Location': 'https://elsewhere.example/api/device'})
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': state.devices})
        if path == '/api/s/default/stat/health':
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': [
                {'subsystem': 'wan', 'status': 'ok', 'num_adopted': 2}]})
        if path == '/api/s/default/rest/wlanconf':
            if method == 'GET':
                return self._send(200, {'meta': {'rc': 'ok'}, 'data': state.wlans})
            state.last_write = (method, path, body, self.headers.get('X-CSRF-Token'))
            created = dict(body or {}, _id='w2')
            state.wlans.append(created)
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': [created]})
        if path.startswith('/api/s/default/rest/wlanconf/'):
            identifier = path.rsplit('/', 1)[1]
            state.last_write = (method, path, body, self.headers.get('X-CSRF-Token'))
            if method == 'DELETE':
                state.wlans = [w for w in state.wlans if w.get('_id') != identifier]
                return self._send(200, {'meta': {'rc': 'ok'}, 'data': []})
            updated = dict(body or {}, _id=identifier)
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': [updated]})
        # Generic classic REST stores: firewallgroup, portforward, user.
        for store_name, items in state.rest_stores.items():
            base = '/api/s/default/rest/%s' % store_name
            if path == base:
                if method == 'GET':
                    return self._send(200, {'meta': {'rc': 'ok'}, 'data': items})
                state.last_write = (method, path, body, self.headers.get('X-CSRF-Token'))
                created = dict(body or {}, _id=store_name + '-new')
                items.append(created)
                return self._send(200, {'meta': {'rc': 'ok'}, 'data': [created]})
            if path.startswith(base + '/'):
                identifier = path[len(base) + 1:]
                state.last_write = (method, path, body, self.headers.get('X-CSRF-Token'))
                if method == 'DELETE':
                    remaining = [item for item in items
                                 if item.get('_id') != identifier]
                    state.rest_stores[store_name] = remaining
                    return self._send(200, {'meta': {'rc': 'ok'}, 'data': []})
                updated = dict(body or {}, _id=identifier)
                return self._send(200, {'meta': {'rc': 'ok'}, 'data': [updated]})
        if path == '/api/s/default/rest/admin':
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': state.admins})
        if path == '/api/s/default/stat/rogueap':
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': state.rogue_aps})
        if path == '/api/s/default/stat/guest':
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': state.guests})
        if path == '/api/s/default/stat/report/daily.ap':
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': state.ap_stats})
        if path == '/api/s/default/stat/report/daily.gw':
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': state.daily_stats})
        if path == '/api/s/default/stat/sessions':
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': [
                {'start': 1700000000, 'proto_name': 'TCP', 'src_ip': '10.0.0.5',
                 'src_port': 44300, 'dst_ip': '1.2.3.4', 'dst_port': 443,
                 'bytes': 12345}]})
        # v2 AP groups: the v2 root mirrors the classic root and serves
        # the same {data: [...]} envelope.
        if path == '/proxy/network/v2/api/site/default/trafficrules':
            if method == 'GET':
                return self._send(200, state.traffic_rules)
            state.last_write = (method, path, body, self.headers.get('X-CSRF-Token'))
            created = dict(body or {}, _id='tr2')
            state.traffic_rules.append(created)
            return self._send(200, [created])
        if path.startswith('/proxy/network/v2/api/site/default/trafficrules/'):
            identifier = path.rsplit('/', 1)[1]
            state.last_write = (method, path, body, self.headers.get('X-CSRF-Token'))
            if method == 'DELETE':
                state.traffic_rules = [r for r in state.traffic_rules
                                       if r.get('_id') != identifier]
                return self._send(200, [])
            updated = dict(body or {}, _id=identifier)
            return self._send(200, [updated])
        if path == '/proxy/network/v2/api/site/default/trafficroutes':
            if method == 'GET':
                return self._send(200, state.traffic_routes)
            state.last_write = (method, path, body, self.headers.get('X-CSRF-Token'))
            return self._send(200, [dict(body or {}, _id='trt2')])
        if path == '/api/s/default/stat/voucher':
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': state.vouchers})
        if path == '/api/s/default/stat/alluser':
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': state.alluser})
        if path == '/api/s/default/stat/dpi':
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': state.dpi})
        if path == '/api/s/default/rest/device':
            return self._send(404, {'meta': {'rc': 'error', 'msg': 'not found'}})
        if path.startswith('/api/s/default/rest/device/'):
            identifier = path.rsplit('/', 1)[1]
            state.last_write = (method, path, body, self.headers.get('X-CSRF-Token'))
            device = dict(state.devices[0], _id=identifier,
                          port_overrides=(body or {}).get('port_overrides', []))
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': [device]})
        if path.startswith('/api/s/default/set/setting/'):
            key = path.rsplit('/', 1)[1]
            state.last_write = (method, path, body, self.headers.get('X-CSRF-Token'))
            for section in state.settings_sections:
                if section.get('key') == key:
                    section.update(body or {})
                    return self._send(200, {'meta': {'rc': 'ok'}, 'data': [section]})
            return self._send(404, {'meta': {'rc': 'error', 'msg': 'no section'}})
        if path == '/proxy/network/v2/api/site/default/apgroups':
            if method == 'GET':
                return self._send(200, {'meta': {'rc': 'ok'}, 'data': state.ap_groups})
            state.last_write = (method, path, body, self.headers.get('X-CSRF-Token'))
            created = dict(body or {}, _id='ag2')
            state.ap_groups.append(created)
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': [created]})
        if path.startswith('/proxy/network/v2/api/site/default/apgroups/'):
            identifier = path.rsplit('/', 1)[1]
            state.last_write = (method, path, body, self.headers.get('X-CSRF-Token'))
            if method == 'DELETE':
                state.ap_groups = [g for g in state.ap_groups
                                   if g.get('_id') != identifier]
                return self._send(200, {'meta': {'rc': 'ok'}, 'data': []})
            updated = dict(body or {}, _id=identifier)
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': [updated]})
        if path == '/api/s/default/get/setting':
            return self._send(200, {'meta': {'rc': 'ok'},
                                    'data': state.settings_sections})
        if path == '/api/s/default/stat/report/daily.site':
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': state.daily_stats,
                                    'query': self._query()})
        if path == '/api/s/default/get/site':
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': state.site_settings})
        if path == '/api/s/default/set/site':
            state.last_write = (method, path, body, self.headers.get('X-CSRF-Token'))
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': [body]})
        if path.startswith('/api/s/default/cmd/') and len(path.split('/')) == 6:
            state.last_write = (method, path, body, self.headers.get('X-CSRF-Token'))
            return self._send(200, {'meta': {'rc': 'ok'}, 'data': []})
        if path.startswith('/api/s/default/rest/device/'):
            identifier = path.rsplit('/', 1)[1]
            state.last_write = (method, path, body, self.headers.get('X-CSRF-Token'))
            for device in state.devices:
                if device.get('_id') == identifier:
                    device.update(body or {})
                    return self._send(200, {'meta': {'rc': 'ok'}, 'data': [device]})
            return self._send(404, {'meta': {'rc': 'error', 'msg': 'not found'}})
        return self._send(404, {'meta': {'rc': 'error', 'msg': 'not found'}})


def start():
    """Serve the fake controller on 127.0.0.1; returns (server, base_url)."""
    server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    server.state = ControllerState()
    server.daemon_threads = True
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server, 'http://127.0.0.1:%d' % server.server_address[1]


class ControllerTestCase(unittest.TestCase):
    """Base class wiring a fake controller into every test."""

    def setUp(self):
        self.server, self.base = start()
        self.state_dir = None

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()
