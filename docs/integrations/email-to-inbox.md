# Email-to-Inbox Ingestion

Forward emails directly into your OpenDing Inbox **without opening SMTP port 25** using either an authenticated Inbound HTTP Webhook (ideal for Cloudflare Email Workers, Postmark, Mailgun, or Postal) or background **IMAP TLS IDLE/polling**.

---

## Security, Sanitization & Deduplication

- **Secret slug auth**: Inbound HTTP webhooks post to `/api/v1/inbound/email/{user_secret_slug}` where `user_secret_slug` (`od_eml_...`, 192 bits of entropy) is stored only as a SHA-256 hash and verified in constant time.
- **Optional HMAC-SHA256 signing**: Supply `X-OpenDing-Email-Signature` signed over the raw HTTP request body using your encrypted webhook secret.
- **Sender allowlist**: Restrict ingestion to specific sender emails (`alice@example.com`) or domains (`@example.com`).
- **XSS & size guards**: HTML bodies are sanitized to safe Markdown, quoted replies/signatures are stripped, and payloads are capped at **1 MiB raw / 64 KiB body**.
- **Capture tokens & subject cleanup**: Automatically strips `Re:` / `Fwd:` prefixes and optionally parses shorthand tokens (`#tag`, `~15m`, `@project`, dates) from the subject line.
- **`Message-ID` deduplication**: Every ingested email's RFC 5322 `Message-ID` (or deterministic fallback hash) is persisted in the deduplication store (`OPENDING_EMAIL_INGEST_DB_PATH`) so webhook retries or IMAP reconnects never create duplicate tasks.

---

## Method 1: Zero-Port-25 Inbound HTTP Webhook

### 1. Provision or Rotate Your Secret Webhook URL

Call `POST /api/v1/integrations/email/rotate` (or generate in **Settings -> Integrations -> Email-to-Inbox**):

```bash
curl -fsS -X POST https://tasks.example.com/api/v1/integrations/email/rotate \
  -H "Authorization: Bearer ${OPENDING_TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{ "label": "Personal Inbox", "rotate_webhook_secret": true }'
```

Save `secret_slug`, `webhook_url`, and (if requested) `webhook_secret` immediately — they are returned **once** and masked on subsequent `GET /api/v1/integrations/email` calls.

### 2. Supported Inbound Formats

`POST /api/v1/inbound/email/{user_secret_slug}` accepts:

- **JSON (`application/json`)**: Cloudflare Email Workers, Postmark, or generic `{ "from", "subject", "text", "html", "message_id" }`
- **Raw RFC 822 / `.eml` (`message/rfc822`)**
- **Multipart form (`multipart/form-data`)**: Mailgun and Postal inbound routes

Quick test with `curl`:

```bash
curl -fsS -X POST "https://tasks.example.com/api/v1/inbound/email/${SECRET_SLUG}" \
  -H "Content-Type: application/json" \
  -d '{
    "from": "alice@example.com",
    "subject": "Re: Renew domain registration #ops tomorrow",
    "text": "Please renew before Friday.",
    "message_id": "<renew-2026-01@example.com>"
  }'
```

Response (`201 Created` on first ingest, `200 OK` with `"status": "duplicate", "deduplicated": true` on retry):

```json
{
  "status": "ingested",
  "task_id": "0195c1e2-6d3a-7b41-a210-1b2c3d4e5f60",
  "deduplicated": false,
  "latest_seq": 42
}
```

### 3. Cloudflare Email Worker Recipe

In Cloudflare Dashboard (**Email -> Email Routing -> Email Workers**), create a Worker bound to an address such as `inbox@yourdomain.com`, set Worker secrets `INBOUND_WEBHOOK_URL` and (optionally) `EMAIL_HMAC_SECRET`, and deploy:

```javascript
export default {
  async email(message, env, ctx) {
    const rawEmail = await new Response(message.raw).arrayBuffer();
    const headers = {
      "Content-Type": "message/rfc822",
    };

    if (env.EMAIL_HMAC_SECRET) {
      const key = await crypto.subtle.importKey(
        "raw",
        new TextEncoder().encode(env.EMAIL_HMAC_SECRET),
        { name: "HMAC", hash: "SHA-256" },
        false,
        ["sign"]
      );
      const sig = await crypto.subtle.sign("HMAC", key, rawEmail);
      const hex = [...new Uint8Array(sig)]
        .map((b) => b.toString(16).padStart(2, "0"))
        .join("");
      headers["X-OpenDing-Email-Signature"] = `sha256=${hex}`;
    }

    const res = await fetch(env.INBOUND_WEBHOOK_URL, {
      method: "POST",
      headers,
      body: rawEmail,
    });

    if (!res.ok) {
      message.setReject(`OpenDing ingest failed: HTTP ${res.status}`);
    }
  },
};
```

---

## Method 2: IMAP TLS IDLE & Polling

If you prefer forwarding to a dedicated mailbox (Fastmail, Proton Bridge on LAN, Dovecot, Gmail app password, Migadu), configure IMAP TLS (default port `993`) via `PUT /api/v1/integrations/email/settings` or the Web UI:

```bash
curl -fsS -X PUT https://tasks.example.com/api/v1/integrations/email/settings \
  -H "Authorization: Bearer ${OPENDING_TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{
    "enabled": true,
    "sender_allowlist": ["alice@example.com", "@company.example"],
    "strip_reply_forward_prefixes": true,
    "parse_capture_tokens": true,
    "imap": {
      "enabled": true,
      "host": "imap.fastmail.com",
      "port": 993,
      "username": "tasks@example.com",
      "password": "app-specific-password",
      "folder": "INBOX",
      "archive_folder": "Archive",
      "plus_address_filter": "+opending",
      "poll_interval_secs": 60,
      "use_idle": true
    }
  }'
```

Key IMAP behaviors:

- **Encrypted at rest**: `imap.password` is encrypted with AES-256-GCM using a key derived from `OPENDING_SECRET_KEY` (HKDF-SHA256) and is **never** returned in any `GET` or `PUT` response (`has_password: true` is shown instead).
- **IDLE + polling**: Uses IMAP `IDLE` (`use_idle: true`) with automatic reconnect and fallback polling (`poll_interval_secs` clamped to `15..=900`).
- **Archiving & filtering**: Optionally filters by recipient plus-address (`plus_address_filter`) and moves processed emails to `archive_folder`.
- **LAN IMAP servers**: Connections to private LAN IMAP hosts (such as a local Dovecot or Proton Bridge) require `OPENDING_ALLOW_PRIVATE_WEBHOOKS=true` due to OpenDing's SSRF guard.
- **Auxiliary store path**: Override the dedup/IMAP state SQLite path via `OPENDING_EMAIL_INGEST_DB_PATH` (explicitly set in `deploy/compose.postgres.yml`).
