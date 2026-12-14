# Changelog

## 1.0.4 - 2026-12-15

OPNsense-integration round: hook into the service framework the way core
and the plugin collection expect.

- **Boot persistence:** the daemons used to be UI-start only — a reboot
  silently dropped a "running" console proxy or MCP server. Enabling one in
  settings now renders `/etc/rc.conf.d/unifi_frontend_proxy` /
  `unifi_frontend_mcp` (`*_enable="YES"`) exactly like ddclient, so the
  rc.d scripts start them at boot. `uninstall.sh` removes both files.
- **HA settings sync:** `unifi_frontend_xmlrpc_sync()` publishes the
  `OPNsense.UnifiFrontend` section to the CARP peer and restarts both
  services there, the same shape as ddclient's hook.
- **Proxy `allow_plain` honored:** the model and the settings form expose
  the knob, but the template hardcoded `"allow_plain": false`; it now
  follows the model.
- **Dashboard widget:** rewritten onto the BaseWidget helpers every other
  widget uses (`ajaxCall` with retry/timeout, `dataChanged` redraw
  suppression, `translations` from the widget Metadata — now localized
  keys instead of hardcoded English).
- **Packaging test grammar:** URL wiring test accepts camelCase actions
  (`portOverride`), matching Phalcon routing; packaging + template suites
  cover the new rc.conf.d renders, the boot-state wiring and the sync hook.

## 1.0.3 - 2026-12-15

Roadmap round: everything queued in the gap analysis shipped, gated by the
verified-endpoint discipline.

- **Registry 27 -> 39 resources:** traffic rules and traffic routes
  (v2 API), WLAN groups, static routes, dynamic DNS, hotspot
  packages/operators/accounts, guest vouchers (read), guest authorizations,
  client history (`stat/alluser` via POST-list), DPI stats, and curated
  settings writes (SNMP, NTP, remote syslog, device management) with
  read-modify-write so a partial save cannot wipe unmodeled fields.
- **v2 API support in the helper:** paths starting `v2/` resolve against
  the mirrored v2 root; API-key mode answers honestly that they are
  classic-only.
- **Generic manager commands** (`cmd/<manager>` with whitelisted managers:
  stamgr, devmgr, evtmgr, hotspot, sitemgr, backup) power alert
  archive/archive-all, voucher create/revoke/extend, site
  add/rename/delete and PoE per-port power-cycle from the UI.
- **Port override editor:** fetch the device, edit the whole
  `port_overrides` array as JSON, save through read-modify-write with
  port_idx validation (whole-array replacement is the controller's own
  semantics; a per-port form remains future work).
- **Volt:** per-row Actions dropdown covering every helper command,
  resource-aware toolbar (Add site / Archive all / Create voucher),
  sortable + capped tables, save-applies daemon restarts.
- Commands: `unauthorize-guest`, `force-provision`.
- Rust allowlist normalises IPv4-mapped IPv6 peers; end-to-end CIDR
  rejection test.

## 1.0.2 - 2026-12-14

platform-conventions round:

- **Guest authorization minutes in the GUI:** the clients tab has an
  *Authorize guest* button that prompts for the number of minutes (default
  480, range 1–525600). The `[client]` configd action gained a third
  placeholder and the controller validates and passes the value; the MCP
  tool already took `minutes`.
- **HSTS no longer passes through:** the proxy strips
  `Strict-Transport-Security` from controller responses, so the controller
  cannot pin HTTPS onto the firewall hostname for every port and service.
- **WebSocket tunnels have an idle timeout:** a tunnel that sees no traffic
  for 30 minutes is torn down (both directions carry their own timeout);
  half-open tunnels no longer hold sockets until the daemon restarts.
- **API-key error names what works:** asking for a classic-only resource
  with only an API key configured now lists the resources the integration
  API actually covers (sites, devices, clients) instead of a vague hint.
- **WebGUI certificate export verified against upstream:** the plugin reads
  `system.webgui.ssl-certref` and matches it against `<cert>` entries —
  confirmed identical to OPNsense's own `src/www/system_advanced_admin.php`.
- **`scripts/live-check.sh`:** run it as root on a live OPNsense box to
  verify every read-only configd action, the rendered config.json, the cert
  export and the proxy TLS handshake in one command (the offline suites
  cannot cover those). Both the .pkg and the one-line installer ship it to
  `/usr/local/share/os-unifi-frontend/live-check.sh`.
- **Package ABI no longer guessed:** `build-pkg.sh` picks the FreeBSD base
  automatically when run on FreeBSD and defaults to `FreeBSD:15:amd64`
  (matching what `build-freebsd.sh` links against) elsewhere; override with
  `ABI=` for a different base.
- **CI:** GitHub Actions runs the offline suites, the template renders
  (jinja2 venv), the Rust unit tests and the FreeBSD cross-compile on every
  push and PR; the cross-built proxy binary is uploaded as an artifact.

Integration and hardening round after a full platform-conventions review:

- **Menu:** `Menu.xml` moved to the attribute form the menu parser actually
  reads (`MenuItem::addXmlNode` copies XML attributes only). The child-element
  style produced a node without a URL, so Services -> UniFi Frontend never
  navigated.
- **Services page / dashboard Services widget:** the plugin now ships
  `plugins.inc.d/unifi_frontend.inc`, registering both daemons with configd
  start/stop/restart hooks and pidfiles, so they show up under Services with
  real state and can be controlled from there and from the core Services
  widget.
- **Enable toggle wired:** `general.enabled` now renders into config.json and
  `unifi_api.py` refuses every controller request when it is off (the MCP
  server inherits the gate). Previously the toggle did nothing.
- **Log rotation:** a newsyslog template installs
  `/etc/newsyslog.conf.d/unifi-frontend` for both daemon logs; the Rust proxy
  reopens its log on SIGHUP (new `reopen_logfile`, unit-tested) and the MCP
  server gained a SIGHUP log-reopen handler.
- Proxy daemon: `serve` now honours `enabled: false` like `start`; response
  stripping also drops `Cross-Origin-Embedder-Policy`,
  `Cross-Origin-Embedder-Policy-Report-Only` and `Cross-Origin-Resource-Policy`
  (COEP/CORP blank the framed console just like X-Frame-Options); the upstream
  TLS handshake is bounded (10 s) instead of hanging the client connection;
  the report-pipe write end is closed after a successful start.
- API helper: rejects bare `NaN`/`Infinity` from the controller (PHP-safe
  JSON), tolerates controllers answering a bare JSON array, and the `enabled`
  gate described above.
- MCP server: flag-before-subcommand parsing fixed (`--config X serve` used to
  silently fall back to defaults), `start` refuses an empty bearer token,
  legacy SSE keep-alives refresh the session TTL so idle streams survive.
- Packaging: `install.sh` now actually copies `src/usr/local` (rc.d scripts
  and the service registration were never installed by the 1-line installer);
  `uninstall.sh` removes the service registration and newsyslog file; the
  plugin config template tests cover the enabled toggle; packaging tests
  cover the newsyslog rule and the service registration.

## 1.0.1 - 2026-12-14

Bug-fix round after a full review pass:

- **Fatal:** the model class/file/XML triple now matches (`UnifiFrontend.php`
  declares `class UnifiFrontend`; controllers instantiate the same name).
  Before, every settings/console/MCP endpoint fatalled with class-not-found.
- **Fatal:** `--payload-file` was passed as a configd *argument* -- configd
  fills `%s` positionally and rejects extra parameters, so every object
  create/update and raw write returned "Parameter mismatch". PHP now passes
  only the placeholder arguments.
- MCP server: `start` no longer lets the parent and the daemon race for the
  port (double-fork now reports the pid via a pipe and the parent exits),
  `start` prints the `{"ok": ...}` envelope configd needs, `stop` escalates
  to SIGKILL and never claims success for a live process, non-dict `params`
  answer `-32602`, internal errors answer `-32603` instead of dropping the
  connection, `mcp.json` is tightened to 0600 on every run, oversized or
  chunked bodies close the connection instead of desyncing keep-alive,
  session ids stay out of the log, IPv4-mapped IPv6 peers match IPv4 CIDRs,
  sessions are capped (64, LRU) and SSE queues are bounded, and SSE
  keep-alives refresh session TTL. Tools gained a `minutes` argument for
  `authorize-guest`, `annotations` (readOnly/destructive hints) and an
  `api_key_ready` flag per registry entry.
- Token rotation now actually restarts a running MCP server (flat envelope
  read, like the console fixes).
- rc.d `unifi_frontend_mcp` points at the renamed script and log path.
- API helper: controller disconnects mid-exchange surface as clean errors;
  `raw` blocks auth endpoints with trailing slashes and checks
  percent-decoded traversal segments; upstream connect timeout (10 s) and
  Content-Length fix carried in the Rust proxy.
- UI: list/object editor fields round-trip as real JSON (with inline parse
  errors), boolean fields render as checkboxes on create, destructive
  device/client buttons confirm, save button cannot double-submit, the
  status table builds real rows, a stale filter no longer silently narrows
  the next resource, form loads have a failure path, and the Delete button
  hides in create mode.
- Registry additions: recent sessions (24 h window) and the system settings
  inventory, alongside firewall groups, port forwards, known clients,
  administrators, neighbouring APs and daily site stats from 1.0.0.

## 1.0.0 - 2026-12-14

Initial release of `os-unifi-frontend`.

- One resource registry (`unifi_api.py`) drives the whole UI: devices,
  clients, WLANs, networks, switch port profiles, firewall rules, firewall
  groups, port forwards, user groups, RADIUS profiles, known clients,
  administrators, neighbouring APs, events, alerts, daily site stats and
  site settings. Adding an object type is one registry entry.
- Two authentication modes: API key (`X-API-KEY`, integration API) for
  inventory reads, local account session (classic API) for full management;
  classic-only objects fail with an actionable error instead of a broken
  request.
- Device actions: restart, locate, upgrade, adopt, force-adopt, speedtest,
  speak, forget. Client actions: block, unblock, kick, forget, authorize
  guest (with minutes).
- Console proxy rewritten as a Rust daemon (`unifi-frontend-proxy`):
  strips frame headers and CSP `frame-ancestors`, rebinds controller
  cookies, rewrites `Origin`/`Referer`, tunnels WebSocket upgrades, and now
  preserves `Content-Length` on forwarded POSTs (the Python prototype
  dropped it, breaking logins and uploads).
- Optional MCP server daemon (Streamable HTTP and legacy SSE transports,
  bearer-token auth, read-only mode) exposing the same registry to agents.
- Dashboard widget: controller reachability, authentication mode, device and
  client counts, console proxy and MCP server state.
- Tooling: offline test suites (API client, proxy integration, MCP server,
  configd templates, packaging/wiring, view JS), FreeBSD cross-build and
  pkg build scripts, deploy/install/uninstall scripts.
- Renamed from the `os-unifi` prototype to `os-unifi-frontend`; package
  name, menu path (`/ui/unifi-frontend/`), ACL patterns, configd service
  (`unifi_frontend.*`), namespaces and on-disk paths all follow.
