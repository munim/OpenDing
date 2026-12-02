import type { Project, Task, UserTaskPlan } from '../../lib/engine/client';
import type { IconName } from '../../lib/icons/icons';
import { OVERDUE_STYLE_LABELS } from '../../lib/ui/overdueStyle.svelte';
import { cleanTagName, groupChecklistByTask } from '../task-editor/model';
import {
  buildPlanMap,
  computeProjectProgress,
  getTaskProjectId,
  getTaskScheduledDate,
  isTaskClosed,
  isTaskEvening,
  isTaskInArchivedHeading,
  isTaskInInbox,
  isTaskInToday,
} from '../views/model';
import type { AppRoute } from '../views/router.svelte';
import {
  PALETTE_SCOPES,
  type PaletteEntry,
  type PaletteIconTone,
  type PaletteScope,
  type PaletteSearchInput,
} from './types';

interface BuiltInListSpec {
  id: string;
  label: string;
  icon: IconName;
  tone: PaletteIconTone;
  route: AppRoute;
  meta: string;
}

const SYSTEM_LISTS: readonly BuiltInListSpec[] = [
  { id: 'inbox', label: 'Inbox', icon: 'inbox', tone: 'inbox', route: { kind: 'inbox' }, meta: 'List' },
  { id: 'today', label: 'Today', icon: 'star', tone: 'today', route: { kind: 'today' }, meta: 'List' },
  { id: 'upcoming', label: 'Upcoming', icon: 'calendar', tone: 'upcoming', route: { kind: 'upcoming' }, meta: 'List' },
  { id: 'anytime', label: 'Anytime', icon: 'layers', tone: 'anytime', route: { kind: 'anytime' }, meta: 'List' },
  { id: 'someday', label: 'Someday', icon: 'archive-box', tone: 'someday', route: { kind: 'someday' }, meta: 'List' },
  { id: 'logbook', label: 'Logbook', icon: 'check-circle', tone: 'logbook', route: { kind: 'logbook' }, meta: 'List' },
  { id: 'trash', label: 'Trash', icon: 'trash', tone: 'trash', route: { kind: 'trash' }, meta: 'List' },
];

const SPECIAL_VIEWS: readonly BuiltInListSpec[] = [
  { id: 'tomorrow', label: 'Tomorrow', icon: 'sun', tone: 'today', route: { kind: 'tomorrow' }, meta: 'Special View' },
  { id: 'deadlines', label: 'Deadlines', icon: 'flag', tone: 'danger', route: { kind: 'deadlines' }, meta: 'Special View' },
  { id: 'repeating', label: 'Repeating', icon: 'repeat', tone: 'accent', route: { kind: 'repeating' }, meta: 'Special View' },
  { id: 'all-projects', label: 'All Projects', icon: 'layers', tone: 'anytime', route: { kind: 'all-projects' }, meta: 'Special View' },
  { id: 'logged-projects', label: 'Logged Projects', icon: 'check-circle', tone: 'logbook', route: { kind: 'logged-projects' }, meta: 'Special View' },
];

export function cycleScope(current: PaletteScope, delta: 1 | -1): PaletteScope {
  const idx = PALETTE_SCOPES.findIndex((tab) => tab.id === current);
  const safeIdx = idx === -1 ? 0 : idx;
  const nextIdx = (safeIdx + delta + PALETTE_SCOPES.length) % PALETTE_SCOPES.length;
  return PALETTE_SCOPES[nextIdx]!.id;
}

export function resolveTaskRoute(
  task: Task,
  plan: UserTaskPlan | undefined,
  todayIso: string,
): AppRoute {
  if (task.trashed_at !== null) {
    return { kind: 'trash' };
  }
  if (task.logged_at !== null) {
    return { kind: 'logbook' };
  }
  if (isTaskInInbox(task)) {
    return { kind: 'inbox' };
  }
  if (isTaskInToday(task, plan, todayIso)) {
    return { kind: 'today' };
  }
  const projectId = getTaskProjectId(task);
  if (projectId) {
    return { kind: 'project', id: projectId };
  }
  if (task.parent && 'area' in task.parent) {
    return { kind: 'area', id: task.parent.area };
  }
  if (plan?.planning === 'someday') {
    return { kind: 'someday' };
  }
  const scheduled = getTaskScheduledDate(plan);
  if (scheduled && scheduled > todayIso) {
    return { kind: 'upcoming' };
  }
  return { kind: 'anytime' };
}

function truncateSnippet(text: string, maxLen = 48): string {
  const singleLine = text.replace(/\s+/g, ' ').trim();
  if (singleLine.length <= maxLen) return singleLine;
  return `${singleLine.slice(0, maxLen - 1)}…`;
}

export function buildPaletteEntries(input: PaletteSearchInput): {
  entries: PaletteEntry[];
  canDeepSearch: boolean;
} {
  const trimmed = input.query.trim();
  const q = trimmed.toLowerCase();
  const qNoHash = q.replace(/^#+/, '');
  const want = (cat: Exclude<PaletteScope, 'all'>): boolean =>
    input.scope === 'all' || input.scope === cat;

  const entries: PaletteEntry[] = [];
  const planByTask = buildPlanMap(input.plans, input.userId);
  const projectById = new Map<string, Project>(input.projects.map((p) => [p.id, p]));
  const tagById = new Map(input.tags.map((t) => [t.id, cleanTagName(t.name)]));
  const checklistByTask = groupChecklistByTask(input.checklistItems);

  // 1. Lists & Projects + Areas + Special Views
  if (want('lists')) {
    for (const item of SYSTEM_LISTS) {
      if (!q || item.label.toLowerCase().includes(q) || item.meta.toLowerCase().includes(q)) {
        entries.push({
          id: `list:${item.id}`,
          group: 'Lists & Projects',
          title: item.label,
          meta: item.meta,
          icon: item.icon,
          iconTone: item.tone,
          route: item.route,
        });
      }
    }

    const activeProjects = input.projects.filter(
      (p) => !p.trashed_at && (input.deepSearch || (!p.logged_at && p.lifecycle.status === 'open')),
    );
    for (const proj of activeProjects) {
      const titleMatch = !q || proj.title.toLowerCase().includes(q);
      const notesMatch =
        input.deepSearch && Boolean(q) && proj.notes.toLowerCase().includes(q);
      if (titleMatch || notesMatch) {
        const prog = computeProjectProgress(proj.id, input.tasks, input.archivedHeadingIds);
        const isLoggedProj = proj.logged_at !== null || proj.lifecycle.status !== 'open';
        entries.push({
          id: `project:${proj.id}`,
          group: 'Lists & Projects',
          title: proj.title,
          meta: isLoggedProj
            ? 'Logged Project'
            : notesMatch && !titleMatch
              ? 'Project · Notes'
              : prog.open > 0
                ? `Project · ${prog.open} open`
                : 'Project',
          progressPie: isLoggedProj ? 1 : prog.ratio,
          route: { kind: 'project', id: proj.id },
          matchHint: notesMatch && !titleMatch ? truncateSnippet(proj.notes) : undefined,
        });
      }
    }

    for (const area of input.areas) {
      if (!q || area.name.toLowerCase().includes(q) || 'area'.includes(q)) {
        entries.push({
          id: `area:${area.id}`,
          group: 'Lists & Projects',
          title: area.name,
          meta: 'Area',
          icon: 'folder',
          iconTone: 'default',
          route: { kind: 'area', id: area.id },
        });
      }
    }

    for (const spec of SPECIAL_VIEWS) {
      const matches = !q || spec.label.toLowerCase().includes(q) || spec.meta.toLowerCase().includes(q);
      if (matches && (input.scope === 'lists' || q.length > 0)) {
        entries.push({
          id: `special:${spec.id}`,
          group: 'Special Views',
          title: spec.label,
          meta: spec.meta,
          icon: spec.icon,
          iconTone: spec.tone,
          route: spec.route,
        });
      }
    }
  }

  // 2. #Tags
  if (want('tags')) {
    const tagNames = Array.from(
      new Set(input.tags.map((t) => cleanTagName(t.name)).filter(Boolean)),
    ).sort((a, b) => a.localeCompare(b));

    for (const tagName of tagNames) {
      const lower = tagName.toLowerCase();
      const matches =
        !q || lower.includes(q) || `#${lower}`.includes(q) || (qNoHash.length > 0 && lower.includes(qNoHash));
      if (matches && (input.scope === 'tags' || q.length > 0)) {
        entries.push({
          id: `tag:${tagName}`,
          group: '#Tags',
          title: `#${tagName}`,
          meta: 'Global Tag',
          icon: 'tag',
          iconTone: 'teal',
          route: { kind: 'global-tag', tag: tagName },
        });
      }
    }
  }

  // 3. To-Dos (Stage 1: Open titles & tags; Stage 2 Deep Search: notes, checklists, project notes & Logbook)
  if (want('tasks') && (q.length > 0 || input.scope === 'tasks')) {
    const pool = input.tasks.filter((task) => {
      if (task.trashed_at !== null) return false;
      if (task.logged_at === null && isTaskInArchivedHeading(task, input.archivedHeadingIds)) {
        return false;
      }
      if (input.deepSearch) return true;
      return !isTaskClosed(task) && task.logged_at === null;
    });

    let matchedTasks = 0;
    for (const task of pool) {
      if (matchedTasks >= 14) break;
      const titleHit = !q || task.title.toLowerCase().includes(q);
      const tagHit =
        Boolean(q) &&
        task.tag_ids.some((id) => {
          const name = tagById.get(id)?.toLowerCase() ?? '';
          return name.includes(qNoHash || q);
        });

      let deepHit = false;
      let matchHint: string | undefined;

      if (input.deepSearch && q) {
        if (task.notes.toLowerCase().includes(q)) {
          deepHit = true;
          matchHint = `Note: ${truncateSnippet(task.notes)}`;
        } else {
          const items = checklistByTask.get(task.id) ?? [];
          const hitItem = items.find((item) => item.text.toLowerCase().includes(q));
          if (hitItem) {
            deepHit = true;
            matchHint = `Checklist: ${truncateSnippet(hitItem.text)}`;
          } else {
            const projId = getTaskProjectId(task);
            const proj = projId ? projectById.get(projId) : undefined;
            if (proj && proj.notes.toLowerCase().includes(q)) {
              deepHit = true;
              matchHint = `Project note (${proj.title}): ${truncateSnippet(proj.notes)}`;
            }
          }
        }
      }

      if (!titleHit && !tagHit && !deepHit) continue;

      const plan = planByTask.get(task.id);
      const isLogged = task.logged_at !== null;
      const closed = isTaskClosed(task);
      const evening = !closed && !isLogged && isTaskEvening(task, plan, input.todayIso);
      const projId = getTaskProjectId(task);
      const parentTitle = projId ? projectById.get(projId)?.title : undefined;

      const meta = isLogged
        ? 'Logbook'
        : closed
          ? 'Completed'
          : evening
            ? 'This Evening'
            : parentTitle ?? (isTaskInInbox(task) ? 'Inbox' : 'To-Do');

      entries.push({
        id: `task:${task.id}`,
        group: 'To-Dos',
        title: task.title,
        meta,
        icon: isLogged || closed ? 'check-circle' : evening ? 'moon' : 'star',
        iconTone: isLogged || closed ? 'logbook' : evening ? 'evening' : 'default',
        taskId: task.id,
        matchHint: !titleHit ? matchHint : undefined,
      });
      matchedTasks += 1;
    }
  }

  // 4. Commands (plus Special Views when in 'actions' scope or matched by search)
  if (want('actions')) {
    const nextThemeLabel =
      input.resolvedTheme === 'graphite'
        ? 'Switch Theme to Calm Paper'
        : 'Switch Theme to Graphite Dark';
    const activeOverdueStyle = input.overdueStyle ?? 'checkbox';
    const overdueStyleMeta = OVERDUE_STYLE_LABELS[activeOverdueStyle];

    const commands: PaletteEntry[] = [
      {
        id: 'cmd:quick-entry',
        group: 'Commands',
        title: 'Quick Entry',
        meta: 'Capture',
        shortcut: '⌃Space',
        icon: 'bolt',
        iconTone: 'accent',
        command: 'quick-entry',
      },
      {
        id: 'cmd:focus-mode',
        group: 'Commands',
        title: input.focusMode ? 'Exit Focus Mode' : 'Toggle Focus Mode',
        meta: 'View',
        shortcut: 'F',
        icon: 'sidebar',
        iconTone: 'default',
        command: 'focus-mode',
      },
      {
        id: 'cmd:log-completed',
        group: 'Commands',
        title:
          input.unloggedCompletedCount > 0
            ? `Log Completed (${input.unloggedCompletedCount})`
            : 'Log Completed',
        meta: 'Action',
        shortcut: '⇧⌘Y',
        icon: 'check-circle',
        iconTone: 'logbook',
        command: 'log-completed',
      },
      {
        id: 'cmd:switch-theme',
        group: 'Commands',
        title: nextThemeLabel,
        meta: 'Appearance',
        shortcut: 'T',
        icon: input.resolvedTheme === 'graphite' ? 'sun' : 'moon-theme',
        iconTone: 'default',
        command: 'switch-theme',
      },
      {
        id: 'cmd:toggle-overdue-style',
        group: 'Commands',
        title: 'Toggle Overdue Style',
        meta: overdueStyleMeta,
        icon: 'clock',
        iconTone: 'default',
        command: 'toggle-overdue-style',
      },
      {
        id: 'cmd:new-project',
        group: 'Commands',
        title: 'New Project',
        meta: 'Create',
        icon: 'plus',
        iconTone: 'accent',
        command: 'new-project',
      },
      {
        id: 'cmd:new-area',
        group: 'Commands',
        title: 'New Area',
        meta: 'Create',
        icon: 'folder',
        iconTone: 'default',
        command: 'new-area',
      },
      {
        id: 'cmd:manage-tags',
        group: 'Commands',
        title: 'Manage Tags',
        meta: 'Hub',
        icon: 'tag',
        iconTone: 'teal',
        command: 'manage-tags',
      },
      {
        id: 'cmd:shortcuts',
        group: 'Commands',
        title: 'Keyboard Shortcuts',
        meta: 'Reference',
        shortcut: '?',
        icon: 'help',
        iconTone: 'default',
        command: 'shortcuts',
      },
    ];

    for (const cmd of commands) {
      const searchable = `${cmd.title} ${cmd.meta} switch theme calm paper graphite dark`.toLowerCase();
      const overdueSearchable =
        `${cmd.title} ${cmd.meta} overdue style checkbox age subline sub-line context amber carried over carried-over section reschedule`.toLowerCase();
      if (
        !q ||
        cmd.title.toLowerCase().includes(q) ||
        cmd.meta.toLowerCase().includes(q) ||
        (cmd.command === 'switch-theme' && searchable.includes(q)) ||
        (cmd.command === 'toggle-overdue-style' && overdueSearchable.includes(q))
      ) {
        entries.push(cmd);
      }
    }

    if (input.scope === 'actions') {
      for (const spec of SPECIAL_VIEWS) {
        if (!q || spec.label.toLowerCase().includes(q) || spec.meta.toLowerCase().includes(q)) {
          entries.push({
            id: `cmd-special:${spec.id}`,
            group: 'Special Views',
            title: spec.label,
            meta: spec.meta,
            icon: spec.icon,
            iconTone: spec.tone,
            route: spec.route,
          });
        }
      }
    }
  }

  const canDeepSearch =
    trimmed.length > 0 &&
    !input.deepSearch &&
    (input.scope === 'all' || input.scope === 'tasks' || input.scope === 'lists');

  const maxVisible = input.scope === 'all' ? 18 : 24;
  return {
    entries: entries.slice(0, maxVisible),
    canDeepSearch,
  };
}
