<script lang="ts">
  import Icon from '../../lib/icons/Icon.svelte';
  import { stopRowActivation, type TaskMetaPlacement, type TaskRowViewModel } from './rowModel';

  interface Props {
    model: TaskRowViewModel;
    placement?: TaskMetaPlacement;
    onSelectTag?: (tagName: string) => void;
    onOpenProject?: (projectId: string) => void;
    onOpenArea?: (areaId: string) => void;
  }

  let { model, placement = 'subline', onSelectTag, onOpenProject, onOpenArea }: Props = $props();
  const isMobile = $derived(model.variant === 'mobile');
  const isEditor = $derived(model.variant === 'editor');
  const isViews = $derived(model.variant === 'views');
  const iconSize = $derived(model.variant === 'views' ? 12.5 : 11.5);
  const INLINE_SPACE = ' ';
</script>

{#snippet chips()}
  {#each model.meta[placement] as item (item.key ?? item.kind)}
    {@const action = item.action}
    {@const deadline = item.kind === 'deadline'}
    {@const callback = action?.kind === 'tag' ? onSelectTag
      : action?.kind === 'project' ? onOpenProject
      : action?.kind === 'area' ? onOpenArea : undefined}
    {#if placement === 'title'}{INLINE_SPACE}{/if}
    {#if action && callback}
      <button
        type="button"
        class="row-meta-chip"
        class:spine-title-chip={placement === 'title'}
        class:mob-tag-chip={isMobile && item.kind === 'tag'}
        class:mob-proj-chip={isMobile && item.kind === 'breadcrumb'}
        class:parent-link={isViews && item.kind === 'breadcrumb'}
        class:whisper-tag={isViews && item.kind === 'tag'}
        class:inherited={item.inherited && !isViews}
        data-kind={item.kind}
        data-testid={item.testId}
        data-no-drag="true"
        title={item.tooltip}
        onkeydown={stopRowActivation}
        onclick={(event) => {
          event.stopPropagation();
          callback(action.kind === 'tag' ? action.name : action.id);
        }}
      ><span>{item.label}</span></button>
    {:else if item.kind === 'separator'}
      <span class="row-meta-separator" aria-hidden="true">{item.label}</span>
    {:else}
      <span
        class="row-meta-chip"
        class:spine-title-chip={placement === 'title'}
        class:spine-meta-item={placement !== 'title'}
        class:mobile-chip={isMobile}
        class:mob-tag-chip={isMobile && item.kind === 'tag'}
        class:mob-proj-chip={isMobile && item.kind === 'breadcrumb'}
        class:inherited={item.inherited && !isViews}
        class:te-quiet-chip={isEditor && item.kind === 'reminder'}
        class:te-dl-flag={isEditor && deadline}
        class:is-overdue={isEditor && deadline && item.tone === 'overdue'}
        class:is-today={isEditor && deadline && item.tone === 'today'}
        class:mob-dl-flag={isMobile && deadline}
        class:urgent={isMobile && deadline && (item.tone === 'overdue' || item.tone === 'today')}
        class:soon={isMobile && deadline && item.tone === 'soon'}
        class:overdue-meta={isViews && deadline && item.tone === 'overdue'}
        data-kind={item.kind}
        data-tone={item.tone}
        data-testid={item.testId}
        data-no-drag="true"
        title={item.tooltip}
        role={item.ariaLabel ? 'img' : undefined}
        aria-label={item.ariaLabel}
      >
        {#if item.icon}<Icon name={item.icon} size={iconSize} />{/if}
        {#if item.kind === 'overdue-subline'}
          <span
            class="overdue-dot"
            class:te-overdue-dot={isEditor}
            class:mob-overdue-dot={isMobile}
            class:views-overdue-dot={isViews}
            aria-hidden="true"
          ></span>
        {/if}
        {#if item.label}<span>{item.label}</span>{/if}
      </span>
    {/if}
  {/each}
{/snippet}

{#if placement !== 'subline'}
  {@render chips()}
{:else if model.showSubline}
  <div class="spine-meta" class:mobile-meta={isMobile} class:editor-meta={isEditor} data-testid={isMobile ? 'mob-row-meta' : undefined}>
    {@render chips()}
  </div>
{/if}

<style>
  .mobile-meta {
    gap: 6px;
  }

  .editor-meta {
    flex-wrap: nowrap;
  }

  .row-meta-chip {
    display: inline-flex;
    align-items: center;
    max-inline-size: 100%;
    font-size: 11.5px;
    color: var(--muted);
  }

  .row-meta-chip > span:not(.overdue-dot) {
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .row-meta-chip[data-kind='breadcrumb'],
  .row-meta-chip[data-kind='tag'] {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .row-meta-chip[data-kind='breadcrumb'] {
    max-width: min(100%, 340px);
    padding: 0;
    border-radius: 4px;
    font-size: 12px;
    font-weight: 500;
  }

  .row-meta-chip.mob-proj-chip {
    max-width: min(100%, 160px);
    padding: 1px 6px;
    font-size: 11.5px;
  }

  button.row-meta-chip[data-kind='breadcrumb']:hover:not(:disabled) {
    color: var(--accent);
    background: transparent;
  }

  .row-meta-chip[data-kind='tag'],
  .row-meta-chip.spine-title-chip[data-kind='effort'],
  .row-meta-chip[data-kind='assignee'],
  .row-meta-chip[data-kind='reminder'],
  .mobile-meta .row-meta-chip[data-kind='start'],
  .mobile-meta .row-meta-chip[data-kind='effort'] {
    gap: 3px;
    padding: 1px 7px;
    border-radius: 999px;
    background: var(--line-soft);
    font-weight: 540;
    font-variant-numeric: tabular-nums;
  }

  .row-meta-chip.spine-title-chip {
    font-size: 11px;
  }

  .row-meta-chip.spine-title-chip:is([data-kind='tag'], [data-kind='effort'], [data-kind='assignee'], [data-kind='reminder']) {
    padding: 0 7px;
  }

  .row-meta-chip.spine-title-chip[data-kind='tag'] {
    border: 1px solid var(--line);
    background: var(--paper);
  }

  .row-meta-chip.spine-title-chip.inherited {
    border-style: dashed;
    background: transparent;
  }

  .row-meta-chip.inherited {
    opacity: 0.85;
  }

  .row-meta-chip.mob-tag-chip {
    color: var(--ink-soft);
  }

  .row-meta-chip.mob-tag-chip.inherited {
    opacity: 0.72;
  }

  .row-meta-chip.whisper-tag {
    padding-inline: 6px;
    font-weight: 500;
  }

  button.row-meta-chip[data-kind='tag']:hover:not(:disabled) {
    color: var(--ink);
    background: var(--rail-hover);
  }

  .row-meta-chip[data-kind='assignee'] {
    background: var(--input);
    border: 1px solid var(--line);
  }

  .row-meta-chip[data-kind='stop-date'] {
    color: var(--muted-faint);
  }

  .row-meta-chip.spine-title-chip[data-kind='repeat'] {
    padding-inline: 5px;
    border-radius: 999px;
    color: var(--teal);
    background: var(--mint-soft);
  }

  .row-meta-chip[data-kind='deadline'],
  .row-meta-chip[data-kind^='overdue-'] {
    flex: none;
    white-space: nowrap;
    line-height: 1.25;
    font-weight: 540;
    font-variant-numeric: tabular-nums;
  }

  .row-meta-chip.te-dl-flag {
    font-weight: 580;
  }

  .row-meta-chip.mob-dl-flag {
    gap: 3px;
    font-size: 12px;
    font-weight: 600;
  }

  .row-meta-chip[data-tone='overdue'] {
    color: var(--danger);
    font-weight: 650;
  }

  .row-meta-chip[data-tone='today'] {
    color: var(--accent);
  }

  .row-meta-chip.mobile-chip[data-tone='today'] {
    color: var(--danger);
  }

  .row-meta-chip.mobile-chip[data-tone='soon'] {
    color: var(--sun);
  }

  .row-meta-chip.overdue-meta {
    font-weight: 560;
  }

  .row-meta-chip[data-kind='overdue-age'],
  .row-meta-chip[data-kind='overdue-date'] {
    line-height: 1.2;
  }

  .row-meta-chip[data-kind='overdue-age'] {
    color: var(--overdue-amber-muted);
    font-weight: 580;
  }

  .row-meta-chip[data-kind='overdue-date'] {
    font-weight: 500;
  }

  .row-meta-chip[data-kind='overdue-subline'] {
    gap: 5px;
    color: var(--overdue-amber-muted);
  }

  .overdue-dot {
    width: 5.5px;
    height: 5.5px;
    flex: none;
    border-radius: 50%;
    background: var(--overdue-amber);
  }

  .row-meta-separator {
    color: var(--muted-faint);
    font-size: 11.5px;
    line-height: 1;
    user-select: none;
  }
</style>
