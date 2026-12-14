# Changelog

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
