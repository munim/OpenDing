<script lang="ts">
  import Icon from '../../lib/icons/Icon.svelte';
  import { createFocusTrap } from '../../lib/ui/focusTrap';
  import { getSurfaceStackSize } from '../../lib/ui/surfaceStack';

  interface Props {
    open?: boolean;
    onSignIn: () => void;
    onContinueLocally: () => void;
    onClose?: () => void;
  }

  let {
    open = $bindable(false),
    onSignIn,
    onContinueLocally,
    onClose,
  }: Props = $props();

  function handleDismiss(): void {
    open = false;
    if (onClose) {
      onClose();
    } else {
      onContinueLocally();
    }
  }

  function handleSignIn(): void {
    open = false;
    onSignIn();
  }

  function handleContinueLocally(): void {
    open = false;
    onContinueLocally();
  }

  function isForeground(): boolean {
    // The drawer, inline editors and Shortcuts are not registered surfaces.
    return getSurfaceStackSize() === 0 && !document.querySelector(
      '[data-testid="mobile-lists-drawer"], [data-testid="inline-task-editor"], ' +
      '[data-testid="task-editor-card"], [data-testid="shortcuts-hub"]',
    );
  }

  const trapWelcome = createFocusTrap(isForeground);

  $effect(() => {
    if (!open || typeof window === 'undefined') return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape' && !event.defaultPrevented && isForeground()) {
        event.preventDefault();
        handleDismiss();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
    };
  });
</script>

{#if open}
  <div
    class="welcome-card"
    role="dialog"
    aria-modal="false"
    aria-labelledby="first-run-welcome-title"
    aria-describedby="first-run-welcome-desc"
    data-testid="first-run-welcome-modal"
    use:trapWelcome={{ active: true, tabOnly: true, focusOnOpen: false }}
  >
    <div class="welcome-head">
      <div class="welcome-head-row">
        <span class="welcome-mark" aria-hidden="true">
          <Icon name="check-circle" size={18} />
        </span>
        <h2 id="first-run-welcome-title" class="welcome-title">Welcome to OpenDing</h2>
        <button
          type="button"
          class="welcome-close-btn"
          aria-label="Dismiss welcome prompt"
          data-testid="first-run-dismiss"
          onclick={handleDismiss}
        >
          <svg
            width="14"
            height="14"
            viewBox="0 0 20 20"
            fill="none"
            stroke="currentColor"
            stroke-width="1.8"
            stroke-linecap="round"
            aria-hidden="true"
          >
            <path d="M5.5 5.5 14.5 14.5M14.5 5.5 5.5 14.5" />
          </svg>
        </button>
      </div>
      <p id="first-run-welcome-desc" class="welcome-desc">
        Plan calmly on this device, or connect to your OpenDing server to sync across devices
        and share Areas or Projects.
      </p>
    </div>

    <div class="welcome-actions">
      <button
        type="button"
        class="welcome-btn is-primary"
        data-testid="first-run-sign-in"
        onclick={handleSignIn}
      >
        <span class="welcome-btn-ico" aria-hidden="true">
          <Icon name="user" size={15} />
        </span>
        <span class="welcome-btn-copy">
          <span class="welcome-btn-label">Sign in to server</span>
          <span class="welcome-btn-hint">Sync devices and collaborate with others</span>
        </span>
      </button>

      <button
        type="button"
        class="welcome-btn is-secondary"
        data-testid="first-run-continue-local"
        onclick={handleContinueLocally}
      >
        <span class="welcome-btn-ico" aria-hidden="true">
          <Icon name="layers" size={15} />
        </span>
        <span class="welcome-btn-copy">
          <span class="welcome-btn-label">Continue locally</span>
          <span class="welcome-btn-hint">Keep everything on this device — connect anytime</span>
        </span>
      </button>
    </div>
  </div>
{/if}

<style>
  .welcome-card {
    position: fixed;
    right: 20px;
    bottom: 20px;
    /* Keep the non-modal card below the drawer scrim and above the dock. */
    z-index: calc(var(--z-drawer-scrim) - 1);
    width: 344px;
    max-width: calc(100vw - 32px);
    padding: 18px 18px 16px;
    border-radius: 14px;
    background: var(--card);
    border: 1px solid var(--card-border);
    box-shadow: 0 14px 36px rgba(15, 23, 42, 0.14);
    display: flex;
    flex-direction: column;
    gap: 14px;
    box-sizing: border-box;
  }

  :global([data-theme='graphite']) .welcome-card {
    box-shadow: 0 16px 40px rgba(0, 0, 0, 0.45);
  }

  .welcome-head {
    display: flex;
    flex-direction: column;
    gap: 7px;
  }

  .welcome-head-row {
    display: flex;
    align-items: center;
    gap: 9px;
  }

  .welcome-mark {
    width: 30px;
    height: 30px;
    border-radius: 8px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    background: var(--accent-soft);
    color: var(--accent);
    flex: none;
  }

  .welcome-title {
    margin: 0;
    flex: 1 1 auto;
    min-width: 0;
    font-size: 15.5px;
    font-weight: 660;
    letter-spacing: -0.015em;
    color: var(--ink);
  }

  .welcome-close-btn {
    width: 26px;
    height: 26px;
    border-radius: 7px;
    border: none;
    background: transparent;
    color: var(--muted);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
    cursor: pointer;
    transition: background 0.12s ease, color 0.12s ease;
  }

  .welcome-close-btn:hover {
    background: var(--row-hover);
    color: var(--ink);
  }

  .welcome-close-btn:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: 1px;
  }

  .welcome-desc {
    margin: 0;
    font-size: 12.6px;
    line-height: 1.48;
    color: var(--muted);
  }

  .welcome-actions {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .welcome-btn {
    width: 100%;
    min-height: 46px;
    padding: 8px 12px;
    border-radius: 10px;
    display: flex;
    align-items: center;
    gap: 10px;
    text-align: left;
    cursor: pointer;
    transition: background 0.14s ease, border-color 0.14s ease, opacity 0.14s ease;
  }

  .welcome-btn:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: 2px;
  }

  .welcome-btn.is-primary {
    border: 1px solid transparent;
    background: var(--accent);
    color: var(--accent-ink);
  }

  .welcome-btn.is-primary:hover:not(:disabled) {
    background: var(--accent);
    filter: brightness(0.95);
  }

  .welcome-btn.is-secondary {
    border: 1px solid var(--line);
    background: var(--paper);
    color: var(--ink);
  }

  .welcome-btn.is-secondary:hover {
    background: var(--row-hover);
  }

  .welcome-btn-ico {
    width: 28px;
    height: 28px;
    border-radius: 7px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
  }

  .welcome-btn.is-primary .welcome-btn-ico {
    background: rgba(255, 255, 255, 0.16);
    color: var(--accent-ink);
  }

  :global([data-theme='graphite']) .welcome-btn.is-primary .welcome-btn-ico {
    background: rgba(11, 18, 32, 0.14);
  }

  .welcome-btn.is-secondary .welcome-btn-ico {
    background: var(--input);
    color: var(--muted);
  }

  .welcome-btn-copy {
    display: flex;
    flex-direction: column;
    gap: 1px;
    min-width: 0;
  }

  .welcome-btn-label {
    font-size: 13.2px;
    font-weight: 600;
    line-height: 1.25;
  }

  .welcome-btn-hint {
    font-size: 11.6px;
    line-height: 1.32;
  }

  .welcome-btn.is-primary .welcome-btn-hint {
    color: rgba(255, 255, 255, 0.84);
  }

  :global([data-theme='graphite']) .welcome-btn.is-primary .welcome-btn-hint {
    color: rgba(11, 18, 32, 0.82);
  }

  .welcome-btn.is-secondary .welcome-btn-hint {
    color: var(--muted);
  }

  @media (max-width: 780px) {
    .welcome-card {
      left: 12px;
      right: 12px;
      bottom: calc(74px + env(safe-area-inset-bottom, 0px));
      width: auto;
      max-width: none;
      padding: 15px 15px 14px;
    }
  }
</style>
