<script lang="ts">
  import type { Snippet } from 'svelte';
  import SettingsIcon from './SettingsIcon.svelte';
  import type { IntegrationKey, SettingsIconName } from './settingsCatalog';

  export type StatusPillTone = 'neutral' | 'ok' | 'accent' | 'muted' | 'warn';

  interface Props {
    id: IntegrationKey;
    title: string;
    summary: string;
    icon: SettingsIconName;
    statusLabel: string;
    statusTone?: StatusPillTone;
    expanded: boolean;
    onToggle: () => void;
    children: Snippet;
  }

  let {
    id,
    title,
    summary,
    icon,
    statusLabel,
    statusTone = 'neutral',
    expanded,
    onToggle,
    children,
  }: Props = $props();

  const panelId = $derived(`integration-panel-${id}`);
</script>

<div class="integration-item" class:expanded data-testid={`integration-row-${id}`}>
  <button
    type="button"
    class="integration-trigger"
    aria-expanded={expanded}
    aria-controls={panelId}
    data-testid={`integration-toggle-${id}`}
    onclick={onToggle}
  >
    <span class="integration-icon-well" aria-hidden="true">
      <SettingsIcon name={icon} size={16} />
    </span>

    <span class="integration-copy">
      <span class="integration-title">{title}</span>
      <span class="integration-summary">{summary}</span>
    </span>

    <span class="integration-meta">
      <span
        class={`status-pill tone-${statusTone}`}
        data-testid={`integration-status-${id}`}
      >
        {statusLabel}
      </span>
      <span class="integration-chevron" class:rotated={expanded} aria-hidden="true">
        <SettingsIcon name="chevron-right" size={15} />
      </span>
    </span>
  </button>

  {#if expanded}
    <div
      id={panelId}
      class="integration-panel"
      role="region"
      aria-label={`${title} settings`}
      data-testid={`integration-panel-${id}`}
    >
      {@render children()}
    </div>
  {/if}
</div>

<style>
  .integration-item {
    display: flex;
    flex-direction: column;
  }

  .integration-trigger {
    width: 100%;
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 12px 14px;
    text-align: left;
    background: transparent;
    color: var(--ink);
    transition: background-color 120ms ease;
  }

  .integration-trigger:hover {
    background: var(--row-hover);
  }

  .integration-trigger:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: -2px;
  }

  .integration-icon-well {
    width: 30px;
    height: 30px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: var(--input);
    color: var(--ink-soft);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
  }

  .integration-item.expanded .integration-icon-well {
    color: var(--accent);
    border-color: var(--select-border);
    background: var(--select);
  }

  .integration-copy {
    min-width: 0;
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .integration-title {
    font-size: 13.5px;
    font-weight: 600;
    color: var(--ink);
    line-height: 1.3;
  }

  .integration-summary {
    font-size: 12px;
    color: var(--muted);
    line-height: 1.35;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .integration-meta {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    flex: none;
  }

  .status-pill {
    font-size: 11px;
    font-weight: 600;
    line-height: 1;
    padding: 4px 8px;
    border-radius: 999px;
    border: 1px solid var(--line);
    background: var(--input);
    color: var(--ink-soft);
    white-space: nowrap;
  }

  .status-pill.tone-ok {
    background: var(--mint-soft);
    border-color: color-mix(in srgb, var(--mint) 36%, var(--line));
    color: var(--mint);
  }

  .status-pill.tone-accent {
    background: var(--accent-soft);
    border-color: var(--select-border);
    color: var(--accent);
  }

  .status-pill.tone-muted {
    background: var(--input);
    border-color: var(--line);
    color: var(--muted);
  }

  .status-pill.tone-warn {
    background: var(--danger-soft);
    border-color: color-mix(in srgb, var(--danger) 35%, var(--line));
    color: var(--danger);
  }

  .integration-chevron {
    display: inline-flex;
    align-items: center;
    color: var(--muted);
    transition: transform 140ms ease;
  }

  .integration-chevron.rotated {
    transform: rotate(90deg);
    color: var(--ink);
  }

  .integration-panel {
    border-top: 1px solid var(--line);
    background: var(--paper);
    padding: 14px 16px;
  }

  .integration-panel :global(> section) {
    border: none;
    border-radius: 0;
    background: transparent;
    padding: 0;
    box-shadow: none;
  }

  @media (max-width: 780px) {
    .integration-trigger {
      padding: 12px;
      gap: 10px;
    }

    .integration-panel {
      padding: 12px;
    }
  }
</style>
