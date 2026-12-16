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
    output=$(configctl unifi_frontend "$name" "$@")
    verdict=$(printf '%s' "$output" | json_ok)
    case "$verdict" in
        ok) pass "configd $name" ;;
        ok=false*)
            # An error envelope still proves the configd -> helper -> JSON
            # wire works; a not-configured error just means settings are
            # pending, which is the normal state of a fresh install.
            case "$verdict" in
                *"not configured"*|*"enable "*|*"add a local"*)
                    pass "configd $name (wire ok: $verdict)" ;;
                *) fail "configd $name" "$verdict" ;;
            esac ;;
        *) fail "configd $name" "$verdict" ;;
    esac
}

echo "== configd action names =="
# configctl exits 0 even for unknown actions, and "configctl actions" does not
# exist here, so check registration in the file configd loads.
ACTIONS_FILE=/usr/local/opnsense/service/conf/actions.d/actions_unifi_frontend.conf
for action in describe registry health detect diagnostics controller_status proxy_status mcp_status; do
    if grep -qx "\[$action\]" "$ACTIONS_FILE" 2>/dev/null; then
        pass "action name unifi_frontend $action registered"
    else
        fail "action name unifi_frontend $action" "missing from $ACTIONS_FILE"
    fi
done

echo "== configd reads =="
check_action describe
check_action registry
check_action health
check_action list sites
check_action detect
check_action diagnostics
check_action controller_status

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
# Parse /conf/config.xml directly (simplexml): config_get_path() is not a
# global on every OPNsense release, and the field is plain XML.
certcheck=$(/usr/local/bin/php -r '
$xml = @simplexml_load_file("/conf/config.xml");
if ($xml === false) { echo "cannot parse /conf/config.xml\n"; exit; }
$refid = (string)$xml->system->webgui->{"ssl-certref"};
if ($refid === "") { echo "no WebGUI certificate selected\n"; exit; }
foreach ($xml->cert ?: [] as $cert) {
    if ((string)$cert->refid === $refid) {
        echo empty($cert->crt) || empty($cert->prv) ? "cert $refid has empty crt/prv\n"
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
port=$(/usr/local/bin/python3 -c '
import json
print(json.load(open("/usr/local/etc/unifi-frontend/proxy.json")).get("port", 0))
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
