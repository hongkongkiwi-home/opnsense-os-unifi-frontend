{#
 # Copyright (c) 2026 The os-unifi-frontend contributors
 # All rights reserved.
 #
 # Redistribution and use in source and binary forms, with or without
 # modification, are permitted provided that the following conditions are met:
 #
 # 1. Redistributions of source code must retain the above copyright notice,
 #    this list of conditions and the following disclaimer.
 #
 # 2. Redistributions in binary form must reproduce the above copyright
 #    notice, this list of conditions and the following disclaimer in the
 #    documentation and/or other materials provided with the distribution.
 #
 # THIS SOFTWARE IS PROVIDED "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES,
 # INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY
 # AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE
 # AUTHOR BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY,
 # OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
 # SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
 # INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
 # CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
 # ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
 # POSSIBILITY OF SUCH DAMAGE.
 #}
<script>
$(document).ready(function () {
    var registry = null;
    var current = 'devices';
    var rows = [];
    var sortState = {};   // current -> { key, asc }
    var consoleRunning = false;
    var mcpRunning = false;
    var MAX_ROWS = 500;   // client-side cap; the filter still narrows everything

    function showError(error) {
        var message = (error && error.message) ? error.message : 'Request failed';
        $('#unifi-alert').removeClass('hidden').text(message);
    }

    function unwrap(response) {
        if (!response || response.status !== 'ok') {
            throw new Error((response && response.message) ? response.message : 'Request failed');
        }
        return response.data;
    }

    function apiGet(path) {
        return $.ajax({ url: path, type: 'GET', dataType: 'json' }).then(unwrap);
    }

    function apiPost(path, payload) {
        return $.ajax({
            url: path,
            type: 'POST',
            contentType: 'application/json',
            data: JSON.stringify(payload || {}),
            dataType: 'json'
        }).then(unwrap);
    }

    function formatCell(value, type) {
        if (value === null || value === undefined) {
            return '';
        }
        if (type === 'bool') {
            return value ? '{{ lang._("yes") }}' : '{{ lang._("no") }}';
        }
        if (type === 'epoch' && !isNaN(parseInt(value, 10))) {
            var at = new Date(parseInt(value, 10) * 1000);
            return at.toLocaleString();
        }
        if (type === 'uptime' && !isNaN(parseInt(value, 10))) {
            var seconds = parseInt(value, 10);
            var days = Math.floor(seconds / 86400);
            var hours = Math.floor((seconds % 86400) / 3600);
            return days + 'd ' + hours + 'h';
        }
        if (type === 'led') {
            if (value === 'on') { return '{{ lang._("On") }}'; }
            if (value === 'off') { return '{{ lang._("Off") }}'; }
            return '{{ lang._("Site default") }}';
        }
        if (Array.isArray(value)) {
            return value.join(', ');
        }
        if (typeof value === 'object') {
            return JSON.stringify(value);
        }
        return String(value);
    }

    // ---------------------------------------------------------------- status

    function loadStatus() {
        $('#unifi-status-error').addClass('hidden');
        apiGet('/api/unifi-frontend/resources/describe').then(function (info) {
            $('#unifi-describe').empty();
            var fields = [
                ['Controller', info.url],
                ['Authentication', info.mode === 'api-key' ? '{{ lang._("API key") }}' : '{{ lang._("local account") }}'],
                ['Site', info.site],
                ['Sites visible', (info.sites || []).join(', ') || 'none reported'],
                ['Certificate check', info.verify_tls ? 'enabled' : 'disabled']
            ];
            fields.forEach(function (pair) {
                var row = $('<tr>');
                row.append($('<th style="width: 12em;">').text(pair[0]));
                row.append($('<td>').text(pair[1] === undefined ? '' : pair[1]));
                $('#unifi-describe').append(row);
            });
        }).catch(function (error) {
            $('#unifi-status-error').removeClass('hidden').text(error.message);
        });

        apiGet('/api/unifi-frontend/resources/health').then(function (subsystems) {
            var body = $('#unifi-health tbody').empty();
            (subsystems || []).forEach(function (entry) {
                var row = $('<tr>');
                row.append($('<td>').text(entry.subsystem || ''));
                var badge = $('<span class="label">').addClass(entry.status === 'ok' ? 'label-success' : 'label-warning')
                    .text(entry.status || 'unknown');
                row.append($('<td>').append(badge));
                var detail = [];
                if (entry.num_user !== undefined) { detail.push(entry.num_user + ' clients'); }
                if (entry.num_ap !== undefined) { detail.push(entry.num_ap + ' APs'); }
                if (entry.num_switch !== undefined) { detail.push(entry.num_switch + ' switches'); }
                if (entry.num_adopted !== undefined) { detail.push(entry.num_adopted + ' adopted'); }
                if (entry.wan_ip) { detail.push('WAN ' + entry.wan_ip); }
                if (entry.wan_ipv6) { detail.push('WAN6 ' + entry.wan_ipv6); }
                if (entry.www) { detail.push(entry.www); }
                row.append($('<td>').text(detail.join(', ')));
                body.append(row);
            });
        }).catch(function (error) {
            $('#unifi-status-error').removeClass('hidden').text(error.message);
        });
    }

    // ----------------------------------------------------------- collections

    function renderResourceTabs() {
        var nav = $('#unifi-resource-tabs').empty();
        Object.keys(registry).forEach(function (name) {
            if (name === 'sites') {
                return;
            }
            var link = $('<a href="#">').attr('data-resource', name).text(registry[name].label);
            nav.append($('<li>').append(link));
        });
        nav.find('a[data-resource="' + current + '"]').parent().addClass('active');
    }

    function renderTable() {
        var resource = registry[current];
        var sort = sortState[current];
        var header = $('<tr>');
        resource.columns.forEach(function (column) {
            var th = $('<th style="cursor: pointer;">')
                .text(column.label + (sort && sort.key === column.key
                                      ? (sort.asc ? ' \u2191' : ' \u2193') : ''));
            th.on('click', function () {
                if (sort && sort.key === column.key && sort.asc) {
                    sortState[current] = { key: column.key, asc: false };
                } else {
                    sortState[current] = { key: column.key, asc: true };
                }
                renderTable();
            });
            header.append(th);
        });
        header.append($('<th style="width: 12em;">').text('{{ lang._("Actions") }}'));
        $('#unifi-table thead').empty().append(header);
        var filter = ($('#unifi-filter').val() || '').toLowerCase();
        var body = $('#unifi-table tbody').empty();
        var keys = resource.columns.map(function (column) { return column.key; });
        var visible = (rows || []).filter(function (row) {
            if (!filter) {
                return true;
            }
            var haystack = keys.map(function (key) { return formatCell(row[key], 'text'); })
                .join(' ').toLowerCase();
            return haystack.indexOf(filter) !== -1;
        });
        if (sort) {
            visible.sort(function (a, b) {
                var left = a[sort.key];
                var right = b[sort.key];
                if (typeof left === 'number' && typeof right === 'number') {
                    return sort.asc ? left - right : right - left;
                }
                left = (left === null || left === undefined) ? '' : String(left);
                right = (right === null || right === undefined) ? '' : String(right);
                var order = left.localeCompare(right);
                return sort.asc ? order : -order;
            });
        }
        var shown = 0;
        visible.slice(0, MAX_ROWS).forEach(function (row) {
            var tr = $('<tr>');
            resource.columns.forEach(function (column) {
                tr.append($('<td>').text(formatCell(row[column.key], column.type)));
            });
            var actions = $('<td>').addClass('unifi-actions');
            var commands = [];
            if (current === 'devices') {
                // Single LED toggle: the button mirrors the row's current
                // override ('default' counts as on, since the site-wide
                // default is LEDs enabled).
                var ledOn = row.led_override !== 'off';
                commands.push([ledOn ? 'LED off' : 'LED on', ledOn ? 'led-off' : 'led-on']);
                commands.push(['Restart', 'restart']);
                commands.push(['Locate on', 'locate-on']);
                commands.push(['Locate off', 'locate-off']);
                commands.push(['Speed test', 'speedtest']);
                commands.push(['Adopt', 'adopt']);
                commands.push(['Force adopt', 'force-adopt']);
                commands.push(['Forget', 'forget']);
                commands.push(['Port overrides', '@port-overrides']);
                commands.push(['Power cycle port', '@power-cycle']);
            } else if (current === 'clients') {
                commands.push([row.blocked ? 'Unblock' : 'Block', row.blocked ? 'unblock-sta' : 'block-sta']);
                if (!row.blocked) {
                    commands.push(['Kick', 'kick-sta']);
                    commands.push(['Authorize guest', 'authorize-guest']);
                }
                commands.push(['Forget', 'forget-sta']);
            } else if (current === 'alerts') {
                commands.push(['Archive', '@archive-alarm']);
            } else if (current === 'vouchers') {
                commands.push(['Revoke', '@delete-voucher']);
                commands.push(['Extend', '@extend']);
            } else if (current === 'sites') {
                commands.push(['Rename site', '@update-site']);
                commands.push(['Delete site', '@delete-site']);
            }
            if (commands.length) {
                var kind = current === 'devices' ? 'device' : 'client';
                var identifier = current === 'devices' ? (row._id || row.mac) : row.mac;
                var wrap = $('<div class="dropdown" style="display:inline-block;">');
                var toggle = $('<button type="button" class="btn btn-xs btn-default dropdown-toggle" data-toggle="dropdown" aria-haspopup="true" aria-expanded="false">')
                    .text('{{ lang._("Actions") }} ').append($('<span class="caret">'));
                var menu = $('<ul class="dropdown-menu dropdown-menu-right">');
                commands.forEach(function (def) {
                    menu.append($('<li>').append($('<a href="#">').text(def[0]).on('click', function (event) {
                        event.preventDefault();
                        if (def[1].charAt(0) === '@') {
                            managerCommandFor(current, def[1].substring(1), row, def[0]);
                            return;
                        }
                        rowButton(def[0], kind, identifier, def[1]);
                    })));
                });
                wrap.append(toggle).append(menu);
                actions.append(wrap);
            }
            if (!resource.readonly) {
                actions.append($('<button type="button" class="btn btn-xs btn-default">')
                    .text('{{ lang._("Edit") }}').on('click', function () { openEditor(row); }));
            }
            tr.append(actions);
            body.append(tr);
        });
        if (shown === 0) {
            body.append($('<tr>').append($('<td colspan="99" class="text-muted">')
                .text('{{ lang._("Nothing to show") }}')));
        }
        var summary = '{{ lang._("Showing") }} ' + shown + ' / ' + (rows || []).length;
        if (visible.length > shown) {
            summary += ' \u00b7 ' + visible.length + ' {{ lang._("match the filter; refine it to see more") }}';
        }
        $('#unifi-count').text(summary);
    }

    function managerCommandFor(resource, command, row, label) {
        var payload = {};
        if (command === 'archive-alarm') {
            payload = { _id: row._id };
        } else if (command === 'delete-voucher' || command === 'extend') {
            payload = { _id: row._id };
        } else if (command === 'update-site') {
            var name = window.prompt('{{ lang._("New site description") }}', row.desc || '');
            if (name === null) { return; }
            payload = { _id: row._id, desc: name };
        } else if (command === 'delete-site') {
            payload = { _id: row._id };
        } else if (command === 'power-cycle') {
            var port = window.prompt('{{ lang._("Switch port number") }}', '');
            if (port === null || !/^[0-9]{1,3}$/.test(port.trim())) {
                showError(new Error('{{ lang._("Enter a port number") }}'));
                return;
            }
            payload = { port_idx: Number(port.trim()), mac: row.mac || row._id };
        } else if (command === 'port-overrides') {
            openPortOverrides(row);
            return;
        }
        var managers = {
            'archive-alarm': 'evtmgr', 'delete-voucher': 'hotspot',
            'extend': 'hotspot', 'update-site': 'sitemgr',
            'delete-site': 'sitemgr', 'power-cycle': 'devmgr',
        };
        managerCommand(managers[command], command, payload, label);
    }
    function managerCommand(manager, command, payload, label) {
        if (label && !window.confirm('{{ lang._("Run") }} "' + label + '"?')) {
            return;
        }
        apiPost('/api/unifi-frontend/resources/command/' + encodeURIComponent(manager)
                + '/' + encodeURIComponent(command), payload || {})
            .then(function () {
                loadCollection();
            }).catch(showError);
    }
    function promptPayload(title, payload) {
        var raw = window.prompt(title, JSON.stringify(payload));
        if (raw === null) {
            return null;
        }
        try {
            var parsed = JSON.parse(raw);
            if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
                throw new Error('expected a JSON object');
            }
            return parsed;
        } catch (error) {
            showError(new Error(title + ': ' + error.message));
            return null;
        }
    }
    function openPortOverrides(row) {
        var identifier = row._id || row.mac;
        apiGet('/api/unifi-frontend/resources/get/devices/'
               + encodeURIComponent(identifier)).then(function (doc) {
            $('#unifi-ports-body').val(
                JSON.stringify(doc.port_overrides || [], null, 2));
            $('#unifi-ports-save').off('click').on('click', function () {
                var overrides;
                try {
                    overrides = JSON.parse($('#unifi-ports-body').val());
                } catch (error) {
                    showError(new Error('{{ lang._("Not valid JSON") }}: ' + error.message));
                    return;
                }
                if (!Array.isArray(overrides)) {
                    showError(new Error('{{ lang._("Port overrides must be a JSON array") }}'));
                    return;
                }
                var $button = $('#unifi-ports-save').prop('disabled', true);
                apiPost('/api/unifi-frontend/resources/portOverride/'
                        + encodeURIComponent(identifier), overrides)
                    .then(function () {
                        $('#unifi-ports').modal('hide');
                    }).catch(showError).always(function () {
                        $button.prop('disabled', false);
                    });
            });
            $('#unifi-ports').modal('show');
        }).catch(showError);
    }
    function rowButton(label, kind, identifier, command) {
        var destructive = command === 'upgrade' || command === 'forget'
            || command === 'forget-sta' || command === 'force-adopt'
            || command === 'kick-sta';
        return $('<button type="button" class="btn btn-xs btn-default">').text(label).on('click', function () {
            if (destructive
                && !window.confirm('{{ lang._("Run") }} "' + label + '"?')) {
                return;
            }
            var url = '/api/unifi-frontend/resources/' + (kind === 'device' ? 'deviceCommand/' : 'clientCommand/')
                + encodeURIComponent(identifier) + '/' + encodeURIComponent(command);
            var payload = {};
            if (command === 'authorize-guest') {
                var answer = window.prompt('{{ lang._("Guest access in minutes") }}', '480');
                if (answer === null) {
                    return;
                }
                answer = answer.trim();
                if (!/^[0-9]{1,6}$/.test(answer) || Number(answer) < 1 || Number(answer) > 525600) {
                    window.alert('{{ lang._("Minutes must be a number between 1 and 525600") }}');
                    return;
                }
                payload.minutes = Number(answer);
            }
            apiPost(url, payload).then(function () {
                loadCollection();
            }).catch(showError);
        });
    }

    function wireToolbar(resource) {
        var $new = $('#unifi-new');
        $new.off('click.unifi-toolbar');
        var special = null;
        if (current === 'sites') {
            special = function () {
                var name = window.prompt('{{ lang._("New site description") }}', '');
                if (name === null || name === '') { return; }
                managerCommand('sitemgr', 'add-site', { desc: name }, 'Add site');
            };
            $new.text('{{ lang._("Add site") }}').removeClass('hidden');
        } else if (current === 'alerts') {
            special = function () {
                if (!window.confirm('{{ lang._("Archive all alerts?") }}')) { return; }
                managerCommand('evtmgr', 'archive-all-alarms', {}, 'Archive all');
            };
            $new.text('{{ lang._("Archive all") }}').removeClass('hidden');
        } else if (current === 'vouchers') {
            special = function () {
                var payload = promptPayload('{{ lang._("Voucher payload (JSON)") }}',
                    { count: 1, minutes: 480, quota: 0, note: '' });
                if (payload === null) { return; }
                managerCommand('hotspot', 'create-voucher', payload, 'Create voucher');
            };
            $new.text('{{ lang._("Create voucher") }}').removeClass('hidden');
        }
        if (special) {
            $new.on('click.unifi-toolbar', special);
        } else if (!resource.readonly && !resource.singleton) {
            $new.text('{{ lang._("Create") }}').on('click.unifi-toolbar', function () {
                openEditor(null);
            });
        }
    }
    function loadCollection() {
        var resource = registry[current];
        if (!resource) {
            return;
        }
        $('#unifi-collection-title').text(resource.label);
        wireToolbar(resource);
        $('#unifi-filter').removeClass('hidden').val('').trigger('input');
        apiGet('/api/unifi-frontend/resources/search/' + encodeURIComponent(current)).then(function (data) {
            rows = data || [];
            renderTable();
        }).catch(function (error) {
            rows = [];
            renderTable();
            showError(error);
        });
    }

    // ---------------------------------------------------------------- editor

    var BOOL_FIELDS = ['enabled', 'blocked', 'use_fixedip', 'log', 'restrict',
        'is_guest', 'hide_ssid', 'full_duplex', 'autoneg', 'stp_port_mode',
        'mac_filter_enabled', 'vlan_enabled', 'dhcpd_enabled',
        'dhcpd_dns_enabled', 'dhcp_relay_enabled', 'dhcpguard_enabled',
        'egress_rate_limit_kbps_enabled', 'port_security_enabled'];
    function isBooleanField(resource, field) {
        var fromColumns = (resource.columns || []).some(function (column) {
            return column.key === field && column.type === 'bool';
        });
        return fromColumns || BOOL_FIELDS.indexOf(field) !== -1;
    }
    function fieldInput(resource, field, value) {
        var group = $('<div class="form-group">');
        var label = $('<label class="col-sm-4 control-label">').text(field);
        var wrapper = $('<div class="col-sm-8">').attr('data-field', field);
        var bool = typeof value === 'boolean' || (value === '' && isBooleanField(resource, field));
        if (bool) {
            wrapper.append($('<input type="checkbox" data-field="' + field + '">')
                .prop('checked', value === true));
        } else {
            var text = (value === undefined || value === null) ? '' :
                (typeof value === 'object' ? JSON.stringify(value) : String(value));
            wrapper.append($('<input type="text" class="form-control" data-field="' + field + '">').val(text));
        }
        return group.append(label).append(wrapper);
    }

    function openEditor(row) {
        var resource = registry[current];
        var identifier = row ? (row._id || row.name) : null;
        $('#unifi-edit-title').text(row ? '{{ lang._("Edit") }} ' + resource.label
                                       : '{{ lang._("Create") }} ' + resource.label);
        $('#unifi-edit').attr('data-id', identifier || '');
        $('#unifi-edit-delete').toggleClass('hidden', !identifier);
        var body = $('#unifi-edit-body').empty();
        (resource.fields || []).forEach(function (field) {
            body.append(fieldInput(resource, field, row ? row[field] : ''));
        });
        if (!resource.fields || resource.fields.length === 0) {
            body.append($('<p class="text-muted">').text('{{ lang._("This object has no editable fields yet.") }}'));
        }
        $('#unifi-edit').modal('show');
    }

    function collectPayload() {
        var payload = {};
        $('#unifi-edit-body').find('[data-field]').each(function () {
            if (this.tagName !== 'INPUT') {
                return;
            }
            var name = $(this).attr('data-field');
            var value;
            if ($(this).attr('type') === 'checkbox') {
                value = $(this).is(':checked');
            } else {
                value = $(this).val();
                if (value === '') {
                    return;
                }
                if (value === 'true') { value = true; }
                else if (value === 'false') { value = false; }
                else if (value.charAt(0) === '[' || value.charAt(0) === '{') {
                    // List and object fields are shown as JSON text; send
                    // them back as real JSON or the controller rejects them.
                    try {
                        value = JSON.parse(value);
                    } catch (error) {
                        showError(new Error('{{ lang._("Field") }} "' + name + '": ' + error.message));
                        payload = null;
                        return false; // stop the loop, not just this field
                    }
                }
            }
            payload[name] = value;
        });
        return payload;
    }

    function saveEditor() {
        var payload = collectPayload();
        if (payload === null) {
            return; // a field failed to parse; the error is already shown
        }
        var identifier = $('#unifi-edit').attr('data-id');
        var url = identifier
            ? '/api/unifi-frontend/resources/set/' + encodeURIComponent(current) + '/' + encodeURIComponent(identifier)
            : '/api/unifi-frontend/resources/add/' + encodeURIComponent(current);
        var $button = $('#unifi-edit-save').prop('disabled', true);
        apiPost(url, payload).then(function () {
            $('#unifi-edit').modal('hide');
            loadCollection();
        }).catch(showError).always(function () {
            $button.prop('disabled', false);
        });
    }

    function deleteCurrent() {
        var identifier = $('#unifi-edit').attr('data-id');
        if (!identifier) {
            return;
        }
        if (!window.confirm('{{ lang._("Delete") }} ' + registry[current].label
                            + ' "' + identifier + '" {{ lang._("from the controller?") }}')) {
            return;
        }
        apiPost('/api/unifi-frontend/resources/delete/' + encodeURIComponent(current) + '/' + encodeURIComponent(identifier), {})
            .then(function () {
                $('#unifi-edit').modal('hide');
                loadCollection();
            }).catch(showError);
    }

    // --------------------------------------------------------------- console

    function loadConsole() {
        apiGet('/api/unifi-frontend/console/status').then(function (status) {
            consoleRunning = !!(status.running && status.enabled);
            // (the remainder of this handler renders the console tab)
            var frame = $('#unifi-console-frame');
            if (status.running && status.url) {
                if (frame.attr('src') !== status.url) {
                    frame.attr('src', status.url);
                }
                frame.removeClass('hidden');
                $('#unifi-console-open').attr('href', status.url).removeClass('hidden');
                $('#unifi-console-note').addClass('hidden');
                $('#unifi-console-start').addClass('hidden');
                $('#unifi-console-stop').removeClass('hidden');
            } else {
                frame.addClass('hidden').removeAttr('src');
                $('#unifi-console-open').addClass('hidden');
                $('#unifi-console-start').removeClass('hidden');
                $('#unifi-console-stop').addClass('hidden');
                $('#unifi-console-note').removeClass('hidden')
                    .text(status.message || '{{ lang._("The console proxy is not running.") }}');
            }
            $('#unifi-console-state').text(status.running ? '{{ lang._("running") }}' : '{{ lang._("stopped") }}');
        }).catch(showError);
    }

    function consoleAction(action) {
        apiPost('/api/unifi-frontend/console/' + action, {}).then(function () {
            loadConsole();
        }).catch(showError);
    }

    // -------------------------------------------------------------------- mcp

    function loadMcp() {
        return apiGet('/api/unifi-frontend/mcp/status').then(function (status) {
            mcpRunning = !!(status.running && status.enabled);
            $('#unifi-mcp-state').text(status.running ? '{{ lang._("running") }}' : '{{ lang._("stopped") }}');
            $('#unifi-mcp-endpoint').text(status.endpoint || '');
            $('#unifi-mcp-note').toggleClass('hidden', status.enabled && status.running)
                .text(status.message || '');
            $('#unifi-mcp-start').toggleClass('hidden', status.running);
            $('#unifi-mcp-stop').toggleClass('hidden', !status.running);
        }).catch(showError);
    }

    function mcpAction(action) {
        apiPost('/api/unifi-frontend/mcp/' + action, {}).then(function () {
            loadMcp();
        }).catch(showError);
    }

    // ----------------------------------------------------------------- wiring

    $('#unifi-tabs a').on('click', function (event) {
        event.preventDefault();
        $(this).tab('show');
        var target = $(this).attr('data-target');
        if (target === '#tab-status') { loadStatus(); }
        if (target === '#tab-collections') { loadCollection(); }
        if (target === '#tab-console') { loadConsole(); }
        if (target === '#tab-settings') { loadMcp(); }
    });

    $('#unifi-filter').on('input', renderTable);
    $('#unifi-refresh').on('click', loadCollection);
    // #unifi-new is wired per-resource by wireToolbar.
    $('#unifi-edit-save').on('click', saveEditor);
    $('#unifi-edit-delete').on('click', deleteCurrent);
    $('#unifi-console-start').on('click', function () { consoleAction('start'); });
    $('#unifi-console-stop').on('click', function () { consoleAction('stop'); });
    $('#unifi-console-restart').on('click', function () { consoleAction('restart'); });
    $('#unifi-status-refresh').on('click', loadStatus);

    function showTestResult(info) {
        var text;
        if (info.status === 'ok') {
            text = 'OK: authenticated with ' + (info.data.mode === 'api-key' ? 'an API key' : 'a local account');
            var guard = info.data.login_guard || {};
            if (guard.cooldown_remaining > 0) {
                text += ' (logins paused for ' + guard.cooldown_remaining + 's: the controller is refusing them)';
            } else if (guard.fail_count > 0) {
                text += ' (' + guard.fail_count + ' rejected login(s) recorded)';
            }
        } else {
            text = info.message;
        }
        $('#unifi-test-result').removeClass('hidden').text(text);
    }

    $('#unifi-test-connection').on('click', function () {
        apiGet('/api/unifi-frontend/settings/test').then(function (info) {
            showTestResult(info);
        }).catch(function (error) {
            $('#unifi-test-result').removeClass('hidden').text(error.message);
        });
    });

    $('#unifi-force-retry').on('click', function () {
        apiGet('/api/unifi-frontend/settings/test?force=1').then(function (info) {
            showTestResult(info);
        }).catch(function (error) {
            $('#unifi-test-result').removeClass('hidden').text(error.message);
        });
    });

    // -- local-controller detection and diagnostics ---------------------------
    function esc(value) {
        return $('<i>').text(String(value == null ? '' : value)).html();
    }

    function applyDetect() {
        apiGet('/api/unifi-frontend/settings/detect').then(function (info) {
            if (!info.local || !info.url) {
                return;
            }
            var $url = $('input[id="unifi.general.url"]');
            if ($url.length && !$url.val()) {
                $url.val(info.url).trigger('change');
                $('#unifi-diagnostics').removeClass('hidden').append(
                    '<div class="alert alert-info">{{ lang._("Detected the local UniFi controller at") }} ' +
                    esc(info.url) +
                    ' — {{ lang._("prefilled the controller URL; save to use it.") }}</div>');
            }
        }).catch(function () {}); // detection is best-effort
    }

    function loadControllerService() {
        apiGet('/api/unifi-frontend/settings/controllerStatus').then(function (info) {
            var running = info.status === 'running';
            $('#unifi-controller-service').html(
                '<span class="label label-' + (running ? 'success' : 'default') + '">' +
                (running ? '{{ lang._("Controller service: running") }}'
                         : '{{ lang._("Controller service: stopped or not installed") }}') +
                '</span>');
        }).catch(function () {
            $('#unifi-controller-service').empty();
        });
    }

    function renderDiagnostics(info) {
        var notes = [];
        var localCtrl = info.local_controller || {};
        var url = info.controller_url || '';
        if (!url) {
            if (localCtrl.url) {
                notes.push(['info', '{{ lang._("A UniFi controller is installed on this firewall at") }} ' +
                    esc(localCtrl.url) + ' — {{ lang._("use it as the controller URL above.") }}']);
            }
        } else if (info.controller_reachable === false) {
            notes.push(['warning', '{{ lang._("The controller URL is not reachable from this firewall. Is the controller running, and is the port right? Locally installed controllers often move their port (unifi.https.port) when the default is taken.") }}']);
        }
        if (url && localCtrl.url && url.indexOf('127.0.0.1') !== -1 && url !== localCtrl.url) {
            notes.push(['info', '{{ lang._("The local controller reports") }} ' + esc(localCtrl.url) +
                ' {{ lang._("while the configured URL is") }} ' + esc(url) + '.']);
        }
        if (info.proxy_port_in_use === true && !consoleRunning) {
            notes.push(['warning', '{{ lang._("The console proxy port") }} ' + esc(info.proxy_port) +
                ' {{ lang._("is already bound by another process; the console proxy would fail to start.") }}']);
        }
        if (info.mcp_port_in_use === true) {
            notes.push(['warning', '{{ lang._("The MCP port") }} ' + esc(info.mcp_port) +
                ' {{ lang._("is already bound by another process.") }}']);
        }
        (info.bind_errors || []).forEach(function (line) {
            notes.push(['warning', '{{ lang._("UniFi controller log:") }} ' + esc(line)]);
        });
        var $panel = $('#unifi-diagnostics');
        if (!notes.length) {
            $panel.addClass('hidden').empty();
            return;
        }
        $panel.removeClass('hidden').empty();
        notes.forEach(function (note) {
            $panel.append('<div class="alert alert-' + (note[0] === 'warning' ? 'warning' : 'info') +
                '" style="margin-bottom: 5px;">' + note[1] + '</div>');
        });
    }

    function loadDiagnostics() {
        apiGet('/api/unifi-frontend/settings/diagnostics').then(function (info) {
            renderDiagnostics(info);
        }).catch(function () {
            $('#unifi-diagnostics').addClass('hidden');
        });
    }

    $('#unifi-controller-restart').on('click', function () {
        var $button = $(this).prop('disabled', true);
        apiPost('/api/unifi-frontend/settings/controllerRestart', {}).then(function () {
            // service restart returns before the controller is up again
            window.setTimeout(function () {
                $button.prop('disabled', false);
                loadControllerService();
            }, 2000);
        }).catch(function (error) {
            showError(error);
            $button.prop('disabled', false);
        });
    });

    $('#save-general').on('click', function () {
        saveFormToEndpoint('/api/unifi-frontend/settings/set', 'frm_general', function () {
            loadStatus();
        });
    });
    $('#save-console').on('click', function () {
        saveFormToEndpoint('/api/unifi-frontend/settings/set', 'frm_console', function () {
            // Settings only take effect when the daemon (re)starts; do it
            // for the user if it was running.
            if (consoleRunning) {
                apiPost('/api/unifi-frontend/console/restart', {}).then(loadConsole).catch(showError);
            } else {
                loadConsole();
            }
        });
    });
    $('#save-mcp').on('click', function () {
        saveFormToEndpoint('/api/unifi-frontend/settings/set', 'frm_mcp', function () {
            if (mcpRunning) {
                apiPost('/api/unifi-frontend/mcp/restart', {}).then(loadMcp).catch(showError);
            } else {
                loadMcp();
            }
        });
    });
    $('#mcp-rotate').on('click', function () {
        apiPost('/api/unifi-frontend/mcp/rotate', {}).then(function () {
            mapDataToFormUI({ frm_mcp: '/api/unifi-frontend/settings/get' });
            loadMcp();
        }).catch(showError);
    });
    $('#unifi-mcp-start').on('click', function () { mcpAction('start'); });
    $('#unifi-mcp-stop').on('click', function () { mcpAction('stop'); });
    $('#unifi-mcp-restart').on('click', function () { mcpAction('restart'); });

    mapDataToFormUI({
        frm_general: '/api/unifi-frontend/settings/get',
        frm_console: '/api/unifi-frontend/settings/get',
        frm_mcp: '/api/unifi-frontend/settings/get'
    }).done(function () {
        loadStatus();
        loadMcp();
        applyDetect();
        loadControllerService();
        loadDiagnostics();
    }).fail(function () {
        showError(new Error('{{ lang._("Could not load the saved settings.") }}'));
    });

    apiGet('/api/unifi-frontend/resources/registry').then(function (data) {
        registry = data;
        renderResourceTabs();
        $('#unifi-resource-tabs').on('click', 'a', function (event) {
            event.preventDefault();
            current = $(this).attr('data-resource');
            $('#unifi-resource-tabs li').removeClass('active');
            $(this).parent().addClass('active');
            loadCollection();
        });
    }).catch(showError);
});
</script>

<div class="alert alert-danger hidden" role="alert" id="unifi-alert"></div>

<div class="content-box">
    <ul class="nav nav-tabs" id="unifi-tabs" role="tablist">
        <li role="presentation" class="active">
            <a href="#tab-status" data-target="#tab-status" aria-controls="tab-status" role="tab" data-toggle="tab">
                <i class="fa fa-heartbeat fa-fw"></i> {{ lang._('Status') }}
            </a>
        </li>
        <li role="presentation">
            <a href="#tab-collections" data-target="#tab-collections" aria-controls="tab-collections" role="tab" data-toggle="tab">
                <i class="fa fa-list fa-fw"></i> {{ lang._('Objects') }}
            </a>
        </li>
        <li role="presentation">
            <a href="#tab-console" data-target="#tab-console" aria-controls="tab-console" role="tab" data-toggle="tab">
                <i class="fa fa-desktop fa-fw"></i> {{ lang._('Console') }}
            </a>
        </li>
        <li role="presentation">
            <a href="#tab-settings" data-target="#tab-settings" aria-controls="tab-settings" role="tab" data-toggle="tab">
                <i class="fa fa-cogs fa-fw"></i> {{ lang._('Settings') }}
            </a>
        </li>
    </ul>

    <div class="tab-content" style="padding-top: 15px;">
        <div role="tabpanel" class="tab-pane active" id="tab-status">
            <div class="alert alert-danger hidden" id="unifi-status-error"></div>
            <table class="table table-condensed" id="unifi-describe"></table>
            <div class="row">
                <div class="col-md-12">
                    <h4>{{ lang._('Site health') }}
                        <button type="button" class="btn btn-xs btn-default" id="unifi-status-refresh">
                            <i class="fa fa-refresh fa-fw"></i>
                        </button>
                    </h4>
                    <table class="table table-striped table-condensed" id="unifi-health">
                        <thead>
                            <tr>
                                <th>{{ lang._('Subsystem') }}</th>
                                <th>{{ lang._('Status') }}</th>
                                <th>{{ lang._('Details') }}</th>
                            </tr>
                        </thead>
                        <tbody></tbody>
                    </table>
                </div>
            </div>
        </div>

        <div role="tabpanel" class="tab-pane" id="tab-collections">
            <div class="row">
                <div class="col-md-3">
                    <ul class="nav nav-pills nav-stacked" id="unifi-resource-tabs"></ul>
                </div>
                <div class="col-md-9">
                    <div class="row">
                        <div class="col-md-6">
                            <h4 id="unifi-collection-title"></h4>
                        </div>
                        <div class="col-md-6 text-right">
                            <span class="text-muted" id="unifi-count" style="margin-right: 1em;"></span>
                            <input type="text" class="form-control input-sm" id="unifi-filter"
                                   placeholder="{{ lang._('Filter') }}" style="display: inline-block; width: 12em;">
                            <button type="button" class="btn btn-sm btn-default" id="unifi-refresh">
                                <i class="fa fa-refresh fa-fw"></i>
                            </button>
                            <button type="button" class="btn btn-sm btn-primary hidden" id="unifi-new">
                                <i class="fa fa-plus fa-fw"></i> {{ lang._('New') }}
                            </button>
                        </div>
                    </div>
                    <table class="table table-striped table-condensed" id="unifi-table">
                        <thead></thead>
                        <tbody></tbody>
                    </table>
                </div>
            </div>
        </div>

        <div role="tabpanel" class="tab-pane" id="tab-console">
            <p>
                {{ lang._('Proxy state') }}: <b id="unifi-console-state"></b>
                <button type="button" class="btn btn-xs btn-primary" id="unifi-console-start">
                    <i class="fa fa-play fa-fw"></i> {{ lang._('Start') }}
                </button>
                <button type="button" class="btn btn-xs btn-default hidden" id="unifi-console-stop">
                    <i class="fa fa-stop fa-fw"></i> {{ lang._('Stop') }}
                </button>
                <button type="button" class="btn btn-xs btn-default" id="unifi-console-restart">
                    <i class="fa fa-repeat fa-fw"></i> {{ lang._('Restart') }}
                </button>
                <a href="#" target="_blank" rel="noopener" class="btn btn-xs btn-default hidden" id="unifi-console-open">
                    {{ lang._('Open in a new tab') }} <i class="fa fa-external-link fa-fw"></i>
                </a>
            </p>
            <div class="alert alert-info" id="unifi-console-note">
                {{ lang._('The console proxy re-serves the controller UI from this firewall so it can be framed here. Enable it under Settings, then start it.') }}
            </div>
            <iframe id="unifi-console-frame" class="hidden" src=""
                    style="width: 100%; height: 78vh; border: 1px solid #ccc; border-radius: 4px;"></iframe>
        </div>

        <div role="tabpanel" class="tab-pane" id="tab-settings">
            <div class="alert alert-info hidden" id="unifi-test-result"></div>
            <h4>{{ lang._('Controller connection') }}</h4>
            {{ partial("layout_partials/base_form", ['fields': generalForm, 'id': 'frm_general']) }}
            <div class="col-md-12" style="margin-bottom: 20px;">
                <button class="btn btn-primary" id="save-general" type="button">
                    <b>{{ lang._('Save') }}</b>
                </button>
                <button class="btn btn-default" id="unifi-test-connection" type="button">
                    {{ lang._('Test connection') }}
                </button>
                <button class="btn btn-default" id="unifi-force-retry" type="button"
                        title="{{ lang._('Make one login attempt even when logins are paused after rejected credentials') }}">
                    {{ lang._('Force retry') }}
                </button>
            </div>

            <div class="col-md-12 hidden" id="unifi-diagnostics" style="margin-bottom: 10px;"></div>
            <div class="col-md-12" style="margin-bottom: 20px;">
                <span id="unifi-controller-service"></span>
                <button class="btn btn-default" id="unifi-controller-restart" type="button"
                        title="{{ lang._('Restart the UniFi controller installed on this firewall (service unifi), if any') }}">
                    {{ lang._('Restart controller service') }}
                </button>
            </div>

            <h4>{{ lang._('Embedded console') }}</h4>
            {{ partial("layout_partials/base_form", ['fields': consoleForm, 'id': 'frm_console']) }}
            <div class="col-md-12" style="margin-bottom: 20px;">
                <button class="btn btn-primary" id="save-console" type="button">
                    <b>{{ lang._('Save') }}</b>
                </button>
            </div>

            <h4>{{ lang._('MCP server') }}</h4>
            <p>
                {{ lang._('Server state') }}: <b id="unifi-mcp-state"></b>
                <span class="text-muted" id="unifi-mcp-endpoint" style="margin-left: 1em;"></span>
                <button type="button" class="btn btn-xs btn-primary" id="unifi-mcp-start">
                    <i class="fa fa-play fa-fw"></i> {{ lang._('Start') }}
                </button>
                <button type="button" class="btn btn-xs btn-default hidden" id="unifi-mcp-stop">
                    <i class="fa fa-stop fa-fw"></i> {{ lang._('Stop') }}
                </button>
                <button type="button" class="btn btn-xs btn-default" id="unifi-mcp-restart">
                    <i class="fa fa-repeat fa-fw"></i> {{ lang._('Restart') }}
                </button>
                <button type="button" class="btn btn-xs btn-default" id="mcp-rotate">
                    <i class="fa fa-key fa-fw"></i> {{ lang._('Rotate token') }}
                </button>
            </p>
            <div class="alert alert-info" id="unifi-mcp-note">
                {{ lang._('The MCP server lets AI agents drive the controller through the same resources as this page. Enable it here, then start it; clients connect to the endpoint above with the bearer token.') }}
            </div>
            {{ partial("layout_partials/base_form", ['fields': mcpForm, 'id': 'frm_mcp']) }}
            <div class="col-md-12" style="margin-bottom: 20px;">
                <button class="btn btn-primary" id="save-mcp" type="button">
                    <b>{{ lang._('Save') }}</b>
                </button>
            </div>
        </div>
    </div>
</div>

<div class="modal fade" id="unifi-ports" tabindex="-1" role="dialog">
    <div class="modal-dialog" role="document">
        <div class="modal-content">
            <div class="modal-header">
                <button type="button" class="close" data-dismiss="modal" aria-label="Close">
                    <span aria-hidden="true">&times;</span>
                </button>
                <h4 class="modal-title">{{ lang._("Port overrides") }}</h4>
            </div>
            <div class="modal-body">
                <p class="text-muted">{{ lang._("The whole array replaces the controller's list: keep every port you want to stay overridden. Each entry needs a port_idx.") }}</p>
                <textarea id="unifi-ports-body" class="form-control" rows="14" style="font-family: ui-monospace, monospace;"></textarea>
            </div>
            <div class="modal-footer">
                <button type="button" class="btn btn-default" data-dismiss="modal">{{ lang._("Close") }}</button>
                <button type="button" class="btn btn-primary" id="unifi-ports-save">{{ lang._("Save") }}</button>
            </div>
        </div>
    </div>
</div>
<div class="modal fade" id="unifi-edit" tabindex="-1" role="dialog">
    <div class="modal-dialog" role="document">
        <div class="modal-content">
            <div class="modal-header">
                <button type="button" class="close" data-dismiss="modal" aria-label="Close">
                    <span aria-hidden="true">&times;</span>
                </button>
                <h4 class="modal-title" id="unifi-edit-title"></h4>
            </div>
            <div class="modal-body">
                <form class="form-horizontal" id="unifi-edit-body"></form>
            </div>
            <div class="modal-footer">
                <button type="button" class="btn btn-danger pull-left" id="unifi-edit-delete">
                    {{ lang._('Delete') }}
                </button>
                <button type="button" class="btn btn-default" data-dismiss="modal">{{ lang._('Cancel') }}</button>
                <button type="button" class="btn btn-primary" id="unifi-edit-save">{{ lang._('Save') }}</button>
            </div>
        </div>
    </div>
</div>
