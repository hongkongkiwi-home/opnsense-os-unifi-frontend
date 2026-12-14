#!/bin/sh
# Wrap the local UniFi controller service (installed by an os-unifi plugin)
# for configd. configd script_output actions swallow stdout on a nonzero
# exit, so every outcome ships as a JSON envelope with exit 0, matching the
# unifi-frontend-api helper's contract.

action="$1"

case "$action" in
    status)
        if service unifi onestatus >/dev/null 2>&1; then
            echo '{"ok":true,"data":{"status":"running"}}'
        else
            echo '{"ok":true,"data":{"status":"stopped"}}'
        fi
        ;;
    start|stop|restart)
        if service unifi "$action" >/dev/null 2>&1; then
            echo '{"ok":true,"data":{"status":"done"}}'
        else
            echo '{"ok":false,"error":"service unifi '"$action"' failed (is a local controller installed?)"}'
        fi
        ;;
    *)
        echo '{"ok":false,"error":"usage: unifi-controller-service.sh status|start|stop|restart"}'
        ;;
esac
