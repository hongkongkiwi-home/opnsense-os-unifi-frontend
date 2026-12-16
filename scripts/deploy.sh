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
STAGE_DIR="$(mktemp -d /tmp/unifi-deploy-stage.XXXXXX)"
CTL_SOCK="$CTL_DIR/ssh.sock"
SSH_OPTS="-o ControlMaster=auto -o ControlPath=$CTL_SOCK -o ControlPersist=60"
trap 'ssh -o ControlPath="$CTL_SOCK" -O exit "$HOST" >/dev/null 2>&1 || true; rm -rf "$CTL_DIR" "$STAGE_DIR"' EXIT

# Stage a throwaway copy: installing FreeBSD binaries into src/ would replace
# the native builds the Python suites execute.
cp -R "$REPO_ROOT/src/opnsense" "$STAGE_DIR/"
mkdir -p "$STAGE_DIR/usr/local"
cp -R "$REPO_ROOT/src/usr/local/etc" "$STAGE_DIR/usr/local/etc"
STAGED="$STAGE_DIR/opnsense/scripts/OPNsense/UnifiFrontend"
BIN_SRC="$REPO_ROOT/dist/unifi-frontend-proxy-freebsd-amd64"
if [ -f "$BIN_SRC" ]; then
    echo "==> Staging the cross-built FreeBSD binaries..."
    mkdir -p "$STAGED"
    for name in unifi-frontend-proxy unifi-frontend-api unifi-frontend-mcp; do
        if [ -f "$REPO_ROOT/dist/$name-freebsd-amd64" ]; then
            install -m 0755 "$REPO_ROOT/dist/$name-freebsd-amd64" "$STAGED/$name"
        fi
    done
elif command -v cargo >/dev/null 2>&1 && [ "$(uname -s)" = "FreeBSD" ]; then
    echo "==> Building the daemons natively..."
    (cd "$REPO_ROOT/daemon" && cargo build --release)
    mkdir -p "$STAGED"
    for name in unifi-frontend-proxy unifi-frontend-api unifi-frontend-mcp; do
        install -m 0755 "$REPO_ROOT/daemon/target/release/$name" "$STAGED/$name"
    done
else
    echo "==> WARNING: no $BIN_SRC and not on FreeBSD; deploying the staged binaries unchanged"
fi
chmod 0755 "$STAGED/unifi-frontend-proxy" 2>/dev/null || true

echo "==> Stopping the console proxy if it is running (binary overwrite)..."
WAS_RUNNING=$(ssh $SSH_OPTS "$HOST" /bin/sh <<'EOF'
if [ -f /var/run/unifi_frontend_proxy.pid ] && kill -0 "$(cat /var/run/unifi_frontend_proxy.pid)" 2>/dev/null; then
    echo yes
else
    echo no
fi
EOF
)
WAS_RUNNING_MCP=$(ssh $SSH_OPTS "$HOST" /bin/sh <<'EOF'
if [ -f /var/run/unifi_frontend_mcp.pid ] && kill -0 "$(cat /var/run/unifi_frontend_mcp.pid)" 2>/dev/null; then
    echo yes
else
    echo no
fi
EOF
)
if [ "$WAS_RUNNING" = "yes" ]; then
    ssh $SSH_OPTS "$HOST" /bin/sh <<'EOF'
# configd joins argv with spaces: the plugin action is two tokens.
configctl unifi_frontend proxy_stop >/dev/null 2>&1 || /usr/local/opnsense/scripts/OPNsense/UnifiFrontend/unifi-frontend-proxy stop --config /usr/local/etc/unifi-frontend/proxy.json --pidfile /var/run/unifi_frontend_proxy.pid >/dev/null 2>&1 || true
EOF
fi
if [ "$WAS_RUNNING_MCP" = "yes" ]; then
    ssh $SSH_OPTS "$HOST" /bin/sh <<'EOF'
configctl unifi_frontend mcp_stop >/dev/null 2>&1 || /usr/local/opnsense/scripts/OPNsense/UnifiFrontend/unifi-frontend-mcp stop --config /usr/local/etc/unifi-frontend/mcp.json --pidfile /var/run/unifi_frontend_mcp.pid >/dev/null 2>&1 || true
EOF
fi
echo "==> Syncing plugin files to $HOST:/usr/local/ ..."
COPYFILE_DISABLE=1 tar --no-xattrs --no-mac-metadata --uid 0 --gid 0 --uname root --gname wheel \
    -C "$STAGE_DIR" -cf - opnsense \
    -C usr/local etc | \
    ssh $SSH_OPTS "$HOST" "tar --no-same-owner --no-same-permissions -C /usr/local -xf -"
# The on-box verification script lives outside src/; keep it in sync too.
ssh $SSH_OPTS "$HOST" "mkdir -p /usr/local/share/os-unifi-frontend"
scp -q "$REPO_ROOT/scripts/live-check.sh" \
    "$HOST:/usr/local/share/os-unifi-frontend/live-check.sh"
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
if [ "$WAS_RUNNING" = "yes" ] && ssh $SSH_OPTS "$HOST" "test -x /usr/local/sbin/configctl"; then
    ssh $SSH_OPTS "$HOST" "configctl unifi_frontend proxy_start >/dev/null 2>&1 || /usr/local/opnsense/scripts/OPNsense/UnifiFrontend/unifi-frontend-proxy start --config /usr/local/etc/unifi-frontend/proxy.json --pidfile /var/run/unifi_frontend_proxy.pid --logfile /var/log/unifi_frontend_proxy.log >/dev/null 2>&1 || true"
fi
if [ "$WAS_RUNNING_MCP" = "yes" ] && ssh $SSH_OPTS "$HOST" "test -x /usr/local/sbin/configctl"; then
    ssh $SSH_OPTS "$HOST" "configctl unifi_frontend mcp_start >/dev/null 2>&1 || /usr/local/opnsense/scripts/OPNsense/UnifiFrontend/unifi-frontend-mcp start --config /usr/local/etc/unifi-frontend/mcp.json --pidfile /var/run/unifi_frontend_mcp.pid --logfile /var/log/unifi_frontend_mcp.log >/dev/null 2>&1 || true"
fi
echo "==> Deployed. Open Services -> UniFi Frontend."
