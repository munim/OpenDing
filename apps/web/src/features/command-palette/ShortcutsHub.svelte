<script lang="ts">
  import Icon from '../../lib/icons/Icon.svelte';
  import {
    buildShortcutHubGroups,
    getActiveShortcutMap,
    isDesktopRuntime,
  } from '../../lib/keyboard/desktop-map';
  import Button from '../../lib/ui/Button.svelte';
  import { createFocusTrap } from '../../lib/ui/focusTrap';
  import { getSurfaceStackSize } from '../../lib/ui/surfaceStack';

  interface Props {
    backLabel?: string;
    onBack: () => void;
    /** Optional runtime override for deterministic rendering/tests; auto-detects Tauri by default */
    isDesktop?: boolean;
    /** Optional platform override for keycap glyphs (macOS symbols vs Ctrl/Alt/Shift) */
    isMac?: boolean;
  }

  let { backLabel = 'Back', onBack, isDesktop, isMac }: Props = $props();

  const activeDesktop = $derived(isDesktopRuntime(isDesktop));
  const activeMap = $derived(getActiveShortcutMap(activeDesktop));
  const shortcutGroups = $derived(buildShortcutHubGroups(activeDesktop, isMac));

  // This is an inline view: keep pointer navigation available and let overlays take focus.
  const trapShortcuts = createFocusTrap(() =>
    getSurfaceStackSize() === 0 && !document.querySelector('[data-testid="mobile-lists-drawer"]'),
  );
</script>

<section
  class="shortcuts-hub"
  data-testid="shortcuts-hub"
  data-shortcut-mode={activeMap.mode}
  aria-label="Keyboard Shortcuts"
  use:trapShortcuts={{ active: true, tabOnly: true }}
>
  <div class="hub-top">
    <Button variant="ghost" size="sm" class="back-btn" data-testid="shortcuts-back" onclick={onBack}>
      ← {backLabel}
    </Button>
    <span class="mode-badge" data-testid="shortcuts-mode-badge">{activeMap.label}</span>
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
    <p class="head-sub">
      {#if activeDesktop}
        Desktop-native conflict-free keyboard map active in OpenDing Desktop.
      {:else}
        Calm browser-safe keyboard-first navigation across every list, command, and batch action.
      {/if}
    </p>
  </header>

  <div class="hub-grid">
    {#each shortcutGroups as group (group.id)}
      <section class="hub-card" aria-label={group.title}>
        <h2 class="hub-card-title">{group.title}</h2>
        <dl class="shortcut-dl">
          {#each group.items as item (item.id)}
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
    justify-content: space-between;
    gap: 10px;
  }

  .mode-badge {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--accent);
    background: var(--input);
    border: 1px solid var(--line);
    border-radius: 999px;
    padding: 2px 9px;
  }

  .hub-top :global(.back-btn) {
    min-height: 0;
    padding: 4px 10px;
    border: 0;
    color: var(--muted);
    font-size: 12.5px;
    font-weight: 560;
  }

  .hub-top :global(.back-btn:hover) {
    color: var(--ink);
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
