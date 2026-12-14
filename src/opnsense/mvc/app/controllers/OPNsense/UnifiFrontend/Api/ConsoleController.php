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
 * Lifecycle for the console proxy daemon plus the URL the iframe loads.
 */
class ConsoleController extends ApiControllerBase
{
    const TLS_DIR = '/usr/local/etc/unifi-frontend';
    const TLS_CERT = '/usr/local/etc/unifi-frontend/tls.crt';
    const TLS_KEY = '/usr/local/etc/unifi-frontend/tls.key';

    public function statusAction()
    {
        $model = new UnifiFrontend();
        $result = (new Client())->call('proxy_status');
        // The proxy helper prints its own {"ok": ...} envelope, so the
        // status fields sit at the top level, not under "data".
        $running = !empty($result['running']);
        $port = (int)(string)$model->console->port;
        $enabled = (string)$model->console->enabled === '1';
        $url = $this->proxyUrl($port);
        // The page and widget unwrap responses into "data"; keep the
        // envelope shape consistent with Client::envelope().
        $data = [
            'enabled' => $enabled,
            'running' => $running,
            'port' => $port,
            'url' => $url,
            'controller' => trim((string)$model->general->url),
            'tls_ready' => $this->tlsReady($model),
        ];
        if (!$enabled) {
            $data['message'] = 'The console proxy is disabled in the settings.';
        } elseif (!$running) {
            $data['message'] = 'The console proxy is not running.';
        }
        return ['status' => 'ok', 'data' => $data];
    }

    public function startAction()
    {
        if (!$this->request->isPost()) {
            return ['status' => 'failed', 'message' => 'POST required'];
        }
        $model = new UnifiFrontend();
        if ((string)$model->console->enabled !== '1') {
            return ['status' => 'failed', 'message' => 'enable the console proxy first'];
        }
        if (trim((string)$model->general->url) === '') {
            return ['status' => 'failed', 'message' => 'set the controller URL first'];
        }
        $problem = $this->prepareTls($model);
        if ($problem !== null) {
            return ['status' => 'failed', 'message' => $problem];
        }
        $result = (new Client())->call('proxy_start');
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
        $result = (new Client())->call('proxy_stop');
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
        (new Client())->call('proxy_stop');
        return $this->startAction();
    }

    /**
     * Regenerate the proxy configuration and export the certificate the
     * daemon should present.
     */
    public function reloadAction()
    {
        if (!$this->request->isPost()) {
            return ['status' => 'failed', 'message' => 'POST required'];
        }
        (new Backend())->configdRun('template reload OPNsense/UnifiFrontend');
        (new Client())->call('proxy_stop');
        return $this->startAction();
    }

    protected function errorOf(array $result)
    {
        if (!empty($result['error'])) {
            return $result['error'];
        }
        if (!empty($result['output'])) {
            return trim($result['output']);
        }
        return 'the console proxy did not start; check the plugin log';
    }

    /**
     * Absolute URL the iframe loads. The port differs from the WebGUI, but the
     * host does not, which keeps the controller cookies first-party.
     */
    protected function proxyUrl($port)
    {
        $host = (string)$this->request->getServer('HTTP_HOST');
        if ($host === '') {
            return '';
        }
        if (strpos($host, '[') === 0) {
            $host = substr($host, 0, strpos($host, ']') + 1);
        } elseif (strpos($host, ':') !== false) {
            $host = substr($host, 0, strpos($host, ':'));
        }
        return sprintf('https://%s:%d/', $host, $port);
    }

    protected function tlsReady($model)
    {
        if ((string)$model->console->use_webgui_cert === '1') {
            return is_file(self::TLS_CERT) && is_file(self::TLS_KEY);
        }
        return trim((string)$model->console->cert) !== '' && trim((string)$model->console->key) !== '';
    }

    /**
     * Write the daemon's PEM files. Returns an error message on failure.
     */
    protected function prepareTls($model)
    {
        if ((string)$model->console->use_webgui_cert !== '1') {
            $cert = trim((string)$model->console->cert);
            $key = trim((string)$model->console->key);
            if ($cert === '' || $key === '') {
                return 'select a certificate or set certificate and key paths';
            }
            if (!is_file($cert) || !is_readable($cert)) {
                return 'cannot read the certificate at ' . $cert;
            }
            if (!is_file($key) || !is_readable($key)) {
                return 'cannot read the key at ' . $key;
            }
            return null;
        }

        $certificate = $this->webguiCertificate();
        if ($certificate === null) {
            return 'no WebGUI certificate found; choose one under System, Settings, Administration';
        }
        if (!is_dir(self::TLS_DIR) && !@mkdir(self::TLS_DIR, 0700, true)) {
            return 'cannot create ' . self::TLS_DIR;
        }
        if (file_put_contents(self::TLS_CERT, $certificate[0]) === false
            || file_put_contents(self::TLS_KEY, $certificate[1]) === false) {
            return 'cannot write the exported certificate';
        }
        chmod(self::TLS_CERT, 0600);
        chmod(self::TLS_KEY, 0600);
        return null;
    }

    /**
     * @return array|null [certificate PEM, key PEM]
     */
    protected function webguiCertificate()
    {
        $config = Config::getInstance()->object();
        if (!isset($config->system->webgui)) {
            return null;
        }
        $refid = (string)$config->system->webgui->{'ssl-certref'};
        // Field verified against upstream OPNsense: the WebGUI page reads
        // $config['system']['webgui']['ssl-certref'] and matches it against
        // $config['cert'][*]['refid'] with base64 crt/prv payloads
        // (core/src/www/system_advanced_admin.php).
        if ($refid === '' || !isset($config->cert)) {
            return null;
        }
        foreach ($config->cert as $certificate) {
            if ((string)$certificate->refid !== $refid) {
                continue;
            }
            $crt = base64_decode((string)$certificate->crt, true);
            $prv = base64_decode((string)$certificate->prv, true);
            if ($crt === false || $prv === false) {
                return null;
            }
            return [$crt, $prv];
        }
        return null;
    }
}
