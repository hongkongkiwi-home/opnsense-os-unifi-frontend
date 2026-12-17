#!/bin/sh
# Uninstall os-unifi-frontend from an OPNsense box (run as root).
# Stops both daemons, removes plugin files, config and state.
set -eu
echo "==> Stopping the console proxy and MCP server..."
if [ -x /usr/local/opnsense/scripts/OPNsense/UnifiFrontend/unifi-frontend-proxy ]; then
    /usr/local/opnsense/scripts/OPNsense/UnifiFrontend/unifi-frontend-proxy stop \
        --config /usr/local/etc/unifi-frontend/proxy.json \
        --pidfile /var/run/unifi_frontend_proxy.pid >/dev/null 2>&1 || true
fi
if [ -x /usr/local/opnsense/scripts/OPNsense/UnifiFrontend/unifi-frontend-mcp ]; then
    /usr/local/opnsense/scripts/OPNsense/UnifiFrontend/unifi-frontend-mcp stop \
        --config /usr/local/etc/unifi-frontend/mcp.json \
        --pidfile /var/run/unifi_frontend_mcp.pid >/dev/null 2>&1 || true
fi

echo "==> Removing plugin files..."
# unifi-frontend-api (helper CLI) and unifi-frontend-mcp live in the same
# scripts directory and go with it.
rm -rf /usr/local/opnsense/scripts/OPNsense/UnifiFrontend \
       /usr/local/opnsense/version/unifi-frontend \
       /usr/local/opnsense/mvc/app/controllers/OPNsense/UnifiFrontend \
       /usr/local/opnsense/mvc/app/models/OPNsense/UnifiFrontend \
       /usr/local/opnsense/mvc/app/views/OPNsense/UnifiFrontend \
       /usr/local/opnsense/mvc/app/library/OPNsense/UnifiFrontend \
       /usr/local/opnsense/service/conf/actions.d/actions_unifi_frontend.conf \
       /usr/local/opnsense/service/templates/OPNsense/UnifiFrontend \
       /usr/local/opnsense/www/js/widgets/UniFiFrontend.js \
       /usr/local/opnsense/www/js/widgets/UniFiClients.js \
       /usr/local/opnsense/www/js/widgets/UniFiWifi.js \
       /usr/local/opnsense/www/js/widgets/Metadata/UniFiFrontend.xml \
       /usr/local/opnsense/www/js/widgets/Metadata/UniFiClients.xml \
       /usr/local/opnsense/www/js/widgets/Metadata/UniFiWifi.xml \
       /usr/local/etc/rc.d/unifi_frontend_proxy \
       /usr/local/share/os-unifi-frontend/live-check.sh \
       /usr/local/etc/rc.d/unifi_frontend_mcp \
       /usr/local/etc/inc/plugins.inc.d/unifi_frontend.inc \
       /etc/newsyslog.conf.d/unifi-frontend.conf \
       /etc/rc.conf.d/unifi_frontend_proxy \
       /etc/rc.conf.d/unifi_frontend_mcp \
       /var/run/unifi_frontend_proxy.pid \
       /var/run/unifi_frontend_mcp.pid \
       /var/log/unifi_frontend_proxy.log \
       /var/log/unifi_frontend_mcp.log

rmdir /usr/local/share/os-unifi-frontend 2>/dev/null || true

echo "==> Removing config and state..."
rm -rf /usr/local/etc/unifi-frontend /var/db/unifi-frontend

echo "==> Reloading services..."
if [ -f /usr/local/etc/rc.d/configd ]; then
    /usr/local/etc/rc.d/configd restart
fi
rm -f /tmp/opnsense_menu_cache.xml /tmp/opnsense_acl_cache.json
if [ -f /usr/local/etc/rc.configure_plugins ]; then
    /usr/local/etc/rc.configure_plugins POST_DEINSTALL
fi
echo "==> Uninstalled. The UniFi controller itself was not touched."
