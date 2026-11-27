<script lang="ts">
  import { tick } from 'svelte';
  import MarkdownInline from './MarkdownInline.svelte';
  import { lineEndOffset, parseMarkdown } from './markdown';

  interface Props {
    value?: string;
    placeholder?: string;
    ariaLabel?: string;
    testId?: string;
    spineAligned?: boolean;
    readonly?: boolean;
    onChange?: (next: string) => void;
    onCommit?: (next: string) => void;
  }

  let {
    value = $bindable(''),
    placeholder = 'Notes…',
    ariaLabel = 'Notes',
    testId = 'markdown-notes',
    spineAligned = false,
    readonly = false,
    onChange,
    onCommit,
  }: Props = $props();

  let editing = $state(false);
  let textareaEl = $state<HTMLTextAreaElement | null>(null);

  const hasContent = $derived(value.trim().length > 0);
  const showEditor = $derived(!readonly && (editing || !hasContent));
  const blocks = $derived(parseMarkdown(value));

  function resizeTextarea(): void {
    if (!textareaEl) return;
    textareaEl.style.height = 'auto';
    textareaEl.style.height = `${Math.max(26, textareaEl.scrollHeight)}px`;
  }

  $effect(() => {
    void value;
    if (showEditor && textareaEl) {
      resizeTextarea();
    }
  });

  async function enterEditAtLine(lineIndex?: number): Promise<void> {
    if (readonly) return;
    editing = true;
    await tick();
    if (!textareaEl) return;
    resizeTextarea();
    textareaEl.focus();
    if (typeof lineIndex === 'number') {
      const pos = lineEndOffset(value, lineIndex);
      textareaEl.setSelectionRange(pos, pos);
    }
  }

  function handleInput(event: Event): void {
    const target = event.currentTarget as HTMLTextAreaElement;
    value = target.value;
    resizeTextarea();
    onChange?.(value);
  }

  function handleFocus(): void {
    editing = true;
    resizeTextarea();
  }

  function handleBlur(): void {
    editing = false;
    onCommit?.(value);
  }

  function handleKeyDown(event: KeyboardEvent): void {
    if (event.key === 'Escape') {
      event.stopPropagation();
      textareaEl?.blur();
    }
  }

  function handlePreviewClick(event: MouseEvent): void {
    const target = event.target as HTMLElement | null;
    if (target?.closest('a')) return;
    const lineNode = target?.closest<HTMLElement>('[data-line-index]');
    const parsedLine = lineNode ? Number.parseInt(lineNode.dataset.lineIndex ?? '', 10) : Number.NaN;
    void enterEditAtLine(Number.isFinite(parsedLine) ? parsedLine : undefined);
  }

  function handlePreviewKeyDown(event: KeyboardEvent): void {
    if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      void enterEditAtLine();
    }
  }
</script>

<div
  class="md-notes-root"
  class:spine-aligned={spineAligned}
  class:is-editing={editing}
  data-testid={testId}
>
  {#if showEditor}
    <textarea
      bind:this={textareaEl}
      class="md-textarea"
      class:spine-aligned={spineAligned}
      rows="1"
      {placeholder}
      aria-label={ariaLabel}
      data-testid={`${testId}-input`}
      {value}
      oninput={handleInput}
      onfocus={handleFocus}
      onblur={handleBlur}
      onkeydown={handleKeyDown}
    ></textarea>
  {:else}
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <div
      class="md-preview"
      class:spine-aligned={spineAligned}
      role={readonly ? 'region' : 'textbox'}
      aria-multiline={!readonly ? 'true' : undefined}
      aria-label={ariaLabel}
      tabindex={readonly ? undefined : 0}
      data-testid={`${testId}-preview`}
      onclick={readonly ? undefined : handlePreviewClick}
      onkeydown={readonly ? undefined : handlePreviewKeyDown}
    >
      {#each blocks as block (block.lineIndex)}
        {#if block.kind === 'blank'}
          <div class="md-blank" aria-hidden="true"></div>
        {:else if block.kind === 'ul'}
          <ul class="md-list md-ul">
            {#each block.items as item (item.lineIndex)}
              <li data-line-index={item.lineIndex}>
                <MarkdownInline tokens={item.tokens} />
              </li>
            {/each}
          </ul>
        {:else if block.kind === 'ol'}
          <ol class="md-list md-ol" start={block.start}>
            {#each block.items as item (item.lineIndex)}
              <li data-line-index={item.lineIndex}>
                <MarkdownInline tokens={item.tokens} />
              </li>
            {/each}
          </ol>
        {:else}
          <p class="md-para" data-line-index={block.lineIndex}>
            <MarkdownInline tokens={block.tokens} />
          </p>
        {/if}
      {/each}
    </div>
  {/if}
</div>

<style>
  .md-notes-root {
    width: 100%;
    min-width: 0;
  }

  .md-notes-root.spine-aligned {
    margin: 4px 0 14px;
    padding: 0;
  }

  .md-textarea {
    display: block;
    width: 100%;
    min-height: 26px;
    border: 0;
    border-radius: 6px;
    background: transparent;
    padding: 4px 0;
    margin: 0;
    font-size: 14px;
    line-height: 1.58;
    color: var(--ink-soft);
    resize: none;
    overflow: hidden;
    outline: none;
    transition: background 0.12s ease;
  }

  .md-textarea::placeholder {
    color: var(--muted-faint);
  }

  .md-textarea:hover {
    background: var(--row-hover);
  }

  .md-textarea:focus {
    background: transparent;
    box-shadow: inset 0 -1.5px 0 var(--accent);
    border-radius: 0;
    outline: none;
  }

  .md-textarea.spine-aligned {
    padding-left: 0;
    padding-right: 0;
    margin-left: 0;
  }

  .md-preview {
    width: 100%;
    min-height: 26px;
    padding: 4px 0;
    margin: 0;
    font-size: 14px;
    line-height: 1.58;
    color: var(--ink-soft);
    cursor: text;
    border-radius: 6px;
    transition: background 0.12s ease;
  }

  .md-preview:hover {
    background: var(--row-hover);
  }

  .md-preview.spine-aligned {
    padding-left: 0;
    padding-right: 0;
    margin-left: 0;
  }

  .md-para {
    margin: 0 0 4px;
    word-break: break-word;
  }

  .md-para:last-child {
    margin-bottom: 0;
  }

  .md-blank {
    height: 8px;
  }

  .md-list {
    margin: 2px 0 4px;
    padding-left: 20px;
  }

  .md-list:last-child {
    margin-bottom: 0;
  }

  .md-list li {
    margin: 1px 0;
    word-break: break-word;
  }
</style>
