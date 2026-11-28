# REST API & CLI Integration

OpenDing exposes a versioned `/api/v1/*` REST API backed by an OpenAPI v3.1 specification and ships the `opending` CLI for shell automation and Unix pipelines.

---

## OpenAPI v3.1 & Interactive Documentation

- **OpenAPI v3.1 JSON spec**: `GET /api/v1/openapi.json`
- **Interactive Scalar API docs**: `GET /api/v1/docs` (enabled by default; set `OPENDING_ENABLE_API_DOCS=false` to disable the HTML docs UI while keeping the API active)

Every REST mutation generates canonical `OpEnvelope` domain operations and commits through the sync engine so ACL checks, actor attribution, op-log persistence, webhooks, and live WebSocket/SSE fan-out apply uniformly.

---

## Authentication: Scoped Personal Access Tokens (PATs)

Create least-privilege PATs in the Web UI (**Settings -> API Tokens**) or via `POST /api/v1/tokens`:

```bash
curl -fsS -X POST https://tasks.example.com/api/v1/tokens \
  -H "Content-Type: application/json" \
  -b cookies.txt \
  -H "Origin: https://tasks.example.com" \
  -d '{
    "name": "cli-workstation",
    "scopes": ["read", "capture_inbox", "write_tasks"]
  }'
```

The plaintext `od_pat_...` secret is returned **once**; only its SHA-256 digest is stored on the server. Authenticate API requests with:

```text
Authorization: Bearer od_pat_<token>
```

### Available Scopes

| Scope | Permissions |
| --- | --- |
| `read` | Read tasks, smart views, projects, areas, tags, search, and calendar events |
| `capture_inbox` | Capture tasks into Inbox only (`POST /api/v1/inbox/capture`) |
| `write_tasks` | Create, update, schedule, move, complete, reopen, and soft-trash tasks/projects/areas |
| `sync` | Push and pull sync op-log batches (`/api/v1/sync/*`) |
| `mcp` | Access `/mcp` Streamable HTTP endpoint (enforces `ActorType::Agent` + no hard deletes) |
| `webhooks` | Manage outbound webhook endpoints and deliveries |
| `admin` | Administrative access |

---

## Idempotency & Rate Limiting

### `Idempotency-Key` Header

Mutating REST endpoints accept an optional `Idempotency-Key` header (e.g., a client-generated UUID) so retries from scripts, cron jobs, or mobile shortcuts never create duplicate tasks:

```bash
curl -fsS -X POST https://tasks.example.com/api/v1/inbox/capture \
  -H "Authorization: Bearer ${OPENDING_TOKEN}" \
  -H "Content-Type: application/json" \
  -H "Idempotency-Key: 0195c1e2-6d3a-7b41-a210-1b2c3d4e5f60" \
  -d '{
    "title": "Submit quarterly tax report #finance ~30m tomorrow",
    "source_url": "https://portal.example.com/tax",
    "checklist": ["Download PDF", "Verify totals"]
  }'
```

### Token-Bucket Rate Limits

Every `/api/v1/*` response includes standard rate-limit headers:

- `X-RateLimit-Limit`
- `X-RateLimit-Remaining`
- `X-RateLimit-Reset` (Unix epoch seconds)

When exceeded, the server responds with `429 Too Many Requests` and `Retry-After`. Configure thresholds via environment variables:

| Variable | Default | Purpose |
| --- | --- | --- |
| `OPENDING_API_RATE_LIMIT_PAT` | `300` | Requests per window per Personal Access Token |
| `OPENDING_API_RATE_LIMIT_IP` | `600` | Requests per window per client IP (cookie / anonymous) |
| `OPENDING_API_RATE_LIMIT_WINDOW_SECS` | `60` | Token-bucket refill window duration in seconds |

---

## Key REST Endpoints

| Endpoint | Method | Description |
| --- | --- | --- |
| `/api/v1/inbox/capture` | `POST` | Quick capture with shorthand parsing (`#tag`, `~15m`, `@project`, natural dates), notes, checklist, and `source_url` |
| `/api/v1/views/{view}` | `GET` | Evaluate smart view: `inbox`, `today`, `upcoming`, `anytime`, `someday`, `logbook`, `trash` |
| `/api/v1/tasks/{id}/complete` | `POST` | Mark task completed |
| `/api/v1/tasks/{id}/reopen` | `POST` | Reopen a completed or canceled task |
| `/api/v1/tasks/{id}/move` | `POST` | Move task between Inbox, Project, Area, or Heading |
| `/api/v1/tasks/{id}/plan` | `PUT` | Update your Personal Today Overlay plan for a task |
| `/api/v1/search` | `GET` | Full-text and filtered search across authorized workspace items |

---

## `opending` CLI Usage

### 1. Authenticate (`opending login`)

Store your server URL and PAT in `~/.config/opending/cli.json` (override path via `OPENDING_CLI_CONFIG`, or bypass stored config with `OPENDING_SERVER_URL` and `OPENDING_TOKEN`):

```bash
opending login --server https://tasks.example.com --token "od_pat_..."
```

### 2. Capture to Inbox (`opending inbox`)

Pass items as arguments or pipe directly from stdin (one task per line by default, or `--single` to use line 1 as title and remaining lines as notes):

```bash
# Positional arguments
opending inbox "Renew TLS wildcard cert #ops tomorrow"

# Unix pipe — each non-empty line becomes an Inbox task
printf 'Audit backup logs #ops\nOrder standing desk mat #home\n' | opending inbox

# Single task from stdin (line 1 = title, rest = Markdown notes)
cat release-checklist.txt | opending inbox --single --json
```

### 3. List Smart Views (`opending ls`)

Supported views: `inbox`, `today`, `upcoming`, `anytime`, `someday`, `logbook`, `trash`.

```bash
opending ls today
opending ls inbox --json | jq '.tasks[].title'
```

### 4. Complete a Task (`opending done`)

```bash
opending done 0195c1e2-6d3a-7b41-a210-1b2c3d4e5f60
opending done 0195c1e2-6d3a-7b41-a210-1b2c3d4e5f60 --json
```

All commands accept `--server <URL>`, `--token <PAT>`, and `--json` for scripting.
