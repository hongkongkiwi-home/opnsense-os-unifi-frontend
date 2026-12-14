<div align="center">

# opnsense-os-unifi-frontend

**Use your existing UniFi Network Application from the OPNsense GUI.**

The controller keeps running where it is today — container, VM or UniFi OS
console. This plugin manages it over its API, embeds its console in an
OPNsense tab, exposes the same objects to agents over MCP, and puts a status
widget on the dashboard.

[![License: BSD-2-Clause](https://img.shields.io/badge/license-BSD--2--Clause-blue?style=flat-square)](LICENSE)
[![OPNsense](https://img.shields.io/badge/OPNsense-24%2F25%2F26-e07a24?style=flat-square)](https://opnsense.org/)

</div>

> Unofficial project. Not affiliated with Ubiquiti.

[Features](#features) · [Install](#install) · [Configure](#configure) · [Embedded console](#embedded-console) · [MCP server](#mcp-server-for-agents) · [Dashboard widget](#dashboard-widget) · [Security](#security-notes) · [Testing](#testing)

## Features

Three replaceable pieces, all driven by one resource registry:

1. **`unifi_api.py`** — stdlib-only API client. Authenticates with an API
   key (`X-API-KEY`, integration API) and falls back to a local account
   session (classic API) for full management. Every command prints one JSON
   document. The `RESOURCES` table is the single source of truth: the UI,
   configd actions and the MCP server all derive from it.
2. **The OPNsense plugin** — MVC model, forms, ACL, menu, generic CRUD API
   controllers, configd actions, Volt page and a dashboard widget.
3. **`unifi-frontend-proxy`** — a Rust (tokio + rustls) TLS daemon that
   re-serves the controller UI on a second port so the real console can be
   framed inside an OPNsense tab.

### Registry coverage

| Area | Objects |
| --- | --- |
| Inventory (read) | devices, clients, sites, events, alerts, administrators, neighbouring APs, guest authorizations + vouchers, client history, DPI stats, daily site/AP/gateway stats, recent sessions, system settings, site health |
| Editing (CRUD) | WLANs (incl. schedules), networks, switch port profiles, firewall rules, firewall groups, port forwards, user groups, RADIUS profiles, known clients, WLAN groups, static routes, dynamic DNS, AP groups and traffic rules/routes (v2), hotspot packages/operators/accounts, SNMP/NTP/remote-syslog/management settings, site settings |
| Device actions | restart, LED on/off, locate on/off, upgrade, adopt, force-adopt, speedtest, forget, force-provision, PoE power-cycle (per port), port overrides (whole-array editor) |
| Client actions | block, unblock, kick, forget, authorize guest (with minutes), unauthorize guest; voucher create/revoke/extend; site create/rename/delete; alert archive/archive-all |

Adding an object type is **one registry entry** — no new PHP route, menu
pattern or MCP tool is needed.

### Authentication model

- **API key** (Network 9.x integration API): covers site and inventory
  reads. Objects the integration API does not serve fail with an explicit
  *"needs the classic API — add a local account"* error instead of a broken
  request.
- **Local account session**: everything, including writes. Cached 0600,
  CSRF handled automatically.

## Install

Inside a checkout of [opnsense/plugins](https://github.com/opnsense/plugins):

```sh
git clone https://github.com/opnsense/plugins
cp -R opnsense-os-unifi-frontend/ opnsense/plugins/net-mgmt/unifi-frontend
cd opnsense/plugins/net-mgmt/unifi-frontend
make package            # produces work/pkg/os-unifi-frontend-<version>.txz
```

On a dev box, build the console-proxy daemon for FreeBSD first:

```sh
sh scripts/build-freebsd.sh   # dist/unifi-frontend-proxy-freebsd-amd64
sh scripts/build-pkg.sh       # dist/os-unifi-frontend-<version>.pkg
```

Or deploy straight from this tree over SSH (builds the daemon if cargo is
installed):

```sh
sh scripts/deploy.sh root@192.168.30.1
```

One-line installer on the firewall (root):

```sh
fetch -o - https://raw.githubusercontent.com/hongkongkiwi-home/opnsense-os-unifi-frontend/main/scripts/install.sh | sh
```

Uninstall: `sh scripts/uninstall.sh` (stops both daemons, removes plugin
files, config and state; never touches the controller itself).

## Configure

Settings live under **Services → UniFi Frontend → Settings**.

1. Set the controller URL: `https://<host>:8443` for a self-hosted Network
   Application, `https://<address>` for a UniFi OS console.
2. Create an API key under *Settings → Control Plane → Integrations* and
   paste it in.
3. Add a local account for writes (required for edits, device/client
   actions, and every classic-only object).
4. Press **Test connection**; the Status tab shows the authentication mode,
   visible sites and per-subsystem health.

## Embedded console

Enable the console proxy in settings, then start it from the Console tab.
The tab frames `https://<GUI host>:<port>/` — same hostname as the WebGUI,
so controller cookies stay first-party. The Rust proxy handles the rest:
strips `X-Frame-Options`, CSP `frame-ancestors` and `Strict-Transport-Security`
(so the controller cannot pin HTTPS onto the firewall hostname), rebinds
controller cookies (`SameSite=None` → `Lax`), rewrites `Origin`/`Referer`,
tunnels WebSocket upgrades (reaped after 30 idle minutes), and forwards POST
bodies with their `Content-Length` intact.

The port is reachable from anywhere that routes to the firewall: add a
firewall rule, and set *Allowed source networks* if you want the proxy
itself to refuse other sources. Enabling it in settings renders
`/etc/rc.conf.d/unifi_frontend_proxy` (`..._enable="YES"`), so it starts at
boot; `sysrc unifi_frontend_proxy_enable=YES` still works for a manual
override. Settings also follow the CARP peer through HA config sync.

## MCP server (for agents)

An optional daemon exposes the same registry to MCP clients (Claude Code,
Claude Desktop, Cursor). Enable it in settings, generate a token, and point
your client at `http://<firewall>:8201/mcp` (Streamable HTTP; the legacy
`/sse` transport is served too). Every request needs
`Authorization: Bearer <token>`; `read_only` mode refuses every mutating
tool; the listener defaults to 127.0.0.1 and to off. It reuses
`unifi_api.py` in-process, so there is exactly one implementation of the
controller API in this plugin.

## Dashboard widget

The **UniFi Frontend** widget shows controller reachability, the active
authentication mode, adopted device / client / AP / switch counts, and the
running state of the console proxy and MCP server. It polls only plugin API
endpoints covered by the plugin ACL.

Both daemons also appear on the **Services page** and the core dashboard
**Services widget** (via `plugins.inc.d/unifi_frontend.inc`), where they can
be started, stopped and restarted; their logs rotate through
`/etc/newsyslog.conf.d/unifi-frontend`. Turning **Enable UniFi integration**
off stops every controller request (the helper refuses them), while the
pages themselves stay visible.

## Security notes

- The console proxy port has **no application authentication**. Treat it as
  an exposure: firewall it, bind it to a trusted interface, and leave it
  disabled when unused.
- `config.json` holds the API key or controller password in clear text on
  the firewall (mode 0600, re-enforced on every helper run), like other
  OPNsense service credentials.
- An API key with write scope can change wireless and firewall objects —
  grant the least permission that works.
- TLS verification is on by default for both hops; turning it off is an
  explicit, visible choice in the settings.

## Testing

Everything runs offline against a fake controller and a fake TLS upstream:

```sh
./scripts/dev-check.sh
```

The configd template renders need jinja2, which macOS system python blocks
via PEP 668; dev-check skips that suite when it is missing. Run it in the
repo venv:

```sh
python3 -m venv .venv && .venv/bin/pip install jinja2
.venv/bin/python tests/test_templates.py
```

GitHub Actions runs all of this (plus the FreeBSD cross-compile) on every
push and PR; the proxy binary is kept as a build artifact.

The .pkg manifest defaults to `abi: FreeBSD:15:amd64` (verified against
OPNsense 26.7 on a FreeBSD 15.1 base); building on FreeBSD picks the
running base, and `ABI=FreeBSD:14:amd64` overrides it for 25.x boxes.

Coverage: API client (auth modes, session cache, CSRF, CRUD, commands,
api-key path mapping), proxy integration (frame/CSP/cookie rewriting,
redirects, chunked bodies, POST bodies, WebSocket echo, health, lifecycle),
MCP server (JSON-RPC, auth, read-only), configd template renders, packaging
and wiring invariants (action placeholders vs arguments, XML validity,
form/model agreement, ACL coverage of widget endpoints, every view URL has
a controller action), and a parse check of the widget script.

## Status

Works end to end in the offline suites, and the platform assumptions have
been verified on a live OPNsense 26.7 box (configd wire form, certificate
export, rendered configs at 0600). `sh
/usr/local/share/os-unifi-frontend/live-check.sh` re-verifies action
addressing, controller reads and the TLS handshake in one command on the
box; see `AGENTS.md` for the full invariant list.

## Roadmap

Shipped in 1.0.3: traffic rules/routes (v2), WLAN groups, static routes,
dynamic DNS, guest authorizations + vouchers, hotspot
packages/operators/accounts, client history, DPI stats, curated settings
writes (SNMP/NTP/remote syslog/management) with read-modify-write, site
create/rename/delete, alert archiving, PoE port power-cycle, and a
port-override editor. Still open, in rough order:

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

## License

BSD 2-Clause. See [LICENSE](LICENSE) and the headers in the source files.
