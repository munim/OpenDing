<script lang="ts">
  import { tick } from 'svelte';
  import type { Area } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';

  export type ListCreateKind = 'project' | 'area';

  interface Props {
    open: boolean;
    areas: readonly Area[];
    initialKind?: ListCreateKind;
    onCreateProject: (payload: { title: string; areaId: string | null }) => void | Promise<void>;
    onCreateArea: (payload: { name: string }) => void | Promise<void>;
    onCancel: () => void;
  }

  let {
    open,
    areas,
    initialKind = 'project',
    onCreateProject,
    onCreateArea,
    onCancel,
  }: Props = $props();

  let kind = $state<ListCreateKind>('project');
  let title = $state('');
  let areaId = $state('');
  let busy = $state(false);
  let inputEl = $state<HTMLInputElement | null>(null);

  $effect(() => {
    if (open) {
      kind = initialKind;
      title = '';
      areaId = '';
      void tick().then(() => inputEl?.focus());
    }
  });

  function switchKind(next: ListCreateKind): void {
    kind = next;
    void tick().then(() => inputEl?.focus());
  }

  async function handleSubmit(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    const trimmed = title.trim();
    if (!trimmed || busy) return;
    busy = true;
    try {
      if (kind === 'project') {
        await onCreateProject({
          title: trimmed,
          areaId: areaId ? areaId : null,
        });
      } else {
        await onCreateArea({ name: trimmed });
      }
      title = '';
      areaId = '';
    } finally {
      busy = false;
    }
  }

  function handleKeydown(event: KeyboardEvent): void {
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      onCancel();
    }
  }
</script>

{#if open}
  <form
    class="inline-list-creator"
    data-testid="inline-list-creator"
    onsubmit={handleSubmit}
    aria-label="Create new project or area"
  >
    <div class="creator-tabs" role="tablist" aria-label="List type">
      <button
        type="button"
        role="tab"
        aria-selected={kind === 'project'}
        class="creator-tab"
        class:active={kind === 'project'}
        data-testid="rc-tab-project"
        onclick={() => switchKind('project')}
      >
        <Icon name="check-circle" size={13} />
        <span>New Project</span>
      </button>
      <button
        type="button"
        role="tab"
        aria-selected={kind === 'area'}
        class="creator-tab"
        class:active={kind === 'area'}
        data-testid="rc-tab-area"
        onclick={() => switchKind('area')}
      >
        <Icon name="folder" size={13} />
        <span>New Area</span>
      </button>
    </div>

    <input
      bind:this={inputEl}
      type="text"
      class="creator-input"
      data-testid="rc-name"
      placeholder={kind === 'project' ? 'Project title…' : 'Area name…'}
      bind:value={title}
      autocomplete="off"
      aria-label={kind === 'project' ? 'Project title' : 'Area name'}
      onkeydown={handleKeydown}
    />

    {#if kind === 'project' && areas.length > 0}
      <select
        class="creator-select"
        data-testid="rc-area"
        bind:value={areaId}
        aria-label="Assign to area"
        onkeydown={handleKeydown}
      >
        <option value="">No Area</option>
        {#each areas as area (area.id)}
          <option value={area.id}>{area.name}</option>
        {/each}
      </select>
    {/if}

    <div class="creator-actions">
      <button
        type="button"
        class="creator-cancel"
        data-testid="rc-cancel"
        onclick={onCancel}
      >
        Cancel
      </button>
      <button
        type="submit"
        class="btn-primary creator-save"
        data-testid="rc-save"
        disabled={busy || !title.trim()}
      >
        Create
      </button>
    </div>
  </form>
{/if}

<style>
  .inline-list-creator {
    display: flex;
    flex-direction: column;
    gap: 7px;
    padding: 9px;
    margin: 6px 0 8px;
    border-radius: 11px;
    background: var(--card);
    border: 1px solid var(--card-border);
    box-shadow: 0 8px 24px -10px rgba(15, 23, 42, 0.12);
  }

  .creator-tabs {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 3px;
    padding: 2px;
    border-radius: 8px;
    background: var(--rail);
  }

  .creator-tab {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 5px;
    font-size: 11.5px;
    font-weight: 560;
    color: var(--muted);
    padding: 5px 6px;
    border-radius: 6px;
    white-space: nowrap;
  }

  .creator-tab.active {
    background: var(--card);
    color: var(--ink);
    font-weight: 640;
    box-shadow: 0 1px 2px rgba(15, 23, 42, 0.08);
  }

  .creator-input,
  .creator-select {
    width: 100%;
    height: 32px;
    font-size: 13px;
    border-radius: 7px;
    background-color: var(--input);
    border: 1px solid var(--card-border);
    color: var(--ink);
  }

  .creator-input {
    padding: 0 9px;
  }

  .creator-select {
    padding: 0 28px 0 9px;
  }

  .creator-actions {
    display: flex;
    justify-content: flex-end;
    align-items: center;
    gap: 6px;
    margin-top: 1px;
  }

  .creator-cancel {
    font-size: 12px;
    font-weight: 520;
    color: var(--muted);
    padding: 4px 9px;
  }

  .creator-save {
    font-size: 12px;
    padding: 4px 11px;
  }
</style>
