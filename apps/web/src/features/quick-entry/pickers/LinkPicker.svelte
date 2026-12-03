<script lang="ts">
  import { tick } from 'svelte';
  import FloatingSurface from '../../../lib/ui/FloatingSurface.svelte';
  import { sanitizeSourceUrl } from '../dateUtils';

  interface Props {
    open: boolean;
    anchor: HTMLElement | null;
    forceMode?: 'auto' | 'popover' | 'sheet';
    currentUrl: string | null;
    onApply: (url: string | null) => void;
    onClose: () => void;
  }

  let {
    open,
    anchor,
    forceMode = 'auto',
    currentUrl,
    onApply,
    onClose,
  }: Props = $props();

  let rawUrl = $state('');
  let errorMsg = $state<string | null>(null);
  let inputEl = $state<HTMLInputElement | null>(null);

  $effect(() => {
    if (open) {
      rawUrl = currentUrl ?? '';
      errorMsg = null;
      void tick().then(() => inputEl?.focus());
    }
  });

  function submitUrl(): void {
    const check = sanitizeSourceUrl(rawUrl);
    if (!check.ok) {
      errorMsg = check.error;
      return;
    }
    errorMsg = null;
    onApply(check.url);
    onClose();
  }

  function onInputKeydown(event: KeyboardEvent): void {
    if (event.key === 'Enter') {
      event.preventDefault();
      submitUrl();
    }
  }
</script>

<FloatingSurface
  {open}
  {anchor}
  align="end"
  label="Attach source link"
  mobileTitle="Source link"
  {forceMode}
  testId="qe-pop-link"
  {onClose}
>
  <div class="link-panel">
    <span class="link-label">Source link</span>
    <input
      bind:this={inputEl}
      bind:value={rawUrl}
      type="text"
      class="link-input"
      data-testid="qe-link-input"
      placeholder="https://example.com/doc ↵"
      autocomplete="off"
      oninput={() => (errorMsg = null)}
      onkeydown={onInputKeydown}
    />
    {#if errorMsg}
      <p class="link-error" role="alert" data-testid="qe-link-error">{errorMsg}</p>
    {/if}
    <div class="link-actions">
      {#if currentUrl}
        <button
          type="button"
          class="link-clear"
          data-testid="qe-link-clear"
          onclick={() => {
            onApply(null);
            onClose();
          }}
        >
          Remove
        </button>
      {/if}
      <button
        type="button"
        class="link-apply"
        data-testid="qe-link-apply"
        onclick={submitUrl}
      >
        Attach
      </button>
    </div>
  </div>
</FloatingSurface>

<style>
  .link-panel {
    display: flex;
    flex-direction: column;
    gap: 7px;
    width: 264px;
  }

  .link-label {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--popover-muted);
  }

  .link-input {
    width: 100%;
    font-size: 13px;
    padding: 6px 9px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: var(--input);
    color: var(--popover-text);
  }

  .link-error {
    margin: 0;
    font-size: 11.5px;
    color: var(--danger);
    font-weight: 540;
  }

  .link-actions {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 6px;
  }

  .link-clear {
    font-size: 12px;
    font-weight: 560;
    color: var(--danger);
    padding: 4px 8px;
  }

  .link-apply {
    font-size: 12px;
    font-weight: 620;
    padding: 5px 11px;
    border-radius: 7px;
    background: var(--accent);
    color: var(--accent-ink);
  }
</style>
