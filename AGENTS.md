# AGENTS.md — OPNsense UniFi Frontend (`os-unifi-frontend`)

## What this is
An OPNsense plugin that manages an existing UniFi Network Application (the
controller keeps running where it is) and embeds its console UI. Package
name: `os-unifi-frontend`. Menu: Services → UniFi Frontend
(`/ui/unifi-frontend/`). Model mount: `//OPNsense/UnifiFrontend`.

## Architecture
- **API helper (`src/opnsense/scripts/OPNsense/UnifiFrontend/unifi_api.py`):**
  stdlib-only Python CLI. API key (`X-API-KEY`, integration API) for site and
  inventory reads; local account session (classic API) for writes and
  device/client commands. One JSON document per invocation. The `RESOURCES`
  registry is the single source of truth for every object type — the Volt
  page, the generic CRUD controller, the configd actions and the MCP server
  all derive from it. API-key mode only maps sites/devices/clients
  (`api_key_path`); everything else fails with an actionable "needs the
  classic API" error.
- **Console proxy (`daemon/`):** Rust crate `unifi-frontend-proxy`
  (tokio + rustls). Terminates TLS on the firewall with the exported WebGUI
  certificate, forwards HTTP/1.1 to the controller, strips
  `X-Frame-Options`/CSP `frame-ancestors`/`permissions-policy`/COEP/CORP and
  `Strict-Transport-Security` (the controller must not pin HTTPS onto the
  firewall hostname), rebinds `Set-Cookie` (drops `Domain`,
  `SameSite=None`→`Lax`), rewrites `Origin`/`Referer`, tunnels 101 upgrades
  raw (reaped after 30 idle minutes), preserves `Content-Length`
  on forwarded bodies, reopens its log on SIGHUP (newsyslog), and answers
  `/__unifi_frontend_proxy/health`
  locally. Lifecycle: `serve|start|stop|status --config … --pidfile …
  --logfile …`; `start` prints the daemon pid for configd. Both `start` and
  `serve` refuse to run when `console.enabled` is off. Staged at
  `src/opnsense/scripts/OPNsense/UnifiFrontend/unifi-frontend-proxy` during
  builds (gitignored).
- **MCP server (`src/opnsense/scripts/OPNsense/UnifiFrontend/unifi_frontend_mcp.py`):**
  optional daemon exposing the same registry over Streamable HTTP (`/mcp`)
  and legacy SSE (`/sse`) with bearer-token auth and a `read_only` mode.
  Reuses `unifi_api` in-process — there is deliberately no second
  implementation of the controller API.
- **PHP layer (`src/opnsense/mvc/app/…/UnifiFrontend/`):** model
  (`UnifiFrontend.xml`, mount `//OPNsense/UnifiFrontend`), ACL
  (`ui/unifi-frontend/*`, `api/unifi-frontend/*`), menu, `Client.php`
  configd bridge (service `unifi_frontend <action>`), API controllers
  (Resources = generic CRUD, Settings, Console lifecycle, MCP lifecycle),
  Volt page, and the dashboard widget
  (`src/opnsense/www/js/widgets/UniFiFrontend.js` + Metadata XML; endpoints
  must stay covered by the ACL — packaging tests enforce this).
- **configd (`src/opnsense/service/conf/actions.d/actions_unifi_frontend.conf`):**
  actions addressed as `unifi_frontend <action>` (space-separated:
  configd shlex-splits the socket message and matches topic + section
  tokens; a dotted token matches nothing); placeholders `%s` are
  spliced into a shell line, so PHP validates every argument
  (`Client::isResourceName` / `isIdentifier`) before calling.
- **Service registration (`src/usr/local/etc/inc/plugins.inc.d/unifi_frontend.inc`):**
  `unifi_frontend_services()` lists both daemons (configd hooks + pidfiles)
  so they appear on the Services page and the core dashboard Services
  widget; `pluginctl -S` is the only reader.
- **Log rotation (`src/opnsense/service/templates/OPNsense/UnifiFrontend/newsyslog.conf`):**
  rendered to `/etc/newsyslog.conf.d/unifi-frontend`; entries signal the
  daemon pidfiles, so both daemons must keep their SIGHUP log-reopen
  handlers.

## Commands
```sh
./scripts/dev-check.sh          # everything: php lint, cargo build, all suites, syntax
sh scripts/build-freebsd.sh     # cross-compile the proxy daemon for FreeBSD amd64
sh scripts/build-pkg.sh         # native .pkg (stages daemon + src, needs the dist binary)
sh scripts/deploy.sh root@<opnsense-ip>   # rsync-style tar deploy + reload
sh scripts/live-check.sh        # ON the box: sh /usr/local/share/os-unifi-frontend/live-check.sh
python3 tests/test_unifi_api.py            # suites also run standalone
(cd daemon && cargo test)                  # Rust unit tests
```

## Non-obvious invariants
- **Add a UniFi object type in exactly one place:** a `RESOURCES` entry in
  `unifi_api.py` (`path`, columns, fields, optional `api_key_path` for
  integration mode, optional `timespan_hours` for report endpoints). No new
  PHP route or ACL pattern is needed.
- **configd fills `%s` positionally:** PHP passes *only* the placeholder
  arguments — literal text such as `--payload-file` lives in the actions
  file, never in the PHP argument array. Extra parameters make configd
  reject the whole command with "Parameter mismatch".
- **The helper's JSON envelope is flat:** `{"ok": bool, "data" | "error",
  "status"}`. PHP controllers read `running`/`ok` at the top level, not
  under `data`.
- **`general.enabled` gates the helper, not the UI:** the template renders it
  into config.json and `unifi_api.py` refuses controller contact when it is
  off (MCP inherits the gate). Pages stay reachable by design.
- **Secrets live 0600:** `config.json` holds the API key or controller
  password; the helper re-chmods it on every run. Session cache is 0600 in
  `/var/db/unifi-frontend`.
- **Never let the proxy run without intent:** it has no application
  authentication. `console.enabled` must gate it (rc.d, configd, and both
  `start`/`serve` refuse when disabled); firewall the port.
- **Paths follow the rename:** `/usr/local/etc/unifi-frontend/`,
  `/var/db/unifi-frontend`, pidfiles `/var/run/unifi_frontend_*.pid`,
  logs `/var/log/unifi_frontend_*.log`.
- **Nothing here has been exercised on a live OPNsense box yet** — all
  suites are offline (fake controller + fake TLS upstream). The WebGUI
  certificate export is verified against upstream
  (`src/www/system_advanced_admin.php` reads the same
  `system.webgui.ssl-certref` field); the configd action wire form is
  the remaining guess and `scripts/live-check.sh` verifies them, the
  reads and the TLS handshake in one command on the box.
