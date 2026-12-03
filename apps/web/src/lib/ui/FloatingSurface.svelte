<script lang="ts">
  import type { Snippet } from 'svelte';
  import { createSurfaceFocusTrap } from './focusTrap';
  import { registerSurfaceLayer } from './surfaceStack';
  import { viewport } from './viewport.svelte';

  interface Props {
    open?: boolean;
    anchor?: HTMLElement | null;
    align?: 'start' | 'end' | 'center';
    offset?: number;
    label?: string;
    mobileTitle?: string;
    forceMode?: 'auto' | 'popover' | 'sheet';
    testId?: string;
    onClose?: () => void;
    children: Snippet;
  }

  let {
    open = $bindable(false),
    anchor = null,
    align = 'start',
    offset = 6,
    label = 'Popover',
    mobileTitle,
    forceMode = 'auto',
    testId,
    onClose,
    children,
  }: Props = $props();

  const SWIPE_DISMISS_THRESHOLD = 64;
  const VIEWPORT_MARGIN = 12;
  const ANCHOR_SCOPE_SELECTOR = '[data-popover-anchor-scope]';

  let surfaceEl = $state<HTMLDivElement | null>(null);
  let layerDepth = $state(0);
  let posTop = $state(0);
  let posLeft = $state(0);
  let placement = $state<'bottom' | 'top'>('bottom');
  let dragOffsetY = $state(0);
  let dragging = $state(false);
  let dragStartY = 0;
  let activePointerId: number | null = null;
  let retainedAnchor: {
    trigger: HTMLElement;
    scope: Element;
    scopeEdge: 'left' | 'right';
    relativeRect: DOMRect;
  } | null = null;

  const isSheet = $derived(
    forceMode === 'sheet' || (forceMode === 'auto' && viewport.isMobile),
  );

  // Anchored desktop popovers stay non-modal, including when a ghost anchor is swapped out.
  const isDialog = $derived(isSheet || (forceMode === 'auto' && !anchor && !retainedAnchor));

  // Reserve two slots per depth so the next Modal sits above both the scrim and panel.
  const scrimZIndex = $derived(`calc(var(--z-surface) + ${layerDepth} * 2)`);

  function closeSurface(): void {
    if (!open) return;
    open = false;
    dragOffsetY = 0;
    dragging = false;
    activePointerId = null;
    onClose?.();
  }

  function getPopoverAnchorRect(): DOMRect | undefined {
    const trigger = anchor;
    if (trigger && (!retainedAnchor || trigger === retainedAnchor.trigger)) {
      const rect = trigger.getBoundingClientRect();
      if (rect.width || rect.height) {
        const scope = retainedAnchor?.scope ?? trigger.closest(ANCHOR_SCOPE_SELECTOR);
        if (scope) {
          const scopeEdge = trigger.dataset.popoverAnchorEdge === 'right' ? 'right' : 'left';
          const scopeRect = scope.getBoundingClientRect();
          retainedAnchor = {
            trigger,
            scope,
            scopeEdge,
            relativeRect: new DOMRect(
              rect.left - scopeRect[scopeEdge],
              rect.top - scopeRect.top,
              rect.width,
              rect.height,
            ),
          };
        }
        return rect;
      }
    }

    // Ghost buttons follow the scope's right edge after a swap, even when it resizes.
    if (retainedAnchor) {
      const { scope, scopeEdge, relativeRect } = retainedAnchor;
      const scopeRect = scope.getBoundingClientRect();
      return new DOMRect(
        scopeRect[scopeEdge] + relativeRect.x,
        scopeRect.top + relativeRect.y,
        relativeRect.width,
        relativeRect.height,
      );
    }
  }

  function updatePopoverPosition(): void {
    if (!open || isSheet || !surfaceEl || typeof window === 'undefined') return;

    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const surfaceRect = surfaceEl.getBoundingClientRect();
    const width = surfaceRect.width || 240;
    const height = surfaceRect.height || 180;

    const anchorRect = getPopoverAnchorRect();
    if (!anchorRect) {
      posLeft = Math.max(VIEWPORT_MARGIN, Math.round((vw - width) / 2));
      posTop = Math.max(VIEWPORT_MARGIN, Math.round((vh - height) / 2));
      placement = 'bottom';
      return;
    }

    const spaceBelow = vh - anchorRect.bottom - offset - VIEWPORT_MARGIN;
    const spaceAbove = anchorRect.top - offset - VIEWPORT_MARGIN;

    let nextTop: number;
    if (spaceBelow >= height || spaceBelow >= spaceAbove) {
      placement = 'bottom';
      nextTop = anchorRect.bottom + offset;
      if (nextTop + height > vh - VIEWPORT_MARGIN) {
        nextTop = Math.max(VIEWPORT_MARGIN, vh - height - VIEWPORT_MARGIN);
      }
    } else {
      placement = 'top';
      nextTop = anchorRect.top - height - offset;
      if (nextTop < VIEWPORT_MARGIN) {
        nextTop = VIEWPORT_MARGIN;
      }
    }

    let nextLeft: number;
    if (align === 'end') {
      nextLeft = anchorRect.right - width;
    } else if (align === 'center') {
      nextLeft = anchorRect.left + (anchorRect.width - width) / 2;
    } else {
      nextLeft = anchorRect.left;
    }

    const maxLeft = Math.max(VIEWPORT_MARGIN, vw - width - VIEWPORT_MARGIN);
    nextLeft = Math.min(Math.max(VIEWPORT_MARGIN, nextLeft), maxLeft);

    posTop = Math.round(nextTop);
    posLeft = Math.round(nextLeft);
  }

  const trapSurface = createSurfaceFocusTrap((node) => {
    const registration = registerSurfaceLayer({
      id: Symbol('FloatingSurface'),
      close: closeSurface,
      containsTarget: (target) => target instanceof Node && node.contains(target),
      containsAnchor: (target) => target instanceof Node && anchor !== null && anchor.contains(target),
    });
    layerDepth = registration.getDepth();
    return registration;
  });

  $effect(() => {
    if (!open) {
      dragOffsetY = 0;
      dragging = false;
      retainedAnchor = null;
      return;
    }
    if (isSheet || !surfaceEl) return;

    void viewport.width;

    updatePopoverPosition();

    const frame = requestAnimationFrame(updatePopoverPosition);
    const onReflow = () => updatePopoverPosition();

    let resizeObserver: ResizeObserver | null = null;
    if (typeof ResizeObserver !== 'undefined') {
      resizeObserver = new ResizeObserver(onReflow);
      resizeObserver.observe(surfaceEl);
      const scope = retainedAnchor?.scope ?? anchor?.closest(ANCHOR_SCOPE_SELECTOR);
      if (scope) resizeObserver.observe(scope);
      if (anchor && anchor !== scope) resizeObserver.observe(anchor);
    }

    window.addEventListener('resize', onReflow, { passive: true });
    window.addEventListener('scroll', onReflow, true);

    return () => {
      cancelAnimationFrame(frame);
      resizeObserver?.disconnect();
      window.removeEventListener('resize', onReflow);
      window.removeEventListener('scroll', onReflow, true);
    };
  });

  function onGrabPointerDown(event: PointerEvent): void {
    if (!isSheet) return;
    activePointerId = event.pointerId ?? 0;
    dragStartY = event.clientY;
    dragOffsetY = 0;
    dragging = true;
    const target = event.currentTarget as HTMLElement | null;
    target?.setPointerCapture?.(activePointerId);
  }

  function onGrabPointerMove(event: PointerEvent): void {
    if (!dragging || activePointerId !== (event.pointerId ?? 0)) return;
    const delta = event.clientY - dragStartY;
    dragOffsetY = delta > 0 ? delta : 0;
  }

  function onGrabPointerUp(event: PointerEvent): void {
    if (!dragging || activePointerId !== (event.pointerId ?? 0)) return;
    const delta = event.clientY - dragStartY;
    dragging = false;
    activePointerId = null;
    if (delta > SWIPE_DISMISS_THRESHOLD) {
      closeSurface();
    } else {
      dragOffsetY = 0;
    }
  }

  function onGrabPointerCancel(): void {
    dragging = false;
    activePointerId = null;
    dragOffsetY = 0;
  }
</script>

{#if open}
  {#if isSheet}
    <div
      class="surface-scrim"
      style:z-index={scrimZIndex}
      data-testid={testId ? `${testId}-scrim` : 'floating-surface-scrim'}
      aria-hidden="true"
    ></div>
  {/if}

  <div
    bind:this={surfaceEl}
    class={isSheet ? 'float-sheet' : 'float-popover'}
    style:z-index={`calc(${scrimZIndex} + 1)`}
    style={isSheet
      ? `transform: translateY(${dragOffsetY}px);${dragging ? ' transition: none;' : ''}`
      : `top: ${posTop}px; left: ${posLeft}px;`}
    role="dialog"
    aria-modal={isDialog ? 'true' : undefined}
    use:trapSurface={{ active: isDialog, returnFocusTo: anchor ?? undefined }}
    aria-label={label}
    data-surface-mode={isSheet ? 'sheet' : 'popover'}
    data-placement={isSheet ? 'bottom' : placement}
    data-testid={testId ?? 'floating-surface'}
  >
    {#if isSheet}
      <div
        class="sheet-grab-zone"
        role="presentation"
        data-testid={testId ? `${testId}-grab` : 'floating-surface-grab'}
        onpointerdown={onGrabPointerDown}
        onpointermove={onGrabPointerMove}
        onpointerup={onGrabPointerUp}
        onpointercancel={onGrabPointerCancel}
      >
        <span class="sheet-grab-handle" aria-hidden="true"></span>
        {#if mobileTitle}
          <h3 class="sheet-title">{mobileTitle}</h3>
        {/if}
      </div>
    {/if}

    {@render children()}
  </div>
{/if}
