/*
 * OPNsense Dashboard Widget for os-unifi-frontend: the WLANs (SSIDs) the
 * controller serves, with how many clients sit on each. Read-only; every
 * write action stays on the plugin pages. WLANs need the classic API, so in
 * API-key mode the helper's actionable error is what the widget shows.
 * Uses the BaseWidget helpers (ajaxCall, translations, dataChanged) the
 * same way the core and plugin widgets do.
 */
const esc = (v) => $('<div>').text(v == null ? '' : String(v)).html();
const injectStyles = () => {
    if (document.getElementById('unifi-wifi-widget-styles')) return;
    const style = document.createElement('style');
    style.id = 'unifi-wifi-widget-styles';
    style.textContent = `
        .ufw-root { padding: 10px 12px 12px; display: flex; flex-direction: column; gap: 8px; font-variant-numeric: tabular-nums; min-width: 0; overflow: hidden; }
        .ufw-table { width: 100%; border-collapse: collapse; font-size: 12px; }
        .ufw-table th { text-align: left; font-size: 10.5px; font-weight: 700; text-transform: uppercase; letter-spacing: 0.05em; opacity: 0.65; padding: 0 8px 4px 0; white-space: nowrap; }
        .ufw-table td { padding: 3px 8px 3px 0; vertical-align: top; overflow-wrap: anywhere; }
        .ufw-name { font-weight: 600; }
        .ufw-pill { display: inline-flex; align-items: center; gap: 5px; padding: 1px 7px; border-radius: 999px; font-size: 10.5px; font-weight: 600; line-height: 1.4; white-space: nowrap; }
        .ufw-pill.on { background: rgba(34, 197, 94, 0.16); color: #22c55e; border: 1px solid rgba(34, 197, 94, 0.38); }
        .ufw-pill.off { background: rgba(148, 163, 184, 0.12); color: #9ca3af; border: 1px solid rgba(148, 163, 184, 0.28); }
        .ufw-count { text-align: right; }
        .ufw-muted { opacity: 0.65; }
        .ufw-error { color: #ef4444; font-size: 12px; overflow-wrap: anywhere; }
        .ufw-empty { text-align: center; padding: 14px 10px; opacity: 0.75; font-size: 12.5px; }
    `;
    document.head.appendChild(style);
};

export default class UniFiWifi extends BaseTableWidget {
    constructor() {
        super();
        this.tickTimeout = 30;
    }

    getGridOptions() {
        return { minW: 4, sizeToContent: 220 };
    }

    getMarkup() {
        injectStyles();
        return $('<div>').attr('id', 'unifi-wifi-widget-body')
            .addClass('ufw-root')
            .append($('<div>').addClass('ufw-empty').text(this.translations.loading));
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

    /** ajaxCall rejects with {xhr, textStatus, errorThrown}; the envelope
     * failures arrive here as Error objects instead. */
    message(reason) {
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

    displayError(message) {
        $('#unifi-wifi-widget-body').html(
            $('<div>').addClass('ufw-error').text(message));
    }

    async onWidgetTick() {
        const [wlans, clients] = await Promise.allSettled([
            this.apiGet('/api/unifi-frontend/resources/search/wlans'),
            this.apiGet('/api/unifi-frontend/resources/search/clients'),
        ]);
        if (wlans.status !== 'fulfilled') {
            this.displayError(this.message(wlans.reason));
            return;
        }
        // Client counts are a bonus: without them the SSID list still renders.
        const counts = {};
        if (clients.status === 'fulfilled' && Array.isArray(clients.value)) {
            clients.value.forEach((client) => {
                if (client && client.essid) {
                    counts[client.essid] = (counts[client.essid] || 0) + 1;
                }
            });
        }
        const list = Array.isArray(wlans.value) ? wlans.value : [];
        const rows = list.map((wlan) => [
            wlan.name || '',
            wlan.wlan_band || '',
            wlan.security || '',
            wlan.enabled !== false,
            Object.prototype.hasOwnProperty.call(counts, wlan.name) ? counts[wlan.name] : null,
        ]).sort((a, b) => a[0].localeCompare(b[0]));
        const snapshot = { rows: rows };
        if (!this.dataChanged('unifi-wifi', snapshot)) {
            return;
        }
        $('#unifi-wifi-widget-body').html(this.render(snapshot));
    }

    render(snapshot) {
        const t = this.translations;
        if (!snapshot.rows.length) {
            return '<div class="ufw-empty">' + esc(t.no_wlans) + '</div>';
        }
        const parts = [
            '<table class="ufw-table"><thead><tr>',
            '<th>' + esc(t.ssid) + '</th>',
            '<th>' + esc(t.band) + '</th>',
            '<th>' + esc(t.security) + '</th>',
            '<th class="ufw-count">' + esc(t.clients) + '</th>',
            '</tr></thead><tbody>',
        ];
        snapshot.rows.forEach((row) => {
            const [name, band, security, enabled, count] = row;
            parts.push('<tr><td class="ufw-name">' + esc(name) +
                ' <span class="ufw-pill ' + (enabled ? 'on' : 'off') + '">' +
                esc(enabled ? t.enabled : t.disabled) + '</span></td>' +
                '<td>' + esc(band) + '</td>' +
                '<td>' + esc(security) + '</td>' +
                '<td class="ufw-count">' +
                (count === null ? '<span class="ufw-muted">—</span>' : esc(count)) +
                '</td></tr>');
        });
        parts.push('</tbody></table>');
        return parts.join('');
    }
}
