<script lang="ts">
  import Icon from '../../lib/icons/Icon.svelte';
  import { toast } from '../../lib/ui/toastStore.svelte';
  import { AuthScreen, authStore as defaultAuthStore, type AuthStore } from '../auth';
  import { sharingStore as defaultSharingStore, type SharingStore } from './sharingStore.svelte';
  import { extractShareScopeTarget, type ResourceType, type ShareGrant } from './types';

  interface Props {
    token: string;
    auth?: AuthStore;
    store?: SharingStore;
    onAccepted?: (target: {
      resourceType: ResourceType;
      resourceId: string;
      grant: ShareGrant;
    }) => void | Promise<void>;
    onDismiss?: () => void;
  }

  let {
    token,
    auth = defaultAuthStore,
    store = defaultSharingStore,
    onAccepted,
    onDismiss,
  }: Props = $props();

  let accepting = $state(false);
  let acceptError = $state<string | null>(null);
  let acceptedGrant = $state<ShareGrant | null>(null);

  async function handleAccept(): Promise<void> {
    if (accepting || !auth.isAuthenticated) return;
    accepting = true;
    acceptError = null;
    try {
      const grant = await store.acceptInvite(token);
      acceptedGrant = grant;
      const target = extractShareScopeTarget(grant.scope);
      toast.show(`Joined shared ${target.resourceType} as ${grant.role}`);
      await onAccepted?.({ ...target, grant });
    } catch (err) {
      acceptError = err instanceof Error ? err.message : 'Could not accept invite.';
    } finally {
      accepting = false;
    }
  }
</script>

<section class="invite-view" data-testid="invite-accept-view" aria-label="Shared list invitation">
  <div class="invite-card">
    <div class="invite-head">
      <span class="invite-ico"><Icon name="share" size={20} /></span>
      <div>
        <h1>You’ve been invited to collaborate</h1>
        <p class="invite-sub">
          Accept this invite to join the shared list. Your Today &amp; This Evening schedule always
          stays private to you.
        </p>
      </div>
    </div>

    <div class="invite-token-meta" data-testid="invite-token-preview">
      <span class="meta-label">Invite token</span>
      <code>{token.length > 24 ? `${token.slice(0, 12)}…${token.slice(-6)}` : token}</code>
    </div>

    {#if !auth.isAuthenticated}
      <div class="invite-auth-prompt" data-testid="invite-signin-required">
        <p class="prompt-copy">Sign in or create an account first to accept this invitation.</p>
        <AuthScreen
          store={auth}
          title="Sign in to accept invite"
          subtitle="Connect to the server hosting this shared list."
          showOfflineButton={false}
        />
      </div>
    {:else if acceptedGrant}
      <div class="invite-success" data-testid="invite-accepted-banner">
        <Icon name="check-circle" size={16} />
        <span>Invitation accepted ({acceptedGrant.role}). Opening shared list…</span>
      </div>
    {:else}
      <p class="signed-in-as">
        Signed in as <strong>{auth.user?.display_name ?? auth.user?.email}</strong>
      </p>

      {#if acceptError}
        <div class="invite-error" role="alert" data-testid="invite-accept-error">
          {acceptError}
        </div>
      {/if}

      <div class="invite-actions">
        <button
          type="button"
          class="invite-primary-btn"
          data-testid="invite-accept-btn"
          disabled={accepting}
          onclick={() => void handleAccept()}
        >
          {accepting ? 'Joining…' : 'Accept Invite'}
        </button>

        {#if onDismiss}
          <button
            type="button"
            class="invite-secondary-btn"
            data-testid="invite-dismiss-btn"
            disabled={accepting}
            onclick={onDismiss}
          >
            Return to Workspace
          </button>
        {/if}
      </div>
    {/if}
  </div>
</section>

<style>
  .invite-view {
    display: flex;
    justify-content: center;
    padding: 20px 0;
  }

  .invite-card {
    width: 100%;
    max-width: 480px;
    display: flex;
    flex-direction: column;
    gap: 14px;
    padding: 20px;
    border-radius: 14px;
    background: var(--card);
    border: 1px solid var(--card-border);
    box-sizing: border-box;
  }

  .invite-head {
    display: flex;
    align-items: flex-start;
    gap: 12px;
  }

  .invite-ico {
    width: 36px;
    height: 36px;
    border-radius: 10px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    background: var(--accent-soft);
    color: var(--accent);
    flex: none;
  }

  .invite-head h1 {
    margin: 0;
    font-size: 18px;
    font-weight: 700;
    color: var(--ink);
  }

  .invite-sub {
    margin: 4px 0 0;
    font-size: 13px;
    color: var(--muted);
    line-height: 1.45;
  }

  .invite-token-meta {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 8px 10px;
    border-radius: 8px;
    background: var(--paper);
    border: 1px solid var(--line);
    font-size: 12px;
  }

  .meta-label {
    color: var(--muted);
    font-weight: 560;
  }

  .invite-auth-prompt {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .prompt-copy,
  .signed-in-as {
    margin: 0;
    font-size: 13px;
    color: var(--ink-soft);
  }

  .invite-success {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 10px 12px;
    border-radius: 9px;
    background: var(--mint-soft);
    color: var(--mint);
    font-size: 13px;
    font-weight: 560;
  }

  .invite-error {
    padding: 9px 11px;
    border-radius: 8px;
    background: var(--danger-soft);
    color: var(--danger);
    font-size: 12.6px;
  }

  .invite-actions {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }

  .invite-primary-btn,
  .invite-secondary-btn {
    padding: 8.5px 14px;
    border-radius: 9px;
    font-size: 13px;
    font-weight: 600;
  }

  .invite-primary-btn {
    background: var(--accent);
    color: var(--accent-ink);
  }

  .invite-primary-btn:disabled {
    opacity: 0.6;
  }

  .invite-secondary-btn {
    background: var(--paper);
    color: var(--ink-soft);
    border: 1px solid var(--line);
  }
</style>
