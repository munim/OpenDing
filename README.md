# OpenDing

OpenDing is an open-source, local-first personal and shared task planner built around a shared pure-Rust domain and sync core.

## Workspace Layout

```text
crates/
  opending-core/      Pure-Rust domain model, validation, and op-log sync engine (WASM-compatible)
  opending-wasm/      WebAssembly bindings for opending-core (web/PWA client)
  opending-server/    Single-binary Axum sync and API server (SQLite default, optional PostgreSQL)
  opending-desktop/   Desktop client host linking opending-core natively
  opending-cli/       Command-line interface (`opending`) linking opending-core natively
apps/
  web/                Svelte 5 + Vite + TypeScript web/PWA client
  clipper/            Browser clipper extension
contracts/            Shared OpenAPI, sync, and webhook contracts
docs/adr/             Architecture Decision Records
```

## Architecture & Domain Reference

- [Domain Glossary](GLOSSARY.md)
- [ADR 0001: Shared Rust Core and WASM](docs/adr/0001-rust-shared-core-and-wasm.md)
- [ADR 0002: Pruned v62 UX Direction](docs/adr/0002-pruned-v62-ux-direction.md)
- [ADR 0003: Personal Today Overlay & Sharing](docs/adr/0003-personal-today-overlay-sharing.md)
- [ADR 0004: Op-Log & Field-Level Merge Sync](docs/adr/0004-oplog-field-merge-sync.md)
- [ADR 0005: SQLite Default & Optional PostgreSQL](docs/adr/0005-sqlite-default-optional-postgres.md)
- [ADR 0006: v1 Integrations & External Reference Boundary](docs/adr/0006-v1-integrations-and-external-ref-boundary.md)

## Development

### Prerequisites

- Rust stable toolchain with `clippy`, `rustfmt`, and `wasm32-unknown-unknown` target (declared in `rust-toolchain.toml`)
- Node.js 22+ and `pnpm`

### Common Commands

```bash
# Rust checks and tests
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo check -p opending-wasm --target wasm32-unknown-unknown

# Frontend / workspace scripts
pnpm lint
pnpm typecheck
```

## License

Dual-licensed under either of:

- [MIT License](LICENSE-MIT)
- [Apache License, Version 2.0](LICENSE-APACHE)

at your option.
