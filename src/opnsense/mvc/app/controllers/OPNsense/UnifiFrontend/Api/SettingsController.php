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

use OPNsense\Base\ApiMutableModelControllerBase;
use OPNsense\Core\Backend;
use OPNsense\UnifiFrontend\Client;

class SettingsController extends ApiMutableModelControllerBase
{
    protected static $internalModelName = 'unifi';
    protected static $internalModelClass = '\OPNsense\UnifiFrontend\UnifiFrontend';

    /**
     * Saving settings regenerates the JSON the helper scripts read, so the
     * next request uses the new controller URL and credentials immediately.
     */
    public function setAction()
    {
        $result = parent::setAction();
        if (is_array($result) && isset($result['result']) && $result['result'] === 'saved') {
            (new Backend())->configdRun('template reload OPNsense/UnifiFrontend');
        }
        return $result;
    }

    /**
     * Probe the controller with the stored settings. ?force=1 makes one
     * login attempt even when the helper's login guard is tripped after
     * repeated credential rejections.
     */
    public function testAction()
    {
        $force = (string)$this->request->get('force');
        // force=1 fires a real login attempt; a top-level GET navigation
        // must not be able to re-trip the guard.
        if ($force === '1' && !$this->request->isPost()) {
            return ['status' => 'failed', 'message' => 'POST required for force'];
        }
        return (new Client())->envelope($force === '1' ? 'describe_force' : 'describe');
    }

    /**
     * Detect a UniFi controller installed on this firewall, so the UI can
     * prefill the controller URL instead of the user hunting for the port.
     */
    public function detectAction()
    {
        return (new Client())->envelope('detect');
    }

    /**
     * Port checks, local-controller info and recent UniFi bind errors: the
     * feed for the settings page warning banners.
     */
    public function diagnosticsAction()
    {
        return (new Client())->envelope('diagnostics');
    }

    /**
     * Status of the local UniFi controller service (stopped when no local
     * controller is installed).
     */
    public function controllerStatusAction()
    {
        return (new Client())->envelope('controller_status');
    }

    /**
     * Restart the local UniFi controller service.
     */
    public function controllerRestartAction()
    {
        if (!$this->request->isPost()) {
            return ['status' => 'failed', 'message' => 'POST required'];
        }
        return (new Client())->envelope('controller_restart');
    }
}
