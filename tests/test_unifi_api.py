#!/usr/bin/env python3
"""Tests for the UniFi API helper (unifi-frontend-api, Rust).

The helper is a compiled binary driven exactly the way configd drives it:
one JSON envelope on stdout, exit 0 for both outcomes. Every behavioral
guarantee the PHP layer relies on is asserted through the CLI surface plus
the fake controller's request log and the state-dir files.

Run: python3 tests/test_unifi_api.py  (dev-check.sh stages the binary first)
"""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
STAGED = os.path.join(ROOT, 'src', 'opnsense', 'scripts', 'OPNsense', 'UnifiFrontend',
                      'unifi-frontend-api')
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from fake_controller import ControllerTestCase as FakeControllerTestCase  # noqa: E402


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
        'helper binary %s not found; run ./scripts/dev-check.sh first' % name)


class ControllerTestCase(FakeControllerTestCase):
    def setUp(self):
        super().setUp()
        self.state_dir = tempfile.mkdtemp(prefix='unifi-state-')
        self.binary = find_binary('unifi-frontend-api')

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

    def write_config(self, **overrides):
        path = os.path.join(self.state_dir, 'config.json')
        with open(path, 'w') as handle:
            json.dump(self.config(**overrides), handle)
        return path

    def run_cli(self, *args, **overrides):
        config_path = overrides.pop('config_path', None) or self.write_config(**overrides)
        result = subprocess.run(
            [self.binary, '--config', config_path,
             '--state-dir', self.state_dir] + list(args),
            capture_output=True, text=True, timeout=60)
        payload = json.loads(result.stdout) if result.stdout else {}
        return result.returncode, payload, result.stderr

    def guard_files(self):
        """Guard records only: the .lock file carries no state."""
        return [f for f in os.listdir(self.state_dir)
                if f.startswith('login-guard-') and f.endswith('.json')]


class AuthTests(ControllerTestCase):
    def describe(self, **overrides):
        _, payload, _ = self.run_cli('describe', **overrides)
        return payload

    def session_file(self):
        files = [f for f in os.listdir(self.state_dir) if f.startswith('session-')]
        return os.path.join(self.state_dir, files[0]) if files else None

    def test_api_key_is_preferred(self):
        code, payload, _ = self.run_cli('describe', api_key='good-key')
        self.assertEqual(code, 0)
        self.assertTrue(payload['ok'])
        self.assertEqual(payload['data']['mode'], 'api-key')
        self.assertEqual(payload['data']['api_root'],
                         self.base + '/proxy/network/integration/v1')
        self.assertEqual(self.server.state.logins, 0)

    def test_bad_key_falls_back_to_session(self):
        code, payload, _ = self.run_cli('describe', api_key='wrong-key')
        self.assertTrue(payload['ok'])
        self.assertEqual(payload['data']['mode'], 'session')
        self.assertEqual(self.server.state.logins, 1)
        with open(self.session_file()) as handle:
            state = json.load(handle)
        self.assertIn('TOKEN', state['cookies'])
        self.assertEqual(state['cookies']['TOKEN'], 'abc')

    def test_bad_key_without_account_raises(self):
        code, payload, _ = self.run_cli('describe', api_key='wrong-key',
                                        username='', password='')
        self.assertFalse(payload['ok'])
        self.assertEqual(payload['status'], 401)

    def test_no_auth_material_raises(self):
        _, payload, _ = self.run_cli('describe', api_key='', username='', password='')
        self.assertFalse(payload['ok'])
        self.assertIn('no usable authentication', payload['error'])

    def test_disabled_integration_refuses_every_request(self):
        """general.enabled=0 must gate the helper before it contacts anything."""
        for command in (['describe'], ['health'], ['list', 'devices']):
            _, payload, _ = self.run_cli(*command, enabled=False)
            self.assertFalse(payload['ok'])
            self.assertIn('disabled', payload['error'])
        self.assertEqual(self.server.state.logins, 0, 'no controller contact')

    def test_controller_arrays_do_not_crash_the_helper(self):
        """The traffic_rules store answers a bare JSON array; listing must
        still yield rows."""
        _, payload, _ = self.run_cli('list', 'traffic_rules')
        self.assertTrue(payload['ok'])
        self.assertEqual(payload['data'][0]['name'], 'block-yt')

    def test_session_is_cached_across_processes(self):
        self.describe()
        self.assertEqual(self.server.state.logins, 1)
        self.describe()
        self.assertEqual(self.server.state.logins, 1,
                         'cached session should avoid a new login')

    def test_session_is_cached_without_a_csrf_token(self):
        self.server.state.send_csrf = False
        self.describe()
        self.describe()
        self.assertEqual(self.server.state.logins, 1)

    def test_session_file_is_private(self):
        self.describe()
        files = self.session_file()
        self.assertIsNotNone(files)
        mode = os.stat(files).st_mode & 0o777
        self.assertEqual(mode, 0o600)

    def test_stale_session_triggers_relogin(self):
        self.describe()
        with open(self.session_file()) as handle:
            state = json.load(handle)
        state['created'] = 0
        with open(self.session_file(), 'w') as handle:
            json.dump(state, handle)
        self.describe()
        self.assertEqual(self.server.state.logins, 2)


class LoginGuardTests(ControllerTestCase):
    """Wrong credentials must not hammer the controller into a ban."""

    def login_requests(self):
        return [r for r in self.server.state.requests
                if r[1] == '/api/auth/login']

    def login_paths(self):
        return [r[1] for r in self.server.state.requests
                if r[1] in ('/api/auth/login', '/api/login')]

    def guard_file(self):
        files = self.guard_files()
        return os.path.join(self.state_dir, files[0]) if files else None

    def session_file(self):
        files = [f for f in os.listdir(self.state_dir) if f.startswith('session-')]
        return os.path.join(self.state_dir, files[0]) if files else None

    def wrong(self, **overrides):
        overrides.setdefault('password', 'wrong')
        code, payload, _ = self.run_cli('describe', **overrides)
        return payload

    def test_guard_trips_after_repeated_rejections(self):
        self.server.state.login_mode = 'reject'
        for _ in range(3):
            payload = self.wrong()
            self.assertFalse(payload['ok'])
            self.assertEqual(payload['status'], 401)
        attempts = self.server.state.logins
        # Tripped: further calls make zero controller contact.
        payload = self.wrong()
        self.assertFalse(payload['ok'])
        self.assertEqual(payload['status'], 423)
        self.assertIn('login paused', payload['error'])
        self.assertEqual(self.server.state.logins, attempts, 'no contact while tripped')

    def test_rejection_tries_one_login_path_not_two(self):
        self.server.state.login_mode = 'reject'
        self.wrong()
        self.assertEqual(len(self.login_requests()), 1,
                         'a credential rejection must not fall through to /api/login')

    def test_rejected_credentials_point_at_a_local_account(self):
        """The controller's api.err.Invalid is also what a cloud/SSO
        account produces, so the error must say a local admin is required."""
        self.server.state.login_mode = 'reject'
        _, payload, _ = self.run_cli('describe')
        self.assertFalse(payload['ok'])
        self.assertIn('local UniFi admin account', payload['error'])

    def test_auth_filter_401_falls_through_to_the_classic_login(self):
        """Self-hosted controllers answer /api/auth/login with the auth
        filter's 401 LoginRequired. That is not a rejected password, so the
        classic /api/login must still be tried and used."""
        self.server.state.login_mode = 'classic_only'
        _, payload, _ = self.run_cli('describe')
        self.assertTrue(payload['ok'], payload)
        self.assertEqual(payload['data']['mode'], 'session')
        self.assertEqual(payload['data']['api_root'], self.base + '/api')
        self.assertEqual(self.login_paths(), ['/api/auth/login', '/api/login'])
        self.assertEqual(payload['data']['login_guard']['fail_count'], 0)

    def test_login_with_only_a_cookie_is_accepted(self):
        """Set-Cookie is carried in its own field, not headers; a login that
        hands out only a cookie is still a working login."""
        self.server.state.login_mode = 'cookie_only'
        _, payload, _ = self.run_cli('describe')
        self.assertTrue(payload['ok'], payload)
        self.assertEqual(payload['data']['mode'], 'session')

    def test_api_key_probe_rejects_a_html_200(self):
        """A proxy or the SPA can answer the integration probe with 200 and
        HTML; that must not pin api-key mode when a local account works."""
        self.server.state.integration_html = True
        _, payload, _ = self.run_cli('describe', api_key='good-key')
        self.assertTrue(payload['ok'], payload)
        self.assertEqual(payload['data']['mode'], 'session')
        # Without a local account the probe failure is the error to report.
        # A fresh state dir: the cached session from the first call would
        # otherwise answer the probe and hide the failure.
        self.state_dir = tempfile.mkdtemp(prefix='unifi-state-')
        self.addCleanup(shutil.rmtree, self.state_dir, True)
        _, payload, _ = self.run_cli('describe', api_key='good-key',
                                     username='', password='')
        self.assertFalse(payload['ok'])
        # The next candidate answers 401, so the reported error is the
        # key/permission hint; the point is that the HTML 200 never became a
        # working api-key session.
        self.assertIn('API key', payload['error'])

    def test_spa_html_200_is_not_a_login(self):
        """The SPA answers unknown paths with 200 and HTML. Accepting that
        as a login used to resolve the wrong API root."""
        self.server.state.login_mode = 'spa_200'
        _, payload, _ = self.run_cli('describe')
        self.assertTrue(payload['ok'], payload)
        self.assertEqual(payload['data']['api_root'], self.base + '/api')
        self.assertEqual(self.login_paths(), ['/api/auth/login', '/api/login'])

    def test_password_change_allows_exactly_one_retry(self):
        self.server.state.login_mode = 'reject'
        for _ in range(3):
            self.wrong()
        tripped = self.server.state.logins
        # A new fingerprint (changed password) is allowed one fresh attempt.
        payload = self.wrong(password='wrong2')
        self.assertEqual(payload['status'], 401)
        self.assertEqual(self.server.state.logins, tripped + 1)
        # The new credential set counts from zero: it takes three fresh
        # rejections to trip again, then contact stops.
        for _ in range(2):
            self.wrong(password='wrong2')
        self.assertEqual(self.server.state.logins, tripped + 3)
        payload = self.wrong(password='wrong2')
        self.assertEqual(payload['status'], 423)
        self.assertEqual(self.server.state.logins, tripped + 3)

    def test_success_clears_the_guard(self):
        self.server.state.login_mode = 'reject'
        self.wrong()
        self.server.state.login_mode = 'ok'
        _, payload, _ = self.run_cli('describe')
        self.assertTrue(payload['ok'])
        self.assertEqual(payload['data']['mode'], 'session')
        self.assertEqual(payload['data']['login_guard']['fail_count'], 0)
        self.assertFalse(payload['data']['login_guard']['tripped'])
        files = [f for f in os.listdir(self.state_dir)
                 if f.startswith('login-guard-') and f.endswith('.json')]
        self.assertEqual(files, [], 'a successful login clears the guard')

    def test_guard_file_is_private(self):
        self.server.state.login_mode = 'reject'
        self.wrong()
        mode = os.stat(self.guard_file()).st_mode & 0o777
        self.assertEqual(mode, 0o600)

    def test_controller_ban_pauses_without_counting_failures(self):
        self.server.state.login_mode = 'ban'
        payload = self.wrong()
        self.assertEqual(payload['status'], 429)
        # The cooldown pauses the next poll: one login, no more.
        payload = self.wrong()
        self.assertEqual(payload['status'], 429)
        self.assertIn('temporarily refusing', payload['error'])
        self.assertEqual(self.server.state.logins, 1)
        # Expiring the cooldown allows exactly one more attempt.
        with open(self.guard_file()) as handle:
            entry = json.load(handle)
        entry['cooldown_until'] = 0
        with open(self.guard_file(), 'w') as handle:
            json.dump(entry, handle)
        payload = self.wrong()
        self.assertEqual(payload['status'], 429)
        self.assertEqual(self.server.state.logins, 2)

    def test_force_login_bypasses_a_tripped_guard_once(self):
        self.server.state.login_mode = 'reject'
        for _ in range(3):
            self.wrong()
        tripped = self.server.state.logins
        _, payload, _ = self.run_cli('--force-login', 'describe', password='wrong')
        self.assertEqual(payload['status'], 401, 'force attempts the login')
        self.assertEqual(self.server.state.logins, tripped + 1)
        # The forced failure counts: the guard stays tripped without force.
        payload = self.wrong()
        self.assertEqual(payload['status'], 423)

    def test_force_login_succeeds_and_clears_the_guard(self):
        self.server.state.login_mode = 'reject'
        for _ in range(3):
            self.wrong()
        self.server.state.login_mode = 'ok'
        self.run_cli('--force-login', 'describe')
        self.assertEqual(self.server.state.logins, 4)
        # Expire the cached session so the next call must log in again: the
        # guard is cleared, so even wrong credentials get a fresh attempt.
        with open(self.session_file()) as handle:
            state = json.load(handle)
        state['created'] = 0
        with open(self.session_file(), 'w') as handle:
            json.dump(state, handle)
        payload = self.wrong()
        self.assertEqual(payload['status'], 401, 'guard cleared, fresh attempt allowed')

    def test_describe_reports_the_guard(self):
        self.server.state.login_mode = 'reject'
        self.wrong()
        # describe() raises while the login itself fails; read the guard
        # state from the persisted breaker file instead.
        with open(self.guard_file()) as handle:
            entry = json.load(handle)
        self.assertEqual(entry['fail_count'], 1)
        self.assertNotIn('tripped', entry, 'one rejection does not trip the guard')
        self.assertEqual(self.server.state.logins, 1)

    def test_cli_reports_a_tripped_guard_and_force_retries(self):
        self.server.state.login_mode = 'reject'
        for _ in range(3):
            self.wrong()
        payload = self.wrong()
        self.assertFalse(payload['ok'])
        self.assertIn('login paused', payload['error'])
        self.assertEqual(payload['status'], 423)
        _, forced, _ = self.run_cli('--force-login', 'describe', password='wrong')
        self.assertFalse(forced['ok'])
        self.assertEqual(forced['status'], 401, 'forced attempt reached the controller')


class ResourceTests(ControllerTestCase):
    def test_list_devices(self):
        _, payload, _ = self.run_cli('list', 'devices')
        self.assertEqual(payload['data'][0]['name'], 'ap-1')

    def test_registry_exposes_columns(self):
        _, payload, _ = self.run_cli('resources')
        registry = payload['data']
        self.assertIn('wlans', registry)
        self.assertTrue(registry['devices']['readonly'])
        self.assertFalse(registry['wlans']['readonly'])
        keys = [column['key'] for column in registry['wlans']['columns']]
        self.assertIn('name', keys)

    def test_create_wlan_sends_csrf(self):
        _, payload, _ = self.run_cli(
            'add', 'wlans', '--payload', '{"name": "guest", "enabled": true}')
        self.assertTrue(payload['ok'], payload)
        method, path, body, token = self.server.state.last_write
        self.assertEqual(method, 'POST')
        self.assertEqual(path, '/api/s/default/rest/wlanconf')
        self.assertEqual(body['name'], 'guest')
        self.assertEqual(token, 'tok-1')

    def test_update_wlan_targets_identifier(self):
        _, payload, _ = self.run_cli(
            'set', 'wlans', 'w1', '--payload', '{"name": "renamed"}')
        self.assertTrue(payload['ok'], payload)
        method, path, body, _ = self.server.state.last_write
        self.assertEqual(method, 'PUT')
        self.assertEqual(path, '/api/s/default/rest/wlanconf/w1')
        self.assertEqual(body['_id'], 'w1')

    def test_delete_wlan(self):
        _, payload, _ = self.run_cli('delete', 'wlans', 'w1')
        self.assertTrue(payload['ok'], payload)
        self.assertEqual(self.server.state.last_write[0], 'DELETE')
        self.assertEqual(self.server.state.wlans, [])

    def test_readonly_resource_rejects_writes(self):
        _, payload, _ = self.run_cli('add', 'devices', '--payload', '{"name": "nope"}')
        self.assertFalse(payload['ok'])

    def test_unknown_resource(self):
        _, payload, _ = self.run_cli('list', 'nope')
        self.assertFalse(payload['ok'])
        self.assertIn('unknown resource', payload['error'])

    def test_site_settings_round_trip(self):
        _, payload, _ = self.run_cli('list', 'site_settings')
        self.assertEqual(payload['data'][0]['name'], 'default')
        _, payload, _ = self.run_cli(
            'set', 'site_settings', 'site-1', '--payload',
            '{"name": "default", "desc": "lab"}')
        self.assertTrue(payload['ok'], payload)
        method, path, body, _ = self.server.state.last_write
        self.assertEqual(method, 'PUT')
        self.assertEqual(path, '/api/s/default/set/site')
        self.assertEqual(body['_id'], 'site-1')

    def test_client_command(self):
        _, payload, _ = self.run_cli('client', 'aa:bb:cc:dd:ee:ff', 'block-sta')
        self.assertTrue(payload['ok'], payload)
        self.assertEqual(self.server.state.last_write[1], '/api/s/default/cmd/stamgr')

    def test_redirect_is_an_error_not_an_empty_list(self):
        """A 301/302 to another host is a configuration error, not 'no
        devices': reporting success hides a wrong controller URL."""
        self.server.state.redirect_api = True
        _, payload, _ = self.run_cli('list', 'devices')
        self.assertFalse(payload['ok'])
        self.assertIn('redirected', payload['error'])
        self.assertIn('elsewhere.example', payload['error'])

    def test_health(self):
        _, payload, _ = self.run_cli('health')
        self.assertTrue(payload['ok'])
        self.assertEqual(payload['data'][0]['subsystem'], 'wan')


class RawTests(ControllerTestCase):
    def test_relative_path_allowed(self):
        _, payload, _ = self.run_cli('raw', 'GET', 's/default/stat/health')
        self.assertEqual(payload['data']['data'][0]['status'], 'ok')

    def test_controller_absolute_path_allowed(self):
        _, payload, _ = self.run_cli('raw', 'GET', 'api/s/default/stat/health')
        self.assertEqual(payload['data']['data'][0]['status'], 'ok')

    def test_traversal_rejected(self):
        _, payload, _ = self.run_cli('raw', 'GET', 's/default/../../etc/passwd')
        self.assertFalse(payload['ok'])
        self.assertIn('traverse', payload['error'])

    def test_unknown_path_propagates_error(self):
        _, payload, _ = self.run_cli('raw', 'GET', 's/default/nope')
        self.assertFalse(payload['ok'])
        self.assertEqual(payload['status'], 404)

    def test_absolute_url_rejected(self):
        _, payload, _ = self.run_cli('raw', 'GET', 'https://example.com/api/sites')
        self.assertFalse(payload['ok'])
        self.assertIn('not a URL', payload['error'])

    def test_login_endpoint_rejected(self):
        _, payload, _ = self.run_cli('raw', 'POST', 'api/login',
                                     '--payload', '{"username": "x"}')
        self.assertFalse(payload['ok'])
        self.assertIn('authentication endpoints', payload['error'])


class CliTests(ControllerTestCase):
    def test_list_devices_cli(self):
        result = subprocess.run(
            [find_binary('unifi-frontend-api'), '--config', self.write_config(),
             '--state-dir', self.state_dir, 'list', 'devices'],
            capture_output=True, text=True, timeout=60)
        self.assertEqual(result.returncode, 0, result.stderr)
        payload = json.loads(result.stdout)
        self.assertTrue(payload['ok'])
        self.assertEqual(payload['data'][0]['name'], 'ap-1')

    def test_failure_is_json_and_exit_zero(self):
        # configd script_output actions swallow stdout when the command
        # exits nonzero, so every failure must answer with an envelope on
        # stdout and a zero exit; the envelope's ok:false carries the error.
        result = subprocess.run(
            [find_binary('unifi-frontend-api'), '--config', self.write_config(),
             '--state-dir', self.state_dir, 'list', 'nope'],
            capture_output=True, text=True, timeout=60)
        self.assertEqual(result.returncode, 0)
        payload = json.loads(result.stdout)
        self.assertFalse(payload['ok'])
        self.assertIn('unknown resource', payload['error'])

    def test_resources_cli(self):
        _, payload, _ = self.run_cli('resources')
        self.assertIn('firewall_rules', payload['data'])
        self.assertIn('known_clients', payload['data'])

    def test_no_command_exits_two(self):
        result = subprocess.run(
            [find_binary('unifi-frontend-api')],
            capture_output=True, text=True, timeout=60)
        self.assertEqual(result.returncode, 2)


class RegistryCoverageTests(ControllerTestCase):
    def test_new_resources_are_listed(self):
        _, payload, _ = self.run_cli('resources')
        registry = payload['data']
        for name in ('firewall_groups', 'port_forwards', 'known_clients',
                     'admins', 'rogue_aps', 'site_stats_daily'):
            self.assertIn(name, registry)

    def test_firewall_groups_crud(self):
        _, payload, _ = self.run_cli(
            'add', 'firewall_groups', '--payload',
            '{"name": "iot", "group_type": "address-group"}')
        self.assertTrue(payload['ok'], payload)
        method, path, body, _ = self.server.state.last_write
        self.assertEqual((method, path),
                         ('POST', '/api/s/default/rest/firewallgroup'))
        self.assertEqual(body['name'], 'iot')
        _, payload, _ = self.run_cli(
            'set', 'firewall_groups', 'fg1', '--payload', '{"name": "renamed"}')
        self.assertTrue(payload['ok'], payload)
        method, path, body, _ = self.server.state.last_write
        self.assertEqual((method, path),
                         ('PUT', '/api/s/default/rest/firewallgroup/fg1'))
        self.assertEqual(body['_id'], 'fg1')
        _, payload, _ = self.run_cli('delete', 'firewall_groups', 'fg1')
        self.assertTrue(payload['ok'], payload)
        self.assertEqual(self.server.state.last_write[0], 'DELETE')

    def test_port_forwards_and_known_clients_list(self):
        _, payload, _ = self.run_cli('list', 'port_forwards')
        self.assertEqual(payload['data'][0]['name'], 'web')
        _, payload, _ = self.run_cli('list', 'known_clients')
        self.assertEqual(payload['data'][0]['mac'], 'aa:bb:cc:00:00:01')

    def test_readonly_inventory_resources(self):
        _, payload, _ = self.run_cli('list', 'admins')
        self.assertEqual(payload['data'][0]['role'], 'superadmin')
        _, payload, _ = self.run_cli('list', 'rogue_aps')
        self.assertEqual(payload['data'][0]['ssid'], 'nextdoor')
        _, payload, _ = self.run_cli('list', 'sessions')
        self.assertEqual(payload['data'][0]['bytes'], 12345)
        _, payload, _ = self.run_cli('list', 'system_settings')
        self.assertTrue(payload['ok'])
        _, payload, _ = self.run_cli('add', 'admins', '--payload', '{"name": "nope"}')
        self.assertFalse(payload['ok'])

    def test_daily_stats_use_a_timespan_query(self):
        _, payload, _ = self.run_cli('list', 'site_stats_daily')
        self.assertEqual(payload['data'][0]['num_sta'], 3)
        query = self.server.state.last_query
        self.assertIn('start=', query)
        self.assertIn('end=', query)

    def test_new_coverage_resources(self):
        _, payload, _ = self.run_cli('list', 'wlan_groups')
        self.assertEqual(payload['data'][0]['name'], 'Default')
        _, payload, _ = self.run_cli('list', 'static_routes')
        self.assertEqual(payload['data'][0]['static-route_nexthop'], '10.0.0.254')
        _, payload, _ = self.run_cli('add', 'static_routes', '--payload', '{"name": "x"}')
        self.assertTrue(payload['ok'], payload)
        self.assertEqual(self.server.state.last_write[1], '/api/s/default/rest/routing')
        _, payload, _ = self.run_cli('list', 'dynamic_dns')
        self.assertEqual(payload['data'][0]['host_name'], 'home.example.org')
        _, payload, _ = self.run_cli('list', 'guests')
        self.assertEqual(payload['data'][0]['mac'], 'aa:bb:cc:dd:ee:02')
        _, payload, _ = self.run_cli('list', 'ap_stats_daily')
        self.assertEqual(payload['data'][0]['tx_bytes'], 20)
        _, payload, _ = self.run_cli('list', 'gateway_stats_daily')
        self.assertEqual(payload['data'][0]['wan_rx_bytes'], 1000)
        _, payload, _ = self.run_cli('add', 'guests', '--payload', '{}')
        self.assertFalse(payload['ok'])

    def test_v2_ap_groups_crud(self):
        _, payload, _ = self.run_cli('list', 'ap_groups')
        self.assertEqual(payload['data'][0]['name'], 'upstairs')
        _, payload, _ = self.run_cli('add', 'ap_groups', '--payload', '{"name": "downstairs"}')
        self.assertTrue(payload['ok'], payload)
        self.assertEqual(self.server.state.last_write[1],
                         '/proxy/network/v2/api/site/default/apgroups')
        _, payload, _ = self.run_cli(
            'set', 'ap_groups', 'ag1', '--payload', '{"name": "renamed"}')
        self.assertTrue(payload['ok'], payload)
        _, payload, _ = self.run_cli('delete', 'ap_groups', 'ag1')
        self.assertTrue(payload['ok'], payload)
        self.assertEqual(self.server.state.last_write[0], 'DELETE')

    def test_traffic_rules_crud_on_v2(self):
        _, payload, _ = self.run_cli('list', 'traffic_rules')
        self.assertEqual(payload['data'][0]['name'], 'block-yt')
        self.assertEqual(payload['data'][0]['domains'], ['youtube.com'])
        _, payload, _ = self.run_cli(
            'add', 'traffic_rules', '--payload', '{"name": "x", "action": "block"}')
        self.assertTrue(payload['ok'], payload)
        self.assertEqual(self.server.state.last_write[1],
                         '/proxy/network/v2/api/site/default/trafficrules')
        _, payload, _ = self.run_cli('delete', 'traffic_rules', 'tr1')
        self.assertTrue(payload['ok'], payload)
        self.assertEqual(self.server.state.last_write[0], 'DELETE')

    def test_traffic_routes_list(self):
        _, payload, _ = self.run_cli('list', 'traffic_routes')
        self.assertEqual(payload['data'][0]['name'], 'vpn-route')

    def test_hotspot_collections(self):
        _, payload, _ = self.run_cli('list', 'hotspot_packages')
        self.assertEqual(payload['data'][0]['name'], 'day-pass')
        _, payload, _ = self.run_cli('list', 'hotspot_operators')
        self.assertEqual(payload['data'][0]['name'], 'reception')
        _, payload, _ = self.run_cli('list', 'hotspot_accounts')
        self.assertEqual(payload['data'][0]['name'], 'guest1')
        _, payload, _ = self.run_cli('add', 'vouchers', '--payload', '{}')
        self.assertFalse(payload['ok'])

    def test_client_history_dpi_vouchers(self):
        _, payload, _ = self.run_cli('list', 'client_history')
        self.assertEqual(payload['data'][0]['hostname'], 'laptop')
        _, payload, _ = self.run_cli('list', 'dpi_stats')
        self.assertEqual(payload['data'][0]['cat'], 'Streaming')
        _, payload, _ = self.run_cli('list', 'vouchers')
        self.assertEqual(payload['data'][0]['code'], '12345678')

    def test_settings_writes_are_read_modify_write(self):
        _, payload, _ = self.run_cli('list', 'snmp_settings')
        self.assertEqual(len(payload['data']), 1)
        _, payload, _ = self.run_cli(
            'set', 'snmp_settings', 'set-snmp', '--payload',
            '{"snmp_enabled": true, "location": "rack"}')
        self.assertTrue(payload['ok'], payload)
        method, path, body, _ = self.server.state.last_write
        self.assertEqual(path, '/api/s/default/set/setting/snmp')
        self.assertTrue(body['snmp_enabled'])
        # the merge must preserve fields the plugin does not model
        self.assertEqual(body.get('contact'), '')
        # an unrelated section is untouched by the write itself
        _, payload, _ = self.run_cli('list', 'mgmt_settings')
        self.assertEqual(payload['data'][0]['ssh_port'], 22)

    def test_manager_commands_are_whitelisted(self):
        _, payload, _ = self.run_cli(
            'command', 'evtmgr', 'archive-all-alarms')
        self.assertTrue(payload['ok'], payload)
        method, path, body, _ = self.server.state.last_write
        self.assertEqual(path, '/api/s/default/cmd/evtmgr')
        self.assertEqual(body['cmd'], 'archive-all-alarms')
        _, payload, _ = self.run_cli(
            'command', 'hotspot', 'create-voucher',
            '--payload', '{"count": 1, "minutes": 60}')
        self.assertTrue(payload['ok'], payload)
        self.assertEqual(self.server.state.last_write[2]['minutes'], 60)
        _, payload, _ = self.run_cli('command', 'notamanager', 'x')
        self.assertFalse(payload['ok'])

    def test_port_overrides_validate_and_put(self):
        _, payload, _ = self.run_cli(
            'portoverride', 'd1', '--payload',
            '[{"port_idx": 1, "poe_mode": "off"}]')
        self.assertTrue(payload['ok'], payload)
        method, path, body, _ = self.server.state.last_write
        self.assertEqual(method, 'PUT')
        self.assertEqual(body['port_overrides'][0]['port_idx'], 1)
        _, payload, _ = self.run_cli(
            'portoverride', 'd1', '--payload', '[{"poe_mode": "off"}]')
        self.assertFalse(payload['ok'])
        _, payload, _ = self.run_cli(
            'portoverride', 'd1', '--payload', '{"port_idx": 1}')
        self.assertFalse(payload['ok'])

    def test_unauthorize_guest_command(self):
        _, payload, _ = self.run_cli('client', 'aa:bb:cc:dd:ee:02', 'unauthorize-guest')
        self.assertTrue(payload['ok'], payload)
        self.assertEqual(self.server.state.last_write[2]['cmd'], 'unauthorize-guest')
        _, payload, _ = self.run_cli('device', 'd1', 'force-provision')
        self.assertTrue(payload['ok'], payload)
        self.assertEqual(self.server.state.last_write[2]['cmd'], 'force-provision')

    def test_api_key_mode_reads_integration_inventory(self):
        _, payload, _ = self.run_cli('list', 'devices', api_key='good-key',
                                     username='', password='')
        self.assertEqual(payload['data'][0]['name'], 'ap-1')
        _, payload, _ = self.run_cli('list', 'clients', api_key='good-key',
                                     username='', password='')
        self.assertEqual(payload['data'][0]['name'], 'phone')
        _, payload, _ = self.run_cli('list', 'sites', api_key='good-key',
                                     username='', password='')
        self.assertEqual(payload['data'][0]['name'], 'default')

    def test_api_key_mode_rejects_classic_only_resources(self):
        _, payload, _ = self.run_cli('list', 'wlans', api_key='good-key',
                                     username='', password='')
        self.assertFalse(payload['ok'])
        self.assertIn('classic API', payload['error'])
        _, payload, _ = self.run_cli('health', api_key='good-key',
                                     username='', password='')
        self.assertFalse(payload['ok'])
        _, payload, _ = self.run_cli('device', 'd1', 'restart', api_key='good-key',
                                     username='', password='')
        self.assertFalse(payload['ok'])

    def test_extended_device_and_client_commands(self):
        # d1 is an _id; the helper must resolve it to the device MAC for
        # cmd/devmgr.
        _, payload, _ = self.run_cli('device', 'd1', 'speedtest')
        self.assertTrue(payload['ok'], payload)
        self.assertEqual(self.server.state.last_write[2]['mac'],
                         'aa:bb:cc:dd:ee:01')
        self.assertEqual(self.server.state.last_write[1], '/api/s/default/cmd/devmgr')
        self.run_cli('device', 'd1', 'force-adopt')
        _, payload, _ = self.run_cli('client', 'aa:bb:cc:dd:ee:ff', 'authorize-guest')
        self.assertTrue(payload['ok'], payload)
        self.assertEqual(self.server.state.last_write[2]['minutes'], 480)
        _, payload, _ = self.run_cli('client', 'aa:bb:cc:dd:ee:ff',
                                     'authorize-guest', '30')
        self.assertEqual(self.server.state.last_write[2]['minutes'], 30)
        _, payload, _ = self.run_cli('client', 'aa:bb:cc:dd:ee:ff', 'explode')
        self.assertFalse(payload['ok'])

    def test_device_led_override(self):
        # The LED override PUTs to the REST device store, keyed on _id.
        _, payload, _ = self.run_cli('device', 'd1', 'led-off')
        self.assertTrue(payload['ok'], payload)
        self.assertEqual(self.server.state.last_write[1],
                         '/api/s/default/rest/device/d1')
        self.assertEqual(self.server.state.last_write[2],
                         {'led_override': 'off'})
        # A MAC-shaped identifier resolves to the device _id first.
        _, payload, _ = self.run_cli('device', 'aa:bb:cc:dd:ee:01', 'led-on')
        self.assertTrue(payload['ok'], payload)
        self.assertEqual(self.server.state.last_write[1],
                         '/api/s/default/rest/device/d1')
        self.assertEqual(self.server.state.last_write[2],
                         {'led_override': 'on'})
        _, payload, _ = self.run_cli('device', 'd1', 'led-default')
        self.assertTrue(payload['ok'], payload)
        self.assertEqual(self.server.state.last_write[2],
                         {'led_override': 'default'})
        _, payload, _ = self.run_cli('device', 'd1', 'led-bogus')
        self.assertFalse(payload['ok'])

    def test_device_led_requires_classic_api(self):
        _, payload, _ = self.run_cli('device', 'd1', 'led-off', api_key='good-key',
                                     username='', password='')
        self.assertFalse(payload['ok'])
        self.assertIn('classic API', payload['error'])


class LocalDiagnosticsTests(ControllerTestCase):
    """detect/diagnostics probe the local machine only — never the controller.

    UNIFI_FRONTEND_LOCAL_ROOT points the helper at a fixture tree that mimics
    an os-unifi style local install (rc.d script, system.properties, logs)."""

    def fixture_root(self):
        root = tempfile.mkdtemp(prefix='unifi-local-')
        rc = os.path.join(root, 'usr', 'local', 'etc', 'rc.d')
        install = os.path.join(root, 'usr', 'local', 'share', 'java', 'unifi')
        data = os.path.join(install, 'data')
        logs = os.path.join(install, 'logs')
        for path in (rc, data, logs):
            os.makedirs(path)
        with open(os.path.join(rc, 'unifi'), 'w') as handle:
            # The real rc script uses the rc.subr default form.
            handle.write('#!/bin/sh\n: ${unifi_chdir=/usr/local/share/java/unifi}\n')
        with open(os.path.join(data, 'system.properties'), 'w') as handle:
            handle.write('# comment\nunifi.https.port=8445\n')
        with open(os.path.join(logs, 'server.log'), 'w') as handle:
            handle.write('INFO ok\n'
                         'ERROR org.apache.catalina Connector bind failed\n')
        self.addCleanup(shutil.rmtree, root, ignore_errors=True)
        return root

    def run_local(self, *args, local_root=None, extra=(), proxy_port=None, url=None):
        env = dict(os.environ)
        if local_root is not None:
            env['UNIFI_FRONTEND_LOCAL_ROOT'] = local_root
        overrides = {'url': url} if url is not None else {}
        config_path = self.write_config(**overrides)
        proxy_path = os.path.join(self.state_dir, 'proxy.json')
        with open(proxy_path, 'w') as handle:
            json.dump({'port': proxy_port if proxy_port is not None else 18443}, handle)
        result = subprocess.run(
            [self.binary, '--config', config_path, '--state-dir', self.state_dir,
             '--proxy-config', proxy_path] + list(extra) + list(args),
            capture_output=True, text=True, timeout=60, env=env)
        return json.loads(result.stdout)

    def test_detect_finds_a_local_controller(self):
        payload = self.run_local('detect', local_root=self.fixture_root())
        self.assertTrue(payload['ok'])
        self.assertTrue(payload['data']['local'])
        self.assertEqual(payload['data']['ui_port'], 8445)
        self.assertEqual(payload['data']['url'], 'https://127.0.0.1:8445')
        self.assertEqual(payload['data']['service'], 'unifi')

    def test_detect_without_a_local_controller(self):
        payload = self.run_local('detect', local_root=self.state_dir)
        self.assertTrue(payload['ok'])
        self.assertFalse(payload['data']['local'])
        self.assertIsNone(payload['data']['url'])

    def test_diagnostics_reports_unreachable_controller_and_bind_errors(self):
        payload = self.run_local('diagnostics', local_root=self.fixture_root(),
                                 url='https://127.0.0.1:1')
        self.assertTrue(payload['ok'])
        data = payload['data']
        self.assertEqual(data['controller_port'], 1)
        self.assertFalse(data['controller_reachable'])
        self.assertTrue(data['local_controller']['present'])
        self.assertEqual(data['local_controller']['ui_port'], 8445)
        self.assertEqual(len(data['bind_errors']), 1)
        self.assertIn('bind failed', data['bind_errors'][0])
        # proxy port check: fixture proxy config listens on 18443, unused here
        self.assertFalse(data['proxy_port_in_use'])

    def test_diagnostics_flags_a_bound_port(self):
        import socket
        with socket.create_server(('127.0.0.1', 0)) as sock:
            port = sock.getsockname()[1]
            payload = self.run_local(
                'diagnostics', local_root=self.fixture_root(),
                url='https://127.0.0.1:{}'.format(port),
                proxy_port=port)
            # the URL points at our live probe socket: reachable
            self.assertTrue(payload['data']['controller_reachable'])
            # and the same port shows up as bound for the proxy check
            self.assertTrue(payload['data']['proxy_port_in_use'])
        self.assertIn('bind_errors', payload['data'])


if __name__ == '__main__':
    unittest.main(verbosity=2)
