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
| Inventory (read) | devices, clients, sites, events, alerts, administrators, neighbouring APs, daily site stats, site health |
| Editing (CRUD) | WLANs, networks, switch port profiles, firewall rules, firewall groups, port forwards, user groups, RADIUS profiles, known clients, site settings |
| Device actions | restart, locate, upgrade, adopt, force-adopt, speedtest, speak, forget |
| Client actions | block, unblock, kick, forget, authorize guest (with minutes) |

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
make package            # produces work/pkg/os-unifi-frontend-1.0.0.txz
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
fetch -o - https://raw.githubusercontent.com/hongkongkiwi/opnsense-os-unifi-frontend/main/scripts/install.sh | sh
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
strips `X-Frame-Options` and CSP `frame-ancestors`, rebinds controller
cookies (`SameSite=None` → `Lax`), rewrites `Origin`/`Referer`, tunnels
WebSocket upgrades untouched, and forwards POST bodies with their
`Content-Length` intact.

The port is reachable from anywhere that routes to the firewall: add a
firewall rule, and set *Allowed source networks* if you want the proxy
itself to refuse other sources. `sysrc unifi_frontend_proxy_enable=YES`
starts it at boot.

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

Coverage: API client (auth modes, session cache, CSRF, CRUD, commands,
api-key path mapping), proxy integration (frame/CSP/cookie rewriting,
redirects, chunked bodies, POST bodies, WebSocket echo, health, lifecycle),
MCP server (JSON-RPC, auth, read-only), configd template renders, packaging
and wiring invariants (action placeholders vs arguments, XML validity,
form/model agreement, ACL coverage of widget endpoints, every view URL has
a controller action), and a parse check of the widget script.

## Status

Works end to end in the offline suites. Not yet exercised on a live
OPNsense box or a real controller — the two highest-risk guesses are the
configd dotted action names (`unifi_frontend.<action>`) and the WebGUI
certificate export (`system.webgui.ssl-certref`). A lab box pass is the
next step; see `AGENTS.md` for the full invariant list.

## Naming

The repository is `opnsense-os-unifi-frontend` and the package is
`os-unifi-frontend`; OPNsense derives page paths, ACL patterns and the
configd service from that name, so everything is consistently
`unifi-frontend` / `UnifiFrontend`. It manages the whole controller, not
just its UI — the "frontend" refers to OPNsense being the frontend for
UniFi.

## License

BSD 2-Clause. See [LICENSE](LICENSE) and the headers in the source files.
