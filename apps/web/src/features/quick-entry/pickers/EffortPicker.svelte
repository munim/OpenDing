<script lang="ts">
  import SharedEffortPicker from '../../pickers/EffortPicker.svelte';
  import { formatEffortMinutes } from '../dateUtils';

  interface Props {
    open: boolean;
    anchor: HTMLElement | null;
    forceMode?: 'auto' | 'popover' | 'sheet';
    currentMinutes: number | null;
    onChange: (minutes: number | null) => void;
    onClose: () => void;
  }

  let { open, anchor, forceMode, currentMinutes, onChange, onClose }: Props = $props();

  const stops = [null, 15, 30, 45, 60, 90].map((minutes) => ({
    minutes,
    label: minutes === null ? 'Off' : formatEffortMinutes(minutes),
  }));

  function choosePreset(minutes: number | null): void {
    onChange(minutes);
    onClose();
  }

  function stepBy(delta: number): void {
    const next = Math.max(0, (currentMinutes ?? 0) + delta);
    onChange(next > 0 ? next : null);
  }
</script>

<SharedEffortPicker
  variant="quick-entry"
  {open}
  {anchor}
  {forceMode}
  {currentMinutes}
  {stops}
  formatMinutes={formatEffortMinutes}
  onSelectPreset={choosePreset}
  onStep={stepBy}
  {onClose}
/>
