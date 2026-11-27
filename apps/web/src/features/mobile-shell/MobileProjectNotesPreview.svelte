<script lang="ts">
  import { tick } from 'svelte';

  interface Props {
    notes?: string;
    expanded?: boolean;
    placeholder?: string;
    onNotesChange?: (nextNotes: string) => void;
    onExpandedChange?: (expanded: boolean) => void;
    onEditingChange?: (editing: boolean) => void;
  }

  let {
    notes = $bindable(''),
    expanded = $bindable(false),
    placeholder = 'Write project description or notes…',
    onNotesChange,
    onExpandedChange,
    onEditingChange,
  }: Props = $props();

  let textareaEl = $state<HTMLTextAreaElement | null>(null);

  $effect(() => {
    if (!expanded) {
      onEditingChange?.(false);
      return;
    }
    return () => {
      onEditingChange?.(false);
    };
  });

  async function toggleExpanded(): Promise<void> {
    expanded = !expanded;
    onExpandedChange?.(expanded);
    if (expanded) {
      await tick();
      textareaEl?.focus();
    } else {
      onEditingChange?.(false);
    }
  }

  async function expandFromPreview(): Promise<void> {
    if (expanded) return;
    expanded = true;
    onExpandedChange?.(true);
    await tick();
    textareaEl?.focus();
  }

  function handleInput(event: Event): void {
    const target = event.currentTarget as HTMLTextAreaElement;
    notes = target.value;
    onNotesChange?.(notes);
  }
</script>

<div
  class="proj-desc-wrap"
  class:mob-desc-open={expanded}
  data-testid="mob-proj-notes-wrap"
>
  {#if expanded}
    <textarea
      bind:this={textareaEl}
      class="proj-notes-editor"
      data-testid="mob-proj-notes-editor"
      rows="4"
      value={notes}
      {placeholder}
      aria-label="Project notes"
      oninput={handleInput}
      onfocus={() => onEditingChange?.(true)}
      onblur={() => onEditingChange?.(false)}
    ></textarea>
  {:else}
    <button
      type="button"
      class="proj-notes-preview"
      data-testid="mob-proj-notes-preview"
      aria-label="Expand project notes"
      onclick={() => void expandFromPreview()}
    >
      <span class="proj-notes-fade" class:is-empty={!notes.trim()}>
        {notes.trim() || placeholder}
      </span>
    </button>
  {/if}

  <button
    type="button"
    class="mob-desc-toggle"
    data-testid="mob-desc-toggle"
    aria-expanded={expanded}
    onclick={() => void toggleExpanded()}
  >
    {expanded ? '▴ Collapse notes' : '▾ Expand & edit notes'}
  </button>
</div>

<style>
  .proj-desc-wrap {
    position: relative;
    margin: 0 0 10px;
    padding: 8px 11px;
    border-radius: 10px;
    background: var(--line-soft);
    border: 1px solid var(--line);
    transition:
      background 0.14s ease,
      border-color 0.14s ease;
  }

  .proj-desc-wrap.mob-desc-open {
    background: var(--card);
    border-color: var(--select-border);
    padding: 10px 12px;
  }

  .proj-notes-preview {
    display: block;
    width: 100%;
    text-align: left;
    padding: 0;
    margin: 0;
    border: 0;
    background: transparent;
    color: var(--ink-soft);
    font-size: 13px;
    line-height: 1.42;
  }

  .proj-notes-fade {
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    max-height: 44px;
    overflow: hidden;
    mask-image: linear-gradient(180deg, #000 58%, transparent 100%);
    -webkit-mask-image: linear-gradient(180deg, #000 58%, transparent 100%);
    white-space: pre-wrap;
    word-break: break-word;
  }

  .proj-notes-fade.is-empty {
    color: var(--muted);
    mask-image: none;
    -webkit-mask-image: none;
  }

  .proj-notes-editor {
    width: 100%;
    min-height: 84px;
    border: 0;
    padding: 2px 0;
    margin: 0;
    resize: vertical;
    overflow-y: auto;
    background: transparent;
    color: var(--ink);
    font: inherit;
    font-size: 13.5px;
    line-height: 1.48;
  }

  .proj-notes-editor:focus {
    outline: none;
  }

  .mob-desc-toggle {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    margin-top: 4px;
    font-size: 11.5px;
    font-weight: 620;
    color: var(--accent);
    padding: 2px 0;
  }
</style>
