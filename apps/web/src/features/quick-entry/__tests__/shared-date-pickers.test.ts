import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import { parseNaturalDate as parseEditorDate } from '../../task-editor/model';
import EditorWhenPicker from '../../task-editor/pickers/WhenPicker.svelte';
import { formatShortDate, parseIsoDate, parseNaturalDateHint } from '../../views/model';
import QuickWhenPicker from '../pickers/WhenPicker.svelte';

const TODAY = '2026-12-02';
const SELECTED = '2027-01-12';

function focusableOrder(surface: HTMLElement): (string | null)[] {
  return Array.from(surface.querySelectorAll('input, button'), (field) => field.getAttribute('data-testid'));
}

describe('shared When picker adapters', () => {
  it('retains the editor date aliases, picker weekday semantics, and local-noon dates', () => {
    expect(parseEditorDate('remove', TODAY)).toEqual({ kind: 'clear', label: 'Clear' });
    expect(parseEditorDate('end of month', TODAY)).toMatchObject({ kind: 'date', dateIso: '2026-12-31' });
    expect(parseEditorDate('+2 days', TODAY)).toMatchObject({ kind: 'date', dateIso: '2026-12-04' });
    expect(parseEditorDate('Jan 12', TODAY)).toMatchObject({ kind: 'date', dateIso: SELECTED });
    expect(parseNaturalDateHint('next fri', TODAY)?.planning).toEqual({ scheduled: '2026-12-04' });
    expect(parseNaturalDateHint('next week', TODAY)?.planning).toEqual({ scheduled: '2026-12-09' });
    expect(parseNaturalDateHint('eve', TODAY)).toEqual({
      planning: { scheduled: TODAY }, evening: true, label: `This Evening · ${formatShortDate(TODAY)}`,
    });
    expect(parseIsoDate('2026-03-08').getHours()).toBe(12);
  });

  it('keeps the forced Quick Entry sheet, today-based calendar, and draft selection shape', async () => {
    const props = {
      open: true,
      anchor: null,
      forceMode: 'sheet' as const,
      todayIso: TODAY,
      currentWhen: { planning: { scheduled: SELECTED }, evening_intent: false },
      onSelect: vi.fn(),
      onClose: vi.fn(),
    };
    const { rerender } = render(QuickWhenPicker, { props });
    const surface = screen.getByTestId('qe-pop-when');
    const input = screen.getByTestId('qe-nl-when');
    const calendar = within(screen.getByTestId('qe-mini-cal'));

    expect(surface).toHaveAttribute('data-surface-mode', 'sheet');
    expect(calendar.getByText('December 2026')).toBeInTheDocument();
    expect(calendar.getAllByTestId(/^qe-cal-day-/)[0]).toHaveAttribute('data-testid', 'qe-cal-day-2026-11-30');
    expect(calendar.getByTestId(`qe-cal-day-${TODAY}`)).toHaveClass('mini-cal-day', 'is-today');
    await waitFor(() => expect(input).toHaveFocus());

    await fireEvent.click(calendar.getByTestId('qe-cal-next'));
    expect(calendar.getByText('January 2027')).toBeInTheDocument();
    expect(calendar.getByTestId(`qe-cal-day-${SELECTED}`)).toHaveClass('is-selected');

    await fireEvent.input(input, { target: { value: 'anytime' } });
    expect(screen.getByTestId('qe-nl-preview')).toHaveTextContent('Anytime');
    expect(focusableOrder(surface).slice(0, 9)).toEqual([
      'qe-nl-when', 'qe-nl-preview', 'qe-when-today', 'qe-when-evening', 'qe-when-tomorrow',
      'qe-when-someday', 'qe-when-clear', 'qe-cal-prev', 'qe-cal-next',
    ]);
    await fireEvent.keyDown(input, { key: 'Enter' });
    expect(props.onSelect).toHaveBeenLastCalledWith({ planning: 'active', evening_intent: false });
    expect(props.onClose).toHaveBeenCalledTimes(1);

    await rerender({ open: false });
    await rerender({ open: true });
    expect(within(screen.getByTestId('qe-mini-cal')).getByText('December 2026')).toBeInTheDocument();
    expect(screen.getByTestId('qe-nl-when')).toHaveValue('');
    await fireEvent.click(screen.getByTestId('qe-when-clear'));
    expect(props.onSelect).toHaveBeenLastCalledWith(null);
  });

  it('keeps Task Editor Sunday-first and selected-date-based, and awaits the Anytime clear callback', async () => {
    let finishClear = () => {};
    const onClearWhen = vi.fn(() => new Promise<void>((resolve) => { finishClear = resolve; }));
    const onSelectWhen = vi.fn();
    const onClose = vi.fn();
    render(EditorWhenPicker, {
      props: { open: true, todayIso: TODAY, currentStartDate: SELECTED, onClearWhen, onSelectWhen, onClose },
    });
    const surface = screen.getByTestId('picker-when');
    const input = screen.getByTestId('when-nl-input');
    const calendar = within(screen.getByTestId('when-cal'));

    expect(calendar.getByRole('grid')).toBeInTheDocument();
    expect(calendar.getAllByTestId(/^when-cal-day-/)[0]).toHaveAttribute('data-testid', 'when-cal-day-2026-12-27');
    expect(calendar.getByTestId(`when-cal-day-${SELECTED}`)).toHaveAttribute('aria-pressed', 'true');
    await waitFor(() => expect(input).toHaveFocus());

    await fireEvent.input(input, { target: { value: 'anytime' } });
    expect(screen.getByTestId('when-nl-preview')).not.toHaveAttribute('tabindex');
    expect(screen.getByTestId('when-nl-preview')).toHaveTextContent('Anytime');
    expect(focusableOrder(surface).slice(0, 7)).toEqual([
      'when-nl-input', 'when-preset-today', 'when-preset-evening', 'when-preset-tomorrow',
      'when-preset-someday', null, null,
    ]);
    expect(focusableOrder(surface).at(-1)).toBe('when-clear-btn');

    const form = input.closest('form');
    if (!form) throw new Error('Task Editor date input must be in a form');
    await fireEvent.submit(form);
    expect(onSelectWhen).not.toHaveBeenCalled();
    expect(onClearWhen).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId('picker-when')).toBeInTheDocument();
    expect(onClose).not.toHaveBeenCalled();

    finishClear();
    await waitFor(() => expect(screen.queryByTestId('picker-when')).not.toBeInTheDocument());
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
