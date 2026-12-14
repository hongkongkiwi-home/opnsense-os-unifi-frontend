/*
 * OPNsense Dashboard Widget for os-unifi-frontend.
 * Polls the plugin's own API: controller authentication, site health,
 * and the two helper daemons (console proxy, MCP server).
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
        .uf-w-services { display: flex; flex-wrap: wrap; gap: 6px; }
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
        return '<div class="uf-w-root" id="unifi-frontend-widget-body">' +
            '<div class="uf-w-empty">Loading...</div></div>';
    }

    apiGet(path) {
        return $.ajax({ url: path, type: 'GET', dataType: 'json' }).then(function (response) {
            if (!response || response.status !== 'ok') {
                throw new Error((response && response.message) ? response.message : 'Request failed');
            }
            return response.data;
        });
    }

    async onWidgetTick() {
        const $body = $('#unifi-frontend-widget-body');
        try {
            const [info, subsystems, console, mcp] = await Promise.allSettled([
                this.apiGet('/api/unifi-frontend/resources/describe'),
                this.apiGet('/api/unifi-frontend/resources/health'),
                this.apiGet('/api/unifi-frontend/console/status'),
                this.apiGet('/api/unifi-frontend/mcp/status'),
            ]);
            const describe = info.status === 'fulfilled' ? info.value : null;
            const health = subsystems.status === 'fulfilled' ? subsystems.value : [];
            const consoleStatus = console.status === 'fulfilled' ? console.value : null;
            const mcpStatus = mcp.status === 'fulfilled' ? mcp.value : null;
            $body.html(this.render(describe, health, consoleStatus, mcpStatus,
                info.status === 'rejected' ? info.reason.message : null));
        } catch (error) {
            $body.html('<div class="uf-w-error">' + esc(error.message) + '</div>');
        }
    }

    pill(kind, text) {
        return '<span class="uf-w-pill ' + kind + '"><span class="uf-w-dot"></span>' +
            esc(text) + '</span>';
    }

    render(describe, subsystems, consoleStatus, mcpStatus, error) {
        const parts = [];
        parts.push('<div class="uf-w-top">');
        if (describe) {
            parts.push('<span class="uf-w-host">' + esc(describe.url) + '</span>');
            parts.push(this.pill('ok', describe.mode === 'api-key' ? 'API key' : 'Local account'));
        } else {
            parts.push('<span class="uf-w-host">Controller not configured</span>');
            parts.push(this.pill('err', 'Unreachable'));
        }
        parts.push('</div>');

        if (error) {
            parts.push('<div class="uf-w-error">' + esc(error) + '</div>');
        }

        const totals = { devices: 0, clients: 0, aps: 0, switches: 0 };
        (subsystems || []).forEach(function (entry) {
            totals.clients += Number(entry.num_user || 0);
            totals.aps += Number(entry.num_ap || 0);
            totals.switches += Number(entry.num_switch || 0);
            totals.devices += Number(entry.num_adopted || 0);
        });
        parts.push('<div class="uf-w-grid">');
        parts.push(this.cell('Adopted devices', totals.devices));
        parts.push(this.cell('Clients', totals.clients));
        parts.push(this.cell('Access points', totals.aps));
        parts.push(this.cell('Switches', totals.switches));
        parts.push('</div>');

        parts.push('<div class="uf-w-services">');
        if (consoleStatus) {
            parts.push(consoleStatus.running && consoleStatus.enabled
                ? this.pill('ok', 'Console proxy : ' + consoleStatus.port)
                : this.pill(consoleStatus.enabled ? 'warn' : 'muted',
                    consoleStatus.enabled ? 'Console proxy stopped' : 'Console proxy off'));
        }
        if (mcpStatus) {
            parts.push(mcpStatus.running && mcpStatus.enabled
                ? this.pill('ok', 'MCP server : ' + mcpStatus.port)
                : this.pill(mcpStatus.enabled ? 'warn' : 'muted',
                    mcpStatus.enabled ? 'MCP server stopped' : 'MCP server off'));
        }
        parts.push('</div>');
        return parts.join('');
    }

    cell(label, value) {
        return '<div class="uf-w-cell"><span class="uf-w-label">' + esc(label) +
            '</span><span class="uf-w-value">' + esc(value) + '</span></div>';
    }
}
