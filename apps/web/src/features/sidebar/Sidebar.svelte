<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { Area, Project, Task, ViewCounts } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import type { IconName } from '../../lib/icons/icons';
  import ProgressPie from '../../lib/ui/ProgressPie.svelte';
  import { theme } from '../../lib/ui/theme.svelte';
  import {
    finishTaskDrag,
    hasTaskDragPayload,
    onTaskDragCleanup,
    parseTransferTaskIds,
  } from '../dnd';
  import {
    computeProjectProgress,
    isProjectActive,
  } from '../views/model';
  import {
    routeKey,
    type AppRoute,
    type BuiltInViewKind,
  } from '../views/router.svelte';
  import InlineListCreator from './InlineListCreator.svelte';

  export type SidebarDropTarget =
    | { kind: BuiltInViewKind }
    | { kind: 'area'; id: string }
    | { kind: 'project'; id: string };

  export interface SidebarAuthAccount {
    mode: string;
    email?: string | null;
    displayName?: string | null;
    expired?: boolean;
  }

  interface SystemNavSpec {
    kind: BuiltInViewKind;
    label: string;
    icon: IconName;
    iconTone?: 'inbox' | 'today' | 'upcoming' | 'anytime' | 'someday' | 'logbook' | 'trash';
  }

  const PRIMARY_SYSTEM_VIEWS: readonly SystemNavSpec[] = [
    { kind: 'inbox', label: 'Inbox', icon: 'inbox', iconTone: 'inbox' },
    { kind: 'today', label: 'Today', icon: 'star', iconTone: 'today' },
    { kind: 'upcoming', label: 'Upcoming', icon: 'calendar', iconTone: 'upcoming' },
    { kind: 'anytime', label: 'Anytime', icon: 'layers', iconTone: 'anytime' },
    { kind: 'someday', label: 'Someday', icon: 'archive-box', iconTone: 'someday' },
  ];

  interface Props {
    activeRoute: AppRoute;
    counts: ViewCounts;
    overdueTodayCount?: number;
    areas: readonly Area[];
    projects: readonly Project[];
    tasks: readonly Task[];
    sharedKeys?: ReadonlySet<string>;
    onNavigate: (route: AppRoute) => void;
    onOpenQuickFind: (anchor: HTMLElement | null) => void;
    onCreateProject: (payload: { title: string; areaId: string | null }) => void | Promise<void>;
    onCreateArea: (payload: { name: string }) => void | Promise<void>;
    onToggleTheme: () => void;
    onOpenManageTags: (anchor: HTMLElement | null) => void;
    onOpenShortcuts: (anchor: HTMLElement | null) => void;
    onOpenPreferences: (anchor: HTMLElement | null) => void;
    onDropTask?: (target: SidebarDropTarget, taskIds: string[]) => void;
    syncStatus?: Snippet;
    authAccount?: SidebarAuthAccount;
    onOpenAuth?: () => void;
  }

  let {
    activeRoute,
    counts,
    overdueTodayCount = 0,
    areas,
    projects,
    tasks,
    sharedKeys,
    onNavigate,
    onOpenQuickFind,
    onCreateProject,
    onCreateArea,
    onToggleTheme,
    onOpenManageTags,
    onOpenShortcuts,
    onOpenPreferences,
    onDropTask,
    syncStatus,
    authAccount,
    onOpenAuth,
  }: Props = $props();

  let creatorOpen = $state(false);
  let collapsedAreas = $state<Record<string, boolean>>({});
  let dragOverKey = $state<string | null>(null);

  const activeKey = $derived(routeKey(activeRoute));

  const isAuthExpired = $derived(
    Boolean(authAccount?.expired || authAccount?.mode === 'auth-expired'),
  );
  const isSignedIn = $derived(
    !isAuthExpired &&
      authAccount?.mode === 'authenticated' &&
      Boolean(authAccount.displayName || authAccount.email),
  );
  const accountLabel = $derived.by(() => {
    if (isAuthExpired) return 'Re-sign in';
    if (isSignedIn) return authAccount?.displayName || authAccount?.email || 'Account';
    return 'Sign in';
  });
  const accountSubLabel = $derived.by(() => {
    if (isAuthExpired) return 'Session expired';
    if (isSignedIn && authAccount?.displayName && authAccount?.email) {
      return authAccount.email;
    }
    return null;
  });

  const activeProjects = $derived(projects.filter(isProjectActive));
  const looseProjects = $derived(activeProjects.filter((p) => p.area_id === null));

  const projectsByArea = $derived.by(() => {
    const map: Record<string, Project[]> = {};
    for (const project of activeProjects) {
      if (!project.area_id) continue;
      const list = map[project.area_id] ?? [];
      list.push(project);
      map[project.area_id] = list;
    }
    return map;
  });

  function isAreaCollapsed(areaId: string): boolean {
    return Boolean(collapsedAreas[areaId]);
  }

  function toggleAreaCollapse(areaId: string, event: MouseEvent): void {
    event.stopPropagation();
    collapsedAreas = {
      ...collapsedAreas,
      [areaId]: !collapsedAreas[areaId],
    };
  }

  $effect(() =>
    onTaskDragCleanup(() => {
      dragOverKey = null;
    }),
  );

  function dropTargetKey(target: SidebarDropTarget): string {
    if (target.kind === 'area') return `area:${target.id}`;
    if (target.kind === 'project') return `project:${target.id}`;
    return target.kind;
  }

  function handleDragOver(target: SidebarDropTarget, event: DragEvent): void {
    if (!onDropTask || !hasTaskDragPayload(event.dataTransfer)) return;
    event.preventDefault();
    if (event.dataTransfer) {
      event.dataTransfer.dropEffect = 'move';
    }
    dragOverKey = dropTargetKey(target);
  }

  function handleDragLeave(target: SidebarDropTarget, event: DragEvent): void {
    const current = event.currentTarget as HTMLElement | null;
    const related = event.relatedTarget as Node | null;
    if (current && related && current.contains(related)) return;
    if (dragOverKey === dropTargetKey(target)) {
      dragOverKey = null;
    }
  }

  function handleDrop(target: SidebarDropTarget, event: DragEvent): void {
    if (!onDropTask || !hasTaskDragPayload(event.dataTransfer)) return;
    event.preventDefault();
    dragOverKey = null;
    const ids = parseTransferTaskIds(event.dataTransfer);
    finishTaskDrag();
    if (ids.length > 0) {
      onDropTask(target, ids);
    }
  }

  function systemBadge(kind: BuiltInViewKind): number | null {
    const value = counts[kind];
    if (kind === 'inbox' || kind === 'today' || kind === 'trash') {
      return value > 0 ? value : null;
    }
    return null;
  }

  async function handleCreateProject(payload: { title: string; areaId: string | null }): Promise<void> {
    await onCreateProject(payload);
    creatorOpen = false;
  }

  async function handleCreateArea(payload: { name: string }): Promise<void> {
    await onCreateArea(payload);
    creatorOpen = false;
  }
</script>

<svelte:window ondragend={() => (dragOverKey = null)} />

<aside aria-label="OpenDing navigation" data-testid="sidebar">
  <div class="rail-top">
    <button
      type="button"
      class="qf-pill"
      data-testid="quick-find-trigger"
      title="Jump to any list, tag, or action (⌘K)"
      onclick={(event) => onOpenQuickFind(event.currentTarget)}
    >
      <Icon name="search" size={14.5} />
      <span class="qf-text">Jump or Run…</span>
      <kbd>⌘K</kbd>
    </button>
  </div>

  <nav aria-label="Primary lists">
    <div class="nav-group" data-testid="system-nav-group">
      {#each PRIMARY_SYSTEM_VIEWS as item (item.kind)}
        {@const target = { kind: item.kind } satisfies SidebarDropTarget}
        {@const badge = systemBadge(item.kind)}
        {@const key = dropTargetKey(target)}
        <button
          type="button"
          class="nav-item"
          class:active={activeKey === item.kind}
          class:drop-target-active={dragOverKey === key}
          data-testid={`nav-${item.kind}`}
          data-system-list="true"
          data-drop-target={key}
          aria-current={activeKey === item.kind ? 'page' : undefined}
          onclick={() => onNavigate({ kind: item.kind })}
          ondragenter={(e) => handleDragOver(target, e)}
          ondragover={(e) => handleDragOver(target, e)}
          ondragleave={(e) => handleDragLeave(target, e)}
          ondrop={(e) => handleDrop(target, e)}
        >
          <span class={`nav-ico tone-${item.iconTone ?? 'default'}`}>
            <Icon name={item.icon} size={16.5} />
          </span>
          <span class="label">{item.label}</span>
          {#if item.kind === 'today' && overdueTodayCount > 0}
            <span
              class="overdue-dot"
              data-testid="today-overdue-dot"
              title={`${overdueTodayCount} overdue`}
              aria-label={`${overdueTodayCount} overdue`}
            ></span>
          {/if}
          {#if badge !== null}
            <span class="nav-count" data-testid={`nav-count-${item.kind}`}>{badge}</span>
          {/if}
        </button>
      {/each}
    </div>

    <div class="nav-gap"></div>

    <button
      type="button"
      class="nav-item"
      class:active={activeKey === 'logbook'}
      class:drop-target-active={dragOverKey === 'logbook'}
      data-testid="nav-logbook"
      data-system-list="true"
      data-drop-target="logbook"
      aria-current={activeKey === 'logbook' ? 'page' : undefined}
      onclick={() => onNavigate({ kind: 'logbook' })}
      ondragenter={(e) => handleDragOver({ kind: 'logbook' }, e)}
      ondragover={(e) => handleDragOver({ kind: 'logbook' }, e)}
      ondragleave={(e) => handleDragLeave({ kind: 'logbook' }, e)}
      ondrop={(e) => handleDrop({ kind: 'logbook' }, e)}
    >
      <span class="nav-ico tone-logbook">
        <Icon name="check-circle" size={16.5} />
      </span>
      <span class="label">Logbook</span>
    </button>

    {#if looseProjects.length > 0 || areas.length > 0}
      <div class="nav-gap"></div>
    {/if}

    {#each looseProjects as project (project.id)}
      {@const prog = computeProjectProgress(project.id, tasks)}
      {@const target = { kind: 'project', id: project.id } satisfies SidebarDropTarget}
      {@const key = dropTargetKey(target)}
      <button
        type="button"
        class="nav-item"
        class:active={activeKey === key}
        class:drop-target-active={dragOverKey === key}
        data-testid={`nav-project-${project.id}`}
        data-drop-target={key}
        aria-current={activeKey === key ? 'page' : undefined}
        onclick={() => onNavigate({ kind: 'project', id: project.id })}
        ondragenter={(e) => handleDragOver(target, e)}
        ondragover={(e) => handleDragOver(target, e)}
        ondragleave={(e) => handleDragLeave(target, e)}
        ondrop={(e) => handleDrop(target, e)}
      >
        <ProgressPie value={prog.ratio} size={16} />
        <span class="label">{project.title}</span>
        {#if sharedKeys?.has(`project:${project.id}`)}
          <span
            class="nav-shared-ico"
            data-testid={`shared-indicator-project-${project.id}`}
            title="Shared project"
          >
            <Icon name="user" size={12} />
          </span>
        {/if}
        {#if prog.open > 0}
          <span class="nav-count">{prog.open}</span>
        {/if}
      </button>
    {/each}

    {#each areas as area (area.id)}
      {@const childProjects = projectsByArea[area.id] ?? []}
      {@const collapsed = isAreaCollapsed(area.id)}
      {@const areaTarget = { kind: 'area', id: area.id } satisfies SidebarDropTarget}
      {@const areaKey = dropTargetKey(areaTarget)}
      <div class="area-block" data-testid={`sidebar-area-${area.id}`}>
        <div
          class="area-row"
          class:active={activeKey === areaKey}
          class:drop-target-active={dragOverKey === areaKey}
          data-drop-target={areaKey}
          ondragenter={(e) => handleDragOver(areaTarget, e)}
          ondragover={(e) => handleDragOver(areaTarget, e)}
          ondragleave={(e) => handleDragLeave(areaTarget, e)}
          ondrop={(e) => handleDrop(areaTarget, e)}
          role="group"
        >
          <button
            type="button"
            class="area-chevron"
            class:collapsed
            data-testid={`toggle-area-${area.id}`}
            aria-label={collapsed ? `Expand ${area.name}` : `Collapse ${area.name}`}
            aria-expanded={!collapsed}
            onclick={(e) => toggleAreaCollapse(area.id, e)}
          >
            <svg
              width="12"
              height="12"
              viewBox="0 0 12 12"
              fill="none"
              stroke="currentColor"
              stroke-width="1.6"
              stroke-linecap="round"
              stroke-linejoin="round"
              aria-hidden="true"
            >
              <path d="m3.5 4.5 2.5 2.5 2.5-2.5" />
            </svg>
          </button>
          <button
            type="button"
            class="area-nav-btn"
            data-testid={`nav-area-${area.id}`}
            aria-current={activeKey === areaKey ? 'page' : undefined}
            onclick={() => onNavigate({ kind: 'area', id: area.id })}
          >
            <span class="nav-ico tone-area">
              <Icon name="folder" size={15.5} />
            </span>
            <span class="label">{area.name}</span>
            {#if sharedKeys?.has(`area:${area.id}`)}
              <span
                class="nav-shared-ico"
                data-testid={`shared-indicator-area-${area.id}`}
                title="Shared area"
              >
                <Icon name="user" size={12} />
              </span>
            {/if}
          </button>
        </div>

        {#if !collapsed && childProjects.length > 0}
          <div class="area-children">
            {#each childProjects as project (project.id)}
              {@const prog = computeProjectProgress(project.id, tasks)}
              {@const pTarget = { kind: 'project', id: project.id } satisfies SidebarDropTarget}
              {@const pKey = dropTargetKey(pTarget)}
              <button
                type="button"
                class="nav-item area-project-item"
                class:active={activeKey === pKey}
                class:drop-target-active={dragOverKey === pKey}
                data-testid={`nav-project-${project.id}`}
                data-drop-target={pKey}
                aria-current={activeKey === pKey ? 'page' : undefined}
                onclick={() => onNavigate({ kind: 'project', id: project.id })}
                ondragenter={(e) => handleDragOver(pTarget, e)}
                ondragover={(e) => handleDragOver(pTarget, e)}
                ondragleave={(e) => handleDragLeave(pTarget, e)}
                ondrop={(e) => handleDrop(pTarget, e)}
              >
                <ProgressPie value={prog.ratio} size={15.5} />
                <span class="label">{project.title}</span>
                {#if sharedKeys?.has(`project:${project.id}`)}
                  <span
                    class="nav-shared-ico"
                    data-testid={`shared-indicator-project-${project.id}`}
                    title="Shared project"
                  >
                    <Icon name="user" size={12} />
                  </span>
                {/if}
                {#if prog.open > 0}
                  <span class="nav-count">{prog.open}</span>
                {/if}
              </button>
            {/each}
          </div>
        {/if}
      </div>
    {/each}

    <div class="nav-trash-wrap">
      <button
        type="button"
        class="nav-item trash-item"
        class:active={activeKey === 'trash'}
        class:drop-target-active={dragOverKey === 'trash'}
        data-testid="nav-trash"
        data-system-list="true"
        data-drop-target="trash"
        aria-current={activeKey === 'trash' ? 'page' : undefined}
        onclick={() => onNavigate({ kind: 'trash' })}
        ondragenter={(e) => handleDragOver({ kind: 'trash' }, e)}
        ondragover={(e) => handleDragOver({ kind: 'trash' }, e)}
        ondragleave={(e) => handleDragLeave({ kind: 'trash' }, e)}
        ondrop={(e) => handleDrop({ kind: 'trash' }, e)}
      >
        <span class="nav-ico tone-trash">
          <Icon name="trash" size={15.5} />
        </span>
        <span class="label">Trash</span>
        {#if counts.trash > 0}
          <span class="nav-count" data-testid="nav-count-trash">{counts.trash}</span>
        {/if}
      </button>
    </div>
  </nav>

  <InlineListCreator
    open={creatorOpen}
    {areas}
    onCreateProject={handleCreateProject}
    onCreateArea={handleCreateArea}
    onCancel={() => (creatorOpen = false)}
  />

  {#if syncStatus}
    <div class="rail-sync-foot" data-testid="sidebar-sync-footer">
      {@render syncStatus()}
    </div>
  {/if}

  {#if onOpenAuth}
    <div class="rail-account-foot" data-testid="sidebar-account-footer">
      <button
        type="button"
        class="sidebar-account-btn"
        class:is-expired={isAuthExpired}
        class:is-signed-in={isSignedIn}
        data-testid="sidebar-account-trigger"
        data-auth-state={isAuthExpired ? 'expired' : isSignedIn ? 'signed-in' : 'local'}
        title={isAuthExpired
          ? 'Session expired — sign in again'
          : isSignedIn
            ? `${accountLabel}${accountSubLabel ? ` (${accountSubLabel})` : ''}`
            : 'Sign in to OpenDing Server'}
        aria-label={isAuthExpired
          ? 'Re-sign in to OpenDing Server'
          : isSignedIn
            ? `Account: ${accountLabel}`
            : 'Sign in to OpenDing Server'}
        onclick={onOpenAuth}
      >
        <span class="sidebar-account-ico" aria-hidden="true">
          <Icon name="user" size={14.5} />
        </span>
        <span class="sidebar-account-text">
          <span class="sidebar-account-label" data-testid="sidebar-account-label">
            {accountLabel}
          </span>
          {#if accountSubLabel}
            <span class="sidebar-account-sub">{accountSubLabel}</span>
          {/if}
        </span>
        {#if isAuthExpired}
          <span class="sidebar-account-dot" aria-hidden="true"></span>
        {/if}
      </button>
    </div>
  {/if}

  <div class="rail-foot">
    <button
      type="button"
      class="new-list-btn"
      data-testid="new-list-trigger"
      aria-expanded={creatorOpen}
      onclick={() => (creatorOpen = !creatorOpen)}
    >
      <Icon name="plus" size={14} />
      <span>New List</span>
    </button>

    <div class="rail-foot-right">
      <button
        type="button"
        class="icon-btn"
        data-testid="theme-toggle"
        title={theme.resolved === 'graphite' ? 'Switch to Calm Paper (T)' : 'Switch to Graphite Dark (T)'}
        aria-label="Toggle theme"
        onclick={onToggleTheme}
      >
        <Icon name={theme.resolved === 'graphite' ? 'sun' : 'moon-theme'} size={16} />
      </button>
      <button
        type="button"
        class="icon-btn"
        data-testid="manage-tags-trigger"
        title="Manage Tags"
        aria-label="Manage Tags"
        onclick={(event) => onOpenManageTags(event.currentTarget)}
      >
        <Icon name="tag" size={15.5} />
      </button>
      <button
        type="button"
        class="icon-btn"
        data-testid="shortcuts-trigger"
        title="Keyboard shortcuts"
        aria-label="Keyboard shortcuts"
        onclick={(event) => onOpenShortcuts(event.currentTarget)}
      >
        <Icon name="help" size={15.5} />
      </button>
      <button
        type="button"
        class="icon-btn"
        data-testid="surface-options-trigger"
        title="Preferences"
        aria-label="Preferences"
        onclick={(event) => onOpenPreferences(event.currentTarget)}
      >
        <Icon name="sliders" size={15.5} />
      </button>
    </div>
  </div>
</aside>

<style>
  aside nav {
    display: flex;
    flex-direction: column;
  }

  .qf-text {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .nav-group {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .nav-ico {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
    color: var(--muted);
  }

  .nav-shared-ico {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
    color: var(--muted-faint);
    margin-left: 2px;
  }

  .tone-inbox {
    color: var(--accent);
  }

  .tone-today {
    color: var(--sun);
  }

  .tone-upcoming {
    color: var(--danger);
  }

  .tone-anytime {
    color: var(--teal);
  }

  .tone-someday {
    color: var(--muted);
  }

  .tone-logbook {
    color: var(--mint);
  }

  .tone-area {
    color: var(--muted);
  }

  .tone-trash {
    color: var(--muted-faint);
  }

  .overdue-dot {
    width: 6.5px;
    height: 6.5px;
    border-radius: 999px;
    background: var(--danger);
    flex: none;
  }

  .area-block {
    margin-top: 4px;
  }

  .area-row {
    display: flex;
    align-items: center;
    gap: 2px;
    min-height: 30px;
    padding: 2px 4px 2px 2px;
    border-radius: 7px;
  }

  .area-row:hover:not(.active) {
    background: var(--rail-hover);
  }

  .area-row.active {
    background: var(--card);
    box-shadow:
      0 1px 2px rgba(15, 23, 42, 0.06),
      inset 0 0 0 1px var(--rail-border);
  }

  .area-chevron {
    width: 20px;
    height: 22px;
    padding: 0;
    display: inline-grid;
    place-items: center;
    color: var(--muted-faint);
    border-radius: 5px;
    flex: none;
    transition: transform 0.14s ease, color 0.12s ease;
  }

  .area-chevron.collapsed {
    transform: rotate(-90deg);
  }

  .area-chevron:hover {
    color: var(--ink);
    background: transparent;
  }

  .area-nav-btn {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 3px 5px 3px 2px;
    font-size: 13.5px;
    font-weight: 560;
    color: var(--ink-soft);
  }

  .area-nav-btn:hover {
    background: transparent;
  }

  .area-nav-btn .label {
    flex: 1;
    min-width: 0;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .area-children {
    display: flex;
    flex-direction: column;
    gap: 1px;
    padding-left: 16px;
    margin-top: 1px;
  }

  .area-project-item {
    min-height: 28px;
    font-size: 13px;
  }

  .nav-trash-wrap {
    margin-top: auto;
    padding-top: 14px;
  }

  .trash-item {
    color: var(--muted);
    font-size: 13px;
  }

  .rail-sync-foot {
    padding: 4px 0;
    border-top: 1px solid var(--rail-border);
  }

  .rail-account-foot {
    padding: 4px 0;
    border-top: 1px solid var(--rail-border);
  }

  .sidebar-account-btn {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    min-height: 30px;
    padding: 4px 8px;
    border-radius: 7px;
    border: 1px solid transparent;
    background: transparent;
    color: var(--muted);
    font-size: 12.2px;
    font-weight: 540;
    text-align: left;
    cursor: pointer;
    transition: background 0.12s ease, color 0.12s ease;
  }

  .sidebar-account-btn:hover {
    background: var(--rail-hover);
    color: var(--ink);
  }

  .sidebar-account-btn:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: 1px;
  }

  .sidebar-account-btn.is-signed-in {
    color: var(--ink-soft);
  }

  .sidebar-account-btn.is-expired {
    color: var(--danger);
  }

  .sidebar-account-ico {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
  }

  .sidebar-account-text {
    display: flex;
    flex-direction: column;
    min-width: 0;
    flex: 1;
    line-height: 1.2;
  }

  .sidebar-account-label {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .sidebar-account-sub {
    font-size: 10.8px;
    font-weight: 450;
    color: var(--muted-faint);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .sidebar-account-btn.is-expired .sidebar-account-sub {
    color: var(--danger);
    opacity: 0.85;
  }

  .sidebar-account-dot {
    width: 6.5px;
    height: 6.5px;
    border-radius: 999px;
    background: var(--danger);
    flex: none;
  }

  .new-list-btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 12.5px;
    font-weight: 560;
    color: var(--muted);
    padding: 5px 8px;
    border-radius: 7px;
    white-space: nowrap;
  }

  .new-list-btn:hover {
    color: var(--ink);
    background: var(--rail-hover);
  }

  .drop-target-active {
    background: var(--accent-soft) !important;
    outline: 1.5px dashed var(--accent);
    outline-offset: -1px;
  }
</style>
