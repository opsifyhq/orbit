# Browser access in an existing namespace

Use a platform-provided ingress class and a TLS Secret in the release namespace.
For the namespace-only profile, layer values-namespace.yaml last. Have the
operator provision the listener, DNS and browser trust before enabling traffic.
Use one HTTPS hostname at the root on port 443, for example
`https://orbit.example.com`. Set platform.publicBaseUrl to that origin,
platform.corsOrigins to an explicit comma-separated HTTPS allowlist, and
register the exact callback `https://orbit.example.com/auth/callback` with
the issuer. An empty auth.oidc.redirectUri derives that callback.
For external termination or a different path topology, disable chart ingress
and validate the external routes independently. A subpath is unsupported.

| Path | Target | Boundary |
| --- | --- | --- |
| / and /auth/callback | web | browser UI and sign-in |
| /api | web then API | same origin, stream without buffering, keep idle timeouts above heartbeat interval |
| /a2a and /docs | API | expose only when intended |
| /readyz and /healthz | API | exact probe paths |
| /mcp | MCP | exact, only with both MCP switches enabled |

Keep metrics, the launcher and the singular /api/v1/worker protocol internal.
Point workers directly at the API Service. The web proxy refuses worker
protocol requests in builds containing this change. Older web images require
an independent edge deny rule. Never point a public /api prefix directly at
the API. Require OIDC for production. A development web proxy can inject a
privileged bearer token even if anonymous API access is disabled.

Limit api.trustedProxies to known forwarding peers. The edge must strip
untrusted Forwarded and X-Forwarded-* headers and write canonical values.
Restrict direct API connections separately. Rendering checks a Secret name,
not its existence, contents or identity. Before opening traffic verify the
served certificate against browser trust, the exact SAN and the expected
issuer, and check that an absent Secret cannot silently serve a fallback.
Check sign-in and logout, cookie flags and path, forged headers, stream
reconnection and the same callback after upgrade against the actual edge.

For an isolated web smoke test run scripts/helm/browser.py with the
lifecycle.py arguments for repeat and Playwright Chromium installed.
It uses a disposable development release, loopback forwarding and blocked
external requests at 360 and 1280 pixels. This check bypasses ingress and
does not qualify TLS, proxy header handling or OIDC.
