import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import TaskRowWithPeek from '../checklists/TaskRowWithPeek.svelte';
import mobileEditor from '../mobile-interactions/MobileTaskEditor.svelte?raw';
import MobileTaskRow from '../mobile-interactions/MobileTaskRow.svelte';
import mobileRow from '../mobile-interactions/MobileTaskRow.svelte?raw';
import { plan, context as rowContext, today, yesterday } from '../task-row/__tests__/fixtures';
import titleInline from '../task-row/TaskTitleInline.svelte?raw';
import desktopEditor from './TaskEditorCard.svelte?raw';
import TaskRow from './TaskRow.svelte';

afterEach(cleanup);

const nodeProcess = (globalThis as typeof globalThis & {
  process: {
    cwd(): string;
    getBuiltinModule(id: string): { readFileSync(path: string, encoding: string): string };
  };
}).process;
const layout = nodeProcess
  .getBuiltinModule('node:fs')
  .readFileSync(`${nodeProcess.cwd()}/src/styles/layout.css`, 'utf8');

function declarations(source: string, selector: string): string {
  const escapedSelector = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const rule = new RegExp(`^ *${escapedSelector} *\\{([^}]*)\\}`, 'gm');
  return Array.from(source.matchAll(rule), ([, body]) => body).join('\n');
}

describe('first-line checkbox alignment', () => {
  it.each([
    ['desktop editor', desktopEditor, '.te-card-head'],
    ['mobile editor', mobileEditor, '.mob-ed-top'],
  ])('puts the %s checkbox in the shared first-line box', (_name, source, selector) => {
    expect(source).toMatch(/class="task-title-check">\s*<button/);
    expect(declarations(source, selector)).toMatch(/--task-title-line-height: \d+px;/);
  });

  it('sets the first-line box height in desktop and mobile rows', () => {
    expect(declarations(layout, '.spine-row')).toMatch(/--task-title-line-height: \d+px;/);
    expect(declarations(mobileRow, '.mob-row-surface')).toMatch(/--task-title-line-height: \d+px;/);
    const check = declarations(layout, '.task-title-check');
    expect(check).toContain('align-items: center;');
    expect(check).toContain(
      'block-size: calc(var(--task-title-line-height) + 2 * var(--task-title-padding, 0px));',
    );
  });

  it('keeps collapsed titles at the top even with wrapped text and metadata', () => {
    expect(declarations(layout, '.spine-row')).toContain('align-items: start;');
    const spineTitleLine = declarations(layout, '.spine-title-line');
    expect(spineTitleLine).toContain('display: flex;');
    expect(spineTitleLine).toContain('align-items: flex-start;');
    expect(spineTitleLine).toContain('line-height: var(--task-title-line-height);');
    expect(declarations(mobileRow, '.mob-row-surface')).toContain('align-items: start;');
    const mobTitleLine = declarations(titleInline, '.mob-title-line');
    expect(mobTitleLine).toContain('display: block;');
    expect(mobTitleLine).not.toContain('display: flex;');
    expect(mobTitleLine).toContain('line-height: var(--task-title-line-height);');
    expect(declarations(titleInline, '.mob-title')).toContain('line-height: var(--task-title-line-height);');
  });

  it('keeps title markers and inline chips within the row title line height', () => {
    const spineTitleFlow = declarations(layout, '.spine-title-flow');
    expect(spineTitleFlow).toContain('display: block;');
    expect(spineTitleFlow).not.toContain('display: flex;');
    const inlineChip = declarations(layout, '.spine-title-flow > .spine-title-chip');
    expect(inlineChip).toContain('margin-block: 0;');
    expect(inlineChip).toContain('vertical-align: middle;');
    const chip = declarations(layout, '.spine-title-chip');
    expect(chip).toContain('block-size: 18px;');
    expect(chip).toContain('line-height: 1;');
    expect(chip).toContain('margin-block-start: calc((var(--task-title-line-height) - 18px) / 2);');
    expect(declarations(titleInline, '.mob-title-line > .spine-title-chip')).toContain('block-size: 19px;');
  });

  it.each([
    ['desktop', 'notes-glyph-t1', 'inline-chk-btn-t1'],
    ['views', 'notes-glyph-t1', 'checklist-badge-t1'],
    ['mobile', 'mob-notes-glyph', 'mob-checklist-peek-btn'],
  ])('keeps the %s checkbox aligned while notes and checklist follow a wrapped title', async (variant, notesId, checklistId) => {
    const title = 'A long title that wraps across multiple lines on a narrow phone viewport';
    const context = rowContext({ title, notes: 'Notes' }, {
      plan: plan({ scheduled: yesterday }), showStartPrefix: true,
    });
    const checklistItems = [{
      id: 'step', task_id: 't1', text: 'Step 1', completed: true, created_at: 1, updated_at: 1,
    }];
    const onExpand = vi.fn();
    const props = { context, checklistItems };
    if (variant === 'desktop') render(TaskRow, { props: { ...props, todayIso: today, onExpand } });
    else if (variant === 'mobile') {
      render(MobileTaskRow, { props: { ...props, todayIso: today, onOpenEditor: onExpand } });
    } else render(TaskRowWithPeek, { props });

    const row = screen.getByTestId('engine-task-row');
    const titleText = screen.getByText(title);
    const flow = titleText.parentElement!;
    const notes = screen.getByTestId(notesId);
    const checklist = screen.getByTestId(checklistId);
    expect(row.querySelector('.task-title-check > button.chk')).not.toBeNull();
    expect(flow).toHaveClass('spine-title-flow');
    expect([...flow.children].slice(0, 3)).toEqual([titleText, notes, checklist]);
    expect(notes).toHaveClass('spine-title-chip');
    expect(checklist).toHaveClass('spine-title-chip');
    expect(checklist).toHaveTextContent('1/1');
    expect(flow.querySelector('[data-kind^="overdue-"]')).toBeNull();
    expect(row.querySelector('[data-kind^="overdue-"]')).not.toBeNull();
    if (variant !== 'mobile') expect(flow.previousElementSibling).toHaveClass('start-prefix');

    await fireEvent.keyDown(checklist, { key: 'Enter' });
    expect(onExpand).not.toHaveBeenCalled();
    await fireEvent.click(checklist);
    expect(checklist).toHaveAttribute('aria-expanded', 'true');
  });

  it.each([
    ['desktop', desktopEditor, '.te-card-head'],
    ['mobile', mobileEditor, '.mob-ed-top'],
  ])('anchors the %s editor checkbox while its title field grows', (_name, source, selector) => {
    expect(declarations(source, selector)).toContain('align-items: flex-start;');
    expect(source).toMatch(/class="task-title-field [^"]+">\s*<textarea/);
    expect(source).toContain('class="task-title-mirror" aria-hidden="true"');
    expect(declarations(layout, '.task-title-field')).toContain('line-height: var(--task-title-line-height);');
    expect(declarations(layout, '.task-title-mirror')).toContain('visibility: hidden;');
  });
});
