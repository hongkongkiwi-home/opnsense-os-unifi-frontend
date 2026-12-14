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
  `X-Frame-Options`/CSP `frame-ancestors`/`permissions-policy`, rebinds
  `Set-Cookie` (drops `Domain`, `SameSite=None`→`Lax`), rewrites
  `Origin`/`Referer`, tunnels 101 upgrades raw, preserves `Content-Length`
  on forwarded bodies, and answers `/__unifi_frontend_proxy/health`
  locally. Lifecycle: `serve|start|stop|status --config … --pidfile …
  --logfile …`; `start` prints the daemon pid for configd. Staged at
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
  configd bridge (service `unifi_frontend.<action>`), API controllers
  (Resources = generic CRUD, Settings, Console lifecycle, MCP lifecycle),
  Volt page, and the dashboard widget
  (`src/opnsense/www/js/widgets/UniFiFrontend.js` + Metadata XML; endpoints
  must stay covered by the ACL — packaging tests enforce this).
- **configd (`src/opnsense/service/conf/actions.d/actions_unifi_frontend.conf`):**
  actions called as `unifi_frontend.<action>`; placeholders `%s` are
  spliced into a shell line, so PHP validates every argument
  (`Client::isResourceName` / `isIdentifier`) before calling.

## Commands
```sh
./scripts/dev-check.sh          # everything: php lint, cargo build, all suites, syntax
sh scripts/build-freebsd.sh     # cross-compile the proxy daemon for FreeBSD amd64
sh scripts/build-pkg.sh         # native .pkg (stages daemon + src, needs the dist binary)
sh scripts/deploy.sh root@<opnsense-ip>   # rsync-style tar deploy + reload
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
- **Secrets live 0600:** `config.json` holds the API key or controller
  password; the helper re-chmods it on every run. Session cache is 0600 in
  `/var/db/unifi-frontend`.
- **Never let the proxy run without intent:** it has no application
  authentication. `console.enabled` must gate it (rc.d and configd both
  refuse when disabled); firewall the port.
- **Paths follow the rename:** `/usr/local/etc/unifi-frontend/`,
  `/var/db/unifi-frontend`, pidfiles `/var/run/unifi_frontend_*.pid`,
  logs `/var/log/unifi_frontend_*.log`.
- **Nothing here has been exercised on a live OPNsense box yet** — all
  suites are offline (fake controller + fake TLS upstream). The configd
  dotted action names and the WebGUI certificate export
  (`system.webgui.ssl-certref`) are the two highest-risk guesses.
