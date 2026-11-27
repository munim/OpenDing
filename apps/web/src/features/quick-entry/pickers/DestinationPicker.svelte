<script lang="ts">
  import { tick } from 'svelte';
  import type { Area, Project } from '../../../lib/engine/client';
  import Icon from '../../../lib/icons/Icon.svelte';
  import FloatingSurface from '../../../lib/ui/FloatingSurface.svelte';
  import type { QuickEntryDefaultDest, QuickEntryHeadingOption } from '../types';

  interface Props {
    open: boolean;
    anchor: HTMLElement | null;
    forceMode?: 'auto' | 'popover' | 'sheet';
    currentDest: QuickEntryDefaultDest;
    projects: Project[];
    areas: Area[];
    headings: QuickEntryHeadingOption[];
    onSelect: (dest: QuickEntryDefaultDest) => void;
    onClose: () => void;
  }

  let {
    open,
    anchor,
    forceMode = 'auto',
    currentDest,
    projects,
    areas,
    headings,
    onSelect,
    onClose,
  }: Props = $props();

  let query = $state('');
  let searchEl = $state<HTMLInputElement | null>(null);

  $effect(() => {
    if (open) {
      query = '';
      void tick().then(() => searchEl?.focus());
    }
  });

  interface DestOption {
    key: string;
    label: string;
    sublabel: string;
    icon: 'inbox' | 'folder' | 'layers';
    dest: QuickEntryDefaultDest;
    indent: boolean;
    isCurrent: boolean;
  }

  function isSameDest(a: QuickEntryDefaultDest, b: QuickEntryDefaultDest): boolean {
    if (a === 'inbox' && b === 'inbox') return true;
    if (typeof a === 'object' && typeof b === 'object') {
      if ('areaId' in a && 'areaId' in b) return a.areaId === b.areaId;
      if ('projectId' in a && 'projectId' in b) {
        return a.projectId === b.projectId && (a.headingId ?? undefined) === (b.headingId ?? undefined);
      }
    }
    return false;
  }

  const options = $derived.by<DestOption[]>(() => {
    const q = query.trim().toLowerCase();
    const list: DestOption[] = [];

    if (!q || 'inbox'.includes(q) || 'capture tray'.includes(q)) {
      list.push({
        key: 'inbox',
        label: 'Inbox',
        sublabel: 'Capture tray',
        icon: 'inbox',
        dest: 'inbox',
        indent: false,
        isCurrent: isSameDest(currentDest, 'inbox'),
      });
    }

    const activeProjects = projects.filter(
      (p) => p.lifecycle.status === 'open' && !p.trashed_at && !p.logged_at,
    );

    const areaMap = new Map(areas.map((a) => [a.id, a.name]));

    for (const area of areas) {
      if (!q || area.name.toLowerCase().includes(q)) {
        const dest: QuickEntryDefaultDest = { areaId: area.id };
        list.push({
          key: `area:${area.id}`,
          label: area.name,
          sublabel: 'Area',
          icon: 'layers',
          dest,
          indent: false,
          isCurrent: isSameDest(currentDest, dest),
        });
      }
    }

    for (const proj of activeProjects) {
      const areaName = proj.area_id ? areaMap.get(proj.area_id) ?? 'Project' : 'Project';
      const projMatches = !q || proj.title.toLowerCase().includes(q);
      const projHeadings = headings.filter(
        (h) => h.project_id === proj.id && !h.archived_at,
      );
      const matchingHeadings = projHeadings.filter(
        (h) => !q || h.title.toLowerCase().includes(q) || proj.title.toLowerCase().includes(q),
      );

      if (projMatches || matchingHeadings.length > 0) {
        const dest: QuickEntryDefaultDest = { projectId: proj.id };
        list.push({
          key: `proj:${proj.id}`,
          label: proj.title,
          sublabel: areaName,
          icon: 'folder',
          dest,
          indent: false,
          isCurrent: isSameDest(currentDest, dest),
        });

        for (const h of matchingHeadings) {
          const hDest: QuickEntryDefaultDest = { projectId: proj.id, headingId: h.id };
          list.push({
            key: `head:${proj.id}:${h.id}`,
            label: h.title,
            sublabel: proj.title,
            icon: 'folder',
            dest: hDest,
            indent: true,
            isCurrent: isSameDest(currentDest, hDest),
          });
        }
      }
    }

    return list;
  });

  function choose(dest: QuickEntryDefaultDest): void {
    onSelect(dest);
    onClose();
  }

  function onSearchKeydown(event: KeyboardEvent): void {
    if (event.key === 'Enter') {
      event.preventDefault();
      const first = options[0];
      if (first) {
        choose(first.dest);
      }
    }
  }
</script>

<FloatingSurface
  {open}
  {anchor}
  align="start"
  label="Choose destination"
  mobileTitle="Move to"
  {forceMode}
  testId="qe-pop-dest"
  {onClose}
>
  <div class="picker-panel">
    <input
      bind:this={searchEl}
      bind:value={query}
      type="text"
      class="picker-search"
      data-testid="qe-move-search"
      placeholder="Search Inbox, project, area, or heading…"
      autocomplete="off"
      onkeydown={onSearchKeydown}
    />

    <div class="picker-list" role="listbox" aria-label="Destination options">
      {#if options.length === 0}
        <p class="picker-empty">No matching destinations</p>
      {:else}
        {#each options as opt (opt.key)}
          <button
            type="button"
            role="option"
            aria-selected={opt.isCurrent}
            class="picker-row"
            class:is-current={opt.isCurrent}
            class:is-indent={opt.indent}
            data-testid={`qe-dest-opt-${opt.key}`}
            onclick={() => choose(opt.dest)}
          >
            <span class="picker-row-lead">
              <Icon name={opt.icon} size={14} />
              <span class="picker-row-label">{opt.label}</span>
            </span>
            <span class="picker-row-meta">{opt.sublabel}</span>
          </button>
        {/each}
      {/if}
    </div>
  </div>
</FloatingSurface>

<style>
  .picker-panel {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 248px;
  }

  .picker-search {
    width: 100%;
    font-size: 13px;
    padding: 6px 9px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: var(--input);
    color: var(--popover-text);
  }

  .picker-list {
    display: flex;
    flex-direction: column;
    gap: 2px;
    max-height: 220px;
    overflow-y: auto;
  }

  .picker-row {
    width: 100%;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 6px 8px;
    border-radius: 8px;
    font-size: 13px;
    font-weight: 500;
    color: var(--popover-text);
  }

  .picker-row:hover {
    background: var(--row-hover);
  }

  .picker-row.is-current {
    background: var(--accent-soft);
    color: var(--accent);
    font-weight: 600;
  }

  .picker-row.is-indent {
    padding-left: 22px;
    font-size: 12.5px;
  }

  .picker-row-lead {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
  }

  .picker-row-label {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .picker-row-meta {
    font-size: 11px;
    color: var(--popover-muted);
    flex: none;
  }

  .picker-row.is-current .picker-row-meta {
    color: var(--accent);
    opacity: 0.85;
  }

  .picker-empty {
    margin: 6px 0;
    text-align: center;
    font-size: 12.5px;
    color: var(--popover-muted);
  }
</style>
