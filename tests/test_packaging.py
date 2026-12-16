#!/usr/bin/env python3
"""Packaging checks: configd actions, XML, +TARGETS and API wiring.

Run: python3 tests/test_packaging.py
"""

import os
import re
import stat
import unittest
import xml.etree.ElementTree as ET

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
SRC = os.path.join(ROOT, 'src', 'opnsense')
UNIFI = os.path.join(SRC, 'mvc', 'app', 'models', 'OPNsense', 'UnifiFrontend')
CONTROLLERS = os.path.join(SRC, 'mvc', 'app', 'controllers', 'OPNsense', 'UnifiFrontend')
ACTIONS = os.path.join(SRC, 'service', 'conf', 'actions.d', 'actions_unifi_frontend.conf')
TEMPLATE_DIR = os.path.join(SRC, 'service', 'templates', 'OPNsense', 'UnifiFrontend')
VIEWS_DIR = os.path.join(SRC, 'mvc', 'app', 'views', 'OPNsense', 'UnifiFrontend')
VIEW = os.path.join(VIEWS_DIR, 'index.volt')
COLLECTION = os.path.join(VIEWS_DIR, 'partials', 'collection.volt')
WIDGET_DIR = os.path.join(SRC, 'www', 'js', 'widgets')
WIDGET_META_DIR = os.path.join(WIDGET_DIR, 'Metadata')
LIBRARY = os.path.join(SRC, 'mvc', 'app', 'library', 'OPNsense', 'UnifiFrontend', 'Client.php')

# command path -> expected number of %s placeholders
EXPECTED_ACTIONS = {
    'describe': 0, 'describe_force': 0, 'registry': 0, 'health': 0,
    'list': 1, 'get': 2, 'add': 2, 'set': 3, 'delete': 2,
    'device': 2, 'client': 3, 'command': 3, 'portoverride': 2,
    'raw': 2, 'raw_write': 3,
    'detect': 0, 'diagnostics': 0, 'controller_status': 0, 'controller_restart': 0,
    'proxy_start': 0, 'proxy_stop': 0, 'proxy_status': 0, 'proxy_restart': 0,
    'mcp_start': 0, 'mcp_stop': 0, 'mcp_status': 0, 'mcp_restart': 0,
}


def parse_actions():
    sections = {}
    current = None
    with open(ACTIONS) as handle:
        for raw in handle:
            line = raw.strip()
            if not line or line.startswith('#'):
                continue
            if line.startswith('[') and line.endswith(']'):
                current = line[1:-1]
                sections[current] = {}
                continue
            if current is None or ':' not in line:
                raise AssertionError('unparseable action line: %r' % line)
            key, value = line.split(':', 1)
            sections[current][key.strip()] = value.strip()
    return sections


def view_files():
    found = []
    for base, _dirs, names in os.walk(VIEWS_DIR):
        for name in names:
            if name.endswith('.volt'):
                found.append(os.path.join(base, name))
    return sorted(found)


def unifi_actions():
    with open(LIBRARY) as handle:
        text = handle.read()
    match = re.search(r'protected static \$actions = \[(.*?)\];', text, re.S)
    if not match:
        raise AssertionError('cannot find the action allowlist in Client.php')
    return re.findall(r"'([a-z_]+)'", match.group(1))


class ActionTests(unittest.TestCase):
    def setUp(self):
        self.actions = parse_actions()

    def test_expected_actions_present(self):
        self.assertEqual(sorted(self.actions), sorted(EXPECTED_ACTIONS))

    def test_placeholders_match_arguments(self):
        for name, expected in EXPECTED_ACTIONS.items():
            parameters = self.actions[name].get('parameters', '')
            self.assertEqual(parameters.count('%s'), expected,
                             '%s declares %d placeholders, expected %d'
                             % (name, parameters.count('%s'), expected))

    def test_action_fields(self):
        for name, section in self.actions.items():
            self.assertIn('command', section, name)
            self.assertIn('type', section, name)
            self.assertIn(section['type'], ('script', 'script_output', 'stream_output', 'inline'))
            self.assertTrue(section['command'].startswith('/'), name)

    def test_commands_exist_in_the_plugin(self):
        for name, section in self.actions.items():
            command = section['command'].split(' ')[0]
            self.assertTrue(command.startswith('/usr/local/opnsense/'),
                            '%s points outside /usr/local/opnsense: %s' % (name, command))
            local = os.path.join(SRC, command[len('/usr/local/opnsense/'):])
            self.assertTrue(os.path.isfile(local),
                            '%s references %s, which is not in the plugin' % (name, command))
            mode = os.stat(local).st_mode
            self.assertTrue(mode & stat.S_IXUSR, '%s is not executable' % local)

    def test_client_allowlist_matches_configd(self):
        self.assertEqual(sorted(unifi_actions()), sorted(EXPECTED_ACTIONS))

    def test_client_command_carries_guest_minutes(self):
        # The [client] action takes mac, command and guest minutes; the GUI
        # must send minutes for authorize-guest and the helper must accept
        # the optional third argument.
        self.assertEqual(self.actions['client']['parameters'].count('%s'), 3)
        with open(COLLECTION) as handle:
            volt = handle.read()
        self.assertIn('authorize-guest', volt)
        self.assertIn('payload.minutes', volt)


class XmlTests(unittest.TestCase):
    def test_model_is_valid_xml(self):
        tree = ET.parse(os.path.join(UNIFI, 'UnifiFrontend.xml'))
        root = tree.getroot()
        self.assertEqual(root.findtext('mount'), '//OPNsense/UnifiFrontend')
        self.assertIsNotNone(root.findtext('version'))
        self.assertTrue(len(root.findall('./items/general/')) >= 5)

    def test_menu_points_at_the_controller(self):
        tree = ET.parse(os.path.join(UNIFI, 'Menu', 'Menu.xml'))
        # The menu parser copies XML attributes only (MenuItem::addXmlNode),
        # so the url must be an attribute, not a child element.
        node = tree.getroot().find('./Services/UnifiFrontend')
        url = node.get('url')
        self.assertEqual(url, '/ui/unifi-frontend/')
        self.assertIsNotNone(node.get('VisibleName'))
        # The area pages are menu children; each must resolve to a controller
        # action and a view, or the entry would 404.
        children = list(node)
        self.assertTrue(children)
        for child in children:
            slug = child.get('url', '').strip('/').split('/')[-1]
            self.assertTrue(slug, child.tag)
            self.assertTrue(child.get('url', '').startswith('/ui/unifi-frontend/'), child.tag)
            self.assertIsNotNone(child.get('VisibleName'))
            name = slug.capitalize()
            controller = os.path.join(CONTROLLERS, name + 'Controller.php')
            self.assertTrue(os.path.isfile(controller), controller)
            with open(controller) as handle:
                self.assertIn('indexAction', handle.read())
            view = os.path.join(VIEWS_DIR, name, 'index.volt')
            self.assertTrue(os.path.isfile(view), view)

    def test_acl_covers_pages_and_api(self):
        tree = ET.parse(os.path.join(UNIFI, 'ACL', 'ACL.xml'))
        patterns = set()
        for node in tree.getroot().iter('pattern'):
            patterns.add(node.text)
        self.assertIn('ui/unifi-frontend/*', patterns)
        self.assertIn('api/unifi-frontend/*', patterns)

    def test_form_fields_exist_in_the_model(self):
        model = ET.parse(os.path.join(UNIFI, 'UnifiFrontend.xml')).getroot()
        known = set()
        for group in model.find('items'):
            for field in group:
                known.add('%s.%s.%s' % ('unifi', group.tag, field.tag))
        for form in ('general.xml', 'console.xml', 'mcp.xml'):
            tree = ET.parse(os.path.join(CONTROLLERS, 'forms', form))
            for field in tree.getroot().findall('field'):
                field_id = field.findtext('id')
                self.assertIn(field_id, known, '%s is not in the model' % field_id)


class TargetTests(unittest.TestCase):
    def test_targets_reference_existing_templates(self):
        with open(os.path.join(TEMPLATE_DIR, '+TARGETS')) as handle:
            lines = [line.strip() for line in handle if line.strip()]
        self.assertTrue(lines)
        allowed = ('/usr/local/etc/unifi-frontend/', '/etc/newsyslog.conf.d/',
                   '/etc/rc.conf.d/')
        for line in lines:
            parts = line.split(':')
            self.assertGreaterEqual(len(parts), 2, line)
            source, target = parts[0], parts[1]
            self.assertTrue(os.path.isfile(os.path.join(TEMPLATE_DIR, source)), source)
            self.assertTrue(target.startswith(allowed), target)
            if len(parts) >= 4 and parts[3]:
                self.assertRegex(parts[3], r'^0[0-7]{3}$', line)

    def test_secret_configs_render_0600(self):
        """config.json carries the controller password/key and mcp.json the
        bearer token; both targets must pin mode 0600 in +TARGETS."""
        with open(os.path.join(TEMPLATE_DIR, '+TARGETS')) as handle:
            lines = [line.strip() for line in handle if line.strip()]
        modes = {}
        for line in lines:
            parts = line.split(':')
            if len(parts) >= 4:
                modes[parts[1]] = parts[3]
        self.assertEqual(modes.get('/usr/local/etc/unifi-frontend/config.json'), '0600')
        self.assertEqual(modes.get('/usr/local/etc/unifi-frontend/mcp.json'), '0600')

    def test_settings_drive_the_boot_start(self):
        """Enabling a daemon in the settings must persist to boot: the
        templates render /etc/rc.conf.d/<name> and the rcvar in the rc.d
        script must match the rendered variable (ddclient pattern)."""
        with open(os.path.join(TEMPLATE_DIR, '+TARGETS')) as handle:
            targets = dict(
                line.strip().split(':', 1) for line in handle if line.strip()
            )
        for rc_name in ('unifi_frontend_proxy', 'unifi_frontend_mcp'):
            template = 'unifi_%s_rc.conf.d' % ('proxy' if 'proxy' in rc_name else 'mcp')
            self.assertEqual(targets[template], '/etc/rc.conf.d/%s' % rc_name)
            with open(os.path.join(TEMPLATE_DIR, template)) as handle:
                text = handle.read()
            self.assertIn('%s_enable="YES"' % rc_name, text)
            self.assertIn('%s_enable="NO"' % rc_name, text)
            with open(os.path.join(ROOT, 'src', 'usr', 'local', 'etc', 'rc.d', rc_name)) as handle:
                script = handle.read()
            self.assertIn('rcvar="%s_enable"' % rc_name, script)

    def test_logs_are_rotated_with_newsyslog(self):
        """The daemon logs must ship a newsyslog rule or they grow forever."""
        with open(os.path.join(TEMPLATE_DIR, '+TARGETS')) as handle:
            targets = dict(
                line.strip().split(':', 1) for line in handle if line.strip()
            )
        self.assertIn('newsyslog.conf', targets)
        # /etc/newsyslog.conf.d/ only includes *.conf; the unsuffixed
        # name would be installed but never read by newsyslog.
        # would be installed but never read by newsyslog.
        self.assertEqual(targets['newsyslog.conf'], '/etc/newsyslog.conf.d/unifi-frontend.conf')
        with open(os.path.join(TEMPLATE_DIR, 'newsyslog.conf')) as handle:
            text = handle.read()
        self.assertIn('/var/log/unifi_frontend_proxy.log', text)
        self.assertIn('/var/log/unifi_frontend_mcp.log', text)
        # Each rule signals its pidfile so the daemons can reopen the log.
        self.assertIn('/var/run/unifi_frontend_proxy.pid', text)
        self.assertIn('/var/run/unifi_frontend_mcp.pid', text)


class ServiceRegistrationTests(unittest.TestCase):
    """The plugin's daemons must appear on the Services page and dashboard
    Services widget, which read pluginctl -S -> plugins.inc.d/<name>.inc."""

    INC = os.path.join(ROOT, 'src', 'usr', 'local', 'etc', 'inc',
                       'plugins.inc.d', 'unifi_frontend.inc')

    def test_registration_file_exists(self):
        self.assertTrue(os.path.isfile(self.INC), self.INC)

    def test_services_use_plugin_configd_actions(self):
        with open(ACTIONS) as handle:
            sections = set(parse_actions())
        with open(self.INC) as handle:
            text = handle.read()
        self.assertIn('function unifi_frontend_services()', text)
        for action in ('proxy_start', 'proxy_stop', 'proxy_restart',
                       'mcp_start', 'mcp_stop', 'mcp_restart'):
            self.assertIn('unifi_frontend %s' % action, text,
                          'service registration references %s' % action)
            self.assertIn(action, sections, '%s missing from configd' % action)
        for pidfile in ('/var/run/unifi_frontend_proxy.pid',
                        '/var/run/unifi_frontend_mcp.pid'):
            self.assertIn(pidfile, text, 'status needs %s' % pidfile)

    def test_local_controller_wrapper_covers_package_names(self):
        """The unifi9 port, the os-unifi9-maxit GUI and older versioned
        ports all ship an rc.d script; the wrapper must probe the known
        names instead of assuming 'unifi'."""
        path = os.path.join(SRC, 'scripts', 'OPNsense', 'UnifiFrontend',
                            'unifi-controller-service.sh')
        with open(path) as handle:
            text = handle.read()
        for name in ('unifi', 'unifi9', 'unifi8'):
            self.assertIn(name, text)
        self.assertIn('service "$SERVICE"', text)

    def test_xmlrpc_sync_declares_the_model_section(self):
        """HA settings sync (services_sync) copies the section named here to
        the CARP peer and restarts the services listed."""
        with open(self.INC) as handle:
            text = handle.read()
        self.assertIn('function unifi_frontend_xmlrpc_sync()', text)
        self.assertIn("'section' => 'OPNsense.UnifiFrontend'", text)
        for service in ('unifi_frontend_proxy', 'unifi_frontend_mcp'):
            self.assertIn("'%s'" % service, text)


class WiringTests(unittest.TestCase):
    def test_every_api_url_in_the_view_has_a_controller_action(self):
        # settings/get comes from ApiMutableModelControllerBase, not the plugin.
        inherited = {('settings', 'get')}
        endpoints = set()
        for path in view_files():
            with open(path) as handle:
                # OPNsense actions may be camelCase in the URL (portOverrideAction).
                endpoints |= set(re.findall(r"/api/unifi-frontend/([a-z]+)/([A-Za-z]+)", handle.read()))
        endpoints -= inherited
        self.assertTrue(endpoints)
        for controller, action in sorted(endpoints):
            path = os.path.join(CONTROLLERS, 'Api', controller.capitalize() + 'Controller.php')
            self.assertTrue(os.path.isfile(path), 'missing controller for /api/unifi-frontend/%s' % controller)
            with open(path) as handle:
                text = handle.read()
            self.assertIn(action + 'Action', text,
                          '/api/unifi-frontend/%s/%s has no matching action' % (controller, action))

    def test_widget_files_exist_and_are_wired(self):
        acl = ET.parse(os.path.join(UNIFI, 'ACL', 'ACL.xml')).getroot()
        patterns = {pattern.text for pattern in acl.iter('pattern')}
        meta_files = sorted(os.path.join(WIDGET_META_DIR, name)
                            for name in os.listdir(WIDGET_META_DIR)
                            if name.endswith('.xml'))
        self.assertTrue(meta_files, 'no widget metadata')
        seen = set()
        for path in meta_files:
            widgets = list(ET.parse(path).getroot())
            self.assertTrue(widgets, path)
            for node in widgets:
                filename = node.findtext('filename')
                self.assertTrue(os.path.isfile(os.path.join(WIDGET_DIR, filename)),
                                '%s: widget JS missing' % filename)
                self.assertTrue(node.findtext('link', '').startswith('/ui/unifi-frontend/'),
                                filename)
                endpoints = {endpoint.text for endpoint in node.iter('endpoint')}
                self.assertTrue(endpoints, filename)
                for endpoint in endpoints:
                    self.assertTrue(endpoint.startswith('/api/unifi-frontend/'), endpoint)
                    self.assertIn('api/unifi-frontend/*', patterns,
                                  'widget endpoint %s is not covered by the ACL' % endpoint)
                    match = re.match(r'/api/unifi-frontend/([a-z]+)/([A-Za-z]+)', endpoint)
                    self.assertIsNotNone(match, endpoint)
                    controller = os.path.join(
                        CONTROLLERS, 'Api', match.group(1).capitalize() + 'Controller.php')
                    self.assertTrue(os.path.isfile(controller), controller)
                    with open(controller) as handle:
                        self.assertIn(match.group(2) + 'Action', handle.read(),
                                      '%s has no action for %s' % (controller, endpoint))
                seen.add(filename)
        for expected in ('UniFiFrontend.js', 'UniFiClients.js', 'UniFiWifi.js'):
            self.assertIn(expected, seen)

    def test_manifest_deinstall_removes_rendered_files(self):
        """Nothing re-renders templates on deinstall (rc.configure_plugins only
        flushes caches), so the package manifest must delete what the templates
        wrote or the leftovers outlive the plugin."""
        with open(os.path.join(ROOT, 'scripts', 'build-pkg.sh')) as handle:
            lines = [line for line in handle.read().splitlines()
                     if line.strip().startswith('post-deinstall:')]
        self.assertEqual(len(lines), 1)
        for needle in ('/etc/newsyslog.conf.d/unifi-frontend.conf',
                       '/etc/rc.conf.d/unifi_frontend_proxy',
                       '/etc/rc.conf.d/unifi_frontend_mcp',
                       '/usr/local/etc/unifi-frontend', '/var/db/unifi-frontend'):
            self.assertIn(needle, lines[0], needle)

    def test_uninstall_covers_installed_paths(self):
        with open(os.path.join(ROOT, 'scripts', 'uninstall.sh')) as handle:
            text = handle.read()
        for needle in ('OPNsense/UnifiFrontend', 'actions_unifi_frontend.conf',
                       'unifi-frontend-proxy', 'unifi-frontend-api',
                       'unifi-frontend-mcp',
                       'rc.d/unifi_frontend_proxy', 'rc.d/unifi_frontend_mcp',
                       'UniFiFrontend.js', 'UniFiClients.js', 'UniFiWifi.js',
                       'Metadata/UniFiClients.xml', 'Metadata/UniFiWifi.xml',
                       'unifi_frontend.inc',
                       'newsyslog.conf.d/unifi-frontend.conf',
                       '/usr/local/etc/unifi-frontend', '/var/db/unifi-frontend'):
            self.assertIn(needle, text,
                          'uninstall.sh does not remove %s' % needle)

    def test_php_files_are_present(self):
        for name in ('IndexController.php', 'ClientsController.php',
                     'WifiController.php', 'NetworksController.php',
                     'DevicesController.php', 'EventsController.php',
                     'Api/SettingsController.php',
                     'Api/ResourcesController.php', 'Api/ConsoleController.php',
                     'Api/McpController.php'):
            self.assertTrue(os.path.isfile(os.path.join(CONTROLLERS, name)), name)


if __name__ == '__main__':
    unittest.main(verbosity=2)
