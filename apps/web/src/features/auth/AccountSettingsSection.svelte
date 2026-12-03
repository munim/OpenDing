<script lang="ts">
  import Icon from '../../lib/icons/Icon.svelte';
  import { toast } from '../../lib/ui/toastStore.svelte';
  import { authStore as defaultAuthStore, type AuthStore } from './authStore.svelte';
  import type { TotpSetupResponse } from './types';

  interface Props {
    store?: AuthStore;
    onOpenAuth?: (tab?: 'signin' | 'signup') => void;
    onWipeLocalCache?: () => Promise<void> | void;
  }

  let {
    store = defaultAuthStore,
    onOpenAuth,
    onWipeLocalCache,
  }: Props = $props();

  let serverUrlDraft = $derived(store.serverUrl);
  let wipeOnSignOut = $state(false);
  let totpSetup = $state<TotpSetupResponse | null>(null);
  let totpVerifyCode = $state('');
  let totpBusy = $state(false);
  let passkeyLabel = $state('');
  let passkeyBusy = $state(false);
  let sectionError = $state<string | null>(null);
  let sectionMessage = $state<string | null>(null);

  function saveServerUrl(): void {
    sectionError = null;
    if (store.setServerUrl(serverUrlDraft)) {
      toast.show('Server URL updated');
      void store.discoverProviders();
    } else {
      sectionError = store.error;
    }
  }

  function openAuthWithDraft(tab: 'signin' | 'signup'): void {
    sectionError = null;
    if (serverUrlDraft.trim() && serverUrlDraft.trim() !== store.serverUrl) {
      if (!store.setServerUrl(serverUrlDraft)) {
        sectionError = store.error;
        return;
      }
    }
    if (onOpenAuth) {
      onOpenAuth(tab);
    } else {
      store.openAuthSheet(tab);
    }
  }

  async function handleStartTotp(): Promise<void> {
    totpBusy = true;
    sectionError = null;
    sectionMessage = null;
    try {
      totpSetup = await store.setupTotp();
    } catch (err) {
      sectionError = err instanceof Error ? err.message : 'Could not start TOTP setup.';
    } finally {
      totpBusy = false;
    }
  }

  async function handleVerifyTotp(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (!totpVerifyCode.trim()) return;
    totpBusy = true;
    sectionError = null;
    try {
      const res = await store.verifyTotp(totpVerifyCode.trim());
      if (res.verified) {
        totpSetup = null;
        totpVerifyCode = '';
        sectionMessage = 'Two-factor authentication is now enabled.';
        toast.show('TOTP two-factor authentication enabled');
      }
    } catch (err) {
      sectionError = err instanceof Error ? err.message : 'Invalid verification code.';
    } finally {
      totpBusy = false;
    }
  }

  async function handleRegisterPasskey(): Promise<void> {
    passkeyBusy = true;
    sectionError = null;
    sectionMessage = null;
    try {
      await store.registerPasskey(passkeyLabel.trim() || undefined);
      passkeyLabel = '';
      sectionMessage = 'Passkey registered.';
      toast.show('Passkey added to account');
    } catch (err) {
      sectionError = err instanceof Error ? err.message : 'Passkey registration failed.';
    } finally {
      passkeyBusy = false;
    }
  }

  async function handleSignOut(): Promise<void> {
    sectionError = null;
    totpSetup = null;
    await store.logout({
      wipeLocalCache: wipeOnSignOut,
      onWipeLocalCache,
    });
    wipeOnSignOut = false;
    toast.show('Signed out');
  }

  async function copyText(text: string, label: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(text);
      toast.show(`Copied ${label}`);
    } catch {
      toast.show(`Copy failed — select ${label} manually`);
    }
  }
</script>

<section
  class="acct-card"
  data-testid="account-settings-section"
  aria-label="Account & Server Connection"
>
  <div class="acct-head">
    <h2 class="acct-title">Account &amp; Server</h2>
    <span
      class="acct-badge"
      class:is-connected={store.isAuthenticated}
      data-testid="account-status-badge"
    >
      {store.isAuthenticated ? 'Signed in' : 'Local-only'}
    </span>
  </div>

  {#if store.isAuthenticated && store.user}
    <div class="profile-row" data-testid="account-profile">
      <div class="profile-avatar" aria-hidden="true">
        <Icon name="user" size={18} />
      </div>
      <div class="profile-meta">
        <div class="profile-name-line">
          <strong data-testid="account-display-name">{store.user.display_name}</strong>
          <span class="profile-handle">@{store.user.username}</span>
          <span class="role-pill">{store.user.role}</span>
        </div>
        <span class="profile-email" data-testid="account-email">{store.user.email}</span>
      </div>
    </div>

    <div class="detail-grid">
      <div class="detail-item">
        <span class="detail-label">Server URL</span>
        <span class="detail-value" data-testid="account-server-url">{store.serverUrl}</span>
      </div>
      <div class="detail-item">
        <span class="detail-label">OIDC SSO</span>
        <span class="detail-value" data-testid="account-oidc-status">
          {#if store.oidcLinkedProvider}
            Linked ({store.oidcLinkedProvider})
          {:else if store.providers?.oidc.enabled}
            Available ({store.providers.oidc.display_name ?? 'SSO'})
          {:else}
            Not configured
          {/if}
        </span>
      </div>
    </div>

    <!-- TOTP MFA -->
    <div class="sub-panel" data-testid="account-totp-panel">
      <div class="sub-panel-head">
        <div>
          <h3>Two-Factor Authentication (TOTP)</h3>
          <p class="sub-desc">Protect your account with an authenticator app and recovery codes.</p>
        </div>
        {#if store.user.totp_enabled}
          <span class="status-mint" data-testid="totp-enabled-badge">Enabled</span>
        {:else if !totpSetup}
          <button
            type="button"
            class="acct-secondary-btn"
            data-testid="totp-setup-btn"
            disabled={totpBusy}
            onclick={() => void handleStartTotp()}
          >
            {totpBusy ? 'Preparing…' : 'Set up TOTP'}
          </button>
        {/if}
      </div>

      {#if totpSetup}
        <div class="totp-enroll" data-testid="totp-enroll-panel">
          <div class="totp-uri-block">
            <span class="detail-label">Authenticator URI (`otpauth://`)</span>
            <div class="mono-copy-row">
              <code class="mono-code" data-testid="totp-otpauth-uri">{totpSetup.otpauth_uri}</code>
              <button
                type="button"
                class="acct-secondary-btn"
                data-testid="totp-copy-uri"
                onclick={() => void copyText(totpSetup!.otpauth_uri, 'otpauth URI')}
              >
                Copy
              </button>
            </div>
            <span class="secret-hint">Manual secret: <code>{totpSetup.secret}</code></span>
          </div>

          <div class="recovery-block" data-testid="totp-recovery-codes">
            <div class="recovery-head">
              <span class="detail-label">One-time recovery codes (save these now)</span>
              <button
                type="button"
                class="acct-secondary-btn"
                onclick={() =>
                  void copyText(totpSetup!.recovery_codes.join('\n'), 'recovery codes')}
              >
                Copy all
              </button>
            </div>
            <div class="recovery-grid">
              {#each totpSetup.recovery_codes as code (code)}
                <code class="recovery-code">{code}</code>
              {/each}
            </div>
          </div>

          <form class="totp-verify-form" onsubmit={(e) => void handleVerifyTotp(e)}>
            <input
              type="text"
              class="acct-input"
              data-testid="totp-verify-input"
              bind:value={totpVerifyCode}
              inputmode="numeric"
              placeholder="Enter 6-digit code to confirm"
              aria-label="6-digit TOTP code"
              required
            />
            <button
              type="submit"
              class="acct-primary-btn"
              data-testid="totp-verify-submit"
              disabled={totpBusy || !totpVerifyCode.trim()}
            >
              {totpBusy ? 'Verifying…' : 'Verify & Enable'}
            </button>
            <button
              type="button"
              class="acct-secondary-btn"
              onclick={() => {
                totpSetup = null;
                totpVerifyCode = '';
              }}
            >
              Cancel
            </button>
          </form>
        </div>
      {/if}
    </div>

    <!-- Passkeys -->
    <div class="sub-panel" data-testid="account-passkeys-panel">
      <div class="sub-panel-head">
        <div>
          <h3>Passkeys (WebAuthn)</h3>
          <p class="sub-desc" data-testid="passkey-count">
            {store.user.passkey_count} {store.user.passkey_count === 1 ? 'passkey' : 'passkeys'} registered
          </p>
        </div>
        <div class="passkey-actions">
          <input
            type="text"
            class="acct-input passkey-label-input"
            data-testid="passkey-label-input"
            bind:value={passkeyLabel}
            placeholder="Device label (optional)"
            aria-label="Passkey label"
          />
          <button
            type="button"
            class="acct-secondary-btn"
            data-testid="passkey-register-btn"
            disabled={passkeyBusy}
            onclick={() => void handleRegisterPasskey()}
          >
            {passkeyBusy ? 'Waiting…' : 'Add Passkey'}
          </button>
        </div>
      </div>
    </div>

    {#if sectionError}
      <div class="acct-alert is-error" role="alert" data-testid="account-error">
        {sectionError}
      </div>
    {/if}
    {#if sectionMessage}
      <div class="acct-alert is-ok" data-testid="account-message">{sectionMessage}</div>
    {/if}

    <div class="signout-row">
      <label class="wipe-toggle">
        <input
          type="checkbox"
          data-testid="signout-wipe-toggle"
          bind:checked={wipeOnSignOut}
        />
        <span>Wipe local cache on sign-out</span>
      </label>

      <button
        type="button"
        class="acct-danger-btn"
        data-testid="account-signout-btn"
        disabled={store.loading}
        onclick={() => void handleSignOut()}
      >
        Sign Out
      </button>
    </div>
  {:else}
    <p class="acct-desc">
      You are working offline in local-only mode. Connect to your self-hosted OpenDing server to
      sync across devices, share Areas and Projects, and manage Personal Access Tokens.
    </p>

    <div class="server-edit-row">
      <label for="pref-server-url" class="detail-label">Server URL</label>
      <div class="server-input-group">
        <input
          id="pref-server-url"
          type="url"
          class="acct-input"
          data-testid="pref-server-url-input"
          bind:value={serverUrlDraft}
          placeholder="https://tasks.example.com"
        />
        <button
          type="button"
          class="acct-secondary-btn"
          data-testid="pref-save-server-url"
          onclick={saveServerUrl}
        >
          Save URL
        </button>
      </div>
    </div>

    {#if sectionError}
      <div class="acct-alert is-error" role="alert" data-testid="account-error">
        {sectionError}
      </div>
    {/if}

    <div class="signin-cta-row">
      <button
        type="button"
        class="acct-primary-btn"
        data-testid="account-signup-btn"
        onclick={() => openAuthWithDraft('signup')}
      >
        <Icon name="user" size={14.5} />
        <span>Create Server Account</span>
      </button>
      <button
        type="button"
        class="acct-secondary-btn"
        data-testid="account-signin-btn"
        onclick={() => openAuthWithDraft('signin')}
      >
        <span>Sign In to Server</span>
      </button>
    </div>
  {/if}
</section>

<style>
  .acct-card {
    grid-column: 1 / -1;
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding: 16px;
    border-radius: 12px;
    background: var(--card);
    border: 1px solid var(--card-border);
    min-width: 0;
  }

  .acct-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
  }

  .acct-title {
    margin: 0;
    font-size: 14.5px;
    font-weight: 650;
    color: var(--ink);
  }

  .acct-badge {
    font-size: 11px;
    font-weight: 600;
    padding: 2px 8px;
    border-radius: 999px;
    background: var(--input);
    color: var(--muted);
    border: 1px solid var(--line);
  }

  .acct-badge.is-connected {
    background: var(--mint-soft);
    color: var(--mint);
    border-color: transparent;
  }

  .acct-desc {
    margin: 0;
    font-size: 12.8px;
    color: var(--muted);
    line-height: 1.45;
  }

  .profile-row {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 10px 12px;
    border-radius: 10px;
    background: var(--paper);
    border: 1px solid var(--line);
  }

  .profile-avatar {
    width: 36px;
    height: 36px;
    border-radius: 999px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    background: var(--accent-soft);
    color: var(--accent);
    flex: none;
  }

  .profile-meta {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }

  .profile-name-line {
    display: flex;
    align-items: center;
    gap: 7px;
    flex-wrap: wrap;
    font-size: 13.5px;
    color: var(--ink);
  }

  .profile-handle,
  .profile-email {
    font-size: 12.2px;
    color: var(--muted);
    overflow-wrap: anywhere;
  }

  .role-pill {
    font-size: 10.5px;
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.03em;
    padding: 1px 6px;
    border-radius: 999px;
    background: var(--accent-soft);
    color: var(--accent);
  }

  .detail-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 10px;
  }

  .detail-item {
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 0;
  }

  .detail-label {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--muted);
  }

  .detail-value {
    font-size: 12.8px;
    color: var(--ink-soft);
    overflow-wrap: anywhere;
  }

  .sub-panel {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px;
    border-radius: 10px;
    border: 1px solid var(--line);
    background: var(--paper);
  }

  .sub-panel-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
  }

  .sub-panel-head h3 {
    margin: 0;
    font-size: 13.2px;
    font-weight: 630;
    color: var(--ink);
  }

  .sub-desc {
    margin: 2px 0 0;
    font-size: 12px;
    color: var(--muted);
  }

  .status-mint {
    font-size: 11.5px;
    font-weight: 600;
    padding: 2px 8px;
    border-radius: 999px;
    background: var(--mint-soft);
    color: var(--mint);
  }

  .totp-enroll {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding-top: 8px;
    border-top: 1px solid var(--line);
  }

  .totp-uri-block,
  .recovery-block {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .mono-copy-row {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .mono-code {
    flex: 1;
    min-width: 0;
    padding: 7px 9px;
    border-radius: 7px;
    background: var(--input);
    border: 1px solid var(--line);
    font-size: 11.5px;
    color: var(--ink);
    overflow-wrap: anywhere;
  }

  .secret-hint {
    font-size: 11.5px;
    color: var(--muted);
  }

  .recovery-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .recovery-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(110px, 1fr));
    gap: 6px;
  }

  .recovery-code {
    padding: 4px 7px;
    border-radius: 6px;
    background: var(--input);
    border: 1px solid var(--line);
    font-size: 12px;
    text-align: center;
    color: var(--ink);
  }

  .totp-verify-form,
  .passkey-actions,
  .server-input-group {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }

  .server-edit-row {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .acct-input {
    flex: 1;
    min-width: 150px;
    padding: 7px 10px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: var(--input);
    color: var(--ink);
    font-size: 13px;
    box-sizing: border-box;
  }

  .passkey-label-input {
    max-width: 190px;
  }

  .acct-primary-btn,
  .acct-secondary-btn,
  .acct-danger-btn {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    padding: 7px 12px;
    border-radius: 8px;
    font-size: 12.6px;
    font-weight: 560;
    flex: none;
  }

  .acct-primary-btn {
    background: var(--accent);
    color: var(--accent-ink);
  }

  .acct-secondary-btn {
    background: var(--card);
    color: var(--ink-soft);
    border: 1px solid var(--line);
  }

  .acct-secondary-btn:hover:not(:disabled) {
    background: var(--row-hover);
  }

  .acct-danger-btn {
    background: var(--danger-soft);
    color: var(--danger);
  }

  .acct-alert {
    padding: 8px 10px;
    border-radius: 8px;
    font-size: 12.4px;
  }

  .acct-alert.is-error {
    background: var(--danger-soft);
    color: var(--danger);
  }

  .acct-alert.is-ok {
    background: var(--mint-soft);
    color: var(--mint);
  }

  .signout-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
    padding-top: 8px;
    border-top: 1px solid var(--line);
  }

  .wipe-toggle {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    font-size: 12.6px;
    color: var(--ink-soft);
    cursor: pointer;
  }

  .signin-cta-row {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }

  @media (max-width: 600px) {
    .detail-grid {
      grid-template-columns: 1fr;
    }

    .passkey-label-input {
      max-width: none;
      width: 100%;
    }
  }
</style>
