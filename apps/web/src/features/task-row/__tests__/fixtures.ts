import type { Area, Project, Task, UserTaskPlan } from '../../../lib/engine/client';
import type { TagEntity, TaskRowContext } from '../../views/model';
import type { TaskRowInput } from '../rowModel';

export const today = '2026-12-02';
export const yesterday = '2026-12-01';
const stamps = { created_by: 'user', updated_by: 'user', created_at: 1, updated_at: 1 };

export function context(task: Partial<Task> = {}, overrides: Partial<TaskRowContext> = {}): TaskRowContext {
  return {
    task: {
      ...stamps,
      id: 't1',
      title: 'Review the launch plan',
      notes: '',
      lifecycle: { status: 'open' },
      processing: 'processed',
      parent: null,
      deadline: null,
      effort_minutes: null,
      logged_at: null,
      trashed_at: null,
      assignee_id: null,
      completed_by: null,
      repeat_occurrence: null,
      source_url: null,
      tag_ids: [],
      ...task,
    },
    isEvening: false,
    isOverdue: false,
    isToday: false,
    todayIso: today,
    tags: [],
    ...overrides,
  };
}

export function plan(planning: UserTaskPlan['planning']): UserTaskPlan {
  return { task_id: 't1', user_id: 'user', planning, evening_intent: false, today_order: null, updated_at: 1 };
}

const area: Area = { ...stamps, id: 'a1', name: 'Work', tag_ids: ['t-do', 't-area', 't-project'] };
const project: Project = {
  ...stamps,
  id: 'p1',
  title: 'Launch',
  area_id: area.id,
  tag_ids: ['t-project', 't-do'],
  notes: '',
  planning: 'active',
  deadline: null,
  evening_intent: false,
  lifecycle: { status: 'open' },
  logged_at: null,
  trashed_at: null,
};
const tags: TagEntity[] = [
  { id: 't-area', name: 'work', parent_id: null, shortcut_slot: null },
  { id: 't-project', name: 'launch', parent_id: null, shortcut_slot: null },
  { id: 't-do', name: '#next', parent_id: null, shortcut_slot: null },
];

export function richInput(variant: TaskRowInput['variant']): TaskRowInput {
  return {
    variant,
    overdueStyle: 'subline',
    context: context({
      parent: { project: { project_id: project.id, heading_id: 'h1' } },
      tag_ids: ['t-do', 't-do', 'missing-tag'],
      notes: '  Draft is attached. ',
      deadline: yesterday,
      effort_minutes: 90,
      repeat_occurrence: { template_id: 'r1', occurrence_date: yesterday },
    }, {
      project,
      area,
      tags,
      plan: plan({ scheduled: yesterday }),
      isToday: true,
      showStartPrefix: true,
      showTodayStar: true,
      showProjectBadge: true,
      showStopDate: true,
    }),
    projects: [project],
    areas: [area],
    headings: [{ id: 'h1', project_id: project.id, title: 'Review', archived_at: null }],
    checklistItems: [{ completed: true }, { completed: false }],
    reminder: { id: 'n1', task_id: 't1', state: 'pending', timezone: 'UTC', time: '09:30' },
    isShared: true,
    assigneeLabel: 'Avery',
    completedByLabel: 'Rowan',
  };
}
