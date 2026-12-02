import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  formatEffort,
  groupTasksByHierarchy,
  parseNaturalDateHint,
} from './model';
import {
  createViewRouter,
  parseRouteFromHash,
  routeLabel,
  routeToHash,
  viewRouter,
  type AppRoute,
  type ViewRouter,
} from './router.svelte';
import type { Area, Project, Task } from '../../lib/engine/client';

describe('ViewRouter reactive store', () => {
  it('switches across built-in, entity, tag, and special views with back history and Focus Mode', () => {
    const router = createViewRouter({ kind: 'today' });
    expect(router.current).toEqual({ kind: 'today' });
    expect(router.canGoBack).toBe(false);
    expect(router.focusMode).toBe(false);

    // Duplicate navigation is a no-op
    router.navigate('today');
    expect(router.history).toHaveLength(0);

    router.navigate('inbox');
    router.openProject('p-1');
    router.openArea('a-1');
    router.openTag('#deep-work');
    router.navigate('deadlines');

    expect(router.current).toEqual({ kind: 'deadlines' });
    expect(router.canGoBack).toBe(true);
    expect(router.history).toHaveLength(5);

    expect(router.back()).toBe(true);
    expect(router.current).toEqual({ kind: 'global-tag', tag: 'deep-work' });
    expect(routeLabel(router.current)).toBe('#deep-work');

    expect(router.back()).toBe(true);
    expect(router.current).toEqual({ kind: 'area', id: 'a-1' });

    expect(router.toggleFocusMode()).toBe(true);
    expect(router.focusMode).toBe(true);
    expect(router.toggleFocusMode()).toBe(false);
  });
});

describe('view route hash codec', () => {
  it.each<[AppRoute, string]>([
    [{ kind: 'inbox' }, '#/inbox'],
    [{ kind: 'today' }, '#/today'],
    [{ kind: 'upcoming' }, '#/upcoming'],
    [{ kind: 'anytime' }, '#/anytime'],
    [{ kind: 'someday' }, '#/someday'],
    [{ kind: 'logbook' }, '#/logbook'],
    [{ kind: 'trash' }, '#/trash'],
    [{ kind: 'tomorrow' }, '#/tomorrow'],
    [{ kind: 'deadlines' }, '#/deadlines'],
    [{ kind: 'repeating' }, '#/repeating'],
    [{ kind: 'all-projects' }, '#/all-projects'],
    [{ kind: 'logged-projects' }, '#/logged-projects'],
    [{ kind: 'project', id: 'release/v1?#' }, '#/project/release%2Fv1%3F%23'],
    [{ kind: 'area', id: 'a 50%/v2' }, '#/area/a%2050%25%2Fv2'],
    [{ kind: 'global-tag', tag: 'Café & R+D / #work' }, '#/tag/Caf%C3%A9%20%26%20R%2BD%20%2F%20%23work'],
  ])('round-trips %o through %s', (route, hash) => {
    expect(routeToHash(route)).toBe(hash);
    expect(parseRouteFromHash(hash)).toEqual(route);
  });

  it.each([
    '', '#', '#/', '#today', '/today', '#/unknown', '#/today/', '#/today/extra',
    '#/project', '#/project/', '#/area/a/b', '#/tag/a#b', '#/tag/a?b', '#/tag/a b',
    '#/project/%', '#/area/%ZZ', '#/tag/%FF',
  ])('rejects invalid hash %j', (hash) => {
    expect(parseRouteFromHash(hash)).toBeNull();
  });
});

function nextBrowserEvent(event: 'popstate' | 'hashchange'): Promise<void> {
  return new Promise((resolve) => {
    window.addEventListener(event, () => resolve(), { once: true });
  });
}

async function traverseBrowser(direction: 'back' | 'forward'): Promise<void> {
  const changed = nextBrowserEvent('popstate');
  window.history[direction]();
  await changed;
}

async function changeHash(hash: string): Promise<void> {
  const changed = nextBrowserEvent('hashchange');
  window.location.hash = hash;
  await changed;
}

describe('ViewRouter browser history', () => {
  let router: ViewRouter | undefined;
  const path = '/workspace?mode=local';

  beforeAll(() => viewRouter.destroy());
  beforeEach(() => window.history.pushState(null, '', path));
  afterEach(() => router?.destroy());

  function syncedRouter(url = path): ViewRouter {
    window.history.replaceState(null, '', url);
    router = createViewRouter(undefined, { syncUrl: true });
    return router;
  }

  it.each<[string, AppRoute]>([
    ['#/project/p%2F1', { kind: 'project', id: 'p/1' }],
    ['#/area/a%201', { kind: 'area', id: 'a 1' }],
    ['#/tag/caf%C3%A9', { kind: 'global-tag', tag: 'café' }],
    ['#/upcoming', { kind: 'upcoming' }],
    ['#/project/%FF', { kind: 'today' }],
    ['', { kind: 'today' }],
  ])('loads %j without adding a Back entry', (hash, route) => {
    const length = window.history.length;
    const current = syncedRouter(path + hash);
    expect(current.current).toEqual(route);
    expect(current.canGoBack).toBe(false);
    expect(window.history.length).toBe(length);
    expect(window.location.hash).toBe(hash);
  });

  it('uses the same Back/Forward entries for app and native navigation', async () => {
    const current = syncedRouter();
    const length = window.history.length;
    current.openTag('Deep Work');
    current.openTag('deep work');
    current.openProject('p/1');
    expect(window.location.href).toBe(`${window.location.origin}${path}#/project/p%2F1`);
    expect(window.history.length).toBe(length + 2);
    expect(current.previous).toEqual({ kind: 'global-tag', tag: 'Deep Work' });

    const popped = nextBrowserEvent('popstate');
    expect(current.back()).toBe(true);
    await popped;
    expect(window.location.hash).toBe('#/tag/Deep%20Work');
    expect(current.history).toEqual([{ kind: 'today' }]);

    await traverseBrowser('back');
    expect(current.current).toEqual({ kind: 'today' });
    expect(current.canGoBack).toBe(false);
    expect(current.back()).toBe(false);

    await traverseBrowser('forward');
    await traverseBrowser('forward');
    expect(current.current).toEqual({ kind: 'project', id: 'p/1' });
    expect(current.history).toEqual([{ kind: 'today' }, { kind: 'global-tag', tag: 'Deep Work' }]);
    expect(window.history.length).toBe(length + 2);
  });

  it('queues only one app Back before the browser applies it', async () => {
    const current = syncedRouter(path + '#/today');
    current.navigate('inbox');
    expect(current.canGoBack).toBe(true);

    const back = vi.spyOn(window.history, 'back').mockImplementation(() => {});
    try {
      const first = current.back();
      const repeated = current.back();
      expect(back).toHaveBeenCalledTimes(1);
      expect(first).toBe(true);
      expect(repeated).toBe(false);
      expect(current.canGoBack).toBe(false);
      expect(current.current).toEqual({ kind: 'inbox' });
    } finally {
      back.mockRestore();
    }

    await traverseBrowser('back');
    expect(current.current).toEqual({ kind: 'today' });
    expect(current.canGoBack).toBe(false);
    expect(current.back()).toBe(false);
    await traverseBrowser('forward');
    expect(current.current).toEqual({ kind: 'inbox' });
    expect(current.canGoBack).toBe(true);
  });

  it('adopts external hash entries, including a replacement for the Forward branch', async () => {
    const current = syncedRouter(path + '#/inbox');
    current.navigate('deadlines');
    current.navigate('upcoming');
    const length = window.history.length;
    await traverseBrowser('back');

    // Simulate an external hash link and deliver only hashchange, without popstate.
    window.history.pushState(null, '', '#/area/a%201');
    window.dispatchEvent(new HashChangeEvent('hashchange'));
    window.dispatchEvent(new HashChangeEvent('hashchange'));
    expect(current.current).toEqual({ kind: 'area', id: 'a 1' });
    expect(current.history).toEqual([{ kind: 'inbox' }, { kind: 'deadlines' }]);
    expect(window.history.length).toBe(length);

    await changeHash('#/tag/%FF');
    expect(current.current).toEqual({ kind: 'today' });
    expect(current.previous).toEqual({ kind: 'area', id: 'a 1' });
    const popped = nextBrowserEvent('popstate');
    expect(current.back()).toBe(true);
    await popped;
    expect(current.current).toEqual({ kind: 'area', id: 'a 1' });
    await traverseBrowser('forward');
    expect(current.current).toEqual({ kind: 'today' });
    expect(current.history).toHaveLength(3);
    expect(window.history.length).toBe(length + 1);
  });

  it('restores a tracked entry on reload and resets it without pushing another entry', async () => {
    let current = syncedRouter(path + '#/inbox');
    current.navigate('logbook');
    current.destroy();
    current = createViewRouter(undefined, { syncUrl: true });
    router = current;
    expect(current.current).toEqual({ kind: 'logbook' });
    expect(current.previous).toEqual({ kind: 'inbox' });

    current.setFocusMode(true);
    const length = window.history.length;
    current.reset({ kind: 'inbox' });
    expect(window.location.hash).toBe('#/inbox');
    expect(current.focusMode).toBe(false);
    expect(current.canGoBack).toBe(false);
    expect(window.history.length).toBe(length);

    // Both entries now have the same hash, so native navigation emits only popstate.
    await traverseBrowser('back');
    expect(current.current).toEqual({ kind: 'inbox' });
    expect(current.canGoBack).toBe(false);
    await traverseBrowser('forward');
    expect(current.canGoBack).toBe(false);

    current.reset();
    expect(current.current).toEqual({ kind: 'today' });
    expect(window.location.href).toBe(`${window.location.origin}${path}#/today`);
    expect(window.history.length).toBe(length);
  });

  it('detaches browser listeners and continues in memory after destroy', async () => {
    const current = syncedRouter();
    current.navigate('inbox');
    current.destroy();
    await traverseBrowser('back');
    await changeHash('#/tag/untracked');
    expect(current.current).toEqual({ kind: 'inbox' });
    expect(current.back()).toBe(true);
    expect(current.current).toEqual({ kind: 'today' });
    expect(window.location.hash).toBe('#/tag/untracked');
  });

  it.each(['/quick-entry', '/quick-entry/', '/invite/token'])('leaves pathname route %s untouched', (pathname) => {
    const url = `${pathname}?mode=local#/upcoming`;
    const length = window.history.length;
    const current = syncedRouter(url);
    expect(current.current).toEqual({ kind: 'today' });
    current.navigate('inbox');
    current.reset();
    expect(window.location.href).toBe(window.location.origin + url);
    expect(window.history.state).toBeNull();
    expect(window.history.length).toBe(length);
  });

  it('syncs after the invite handler returns to the workspace', () => {
    const current = syncedRouter('/invite/token');
    window.history.replaceState({}, '', path);
    current.openProject('p-1');
    expect(window.location.href).toBe(`${window.location.origin}${path}#/project/p-1`);
    expect(current.previous).toEqual({ kind: 'today' });
  });

  it('supports an explicitly in-memory instance on a workspace URL', () => {
    const url = path + '#/upcoming';
    window.history.replaceState(null, '', url);
    const current = createViewRouter({ kind: 'today' }, { syncUrl: false });
    expect(current.current).toEqual({ kind: 'today' });
    current.navigate('inbox');
    expect(current.back()).toBe(true);
    expect(current.current).toEqual({ kind: 'today' });
    expect(window.location.href).toBe(window.location.origin + url);
  });
});

describe('view model helpers', () => {
  it('parses natural date hints for Inbox quick scheduling', () => {
    const today = '2026-11-27';
    expect(parseNaturalDateHint('today', today)).toMatchObject({
      planning: { scheduled: '2026-11-27' },
      evening: false,
    });
    expect(parseNaturalDateHint('tonight', today)).toMatchObject({
      planning: { scheduled: '2026-11-27' },
      evening: true,
    });
    expect(parseNaturalDateHint('tomorrow', today)).toMatchObject({
      planning: { scheduled: '2026-11-28' },
      evening: false,
    });
    expect(parseNaturalDateHint('someday', today)).toMatchObject({
      planning: 'someday',
      evening: false,
    });
    expect(parseNaturalDateHint('in 3 days', today)).toMatchObject({
      planning: { scheduled: '2026-11-30' },
      evening: false,
    });
    expect(parseNaturalDateHint('2026-12-15', today)).toMatchObject({
      planning: { scheduled: '2026-12-15' },
      evening: false,
    });
    expect(parseNaturalDateHint('invalid-xyz', today)).toBeNull();
  });

  it('formats effort durations and groups tasks while omitting empty groups', () => {
    expect(formatEffort(25)).toBe('25m');
    expect(formatEffort(90)).toBe('1h 30m');
    expect(formatEffort(120)).toBe('2h');

    const areas: Area[] = [
      { id: 'a1', name: 'Work', tag_ids: [], created_by: 'u', updated_by: 'u', created_at: 1, updated_at: 1 },
      { id: 'a-empty', name: 'Empty Area', tag_ids: [], created_by: 'u', updated_by: 'u', created_at: 1, updated_at: 1 },
    ];
    const projects: Project[] = [
      {
        id: 'p1',
        title: 'Release',
        notes: '',
        area_id: 'a1',
        planning: 'active',
        deadline: null,
        evening_intent: false,
        lifecycle: { status: 'open' },
        logged_at: null,
        trashed_at: null,
        tag_ids: [],
        created_by: 'u',
        updated_by: 'u',
        created_at: 1,
        updated_at: 1,
      },
      {
        id: 'p-empty',
        title: 'Unused',
        notes: '',
        area_id: null,
        planning: 'active',
        deadline: null,
        evening_intent: false,
        lifecycle: { status: 'open' },
        logged_at: null,
        trashed_at: null,
        tag_ids: [],
        created_by: 'u',
        updated_by: 'u',
        created_at: 1,
        updated_at: 1,
      },
    ];
    const mkTask = (id: string, parent: Task['parent']): Task => ({
      id,
      title: id,
      notes: '',
      processing: 'processed',
      parent,
      deadline: null,
      effort_minutes: null,
      lifecycle: { status: 'open' },
      logged_at: null,
      trashed_at: null,
      assignee_id: null,
      created_by: 'u',
      updated_by: 'u',
      completed_by: null,
      repeat_occurrence: null,
      source_url: null,
      tag_ids: [],
      created_at: 1,
      updated_at: 1,
    });

    const grouped = groupTasksByHierarchy(
      [
        mkTask('loose-1', null),
        mkTask('proj-1', { project: { project_id: 'p1', heading_id: null } }),
      ],
      areas,
      projects,
    );

    expect(grouped.loose.map((t) => t.id)).toEqual(['loose-1']);
    expect(grouped.groups).toHaveLength(1);
    expect(grouped.groups[0]?.id).toBe('p1');
  });
});
