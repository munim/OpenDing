<script lang="ts">
  import SharedDeadlinePicker from '../../pickers/DeadlinePicker.svelte';
  import { addDaysIso } from '../dateUtils';

  interface Props {
    open: boolean;
    anchor: HTMLElement | null;
    forceMode?: 'auto' | 'popover' | 'sheet';
    todayIso: string;
    currentDeadline: string | null;
    onSelect: (deadline: string | null) => void;
    onClose: () => void;
  }

  let { open, anchor, forceMode, todayIso, currentDeadline, onSelect, onClose }: Props = $props();

  function choose(iso: string | null): void {
    onSelect(iso);
    onClose();
  }
</script>

<SharedDeadlinePicker
  variant="quick-entry"
  {open}
  {anchor}
  {forceMode}
  {todayIso}
  {currentDeadline}
  offsetDate={(days) => addDaysIso(todayIso, days) ?? todayIso}
  onSelect={choose}
  {onClose}
/>
