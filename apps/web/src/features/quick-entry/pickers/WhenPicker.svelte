<script lang="ts">
  import SharedWhenPicker, { type WhenPreview, type WhenSelection } from '../../pickers/WhenPicker.svelte';
  import MiniCalendar from '../../pickers/MiniCalendar.svelte';
  import { addDaysIso, buildMiniCalendarMonth, formatHumanDate } from '../dateUtils';
  import { parseNaturalDate } from '../parser';
  import type { QuickEntryWhen } from '../types';

  interface Props {
    open: boolean;
    anchor: HTMLElement | null;
    forceMode?: 'auto' | 'popover' | 'sheet';
    todayIso: string;
    currentWhen: QuickEntryWhen | null;
    onSelect: (when: QuickEntryWhen | null) => void;
    onClose: () => void;
  }

  let { open, anchor, forceMode, todayIso, currentWhen, onSelect, onClose }: Props = $props();

  const tomorrowIso = $derived(addDaysIso(todayIso, 1) ?? todayIso);
  const currentDateIso = $derived(
    currentWhen && typeof currentWhen.planning === 'object' && 'scheduled' in currentWhen.planning
      ? currentWhen.planning.scheduled
      : null,
  );

  function parseInput(input: string): WhenPreview | null {
    const parsed = parseNaturalDate(input, todayIso);
    if (!parsed) return null;
    const { planning, evening_intent: evening } = parsed;
    const label = evening ? 'This Evening'
      : planning === 'someday' ? 'Someday'
      : planning === 'active' ? 'Anytime'
      : formatHumanDate(planning.scheduled, todayIso);
    return { label, selection: { planning, evening } };
  }

  function choose(selection: WhenSelection | null): void {
    onSelect(selection ? { planning: selection.planning, evening_intent: selection.evening } : null);
    onClose();
  }
</script>

<SharedWhenPicker
  variant="quick-entry"
  {open}
  {anchor}
  {forceMode}
  {todayIso}
  {tomorrowIso}
  {currentDateIso}
  currentPlanning={currentWhen?.planning}
  currentEvening={currentWhen?.evening_intent}
  onSelect={choose}
  {onClose}
  {parseInput}
>
  {#snippet calendar(onSelectDate)}
    <MiniCalendar
      variant="quick-entry"
      testIdPrefix="qe-mini-cal"
      buildMonth={(monthOffset) => buildMiniCalendarMonth(todayIso, monthOffset, currentDateIso)}
      {onSelectDate}
    />
  {/snippet}
</SharedWhenPicker>
