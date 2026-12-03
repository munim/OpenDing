<script lang="ts">
  import { toast } from '../../lib/ui/toastStore.svelte';
  import type { FetchLike } from '../auth/api';
  import { authStore as defaultAuthStore, type AuthStore } from '../auth/authStore.svelte';
  import {
    CALENDAR_COLOR_PRESETS,
    CalendarApiClient,
    notifyCalendarUpdated,
    type InboundFeedKind,
    type InboundFeedSummary,
    type OutboundFeedScope,
    type OutboundFeedStatus,
  } from './calendarApi';

  interface Props {
    store?: AuthStore;
    fetchImpl?: FetchLike;
  }

  let { store = defaultAuthStore, fetchImpl }: Props = $props();

  const api = $derived(
    new CalendarApiClient({
      getBaseUrl: () => store.serverUrl,
      fetchImpl,
    }),
  );

  let loading = $state(false);
  let loadError = $state<string | null>(null);
  let feeds = $state<InboundFeedSummary[]>([]);
  let outbound = $state<OutboundFeedStatus>({
    configured: false,
    enabled: false,
    scope: 'scheduled_and_deadlines',
    include_notes: false,
    feed_url: null,
    updated_at: null,
  });

  // Add feed form state
  let newKind = $state<InboundFeedKind>('ics');
  let newName = $state('');
  let newUrl = $state('');
  let newColor = $state<string>(CALENDAR_COLOR_PRESETS[0]!);
  let newCaldavUsername = $state('');
  let newCaldavPassword = $state('');
  let addBusy = $state(false);
  let addError = $state<string | null>(null);

  // Action busy flags
  let busyFeedIds = $state<Record<string, boolean>>({});
  let outboundBusy = $state(false);
  let outboundError = $state<string | null>(null);

  let loadedKey = $state<string | null>(null);

  async function loadAll(): Promise<void> {
    if (!store.isAuthenticated) {
      feeds = [];
      outbound = {
        configured: false,
        enabled: false,
        scope: 'scheduled_and_deadlines',
        include_notes: false,
        feed_url: null,
        updated_at: null,
      };
      return;
    }
    loading = true;
    loadError = null;
    try {
      const [feedList, outboundStatus] = await Promise.all([
        api.listFeeds(),
        api.getOutboundStatus(),
      ]);
      feeds = feedList;
      outbound = outboundStatus;
    } catch (err) {
      loadError = err instanceof Error ? err.message : 'Could not load calendar settings.';
    } finally {
      loading = false;
    }
  }

  $effect(() => {
    const key = store.isAuthenticated
      ? `${store.user?.id ?? 'authed'}@${store.serverUrl}`
      : null;
    if (key !== loadedKey) {
      loadedKey = key;
      void loadAll();
    }
  });

  function setFeedBusy(id: string, busy: boolean): void {
    busyFeedIds = { ...busyFeedIds, [id]: busy };
  }

  async function handleAddFeed(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (!store.isAuthenticated || addBusy) return;
    const name = newName.trim();
    const url = newUrl.trim();
    if (!name || !url) {
      addError = 'Display name and calendar URL are required.';
      return;
    }

    addBusy = true;
    addError = null;
    try {
      const created = await api.createFeed({
        name,
        kind: newKind,
        url,
        color: newColor,
        enabled: true,
        caldav_username:
          newKind === 'caldav' && newCaldavUsername.trim()
            ? newCaldavUsername.trim()
            : undefined,
        caldav_password:
          newKind === 'caldav' && newCaldavPassword ? newCaldavPassword : undefined,
      });
      feeds = [...feeds, created];
      newName = '';
      newUrl = '';
      newCaldavUsername = '';
      newCaldavPassword = '';
      toast.show(`Added calendar "${created.name}"`);
      notifyCalendarUpdated();
    } catch (err) {
      addError = err instanceof Error ? err.message : 'Could not add calendar feed.';
    } finally {
      addBusy = false;
    }
  }

  async function handleToggleFeed(feed: InboundFeedSummary): Promise<void> {
    if (!store.isAuthenticated || busyFeedIds[feed.id]) return;
    setFeedBusy(feed.id, true);
    try {
      const updated = await api.updateFeed(feed.id, { enabled: !feed.enabled });
      feeds = feeds.map((item) => (item.id === feed.id ? updated : item));
      toast.show(`${updated.name} ${updated.enabled ? 'enabled' : 'paused'}`);
      notifyCalendarUpdated();
    } catch (err) {
      toast.show(err instanceof Error ? err.message : 'Could not update calendar.');
    } finally {
      setFeedBusy(feed.id, false);
    }
  }

  async function handleChangeFeedColor(feed: InboundFeedSummary, color: string): Promise<void> {
    if (!store.isAuthenticated || busyFeedIds[feed.id] || feed.color === color) return;
    setFeedBusy(feed.id, true);
    try {
      const updated = await api.updateFeed(feed.id, { color });
      feeds = feeds.map((item) => (item.id === feed.id ? updated : item));
      notifyCalendarUpdated();
    } catch (err) {
      toast.show(err instanceof Error ? err.message : 'Could not update calendar color.');
    } finally {
      setFeedBusy(feed.id, false);
    }
  }

  async function handleRefreshFeed(feed: InboundFeedSummary): Promise<void> {
    if (!store.isAuthenticated || busyFeedIds[feed.id]) return;
    setFeedBusy(feed.id, true);
    try {
      const res = await api.refreshFeed(feed.id);
      feeds = feeds.map((item) => (item.id === feed.id ? res.feed : item));
      if (res.status === 'not_modified') {
        toast.show(`${feed.name} is up to date`);
      } else {
        toast.show(`Synced ${res.event_count} events from ${feed.name}`);
      }
      notifyCalendarUpdated();
    } catch (err) {
      const msg = err instanceof Error ? err.message : 'Refresh failed';
      toast.show(`Refresh failed: ${msg}`);
    } finally {
      setFeedBusy(feed.id, false);
    }
  }

  async function handleDeleteFeed(feed: InboundFeedSummary): Promise<void> {
    if (!store.isAuthenticated || busyFeedIds[feed.id]) return;
    setFeedBusy(feed.id, true);
    try {
      await api.deleteFeed(feed.id);
      feeds = feeds.filter((item) => item.id !== feed.id);
      toast.show(`Removed calendar "${feed.name}"`);
      notifyCalendarUpdated();
    } catch (err) {
      toast.show(err instanceof Error ? err.message : 'Could not remove calendar.');
    } finally {
      setFeedBusy(feed.id, false);
    }
  }

  async function handleRotateOutbound(): Promise<void> {
    if (!store.isAuthenticated || outboundBusy) return;
    outboundBusy = true;
    outboundError = null;
    try {
      const rotated = await api.rotateOutboundToken();
      outbound = {
        configured: rotated.configured,
        enabled: rotated.enabled,
        scope: rotated.scope,
        include_notes: rotated.include_notes,
        feed_url: rotated.feed_url,
        updated_at: rotated.updated_at,
      };
      toast.show('Generated fresh secret .ics feed URL');
    } catch (err) {
      outboundError = err instanceof Error ? err.message : 'Could not rotate outbound feed URL.';
    } finally {
      outboundBusy = false;
    }
  }

  async function handleChangeScope(scope: OutboundFeedScope): Promise<void> {
    if (!store.isAuthenticated || outboundBusy || outbound.scope === scope) return;
    outboundBusy = true;
    outboundError = null;
    try {
      outbound = await api.updateOutbound({ scope });
      toast.show(
        scope === 'deadlines_only'
          ? 'Outbound feed set to Deadlines only'
          : 'Outbound feed set to Scheduled + Deadlines',
      );
    } catch (err) {
      outboundError = err instanceof Error ? err.message : 'Could not update feed scope.';
    } finally {
      outboundBusy = false;
    }
  }

  async function handleToggleIncludeNotes(): Promise<void> {
    if (!store.isAuthenticated || outboundBusy) return;
    outboundBusy = true;
    outboundError = null;
    const nextValue = !outbound.include_notes;
    try {
      outbound = await api.updateOutbound({ include_notes: nextValue });
      toast.show(nextValue ? 'Task notes enabled in .ics feed' : 'Task notes excluded from .ics feed');
    } catch (err) {
      outboundError = err instanceof Error ? err.message : 'Could not update notes privacy toggle.';
    } finally {
      outboundBusy = false;
    }
  }

  async function copyOutboundUrl(): Promise<void> {
    const url = outbound.feed_url;
    if (!url) return;
    try {
      await navigator.clipboard.writeText(url);
      toast.show('Copied outbound .ics feed URL');
    } catch {
      toast.show('Copy failed — select feed URL manually');
    }
  }

  function formatSyncedAt(ts: number | null): string {
    if (!ts) return 'Never synced';
    try {
      return `Synced ${new Date(ts).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}`;
    } catch {
      return 'Synced';
    }
  }
</script>

<section
  class="cal-card"
  data-testid="calendar-settings-section"
  aria-label="Calendar Integration"
>
  <div class="cal-head">
    <div>
      <h2 class="cal-title">Calendar Integration</h2>
      <p class="cal-desc">
        Subscribe to read-only external ICS or CalDAV calendars for Today &amp; Upcoming agenda
        context, and publish a revocable read-only <code>.ics</code> feed of your OpenDing schedule.
      </p>
    </div>
    <span class="cal-ro-badge">Read-Only</span>
  </div>

  {#if !store.isAuthenticated}
    <p class="cal-hint" data-testid="calendar-auth-hint">
      Sign in to your OpenDing server to configure external calendar subscriptions and secret
      outbound <code>.ics</code> feeds.
    </p>
  {:else}
    {#if loadError}
      <p class="cal-error" role="alert" data-testid="calendar-load-error">{loadError}</p>
    {/if}

    <!-- Inbound External Feeds -->
    <div class="cal-subsection">
      <div class="sub-head">
        <h3 class="sub-title">External Calendars (Inbound Read-Only)</h3>
        <span class="sub-count" data-testid="calendar-feed-count">
          {feeds.length} {feeds.length === 1 ? 'feed' : 'feeds'}
        </span>
      </div>

      <form class="add-form" onsubmit={handleAddFeed} data-testid="calendar-add-form">
        <div class="kind-row" role="radiogroup" aria-label="Calendar protocol">
          <button
            type="button"
            role="radio"
            aria-checked={newKind === 'ics'}
            class="kind-btn"
            class:active={newKind === 'ics'}
            data-testid="calendar-kind-ics"
            onclick={() => (newKind = 'ics')}
          >
            ICS URL
          </button>
          <button
            type="button"
            role="radio"
            aria-checked={newKind === 'caldav'}
            class="kind-btn"
            class:active={newKind === 'caldav'}
            data-testid="calendar-kind-caldav"
            onclick={() => (newKind = 'caldav')}
          >
            CalDAV (Read-Only)
          </button>
        </div>

        <div class="field-grid">
          <input
            type="text"
            class="cal-input"
            placeholder="Calendar name (e.g. Work)"
            aria-label="Calendar name"
            data-testid="calendar-name-input"
            bind:value={newName}
          />
          <input
            type="url"
            class="cal-input"
            placeholder={newKind === 'caldav'
              ? 'https://caldav.example.com/dav/calendars/user/work/'
              : 'https://calendar.example.com/feed.ics'}
            aria-label="Calendar URL"
            data-testid="calendar-url-input"
            bind:value={newUrl}
          />
        </div>

        {#if newKind === 'caldav'}
          <div class="field-grid" data-testid="calendar-caldav-fields">
            <input
              type="text"
              class="cal-input"
              placeholder="CalDAV username (optional)"
              aria-label="CalDAV username"
              autocomplete="username"
              data-testid="calendar-caldav-username"
              bind:value={newCaldavUsername}
            />
            <input
              type="password"
              class="cal-input"
              placeholder="App password (encrypted at rest)"
              aria-label="CalDAV password"
              autocomplete="new-password"
              data-testid="calendar-caldav-password"
              bind:value={newCaldavPassword}
            />
          </div>
        {/if}

        <div class="form-footer">
          <div class="color-picker" role="radiogroup" aria-label="Calendar color">
            {#each CALENDAR_COLOR_PRESETS as swatch (swatch)}
              <button
                type="button"
                role="radio"
                aria-checked={newColor === swatch}
                aria-label={`Color ${swatch}`}
                class="color-dot"
                class:selected={newColor === swatch}
                style:background-color={swatch}
                data-testid={`calendar-color-${swatch.slice(1)}`}
                onclick={() => (newColor = swatch)}
              ></button>
            {/each}
          </div>

          <button
            type="submit"
            class="cal-primary-btn"
            data-testid="calendar-add-submit"
            disabled={addBusy}
          >
            {addBusy ? 'Adding…' : 'Add Calendar'}
          </button>
        </div>

        {#if addError}
          <p class="cal-error" role="alert" data-testid="calendar-add-error">{addError}</p>
        {/if}
      </form>

      {#if loading && feeds.length === 0}
        <p class="cal-muted">Loading calendars…</p>
      {:else if feeds.length === 0}
        <p class="cal-muted" data-testid="calendar-feeds-empty">
          No external calendars added yet. OpenDing never writes back to external calendars.
        </p>
      {:else}
        <ul class="feed-list" data-testid="calendar-feed-list">
          {#each feeds as feed (feed.id)}
            <li class="feed-row" data-testid={`calendar-feed-${feed.id}`}>
              <div class="feed-main">
                <span
                  class="feed-dot"
                  style:background-color={feed.color}
                  data-testid={`calendar-feed-dot-${feed.id}`}
                ></span>
                <div class="feed-info">
                  <div class="feed-title-line">
                    <span class="feed-name">{feed.name}</span>
                    <span class="feed-kind-pill">{feed.kind.toUpperCase()}</span>
                    {#if feed.has_credentials}
                      <span class="feed-cred-pill">Encrypted Auth</span>
                    {/if}
                  </div>
                  <div class="feed-meta-line">
                    <span class="feed-url">{feed.url}</span>
                    <span class="feed-sync-status">· {formatSyncedAt(feed.last_synced_at)}</span>
                  </div>
                  {#if feed.last_error}
                    <div class="feed-err-text">{feed.last_error}</div>
                  {/if}
                </div>
              </div>

              <div class="feed-actions">
                <div class="inline-swatches" aria-label={`Color for ${feed.name}`}>
                  {#each CALENDAR_COLOR_PRESETS.slice(0, 5) as swatch (swatch)}
                    <button
                      type="button"
                      class="mini-dot"
                      class:selected={feed.color === swatch}
                      style:background-color={swatch}
                      aria-label={`Set ${feed.name} color ${swatch}`}
                      data-testid={`calendar-feed-color-${feed.id}-${swatch.slice(1)}`}
                      disabled={Boolean(busyFeedIds[feed.id])}
                      onclick={() => void handleChangeFeedColor(feed, swatch)}
                    ></button>
                  {/each}
                </div>

                <button
                  type="button"
                  class="cal-sec-btn"
                  data-testid={`calendar-feed-toggle-${feed.id}`}
                  aria-pressed={feed.enabled}
                  disabled={Boolean(busyFeedIds[feed.id])}
                  onclick={() => void handleToggleFeed(feed)}
                >
                  {feed.enabled ? 'Enabled' : 'Paused'}
                </button>
                <button
                  type="button"
                  class="cal-sec-btn"
                  data-testid={`calendar-feed-refresh-${feed.id}`}
                  disabled={Boolean(busyFeedIds[feed.id])}
                  onclick={() => void handleRefreshFeed(feed)}
                >
                  Refresh
                </button>
                <button
                  type="button"
                  class="cal-danger-btn"
                  data-testid={`calendar-feed-delete-${feed.id}`}
                  disabled={Boolean(busyFeedIds[feed.id])}
                  onclick={() => void handleDeleteFeed(feed)}
                >
                  Remove
                </button>
              </div>
            </li>
          {/each}
        </ul>
      {/if}
    </div>

    <!-- Outbound Secret .ics Feed -->
    <div class="cal-subsection cal-outbound" data-testid="calendar-outbound-section">
      <div class="sub-head">
        <h3 class="sub-title">Outbound Secret .ics Feed</h3>
        <span class="sub-badge">{outbound.configured ? 'Active' : 'Not configured'}</span>
      </div>
      <p class="cal-desc">
        Subscribe in Apple Calendar, Google Calendar, or Fastmail using a revocable secret link.
        Rotating the link immediately invalidates the old URL.
      </p>

      <div class="outbound-url-box">
        {#if outbound.feed_url}
          <code class="outbound-url" data-testid="calendar-outbound-url">{outbound.feed_url}</code>
        {:else}
          <span class="cal-muted" data-testid="calendar-outbound-unconfigured">
            Click Generate Feed URL to create your private .ics subscription link.
          </span>
        {/if}

        <div class="outbound-actions">
          {#if outbound.feed_url}
            <button
              type="button"
              class="cal-sec-btn"
              data-testid="calendar-outbound-copy"
              onclick={() => void copyOutboundUrl()}
            >
              Copy URL
            </button>
          {/if}
          <button
            type="button"
            class="cal-primary-btn"
            data-testid="calendar-outbound-rotate"
            disabled={outboundBusy}
            onclick={() => void handleRotateOutbound()}
          >
            {outboundBusy
              ? 'Working…'
              : outbound.configured
                ? 'Rotate Secret URL'
                : 'Generate Feed URL'}
          </button>
        </div>
      </div>

      <div class="outbound-controls">
        <div class="scope-group" role="radiogroup" aria-label="Outbound feed scope">
          <button
            type="button"
            role="radio"
            aria-checked={outbound.scope === 'scheduled_and_deadlines'}
            class="scope-btn"
            class:active={outbound.scope === 'scheduled_and_deadlines'}
            data-testid="calendar-scope-scheduled"
            disabled={outboundBusy}
            onclick={() => void handleChangeScope('scheduled_and_deadlines')}
          >
            <span class="scope-label">Scheduled + Deadlines</span>
            <span class="scope-hint">Today/Upcoming tasks and deadlines</span>
          </button>
          <button
            type="button"
            role="radio"
            aria-checked={outbound.scope === 'deadlines_only'}
            class="scope-btn"
            class:active={outbound.scope === 'deadlines_only'}
            data-testid="calendar-scope-deadlines"
            disabled={outboundBusy}
            onclick={() => void handleChangeScope('deadlines_only')}
          >
            <span class="scope-label">Deadlines only</span>
            <span class="scope-hint">Only hard deadline milestones</span>
          </button>
        </div>

        <label class="notes-toggle">
          <input
            type="checkbox"
            checked={outbound.include_notes}
            disabled={outboundBusy}
            data-testid="calendar-include-notes-toggle"
            onchange={() => void handleToggleIncludeNotes()}
          />
          <span>
            <strong>Include task notes</strong> (default OFF — keeps private Markdown notes out of
            external calendars)
          </span>
        </label>
      </div>

      {#if outboundError}
        <p class="cal-error" role="alert" data-testid="calendar-outbound-error">{outboundError}</p>
      {/if}
    </div>
  {/if}
</section>

<style>
  .cal-card {
    grid-column: 1 / -1;
    background: var(--card);
    border: 1px solid var(--line);
    border-radius: 12px;
    padding: 16px 18px;
    display: flex;
    flex-direction: column;
    gap: 14px;
  }

  .cal-head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 12px;
  }

  .cal-title {
    margin: 0;
    font-size: 14.5px;
    font-weight: 650;
    color: var(--ink);
  }

  .cal-desc {
    margin: 4px 0 0;
    font-size: 12.5px;
    line-height: 1.45;
    color: var(--muted);
  }

  .cal-ro-badge,
  .sub-badge {
    font-size: 11px;
    font-weight: 600;
    padding: 2px 8px;
    border-radius: 999px;
    background: var(--pill);
    color: var(--ink-2);
    white-space: nowrap;
  }

  .cal-hint,
  .cal-muted {
    margin: 0;
    font-size: 12.5px;
    color: var(--muted);
  }

  .cal-error {
    margin: 0;
    font-size: 12.5px;
    color: var(--danger);
  }

  .cal-subsection {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding-top: 12px;
    border-top: 1px solid var(--line);
  }

  .sub-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .sub-title {
    margin: 0;
    font-size: 13px;
    font-weight: 620;
    color: var(--ink);
  }

  .sub-count {
    font-size: 12px;
    color: var(--muted);
  }

  .add-form {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 12px;
    border: 1px solid var(--line);
    border-radius: 9px;
    background: var(--canvas);
  }

  .kind-row {
    display: flex;
    gap: 6px;
  }

  .kind-btn {
    font-size: 12px;
    font-weight: 560;
    padding: 5px 10px;
    border-radius: 7px;
    border: 1px solid var(--line);
    background: var(--card);
    color: var(--muted);
  }

  .kind-btn.active {
    border-color: var(--accent);
    color: var(--accent);
    background: color-mix(in srgb, var(--accent) 10%, var(--card));
  }

  .field-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(210px, 1fr));
    gap: 8px;
  }

  .cal-input {
    width: 100%;
    padding: 7px 10px;
    border-radius: 7px;
    border: 1px solid var(--line);
    background: var(--card);
    color: var(--ink);
    font-size: 12.5px;
  }

  .form-footer {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
  }

  .color-picker,
  .inline-swatches {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .color-dot {
    width: 18px;
    height: 18px;
    border-radius: 999px;
    border: 2px solid transparent;
    padding: 0;
    cursor: pointer;
  }

  .color-dot.selected {
    border-color: var(--ink);
    transform: scale(1.1);
  }

  .mini-dot {
    width: 12px;
    height: 12px;
    border-radius: 999px;
    border: 1.5px solid transparent;
    padding: 0;
    cursor: pointer;
  }

  .mini-dot.selected {
    border-color: var(--ink);
  }

  .feed-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .feed-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
    padding: 9px 11px;
    border: 1px solid var(--line);
    border-radius: 8px;
    background: var(--canvas);
  }

  .feed-main {
    display: flex;
    align-items: center;
    gap: 10px;
    min-width: 0;
    flex: 1;
  }

  .feed-dot {
    width: 10px;
    height: 10px;
    border-radius: 999px;
    flex-shrink: 0;
  }

  .feed-info {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }

  .feed-title-line {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }

  .feed-name {
    font-size: 13px;
    font-weight: 600;
    color: var(--ink);
  }

  .feed-kind-pill,
  .feed-cred-pill {
    font-size: 10px;
    font-weight: 620;
    padding: 1px 6px;
    border-radius: 999px;
    background: var(--pill);
    color: var(--ink-2);
  }

  .feed-meta-line {
    font-size: 11.5px;
    color: var(--muted);
    display: flex;
    gap: 6px;
    flex-wrap: wrap;
  }

  .feed-url {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 340px;
  }

  .feed-err-text {
    font-size: 11.5px;
    color: var(--danger);
  }

  .feed-actions {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }

  .outbound-url-box {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
    padding: 10px 12px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: var(--canvas);
  }

  .outbound-url {
    font-size: 11.5px;
    color: var(--ink);
    word-break: break-all;
    flex: 1;
  }

  .outbound-actions {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .outbound-controls {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .scope-group {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(200px, 1fr));
    gap: 8px;
  }

  .scope-btn {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 2px;
    padding: 8px 10px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: var(--canvas);
    color: var(--ink);
    text-align: left;
  }

  .scope-btn.active {
    border-color: var(--accent);
    background: color-mix(in srgb, var(--accent) 10%, var(--card));
  }

  .scope-label {
    font-size: 12.5px;
    font-weight: 600;
  }

  .scope-hint {
    font-size: 11.5px;
    color: var(--muted);
  }

  .notes-toggle {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    font-size: 12.5px;
    color: var(--ink-2);
    cursor: pointer;
  }

  .cal-primary-btn,
  .cal-sec-btn,
  .cal-danger-btn {
    font-size: 12px;
    font-weight: 560;
    padding: 6px 11px;
    border-radius: 7px;
    cursor: pointer;
  }

  .cal-primary-btn {
    background: var(--accent);
    color: var(--accent-ink);
    border: 1px solid transparent;
  }

  .cal-sec-btn {
    background: var(--card);
    color: var(--ink);
    border: 1px solid var(--line);
  }

  .cal-danger-btn {
    background: var(--card);
    color: var(--danger);
    border: 1px solid color-mix(in srgb, var(--danger) 35%, var(--line));
  }

  .cal-primary-btn:disabled,
  .cal-sec-btn:disabled,
  .cal-danger-btn:disabled {
    opacity: 0.55;
    cursor: not-allowed;
  }
</style>
