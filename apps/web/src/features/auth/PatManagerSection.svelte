<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { toast } from '../../lib/ui/toastStore.svelte';
  import { authStore as defaultAuthStore, type AuthStore } from './authStore.svelte';
  import { PAT_SCOPE_META, type PatScope } from './types';

  interface Props {
    store?: AuthStore;
  }

  let { store = defaultAuthStore }: Props = $props();

  let tokenName = $state('');
  let selectedScopes = $state<PatScope[]>(['read']);
  let expiryPreset = $state<'never' | '30d' | '90d' | '365d'>('90d');
  let createBusy = $state(false);
  let revokingId = $state<string | null>(null);
  let patError = $state<string | null>(null);

  // Strictly ephemeral 1-time plaintext token — never persisted, cleared on dismiss/destroy.
  let revealedPlaintext = $state<string | null>(null);
  let revealedName = $state<string>('');
  let loadedForUserId = $state<string | null>(null);

  const mcpSelected = $derived(selectedScopes.includes('mcp'));

  $effect(() => {
    const uid = store.isAuthenticated && store.user ? store.user.id : null;
    untrack(() => {
      if (uid && uid !== loadedForUserId) {
        loadedForUserId = uid;
        void store.loadTokens().catch((err) => {
          patError = err instanceof Error ? err.message : 'Failed to load access tokens.';
        });
      } else if (!uid) {
        loadedForUserId = null;
        revealedPlaintext = null;
        revealedName = '';
      }
    });
  });

  onDestroy(() => {
    revealedPlaintext = null;
    revealedName = '';
  });

  function toggleScope(scope: PatScope): void {
    if (selectedScopes.includes(scope)) {
      selectedScopes = selectedScopes.filter((s) => s !== scope);
    } else {
      selectedScopes = [...selectedScopes, scope];
    }
  }

  function computeExpiresAt(): number | null {
    const now = Date.now();
    if (expiryPreset === '30d') return now + 30 * 24 * 60 * 60 * 1000;
    if (expiryPreset === '90d') return now + 90 * 24 * 60 * 60 * 1000;
    if (expiryPreset === '365d') return now + 365 * 24 * 60 * 60 * 1000;
    return null;
  }

  async function handleCreateToken(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    patError = null;

    const cleanName = tokenName.trim();
    if (!cleanName) {
      patError = 'Give this token a short descriptive name.';
      return;
    }
    if (selectedScopes.length === 0) {
      patError = 'Select at least one permission scope.';
      return;
    }

    createBusy = true;
    try {
      const created = await store.createToken({
        name: cleanName,
        scopes: [...selectedScopes],
        expires_at: computeExpiresAt(),
      });
      revealedPlaintext = created.token;
      revealedName = created.summary.name;
      tokenName = '';
      toast.show(`Created token "${created.summary.name}"`);
    } catch (err) {
      patError = err instanceof Error ? err.message : 'Could not create token.';
    } finally {
      createBusy = false;
    }
  }

  async function handleRevoke(tokenId: string, name: string): Promise<void> {
    patError = null;
    revokingId = tokenId;
    try {
      await store.revokeToken(tokenId);
      toast.show(`Revoked "${name}"`);
    } catch (err) {
      patError = err instanceof Error ? err.message : 'Could not revoke token.';
    } finally {
      revokingId = null;
    }
  }

  async function handleCopyPlaintext(): Promise<void> {
    if (!revealedPlaintext) return;
    try {
      await navigator.clipboard.writeText(revealedPlaintext);
      toast.show('Copied token to clipboard');
    } catch {
      toast.show('Copy failed — select token manually');
    }
  }

  function dismissPlaintext(): void {
    revealedPlaintext = null;
    revealedName = '';
  }

  function formatDate(ts: number | null): string {
    if (ts === null) return 'Never';
    return new Date(ts).toLocaleDateString(undefined, {
      year: 'numeric',
      month: 'short',
      day: 'numeric',
    });
  }
</script>

<section
  class="pat-card"
  data-testid="pat-manager-section"
  aria-label="Personal Access Tokens"
>
  <div class="pat-head">
    <h2 class="pat-title">Personal Access Tokens (PAT)</h2>
    <span class="pat-count" data-testid="pat-active-count">
      {store.isAuthenticated ? `${store.tokens.length} active` : 'Sign in required'}
    </span>
  </div>

  {#if !store.isAuthenticated}
    <p class="pat-desc">
      Sign in to an OpenDing server to create scoped Personal Access Tokens for CLI, MCP agents,
      or webhook integrations.
    </p>
  {:else}
    <p class="pat-desc">
      Generate least-privilege tokens for scripts, MCP agents, or automations. Plaintext secrets
      are shown once on creation and never stored in the browser.
    </p>

    {#if revealedPlaintext}
      <div class="pat-reveal" data-testid="pat-plaintext-box" role="region" aria-label="New token">
        <div class="pat-reveal-warn" data-testid="pat-once-warning">
          <strong>Copy "{revealedName}" now.</strong> This token is displayed once and will never be
          shown again after you dismiss this box or reload the page.
        </div>
        <div class="pat-reveal-row">
          <code class="pat-secret" data-testid="pat-plaintext-value">{revealedPlaintext}</code>
          <button
            type="button"
            class="pat-primary-btn"
            data-testid="pat-copy-btn"
            onclick={() => void handleCopyPlaintext()}
          >
            Copy
          </button>
          <button
            type="button"
            class="pat-secondary-btn"
            data-testid="pat-dismiss-btn"
            onclick={dismissPlaintext}
          >
            Done
          </button>
        </div>
      </div>
    {/if}

    <form class="pat-form" onsubmit={(e) => void handleCreateToken(e)}>
      <div class="pat-form-row">
        <div class="pat-field pat-field-grow">
          <label for="pat-name-input" class="pat-label">Token name</label>
          <input
            id="pat-name-input"
            type="text"
            class="pat-input"
            data-testid="pat-name-input"
            bind:value={tokenName}
            placeholder="e.g. Claude MCP Agent"
            required
          />
        </div>

        <div class="pat-field">
          <label for="pat-expiry-select" class="pat-label">Expiration</label>
          <select
            id="pat-expiry-select"
            class="pat-select"
            data-testid="pat-expiry-select"
            bind:value={expiryPreset}
          >
            <option value="30d">30 days</option>
            <option value="90d">90 days</option>
            <option value="365d">1 year</option>
            <option value="never">No expiration</option>
          </select>
        </div>
      </div>

      <fieldset class="scope-fieldset">
        <legend class="pat-label">Permission scopes</legend>
        <div class="scope-grid">
          {#each PAT_SCOPE_META as scope (scope.id)}
            <label class="scope-item">
              <input
                type="checkbox"
                data-testid={`pat-scope-${scope.id}`}
                checked={selectedScopes.includes(scope.id)}
                onchange={() => toggleScope(scope.id)}
              />
              <span class="scope-text">
                <code class="scope-name">{scope.label}</code>
                <span class="scope-hint">{scope.description}</span>
              </span>
            </label>
          {/each}
        </div>
      </fieldset>

      {#if mcpSelected}
        <div class="mcp-guard-note" data-testid="pat-mcp-guard-note">
          <strong>Hard-delete guard active:</strong> Tokens with the <code>mcp</code> scope always
          enforce Trash-only safety (<code>forbid_hard_delete: true</code>). AI agents cannot
          permanently purge tasks or projects.
        </div>
      {/if}

      {#if patError}
        <div class="pat-error" role="alert" data-testid="pat-error">{patError}</div>
      {/if}

      <div>
        <button
          type="submit"
          class="pat-primary-btn"
          data-testid="pat-create-btn"
          disabled={createBusy || !tokenName.trim() || selectedScopes.length === 0}
        >
          {createBusy ? 'Generating…' : 'Generate Token'}
        </button>
      </div>
    </form>

    <div class="pat-list-wrap" data-testid="pat-list">
      <h3 class="pat-list-heading">Active Tokens</h3>
      {#if store.tokensLoading}
        <p class="pat-empty">Loading tokens…</p>
      {:else if store.tokens.length === 0}
        <p class="pat-empty" data-testid="pat-empty">No active Personal Access Tokens.</p>
      {:else}
        <ul class="pat-list">
          {#each store.tokens as item (item.id)}
            <li class="pat-row" data-testid={`pat-item-${item.id}`}>
              <div class="pat-row-main">
                <div class="pat-row-top">
                  <strong class="pat-row-name">{item.name}</strong>
                  <code class="pat-prefix">{item.token_prefix}…</code>
                </div>
                <div class="pat-scopes">
                  {#each item.scopes as scope (scope)}
                    <span class="scope-pill">{scope}</span>
                  {/each}
                </div>
                <div class="pat-meta">
                  <span>Last used: {formatDate(item.last_used_at)}</span>
                  <span>·</span>
                  <span>Expires: {formatDate(item.expires_at)}</span>
                </div>
              </div>
              <button
                type="button"
                class="pat-revoke-btn"
                data-testid={`pat-revoke-${item.id}`}
                disabled={revokingId === item.id}
                onclick={() => void handleRevoke(item.id, item.name)}
              >
                {revokingId === item.id ? 'Revoking…' : 'Revoke'}
              </button>
            </li>
          {/each}
        </ul>
      {/if}
    </div>
  {/if}
</section>

<style>
  .pat-card {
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

  .pat-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
  }

  .pat-title {
    margin: 0;
    font-size: 14.5px;
    font-weight: 650;
    color: var(--ink);
  }

  .pat-count {
    font-size: 11.5px;
    font-weight: 560;
    color: var(--muted);
  }

  .pat-desc {
    margin: 0;
    font-size: 12.8px;
    color: var(--muted);
    line-height: 1.45;
  }

  .pat-reveal {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 12px;
    border-radius: 10px;
    background: var(--accent-soft);
    border: 1px solid var(--select-border);
  }

  .pat-reveal-warn {
    font-size: 12.4px;
    color: var(--ink);
    line-height: 1.4;
  }

  .pat-reveal-row {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }

  .pat-secret {
    flex: 1;
    min-width: 0;
    padding: 7px 10px;
    border-radius: 8px;
    background: var(--card);
    border: 1px solid var(--line);
    color: var(--ink);
    font-size: 12.2px;
    overflow-wrap: anywhere;
  }

  .pat-form {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .pat-form-row {
    display: flex;
    gap: 10px;
    flex-wrap: wrap;
  }

  .pat-field {
    display: flex;
    flex-direction: column;
    gap: 5px;
    min-width: 0;
  }

  .pat-field-grow {
    flex: 1;
    min-width: 180px;
  }

  .pat-label {
    font-size: 12px;
    font-weight: 600;
    color: var(--ink-soft);
  }

  .pat-input,
  .pat-select {
    height: 34px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background-color: var(--input);
    color: var(--ink);
    font-size: 13px;
    box-sizing: border-box;
  }

  .pat-input {
    padding: 0 10px;
  }

  .pat-select {
    padding: 0 28px 0 10px;
  }

  .scope-fieldset {
    margin: 0;
    padding: 10px;
    border-radius: 10px;
    border: 1px solid var(--line);
    background: var(--paper);
  }

  .scope-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(210px, 1fr));
    gap: 8px;
    margin-top: 6px;
  }

  .scope-item {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    font-size: 12.3px;
    color: var(--ink-soft);
    cursor: pointer;
  }

  .scope-item input {
    margin-top: 2px;
  }

  .scope-text {
    display: flex;
    flex-direction: column;
    gap: 1px;
    min-width: 0;
  }

  .scope-name {
    font-size: 12px;
    font-weight: 620;
    color: var(--ink);
  }

  .scope-hint {
    font-size: 11.4px;
    color: var(--muted);
    line-height: 1.35;
  }

  .mcp-guard-note {
    padding: 9px 11px;
    border-radius: 8px;
    background: var(--mint-soft);
    color: var(--ink);
    font-size: 12.3px;
    line-height: 1.45;
  }

  .pat-error {
    padding: 8px 10px;
    border-radius: 8px;
    background: var(--danger-soft);
    color: var(--danger);
    font-size: 12.4px;
  }

  .pat-primary-btn,
  .pat-secondary-btn,
  .pat-revoke-btn {
    padding: 7px 12px;
    border-radius: 8px;
    font-size: 12.5px;
    font-weight: 560;
    flex: none;
  }

  .pat-primary-btn {
    background: var(--accent);
    color: var(--accent-ink);
  }

  .pat-primary-btn:disabled {
    opacity: 0.55;
  }

  .pat-secondary-btn {
    background: var(--card);
    color: var(--ink-soft);
    border: 1px solid var(--line);
  }

  .pat-revoke-btn {
    background: var(--danger-soft);
    color: var(--danger);
  }

  .pat-list-wrap {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding-top: 8px;
    border-top: 1px solid var(--line);
  }

  .pat-list-heading {
    margin: 0;
    font-size: 13px;
    font-weight: 630;
    color: var(--ink);
  }

  .pat-empty {
    margin: 0;
    font-size: 12.5px;
    color: var(--muted);
  }

  .pat-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .pat-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 10px 12px;
    border-radius: 9px;
    border: 1px solid var(--line);
    background: var(--paper);
    flex-wrap: wrap;
  }

  .pat-row-main {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
    flex: 1;
  }

  .pat-row-top {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }

  .pat-row-name {
    font-size: 13.2px;
    color: var(--ink);
  }

  .pat-prefix {
    font-size: 11.5px;
    color: var(--muted);
  }

  .pat-scopes {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }

  .scope-pill {
    font-size: 11px;
    padding: 1px 6px;
    border-radius: 999px;
    background: var(--input);
    border: 1px solid var(--line);
    color: var(--ink-soft);
  }

  .pat-meta {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    font-size: 11.5px;
    color: var(--muted);
  }
</style>
