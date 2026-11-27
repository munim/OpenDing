# ADR 0002: Pruned v62 UX Direction

- **Status**: Accepted
- **Date**: 2026-11-27

## Context

Task managers fail daily trust when visual chrome, dense dashboards, or inconsistent iconography compete with the user's actual work. OpenDing needs a responsive, keyboard-first web and PWA experience that feels calm, legible, and fast on both desktop and mobile viewports.

## Decision

1. **Frontend stack**: `apps/web` uses Svelte 5, Vite, and strict TypeScript, communicating with `opending-wasm` for domain logic and IndexedDB for local persistence.
2. **Pruned v62 visual craft**:
   - Two calibrated themes: **Calm Paper** (light) and **Graphite Dark** (dark), relying on subtle tonal hierarchy rather than heavy borders or drop shadows.
   - **Monochrome SVG icon kit** designed in-house with consistent stroke weights; **zero emojis as structural UI chrome**.
   - **Flush-left spine grid** aligning checkboxes, headings, and task titles along a strict vertical rhythm for effortless scanning.
   - **780px mobile-first breakpoint** transitioning cleanly between single-pane mobile navigation and desktop sidebar + workspace layout.
   - **Borderless Quick Entry** allowing instant, low-friction task capture with keyboard shortcuts and inline metadata scheduling.

## Consequences

- UI components stay lightweight, accessible, and fast to render with minimal bundle overhead.
- Design reviews reject decorative chrome, emoji icons, and misaligned indentation early.
- All icons and visual assets are original to OpenDing with clear open-source licensing.
