<script lang="ts">
  import Icon from '../../lib/icons/Icon.svelte';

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

  $effect(() => {
    if (!open || typeof window === 'undefined') return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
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
    class="welcome-backdrop"
    data-testid="first-run-welcome-backdrop"
    role="presentation"
    onclick={(event) => {
      if (event.target === event.currentTarget) {
        handleDismiss();
      }
    }}
  >
    <div
      class="welcome-dialog"
      role="dialog"
      aria-modal="true"
      aria-labelledby="first-run-welcome-title"
      aria-describedby="first-run-welcome-desc"
      data-testid="first-run-welcome-modal"
    >
      <div class="welcome-head">
        <span class="welcome-mark" aria-hidden="true">
          <Icon name="check-circle" size={22} />
        </span>
        <h2 id="first-run-welcome-title" class="welcome-title">Welcome to OpenDing</h2>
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
            <Icon name="user" size={16} />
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
            <Icon name="layers" size={16} />
          </span>
          <span class="welcome-btn-copy">
            <span class="welcome-btn-label">Continue locally</span>
            <span class="welcome-btn-hint">Keep everything on this device — connect anytime</span>
          </span>
        </button>
      </div>
    </div>
  </div>
{/if}

<style>
  .welcome-backdrop {
    position: fixed;
    inset: 0;
    z-index: 60;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 20px;
    background: rgba(15, 23, 42, 0.34);
    backdrop-filter: blur(2px);
  }

  :global([data-theme='graphite']) .welcome-backdrop {
    background: rgba(0, 0, 0, 0.54);
  }

  .welcome-dialog {
    width: 100%;
    max-width: 404px;
    padding: 24px 22px 22px;
    border-radius: 16px;
    background: var(--card);
    border: 1px solid var(--card-border);
    box-shadow: 0 20px 44px rgba(15, 23, 42, 0.16);
    display: flex;
    flex-direction: column;
    gap: 18px;
    box-sizing: border-box;
  }

  .welcome-head {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .welcome-mark {
    width: 38px;
    height: 38px;
    border-radius: 10px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    background: var(--accent-soft);
    color: var(--accent);
  }

  .welcome-title {
    margin: 2px 0 0;
    font-size: 18px;
    font-weight: 660;
    letter-spacing: -0.015em;
    color: var(--ink);
  }

  .welcome-desc {
    margin: 0;
    font-size: 13.2px;
    line-height: 1.5;
    color: var(--muted);
  }

  .welcome-actions {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .welcome-btn {
    width: 100%;
    min-height: 52px;
    padding: 10px 14px;
    border-radius: 11px;
    display: flex;
    align-items: center;
    gap: 12px;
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
    color: #fff;
  }

  .welcome-btn.is-primary:hover {
    opacity: 0.94;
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
    width: 30px;
    height: 30px;
    border-radius: 8px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
  }

  .welcome-btn.is-primary .welcome-btn-ico {
    background: rgba(255, 255, 255, 0.16);
    color: #fff;
  }

  .welcome-btn.is-secondary .welcome-btn-ico {
    background: var(--input);
    color: var(--muted);
  }

  .welcome-btn-copy {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }

  .welcome-btn-label {
    font-size: 13.8px;
    font-weight: 600;
    line-height: 1.25;
  }

  .welcome-btn-hint {
    font-size: 12px;
    line-height: 1.35;
  }

  .welcome-btn.is-primary .welcome-btn-hint {
    color: rgba(255, 255, 255, 0.84);
  }

  .welcome-btn.is-secondary .welcome-btn-hint {
    color: var(--muted);
  }

  @media (max-width: 780px) {
    .welcome-backdrop {
      align-items: flex-end;
      padding: 12px;
    }

    .welcome-dialog {
      max-width: none;
      padding: 20px 18px calc(18px + env(safe-area-inset-bottom, 0px));
      border-radius: 16px;
    }
  }
</style>
