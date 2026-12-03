import { getSurfaceStackSize, type registerSurfaceLayer } from './surfaceStack';

export interface FocusTrapOptions {
  active: boolean;
  returnFocusTo?: HTMLElement | null;
  initialFocus?: string | HTMLElement | null;
  /** Cycle Tab only while focus is inside; allow pointer and programmatic focus to leave. */
  tabOnly?: boolean;
  focusOnOpen?: boolean;
}

export function isTopSurfaceLayer(layer: ReturnType<typeof registerSurfaceLayer>): boolean {
  return layer.getDepth() === getSurfaceStackSize() - 1;
}

/** Register even non-modal presentations so they can suspend a trap underneath. */
export function createSurfaceFocusTrap(
  register: (node: HTMLElement) => ReturnType<typeof registerSurfaceLayer>,
) {
  return (node: HTMLElement, options: FocusTrapOptions) => {
    const layer = register(node);
    let restoreOnDestroy: boolean | undefined;
    const trap = createFocusTrap(() => restoreOnDestroy ?? isTopSurfaceLayer(layer))(node, options);
    return {
      update: trap.update,
      destroy() {
        restoreOnDestroy = isTopSurfaceLayer(layer);
        layer.unregister();
        trap.destroy();
      },
    };
  };
}

const TAB_STOP_SELECTOR = [
  'a[href]',
  'button',
  'input',
  'select',
  'textarea',
  'summary',
  '[contenteditable]:not([contenteditable="false"])',
  '[tabindex]',
].join(',');

function canFocus(element: HTMLElement): boolean {
  if (
    !element.isConnected ||
    element.matches(':disabled, input[type="hidden"]') ||
    element.closest('[inert], [hidden]')
  ) {
    return false;
  }

  const view = element.ownerDocument.defaultView;
  const visibility = view?.getComputedStyle(element).visibility;
  if (visibility === 'hidden' || visibility === 'collapse') return false;
  for (let ancestor: HTMLElement | null = element; ancestor; ancestor = ancestor.parentElement) {
    if (view?.getComputedStyle(ancestor).display === 'none') return false;
  }
  return true;
}

function isNamedRadio(element: Element | null): element is HTMLInputElement {
  return element instanceof HTMLInputElement && element.type === 'radio' && element.name !== '';
}

function tabSequence(node: HTMLElement) {
  const ordered = Array.from(node.querySelectorAll(TAB_STOP_SELECTOR))
    .filter((element): element is HTMLElement =>
      element instanceof HTMLElement &&
      (element.tabIndex >= 0 || (
        !element.hasAttribute('tabindex') && element.matches('summary, [contenteditable]')
      )) &&
      canFocus(element),
    );
  const groups = new Map<HTMLFormElement | null, Map<string, HTMLInputElement>>();
  for (const element of ordered) {
    if (!isNamedRadio(element)) continue;
    let radios = groups.get(element.form);
    if (!radios) {
      radios = new Map();
      groups.set(element.form, radios);
    }
    if (element.checked || !radios.has(element.name)) radios.set(element.name, element);
  }
  function radioStop(element: Element | null) {
    return isNamedRadio(element) ? groups.get(element.form)?.get(element.name) : undefined;
  }
  ordered.sort((a, b) => tabOrder(a) - tabOrder(b));
  const stops = ordered.filter((element) => {
    const representative = radioStop(element);
    return !representative || representative === element;
  });
  return { ordered, stops, radioStop };
}

function tabOrder(element: HTMLElement): number {
  return element.tabIndex > 0 ? element.tabIndex : Number.MAX_SAFE_INTEGER;
}

function resolveInitialFocus(node: HTMLElement, initialFocus: FocusTrapOptions['initialFocus']) {
  if (typeof initialFocus !== 'string') return initialFocus;
  try {
    return node.querySelector(initialFocus);
  } catch {
    return null;
  }
}

/**
 * @internal A layered consumer supplies a live ownership check rather than
 * deactivating the trap (and losing the original return target) when covered.
 */
export function createFocusTrap(ownsFocus: () => boolean) {
  return function focusTrap(node: HTMLElement, options: FocusTrapOptions) {
    const doc = node.ownerDocument;
    let active = false;
    let tabOnly = false;
    let captureReturnOnEntry = false;
    let returnTarget: HTMLElement | null = null;
    let previousTabIndex: string | null | undefined;
    let redirectingFocus = false;

    function focusInside(candidates: Iterable<HTMLElement>): void {
      for (const candidate of candidates) {
        candidate.focus();
        if (doc.activeElement === candidate) return;
      }
      const tabIndex = node.getAttribute('tabindex');
      if (tabIndex !== '-1') {
        if (previousTabIndex === undefined) previousTabIndex = tabIndex;
        node.setAttribute('tabindex', '-1');
      }
      node.focus();
    }

    function handleKeydown(event: KeyboardEvent): void {
      if (
        event.key !== 'Tab' || event.defaultPrevented || event.isComposing ||
        event.altKey || event.ctrlKey || event.metaKey || !ownsFocus() ||
        (tabOnly && !node.contains(doc.activeElement))
      ) return;
      const { ordered, stops, radioStop } = tabSequence(node);
      if (event.shiftKey) stops.reverse();
      const current = doc.activeElement;
      let index = stops.findIndex((stop) => stop === current);
      const next = stops[index + 1];
      // Positive tabindex participates in document-wide ordering, so an outside stop can intervene.
      if (index >= 0 && next && stops[index].tabIndex <= 0 && next.tabIndex <= 0) {
        const from = ordered.indexOf(stops[index]);
        const to = ordered.indexOf(next);
        const traversed = event.shiftKey ? ordered.slice(to, from) : ordered.slice(from + 1, to + 1);
        // Browsers can pick a different member of an unchecked group, especially on Shift+Tab.
        if (!traversed.some((candidate) => radioStop(candidate)?.checked === false)) return;
      } else if (index === -1 && current instanceof HTMLElement && ordered.includes(current)) {
        const representative = radioStop(current);
        if (representative) index = stops.indexOf(representative);
      }
      event.preventDefault();
      focusInside([...stops.slice(index + 1), ...stops.slice(0, index + 1)]);
    }

    function handleFocusin(event: FocusEvent): void {
      if (redirectingFocus || !ownsFocus()) return;
      if (tabOnly) {
        if (!captureReturnOnEntry || !node.contains(doc.activeElement)) return;
        const from = event.relatedTarget;
        if (!(from instanceof Node) || !node.contains(from)) {
          returnTarget = from instanceof HTMLElement ? from : null;
        }
        return;
      }
      if (node.contains(doc.activeElement)) return;
      // A focus handler on a candidate can synchronously move focus again.
      redirectingFocus = true;
      try {
        focusInside(tabSequence(node).stops);
      } finally {
        redirectingFocus = false;
      }
    }

    function deactivate(): void {
      if (!active) return;
      active = false;
      doc.removeEventListener('keydown', handleKeydown);
      doc.removeEventListener('focusin', handleFocusin, true);
      if (previousTabIndex !== undefined && node.getAttribute('tabindex') === '-1') {
        if (previousTabIndex === null) node.removeAttribute('tabindex');
        else node.setAttribute('tabindex', previousTabIndex);
      }
      previousTabIndex = undefined;
      const target = returnTarget;
      returnTarget = null;
      const current = doc.activeElement;
      if (target?.isConnected && ownsFocus() && (current === doc.body || node.contains(current))) {
        target.focus();
      }
    }

    function update(next: FocusTrapOptions): void {
      if (next.active === active) return;
      if (!next.active) {
        deactivate();
        return;
      }
      active = true;
      tabOnly = next.tabOnly === true;
      captureReturnOnEntry = tabOnly && next.focusOnOpen === false && next.returnFocusTo === undefined;
      const current = doc.activeElement;
      returnTarget = next.returnFocusTo !== undefined
        ? next.returnFocusTo
        : !captureReturnOnEntry && current instanceof HTMLElement ? current : null;
      doc.addEventListener('keydown', handleKeydown);
      doc.addEventListener('focusin', handleFocusin, true);
      if (!ownsFocus() || next.focusOnOpen === false) return;
      if (next.initialFocus === undefined && node.contains(current)) return;
      const preferred = resolveInitialFocus(node, next.initialFocus);
      const { stops } = tabSequence(node);
      if (preferred instanceof HTMLElement && node.contains(preferred) && canFocus(preferred)) {
        stops.unshift(preferred);
      }
      focusInside(stops);
    }

    update(options);
    return { update, destroy: deactivate };
  };
}

export const focusTrap = createFocusTrap(() => true);
