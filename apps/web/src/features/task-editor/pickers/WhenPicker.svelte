<script lang="ts">
  import type { PlanningBucket } from '../../../lib/engine/client';
  import SharedWhenPicker, { type WhenPreview, type WhenSelection } from '../../pickers/WhenPicker.svelte';
  import { offsetIsoDate } from '../../views/model';
  import { parseNaturalDate } from '../model';
  import MiniCalendar from './MiniCalendar.svelte';

  interface Props {
    open?: boolean;
    anchor?: HTMLElement | null;
    todayIso: string;
    currentStartDate: string | null;
    currentPlanning?: PlanningBucket;
    currentEvening?: boolean;
    onSelectWhen: (planning: PlanningBucket, evening: boolean) => void | Promise<void>;
    onClearWhen: () => void | Promise<void>;
    onClose?: () => void;
  }

  let {
    open = $bindable(false),
    anchor = null,
    todayIso,
    currentStartDate,
    currentPlanning,
    currentEvening,
    onSelectWhen,
    onClearWhen,
    onClose,
  }: Props = $props();

  const tomorrowIso = $derived(offsetIsoDate(todayIso, 1));

  function parseInput(input: string): WhenPreview | null {
    const parsed = parseNaturalDate(input, todayIso);
    if (!parsed) return null;
    if (parsed.kind === 'clear' || parsed.kind === 'anytime') {
      return { label: parsed.label, selection: null };
    }
    return parsed.planning
      ? { label: parsed.label, selection: { planning: parsed.planning, evening: Boolean(parsed.evening) } }
      : null;
  }

  async function choose(selection: WhenSelection | null): Promise<void> {
    if (selection) {
      await onSelectWhen(selection.planning, selection.evening);
    } else {
      await onClearWhen();
    }
    open = false;
    onClose?.();
  }
</script>

<SharedWhenPicker
  variant="task-editor"
  bind:open
  {anchor}
  {todayIso}
  {tomorrowIso}
  currentDateIso={currentStartDate}
  {currentPlanning}
  {currentEvening}
  onSelect={choose}
  {onClose}
  {parseInput}
>
  {#snippet calendar(onSelectDate)}
    <MiniCalendar {todayIso} selectedIso={currentStartDate} testIdPrefix="when-cal" {onSelectDate} />
  {/snippet}
</SharedWhenPicker>
