# Self-Hosting Quickstart

Run OpenDing on a single Linux/macOS host in under five minutes using embedded SQLite WAL (zero external database required), or deploy with PostgreSQL 16 for larger multi-user teams.

---

## Option 1: Single-Container SQLite (`docker run`)

Run the hardened production image (`UID 10001`, read-only root filesystem, all Linux capabilities dropped) with a persistent `/data` volume:

```bash
docker volume create opending_data

docker run -d \
  --name opending \
  --restart unless-stopped \
  --user 10001:10001 \
  --read-only \
  --tmpfs /tmp \
  --cap-drop ALL \
  --security-opt no-new-privileges:true \
  -p 8080:8080 \
  -v opending_data:/data \
  -e OPENDING_PUBLIC_URL="http://localhost:8080" \
  -e OPENDING_SECRET_KEY="$(openssl rand -hex 32)" \
  ghcr.io/munim/opending:latest
```

Verify the server is healthy:

```bash
curl -fsS http://127.0.0.1:8080/healthz
curl -fsS http://127.0.0.1:8080/readyz
```

Open `http://localhost:8080` in your browser to complete first-user onboarding or provision users via the admin CLI below.

---

## Option 2: Docker Compose (SQLite)

OpenDing ships a hardened SQLite Compose stack in `deploy/compose.sqlite.yml` and an annotated environment template in `deploy/.env.example`:

```bash
cp deploy/.env.example deploy/.env
# Generate and set OPENDING_SECRET_KEY in deploy/.env:
#   openssl rand -hex 32
# Set OPENDING_PUBLIC_URL to your external URL (e.g. https://tasks.example.com).

docker compose -f deploy/compose.sqlite.yml --env-file deploy/.env up -d
docker compose -f deploy/compose.sqlite.yml ps
```

Key Compose environment variables:

| Variable | Default | Purpose |
| --- | --- | --- |
| `OPENDING_DATABASE_URL` | `sqlite:///data/opending.db?mode=rwc` | SQLite file path or PostgreSQL URL |
| `OPENDING_BIND_ADDR` | `0.0.0.0:8080` | Listen socket (`OPENDING_HOST` + `OPENDING_PORT` fallback when unset) |
| `OPENDING_PUBLIC_URL` | `http://localhost:8080` | External base URL (CSRF, Secure cookies, WebAuthn RP ID, OIDC, `.ics`) |
| `OPENDING_STATIC_DIR` | `/app/web` | Prebuilt Web UI + WASM static directory |
| `OPENDING_SECRET_KEY` | auto `0600` key in `/data` | AES-256-GCM master key for webhook, IMAP, and CalDAV secrets |
| `OPENDING_SIGNUP_POLICY` | `open` | Account signup mode: `open`, `invite_only`, or `closed` |
| `OPENDING_SQLITE_READER_CONNECTIONS` | `4` | Concurrent SQLite WAL reader pool size (`1..=16`) |
| `OPENDING_IMAGE_TAG` | `latest` | Docker image tag used by `deploy/compose.*.yml` |
| `OPENDING_PUBLISH_PORT` | `8080` | Host port mapped to container port `8080` |

---

## Option 3: Standalone Binary (Linux / macOS)

If you prefer running without Docker (for example under `systemd`):

```bash
export OPENDING_DATABASE_URL="sqlite:///var/lib/opending/opending.db?mode=rwc"
export OPENDING_BIND_ADDR="127.0.0.1:8080"
export OPENDING_PUBLIC_URL="https://tasks.example.com"
export OPENDING_STATIC_DIR="/opt/opending/web"
export OPENDING_SECRET_KEY="$(openssl rand -hex 32)"
export OPENDING_SIGNUP_POLICY="invite_only"

/usr/local/bin/opending-server
```

Ensure the data directory exists and is owned by the dedicated non-root service user (`chmod 0750 /var/lib/opending`).

---

## Admin Bootstrap & User Provisioning

The `opending-server admin` CLI operates directly against the configured SQLite WAL or PostgreSQL database (online or offline).

### Create an Admin or Member Account

Use `--password-stdin` to keep passwords out of shell history and process listings:

```bash
printf '%s\n' 'ReplaceWithStrongPassphrase!' | \
  docker exec -i opending opending-server admin user create \
    --email admin@example.com \
    --name "Alice Admin" \
    --role admin \
    --password-stdin
```

Valid roles are `admin` and `user`.

### Lock Down Registration & Issue Invite Tokens

Set `OPENDING_SIGNUP_POLICY=invite_only` (or `OPENDING_ALLOW_SIGNUP=invite`) and generate expiring, use-limited invite tokens:

```bash
docker exec opending opending-server admin invite create --uses 1 --expires 7d
```

The plaintext `od_inv_...` token is printed once; only its SHA-256 hash is persisted in the durable invite store (override path with `OPENDING_ADMIN_INVITES_DB_PATH` on PostgreSQL deployments, or sign stateless tokens with `OPENDING_INVITE_SECRET` / `OPENDING_MASTER_KEY`). Static tokens can also be supplied via `OPENDING_INVITE_TOKENS`.

### Password Reset, Disable, and Database Inspection

```bash
# Reset a user's password and revoke all active sessions
printf '%s\n' 'NewStrongPassphrase!' | \
  docker exec -i opending opending-server admin user reset-password \
    --email bob@example.com \
    --password-stdin

# Disable an account and revoke all sessions and PATs
docker exec opending opending-server admin user disable --email bob@example.com

# Run schema migrations idempotently and inspect database stats
docker exec opending opending-server admin db migrate
docker exec opending opending-server admin db status
```

---

## Health Probes, Metrics, and Structured Logging

### Liveness & Readiness Probes

- `GET /healthz` — Lightweight process liveness check returning `200 OK`:
  ```json
  {"status":"ok","version":"0.1.0","uptime_s":42}
  ```
- `GET /readyz` — Verifies database connectivity and migrated schema readiness, returning `200 OK` (`{"status":"ready","database":"ok","version":"0.1.0"}`) or `503 Service Unavailable`.

### Prometheus `/metrics`

By default, `GET /metrics` returns `404 Not Found` on the public HTTP listener so metrics are never accidentally exposed unauthenticated. Enable Prometheus scraping via either:

1. **Authenticated public endpoint** — set `OPENDING_METRICS_TOKEN`:
   ```bash
   curl -fsS -H "Authorization: Bearer ${OPENDING_METRICS_TOKEN}" \
     http://127.0.0.1:8080/metrics
   ```
2. **Dedicated loopback listener** — set `OPENDING_METRICS_BIND=127.0.0.1:9090` to expose `/metrics` only on an internal/loopback socket without exposing it on the public reverse proxy.

### Structured Logging

- `OPENDING_LOG_FORMAT`: `pretty` (default) or `json` (newline-delimited JSON for Loki, Vector, or OpenTelemetry collectors).
- `OPENDING_LOG_LEVEL`: tracing filter directive (e.g., `opending_server=info,tower_http=warn`); falls back to `RUST_LOG`.

Sensitive headers (`Authorization`, `Cookie`, `Set-Cookie`, `X-OpenDing-Signature-256`) and secret fields are automatically redacted in server logs.

---

## Migrating from SQLite to PostgreSQL 16

OpenDing defaults to SQLite WAL for single-container simplicity and supports PostgreSQL 16 via `deploy/compose.postgres.yml`.

### 1. Export Workspace Data from SQLite

Each user exports a lossless `opending-backup-v1` JSON snapshot via the Web UI (**Settings -> Data -> Export JSON**) or REST API:

```bash
curl -fsS -H "Authorization: Bearer ${OPENDING_TOKEN}" \
  https://tasks.example.com/api/v1/export/json \
  -o opending-backup-v1.json
```

Take a hot SQLite backup (`opending-server backup now`) before switching stacks.

### 2. Start the PostgreSQL Stack

Configure `deploy/.env` with strong values for `POSTGRES_PASSWORD` and `OPENDING_SECRET_KEY`, and launch `deploy/compose.postgres.yml`:

```bash
docker compose -f deploy/compose.postgres.yml --env-file deploy/.env up -d
```

`deploy/compose.postgres.yml` sets:

- `OPENDING_DATABASE_URL=postgres://<user>:<password>@postgres:5432/<db>`
- `OPENDING_PG_MAX_CONNECTIONS` (optional, default `16`, clamped `1..=128`)
- Explicit persistent SQLite auxiliary store paths inside `/data` for local sidecar state:
  - `OPENDING_REMINDERS_DB_PATH=/data/opending-reminders.db`
  - `OPENDING_CALENDAR_DB_PATH=/data/opending-calendar.db`
  - `OPENDING_EMAIL_INGEST_DB_PATH=/data/opending-email-ingest.db`
  - Optionally `OPENDING_ADMIN_INVITES_DB_PATH=/data/opending-admin-invites.db`

### 3. Verify Schema & Restore Workspaces

```bash
docker exec opending opending-server admin db status
curl -fsS http://127.0.0.1:8080/readyz
```

Recreate user accounts via `opending-server admin user create` (or OIDC SSO), then import each user's `opending-backup-v1.json` via **Settings -> Data -> Import** or `POST /api/v1/import/commit` (`format: "opending_json"`, `mode: "replace"`).

Next steps: configure HTTPS in [Reverse Proxy Setup](./reverse-proxy.md), enable SSO in [OIDC SSO](./oidc-sso.md), and schedule automated snapshots in [Backups & Recovery](./backups-and-recovery.md).
