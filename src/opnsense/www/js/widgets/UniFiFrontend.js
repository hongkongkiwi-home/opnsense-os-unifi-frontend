/*
 * OPNsense Dashboard Widget for os-unifi-frontend.
 * Polls the plugin's own API: controller authentication, site health,
 * and the two helper daemons (console proxy, MCP server).
 * Uses the BaseWidget helpers (ajaxCall, translations, dataChanged) the
 * same way the core and plugin widgets do.
 */
const esc = (v) => $('<div>').text(v == null ? '' : String(v)).html();
const injectStyles = () => {
    if (document.getElementById('unifi-frontend-widget-styles')) return;
    const style = document.createElement('style');
    style.id = 'unifi-frontend-widget-styles';
    style.textContent = `
        .uf-w-root { padding: 10px 12px 12px; display: flex; flex-direction: column; gap: 10px; font-variant-numeric: tabular-nums; min-width: 0; overflow: hidden; }
        .uf-w-top { display: flex; align-items: center; justify-content: space-between; flex-wrap: wrap; gap: 8px; }
        .uf-w-host { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 11.5px; opacity: 0.78; overflow-wrap: anywhere; }
        .uf-w-pill { display: inline-flex; align-items: center; gap: 5px; padding: 3px 9px; border-radius: 999px; font-size: 11.5px; font-weight: 600; line-height: 1.3; white-space: nowrap; }
        .uf-w-pill.ok { background: rgba(34, 197, 94, 0.16); color: #22c55e; border: 1px solid rgba(34, 197, 94, 0.38); }
        .uf-w-pill.warn { background: rgba(245, 158, 11, 0.16); color: #f59e0b; border: 1px solid rgba(245, 158, 11, 0.40); }
        .uf-w-pill.err { background: rgba(239, 68, 68, 0.16); color: #ef4444; border: 1px solid rgba(239, 68, 68, 0.40); }
        .uf-w-pill.muted { background: rgba(148, 163, 184, 0.12); color: #9ca3af; border: 1px solid rgba(148, 163, 184, 0.28); }
        .uf-w-dot { width: 7px; height: 7px; border-radius: 50%; background: currentColor; flex-shrink: 0; }
        .uf-w-grid { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 8px; }
        .uf-w-cell { background: rgba(148, 163, 184, 0.08); border: 1px solid rgba(148, 163, 184, 0.22); border-radius: 8px; padding: 9px 11px; display: flex; flex-direction: column; gap: 3px; min-width: 0; }
        .uf-w-label { font-size: 10.5px; font-weight: 700; text-transform: uppercase; letter-spacing: 0.05em; opacity: 0.65; }
        .uf-w-value { font-size: 13px; font-weight: 600; overflow-wrap: anywhere; }
        .uf-w-services { display: flex; flex-wrap: wrap; gap: 6px; align-items: center; }
        .uf-w-restart { background: rgba(148, 163, 184, 0.10); border: 1px solid rgba(148, 163, 184, 0.30); border-radius: 999px; color: inherit; font-size: 11px; font-weight: 600; padding: 3px 9px; cursor: pointer; }
        .uf-w-restart:disabled { opacity: 0.5; cursor: default; }
        .uf-w-error { color: #ef4444; font-size: 12px; overflow-wrap: anywhere; }
        .uf-w-empty { text-align: center; padding: 14px 10px; opacity: 0.75; font-size: 12.5px; }
    `;
    document.head.appendChild(style);
};

export default class UniFiFrontend extends BaseTableWidget {
    constructor() {
        super();
        this.tickTimeout = 30;
    }

    getGridOptions() {
        return { minW: 4, sizeToContent: 320 };
    }

    getMarkup() {
        injectStyles();
        const body = $('<div>').attr('id', 'unifi-frontend-widget-body')
            .addClass('uf-w-root')
            .append($('<div>').addClass('uf-w-empty').text(this.translations.loading));
        // The controller service pill carries a restart button; the markup is
        // redrawn on every tick, so bind once with delegation.
        body.on('click', '.uf-w-restart', (event) => {
            const $button = $(event.currentTarget).prop('disabled', true);
            $.post('/api/unifi-frontend/settings/controllerRestart').done(() => {
                $button.text(this.translations.controller_restart_done);
                window.setTimeout(() => $button.prop('disabled', false)
                    .text(this.translations.controller_restart), 3000);
            }).fail(() => $button.prop('disabled', false));
        });
        return body;
    }

    /** Unwrap the plugin envelope ({status, data|message}); reject otherwise. */
    apiGet(path) {
        return this.ajaxCall(path).then((response) => {
            if (!response || response.status !== 'ok') {
                throw new Error((response && response.message) ? response.message : 'Request failed');
            }
            return response.data;
        });
    }

    displayError(message) {
        $('#unifi-frontend-widget-body').html(
            $('<div>').addClass('uf-w-error').text(message));
    }

    async onWidgetTick() {
        const [info, subsystems, console, mcp, service] = await Promise.allSettled([
            this.apiGet('/api/unifi-frontend/resources/describe'),
            this.apiGet('/api/unifi-frontend/resources/health'),
            this.apiGet('/api/unifi-frontend/console/status'),
            this.apiGet('/api/unifi-frontend/mcp/status'),
            this.apiGet('/api/unifi-frontend/settings/controller-status'),
        ]);
        const describe = info.status === 'fulfilled' ? info.value : null;
        const health = subsystems.status === 'fulfilled' ? subsystems.value : [];
        const consoleStatus = console.status === 'fulfilled' ? console.value : null;
        const mcpStatus = mcp.status === 'fulfilled' ? mcp.value : null;
        const serviceStatus = service.status === 'fulfilled' ? service.value : null;

        const snapshot = {
            describe: describe ? [describe.url, describe.mode] : null,
            totals: this.totals(health),
            console: consoleStatus ? [consoleStatus.enabled, consoleStatus.running, consoleStatus.port] : null,
            mcp: mcpStatus ? [mcpStatus.enabled, mcpStatus.running, mcpStatus.port] : null,
            service: serviceStatus ? serviceStatus.status : null,
            error: this.describeError(info),
        };
        // Redraw only when something changed: keeps the tick cheap and
        // avoids hover flicker, like the core widgets do via dataChanged.
        if (!this.dataChanged('unifi-frontend', snapshot)) {
            return;
        }
        $('#unifi-frontend-widget-body').html(this.render(snapshot));
    }

    totals(subsystems) {
        const totals = { devices: 0, clients: 0, aps: 0, switches: 0 };
        (subsystems || []).forEach(function (entry) {
            totals.clients += Number(entry.num_user || 0);
            totals.aps += Number(entry.num_ap || 0);
            totals.switches += Number(entry.num_switch || 0);
            totals.devices += Number(entry.num_adopted || 0);
        });
        return totals;
    }

    /** ajaxCall rejects with {xhr, textStatus, errorThrown}; the envelope
        failures arrive here as Error objects instead. */
    describeError(settled) {
        if (settled.status !== 'rejected') {
            return null;
        }
        const reason = settled.reason;
        if (reason instanceof Error) {
            return reason.message;
        }
        if (reason && reason.errorThrown) {
            return String(reason.errorThrown);
        }
        if (reason && reason.textStatus) {
            return String(reason.textStatus);
        }
        return String(reason);
    }

    render(snapshot) {
        const t = this.translations;
        const parts = [];
        parts.push('<div class="uf-w-top">');
        if (snapshot.describe) {
            parts.push('<span class="uf-w-host">' + esc(snapshot.describe[0]) + '</span>');
            parts.push(this.pill('ok', snapshot.describe[1] === 'api-key' ? t.auth_api_key : t.auth_local));
        } else {
            parts.push('<span class="uf-w-host">' + esc(t.not_configured) + '</span>');
            parts.push(this.pill('err', t.unreachable));
        }
        parts.push('</div>');

        if (snapshot.error) {
            parts.push('<div class="uf-w-error">' + esc(snapshot.error) + '</div>');
        }

        const totals = snapshot.totals || { devices: 0, clients: 0, aps: 0, switches: 0 };
        parts.push('<div class="uf-w-grid">');
        parts.push(this.cell(t.devices, totals.devices));
        parts.push(this.cell(t.clients, totals.clients));
        parts.push(this.cell(t.aps, totals.aps));
        parts.push(this.cell(t.switches, totals.switches));
        parts.push('</div>');

        parts.push('<div class="uf-w-services">');
        if (snapshot.console) {
            const [enabled, running, port] = snapshot.console;
            parts.push(running && enabled
                ? this.pill('ok', t.proxy + ' : ' + port)
                : this.pill(enabled ? 'warn' : 'muted',
                    enabled ? t.proxy_stopped : t.proxy_off));
        }
        if (snapshot.mcp) {
            const [enabled, running, port] = snapshot.mcp;
            parts.push(running && enabled
                ? this.pill('ok', t.mcp + ' : ' + port)
                : this.pill(enabled ? 'warn' : 'muted',
                    enabled ? t.mcp_stopped : t.mcp_off));
        }
        if (snapshot.service) {
            const running = snapshot.service === 'running';
            parts.push(this.pill(running ? 'ok' : 'muted',
                running ? t.controller_running : t.controller_stopped));
            parts.push('<button type="button" class="uf-w-restart" title="' + esc(t.controller_restart) +
                '">' + esc(t.controller_restart) + '</button>');
        }
        parts.push('</div>');
        return parts.join('');
    }

    pill(kind, text) {
        return '<span class="uf-w-pill ' + kind + '"><span class="uf-w-dot"></span>' +
            esc(text) + '</span>';
    }

    cell(label, value) {
        return '<div class="uf-w-cell"><span class="uf-w-label">' + esc(label) +
            '</span><span class="uf-w-value">' + esc(value) + '</span></div>';
    }
}
