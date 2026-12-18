#!/bin/sh
# 1-line installer for os-unifi-frontend on OPNsense (run as root).
# Installs the plugin tree plus the prebuilt console-proxy binary; the MCP
# server and console proxy stay disabled until you enable them in the UI.
set -eu
REPO_URL="${UNIFI_PLUGIN_REPO_URL:-https://github.com/hongkongkiwi-selfhosted/opnsense-os-unifi-frontend}"
BRANCH="${UNIFI_PLUGIN_BRANCH:-main}"
TMPDIR="$(mktemp -d /tmp/unifi-frontend-plugin-install.XXXXXX)"
trap 'rm -rf "$TMPDIR"' EXIT

echo "==> Downloading opnsense-os-unifi-frontend..."
fetch -o "$TMPDIR/src.tar.gz" "${REPO_URL}/archive/refs/heads/${BRANCH}.tar.gz" || \
    curl -fL "$REPO_URL/archive/refs/heads/${BRANCH}.tar.gz" -o "$TMPDIR/src.tar.gz"
tar -xzf "$TMPDIR/src.tar.gz" -C "$TMPDIR"
SRC_DIR="$(find "$TMPDIR" -maxdepth 1 -type d -name 'opnsense-os-unifi-frontend-*' | head -n 1)"
[ -n "$SRC_DIR" ] || { echo "ERROR: failed to extract source archive" >&2; exit 1; }

echo "==> Copying plugin files to /usr/local/..."
cp -R "$SRC_DIR/src/opnsense" /usr/local/
mkdir -p /usr/local/etc
# Copy the CONTENTS: /usr/local/etc always exists, and cp -R into it
# would nest everything under /usr/local/etc/etc.
cp -R "$SRC_DIR/src/usr/local/etc/"* /usr/local/etc/
find /usr/local/opnsense /usr/local/etc/rc.d /usr/local/etc/inc -name __pycache__ -type d -exec rm -rf {} + 2>/dev/null || true
mkdir -p /usr/local/etc/unifi-frontend
if [ -f "$SRC_DIR/scripts/live-check.sh" ]; then
    mkdir -p /usr/local/share/os-unifi-frontend
    install -m 0755 "$SRC_DIR/scripts/live-check.sh" \
        /usr/local/share/os-unifi-frontend/live-check.sh
fi
BIN_DIR=/usr/local/opnsense/scripts/OPNsense/UnifiFrontend
for name in unifi-frontend-proxy unifi-frontend-api unifi-frontend-mcp; do
    if [ -f "$SRC_DIR/dist/$name-freebsd-amd64" ]; then
        install -m 0755 "$SRC_DIR/dist/$name-freebsd-amd64" "$BIN_DIR/$name"
    fi
done
if [ ! -f "$SRC_DIR/dist/unifi-frontend-proxy-freebsd-amd64" ] && command -v cargo >/dev/null 2>&1; then
    (cd "$SRC_DIR/daemon" && cargo build --release)
    for name in unifi-frontend-proxy unifi-frontend-api unifi-frontend-mcp; do
        install -m 0755 "$SRC_DIR/daemon/target/release/$name" "$BIN_DIR/$name"
    done
fi
# The tarball carries no binaries. Without the helper every page and widget
# fails with "no usable output" while the installer claims success.
if [ ! -x "$BIN_DIR/unifi-frontend-api" ]; then
    echo "ERROR: unifi-frontend-api was not installed; the plugin cannot reach the controller." >&2
    echo "       Use the .pkg (scripts/build-pkg.sh ships all three binaries) instead of this tarball installer." >&2
    exit 1
fi
chmod 0755 /usr/local/opnsense/scripts/OPNsense/UnifiFrontend/* \
           /usr/local/etc/rc.d/unifi_frontend_proxy \
           /usr/local/etc/rc.d/unifi_frontend_mcp 2>/dev/null || true

echo "==> Reloading services..."
if [ -f /usr/local/etc/rc.d/configd ]; then
    /usr/local/etc/rc.d/configd restart
fi
if [ -f /usr/local/opnsense/mvc/script/run_migrations.php ]; then
    /usr/local/opnsense/mvc/script/run_migrations.php OPNsense/UnifiFrontend || true
fi
if [ -x /usr/local/sbin/configctl ]; then
    /usr/local/sbin/configctl template reload OPNsense/UnifiFrontend >/dev/null 2>&1 || true
fi
rm -f /tmp/opnsense_menu_cache.xml /tmp/opnsense_acl_cache.json
if [ -f /usr/local/etc/rc.configure_plugins ]; then
    /usr/local/etc/rc.configure_plugins POST_INSTALL
fi
echo "==> Installed. Open Services -> UniFi Frontend, set the controller URL and credentials."
