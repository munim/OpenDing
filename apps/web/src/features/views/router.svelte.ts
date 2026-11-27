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

  canGoBack = $derived(this.history.length > 0);
  previous = $derived<AppRoute | null>(
    this.history.length > 0 ? (this.history[this.history.length - 1] ?? null) : null,
  );
  currentKey = $derived(routeKey(this.current));

  constructor(initial: AppRoute = { kind: 'today' }) {
    this.current = initial;
  }

  navigate(target: RouteShorthand): void {
    const next = normalizeRoute(target);
    if (routeKey(next) === routeKey(this.current)) {
      return;
    }
    const nextHistory = [...this.history, this.current];
    if (nextHistory.length > MAX_HISTORY) {
      nextHistory.splice(0, nextHistory.length - MAX_HISTORY);
    }
    this.history = nextHistory;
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
    if (this.history.length === 0) {
      return false;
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
    this.current = initial;
    this.history = [];
    this.focusMode = false;
  }
}

export function createViewRouter(initial: AppRoute = { kind: 'today' }): ViewRouter {
  return new ViewRouter(initial);
}

export const viewRouter = createViewRouter();
