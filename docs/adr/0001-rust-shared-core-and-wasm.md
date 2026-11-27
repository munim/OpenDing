# ADR 0001: Shared Pure-Rust Core and WASM Target

- **Status**: Accepted
- **Date**: 2026-11-27

## Context

OpenDing targets Web/PWA, Desktop, CLI, and a self-hostable Server. Implementing domain invariants, recurrence expansion, view filtering, tag inheritance, and conflict-resolution merge rules separately in TypeScript and Rust would guarantee behavioral drift and double maintenance cost.

Additionally, browser environments frequently run without Cross-Origin Opener Policy (COOP) / Cross-Origin Embedder Policy (COEP) headers (for example behind reverse proxies or embedded contexts), which rules out requiring `SharedArrayBuffer` or OPFS synchronous SQLite workers as a hard web prerequisite.

## Decision

1. **`opending-core` is the single source of truth** for domain entities, validation, view queries, recurrence logic, lexorank ordering, and op-log merge semantics. It is pure Rust with zero runtime dependency on `tokio`, filesystem I/O, or OS-specific APIs, so it compiles cleanly to both native targets and `wasm32-unknown-unknown`.
2. **`opending-wasm` wraps `opending-core`** via `wasm-bindgen` (`cdylib` + `rlib`) for the Web/PWA client (`apps/web`). Persistent browser storage uses IndexedDB behind an adapter layer, avoiding any COOP/COEP or `SharedArrayBuffer` requirement.
3. **`opending-server`, `opending-desktop`, and `opending-cli` link `opending-core` natively**, guaranteeing identical merge, recurrence, and validation semantics across every surface.

## Consequences

- Deterministic domain and sync tests run fast in pure Rust and validate all clients at once.
- Any dependency added to `opending-core` must support `wasm32-unknown-unknown` cleanly.
- Web/PWA deploys anywhere as static assets without special cross-origin isolation headers.
