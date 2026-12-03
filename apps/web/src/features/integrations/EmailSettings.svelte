<script lang="ts">
  import { onDestroy } from 'svelte';
  import { toast } from '../../lib/ui/toastStore.svelte';
  import { authStore as defaultAuthStore, type AuthStore } from '../auth/authStore.svelte';

  export interface ImapSettingsView {
    enabled: boolean;
    host: string;
    port: number;
    username: string;
    has_password: boolean;
    folder: string;
    archive_folder: string | null;
    plus_address_filter: string | null;
    poll_interval_secs: number;
    use_idle: boolean;
  }

  export interface EmailInboxView {
    id: string;
    label: string;
    target_project_id: string | null;
    enabled: boolean;
    masked_slug_preview: string;
    webhook_url_preview: string;
    has_webhook_secret: boolean;
    sender_allowlist: string[];
    strip_reply_forward_prefixes: boolean;
    parse_capture_tokens: boolean;
    imap: ImapSettingsView | null;
    created_at: number;
    updated_at: number;
  }

  interface GetEmailIntegrationResponse {
    inbox: EmailInboxView | null;
    public_url: string;
  }

  interface RotateEmailResponse {
    inbox: EmailInboxView;
    secret_slug: string;
    webhook_url: string;
    webhook_secret?: string | null;
  }

  interface Props {
    store?: AuthStore;
    fetchImpl?: typeof fetch;
  }

  let { store = defaultAuthStore, fetchImpl }: Props = $props();

  const PLACEHOLDER_SLUG = 'od_eml_REPLACE_WITH_YOUR_SECRET_SLUG';

  let loading = $state(false);
  let rotateBusy = $state(false);
  let saveBusy = $state(false);
  let deleteBusy = $state(false);
  let errorMsg = $state<string | null>(null);

  let inbox = $state<EmailInboxView | null>(null);
  let rotateWithHmac = $state(false);

  // Strictly ephemeral 1-time secrets — cleared on dismiss/destroy, never written to localStorage.
  let revealedWebhookUrl = $state<string | null>(null);
  let revealedWebhookSecret = $state<string | null>(null);

  // Allowlist & subject parsing form state
  let allowlistText = $state('');
  let stripPrefixes = $state(true);
  let parseCaptureTokens = $state(true);

  // IMAP TLS mailbox configuration form state
  let imapEnabled = $state(false);
  let imapHost = $state('');
  let imapPort = $state(993);
  let imapUsername = $state('');
  let imapPassword = $state('');
  let imapFolder = $state('INBOX');
  let imapArchiveFolder = $state('Archive');
  let imapPlusAddress = $state('');
  let imapPollIntervalSecs = $state(60);
  let imapUseIdle = $state(true);

  const baseUrl = $derived.by(() => {
    const trimmed = store.serverUrl.trim().replace(/\/+$/, '');
    return trimmed || 'http://localhost:8080';
  });

  const activeWebhookUrlForSnippet = $derived.by(() => {
    if (revealedWebhookUrl) return revealedWebhookUrl;
    return `${baseUrl}/api/v1/inbound/email/${PLACEHOLDER_SLUG}`;
  });

  const cloudflareWorkerSnippet = $derived.by(() => {
    const targetUrl = activeWebhookUrlForSnippet;
    const includeSigComment = Boolean(revealedWebhookSecret || inbox?.has_webhook_secret);
    const sigLines = includeSigComment
      ? `    // Optional: set OPENDING_EMAIL_SECRET in Cloudflare Worker secrets for HMAC verification
    // headers["X-OpenDing-Email-Signature"] = "sha256=" + await hmacSha256Hex(env.OPENDING_EMAIL_SECRET, body);
`
      : '';
    return `export default {
  async email(message, env, ctx) {
    const raw = await new Response(message.raw).text();
    const body = JSON.stringify({
      from: message.from,
      to: message.to,
      raw,
    });
    const headers = { "Content-Type": "application/json" };
${sigLines}    const res = await fetch(${JSON.stringify(targetUrl)}, {
      method: "POST",
      headers,
      body,
    });
    if (!res.ok) {
      throw new Error(\`OpenDing email ingest failed: \${res.status}\`);
    }
  },
};`;
  });

  function applyInboxToForm(next: EmailInboxView | null): void {
    inbox = next;
    if (!next) {
      allowlistText = '';
      stripPrefixes = true;
      parseCaptureTokens = true;
      imapEnabled = false;
      imapHost = '';
      imapPort = 993;
      imapUsername = '';
      imapPassword = '';
      imapFolder = 'INBOX';
      imapArchiveFolder = 'Archive';
      imapPlusAddress = '';
      imapPollIntervalSecs = 60;
      imapUseIdle = true;
      return;
    }
    allowlistText = next.sender_allowlist.join('\n');
    stripPrefixes = next.strip_reply_forward_prefixes;
    parseCaptureTokens = next.parse_capture_tokens;
    if (next.imap) {
      imapEnabled = next.imap.enabled;
      imapHost = next.imap.host;
      imapPort = next.imap.port;
      imapUsername = next.imap.username;
      imapFolder = next.imap.folder || 'INBOX';
      imapArchiveFolder = next.imap.archive_folder ?? '';
      imapPlusAddress = next.imap.plus_address_filter ?? '';
      imapPollIntervalSecs = next.imap.poll_interval_secs || 60;
      imapUseIdle = next.imap.use_idle;
    } else {
      imapEnabled = false;
      imapHost = '';
      imapPort = 993;
      imapUsername = '';
      imapFolder = 'INBOX';
      imapArchiveFolder = 'Archive';
      imapPlusAddress = '';
      imapPollIntervalSecs = 60;
      imapUseIdle = true;
    }
    imapPassword = '';
  }

  type FetchInit = NonNullable<Parameters<typeof fetch>[1]>;

  function doFetch(path: string, init: FetchInit = {}): Promise<Response> {
    const fn = fetchImpl ?? ((input: Parameters<typeof fetch>[0], opts?: FetchInit) => globalThis.fetch(input, opts));
    const headers = new Headers(init.headers);
    if (init.body !== undefined && !headers.has('Content-Type')) {
      headers.set('Content-Type', 'application/json');
    }
    headers.set('Accept', 'application/json');
    return fn(`${baseUrl}${path}`, {
      ...init,
      credentials: 'include',
      headers,
    });
  }

  async function extractError(res: Response): Promise<string> {
    try {
      const parsed = (await res.json()) as { message?: string };
      if (parsed.message) return parsed.message;
    } catch {
      // Fallback to HTTP status
    }
    return res.statusText || `Request failed (${res.status})`;
  }

  async function loadConfig(): Promise<void> {
    if (!store.isAuthenticated) {
      applyInboxToForm(null);
      return;
    }
    loading = true;
    errorMsg = null;
    try {
      const res = await doFetch('/api/v1/integrations/email', { method: 'GET' });
      if (!res.ok) {
        throw new Error(await extractError(res));
      }
      const data = (await res.json()) as GetEmailIntegrationResponse;
      applyInboxToForm(data.inbox);
    } catch (err) {
      errorMsg = err instanceof Error ? err.message : 'Failed to load email integration settings.';
    } finally {
      loading = false;
    }
  }

  $effect(() => {
    if (store.isAuthenticated) {
      void loadConfig();
    } else {
      applyInboxToForm(null);
      revealedWebhookUrl = null;
      revealedWebhookSecret = null;
    }
  });

  onDestroy(() => {
    revealedWebhookUrl = null;
    revealedWebhookSecret = null;
    imapPassword = '';
  });

  async function handleRotateAddress(): Promise<void> {
    if (!store.isAuthenticated || rotateBusy) return;
    rotateBusy = true;
    errorMsg = null;
    try {
      const res = await doFetch('/api/v1/integrations/email/rotate', {
        method: 'POST',
        body: JSON.stringify({
          rotate_webhook_secret: rotateWithHmac,
        }),
      });
      if (!res.ok) {
        throw new Error(await extractError(res));
      }
      const created = (await res.json()) as RotateEmailResponse;
      applyInboxToForm(created.inbox);
      revealedWebhookUrl = created.webhook_url;
      revealedWebhookSecret = created.webhook_secret ?? null;
      toast.show('Rotated secret Email-to-Inbox webhook address');
    } catch (err) {
      errorMsg = err instanceof Error ? err.message : 'Failed to rotate email webhook address.';
    } finally {
      rotateBusy = false;
    }
  }

  async function handleSaveSettings(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (!store.isAuthenticated || saveBusy) return;
    saveBusy = true;
    errorMsg = null;
    try {
      const allowlist = allowlistText
        .split(/[\n,]+/)
        .map((s) => s.trim())
        .filter((s) => s.length > 0);

      const imapPayload =
        imapEnabled || imapHost.trim().length > 0 || imapUsername.trim().length > 0
          ? {
              enabled: imapEnabled,
              host: imapHost.trim(),
              port: Number(imapPort) || 993,
              username: imapUsername.trim(),
              ...(imapPassword.length > 0 ? { password: imapPassword } : {}),
              folder: imapFolder.trim() || 'INBOX',
              archive_folder: imapArchiveFolder.trim() || null,
              plus_address_filter: imapPlusAddress.trim() || null,
              poll_interval_secs: Number(imapPollIntervalSecs) || 60,
              use_idle: imapUseIdle,
            }
          : undefined;

      const res = await doFetch('/api/v1/integrations/email/settings', {
        method: 'PUT',
        body: JSON.stringify({
          sender_allowlist: allowlist,
          strip_reply_forward_prefixes: stripPrefixes,
          parse_capture_tokens: parseCaptureTokens,
          ...(imapPayload ? { imap: imapPayload } : {}),
        }),
      });
      if (!res.ok) {
        throw new Error(await extractError(res));
      }
      const updated = (await res.json()) as EmailInboxView;
      applyInboxToForm(updated);
      toast.show('Saved Email-to-Inbox settings');
    } catch (err) {
      errorMsg = err instanceof Error ? err.message : 'Failed to save email settings.';
    } finally {
      saveBusy = false;
    }
  }

  async function handleDeleteInbox(): Promise<void> {
    if (!store.isAuthenticated || !inbox || deleteBusy) return;
    deleteBusy = true;
    errorMsg = null;
    try {
      const res = await doFetch(`/api/v1/integrations/email/${encodeURIComponent(inbox.id)}`, {
        method: 'DELETE',
      });
      if (!res.ok) {
        throw new Error(await extractError(res));
      }
      applyInboxToForm(null);
      revealedWebhookUrl = null;
      revealedWebhookSecret = null;
      toast.show('Deleted Email-to-Inbox configuration');
    } catch (err) {
      errorMsg = err instanceof Error ? err.message : 'Failed to delete email inbox.';
    } finally {
      deleteBusy = false;
    }
  }

  function dismissRevealedSecret(): void {
    revealedWebhookUrl = null;
    revealedWebhookSecret = null;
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
  class="email-card"
  data-testid="email-settings-section"
  aria-label="Email-to-Inbox Ingestion"
>
  <div class="email-head">
    <h2 class="email-title">Email-to-Inbox Ingestion</h2>
    <span class="email-badge" data-testid="email-status-badge">
      {#if loading}
        Loading…
      {:else if inbox?.enabled}
        Active
      {:else}
        Not configured
      {/if}
    </span>
  </div>

  <p class="email-desc">
    Forward emails straight into your OpenDing Inbox without opening SMTP port 25 — use an
    authenticated inbound HTTP webhook (Cloudflare Email Workers, Postmark, Mailgun, Postal)
    and/or a TLS-encrypted IMAP IDLE mailbox worker.
  </p>

  {#if !store.isAuthenticated}
    <p class="email-auth-hint" data-testid="email-auth-hint">
      Sign in to your OpenDing server to generate a secret inbound webhook URL or configure IMAP
      mailbox ingestion.
    </p>
  {/if}

  {#if errorMsg}
    <div class="email-error" role="alert" data-testid="email-error-banner">{errorMsg}</div>
  {/if}

  <div class="email-subcard">
    <div class="sub-head">
      <h3 class="sub-title">Path 1 — Inbound HTTP Webhook</h3>
      {#if inbox}
        <code class="masked-preview" data-testid="email-masked-url">{inbox.webhook_url_preview}</code>
      {/if}
    </div>

    <div class="rotate-row">
      <button
        type="button"
        class="email-primary-btn"
        data-testid="email-rotate-btn"
        disabled={!store.isAuthenticated || rotateBusy}
        onclick={() => void handleRotateAddress()}
      >
        {#if rotateBusy}
          Rotating…
        {:else if inbox}
          Rotate Secret Address
        {:else}
          Generate Secret Address
        {/if}
      </button>

      <label class="inline-check">
        <input
          type="checkbox"
          bind:checked={rotateWithHmac}
          data-testid="email-rotate-hmac-toggle"
          disabled={!store.isAuthenticated || rotateBusy}
        />
        <span>Also generate HMAC signing secret</span>
      </label>

      {#if inbox}
        <button
          type="button"
          class="email-danger-btn"
          data-testid="email-delete-btn"
          disabled={deleteBusy}
          onclick={() => void handleDeleteInbox()}
        >
          {deleteBusy ? 'Deleting…' : 'Delete Address'}
        </button>
      {/if}
    </div>

    {#if revealedWebhookUrl}
      <div
        class="email-reveal"
        role="region"
        aria-label="New inbound webhook address"
        data-testid="email-revealed-box"
      >
        <div class="reveal-warn">
          <strong>Copy your secret webhook URL now.</strong> Only its SHA-256 hash is stored on the
          server; after you dismiss this banner it cannot be retrieved again.
        </div>
        <div class="reveal-row">
          <code class="secret-code" data-testid="email-revealed-url">{revealedWebhookUrl}</code>
          <button
            type="button"
            class="email-primary-btn"
            data-testid="email-copy-url-btn"
            onclick={() => void copyText(revealedWebhookUrl ?? '', 'inbound webhook URL')}
          >
            Copy URL
          </button>
          <button
            type="button"
            class="email-secondary-btn"
            data-testid="email-dismiss-reveal-btn"
            onclick={dismissRevealedSecret}
          >
            Done
          </button>
        </div>

        {#if revealedWebhookSecret}
          <div class="reveal-row">
            <span class="secret-label">HMAC Secret (<code>X-OpenDing-Email-Signature</code>):</span>
            <code class="secret-code" data-testid="email-revealed-secret">{revealedWebhookSecret}</code>
            <button
              type="button"
              class="email-secondary-btn"
              data-testid="email-copy-secret-btn"
              onclick={() => void copyText(revealedWebhookSecret ?? '', 'HMAC webhook secret')}
            >
              Copy Secret
            </button>
          </div>
        {/if}
      </div>
    {/if}

    <div class="snippet-box" data-testid="email-cloudflare-snippet-box">
      <div class="snippet-head">
        <div>
          <h4 class="snippet-title">Cloudflare Email Worker</h4>
          <span class="snippet-sub">worker.js — forwards raw RFC 822 over HTTPS</span>
        </div>
        <button
          type="button"
          class="email-secondary-btn"
          data-testid="email-copy-cf-btn"
          onclick={() => void copyText(cloudflareWorkerSnippet, 'Cloudflare Email Worker snippet')}
        >
          Copy Snippet
        </button>
      </div>
      <pre class="snippet-code"><code data-testid="email-cf-snippet">{cloudflareWorkerSnippet}</code></pre>
    </div>
  </div>

  <form class="email-form" onsubmit={(e) => void handleSaveSettings(e)}>
    <div class="email-subcard">
      <h3 class="sub-title">Sender Allowlist &amp; Subject Parsing</h3>
      <label class="field-label" for="email-allowlist-input">
        Allowed Senders (one email or <code>@domain.com</code> per line; leave blank to allow any sender)
      </label>
      <textarea
        id="email-allowlist-input"
        class="email-textarea"
        rows="3"
        placeholder="alice@example.com&#10;@yourcompany.com"
        bind:value={allowlistText}
        data-testid="email-allowlist-input"
        disabled={!store.isAuthenticated || saveBusy}
      ></textarea>

      <div class="toggles-row">
        <label class="inline-check">
          <input
            type="checkbox"
            bind:checked={stripPrefixes}
            data-testid="email-strip-prefixes-toggle"
            disabled={!store.isAuthenticated || saveBusy}
          />
          <span>Strip <code>Re:</code> / <code>Fwd:</code> subject prefixes</span>
        </label>
        <label class="inline-check">
          <input
            type="checkbox"
            bind:checked={parseCaptureTokens}
            data-testid="email-parse-tokens-toggle"
            disabled={!store.isAuthenticated || saveBusy}
          />
          <span>Parse capture tokens (<code>#tag</code>, <code>~effort</code>, deadline, schedule)</span>
        </label>
      </div>
    </div>

    <div class="email-subcard" data-testid="email-imap-section">
      <div class="sub-head">
        <h3 class="sub-title">Path 2 — IMAP TLS Mailbox Worker</h3>
        <label class="inline-check">
          <input
            type="checkbox"
            bind:checked={imapEnabled}
            data-testid="email-imap-enabled"
            disabled={!store.isAuthenticated || saveBusy}
          />
          <span>Enable IMAP TLS polling / IDLE</span>
        </label>
      </div>

      <p class="imap-hint">
        Passwords are encrypted at rest with AES-256-GCM (HKDF-SHA256) and are never returned by the
        server after saving. TLS is strictly required.
      </p>

      <div class="imap-grid">
        <label class="field">
          <span class="field-label">IMAP Host</span>
          <input
            type="text"
            class="email-input"
            placeholder="imap.fastmail.com"
            bind:value={imapHost}
            data-testid="email-imap-host"
            disabled={!store.isAuthenticated || saveBusy}
          />
        </label>

        <label class="field">
          <span class="field-label">TLS Port</span>
          <input
            type="number"
            min="1"
            max="65535"
            class="email-input"
            bind:value={imapPort}
            data-testid="email-imap-port"
            disabled={!store.isAuthenticated || saveBusy}
          />
        </label>

        <label class="field">
          <span class="field-label">Username</span>
          <input
            type="text"
            class="email-input"
            placeholder="you@fastmail.com"
            autocomplete="username"
            bind:value={imapUsername}
            data-testid="email-imap-username"
            disabled={!store.isAuthenticated || saveBusy}
          />
        </label>

        <label class="field">
          <span class="field-label">
            App Password
            {#if inbox?.imap?.has_password}
              <span class="stored-pill" data-testid="email-imap-password-stored">Stored (encrypted)</span>
            {/if}
          </span>
          <input
            type="password"
            class="email-input"
            autocomplete="new-password"
            placeholder={inbox?.imap?.has_password
              ? 'Leave blank to keep stored password'
              : 'Enter IMAP app password'}
            bind:value={imapPassword}
            data-testid="email-imap-password"
            disabled={!store.isAuthenticated || saveBusy}
          />
        </label>

        <label class="field">
          <span class="field-label">Source Folder</span>
          <input
            type="text"
            class="email-input"
            placeholder="INBOX"
            bind:value={imapFolder}
            data-testid="email-imap-folder"
            disabled={!store.isAuthenticated || saveBusy}
          />
        </label>

        <label class="field">
          <span class="field-label">Archive Folder</span>
          <input
            type="text"
            class="email-input"
            placeholder="Archive"
            bind:value={imapArchiveFolder}
            data-testid="email-imap-archive-folder"
            disabled={!store.isAuthenticated || saveBusy}
          />
        </label>

        <label class="field">
          <span class="field-label">Plus-Address Filter (optional)</span>
          <input
            type="text"
            class="email-input"
            placeholder="+opending"
            bind:value={imapPlusAddress}
            data-testid="email-imap-plus-filter"
            disabled={!store.isAuthenticated || saveBusy}
          />
        </label>

        <label class="field">
          <span class="field-label">Poll Interval (seconds)</span>
          <input
            type="number"
            min="15"
            max="900"
            class="email-input"
            bind:value={imapPollIntervalSecs}
            data-testid="email-imap-poll-interval"
            disabled={!store.isAuthenticated || saveBusy}
          />
        </label>
      </div>

      <div class="save-row">
        <label class="inline-check">
          <input
            type="checkbox"
            bind:checked={imapUseIdle}
            data-testid="email-imap-idle-toggle"
            disabled={!store.isAuthenticated || saveBusy}
          />
          <span>Use IMAP IDLE push when supported</span>
        </label>

        <button
          type="submit"
          class="email-primary-btn"
          data-testid="email-save-settings-btn"
          disabled={!store.isAuthenticated || saveBusy}
        >
          {saveBusy ? 'Saving…' : 'Save Email Settings'}
        </button>
      </div>
    </div>
  </form>
</section>

<style>
  .email-card {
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

  .email-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
  }

  .email-title {
    margin: 0;
    font-size: 14.5px;
    font-weight: 650;
    color: var(--ink);
  }

  .email-badge {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--ink-soft);
    background: var(--input);
    border: 1px solid var(--line);
    border-radius: 999px;
    padding: 2px 9px;
  }

  .email-desc,
  .imap-hint,
  .email-auth-hint {
    margin: 0;
    font-size: 12.6px;
    color: var(--muted);
    line-height: 1.45;
  }

  .email-error {
    padding: 8px 10px;
    border-radius: 8px;
    background: var(--danger-soft);
    color: var(--danger);
    font-size: 12.4px;
  }

  .email-form {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .email-subcard {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px;
    border-radius: 10px;
    background: var(--input);
    border: 1px solid var(--line);
  }

  .sub-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
  }

  .sub-title {
    margin: 0;
    font-size: 12.5px;
    font-weight: 660;
    color: var(--ink);
  }

  .masked-preview {
    font-size: 11.5px;
    padding: 2px 8px;
    border-radius: 999px;
    background: var(--card);
    border: 1px solid var(--line);
    color: var(--ink-soft);
    overflow-wrap: anywhere;
  }

  .rotate-row,
  .toggles-row,
  .save-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
  }

  .rotate-row {
    justify-content: flex-start;
  }

  .inline-check {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 12.2px;
    color: var(--ink-soft);
    cursor: pointer;
  }

  .email-reveal {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 12px;
    border-radius: 9px;
    background: var(--mint-soft);
    border: 1px solid var(--select-border);
  }

  .reveal-warn {
    font-size: 12.2px;
    color: var(--ink);
    line-height: 1.4;
  }

  .reveal-row {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }

  .secret-label {
    font-size: 11.8px;
    color: var(--ink-soft);
  }

  .secret-code {
    flex: 1 1 220px;
    padding: 5px 8px;
    border-radius: 7px;
    background: var(--card);
    border: 1px solid var(--line);
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 11.8px;
    color: var(--ink);
    overflow-wrap: anywhere;
  }

  .snippet-box {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px;
    border-radius: 9px;
    background: var(--card);
    border: 1px solid var(--line);
  }

  .snippet-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
  }

  .snippet-title {
    margin: 0;
    font-size: 12.2px;
    font-weight: 640;
    color: var(--ink);
  }

  .snippet-sub {
    font-size: 11.3px;
    color: var(--muted);
  }

  .snippet-code {
    margin: 0;
    padding: 9px 10px;
    border-radius: 7px;
    background: var(--input);
    border: 1px solid var(--line);
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 11.4px;
    line-height: 1.45;
    color: var(--ink);
    overflow-x: auto;
  }

  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .field-label {
    font-size: 11.8px;
    font-weight: 600;
    color: var(--ink-soft);
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }

  .stored-pill {
    font-size: 10.5px;
    padding: 1px 6px;
    border-radius: 999px;
    background: var(--mint-soft);
    border: 1px solid var(--line);
    color: var(--ink);
  }

  .email-input,
  .email-textarea {
    width: 100%;
    padding: 7px 9px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: var(--card);
    color: var(--ink);
    font-size: 12.5px;
    box-sizing: border-box;
  }

  .email-textarea {
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    resize: vertical;
  }

  .imap-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(190px, 1fr));
    gap: 10px;
  }

  .email-primary-btn,
  .email-secondary-btn,
  .email-danger-btn {
    padding: 6px 12px;
    border-radius: 8px;
    font-size: 12.2px;
    font-weight: 600;
    cursor: pointer;
    border: 1px solid transparent;
  }

  .email-primary-btn {
    background: var(--accent);
    color: var(--accent-ink);
  }

  .email-secondary-btn {
    background: var(--card);
    border-color: var(--line);
    color: var(--ink);
  }

  .email-danger-btn {
    background: var(--danger-soft);
    border-color: transparent;
    color: var(--danger);
  }

  .email-primary-btn:disabled,
  .email-secondary-btn:disabled,
  .email-danger-btn:disabled {
    opacity: 0.55;
    cursor: not-allowed;
  }
</style>
