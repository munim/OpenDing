# Security Architecture & Threat Model

This document describes OpenDing's security model, trust boundaries, cryptographic choices, and operator hardening controls for self-hosted deployments.

---

## Trust Model & Plaintext Self-Hosted Trade-Off

OpenDing is a **self-hosted, local-first task manager** running on infrastructure you control.

- **Workspace task data on your server**: Task titles, notes, tags, projects, and schedules are stored in plaintext inside your own SQLite or PostgreSQL database so the server can provide multi-device op-log sync, personal Today overlay ACL filtering, full-text search, server-side reminder scheduling, outbound webhooks, `.ics` feeds, and scoped MCP tools.
- **Transport security**: Terminate TLS 1.2/1.3 at a reverse proxy (Caddy/Traefik) and set `OPENDING_PUBLIC_URL=https://...` so all browser sessions, sync traffic, PATs, and webhooks travel strictly over HTTPS/WSS.
- **Disk encryption**: Use host full-disk encryption (LUKS, ZFS encryption, FileVault, BitLocker) for your server `/data` volume and enable `OPENDING_BACKUP_ENCRYPTION_KEY` for all off-site backups.

---

## At-Rest Encryption Boundaries

Even though your own database holds workspace tasks in plaintext, **all third-party secrets and backup archives are encrypted at rest**:

| Asset | Storage Mechanism | Key / Protection |
| --- | --- | --- |
| User passwords | Argon2id hashes (`users.password_hash`) | OWASP memory-hard parameters; never logged or returned |
| Session tokens, PATs, signup/share invites, email slugs, outbound `.ics` tokens | SHA-256 hex digest only | Constant-time verification (`subtle::ConstantTimeEq`); plaintext returned once on creation |
| Outbound webhook signing secrets (`whsec_...`) | AES-256-GCM (`enc:v1:...`) | Derived from `OPENDING_SECRET_KEY` (HKDF-SHA256) or persisted `0600` fallback key file in `/data` |
| Inbound email HMAC secrets & IMAP passwords | AES-256-GCM (`v1:...`) | Derived from `OPENDING_SECRET_KEY` (HKDF-SHA256) or persisted `0600` fallback key file in `/data` |
| External CalDAV feed passwords | AES-256-GCM | Derived from `OPENDING_SECRET_KEY` (HKDF-SHA256) |
| SQLite backup artifacts | Optional AES-256-GCM (`ODBK\x01` envelope) | Derived from `OPENDING_BACKUP_ENCRYPTION_KEY` (HKDF-SHA256); zeroized on drop |
| Desktop sync credentials | OS Keychain (`dev.opending.desktop`) | macOS Keychain, Windows Credential Manager, Linux Secret Service; automatic encrypted `0600` `credentials.enc` fallback on headless Linux. Never stored in `localStorage` or plaintext SQLite |
| Desktop hotkey bindings | `hotkeys.json` (`0600`) | Atomic write with owner-only Unix permissions |

> **Recommendation**: Always set an explicit 256-bit `OPENDING_SECRET_KEY` (`openssl rand -hex 32`) and a separate `OPENDING_BACKUP_ENCRYPTION_KEY` in production rather than relying on auto-generated fallback key files.

---

## Authentication, Sessions & CSRF / CSWSH

### Local Credentials, MFA & Passkeys

- **Passwords**: Hashed with Argon2id; minimum password policy enforced on registration, login, and `opending-server admin user create` / `reset-password`.
- **TOTP MFA**: RFC 6238 6-digit codes plus single-use recovery codes (returned once on `POST /api/v1/auth/totp/setup`).
- **WebAuthn Passkeys**: Supports `ES256` (`-7`) and `RS256` (`-257`) credentials bound to the effective domain of `OPENDING_PUBLIC_URL` (and any `OPENDING_CORS_ORIGINS`).
- **OIDC SSO**: OpenID Connect Discovery + Authorization Code Flow with mandatory **PKCE (`S256`)**, ephemeral CSRF `state`, and `nonce` checks (`OPENDING_OIDC_ISSUER_URL`, `OPENDING_OIDC_CLIENT_ID`, `OPENDING_OIDC_CLIENT_SECRET`, `OPENDING_OIDC_REDIRECT_URI`).

### Sessions, Rotation & Brute-Force Protection

- Browser sessions use an `HttpOnly` cookie named `opending_session` (`Secure` automatically enabled when `OPENDING_PUBLIC_URL` starts with `https://`, configurable TTL via `OPENDING_SESSION_TTL_SECS`, default 14 days).
- Sessions rotate on authentication upgrades (e.g., MFA verification) and are fully revoked on password reset (`admin user reset-password`) or account disable (`admin user disable`).
- **CSRF protection**: Cookie-authenticated mutating requests must match `Origin` or `Referer` against `OPENDING_PUBLIC_URL` (or `OPENDING_CORS_ORIGINS`).
- **CSWSH protection**: WebSocket connections to `/api/v1/realtime/ws` validate the browser `Origin` header before upgrading.
- **Login rate limiting**: Enforces per-IP brute-force throttling. `OPENDING_TRUST_PROXY_HEADERS` defaults to `false` so untrusted clients cannot spoof `X-Forwarded-For` or `X-Real-IP`.
- **Signup controls**: Controlled by `OPENDING_SIGNUP_POLICY` (`open`, `invite_only`, `closed`) / `OPENDING_ALLOW_SIGNUP`. Under `invite_only`, invites are verified against hashed CLI invites (`OPENDING_ADMIN_INVITES_DB_PATH`), HMAC-signed invites (`OPENDING_INVITE_SECRET` / `OPENDING_MASTER_KEY`), or static `OPENDING_INVITE_TOKENS`.

---

## Scoped Personal Access Tokens (PATs)

PATs use the `od_pat_` prefix, are stored strictly as SHA-256 digests, and enforce least-privilege scopes:

- `read` — Read tasks, views, projects, areas, tags, search, and calendar events
- `capture_inbox` — Capture new items into Inbox only (`POST /api/v1/inbox/capture` and MCP `capture_to_inbox`)
- `write_tasks` — Create, edit, schedule, complete, and soft-trash tasks/projects/areas
- `sync` — Push and pull op-log deltas (`/api/v1/sync/*`)
- `mcp` — Access `/mcp` Streamable HTTP endpoint (always sets `ActorType::Agent` and `forbid_hard_delete = true`)
- `webhooks` — Manage outbound webhooks and delivery queues
- `admin` — Administrative privileges

REST requests are bounded by per-PAT (`OPENDING_API_RATE_LIMIT_PAT`, default 300/60 s) and per-IP (`OPENDING_API_RATE_LIMIT_IP`, default 600/60 s) token buckets (`OPENDING_API_RATE_LIMIT_WINDOW_SECS`).

---

## DNS-Pinned Outbound SSRF Protection

All server-initiated outbound network calls — webhooks, reminder push channels (`ntfy`, Gotify, Apprise, Web Push), inbound `.ics`/CalDAV calendar feeds, and IMAP hosts — pass through OpenDing's DNS-pinned SSRF validator:

- Rejects non-`http`/`https` schemes for HTTP targets and validates host syntax.
- Resolves DNS and pins the validated IP address at connection time to prevent DNS rebinding (TOCTOU) attacks.
- Blocks loopback (`127.0.0.0/8`, `::1`), RFC 1918 private networks (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`), IPv6 ULA (`fc00::/7`), and link-local / cloud metadata ranges (`169.254.0.0/16`, `fe80::/10`) by default.
- Homelab operators integrating LAN-local services (n8n, Home Assistant, MinIO, local CalDAV/IMAP) may opt in via `OPENDING_ALLOW_PRIVATE_WEBHOOKS=true`. Even when enabled, **cloud metadata and link-local ranges (`169.254.0.0/16`, `fe80::/10`) remain unconditionally blocked**.

---

## AI Agent & MCP Hard-Delete Guardrails

The built-in `/mcp` endpoint enforces defense-in-depth guardrails:

1. **Bearer PAT required**: Browser session cookies are rejected (`403 Forbidden`); tokens must carry the `mcp` scope plus explicit data scopes (`read`, `capture_inbox`, `write_tasks`).
2. **Mandatory `ActorType::Agent`**: Every op emitted via `/mcp` is attributed to `ActorType::Agent` in the sync op-log and webhook events.
3. **Absolute hard-delete prohibition**: `forbid_hard_delete = true` is locked on every MCP request. Permanent `PurgeTrashed` actions and tool names matching purge/hard-delete/empty-trash are unconditionally denied (`hard_delete_forbidden`). Agents can only soft-trash tasks (`trash_task`), which remain recoverable by a human.
4. **No privilege escalation**: Token minting/revocation, user management, and project/area sharing mutations are never exposed and are explicitly blocked.

---

## Desktop IPC & Auto-Updater Hardening

- **Owner-only local IPC**: `opending-desktop` binds its Unix domain socket (default `$XDG_RUNTIME_DIR/opending.sock`, overridable via `OPENDING_IPC_SOCKET`) with strict `0600` permissions (verifying permissions on bind and rejecting permission violations), enforces a 64 KiB maximum line length, and applies 2-second read/write timeouts.
- **Signed desktop updates**: Desktop release updates are verified against a compile-time pinned Ed25519 verifying key (`OPENDING_UPDATER_PUBKEY`).

---

## Container & Runtime Hardening

The official Docker image (`Dockerfile`) and Compose files (`deploy/compose.sqlite.yml`, `deploy/compose.postgres.yml`) enforce least privilege by default:

- Runs as unprivileged user **`10001:10001`** (`opending`) with `/usr/sbin/nologin` shell.
- Compatible with `--read-only` root filesystem (`--tmpfs /tmp`, writable `/data` volume only).
- Drops all Linux capabilities (`--cap-drop ALL`) and prevents privilege escalation (`--security-opt no-new-privileges:true`).
- `/metrics` is disabled (`404 Not Found`) unless explicitly protected by `OPENDING_METRICS_TOKEN` or bound to a dedicated internal socket via `OPENDING_METRICS_BIND`.
- Structured logs (`OPENDING_LOG_FORMAT`, `OPENDING_LOG_LEVEL`) automatically redact sensitive headers (`Authorization`, `Cookie`, `Set-Cookie`, `X-OpenDing-Signature-256`), secret query parameters, and JSON password/token/secret fields.
