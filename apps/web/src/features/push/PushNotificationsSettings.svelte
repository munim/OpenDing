<script lang="ts">
  import { untrack } from 'svelte';
  import { toast } from '../../lib/ui/toastStore.svelte';
  import { authStore as defaultAuthStore, type AuthStore } from '../auth/authStore.svelte';
  import { PushNotificationsApiClient } from './api';
  import {
    CHANNEL_KIND_META,
    type NotificationChannelKind,
    type NotificationChannelSummary,
    type TestNotificationResponse,
  } from './types';
  import { WebPushManager, type PushPermissionState } from './webPushManager';

  interface Props {
    store?: AuthStore;
    apiClient?: PushNotificationsApiClient;
    pushManager?: WebPushManager;
  }

  let { store = defaultAuthStore, apiClient, pushManager }: Props = $props();

  const resolvedApi = $derived(
    apiClient ?? new PushNotificationsApiClient({ getBaseUrl: () => store.serverUrl }),
  );
  const resolvedPushManager = $derived(
    pushManager ?? new WebPushManager({ api: resolvedApi }),
  );

  let pushSupported = $state(false);
  let pushPermission = $state<PushPermissionState>('unsupported');
  let pushSubscribed = $state(false);
  let pushBusy = $state(false);

  let channels = $state<NotificationChannelSummary[]>([]);
  let channelsLoading = $state(false);
  let creatingChannel = $state(false);
  let deletingId = $state<string | null>(null);
  let testingBusy = $state(false);

  let channelKind = $state<NotificationChannelKind>('ntfy');
  let channelName = $state('');
  let channelUrl = $state('');
  let channelToken = $state('');
  let channelPriority = $state('');

  let errorMsg = $state<string | null>(null);
  let lastTestSummary = $state<string | null>(null);
  let loadedForUserId = $state<string | null>(null);

  const kindMeta = $derived(CHANNEL_KIND_META[channelKind]);

  async function refreshPushStatus(): Promise<void> {
    pushSupported = resolvedPushManager.isSupported();
    pushPermission = resolvedPushManager.getPermission();
    if (!pushSupported) {
      pushSubscribed = false;
      return;
    }
    try {
      const existing = await resolvedPushManager.getCurrentSubscription();
      pushSubscribed = existing !== null;
    } catch {
      pushSubscribed = false;
    }
  }

  async function loadChannels(): Promise<void> {
    channelsLoading = true;
    errorMsg = null;
    try {
      const res = await resolvedApi.listChannels();
      channels = res.channels;
    } catch (err) {
      errorMsg = err instanceof Error ? err.message : 'Failed to load notification channels.';
    } finally {
      channelsLoading = false;
    }
  }

  $effect(() => {
    const uid = store.isAuthenticated && store.user ? store.user.id : null;
    untrack(() => {
      void refreshPushStatus();
      if (uid && uid !== loadedForUserId) {
        loadedForUserId = uid;
        void loadChannels();
      } else if (!uid) {
        loadedForUserId = null;
        channels = [];
        lastTestSummary = null;
      }
    });
  });

  async function handleToggleWebPush(): Promise<void> {
    if (pushBusy) return;
    errorMsg = null;
    pushBusy = true;
    try {
      if (pushSubscribed) {
        await resolvedPushManager.unsubscribe();
        pushSubscribed = false;
        pushPermission = resolvedPushManager.getPermission();
        toast.show('Browser Web Push disabled');
      } else {
        await resolvedPushManager.subscribe();
        pushSubscribed = true;
        pushPermission = resolvedPushManager.getPermission();
        toast.show('Browser Web Push enabled');
      }
    } catch (err) {
      errorMsg = err instanceof Error ? err.message : 'Failed to update Web Push subscription.';
      pushPermission = resolvedPushManager.getPermission();
    } finally {
      pushBusy = false;
    }
  }

  async function handleAddChannel(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (creatingChannel) return;
    errorMsg = null;

    const cleanName = channelName.trim();
    const cleanUrl = channelUrl.trim();
    if (!cleanName) {
      errorMsg = 'Enter a short name for this notification channel.';
      return;
    }
    if (!cleanUrl) {
      errorMsg = 'Enter the HTTP(S) endpoint URL for this channel.';
      return;
    }

    let parsedPriority: number | null = null;
    if (channelPriority.trim()) {
      const num = Number(channelPriority.trim());
      if (!Number.isInteger(num)) {
        errorMsg = 'Priority must be a whole number.';
        return;
      }
      parsedPriority = num;
    }

    creatingChannel = true;
    try {
      const created = await resolvedApi.createChannel({
        kind: channelKind,
        name: cleanName,
        url: cleanUrl,
        auth_token: channelToken.trim() || null,
        priority: parsedPriority,
        enabled: true,
      });
      channels = [...channels, created];
      channelName = '';
      channelUrl = '';
      channelToken = '';
      channelPriority = '';
      toast.show(`Added ${created.kind} channel "${created.name}"`);
    } catch (err) {
      errorMsg = err instanceof Error ? err.message : 'Could not save notification channel.';
    } finally {
      creatingChannel = false;
    }
  }

  async function handleDeleteChannel(channel: NotificationChannelSummary): Promise<void> {
    if (deletingId) return;
    errorMsg = null;
    deletingId = channel.id;
    try {
      await resolvedApi.deleteChannel(channel.id);
      channels = channels.filter((c) => c.id !== channel.id);
      toast.show(`Removed channel "${channel.name}"`);
    } catch (err) {
      errorMsg = err instanceof Error ? err.message : 'Could not remove notification channel.';
    } finally {
      deletingId = null;
    }
  }

  function summarizeTestResult(res: TestNotificationResponse): string {
    const wpOk = res.web_push.filter((r) => r.ok).length;
    const chOk = res.channels.filter((r) => r.ok).length;
    return `Sent test: ${res.ws_receivers} live WS, ${wpOk}/${res.web_push.length} Web Push, ${chOk}/${res.channels.length} channels.`;
  }

  async function handleSendTest(): Promise<void> {
    if (testingBusy) return;
    errorMsg = null;
    lastTestSummary = null;
    testingBusy = true;
    try {
      const res = await resolvedApi.sendTestNotification();
      lastTestSummary = summarizeTestResult(res);
      toast.show('Test notification dispatched');
    } catch (err) {
      errorMsg = err instanceof Error ? err.message : 'Failed to send test notification.';
    } finally {
      testingBusy = false;
    }
  }
</script>

<section
  class="push-card"
  data-testid="push-notifications-settings"
  aria-label="Push & Reminder Notifications"
>
  <div class="push-head">
    <h2 class="push-title">Reminders &amp; Push Notifications</h2>
    <span class="push-badge" data-testid="push-status-badge">
      {#if !store.isAuthenticated}
        Sign in required
      {:else if pushSubscribed}
        Web Push active
      {:else if !pushSupported}
        Web Push unsupported
      {:else}
        Web Push off
      {/if}
    </span>
  </div>

  {#if !store.isAuthenticated}
    <p class="push-desc">
      Sign in to an OpenDing server to enable browser Web Push (VAPID) or configure self-hosted
      ntfy, Gotify, and Apprise reminder channels.
    </p>
  {:else}
    <p class="push-desc">
      Receive authoritative IANA timezone reminders via browser Web Push (VAPID) and optional
      self-hosted ntfy, Gotify, or Apprise endpoints.
    </p>

    <div class="push-toggle-row">
      <div class="push-toggle-meta">
        <strong>Browser Web Push</strong>
        <span class="push-hint">
          {#if !pushSupported}
            Service Worker Push API is unavailable in this environment.
          {:else if pushPermission === 'denied'}
            Notifications are blocked in your browser settings.
          {:else if pushSubscribed}
            This browser is registered to receive encrypted VAPID push alerts.
          {:else}
            Enable encrypted background notifications even when OpenDing is closed.
          {/if}
        </span>
      </div>
      <div class="push-toggle-actions">
        <button
          type="button"
          class={pushSubscribed ? 'push-secondary-btn' : 'push-primary-btn'}
          data-testid="push-webpush-toggle"
          disabled={!pushSupported || pushBusy || pushPermission === 'denied'}
          onclick={() => void handleToggleWebPush()}
        >
          {#if pushBusy}
            Updating…
          {:else if pushSubscribed}
            Disable Web Push
          {:else}
            Enable Web Push
          {/if}
        </button>

        <button
          type="button"
          class="push-secondary-btn"
          data-testid="push-send-test"
          disabled={testingBusy}
          onclick={() => void handleSendTest()}
        >
          {testingBusy ? 'Sending…' : 'Send Test Notification'}
        </button>
      </div>
    </div>

    {#if lastTestSummary}
      <div class="push-notice" role="status" data-testid="push-test-summary">
        {lastTestSummary}
      </div>
    {/if}

    {#if errorMsg}
      <div class="push-error" role="alert" data-testid="push-error">
        {errorMsg}
      </div>
    {/if}

    <div class="push-divider"></div>

    <div class="channels-block">
      <div class="channels-head">
        <h3>Self-Hosted Channels (ntfy / Gotify / Apprise)</h3>
        <span class="push-hint" data-testid="push-channel-count">
          {channelsLoading ? 'Loading…' : `${channels.length} configured`}
        </span>
      </div>

      {#if channels.length > 0}
        <ul class="channel-list" data-testid="push-channel-list">
          {#each channels as ch (ch.id)}
            <li class="channel-item" data-testid={`push-channel-${ch.id}`}>
              <div class="channel-info">
                <div class="channel-top">
                  <span class="channel-kind-tag">{ch.kind}</span>
                  <strong class="channel-name">{ch.name}</strong>
                  {#if ch.has_auth_token}
                    <span class="channel-meta-tag">token set</span>
                  {/if}
                  {#if ch.priority !== null}
                    <span class="channel-meta-tag">priority {ch.priority}</span>
                  {/if}
                </div>
                <span class="channel-url">{ch.url}</span>
              </div>
              <button
                type="button"
                class="push-danger-btn"
                data-testid={`push-channel-delete-${ch.id}`}
                disabled={deletingId === ch.id}
                onclick={() => void handleDeleteChannel(ch)}
              >
                {deletingId === ch.id ? 'Removing…' : 'Remove'}
              </button>
            </li>
          {/each}
        </ul>
      {/if}

      <form class="channel-form" onsubmit={(e) => void handleAddChannel(e)}>
        <div class="form-row">
          <label class="field">
            <span>Provider</span>
            <select
              bind:value={channelKind}
              data-testid="push-channel-kind"
              aria-label="Notification provider"
            >
              <option value="ntfy">ntfy</option>
              <option value="gotify">Gotify</option>
              <option value="apprise">Apprise</option>
            </select>
          </label>

          <label class="field field-grow">
            <span>Name</span>
            <input
              type="text"
              bind:value={channelName}
              placeholder={`My ${kindMeta.label}`}
              data-testid="push-channel-name"
            />
          </label>
        </div>

        <label class="field">
          <span>Endpoint URL</span>
          <input
            type="url"
            bind:value={channelUrl}
            placeholder={kindMeta.placeholderUrl}
            data-testid="push-channel-url"
          />
        </label>

        <div class="form-row">
          <label class="field field-grow">
            <span>{kindMeta.tokenLabel}</span>
            <input
              type="password"
              bind:value={channelToken}
              placeholder="Optional secret token"
              autocomplete="off"
              data-testid="push-channel-token"
            />
          </label>

          <label class="field field-priority">
            <span>Priority</span>
            <input
              type="number"
              bind:value={channelPriority}
              placeholder="Default"
              title={kindMeta.priorityHint}
              data-testid="push-channel-priority"
            />
          </label>
        </div>

        <div class="form-actions">
          <button
            type="submit"
            class="push-primary-btn"
            data-testid="push-channel-submit"
            disabled={creatingChannel}
          >
            {creatingChannel ? 'Adding…' : `Add ${kindMeta.label} Channel`}
          </button>
        </div>
      </form>
    </div>
  {/if}
</section>

<style>
  .push-card {
    grid-column: 1 / -1;
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding: 16px;
    border-radius: 12px;
    border: 1px solid var(--border);
    background: var(--surface);
  }

  .push-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .push-title {
    margin: 0;
    font-size: 15px;
    font-weight: 650;
    color: var(--ink);
  }

  .push-badge {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--muted);
    background: var(--row-hover);
    padding: 3px 8px;
    border-radius: 999px;
  }

  .push-desc {
    margin: 0;
    font-size: 13px;
    line-height: 1.45;
    color: var(--muted);
  }

  .push-toggle-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 10px 12px;
    border-radius: 9px;
    border: 1px solid var(--border);
    background: var(--bg);
  }

  .push-toggle-meta {
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-size: 13px;
  }

  .push-hint {
    font-size: 12px;
    color: var(--muted);
  }

  .push-toggle-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  .push-primary-btn,
  .push-secondary-btn,
  .push-danger-btn {
    padding: 7px 12px;
    border-radius: 8px;
    font-size: 12.5px;
    font-weight: 600;
    cursor: pointer;
    border: 1px solid transparent;
  }

  .push-primary-btn {
    background: var(--accent, #2563eb);
    color: var(--accent-ink);
  }

  .push-secondary-btn {
    background: var(--surface);
    color: var(--ink);
    border-color: var(--border);
  }

  .push-danger-btn {
    background: transparent;
    color: var(--danger, #dc2626);
    border-color: var(--border);
  }

  .push-primary-btn:disabled,
  .push-secondary-btn:disabled,
  .push-danger-btn:disabled {
    opacity: 0.55;
    cursor: not-allowed;
  }

  .push-notice {
    padding: 8px 10px;
    border-radius: 8px;
    font-size: 12.5px;
    background: var(--row-hover);
    color: var(--ink);
  }

  .push-error {
    padding: 8px 10px;
    border-radius: 8px;
    font-size: 12.5px;
    border: 1px solid var(--danger, #dc2626);
    color: var(--danger, #dc2626);
  }

  .push-divider {
    height: 1px;
    background: var(--border);
  }

  .channels-block {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .channels-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }

  .channels-head h3 {
    margin: 0;
    font-size: 13.5px;
    font-weight: 620;
    color: var(--ink);
  }

  .channel-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .channel-item {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 8px 10px;
    border-radius: 8px;
    border: 1px solid var(--border);
    background: var(--bg);
  }

  .channel-info {
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 0;
  }

  .channel-top {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    font-size: 13px;
  }

  .channel-kind-tag,
  .channel-meta-tag {
    font-size: 11px;
    font-weight: 600;
    text-transform: uppercase;
    padding: 1px 6px;
    border-radius: 999px;
    background: var(--row-hover);
    color: var(--muted);
  }

  .channel-url {
    font-size: 12px;
    color: var(--muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .channel-form {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .form-row {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: 12px;
    color: var(--muted);
  }

  .field-grow {
    flex: 1 1 180px;
  }

  .field-priority {
    width: 96px;
  }

  .field input,
  .field select {
    height: 34px;
    border-radius: 7px;
    border: 1px solid var(--border, var(--card-border));
    background-color: var(--bg, var(--input));
    color: var(--ink);
    font-size: 13px;
  }

  .field input {
    padding: 0 9px;
  }

  .field select {
    padding: 0 28px 0 9px;
  }

  .form-actions {
    display: flex;
    justify-content: flex-start;
    margin-top: 2px;
  }
</style>
