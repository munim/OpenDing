import {
  localTodayIso,
  type Snapshot,
  type Task,
  type UserTaskPlan,
} from '../../lib/engine/client';
import {
  extractChecklistItems,
  sortChecklistItems,
  type ChecklistItemEntity,
} from '../checklists/model';
import {
  buildPlanMap,
  extractHeadings,
  extractTags,
  getTaskProjectId,
  isTaskClosed,
  isTaskInToday,
} from '../views/model';

export interface MarkdownExportOptions {
  todayIso?: string;
  userId?: string;
}

function formatEffort(minutes: number): string {
  if (minutes >= 60 && minutes % 60 === 0) {
    return `${minutes / 60}h`;
  }
  return `${minutes}m`;
}

function formatTaskBlock(
  task: Task,
  options: {
    plan?: UserTaskPlan;
    tagById: Map<string, string>;
    checklistByTask: Map<string, ChecklistItemEntity[]>;
    includeProjectName?: string;
  },
): string[] {
  const checkbox =
    task.lifecycle.status === 'completed'
      ? '[x]'
      : task.lifecycle.status === 'canceled'
        ? '[-]'
        : '[ ]';

  const metaParts: string[] = [];
  if (options.includeProjectName) {
    metaParts.push(`*(${options.includeProjectName})*`);
  }
  if (task.deadline) {
    metaParts.push(`due ${task.deadline}`);
  }
  if (
    options.plan &&
    typeof options.plan.planning === 'object' &&
    options.plan.planning !== null &&
    'scheduled' in options.plan.planning
  ) {
    metaParts.push(`when ${options.plan.planning.scheduled}`);
  }
  if (task.effort_minutes && task.effort_minutes > 0) {
    metaParts.push(`~${formatEffort(task.effort_minutes)}`);
  }
  for (const tagId of task.tag_ids) {
    const tagName = options.tagById.get(tagId);
    if (tagName) {
      const clean = tagName.startsWith('#') ? tagName : `#${tagName}`;
      metaParts.push(clean);
    }
  }
  if (task.source_url) {
    metaParts.push(`[link](${task.source_url})`);
  }

  const suffix = metaParts.length > 0 ? ` — ${metaParts.join(' · ')}` : '';
  const lines: string[] = [`- ${checkbox} ${task.title}${suffix}`];

  const trimmedNotes = task.notes.trim();
  if (trimmedNotes.length > 0) {
    for (const noteLine of trimmedNotes.split(/\r?\n/)) {
      lines.push(noteLine.length > 0 ? `  > ${noteLine}` : '  >');
    }
  }

  const checklist = options.checklistByTask.get(task.id) ?? [];
  for (const item of checklist) {
    lines.push(`  - [${item.completed ? 'x' : ' '}] ${item.text}`);
  }

  return lines;
}

/**
 * Generates a clean, readable Markdown export covering Inbox, Today, Active
 * Projects (with headings, notes, tasks, and checklists), Areas, Someday, and
 * Logbook.
 */
export function exportSnapshotToMarkdown(
  snapshot: Snapshot,
  options: MarkdownExportOptions = {},
): string {
  const todayIso = options.todayIso ?? localTodayIso();
  const planByTask = buildPlanMap(snapshot.user_task_plans, options.userId);
  const tags = extractTags(snapshot.tags);
  const tagById = new Map(tags.map((t) => [t.id, t.name]));
  const headings = extractHeadings(snapshot.headings).filter((h) => h.archived_at === null);
  const checklistItems = extractChecklistItems(snapshot.checklist_items);
  const checklistByTask = new Map<string, ChecklistItemEntity[]>();
  const projectById = new Map(snapshot.projects.map((p) => [p.id, p]));
  const areaById = new Map(snapshot.areas.map((a) => [a.id, a]));

  for (const item of checklistItems) {
    if (!checklistByTask.has(item.task_id)) {
      checklistByTask.set(
        item.task_id,
        sortChecklistItems(item.task_id, checklistItems, snapshot.order_entries ?? []),
      );
    }
  }

  const nonTrashedTasks = snapshot.tasks.filter((t) => t.trashed_at === null);
  const openTasks = nonTrashedTasks.filter((t) => !t.logged_at && !isTaskClosed(t));

  const inboxTasks = openTasks.filter((t) => t.processing === 'inbox');
  const todayTasks = openTasks.filter((t) => isTaskInToday(t, planByTask.get(t.id), todayIso));
  const todayDaytime = todayTasks.filter((t) => !planByTask.get(t.id)?.evening_intent);
  const todayEvening = todayTasks.filter((t) => Boolean(planByTask.get(t.id)?.evening_intent));

  const activeProjects = snapshot.projects.filter(
    (p) => p.trashed_at === null && p.logged_at === null && p.lifecycle.status === 'open' && p.planning !== 'someday',
  );
  const somedayProjects = snapshot.projects.filter(
    (p) => p.trashed_at === null && p.logged_at === null && p.lifecycle.status === 'open' && p.planning === 'someday',
  );
  const somedayTasks = openTasks.filter(
    (t) => t.processing === 'processed' && planByTask.get(t.id)?.planning === 'someday',
  );
  const loggedTasks = nonTrashedTasks.filter((t) => t.logged_at !== null || isTaskClosed(t));
  const loggedProjects = snapshot.projects.filter(
    (p) => p.trashed_at === null && (p.logged_at !== null || p.lifecycle.status !== 'open'),
  );

  const lines: string[] = [
    '# OpenDing Export',
    '',
    `Exported: ${todayIso} · ${nonTrashedTasks.length} tasks · ${snapshot.projects.filter((p) => !p.trashed_at).length} projects · ${snapshot.areas.length} areas`,
    '',
  ];

  // Inbox
  lines.push('## Inbox', '');
  if (inboxTasks.length === 0) {
    lines.push('_Empty_', '');
  } else {
    for (const task of inboxTasks) {
      lines.push(
        ...formatTaskBlock(task, {
          plan: planByTask.get(task.id),
          tagById,
          checklistByTask,
        }),
      );
    }
    lines.push('');
  }

  // Today
  lines.push('## Today', '');
  if (todayTasks.length === 0) {
    lines.push('_No tasks scheduled for Today_', '');
  } else {
    for (const task of todayDaytime) {
      const pid = getTaskProjectId(task);
      lines.push(
        ...formatTaskBlock(task, {
          plan: planByTask.get(task.id),
          tagById,
          checklistByTask,
          includeProjectName: pid ? projectById.get(pid)?.title : undefined,
        }),
      );
    }
    if (todayEvening.length > 0) {
      if (todayDaytime.length > 0) lines.push('');
      lines.push('### This Evening', '');
      for (const task of todayEvening) {
        const pid = getTaskProjectId(task);
        lines.push(
          ...formatTaskBlock(task, {
            plan: planByTask.get(task.id),
            tagById,
            checklistByTask,
            includeProjectName: pid ? projectById.get(pid)?.title : undefined,
          }),
        );
      }
    }
    lines.push('');
  }

  // Active Projects
  lines.push('## Active Projects', '');
  if (activeProjects.length === 0) {
    lines.push('_No active projects_', '');
  } else {
    for (const project of activeProjects) {
      const areaName = project.area_id ? areaById.get(project.area_id)?.name : undefined;
      const meta: string[] = [];
      if (areaName) meta.push(`Area: ${areaName}`);
      if (project.deadline) meta.push(`Due: ${project.deadline}`);
      lines.push(`### ${project.title}`);
      if (meta.length > 0) {
        lines.push(`_${meta.join(' · ')}_`);
      }
      lines.push('');
      if (project.notes.trim().length > 0) {
        lines.push(project.notes.trim(), '');
      }

      const projTasks = openTasks.filter((t) => getTaskProjectId(t) === project.id);
      const unheadedTasks = projTasks.filter(
        (t) =>
          t.parent &&
          'project' in t.parent &&
          t.parent.project.heading_id === null,
      );
      const projHeadings = headings.filter((h) => h.project_id === project.id);

      for (const task of unheadedTasks) {
        lines.push(
          ...formatTaskBlock(task, {
            plan: planByTask.get(task.id),
            tagById,
            checklistByTask,
          }),
        );
      }
      if (unheadedTasks.length > 0) lines.push('');

      for (const heading of projHeadings) {
        const headingTasks = projTasks.filter(
          (t) =>
            t.parent &&
            'project' in t.parent &&
            t.parent.project.heading_id === heading.id,
        );
        lines.push(`#### ${heading.title}`, '');
        if (headingTasks.length === 0) {
          lines.push('_No open tasks_', '');
        } else {
          for (const task of headingTasks) {
            lines.push(
              ...formatTaskBlock(task, {
                plan: planByTask.get(task.id),
                tagById,
                checklistByTask,
              }),
            );
          }
          lines.push('');
        }
      }

      if (unheadedTasks.length === 0 && projHeadings.length === 0) {
        lines.push('_No open tasks_', '');
      }
    }
  }

  // Areas
  lines.push('## Areas', '');
  if (snapshot.areas.length === 0) {
    lines.push('_No areas_', '');
  } else {
    for (const area of snapshot.areas) {
      lines.push(`### ${area.name}`, '');
      const areaProjects = activeProjects.filter((p) => p.area_id === area.id);
      const areaTasks = openTasks.filter(
        (t) => t.parent && 'area' in t.parent && t.parent.area === area.id,
      );
      if (areaProjects.length > 0) {
        lines.push(`Projects: ${areaProjects.map((p) => p.title).join(', ')}`, '');
      }
      if (areaTasks.length > 0) {
        for (const task of areaTasks) {
          lines.push(
            ...formatTaskBlock(task, {
              plan: planByTask.get(task.id),
              tagById,
              checklistByTask,
            }),
          );
        }
        lines.push('');
      } else if (areaProjects.length === 0) {
        lines.push('_No open items_', '');
      }
    }
  }

  // Someday
  lines.push('## Someday', '');
  if (somedayProjects.length === 0 && somedayTasks.length === 0) {
    lines.push('_Empty_', '');
  } else {
    for (const project of somedayProjects) {
      lines.push(`- **Project:** ${project.title}`);
    }
    for (const task of somedayTasks) {
      lines.push(
        ...formatTaskBlock(task, {
          plan: planByTask.get(task.id),
          tagById,
          checklistByTask,
        }),
      );
    }
    lines.push('');
  }

  // Logbook
  lines.push('## Logbook', '');
  if (loggedTasks.length === 0 && loggedProjects.length === 0) {
    lines.push('_No completed items_', '');
  } else {
    for (const project of loggedProjects) {
      lines.push(`- [x] **Project:** ${project.title}`);
    }
    for (const task of loggedTasks) {
      const pid = getTaskProjectId(task);
      lines.push(
        ...formatTaskBlock(task, {
          plan: planByTask.get(task.id),
          tagById,
          checklistByTask,
          includeProjectName: pid ? projectById.get(pid)?.title : undefined,
        }),
      );
    }
    lines.push('');
  }

  return `${lines.join('\n').trimEnd()}\n`;
}
