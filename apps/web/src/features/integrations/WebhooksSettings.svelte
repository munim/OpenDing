<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { toast } from '../../lib/ui/toastStore.svelte';
  import { authStore as defaultAuthStore, type AuthStore } from '../auth/authStore.svelte';

  export type WebhookEventName =
    | 'task.created'
    | 'task.updated'
    | 'task.completed'
    | 'task.reopened'
    | 'task.trashed'
    | 'project.created'
    | 'project.completed'
    | 'share.member_added';

  export type WebhookEndpointStatus = 'active' | 'paused' | 'disabled';
  export type WebhookDeliveryStatus = 'pending' | 'delivered' | 'failed';

  export interface WebhookSummary {
    id: string;
    url: string;
    secret_masked: string;
    events: string[];
    enabled: boolean;
    status: WebhookEndpointStatus;
    consecutive_failures: number;
    paused_reason: string | null;
    created_at: number;
    updated_at: number;
  }

  export interface WebhookDeliverySummary {
    id: string;
    webhook_id: string;
    event_type: string;
    status: WebhookDeliveryStatus;
    attempt_count: number;
    response_status: number | null;
    response_body: string | null;
    latency_ms: number | null;
    next_attempt_at: number | null;
    delivered_at: number | null;
    created_at: number;
  }

  interface ListWebhooksResponse {
    webhooks: WebhookSummary[];
    available_events?: string[];
  }

  interface WebhookWithSecretResponse {
    webhook: WebhookSummary;
    secret: string;
  }

  interface UpdateWebhookResponse {
    webhook: WebhookSummary;
  }

  interface TestPingResponse {
    ok: boolean;
    delivery: WebhookDeliverySummary;
  }

  interface ListDeliveriesResponse {
    deliveries: WebhookDeliverySummary[];
  }

  interface RedeliverResponse {
    delivery: WebhookDeliverySummary;
  }

  interface WebhookEventSpec {
    id: WebhookEventName;
    label: string;
    hint: string;
  }

  const ALL_WEBHOOK_EVENTS: readonly WebhookEventSpec[] = [
    { id: 'task.created', label: 'task.created', hint: 'New task created' },
    { id: 'task.updated', label: 'task.updated', hint: 'Title, notes, move, deadline, or effort' },
    { id: 'task.completed', label: 'task.completed', hint: 'Task marked completed' },
    { id: 'task.reopened', label: 'task.reopened', hint: 'Completed/canceled task reopened' },
    { id: 'task.trashed', label: 'task.trashed', hint: 'Task moved to Trash' },
    { id: 'project.created', label: 'project.created', hint: 'New project created' },
    { id: 'project.completed', label: 'project.completed', hint: 'Project marked completed' },
    { id: 'share.member_added', label: 'share.member_added', hint: 'Collaborator joined share' },
  ];

  interface Props {
    store?: AuthStore;
    fetchImpl?: typeof fetch;
  }

  let { store = defaultAuthStore, fetchImpl }: Props = $props();

  let webhooks = $state<WebhookSummary[]>([]);
  let loading = $state(false);
  let errorMsg = $state<string | null>(null);

  // Create form state
  let newUrl = $state('');
  let newEvents = $state<WebhookEventName[]>(['task.created', 'task.completed']);
  let createBusy = $state(false);

  // Inline edit state
  let editingId = $state<string | null>(null);
  let editUrl = $state('');
  let editEvents = $state<WebhookEventName[]>([]);
  let editBusy = $state(false);

  // Per-row action busy trackers
  let busyWebhookId = $state<string | null>(null);
  let testingId = $state<string | null>(null);
  let lastTestBanner = $state<{ webhookId: string; ok: boolean; text: string } | null>(null);

  // Strictly ephemeral 1-time secret display (cleared on dismiss/destroy)
  let revealedSecret = $state<{
    secret: string;
    url: string;
    kind: 'created' | 'rotated';
  } | null>(null);

  // Delivery history inspector state
  let inspectedWebhookId = $state<string | null>(null);
  let deliveries = $state<WebhookDeliverySummary[]>([]);
  let deliveriesLoading = $state(false);
  let redeliveringId = $state<string | null>(null);

  // Automation presets tab
  let activePreset = $state<'n8n' | 'home_assistant'>('n8n');

  let loadedForUserId = $state<string | null>(null);

  const serverBaseUrl = $derived.by(() => {
    const base = store.serverUrl.trim().replace(/\/+$/, '');
    return base || 'http://localhost:8080';
  });

  const n8nWorkflowPreset = $derived(
    JSON.stringify(
      {
        name: 'OpenDing Webhook -> Verify HMAC-SHA256 & Route',
        nodes: [
          {
            id: 'opending-webhook-trigger',
            name: 'OpenDing Webhook',
            type: 'n8n-nodes-base.webhook',
            typeVersion: 2,
            position: [240, 300],
            parameters: {
              httpMethod: 'POST',
              path: 'opending-events',
              responseMode: 'onReceived',
              options: { rawBody: true },
            },
          },
          {
            id: 'opending-verify-hmac',
            name: 'Verify X-OpenDing-Signature-256',
            type: 'n8n-nodes-base.code',
            typeVersion: 2,
            position: [520, 300],
            parameters: {
              jsCode: [
                "const crypto = require('crypto');",
                "const secret = $env.OPENDING_WEBHOOK_SECRET || 'whsec_REPLACE_ME';",
                "const ts = $input.first().json.headers['x-opending-timestamp'];",
                "const sig = $input.first().json.headers['x-opending-signature-256'] || '';",
                "const raw = $input.first().binary?.data ? Buffer.from($input.first().binary.data.data, 'base64').toString('utf8') : JSON.stringify($input.first().json.body);",
                "const expected = 'sha256=' + crypto.createHmac('sha256', secret).update(`${ts}.${raw}`).digest('hex');",
                "if (!crypto.timingSafeEqual(Buffer.from(sig), Buffer.from(expected))) {",
                "  throw new Error('Invalid OpenDing HMAC-SHA256 signature');",
                '}',
                'return [{ json: { event: $input.first().json.body.event, data: $input.first().json.body.data } }];',
              ].join('\n'),
            },
          },
        ],
        connections: {
          'OpenDing Webhook': {
            main: [[{ node: 'Verify X-OpenDing-Signature-256', type: 'main', index: 0 }]],
          },
        },
        active: false,
      },
      null,
      2,
    ),
  );

  const homeAssistantYamlPreset = $derived(
    [
      '# Home Assistant automation (automations.yaml)',
      '# For homelab LAN targets, set OPENDING_ALLOW_PRIVATE_WEBHOOKS=true on OpenDing server.',
      '- id: opending_task_webhook',
      '  alias: "OpenDing: Notify on Task Events"',
      '  description: "Triggered by OpenDing outbound webhooks"',
      '  trigger:',
      '    - platform: webhook',
      '      webhook_id: opending_events_hook',
      '      allowed_methods:',
      '        - POST',
      '      local_only: true',
      '  condition:',
      '    - condition: template',
      '      value_template: "{{ trigger.json.event in [\'task.created\', \'task.completed\'] }}"',
      '  action:',
      '    - service: persistent_notification.create',
      '      data:',
      '        title: "OpenDing · {{ trigger.json.event }}"',
      '        message: >-',
      '          {{ trigger.json.data.title | default(trigger.json.data.task_id) }}',
      '          (delivery {{ trigger.headers[\'x-opending-delivery-id\'] | default(\'n/a\') }})',
      '  mode: queued',
    ].join('\n'),
  );

  function resolveFetch(): typeof fetch {
    return fetchImpl ?? ((input, init) => globalThis.fetch(input, init));
  }

  async function apiRequest<T>(path: string, init: Parameters<typeof fetch>[1] = {}): Promise<T> {
    const headers = new Headers(init.headers);
    headers.set('Accept', 'application/json');
    if (init.body !== undefined && !headers.has('Content-Type')) {
      headers.set('Content-Type', 'application/json');
    }
    const response = await resolveFetch()(`${serverBaseUrl}${path}`, {
      ...init,
      headers,
      credentials: 'include',
    });
    if (!response.ok) {
      let message = `Request failed (${response.status})`;
      try {
        const body = (await response.json()) as {
          message?: string;
          error?: { message?: string };
        };
        message = body.message ?? body.error?.message ?? message;
      } catch {
        // fallback to status message
      }
      throw new Error(message);
    }
    return (await response.json()) as T;
  }

  async function loadWebhooks(): Promise<void> {
    loading = true;
    errorMsg = null;
    try {
      const res = await apiRequest<ListWebhooksResponse>('/api/v1/webhooks');
      webhooks = res.webhooks;
    } catch (err) {
      errorMsg = err instanceof Error ? err.message : 'Failed to load webhooks.';
    } finally {
      loading = false;
    }
  }

  $effect(() => {
    const uid = store.isAuthenticated && store.user ? store.user.id : null;
    untrack(() => {
      if (uid && uid !== loadedForUserId) {
        loadedForUserId = uid;
        void loadWebhooks();
      } else if (!uid) {
        loadedForUserId = null;
        webhooks = [];
        deliveries = [];
        inspectedWebhookId = null;
        revealedSecret = null;
        lastTestBanner = null;
      }
    });
  });

  onDestroy(() => {
    revealedSecret = null;
  });

  function toggleNewEvent(ev: WebhookEventName): void {
    if (newEvents.includes(ev)) {
      newEvents = newEvents.filter((item) => item !== ev);
    } else {
      newEvents = [...newEvents, ev];
    }
  }

  function toggleEditEvent(ev: WebhookEventName): void {
    if (editEvents.includes(ev)) {
      editEvents = editEvents.filter((item) => item !== ev);
    } else {
      editEvents = [...editEvents, ev];
    }
  }

  async function handleCreateWebhook(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (!store.isAuthenticated || createBusy) return;
    errorMsg = null;

    const cleanUrl = newUrl.trim();
    if (!cleanUrl) {
      errorMsg = 'Enter a target HTTP(S) webhook URL.';
      return;
    }
    if (newEvents.length === 0) {
      errorMsg = 'Select at least one event to subscribe to.';
      return;
    }

    createBusy = true;
    try {
      const created = await apiRequest<WebhookWithSecretResponse>('/api/v1/webhooks', {
        method: 'POST',
        body: JSON.stringify({
          url: cleanUrl,
          events: [...newEvents],
          enabled: true,
        }),
      });
      webhooks = [...webhooks, created.webhook];
      revealedSecret = {
        secret: created.secret,
        url: created.webhook.url,
        kind: 'created',
      };
      newUrl = '';
      toast.show('Webhook registered');
    } catch (err) {
      errorMsg = err instanceof Error ? err.message : 'Could not create webhook.';
    } finally {
      createBusy = false;
    }
  }

  function startEdit(hook: WebhookSummary): void {
    editingId = hook.id;
    editUrl = hook.url;
    editEvents = hook.events.filter((e): e is WebhookEventName =>
      ALL_WEBHOOK_EVENTS.some((spec) => spec.id === e),
    );
    errorMsg = null;
  }

  function cancelEdit(): void {
    editingId = null;
    editUrl = '';
    editEvents = [];
  }

  async function handleSaveEdit(webhookId: string): Promise<void> {
    if (editBusy) return;
    errorMsg = null;
    const cleanUrl = editUrl.trim();
    if (!cleanUrl) {
      errorMsg = 'Target URL cannot be empty.';
      return;
    }
    if (editEvents.length === 0) {
      errorMsg = 'Select at least one event.';
      return;
    }

    editBusy = true;
    try {
      const res = await apiRequest<UpdateWebhookResponse>(`/api/v1/webhooks/${webhookId}`, {
        method: 'PATCH',
        body: JSON.stringify({
          url: cleanUrl,
          events: [...editEvents],
        }),
      });
      webhooks = webhooks.map((item) => (item.id === webhookId ? res.webhook : item));
      cancelEdit();
      toast.show('Webhook updated');
    } catch (err) {
      errorMsg = err instanceof Error ? err.message : 'Could not update webhook.';
    } finally {
      editBusy = false;
    }
  }

  async function handleToggleEnabled(hook: WebhookSummary, nextEnabled: boolean): Promise<void> {
    busyWebhookId = hook.id;
    errorMsg = null;
    try {
      const res = await apiRequest<UpdateWebhookResponse>(`/api/v1/webhooks/${hook.id}`, {
        method: 'PATCH',
        body: JSON.stringify({ enabled: nextEnabled }),
      });
      webhooks = webhooks.map((item) => (item.id === hook.id ? res.webhook : item));
      toast.show(
        nextEnabled
          ? hook.status === 'paused'
            ? 'Webhook resumed and failure counter reset'
            : 'Webhook enabled'
          : 'Webhook disabled',
      );
    } catch (err) {
      errorMsg = err instanceof Error ? err.message : 'Could not update webhook state.';
    } finally {
      busyWebhookId = null;
    }
  }

  async function handleRotateSecret(hook: WebhookSummary): Promise<void> {
    busyWebhookId = hook.id;
    errorMsg = null;
    try {
      const res = await apiRequest<WebhookWithSecretResponse>(
        `/api/v1/webhooks/${hook.id}/rotate-secret`,
        { method: 'POST' },
      );
      webhooks = webhooks.map((item) => (item.id === hook.id ? res.webhook : item));
      revealedSecret = {
        secret: res.secret,
        url: res.webhook.url,
        kind: 'rotated',
      };
      toast.show('Webhook signing secret rotated');
    } catch (err) {
      errorMsg = err instanceof Error ? err.message : 'Could not rotate signing secret.';
    } finally {
      busyWebhookId = null;
    }
  }

  async function handleDeleteWebhook(hook: WebhookSummary): Promise<void> {
    busyWebhookId = hook.id;
    errorMsg = null;
    try {
      await apiRequest(`/api/v1/webhooks/${hook.id}`, { method: 'DELETE' });
      webhooks = webhooks.filter((item) => item.id !== hook.id);
      if (inspectedWebhookId === hook.id) {
        inspectedWebhookId = null;
        deliveries = [];
      }
      if (editingId === hook.id) {
        cancelEdit();
      }
      toast.show('Webhook deleted');
    } catch (err) {
      errorMsg = err instanceof Error ? err.message : 'Could not delete webhook.';
    } finally {
      busyWebhookId = null;
    }
  }

  async function loadDeliveries(webhookId: string): Promise<void> {
    deliveriesLoading = true;
    errorMsg = null;
    try {
      const res = await apiRequest<ListDeliveriesResponse>(
        `/api/v1/webhooks/${webhookId}/deliveries`,
      );
      deliveries = res.deliveries;
    } catch (err) {
      errorMsg = err instanceof Error ? err.message : 'Could not load delivery history.';
    } finally {
      deliveriesLoading = false;
    }
  }

  async function handleToggleInspect(webhookId: string): Promise<void> {
    if (inspectedWebhookId === webhookId) {
      inspectedWebhookId = null;
      deliveries = [];
      return;
    }
    inspectedWebhookId = webhookId;
    await loadDeliveries(webhookId);
  }

  async function handleTestPing(hook: WebhookSummary): Promise<void> {
    testingId = hook.id;
    errorMsg = null;
    try {
      const res = await apiRequest<TestPingResponse>(`/api/v1/webhooks/${hook.id}/test`, {
        method: 'POST',
      });
      const codeText =
        res.delivery.response_status !== null ? `HTTP ${res.delivery.response_status}` : 'No HTTP status';
      const latencyText =
        res.delivery.latency_ms !== null ? `${res.delivery.latency_ms} ms` : 'n/a';
      lastTestBanner = {
        webhookId: hook.id,
        ok: res.ok,
        text: res.ok
          ? `Test ping delivered (${codeText}, ${latencyText})`
          : `Test ping failed (${codeText}, ${latencyText})${res.delivery.response_body ? `: ${res.delivery.response_body}` : ''}`,
      };
      if (inspectedWebhookId === hook.id) {
        await loadDeliveries(hook.id);
      }
      toast.show(res.ok ? 'Webhook test ping succeeded' : 'Webhook test ping failed');
    } catch (err) {
      errorMsg = err instanceof Error ? err.message : 'Test ping failed.';
    } finally {
      testingId = null;
    }
  }

  async function handleRedeliver(webhookId: string, deliveryId: string): Promise<void> {
    redeliveringId = deliveryId;
    errorMsg = null;
    try {
      const res = await apiRequest<RedeliverResponse>(
        `/api/v1/webhooks/${webhookId}/redeliver/${deliveryId}`,
        { method: 'POST' },
      );
      deliveries = [res.delivery, ...deliveries];
      toast.show('Redelivery queued');
    } catch (err) {
      errorMsg = err instanceof Error ? err.message : 'Could not queue redelivery.';
    } finally {
      redeliveringId = null;
    }
  }

  async function copyText(text: string, label: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(text);
      toast.show(`Copied ${label}`);
    } catch {
      toast.show(`Copy failed — select ${label} manually`);
    }
  }

  function formatTimestamp(ms: number | null): string {
    if (!ms) return '—';
    try {
      return new Date(ms).toLocaleString();
    } catch {
      return String(ms);
    }
  }
</script>

<section
  class="wh-card"
  data-testid="webhooks-settings-section"
  aria-label="Outbound Webhooks"
>
  <div class="wh-head">
    <div>
      <h2 class="wh-title">Outbound Webhooks</h2>
      <p class="wh-desc">
        Deliver HMAC-SHA256 signed events (<code>X-OpenDing-Signature-256</code>) with automatic
        retries and circuit-breaker protection to n8n, Home Assistant, or your own automation server.
      </p>
    </div>
    {#if store.isAuthenticated}
      <button
        type="button"
        class="wh-secondary-btn"
        data-testid="webhooks-refresh-btn"
        disabled={loading}
        onclick={() => void loadWebhooks()}
      >
        {loading ? 'Refreshing…' : 'Refresh'}
      </button>
    {/if}
  </div>

  {#if !store.isAuthenticated}
    <p class="wh-auth-hint" data-testid="webhooks-auth-hint">
      Sign in to your OpenDing server to register and inspect outbound webhooks.
    </p>
  {:else}
    {#if errorMsg}
      <div class="wh-error" role="alert" data-testid="webhooks-error">{errorMsg}</div>
    {/if}

    {#if revealedSecret}
      <div
        class="wh-secret-box"
        role="region"
        aria-label="One-time webhook signing secret"
        data-testid="webhook-secret-reveal"
      >
        <div class="wh-secret-warn" data-testid="webhook-secret-once-warning">
          <strong>
            {revealedSecret.kind === 'created'
              ? 'Copy your webhook signing secret now.'
              : 'Copy your rotated signing secret now.'}
          </strong>
          This plaintext secret for <code>{revealedSecret.url}</code> is shown ONCE and encrypted
          with AES-256-GCM at rest.
        </div>
        <div class="wh-secret-row">
          <code class="wh-secret-value" data-testid="webhook-secret-value">
            {revealedSecret.secret}
          </code>
          <button
            type="button"
            class="wh-primary-btn"
            data-testid="webhook-copy-secret-btn"
            onclick={() => void copyText(revealedSecret?.secret ?? '', 'signing secret')}
          >
            Copy Secret
          </button>
          <button
            type="button"
            class="wh-secondary-btn"
            data-testid="webhook-dismiss-secret-btn"
            onclick={() => {
              revealedSecret = null;
            }}
          >
            Done
          </button>
        </div>
      </div>
    {/if}

    <form class="wh-create-form" onsubmit={(e) => void handleCreateWebhook(e)}>
      <div class="wh-field">
        <label class="wh-label" for="wh-new-url">Target Endpoint URL</label>
        <input
          id="wh-new-url"
          type="url"
          class="wh-input"
          data-testid="webhook-url-input"
          placeholder="https://n8n.example.com/webhook/opending-events"
          bind:value={newUrl}
          required
        />
      </div>

      <fieldset class="wh-events-fieldset">
        <legend class="wh-label">Subscribed Events ({newEvents.length} / {ALL_WEBHOOK_EVENTS.length})</legend>
        <div class="wh-events-grid">
          {#each ALL_WEBHOOK_EVENTS as ev (ev.id)}
            <label class="wh-event-checkbox">
              <input
                type="checkbox"
                checked={newEvents.includes(ev.id)}
                data-testid={`webhook-create-event-${ev.id}`}
                onchange={() => toggleNewEvent(ev.id)}
              />
              <span class="wh-event-meta">
                <code>{ev.label}</code>
                <span class="wh-event-hint">{ev.hint}</span>
              </span>
            </label>
          {/each}
        </div>
      </fieldset>

      <div class="wh-form-actions">
        <button
          type="submit"
          class="wh-primary-btn"
          data-testid="webhook-create-btn"
          disabled={createBusy}
        >
          {createBusy ? 'Adding Webhook…' : 'Add Webhook'}
        </button>
      </div>
    </form>

    {#if webhooks.length === 0 && !loading}
      <p class="wh-empty" data-testid="webhooks-empty">
        No outbound webhooks registered yet.
      </p>
    {:else}
      <div class="wh-list" data-testid="webhooks-list">
        {#each webhooks as hook (hook.id)}
          <article class="wh-item" data-testid={`webhook-row-${hook.id}`}>
            {#if hook.status === 'paused'}
              <div
                class="wh-paused-banner"
                role="alert"
                data-testid={`webhook-paused-banner-${hook.id}`}
              >
                <div class="wh-paused-copy">
                  <strong>Circuit breaker paused this endpoint.</strong>
                  <span>
                    {hook.paused_reason ??
                      `Auto-paused after ${hook.consecutive_failures} consecutive failures.`}
                  </span>
                </div>
                <button
                  type="button"
                  class="wh-primary-btn"
                  data-testid={`webhook-resume-btn-${hook.id}`}
                  disabled={busyWebhookId === hook.id}
                  onclick={() => void handleToggleEnabled(hook, true)}
                >
                  Resume
                </button>
              </div>
            {/if}

            {#if editingId === hook.id}
              <div class="wh-edit-panel" data-testid={`webhook-edit-form-${hook.id}`}>
                <div class="wh-field">
                  <label class="wh-label" for={`wh-edit-url-${hook.id}`}>Endpoint URL</label>
                  <input
                    id={`wh-edit-url-${hook.id}`}
                    type="url"
                    class="wh-input"
                    data-testid={`webhook-edit-url-${hook.id}`}
                    bind:value={editUrl}
                  />
                </div>
                <div class="wh-events-grid">
                  {#each ALL_WEBHOOK_EVENTS as ev (ev.id)}
                    <label class="wh-event-checkbox">
                      <input
                        type="checkbox"
                        checked={editEvents.includes(ev.id)}
                        data-testid={`webhook-edit-event-${hook.id}-${ev.id}`}
                        onchange={() => toggleEditEvent(ev.id)}
                      />
                      <code>{ev.label}</code>
                    </label>
                  {/each}
                </div>
                <div class="wh-row-actions">
                  <button
                    type="button"
                    class="wh-primary-btn"
                    data-testid={`webhook-save-edit-${hook.id}`}
                    disabled={editBusy}
                    onclick={() => void handleSaveEdit(hook.id)}
                  >
                    {editBusy ? 'Saving…' : 'Save Changes'}
                  </button>
                  <button
                    type="button"
                    class="wh-secondary-btn"
                    onclick={cancelEdit}
                  >
                    Cancel
                  </button>
                </div>
              </div>
            {:else}
              <div class="wh-item-top">
                <div class="wh-item-info">
                  <div class="wh-url-line">
                    <code class="wh-url">{hook.url}</code>
                    <span
                      class={`wh-status-pill wh-status-${hook.status}`}
                      data-testid={`webhook-status-${hook.id}`}
                    >
                      {hook.status}
                    </span>
                    {#if hook.consecutive_failures > 0}
                      <span class="wh-fail-pill" data-testid={`webhook-failures-${hook.id}`}>
                        {hook.consecutive_failures} failures
                      </span>
                    {/if}
                  </div>
                  <div class="wh-meta-line">
                    <span>Secret: <code data-testid={`webhook-masked-${hook.id}`}>{hook.secret_masked}</code></span>
                    <span>Events: {hook.events.join(', ')}</span>
                  </div>
                </div>

                <div class="wh-row-actions">
                  <button
                    type="button"
                    class="wh-secondary-btn"
                    data-testid={`webhook-test-btn-${hook.id}`}
                    disabled={testingId === hook.id}
                    onclick={() => void handleTestPing(hook)}
                  >
                    {testingId === hook.id ? 'Pinging…' : 'Send Test Ping'}
                  </button>
                  <button
                    type="button"
                    class="wh-secondary-btn"
                    data-testid={`webhook-deliveries-btn-${hook.id}`}
                    onclick={() => void handleToggleInspect(hook.id)}
                  >
                    {inspectedWebhookId === hook.id ? 'Hide Deliveries' : 'Deliveries'}
                  </button>
                  <button
                    type="button"
                    class="wh-secondary-btn"
                    data-testid={`webhook-rotate-btn-${hook.id}`}
                    disabled={busyWebhookId === hook.id}
                    onclick={() => void handleRotateSecret(hook)}
                  >
                    Rotate Secret
                  </button>
                  <button
                    type="button"
                    class="wh-secondary-btn"
                    data-testid={`webhook-edit-btn-${hook.id}`}
                    onclick={() => startEdit(hook)}
                  >
                    Edit
                  </button>
                  <button
                    type="button"
                    class="wh-secondary-btn"
                    data-testid={`webhook-toggle-btn-${hook.id}`}
                    disabled={busyWebhookId === hook.id}
                    onclick={() => void handleToggleEnabled(hook, !hook.enabled)}
                  >
                    {hook.enabled ? 'Disable' : 'Enable'}
                  </button>
                  <button
                    type="button"
                    class="wh-danger-btn"
                    data-testid={`webhook-delete-btn-${hook.id}`}
                    disabled={busyWebhookId === hook.id}
                    onclick={() => void handleDeleteWebhook(hook)}
                  >
                    Delete
                  </button>
                </div>
              </div>
            {/if}

            {#if lastTestBanner && lastTestBanner.webhookId === hook.id}
              <div
                class={lastTestBanner.ok ? 'wh-test-ok' : 'wh-test-fail'}
                data-testid={`webhook-test-result-${hook.id}`}
              >
                {lastTestBanner.text}
              </div>
            {/if}

            {#if inspectedWebhookId === hook.id}
              <div
                class="wh-deliveries"
                data-testid={`webhook-deliveries-panel-${hook.id}`}
              >
                <div class="wh-deliveries-head">
                  <strong>Recent Deliveries (last 50)</strong>
                  <button
                    type="button"
                    class="wh-secondary-btn"
                    disabled={deliveriesLoading}
                    onclick={() => void loadDeliveries(hook.id)}
                  >
                    {deliveriesLoading ? 'Loading…' : 'Reload'}
                  </button>
                </div>

                {#if deliveries.length === 0 && !deliveriesLoading}
                  <p class="wh-empty">No delivery attempts recorded yet.</p>
                {:else}
                  <div class="wh-delivery-list">
                    {#each deliveries as d (d.id)}
                      <div class="wh-delivery-row" data-testid={`webhook-delivery-row-${d.id}`}>
                        <span
                          class={`wh-status-pill wh-deliv-${d.status}`}
                          data-testid={`webhook-delivery-status-${d.id}`}
                        >
                          {d.status}
                        </span>
                        <code class="wh-deliv-event">{d.event_type}</code>
                        <span class="wh-deliv-meta" data-testid={`webhook-delivery-code-${d.id}`}>
                          HTTP {d.response_status ?? '—'}
                        </span>
                        <span class="wh-deliv-meta" data-testid={`webhook-delivery-latency-${d.id}`}>
                          {d.latency_ms !== null ? `${d.latency_ms} ms` : '—'}
                        </span>
                        <span class="wh-deliv-meta">
                          attempts: {d.attempt_count}
                        </span>
                        <span class="wh-deliv-time">
                          {formatTimestamp(d.delivered_at ?? d.created_at)}
                        </span>
                        <button
                          type="button"
                          class="wh-secondary-btn wh-redeliver-btn"
                          data-testid={`webhook-redeliver-btn-${d.id}`}
                          disabled={!hook.enabled || redeliveringId === d.id}
                          onclick={() => void handleRedeliver(hook.id, d.id)}
                        >
                          {redeliveringId === d.id ? 'Queuing…' : 'Redeliver'}
                        </button>
                      </div>
                    {/each}
                  </div>
                {/if}
              </div>
            {/if}
          </article>
        {/each}
      </div>
    {/if}
  {/if}

  <div class="wh-presets" data-testid="webhooks-presets-section">
    <div class="wh-presets-head">
      <div>
        <h3 class="wh-presets-title">Automation Presets</h3>
        <span class="wh-presets-sub">
          1-click copyable starter recipes for n8n and Home Assistant
        </span>
      </div>
      <div class="wh-preset-tabs" role="tablist" aria-label="Webhook automation presets">
        <button
          type="button"
          role="tab"
          aria-selected={activePreset === 'n8n'}
          class="wh-tab-btn"
          class:active={activePreset === 'n8n'}
          data-testid="webhook-preset-tab-n8n"
          onclick={() => {
            activePreset = 'n8n';
          }}
        >
          n8n Workflow (JSON)
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={activePreset === 'home_assistant'}
          class="wh-tab-btn"
          class:active={activePreset === 'home_assistant'}
          data-testid="webhook-preset-tab-ha"
          onclick={() => {
            activePreset = 'home_assistant';
          }}
        >
          Home Assistant (YAML)
        </button>
      </div>
    </div>

    {#if activePreset === 'n8n'}
      <div class="wh-preset-box" data-testid="webhook-preset-n8n">
        <div class="wh-preset-bar">
          <span>Import into n8n · includes HMAC-SHA256 signature verification node</span>
          <button
            type="button"
            class="wh-secondary-btn"
            data-testid="webhook-copy-n8n-btn"
            onclick={() => void copyText(n8nWorkflowPreset, 'n8n workflow JSON')}
          >
            Copy n8n JSON
          </button>
        </div>
        <pre class="wh-code"><code data-testid="webhook-n8n-code">{n8nWorkflowPreset}</code></pre>
      </div>
    {:else}
      <div class="wh-preset-box" data-testid="webhook-preset-ha">
        <div class="wh-preset-bar">
          <span>Add to Home Assistant <code>automations.yaml</code></span>
          <button
            type="button"
            class="wh-secondary-btn"
            data-testid="webhook-copy-ha-btn"
            onclick={() => void copyText(homeAssistantYamlPreset, 'Home Assistant YAML')}
          >
            Copy HA YAML
          </button>
        </div>
        <pre class="wh-code"><code data-testid="webhook-ha-code">{homeAssistantYamlPreset}</code></pre>
      </div>
    {/if}
  </div>
</section>

<style>
  .wh-card {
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

  .wh-head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
  }

  .wh-title {
    margin: 0 0 4px;
    font-size: 14.5px;
    font-weight: 650;
    color: var(--ink);
  }

  .wh-desc,
  .wh-auth-hint,
  .wh-empty {
    margin: 0;
    font-size: 12.8px;
    color: var(--muted);
    line-height: 1.45;
  }

  .wh-error {
    padding: 9px 12px;
    border-radius: 8px;
    border: 1px solid var(--danger, #c64040);
    color: var(--danger, #c64040);
    font-size: 12.5px;
  }

  .wh-secret-box {
    padding: 12px;
    border-radius: 10px;
    background: var(--mint-soft);
    border: 1px solid var(--line);
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .wh-secret-warn {
    font-size: 12.4px;
    color: var(--ink);
    line-height: 1.4;
  }

  .wh-secret-row {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }

  .wh-secret-value {
    padding: 6px 10px;
    border-radius: 7px;
    background: var(--input);
    border: 1px solid var(--line);
    font-size: 12.2px;
    color: var(--ink);
    overflow-wrap: anywhere;
  }

  .wh-create-form {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px;
    border-radius: 10px;
    background: var(--input);
    border: 1px solid var(--line);
  }

  .wh-field {
    display: flex;
    flex-direction: column;
    gap: 5px;
  }

  .wh-label {
    font-size: 12px;
    font-weight: 620;
    color: var(--ink-soft);
  }

  .wh-input {
    width: 100%;
    padding: 7px 10px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: var(--card);
    color: var(--ink);
    font-size: 13px;
    box-sizing: border-box;
  }

  .wh-events-fieldset {
    margin: 0;
    padding: 0;
    border: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .wh-events-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(210px, 1fr));
    gap: 6px 10px;
  }

  .wh-event-checkbox {
    display: flex;
    align-items: flex-start;
    gap: 7px;
    font-size: 12.2px;
    color: var(--ink);
    cursor: pointer;
  }

  .wh-event-meta {
    display: flex;
    flex-direction: column;
    gap: 1px;
  }

  .wh-event-hint {
    font-size: 11.2px;
    color: var(--muted);
  }

  .wh-list {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .wh-item {
    border: 1px solid var(--line);
    border-radius: 10px;
    padding: 12px;
    display: flex;
    flex-direction: column;
    gap: 10px;
    background: var(--input);
  }

  .wh-paused-banner {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
    padding: 9px 11px;
    border-radius: 8px;
    border: 1px solid #d97706;
    background: rgba(217, 119, 6, 0.1);
    color: var(--ink);
    font-size: 12.3px;
  }

  .wh-paused-copy {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .wh-item-top {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
  }

  .wh-item-info {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
  }

  .wh-url-line {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }

  .wh-url {
    font-size: 12.8px;
    font-weight: 600;
    color: var(--ink);
    overflow-wrap: anywhere;
  }

  .wh-meta-line {
    display: flex;
    gap: 12px;
    flex-wrap: wrap;
    font-size: 11.8px;
    color: var(--muted);
  }

  .wh-row-actions,
  .wh-form-actions {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }

  .wh-status-pill {
    font-size: 11px;
    font-weight: 640;
    text-transform: uppercase;
    padding: 2px 8px;
    border-radius: 999px;
    border: 1px solid var(--line);
  }

  .wh-status-active,
  .wh-deliv-delivered {
    color: #15803d;
    border-color: rgba(21, 128, 61, 0.35);
    background: rgba(21, 128, 61, 0.1);
  }

  .wh-status-paused,
  .wh-deliv-pending {
    color: #b45309;
    border-color: rgba(180, 83, 9, 0.35);
    background: rgba(180, 83, 9, 0.1);
  }

  .wh-status-disabled {
    color: var(--muted);
    background: var(--card);
  }

  .wh-deliv-failed,
  .wh-fail-pill {
    font-size: 11px;
    font-weight: 640;
    padding: 2px 8px;
    border-radius: 999px;
    color: #b91c1c;
    border: 1px solid rgba(185, 28, 28, 0.35);
    background: rgba(185, 28, 28, 0.1);
  }

  .wh-test-ok,
  .wh-test-fail {
    font-size: 12px;
    padding: 7px 10px;
    border-radius: 8px;
  }

  .wh-test-ok {
    color: #15803d;
    background: rgba(21, 128, 61, 0.1);
  }

  .wh-test-fail {
    color: #b91c1c;
    background: rgba(185, 28, 28, 0.1);
  }

  .wh-deliveries {
    border-top: 1px solid var(--line);
    padding-top: 10px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .wh-deliveries-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    font-size: 12.2px;
    color: var(--ink-soft);
  }

  .wh-delivery-list {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .wh-delivery-row {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    padding: 7px 9px;
    border-radius: 8px;
    background: var(--card);
    border: 1px solid var(--line);
    font-size: 11.8px;
  }

  .wh-deliv-event {
    font-weight: 600;
    color: var(--ink);
  }

  .wh-deliv-meta,
  .wh-deliv-time {
    color: var(--muted);
  }

  .wh-redeliver-btn {
    margin-left: auto;
  }

  .wh-presets {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding-top: 6px;
    border-top: 1px solid var(--line);
  }

  .wh-presets-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
  }

  .wh-presets-title {
    margin: 0;
    font-size: 13px;
    font-weight: 640;
    color: var(--ink);
  }

  .wh-presets-sub {
    font-size: 11.8px;
    color: var(--muted);
  }

  .wh-preset-tabs {
    display: inline-flex;
    gap: 6px;
  }

  .wh-tab-btn {
    padding: 5px 10px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: var(--input);
    color: var(--ink-soft);
    font-size: 12px;
    font-weight: 560;
  }

  .wh-tab-btn.active {
    background: var(--select);
    border-color: var(--select-border);
    color: var(--ink);
  }

  .wh-preset-box {
    border: 1px solid var(--line);
    border-radius: 10px;
    background: var(--input);
    overflow: hidden;
  }

  .wh-preset-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
    padding: 8px 10px;
    border-bottom: 1px solid var(--line);
    font-size: 11.8px;
    color: var(--muted);
  }

  .wh-code {
    margin: 0;
    padding: 10px;
    font-size: 11.5px;
    line-height: 1.45;
    overflow-x: auto;
    color: var(--ink);
    background: var(--card);
  }

  .wh-primary-btn,
  .wh-secondary-btn,
  .wh-danger-btn {
    padding: 5px 11px;
    border-radius: 8px;
    font-size: 12.2px;
    font-weight: 580;
    cursor: pointer;
  }

  .wh-primary-btn {
    background: var(--accent);
    color: var(--accent-ink);
    border: 1px solid transparent;
  }

  .wh-secondary-btn {
    background: var(--card);
    color: var(--ink);
    border: 1px solid var(--line);
  }

  .wh-danger-btn {
    background: var(--card);
    color: #b91c1c;
    border: 1px solid rgba(185, 28, 28, 0.35);
  }

  button:disabled {
    opacity: 0.55;
    cursor: not-allowed;
  }
</style>
