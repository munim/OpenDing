<script lang="ts">
  import { onMount } from 'svelte';
  import {
    createEngineClient,
    type EngineClient,
    type Task as EngineTask,
    type ViewCounts,
  } from './lib/engine';
  import Icon from './lib/icons/Icon.svelte';
  import type { IconName } from './lib/icons/icons';
  import { createKeyboardRouter } from './lib/keyboard/router';
  import FloatingSurface from './lib/ui/FloatingSurface.svelte';
  import ProgressPie from './lib/ui/ProgressPie.svelte';
  import Toast from './lib/ui/Toast.svelte';
  import { theme } from './lib/ui/theme.svelte';
  import { toast } from './lib/ui/toastStore.svelte';

  type ViewId = 'inbox' | 'today' | 'upcoming' | 'anytime' | 'someday' | 'logbook' | 'trash';

  interface NavItem {
    id: ViewId;
    label: string;
    icon: IconName;
    count?: number;
  }

  interface SampleProject {
    id: string;
    name: string;
    progress: number;
  }

  interface SampleTask {
    id: string;
    title: string;
    completed: boolean;
    view: ViewId;
    evening?: boolean;
    deadline?: string;
    duration?: string;
    repeat?: string;
    checklist?: string;
    hasNotes?: boolean;
    hasAttachment?: boolean;
    tag?: string;
  }

  const NAV_PRIMARY: readonly NavItem[] = [
    { id: 'inbox', label: 'Inbox', icon: 'inbox', count: 2 },
    { id: 'today', label: 'Today', icon: 'star', count: 3 },
    { id: 'upcoming', label: 'Upcoming', icon: 'calendar' },
    { id: 'anytime', label: 'Anytime', icon: 'layers' },
    { id: 'someday', label: 'Someday', icon: 'archive-box' },
  ];

  const NAV_SECONDARY: readonly NavItem[] = [
    { id: 'logbook', label: 'Logbook', icon: 'check-circle' },
    { id: 'trash', label: 'Trash', icon: 'trash' },
  ];

  const PROJECTS: readonly SampleProject[] = [
    { id: 'p-shell', name: 'Web Foundation', progress: 0.5 },
    { id: 'p-sync', name: 'Local-First Engine', progress: 0 },
    { id: 'p-tokens', name: 'Design Tokens', progress: 1 },
  ];

  let activeView = $state<ViewId>('today');
  let focusMode = $state(false);
  let drawerOpen = $state(false);
  let scrolled = $state(false);
  let quickFindQuery = $state('');

  let quickFindOpen = $state(false);
  let optionsOpen = $state(false);
  let nestedThemeOpen = $state(false);
  let scheduleOpen = $state(false);

  let quickFindAnchor = $state<HTMLElement | null>(null);
  let optionsAnchor = $state<HTMLElement | null>(null);
  let nestedThemeAnchor = $state<HTMLButtonElement | null>(null);
  let scheduleAnchor = $state<HTMLElement | null>(null);
  let captureInputEl = $state<HTMLInputElement | null>(null);

  let engineClient: EngineClient | null = null;
  let engineReady = $state(false);
  let engineError = $state<string | null>(null);
  let captureTitle = $state('');
  let captureBusy = $state(false);
  let engineTasks = $state<EngineTask[]>([]);
  let engineCounts = $state<ViewCounts>({
    inbox: 0,
    today: 0,
    upcoming: 0,
    anytime: 0,
    someday: 0,
    logbook: 0,
    trash: 0,
  });

  let tasks = $state<SampleTask[]>([
    {
      id: 't-1',
      title: 'Calibrate Calm Paper and Graphite Dark surface contrast',
      completed: false,
      view: 'today',
      deadline: 'Today',
      duration: '25m',
      checklist: '2/3',
      hasNotes: true,
      tag: 'design',
    },
    {
      id: 't-2',
      title: 'Verify flush-left spine alignment across desktop and 390px phone',
      completed: false,
      view: 'today',
      duration: '15m',
      repeat: 'Weekly',
      hasAttachment: true,
      tag: 'ui',
    },
    {
      id: 't-3',
      title: 'Review keyboard router input suppression rules',
      completed: false,
      view: 'today',
      evening: true,
      hasNotes: true,
      tag: 'shortcuts',
    },
    {
      id: 't-4',
      title: 'Draft local IndexedDB migration plan',
      completed: false,
      view: 'inbox',
      hasNotes: true,
    },
    {
      id: 't-5',
      title: 'Audit reduced-motion transitions on bottom sheets',
      completed: true,
      view: 'inbox',
    },
  ]);

  const activeNav = $derived(
    [...NAV_PRIMARY, ...NAV_SECONDARY].find((item) => item.id === activeView) ?? NAV_PRIMARY[1],
  );

  const dayTasks = $derived(tasks.filter((task) => !task.evening));
  const eveningTasks = $derived(tasks.filter((task) => task.evening));
  const completedCount = $derived(tasks.filter((task) => task.completed).length);
  const progressRatio = $derived(tasks.length > 0 ? completedCount / tasks.length : 0);

  function selectView(view: ViewId): void {
    activeView = view;
    drawerOpen = false;
    void refreshEngineView(view);
  }

  async function refreshEngineView(view: ViewId = activeView): Promise<void> {
    if (!engineClient || !engineReady) return;
    const snapshot = await engineClient.queryView({ view });
    engineTasks = snapshot.tasks;
    engineCounts = snapshot.counts;
  }

  function focusQuickCapture(): void {
    captureInputEl?.focus();
  }

  async function handleQuickCapture(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    const raw = captureTitle.trim();
    if (!raw || !engineClient || !engineReady || captureBusy) return;

    captureBusy = true;
    try {
      const parsed = await engineClient.parseQuickEntry(raw);
      const taskId = crypto.randomUUID();
      const title = parsed.title.trim() || raw;

      await engineClient.dispatch({
        type: 'create_task',
        task_id: taskId,
        title,
        notes: '',
        processing: 'inbox',
        parent: null,
        deadline: parsed.deadline,
        effort_minutes: parsed.effort_minutes,
        assignee_id: null,
        source_url: null,
        tag_ids: [],
      });

      if (parsed.planning !== null) {
        await engineClient.dispatch({
          type: 'assign_personal_plan',
          user_id: engineClient.getUserId(),
          task_id: taskId,
          planning: parsed.planning,
          evening_intent: parsed.evening_intent,
          today_order: 'unchanged',
        });
      }

      captureTitle = '';
      if (parsed.planning === null && activeView !== 'inbox') {
        activeView = 'inbox';
      }
      await refreshEngineView(activeView);
      toast.show(`Captured "${title}"`);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      engineError = msg;
      toast.show(`Save failed: ${msg}`);
    } finally {
      captureBusy = false;
    }
  }

  async function toggleEngineTask(task: EngineTask): Promise<void> {
    if (!engineClient || !engineReady) return;
    const isCompleted = task.lifecycle.status === 'completed';
    try {
      if (isCompleted) {
        await engineClient.dispatch({ type: 'reopen_task', task_id: task.id });
      } else {
        await engineClient.dispatch({
          type: 'complete_task',
          task_id: task.id,
          completed_by: engineClient.getUserId(),
        });
      }
      await refreshEngineView(activeView);
      toast.show(isCompleted ? `Reopened "${task.title}"` : `Completed "${task.title}"`);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      toast.show(`Update failed: ${msg}`);
    }
  }

  function navBadgeCount(item: NavItem): number | undefined {
    if (engineReady) {
      const live = engineCounts[item.id];
      if (live > 0) return live;
    }
    return item.count;
  }

  function toggleFocusMode(): void {
    focusMode = !focusMode;
    toast.show(focusMode ? 'Focus Mode enabled' : 'Sidebar restored');
  }

  function toggleThemeMode(): void {
    const next = theme.toggle();
    toast.show(next === 'graphite' ? 'Switched to Graphite Dark' : 'Switched to Calm Paper');
  }

  function toggleTask(id: string): void {
    const task = tasks.find((item) => item.id === id);
    if (!task) return;
    task.completed = !task.completed;
    toast.show(task.completed ? `Completed "${task.title}"` : `Reopened "${task.title}"`, {
      action: {
        label: 'Undo',
        onClick: () => {
          task.completed = !task.completed;
        },
      },
    });
  }

  function handleScroll(event: Event): void {
    const el = event.currentTarget as HTMLDivElement | null;
    scrolled = (el?.scrollTop ?? 0) > 8;
  }

  function closeOptions(): void {
    optionsOpen = false;
    nestedThemeOpen = false;
  }

  function toggleQuickFind(trigger: HTMLElement | null = null): void {
    if (quickFindOpen && (trigger === null || quickFindAnchor === trigger)) {
      quickFindOpen = false;
      return;
    }
    quickFindAnchor = trigger;
    quickFindOpen = true;
  }

  function toggleOptions(trigger: HTMLElement | null = null): void {
    if (optionsOpen && (trigger === null || optionsAnchor === trigger)) {
      closeOptions();
      return;
    }
    optionsAnchor = trigger;
    optionsOpen = true;
  }

  function toggleSchedule(trigger: HTMLElement | null = null): void {
    if (scheduleOpen && (trigger === null || scheduleAnchor === trigger)) {
      scheduleOpen = false;
      return;
    }
    scheduleAnchor = trigger;
    scheduleOpen = true;
  }

  $effect(() => {
    if (!optionsOpen && nestedThemeOpen) {
      nestedThemeOpen = false;
    }
  });

  onMount(() => {
    const router = createKeyboardRouter();

    router.register({
      id: 'toggle-focus',
      keys: 'f',
      handler: () => toggleFocusMode(),
    });

    router.register({
      id: 'toggle-theme',
      keys: 't',
      handler: () => toggleThemeMode(),
    });

    router.register({
      id: 'quick-find',
      keys: ['Mod+k', '/'],
      handler: () => toggleQuickFind(),
    });

    router.register({
      id: 'open-schedule',
      keys: 's',
      handler: () => toggleSchedule(),
    });

    const detach = router.attach(window);

    let disposed = false;
    let unsubscribeEngine: (() => void) | null = null;
    const client = createEngineClient();
    engineClient = client;

    void (async () => {
      try {
        await client.init();
        if (disposed) {
          await client.close();
          return;
        }
        engineReady = true;
        engineError = null;
        unsubscribeEngine = client.subscribe(() => {
          void refreshEngineView(activeView);
        });
        await refreshEngineView(activeView);
      } catch (err) {
        if (!disposed) {
          engineError = err instanceof Error ? err.message : String(err);
        }
      }
    })();

    return () => {
      disposed = true;
      detach();
      unsubscribeEngine?.();
      void client.close();
      engineClient = null;
    };
  });
</script>

<div
  class="shell"
  class:focus-mode={focusMode}
  class:drawer-open={drawerOpen}
  data-testid="shell"
  data-engine-ready={engineReady ? 'true' : 'false'}
>
  <button
    type="button"
    class="drawer-backdrop"
    aria-label="Close navigation drawer"
    onclick={() => (drawerOpen = false)}
  ></button>

  <aside aria-label="OpenDing navigation">
    <div class="rail-top">
      <button
        type="button"
        class="qf-pill"
        data-testid="quick-find-trigger"
        onclick={(event) => toggleQuickFind(event.currentTarget)}
      >
        <Icon name="search" size={16} />
        <span>Quick Find</span>
        <kbd>⌘K</kbd>
      </button>
      <button
        type="button"
        class="icon-btn"
        aria-label="Account"
        title="OpenDing workspace"
        onclick={() => toast.show('Local-first OpenDing workspace ready')}
      >
        <Icon name="user" size={16} />
      </button>
    </div>

    <nav aria-label="Smart lists">
      {#each NAV_PRIMARY as item (item.id)}
        <button
          type="button"
          class="nav-item"
          class:active={activeView === item.id}
          data-testid={`nav-${item.id}`}
          onclick={() => selectView(item.id)}
        >
          <Icon name={item.icon} size={17} />
          <span class="label">{item.label}</span>
          {#if navBadgeCount(item) !== undefined}
            <span class="nav-count">{navBadgeCount(item)}</span>
          {/if}
        </button>
      {/each}

      <div class="nav-gap"></div>

      {#each NAV_SECONDARY as item (item.id)}
        <button
          type="button"
          class="nav-item"
          class:active={activeView === item.id}
          data-testid={`nav-${item.id}`}
          onclick={() => selectView(item.id)}
        >
          <Icon name={item.icon} size={17} />
          <span class="label">{item.label}</span>
        </button>
      {/each}

      <div class="nav-gap"></div>
      <div class="nav-section-label">Projects</div>

      {#each PROJECTS as project (project.id)}
        <button
          type="button"
          class="nav-item"
          onclick={() => toast.show(`${project.name}: ${Math.round(project.progress * 100)}% complete`)}
        >
          <ProgressPie value={project.progress} size={17} />
          <span class="label">{project.name}</span>
          <span class="nav-count">{Math.round(project.progress * 100)}%</span>
        </button>
      {/each}
    </nav>

    <div class="rail-foot">
      <button
        type="button"
        class="icon-btn"
        data-testid="theme-toggle"
        title={theme.resolved === 'graphite' ? 'Switch to Calm Paper (T)' : 'Switch to Graphite Dark (T)'}
        aria-label="Toggle theme"
        onclick={toggleThemeMode}
      >
        <Icon name={theme.resolved === 'graphite' ? 'sun' : 'moon-theme'} size={17} />
      </button>

      <div class="rail-foot-right">
        <button
          type="button"
          class="icon-btn"
          aria-label="Share"
          title="Share workspace"
          onclick={() => toast.show('Export and sync arrive in upcoming milestones')}
        >
          <Icon name="share" size={16} />
        </button>
        <button
          type="button"
          class="icon-btn"
          aria-label="Keyboard shortcuts"
          title="Keyboard shortcuts"
          onclick={() => toast.show('Shortcuts: F Focus, T Theme, S Schedule, / Quick Find')}
        >
          <Icon name="help" size={16} />
        </button>
        <button
          type="button"
          class="icon-btn"
          data-testid="prefs-trigger"
          aria-label="Preferences"
          title="Preferences"
          onclick={(event) => toggleOptions(event.currentTarget)}
        >
          <Icon name="sliders" size={16} />
        </button>
      </div>
    </div>
  </aside>

  <main>
    <header class="canvas-top" class:is-scrolled={scrolled}>
      <button
        type="button"
        class="icon-btn mobile-menu"
        data-testid="mobile-menu"
        aria-label="Open navigation menu"
        onclick={() => (drawerOpen = true)}
      >
        <Icon name="menu" size={18} />
      </button>

      <span class="mob-top-title mobile-only-inline">{activeNav.label}</span>

      <button
        type="button"
        class="mob-top-btn mobile-only-inline"
        aria-label="Quick Find"
        onclick={(event) => toggleQuickFind(event.currentTarget)}
      >
        <Icon name="search" size={17} />
      </button>

      <button
        type="button"
        class="mob-top-btn mobile-only-inline"
        aria-label="Toggle theme"
        onclick={toggleThemeMode}
      >
        <Icon name={theme.resolved === 'graphite' ? 'sun' : 'moon-theme'} size={17} />
      </button>

      <button
        type="button"
        class="mob-top-btn mobile-only-inline"
        data-testid="mob-more-btn"
        aria-label="View options"
        onclick={(event) => toggleOptions(event.currentTarget)}
      >
        <Icon name="more-dots" size={17} />
      </button>

      <button
        type="button"
        class="focus-pill"
        class:active={focusMode}
        data-testid="focus-toggle"
        title="Toggle Focus Mode (F)"
        onclick={toggleFocusMode}
      >
        <Icon name="sidebar" size={16} />
        <span>Focus</span>
      </button>

      <button
        type="button"
        class="focus-pill"
        data-testid="quick-entry-trigger"
        title="Quick Entry"
        onclick={focusQuickCapture}
      >
        <Icon name="bolt" size={16} />
        <span>Quick Entry</span>
      </button>

      <span class="top-spacer"></span>

      <button
        type="button"
        class="focus-pill"
        data-testid="topbar-theme-pill"
        onclick={toggleThemeMode}
      >
        <Icon name={theme.resolved === 'graphite' ? 'moon-theme' : 'sun'} size={16} />
        <span>{theme.resolved === 'graphite' ? 'Graphite Dark' : 'Calm Paper'}</span>
      </button>
    </header>

    <div class="scroll-zone" onscroll={handleScroll}>
      <div class="sheet" data-testid="workspace-sheet">
        <div class="page-head">
          <div class="title-row">
            <h1>
              <Icon name={activeNav.icon} size={22} />
              <span>{activeNav.label}</span>
            </h1>
            <ProgressPie
              value={progressRatio}
              size={20}
              label={`${Math.round(progressRatio * 100)}% completed`}
            />
          </div>
          <p class="head-sub">OpenDing v62 foundation shell — flush-left spine rhythm</p>
        </div>

        <div class="action-bar">
          <button
            type="button"
            class="meta-pill"
            data-testid="schedule-popover-trigger"
            onclick={(event) => toggleSchedule(event.currentTarget)}
          >
            <Icon name="calendar" size={15} />
            <span>Schedule</span>
          </button>

          <button
            type="button"
            class="meta-pill"
            data-testid="surface-options-trigger"
            onclick={(event) => toggleOptions(event.currentTarget)}
          >
            <Icon name="sliders" size={15} />
            <span>Appearance</span>
          </button>

          <button
            type="button"
            class="meta-pill"
            onclick={() => toast.show('Filtered by monochrome tags')}
          >
            <Icon name="tag" size={15} />
            <span>Tags</span>
          </button>
        </div>

        <form class="quick-capture" onsubmit={handleQuickCapture} aria-label="Quick capture to Inbox">
          <input
            bind:this={captureInputEl}
            type="text"
            class="quick-capture-input"
            data-testid="quick-capture-input"
            placeholder="Add a task to Inbox..."
            bind:value={captureTitle}
            disabled={!engineReady || captureBusy}
            aria-label="New task title"
          />
          <button
            type="submit"
            class="meta-pill quick-capture-submit"
            data-testid="quick-capture-submit"
            disabled={!engineReady || captureBusy || !captureTitle.trim()}
          >
            <Icon name="plus" size={14} />
            <span>Add</span>
          </button>
        </form>

        {#if engineError}
          <p class="engine-error" role="alert" data-testid="engine-error">{engineError}</p>
        {/if}

        <section class="spine-section" aria-label="Tasks">
          <div class="spine-head">
            <span>Focus Queue</span>
            <span>{completedCount}/{tasks.length + engineTasks.length}</span>
          </div>

          <ul class="spine-list" data-testid="task-list">
            {#each engineTasks as task (task.id)}
              {@const isDone = task.lifecycle.status === 'completed'}
              <li class="spine-row" class:completed={isDone} data-testid="engine-task-row">
                <div class="spine-check">
                  <button
                    type="button"
                    class="chk"
                    class:checked={isDone}
                    aria-pressed={isDone}
                    aria-label={isDone ? `Mark "${task.title}" incomplete` : `Complete "${task.title}"`}
                    onclick={() => void toggleEngineTask(task)}
                  >
                    {#if isDone}
                      <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                        <path d="m2.5 6.2 2.3 2.3 4.7-5" />
                      </svg>
                    {/if}
                  </button>
                </div>

                <div class="spine-content">
                  <span class="spine-title">{task.title}</span>
                  <div class="spine-meta">
                    {#if task.deadline}
                      <span class="spine-meta-item">
                        <Icon name="flag" size={13} />
                        <span>{task.deadline}</span>
                      </span>
                    {/if}
                    {#if task.effort_minutes}
                      <span class="spine-meta-item">
                        <Icon name="clock" size={13} />
                        <span>{task.effort_minutes}m</span>
                      </span>
                    {/if}
                  </div>
                </div>

                <div class="spine-trailing"></div>
              </li>
            {/each}

            {#each dayTasks as task (task.id)}
              <li class="spine-row" class:completed={task.completed}>
                <div class="spine-check">
                  <button
                    type="button"
                    class="chk"
                    class:checked={task.completed}
                    aria-pressed={task.completed}
                    aria-label={task.completed ? `Mark "${task.title}" incomplete` : `Complete "${task.title}"`}
                    onclick={() => toggleTask(task.id)}
                  >
                    {#if task.completed}
                      <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                        <path d="m2.5 6.2 2.3 2.3 4.7-5" />
                      </svg>
                    {/if}
                  </button>
                </div>

                <div class="spine-content">
                  <span class="spine-title">{task.title}</span>
                  <div class="spine-meta">
                    {#if task.deadline}
                      <span class="spine-meta-item">
                        <Icon name="flag" size={13} />
                        <span>{task.deadline}</span>
                      </span>
                    {/if}
                    {#if task.duration}
                      <span class="spine-meta-item">
                        <Icon name="clock" size={13} />
                        <span>{task.duration}</span>
                      </span>
                    {/if}
                    {#if task.repeat}
                      <span class="spine-meta-item">
                        <Icon name="repeat" size={13} />
                        <span>{task.repeat}</span>
                      </span>
                    {/if}
                    {#if task.checklist}
                      <span class="spine-meta-item">
                        <Icon name="checklist" size={13} />
                        <span>{task.checklist}</span>
                      </span>
                    {/if}
                    {#if task.hasNotes}
                      <span class="spine-meta-item" title="Has notes">
                        <Icon name="notes" size={13} />
                      </span>
                    {/if}
                    {#if task.hasAttachment}
                      <span class="spine-meta-item" title="Has attachment">
                        <Icon name="paperclip" size={13} />
                      </span>
                    {/if}
                    {#if task.tag}
                      <span class="spine-meta-item">
                        <Icon name="tag" size={13} />
                        <span>{task.tag}</span>
                      </span>
                    {/if}
                  </div>
                </div>

                <div class="spine-trailing">
                  <button
                    type="button"
                    class="icon-btn"
                    aria-label={`More actions for ${task.title}`}
                    onclick={(event) => toggleSchedule(event.currentTarget)}
                  >
                    <Icon name="more-dots" size={15} />
                  </button>
                </div>
              </li>
            {/each}
          </ul>
        </section>

        <section class="spine-section evening-panel" aria-label="This Evening">
          <div class="spine-head evening-head">
            <span class="evening-label">
              <Icon name="moon" size={15} />
              <span>This Evening</span>
            </span>
          </div>

          <ul class="spine-list">
            {#each eveningTasks as task (task.id)}
              <li class="spine-row" class:completed={task.completed}>
                <div class="spine-check">
                  <button
                    type="button"
                    class="chk"
                    class:checked={task.completed}
                    aria-pressed={task.completed}
                    aria-label={task.completed ? `Mark "${task.title}" incomplete` : `Complete "${task.title}"`}
                    onclick={() => toggleTask(task.id)}
                  >
                    {#if task.completed}
                      <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                        <path d="m2.5 6.2 2.3 2.3 4.7-5" />
                      </svg>
                    {/if}
                  </button>
                </div>

                <div class="spine-content">
                  <span class="spine-title">{task.title}</span>
                  <div class="spine-meta">
                    {#if task.hasNotes}
                      <span class="spine-meta-item">
                        <Icon name="notes" size={13} />
                        <span>Notes</span>
                      </span>
                    {/if}
                    {#if task.tag}
                      <span class="spine-meta-item">
                        <Icon name="tag" size={13} />
                        <span>{task.tag}</span>
                      </span>
                    {/if}
                  </div>
                </div>

                <div class="spine-trailing"></div>
              </li>
            {/each}
          </ul>
        </section>
      </div>
    </div>

    <div class="dock-wrap">
      <div class="dock" role="toolbar" aria-label="Quick actions">
        <button type="button" onclick={focusQuickCapture}>
          <Icon name="plus" size={16} />
          <span>New</span>
        </button>
        <span class="dock-sep"></span>
        <button type="button" onclick={(event) => toggleSchedule(event.currentTarget)}>
          <Icon name="star" size={16} />
          <span>When</span>
        </button>
        <button type="button" onclick={() => toast.show('Moved to This Evening')}>
          <Icon name="moon" size={16} />
          <span>Evening</span>
        </button>
        <button type="button" onclick={() => toast.show('Move to Project or Area')}>
          <Icon name="folder" size={16} />
          <span>Move</span>
        </button>
        <span class="dock-sep"></span>
        <button type="button" onclick={() => toast.show('Undo stack ready')}>
          <Icon name="undo" size={16} />
          <span>Undo</span>
        </button>
      </div>
    </div>

    <nav class="mobile-tabbar" data-testid="mobile-tabbar" aria-label="Mobile navigation">
      <button
        type="button"
        class="mtab-btn"
        class:active={activeView === 'inbox'}
        data-testid="mtab-inbox"
        onclick={() => selectView('inbox')}
      >
        <Icon name="inbox" size={20} />
        <span>Inbox</span>
        <span class="mtab-badge">2</span>
      </button>

      <button
        type="button"
        class="mtab-btn"
        class:active={activeView === 'today'}
        data-testid="mtab-today"
        onclick={() => selectView('today')}
      >
        <Icon name="star" size={20} />
        <span>Today</span>
      </button>

      <button
        type="button"
        class="mtab-add-btn"
        data-testid="mtab-add"
        aria-label="New task"
        onclick={focusQuickCapture}
      >
        <Icon name="plus" size={20} strokeWidth={1.8} />
      </button>

      <button
        type="button"
        class="mtab-btn"
        class:active={activeView === 'upcoming'}
        data-testid="mtab-upcoming"
        onclick={() => selectView('upcoming')}
      >
        <Icon name="calendar" size={20} />
        <span>Upcoming</span>
      </button>

      <button
        type="button"
        class="mtab-btn"
        data-testid="mtab-lists"
        onclick={() => (drawerOpen = true)}
      >
        <Icon name="menu" size={20} />
        <span>Lists</span>
      </button>
    </nav>
  </main>
</div>

<FloatingSurface
  bind:open={quickFindOpen}
  anchor={quickFindAnchor}
  label="Quick Find"
  mobileTitle="Quick Find"
  testId="quick-find-surface"
>
  <div class="surface-stack">
    <input
      type="search"
      placeholder="Jump to a list or task..."
      bind:value={quickFindQuery}
      aria-label="Quick Find query"
    />
    <button
      type="button"
      class="surface-action-row"
      onclick={() => {
        selectView('today');
        quickFindOpen = false;
      }}
    >
      <span class="surface-action-lead">
        <Icon name="star" size={16} />
        <span>Today</span>
      </span>
    </button>
    <button
      type="button"
      class="surface-action-row"
      onclick={() => {
        selectView('inbox');
        quickFindOpen = false;
      }}
    >
      <span class="surface-action-lead">
        <Icon name="inbox" size={16} />
        <span>Inbox</span>
      </span>
    </button>
  </div>
</FloatingSurface>

<FloatingSurface
  bind:open={scheduleOpen}
  anchor={scheduleAnchor}
  label="Schedule task"
  mobileTitle="When"
  testId="schedule-surface"
>
  <div class="surface-stack">
    <button
      type="button"
      class="surface-action-row"
      onclick={() => {
        scheduleOpen = false;
        toast.show('Scheduled for Today');
      }}
    >
      <span class="surface-action-lead">
        <Icon name="star" size={16} />
        <span>Today</span>
      </span>
    </button>
    <button
      type="button"
      class="surface-action-row"
      onclick={() => {
        scheduleOpen = false;
        toast.show('Scheduled for This Evening');
      }}
    >
      <span class="surface-action-lead">
        <Icon name="moon" size={16} />
        <span>This Evening</span>
      </span>
    </button>
    <button
      type="button"
      class="surface-action-row"
      onclick={() => {
        scheduleOpen = false;
        toast.show('Deferred to Someday');
      }}
    >
      <span class="surface-action-lead">
        <Icon name="archive-box" size={16} />
        <span>Someday</span>
      </span>
    </button>
  </div>
</FloatingSurface>

<FloatingSurface
  bind:open={optionsOpen}
  anchor={optionsAnchor}
  align="end"
  label="Appearance preferences"
  mobileTitle="Appearance"
  testId="options-surface"
  onClose={closeOptions}
>
  <div class="surface-stack">
    <button
      bind:this={nestedThemeAnchor}
      type="button"
      class="surface-action-row"
      data-testid="nested-theme-trigger"
      onclick={() => (nestedThemeOpen = !nestedThemeOpen)}
    >
      <span class="surface-action-lead">
        <Icon name={theme.resolved === 'graphite' ? 'moon-theme' : 'sun'} size={16} />
        <span>Theme ({theme.mode})</span>
      </span>
      <Icon name="more-dots" size={15} />
    </button>
    <button
      type="button"
      class="surface-action-row"
      onclick={() => {
        toggleFocusMode();
        closeOptions();
      }}
    >
      <span class="surface-action-lead">
        <Icon name="sidebar" size={16} />
        <span>{focusMode ? 'Show Sidebar' : 'Focus Mode'}</span>
      </span>
    </button>
  </div>
</FloatingSurface>

<FloatingSurface
  bind:open={nestedThemeOpen}
  anchor={nestedThemeAnchor}
  label="Select theme"
  mobileTitle="Theme"
  testId="nested-theme-surface"
>
  <div class="surface-stack">
    <button
      type="button"
      class="surface-action-row"
      data-testid="theme-option-paper"
      onclick={() => {
        theme.setMode('paper');
        nestedThemeOpen = false;
        toast.show('Calm Paper selected');
      }}
    >
      <span class="surface-action-lead">
        <Icon name="sun" size={16} />
        <span>Calm Paper</span>
      </span>
    </button>
    <button
      type="button"
      class="surface-action-row"
      data-testid="theme-option-graphite"
      onclick={() => {
        theme.setMode('graphite');
        nestedThemeOpen = false;
        toast.show('Graphite Dark selected');
      }}
    >
      <span class="surface-action-lead">
        <Icon name="moon-theme" size={16} />
        <span>Graphite Dark</span>
      </span>
    </button>
    <button
      type="button"
      class="surface-action-row"
      data-testid="theme-option-system"
      onclick={() => {
        theme.setMode('system');
        nestedThemeOpen = false;
        toast.show('Following system appearance');
      }}
    >
      <span class="surface-action-lead">
        <Icon name="sliders" size={16} />
        <span>System</span>
      </span>
    </button>
  </div>
</FloatingSurface>

<Toast />

<style>
  .action-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    margin-bottom: 12px;
  }

  .evening-panel {
    padding: 12px 14px;
    border-radius: 12px;
    background: var(--twilight-bg);
    border: 1px solid var(--twilight-border);
  }

  .evening-head {
    color: var(--moon);
    border-bottom-color: var(--twilight-border);
  }

  .evening-label {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }

  .surface-stack {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .quick-capture {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    min-width: 0;
    margin-bottom: 14px;
  }

  .quick-capture-input {
    flex: 1 1 auto;
    min-width: 0;
    height: 36px;
    padding: 0 12px;
    border-radius: 10px;
    border: 1px solid var(--line);
    background: var(--pill-bg);
    color: var(--ink);
    font: inherit;
    font-size: 14px;
  }

  .quick-capture-input::placeholder {
    color: var(--ink-3);
  }

  .quick-capture-submit {
    flex: 0 0 auto;
  }

  .engine-error {
    margin: 0 0 12px;
    font-size: 13px;
    color: var(--danger, #c43d3d);
  }
</style>
