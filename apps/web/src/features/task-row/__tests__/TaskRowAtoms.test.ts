import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { deriveTaskRowViewModel, TaskCheckbox, TaskMetaLine, TaskTitleInline } from '../index';
import { context, plan, richInput, yesterday } from './fixtures';

afterEach(cleanup);

describe('TaskCheckbox', () => {
  it('uses the shell completion callback, not the row click or keyboard action', async () => {
    const model = deriveTaskRowViewModel({ ...richInput('editor'), overdueStyle: 'checkbox' });
    const onToggle = vi.fn();
    const onRowAction = vi.fn();
    const { container } = render(TaskCheckbox, { model: model.checkbox, onToggle, testId: 'complete-t1' });
    const shell = container.parentElement!;
    shell.addEventListener('keydown', onRowAction);
    shell.addEventListener('click', onRowAction);
    try {
      const button = screen.getByRole('button', { name: 'Complete "Review the launch plan"' });
      expect(button).toHaveAttribute('data-testid', 'complete-t1');
      expect(button).toHaveAttribute('data-overdue-tone', 'deadline');
      expect(button).toHaveAttribute('aria-pressed', 'false');
      expect(button).toHaveClass('chk', 'is-overdue-deadline');
      expect(button.querySelector('.chk-box')).toHaveAttribute('aria-hidden', 'true');
      await fireEvent.keyDown(button, { key: 'Enter' });
      await fireEvent.keyDown(button, { key: ' ' });
      await fireEvent.click(button);
      expect(onToggle).toHaveBeenCalledExactlyOnceWith('t1');
      expect(onRowAction).not.toHaveBeenCalled();
      await fireEvent.keyDown(button, { key: 'ArrowDown' });
      expect(onRowAction).toHaveBeenCalledOnce();
    } finally {
      shell.removeEventListener('keydown', onRowAction);
      shell.removeEventListener('click', onRowAction);
    }
  });

  it('shows completion, cancellation, someday and read-only without conflating them', async () => {
    const input = richInput('editor');
    const onToggle = vi.fn();
    input.context.task.lifecycle = { status: 'completed', at: 1 };
    const { rerender } = render(TaskCheckbox, { model: deriveTaskRowViewModel(input).checkbox, readOnly: true, onToggle });
    const button = screen.getByRole<HTMLButtonElement>('button', { name: 'Mark "Review the launch plan" incomplete' });
    expect(button).toBeDisabled();
    expect(button).toHaveAttribute('title', 'Read-only (Viewer)');
    expect(button).toHaveAttribute('aria-pressed', 'true');
    expect(button.querySelector('.chk-box svg')).not.toBeNull();
    button.click();
    expect(onToggle).not.toHaveBeenCalled();

    input.context.task.lifecycle = { status: 'canceled', at: 1 };
    input.context.plan = plan('someday');
    await rerender({ model: deriveTaskRowViewModel(input).checkbox, readOnly: false });
    expect(button).toHaveClass('is-canceled');
    expect(button).not.toHaveClass('is-later');
    expect(button).toHaveAttribute('aria-pressed', 'false');
    expect(button.querySelector('svg')).toHaveAttribute('data-icon', 'x');

    input.context.task.lifecycle = { status: 'open' };
    await rerender({ model: deriveTaskRowViewModel(input).checkbox, disabled: true });
    expect(button).toHaveClass('is-later');
    expect(button).not.toHaveClass('is-canceled');
    expect(button).toBeDisabled();
  });

  it('supports mobile selection in Trash without applying completion styling', async () => {
    const input = richInput('mobile');
    input.context.task = { ...input.context.task, trashed_at: 1, lifecycle: { status: 'canceled', at: 1 } };
    const onToggle = vi.fn();
    const model = deriveTaskRowViewModel(input).checkbox;
    const { rerender } = render(TaskCheckbox, { model, selected: true, onToggle });
    const button = screen.getByRole('button', { name: 'Select "Review the launch plan"' });
    expect(button).toHaveAttribute('data-testid', 'mob-select-chk-t1');
    expect(button).toHaveClass('mob-chk', 'mob-select-chk', 'checked');
    expect(button).not.toHaveClass('is-canceled');
    expect(button).toHaveAttribute('aria-pressed', 'true');
    expect(button).toBeEnabled();
    await fireEvent.click(button);
    expect(onToggle).toHaveBeenCalledExactlyOnceWith('t1');
    await rerender({ selected: undefined });
    expect(button).toHaveAccessibleName('Toggle "Review the launch plan"');
    expect(button).toBeDisabled();
  });
});

describe('TaskTitleInline', () => {
  it.each([
    ['editor', 'notes-glyph-t1', 'inline-chk-btn-t1'],
    ['mobile', 'mob-notes-glyph', 'mob-checklist-peek-btn'],
  ] as const)('flows notes and checklist after the wrapped %s title, before any title chips', async (variant, notesId, checklistId) => {
    const input = richInput(variant);
    input.context.task.title = 'A long task title that can wrap while leaving its indicators in the same inline flow';
    const model = deriveTaskRowViewModel(input);
    const onToggleChecklist = vi.fn();
    const { rerender } = render(TaskTitleInline, { model, onToggleChecklist });
    const title = screen.getByText(model.title);
    const notes = screen.getByTestId(notesId);
    const checklist = screen.getByRole('button', { name: 'Toggle checklist (1 of 2 done)' });
    expect(title.parentElement).toHaveClass('spine-title-flow');
    expect([...title.parentElement!.children].slice(0, 3)).toEqual([title, notes, checklist]);
    expect(notes).toHaveAccessibleName('Has notes');
    expect(checklist).toHaveAttribute('data-testid', checklistId);
    expect(checklist).toHaveAttribute('aria-expanded', 'false');
    expect(checklist).toHaveTextContent('1/2');
    expect(checklist.querySelector('svg')).toHaveAttribute('data-icon', 'checklist');
    if (variant === 'mobile') {
      expect(title).toHaveClass('mob-title');
      expect(screen.queryByTestId('today-star-marker')).toBeNull();
      expect(title.parentElement?.children).toHaveLength(3);
    } else {
      expect(screen.getByTestId('today-star-marker').parentElement).not.toBe(title.parentElement);
      expect(title.parentElement?.textContent).toMatch(/1\/2\s+09:30/);
      expect(screen.getByTestId('row-inherited-tag-launch')).toHaveClass('inherited');
    }
    await fireEvent.click(checklist);
    expect(onToggleChecklist).toHaveBeenCalledOnce();
    await rerender({ checklistOpen: true });
    expect(checklist).toHaveAttribute('aria-expanded', 'true');
  });

  it.each([
    ['views', true],
    ['editor', true],
    ['mobile', false],
  ] as const)('preserves completed and canceled title styling for %s rows', async (variant, dimsCanceledTitle) => {
    const input = richInput(variant);
    input.context.task.lifecycle = { status: 'completed', at: 1 };
    const model = deriveTaskRowViewModel(input);
    const { rerender } = render(TaskTitleInline, { model });
    const title = screen.getByText(model.title);
    expect(title).toHaveClass('is-closed');
    expect(title).not.toHaveClass('is-canceled');

    input.context.task.lifecycle = { status: 'canceled', at: 1 };
    await rerender({ model: deriveTaskRowViewModel(input) });
    expect(title).toHaveClass('is-closed');
    expect(title.classList.contains('is-canceled')).toBe(dimsCanceledTitle);
  });

  it('lets the views wrapper supply a checklist indicator inline without a duplicate trigger', () => {
    const model = deriveTaskRowViewModel({ ...richInput('views'), checklistItems: [] });
    const children = createRawSnippet(() => ({
      render: () => '<button data-testid="checklist-badge-t1" class="spine-title-chip">1/2</button>',
    }));
    render(TaskTitleInline, { model, children });
    const checklist = screen.getByTestId('checklist-badge-t1');
    expect(checklist.previousElementSibling).toBe(screen.getByTestId('notes-glyph-t1'));
    expect(checklist.parentElement).toHaveClass('spine-title-flow');
  });
});

describe('TaskMetaLine', () => {
  it('renders the mobile subline in order and routes project, area and tag actions', async () => {
    const input = richInput('mobile');
    const onOpenProject = vi.fn();
    const onOpenArea = vi.fn();
    const onSelectTag = vi.fn();
    const { rerender } = render(TaskMetaLine, {
      model: deriveTaskRowViewModel(input), onOpenProject, onOpenArea, onSelectTag,
    });
    const line = screen.getByTestId('mob-row-meta');
    const breadcrumb = within(line).getByRole('button', { name: 'Launch › Review' });
    const cue = within(line).getByTestId('mob-overdue-subline');
    expect(line.firstElementChild).toBe(within(line).getByTestId('mob-effort-chip'));
    expect(cue.previousElementSibling).toHaveAttribute('aria-hidden', 'true');
    expect(cue.previousElementSibling?.previousElementSibling).toBe(breadcrumb);
    expect(cue).toHaveTextContent('Yesterday');
    expect(cue).toHaveAccessibleName(`Carried over from yesterday (${yesterday})`);
    expect(within(line).getByRole('img', { name: 'Reminder 09:30' })).toBeVisible();
    expect(within(line).getByRole('img', { name: 'Repeating' })).toBeVisible();
    expect(within(line).queryByTestId('mob-dl-flag')).toBeNull();
    await fireEvent.click(breadcrumb);
    const tag = within(line).getByRole('button', { name: '#next' });
    await fireEvent.click(tag);
    expect(onOpenProject).toHaveBeenCalledExactlyOnceWith('p1');
    expect(onSelectTag).toHaveBeenCalledExactlyOnceWith('next');

    input.context.task.parent = { area: 'a1' };
    await rerender({ model: deriveTaskRowViewModel(input) });
    expect(within(line).getByRole('button', { name: '#next' })).toBe(tag);
    await fireEvent.click(within(line).getByRole('button', { name: 'Work' }));
    expect(onOpenArea).toHaveBeenCalledExactlyOnceWith('a1');
  });

  it('renders breadcrumb text until the matching navigation callback is provided', async () => {
    const model = deriveTaskRowViewModel(richInput('editor'));
    const { rerender } = render(TaskMetaLine, { model, onOpenArea: vi.fn() });
    const breadcrumb = screen.getByTestId('row-breadcrumb-t1');
    expect(breadcrumb).toBeInstanceOf(HTMLSpanElement);
    expect(breadcrumb).toHaveTextContent('Launch › Review');
    expect(screen.queryByRole('button', { name: 'Launch › Review' })).not.toBeInTheDocument();

    const onOpenProject = vi.fn();
    await rerender({ onOpenProject });
    await fireEvent.click(screen.getByRole('button', { name: 'Launch › Review' }));
    expect(onOpenProject).toHaveBeenCalledExactlyOnceWith('p1');
  });

  it('renders trailing age before the compact deadline, with the ISO date in the accessible name', () => {
    const model = deriveTaskRowViewModel({ ...richInput('editor'), overdueStyle: 'checkbox' });
    render(TaskMetaLine, { model, placement: 'trailing' });
    const age = screen.getByTestId('row-overdue-age-t1');
    const deadline = screen.getByTestId('row-deadline-t1');
    expect(age).toHaveTextContent('1d');
    expect(age.nextElementSibling).toBe(deadline);
    expect(deadline).toHaveAttribute('data-tone', 'overdue');
    expect(deadline).toHaveTextContent('1d overdue');
    expect(deadline).toHaveAccessibleName(`Deadline: 1d overdue (${yesterday})`);
    expect(deadline.querySelector('svg')).toHaveAttribute('data-icon', 'flag');
  });

  it('does not create an empty subline for an ordinary row', () => {
    const model = deriveTaskRowViewModel({ context: context(), variant: 'editor', overdueStyle: 'subline' });
    const { container } = render(TaskMetaLine, { model });
    expect(container.children).toHaveLength(0);
  });
});
