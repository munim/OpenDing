<script lang="ts">
  import SharedDeadlinePicker, { type DeadlinePreview } from '../../pickers/DeadlinePicker.svelte';
  import { offsetIsoDate } from '../../views/model';
  import { parseNaturalDate } from '../model';
  import MiniCalendar from './MiniCalendar.svelte';

  interface Props {
    open?: boolean;
    anchor?: HTMLElement | null;
    todayIso: string;
    currentDeadline: string | null;
    onSelectDeadline: (deadlineIso: string | null) => void | Promise<void>;
    onClose?: () => void;
  }

  let {
    open = $bindable(false),
    anchor = null,
    todayIso,
    currentDeadline,
    onSelectDeadline,
    onClose,
  }: Props = $props();

  function parseInput(input: string): DeadlinePreview | null {
    const parsed = parseNaturalDate(input, todayIso);
    if (!parsed) return null;
    if (parsed.kind === 'clear') return { label: parsed.label, deadlineIso: null };
    return parsed.dateIso ? { label: parsed.label, deadlineIso: parsed.dateIso } : null;
  }

  async function choose(iso: string | null): Promise<void> {
    await onSelectDeadline(iso);
    open = false;
    onClose?.();
  }
</script>

<SharedDeadlinePicker
  variant="task-editor"
  bind:open
  {anchor}
  {todayIso}
  {currentDeadline}
  offsetDate={(days) => offsetIsoDate(todayIso, days)}
  onSelect={choose}
  {onClose}
  {parseInput}
>
  {#snippet calendar(onSelectDate)}
    <MiniCalendar {todayIso} selectedIso={currentDeadline} testIdPrefix="deadline-cal" {onSelectDate} />
  {/snippet}
</SharedDeadlinePicker>
