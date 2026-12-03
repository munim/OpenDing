import { describe, expect, it } from 'vitest';
import { formatShortDate } from '../../views/model';
import { deriveTaskRowViewModel, type TaskRowVariant } from '../rowModel';
import { context, plan, richInput, today, yesterday } from './fixtures';

const variants = ['editor', 'mobile', 'views'] as const;

function kinds(items: { kind: string }[]) {
  return items.map(({ kind }) => kind);
}

describe.each(variants)('%s overdue model', (variant) => {
  it.each([
    { start: yesterday, deadline: null, checkbox: 'amber', section: null },
    { start: today, deadline: yesterday, checkbox: 'deadline', section: 'deadline' },
    { start: yesterday, deadline: yesterday, checkbox: 'deadline', section: 'deadline' },
    { start: today, deadline: today, checkbox: null, section: null },
  ] as const)('prioritizes missed deadlines for a $start start date and $deadline deadline', (row) => {
    const carried = row.start === yesterday;
    for (const overdueStyle of ['checkbox', 'subline', 'section'] as const) {
      const model = deriveTaskRowViewModel({
        context: context({ deadline: row.deadline }, { plan: plan({ scheduled: row.start }) }),
        variant, overdueStyle,
      });
      expect(model.checkbox.overdueTone).toBe(overdueStyle === 'subline' ? null : row[overdueStyle]);
      expect(model.isOverdue).toBe(carried || row.deadline === yesterday);
      expect(model.isDeadlineOverdue).toBe(row.deadline === yesterday);
      const cue = [...model.meta.subline, ...model.meta.trailing].filter((item) => item.kind.startsWith('overdue-'));
      expect(cue).toHaveLength(carried ? 1 : 0);
      if (carried) {
        expect(cue[0]).toMatchObject({
          label: overdueStyle === 'checkbox' ? '1d' : 'Yesterday',
          tooltip: `Scheduled for ${yesterday}`,
          ariaLabel: `Carried over from yesterday (${yesterday})`,
        });
        expect(model.meta[overdueStyle === 'subline' ? 'subline' : 'trailing']).toContain(cue[0]);
      }
    }
  });

  it.each(['completed', 'canceled', 'logged', 'trashed'] as const)('suppresses carried-over cues on %s tasks', (state) => {
    const input = richInput(variant);
    const task = input.context.task;
    const at = Date.UTC(2026, 11, 2, 12);
    if (state === 'completed' || state === 'canceled') task.lifecycle = { status: state, at };
    if (state === 'logged') task.logged_at = at;
    if (state === 'trashed') task.trashed_at = at;
    const model = deriveTaskRowViewModel({ ...input, overdueStyle: 'checkbox' });
    expect(model).toMatchObject({
      isOpen: false, isOverdue: false, isDeadlineOverdue: false, carriedOver: null,
      isCompleted: state === 'completed', isCanceled: state === 'canceled', isTrashed: state === 'trashed',
      checkbox: { overdueTone: null, disabled: variant !== 'views' && state === 'trashed' },
    });
    const badges = [...model.meta.subline, ...model.meta.trailing];
    expect(badges.find((chip) => chip.kind === 'deadline')?.label).toBe(variant === 'views' ? yesterday : undefined);
    const showStop = variant !== 'mobile' && (state === 'completed' || state === 'canceled');
    expect(Boolean(badges.find((chip) => chip.kind === 'stop-date'))).toBe(showStop);
    if (showStop) {
      expect(badges.find((chip) => chip.kind === 'stop-date')?.label).toMatch(state === 'canceled' ? /^Canceled · / : /^Logged · /);
    }
    expect(badges.find((chip) => chip.kind === 'completed-by')?.label).toBe(
      variant === 'editor' && state === 'completed' ? '· Completed by Rowan' : undefined,
    );
  });
});

it.each([
  ['2026-12-01', '1d overdue', 'overdue'],
  ['2026-12-02', 'Today', 'today'],
  ['2026-12-09', '7d left', 'soon'],
  ['2026-12-10', '2026-12-10', 'normal'],
  ['2026-11-31', undefined, undefined],
] as const)('formats an open row deadline of %s without changing the views raw date', (deadline, label, tone) => {
  for (const variant of variants) {
    const model = deriveTaskRowViewModel({ context: context({ deadline }), variant, overdueStyle: 'checkbox' });
    const chip = model.meta[variant === 'views' ? 'subline' : 'trailing'].find((item) => item.kind === 'deadline');
    expect(chip?.label).toBe(variant === 'views' ? deadline : label);
    expect(chip?.tone).toBe(variant === 'views' ? (tone === 'overdue' ? tone : 'normal') : tone);
  }
});

it('uses the views overdue hint only when no explicit or context date is available', () => {
  const ctx = context({ deadline: yesterday }, { todayIso: undefined, isOverdue: true, plan: plan({ scheduled: yesterday }) });
  const input = { context: ctx, variant: 'views', overdueStyle: 'checkbox' } as const;
  expect(deriveTaskRowViewModel(input)).toMatchObject({ carriedOver: null, checkbox: { overdueTone: 'deadline' } });
  const dated = deriveTaskRowViewModel({ ...input, todayIso: '2026-12-04' });
  expect(dated.carriedOver).toMatchObject({
    compactAgeLabel: '3d', relativeAgeLabel: '3d ago', dateLabel: formatShortDate(yesterday),
    ariaLabel: `Carried over 3 days from ${yesterday}`,
  });
  expect(deriveTaskRowViewModel({ ...input, context: { ...ctx, todayIso: today }, todayIso: yesterday }).isOverdue).toBe(false);
});

it.each([
  ['someday', true], [{ scheduled: '2026-12-03' }, true], [{ scheduled: today }, false], ['active', false],
] as const)('marks later plans as dashed in editor/mobile only (%j)', (planning, later) => {
  for (const variant of variants) {
    const model = deriveTaskRowViewModel({ context: context({}, { plan: plan(planning) }), variant, overdueStyle: 'checkbox' });
    expect(model.checkbox.later).toBe(variant !== 'views' && later);
    expect(model.isOverdue).toBe(false);
  }
});

it('keeps variant-specific metadata order and heading/age cues', () => {
  const editor = deriveTaskRowViewModel(richInput('editor'));
  const mobile = deriveTaskRowViewModel(richInput('mobile'));
  const views = deriveTaskRowViewModel(richInput('views'));
  expect(kinds(editor.meta.title)).toEqual(['reminder', 'repeat', 'effort', 'assignee', 'tag', 'tag', 'tag']);
  expect(kinds(editor.meta.subline)).toEqual(['breadcrumb', 'separator', 'overdue-subline']);
  expect(kinds(mobile.meta.subline)).toEqual(['effort', 'breadcrumb', 'separator', 'overdue-subline', 'reminder', 'repeat', 'tag', 'tag', 'tag']);
  expect(kinds(mobile.meta.trailing)).toEqual(['deadline']);
  expect(kinds(views.meta.subline)).toEqual(['breadcrumb', 'separator', 'overdue-subline', 'deadline', 'effort', 'repeat', 'tag', 'tag', 'tag']);
  expect(views.meta.trailing).toEqual([]);
  expect(views.meta.title).toEqual([]);
  expect(editor.meta.subline[0]?.label).toBe('Launch › Review');
  expect(views.meta.subline[0]?.label).toBe('Launch');
  expect(views.meta.subline.find((item) => item.kind === 'effort')?.label).toBe('90m');
  expect(mobile.meta.subline[0]?.label).toBe('1h 30m');
  expect(editor.startPrefix).toBe(formatShortDate(yesterday));
  expect(editor.todayStar).toBe(true);
  expect(mobile.startPrefix).toBeNull();
  expect(mobile.todayStar).toBe(false);
  expect(mobile.checklist).toMatchObject({ done: 1, total: 2, ariaLabel: 'Toggle checklist (1 of 2 done)' });
});

it('keeps the editor navigation context distinct from the mobile parent', () => {
  for (const variant of ['editor', 'mobile'] as const) {
    const input = richInput(variant);
    const model = deriveTaskRowViewModel({ ...input, context: { ...input.context, project: undefined } });
    expect(model.meta.subline.find((item) => item.kind === 'breadcrumb')).toMatchObject({
      label: 'Launch › Review',
      action: variant === 'editor' ? { kind: 'area', id: 'a1' } : { kind: 'project', id: 'p1' },
    });
  }
});

it.each(['editor', 'mobile'] satisfies TaskRowVariant[])('orders and deduplicates direct, project, then area tags in %s', (variant) => {
  const input = richInput(variant);
  const model = deriveTaskRowViewModel({ ...input, allTags: [] });
  const items = model.meta[variant === 'editor' ? 'title' : 'subline'];
  expect(items.filter((chip) => chip.kind === 'tag').map(({ label, inherited }) => [label, inherited])).toEqual([
    ['#next', false], ['#launch', true], ['#work', true],
  ]);
  const customInventory = deriveTaskRowViewModel({ ...input, allTags: [input.context.tags[0]!] });
  expect(customInventory.meta[variant === 'editor' ? 'title' : 'subline'].filter((chip) => chip.kind === 'tag'))
    .toMatchObject([{ label: '#work', inherited: true }]);
});

it('shows a non-carried mobile start prefix and hides dismissed, stopped, private, and blank indicators', () => {
  const input = richInput('mobile');
  input.context.plan = plan({ scheduled: today });
  input.context.task.repeat_occurrence = null;
  input.context.task.notes = ' \n';
  input.checklistItems = [];
  input.reminder = { ...input.reminder!, state: 'dismissed' };
  input.repeatTemplate = { id: 'r1', title: '', target_kind: 'task', cadence: { unit: 'weekly' }, mode: 'fixed_schedule', paused: true, stopped_at: 1, parent: null };
  const model = deriveTaskRowViewModel(input);
  expect(model.meta.subline[0]).toMatchObject({ kind: 'start', label: formatShortDate(today) });
  expect(kinds(model.meta.subline)).not.toContain('reminder');
  expect(kinds(model.meta.subline)).not.toContain('repeat');
  expect(model.notes).toBeNull();
  expect(model.checklist.total).toBe(0);
  const editor = deriveTaskRowViewModel({ ...input, variant: 'editor', isShared: false,
    repeatTemplate: { ...input.repeatTemplate, stopped_at: null } });
  expect(kinds(editor.meta.title)).toContain('repeat');
  expect(kinds(editor.meta.title)).not.toContain('assignee');
});
