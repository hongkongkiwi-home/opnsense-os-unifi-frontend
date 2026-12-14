<?php

/*
 * Copyright (c) 2026 The os-unifi-frontend contributors
 * All rights reserved.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions are met:
 *
 * 1. Redistributions of source code must retain the above copyright notice,
 *    this list of conditions and the following disclaimer.
 *
 * 2. Redistributions in binary form must reproduce the above copyright
 *    notice, this list of conditions and the following disclaimer in the
 *    documentation and/or other materials provided with the distribution.
 *
 * THIS SOFTWARE IS PROVIDED ``AS IS'' AND ANY EXPRESS OR IMPLIED WARRANTIES,
 * INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY
 * AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE
 * AUTHOR BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY,
 * OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
 * SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
 * INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
 * CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
 * ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
 * POSSIBILITY OF SUCH DAMAGE.
 */

/**
 * Registers the plugin daemons with the OPNsense service framework, which is
 * what lists them on the Services page and the dashboard Services widget
 * (pluginctl -S via configd "service list"). Start, stop and restart go
 * through the plugin's own configd actions, so both the daemon gates
 * (console.enabled / mcp.enabled) and the pidfile handling stay in one place.
 *
 * The status column is derived from the pidfile (service_message in util.inc),
 * which is why every entry carries one.
 */
function unifi_frontend_services()
{
    global $config;
    $services = [];

    if (!empty($config['OPNsense']['UnifiFrontend']['console']['enabled'])) {
        $services[] = array(
            'description' => gettext('UniFi Frontend console proxy'),
            'configd' => array(
                'restart' => array('unifi_frontend proxy_restart'),
                'start' => array('unifi_frontend proxy_start'),
                'stop' => array('unifi_frontend proxy_stop'),
            ),
            'pidfile' => '/var/run/unifi_frontend_proxy.pid',
            'name' => 'unifi_frontend_proxy',
        );
    }

    if (!empty($config['OPNsense']['UnifiFrontend']['mcp']['enabled'])) {
        $services[] = array(
            'description' => gettext('UniFi Frontend MCP server'),
            'configd' => array(
                'restart' => array('unifi_frontend mcp_restart'),
                'start' => array('unifi_frontend mcp_start'),
                'stop' => array('unifi_frontend mcp_stop'),
            ),
            'pidfile' => '/var/run/unifi_frontend_mcp.pid',
            'name' => 'unifi_frontend_mcp',
        );
    }

    return $services;
}

/**
 * HA settings sync (System, Settings, Configuration,HA): the whole model
 * section follows the CARP peer, like ddclient's section, and the receiving
 * node restarts both daemons so the synced settings take effect. The
 * service names match the entries in unifi_frontend_services().
 */
function unifi_frontend_xmlrpc_sync()
{
    $result = [];

    $result[] = array(
        'description' => gettext('UniFi Frontend'),
        'section' => 'OPNsense.UnifiFrontend',
        'services' => array('unifi_frontend_proxy', 'unifi_frontend_mcp'),
        'id' => 'unifi_frontend',
    );

    return $result;
}
