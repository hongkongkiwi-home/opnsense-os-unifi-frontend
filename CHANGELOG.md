# Changelog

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
