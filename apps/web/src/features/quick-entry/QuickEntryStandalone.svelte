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
  import type {
    QuickEntryHeadingOption,
    QuickEntryInitialContext,
    QuickEntryTagOption,
  } from './types';

  interface TauriInternalsLike {
    invoke?: <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
    transformCallback?: <T = unknown>(callback?: (response: T) => void, once?: boolean) => number;
    unregisterCallback?: (id: number) => void;
  }

  interface QuickEntryResetEventPayload {
    prefill?: {
      title?: string | null;
      notes?: string | null;
      url?: string | null;
    } | null;
  }

  const STAGE_VERTICAL_PADDING = 24;
  const PICKER_MIN_HUD_HEIGHT = 460;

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
  let initialContext = $state<QuickEntryInitialContext | undefined>(undefined);
  let totalCommitted = $state(0);
  let dismissedCount = $state(0);
  let pickerOpen = $state(false);
  let lastMeasuredWidth = 540;
  let lastMeasuredContentHeight = 0;
  let hudWrapEl = $state<HTMLDivElement | null>(null);

  let unsubscribe: (() => void) | null = null;
  let resizeObserver: ResizeObserver | null = null;
  let qeResetSub: { eventId: number; handlerId: number } | null = null;
  let destroyed = false;

  function getTauriInternals(): TauriInternalsLike | undefined {
    if (typeof window === 'undefined' || !('__TAURI_INTERNALS__' in window)) {
      return undefined;
    }
    return (window as unknown as { __TAURI_INTERNALS__?: TauriInternalsLike }).__TAURI_INTERNALS__;
  }

  function reportHudDimensions(width: number, contentHeight: number): void {
    const roundedWidth = Math.ceil(width);
    const baseHeight = Math.ceil(contentHeight) + STAGE_VERTICAL_PADDING;
    if (baseHeight <= STAGE_VERTICAL_PADDING) return;

    lastMeasuredWidth = roundedWidth;
    lastMeasuredContentHeight = contentHeight;

    const targetHeight = pickerOpen
      ? Math.max(baseHeight, PICKER_MIN_HUD_HEIGHT)
      : baseHeight;

    window.dispatchEvent(
      new CustomEvent('opending:quick-entry-resize', {
        detail: { width: roundedWidth, height: targetHeight },
      }),
    );

    // Safe Tauri HUD height notification guard (no-op in browser/tests)
    const tauri = getTauriInternals();
    void tauri?.invoke?.('quick_entry_resize', {
      width: roundedWidth,
      height: targetHeight,
    })?.catch(() => undefined);
  }

  function handlePickerOpenChange(open: boolean): void {
    if (pickerOpen === open) return;
    pickerOpen = open;

    const tauri = getTauriInternals();
    void tauri?.invoke?.('quick_entry_set_picker_open', { open })?.catch(() => undefined);

    if (lastMeasuredContentHeight > 0) {
      reportHudDimensions(lastMeasuredWidth, lastMeasuredContentHeight);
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
    handlePickerOpenChange(false);
    window.dispatchEvent(
      new CustomEvent('opending:quick-entry-close', {
        detail: { committed: totalCommitted, dismissedCount },
      }),
    );

    const tauri = getTauriInternals();
    void tauri?.invoke?.('quick_entry_set_picker_open', { open: false })?.catch(() => undefined);
    void tauri?.invoke?.('quick_entry_hide')?.catch(() => undefined);

    // Reset fresh HUD card for next capture in standalone browser preview
    initialContext = undefined;
    hudKey += 1;
  }

  function applyResetPayload(payload: QuickEntryResetEventPayload | null | undefined): void {
    handlePickerOpenChange(false);
    const prefill = payload?.prefill;
    if (prefill && (prefill.title || prefill.notes || prefill.url)) {
      initialContext = {
        defaultDest: 'inbox',
        title: prefill.title ?? undefined,
        notes: prefill.notes ?? undefined,
        sourceUrl: prefill.url ?? undefined,
      };
    } else {
      initialContext = undefined;
    }
    hudKey += 1;
    if (engine) {
      void refreshSnapshot(engine);
    }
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

    // Register native `opending://qe-reset` listener early so reveals during engine init are not missed
    const tauri = getTauriInternals();
    if (tauri?.transformCallback && tauri.invoke) {
      const handlerId = tauri.transformCallback<
        { payload?: QuickEntryResetEventPayload } | QuickEntryResetEventPayload
      >((incoming) => {
        if (destroyed) return;
        const payload: QuickEntryResetEventPayload | null | undefined =
          incoming && typeof incoming === 'object' && 'payload' in incoming
            ? incoming.payload
            : (incoming as QuickEntryResetEventPayload | null | undefined);
        applyResetPayload(payload);
      }, false);
      try {
        const eventId = await tauri.invoke<number>('plugin:event|listen', {
          event: 'opending://qe-reset',
          target: { kind: 'Any' },
          handler: handlerId,
        });
        if (destroyed) {
          void tauri.invoke('plugin:event|unlisten', {
            event: 'opending://qe-reset',
            eventId,
          })?.catch(() => undefined);
          tauri.unregisterCallback?.(handlerId);
          return;
        }
        qeResetSub = { eventId, handlerId };
      } catch {
        tauri.unregisterCallback?.(handlerId);
      }
    }

    try {
      const client = createEngineClient();
      await client.init();
      if (destroyed) {
        await client.close();
        return;
      }
      engine = client;
      await refreshSnapshot(client);
      if (destroyed) {
        await client.close();
        return;
      }
      unsubscribe = client.subscribe((event) => {
        if (event.type === 'mutation_committed' || event.type === 'snapshot_imported') {
          void refreshSnapshot(client);
        }
      });
    } catch (err) {
      if (!destroyed) {
        initError = err instanceof Error ? err.message : 'Failed to initialize Quick Entry engine';
      }
    }
  });

  onDestroy(() => {
    destroyed = true;
    resizeObserver?.disconnect();
    resizeObserver = null;
    unsubscribe?.();
    unsubscribe = null;
    if (qeResetSub) {
      const sub = qeResetSub;
      qeResetSub = null;
      const tauri = getTauriInternals();
      void tauri?.invoke?.('plugin:event|unlisten', {
        event: 'opending://qe-reset',
        eventId: sub.eventId,
      })?.catch(() => undefined);
      tauri?.unregisterCallback?.(sub.handlerId);
    }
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
          {initialContext}
          onClose={handleStandaloneClose}
          onPickerOpenChange={handlePickerOpenChange}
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
    padding: 8px 10px 14px;
    background: transparent;
  }

  .qe-standalone-hud-wrap {
    width: 100%;
    max-width: 548px;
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
