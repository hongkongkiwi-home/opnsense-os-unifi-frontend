<div align="center">

# opnsense-os-unifi-frontend

**Use your existing UniFi Network Application from the OPNsense GUI.**

The controller keeps running where it is today — container, VM or UniFi OS
console. This plugin manages it over its API, embeds its console in an
OPNsense tab, exposes the same objects to agents over MCP, and puts a status
widget on the dashboard.

[![CI](https://github.com/hongkongkiwi-selfhosted/opnsense-os-unifi-frontend/actions/workflows/release.yml/badge.svg)](https://github.com/hongkongkiwi-selfhosted/opnsense-os-unifi-frontend/actions/workflows/release.yml)
[![License: BSD-2-Clause](https://img.shields.io/badge/license-BSD--2--Clause-blue?style=flat-square)](LICENSE)
[![OPNsense](https://img.shields.io/badge/OPNsense-24%2F25%2F26-e07a24?style=flat-square)](https://opnsense.org/)
[![Release](https://img.shields.io/github/v/release/hongkongkiwi-selfhosted/opnsense-os-unifi-frontend?label=release&style=flat-square)](https://github.com/hongkongkiwi-selfhosted/opnsense-os-unifi-frontend/releases/latest)
[![FreeBSD](https://img.shields.io/badge/FreeBSD-14%20amd64-AB2B28.svg?style=flat-square)](https://www.freebsd.org/)
[![opnsense-packages](https://img.shields.io/badge/opnsense-packages-1f6feb?style=flat-square)](https://github.com/hongkongkiwi-selfhosted/opnsense-packages)

</div>

> Unofficial project. Not affiliated with Ubiquiti. Part of the
> [hongkongkiwi-selfhosted](https://github.com/hongkongkiwi-selfhosted) OPNsense plugin
> collection ([opnsense-packages](https://github.com/hongkongkiwi-selfhosted/opnsense-packages)).

[Features](#features) · [Install](#installation) · [Configure](#configure) · [Embedded console](#embedded-console) · [MCP server](#mcp-server-for-agents) · [Dashboard widget](#dashboard-widget) · [Security](#security-notes) · [Testing](#testing)

## Features

Three replaceable pieces, all driven by one resource registry:

1. **Rust core + helper CLI (`unifi-frontend-core` / `unifi-frontend-api`)** —
   the Cargo workspace in `daemon/` holds a single rustls-backed controller
   client and the 39-resource `RESOURCES` table
   ([`daemon/core/src/registry.rs`](daemon/core/src/registry.rs)). It
   authenticates with an API key (`X-API-KEY`, integration API) for inventory
   reads and falls back to a local account session (classic API) for full
   management. Every CLI command prints one flat JSON document. The registry
   is the single source of truth: the UI, configd actions and the MCP server
   all derive from it.
2. **The OPNsense plugin (`src/`)** — MVC model, forms, ACL, menu, generic
   CRUD API controllers, configd actions, Volt pages and dashboard widgets.
3. **Rust daemons (`unifi-frontend-proxy` and `unifi-frontend-mcp`)** — a
   tokio + rustls TLS proxy daemon that re-serves the controller UI on a
   second port so the real console can be framed inside an OPNsense tab, plus
   an optional MCP server daemon built on the same `unifi-frontend-core`
   crate.

### Controller setups

The controller can run anywhere the firewall can reach:

- **On the firewall, `unifi9` package** (optionally with the
  `os-unifi9-maxit` GUI, enabled or not): both ship the same
  `/usr/local/etc/rc.d/unifi` service and `/usr/local/share/java/unifi/data`
  layout. Detection probes the `unifi`, `unifi9` and `unifi8` rc.d names,
  follows the script's `unifi_chdir`, and reports whether the service is set
  to start at boot (`unifi_enable`), so a controller that was started by hand
  is flagged before the next reboot.
- **A UniFi OS console** (UDM, Cloud Key), a Linux host, VM or container:
  point the controller URL at it and use an API key or a local account. The
  local-only features (Detect, diagnostics, "Restart controller service")
  report that no local controller was installed.

Everything except those local helpers goes through the controller API, so the
controller's own web UI is never required by the plugin.

### Registry coverage

| Area | Objects |
| --- | --- |
| Inventory (read) | devices, clients, sites, events, alerts, administrators, neighbouring APs, guest authorizations + vouchers, client history, DPI stats, daily site/AP/gateway stats, recent sessions, system settings, site health |
| Editing (CRUD) | WLANs (incl. schedules), networks, switch port profiles, firewall rules, firewall groups, port forwards, user groups, RADIUS profiles, known clients, WLAN groups, static routes, dynamic DNS, AP groups and traffic rules/routes (v2), hotspot packages/operators/accounts, SNMP/NTP/remote-syslog/management settings, site settings |
| Device actions | restart, LED on/off/default, locate on/off, upgrade, adopt, force-adopt, speedtest, speak, forget, force-provision, PoE power-cycle (per port), port overrides (whole-array editor) |
| Client actions | block, unblock, kick, forget, authorize guest (with minutes), unauthorize guest; voucher create/revoke/extend; site create/rename/delete; alert archive/archive-all |

Adding an object type is **one registry entry** in
[`daemon/core/src/registry.rs`](daemon/core/src/registry.rs) — no new PHP
route, menu pattern or MCP tool is needed.

### Authentication model

- **API key** (Network 9.x integration API): covers site and inventory reads
  (`sites`, `devices`, `clients`). Objects the integration API does not serve
  fail with an explicit classic-API error (*"is only served by the classic
  API: add a local account..."*) instead of a broken request.
- **Local account session**: everything, including writes. Session cache and
  login circuit-breaker state are stored mode `0600` in
  `/var/db/unifi-frontend`; CSRF tokens are handled automatically.

## Installation

### Via `opnsense-packages` (upcoming)

`os-unifi-frontend` (`Makefile` version `1.0.4`) does not yet have a tagged
`v*` `.pkg` release, so it is not yet published in the unified
[hongkongkiwi-selfhosted/opnsense-packages](https://github.com/hongkongkiwi-selfhosted/opnsense-packages)
package catalog. Once a `v*` `.pkg` release is published, you will be able to
install it directly with `pkg install os-unifi-frontend` after bootstrapping
the repository on the firewall:

```sh
fetch -o /tmp/bootstrap.sh https://github.com/hongkongkiwi-selfhosted/opnsense-packages/releases/latest/download/bootstrap.sh && sh /tmp/bootstrap.sh
```

### Build and deploy from source

Until a `.pkg` release is tagged, cross-compile all three FreeBSD amd64 Rust
binaries (`unifi-frontend-proxy`, `unifi-frontend-api`, `unifi-frontend-mcp`)
on a dev box and deploy over SSH:

```sh
sh scripts/build-freebsd.sh   # dist/unifi-frontend-{proxy,api,mcp}-freebsd-amd64
sh scripts/deploy.sh root@<opnsense-ip>
```

[`scripts/deploy.sh`](scripts/deploy.sh) stages the cross-built binaries from
`dist/` (or compiles them natively when run on FreeBSD with `cargo`
installed), syncs `src/` into `/usr/local/`, runs migrations, reloads configd
and clears the menu/ACL caches.

To build a native FreeBSD `.pkg` archive instead:

```sh
sh scripts/build-freebsd.sh   # required first when building off FreeBSD
sh scripts/build-pkg.sh       # emits dist/os-unifi-frontend-<version>.pkg on FreeBSD
                              # (or stages dist/pkg-stage for `pkg create` elsewhere)
```

Or package inside a checkout of [opnsense/plugins](https://github.com/opnsense/plugins)
after staging the FreeBSD binaries into
`src/opnsense/scripts/OPNsense/UnifiFrontend/`:

```sh
git clone https://github.com/opnsense/plugins
cp -R opnsense-os-unifi-frontend/ opnsense/plugins/net-mgmt/unifi-frontend
cd opnsense/plugins/net-mgmt/unifi-frontend
make package            # produces work/pkg/os-unifi-frontend-<version>.txz
```

> **Note on [`scripts/install.sh`](scripts/install.sh):** the source-tarball
> installer copies the plugin tree from `main` and only builds/installs
> `unifi-frontend-proxy` when `cargo` is present on the firewall; use
> `build-freebsd.sh` + `deploy.sh` (or `build-pkg.sh`) until tagged releases
> bundle all three prebuilt FreeBSD binaries.

### Uninstall

Run [`scripts/uninstall.sh`](scripts/uninstall.sh) as root on the firewall:

```sh
sh scripts/uninstall.sh
```

This stops both daemons and removes plugin files, `/etc/rc.conf.d/` entries,
`/etc/newsyslog.conf.d/unifi-frontend.conf`, config and state; it never
touches the controller itself.

## Configure

Settings live under **Services → UniFi Frontend → Settings**
(`/ui/unifi-frontend/`).

1. Set the controller URL: `https://<host>:8443` for a self-hosted Network
   Application, `https://<address>` for a UniFi OS console. With certificate
   verification on (the default) use a name the controller certificate
   covers; `https://127.0.0.1:8443` only verifies when the certificate lists
   that IP.
2. Create an API key under *Settings → Control Plane → Integrations* and
   paste it in.
3. Add a local account for writes (required for edits, device/client
   actions, and every classic-only object). It must be a **local** UniFi
   admin with a local username and password; Ubiquiti cloud/SSO accounts
   cannot sign in through the API and the controller answers
   `api.err.Invalid`.
4. Press **Test connection**; the Status tab shows the authentication mode,
   visible sites and per-subsystem health.

## Embedded console

Enable the console proxy in settings (default port `8200`), then start it
from the Console tab. The tab frames `https://<GUI host>:<port>/` — same
hostname as the WebGUI, so controller cookies stay first-party. The Rust
proxy handles the rest: strips `X-Frame-Options`, CSP `frame-ancestors`,
`Permissions-Policy`, COEP/CORP and `Strict-Transport-Security` (so the
controller cannot pin HTTPS onto the firewall hostname), rebinds controller
cookies (drops `Domain`, `SameSite=None` → `Lax`), rewrites
`Origin`/`Referer`, tunnels WebSocket upgrades (reaped after 30 idle
minutes), and forwards POST bodies with their `Content-Length` intact.

The port is reachable from anywhere that routes to the firewall: add a
firewall rule, and set *Allowed source networks* if you want the proxy
itself to refuse other sources. Enabling it in settings renders
`/etc/rc.conf.d/unifi_frontend_proxy` (`unifi_frontend_proxy_enable="YES"`),
so it starts at boot; `sysrc unifi_frontend_proxy_enable=YES` still works
for a manual override. Settings also follow the CARP peer through HA config
sync (`unifi_frontend_xmlrpc_sync()`).

## MCP server (for agents)

An optional Rust daemon (`unifi-frontend-mcp`) exposes the same registry to
MCP clients (Claude Code, Claude Desktop, Cursor). Enable it in settings — a
bearer token is generated automatically on first start (and can be replaced
anytime with **Rotate token**) — and point your client at
`http://<firewall>:8201/mcp` (Streamable HTTP; the legacy `/sse` transport
is served too). Every request needs `Authorization: Bearer <token>`;
`read_only` mode refuses every mutating tool; optional *Allowed source
networks* restricts client CIDRs; the listener defaults to `127.0.0.1` and
to off. Enabling it renders `/etc/rc.conf.d/unifi_frontend_mcp`
(`unifi_frontend_mcp_enable="YES"`) for boot persistence. It links
`unifi-frontend-core` in-process, so there is exactly one implementation of
the controller API in this plugin.

## Dashboard widget

The **UniFi Frontend** widget shows controller reachability, the active
authentication mode, adopted device / client / AP / switch counts, and the
running state of the console proxy and MCP server. It polls only plugin API
endpoints covered by the plugin ACL (`api/unifi-frontend/*`).

Two more read-only widgets ship with it. **UniFi Clients** lists the clients
the controller currently sees (name, IP, SSID, access point, signal, wired,
blocked).
**UniFi WiFi** lists the WLANs with band, security, enabled state and the
number of clients on each SSID; WLANs need the classic API, so in API-key
mode this widget shows the helper's message instead. Widgets never write:
block, kick and edit stay on the plugin pages.

Under **Services → UniFi Frontend** the menu also has dedicated pages for
**Clients**, **WiFi**, **Networks**, **Devices** and **Events** (events and
alerts). Each one is the same registry-driven table as the main page's
Objects tab, mounted for a single resource, so a new registry entry appears
everywhere at once.

Both daemons also appear on the **Services page** and the core dashboard
**Services widget** (via `/usr/local/etc/inc/plugins.inc.d/unifi_frontend.inc`),
where they can be started, stopped and restarted; their logs rotate through
`/etc/newsyslog.conf.d/unifi-frontend.conf`. Turning **Enable UniFi
integration** off stops every controller request (`unifi-frontend-api` and
`unifi-frontend-mcp` both refuse them), while the pages themselves stay
visible.

## Security notes

- The console proxy port has **no application authentication**. Treat it as
  an exposure: firewall it, bind it to a trusted interface, configure
  *Allowed source networks*, and leave it disabled when unused.
- `/usr/local/etc/unifi-frontend/config.json` holds the API key or controller
  password in clear text on the firewall (mode `0600`, re-enforced on every
  helper run), like other OPNsense service credentials. Session cache and
  login-guard files in `/var/db/unifi-frontend` are also `0600`.
- An API key with write scope can change wireless and firewall objects —
  grant the least permission that works.
- **TLS defaults:** the API client verifies the controller certificate by
  default (`verify_tls` on; disabling it is an explicit choice in General
  settings). The console proxy serves TLS by default using the WebGUI
  certificate (`allow_plain` is off by default), while its upstream hop to
  the controller (`verify_upstream`) defaults to off because most controllers
  present a self-signed certificate — enable it in Console settings if your
  controller uses a trusted certificate.
- See [SECURITY.md](SECURITY.md) for vulnerability reporting.

## Testing

Everything runs offline against a fake controller and a fake TLS upstream:

```sh
./scripts/dev-check.sh
```

This runs PHP lint, builds and unit-tests the Rust workspace (`cargo build
--release && cargo test`), stages the three binaries, executes the six Python
test suites, parse-checks the dashboard widget with Node, and syntax-checks
every shell and rc.d script.

The configd template renders need `jinja2`, which macOS system Python blocks
via PEP 668; `dev-check.sh` skips that suite when it is missing. Run it in
the repo venv:

```sh
python3 -m venv .venv && .venv/bin/pip install jinja2
.venv/bin/python tests/test_templates.py
```

GitHub Actions ([`.github/workflows/release.yml`](.github/workflows/release.yml))
runs PHP/shell/XML checks, the template renders, `./scripts/dev-check.sh`, and
`cargo test --locked` on every push/PR. It then builds all three binaries and
the FreeBSD 14.2 `.pkg` natively inside a FreeBSD VM; on `v*` tags CI publishes
the package to Releases and notifies `opnsense-packages`.

The `.pkg` manifest defaults to `abi: FreeBSD:15:amd64` (verified against
OPNsense 26.7 on a FreeBSD 15.1 base); building on FreeBSD picks the running
base automatically, and `ABI=FreeBSD:14:amd64` overrides it for 25.x boxes.

Coverage: API client (auth modes, session cache, CSRF, CRUD, commands,
api-key path mapping), proxy integration (frame/CSP/cookie rewriting,
redirects, chunked bodies, POST bodies, WebSocket echo, health, lifecycle),
MCP server (JSON-RPC, auth, read-only), configd template renders, packaging
and wiring invariants (action placeholders vs arguments, XML validity,
form/model agreement, ACL coverage of widget endpoints, every view URL has
a controller action), and a parse check of the widget script.

## Status

Works end to end in the offline suites, and platform assumptions have been
verified on a live OPNsense 26.7 box (configd wire form, certificate export,
rendered configs at `0600`). Run
`sh /usr/local/share/os-unifi-frontend/live-check.sh` (from
[`scripts/live-check.sh`](scripts/live-check.sh)) on the firewall to
re-verify action addressing, controller reads and the TLS handshake in one
command; see [AGENTS.md](AGENTS.md) for the full architecture and invariant
list.

## Roadmap

Recent releases (see [CHANGELOG.md](CHANGELOG.md) for full details):

- **1.0.4:** boot persistence via `/etc/rc.conf.d/unifi_frontend_{proxy,mcp}`,
  HA CARP settings sync (`unifi_frontend_xmlrpc_sync`), `allow_plain`
  template wiring, and BaseWidget rewrite with localized metadata strings.
- **1.0.3:** traffic rules/routes (v2), WLAN groups, static routes, dynamic
  DNS, guest authorizations + vouchers, hotspot packages/operators/accounts,
  client history, DPI stats, curated settings writes
  (SNMP/NTP/remote-syslog/management) with read-modify-write, site
  create/rename/delete, alert archiving, PoE port power-cycle, and a
  port-override editor.

Still open, in rough order:

- **Live verification** of the v2 response envelopes (traffic rules,
  AP groups) and of the SNMP/NTP/mgmt settings field names — rsyslogd
  fields are verified; the others are best-effort but merge-protected.
- **Per-port override form** instead of the whole-array JSON editor.
- Remaining settings sections (connectivity, usg, netflow, mdns, doh) and
  client sessions filtered per MAC, after field verification.
- Device move (`move-device`) stays unexposed; site delete is exposed with
  a confirmation and is inherently destructive.

## Naming

The repository is `opnsense-os-unifi-frontend` and the package is
`os-unifi-frontend`; OPNsense derives page paths, ACL patterns and the
configd service from that name, so everything is consistently
`unifi-frontend` / `UnifiFrontend`. It manages the whole controller, not
just its UI — the "frontend" refers to OPNsense being the frontend for
UniFi.

## Related OPNsense Plugins

Part of the [`hongkongkiwi-selfhosted`](https://github.com/hongkongkiwi-selfhosted) OPNsense plugin collection:

- **[`opnsense-packages`](https://github.com/hongkongkiwi-selfhosted/opnsense-packages)** — Unified signed FreeBSD/OPNsense `pkg` repository.
- **[`os-authmonkey`](https://github.com/hongkongkiwi-selfhosted/opnsense-os-authmonkey)** — Self-hosted identity provider, forward-auth SSO and OAuth 2.1 server for MCP clients.
- **[`os-anisette-v3-server`](https://github.com/hongkongkiwi-selfhosted/opnsense-os-anisette-v3-server)** — Self-hosted Anisette v3 server for SideStore, LiveContainer and AltServer.

## License

BSD 2-Clause. See [LICENSE](LICENSE) and the headers in the source files.
Contributions welcome — see [CONTRIBUTING.md](CONTRIBUTING.md).
