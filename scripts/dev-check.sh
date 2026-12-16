#!/bin/sh
#
# Run every offline check for the plugin. Needs python3, php and node.
# Usage: ./scripts/dev-check.sh

set -eu

cd "$(dirname "$0")/.."

status=0

echo "== php lint"
if command -v php >/dev/null 2>&1; then
    for file in $(find src -name '*.php' | sort); do
        if ! php -l "$file" > /dev/null; then
            echo "FAIL $file"
            status=1
        fi
    done
    if [ "$status" -eq 0 ]; then
        echo "ok"
    fi
else
    echo "skipped: php not installed"
fi

echo "== rust build"
BINARIES="unifi-frontend-proxy unifi-frontend-api unifi-frontend-mcp"
if command -v cargo >/dev/null 2>&1; then
    mkdir -p src/opnsense/scripts/OPNsense/UnifiFrontend
    if (cd daemon && cargo build --release && cargo test --quiet); then
        for name in $BINARIES; do
            cp "daemon/target/release/$name" \
               "src/opnsense/scripts/OPNsense/UnifiFrontend/$name"
            chmod 0755 "src/opnsense/scripts/OPNsense/UnifiFrontend/$name"
        done
        echo "ok"
    else
        echo "FAIL cargo build"
        status=1
    fi
else
    echo "skipped: cargo not installed (Rust suites and staged binaries need it)"
fi

if ! python3 -c 'import jinja2' >/dev/null 2>&1; then
    echo "WARNING: jinja2 is missing; template rendering is not checked (pip install jinja2)"
fi

for suite in tests/test_unifi_api.py tests/test_unifi_frontend_proxy.py tests/test_unifi_mcp.py \
             tests/test_templates.py tests/test_packaging.py tests/test_view.py; do
    echo "== $suite"
    if ! python3 "$suite"; then
        status=1
    fi
done
echo "== widget script"
if command -v node >/dev/null 2>&1; then
    for widget in src/opnsense/www/js/widgets/*.js; do
        if node --input-type=module --check < "$widget"; then
            echo "ok $widget"
        else
            status=1
        fi
    done
else
    echo "skipped: node not installed"
fi
echo "== shell syntax"
if command -v sh >/dev/null 2>&1; then
    sh -n src/usr/local/etc/rc.d/unifi_frontend_proxy || status=1
    sh -n src/usr/local/etc/rc.d/unifi_frontend_mcp || status=1
    for script in scripts/*.sh; do
        sh -n "$script" || status=1
    done
    echo "ok"
fi

if [ "$status" -eq 0 ]; then
    echo "all checks passed"
else
    echo "some checks failed"
fi

exit "$status"
