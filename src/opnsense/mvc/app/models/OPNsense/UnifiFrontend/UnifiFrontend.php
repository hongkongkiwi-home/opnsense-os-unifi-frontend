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

use OPNsense\Base\BaseModel;

/**
 * Configuration model for the UniFi integration. The schema lives in UnifiFrontend.xml
 * and is mounted at //OPNsense/UnifiFrontend in config.xml.
 */
class UnifiFrontend extends BaseModel
{
    /**
     * Return the controller connection settings as a plain array, which is
     * what the configd helper script consumes.
     */
    public function connectionSettings()
    {
        $general = $this->general;
        return [
            'url' => (string)$general->url,
            'site' => (string)$general->site,
            'api_key' => (string)$general->api_key,
            'username' => (string)$general->username,
            'password' => (string)$general->password,
            'controller_type' => (string)$general->controller_type,
            'verify_tls' => (string)$general->verify_tls === '1',
        ];
    }

    /**
     * True when the plugin has enough material to talk to a controller.
     */
    public function isConfigured()
    {
        $general = $this->general;
        $hasUrl = trim((string)$general->url) !== '';
        $hasKey = trim((string)$general->api_key) !== '';
        $hasAccount = trim((string)$general->username) !== ''
            && (string)$general->password !== '';
        return $hasUrl && ($hasKey || $hasAccount);
    }
}
