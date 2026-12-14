# Contributing

1. Run the full offline check before opening a PR:
   ```sh
   ./scripts/dev-check.sh
   ```
   It covers PHP lint, the Rust daemon build, the API-client, proxy,
   MCP-server, template-rendering, packaging and view suites, the widget
   script parse, and shell syntax.
2. Keep changes registry-driven: new UniFi object types belong in the
   `RESOURCES` table in `unifi_api.py`, not in new PHP routes.
3. OPNsense targets 24/25/26 (FreeBSD 14/15 amd64). The proxy daemon is
   cross-compiled with `scripts/build-freebsd.sh`; keep it dependency-light.
4. Never commit secrets, session caches, build artifacts (`dist/`,
   `target/`, staged binaries), or logs.
5. Update `CHANGELOG.md` for user-visible changes.
