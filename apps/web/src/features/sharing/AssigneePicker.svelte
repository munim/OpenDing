<script lang="ts">
  import Icon from '../../lib/icons/Icon.svelte';
  import FloatingSurface from '../../lib/ui/FloatingSurface.svelte';
  import { formatMemberDisplayName, formatMemberHandle, type MemberInfo } from './types';

  interface Props {
    isShared: boolean;
    assigneeId: string | null;
    members: readonly MemberInfo[];
    readOnly?: boolean;
    onSelectAssignee?: (userId: string | null) => void | Promise<void>;
  }

  let {
    isShared,
    assigneeId,
    members,
    readOnly = false,
    onSelectAssignee,
  }: Props = $props();

  let open = $state(false);
  let triggerEl = $state<HTMLButtonElement | null>(null);

  const currentMember = $derived(
    assigneeId ? members.find((m) => m.user_id === assigneeId) ?? null : null,
  );

  const pillLabel = $derived.by(() => {
    if (!assigneeId) return null;
    if (currentMember) return formatMemberHandle(currentMember);
    return `@${assigneeId.slice(0, 6)}`;
  });

  async function choose(userId: string | null): Promise<void> {
    if (readOnly) return;
    open = false;
    await onSelectAssignee?.(userId);
  }
</script>

{#if isShared}
  {#if pillLabel}
    <button
      bind:this={triggerEl}
      type="button"
      class="assignee-pill"
      class:is-open={open}
      class:is-readonly={readOnly}
      data-testid="pill-assignee"
      disabled={readOnly}
      aria-expanded={open}
      title={readOnly ? `Assigned to ${pillLabel}` : `Assigned to ${pillLabel} — click to change`}
      onclick={() => {
        if (!readOnly) open = !open;
      }}
    >
      <Icon name="user" size={12.5} />
      <span>{pillLabel}</span>
    </button>
  {:else if !readOnly}
    <button
      bind:this={triggerEl}
      type="button"
      class="assignee-ghost-btn"
      class:is-open={open}
      data-testid="pill-assignee"
      aria-label="Assign task"
      aria-expanded={open}
      title="Assign to a collaborator"
      onclick={() => (open = !open)}
    >
      <Icon name="user" size={13} />
    </button>
  {/if}

  {#if !readOnly}
    <FloatingSurface
      bind:open
      anchor={triggerEl}
      align="start"
      label="Assign task"
      mobileTitle="Assignee"
      testId="assignee-picker-surface"
    >
      <div class="assignee-menu" role="listbox" aria-label="Assign to member">
        <button
          type="button"
          role="option"
          aria-selected={assigneeId === null}
          class="assignee-opt"
          class:active={assigneeId === null}
          data-testid="assignee-opt-unassigned"
          onclick={() => void choose(null)}
        >
          <span class="opt-name">Unassigned</span>
          {#if assigneeId === null}
            <span class="opt-check">✓</span>
          {/if}
        </button>

        {#each members as member (member.user_id)}
          <button
            type="button"
            role="option"
            aria-selected={assigneeId === member.user_id}
            class="assignee-opt"
            class:active={assigneeId === member.user_id}
            data-testid={`assignee-opt-${member.user_id}`}
            onclick={() => void choose(member.user_id)}
          >
            <span class="opt-lead">
              <span class="opt-name">{formatMemberDisplayName(member)}</span>
              <span class="opt-handle">{formatMemberHandle(member)}</span>
            </span>
            {#if assigneeId === member.user_id}
              <span class="opt-check">✓</span>
            {/if}
          </button>
        {/each}
      </div>
    </FloatingSurface>
  {/if}
{/if}

<style>
  .assignee-pill {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 27px;
    padding: 0 8px;
    border-radius: 7px;
    font-size: 12px;
    font-weight: 540;
    color: var(--ink-soft);
    background: var(--input);
    border: 1px solid var(--line);
    white-space: nowrap;
  }

  .assignee-pill:hover:not(:disabled),
  .assignee-pill.is-open {
    background: var(--row-hover);
    color: var(--ink);
  }

  .assignee-pill.is-readonly {
    opacity: 0.8;
    cursor: default;
  }

  .assignee-ghost-btn {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 27px;
    height: 27px;
    border-radius: 7px;
    color: var(--muted);
  }

  .assignee-ghost-btn:hover,
  .assignee-ghost-btn.is-open {
    color: var(--ink);
    background: var(--row-hover);
  }

  .assignee-menu {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 190px;
  }

  .assignee-opt {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    width: 100%;
    padding: 7px 9px;
    border-radius: 7px;
    font-size: 12.6px;
    color: var(--popover-text);
    text-align: left;
  }

  .assignee-opt:hover,
  .assignee-opt.active {
    background: var(--row-hover);
  }

  .opt-lead {
    display: flex;
    flex-direction: column;
    gap: 1px;
    min-width: 0;
  }

  .opt-name {
    font-weight: 560;
  }

  .opt-handle {
    font-size: 11.2px;
    color: var(--popover-muted);
  }

  .opt-check {
    font-size: 12px;
    color: var(--accent);
    font-weight: 650;
  }
</style>
