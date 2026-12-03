import { fireEvent, render, screen } from '@testing-library/svelte';
import { createRawSnippet, tick } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import FloatingSurface from '../ui/FloatingSurface.svelte';
import Modal from '../ui/Modal.svelte';
import { getSurfaceStackSize } from '../ui/surfaceStack';
import { viewport } from '../ui/viewport.svelte';
import FloatingSurfaceHarness from './FloatingSurfaceHarness.svelte';

describe('FloatingSurface', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    viewport.setForTest(1360);
  });

  it('dismisses on outside pointerdown and stays open on inside pointerdown', async () => {
    viewport.setForTest(1360);
    render(FloatingSurfaceHarness);

    await fireEvent.click(screen.getByTestId('open-outer'));
    const surface = screen.getByTestId('outer-surface');
    expect(surface).toBeInTheDocument();
    expect(surface).toHaveAttribute('data-surface-mode', 'popover');
    expect(surface).not.toHaveAttribute('aria-modal');
    const outside = screen.getByTestId('outside-btn');
    outside.focus();
    expect(outside).toHaveFocus();
    expect(await fireEvent.keyDown(outside, { key: 'Tab' })).toBe(true);

    // Inside pointerdown keeps surface open
    await fireEvent.pointerDown(screen.getByText('Outer body'));
    expect(screen.getByTestId('outer-surface')).toBeInTheDocument();

    // Outside pointerdown closes surface
    await fireEvent.pointerDown(screen.getByTestId('outside-btn'));
    expect(screen.queryByTestId('outer-surface')).not.toBeInTheDocument();
    expect(getSurfaceStackSize()).toBe(0);
  });

  it('closes stacked surfaces LIFO one per Escape press', async () => {
    viewport.setForTest(1360);
    render(FloatingSurfaceHarness);

    await fireEvent.click(screen.getByTestId('open-outer'));
    expect(screen.getByTestId('outer-surface')).toBeInTheDocument();

    await fireEvent.click(screen.getByTestId('open-inner'));
    expect(screen.getByTestId('inner-surface')).toBeInTheDocument();
    expect(getSurfaceStackSize()).toBe(2);

    // First Esc closes only inner (topmost) surface
    await fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByTestId('inner-surface')).not.toBeInTheDocument();
    expect(screen.getByTestId('outer-surface')).toBeInTheDocument();
    expect(getSurfaceStackSize()).toBe(1);

    // Second Esc closes outer surface
    await fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByTestId('outer-surface')).not.toBeInTheDocument();
    expect(getSurfaceStackSize()).toBe(0);
  });

  it('renders a mobile bottom sheet with scrim and swipe-down (>64px) dismissal', async () => {
    viewport.setForTest(390);
    render(FloatingSurfaceHarness);

    await fireEvent.click(screen.getByTestId('open-outer'));
    const sheet = screen.getByTestId('outer-surface');
    expect(sheet).toHaveAttribute('data-surface-mode', 'sheet');
    expect(screen.getByTestId('outer-surface-scrim')).toBeInTheDocument();

    const grab = screen.getByTestId('outer-surface-grab');

    // Short drag (<= 64px) snaps back and keeps sheet open
    await fireEvent.pointerDown(grab, { pointerId: 1, clientY: 100 });
    await fireEvent.pointerMove(grab, { pointerId: 1, clientY: 140 });
    await fireEvent.pointerUp(grab, { pointerId: 1, clientY: 140 });
    expect(screen.getByTestId('outer-surface')).toBeInTheDocument();

    // Long drag (> 64px) dismisses sheet
    await fireEvent.pointerDown(grab, { pointerId: 2, clientY: 100 });
    await fireEvent.pointerMove(grab, { pointerId: 2, clientY: 180 });
    await fireEvent.pointerUp(grab, { pointerId: 2, clientY: 180 });
    expect(screen.queryByTestId('outer-surface')).not.toBeInTheDocument();
  });

  it('traps only the foreground sheet and restores focus one trigger at a time', async () => {
    viewport.setForTest(390);
    render(FloatingSurfaceHarness);
    const outerTrigger = screen.getByTestId('open-outer');
    await fireEvent.click(outerTrigger);
    const innerTrigger = screen.getByTestId('open-inner');
    expect(innerTrigger).toHaveFocus();
    expect(await fireEvent.keyDown(innerTrigger, { key: 'Tab', shiftKey: true })).toBe(false);
    expect(innerTrigger).toHaveFocus();

    await fireEvent.click(innerTrigger);
    const inner = screen.getByTestId('inner-surface');
    expect(inner).toHaveFocus();
    innerTrigger.focus();
    expect(inner).toHaveFocus();
    expect(await fireEvent.keyDown(inner, { key: 'Tab' })).toBe(false);
    expect(inner).toHaveFocus();

    await fireEvent.keyDown(inner, { key: 'Escape' });
    expect(inner).not.toBeInTheDocument();
    expect(innerTrigger).toHaveFocus();
    await fireEvent.keyDown(innerTrigger, { key: 'Escape' });
    expect(innerTrigger).not.toBeInTheDocument();
    expect(outerTrigger).toHaveFocus();
  });

  it('contains focus in an unanchored desktop dialog without changing its surface selector', async () => {
    viewport.setForTest(1360);
    render(FloatingSurface, {
      props: {
        open: true,
        children: createRawSnippet(() => ({ render: () => '<button type="button">Confirm</button>' })),
      },
    });
    expect(screen.getByTestId('floating-surface')).toHaveAttribute('data-surface-mode', 'popover');
    expect(screen.getByRole('dialog')).toHaveAttribute('aria-modal', 'true');
    const confirm = screen.getByRole('button', { name: 'Confirm' });
    expect(confirm).toHaveFocus();
    expect(await fireEvent.keyDown(confirm, { key: 'Tab' })).toBe(false);
  });

  it('reserves a scrim and panel slot per sheet before a later modal', async () => {
    viewport.setForTest(390);
    render(FloatingSurfaceHarness);
    await fireEvent.click(screen.getByTestId('open-outer'));
    await fireEvent.click(screen.getByTestId('open-inner'));

    for (const [id, depth] of [['outer-surface', 0], ['inner-surface', 1]] as const) {
      const scrimZ = `calc(var(--z-surface) + ${depth} * 2)`;
      expect(screen.getByTestId(`${id}-scrim`)).toHaveStyle({ zIndex: scrimZ });
      expect(screen.getByTestId(id)).toHaveStyle({ zIndex: `calc(${scrimZ} + 1)` });
    }

    render(Modal, {
      props: {
        open: true,
        label: 'Confirm',
        children: createRawSnippet(() => ({ render: () => '<button type="button">Confirm</button>' })),
      },
    });
    expect(screen.getByRole('dialog', { name: 'Confirm' }).parentElement)
      .toHaveStyle({ zIndex: 'calc(var(--z-surface, 50) + 4)' });
  });

  function renderWithScopedAnchor(edge: 'left' | 'right') {
    vi.stubGlobal('innerWidth', 1360);
    vi.stubGlobal('innerHeight', 880);
    const { container, rerender } = render(FloatingSurface, {
      props: {
        align: 'end',
        forceMode: 'popover',
        children: createRawSnippet(() => ({ render: () => '<div>Picker</div>' })),
      },
    });
    const scope = document.createElement('div');
    scope.setAttribute('data-popover-anchor-scope', '');
    let scopeRect = new DOMRect(100, 200, 860, 27);
    scope.getBoundingClientRect = () => scopeRect;
    const trigger = document.createElement('button');
    trigger.dataset.popoverAnchorEdge = edge;
    trigger.getBoundingClientRect = () => new DOMRect(900, 200, 28, 27);
    scope.append(trigger);
    container.append(scope);
    return {
      container,
      rerender,
      scope,
      trigger,
      setScopeRect(rect: DOMRect) {
        scopeRect = rect;
      },
    };
  }

  it.each([
    { edge: 'left', resizedLeft: '668px' },
    { edge: 'right', resizedLeft: '568px' },
  ] as const)('tracks the scope’s $edge edge after its trigger unmounts', async ({ edge, resizedLeft }) => {
    const { container, rerender, trigger, setScopeRect } = renderWithScopedAnchor(edge);

    await rerender({ open: true, anchor: trigger });
    const surface = screen.getByTestId('floating-surface');
    expect(surface).toHaveStyle({ left: '688px', top: '233px' });

    trigger.remove();
    await rerender({ anchor: null });
    expect(surface).toHaveStyle({ left: '688px', top: '233px' });

    setScopeRect(new DOMRect(80, 100, 860, 27));
    await fireEvent.scroll(container);
    expect(surface).toHaveStyle({ left: '668px', top: '133px' });

    setScopeRect(new DOMRect(80, 100, 760, 27));
    vi.stubGlobal('innerWidth', 1200);
    await fireEvent.resize(window);
    expect(surface).toHaveStyle({ left: resizedLeft, top: '133px' });

    vi.stubGlobal('innerWidth', 800);
    await fireEvent.resize(window);
    expect(surface).toHaveStyle({ left: '548px', top: '133px' });
  });

  it('tracks a retained right edge when only the anchor scope resizes', async () => {
    const observers = new Set<ScopeResizeObserver>();
    class ScopeResizeObserver implements ResizeObserver {
      private readonly targets = new Set<Element>();

      constructor(private readonly callback: ResizeObserverCallback) {
        observers.add(this);
      }

      observe(target: Element) {
        this.targets.add(target);
      }

      unobserve(target: Element) {
        this.targets.delete(target);
      }

      disconnect() {
        this.targets.clear();
        observers.delete(this);
      }

      notify(target: Element) {
        if (this.targets.has(target)) {
          const entry = { target, contentRect: target.getBoundingClientRect() } as ResizeObserverEntry;
          this.callback([entry], this);
        }
      }
    }
    vi.stubGlobal('ResizeObserver', ScopeResizeObserver);
    const { rerender, scope, trigger, setScopeRect } = renderWithScopedAnchor('right');
    await rerender({ open: true, anchor: trigger });

    trigger.remove();
    await rerender({ anchor: null });
    await new Promise(resolve => requestAnimationFrame(resolve));
    const surface = screen.getByTestId('floating-surface');
    expect(surface).toHaveStyle({ left: '688px' });

    setScopeRect(new DOMRect(100, 200, 760, 27));
    // The row changes size without a viewport resize, scroll, or picker resize.
    for (const observer of observers) observer.notify(scope);
    await tick();
    expect(surface).toHaveStyle({ left: '588px' });
  });

  it('falls back to centered positioning when anchor rect has zero dimensions', async () => {
    viewport.setForTest(1360);
    vi.stubGlobal('innerWidth', 1360);
    vi.stubGlobal('innerHeight', 880);

    render(FloatingSurfaceHarness);

    const anchorBtn = screen.getByTestId('open-outer');
    anchorBtn.getBoundingClientRect = () => ({
      x: 0,
      y: 0,
      top: 0,
      left: 0,
      right: 0,
      bottom: 0,
      width: 0,
      height: 0,
      toJSON: () => ({}),
    });

    await fireEvent.click(anchorBtn);
    const surface = screen.getByTestId('outer-surface');
    // Default fallback dimensions are 240x180 -> centered at ((1360-240)/2, (880-180)/2) = (560, 350)
    expect(surface).toHaveStyle({ left: '560px', top: '350px' });
  });
});
