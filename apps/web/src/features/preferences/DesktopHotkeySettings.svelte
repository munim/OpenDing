<script lang="ts" module>
  export type HotkeySlot = 'quick_entry' | 'quick_entry_with_context';

  export interface HotkeyBindings {
    quick_entry: string;
    quick_entry_with_context?: string | null;
  }

  export interface CompositorSnippet {
    compositor: string;
    instructions: string;
    snippet: string;
  }

  export type HotkeyBackendKind = 'mac_os' | 'windows' | 'linux_x11' | 'wayland_portal' | 'mock';

  export type HotkeyStatus =
    | {
        kind: 'active';
        backend: HotkeyBackendKind;
        registered_quick_entry: string;
        registered_context?: string | null;
      }
    | {
        kind: 'wayland_portal_active';
        portal_version?: number | null;
        registered_quick_entry: string;
        registered_context?: string | null;
        recommended_command: string;
        compositor_snippets: CompositorSnippet[];
      }
    | {
        kind: 'wayland_fallback';
        reason: string;
        recommended_command: string;
        compositor_snippets: CompositorSnippet[];
      }
    | {
        kind: 'conflict';
        slot: HotkeySlot;
        shortcut: string;
        reason: string;
      }
    | {
        kind: 'registration_failed';
        slot: HotkeySlot;
        shortcut: string;
        reason: string;
      }
    | {
        kind: 'unavailable';
        reason: string;
      };

  export interface HotkeyStatusSnapshot {
    bindings: HotkeyBindings;
    status: HotkeyStatus;
    platform: string;
    wayland_detected: boolean;
    compositor_snippets: CompositorSnippet[];
  }

  interface TauriInvokeWindow extends Window {
    __TAURI_INTERNALS__?: {
      invoke?: <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
    };
  }

  const MODIFIER_ONLY_KEYS = new Set(['Control', 'Alt', 'Shift', 'Meta', 'OS', 'Super']);

  /** Converts a browser KeyboardEvent into a canonical shortcut string (e.g. `Ctrl+Shift+Space`). */
  export function keyboardEventToShortcut(event: KeyboardEvent): string | null {
    if (MODIFIER_ONLY_KEYS.has(event.key)) {
      return null;
    }

    const modifiers: string[] = [];
    if (event.ctrlKey) modifiers.push('Ctrl');
    if (event.altKey) modifiers.push('Alt');
    if (event.shiftKey) modifiers.push('Shift');
    if (event.metaKey) modifiers.push('Super');

    const key = normalizeDomKey(event.key, event.code);
    if (!key) return null;

    return [...modifiers, key].join('+');
  }

  function normalizeDomKey(key: string, code: string): string | null {
    if (code === 'Space' || key === ' ' || key === 'Spacebar') return 'Space';
    if (code.startsWith('Key') && code.length === 4) {
      return code.slice(3).toUpperCase();
    }
    if (code.startsWith('Digit') && code.length === 6) {
      return code.slice(5);
    }
    if (/^F([1-9]|1\d|2[0-4])$/i.test(key)) {
      return key.toUpperCase();
    }
    switch (key) {
      case 'Enter':
      case 'Tab':
      case 'Backspace':
      case 'Delete':
      case 'Insert':
      case 'Home':
      case 'End':
      case 'PageUp':
      case 'PageDown':
      case 'ArrowUp':
      case 'ArrowDown':
      case 'ArrowLeft':
      case 'ArrowRight':
        return key;
      case '-':
        return 'Minus';
      case '=':
        return 'Equal';
      case ',':
        return 'Comma';
      case '.':
        return 'Period';
      case '/':
        return 'Slash';
      case '\\':
        return 'Backslash';
      case ';':
        return 'Semicolon';
      case "'":
        return 'Quote';
      case '`':
        return 'Backquote';
      case '[':
        return 'BracketLeft';
      case ']':
        return 'BracketRight';
      default:
        if (key.length === 1 && /^[a-z0-9]$/i.test(key)) {
          return key.toUpperCase();
        }
        return null;
    }
  }

  async function defaultGetStatus(): Promise<HotkeyStatusSnapshot> {
    const win = window as TauriInvokeWindow;
    const invoke = win.__TAURI_INTERNALS__?.invoke;
    if (typeof invoke !== 'function') {
      throw new Error('Tauri desktop runtime is unavailable');
    }
    return invoke<HotkeyStatusSnapshot>('hotkey_get_status');
  }

  async function defaultUpdateBinding(
    slot: HotkeySlot,
    shortcut: string | null,
  ): Promise<HotkeyStatusSnapshot> {
    const win = window as TauriInvokeWindow;
    const invoke = win.__TAURI_INTERNALS__?.invoke;
    if (typeof invoke !== 'function') {
      throw new Error('Tauri desktop runtime is unavailable');
    }
    return invoke<HotkeyStatusSnapshot>('hotkey_update_binding', {
      slot,
      shortcut,
    });
  }

  async function defaultCopySnippet(text: string): Promise<void> {
    if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
    }
  }
</script>

<script lang="ts">
  import { onMount } from 'svelte';
  import { isTauriRuntime } from '../../lib/engine/factory';
  import Icon from '../../lib/icons/Icon.svelte';
  import { toast } from '../../lib/ui/toastStore.svelte';

  interface Props {
    /** Explicitly show or hide the card (defaults to `isTauriRuntime()`). */
    forceVisible?: boolean;
    /** Optional initial snapshot for preview/tests. */
    initialSnapshot?: HotkeyStatusSnapshot | null;
    /** Injectable status fetcher (defaults to Tauri `hotkey_get_status`). */
    getStatus?: () => Promise<HotkeyStatusSnapshot>;
    /** Injectable binding updater (defaults to Tauri `hotkey_update_binding`). */
    updateBinding?: (slot: HotkeySlot, shortcut: string | null) => Promise<HotkeyStatusSnapshot>;
    /** Injectable clipboard copy callback for deterministic tests. */
    onCopySnippet?: (text: string) => Promise<void> | void;
  }

  let {
    forceVisible,
    initialSnapshot = null,
    getStatus = defaultGetStatus,
    updateBinding = defaultUpdateBinding,
    onCopySnippet = defaultCopySnippet,
  }: Props = $props();

  const shouldRender = $derived(forceVisible ?? isTauriRuntime());

  let snapshot = $state<HotkeyStatusSnapshot | null>(null);
  let loading = $state(false);
  let savingSlot = $state<HotkeySlot | null>(null);
  let recordingSlot = $state<HotkeySlot | null>(null);
  let recorderEl = $state<HTMLButtonElement | null>(null);
  let conflictError = $state<string | null>(null);
  let copiedKey = $state<string | null>(null);

  $effect(() => {
    if (initialSnapshot && !snapshot) {
      snapshot = initialSnapshot;
    }
  });

  $effect(() => {
    if (!recordingSlot) return;
    if (recorderEl) {
      recorderEl.focus();
    }
    const listener = (event: KeyboardEvent) => {
      handleRecorderKeydown(event);
    };
    window.addEventListener('keydown', listener, true);
    return () => {
      window.removeEventListener('keydown', listener, true);
    };
  });

  onMount(() => {
    if (!shouldRender || snapshot) return;
    loading = true;
    void getStatus()
      .then((res) => {
        snapshot = res;
        conflictError = extractStatusError(res.status);
      })
      .catch((err) => {
        conflictError = err instanceof Error ? err.message : String(err);
      })
      .finally(() => {
        loading = false;
      });
  });

  const statusBadge = $derived.by(() => {
    const st = snapshot?.status;
    if (!st) return { label: loading ? 'Loading…' : 'Desktop', tone: 'neutral' as const };
    switch (st.kind) {
      case 'active':
        return { label: 'Active', tone: 'ok' as const };
      case 'wayland_portal_active':
        return {
          label:
            st.portal_version != null
              ? `Wayland Portal v${st.portal_version}`
              : 'Wayland Portal Active',
          tone: 'ok' as const,
        };
      case 'wayland_fallback':
        return { label: 'Wayland CLI Fallback', tone: 'warn' as const };
      case 'conflict':
        return { label: 'Conflict', tone: 'error' as const };
      case 'registration_failed':
        return { label: 'Registration Failed', tone: 'error' as const };
      case 'unavailable':
        return { label: 'Unavailable', tone: 'neutral' as const };
    }
  });

  const activeSnippets = $derived.by<CompositorSnippet[]>(() => {
    const st = snapshot?.status;
    if (st?.kind === 'wayland_fallback' || st?.kind === 'wayland_portal_active') {
      return st.compositor_snippets;
    }
    return snapshot?.compositor_snippets ?? [];
  });

  const recommendedCommand = $derived.by<string | null>(() => {
    const st = snapshot?.status;
    if (st?.kind === 'wayland_fallback' || st?.kind === 'wayland_portal_active') {
      return st.recommended_command;
    }
    return snapshot?.wayland_detected ? 'opending capture' : null;
  });

  function extractStatusError(status: HotkeyStatus): string | null {
    if (status.kind === 'conflict' || status.kind === 'registration_failed') {
      return `${status.shortcut}: ${status.reason}`;
    }
    return null;
  }

  function formatBindingDisplay(canonical: string | null | undefined, platform: string): string {
    if (!canonical) return 'Not set';
    if (platform === 'macos') {
      return canonical.replace(/\bAlt\b/g, 'Option').replace(/\bSuper\b/g, 'Cmd');
    }
    return canonical;
  }

  function startRecording(slot: HotkeySlot): void {
    conflictError = null;
    recordingSlot = slot;
  }

  function cancelRecording(): void {
    recordingSlot = null;
  }

  async function applyBinding(slot: HotkeySlot, shortcut: string | null): Promise<void> {
    if (savingSlot) return;
    savingSlot = slot;
    conflictError = null;
    try {
      const updated = await updateBinding(slot, shortcut);
      snapshot = updated;
      recordingSlot = null;
      const statusErr = extractStatusError(updated.status);
      if (statusErr) {
        conflictError = statusErr;
      } else {
        toast.show(
          shortcut
            ? `Updated ${slot === 'quick_entry' ? 'Quick Entry' : 'Context Capture'} shortcut to ${shortcut}`
            : 'Cleared secondary Quick Entry shortcut',
        );
      }
    } catch (err) {
      conflictError = err instanceof Error ? err.message : String(err);
      recordingSlot = null;
    } finally {
      savingSlot = null;
    }
  }

  function handleRecorderKeydown(event: KeyboardEvent): void {
    if (!recordingSlot) return;
    event.preventDefault();
    event.stopPropagation();

    if (event.key === 'Escape' && !event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey) {
      cancelRecording();
      return;
    }

    const combo = keyboardEventToShortcut(event);
    if (!combo) {
      return;
    }

    void applyBinding(recordingSlot, combo);
  }

  async function handleCopy(key: string, text: string): Promise<void> {
    try {
      await onCopySnippet(text);
      copiedKey = key;
      toast.show(`Copied "${text}"`);
      setTimeout(() => {
        if (copiedKey === key) copiedKey = null;
      }, 2000);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      toast.show(`Copy failed: ${msg}`);
    }
  }
</script>

{#if shouldRender}
  <section
    class="pref-card pref-card-wide hotkey-card"
    aria-label="Global Hotkeys"
    data-testid="desktop-hotkey-settings"
  >
    <div class="pref-card-head">
      <div class="hotkey-title-group">
        <Icon name="bolt" size={15} />
        <h2 class="pref-card-title">Global Hotkeys</h2>
      </div>
      <span
        class="pref-badge hotkey-status-badge"
        class:tone-ok={statusBadge.tone === 'ok'}
        class:tone-warn={statusBadge.tone === 'warn'}
        class:tone-error={statusBadge.tone === 'error'}
        data-testid="hotkey-status-badge"
      >
        {statusBadge.label}
      </span>
    </div>

    <p class="pref-desc">
      Summon OpenDing Quick Entry from anywhere on your desktop. Conflicts with reserved OS or
      app shortcuts are validated live before saving.
    </p>

    {#if conflictError}
      <div class="hotkey-error" role="alert" data-testid="hotkey-conflict-error">
        <strong>Shortcut conflict:</strong>
        <span>{conflictError}</span>
      </div>
    {/if}

    <div class="hotkey-rows">
      <div class="hotkey-row" data-testid="hotkey-row-quick-entry">
        <div class="hotkey-row-info">
          <span class="hotkey-row-label">Quick Entry HUD</span>
          <span class="hotkey-row-hint">Open borderless capture overlay on the active monitor</span>
        </div>
        <div class="hotkey-row-controls">
          {#if recordingSlot === 'quick_entry'}
            <button
              bind:this={recorderEl}
              type="button"
              class="recorder-pill recording"
              data-testid="hotkey-recorder-quick-entry"
              aria-label="Press new Quick Entry shortcut, or Escape to cancel"
              onclick={cancelRecording}
            >
              Press shortcut… (Esc to cancel)
            </button>
          {:else}
            <kbd class="shortcut-kbd" data-testid="hotkey-value-quick-entry">
              {formatBindingDisplay(snapshot?.bindings.quick_entry ?? 'Ctrl+Space', snapshot?.platform ?? '')}
            </kbd>
            <button
              type="button"
              class="pref-secondary-btn hotkey-btn"
              data-testid="hotkey-record-quick-entry"
              disabled={savingSlot !== null}
              onclick={() => startRecording('quick_entry')}
            >
              Record
            </button>
          {/if}
        </div>
      </div>

      <div class="hotkey-row" data-testid="hotkey-row-context">
        <div class="hotkey-row-info">
          <span class="hotkey-row-label">Quick Entry with Context</span>
          <span class="hotkey-row-hint">Optional secondary global shortcut</span>
        </div>
        <div class="hotkey-row-controls">
          {#if recordingSlot === 'quick_entry_with_context'}
            <button
              bind:this={recorderEl}
              type="button"
              class="recorder-pill recording"
              data-testid="hotkey-recorder-context"
              aria-label="Press new Quick Entry with Context shortcut, or Escape to cancel"
              onclick={cancelRecording}
            >
              Press shortcut… (Esc to cancel)
            </button>
          {:else}
            <kbd class="shortcut-kbd" data-testid="hotkey-value-context">
              {formatBindingDisplay(
                snapshot?.bindings.quick_entry_with_context,
                snapshot?.platform ?? '',
              )}
            </kbd>
            <button
              type="button"
              class="pref-secondary-btn hotkey-btn"
              data-testid="hotkey-record-context"
              disabled={savingSlot !== null}
              onclick={() => startRecording('quick_entry_with_context')}
            >
              Record
            </button>
            {#if snapshot?.bindings.quick_entry_with_context}
              <button
                type="button"
                class="pref-ghost-btn hotkey-btn"
                data-testid="hotkey-clear-context"
                disabled={savingSlot !== null}
                onclick={() => void applyBinding('quick_entry_with_context', null)}
              >
                Clear
              </button>
            {/if}
          {/if}
        </div>
      </div>
    </div>

    {#if snapshot?.wayland_detected || snapshot?.status.kind === 'wayland_fallback' || snapshot?.status.kind === 'wayland_portal_active'}
      <div class="wayland-panel" data-testid="hotkey-wayland-panel">
        <div class="wayland-head">
          <span class="wayland-title">Wayland Global Shortcuts</span>
          {#if recommendedCommand}
            <button
              type="button"
              class="pref-secondary-btn hotkey-copy-btn"
              data-testid="hotkey-copy-command"
              onclick={() => void handleCopy('recommended', recommendedCommand)}
            >
              {copiedKey === 'recommended' ? 'Copied' : `Copy "${recommendedCommand}"`}
            </button>
          {/if}
        </div>

        {#if snapshot.status.kind === 'wayland_fallback'}
          <p class="wayland-note" data-testid="hotkey-wayland-reason">
            Wayland portal unavailable ({snapshot.status.reason}). Bind
            <code>{snapshot.status.recommended_command}</code> directly in your compositor for
            &lt;10ms Quick Entry reveal:
          </p>
        {:else if snapshot.status.kind === 'wayland_portal_active'}
          <p class="wayland-note">
            Connected to <code>org.freedesktop.portal.GlobalShortcuts</code>. You can also bind
            <code>{snapshot.status.recommended_command}</code> directly in your compositor:
          </p>
        {/if}

        {#if activeSnippets.length > 0}
          <div class="snippet-list" data-testid="hotkey-wayland-snippets">
            {#each activeSnippets as item (item.compositor)}
              <div class="snippet-row" data-testid={`hotkey-snippet-${item.compositor.toLowerCase().replace(/\s+/g, '-')}`}>
                <div class="snippet-meta">
                  <span class="snippet-name">{item.compositor}</span>
                  <span class="snippet-instructions">{item.instructions}</span>
                  <code class="snippet-code">{item.snippet}</code>
                </div>
                <button
                  type="button"
                  class="pref-secondary-btn hotkey-copy-btn"
                  data-testid={`hotkey-copy-${item.compositor.toLowerCase().replace(/\s+/g, '-')}`}
                  onclick={() => void handleCopy(item.compositor, item.snippet)}
                >
                  {copiedKey === item.compositor ? 'Copied' : 'Copy'}
                </button>
              </div>
            {/each}
          </div>
        {/if}
      </div>
    {/if}
  </section>
{/if}

<style>
  .hotkey-card {
    background: var(--card);
    border: 1px solid var(--card-border);
    border-radius: 12px;
    padding: 15px 16px;
    display: flex;
    flex-direction: column;
    gap: 10px;
    grid-column: 1 / -1;
  }

  .pref-card-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
  }

  .hotkey-title-group {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    color: var(--accent);
  }

  .pref-card-title {
    margin: 0;
    font-size: 12px;
    font-weight: 680;
    letter-spacing: 0.04em;
    text-transform: uppercase;
    color: var(--muted);
  }

  .pref-badge {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--ink-soft);
    background: var(--input);
    border: 1px solid var(--line);
    border-radius: 999px;
    padding: 2px 9px;
  }

  .hotkey-status-badge.tone-ok {
    color: var(--ink);
    background: var(--select);
    border-color: var(--select-border);
  }

  .hotkey-status-badge.tone-warn {
    color: var(--ink);
    background: var(--input);
    border-color: var(--card-border);
  }

  .hotkey-status-badge.tone-error {
    color: var(--ink);
    background: var(--danger-soft);
    border-color: color-mix(in srgb, var(--danger) 42%, var(--card-border));
  }

  .pref-desc {
    margin: 0;
    font-size: 13px;
    line-height: 1.45;
    color: var(--ink-soft);
  }

  .hotkey-error {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 10px 12px;
    border-radius: 9px;
    border: 1px solid color-mix(in srgb, var(--danger) 42%, var(--card-border));
    background: var(--danger-soft);
    color: var(--ink);
    font-size: 12.5px;
    line-height: 1.45;
  }

  .hotkey-rows {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .hotkey-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
    padding: 10px 12px;
    border-radius: 9px;
    border: 1px solid var(--line);
    background: var(--input);
  }

  .hotkey-row-info {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .hotkey-row-label {
    font-size: 13px;
    font-weight: 620;
    color: var(--ink);
  }

  .hotkey-row-hint {
    font-size: 11.5px;
    color: var(--muted);
  }

  .hotkey-row-controls {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }

  .shortcut-kbd {
    font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
    font-size: 12px;
    font-weight: 600;
    color: var(--ink);
    background: var(--card);
    border: 1px solid var(--card-border);
    border-radius: 7px;
    padding: 5px 10px;
  }

  .recorder-pill {
    font-size: 12px;
    font-weight: 600;
    padding: 6px 12px;
    border-radius: 8px;
    border: 1px solid var(--select-border);
    background: var(--select);
    color: var(--ink);
  }

  .pref-secondary-btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 6px 11px;
    border-radius: 8px;
    border: 1px solid var(--card-border);
    background: var(--card);
    color: var(--ink);
    font-size: 12.5px;
    font-weight: 560;
  }

  .pref-secondary-btn:hover:not(:disabled) {
    background: var(--row-hover);
  }

  .pref-ghost-btn {
    display: inline-flex;
    align-items: center;
    padding: 6px 9px;
    border-radius: 8px;
    color: var(--muted);
    font-size: 12.5px;
    font-weight: 560;
  }

  .pref-ghost-btn:hover:not(:disabled) {
    color: var(--ink);
    background: var(--row-hover);
  }

  .wayland-panel {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 12px;
    border-radius: 10px;
    border: 1px solid var(--line);
    background: var(--input);
  }

  .wayland-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
  }

  .wayland-title {
    font-size: 12.5px;
    font-weight: 640;
    color: var(--ink);
  }

  .wayland-note {
    margin: 0;
    font-size: 12.5px;
    line-height: 1.45;
    color: var(--ink-soft);
  }

  .wayland-note code,
  .snippet-code {
    font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
    font-size: 11.5px;
    background: var(--card);
    border: 1px solid var(--line);
    border-radius: 5px;
    padding: 1px 5px;
    color: var(--ink);
  }

  .snippet-list {
    display: flex;
    flex-direction: column;
    gap: 7px;
  }

  .snippet-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 8px 10px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: var(--card);
  }

  .snippet-meta {
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 0;
  }

  .snippet-name {
    font-size: 12.5px;
    font-weight: 620;
    color: var(--ink);
  }

  .snippet-instructions {
    font-size: 11.5px;
    color: var(--muted);
  }

  .snippet-code {
    display: inline-block;
    width: fit-content;
    max-width: 100%;
    overflow-x: auto;
    padding: 3px 7px;
  }

  .hotkey-copy-btn {
    flex-shrink: 0;
  }
</style>
