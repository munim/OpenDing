# Built-in MCP Server for AI Agents

OpenDing embeds a native **Model Context Protocol (MCP)** Streamable HTTP (`2025-03-26`) server directly at `/mcp` — zero sidecar processes required. AI coding and productivity assistants (OpenCode, Claude Desktop, Cursor, custom agents) can read your Today/Inbox views, capture tasks, and triage schedules under strict least-privilege PAT scopes and non-destructive guardrails.

---

## Endpoint & Transport

- **`POST /mcp`**: JSON-RPC 2.0 requests (`initialize`, `ping`, `tools/list`, `tools/call`, `resources/list`, `resources/read`) and notifications (`notifications/initialized` -> `202 Accepted`).
- **`GET /mcp`**: Optional Server-Sent Events stream when `Accept: text/event-stream` is sent (`405 Method Not Allowed` with `Allow: POST` otherwise).

---

## Scoped PAT Authentication & Safety Guardrails

`/mcp` **strictly requires a Bearer Personal Access Token carrying the `mcp` scope** (browser cookies are rejected with `403 Forbidden`). Combine `mcp` with only the data scopes you want the agent to exercise:

| PAT Scopes | Exposed MCP Tools | Exposed MCP Resources |
| --- | --- | --- |
| `["mcp", "capture_inbox"]` | `capture_to_inbox` only (write-only capture) | None |
| `["mcp", "read"]` | `list_view`, `get_task`, `list_projects_and_areas`, `search_tasks` | `opending://views/today`, `opending://views/inbox`, `opending://projects`, `opending://tags` |
| `["mcp", "read", "capture_inbox"]` | Read tools + `capture_to_inbox` | All 4 read resources |
| `["mcp", "read", "write_tasks"]` | All read tools + `capture_to_inbox`, `update_task`, `schedule_task`, `move_task`, `complete_task`, `trash_task`, `manage_checklist`, `create_project` | All 4 read resources |

### Hardcoded AI Safety Invariants

1. **Mandatory `ActorType::Agent` attribution**: Every operation committed through `/mcp` is permanently tagged as `actor_type: "agent"` in the sync op-log and outbound webhooks so you can audit agent changes cleanly.
2. **Absolute hard-delete prohibition**: `forbid_hard_delete = true` is enforced unconditionally on every `/mcp` call. `PurgeTrashed` and any purge/hard-delete/empty-trash tool invocation are rejected with `hard_delete_forbidden`. Agents can only move items to Trash (`trash_task`), keeping them recoverable.
3. **Zero privilege escalation**: Token creation/revocation, user administration, and sharing/ACL changes are never exposed over MCP and are explicitly blocked.

---

## Minting a Dedicated Agent PAT

Create a scoped token via **Settings -> API Tokens** or `POST /api/v1/tokens`:

```bash
curl -fsS -X POST https://tasks.example.com/api/v1/tokens \
  -H "Content-Type: application/json" \
  -b cookies.txt \
  -H "Origin: https://tasks.example.com" \
  -d '{
    "name": "opencode-agent",
    "scopes": ["mcp", "read", "capture_inbox", "write_tasks"]
  }'
```

---

## Client Configuration Examples

### OpenCode (`opencode.json`)

Add OpenDing as a remote MCP server in your project or global `~/.config/opencode/opencode.json`:

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "opending": {
      "type": "remote",
      "url": "https://tasks.example.com/mcp",
      "headers": {
        "Authorization": "Bearer {env:OPENDING_TOKEN}"
      },
      "enabled": true
    }
  }
}
```

Export `OPENDING_TOKEN=od_pat_...` in your shell environment before starting OpenCode.

### Claude Desktop (`claude_desktop_config.json`)

For desktop clients using stdio MCP bridges (such as `mcp-remote`) against Streamable HTTP endpoints:

```json
{
  "mcpServers": {
    "opending": {
      "command": "npx",
      "args": [
        "-y",
        "mcp-remote",
        "https://tasks.example.com/mcp",
        "--header",
        "Authorization: Bearer ${OPENDING_TOKEN}"
      ],
      "env": {
        "OPENDING_TOKEN": "od_pat_replace_with_scoped_mcp_token"
      }
    }
  }
}
```

---

## Quick Smoke Test with `curl`

Verify handshake, dynamic scope filtering, and capture:

```bash
# 1. Initialize
curl -fsS -X POST https://tasks.example.com/mcp \
  -H "Authorization: Bearer ${OPENDING_TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}'

# 2. List tools permitted by your PAT scopes
curl -fsS -X POST https://tasks.example.com/mcp \
  -H "Authorization: Bearer ${OPENDING_TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}'

# 3. Capture a task to Inbox as ActorType::Agent
curl -fsS -X POST https://tasks.example.com/mcp \
  -H "Authorization: Bearer ${OPENDING_TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{
    "jsonrpc": "2.0",
    "id": 3,
    "method": "tools/call",
    "params": {
      "name": "capture_to_inbox",
      "arguments": {
        "title": "Review Q4 architecture RFC #eng tomorrow"
      }
    }
  }'
```
