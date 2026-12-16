# AGENTS.md — OPNsense UniFi Frontend (`os-unifi-frontend`)

## What this is
An OPNsense plugin that manages an existing UniFi Network Application (the
controller keeps running where it is) and embeds its console UI. Package
name: `os-unifi-frontend`. Menu: Services → UniFi Frontend
(`/ui/unifi-frontend/`). Model mount: `//OPNsense/UnifiFrontend`.

## Architecture
- **Rust workspace (`daemon/`):** one Cargo workspace, four targets. The
  library crate `daemon/core` (`unifi-frontend-core`) holds the controller
  client and the `RESOURCES` registry — the single implementation of the
  UniFi API; nothing else talks to the controller directly.
  - **Core client (`daemon/core/`):** port of the old `unifi_api.py`.
    API key (`X-API-KEY`, integration API) for site and inventory reads;
    local account session (classic API) for writes and device/client
    commands. Blocking std-TCP + rustls HTTP/1.1 client, persistent session
    cache and a persistent login circuit breaker (`login-guard-*.json`) in
    the state dir, 0600 everywhere. The registry
    (`daemon/core/src/registry.rs`) is the single source of truth for every
    object type — the Volt page, the generic CRUD controller, the configd
    actions and the MCP server all derive from it. API-key mode only maps
    sites/devices/clients (`api_key_path`); everything else fails with an
    actionable "needs the classic API" error.
  - **Helper CLI (`daemon/api/` → `unifi-frontend-api`):** the configd-facing
    binary, a drop-in port of `unifi_api.py`. Same subcommands, same flags,
    same flat JSON envelope (`{"ok": true, "data"}` / `{"ok": false,
    "error", "status"}`), exit 0 for both outcomes (configd swallows stdout
    on a nonzero exit), exit 2 for a missing command. Staged at
    `src/opnsense/scripts/OPNsense/UnifiFrontend/unifi-frontend-api` during
    builds (gitignored).
  - **Console proxy (`daemon/src/`, crate `unifi-frontend-proxy`):**
    tokio + rustls. Terminates TLS on the firewall with the exported WebGUI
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
  - **MCP server (`daemon/mcp/` → `unifi-frontend-mcp`):** optional threaded
    daemon exposing the same registry over Streamable HTTP (`/mcp`) and
    legacy SSE (`/sse`) with bearer-token auth, CIDR allowlist and a
    `read_only` mode. Goes through `unifi-frontend-core` — there is
    deliberately no second implementation of the controller API. Same
    `serve|start|stop|status` lifecycle as the proxy, double-fork daemonize
    with a bind-before-fork report pipe, SIGHUP log reopen for newsyslog.
    Staged at `src/opnsense/scripts/OPNsense/UnifiFrontend/unifi-frontend-mcp`
    during builds (gitignored).
  - **Local detection (`daemon/core/src/local.rs`):** `detect` and
    `diagnostics` probe the machine only. Service candidates are `unifi`,
    `unifi9` and `unifi8`; the install dir comes from the rc.d script's
    `unifi_chdir` (both the `x=` and rc.subr `: ${x=…}` forms), the UI port
    from `<install>/data/system.properties` `unifi.https.port`, and
    `boot_enabled` from `_enable` in `/etc/rc.conf` then
    `/etc/rc.conf.d/<service>` (the maxit GUI renders the latter). Bind
    errors are read from `<install>/logs/server.log`; port collision checks
    use a raw libc bind. Env root `UNIFI_FRONTEND_LOCAL_ROOT` for fixtures.
    `unifi-controller-service.sh` probes the same service candidates for
    configd, since script_output swallows stdout on nonzero exit.
- **PHP layer (`src/opnsense/mvc/app/…/UnifiFrontend/`):** model
  (`UnifiFrontend.xml`, mount `//OPNsense/UnifiFrontend`), ACL
  (`ui/unifi-frontend/*`, `api/unifi-frontend/*`), menu, `Client.php`
  configd bridge (service `unifi_frontend <action>`), API controllers
  (Resources = generic CRUD, Settings, Console lifecycle, MCP lifecycle),
  Volt page, and the dashboard widgets
  (`src/opnsense/www/js/widgets/UniFi{Frontend,Clients,Wifi}.js` + Metadata
  XML; endpoints must stay covered by the ACL — packaging tests enforce this).
- **Area pages share one object browser:** the grid, row actions, editor and
  port-override modal live once in
  `views/OPNsense/UnifiFrontend/partials/collection.volt`, parameterised by
  `resources` (comma-separated registry names; empty = every type) and
  `autoload`. The main page mounts it in the Objects tab (loads on tab show
  through `$('#unifi-collection').data('load')()`); `Clients`, `Wifi`,
  `Networks`, `Devices` and `Events` controllers mount it for one resource
  and are menu children of `Services → UniFi Frontend`. Never copy the grid
  into another view — `test_view.py` enforces the single mount. Widgets are
  read-only by design; writes stay on the pages.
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
- **Boot persistence follows the ddclient pattern:** enabling a daemon in
  settings renders `/etc/rc.conf.d/unifi_frontend_{proxy,mcp}` with
  `*_enable="YES"/"NO"`; the rcvar in each rc.d script must keep matching
  the rendered variable name (`test_packaging.py` enforces it). CARP
  settings sync rides on `unifi_frontend_xmlrpc_sync()` in
  `unifi_frontend.inc` — section `OPNsense.UnifiFrontend`, services named
  as in `unifi_frontend_services()`.
- **The dashboard widgets use the BaseWidget helpers** (`ajaxCall`,
  `dataChanged`, `translations` from the Metadata XML); strings a user
  sees belong in the Metadata `<translations>` block, not hardcoded in JS.
- **Uninstall leaves nothing rendered behind:** core does not re-render
  templates on deinstall (`rc.configure_plugins` only flushes caches) and no
  official plugin removes its model node from `config.xml` — that inert node
  is expected and restores settings on reinstall. Anything a template writes
  outside the plist must be deleted by the manifest's `post-deinstall`
  (`test_packaging.py` enforces the newsyslog and `rc.conf.d` entries).

## Commands
```sh
./scripts/dev-check.sh          # everything: cargo build+test, php lint, all suites, syntax
sh scripts/build-freebsd.sh     # cross-compile all three daemons for FreeBSD amd64
sh scripts/build-pkg.sh         # native .pkg (stages daemons + src, needs the dist binaries)
sh scripts/deploy.sh root@<opnsense-ip>   # rsync-style tar deploy + reload
sh scripts/live-check.sh        # ON the box: sh /usr/local/share/os-unifi-frontend/live-check.sh
python3 tests/test_unifi_api.py            # suites also run standalone (need staged binaries)
(cd daemon && cargo test)                  # Rust unit tests
```

## Non-obvious invariants
- **Add a UniFi object type in exactly one place:** a `RESOURCES` entry in
  `daemon/core/src/registry.rs` (`path`, columns, fields, optional
  `api_key_path` for integration mode, optional `timespan_hours` for report
  endpoints). No new PHP route or ACL pattern is needed.
- **configd fills `%s` positionally:** PHP passes *only* the placeholder
  arguments — literal text such as `--payload-file` lives in the actions
  file, never in the PHP argument array. Extra parameters make configd
  reject the whole command with "Parameter mismatch".
- **The helper's JSON envelope is flat:** `{"ok": bool, "data" | "error",
  "status"}`. PHP controllers read `running`/`ok` at the top level, not
  under `data`.
- **`general.enabled` gates the helper, not the UI:** the template renders it
  into config.json and `unifi-frontend-api` refuses controller contact when
  it is off (MCP inherits the gate). Pages stay reachable by design.
- **Secrets live 0600:** `config.json` holds the API key or controller
  password; the helper re-chmods it on every run. Session cache and login
  guard files are 0600 in `/var/db/unifi-frontend`.
- **The helper CLI always exits 0 on handled errors:** configd script_output
  actions swallow stdout on a nonzero exit, so every failure ships as an
  `ok:false` envelope on stdout; only usage errors exit 2.
- **The Python test suites are black-box specs:** `tests/test_unifi_api.py`
  and `tests/test_unifi_mcp.py` drive the staged binaries exactly the way
  configd and MCP clients do, against `tests/fake_controller.py`. dev-check
  builds and stages the binaries before running them.
- **Never let the proxy run without intent:** it has no application
  authentication. `console.enabled` must gate it (rc.d, configd, and both
  `start`/`serve` refuse when disabled); firewall the port.
- **Paths follow the rename:** `/usr/local/etc/unifi-frontend/`,
  `/var/db/unifi-frontend`, pidfiles `/var/run/unifi_frontend_*.pid`,
  logs `/var/log/unifi_frontend_*.log`.
- **Live status (December 2026):** the plugin has been deployed to an
  OPNsense 26.7 (FreeBSD 15.1) firewall next to a self-hosted UniFi Network
  9.5.21 controller. Verified live: the deploy path, the configd action wire
  form, `detect`/`diagnostics`, TLS against the controller's own certificate,
  and the login flow (self-hosted `/api` root, auth-filter 401 fallback, SPA
  200 rejection). Not yet verified with a working API account: full CRUD,
  device/client commands and the MCP tools. The offline suites remain the
  gate; keep them green.
