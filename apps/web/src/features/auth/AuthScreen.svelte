<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import Icon from '../../lib/icons/Icon.svelte';
  import { isValidServerUrl, normalizeServerUrl } from './api';
  import {
    authStore as defaultAuthStore,
    AuthStore,
    type AuthSheetReason,
  } from './authStore.svelte';
  import type { UserProfileResponse } from './types';

  interface Props {
    store?: AuthStore;
    initialTab?: 'signin' | 'signup';
    reason?: AuthSheetReason;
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
    reason,
    title = 'Connect to OpenDing Server',
    subtitle = 'Sign in or create an account to sync devices and collaborate on shared Areas or Projects.',
    showOfflineButton = true,
    onAuthenticated,
    onContinueOffline,
    onOidcRedirect,
  }: Props = $props();

  let tab = $state<'signin' | 'signup'>('signin');
  let serverUrlInput = $state('');
  let editingServerUrl = $state(false);
  let email = $state('');
  let password = $state('');
  let showPassword = $state(false);
  let username = $state('');
  let displayName = $state('');
  let inviteToken = $state('');

  let mfaRequired = $state(false);
  let mfaUseRecovery = $state(false);
  let mfaCode = $state('');
  let localError = $state<string | null>(null);
  let serverChecked = $state(false);
  let passkeyLoading = $state(false);
  let destroyed = false;
  let discoverDebounceTimer: ReturnType<typeof setTimeout> | null = null;
  let lastDiscoveredUrl = '';

  const effectiveReason = $derived<AuthSheetReason>(
    reason ?? (store.authSheetReason === 'auth-expired' || store.isAuthExpired ? 'auth-expired' : 'default'),
  );

  const browserSupportsPasskey = AuthStore.isPasskeySupported();

  // Sync initial server URL and collapsed state from store
  $effect(() => {
    const storeUrl = store.serverUrl;
    if (!editingServerUrl) {
      serverUrlInput = storeUrl;
    }
  });

  $effect(() => {
    const requested = initialTab ?? store.authSheetInitialTab;
    if (requested === 'signin' || requested === 'signup') {
      tab = requested;
    }
  });

  onDestroy(() => {
    destroyed = true;
    clearDiscoverDebounce();
  });

  function clearDiscoverDebounce(): void {
    if (discoverDebounceTimer !== null) {
      clearTimeout(discoverDebounceTimer);
      discoverDebounceTimer = null;
    }
  }

  const canSignUp = $derived.by(() => {
    const p = store.providers;
    if (!p) return true;
    if (p.bootstrap_required) return true;
    return p.signup_policy !== 'closed';
  });

  const needsInviteToken = $derived(
    Boolean(
      store.providers &&
        !store.providers.bootstrap_required &&
        store.providers.signup_policy === 'invite_only',
    ),
  );

  const oidcEnabled = $derived(Boolean(store.providers?.oidc.enabled));
  const oidcLabel = $derived(store.providers?.oidc.display_name || 'SSO');

  const serverSupportsPasskey = $derived.by(() => {
    const p = store.providers;
    if (!p) return false;
    if (p.passkeys !== undefined) {
      return Boolean(p.passkeys.enabled);
    }
    return Boolean(p.local.enabled);
  });

  const showPasskeyButton = $derived(
    tab === 'signin' && browserSupportsPasskey && serverSupportsPasskey,
  );

  const hasAlternativeMethods = $derived(oidcEnabled || showPasskeyButton);

  onMount(() => {
    serverUrlInput = store.serverUrl;
    editingServerUrl = !store.hasKnownServerUrl;
    void discoverServer(store.serverUrl, false);
  });

  async function discoverServer(explicitUrl?: string, persistUrl = true): Promise<void> {
    clearDiscoverDebounce();
    localError = null;
    const candidate = (explicitUrl ?? serverUrlInput).trim() || store.serverUrl;
    serverUrlInput = candidate;
    if (!isValidServerUrl(candidate)) {
      localError = 'Enter a valid http:// or https:// server URL.';
      return;
    }
    const normalized = normalizeServerUrl(candidate);
    lastDiscoveredUrl = normalized;
    if (persistUrl || normalized !== store.serverUrl) {
      if (!store.setServerUrl(normalized)) {
        localError = store.error;
        return;
      }
    }
    await store.discoverProviders();
    if (destroyed) return;
    serverChecked = true;
    if (!canSignUp && tab === 'signup') {
      tab = 'signin';
    }
  }

  function handleServerUrlInput(): void {
    localError = null;
    clearDiscoverDebounce();
    const trimmed = serverUrlInput.trim();
    if (!isValidServerUrl(trimmed)) return;
    const normalized = normalizeServerUrl(trimmed);
    if (normalized === lastDiscoveredUrl && store.providers && !store.providersError) {
      return;
    }
    discoverDebounceTimer = setTimeout(() => {
      discoverDebounceTimer = null;
      if (destroyed) return;
      void discoverServer(trimmed);
    }, 350);
  }

  function handleServerUrlBlur(): void {
    const trimmed = serverUrlInput.trim();
    if (!trimmed) {
      serverUrlInput = store.serverUrl;
      return;
    }
    if (isValidServerUrl(trimmed) && normalizeServerUrl(trimmed) !== lastDiscoveredUrl) {
      void discoverServer(trimmed);
    }
  }

  function toggleServerEditor(): void {
    clearDiscoverDebounce();
    localError = null;
    if (editingServerUrl) {
      const trimmed = serverUrlInput.trim();
      if (isValidServerUrl(trimmed)) {
        editingServerUrl = false;
        if (normalizeServerUrl(trimmed) !== lastDiscoveredUrl || store.providersError) {
          void discoverServer(trimmed);
        }
      } else {
        localError = 'Enter a valid http:// or https:// server URL.';
      }
    } else {
      serverUrlInput = store.serverUrl;
      editingServerUrl = true;
    }
  }

  async function handleSubmit(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    localError = null;
    clearDiscoverDebounce();

    const targetUrl = editingServerUrl ? serverUrlInput : store.serverUrl;
    if (!store.setServerUrl(targetUrl)) {
      localError = store.error;
      return;
    }

    const cleanEmail = email.trim();
    if (!cleanEmail || !password) {
      localError = 'Email and password are required.';
      return;
    }

    if (tab === 'signup' && password.length < 8) {
      localError = 'Password must be at least 8 characters.';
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
        showPassword = false;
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
        showPassword = false;
        await onAuthenticated?.(user);
      }
    } catch (err) {
      localError = err instanceof Error ? err.message : 'Authentication failed.';
    }
  }

  async function handlePasskeyClick(): Promise<void> {
    localError = null;
    clearDiscoverDebounce();
    const targetUrl = editingServerUrl ? serverUrlInput : store.serverUrl;
    if (!store.setServerUrl(targetUrl)) {
      localError = store.error;
      return;
    }

    passkeyLoading = true;
    try {
      const user = await store.loginPasskey(email.trim() || undefined);
      password = '';
      showPassword = false;
      mfaRequired = false;
      mfaCode = '';
      await onAuthenticated?.(user);
    } catch (err) {
      localError = err instanceof Error ? err.message : 'Passkey sign-in failed.';
    } finally {
      passkeyLoading = false;
    }
  }

  async function handleOidcClick(): Promise<void> {
    localError = null;
    clearDiscoverDebounce();
    const targetUrl = editingServerUrl ? serverUrlInput : store.serverUrl;
    if (!store.setServerUrl(targetUrl)) {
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
    clearDiscoverDebounce();
    store.continueLocalOnly();
    onContinueOffline?.();
  }
</script>

<section class="auth-sheet" data-testid="auth-screen" aria-label={title}>
  <header class="auth-head">
    <div class="auth-title-row">
      <span class="auth-ico" aria-hidden="true"><Icon name="user" size={18} /></span>
      <h2>{title}</h2>
    </div>
    <p class="auth-sub">{subtitle}</p>
  </header>

  {#if effectiveReason === 'auth-expired'}
    <div class="auth-expired-banner" role="status" data-testid="auth-expired-banner">
      <svg
        class="banner-svg"
        width="16"
        height="16"
        viewBox="0 0 20 20"
        fill="none"
        stroke="currentColor"
        stroke-width="1.7"
        stroke-linecap="round"
        stroke-linejoin="round"
        aria-hidden="true"
      >
        <circle cx="10" cy="10" r="7.2" />
        <path d="M10 6.4v4.2" />
        <circle cx="10" cy="13.8" r="0.7" fill="currentColor" stroke="none" />
      </svg>
      <span>
        Your session expired. Sign in again to resume syncing — your local tasks and pending
        changes are preserved.
      </span>
    </div>
  {/if}

  <div class="auth-server-block">
    {#if !editingServerUrl}
      <div class="server-compact" data-testid="auth-server-compact">
        <div class="server-compact-main">
          <svg
            class="server-svg"
            width="14"
            height="14"
            viewBox="0 0 20 20"
            fill="none"
            stroke="currentColor"
            stroke-width="1.7"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
          >
            <rect x="3" y="3.5" width="14" height="5.2" rx="1.6" />
            <rect x="3" y="11.3" width="14" height="5.2" rx="1.6" />
            <circle cx="6.2" cy="6.1" r="0.7" fill="currentColor" stroke="none" />
            <circle cx="6.2" cy="13.9" r="0.7" fill="currentColor" stroke="none" />
          </svg>
          <span class="server-compact-url" data-testid="auth-server-display" title={store.serverUrl}>
            {store.serverUrl}
          </span>
        </div>
        <button
          type="button"
          class="server-change-btn"
          data-testid="auth-change-server"
          onclick={toggleServerEditor}
        >
          Change server
        </button>
      </div>
    {:else}
      <div class="auth-field">
        <div class="server-label-row">
          <label for="auth-server-url" class="auth-label">Server URL</label>
          {#if store.hasKnownServerUrl}
            <button
              type="button"
              class="server-change-btn"
              data-testid="auth-change-server"
              onclick={toggleServerEditor}
            >
              Done
            </button>
          {/if}
        </div>
        <input
          id="auth-server-url"
          type="url"
          class="auth-input"
          data-testid="auth-server-url"
          bind:value={serverUrlInput}
          oninput={handleServerUrlInput}
          onblur={handleServerUrlBlur}
          placeholder="https://tasks.example.com"
          autocomplete="url"
        />
      </div>
    {/if}

    {#if store.providersLoading}
      <span class="server-hint" data-testid="auth-server-checking">Checking server…</span>
    {:else if serverChecked && store.providers}
      <span class="server-hint is-ok" data-testid="auth-server-status">
        Connected · {store.providers.bootstrap_required
          ? 'First user becomes admin'
          : `Signup: ${store.providers.signup_policy.replace('_', ' ')}`}
      </span>
    {:else if serverChecked && store.providersError}
      <div class="server-error-row">
        <span class="server-hint is-warn" data-testid="auth-server-unreachable">
          {store.providersError}
        </span>
        <button
          type="button"
          class="server-retry-btn"
          data-testid="auth-retry-server"
          disabled={store.providersLoading}
          onclick={() => void discoverServer()}
        >
          Retry
        </button>
      </div>
    {/if}
  </div>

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
          showPassword = false;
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
          showPassword = false;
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
        oninput={() => (localError = null)}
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
      <div class="password-input-wrap">
        <input
          id="auth-password"
          type={showPassword ? 'text' : 'password'}
          class="auth-input has-trailing-btn"
          data-testid="auth-password"
          bind:value={password}
          oninput={() => (localError = null)}
          autocomplete={tab === 'signin' ? 'current-password' : 'new-password'}
          placeholder="••••••••••••"
          minlength={tab === 'signup' ? 8 : undefined}
          required
        />
        <button
          type="button"
          class="password-toggle-btn"
          data-testid="auth-password-toggle"
          aria-label={showPassword ? 'Hide password' : 'Show password'}
          aria-pressed={showPassword}
          onclick={() => (showPassword = !showPassword)}
        >
          {#if showPassword}
            <svg
              width="16"
              height="16"
              viewBox="0 0 20 20"
              fill="none"
              stroke="currentColor"
              stroke-width="1.7"
              stroke-linecap="round"
              stroke-linejoin="round"
              aria-hidden="true"
            >
              <path d="M3 3l14 14" />
              <path d="M8.5 8.6a2.2 2.2 0 0 0 3 3" />
              <path d="M5.4 6.2C3.8 7.3 2.7 8.8 2.2 10c1.2 2.8 4.2 5 7.8 5 1.4 0 2.7-.3 3.9-.9" />
              <path d="M8.7 5.1c.4-.1.8-.1 1.3-.1 3.6 0 6.6 2.2 7.8 5-.5 1.1-1.3 2.2-2.3 3" />
            </svg>
          {:else}
            <svg
              width="16"
              height="16"
              viewBox="0 0 20 20"
              fill="none"
              stroke="currentColor"
              stroke-width="1.7"
              stroke-linecap="round"
              stroke-linejoin="round"
              aria-hidden="true"
            >
              <path d="M2.2 10C3.4 7.2 6.4 5 10 5s6.6 2.2 7.8 5c-1.2 2.8-4.2 5-7.8 5s-6.6-2.2-7.8-5Z" />
              <circle cx="10" cy="10" r="2.4" />
            </svg>
          {/if}
        </button>
      </div>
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
          autocomplete="off"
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
      disabled={store.loading || passkeyLoading}
    >
      {#if store.loading && !passkeyLoading}
        Working…
      {:else if tab === 'signin'}
        {mfaRequired ? 'Verify & Sign In' : 'Sign In'}
      {:else}
        Create Account
      {/if}
    </button>
  </form>

  {#if hasAlternativeMethods}
    <div class="alt-auth-wrap">
      <div class="auth-divider"><span>or continue with</span></div>
      <div class="alt-auth-buttons">
        {#if showPasskeyButton}
          <button
            type="button"
            class="alt-auth-btn"
            data-testid="auth-passkey-btn"
            disabled={store.loading || passkeyLoading}
            onclick={() => void handlePasskeyClick()}
          >
            <svg
              width="15"
              height="15"
              viewBox="0 0 20 20"
              fill="none"
              stroke="currentColor"
              stroke-width="1.7"
              stroke-linecap="round"
              stroke-linejoin="round"
              aria-hidden="true"
            >
              <circle cx="7.4" cy="10" r="3.4" />
              <path d="M10.8 10h6.6M14.8 10v2.6M17.2 10v2" />
            </svg>
            <span>{passkeyLoading ? 'Waiting for passkey…' : 'Sign in with Passkey'}</span>
          </button>
        {/if}

        {#if oidcEnabled}
          <button
            type="button"
            class="alt-auth-btn"
            data-testid="auth-oidc-btn"
            disabled={store.loading || passkeyLoading}
            onclick={() => void handleOidcClick()}
          >
            <Icon name="share" size={15} />
            <span>Continue with {oidcLabel}</span>
          </button>
        {/if}
      </div>
    </div>
  {/if}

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
    padding: 20px;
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
    justify-content: center;
    width: 28px;
    height: 28px;
    border-radius: 8px;
    background: var(--accent-soft);
    color: var(--accent);
    flex: none;
  }

  .auth-head h2 {
    margin: 0;
    font-size: 16.5px;
    font-weight: 660;
    color: var(--ink);
    letter-spacing: -0.01em;
  }

  .auth-sub {
    margin: 0;
    font-size: 12.8px;
    color: var(--muted);
    line-height: 1.45;
  }

  .auth-expired-banner {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding: 9px 11px;
    border-radius: 9px;
    background: var(--danger-soft);
    color: var(--danger);
    font-size: 12.4px;
    line-height: 1.45;
  }

  .banner-svg {
    flex: none;
    margin-top: 1px;
  }

  .auth-server-block {
    display: flex;
    flex-direction: column;
    gap: 5px;
  }

  .server-compact {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 7px 10px;
    border-radius: 9px;
    background: var(--paper);
    border: 1px solid var(--line);
    min-width: 0;
  }

  .server-compact-main {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
    color: var(--muted);
  }

  .server-svg {
    flex: none;
  }

  .server-compact-url {
    font-size: 12.4px;
    font-weight: 540;
    color: var(--ink-soft);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .server-label-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .server-change-btn {
    flex: none;
    border: none;
    background: transparent;
    color: var(--accent);
    font-size: 12px;
    font-weight: 560;
    padding: 2px 4px;
    border-radius: 5px;
    cursor: pointer;
    white-space: nowrap;
  }

  .server-change-btn:hover {
    background: var(--accent-soft);
  }

  .server-change-btn:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: 1px;
  }

  .server-error-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .server-retry-btn {
    flex: none;
    padding: 3px 8px;
    border-radius: 6px;
    border: 1px solid var(--line);
    background: var(--paper);
    color: var(--ink-soft);
    font-size: 11.5px;
    font-weight: 560;
    cursor: pointer;
  }

  .server-retry-btn:hover:not(:disabled) {
    background: var(--row-hover);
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
    transition: border-color 0.12s ease;
  }

  .auth-input:focus {
    outline: 2px solid var(--focus);
    outline-offset: -1px;
  }

  .password-input-wrap {
    position: relative;
    display: flex;
    align-items: center;
  }

  .auth-input.has-trailing-btn {
    padding-right: 36px;
  }

  .password-toggle-btn {
    position: absolute;
    right: 4px;
    width: 28px;
    height: 28px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    border: none;
    border-radius: 6px;
    background: transparent;
    color: var(--muted);
    cursor: pointer;
  }

  .password-toggle-btn:hover {
    color: var(--ink);
    background: var(--row-hover);
  }

  .password-toggle-btn:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: 1px;
  }

  .server-hint {
    font-size: 11.5px;
    color: var(--muted);
    line-height: 1.35;
  }

  .server-hint.is-ok {
    color: var(--mint);
  }

  .server-hint.is-warn {
    color: var(--danger);
  }

  .alt-auth-wrap {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .alt-auth-buttons {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .alt-auth-btn {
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
    font-weight: 580;
    cursor: pointer;
    transition: background 0.12s ease, border-color 0.12s ease;
  }

  .alt-auth-btn:hover:not(:disabled) {
    background: var(--row-hover);
  }

  .alt-auth-btn:disabled {
    opacity: 0.6;
    cursor: not-allowed;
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
    cursor: pointer;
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
    cursor: pointer;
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
    cursor: pointer;
  }

  :global([data-theme='graphite']) .auth-primary-btn {
    color: #0b1220;
  }

  .auth-primary-btn:hover:not(:disabled) {
    background: var(--accent);
    filter: brightness(0.95);
  }

  .auth-primary-btn:disabled {
    opacity: 0.6;
    cursor: not-allowed;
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
    cursor: pointer;
  }

  .offline-btn:hover {
    color: var(--ink);
    background: var(--row-hover);
  }

  @media (max-width: 780px) {
    .auth-sheet {
      padding: 16px;
    }
  }

  @media (max-width: 480px) {
    .auth-row-2 {
      grid-template-columns: 1fr;
    }
  }
</style>
