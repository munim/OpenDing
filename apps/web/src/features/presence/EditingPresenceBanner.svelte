<script lang="ts">
  interface Props {
    notice: string | null;
    softReadOnly: boolean;
    overrideActive: boolean;
    onEditAnyway?: () => void;
    testId?: string;
  }

  let {
    notice,
    softReadOnly,
    overrideActive,
    onEditAnyway,
    testId = 'editing-presence-banner',
  }: Props = $props();

  const trimmedNotice = $derived(notice?.trim() ?? '');
  const showOverrideButton = $derived(Boolean(softReadOnly && !overrideActive && onEditAnyway));
</script>

{#if trimmedNotice.length > 0}
  <div
    class="editing-presence-banner"
    class:is-soft-readonly={softReadOnly && !overrideActive}
    class:is-override={overrideActive}
    data-testid={testId}
    role="status"
    aria-live="polite"
  >
    <svg
      class="presence-icon"
      width="13.5"
      height="13.5"
      viewBox="0 0 20 20"
      fill="none"
      stroke="currentColor"
      stroke-width="1.7"
      stroke-linecap="round"
      stroke-linejoin="round"
      aria-hidden="true"
    >
      <path d="M13.8 3.6a1.8 1.8 0 0 1 2.6 2.6L7.2 15.4 3.5 16.5l1.1-3.7 9.2-9.2Z" />
      <path d="m11.9 5.5 2.6 2.6" />
    </svg>
    <span class="presence-notice">{trimmedNotice}</span>
    {#if showOverrideButton}
      <button
        type="button"
        class="presence-edit-anyway"
        data-testid="presence-edit-anyway"
        onclick={() => onEditAnyway?.()}
      >
        Edit anyway
      </button>
    {/if}
  </div>
{/if}

<style>
  .editing-presence-banner {
    display: flex;
    align-items: center;
    gap: 7px;
    padding: 5px 9px;
    border-radius: 7px;
    background: var(--input);
    border: 1px solid var(--line);
    color: var(--ink-soft);
    font-size: 12px;
    line-height: 1.35;
  }

  .editing-presence-banner.is-soft-readonly {
    background: var(--accent-soft);
    border-color: var(--select-border);
    color: var(--ink);
  }

  .editing-presence-banner.is-override {
    background: var(--input);
    border-color: var(--line);
    color: var(--muted);
  }

  .presence-icon {
    flex: none;
    color: var(--accent);
  }

  .editing-presence-banner.is-override .presence-icon {
    color: var(--muted);
  }

  .presence-notice {
    flex: 1 1 auto;
    min-width: 0;
  }

  .presence-edit-anyway {
    flex: none;
    padding: 2px 8px;
    border-radius: 5px;
    border: 1px solid var(--select-border);
    background: var(--card);
    color: var(--accent);
    font-size: 11.5px;
    font-weight: 600;
    line-height: 1.4;
    cursor: pointer;
    transition:
      background 0.12s ease,
      border-color 0.12s ease;
  }

  .presence-edit-anyway:hover {
    background: var(--select);
    border-color: var(--accent);
  }

  .presence-edit-anyway:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: 1px;
  }
</style>
