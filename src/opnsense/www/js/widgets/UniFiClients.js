/*
 * OPNsense Dashboard Widget for os-unifi-frontend: the clients the controller
 * currently sees. Read-only; every write action stays on the plugin pages.
 * Uses the BaseWidget helpers (ajaxCall, translations, dataChanged) the
 * same way the core and plugin widgets do.
 *
 * Field names follow the classic API (`stat/sta`): hostname/name, ip, mac,
 * essid, signal, blocked, is_wired and ap_mac. The AP name is a join on
 * ap_mac against the device list; when either side is missing the widget
 * simply leaves the AP out instead of guessing.
 */
const esc = (v) => $('<div>').text(v == null ? '' : String(v)).html();
const injectStyles = () => {
    if (document.getElementById('unifi-clients-widget-styles')) return;
    const style = document.createElement('style');
    style.id = 'unifi-clients-widget-styles';
    style.textContent = `
        .ufc-root { padding: 10px 12px 12px; display: flex; flex-direction: column; gap: 8px; font-variant-numeric: tabular-nums; min-width: 0; overflow: hidden; }
        .ufc-table { width: 100%; border-collapse: collapse; font-size: 12px; }
        .ufc-table th { text-align: left; font-size: 10.5px; font-weight: 700; text-transform: uppercase; letter-spacing: 0.05em; opacity: 0.65; padding: 0 8px 4px 0; white-space: nowrap; }
        .ufc-table td { padding: 3px 8px 3px 0; vertical-align: top; overflow-wrap: anywhere; }
        .ufc-name { font-weight: 600; }
        .ufc-pill { display: inline-flex; align-items: center; gap: 5px; padding: 1px 7px; border-radius: 999px; font-size: 10.5px; font-weight: 600; line-height: 1.4; white-space: nowrap; }
        .ufc-pill.wired { background: rgba(148, 163, 184, 0.12); color: #9ca3af; border: 1px solid rgba(148, 163, 184, 0.28); }
        .ufc-pill.blocked { background: rgba(239, 68, 68, 0.16); color: #ef4444; border: 1px solid rgba(239, 68, 68, 0.40); }
        .ufc-muted { opacity: 0.65; }
        .ufc-foot { font-size: 11px; opacity: 0.7; }
        .ufc-error { color: #ef4444; font-size: 12px; overflow-wrap: anywhere; }
        .ufc-empty { text-align: center; padding: 14px 10px; opacity: 0.75; font-size: 12.5px; }
    `;
    document.head.appendChild(style);
};

const MAX_ROWS = 8;
const normMac = (v) => String(v == null ? '' : v).toLowerCase();

export default class UniFiClients extends BaseTableWidget {
    constructor() {
        super();
        this.tickTimeout = 30;
    }

    getGridOptions() {
        return { minW: 4, sizeToContent: 240 };
    }

    getMarkup() {
        injectStyles();
        return $('<div>').attr('id', 'unifi-clients-widget-body')
            .addClass('ufc-root')
            .append($('<div>').addClass('ufc-empty').text(this.translations.loading));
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
        $('#unifi-clients-widget-body').html(
            $('<div>').addClass('ufc-error').text(message));
    }

    /** MAC -> device name, for the AP a client is associated with. */
    deviceNames(devices) {
        const names = {};
        (Array.isArray(devices) ? devices : []).forEach((device) => {
            const mac = normMac(device && (device.mac || device.macAddress));
            const name = device && (device.name || device.hostname);
            if (mac && name) {
                names[mac] = String(name);
            }
        });
        return names;
    }

    /** One row per client: [name, ip, essid, signal|null, wired, blocked, ap]. */
    toRow(client, names) {
        const hasWiredField = ('is_wired' in client) || ('isWired' in client);
        const ssid = client.essid || client.ssid || '';
        // Trust the controller's own flag when it sends one; only fall back to
        // "no SSID means wired" for payloads that carry neither field.
        const wired = hasWiredField
            ? (client.is_wired === true || client.isWired === true)
            : !(ssid || client.wlanId);
        const apMac = normMac(client.ap_mac || client.apMac);
        return [
            client.hostname || client.name || client.mac || client.macAddress || '',
            client.ip || client.ipAddress || '',
            ssid,
            (typeof client.signal === 'number') ? client.signal : null,
            wired,
            client.blocked === true,
            apMac ? (names[apMac] || '') : '',
        ];
    }

    async onWidgetTick() {
        const [clients, devices] = await Promise.allSettled([
            this.apiGet('/api/unifi-frontend/resources/search/clients'),
            this.apiGet('/api/unifi-frontend/resources/search/devices'),
        ]);
        if (clients.status !== 'fulfilled') {
            this.displayError(this.message(clients.reason));
            return;
        }
        // The AP join is a bonus: without the device list the client table
        // still renders, just without AP names.
        const names = devices.status === 'fulfilled' ? this.deviceNames(devices.value) : {};
        const list = Array.isArray(clients.value) ? clients.value : [];
        // Wireless first, then by name: a stable order keeps the redraw
        // suppression honest (a reshuffled table is a change).
        const rows = list.map((client) => this.toRow(client || {}, names))
            .sort((a, b) => (a[4] === b[4])
                ? a[0].localeCompare(b[0])
                : (a[4] ? 1 : -1));
        const snapshot = { total: rows.length, rows: rows.slice(0, MAX_ROWS) };
        if (!this.dataChanged('unifi-clients', snapshot)) {
            return;
        }
        $('#unifi-clients-widget-body').html(this.render(snapshot));
    }

    render(snapshot) {
        const t = this.translations;
        if (!snapshot.total) {
            return '<div class="ufc-empty">' + esc(t.no_clients) + '</div>';
        }
        const parts = [
            '<table class="ufc-table"><thead><tr>',
            '<th>' + esc(t.client) + '</th>',
            '<th>' + esc(t.ip) + '</th>',
            '<th>' + esc(t.connection) + '</th>',
            '</tr></thead><tbody>',
        ];
        snapshot.rows.forEach((row) => {
            const [name, ip, essid, signal, wired, blocked, ap] = row;
            const details = [];
            if (!wired && essid) {
                details.push(esc(essid));
            }
            if (ap) {
                details.push('<span class="ufc-muted">' + esc(ap) + '</span>');
            }
            if (!wired && signal !== null) {
                details.push('<span class="ufc-muted">' + esc(signal + ' dBm') + '</span>');
            }
            const connection = (wired ? '<span class="ufc-pill wired">' + esc(t.wired) + '</span>' : '') +
                details.join(' ');
            parts.push('<tr><td class="ufc-name">' + esc(name) +
                (blocked ? ' <span class="ufc-pill blocked">' + esc(t.blocked) + '</span>' : '') +
                '</td><td>' + esc(ip) + '</td><td>' + connection + '</td></tr>');
        });
        parts.push('</tbody></table>');
        parts.push('<div class="ufc-foot">' + esc(t.showing) + ' ' + snapshot.rows.length +
            ' ' + esc(t.of) + ' ' + snapshot.total + '</div>');
        return parts.join('');
    }
}
