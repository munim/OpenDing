<script lang="ts">
  import { onDestroy, tick } from 'svelte';
  import Icon from '../../lib/icons/Icon.svelte';

  interface Props {
    open: boolean;
    placeholder?: string;
    ariaLabel?: string;
    testId?: string;
    inputTestId?: string;
    disabled?: boolean;
    autoFocus?: boolean;
    variant?: 'row' | 'quiet';
    onCreate: (title: string) => Promise<boolean | void> | boolean | void;
    onClose: () => void;
  }

  let {
    open,
    placeholder = 'New to-do…',
    ariaLabel = 'New to-do',
    testId = 'inline-task-composer',
    inputTestId,
    disabled = false,
    autoFocus = true,
    variant = 'row',
    onCreate,
    onClose,
  }: Props = $props();

  let draft = $state('');
  let submitting = $state(false);
  let inputEl = $state<HTMLInputElement | null>(null);
  let destroyed = false;
  let sessionSeq = 0;

  const resolvedInputTestId = $derived(inputTestId ?? `${testId}-input`);

  onDestroy(() => {
    destroyed = true;
    sessionSeq += 1;
  });

  async function focusInput(seq: number): Promise<void> {
    await tick();
    if (destroyed || !open || seq !== sessionSeq || disabled) return;
    inputEl?.focus();
  }

  $effect(() => {
    if (open) {
      if (autoFocus) {
        void focusInput(sessionSeq);
      }
    } else {
      sessionSeq += 1;
      draft = '';
      submitting = false;
    }
  });

  function closeComposer(): void {
    sessionSeq += 1;
    draft = '';
    submitting = false;
    inputEl?.blur();
    onClose();
  }

  async function submitDraft(): Promise<void> {
    if (disabled || submitting) return;
    const raw = draft;
    const trimmed = raw.trim();
    if (!trimmed) {
      closeComposer();
      return;
    }

    const seq = sessionSeq;
    submitting = true;
    draft = '';

    let succeeded = true;
    try {
      const result = await onCreate(trimmed);
      if (result === false) {
        succeeded = false;
      }
    } catch {
      succeeded = false;
    }

    if (destroyed || seq !== sessionSeq) return;
    submitting = false;

    if (!succeeded && draft === '') {
      draft = raw;
    }

    await tick();
    if (destroyed || !open || seq !== sessionSeq || disabled) return;
    inputEl?.focus();
  }

  function handleKeydown(event: KeyboardEvent): void {
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      closeComposer();
      return;
    }
    if (event.key === 'Enter' && !event.altKey && !event.ctrlKey && !event.metaKey) {
      event.preventDefault();
      event.stopPropagation();
      void submitDraft();
    }
  }

  $effect(() => {
    const el = inputEl;
    if (!el) return;
    el.addEventListener('keydown', handleKeydown);
    return () => {
      el.removeEventListener('keydown', handleKeydown);
    };
  });

  function handleSubmit(event: SubmitEvent): void {
    event.preventDefault();
    void submitDraft();
  }
</script>

{#if open}
  <form
    class="inline-composer"
    class:variant-quiet={variant === 'quiet'}
    class:is-submitting={submitting}
    data-testid={testId}
    onsubmit={handleSubmit}
  >
    <span class="composer-lead" aria-hidden="true">
      {#if variant === 'quiet'}
        <Icon name="plus" size={14} />
      {:else}
        <svg
          class="composer-check-glyph"
          width="17"
          height="17"
          viewBox="0 0 20 20"
          fill="none"
          stroke="currentColor"
          stroke-width="1.6"
          aria-hidden="true"
        >
          <rect x="3" y="3" width="14" height="14" rx="4" stroke-dasharray="2.6 2.2" />
        </svg>
      {/if}
    </span>

    <input
      bind:this={inputEl}
      type="text"
      class="composer-input"
      data-testid={resolvedInputTestId}
      {placeholder}
      aria-label={ariaLabel}
      aria-busy={submitting ? 'true' : undefined}
      disabled={disabled || undefined}
      autocomplete="off"
      bind:value={draft}
    />
  </form>
{/if}

<style>
  .inline-composer {
    display: grid;
    grid-template-columns: var(--spine-col, 28px) minmax(0, 1fr);
    align-items: center;
    column-gap: 4px;
    padding: 6px 8px 6px 0;
    margin: 2px 0;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: var(--card);
    transition: border-color 0.14s ease, background 0.14s ease, opacity 0.14s ease;
  }

  .inline-composer:focus-within {
    border-color: color-mix(in srgb, var(--accent) 48%, var(--line));
    box-shadow: 0 0 0 2px color-mix(in srgb, var(--accent) 12%, transparent);
  }

  .inline-composer.variant-quiet {
    border-color: transparent;
    background: transparent;
    box-shadow: none;
    padding: 7px 4px 2px 0;
    margin: 0;
    opacity: 0.72;
  }

  .inline-composer.variant-quiet:hover,
  .inline-composer.variant-quiet:focus-within {
    border-color: transparent;
    box-shadow: none;
    opacity: 1;
  }

  .composer-lead {
    width: var(--spine-col, 28px);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    color: var(--check, var(--muted));
    flex: none;
  }

  .inline-composer.variant-quiet .composer-lead {
    justify-content: flex-start;
    color: var(--muted);
  }

  .composer-check-glyph {
    display: block;
    flex: none;
  }

  .composer-input {
    width: 100%;
    min-width: 0;
    border: 0;
    background: transparent;
    padding: 2px 0;
    font-size: 13.5px;
    line-height: 20px;
    color: var(--ink);
  }

  .composer-input:focus-visible {
    outline: none;
  }

  .composer-input::placeholder {
    color: var(--muted-faint);
  }

  .inline-composer.is-submitting .composer-lead {
    color: var(--accent);
  }
</style>
