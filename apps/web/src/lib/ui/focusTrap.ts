export interface FocusTrapOptions {
  active: boolean;
  returnFocusTo?: HTMLElement | null;
  initialFocus?: string | HTMLElement | null;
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

function tabStops(node: HTMLElement): HTMLElement[] {
  return Array.from(node.querySelectorAll(TAB_STOP_SELECTOR))
    .filter((element): element is HTMLElement =>
      element instanceof HTMLElement &&
      (element.tabIndex >= 0 || (
        !element.hasAttribute('tabindex') && element.matches('summary, [contenteditable]')
      )) &&
      canFocus(element),
    )
    .sort((a, b) => tabOrder(a) - tabOrder(b));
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
        event.key !== 'Tab' || event.defaultPrevented ||
        event.altKey || event.ctrlKey || event.metaKey || !ownsFocus()
      ) return;
      event.preventDefault();
      const stops = tabStops(node);
      if (event.shiftKey) stops.reverse();
      const index = stops.indexOf(doc.activeElement as HTMLElement);
      focusInside([...stops.slice(index + 1), ...stops.slice(0, index + 1)]);
    }

    function handleFocusin(): void {
      if (redirectingFocus || !ownsFocus() || node.contains(doc.activeElement)) return;
      // A focus handler on a candidate can synchronously move focus again.
      redirectingFocus = true;
      try {
        focusInside(tabStops(node));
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
      if (target?.isConnected && ownsFocus()) target.focus();
    }

    function update(next: FocusTrapOptions): void {
      if (next.active === active) return;
      if (!next.active) {
        deactivate();
        return;
      }
      active = true;
      const current = doc.activeElement;
      returnTarget = next.returnFocusTo !== undefined
        ? next.returnFocusTo
        : current instanceof HTMLElement ? current : null;
      doc.addEventListener('keydown', handleKeydown);
      doc.addEventListener('focusin', handleFocusin, true);
      if (!ownsFocus()) return;
      const preferred = resolveInitialFocus(node, next.initialFocus);
      const stops = tabStops(node);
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
