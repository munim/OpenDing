# Outbound Webhooks, n8n & Home Assistant

OpenDing pushes signed JSON event payloads to your automation endpoints with persistent delivery queues, exponential backoff retries, circuit breaking, and DNS-pinned SSRF protection.

---

## Subscribable Event Types (8 Events)

Every webhook subscribes to one or more of the following 8 canonical events (plus `webhook.test`, emitted when clicking **Test** or calling `POST /api/v1/webhooks/{id}/test`):

| Event | Trigger |
| --- | --- |
| `task.created` | A new task is created |
| `task.updated` | Task title, notes, schedule, deadline, effort, parent, or restore state changes |
| `task.completed` | A task is marked completed |
| `task.reopened` | A completed or canceled task is reopened |
| `task.trashed` | A task is soft-deleted into Trash |
| `project.created` | A project is created (directly or converted from a task) |
| `project.completed` | A project is marked completed |
| `share.member_added` | A collaborator accepts an invite to a shared Area or Project |

### Payload Envelope

```json
{
  "id": "0195c1e2-6d3a-7b41-a210-1b2c3d4e5f60",
  "event": "task.completed",
  "timestamp": 1764300000000,
  "actor_id": "0195c1e2-0000-7000-8000-000000000001",
  "actor_type": "human",
  "data": {
    "task_id": "0195c1e2-6d3a-7b41-a210-1b2c3d4e5f61"
  }
}
```

---

## Management API (`/api/v1/webhooks`)

Requires a session or PAT with the `webhooks` (or `admin`) scope:

| Endpoint | Method | Purpose |
| --- | --- | --- |
| `/api/v1/webhooks` | `GET`, `POST` | List webhooks (secrets masked as `whsec_••••••••`) or create a new webhook (returns `whsec_...` once) |
| `/api/v1/webhooks/{id}` | `PATCH`, `DELETE` | Update URL, events, enabled state, or delete webhook |
| `/api/v1/webhooks/{id}/rotate-secret` | `POST` | Generate a new `whsec_...` signing secret (returned once) |
| `/api/v1/webhooks/{id}/test` | `POST` | Send an immediate signed `webhook.test` ping |
| `/api/v1/webhooks/{id}/deliveries` | `GET` | Inspect recent delivery attempts (up to 50, newest first) |
| `/api/v1/webhooks/{id}/redeliver/{delivery_id}` | `POST` | Re-queue a failed delivery attempt |

Signing secrets are encrypted at rest with AES-256-GCM using `OPENDING_SECRET_KEY`.

---

## HMAC-SHA256 Signature Verification

Every outbound delivery includes four headers:

- `X-OpenDing-Event`: event name (e.g., `task.completed`)
- `X-OpenDing-Delivery-Id`: unique UUID for idempotent receiver processing
- `X-OpenDing-Timestamp`: Unix epoch seconds when signed
- `X-OpenDing-Signature-256`: `sha256=<hex>` computed over **`"{timestamp}.{raw_body}"`** using HMAC-SHA256 with your `whsec_...` signing secret

### Node.js Verification Example

```javascript
import crypto from "node:crypto";

export function verifyOpenDingWebhook({ secret, timestamp, signature, rawBody }) {
  // Reject stale timestamps (> 5 minutes) to prevent replay attacks
  const ageSecs = Math.abs(Math.floor(Date.now() / 1000) - Number(timestamp));
  if (!Number.isFinite(ageSecs) || ageSecs > 300) {
    return false;
  }

  const expected =
    "sha256=" +
    crypto
      .createHmac("sha256", secret)
      .update(`${timestamp}.`)
      .update(rawBody)
      .digest("hex");

  const sigBuf = Buffer.from(signature ?? "", "utf8");
  const expBuf = Buffer.from(expected, "utf8");
  return sigBuf.length === expBuf.length && crypto.timingSafeEqual(sigBuf, expBuf);
}
```

### Python Verification Example

```python
import hashlib, hmac, time

def verify_opending_webhook(secret: str, timestamp: str, signature: str, raw_body: bytes) -> bool:
    if abs(int(time.time()) - int(timestamp)) > 300:
        return False
    digest = hmac.new(
        secret.encode("utf-8"),
        f"{timestamp}.".encode("utf-8") + raw_body,
        hashlib.sha256,
    ).hexdigest()
    return hmac.compare_digest(signature, f"sha256={digest}")
```

---

## Retries, Circuit Breaker & LAN SSRF Policy

- **Request timeout**: `10 s` per delivery attempt; up to `8` concurrent outbound deliveries.
- **Persistent exponential backoff**: Failed deliveries (network error or non-2xx response) retry up to **5 attempts** on the schedule: **`30 s` -> `2 m` -> `10 m` -> `1 h` -> `4 h`**.
- **Circuit breaker**: After **25 consecutive failures**, the endpoint is automatically paused to protect both OpenDing and the receiver. Fix the target and re-enable via `PATCH /api/v1/webhooks/{id}` or redeliver failed items via `/redeliver/{delivery_id}`.
- **Private LAN targets**: Outbound requests to loopback or RFC 1918 LAN addresses (e.g., local n8n or Home Assistant containers) are blocked by default for SSRF safety. Set `OPENDING_ALLOW_PRIVATE_WEBHOOKS=true` on the OpenDing server to allow private LAN targets while keeping cloud metadata (`169.254.0.0/16`, `fe80::/10`) blocked.

---

## Recipe 1: n8n Automation

1. Add a **Webhook** trigger node in n8n (`HTTP Method: POST`, `Raw Body: enabled`).
2. Register the n8n Production Webhook URL in OpenDing (**Settings -> Integrations -> Webhooks**) subscribing to `task.completed` and `task.created`.
3. Immediately after the Webhook node, add a **Code** node verifying `X-OpenDing-Signature-256` against `X-OpenDing-Timestamp` + raw body using your stored `whsec_...` credential (rejecting requests with invalid signatures).
4. Branch on `{{$json.body.event}}` (for example, post completed tasks to Matrix/Slack or log completed projects to a Notion/Obsidian archive).

---

## Recipe 2: Home Assistant

Trigger Home Assistant automations when a task is created or completed (for example, flashing a desk lamp or announcing reminders):

1. In Home Assistant `automations.yaml`, create a Webhook trigger (set `OPENDING_ALLOW_PRIVATE_WEBHOOKS=true` if Home Assistant runs on your LAN):
   ```yaml
   alias: "OpenDing Task Completed Notification"
   trigger:
     - platform: webhook
       webhook_id: "opending_task_events_replace_with_random_id"
       allowed_methods:
         - POST
       local_only: true
   condition:
     - condition: template
       value_template: "{{ trigger.json.event == 'task.completed' }}"
   action:
     - service: notify.mobile_app_phone
       data:
         title: "Task Completed"
         message: "Completed task {{ trigger.json.data.task_id }}"
   ```
2. Register `http://homeassistant.local:8123/api/webhook/opending_task_events_replace_with_random_id` in OpenDing with event `task.completed` and verify delivery via **Test Ping**.

> **Tip**: Because Home Assistant's native webhook trigger does not verify custom HMAC headers directly, either terminate through a lightweight proxy/AppDaemon/n8n verifier or keep the Home Assistant webhook strictly `local_only: true` with a high-entropy `webhook_id`.
