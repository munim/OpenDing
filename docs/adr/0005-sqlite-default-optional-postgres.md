# ADR 0005: SQLite Default with Optional PostgreSQL Backend

- **Status**: Accepted
- **Date**: 2026-11-27

## Context

Self-hosting a personal or small-team task planner should require zero external infrastructure: a single binary and one data directory. At the same time, larger teams or managed deployments may prefer PostgreSQL for operational tooling, replication, and existing backup pipelines.

## Decision

1. **Single-binary Axum server (`opending-server`)**: Ships as a single self-contained binary exposing sync, REST, realtime push, and integration endpoints.
2. **SQLite WAL as the default storage engine**:
   - Enabled with Write-Ahead Logging (WAL), foreign keys, and busy timeouts for safe concurrent reads and serialized writes.
   - Supports online hot backups via SQLite `VACUUM INTO` without stopping the server or corrupting live state.
3. **Optional PostgreSQL backend behind a storage port**:
   - Server domain services depend on an async repository/storage trait boundary (`async-trait`), allowing SQLite and PostgreSQL adapters (`sqlx`) to share identical behavioral contract tests.

## Consequences

- Zero-config self-hosting works out of the box with minimal memory footprint and trivial single-file backups.
- Storage queries must avoid vendor-specific SQL leaks outside backend-specific adapter modules.
- Contract tests run against SQLite by default and can target PostgreSQL in integration suites to verify parity.
