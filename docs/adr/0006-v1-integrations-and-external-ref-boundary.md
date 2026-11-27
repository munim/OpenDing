# ADR 0006: v1 Integrations and External Reference Boundary

- **Status**: Accepted
- **Date**: 2026-11-27

## Context

Users expect their task planner to connect smoothly with email, calendars, scripts, automations, and AI tools without bloating the core domain model with third-party schemas or unsafe destructive actions.

## Decision

1. **v1 native integration surface**:
   - **Authoritative reminders**: Server-backed reminder scheduling and delivery state synchronized across devices.
   - **OpenAPI REST API & scoped Personal Access Tokens (PATs)**: Versioned HTTP contracts in `contracts/` with least-privilege token scopes.
   - **Email-to-Inbox**: Capture tasks into Inbox via IMAP polling or inbound webhook adapters.
   - **Calendar interop**: Read-only ICS/CalDAV subscription ingestion alongside outbound `.ics` feed generation.
   - **HMAC-signed webhooks**: Outbound event notifications signed with per-endpoint secrets for automation pipelines.
   - **Trash-only scoped MCP server**: Model Context Protocol server exposing scoped tools that never permanently purge data (deletions route exclusively to recoverable Trash).
   - **Import / Export**: Portable JSON and Markdown import/export for data ownership and migration.
2. **v1.1 pluggable connectors behind `external_refs`**:
   - Third-party bidirectional connectors (issue trackers, ticket systems, chat tools) remain decoupled from core tables behind a typed `external_refs` boundary (`provider`, `external_id`, `url`, `sync_mode`, `metadata`).
   - Connectors default to **link-first** semantics (creating an OpenDing task linked to the external artifact) with **opt-in two-way completion** sync.

## Consequences

- Core task entities stay clean, fast, and independent of external provider APIs.
- AI and automation integrations remain safe by construction via scoped PATs, HMAC verification, and Trash-only MCP semantics.
- Adding future connectors in v1.1 requires no schema changes to core `Task`, `Project`, or `Area` records.
