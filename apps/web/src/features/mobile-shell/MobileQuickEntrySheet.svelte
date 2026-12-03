<script lang="ts">
  import { tick } from 'svelte';
  import Icon from '../../lib/icons/Icon.svelte';
  import FloatingSurface from '../../lib/ui/FloatingSurface.svelte';

  interface Props {
    open?: boolean;
    disabled?: boolean;
    busy?: boolean;
    onSubmit?: (rawTitle: string) => Promise<void> | void;
    onClose?: () => void;
  }

  let {
    open = $bindable(false),
    disabled = false,
    busy = false,
    onSubmit,
    onClose,
  }: Props = $props();

  let title = $state('');
  let inputEl = $state<HTMLInputElement | null>(null);

  $effect(() => {
    if (!open) return;
    void tick().then(() => inputEl?.focus());
  });

  async function handleSubmit(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    const raw = title.trim();
    if (!raw || disabled || busy) return;
    await onSubmit?.(raw);
    title = '';
    open = false;
    onClose?.();
  }
</script>

<FloatingSurface
  bind:open
  forceMode="sheet"
  label="Quick Entry"
  mobileTitle="New To-Do"
  testId="mobile-quick-entry-sheet"
  {onClose}
>
  <form class="mob-qe-form" onsubmit={(event) => void handleSubmit(event)}>
    <input
      bind:this={inputEl}
      type="text"
      class="mob-qe-input"
      data-testid="mob-quick-entry-input"
      placeholder="New to-do (e.g. Ship v1 ~20m !2026-12-15)…"
      bind:value={title}
      disabled={disabled || busy}
      aria-label="New to-do title"
    />
    <div class="mob-qe-foot">
      <span class="mob-qe-hint">Supports ~effort and !YYYY-MM-DD</span>
      <button
        type="submit"
        class="mob-qe-submit"
        data-testid="mob-quick-entry-submit"
        disabled={disabled || busy || !title.trim()}
      >
        <Icon name="plus" size={15} />
        <span>Add</span>
      </button>
    </div>
  </form>
</FloatingSurface>

<style>
  .mob-qe-form {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .mob-qe-input {
    width: 100%;
    min-height: 44px;
    padding: 10px 12px;
    border-radius: 12px;
    border: 1px solid var(--line);
    background: var(--input);
    color: var(--ink);
    font: inherit;
    font-size: 15px;
  }

  .mob-qe-input:focus {
    outline: none;
    border-color: var(--accent);
  }

  .mob-qe-foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .mob-qe-hint {
    font-size: 12px;
    color: var(--muted);
  }

  .mob-qe-submit {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-height: 38px;
    padding: 8px 16px;
    border-radius: 10px;
    background: var(--accent);
    color: var(--accent-ink);
    font-size: 14px;
    font-weight: 650;
  }

  .mob-qe-submit:disabled {
    opacity: 0.45;
  }
</style>
