<script lang="ts">
  import SharedEffortPicker from '../../pickers/EffortPicker.svelte';
  import { formatEffort } from '../../views/model';
  import { EFFORT_STOPS } from '../model';

  interface Props {
    open?: boolean;
    anchor?: HTMLElement | null;
    currentMinutes: number | null;
    onSelectEffort: (minutes: number | null) => void | Promise<void>;
    onClose?: () => void;
  }

  let {
    open = $bindable(false),
    anchor = null,
    currentMinutes,
    onSelectEffort,
    onClose,
  }: Props = $props();

  async function applyMinutes(next: number | null): Promise<void> {
    await onSelectEffort(next);
  }

  async function step(delta: number): Promise<void> {
    const next = (currentMinutes ?? 0) + delta;
    await applyMinutes(next <= 0 ? null : Math.min(1440, next));
  }

  async function clear(): Promise<void> {
    await applyMinutes(null);
    open = false;
    onClose?.();
  }
</script>

<SharedEffortPicker
  variant="task-editor"
  bind:open
  {anchor}
  {currentMinutes}
  stops={EFFORT_STOPS}
  formatMinutes={formatEffort}
  onSelectPreset={applyMinutes}
  onStep={step}
  onClear={clear}
  {onClose}
/>
