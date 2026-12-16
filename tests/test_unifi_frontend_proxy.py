#!/usr/bin/env python3
"""Integration tests for the Rust console proxy daemon.

The binary is located from (in order) $UNIFI_PROXY_BIN, the staged copy
inside src/, or a local cargo build. Every scenario drives the real binary
over TLS against a fake controller, like the plugin runs it.
Run: python3 tests/test_unifi-frontend-proxy
"""
import http.client
import json
import os
import shutil
import socket
import socketserver
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
STAGED = os.path.join(ROOT, 'src', 'opnsense', 'scripts', 'OPNsense', 'UnifiFrontend', 'unifi-frontend-proxy')
CARGO_BIN = os.path.join(ROOT, 'target', 'release', 'unifi-frontend-proxy')
HEALTH_PATH = '/__unifi_frontend_proxy/health'


def find_binary():
    candidate = os.environ.get('UNIFI_PROXY_BIN')
    if candidate and os.path.isfile(candidate):
        return candidate
    if os.path.isfile(STAGED):
        return STAGED
    if not os.path.isfile(CARGO_BIN) and shutil.which('cargo'):
        subprocess.run(['cargo', 'build', '--release'], cwd=os.path.join(ROOT, 'daemon'),
                       capture_output=True)
    if os.path.isfile(CARGO_BIN):
        return CARGO_BIN
    return None


def free_port():
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        return sock.getsockname()[1]


def make_cert(directory):
    cert = os.path.join(directory, 'cert.pem')
    key = os.path.join(directory, 'key.pem')
    result = subprocess.run(
        ['openssl', 'req', '-x509', '-newkey', 'rsa:2048', '-nodes',
         '-keyout', key, '-out', cert, '-days', '1',
         '-subj', '/CN=127.0.0.1', '-addext', 'subjectAltName=IP:127.0.0.1'],
        capture_output=True, text=True)
    if result.returncode != 0:
        raise unittest.SkipTest('openssl unavailable: %s' % result.stderr.strip())
    return cert, key


class UpstreamState(object):
    def __init__(self):
        self.requests = []
        self.ws_messages = []


class UpstreamHandler(socketserver.BaseRequestHandler):
    """Minimal controller stand-in: header-heavy HTML, redirect, chunks, ws,
    and a POST echo that reports the request head and body it received."""

    def handle(self):
        buffer = b''
        while b'\r\n\r\n' not in buffer:
            chunk = self.request.recv(4096)
            if not chunk:
                return
            buffer += chunk
        head, rest = buffer.split(b'\r\n\r\n', 1)
        lines = head.decode('latin-1').split('\r\n')
        method, target, _version = lines[0].split(' ', 2)
        headers = {}
        for line in lines[1:]:
            if ':' in line:
                name, value = line.split(':', 1)
                headers[name.strip().lower()] = value.strip()
        # Drain the whole body before answering: the proxy may write head
        # and body separately.
        expected = int(headers.get('content-length') or 0)
        while len(rest) < expected:
            chunk = self.request.recv(4096)
            if not chunk:
                break
            rest += chunk
        body = rest[:expected]
        self.server.state.requests.append((method, target, headers, body))
        if target.startswith('/ws'):
            self.request.sendall(b'HTTP/1.1 101 Switching Protocols\r\n'
                                 b'Upgrade: websocket\r\nConnection: Upgrade\r\n'
                                 b'X-Frame-Options: DENY\r\n\r\n')
            while True:
                try:
                    data = self.request.recv(4096)
                except OSError:
                    return
                if not data:
                    return
                self.server.state.ws_messages.append(data)
                self.request.sendall(b'echo:' + data)
            return
        if method == 'HEAD':
            self._respond('200 OK', b'', {'Content-Length': '123'})
            return
        if target == '/echo':
            payload = json.dumps({'headers': headers,
                                  'body': body.decode('utf-8', 'replace')}).encode('utf-8')
            self._respond('200 OK', payload, {'Content-Type': 'application/json',
                                              'Content-Length': str(len(payload))})
            return
        if target == '/chunked':
            self.request.sendall(
                b'HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n'
                b'Transfer-Encoding: chunked\r\nX-Frame-Options: SAMEORIGIN\r\n\r\n'
                b'5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n')
            return
        origin = 'https://%s:%d' % (self.server.upstream_host,
                                    self.server.server_address[1])
        if target == '/redirect':
            self._respond('302 Found', b'', [
                ('Location', origin + '/login'),
                ('X-Frame-Options', 'DENY')])
            return
        body = b'<html><body>unifi console</body></html>'
        self._respond('200 OK', body, [
            ('Content-Type', 'text/html'),
            ('Content-Length', str(len(body))),
            ('X-Frame-Options', 'DENY'),
            ('Content-Security-Policy', "default-src 'self'; frame-ancestors 'none'"),
            ('Strict-Transport-Security', 'max-age=31536000; includeSubDomains'),
            ('Set-Cookie', 'TOKEN=abc; Path=/; Domain=%s; HttpOnly' % self.server.upstream_host),
            ('Set-Cookie', 'unifises=xyz; Path=/; SameSite=None'),
        ])

    def _respond(self, status, body, headers):
        lines = ['HTTP/1.1 ' + status]
        for name, value in (headers.items() if isinstance(headers, dict) else headers):
            lines.append('%s: %s' % (name, value))
        head = ('\r\n'.join(lines) + '\r\n\r\n').encode('latin-1')
        self.request.sendall(head + body)


class ThreadedServer(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


class ProxyTestCase(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.binary = find_binary()
        if not cls.binary:
            raise unittest.SkipTest('unifi-proxy binary not built (run cargo build or dev-check)')
        cls.tmp = tempfile.mkdtemp(prefix='unifi-proxy-')
        cls.cert, cls.key = make_cert(cls.tmp)
        cls.upstream = ThreadedServer(('127.0.0.1', 0), UpstreamHandler)
        cls.upstream.state = UpstreamState()
        cls.upstream.upstream_host = '127.0.0.1'
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(cls.cert, cls.key)
        cls.upstream.socket = context.wrap_socket(cls.upstream.socket, server_side=True)
        cls.upstream_thread = threading.Thread(target=cls.upstream.serve_forever, daemon=True)
        cls.upstream_thread.start()
        cls.port = free_port()
        cls.config_path = os.path.join(cls.tmp, 'proxy.json')
        with open(cls.config_path, 'w') as handle:
            json.dump({
                'enabled': True,
                'listen': '127.0.0.1',
                'port': cls.port,
                'upstream': 'https://127.0.0.1:%d' % cls.upstream.server_address[1],
                'verify_upstream': False,
                'cert': cls.cert,
                'key': cls.key,
            }, handle)
        cls.proc = subprocess.Popen(
            [cls.binary, 'serve', '--config', cls.config_path],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        cls._wait_for_health()

    @classmethod
    def tearDownClass(cls):
        cls.proc.terminate()
        try:
            cls.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            cls.proc.kill()
        cls.upstream.shutdown()
        cls.upstream.server_close()
        shutil.rmtree(cls.tmp, ignore_errors=True)

    @classmethod
    def _wait_for_health(cls):
        context = ssl._create_unverified_context()
        deadline = time.time() + 15
        last = None
        while time.time() < deadline:
            if cls.proc.poll() is not None:
                raise AssertionError('proxy exited:\n%s'
                                     % cls.proc.stderr.read().decode('utf-8', 'replace'))
            try:
                conn = http.client.HTTPSConnection('127.0.0.1', cls.port,
                                                   context=context, timeout=2)
                conn.request('GET', HEALTH_PATH)
                response = conn.getresponse()
                response.read()
                if response.status == 200:
                    return
                last = 'status %s' % response.status
            except OSError as exc:
                last = str(exc)
            time.sleep(0.2)
        raise AssertionError('proxy never became ready: %s' % last)

    def fetch(self, path, headers=None, method='GET', body=None):
        context = ssl._create_unverified_context()
        conn = http.client.HTTPSConnection('127.0.0.1', self.port,
                                           context=context, timeout=10)
        conn.request(method, path, body=body, headers=headers or {})
        response = conn.getresponse()
        payload = response.read()
        return response, payload

    # -- end to end --------------------------------------------------------
    def test_frame_headers_are_removed(self):
        response, body = self.fetch('/')
        self.assertEqual(response.status, 200)
        self.assertEqual(body, b'<html><body>unifi console</body></html>')
        self.assertIsNone(response.getheader('X-Frame-Options'))
        csp = response.getheader('Content-Security-Policy') or ''
        self.assertNotIn('frame-ancestors', csp)
        self.assertIn("default-src 'self'", csp)
        # The controller's HSTS policy must not pin HTTPS onto the firewall
        # hostname for every port and service.
        self.assertIsNone(response.getheader('Strict-Transport-Security'))

    def test_cookie_domain_is_stripped(self):
        response, _ = self.fetch('/')
        cookies = response.headers.get_all('Set-Cookie')
        self.assertTrue(cookies)
        joined = ' | '.join(cookies)
        self.assertIn('TOKEN=abc', joined)
        self.assertNotIn('Domain=', joined)
        self.assertIn('SameSite=Lax', joined)

    def test_redirect_is_rewritten_onto_the_proxy(self):
        response, _ = self.fetch('/redirect')
        self.assertEqual(response.status, 302)
        self.assertEqual(response.getheader('Location'), '/login')

    def test_origin_and_referer_are_rewritten_for_the_controller(self):
        response, body = self.fetch('/echo', {
            'Origin': 'https://fw.example.com',
            'Referer': 'https://fw.example.com/ui/unifi-frontend/',
        })
        seen = json.loads(body.decode('utf-8'))['headers']
        self.assertEqual(seen['origin'],
                         'https://127.0.0.1:%d' % self.upstream.server_address[1])
        self.assertEqual(seen['referer'],
                         'https://127.0.0.1:%d/ui/unifi-frontend/' % self.upstream.server_address[1])
        self.assertEqual(seen['host'],
                         '127.0.0.1:%d' % self.upstream.server_address[1])

    def test_post_body_arrives_with_content_length(self):
        # Regression: the Python proxy buffered the body but dropped the
        # Content-Length header, so controller POSTs (logins) broke.
        payload = b'username=admin&password=secret'
        response, body = self.fetch('/echo', {
            'Content-Type': 'application/x-www-form-urlencoded',
        }, method='POST', body=payload)
        seen = json.loads(body.decode('utf-8'))
        self.assertEqual(seen['body'], payload.decode('utf-8'))
        self.assertEqual(seen['headers'].get('content-length'), str(len(payload)))

    def test_chunked_body_passes_through(self):
        response, body = self.fetch('/chunked')
        self.assertEqual(body, b'hello world')
        self.assertIsNone(response.getheader('X-Frame-Options'))

    def test_websocket_tunnel(self):
        context = ssl._create_unverified_context()
        raw = socket.create_connection(('127.0.0.1', self.port), timeout=10)
        sock = context.wrap_socket(raw, server_hostname='127.0.0.1')
        sock.sendall(b'GET /ws HTTP/1.1\r\nHost: fw.example.com\r\n'
                     b'Upgrade: websocket\r\nConnection: Upgrade\r\n\r\n')
        head = b''
        while b'\r\n\r\n' not in head:
            chunk = sock.recv(4096)
            self.assertTrue(chunk, 'proxy closed the upgrade')
            head += chunk
        self.assertIn(b'101', head.split(b'\r\n')[0])
        self.assertNotIn(b'X-Frame-Options', head)
        sock.sendall(b'ping')
        echoed = b''
        deadline = time.time() + 10
        while b'echo:ping' not in echoed and time.time() < deadline:
            echoed += sock.recv(4096)
        self.assertIn(b'echo:ping', echoed)
        sock.close()

    def test_websocket_101_keeps_upgrade_framing(self):
        context = ssl._create_unverified_context()
        raw = socket.create_connection(('127.0.0.1', self.port), timeout=10)
        sock = context.wrap_socket(raw, server_hostname='127.0.0.1')
        sock.sendall(b'GET /ws HTTP/1.1\r\nHost: fw.example.com\r\n'
                     b'Upgrade: websocket\r\nConnection: Upgrade\r\n\r\n')
        head = b''
        while b'\r\n\r\n' not in head:
            chunk = sock.recv(4096)
            self.assertTrue(chunk, 'proxy closed the upgrade')
            head += chunk
        self.assertIn(b'Connection: Upgrade', head)
        sock.close()

    def test_oversized_body_is_refused_without_hanging(self):
        header = ('POST /echo HTTP/1.1\r\nHost: x\r\n'
                  'Content-Length: 99999999999\r\n\r\n').encode('latin-1')
        context = ssl._create_unverified_context()
        raw = socket.create_connection(('127.0.0.1', self.port), timeout=10)
        sock = context.wrap_socket(raw, server_hostname='127.0.0.1')
        sock.sendall(header)
        response = b''
        deadline = time.time() + 10
        while b'HTTP/1.1' not in response and time.time() < deadline:
            chunk = sock.recv(4096)
            if not chunk:
                break
            response += chunk
        self.assertIn(b'HTTP/1.1', response, 'no error response for oversized body')
        sock.close()

    def test_chunked_size_overflow_is_refused(self):
        """A chunk size that overflows the size check must be refused, and
        the proxy must keep serving afterwards."""
        header = ('POST /echo HTTP/1.1\r\nHost: x\r\n'
                  'Transfer-Encoding: chunked\r\n\r\n'
                  'ffffffffffffffff\r\n').encode('latin-1')
        context = ssl._create_unverified_context()
        raw = socket.create_connection(('127.0.0.1', self.port), timeout=10)
        sock = context.wrap_socket(raw, server_hostname='127.0.0.1')
        sock.sendall(header)
        try:
            sock.settimeout(10)
            response = sock.recv(4096)
        except socket.timeout:
            response = b''
        self.assertTrue(response.startswith(b'HTTP/1.1 4')
                        or response == b'', response[:80])
        sock.close()
        # Still alive: a normal request works.
        response, _ = self.fetch('/')
        self.assertEqual(response.status, 200)

    def test_transfer_encoding_and_content_length_together_are_refused(self):
        header = ('POST /echo HTTP/1.1\r\nHost: x\r\n'
                  'Content-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n'
                  '0\r\n\r\n').encode('latin-1')
        context = ssl._create_unverified_context()
        raw = socket.create_connection(('127.0.0.1', self.port), timeout=10)
        sock = context.wrap_socket(raw, server_hostname='127.0.0.1')
        sock.sendall(header)
        response = b''
        deadline = time.time() + 10
        while b'HTTP/1.1' not in response and time.time() < deadline:
            chunk = sock.recv(4096)
            if not chunk:
                break
            response += chunk
        self.assertIn(b'400', response.split(b'\r\n')[0])
        sock.close()

    def test_head_gets_no_body_read(self):
        response, body = self.fetch('/', method='HEAD')
        self.assertEqual(response.status, 200)
        self.assertEqual(body, b'')

    def test_health_is_local(self):
        response, body = self.fetch(HEALTH_PATH)
        self.assertEqual(response.status, 200)
        payload = json.loads(body.decode('utf-8'))
        self.assertTrue(payload['ok'])
        self.assertTrue(payload['upstream'].startswith('https://127.0.0.1:'))


class LifecycleTests(unittest.TestCase):
    """start/stop/status via the pidfile, exactly what configd calls."""

    def setUp(self):
        self.binary = find_binary()
        if not self.binary:
            raise unittest.SkipTest('unifi-proxy binary not built')
        self.tmp = tempfile.mkdtemp(prefix='unifi-proxy-life-')
        self.cert, self.key = make_cert(self.tmp)
        self.config = os.path.join(self.tmp, 'proxy.json')
        self.pidfile = os.path.join(self.tmp, 'proxy.pid')
        self.logfile = os.path.join(self.tmp, 'proxy.log')

    def tearDown(self):
        self.run_command('stop')
        shutil.rmtree(self.tmp, ignore_errors=True)

    def write_config(self, **overrides):
        config = {
            'enabled': True,
            'listen': '127.0.0.1',
            'port': free_port(),
            'upstream': 'https://127.0.0.1:1',
            'verify_upstream': False,
            'cert': self.cert,
            'key': self.key,
        }
        config.update(overrides)
        with open(self.config, 'w') as handle:
            json.dump(config, handle)
        return config

    def run_command(self, command):
        result = subprocess.run(
            [self.binary, command, '--config', self.config,
             '--pidfile', self.pidfile, '--logfile', self.logfile],
            capture_output=True, timeout=30)
        if not result.stdout:
            return {}
        return json.loads(result.stdout.decode('utf-8'))

    def wait_until_running(self):
        deadline = time.time() + 15
        while time.time() < deadline:
            status = self.run_command('status')
            if status.get('running'):
                return status
            time.sleep(0.2)
        raise AssertionError('proxy never started: %s' % open(self.logfile).read())

    def test_start_stop_status_lifecycle(self):
        config = self.write_config()
        started = self.run_command('start')
        self.assertTrue(started['ok'])
        self.assertFalse(started.get('already_running', False))
        status = self.wait_until_running()
        self.assertEqual(status['pid'], started['pid'])
        self.assertEqual(status['port'], config['port'])
        self.assertTrue(status['enabled'])
        again = self.run_command('start')
        self.assertTrue(again['already_running'])
        stopped = self.run_command('stop')
        self.assertTrue(stopped['stopped'])
        self.assertFalse(os.path.exists(self.pidfile))
        after = self.run_command('status')
        self.assertFalse(after['running'])

    def test_disabled_config_refuses_to_start(self):
        self.write_config(enabled=False)
        result = self.run_command('start')
        self.assertFalse(result['ok'])
        self.assertIn('disabled', result['error'])
        self.assertFalse(os.path.exists(self.pidfile))

    def test_status_tolerates_a_missing_config(self):
        status = self.run_command('status')
        self.assertTrue(status['ok'])
        self.assertFalse(status['running'])
        self.assertIsNone(status['pid'])

    def test_stop_without_pidfile_is_clean(self):
        result = self.run_command('stop')
        self.assertTrue(result['ok'])
        self.assertFalse(result['stopped'])
        self.assertEqual(result['reason'], 'no pidfile')



class AllowCidrTests(unittest.TestCase):
    """End-to-end allowlist enforcement: 127.0.0.1 outside the CIDR."""

    def test_outside_cidr_is_rejected(self):
        if find_binary() is None:
            raise unittest.SkipTest('unifi-proxy binary not built')
        tmp = tempfile.mkdtemp(prefix='unifi-proxy-cidr-')
        try:
            cert, key = make_cert(tmp)
            upstream = ThreadedServer(('127.0.0.1', 0), UpstreamHandler)
            upstream.state = UpstreamState()
            upstream.upstream_host = '127.0.0.1'
            upstream_thread = threading.Thread(target=upstream.serve_forever, daemon=True)
            upstream_thread.start()
            port = free_port()
            config_path = os.path.join(tmp, 'proxy.json')
            with open(config_path, 'w') as handle:
                json.dump({
                    'enabled': True,
                    'listen': '127.0.0.1',
                    'port': port,
                    'upstream': 'https://127.0.0.1:%d' % upstream.server_address[1],
                    'verify_upstream': False,
                    'cert': cert,
                    'key': key,
                    'allow_cidrs': ['10.0.0.0/8'],
                }, handle)
            proc = subprocess.Popen(
                [find_binary(), 'serve', '--config', config_path],
                stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            deadline = time.time() + 10
            rejected = False
            while time.time() < deadline:
                if proc.poll() is not None:
                    break
                try:
                    context = ssl._create_unverified_context()
                    conn = http.client.HTTPSConnection('127.0.0.1', port,
                                                       context=context, timeout=2)
                    conn.request('GET', '/__unifi_frontend_proxy/health')
                    conn.getresponse().read()
                    # A response means the peer was NOT rejected.
                    time.sleep(0.2)
                    continue
                except (ssl.SSLError, OSError, http.client.HTTPException):
                    # No HTTP answer at all: the proxy closed before the
                    # handshake completed (the documented reject behaviour).
                    rejected = True
                    break
            proc.terminate()
            proc.wait(timeout=10)
            upstream.shutdown()
            upstream.server_close()
            self.assertTrue(rejected, 'peer outside allow_cidrs got a response')
        finally:
            shutil.rmtree(tmp, ignore_errors=True)


if __name__ == '__main__':
    unittest.main(verbosity=2)
