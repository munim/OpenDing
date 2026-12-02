<script lang="ts">
  import type { Snippet } from 'svelte';
  import { createFocusTrap, type FocusTrapOptions } from './focusTrap';
  import { getSurfaceStackSize, registerSurfaceLayer, wasSurfaceJustDismissed } from './surfaceStack';
  import { viewport } from './viewport.svelte';

  interface Props {
    open?: boolean;
    label: string;
    onClose?: () => void;
    initialFocus?: FocusTrapOptions['initialFocus'];
    returnFocusTo?: FocusTrapOptions['returnFocusTo'];
    header?: Snippet;
    children: Snippet;
    footer?: Snippet;
  }

  let {
    open = $bindable(false),
    label,
    onClose,
    initialFocus,
    returnFocusTo,
    header,
    children,
    footer,
  }: Props = $props();

  let registration: ReturnType<typeof registerSurfaceLayer> | undefined;
  let afterClose: Props['onClose'];
  let layerDepth = $state(0);
  // A preceding surface may occupy both the scrim and panel slots at its depth.
  const layerZIndex = $derived(layerDepth === 0
    ? 'var(--z-modal, 44)'
    : `calc(var(--z-surface, 50) + ${layerDepth * 2})`);

  function isTopLayer(): boolean {
    return registration !== undefined && registration.getDepth() === getSurfaceStackSize() - 1;
  }

  function close(): void {
    if (!open || !isTopLayer()) return;
    afterClose = onClose;
    open = false;
  }

  function closeFromBackdrop(): void {
    // A pointerdown may have just dismissed a floating surface above this dialog.
    if (!wasSurfaceJustDismissed()) close();
  }

  function focusTrap(node: HTMLElement, options: FocusTrapOptions) {
    // Register before focusing so any underlying modal is already suspended.
    const layer = registerSurfaceLayer({
      id: Symbol('Modal'),
      close,
      containsTarget: () => true, // Dismiss only via the backdrop click, not document pointerdown.
      containsAnchor: () => false,
    });
    registration = layer;
    layerDepth = layer.getDepth();

    let restoreOnDestroy = false;
    const trap = createFocusTrap(() => isTopLayer() || restoreOnDestroy)(node, options);
    return {
      update: trap.update,
      destroy() {
        restoreOnDestroy = isTopLayer();
        layer.unregister();
        registration = undefined;
        trap.destroy();
        const notify = afterClose;
        afterClose = undefined;
        notify?.();
      },
    };
  }
</script>

{#if open}
  <div class="modal-layer" class:sheet={viewport.isMobile} style:z-index={layerZIndex}>
    <div class="modal-backdrop" role="presentation" aria-hidden="true" onclick={closeFromBackdrop}></div>
    <div
      class="modal-panel"
      role="dialog"
      aria-modal="true"
      aria-label={label}
      data-surface-mode={viewport.isMobile ? 'sheet' : 'dialog'}
      use:focusTrap={{ active: true, returnFocusTo, initialFocus }}
    >
      {#if header}<header>{@render header()}</header>{/if}
      {@render children()}
      {#if footer}<footer>{@render footer()}</footer>{/if}
    </div>
  </div>
{/if}

<style>
  .modal-layer {
    position: fixed;
    inset: 0;
    display: grid;
    place-items: center;
    padding: 24px;
  }

  .modal-backdrop {
    position: absolute;
    inset: 0;
    background: var(--scrim);
  }

  .modal-panel {
    position: relative;
    width: min(100%, 560px);
    max-height: calc(100dvh - 48px);
    display: grid;
    gap: 16px;
    overflow-y: auto;
    overscroll-behavior: contain;
    padding: 20px;
    border: 1px solid var(--card-border);
    border-radius: 16px;
    background: var(--card);
    color: var(--ink);
    box-shadow: var(--card-shadow);
  }

  .sheet {
    place-items: end stretch;
    padding: 0;
  }

  .sheet > .modal-panel {
    width: 100%;
    max-height: 85dvh;
    padding-bottom: calc(20px + env(safe-area-inset-bottom, 0px));
    border-radius: 22px 22px 0 0;
  }
</style>
