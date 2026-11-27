<script lang="ts">
  import Icon from '../../lib/icons/Icon.svelte';

  interface ShortcutGroup {
    title: string;
    items: ReadonlyArray<{ keys: string; description: string }>;
  }

  const SHORTCUT_GROUPS: readonly ShortcutGroup[] = [
    {
      title: 'Navigation & Search',
      items: [
        { keys: '⌘K / /', description: 'Open Command & Search Sheet' },
        { keys: 'Type anywhere', description: 'Instant Quick Find pre-seeded with typed character' },
        { keys: 'Tab / ← →', description: 'Switch Command Sheet scope tabs' },
        { keys: '1 – 6', description: 'Switch Inbox, Today, Upcoming, Anytime, Someday, Logbook' },
        { keys: '?', description: 'Open this Keyboard Shortcuts reference' },
      ],
    },
    {
      title: 'Task Editing & Scheduling',
      items: [
        { keys: '↑ / ↓', description: 'Move focus between task rows' },
        { keys: 'Enter', description: 'Expand selected task inline' },
        { keys: 'Space', description: 'Toggle task completion' },
        { keys: 'S', description: 'Schedule quick capture preset' },
        { keys: '⌥1 – ⌥6', description: 'Toggle quick-key tags on active task or filter globally' },
        { keys: '⇧⌘Y', description: 'Log completed items to Logbook' },
      ],
    },
    {
      title: 'Multi-Select & Batch Dock',
      items: [
        { keys: 'Shift + Click', description: 'Select contiguous range of tasks' },
        { keys: '⌘ / Ctrl + Click', description: 'Toggle individual task in selection' },
        { keys: '⌘A', description: 'Select all visible tasks in current view' },
        { keys: 'Esc', description: 'Clear selection or dismiss top floating surface' },
        { keys: '⌘Z', description: 'Undo last edit or entire batch operation in one step' },
      ],
    },
    {
      title: 'Workspace & Appearance',
      items: [
        { keys: 'F', description: 'Toggle Focus Mode (collapse / restore sidebar)' },
        { keys: 'T', description: 'Switch between Calm Paper and Graphite Dark' },
      ],
    },
  ];

  interface Props {
    backLabel?: string;
    onBack: () => void;
  }

  let { backLabel = 'Back', onBack }: Props = $props();
</script>

<section class="shortcuts-hub" data-testid="shortcuts-hub" aria-label="Keyboard Shortcuts">
  <div class="hub-top">
    <button
      type="button"
      class="back-btn"
      data-testid="shortcuts-back"
      onclick={onBack}
    >
      ← {backLabel}
    </button>
  </div>

  <header class="page-head">
    <div class="title-row">
      <h1>
        <span class="head-ico">
          <Icon name="help" size={22} />
        </span>
        <span>Keyboard Shortcuts</span>
      </h1>
    </div>
    <p class="head-sub">Calm keyboard-first navigation across every list, command, and batch action.</p>
  </header>

  <div class="hub-grid">
    {#each SHORTCUT_GROUPS as group (group.title)}
      <section class="hub-card" aria-label={group.title}>
        <h2 class="hub-card-title">{group.title}</h2>
        <dl class="shortcut-dl">
          {#each group.items as item (item.keys)}
            <div class="shortcut-pair">
              <dt><kbd>{item.keys}</kbd></dt>
              <dd>{item.description}</dd>
            </div>
          {/each}
        </dl>
      </section>
    {/each}
  </div>
</section>

<style>
  .shortcuts-hub {
    display: flex;
    flex-direction: column;
    gap: 14px;
  }

  .hub-top {
    display: flex;
    align-items: center;
  }

  .back-btn {
    font-size: 12.5px;
    font-weight: 560;
    color: var(--muted);
    padding: 4px 10px;
    border-radius: 7px;
  }

  .back-btn:hover {
    color: var(--ink);
    background: var(--row-hover);
  }

  .head-ico {
    display: inline-flex;
    align-items: center;
    color: var(--accent);
  }

  .hub-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(290px, 1fr));
    gap: 14px;
  }

  .hub-card {
    background: var(--card);
    border: 1px solid var(--card-border);
    border-radius: 12px;
    padding: 14px 16px;
  }

  .hub-card-title {
    margin: 0 0 10px;
    font-size: 12px;
    font-weight: 680;
    letter-spacing: 0.04em;
    text-transform: uppercase;
    color: var(--muted);
  }

  .shortcut-dl {
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .shortcut-pair {
    display: grid;
    grid-template-columns: minmax(108px, auto) minmax(0, 1fr);
    align-items: baseline;
    gap: 10px;
    font-size: 13px;
  }

  .shortcut-pair dt {
    margin: 0;
  }

  .shortcut-pair dd {
    margin: 0;
    color: var(--ink-soft);
    line-height: 1.4;
  }

  .shortcut-pair kbd {
    display: inline-block;
    font-family: inherit;
    font-size: 11.5px;
    font-weight: 600;
    color: var(--ink);
    background: var(--input);
    border: 1px solid var(--line);
    border-radius: 6px;
    padding: 2px 7px;
    white-space: nowrap;
  }
</style>
