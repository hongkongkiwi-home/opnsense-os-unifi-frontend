#!/usr/bin/env python3
"""Render the configd templates with jinja2 and check the resulting JSON.

Run: python3 tests/test_templates.py
"""

import json
import os
import unittest

try:
    import jinja2
except ImportError:  # pragma: no cover - jinja2 ships with OPNsense
    jinja2 = None

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
TEMPLATES = os.path.join(ROOT, 'src', 'opnsense', 'service', 'templates', 'OPNsense', 'UnifiFrontend')
PLUGIN = os.path.join(TEMPLATES, 'unifi_plugin_config.json')
PROXY = os.path.join(TEMPLATES, 'unifi_proxy_config.json')
MCP = os.path.join(TEMPLATES, 'unifi_frontend_mcp_config.json')
NEWSYSLOG = os.path.join(TEMPLATES, 'newsyslog.conf')
PROXY_RCD = os.path.join(TEMPLATES, 'unifi_proxy_rc.conf.d')
MCP_RCD = os.path.join(TEMPLATES, 'unifi_mcp_rc.conf.d')

FULL_CONFIG = {
    'OPNsense': {
        'UnifiFrontend': {
            'general': {
                'enabled': '1',
                'url': 'https://unifi.example.lan:8443/',
                'site': 'default',
                'controller_type': 'unifi_os',
                'api_key': 'key-123',
                'username': 'opnsense',
                'password': 'p"w\\d',
                'verify_tls': '1',
                'timeout': '25',
            },
            'console': {
                'enabled': '1',
                'port': '8447',
                'listen': '127.0.0.1',
                'use_webgui_cert': '1',
                'cert': '',
                'key': '',
                'verify_upstream': '0',
                'allow_cidrs': '10.0.0.0/8, 192.168.10.0/24',
            },
            'mcp': {
                'enabled': '1',
                'port': '8201',
                'listen': '127.0.0.1',
                'read_only': '1',
                'token': 'tok-abc',
                'allow_cidrs': '',
            },
        },
    },
}


class _ConfigdHelpers(object):
    """Minimal stand-in for the helpers configd injects into templates."""
    def __init__(self, config):
        self.config = config

    def empty(self, path):
        node = self.config
        for part in path.split('.'):
            if not isinstance(node, dict) or part not in node:
                return True
            node = node[part]
        return str(node).strip().lower() in ('', '0', 'false', 'no', 'none')


@unittest.skipIf(jinja2 is None, 'jinja2 is not installed')
class TemplateTests(unittest.TestCase):
    def render(self, path, config, strict=False):
        return json.loads(self.render_text(path, config, strict))

    def render_text(self, path, config, strict=False):
        """Render without parsing as JSON, with a configd-style `helpers`
        global: helpers.empty('a.b.c') is true when the node is missing or
        unset, exactly what configd feeds templates on the box."""
        loader = jinja2.FileSystemLoader(TEMPLATES)
        undefined = jinja2.StrictUndefined if strict else jinja2.Undefined
        env = jinja2.Environment(loader=loader, undefined=undefined,
                                 keep_trailing_newline=True)
        env.globals['helpers'] = _ConfigdHelpers(config)
        return env.get_template(os.path.basename(path)).render(**config)

    def test_plugin_config_values(self):
        data = self.render(PLUGIN, FULL_CONFIG)
        self.assertEqual(data['url'], 'https://unifi.example.lan:8443')
        self.assertEqual(data['site'], 'default')
        self.assertEqual(data['api_key'], 'key-123')
        self.assertEqual(data['password'], 'p"w\\d')
        # underscore option keys are normalised for the helper script
        self.assertEqual(data['controller_type'], 'unifi-os')
        self.assertTrue(data['verify_tls'])
        self.assertTrue(data['enabled'])
        self.assertEqual(data['timeout'], 25)

    def test_plugin_config_carries_the_enabled_toggle(self):
        """general.enabled must reach the helper: it gates every request."""
        config = json.loads(json.dumps(FULL_CONFIG))
        config['OPNsense']['UnifiFrontend']['general']['enabled'] = '0'
        data = self.render(PLUGIN, config)
        self.assertFalse(data['enabled'])

    def test_proxy_config_values(self):
        data = self.render(PROXY, FULL_CONFIG)
        self.assertTrue(data['enabled'])
        self.assertEqual(data['port'], 8447)
        self.assertEqual(data['listen'], '127.0.0.1')
        self.assertEqual(data['upstream'], 'https://unifi.example.lan:8443')
        self.assertFalse(data['verify_upstream'])
        self.assertEqual(data['allow_cidrs'], ['10.0.0.0/8', '192.168.10.0/24'])
        self.assertEqual(data['cert'], '/usr/local/etc/unifi-frontend/tls.crt')
        self.assertEqual(data['key'], '/usr/local/etc/unifi-frontend/tls.key')

    def test_custom_certificate_paths(self):
        config = json.loads(json.dumps(FULL_CONFIG))
        console = config['OPNsense']['UnifiFrontend']['console']
        console['use_webgui_cert'] = '0'
        console['cert'] = '/root/cert.pem'
        console['key'] = '/root/key.pem'
        data = self.render(PROXY, config)
        self.assertEqual(data['cert'], '/root/cert.pem')
        self.assertEqual(data['key'], '/root/key.pem')

    def test_empty_allow_cidrs(self):
        config = json.loads(json.dumps(FULL_CONFIG))
        config['OPNsense']['UnifiFrontend']['console']['allow_cidrs'] = ''
        data = self.render(PROXY, config)
        self.assertEqual(data['allow_cidrs'], [])

    def test_mcp_config_values(self):
        data = self.render(MCP, FULL_CONFIG)
        self.assertTrue(data['enabled'])
        self.assertEqual(data['port'], 8201)
        self.assertEqual(data['listen'], '127.0.0.1')
        self.assertTrue(data['read_only'])
        self.assertEqual(data['token'], 'tok-abc')
        self.assertEqual(data['allow_cidrs'], [])
        self.assertEqual(data['controller_config'],
                         '/usr/local/etc/unifi-frontend/config.json')

    def test_mcp_config_defaults_to_off_and_locked_down(self):
        config = {'OPNsense': {'UnifiFrontend': {'general': FULL_CONFIG['OPNsense']['UnifiFrontend']['general']}}}
        data = self.render(MCP, config)
        self.assertFalse(data['enabled'])
        self.assertEqual(data['port'], 8201)
        self.assertEqual(data['listen'], '127.0.0.1')
        self.assertFalse(data['read_only'])
        self.assertEqual(data['token'], '')

    def test_mcp_config_feeds_the_daemon(self):
        """The rendered MCP config must be accepted by the server parser."""
        import sys
        sys.path.insert(0, os.path.join(ROOT, 'src', 'opnsense', 'scripts', 'OPNsense', 'UnifiFrontend'))
        import unifi_frontend_mcp as unifi_mcp
        data = self.render(MCP, FULL_CONFIG)
        app = unifi_mcp.McpServer(data)
        self.assertEqual(app.listen, '127.0.0.1')
        self.assertEqual(app.port, 8201)
        self.assertTrue(app.read_only)
        self.assertEqual(app.token, 'tok-abc')
        self.assertTrue(len(app.tools.tools) >= 10)

    def test_fresh_install_renders_defaults(self):
        for config in ({}, {'OPNsense': {}}, {'OPNsense': {'UnifiFrontend': {}}}):
            plugin = self.render(PLUGIN, config)
            self.assertEqual(plugin['url'], '')
            self.assertEqual(plugin['site'], 'default')
            self.assertEqual(plugin['controller_type'], 'auto')
            self.assertTrue(plugin['verify_tls'])
            self.assertTrue(plugin['enabled'])
            self.assertEqual(plugin['timeout'], 20)

            proxy = self.render(PROXY, config)
            self.assertFalse(proxy['enabled'])
            self.assertEqual(proxy['port'], 8200)
            self.assertEqual(proxy['listen'], '0.0.0.0')
            self.assertEqual(proxy['upstream'], '')
            self.assertEqual(proxy['allow_cidrs'], [])

            mcp = self.render(MCP, config)
            self.assertFalse(mcp['enabled'])
            self.assertEqual(mcp['port'], 8201)
            self.assertEqual(mcp['listen'], '127.0.0.1')
            self.assertFalse(mcp['read_only'])
            self.assertEqual(mcp['token'], '')

    def test_strict_undefined_does_not_explode(self):
        for config in ({}, {'OPNsense': {}}):
            self.render(PLUGIN, config, strict=True)
            self.render(PROXY, config, strict=True)
            self.render(MCP, config, strict=True)
            self.render_text(PROXY_RCD, config, strict=True)
            self.render_text(MCP_RCD, config, strict=True)

    def test_newsyslog_render(self):
        """The rotation file must land with a .conf suffix and carry one
        entry per enabled daemon log."""
        config = {'OPNsense': {'UnifiFrontend': {
            'console': {'enabled': '1'},
            'mcp': {'enabled': '0'},
        }}}
        rendered = self.render_text(NEWSYSLOG, config)
        self.assertIn('/var/log/unifi_frontend_proxy.log', rendered)
        self.assertNotIn('unifi_frontend_mcp.log', rendered)
        both = self.render_text(NEWSYSLOG, FULL_CONFIG)
        self.assertIn('/var/log/unifi_frontend_proxy.log', both)
        self.assertIn('/var/log/unifi_frontend_mcp.log', both)
        self.assertIn('/var/run/unifi_frontend_proxy.pid', both)
        self.assertIn('/var/run/unifi_frontend_mcp.pid', both)

    def test_proxy_config_feeds_the_daemon(self):
        """The rendered upstream must parse as an absolute http(s) URL."""
        import urllib.parse
        data = self.render(PROXY, FULL_CONFIG)
        parsed = urllib.parse.urlparse(data['upstream'])
        self.assertEqual(parsed.scheme, 'https')
        self.assertEqual(parsed.hostname, 'unifi.example.lan')
        self.assertEqual(parsed.port, 8443)

    def test_allow_plain_follows_the_model(self):
        """console.allow_plain is a user choice, the template must not
        hardcode it off (the daemon gates plain HTTP itself)."""
        config = json.loads(json.dumps(FULL_CONFIG))
        data = self.render(PROXY, config)
        self.assertFalse(data['allow_plain'])
        config['OPNsense']['UnifiFrontend']['console']['allow_plain'] = '1'
        self.assertTrue(self.render(PROXY, config)['allow_plain'])

    def test_rc_conf_d_renders_the_boot_state(self):
        """Enabling a daemon in the settings must render *_enable="YES" into
        /etc/rc.conf.d, disabling must render NO — that is what makes the
        rc.d scripts start the daemons at boot (ddclient pattern)."""
        self.assertIn('unifi_frontend_proxy_enable="YES"',
                      self.render_text(PROXY_RCD, FULL_CONFIG))
        self.assertIn('unifi_frontend_mcp_enable="YES"',
                      self.render_text(MCP_RCD, FULL_CONFIG))
        config = json.loads(json.dumps(FULL_CONFIG))
        config['OPNsense']['UnifiFrontend']['console']['enabled'] = '0'
        config['OPNsense']['UnifiFrontend']['mcp']['enabled'] = '0'
        self.assertIn('unifi_frontend_proxy_enable="NO"',
                      self.render_text(PROXY_RCD, config))
        self.assertIn('unifi_frontend_mcp_enable="NO"',
                      self.render_text(MCP_RCD, config))
        # A fresh install (no model section yet) must default to off.
        self.assertIn('unifi_frontend_proxy_enable="NO"',
                      self.render_text(PROXY_RCD, {}))
        self.assertIn('unifi_frontend_mcp_enable="NO"',
                      self.render_text(MCP_RCD, {}))


if __name__ == '__main__':
    unittest.main(verbosity=2)
