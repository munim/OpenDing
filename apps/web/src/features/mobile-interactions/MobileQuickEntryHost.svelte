<script lang="ts">
  import type { EngineClient, ViewSnapshot } from '../../lib/engine/client';
  import QuickEntry from '../quick-entry/QuickEntry.svelte';
  import type {
    QuickEntryHeadingOption,
    QuickEntryInitialContext,
    QuickEntryTagOption,
  } from '../quick-entry/types';

  interface Props {
    open?: boolean;
    engine: EngineClient | null;
    snapshot: ViewSnapshot;
    todayIso: string;
    headings?: QuickEntryHeadingOption[];
    tags?: QuickEntryTagOption[];
    initialContext?: QuickEntryInitialContext;
    onClose: () => void;
    onCommitted?: (count: number) => void;
  }

  let {
    open = $bindable(false),
    engine,
    snapshot,
    todayIso,
    headings = [],
    tags = [],
    initialContext,
    onClose,
    onCommitted,
  }: Props = $props();

  let hostEl = $state<HTMLDivElement | null>(null);

  const SWIPE_DISMISS_THRESHOLD = 64;

  $effect(() => {
    if (!open || !hostEl) return;

    // Preserve mobile-shell E2E selector contract while rendering the full QuickEntry mobile sheet
    const titleInput = hostEl.querySelector<HTMLTextAreaElement | HTMLInputElement>('.qe-title');
    if (titleInput) {
      titleInput.setAttribute('data-testid', 'mob-quick-entry-input');
    }
    const saveBtn = hostEl.querySelector<HTMLButtonElement>('.qe-save-btn');
    if (saveBtn) {
      saveBtn.setAttribute('data-testid', 'mob-quick-entry-submit');
    }

    // Wire swipe-down dismiss on the sheet grab handle without mutating QuickEntry.svelte
    const handleEl = hostEl.querySelector<HTMLElement>('.qe-sheet-handle');
    const cardEl = hostEl.querySelector<HTMLElement>('.qe-card');
    if (!handleEl || !cardEl) return;

    let dragging = false;
    let startY = 0;
    let pointerId: number | null = null;

    const onDown = (event: PointerEvent) => {
      dragging = true;
      startY = event.clientY;
      pointerId = event.pointerId ?? 0;
      handleEl.setPointerCapture?.(pointerId);
      cardEl.style.transition = 'none';
    };

    const onMove = (event: PointerEvent) => {
      if (!dragging || (pointerId !== null && (event.pointerId ?? 0) !== pointerId)) return;
      const dy = Math.max(0, event.clientY - startY);
      cardEl.style.transform = `translateY(${dy}px)`;
    };

    const onUp = (event: PointerEvent) => {
      if (!dragging || (pointerId !== null && (event.pointerId ?? 0) !== pointerId)) return;
      const dy = event.clientY - startY;
      dragging = false;
      pointerId = null;
      cardEl.style.transition = '';
      cardEl.style.transform = '';
      if (dy > SWIPE_DISMISS_THRESHOLD) {
        open = false;
        onClose();
      }
    };

    const onCancel = () => {
      dragging = false;
      pointerId = null;
      cardEl.style.transition = '';
      cardEl.style.transform = '';
    };

    handleEl.addEventListener('pointerdown', onDown);
    handleEl.addEventListener('pointermove', onMove);
    handleEl.addEventListener('pointerup', onUp);
    handleEl.addEventListener('pointercancel', onCancel);

    return () => {
      handleEl.removeEventListener('pointerdown', onDown);
      handleEl.removeEventListener('pointermove', onMove);
      handleEl.removeEventListener('pointerup', onUp);
      handleEl.removeEventListener('pointercancel', onCancel);
    };
  });
</script>

{#if open && engine}
  <div
    bind:this={hostEl}
    class="mob-qe-host"
    data-testid="mobile-quick-entry-sheet"
    data-surface-mode="sheet"
  >
    <QuickEntry
      mode="mobile-sheet"
      {engine}
      {snapshot}
      {todayIso}
      {headings}
      {tags}
      {initialContext}
      onClose={() => {
        open = false;
        onClose();
      }}
      {onCommitted}
    />
  </div>
{/if}

<style>
  .mob-qe-host {
    position: fixed;
    inset: 0;
    z-index: 40;
  }

  /* v49 Mobile Quick Entry layout rules scoped strictly to .mob-qe-host */
  .mob-qe-host :global(.qe-card.qe-mode-sheet) {
    border-radius: 22px 22px 0 0;
    max-width: 100%;
    width: 100%;
  }

  .mob-qe-host :global(.qe-card.qe-mode-sheet .qe-title) {
    font-size: 17px;
    line-height: 1.4;
  }

  .mob-qe-host :global(.qe-card.qe-mode-sheet .qe-foot) {
    border-radius: 0;
  }

  .mob-qe-host :global(.qe-sheet-handle) {
    cursor: grab;
    touch-action: none;
    padding: 10px 0 4px;
  }

  /* Row 1: single-row horizontally scrollable 34px metadata pill strip */
  .mob-qe-host :global(.qe-pill-bar) {
    flex-wrap: nowrap !important;
    overflow-x: auto;
    -webkit-overflow-scrolling: touch;
    scrollbar-width: none;
    gap: 7px;
    padding-bottom: 2px;
  }

  .mob-qe-host :global(.qe-pill-bar::-webkit-scrollbar) {
    display: none;
  }

  .mob-qe-host :global(.qe-pill-spacer) {
    display: none;
  }

  .mob-qe-host :global(.qe-pill-btn),
  .mob-qe-host :global(.whisper-token) {
    min-height: 34px !important;
    height: 34px !important;
    flex-shrink: 0;
    font-size: 13px;
  }

  .mob-qe-host :global(.ghost-meta-btn) {
    width: 34px !important;
    height: 34px !important;
    min-width: 34px !important;
    min-height: 34px !important;
    flex-shrink: 0;
  }

  /* Row 2: 40px + Next & Save bar */
  .mob-qe-host :global(.qe-foot-acts) {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
  }

  .mob-qe-host :global(.qe-kbd-hint) {
    display: none !important;
  }

  .mob-qe-host :global(.qe-next-btn),
  .mob-qe-host :global(.qe-save-btn) {
    min-height: 40px !important;
    height: 40px !important;
    padding: 0 16px;
    font-size: 14px;
    border-radius: 10px;
    flex: 1 1 0;
  }

  /* Slide-over sub-pickers capped at 74vh above Quick Entry sheet */
  .mob-qe-host :global(.float-sheet) {
    max-height: 74vh;
    border-radius: 22px 22px 0 0;
  }
</style>
