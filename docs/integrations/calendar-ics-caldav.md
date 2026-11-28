# Calendar Integration (External `.ics` / CalDAV & Outbound `.ics` Feed)

OpenDing integrates read-only external calendars into your Today and Upcoming views while also offering a revocable, privacy-first outbound `.ics` subscription feed for Apple Calendar, Google Calendar, Thunderbird, or Fastmail.

---

## Inbound Read-Only External Calendars (`.ics` & CalDAV)

External calendar events are cached in OpenDing's read-only calendar store (`OPENDING_CALENDAR_DB_PATH`) and displayed in your daily agenda without ever mutating external calendars.

### Configure a Feed

Add an `.ics` subscription URL or a CalDAV calendar collection via **Settings -> Integrations -> Calendars** or `POST /api/v1/calendar/feeds`:

```bash
# Public or secret HTTPS .ics feed
curl -fsS -X POST https://tasks.example.com/api/v1/calendar/feeds \
  -H "Authorization: Bearer ${OPENDING_TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{
    "name": "Work Calendar",
    "kind": "ics",
    "url": "https://calendar.example.com/feeds/work.ics",
    "color": "#3b82f6",
    "enabled": true
  }'

# CalDAV collection (credentials encrypted at rest with OPENDING_SECRET_KEY)
curl -fsS -X POST https://tasks.example.com/api/v1/calendar/feeds \
  -H "Authorization: Bearer ${OPENDING_TOKEN}" \
  -H "Content-Type: application/json" \
  -d '{
    "name": "Personal CalDAV",
    "kind": "caldav",
    "url": "https://dav.example.com/calendars/alice/personal/",
    "color": "#10b981",
    "caldav_username": "alice@example.com",
    "caldav_password": "app-specific-password"
  }'
```

### Management & Query Endpoints

| Endpoint | Method | Purpose |
| --- | --- | --- |
| `/api/v1/calendar/feeds` | `GET`, `POST` | List or create inbound `.ics`/CalDAV feeds (passwords are never returned) |
| `/api/v1/calendar/feeds/{id}` | `PATCH`, `DELETE` | Update name/color/credentials/enabled state or remove feed |
| `/api/v1/calendar/feeds/{id}/refresh` | `POST` | Force an immediate refresh (honors HTTP `ETag` / `304 Not Modified`) |
| `/api/v1/calendar/events?from=YYYY-MM-DD&to=YYYY-MM-DD` | `GET` | Query cached agenda events overlapping `[from ..= to]` (defaults to today through +7 days) |

### Polling, Security & Environment Variables

- **`OPENDING_CALENDAR_POLL_INTERVAL_SECS`**: Background refresh interval in seconds (default `900` = 15 minutes).
- **`OPENDING_CALENDAR_DB_PATH`**: Optional SQLite path override for the cached calendar events & feed state store (explicitly set in `deploy/compose.postgres.yml`).
- **`OPENDING_SECRET_KEY`**: Derives the AES-256-GCM key used to encrypt `caldav_password` at rest.
- **HTTPS & SSRF protection**: Remote feeds must use `https://` and pass DNS-pinned SSRF checks by default. To sync with a LAN-only Radicale/Baikal/Nextcloud CalDAV server or plain HTTP local feed, explicitly set `OPENDING_ALLOW_PRIVATE_WEBHOOKS=true`.

---

## Outbound Revocable `.ics` Feed

Subscribe to your scheduled OpenDing tasks and hard deadlines in any RFC 5545 calendar client.

### Privacy-First Defaults

- **`include_notes: false`** by default — task `DESCRIPTION` notes are omitted so private details do not leak into shared or cached calendar clients unless you explicitly opt in.
- **`scope: "scheduled_and_deadlines"`** by default (or restrict to `"deadlines_only"`).
- **Revocable 256-bit secret token**: Stored only as a SHA-256 digest and verified in constant time; rotating the token immediately invalidates the old URL (`404 Not Found`).
- **RFC 5545 compliance**: CRLF line endings, 75-octet UTF-8-safe folding, stable `UID:<task_id>@opending`, strong `ETag` (`If-None-Match` -> `304 Not Modified`), and `Cache-Control: private, max-age=300`.

### Provision, Customize & Subscribe

1. **Generate or rotate your secret feed URL**:
   ```bash
   curl -fsS -X POST https://tasks.example.com/api/v1/calendar/outbound/rotate \
     -H "Authorization: Bearer ${OPENDING_TOKEN}"
   ```
   Response includes `token` and `feed_url` (`https://tasks.example.com/api/v1/calendar/feed/<token>.ics`, served on `GET /api/v1/calendar/feed/{token}` without requiring cookies or PAT headers).
2. **Adjust privacy or scope settings**:
   ```bash
   curl -fsS -X PATCH https://tasks.example.com/api/v1/calendar/outbound \
     -H "Authorization: Bearer ${OPENDING_TOKEN}" \
     -H "Content-Type: application/json" \
     -d '{ "enabled": true, "scope": "deadlines_only", "include_notes": false }'
   ```
3. **Check current status**:
   ```bash
   curl -fsS https://tasks.example.com/api/v1/calendar/outbound \
     -H "Authorization: Bearer ${OPENDING_TOKEN}"
   ```
4. **Subscribe in your calendar app**: Paste `feed_url` into Apple Calendar (**File -> New Calendar Subscription**), Google Calendar (**Other calendars -> From URL**), or Thunderbird.
