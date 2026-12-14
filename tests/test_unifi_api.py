#!/usr/bin/env python3
"""Tests for the UniFi API helper. Run: python3 tests/test_unifi_api.py"""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
SCRIPT = os.path.join(ROOT, 'src', 'opnsense', 'scripts', 'OPNsense', 'UnifiFrontend', 'unifi_api.py')
sys.path.insert(0, os.path.dirname(SCRIPT))

import unifi_api  # noqa: E402


sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from fake_controller import ControllerTestCase as FakeControllerTestCase  # noqa: E402


class ControllerTestCase(FakeControllerTestCase):
    def setUp(self):
        super().setUp()
        self.state_dir = tempfile.mkdtemp(prefix='unifi-state-')

    def tearDown(self):
        shutil.rmtree(self.state_dir, ignore_errors=True)
        super().tearDown()

    def config(self, **overrides):
        config = {
            'url': self.base,
            'site': 'default',
            'api_key': '',
            'username': 'admin',
            'password': 'secret',
            'controller_type': 'auto',
            'verify_tls': True,
        }
        config.update(overrides)
        return config

    def client(self, **overrides):
        return unifi_api.UnifiClient(self.config(**overrides), state_dir=self.state_dir)

    def write_config(self, **overrides):
        path = os.path.join(self.state_dir, 'config.json')
        with open(path, 'w') as handle:
            json.dump(self.config(**overrides), handle)
        return path


class AuthTests(ControllerTestCase):
    def test_api_key_is_preferred(self):
        client = self.client(api_key='good-key')
        report = client.describe()
        self.assertEqual(report['mode'], 'api-key')
        self.assertEqual(report['api_root'], self.base + '/proxy/network/integration/v1')
        self.assertEqual(self.server.state.logins, 0)

    def test_bad_key_falls_back_to_session(self):
        client = self.client(api_key='wrong-key')
        report = client.describe()
        self.assertEqual(report['mode'], 'session')
        self.assertEqual(self.server.state.logins, 1)
        self.assertIn('TOKEN', client.cookies)

    def test_bad_key_without_account_raises(self):
        client = self.client(api_key='wrong-key', username='', password='')
        with self.assertRaises(unifi_api.UnifiError) as caught:
            client.describe()
        self.assertEqual(caught.exception.status, 401)

    def test_no_auth_material_raises(self):
        client = self.client(api_key='', username='', password='')
        with self.assertRaises(unifi_api.UnifiError):
            client.describe()

    def test_disabled_integration_refuses_every_request(self):
        """general.enabled=0 must gate the helper before it contacts anything."""
        client = self.client(enabled=False)
        for call in (client.describe, client.health,
                     lambda: client.resource_list('devices')):
            with self.assertRaises(unifi_api.UnifiError) as caught:
                call()
            self.assertIn('disabled', str(caught.exception))
        self.assertEqual(self.server.state.logins, 0, 'no controller contact')

    def test_controller_arrays_do_not_crash_the_helper(self):
        """A controller answering a bare JSON array must still yield data."""
        client = self.client()
        client.connect()
        client.api_root = self.base + '/proxy/network'
        client.get = lambda path: [{'_id': 'a'}, {'_id': 'b'}]
        self.assertEqual(client.resource_list('devices'), [{'_id': 'a'}, {'_id': 'b'}])

    def test_session_is_cached_across_processes(self):
        first = self.client()
        first.describe()
        self.assertEqual(self.server.state.logins, 1)

        second = unifi_api.UnifiClient(self.config(), state_dir=self.state_dir)
        report = second.describe()
        self.assertEqual(report['mode'], 'session')
        self.assertEqual(self.server.state.logins, 1, 'cached session should avoid a new login')

    def test_session_is_cached_without_a_csrf_token(self):
        self.server.state.send_csrf = False
        first = self.client()
        self.assertEqual(first.describe()['mode'], 'session')
        second = unifi_api.UnifiClient(self.config(), state_dir=self.state_dir)
        second.describe()
        self.assertEqual(self.server.state.logins, 1)

    def test_session_file_is_private(self):
        self.client().describe()
        files = [f for f in os.listdir(self.state_dir) if f.startswith('session-')]
        self.assertEqual(len(files), 1)
        mode = os.stat(os.path.join(self.state_dir, files[0])).st_mode & 0o777
        self.assertEqual(mode, 0o600)

    def test_stale_session_triggers_relogin(self):
        self.client().describe()
        path = [f for f in os.listdir(self.state_dir) if f.startswith('session-')][0]
        full = os.path.join(self.state_dir, path)
        with open(full) as handle:
            state = json.load(handle)
        state['created'] = 0
        with open(full, 'w') as handle:
            json.dump(state, handle)
        unifi_api.UnifiClient(self.config(), state_dir=self.state_dir).describe()
        self.assertEqual(self.server.state.logins, 2)


class ResourceTests(ControllerTestCase):
    def test_list_devices(self):
        devices = self.client().resource_list('devices')
        self.assertEqual(devices[0]['name'], 'ap-1')

    def test_registry_exposes_columns(self):
        registry = unifi_api.registry()
        self.assertIn('wlans', registry)
        self.assertTrue(registry['devices']['readonly'])
        self.assertFalse(registry['wlans']['readonly'])
        keys = [column['key'] for column in registry['wlans']['columns']]
        self.assertIn('name', keys)

    def test_create_wlan_sends_csrf(self):
        client = self.client()
        client.resource_add('wlans', {'name': 'guest', 'enabled': True})
        method, path, body, token = self.server.state.last_write
        self.assertEqual(method, 'POST')
        self.assertEqual(path, '/api/s/default/rest/wlanconf')
        self.assertEqual(body['name'], 'guest')
        self.assertEqual(token, 'tok-1')

    def test_update_wlan_targets_identifier(self):
        client = self.client()
        client.resource_set('wlans', 'w1', {'name': 'renamed'})
        method, path, body, _ = self.server.state.last_write
        self.assertEqual(method, 'PUT')
        self.assertEqual(path, '/api/s/default/rest/wlanconf/w1')
        self.assertEqual(body['_id'], 'w1')

    def test_delete_wlan(self):
        client = self.client()
        client.resource_delete('wlans', 'w1')
        self.assertEqual(self.server.state.last_write[0], 'DELETE')
        self.assertEqual(self.server.state.wlans, [])

    def test_readonly_resource_rejects_writes(self):
        client = self.client()
        with self.assertRaises(unifi_api.UnifiError):
            client.resource_add('devices', {'name': 'nope'})

    def test_unknown_resource(self):
        with self.assertRaises(unifi_api.UnifiError):
            self.client().resource_list('nope')

    def test_site_settings_round_trip(self):
        client = self.client()
        settings = client.resource_list('site_settings')
        self.assertEqual(settings[0]['name'], 'default')
        client.resource_set('site_settings', 'site-1', {'name': 'default', 'desc': 'lab'})
        method, path, body, _ = self.server.state.last_write
        self.assertEqual(method, 'PUT')
        self.assertEqual(path, '/api/s/default/set/site')
        self.assertEqual(body['_id'], 'site-1')

    def test_client_command(self):
        client = self.client()
        client.client_command('aa:bb:cc:dd:ee:ff', 'block-sta')
        self.assertEqual(self.server.state.last_write[1], '/api/s/default/cmd/stamgr')

    def test_health(self):
        health = self.client().health()
        self.assertEqual(health[0]['subsystem'], 'wan')


class RawTests(ControllerTestCase):
    def test_relative_path_allowed(self):
        data = self.client().raw('GET', 's/default/stat/health')
        self.assertEqual(data['data'][0]['status'], 'ok')

    def test_controller_absolute_path_allowed(self):
        data = self.client().raw('GET', 'api/s/default/stat/health')
        self.assertEqual(data['data'][0]['status'], 'ok')

    def test_traversal_rejected(self):
        with self.assertRaises(unifi_api.UnifiError):
            self.client().raw('GET', 's/default/../../etc/passwd')

    def test_unknown_path_propagates_error(self):
        with self.assertRaises(unifi_api.UnifiError) as caught:
            self.client().raw('GET', 's/default/nope')
        self.assertEqual(caught.exception.status, 404)

    def test_absolute_url_rejected(self):
        with self.assertRaises(unifi_api.UnifiError):
            self.client().raw('GET', 'https://example.com/api/sites')

    def test_login_endpoint_rejected(self):
        with self.assertRaises(unifi_api.UnifiError):
            self.client().raw('POST', 'api/login', {'username': 'x'})


class CliTests(ControllerTestCase):
    def run_cli(self, *args):
        return subprocess.run(
            [sys.executable, SCRIPT, '--config', self.write_config(),
             '--state-dir', self.state_dir] + list(args),
            capture_output=True, text=True, timeout=60)

    def test_list_devices_cli(self):
        result = self.run_cli('list', 'devices')
        self.assertEqual(result.returncode, 0, result.stderr)
        payload = json.loads(result.stdout)
        self.assertTrue(payload['ok'])
        self.assertEqual(payload['data'][0]['name'], 'ap-1')

    def test_failure_is_json_and_exit_zero(self):
        # configd script_output actions swallow stdout when the command
        # exits nonzero, so every failure must answer with an envelope on
        # stdout and a zero exit; the envelope's ok:false carries the error.
        result = self.run_cli('list', 'nope')
        self.assertEqual(result.returncode, 0)
        payload = json.loads(result.stdout)
        self.assertFalse(payload['ok'])
        self.assertIn('unknown resource', payload['error'])

    def test_resources_cli(self):
        result = self.run_cli('resources')
        payload = json.loads(result.stdout)
        self.assertIn('firewall_rules', payload['data'])
        self.assertIn('known_clients', payload['data'])


class RegistryCoverageTests(ControllerTestCase):
    def test_new_resources_are_listed(self):
        registry = unifi_api.registry()
        for name in ('firewall_groups', 'port_forwards', 'known_clients',
                     'admins', 'rogue_aps', 'site_stats_daily'):
            self.assertIn(name, registry)

    def test_firewall_groups_crud(self):
        client = self.client()
        client.resource_add('firewall_groups',
                            {'name': 'iot', 'group_type': 'address-group'})
        method, path, body, _ = self.server.state.last_write
        self.assertEqual((method, path),
                         ('POST', '/api/s/default/rest/firewallgroup'))
        self.assertEqual(body['name'], 'iot')
        client.resource_set('firewall_groups', 'fg1', {'name': 'renamed'})
        method, path, body, _ = self.server.state.last_write
        self.assertEqual((method, path),
                         ('PUT', '/api/s/default/rest/firewallgroup/fg1'))
        self.assertEqual(body['_id'], 'fg1')
        client.resource_delete('firewall_groups', 'fg1')
        self.assertEqual(self.server.state.last_write[0], 'DELETE')

    def test_port_forwards_and_known_clients_list(self):
        client = self.client()
        self.assertEqual(client.resource_list('port_forwards')[0]['name'], 'web')
        self.assertEqual(client.resource_list('known_clients')[0]['mac'],
                         'aa:bb:cc:00:00:01')

    def test_readonly_inventory_resources(self):
        client = self.client()
        self.assertEqual(client.resource_list('admins')[0]['role'], 'superadmin')
        self.assertEqual(client.resource_list('rogue_aps')[0]['ssid'], 'nextdoor')
        self.assertEqual(client.resource_list('sessions')[0]['bytes'], 12345)
        self.assertEqual(client.resource_list('system_settings')[0]['key'],
                         'snmp')
        with self.assertRaises(unifi_api.UnifiError):
            client.resource_add('admins', {'name': 'nope'})

    def test_daily_stats_use_a_timespan_query(self):
        data = self.client().resource_list('site_stats_daily')
        self.assertEqual(data[0]['num_sta'], 3)
        query = self.server.state.last_query
        self.assertIn('start=', query)
        self.assertIn('end=', query)

    def test_new_coverage_resources(self):
        client = self.client()
        self.assertEqual(client.resource_list('wlan_groups')[0]['name'], 'Default')
        routes = client.resource_list('static_routes')
        self.assertEqual(routes[0]['static-route_nexthop'], '10.0.0.254')
        client.resource_add('static_routes', {'name': 'x'})
        method, path, body, _ = self.server.state.last_write
        self.assertEqual(path, '/api/s/default/rest/routing')
        self.assertEqual(client.resource_list('dynamic_dns')[0]['host_name'],
                         'home.example.org')
        guests = client.resource_list('guests')
        self.assertEqual(guests[0]['mac'], 'aa:bb:cc:dd:ee:02')
        self.assertEqual(client.resource_list('ap_stats_daily')[0]['tx_bytes'], 20)
        self.assertEqual(client.resource_list('gateway_stats_daily')[0]['wan_rx_bytes'],
                         1000)
        with self.assertRaises(unifi_api.UnifiError):
            client.resource_add('guests', {})

    def test_v2_ap_groups_crud(self):
        client = self.client()
        groups = client.resource_list('ap_groups')
        self.assertEqual(groups[0]['name'], 'upstairs')
        client.resource_add('ap_groups', {'name': 'downstairs'})
        method, path, body, _ = self.server.state.last_write
        self.assertEqual(path, '/proxy/network/v2/api/site/default/apgroups')
        client.resource_set('ap_groups', 'ag1', {'name': 'renamed'})
        client.resource_delete('ap_groups', 'ag1')
        self.assertEqual(self.server.state.last_write[0], 'DELETE')

    def test_traffic_rules_crud_on_v2(self):
        client = self.client()
        rules = client.resource_list('traffic_rules')
        self.assertEqual(rules[0]['name'], 'block-yt')
        self.assertEqual(rules[0]['domains'], ['youtube.com'])
        client.resource_add('traffic_rules', {'name': 'x', 'action': 'block'})
        method, path, body, _ = self.server.state.last_write
        self.assertEqual(
            path, '/proxy/network/v2/api/site/default/trafficrules')
        client.resource_delete('traffic_rules', 'tr1')
        self.assertEqual(self.server.state.last_write[0], 'DELETE')

    def test_traffic_routes_list(self):
        client = self.client()
        self.assertEqual(client.resource_list('traffic_routes')[0]['name'],
                         'vpn-route')

    def test_hotspot_collections(self):
        client = self.client()
        self.assertEqual(
            client.resource_list('hotspot_packages')[0]['name'], 'day-pass')
        self.assertEqual(
            client.resource_list('hotspot_operators')[0]['name'], 'reception')
        self.assertEqual(
            client.resource_list('hotspot_accounts')[0]['name'], 'guest1')
        with self.assertRaises(unifi_api.UnifiError):
            client.resource_add('vouchers', {})

    def test_client_history_dpi_vouchers(self):
        client = self.client()
        self.assertEqual(client.resource_list('client_history')[0]['hostname'],
                         'laptop')
        self.assertEqual(client.resource_list('dpi_stats')[0]['cat'],
                         'Streaming')
        self.assertEqual(client.resource_list('vouchers')[0]['code'],
                         '12345678')

    def test_settings_writes_are_read_modify_write(self):
        client = self.client()
        snmp = client.resource_list('snmp_settings')
        self.assertEqual(len(snmp), 1)
        client.resource_set('snmp_settings', 'set-snmp',
                            {'snmp_enabled': True, 'location': 'rack'})
        method, path, body, _ = self.server.state.last_write
        self.assertEqual(path, '/api/s/default/set/setting/snmp')
        self.assertTrue(body['snmp_enabled'])
        # the merge must preserve fields the plugin does not model
        self.assertEqual(body.get('contact'), '')
        # an unrelated section is untouched by the write itself
        other = client.resource_list('mgmt_settings')
        self.assertEqual(other[0]['ssh_port'], 22)

    def test_manager_commands_are_whitelisted(self):
        client = self.client()
        client.manager_command('evtmgr', 'archive-all-alarms')
        method, path, body, _ = self.server.state.last_write
        self.assertEqual(path, '/api/s/default/cmd/evtmgr')
        self.assertEqual(body['cmd'], 'archive-all-alarms')
        client.manager_command('hotspot', 'create-voucher',
                               {'count': 1, 'minutes': 60})
        self.assertEqual(self.server.state.last_write[2]['minutes'], 60)
        with self.assertRaises(unifi_api.UnifiError):
            client.manager_command('notamanager', 'x')

    def test_port_overrides_validate_and_put(self):
        client = self.client()
        client.set_port_overrides('d1', [{'port_idx': 1, 'poe_mode': 'off'}])
        method, path, body, _ = self.server.state.last_write
        self.assertEqual(method, 'PUT')
        self.assertEqual(body['port_overrides'][0]['port_idx'], 1)
        with self.assertRaises(unifi_api.UnifiError):
            client.set_port_overrides('d1', [{'poe_mode': 'off'}])
        with self.assertRaises(unifi_api.UnifiError):
            client.set_port_overrides('d1', {'port_idx': 1})

    def test_unauthorize_guest_command(self):
        client = self.client()
        client.client_command('aa:bb:cc:dd:ee:02', 'unauthorize-guest')
        self.assertEqual(self.server.state.last_write[2]['cmd'], 'unauthorize-guest')
        client.device_command('d1', 'force-provision')
        self.assertEqual(self.server.state.last_write[2]['cmd'], 'force-provision')

    def test_api_key_mode_reads_integration_inventory(self):
        client = self.client(api_key='good-key', username='', password='')
        devices = client.resource_list('devices')
        self.assertEqual(devices[0]['name'], 'ap-1')
        clients = client.resource_list('clients')
        self.assertEqual(clients[0]['name'], 'phone')
        self.assertEqual(client.resource_list('sites')[0]['name'], 'default')

    def test_api_key_mode_rejects_classic_only_resources(self):
        client = self.client(api_key='good-key', username='', password='')
        with self.assertRaises(unifi_api.UnifiError) as caught:
            client.resource_list('wlans')
        self.assertIn('classic API', str(caught.exception))
        with self.assertRaises(unifi_api.UnifiError):
            client.health()
        with self.assertRaises(unifi_api.UnifiError):
            client.device_command('d1', 'restart')

    def test_extended_device_and_client_commands(self):
        client = self.client()
        # d1 is an _id; the helper must resolve it to the device MAC for
        # cmd/devmgr.
        client.device_command('d1', 'speedtest')
        self.assertEqual(self.server.state.last_write[2]['mac'],
                         'aa:bb:cc:dd:ee:01')
        self.assertEqual(self.server.state.last_write[1], '/api/s/default/cmd/devmgr')
        client.device_command('d1', 'force-adopt')
        client.client_command('aa:bb:cc:dd:ee:ff', 'authorize-guest')
        self.assertEqual(self.server.state.last_write[2]['minutes'], 480)
        client.client_command('aa:bb:cc:dd:ee:ff', 'authorize-guest', 30)
        self.assertEqual(self.server.state.last_write[2]['minutes'], 30)
        with self.assertRaises(unifi_api.UnifiError):
            client.client_command('aa:bb:cc:dd:ee:ff', 'explode')
    def test_device_led_override(self):
        client = self.client()
        # The LED override PUTs to the REST device store, keyed on _id.
        client.device_command('d1', 'led-off')
        self.assertEqual(self.server.state.last_write[1],
                         '/api/s/default/rest/device/d1')
        self.assertEqual(self.server.state.last_write[2],
                         {'led_override': 'off'})
        # A MAC-shaped identifier resolves to the device _id first.
        client.device_command('aa:bb:cc:dd:ee:01', 'led-on')
        self.assertEqual(self.server.state.last_write[1],
                         '/api/s/default/rest/device/d1')
        self.assertEqual(self.server.state.last_write[2],
                         {'led_override': 'on'})
        client.device_command('d1', 'led-default')
        self.assertEqual(self.server.state.last_write[2],
                         {'led_override': 'default'})
        with self.assertRaises(unifi_api.UnifiError):
            client.device_command('d1', 'led-bogus')
    def test_device_led_requires_classic_api(self):
        client = self.client(api_key='good-key', username='', password='')
        with self.assertRaises(unifi_api.UnifiError) as caught:
            client.device_command('d1', 'led-off')
        self.assertIn('classic API', str(caught.exception))



if __name__ == '__main__':
    unittest.main(verbosity=2)
