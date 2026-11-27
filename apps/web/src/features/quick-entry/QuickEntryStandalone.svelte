<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import {
    createEngineClient,
    localTodayIso,
    type EngineClient,
    type ViewSnapshot,
  } from '../../lib/engine';
  import { theme } from '../../lib/ui/theme.svelte';
  import QuickEntry from './QuickEntry.svelte';
  import type { QuickEntryHeadingOption, QuickEntryTagOption } from './types';

  const EMPTY_VIEW: ViewSnapshot = {
    view: 'all',
    tasks: [],
    user_task_plans: [],
    projects: [],
    areas: [],
    counts: {
      inbox: 0,
      today: 0,
      upcoming: 0,
      anytime: 0,
      someday: 0,
      logbook: 0,
      trash: 0,
    },
  };

  let engine = $state<EngineClient | null>(null);
  let snapshot = $state<ViewSnapshot>(EMPTY_VIEW);
  let headings = $state<QuickEntryHeadingOption[]>([]);
  let tags = $state<QuickEntryTagOption[]>([]);
  let todayIso = $state(localTodayIso());
  let initError = $state<string | null>(null);
  let hudKey = $state(0);
  let totalCommitted = $state(0);
  let dismissedCount = $state(0);
  let hudWrapEl = $state<HTMLDivElement | null>(null);

  let unsubscribe: (() => void) | null = null;
  let resizeObserver: ResizeObserver | null = null;

  function reportHudDimensions(width: number, height: number): void {
    const roundedWidth = Math.ceil(width);
    const roundedHeight = Math.ceil(height);
    if (roundedHeight <= 0) return;

    window.dispatchEvent(
      new CustomEvent('opending:quick-entry-resize', {
        detail: { width: roundedWidth, height: roundedHeight },
      }),
    );

    // Safe Tauri HUD height notification guard (no-op in browser/tests)
    if (typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window) {
      const tauri = (
        window as unknown as {
          __TAURI_INTERNALS__?: {
            invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
          };
        }
      ).__TAURI_INTERNALS__;
      void tauri?.invoke?.('quick_entry_resize', {
        width: roundedWidth,
        height: roundedHeight,
      })?.catch(() => undefined);
    }
  }

  async function refreshSnapshot(client: EngineClient): Promise<void> {
    todayIso = localTodayIso();
    const view = await client.queryView({ view: 'all', today: todayIso });
    snapshot = view;

    try {
      const exported = JSON.parse(await client.exportJson()) as {
        headings?: QuickEntryHeadingOption[];
        tags?: QuickEntryTagOption[];
      };
      headings = Array.isArray(exported.headings) ? exported.headings : [];
      tags = Array.isArray(exported.tags) ? exported.tags : [];
    } catch {
      // Keep current headings/tags on parse failure
    }
  }

  function handleStandaloneClose(): void {
    dismissedCount += 1;
    window.dispatchEvent(
      new CustomEvent('opending:quick-entry-close', {
        detail: { committed: totalCommitted, dismissedCount },
      }),
    );

    if (typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window) {
      const tauri = (
        window as unknown as {
          __TAURI_INTERNALS__?: {
            invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
          };
        }
      ).__TAURI_INTERNALS__;
      void tauri?.invoke?.('quick_entry_hide')?.catch(() => undefined);
    }

    // Reset fresh HUD card for next capture in standalone browser preview
    hudKey += 1;
  }

  onMount(async () => {
    // Support explicit ?theme=paper|graphite override while keeping stored theme intact
    const params = new URLSearchParams(window.location.search);
    const paramTheme = params.get('theme');
    if (paramTheme === 'paper' || paramTheme === 'graphite') {
      document.documentElement.dataset.theme = paramTheme;
    } else {
      document.documentElement.dataset.theme = theme.resolved;
    }

    // Transparent document background for native borderless HUD window
    document.documentElement.style.background = 'transparent';
    document.body.style.background = 'transparent';

    if (hudWrapEl && typeof ResizeObserver !== 'undefined') {
      resizeObserver = new ResizeObserver((entries) => {
        for (const entry of entries) {
          const rect = entry.contentRect;
          reportHudDimensions(rect.width, rect.height);
        }
      });
      resizeObserver.observe(hudWrapEl);
    }

    try {
      const client = createEngineClient();
      await client.init();
      engine = client;
      await refreshSnapshot(client);
      unsubscribe = client.subscribe((event) => {
        if (event.type === 'mutation_committed' || event.type === 'snapshot_imported') {
          void refreshSnapshot(client);
        }
      });
    } catch (err) {
      initError = err instanceof Error ? err.message : 'Failed to initialize Quick Entry engine';
    }
  });

  onDestroy(() => {
    resizeObserver?.disconnect();
    resizeObserver = null;
    unsubscribe?.();
    unsubscribe = null;
    void engine?.close();
  });
</script>

<div class="qe-standalone-stage" data-testid="qe-standalone-stage" data-committed={totalCommitted}>
  <div bind:this={hudWrapEl} class="qe-standalone-hud-wrap" data-testid="qe-standalone-wrap">
    {#if initError}
      <div class="qe-standalone-status" role="alert" data-testid="qe-standalone-error">
        {initError}
      </div>
    {:else if engine}
      {#key hudKey}
        <QuickEntry
          mode="standalone-hud"
          {engine}
          {snapshot}
          {todayIso}
          {headings}
          {tags}
          onClose={handleStandaloneClose}
          onCommitted={(count) => {
            totalCommitted += count;
          }}
        />
      {/key}
    {:else}
      <div class="qe-standalone-loading" data-testid="qe-standalone-loading">
        Preparing Quick Entry…
      </div>
    {/if}
  </div>
</div>

<style>
  .qe-standalone-stage {
    min-height: 100dvh;
    width: 100%;
    display: flex;
    align-items: flex-start;
    justify-content: center;
    padding: 20px 12px;
    background: transparent;
  }

  .qe-standalone-hud-wrap {
    width: min(548px, 100%);
    background: transparent;
  }

  .qe-standalone-loading,
  .qe-standalone-status {
    padding: 16px 20px;
    border-radius: 15px;
    background: var(--card);
    border: 1px solid var(--popover-border);
    color: var(--muted);
    font-size: 13.5px;
    text-align: center;
    box-shadow: var(--card-shadow);
  }

  .qe-standalone-status {
    color: var(--danger);
  }
</style>
