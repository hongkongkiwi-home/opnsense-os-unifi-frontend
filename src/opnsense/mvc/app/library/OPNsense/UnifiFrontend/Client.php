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

namespace OPNsense\UnifiFrontend;

use OPNsense\Core\Backend;

/**
 * Bridge to the configd actions declared in actions_unifi_frontend.conf.
 *
 * All controller code goes through here: PHP never runs the helper scripts
 * directly, and arguments are validated before they reach configd because the
 * placeholders are spliced into a shell command line.
 */
class Client
{
    /** configd action names, under the unifi_frontend service. */
    protected static $actions = [
        'describe', 'describe_force', 'registry', 'health', 'list', 'get',
        'add', 'set', 'delete', 'device', 'client', 'command', 'portoverride',
        'raw', 'raw_write',
        'detect', 'diagnostics', 'controller_status', 'controller_restart',
        'proxy_start', 'proxy_stop', 'proxy_status', 'proxy_restart',
        'mcp_start', 'mcp_stop', 'mcp_status', 'mcp_restart',
    ];

    /** Resource names accepted from the browser. */
    public static function isResourceName($value)
    {
        return is_string($value) && preg_match('/^[a-z][a-z0-9_]{1,31}$/', $value) === 1;
    }

    /** Identifiers, MAC addresses and command names. */
    public static function isIdentifier($value)
    {
        return is_string($value) && preg_match('/^[A-Za-z0-9_.:@-]{1,128}$/', $value) === 1;
    }

    /**
     * Run a configd action and decode its JSON stdout.
     *
     * @return array with keys ok (bool), data (mixed) or error (string)
     */
    public function call($action, array $params = [])
    {
        if (!in_array($action, self::$actions, true)) {
            return ['ok' => false, 'error' => 'unsupported action ' . $action];
        }
        foreach ($params as $param) {
            if (!is_string($param) || $param === '' || preg_match('/^[A-Za-z0-9_.,:\/@=+-]+$/', $param) !== 1) {
                return ['ok' => false, 'error' => 'invalid argument'];
            }
        }
        // configd's wire protocol is space-separated (topic + section),
        // matching actions_unifi_frontend.conf: the message is shlex-split
        // and matched token-wise. A dotted token matches nothing.
        $command = 'unifi_frontend ' . $action;
        if (!empty($params)) {
            $command .= ' ' . implode(' ', $params);
        }
        try {
            $output = (new Backend())->configdRun($command);
        } catch (\Throwable $exception) {
            return ['ok' => false, 'error' => $exception->getMessage()];
        }
        $decoded = json_decode(trim((string)$output), true);
        if (!is_array($decoded)) {
            return [
                'ok' => false,
                'error' => 'the controller helper returned no usable output',
                'output' => trim((string)$output),
            ];
        }
        return $decoded;
    }

    /**
     * Wrap a helper result in the response shape the UI expects.
     */
    public function envelope($action, array $params = [])
    {
        $result = $this->call($action, $params);
        if (empty($result['ok'])) {
            return [
                'status' => 'failed',
                'message' => isset($result['error']) ? $result['error'] : 'request failed',
            ];
        }
        return ['status' => 'ok', 'data' => isset($result['data']) ? $result['data'] : null];
    }
}
