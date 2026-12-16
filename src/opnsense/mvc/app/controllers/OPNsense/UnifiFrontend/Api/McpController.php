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

namespace OPNsense\UnifiFrontend\Api;

use OPNsense\Base\ApiControllerBase;
use OPNsense\Core\Backend;
use OPNsense\Core\Config;
use OPNsense\UnifiFrontend\Client;
use OPNsense\UnifiFrontend\UnifiFrontend;

/**
 * Lifecycle for the optional MCP server daemon plus its connection details.
 */
class McpController extends ApiControllerBase
{
    /**
     * Daemon state plus everything a client needs except the token itself;
     * the token lives in the settings form, like the controller password.
     */
    public function statusAction()
    {
        $model = new UnifiFrontend();
        $result = (new Client())->call('mcp_status');
        // The helper prints its own {"ok": ...} envelope, so status fields
        // sit at the top level, not under "data".
        $running = !empty($result['running']);
        $enabled = (string)$model->mcp->enabled === '1';
        $listen = (string)$model->mcp->listen;
        $port = (int)(string)$model->mcp->port;
        // The page and widget unwrap responses into "data"; keep the
        // envelope shape consistent with the console status endpoint.
        $data = [
            'enabled' => $enabled,
            'running' => $running,
            'port' => $port,
            'listen' => $listen,
            'read_only' => (string)$model->mcp->read_only === '1',
            'has_token' => trim((string)$model->mcp->token) !== '',
            'endpoint' => $this->endpointUrl($port),
        ];
        if (!$enabled) {
            $data['message'] = 'The MCP server is disabled in the settings.';
        } elseif (!$running) {
            $data['message'] = 'The MCP server is not running.';
        }
        return ['status' => 'ok', 'data' => $data];
    }

    public function startAction()
    {
        if (!$this->request->isPost()) {
            return ['status' => 'failed', 'message' => 'POST required'];
        }
        $model = new UnifiFrontend();
        if ((string)$model->mcp->enabled !== '1') {
            return ['status' => 'failed', 'message' => 'enable the MCP server first'];
        }
        if (trim((string)$model->general->url) === '') {
            return ['status' => 'failed', 'message' => 'set the controller URL first'];
        }
        if (trim((string)$model->mcp->token) === '') {
            $problem = $this->rotateToken($model);
            if ($problem !== null) {
                return ['status' => 'failed', 'message' => $problem];
            }
        }
        $result = (new Client())->call('mcp_start');
        if (empty($result['ok'])) {
            return ['status' => 'failed', 'message' => $this->errorOf($result)];
        }
        return $this->statusAction();
    }

    public function stopAction()
    {
        if (!$this->request->isPost()) {
            return ['status' => 'failed', 'message' => 'POST required'];
        }
        $result = (new Client())->call('mcp_stop');
        if (empty($result['ok'])) {
            return ['status' => 'failed', 'message' => $this->errorOf($result)];
        }
        return $this->statusAction();
    }

    public function restartAction()
    {
        if (!$this->request->isPost()) {
            return ['status' => 'failed', 'message' => 'POST required'];
        }
        (new Client())->call('mcp_stop');
        return $this->startAction();
    }

    /**
     * Generate a fresh bearer token, persist it, and bounce the daemon when
     * it is running so the new token takes effect immediately.
     */
    public function rotateAction()
    {
        if (!$this->request->isPost()) {
            return ['status' => 'failed', 'message' => 'POST required'];
        }
        $model = new UnifiFrontend();
        $wasRunning = (new Client())->call('mcp_status');
        $problem = $this->rotateToken($model);
        if ($problem !== null) {
            return ['status' => 'failed', 'message' => $problem];
        }
        // The helper envelope is flat: running sits at the top level.
        // A restart is only possible while the feature is enabled; start
        // refuses disabled configs, so don't kill a daemon we can't bring
        // back.
        if (!empty($wasRunning['running'])
            && (string)$model->mcp->enabled === '1') {
            $restart = (new Client())->call('mcp_restart');
            if (empty($restart['ok'])) {
                return ['status' => 'failed', 'message' => $this->errorOf($restart)];
            }
        }
        return $this->statusAction();
    }

    protected function rotateToken($model)
    {
        try {
            $model->mcp->token = bin2hex(random_bytes(24));
            // BaseModel has no save(): persist through the Config singleton,
            // the same way ApiMutableModelControllerBase does.
            $model->serializeToConfig();
            Config::getInstance()->save();
        } catch (\Throwable $exception) {
            return 'could not save the new token: ' . $exception->getMessage();
        }
        (new Backend())->configdRun('template reload OPNsense/UnifiFrontend');
        return null;
    }

    protected function errorOf(array $result)
    {
        if (!empty($result['error'])) {
            return $result['error'];
        }
        if (!empty($result['output'])) {
            return trim($result['output']);
        }
        return 'the MCP server did not start; check the plugin log';
    }

    /**
     * URL an MCP client connects to. The host is the one the browser uses,
     * so the shown endpoint matches how the firewall is actually reached.
     */
    protected function endpointUrl($port)
    {
        $host = (string)$this->request->getServer('HTTP_HOST');
        if ($host === '') {
            return sprintf('http://127.0.0.1:%d/mcp', $port);
        }
        // HTTP_HOST may carry the WebGUI port; strip it or the rendered
        // URL ends up with two ports (host:8443:8201).
        if (strpos($host, '[') === 0) {
            $host = substr($host, 0, strpos($host, ']') + 1);
        } elseif (strpos($host, ':') !== false) {
            $host = substr($host, 0, strpos($host, ':'));
        }
        return sprintf('http://%s:%d/mcp', $host, $port);
    }
}
