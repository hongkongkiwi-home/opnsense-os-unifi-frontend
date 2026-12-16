#!/bin/sh
# Wrap the local UniFi controller service (installed by an os-unifi plugin)
# for configd. configd script_output actions swallow stdout on a nonzero
# exit, so every outcome ships as a JSON envelope with exit 0, matching the
# unifi-frontend-api helper's contract.

action="$1"

# The controller service name varies by package: the unifi9 port (also used
# by the os-unifi9-maxit GUI) ships rc.d/unifi, older versioned ports may
# ship their own name. Probe the known candidates instead of assuming one.
SERVICE=
for candidate in unifi unifi9 unifi8; do
    if [ -f "/usr/local/etc/rc.d/$candidate" ]; then
        SERVICE=$candidate
        break
    fi
done

if [ -z "$SERVICE" ]; then
    if [ "$action" = "status" ]; then
        echo '{"ok":true,"data":{"status":"stopped"}}'
    else
        echo '{"ok":false,"error":"no local UniFi controller service installed"}'
    fi
    exit 0
fi

case "$action" in
    status)
        if service "$SERVICE" onestatus >/dev/null 2>&1; then
            echo '{"ok":true,"data":{"status":"running"}}'
        else
            echo '{"ok":true,"data":{"status":"stopped"}}'
        fi
        ;;
    start|stop|restart)
        if service "$SERVICE" "$action" >/dev/null 2>&1; then
            echo '{"ok":true,"data":{"status":"done"}}'
        else
            echo '{"ok":false,"error":"service '"$SERVICE"' '"$action"' failed (is a local controller installed?)"}'
        fi
        ;;
    *)
        echo '{"ok":false,"error":"usage: unifi-controller-service.sh status|start|stop|restart"}'
        ;;
esac
