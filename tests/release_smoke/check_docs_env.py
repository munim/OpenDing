#!/usr/bin/env python3
"""Verify documentation OPENDING_* env var hygiene and dual MIT/Apache-2.0 licensing.

Checks:
1. Every `OPENDING_*` env var referenced in `docs/**/*.md` and `deploy/.env.example`
   exists verbatim in `crates/` (or as a verbatim Compose interpolation variable in
   `deploy/*.yml`). Zero stale or hallucinated env var names are permitted.
2. Dual MIT / Apache-2.0 license files (`LICENSE-MIT`, `LICENSE-APACHE`), root
   workspace `license = "MIT OR Apache-2.0"`, and `license.workspace = true` across
   all 5 Cargo workspace crates.
3. All expected v1.0 release documentation files exist and are non-empty.
"""

from __future__ import annotations

import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]

ENV_VAR_RE = re.compile(r"\bOPENDING_[A-Z0-9_]+\b")
COMPOSE_INTERP_RE = re.compile(r"\$\{(OPENDING_[A-Z0-9_]+)")

# Internal Rust constant identifiers in `crates/` that are not runtime env vars.
INTERNAL_RUST_CONSTANTS = {
    "OPENDING_ICS_PRODID",
    "OPENDING_IMPORT_REMAP_NAMESPACE",
    "OPENDING_OCCURRENCE_NAMESPACE",
    "OPENDING_SECRET_KEY_ENV",
    "OPENDING_SYNC_NAMESPACE",
    "OPENDING_TOTP__",
    "OPENDING_BACKUP_S3_",
}

EXPECTED_CRATES = [
    "crates/opending-core",
    "crates/opending-wasm",
    "crates/opending-server",
    "crates/opending-desktop",
    "crates/opending-cli",
]

EXPECTED_DOCS = [
    "docs/self-hosting/quickstart.md",
    "docs/self-hosting/oidc-sso.md",
    "docs/self-hosting/reverse-proxy.md",
    "docs/self-hosting/backups-and-recovery.md",
    "docs/security/threat-model.md",
    "docs/desktop-wayland-hotkeys.md",
    "docs/integrations/rest-and-cli.md",
    "docs/integrations/email-to-inbox.md",
    "docs/integrations/calendar-ics-caldav.md",
    "docs/integrations/webhooks-n8n-ha.md",
    "docs/integrations/mcp-agents.md",
    "docs/integrations/import-export.md",
]


def collect_rust_env_vars() -> set[str]:
    found: set[str] = set()
    for rs_file in (ROOT / "crates").rglob("*.rs"):
        text = rs_file.read_text(encoding="utf-8", errors="ignore")
        for match in ENV_VAR_RE.findall(text):
            if match.endswith("_") or match in INTERNAL_RUST_CONSTANTS:
                continue
            found.add(match)
    return found


def collect_compose_helper_vars() -> set[str]:
    found: set[str] = set()
    deploy_dir = ROOT / "deploy"
    for yml_file in list(deploy_dir.glob("*.yml")) + list(deploy_dir.glob("*.yaml")):
        text = yml_file.read_text(encoding="utf-8", errors="ignore")
        for match in COMPOSE_INTERP_RE.findall(text):
            found.add(match)
    return found


def check_docs_and_env_example() -> tuple[list[str], int, int]:
    errors: list[str] = []
    rust_vars = collect_rust_env_vars()
    compose_vars = collect_compose_helper_vars()
    allowed_vars = rust_vars | compose_vars

    for rel_path in EXPECTED_DOCS:
        full_path = ROOT / rel_path
        if not full_path.is_file() or full_path.stat().st_size == 0:
            errors.append(f"missing or empty required doc: {rel_path}")

    scan_targets: list[pathlib.Path] = sorted((ROOT / "docs").rglob("*.md"))
    env_example = ROOT / "deploy/.env.example"
    if not env_example.is_file():
        errors.append("missing deploy/.env.example")
    else:
        scan_targets.append(env_example)

    referenced_rust: set[str] = set()
    referenced_compose: set[str] = set()

    for path in scan_targets:
        rel = path.relative_to(ROOT)
        text = path.read_text(encoding="utf-8")
        for line_no, line in enumerate(text.splitlines(), start=1):
            for var in ENV_VAR_RE.findall(line):
                if var in rust_vars:
                    referenced_rust.add(var)
                elif var in compose_vars:
                    referenced_compose.add(var)
                else:
                    errors.append(
                        f"unknown/stale env var '{var}' at {rel}:{line_no} "
                        f"(not found verbatim in crates/ or deploy/*.yml)"
                    )

    return errors, len(referenced_rust), len(referenced_compose)


def check_licenses() -> list[str]:
    errors: list[str] = []

    mit = ROOT / "LICENSE-MIT"
    apache = ROOT / "LICENSE-APACHE"
    if not mit.is_file() or "MIT License" not in mit.read_text(encoding="utf-8"):
        errors.append("LICENSE-MIT missing or invalid")
    if not apache.is_file() or "Apache License" not in apache.read_text(encoding="utf-8"):
        errors.append("LICENSE-APACHE missing or invalid")

    root_toml = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    if 'license = "MIT OR Apache-2.0"' not in root_toml:
        errors.append('root Cargo.toml missing `license = "MIT OR Apache-2.0"`')

    for crate_dir in EXPECTED_CRATES:
        cargo_toml = ROOT / crate_dir / "Cargo.toml"
        if not cargo_toml.is_file():
            errors.append(f"missing workspace crate manifest: {crate_dir}/Cargo.toml")
            continue
        content = cargo_toml.read_text(encoding="utf-8")
        if not re.search(r"^\s*license\.workspace\s*=\s*true\s*$", content, re.MULTILINE):
            errors.append(f"{crate_dir}/Cargo.toml missing `license.workspace = true`")

    return errors


def main() -> int:
    doc_errors, rust_ref_count, compose_ref_count = check_docs_and_env_example()
    license_errors = check_licenses()
    all_errors = doc_errors + license_errors

    if all_errors:
        print("FAILED: Documentation & license hygiene check found errors:", file=sys.stderr)
        for err in all_errors:
            print(f"  - {err}", file=sys.stderr)
        return 1

    print(
        f"PASS: Verified {rust_ref_count} Rust OPENDING_* env vars + "
        f"{compose_ref_count} Compose helper vars across docs/ and deploy/.env.example (0 stale); "
        f"dual MIT/Apache-2.0 licenses verified across all {len(EXPECTED_CRATES)} workspace crates."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
