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
    var consoleRunning = false;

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
        if (target === '#tab-collections') {
            // The object browser lives in the shared collection partial.
            var load = $('#unifi-collection').data('load');
            if (load) { load(); }
        }
        if (target === '#tab-console') { loadConsole(); }
        if (target === '#tab-settings') { loadMcp(); loadConsole(); }
    });

    $('#unifi-console-start').on('click', function () { consoleAction('start'); });
    $('#unifi-console-stop').on('click', function () { consoleAction('stop'); });
    $('#unifi-console-restart').on('click', function () { consoleAction('restart'); });
    $('#unifi-status-refresh').on('click', loadStatus);

    function showTestResult(info) {
        var text;
        // apiGet already unwraps the envelope: info is the describe payload
        // itself (url, mode, site, login_guard), not {status, data}.
        if (info && info.mode) {
            text = 'OK: authenticated with ' + (info.mode === 'api-key' ? 'an API key' : 'a local account');
            var guard = info.login_guard || {};
            if (guard.cooldown_remaining > 0) {
                text += ' (logins paused for ' + guard.cooldown_remaining + 's: the controller is refusing them)';
            } else if (guard.fail_count > 0) {
                text += ' (' + guard.fail_count + ' rejected login(s) recorded)';
            }
        } else {
            text = (info && info.message) ? info.message : 'Request failed';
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
        } else if (info.controller_reachable === false) {            notes.push(['warning', '{{ lang._("The controller URL is not reachable from this firewall. Is the controller running, and is the port right? Locally installed controllers often move their port (unifi.https.port) when the default is taken.") }}']);
        }
        if (localCtrl.present && localCtrl.boot_enabled === false) {
            notes.push(['warning', '{{ lang._("The UniFi controller is installed but not enabled at boot. Enable it in the Unifi page (or set unifi_enable=YES), or it will not start after a reboot.") }}']);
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
        var verifyTls = $('input[id="unifi.general.verify_tls"]').is(':checked');
        if (url && verifyTls && /(^|:\/\/)(127\.0\.0\.1|localhost)([:/]|$)/.test(url)) {
            notes.push(['warning', '{{ lang._("Certificate verification will fail for 127.0.0.1 unless the controller certificate lists that IP. Use the hostname the certificate covers, or disable verification.") }}']);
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
            // The proxy bakes in the controller URL: apply a change to a
            // running daemon now instead of on its next manual restart.
            apiGet('/api/unifi-frontend/console/status').then(function (status) {
                if (status.running) {
                    return apiPost('/api/unifi-frontend/console/restart', {});
                }
            }).then(loadConsole).catch(showError);
        });
    });
    $('#save-console').on('click', function () {
        saveFormToEndpoint('/api/unifi-frontend/settings/set', 'frm_console', function () {
            // Settings only take effect on (re)start. Ask the daemon state
            // instead of trusting a tab that may never have been opened:
            // a running proxy is restarted, and disabled means stopped.
            var enabled = $('input[id="unifi.console.enabled"]').is(':checked');
            apiGet('/api/unifi-frontend/console/status').then(function (status) {
                if (!status.running) {
                    return;
                }
                return apiPost('/api/unifi-frontend/console/' +
                               (enabled ? 'restart' : 'stop'), {});
            }).then(loadConsole).catch(showError);
        });
    });
    $('#save-mcp').on('click', function () {
        saveFormToEndpoint('/api/unifi-frontend/settings/set', 'frm_mcp', function () {
            var enabled = $('input[id="unifi.mcp.enabled"]').is(':checked');
            apiGet('/api/unifi-frontend/mcp/status').then(function (status) {
                if (!status.running) {
                    return;
                }
                return apiPost('/api/unifi-frontend/mcp/' +
                               (enabled ? 'restart' : 'stop'), {});
            }).then(loadMcp).catch(showError);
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
            {{ partial("OPNsense/UnifiFrontend/partials/collection", ['resources': '', 'autoload': '']) }}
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
