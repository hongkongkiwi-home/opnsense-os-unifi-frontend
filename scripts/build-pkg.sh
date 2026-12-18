#!/bin/sh
# Build a native FreeBSD/OPNsense .pkg archive (os-unifi-frontend-<version>.pkg).
# Run scripts/build-freebsd.sh first (dist/unifi-frontend-proxy-freebsd-amd64),
# or run this on FreeBSD where the daemon can be built in place.
set -eu
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
VERSION="$(awk -F= '/^PLUGIN_VERSION/ {gsub(/[ \t]/, "", $2); print $2; exit}' "$REPO_ROOT/Makefile" 2>/dev/null || echo 1.0.0)"
STAGE="$REPO_ROOT/dist/pkg-stage"
OUT_DIR="$REPO_ROOT/dist"
BIN_SRC="$REPO_ROOT/dist/unifi-frontend-proxy-freebsd-amd64"

rm -rf "$STAGE"
mkdir -p "$STAGE/usr/local" "$OUT_DIR"
cp -R "$REPO_ROOT/src/opnsense" "$STAGE/usr/local/"
# Never ship dev-machine bytecode.
find "$STAGE" -name __pycache__ -type d -exec rm -rf {} + 2>/dev/null || true
cp -R "$REPO_ROOT/src/usr/local/etc" "$STAGE/usr/local/etc"
if [ -f "$BIN_SRC" ]; then
    install -m 0755 "$BIN_SRC" "$STAGE/usr/local/opnsense/scripts/OPNsense/UnifiFrontend/unifi-frontend-proxy"
    for name in unifi-frontend-api unifi-frontend-mcp; do
        [ -f "$REPO_ROOT/dist/$name-freebsd-amd64" ] && \
            install -m 0755 "$REPO_ROOT/dist/$name-freebsd-amd64" \
                "$STAGE/usr/local/opnsense/scripts/OPNsense/UnifiFrontend/$name"
    done
elif [ "$(uname -s)" = "FreeBSD" ]; then
    (cd "$REPO_ROOT/daemon" && cargo build --release)
    for name in unifi-frontend-proxy unifi-frontend-api unifi-frontend-mcp; do
        install -m 0755 "$REPO_ROOT/daemon/target/release/$name" \
            "$STAGE/usr/local/opnsense/scripts/OPNsense/UnifiFrontend/$name"
    done
else
    echo "ERROR: dist/unifi-frontend-proxy-freebsd-amd64 missing; run scripts/build-freebsd.sh first." >&2
    exit 1
fi
chmod 0755 "$STAGE/usr/local/opnsense/scripts/OPNsense/UnifiFrontend/"* \
           "$STAGE/usr/local/etc/rc.d/"* 2>/dev/null
# Ship the on-box verification script with the package.
mkdir -p "$STAGE/usr/local/share/os-unifi-frontend"
install -m 0755 "$REPO_ROOT/scripts/live-check.sh" \
    "$STAGE/usr/local/share/os-unifi-frontend/live-check.sh"
(cd "$STAGE" && find usr -type f | sed 's|^|/|' | sort) > "$STAGE/plist"
# pkg refuses to install with a mismatched ABI, so never guess silently.
# Verified on the production firewall: OPNsense 26.7 runs a FreeBSD 15.1
# base, so cross builds default to FreeBSD:15:amd64 (build-freebsd.sh's
# 14.4-linked binaries run fine on it); use ABI=FreeBSD:14:amd64 for
# 25.x boxes. Building on FreeBSD picks the running base automatically.
if [ -z "${ABI:-}" ]; then
    if [ "$(uname -s)" = "FreeBSD" ]; then
        ABI="FreeBSD:$(freebsd-version | cut -d. -f1):amd64"
    else
        ABI="FreeBSD:15:amd64"
    fi
fi
(cat > "$STAGE/+MANIFEST" <<EOF
name: "os-unifi-frontend"
version: "${VERSION}"
origin: "net-mgmt/os-unifi-frontend"
categories: ["net-mgmt"]
licenses: ["BSD2CLAUSE"]
comment: "UniFi controller frontend: devices, clients, WLANs, networks, firewall, console and MCP"
www: "https://github.com/hongkongkiwi-selfhosted/opnsense-os-unifi-frontend"
maintainer: "andy@starship.nexus"
prefix: "/"
abi: "${ABI}"
desc: "Drives an existing UniFi Network Application from the OPNsense GUI: inventory, WLAN/network/firewall/port-profile/port-forward editing, device and client actions, an embedded console tab served by a Rust TLS proxy, an optional MCP server for agents, and a dashboard widget."
scripts: {
  post-install: "if [ -f /usr/local/etc/rc.d/configd ]; then /usr/local/etc/rc.d/configd restart; fi\\nif [ -f /usr/local/opnsense/mvc/script/run_migrations.php ]; then /usr/local/opnsense/mvc/script/run_migrations.php OPNsense/UnifiFrontend; fi\\nif [ -x /usr/local/sbin/configctl ]; then /usr/local/sbin/configctl template reload OPNsense/UnifiFrontend >/dev/null 2>&1 || true; fi\\nrm -f /tmp/opnsense_menu_cache.xml /tmp/opnsense_acl_cache.json\\nif [ -f /usr/local/etc/rc.configure_plugins ]; then /usr/local/etc/rc.configure_plugins POST_INSTALL; fi"
  pre-deinstall: "/usr/local/opnsense/scripts/OPNsense/UnifiFrontend/unifi-frontend-proxy stop --config /usr/local/etc/unifi-frontend/proxy.json --pidfile /var/run/unifi_frontend_proxy.pid >/dev/null 2>&1 || true\\n/usr/local/opnsense/scripts/OPNsense/UnifiFrontend/unifi-frontend-mcp stop --config /usr/local/etc/unifi-frontend/mcp.json --pidfile /var/run/unifi_frontend_mcp.pid >/dev/null 2>&1 || true"
  post-deinstall: "rm -f /etc/newsyslog.conf.d/unifi-frontend.conf\\nrm -f /etc/rc.conf.d/unifi_frontend_proxy /etc/rc.conf.d/unifi_frontend_mcp\\nrm -f /tmp/opnsense_menu_cache.xml /tmp/opnsense_acl_cache.json\\nif [ -f /usr/local/etc/rc.configure_plugins ]; then /usr/local/etc/rc.configure_plugins POST_DEINSTALL; fi\\nrm -rf /usr/local/etc/unifi-frontend /var/db/unifi-frontend"
}
EOF
)
if command -v pkg >/dev/null 2>&1 && [ "$(uname -s)" = "FreeBSD" ]; then
    pkg create -M "$STAGE/+MANIFEST" -r "$STAGE" -p "$STAGE/plist" -o "$OUT_DIR"
    ls -lh "$OUT_DIR"/os-unifi-frontend-*.pkg
else
    echo "==> Staged FreeBSD package manifest & plist in $STAGE (run on FreeBSD with 'pkg create' to emit .pkg)"
fi
