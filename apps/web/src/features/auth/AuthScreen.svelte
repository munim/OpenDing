<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import Icon from '../../lib/icons/Icon.svelte';
  import { isValidServerUrl } from './api';
  import { authStore as defaultAuthStore, type AuthStore } from './authStore.svelte';
  import type { UserProfileResponse } from './types';

  interface Props {
    store?: AuthStore;
    initialTab?: 'signin' | 'signup';
    title?: string;
    subtitle?: string;
    showOfflineButton?: boolean;
    onAuthenticated?: (user: UserProfileResponse) => void | Promise<void>;
    onContinueOffline?: () => void;
    onOidcRedirect?: (url: string) => void;
  }

  let {
    store = defaultAuthStore,
    initialTab,
    title = 'Connect to OpenDing Server',
    subtitle = 'Sign in or create an account to sync devices and collaborate on shared Areas or Projects.',
    showOfflineButton = true,
    onAuthenticated,
    onContinueOffline,
    onOidcRedirect,
  }: Props = $props();

  let tab = $state<'signin' | 'signup'>('signin');
  let serverUrlInput = $derived(store.serverUrl);
  let email = $state('');
  let password = $state('');
  let username = $state('');
  let displayName = $state('');
  let inviteToken = $state('');

  let mfaRequired = $state(false);
  let mfaUseRecovery = $state(false);
  let mfaCode = $state('');
  let localError = $state<string | null>(null);
  let serverChecked = $state(false);
  let destroyed = false;

  $effect(() => {
    const requested = initialTab ?? store.authSheetInitialTab;
    if (requested === 'signin' || requested === 'signup') {
      tab = requested;
    }
  });

  onDestroy(() => {
    destroyed = true;
  });

  const canSignUp = $derived.by(() => {
    const p = store.providers;
    if (!p) return true;
    if (p.bootstrap_required) return true;
    return p.signup_policy !== 'closed';
  });

  const needsInviteToken = $derived(
    Boolean(store.providers && !store.providers.bootstrap_required && store.providers.signup_policy === 'invite_only'),
  );

  const oidcEnabled = $derived(Boolean(store.providers?.oidc.enabled));
  const oidcLabel = $derived(store.providers?.oidc.display_name || 'SSO');

  onMount(() => {
    void discoverServer();
  });

  async function discoverServer(): Promise<void> {
    localError = null;
    const candidate = serverUrlInput.trim() || store.serverUrl;
    serverUrlInput = candidate;
    if (!store.setServerUrl(candidate)) {
      localError = store.error;
      return;
    }
    await store.discoverProviders();
    if (destroyed) return;
    serverChecked = true;
    if (!canSignUp && tab === 'signup') {
      tab = 'signin';
    }
  }

  async function handleSubmit(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    localError = null;

    if (!store.setServerUrl(serverUrlInput)) {
      localError = store.error;
      return;
    }

    const cleanEmail = email.trim();
    if (!cleanEmail || !password) {
      localError = 'Email and password are required.';
      return;
    }

    try {
      if (tab === 'signin') {
        const outcome = await store.login({
          email: cleanEmail,
          password,
          totp_code: mfaRequired && !mfaUseRecovery ? mfaCode.trim() : undefined,
          recovery_code: mfaRequired && mfaUseRecovery ? mfaCode.trim() : undefined,
        });
        if (outcome.status === 'mfa_required') {
          mfaRequired = true;
          localError = null;
          return;
        }
        mfaRequired = false;
        mfaCode = '';
        password = '';
        await onAuthenticated?.(outcome.user);
      } else {
        const user = await store.register({
          email: cleanEmail,
          password,
          username: username.trim() || undefined,
          display_name: displayName.trim() || undefined,
          invite_token: inviteToken.trim() || undefined,
        });
        password = '';
        await onAuthenticated?.(user);
      }
    } catch (err) {
      localError = err instanceof Error ? err.message : 'Authentication failed.';
    }
  }

  async function handleOidcClick(): Promise<void> {
    localError = null;
    if (!store.setServerUrl(serverUrlInput)) {
      localError = store.error;
      return;
    }
    try {
      const authUrl = await store.beginOidcLogin();
      if (!isValidServerUrl(authUrl)) {
        localError = 'Server returned an invalid or unsafe OIDC authorization URL.';
        return;
      }
      if (onOidcRedirect) {
        onOidcRedirect(authUrl);
      } else if (typeof window !== 'undefined') {
        window.location.assign(authUrl);
      }
    } catch (err) {
      localError = err instanceof Error ? err.message : 'Could not start SSO sign-in.';
    }
  }

  function handleContinueOffline(): void {
    store.continueLocalOnly();
    onContinueOffline?.();
  }
</script>

<section class="auth-sheet" data-testid="auth-screen" aria-label={title}>
  <header class="auth-head">
    <div class="auth-title-row">
      <span class="auth-ico"><Icon name="user" size={18} /></span>
      <h2>{title}</h2>
    </div>
    <p class="auth-sub">{subtitle}</p>
  </header>

  <div class="auth-field">
    <label for="auth-server-url" class="auth-label">Server URL</label>
    <div class="server-row">
      <input
        id="auth-server-url"
        type="url"
        class="auth-input"
        data-testid="auth-server-url"
        bind:value={serverUrlInput}
        placeholder="https://tasks.example.com"
        autocomplete="url"
      />
      <button
        type="button"
        class="auth-ghost-btn"
        data-testid="auth-check-server"
        disabled={store.providersLoading}
        onclick={() => void discoverServer()}
      >
        {store.providersLoading ? 'Checking…' : 'Check'}
      </button>
    </div>
    {#if serverChecked && store.providers}
      <span class="server-hint is-ok" data-testid="auth-server-status">
        Connected · {store.providers.bootstrap_required
          ? 'First user becomes admin'
          : `Signup: ${store.providers.signup_policy.replace('_', ' ')}`}
      </span>
    {:else if serverChecked && store.providersError}
      <span class="server-hint is-warn" data-testid="auth-server-unreachable">
        {store.providersError}
      </span>
    {/if}
  </div>

  {#if oidcEnabled}
    <div class="oidc-wrap">
      <button
        type="button"
        class="oidc-btn"
        data-testid="auth-oidc-btn"
        disabled={store.loading}
        onclick={() => void handleOidcClick()}
      >
        <Icon name="share" size={15} />
        <span>Continue with {oidcLabel}</span>
      </button>
      <div class="auth-divider"><span>or use local credentials</span></div>
    </div>
  {/if}

  {#if canSignUp}
    <div class="auth-tabs" role="tablist" aria-label="Authentication mode">
      <button
        type="button"
        role="tab"
        aria-selected={tab === 'signin'}
        class="auth-tab"
        class:active={tab === 'signin'}
        data-testid="auth-tab-signin"
        onclick={() => {
          tab = 'signin';
          mfaRequired = false;
          localError = null;
        }}
      >
        Sign In
      </button>
      <button
        type="button"
        role="tab"
        aria-selected={tab === 'signup'}
        class="auth-tab"
        class:active={tab === 'signup'}
        data-testid="auth-tab-signup"
        onclick={() => {
          tab = 'signup';
          mfaRequired = false;
          localError = null;
        }}
      >
        Create Account
      </button>
    </div>
  {/if}

  <form class="auth-form" onsubmit={(e) => void handleSubmit(e)}>
    <div class="auth-field">
      <label for="auth-email" class="auth-label">
        {tab === 'signin' ? 'Email or username' : 'Email'}
      </label>
      <input
        id="auth-email"
        type={tab === 'signup' ? 'email' : 'text'}
        class="auth-input"
        data-testid="auth-email"
        bind:value={email}
        autocomplete={tab === 'signin' ? 'username' : 'email'}
        placeholder={tab === 'signin' ? 'you@example.com or username' : 'you@example.com'}
        required
      />
    </div>

    {#if tab === 'signup'}
      <div class="auth-row-2">
        <div class="auth-field">
          <label for="auth-username" class="auth-label">Username (optional)</label>
          <input
            id="auth-username"
            type="text"
            class="auth-input"
            data-testid="auth-username"
            bind:value={username}
            autocomplete="username"
            placeholder="alice"
          />
        </div>
        <div class="auth-field">
          <label for="auth-display-name" class="auth-label">Display name (optional)</label>
          <input
            id="auth-display-name"
            type="text"
            class="auth-input"
            data-testid="auth-display-name"
            bind:value={displayName}
            autocomplete="name"
            placeholder="Alice"
          />
        </div>
      </div>
    {/if}

    <div class="auth-field">
      <label for="auth-password" class="auth-label">Password</label>
      <input
        id="auth-password"
        type="password"
        class="auth-input"
        data-testid="auth-password"
        bind:value={password}
        autocomplete={tab === 'signin' ? 'current-password' : 'new-password'}
        placeholder="••••••••••••"
        minlength={tab === 'signup' ? 8 : undefined}
        required
      />
      {#if tab === 'signup'}
        <span class="server-hint">At least 8 characters. Your local tasks will sync after sign-up.</span>
      {/if}
    </div>

    {#if tab === 'signup' && needsInviteToken}
      <div class="auth-field">
        <label for="auth-invite-token" class="auth-label">Signup invite token</label>
        <input
          id="auth-invite-token"
          type="text"
          class="auth-input"
          data-testid="auth-invite-token"
          bind:value={inviteToken}
          placeholder="Paste server invite token"
          required
        />
      </div>
    {/if}

    {#if mfaRequired && tab === 'signin'}
      <div class="mfa-box" data-testid="auth-mfa-box">
        <div class="mfa-head">
          <label for="auth-mfa-code" class="auth-label">
            {mfaUseRecovery ? 'Single-use recovery code' : '6-digit authenticator code'}
          </label>
          <button
            type="button"
            class="mfa-toggle"
            data-testid="auth-mfa-toggle"
            onclick={() => {
              mfaUseRecovery = !mfaUseRecovery;
              mfaCode = '';
            }}
          >
            {mfaUseRecovery ? 'Use 6-digit TOTP' : 'Use recovery code'}
          </button>
        </div>
        <input
          id="auth-mfa-code"
          type="text"
          class="auth-input"
          data-testid="auth-mfa-code"
          bind:value={mfaCode}
          inputmode={mfaUseRecovery ? 'text' : 'numeric'}
          autocomplete="one-time-code"
          placeholder={mfaUseRecovery ? 'XXXX-XXXX' : '123456'}
          required
        />
      </div>
    {/if}

    {#if localError || store.error}
      <div class="auth-error" role="alert" data-testid="auth-error">
        {localError ?? store.error}
      </div>
    {/if}

    <button
      type="submit"
      class="auth-primary-btn"
      data-testid="auth-submit-btn"
      disabled={store.loading}
    >
      {#if store.loading}
        Working…
      {:else if tab === 'signin'}
        {mfaRequired ? 'Verify & Sign In' : 'Sign In'}
      {:else}
        Create Account
      {/if}
    </button>
  </form>

  {#if showOfflineButton}
    <div class="auth-foot">
      <button
        type="button"
        class="offline-btn"
        data-testid="auth-continue-offline"
        onclick={handleContinueOffline}
      >
        Continue offline (local-only)
      </button>
    </div>
  {/if}
</section>

<style>
  .auth-sheet {
    display: flex;
    flex-direction: column;
    gap: 14px;
    width: 100%;
    max-width: 440px;
    padding: 18px;
    border-radius: 14px;
    background: var(--card);
    border: 1px solid var(--card-border);
    box-sizing: border-box;
  }

  .auth-head {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .auth-title-row {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .auth-ico {
    display: inline-flex;
    align-items: center;
    color: var(--accent);
  }

  .auth-head h2 {
    margin: 0;
    font-size: 16.5px;
    font-weight: 680;
    color: var(--ink);
  }

  .auth-sub {
    margin: 0;
    font-size: 12.8px;
    color: var(--muted);
    line-height: 1.45;
  }

  .auth-field {
    display: flex;
    flex-direction: column;
    gap: 5px;
    min-width: 0;
  }

  .auth-label {
    font-size: 12px;
    font-weight: 560;
    color: var(--ink-soft);
  }

  .server-row {
    display: flex;
    gap: 8px;
    align-items: center;
  }

  .auth-input {
    width: 100%;
    min-width: 0;
    padding: 8px 10px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: var(--input);
    color: var(--ink);
    font-size: 13.5px;
    box-sizing: border-box;
  }

  .auth-input:focus {
    outline: 2px solid var(--focus);
    outline-offset: -1px;
  }

  .server-hint {
    font-size: 11.5px;
    color: var(--muted);
  }

  .server-hint.is-ok {
    color: var(--mint);
  }

  .server-hint.is-warn {
    color: var(--danger);
  }

  .oidc-wrap {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .oidc-btn {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 8px;
    width: 100%;
    padding: 9px 12px;
    border-radius: 9px;
    border: 1px solid var(--line);
    background: var(--paper);
    color: var(--ink);
    font-size: 13.2px;
    font-weight: 600;
  }

  .oidc-btn:hover:not(:disabled) {
    background: var(--row-hover);
  }

  .auth-divider {
    display: flex;
    align-items: center;
    gap: 10px;
    color: var(--muted-faint);
    font-size: 11.5px;
  }

  .auth-divider::before,
  .auth-divider::after {
    content: '';
    flex: 1;
    height: 1px;
    background: var(--line);
  }

  .auth-tabs {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 4px;
    padding: 3px;
    border-radius: 9px;
    background: var(--input);
    border: 1px solid var(--line);
  }

  .auth-tab {
    padding: 6px 10px;
    border-radius: 7px;
    font-size: 12.8px;
    font-weight: 560;
    color: var(--muted);
  }

  .auth-tab.active {
    background: var(--card);
    color: var(--ink);
    box-shadow: 0 1px 2px rgba(15, 23, 42, 0.08);
  }

  .auth-form {
    display: flex;
    flex-direction: column;
    gap: 11px;
  }

  .auth-row-2 {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 8px;
  }

  .mfa-box {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px;
    border-radius: 9px;
    background: var(--accent-soft);
    border: 1px solid var(--line);
  }

  .mfa-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .mfa-toggle {
    font-size: 11.5px;
    font-weight: 560;
    color: var(--accent);
    padding: 0;
  }

  .auth-error {
    padding: 8px 10px;
    border-radius: 8px;
    background: var(--danger-soft);
    color: var(--danger);
    font-size: 12.5px;
    line-height: 1.4;
  }

  .auth-primary-btn {
    width: 100%;
    padding: 9px 14px;
    border-radius: 9px;
    background: var(--accent);
    color: #fff;
    font-size: 13.5px;
    font-weight: 600;
  }

  .auth-primary-btn:disabled {
    opacity: 0.6;
  }

  .auth-ghost-btn {
    flex: none;
    padding: 7px 11px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: var(--paper);
    color: var(--ink-soft);
    font-size: 12.5px;
    font-weight: 560;
  }

  .auth-ghost-btn:hover:not(:disabled) {
    background: var(--row-hover);
  }

  .auth-foot {
    padding-top: 8px;
    border-top: 1px solid var(--line);
    display: flex;
    justify-content: center;
  }

  .offline-btn {
    width: 100%;
    padding: 8px 12px;
    border-radius: 8px;
    font-size: 12.8px;
    font-weight: 540;
    color: var(--muted);
  }

  .offline-btn:hover {
    color: var(--ink);
    background: var(--row-hover);
  }

  @media (max-width: 480px) {
    .auth-row-2 {
      grid-template-columns: 1fr;
    }
  }
</style>
