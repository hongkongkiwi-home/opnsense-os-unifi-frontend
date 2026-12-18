# Security Policy

## Reporting a Vulnerability
Please report security issues privately via GitHub Security Advisories at
https://github.com/hongkongkiwi-selfhosted/opnsense-os-unifi-frontend/security/advisories.

## Security Notes
- The console proxy port has **no application authentication**; it exists so
  the controller session cookie can be first-party. Firewall it, restrict
  `Allowed source networks`, and only enable it when you need the embedded
  console.
- `config.json` holds the API key or controller password in clear text on
  the firewall (0600, re-enforced on every helper run). Same trust model as
  other OPNsense service credentials.
- The MCP server requires a bearer token, binds to 127.0.0.1 by default and
  defaults to disabled; `read_only` refuses every mutating tool.
- An API key with write scope can change wireless and firewall objects on
  the controller — grant the least permission that works.
- Turn TLS verification (`verify_tls`, `verify_upstream`) off only
  deliberately.
