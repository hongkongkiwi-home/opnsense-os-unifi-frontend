#!/usr/bin/env sh
# Deploy os-unifi-frontend plugin files to an OPNsense host over SSH.
# Usage: ./scripts/deploy.sh [root@192.168.30.1]
# Builds the proxy daemon first when cargo is available, then tars src/ to
# /usr/local/ and reloads the plugin.
set -eu
HOST="${1:-root@192.168.30.1}"
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
CTL_DIR="$(mktemp -d /tmp/unifi-deploy.XXXXXX)"
CTL_SOCK="$CTL_DIR/ssh.sock"
SSH_OPTS="-o ControlMaster=auto -o ControlPath=$CTL_SOCK -o ControlPersist=60"
trap 'ssh -o ControlPath="$CTL_SOCK" -O exit "$HOST" >/dev/null 2>&1 || true; rm -rf "$CTL_DIR"' EXIT

if command -v cargo >/dev/null 2>&1; then
    echo "==> Building the console proxy daemon..."
    (cd "$REPO_ROOT/daemon" && cargo build --release)
    mkdir -p "$REPO_ROOT/src/opnsense/scripts/OPNsense/UnifiFrontend"
    cp "$REPO_ROOT/daemon/target/release/unifi-frontend-proxy" \
       "$REPO_ROOT/src/opnsense/scripts/OPNsense/UnifiFrontend/unifi-frontend-proxy"
    chmod 0755 "$REPO_ROOT/src/opnsense/scripts/OPNsense/UnifiFrontend/unifi-frontend-proxy"
else
    echo "==> cargo not found; deploying without a rebuilt proxy binary"
fi

echo "==> Syncing plugin files to $HOST:/usr/local/ ..."
COPYFILE_DISABLE=1 tar --no-xattrs --no-mac-metadata --uid 0 --gid 0 --uname root --gname wheel -C "$REPO_ROOT/src" -cf - opnsense usr | \
    ssh $SSH_OPTS "$HOST" "tar --no-same-owner --no-same-permissions -C /usr/local -xf -"
echo "==> Setting permissions and reloading..."
ssh $SSH_OPTS "$HOST" /bin/sh <<'EOF'
chmod 0755 \
    /usr/local/opnsense/scripts/OPNsense/UnifiFrontend/* \
    /usr/local/etc/rc.d/unifi_frontend_proxy \
    /usr/local/etc/rc.d/unifi_frontend_mcp 2>/dev/null || true
if [ -f /usr/local/etc/rc.d/configd ]; then
    /usr/local/etc/rc.d/configd restart
fi
if [ -f /usr/local/opnsense/mvc/script/run_migrations.php ]; then
    /usr/local/opnsense/mvc/script/run_migrations.php OPNsense/UnifiFrontend
fi
if [ -x /usr/local/sbin/configctl ]; then
    /usr/local/sbin/configctl template reload OPNsense/UnifiFrontend >/dev/null 2>&1 || true
fi
rm -f /tmp/opnsense_menu_cache.xml /tmp/opnsense_acl_cache.json
if [ -f /usr/local/etc/rc.configure_plugins ]; then
    /usr/local/etc/rc.configure_plugins POST_INSTALL
fi
EOF
echo "==> Deployed. Open Services -> UniFi Frontend."
