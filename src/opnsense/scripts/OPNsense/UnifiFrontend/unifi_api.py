#!/usr/local/bin/python3
"""
UniFi Network integration helper for the OPNsense os-unifi-frontend plugin.

Two authentication modes are supported:

  * API key (preferred): ``X-API-KEY`` header against the official Network
    Integration API. Works on UniFi OS consoles and on self-hosted UniFi
    Network Application 9.x and newer.
  * Session: local username/password against ``/api/auth/login`` (UniFi OS) or
    ``/api/login`` (classic controller). The classic REST API is needed for
    writes on installations that do not expose the integration API.

Every command prints a single JSON document to stdout:

    {"ok": true,  "data": ...}
    {"ok": false, "error": "...", "status": 401}

Exit status is 0 on success and 1 on failure, so configd surfaces failures to
the PHP layer without parsing prose.
"""

import argparse
import hashlib
import http.client
import json
import os
import re
import ssl
import sys
import tempfile
import time
import urllib.parse

DEFAULT_CONFIG = '/usr/local/etc/unifi-frontend/config.json'
DEFAULT_STATE_DIR = '/var/db/unifi-frontend'
SESSION_TTL = 900
MAX_BODY = 32 * 1024 * 1024
USER_AGENT = 'opnsense-os-unifi-frontend/1.0'

# Controller roots that `raw` may address, stripped before the path is joined
# onto the resolved API root.
RAW_PREFIXES = (
    'proxy/network/v2/api/',
    'proxy/network/api/',
    'proxy/network/integration/',
    'api/',
    'integration/',
)
AUTH_PATHS = ('login', 'logout', 'auth/login', 'auth/logout')


class UnifiError(RuntimeError):
    """Raised for transport failures and for controller error responses."""

    def __init__(self, message, status=None, payload=None):
        RuntimeError.__init__(self, message)
        self.status = status
        self.payload = payload


class Response(object):
    __slots__ = ('status', 'headers', 'body', 'set_cookies')

    def __init__(self, status, headers, body, set_cookies=None):
        self.status = status
        self.headers = headers
        self.body = body
        self.set_cookies = set_cookies or []

    def json(self):
        if not self.body:
            return {}

        def reject_constant(name):
            raise ValueError('non-finite JSON constant %s' % name)

        try:
            # Bare NaN/Infinity would round-trip into stdout and break the
            # PHP JSON parser, so refuse them here.
            return json.loads(self.body.decode('utf-8', 'replace'),
                              parse_constant=reject_constant)
        except ValueError as exc:
            raise UnifiError('controller returned invalid JSON: %s' % exc, self.status)

    def header(self, name, default=None):
        return self.headers.get(name.lower(), default)


# ---------------------------------------------------------------------------
# Resource registry
#
# One table drives the whole UI: the Volt page renders a grid per entry, the
# API controller maps verbs onto these paths, and `resources` publishes it to
# the frontend. Adding a resource is a one-line change here plus a column list.
# ---------------------------------------------------------------------------

def _col(key, label, kind='text'):
    return {'key': key, 'label': label, 'type': kind}


RESOURCES = {
    'sites': {
        'label': 'Sites',
        'path': 'self/sites',
        'api_key_path': 'sites',
        'readonly': True,
        'site_scoped': False,
        'columns': [_col('name', 'Name'), _col('desc', 'Description'),
                    _col('num_ap', 'APs', 'number'), _col('num_sta', 'Clients', 'number')],
    },
    'devices': {
        'label': 'Devices',
        'path': 's/{site}/stat/device',
        'api_key_path': 'sites/{site}/devices',
        'readonly': True,
        'columns': [_col('name', 'Name'), _col('model', 'Model'),
                    _col('ip', 'IP'), _col('mac', 'MAC'),
                    _col('state', 'State', 'status'),
                    _col('led_override', 'LED', 'led'),
                    _col('uptime', 'Uptime', 'uptime'),
                    _col('version', 'Firmware')],
    },
    'clients': {
        'label': 'Clients',
        'path': 's/{site}/stat/sta',
        'api_key_path': 'sites/{site}/clients',
        'readonly': True,
        'columns': [_col('hostname', 'Hostname'), _col('name', 'Name'),
                    _col('ip', 'IP'), _col('mac', 'MAC'),
                    _col('essid', 'SSID'), _col('signal', 'Signal', 'number'),
                    _col('blocked', 'Blocked', 'bool')],
    },
    'wlans': {
        'label': 'WLANs',
        'path': 's/{site}/rest/wlanconf',
        'columns': [_col('name', 'Name'), _col('enabled', 'Enabled', 'bool'),
                    _col('security', 'Security'), _col('wlan_band', 'Band'),
                    _col('networkconf_id', 'Network')],
        'fields': ['name', 'enabled', 'security', 'wpa_mode', 'wpa_enc',
                   'passphrase', 'networkconf_id', 'wlan_band', 'hide_ssid',
                   'is_guest', 'usergroup_id', 'vlan_enabled', 'vlan',
                   'mac_filter_enabled', 'mac_filter_policy', 'mac_filter_list',
                   'schedule_enabled', 'schedule', 'schedule_reversed',
                   'schedule_with_duration'],
    },
    'networks': {
        'label': 'Networks',
        'path': 's/{site}/rest/networkconf',
        'columns': [_col('name', 'Name'), _col('purpose', 'Purpose'),
                    _col('vlan_enabled', 'VLAN', 'bool'), _col('vlan', 'VLAN ID', 'number'),
                    _col('ip_subnet', 'Subnet'), _col('dhcpd_enabled', 'DHCP', 'bool'),
                    _col('domain_name', 'Domain')],
        'fields': ['name', 'purpose', 'vlan_enabled', 'vlan', 'ip_subnet',
                   'dhcpd_enabled', 'dhcpd_start', 'dhcpd_stop', 'domain_name',
                   'dhcpd_dns_enabled', 'dhcpd_dns_1', 'dhcpd_dns_2',
                   'dhcp_relay_enabled', 'dhcpguard_enabled', 'ipv6_interface_type',
                   'enabled'],
    },
    'port_profiles': {
        'label': 'Switch port profiles',
        'path': 's/{site}/rest/portconf',
        'columns': [_col('name', 'Name'), _col('native_networkconf_id', 'Native network'),
                    _col('tagged_networkconf_ids', 'Tagged networks', 'list'),
                    _col('poe_mode', 'PoE'), _col('speed', 'Speed'),
                    _col('stp_port_mode', 'STP', 'bool')],
        'fields': ['name', 'native_networkconf_id', 'tagged_networkconf_ids',
                   'poe_mode', 'speed', 'full_duplex', 'stp_port_mode',
                   'egress_rate_limit_kbps_enabled', 'egress_rate_limit_kbps',
                   'autoneg', 'port_security_enabled', 'port_security_mac_address'],
    },
    'firewall_rules': {
        'label': 'Firewall rules',
        'path': 's/{site}/rest/firewallrule',
        'columns': [_col('ruleset', 'Ruleset'), _col('action', 'Action'),
                    _col('name', 'Name'), _col('enabled', 'Enabled', 'bool'),
                    _col('src_address', 'Source'), _col('dst_address', 'Destination'),
                    _col('protocol', 'Protocol')],
        'fields': ['name', 'enabled', 'ruleset', 'action', 'protocol',
                   'src_address', 'src_networkconf_id', 'src_firewallgroup_ids',
                   'dst_address', 'dst_networkconf_id', 'dst_firewallgroup_ids',
                   'dst_port', 'src_port', 'logging', 'setting_preference'],
    },
    'user_groups': {
        'label': 'User groups',
        'path': 's/{site}/rest/usergroup',
        'columns': [_col('name', 'Name'), _col('qos_rate_max_down', 'Down kbps', 'number'),
                    _col('qos_rate_max_up', 'Up kbps', 'number')],
        'fields': ['name', 'qos_rate_max_down', 'qos_rate_max_up'],
    },
    'radius_profiles': {
        'label': 'RADIUS profiles',
        'path': 's/{site}/rest/radiusprofile',
        'columns': [_col('name', 'Name'), _col('auth_servers', 'Auth servers', 'list')],
        'fields': ['name', 'auth_servers', 'acct_servers', 'use_usg_auth_server',
                   'vlan_enabled', 'vlan_wlan_mode', 'interim_update_interval'],
    },
    'firewall_groups': {
        'label': 'Firewall groups',
        'path': 's/{site}/rest/firewallgroup',
        'columns': [_col('name', 'Name'), _col('group_type', 'Type'),
                    _col('group_members', 'Members', 'list')],
        'fields': ['name', 'group_type', 'group_members'],
    },
    'port_forwards': {
        'label': 'Port forwards',
        'path': 's/{site}/rest/portforward',
        'columns': [_col('name', 'Name'), _col('enabled', 'Enabled', 'bool'),
                    _col('proto', 'Protocol'), _col('dst', 'Destination'),
                    _col('dst_port', 'Dst port'), _col('fwd', 'Forward to'),
                    _col('fwd_port', 'Fwd port')],
        'fields': ['name', 'enabled', 'proto', 'src', 'src_port', 'dst',
                   'dst_port', 'fwd', 'fwd_port', 'snat', 'log', 'restrict'],
    },
    'known_clients': {
        'label': 'Known clients',
        'path': 's/{site}/rest/user',
        'columns': [_col('name', 'Name'), _col('hostname', 'Hostname'),
                    _col('mac', 'MAC'), _col('fixed_ip_addresses', 'Fixed IPs', 'list'),
                    _col('blocked', 'Blocked', 'bool'), _col('is_guest', 'Guest', 'bool')],
        'fields': ['name', 'note', 'blocked', 'use_fixedip', 'fixed_ip_addresses'],
    },
    'admins': {
        'label': 'Administrators',
        'path': 's/{site}/rest/admin',
        'readonly': True,
        'columns': [_col('name', 'Name'), _col('email', 'Email'),
                    _col('role', 'Role')],
    },
    'rogue_aps': {
        'label': 'Neighbouring APs',
        'path': 's/{site}/stat/rogueap',
        'readonly': True,
        'columns': [_col('ssid', 'SSID'), _col('bssid', 'BSSID'),
                    _col('signal', 'Signal', 'number'), _col('band', 'Band'),
                    _col('security', 'Security')],
    },
    'site_stats_daily': {
        'label': 'Daily site stats',
        'path': 's/{site}/stat/report/daily.site',
        'readonly': True,
        'timespan_hours': 24,
        'columns': [_col('xtime', 'Time', 'epoch'),
                    _col('wan_rx_bytes', 'WAN down', 'number'),
                    _col('wan_tx_bytes', 'WAN up', 'number'),
                    _col('num_sta', 'Clients', 'number')],
    },
    'sessions': {
        'label': 'Recent sessions',
        'path': 's/{site}/stat/sessions',
        'readonly': True,
        'timespan_hours': 24,
        'columns': [_col('start', 'Started', 'epoch'),
                    _col('proto_name', 'Protocol'), _col('src_ip', 'Source'),
                    _col('src_port', 'Sport', 'number'),
                    _col('dst_ip', 'Destination'),
                    _col('dst_port', 'Dport', 'number'),
                    _col('bytes', 'Bytes', 'number')],
    },
    'system_settings': {
        'label': 'System settings',
        'path': 's/{site}/get/setting',
        'readonly': True,
        'columns': [_col('key', 'Section')],
    },
    'wlan_groups': {
        'label': 'WLAN groups',
        'path': 's/{site}/rest/wlangroup',
        'columns': [_col('name', 'Name')],
        'fields': ['name'],
    },
    'static_routes': {
        'label': 'Static routes',
        'path': 's/{site}/rest/routing',
        'columns': [_col('name', 'Name'), _col('enabled', 'Enabled', 'bool'),
                    _col('static-route_network', 'Destination'),
                    _col('static-route_nexthop', 'Next hop'),
                    _col('static-route_type', 'Type')],
        'fields': ['name', 'enabled', 'type', 'static-route_network',
                   'static-route_nexthop', 'static-route_interface',
                   'static-route_distance', 'static-route_type'],
    },
    'dynamic_dns': {
        'label': 'Dynamic DNS',
        'path': 's/{site}/rest/dynamicdns',
        'columns': [_col('service', 'Service'), _col('host_name', 'Hostname'),
                    _col('server', 'Server'), _col('interface', 'Interface')],
        'fields': ['service', 'host_name', 'server', 'login', 'x_password',
                   'interface', 'custom_service'],
    },
    'guests': {
        'label': 'Guest authorizations',
        'path': 's/{site}/stat/guest',
        'readonly': True,
        'columns': [_col('name', 'Name'), _col('mac', 'MAC'),
                    _col('start', 'Authorized', 'epoch'),
                    _col('end', 'Expires', 'epoch'),
                    _col('authorized_by', 'By')],
    },
    'ap_stats_daily': {
        'label': 'Daily AP stats',
        'path': 's/{site}/stat/report/daily.ap',
        'readonly': True,
        'timespan_hours': 24,
        'columns': [_col('xtime', 'Time', 'epoch'),
                    _col('rx_bytes', 'Rx', 'number'),
                    _col('tx_bytes', 'Tx', 'number')],
    },
    'gateway_stats_daily': {
        'label': 'Daily gateway stats',
        'path': 's/{site}/stat/report/daily.gw',
        'readonly': True,
        'timespan_hours': 24,
        'columns': [_col('xtime', 'Time', 'epoch'),
                    _col('wan_rx_bytes', 'WAN down', 'number'),
                    _col('wan_tx_bytes', 'WAN up', 'number')],
    },
    'ap_groups': {
        'label': 'AP groups',
        'path': 'v2/site/{site}/apgroups',
        'v2': True,
        'columns': [_col('name', 'Name'),
                    _col('device_macs', 'Devices', 'list')],
        'fields': ['name', 'device_macs'],
    },
    'traffic_rules': {
        'label': 'Traffic rules',
        'path': 'v2/site/{site}/trafficrules',
        'v2': True,
        'columns': [_col('name', 'Name'), _col('enabled', 'Enabled', 'bool'),
                    _col('action', 'Action'), _col('description', 'Description')],
        'fields': ['name', 'enabled', 'action', 'description',
                   'matching_target', 'network_ids', 'domains',
                   'ip_addresses', 'ip_ranges', 'regions',
                   'bandwidth_limit', 'schedule'],
    },
    'traffic_routes': {
        'label': 'Traffic routes',
        'path': 'v2/site/{site}/trafficroutes',
        'v2': True,
        'columns': [_col('name', 'Name'), _col('enabled', 'Enabled', 'bool'),
                    _col('description', 'Description')],
        'fields': ['name', 'enabled', 'description', 'matching_target',
                   'target_devices', 'network_id', 'domains',
                   'kill_switch_enabled'],
    },
    'hotspot_packages': {
        'label': 'Hotspot packages',
        'path': 's/{site}/rest/hotspotpackage',
        'columns': [_col('name', 'Name'), _col('hours', 'Hours', 'number'),
                    _col('amount', 'Price', 'number'), _col('currency', 'Currency')],
        'fields': ['name', 'hours', 'index', 'amount', 'charged_as',
                   'currency', 'limit_down', 'limit_up', 'limit_quota'],
    },
    'hotspot_operators': {
        'label': 'Hotspot operators',
        'path': 's/{site}/rest/hotspotop',
        'columns': [_col('name', 'Name'), _col('note', 'Note')],
        'fields': ['name', 'x_password', 'note'],
    },
    'hotspot_accounts': {
        'label': 'Hotspot accounts',
        'path': 's/{site}/rest/account',
        'columns': [_col('name', 'Name'), _col('note', 'Note')],
        'fields': ['name', 'x_password', 'note'],
    },
    'vouchers': {
        'label': 'Guest vouchers',
        'path': 's/{site}/stat/voucher',
        'readonly': True,
        'columns': [_col('code', 'Code'), _col('duration', 'Minutes', 'number'),
                    _col('quota', 'Quota', 'number'), _col('used', 'Used', 'number'),
                    _col('note', 'Note')],
    },
    'client_history': {
        'label': 'Client history',
        'path': 's/{site}/stat/alluser',
        'list_method': 'POST',
        'list_payload': {'within': 8760},
        'readonly': True,
        'columns': [_col('hostname', 'Hostname'), _col('name', 'Name'),
                    _col('mac', 'MAC'), _col('last_seen', 'Last seen', 'epoch'),
                    _col('rx_bytes', 'Rx', 'number'), _col('tx_bytes', 'Tx', 'number')],
    },
    'dpi_stats': {
        'label': 'DPI stats',
        'path': 's/{site}/stat/dpi',
        'readonly': True,
        'columns': [_col('cat', 'Category'), _col('apps', 'Apps', 'list')],
    },
    'snmp_settings': {
        'label': 'SNMP settings',
        'path': 's/{site}/get/setting',
        'settings_key': 'snmp',
        'set_path': 's/{site}/set/setting/snmp',
        'columns': [_col('key', 'Section'), _col('snmp_enabled', 'Enabled', 'bool')],
        'fields': ['snmp_enabled', 'community', 'location', 'contact'],
    },
    'ntp_settings': {
        'label': 'NTP settings',
        'path': 's/{site}/get/setting',
        'settings_key': 'ntp',
        'set_path': 's/{site}/set/setting/ntp',
        'columns': [_col('key', 'Section'), _col('ntp_enabled', 'Enabled', 'bool')],
        'fields': ['ntp_enabled', 'ntp_servers'],
    },
    'syslog_settings': {
        'label': 'Remote syslog settings',
        'path': 's/{site}/get/setting',
        'settings_key': 'rsyslogd',
        'set_path': 's/{site}/set/setting/rsyslogd',
        'columns': [_col('key', 'Section'), _col('enabled', 'Enabled', 'bool'),
                    _col('ip', 'Server')],
        'fields': ['enabled', 'ip', 'contents', 'log_all_contents',
                   'netconsole_enabled', 'netconsole_host', 'netconsole_port',
                   'debug'],
    },
    'mgmt_settings': {
        'label': 'Device management settings',
        'path': 's/{site}/get/setting',
        'settings_key': 'mgmt',
        'set_path': 's/{site}/set/setting/mgmt',
        'columns': [_col('key', 'Section'), _col('ssh_enabled', 'SSH', 'bool')],
        'fields': ['ssh_enabled', 'ssh_port'],
    },
    'events': {
        'label': 'Events',
        'path': 's/{site}/stat/event',
        'readonly': True,
        'columns': [_col('time', 'Time', 'epoch'), _col('key', 'Event'),
                    _col('msg', 'Message'), _col('subsystem', 'Subsystem')],
    },
    'alerts': {
        'label': 'Alerts',
        'path': 's/{site}/stat/alarm',
        'readonly': True,
        'columns': [_col('time', 'Time', 'epoch'), _col('key', 'Alert'),
                    _col('msg', 'Message'), _col('archived', 'Archived', 'bool')],
    },
    'site_settings': {
        'label': 'Site settings',
        'path': 's/{site}/get/site',
        'set_path': 's/{site}/set/site',
        'singleton': True,
        'columns': [_col('name', 'Site'), _col('desc', 'Description'),
                    _col('advanced_feature_enabled', 'Advanced features', 'bool'),
                    _col('country', 'Country')],
    },
}

# Device and client commands, used by the action buttons in the UI. The
# led-* commands are handled separately: the status LED is an override field
# on the device document (PUT rest/device), not a cmd/devmgr command.
LED_COMMANDS = {'led-on': 'on', 'led-off': 'off', 'led-default': 'default'}
DEVICE_COMMANDS = ('restart', 'locate-on', 'locate-off', 'upgrade', 'adopt',
                   'force-adopt', 'speedtest', 'speak', 'forget',
                   'force-provision')
DEVICE_COMMANDS += tuple(LED_COMMANDS)
CLIENT_COMMANDS = ('block-sta', 'unblock-sta', 'kick-sta', 'forget-sta',
                   'authorize-guest', 'unauthorize-guest')
MAC_RE = re.compile(r'^[A-Fa-f0-9]{2}(:[A-Fa-f0-9]{2}){5}$')


def _fsync_dir(path):
    """Persist a directory entry so a fresh session file survives reboot."""
    try:
        fd = os.open(path, os.O_RDONLY)
    except OSError:
        return
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def write_private(path, data):
    """Write `data` to `path` with 0600 permissions, atomically."""
    directory = os.path.dirname(path) or '.'
    os.makedirs(directory, mode=0o700, exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=directory, prefix='.tmp-')
    try:
        with os.fdopen(fd, 'w') as handle:
            handle.write(data)
            handle.flush()
            os.fsync(handle.fileno())
        os.chmod(tmp, 0o600)
        os.replace(tmp, path)
        _fsync_dir(directory)
    except Exception:
        try:
            os.unlink(tmp)
        except OSError:
            pass
        raise


def read_json_file(path):
    try:
        # The generated configuration holds the controller password or API key.
        # The template engine writes with its own umask, so tighten the file here.
        if os.geteuid() == 0:
            try:
                os.chmod(path, 0o600)
            except OSError:
                pass
        with open(path, 'r') as handle:
            return json.load(handle)
    except OSError as exc:
        raise UnifiError('cannot read %s: %s' % (path, exc))
    except ValueError as exc:
        raise UnifiError('cannot parse %s: %s' % (path, exc))


def normalize_origin(url):
    if not url or not url.strip():
        raise UnifiError('controller URL is not configured')
    url = url.strip().rstrip('/')
    parsed = urllib.parse.urlparse(url)
    if parsed.scheme not in ('http', 'https') or not parsed.hostname:
        raise UnifiError('controller URL must be an absolute http(s) URL')
    return url


class UnifiClient(object):
    """Small, dependency-free client for the UniFi controller APIs."""

    def __init__(self, config, state_dir=DEFAULT_STATE_DIR, timeout=20):
        if not isinstance(config, dict):
            raise UnifiError('configuration must be a JSON object')
        self.base_url = normalize_origin(config.get('url'))
        self.site = (config.get('site') or 'default').strip() or 'default'
        # Rendered from the model's general.enabled toggle. Both the GUI and
        # the MCP server go through this class, so this is the one gate.
        self.enabled = str(config.get('enabled', True)).lower() not in ('0', 'false', 'no', 'none', '')
        self.api_key = (config.get('api_key') or '').strip()
        self.username = (config.get('username') or '').strip()
        self.password = config.get('password') or ''
        # Model option keys use underscores, the helper understands both forms.
        self.controller_type = (config.get('controller_type') or 'auto').strip().replace('_', '-')
        self.verify_tls = bool(config.get('verify_tls', True))
        self.timeout = timeout
        self.state_dir = state_dir
        self.state = None
        self.mode = None
        # Resolved once per process; cached in the session file across calls.
        self.api_root = None
        self.cookies = {}

    # -- transport ---------------------------------------------------------

    def _ssl_context(self):
        context = ssl.create_default_context()
        if not self.verify_tls:
            context.check_hostname = False
            context.verify_mode = ssl.CERT_NONE
        return context

    def _send(self, url, method='GET', headers=None, body=None):
        parsed = urllib.parse.urlparse(url)
        if parsed.scheme not in ('http', 'https') or not parsed.hostname:
            raise UnifiError('refusing to request %r' % url)
        port = parsed.port or (443 if parsed.scheme == 'https' else 80)
        target = parsed.path or '/'
        if parsed.query:
            target += '?' + parsed.query

        all_headers = {'User-Agent': USER_AGENT, 'Accept': 'application/json'}
        if body is not None:
            all_headers['Content-Type'] = 'application/json'
        all_headers.update(headers or {})

        try:
            if parsed.scheme == 'https':
                conn = http.client.HTTPSConnection(
                    parsed.hostname, port, timeout=self.timeout, context=self._ssl_context())
            else:
                conn = http.client.HTTPConnection(parsed.hostname, port, timeout=self.timeout)
            conn.request(method, target, body=body, headers=all_headers)
            raw = conn.getresponse()
            payload = raw.read(MAX_BODY)
            response = Response(
                raw.status,
                dict((key.lower(), value) for key, value in raw.getheaders()),
                payload,
                raw.headers.get_all('Set-Cookie') or [],
            )
            conn.close()
            return response
        except ssl.SSLError as exc:
            raise UnifiError('TLS error talking to %s: %s' % (self.base_url, exc))
        except http.client.HTTPException as exc:
            # RemoteDisconnected / BadStatusLine: the controller dropped the
            # connection mid-exchange; that is transport, not a crash.
            raise UnifiError('controller closed the connection: %s' % exc)
        except OSError as exc:
            raise UnifiError('cannot reach %s: %s' % (self.base_url, exc))

    def _error_from(self, response, fallback):
        message = fallback
        try:
            data = response.json()
        except UnifiError:
            data = None
        if isinstance(data, dict):
            meta = data.get('meta') or {}
            if isinstance(meta, dict) and meta.get('msg'):
                message = meta['msg']
            elif data.get('message'):
                message = data['message']
            elif data.get('error'):
                message = str(data['error'])
        if response.status in (401, 403):
            hint = 'check the API key and the account permissions'
            message = '%s (HTTP %s, %s)' % (message, response.status, hint)
        else:
            message = '%s (HTTP %s)' % (message, response.status)
        return UnifiError(message, response.status, data)

    # -- session state -----------------------------------------------------

    def _state_path(self):
        digest = hashlib.sha256(self.base_url.encode('utf-8')).hexdigest()[:16]
        return os.path.join(self.state_dir, 'session-%s.json' % digest)

    def _load_state(self):
        if self.state is not None:
            return self.state
        self.state = {}
        try:
            loaded = read_json_file(self._state_path())
        except UnifiError:
            return self.state
        if loaded.get('base_url') != self.base_url:
            return self.state
        if time.time() - float(loaded.get('created', 0)) > SESSION_TTL:
            return self.state
        self.state = loaded
        self.cookies = loaded.get('cookies') or {}
        self.api_root = loaded.get('api_root')
        return self.state

    def _save_state(self):
        if not self.state:
            return
        self.state.update({
            'base_url': self.base_url,
            'cookies': self.cookies,
            'api_root': self.api_root,
            'created': time.time(),
        })
        try:
            write_private(self._state_path(), json.dumps(self.state))
        except OSError:
            # A read-only /var/db must not break read-only operations.
            pass

    def _forget_state(self):
        self.state = {}
        self.cookies = {}
        self.api_root = None
        try:
            os.unlink(self._state_path())
        except OSError:
            pass

    def _cookie_header(self):
        if not self.cookies:
            return None
        return '; '.join('%s=%s' % item for item in sorted(self.cookies.items()))

    def _absorb_cookies(self, response):
        for header in response.set_cookies:
            piece = header.split(';', 1)[0].strip()
            if '=' not in piece:
                continue
            key, value = piece.split('=', 1)
            key, value = key.strip(), value.strip()
            if not key:
                continue
            if value in ('', 'deleted'):
                self.cookies.pop(key, None)
            else:
                self.cookies[key] = value

    # -- authentication ----------------------------------------------------

    def _integration_candidates(self):
        candidates = []
        if self.controller_type == 'classic':
            candidates.append(self.base_url + '/api')
        elif self.controller_type == 'unifi-os':
            candidates.append(self.base_url + '/proxy/network/integration/v1')
        else:
            candidates.append(self.base_url + '/proxy/network/integration/v1')
            candidates.append(self.base_url + '/integration/v1')
            candidates.append(self.base_url + '/api')
        return candidates

    def _try_api_key(self):
        if not self.api_key:
            return None
        rejected = None
        for root in self._integration_candidates():
            root = root.rstrip('/')
            try:
                response = self._send(
                    root + '/sites?limit=1',
                    headers={'X-API-KEY': self.api_key, 'Accept': 'application/json'})
            except UnifiError:
                continue
            if response.status == 200:
                self.mode = 'api-key'
                self.api_root = root
                return root
            if response.status in (401, 403):
                # The key is wrong for this candidate base. Fall back to a
                # session when credentials exist, otherwise report the key.
                rejected = self._error_from(response, 'API key rejected by the controller')
                break
        if rejected is not None and not (self.username and self.password):
            raise rejected
        return None

    def _try_login(self):
        if not (self.username and self.password):
            return None
        attempts = []
        if self.controller_type in ('auto', 'unifi-os'):
            attempts.append(('/api/auth/login', self.base_url + '/proxy/network/api'))
        if self.controller_type in ('auto', 'classic'):
            attempts.append(('/api/login', self.base_url + '/api'))

        last_error = None
        for login_path, api_root in attempts:
            try:
                response = self._send(
                    self.base_url + login_path, method='POST',
                    body=json.dumps({'username': self.username,
                                     'password': self.password}).encode('utf-8'))
            except UnifiError as exc:
                last_error = exc
                continue
            if response.status == 200:
                self._absorb_cookies(response)
                token = response.header('x-csrf-token')
                if token:
                    self.state['csrf'] = token
                self.mode = 'session'
                self.api_root = api_root.rstrip('/')
                # Guarantee the cache is written even when the controller does
                # not hand out a CSRF token (state would otherwise stay empty).
                self.state['api_root'] = self.api_root
                self._save_state()
                return self.api_root
            last_error = self._error_from(response, 'login failed')
        if last_error is not None:
            raise last_error
        return None

    def connect(self):
        """Resolve an authentication mode and API root, reusing the session."""
        if not self.enabled:
            raise UnifiError(
                'the UniFi integration is disabled in the plugin settings; '
                'enable it under Services, UniFi Frontend, Settings')
        if self.api_root and self.mode:
            return self
        state = self._load_state()
        if state.get('api_root'):
            self.mode = 'session'
            self.api_root = state['api_root']
            # Probe with the cheapest read to detect a stale session.
            try:
                probe = self._send(self.api_root + '/self/sites',
                                   headers=self._session_headers())
                if probe.status == 200:
                    return self
            except UnifiError:
                pass
            self._forget_state()

        if self._try_api_key():
            return self
        if self._try_login():
            return self
        raise UnifiError(
            'no usable authentication: set an API key, or a local account with '
            'write access, in the plugin settings')

    def _session_headers(self):
        headers = {}
        cookie = self._cookie_header()
        if cookie:
            headers['Cookie'] = cookie
        token = (self.state or {}).get('csrf')
        if token:
            headers['X-CSRF-Token'] = token
        return headers

    def _authorized(self, method, url, payload=None):
        self.connect()
        headers = {}
        body = None
        if self.mode == 'api-key':
            headers['X-API-KEY'] = self.api_key
        else:
            headers.update(self._session_headers())
        if payload is not None:
            body = json.dumps(payload).encode('utf-8')
        response = self._send(url, method=method, headers=headers, body=body)
        if self.mode == 'session':
            self._absorb_cookies(response)
            token = response.header('x-csrf-token')
            if token and token != self.state.get('csrf'):
                self.state['csrf'] = token
                self._save_state()
        return response

    # -- API surface -------------------------------------------------------

    def api_url(self, path):
        self.connect()
        path = path.lstrip('/')
        if path.startswith('v2/'):
            if self.mode == 'api-key':
                raise UnifiError(
                    'this object is only served by the classic API: add a '
                    'local account in the plugin settings')
            # The v2 root mirrors the classic root (…/api -> …/v2/api),
            # covering both /proxy/network/api and a bare /api.
            v2_root = self.api_root.rsplit('/api', 1)[0] + '/v2/api'
            return v2_root + '/' + path[len('v2/'):].replace('{site}', self.site)
        # Literal substitution: raw() accepts user paths, and str.format
        # would raise KeyError on any other brace pair in them.
        return '%s/%s' % (self.api_root, path.replace('{site}', self.site))

    def _once(self, method, path, payload=None):
        response = self._authorized(method, self.api_url(path), payload)
        if response.status >= 400:
            raise self._error_from(response, 'request failed')
        return response.json()

    def get(self, path):
        return self._retry('GET', path)

    def call(self, method, path, payload=None):
        return self._retry(method, path, payload)

    def _retry(self, method, path, payload=None, retried=False):
        """One attempt, then one retry with a fresh session: the cached
        session can die between the connect() probe and this call (the
        controller may have restarted, or the CSRF token rotated)."""
        try:
            return self._once(method, path, payload)
        except UnifiError as exc:
            if retried or self.mode != 'session':
                raise
            if exc.status not in (401, 403):
                raise
            self._forget_state()
            return self._retry(method, path, payload, retried=True)

    def raw(self, method, path, payload=None):
        """Call an arbitrary API root-relative path.

        Accepts `s/default/stat/event` as well as the controller-absolute
        `api/s/default/stat/event`; URLs and traversal are rejected.
        """
        path = (path or '').strip()
        if not path:
            raise UnifiError('raw needs a path')
        if '://' in path or path.startswith('//'):
            raise UnifiError('raw takes a controller-relative path, not a URL')
        path = path.lstrip('/')
        for prefix in RAW_PREFIXES:
            if path.startswith(prefix):
                path = path[len(prefix):]
                break
        bare = path.split('?')[0].rstrip('/')
        # Check the decoded form: the controller decodes %2e%2e and friends,
        # so the guard has to look at the same string it will serve.
        segments = [urllib.parse.unquote(segment) for segment in bare.split('/')]
        if any(segment in ('..', '.') for segment in segments):
            raise UnifiError('raw path may not traverse directories')
        decoded = urllib.parse.unquote(bare)
        if bare in AUTH_PATHS or decoded in AUTH_PATHS:
            raise UnifiError('authentication endpoints are not reachable through raw')
        self.connect()
        response = self._authorized(method, self.api_url(path), payload)
        if response.status >= 400:
            raise self._error_from(response, 'request failed')
        return response.json()

    def describe(self):
        self.connect()
        info = {
            'url': self.base_url,
            'site': self.site,
            'mode': self.mode,
            'api_root': self.api_root,
            'verify_tls': self.verify_tls,
            'controller_type': self.controller_type,
            'has_api_key': bool(self.api_key),
            'has_account': bool(self.username and self.password),
            'sites': [],
        }
        try:
            data = self.get('sites?limit=50' if self.mode == 'api-key' else 'self/sites')
            if not isinstance(data, dict):
                data = {'data': data}
            entries = data.get('data')
            if isinstance(entries, list):
                info['sites'] = [entry.get('name') for entry in entries
                                 if isinstance(entry, dict)]
        except UnifiError as exc:
            info['site_error'] = str(exc)
        return info

    def resource(self, name):
        resource = RESOURCES.get(name)
        if resource is None:
            raise UnifiError('unknown resource %r (known: %s)'
                             % (name, ', '.join(sorted(RESOURCES))))
        return resource

    def _resource_path(self, name):
        """Endpoint for the active mode.

        The integration API (api-key mode) only serves a few of the classic
        paths, so each resource maps its own `api_key_path`. Without one, the
        caller gets an honest error instead of a request to a URL the
        controller cannot answer.
        """
        # The authentication mode only exists after the first connection.
        self.connect()
        resource = self.resource(name)
        if self.mode == 'api-key':
            mapped = resource.get('api_key_path')
            if not mapped:
                covered = sorted(key for key, r in RESOURCES.items()
                                 if r.get('api_key_path'))
                raise UnifiError(
                    '%s is only served by the classic API: add a local '
                    'account in the plugin settings (the integration API '
                    'covers %s reads only)' % (name, ', '.join(covered)))
            return mapped
        return resource['path']

    def resource_list(self, name):
        resource = self.resource(name)
        path = self._resource_path(name)
        if 'timespan_hours' in resource:
            end = int(time.time())
            start = end - int(resource['timespan_hours']) * 3600
            path += '?start=%d&end=%d' % (start, end)
        if resource.get('list_method') == 'POST':
            data = self.call('POST', path, resource.get('list_payload') or {})
        else:
            data = self.get(path)
        if not isinstance(data, dict):
            data = {'data': data}
        entries = data.get('data')
        if isinstance(entries, list):
            entries = entries
        elif isinstance(entries, dict):
            entries = [entries]
        else:
            entries = []
        if resource.get('settings_key'):
            entries = [entry for entry in entries
                       if entry.get('key') == resource['settings_key']]
        return entries

    def resource_get(self, name, identifier):
        resource = self.resource(name)
        path = self._resource_path(name)
        if resource.get('singleton'):
            data = self.get(path)
            if not isinstance(data, dict):
                data = {'data': data}
            entries = data.get('data')
            if isinstance(entries, list):
                for entry in entries:
                    if entry.get('_id') == identifier or entry.get('name') == identifier:
                        return entry
                raise UnifiError('no %s entry with id %s' % (name, identifier), 404)
            return entries or {}
        data = self.get(path + '/' + urllib.parse.quote(identifier, safe=''))
        if not isinstance(data, dict):
            data = {'data': data}
        entries = data.get('data')
        if isinstance(entries, list) and entries:
            return entries[0]
        return entries or {}

    def resource_add(self, name, payload):
        resource = self.resource(name)
        if resource.get('readonly'):
            raise UnifiError('%s is read-only' % name)
        if not isinstance(payload, dict):
            raise UnifiError('payload must be a JSON object')
        return self.call('POST', self._resource_path(name), payload)

    def resource_set(self, name, identifier, payload):
        resource = self.resource(name)
        if resource.get('readonly'):
            raise UnifiError('%s is read-only' % name)
        if not isinstance(payload, dict):
            raise UnifiError('payload must be a JSON object')
        if resource.get('settings_key'):
            # Settings sections: fetch the section, merge the edited fields
            # over it, PUT the whole object. A partial save must never wipe
            # fields the plugin does not model.
            section = self._settings_section(resource['settings_key'])
            body = dict(section or {})
            body.update(payload)
            body['_id'] = (section or {}).get('_id', identifier)
            return self.call('PUT', resource['set_path'], body)
        path = resource.get('set_path') or (self._resource_path(name) + '/{identifier}')
        if '{identifier}' in path:
            path = path.replace('{identifier}', urllib.parse.quote(identifier, safe=''))
        body = dict(payload or {})
        # Both the singleton setter and the REST setter key on _id.
        body['_id'] = identifier
        return self.call('PUT', path, body)

    def _settings_section(self, key):
        data = self.get('s/{site}/get/setting')
        sections = data.get('data') if isinstance(data, dict) else data
        for section in sections or []:
            if section.get('key') == key:
                return section
        raise UnifiError('no settings section %r on the controller' % key)

    def resource_delete(self, name, identifier):
        resource = self.resource(name)
        if resource.get('readonly'):
            raise UnifiError('%s is read-only' % name)
        if resource.get('singleton'):
            raise UnifiError('%s is a singleton object and cannot be deleted' % name)
        return self.call('DELETE', self._resource_path(name) + '/'
                         + urllib.parse.quote(identifier, safe=''))

    def _require_classic(self, what):
        self.connect()
        if self.mode == 'api-key':
            raise UnifiError(
                '%s need the classic API: add a local account in the plugin '
                'settings' % what)

    def device_command(self, device_id, action):
        if action in LED_COMMANDS:
            # The status LED override is a field on the device document, so
            # it goes to the REST store like resource_set, keyed on _id.
            self._require_classic('LED control')
            device_id = self._device_document_id(device_id)
            return self.call('PUT', 's/{site}/rest/device/'
                             + urllib.parse.quote(device_id, safe=''),
                             {'led_override': LED_COMMANDS[action]})
        if action not in DEVICE_COMMANDS:
            raise UnifiError('unknown device action %r' % action)
        self._require_classic('device commands')
        mac = self._device_mac(device_id)
        return self.call('POST', 's/{site}/cmd/devmgr',
                         {'cmd': action, 'mac': mac})

    def _device_document_id(self, device_id):
        """The REST device store keys on the 24-hex _id. MAC-shaped
        identifiers resolve through the device list, mirroring
        _device_mac."""
        if not MAC_RE.match(device_id):
            return device_id
        for device in self.resource_list('devices'):
            if device.get('mac') == device_id:
                if not device.get('_id'):
                    break
                return device['_id']
        raise UnifiError('no device found for identifier %r' % device_id)

    MANAGERS = ('stamgr', 'devmgr', 'evtmgr', 'hotspot', 'sitemgr', 'backup')

    def manager_command(self, manager, cmd, payload=None):
        """POST cmd/<manager> with {cmd, **payload}. Unlocks alert
        archiving, voucher create/revoke/extend, site add/rename and PoE
        power-cycle without bespoke configd plumbing per command."""
        if manager not in self.MANAGERS:
            raise UnifiError('unknown command manager %r' % manager)
        self._require_classic('manager commands')
        body = dict(payload or {})
        body['cmd'] = cmd
        return self.call('POST', 's/{site}/cmd/%s' % manager, body)

    def set_port_overrides(self, device_id, overrides):
        """Replace the device's port_overrides array. Whole-array
        replacement is the controller's own semantics; the caller must send
        every port it wants kept. Validated minimally here (port_idx)."""
        self._require_classic('port overrides')
        if not isinstance(overrides, list):
            raise UnifiError('port overrides must be a JSON array')
        for entry in overrides:
            if not isinstance(entry, dict) or 'port_idx' not in entry:
                raise UnifiError('every port override needs a port_idx')
        doc_id = None
        for device in self.resource_list('devices'):
            if device.get('_id') == device_id or device.get('mac') == device_id:
                doc_id = device.get('_id')
                break
        if not doc_id:
            raise UnifiError('no device found for identifier %r' % device_id)
        return self.call('PUT', 's/{site}/rest/device/'
                         + urllib.parse.quote(str(doc_id), safe=''),
                         {'port_overrides': overrides})

    def _device_mac(self, device_id):
        """cmd/devmgr keys on the device MAC. Row identifiers from the UI
        are usually _id values, so resolve those through the device list;
        MAC-shaped identifiers pass through untouched."""
        if MAC_RE.match(device_id):
            return device_id
        for device in self.resource_list('devices'):
            if device.get('_id') == device_id:
                mac = device.get('mac')
                if not mac:
                    break
                return mac
        raise UnifiError('no device found for identifier %r' % device_id)

    def client_command(self, mac, action, minutes=None):
        if action not in CLIENT_COMMANDS:
            raise UnifiError('unknown client action %r' % action)
        self._require_classic('client commands')
        payload = {'cmd': action, 'mac': mac}
        if action == 'authorize-guest':
            payload['minutes'] = int(minutes) if minutes else 480
        return self.call('POST', 's/{site}/cmd/stamgr', payload)

    def health(self):
        self._require_classic('site health')
        return self.get('s/{site}/stat/health').get('data') or []


# ---------------------------------------------------------------------------
# Command line interface
# ---------------------------------------------------------------------------

def registry():
    """Serialisable view of the resource table for the frontend."""
    out = {}
    for name, resource in RESOURCES.items():
        out[name] = {
            'label': resource['label'],
            'columns': resource.get('columns', []),
            'fields': resource.get('fields', []),
            'readonly': bool(resource.get('readonly')),
            'singleton': bool(resource.get('singleton')),
        }
    return out


def _payload(args):
    if args.payload_file:
        try:
            with open(args.payload_file, 'r') as handle:
                return json.load(handle)
        except OSError as exc:
            raise UnifiError('cannot read payload file: %s' % exc)
        except ValueError as exc:
            raise UnifiError('payload file is not valid JSON: %s' % exc)
    if args.payload:
        try:
            return json.loads(args.payload)
        except ValueError as exc:
            raise UnifiError('payload is not valid JSON: %s' % exc)
    return {}


def build_parser():
    parser = argparse.ArgumentParser(description='UniFi Network helper for OPNsense')
    parser.add_argument('--config', default=DEFAULT_CONFIG,
                        help='plugin configuration JSON (default: %(default)s)')
    parser.add_argument('--state-dir', default=DEFAULT_STATE_DIR,
                        help='session cache directory (default: %(default)s)')
    parser.add_argument('--site', help='override the configured site')
    parser.add_argument('--timeout', type=int, default=20)
    sub = parser.add_subparsers(dest='command')

    sub.add_parser('describe', help='report connection and authentication state')
    sub.add_parser('resources', help='print the resource registry')
    sub.add_parser('health', help='controller and site health')
    sub.add_parser('sites', help='list sites')

    listing = sub.add_parser('list', help='list a resource')
    listing.add_argument('resource')

    single = sub.add_parser('get', help='fetch one resource entry')
    single.add_argument('resource')
    single.add_argument('identifier')

    add = sub.add_parser('add', help='create a resource entry')
    add.add_argument('resource')
    add.add_argument('--payload')
    add.add_argument('--payload-file')

    change = sub.add_parser('set', help='update a resource entry')
    change.add_argument('resource')
    change.add_argument('identifier')
    change.add_argument('--payload')
    change.add_argument('--payload-file')

    delete = sub.add_parser('delete', help='delete a resource entry')
    delete.add_argument('resource')
    delete.add_argument('identifier')

    device = sub.add_parser('device', help='run a device command')
    device.add_argument('identifier')
    device.add_argument('action')

    command = sub.add_parser('command', help='run a whitelisted cmd/<manager> command')
    command.add_argument('manager')
    command.add_argument('cmd')

    portoverride = sub.add_parser('portoverride',
                                  help='replace a device port_overrides array')
    portoverride.add_argument('identifier')
    portoverride.add_argument('--payload')
    portoverride.add_argument('--payload-file')

    client = sub.add_parser('client', help='run a client command')
    client.add_argument('identifier')
    client.add_argument('action')
    client.add_argument('minutes', nargs='?', type=int, default=None,
                        help='guest minutes for authorize-guest')

    raw = sub.add_parser('raw', help='talk to an arbitrary API path')
    raw.add_argument('method')
    raw.add_argument('path')
    raw.add_argument('--payload')
    raw.add_argument('--payload-file')

    return parser


def dispatch(client, args):
    if args.command == 'describe':
        return client.describe()
    if args.command == 'resources':
        return registry()
    if args.command == 'health':
        return client.health()
    if args.command == 'sites':
        return client.resource_list('sites')
    if args.command == 'list':
        return client.resource_list(args.resource)
    if args.command == 'get':
        return client.resource_get(args.resource, args.identifier)
    if args.command == 'add':
        return client.resource_add(args.resource, _payload(args))
    if args.command == 'set':
        return client.resource_set(args.resource, args.identifier, _payload(args))
    if args.command == 'delete':
        return client.resource_delete(args.resource, args.identifier)
    if args.command == 'device':
        return client.device_command(args.identifier, args.action)
    if args.command == 'command':
        return client.manager_command(args.manager, args.cmd, _payload(args))
    if args.command == 'portoverride':
        return client.set_port_overrides(args.identifier, _payload(args))
    if args.command == 'client':
        return client.client_command(args.identifier, args.action,
                                     getattr(args, 'minutes', None))
    if args.command == 'raw':
        return client.raw(args.method.upper(), args.path, _payload(args) or None)
    raise UnifiError('no command given')


def main(argv=None):
    parser = build_parser()
    args = parser.parse_args(argv)
    if not args.command:
        parser.print_help(sys.stderr)
        return 2
    try:
        config = read_json_file(args.config)
        if args.site:
            config['site'] = args.site
        client = UnifiClient(config, state_dir=args.state_dir, timeout=args.timeout)
        result = dispatch(client, args)
        json.dump({'ok': True, 'data': result}, sys.stdout)
        sys.stdout.write('\n')
        return 0
    except UnifiError as exc:
        # Exit zero even on errors: configd script_output actions swallow
        # stdout on a nonzero exit, which would turn every actionable error
        # envelope into a bare "Execute error" at the PHP layer.
        json.dump({'ok': False, 'error': str(exc), 'status': exc.status}, sys.stdout)
        sys.stdout.write('\n')
        return 0
    except Exception as exc:  # unexpected: still answer with an envelope
        import traceback
        traceback.print_exc(file=sys.stderr)
        json.dump({'ok': False, 'error': 'unexpected failure: %s' % exc,
                   'status': None}, sys.stdout)
        sys.stdout.write('\n')
        return 0
    except KeyboardInterrupt:
        return 130


if __name__ == '__main__':
    sys.exit(main())
