export type BuiltInViewKind =
  | 'inbox'
  | 'today'
  | 'upcoming'
  | 'anytime'
  | 'someday'
  | 'logbook'
  | 'trash';

export type SpecialViewKind =
  | 'tomorrow'
  | 'deadlines'
  | 'repeating'
  | 'all-projects'
  | 'logged-projects'
  | 'global-tag';

export type AppRoute =
  | { kind: 'inbox' }
  | { kind: 'today' }
  | { kind: 'upcoming' }
  | { kind: 'anytime' }
  | { kind: 'someday' }
  | { kind: 'logbook' }
  | { kind: 'trash' }
  | { kind: 'area'; id: string }
  | { kind: 'project'; id: string }
  | { kind: 'tomorrow' }
  | { kind: 'deadlines' }
  | { kind: 'repeating' }
  | { kind: 'all-projects' }
  | { kind: 'logged-projects' }
  | { kind: 'global-tag'; tag: string };

export type RouteShorthand =
  | AppRoute
  | BuiltInViewKind
  | Exclude<SpecialViewKind, 'global-tag'>;

const MAX_HISTORY = 50;

type ViewRouterOptions = { syncUrl?: boolean };

type BrowserEntry = {
  scope: string;
  hash: string;
  session: string;
  position: number;
  previous: string[];
};

type BrowserState = { opendingView?: BrowserEntry };

function isWorkspacePath(pathname: string): boolean {
  return pathname.replace(/\/+$/, '') !== '/quick-entry' && !pathname.startsWith('/invite/');
}

function browserScope({ pathname, search }: Location): string {
  return pathname + search;
}

function readBrowserEntry(browser: Window): BrowserEntry | undefined {
  const entry = (browser.history.state as BrowserState | null)?.opendingView;
  if (entry?.scope === browserScope(browser.location) && entry.hash === browser.location.hash
    && typeof entry.session === 'string' && Number.isInteger(entry.position)
    && Array.isArray(entry.previous) && entry.previous.every((hash) => typeof hash === 'string')) {
    return entry;
  }
}

function routeOrToday(hash: string): AppRoute {
  return parseRouteFromHash(hash) ?? { kind: 'today' };
}

export function routeToHash(route: AppRoute): string {
  switch (route.kind) {
    case 'area':
    case 'project':
      return `#/${route.kind}/${encodeURIComponent(route.id)}`;
    case 'global-tag':
      return `#/tag/${encodeURIComponent(route.tag)}`;
    default:
      return `#/${route.kind}`;
  }
}

export function parseRouteFromHash(hash: string): AppRoute | null {
  if (!hash.startsWith('#/')) return null;
  const [kind, value, ...extra] = hash.slice(2).split('/');
  switch (kind) {
    case 'inbox':
    case 'today':
    case 'upcoming':
    case 'anytime':
    case 'someday':
    case 'logbook':
    case 'trash':
    case 'tomorrow':
    case 'deadlines':
    case 'repeating':
    case 'all-projects':
    case 'logged-projects':
      return value === undefined ? { kind } : null;
    case 'area':
    case 'project':
    case 'tag':
      if (!value || extra.length || !/^[\w.!~*'()%-]+$/.test(value)) return null;
      try {
        const decoded = decodeURIComponent(value);
        return kind === 'tag' ? { kind: 'global-tag', tag: decoded } : { kind, id: decoded };
      } catch {
        return null;
      }
    default:
      return null;
  }
}

export function normalizeRoute(input: RouteShorthand): AppRoute {
  if (typeof input === 'string') {
    return { kind: input };
  }
  return input;
}

export function routeKey(route: AppRoute): string {
  switch (route.kind) {
    case 'area':
      return `area:${route.id}`;
    case 'project':
      return `project:${route.id}`;
    case 'global-tag':
      return `tag:${route.tag.toLowerCase()}`;
    default:
      return route.kind;
  }
}

export function routeLabel(
  route: AppRoute,
  lookup?: {
    projectTitle?: (id: string) => string | undefined;
    areaName?: (id: string) => string | undefined;
  },
): string {
  switch (route.kind) {
    case 'inbox':
      return 'Inbox';
    case 'today':
      return 'Today';
    case 'upcoming':
      return 'Upcoming';
    case 'anytime':
      return 'Anytime';
    case 'someday':
      return 'Someday';
    case 'logbook':
      return 'Logbook';
    case 'trash':
      return 'Trash';
    case 'tomorrow':
      return 'Tomorrow';
    case 'deadlines':
      return 'Deadlines';
    case 'repeating':
      return 'Repeating';
    case 'all-projects':
      return 'All Projects';
    case 'logged-projects':
      return 'Logged Projects';
    case 'global-tag':
      return `#${route.tag}`;
    case 'area':
      return lookup?.areaName?.(route.id) ?? 'Area';
    case 'project':
      return lookup?.projectTitle?.(route.id) ?? 'Project';
  }
}

export class ViewRouter {
  current = $state<AppRoute>({ kind: 'today' });
  history = $state<AppRoute[]>([]);
  focusMode = $state<boolean>(false);
  #browserBackPending = $state(false);

  canGoBack = $derived(!this.#browserBackPending && this.history.length > 0);
  previous = $derived<AppRoute | null>(
    this.history.length > 0 ? (this.history[this.history.length - 1] ?? null) : null,
  );
  currentKey = $derived(routeKey(this.current));

  #syncUrl: boolean;
  #browser: Window | null = null;
  #entry: BrowserEntry | undefined;
  #session = '';

  constructor(initial: AppRoute = { kind: 'today' }, { syncUrl = false }: ViewRouterOptions = {}) {
    this.current = initial;
    this.#syncUrl = syncUrl;
    this.#startBrowserSync();
  }

  #startBrowserSync(): void {
    if (this.#browser || !this.#syncUrl || typeof window === 'undefined'
      || !isWorkspacePath(window.location.pathname)
      || typeof window.history?.pushState !== 'function'
      || typeof window.history.replaceState !== 'function') return;

    this.#browser = window;
    this.#session = readBrowserEntry(window)?.session ?? Math.random().toString(36);
    this.#syncFromBrowser();
    window.addEventListener('popstate', this.#syncFromBrowser);
    window.addEventListener('hashchange', this.#syncFromBrowser);
  }

  #activeBrowser(): Window | null {
    return this.#browser && isWorkspacePath(this.#browser.location.pathname) ? this.#browser : null;
  }

  #applyBrowserEntry(entry: BrowserEntry): void {
    this.#entry = entry;
    this.history = entry.previous.map(routeOrToday);
    this.current = routeOrToday(entry.hash);
    this.#browserBackPending = false;
  }

  #replaceBrowserEntry(browser: Window, entry: BrowserEntry, hash?: string): void {
    const state = { ...(browser.history.state as BrowserState | null), opendingView: entry };
    browser.history.replaceState(state, '', hash);
    this.#applyBrowserEntry(readBrowserEntry(browser) ?? entry);
  }

  #syncFromBrowser = (): void => {
    const browser = this.#activeBrowser();
    if (!browser) return;
    const saved = readBrowserEntry(browser);
    if (saved?.session === this.#session) {
      if (saved !== this.#entry) this.#applyBrowserEntry(saved);
      return;
    }
    const scope = browserScope(browser.location);
    const position = browser.history.length;
    const last = this.#entry;
    // A raw fragment link can add an entry (and truncate Forward) without our state.
    // Anchor unknown traversals rather than assuming a previous view exists.
    let previous: string[] = [];
    if (!saved && last?.scope === scope) {
      if (position === last.position + 1) previous = [...last.previous, last.hash].slice(-MAX_HISTORY);
      if (position === last.position) previous = last.previous;
    }
    this.#replaceBrowserEntry(browser, {
      scope, hash: browser.location.hash, session: this.#session,
      position: saved?.position ?? position, previous,
    });
  };

  navigate(target: RouteShorthand): void {
    // Invitation handling can return to the workspace before the first navigation.
    this.#startBrowserSync();
    const browser = this.#activeBrowser();
    if (browser) this.#syncFromBrowser();
    const next = normalizeRoute(target);
    if (routeKey(next) === routeKey(this.current)) {
      return;
    }
    if (browser && this.#entry) {
      const last = this.#entry;
      const entry = {
        ...last,
        hash: routeToHash(next),
        position: last.position + 1,
        previous: [...last.previous, last.hash].slice(-MAX_HISTORY),
      };
      const state = { opendingView: entry };
      browser.history.pushState(state, '', entry.hash);
      // An untracked traversal may have left Forward entries, so correct the
      // position using the new history length once that branch is truncated.
      if (entry.position !== browser.history.length) {
        entry.position = browser.history.length;
        browser.history.replaceState(state, '');
      }
      this.#applyBrowserEntry(readBrowserEntry(browser) ?? entry);
      return;
    }
    this.#browserBackPending = false;
    this.history = [...this.history, this.current].slice(-MAX_HISTORY);
    this.current = next;
  }

  openArea(id: string): void {
    this.navigate({ kind: 'area', id });
  }

  openProject(id: string): void {
    this.navigate({ kind: 'project', id });
  }

  openTag(tag: string): void {
    const clean = tag.trim().replace(/^#/, '');
    if (!clean) return;
    this.navigate({ kind: 'global-tag', tag: clean });
  }

  back(): boolean {
    if (this.#browserBackPending) return false;
    const browser = this.#activeBrowser();
    if (browser) this.#syncFromBrowser();
    if (this.history.length === 0) {
      return false;
    }
    if (browser) {
      // Do not queue another Back while the router still has the old history.
      browser.history.back();
      this.#browserBackPending = true;
      return true;
    }
    const prev = this.history[this.history.length - 1];
    if (!prev) {
      return false;
    }
    this.history = this.history.slice(0, -1);
    this.current = prev;
    return true;
  }

  toggleFocusMode(): boolean {
    this.focusMode = !this.focusMode;
    return this.focusMode;
  }

  setFocusMode(enabled: boolean): void {
    this.focusMode = enabled;
  }

  isActive(target: RouteShorthand): boolean {
    return routeKey(this.current) === routeKey(normalizeRoute(target));
  }

  reset(initial: AppRoute = { kind: 'today' }): void {
    const browser = this.#activeBrowser();
    if (browser) {
      // Older entries remain reachable through native history, but no longer
      // contribute to the view's Back stack after a reset.
      this.#session = Math.random().toString(36);
      const entry = {
        scope: browserScope(browser.location),
        hash: routeToHash(initial),
        session: this.#session,
        position: readBrowserEntry(browser)?.position ?? browser.history.length,
        previous: [],
      };
      this.#replaceBrowserEntry(browser, entry, entry.hash);
    } else {
      this.#browserBackPending = false;
      this.current = initial;
      this.history = [];
    }
    this.focusMode = false;
  }

  destroy(): void {
    this.#browser?.removeEventListener('popstate', this.#syncFromBrowser);
    this.#browser?.removeEventListener('hashchange', this.#syncFromBrowser);
    this.#browser = null;
    this.#entry = undefined;
    this.#browserBackPending = false;
    this.#syncUrl = false;
  }
}

export function createViewRouter(
  initial: AppRoute = { kind: 'today' }, options?: ViewRouterOptions,
): ViewRouter {
  return new ViewRouter(initial, options);
}

export const viewRouter = createViewRouter(undefined, { syncUrl: true });
