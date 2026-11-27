import { describe, expect, it } from 'vitest';
import {
  formatEffort,
  groupTasksByHierarchy,
  parseNaturalDateHint,
} from './model';
import { createViewRouter, routeLabel } from './router.svelte';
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
