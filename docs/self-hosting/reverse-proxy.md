# Reverse Proxy Setup (Caddy & Traefik v3)

OpenDing serves plain HTTP inside your container network on port `8080`. Terminate TLS at a reverse proxy such as Caddy v2 or Traefik v3 so browsers receive HTTPS, `Secure` HttpOnly session cookies, WebAuthn Passkeys, Web Push, and real-time sync.

## Required OpenDing Environment Variables

Configure these variables on the `opending` service whenever it runs behind a reverse proxy:

```dotenv
OPENDING_PUBLIC_URL=https://tasks.example.com
OPENDING_TRUST_PROXY_HEADERS=true
# Optional: comma-separated extra origins allowed for CORS, CSRF, and WebAuthn:
# OPENDING_CORS_ORIGINS=https://app.example.com
```

- **`OPENDING_PUBLIC_URL`** drives:
  - CSRF `Origin` / `Referer` verification on cookie-authenticated mutations
  - WebSocket Cross-Site WebSocket Hijacking (CSWSH) `Origin` checks
  - Session cookie `Secure` flag (enabled automatically when `https://`)
  - WebAuthn Relying Party ID (effective domain)
  - Generated OIDC callback URLs, outbound `.ics` feed URLs, and inbound email webhook URLs
- **`OPENDING_TRUST_PROXY_HEADERS=true`** instructs OpenDing to read `X-Forwarded-For` / `X-Real-IP` for login brute-force and per-IP API rate limiting.
  > **Security warning**: Enable `OPENDING_TRUST_PROXY_HEADERS=true` **only** when OpenDing is strictly unreachable from the public internet except through your trusted reverse proxy (bind host port to `127.0.0.1` or omit host port mapping and route over a private Docker network). If untrusted clients can connect directly, they could spoof `X-Forwarded-For`.
- **`OPENDING_CORS_ORIGINS`** is optional and only needed if an additional trusted web origin (such as a separate frontend domain) must access the API.

If you add a custom Content Security Policy (CSP), allow the inline startup script and style in the deployed `index.html` using CSP hashes. A policy that blocks these blocks can cause a brief theme flash or an opaque Quick Entry background before the app loads. Refresh the hashes when the startup blocks change. OpenDing and the proxy examples below do not set a CSP.

## Real-Time Transport Requirements

OpenDing uses two real-time channels that reverse proxies must handle cleanly:

1. **WebSocket upgrades** on `/api/v1/realtime/ws` — forward `Upgrade` and `Connection` headers without prematurely closing idle connections.
2. **Unbuffered Server-Sent Events (SSE)** on `/api/v1/realtime/sse` (and optional `GET /mcp` SSE streams) — disable response buffering so sync notifications arrive immediately instead of stalling in proxy buffers.

---

## Caddy v2

A complete reference configuration is provided in `deploy/Caddyfile.example`:

```caddyfile
tasks.example.com {
	encode zstd gzip

	header {
		Strict-Transport-Security "max-age=63072000; includeSubDomains; preload"
		X-Content-Type-Options "nosniff"
		X-Frame-Options "DENY"
		Referrer-Policy "strict-origin-when-cross-origin"
		Permissions-Policy "camera=(), microphone=(), geolocation=()"
		-Server
	}

	# Unbuffered streaming for Server-Sent Events (SSE)
	@sse path /api/v1/realtime/sse
	reverse_proxy @sse opending:8080 {
		flush_interval -1
		header_up X-Forwarded-Proto {scheme}
		header_up X-Forwarded-For {remote_host}
		header_up X-Real-IP {remote_host}
	}

	# WebSocket upgrades (/api/v1/realtime/ws), REST/Sync API, and SPA assets
	reverse_proxy opending:8080 {
		header_up X-Forwarded-Proto {scheme}
		header_up X-Forwarded-For {remote_host}
		header_up X-Real-IP {remote_host}
		header_up Connection {>Connection}
		header_up Upgrade {>Upgrade}
	}
}
```

Key details:

- Caddy obtains and renews Let's Encrypt TLS certificates automatically.
- `flush_interval -1` guarantees zero buffering on `/api/v1/realtime/sse`.
- `header_up Connection {>Connection}` and `header_up Upgrade {>Upgrade}` preserve HTTP/1.1 WebSocket handshakes on `/api/v1/realtime/ws`.

---

## Traefik v3

OpenDing ships a ready-to-use Compose override file in `deploy/traefik-labels.example.yml`.

### Launch with SQLite or PostgreSQL

```bash
# SQLite + Traefik v3
OPENDING_DOMAIN=tasks.example.com \
  docker compose -f deploy/compose.sqlite.yml -f deploy/traefik-labels.example.yml --env-file deploy/.env up -d

# PostgreSQL 16 + Traefik v3
OPENDING_DOMAIN=tasks.example.com \
  docker compose -f deploy/compose.postgres.yml -f deploy/traefik-labels.example.yml --env-file deploy/.env up -d
```

### Reference Labels (`deploy/traefik-labels.example.yml`)

- Joins the external `traefik` Docker network and routes `Host(\`tasks.example.com\`)` on the `websecure` entrypoint with your `letsencrypt` certresolver.
- Sets `traefik.http.services.opending.loadbalancer.server.port=8080` and `passhostheader=true`.
- Sets `traefik.http.services.opending.loadbalancer.responseforwarding.flushinterval=-1` so `/api/v1/realtime/sse` streams unbuffered.
- Traefik v3 natively handles WebSocket upgrades on `/api/v1/realtime/ws`.
- Injects `X-Forwarded-Proto=https` and strict browser security headers (`HSTS`, `nosniff`, `DENY`, `strict-origin-when-cross-origin`).

> **Tip**: When routing exclusively through Traefik on the internal `traefik` Docker network, you can remove the host `ports:` mapping from your Compose override so port `8080` is never exposed directly on the host interface.

---

## Post-Proxy Verification

Run these checks from an external client once DNS and TLS are active:

```bash
# 1. Confirm HTTPS health & readiness
curl -fsS https://tasks.example.com/healthz
curl -fsS https://tasks.example.com/readyz

# 2. Confirm security headers
curl -fsSI https://tasks.example.com/ | grep -iE 'strict-transport|x-frame-options|x-content-type'

# 3. Confirm /metrics is NOT accidentally exposed publicly (expect 404 or 401)
curl -s -o /dev/null -w '%{http_code}\n' https://tasks.example.com/metrics
```
