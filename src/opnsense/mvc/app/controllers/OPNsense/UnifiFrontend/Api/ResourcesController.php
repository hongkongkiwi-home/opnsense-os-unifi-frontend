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
use OPNsense\UnifiFrontend\Client;

/**
 * One CRUD surface for every UniFi object the UI exposes. The resource table
 * lives in the helper script, so adding a new object type needs no new
 * controller, route or ACL entry.
 */
class ResourcesController extends ApiControllerBase
{
    protected static $deviceCommands = ['restart', 'locate-on', 'locate-off',
        'upgrade', 'adopt', 'force-adopt', 'speedtest', 'speak', 'forget',
        'led-on', 'led-off', 'led-default'];
    protected static $clientCommands = ['block-sta', 'unblock-sta', 'kick-sta',
        'forget-sta', 'authorize-guest'];

    public function describeAction()
    {
        return (new Client())->envelope('describe');
    }

    public function registryAction()
    {
        return (new Client())->envelope('registry');
    }

    public function healthAction()
    {
        return (new Client())->envelope('health');
    }

    public function searchAction($resource = null)
    {
        if (!Client::isResourceName($resource)) {
            return ['status' => 'failed', 'message' => 'unknown resource'];
        }
        return (new Client())->envelope('list', [$resource]);
    }

    public function getAction($resource = null, $identifier = null)
    {
        if (!Client::isResourceName($resource) || !Client::isIdentifier($identifier)) {
            return ['status' => 'failed', 'message' => 'invalid resource or identifier'];
        }
        return (new Client())->envelope('get', [$resource, $identifier]);
    }

    public function addAction($resource = null)
    {
        if (!$this->request->isPost()) {
            return ['status' => 'failed', 'message' => 'POST required'];
        }
        if (!Client::isResourceName($resource)) {
            return ['status' => 'failed', 'message' => 'unknown resource'];
        }
        return $this->withPayloadFile($this->payload(), function ($file) use ($resource) {
            return (new Client())->envelope('add', [$resource, $file]);
        });
    }

    public function setAction($resource = null, $identifier = null)
    {
        if (!$this->request->isPost()) {
            return ['status' => 'failed', 'message' => 'POST required'];
        }
        if (!Client::isResourceName($resource) || !Client::isIdentifier($identifier)) {
            return ['status' => 'failed', 'message' => 'invalid resource or identifier'];
        }
        return $this->withPayloadFile($this->payload(), function ($file) use ($resource, $identifier) {
            return (new Client())->envelope('set', [$resource, $identifier, $file]);
        });
    }

    public function deleteAction($resource = null, $identifier = null)
    {
        if (!$this->request->isPost()) {
            return ['status' => 'failed', 'message' => 'POST required'];
        }
        if (!Client::isResourceName($resource) || !Client::isIdentifier($identifier)) {
            return ['status' => 'failed', 'message' => 'invalid resource or identifier'];
        }
        return (new Client())->envelope('delete', [$resource, $identifier]);
    }

    public function deviceCommandAction($identifier = null, $command = null)
    {
        if (!$this->request->isPost()) {
            return ['status' => 'failed', 'message' => 'POST required'];
        }
        if (!Client::isIdentifier($identifier) || !in_array($command, self::$deviceCommands, true)) {
            return ['status' => 'failed', 'message' => 'invalid device command'];
        }
        return (new Client())->envelope('device', [$identifier, $command]);
    }

    public function clientCommandAction($identifier = null, $command = null)
    {
        if (!$this->request->isPost()) {
            return ['status' => 'failed', 'message' => 'POST required'];
        }
        if (!Client::isIdentifier($identifier) || !in_array($command, self::$clientCommands, true)) {
            return ['status' => 'failed', 'message' => 'invalid client command'];
        }
        $minutes = $this->payload()['minutes'] ?? null;
        if ($minutes !== null
            && (filter_var($minutes, FILTER_VALIDATE_INT) === false
                || $minutes < 1 || $minutes > 525600)) {
            return ['status' => 'failed', 'message' => 'guest minutes must be 1 to 525600'];
        }
        return (new Client())->envelope('client', [$identifier, $command, (string)($minutes ?: 480)]);
    }

    /** Whitelisted cmd managers, mirroring the core crate's MANAGERS (unifi-frontend-core). */
    protected static $managers = ['stamgr', 'devmgr', 'evtmgr', 'hotspot',
        'sitemgr', 'backup'];

    /**
     * Run a whitelisted cmd/<manager> command with a JSON payload. Powers
     * alert archiving, voucher create/revoke/extend, site add/rename and
     * PoE power-cycle without bespoke plumbing per command.
     */
    public function commandAction($manager = null, $command = null)
    {
        if (!$this->request->isPost()) {
            return ['status' => 'failed', 'message' => 'POST required'];
        }
        if (!Client::isIdentifier($manager)
            || !in_array($manager, self::$managers, true)
            || !is_string($command)
            || preg_match('/^[a-z][a-z-]{1,63}$/', $command) !== 1) {
            return ['status' => 'failed', 'message' => 'invalid manager or command'];
        }
        return $this->withPayloadFile($this->payload(), function ($file) use ($manager, $command) {
            return (new Client())->envelope('command', [$manager, $command, $file]);
        });
    }

    /**
     * Replace a device's port_overrides array (whole-array replacement is
     * the controller's own semantics; the helper validates port_idx).
     */
    public function portOverrideAction($device = null)
    {
        if (!$this->request->isPost()) {
            return ['status' => 'failed', 'message' => 'POST required'];
        }
        if (!Client::isIdentifier($device)) {
            return ['status' => 'failed', 'message' => 'invalid device identifier'];
        }
        return $this->withPayloadFile($this->payload(), function ($file) use ($device) {
            return (new Client())->envelope('portoverride', [$device, $file]);
        });
    }

    /**
     * Escape hatch for API paths the registry does not cover yet.
     */
    public function rawAction($method = 'GET')
    {
        $path = $this->request->getPost('path');
        if (!is_string($path) || $path === '' || preg_match('/^[A-Za-z0-9_.\/-]{1,256}$/', $path) !== 1) {
            return ['status' => 'failed', 'message' => 'invalid path'];
        }
        if (!in_array(strtoupper($method), ['GET', 'POST', 'PUT', 'DELETE'], true)) {
            return ['status' => 'failed', 'message' => 'invalid method'];
        }
        if (strtoupper($method) === 'GET') {
            return (new Client())->envelope('raw', [strtoupper($method), $path]);
        }
        if (!$this->request->isPost()) {
            return ['status' => 'failed', 'message' => 'POST required'];
        }
        return $this->withPayloadFile($this->payload(), function ($file) use ($method, $path) {
            return (new Client())->envelope('raw_write', [strtoupper($method), $path, $file]);
        });
    }

    /**
     * JSON body when present, ordinary form fields otherwise.
     */
    protected function payload()
    {
        $raw = $this->request->getRawBody();
        if (is_string($raw) && trim($raw) !== '') {
            $decoded = json_decode(trim($raw), true);
            if (is_array($decoded)) {
                return $decoded;
            }
        }
        $post = $this->request->getPost();
        return is_array($post) ? $post : [];
    }

    /**
     * Hand the payload to configd through a private temp file: the helper
     * script never takes controller settings on the command line.
     */
    protected function withPayloadFile(array $payload, callable $callback)
    {
        $path = tempnam(sys_get_temp_dir(), 'unifi-');
        if ($path === false) {
            return ['status' => 'failed', 'message' => 'cannot create a temporary file'];
        }
        chmod($path, 0600);
        if (file_put_contents($path, json_encode($payload)) === false) {
            @unlink($path);
            return ['status' => 'failed', 'message' => 'cannot write the payload'];
        }
        try {
            return $callback($path);
        } finally {
            @unlink($path);
        }
    }
}
