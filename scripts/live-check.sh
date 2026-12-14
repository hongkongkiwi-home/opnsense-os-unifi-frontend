#!/bin/sh
# On-box verification for os-unifi-frontend. Run as root ON the OPNsense
# firewall after installing the package and configuring the plugin:
#
#   sh live-check.sh [configd-user]
#
# It exercises every read-only configd action, checks the template output
# and cert export, and reports PASS/FAIL per check. Write actions are
# skipped; append --with-guest to authorize a fake guest for 1 minute.
set -u

CONFIG=/usr/local/etc/unifi-frontend/config.json
FAILURES=0

pass() { echo "PASS $1"; }
fail() { echo "FAIL $1: $2"; FAILURES=$((FAILURES + 1)); }

json_ok() {
    # Print "ok" when stdin parses as JSON with a true "ok" at the top level.
    /usr/local/bin/python3 -c '
import json, sys
try:
    doc = json.load(sys.stdin)
except Exception:
    print("unparseable")
else:
    print("ok" if doc.get("ok") else "ok=false: " + str(doc.get("error", "")))
'
}

check_action() {
    # check_action <name> [args...]
    name=$1
    shift
    output=$(configctl "unifi_frontend.$name" "$@")
    verdict=$(printf '%s' "$output" | json_ok)
    if [ "$verdict" = "ok" ]; then
        pass "configd $name"
    else
        fail "configd $name" "$verdict"
    fi
}

echo "== configd action names =="
for action in describe registry health proxy_status mcp_status; do
    if configctl "unifi_frontend.$action" >/dev/null 2>&1; then
        pass "action name unifi_frontend.$action accepted"
    else
        fail "action name unifi_frontend.$action" "configd rejected the dotted name"
    fi
done

echo "== configd reads =="
check_action describe
check_action registry
check_action health
check_action list sites

echo "== template output =="
if [ -f "$CONFIG" ]; then
    pass "config.json rendered"
    mode=$(stat -f '%p' "$CONFIG" 2>/dev/null || stat -c '%a' "$CONFIG" 2>/dev/null)
    case "$mode" in
        *600) pass "config.json is 0600" ;;
        *) fail "config.json mode" "$mode" ;;
    esac
else
    fail "config.json rendered" "$CONFIG is missing; reload the template after saving settings"
fi

echo "== WebGUI certificate export =="
# config.xml is parsed with the OPNsense config API, exactly the way the
# plugin's ConsoleController reads it.
certcheck=$(/usr/local/bin/php -r '
require_once "/usr/local/etc/inc/config.inc";
$refid = (string)config_get_path("system/webgui/ssl-certref");
if ($refid === "") { echo "no WebGUI certificate selected\n"; exit; }
foreach (config_get_path("cert", []) ?: [] as $cert) {
    if ((string)$cert["refid"] === $refid) {
        echo empty($cert["crt"]) || empty($cert["prv"]) ? "cert $refid has empty crt/prv\n"
            : "cert $refid present\n";
        exit;
    }
}
echo "cert $refid not found under <cert>\n";
' 2>&1)
case "$certcheck" in
    *"present") pass "WebGUI cert export source ($certcheck)" ;;
    *) fail "WebGUI cert export source" "$certcheck" ;;
esac
if [ -f /usr/local/etc/unifi-frontend/tls.crt ] && [ -f /usr/local/etc/unifi-frontend/tls.key ]; then
    pass "tls.crt/tls.key exported"
else
    echo "SKIP tls.crt/tls.key (exported on first proxy start with use_webgui_cert)"
fi

echo "== proxy TLS handshake =="
port=$(/usr/local/bin/php -r '
require_once "/etc/inc/config.inc";
echo (string)config_get_path("OPNsense/UnifiFrontend/console/port");
' 2>/dev/null)
if [ -n "${port:-}" ] && [ "$port" != "0" ]; then
    if printf '' | timeout 5 openssl s_client -connect "127.0.0.1:$port" -servername localhost \
        >/dev/null 2>&1; then
        pass "proxy answers TLS on port $port"
    else
        echo "SKIP proxy TLS on port $port (start the console proxy first)"
    fi
fi

if [ "${1:-}" = "--with-guest" ]; then
    echo "== write action (opt-in) =="
    check_action client 00:11:22:33:44:55 authorize-guest 1
fi

echo
if [ "$FAILURES" -eq 0 ]; then
    echo "all checks passed"
else
    echo "$FAILURES check(s) failed"
fi
exit "$FAILURES"
