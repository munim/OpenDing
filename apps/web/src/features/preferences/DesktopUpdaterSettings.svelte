<script lang="ts" module>
  export type UpdateChannel = 'stable' | 'beta';

  export interface UpdaterPreferences {
    auto_check_updates: boolean;
    channel: UpdateChannel;
  }

  export interface UpdateInfo {
    current_version: string;
    version: string;
    notes: string;
    pub_date?: string | null;
    download_url: string;
    signature: string;
    platform_key: string;
  }

  export type UpdateCheckOutcome =
    | { kind: 'disabled' }
    | {
        kind: 'up_to_date';
        current_version: string;
        latest_version: string;
      }
    | ({ kind: 'update_available' } & UpdateInfo);

  export interface CliInstallResult {
    installed_path: string;
    target_binary: string;
    on_path: boolean;
    message: string;
  }

  export interface InstallUpdateResult {
    version: string;
    staged_path: string;
    verified: boolean;
    message: string;
  }

  interface TauriInvokeWindow extends Window {
    __TAURI_INTERNALS__?: {
      invoke?: <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
    };
  }

  function requireTauriInvoke(): <T = unknown>(
    cmd: string,
    args?: Record<string, unknown>,
  ) => Promise<T> {
    const win = window as TauriInvokeWindow;
    const invoke = win.__TAURI_INTERNALS__?.invoke;
    if (typeof invoke !== 'function') {
      throw new Error('Tauri desktop runtime is unavailable');
    }
    return invoke;
  }

  async function defaultGetPreferences(): Promise<UpdaterPreferences> {
    return requireTauriInvoke()<UpdaterPreferences>('updater_get_preferences');
  }

  async function defaultSetAutoCheck(enabled: boolean): Promise<UpdaterPreferences> {
    return requireTauriInvoke()<UpdaterPreferences>('updater_set_auto_check', { enabled });
  }

  async function defaultCheckNow(): Promise<UpdateCheckOutcome> {
    return requireTauriInvoke()<UpdateCheckOutcome>('updater_check_now');
  }

  async function defaultInstallUpdate(update: UpdateInfo): Promise<InstallUpdateResult> {
    return requireTauriInvoke()<InstallUpdateResult>('updater_install_update', { update });
  }

  async function defaultInstallCliCommand(): Promise<CliInstallResult> {
    return requireTauriInvoke()<CliInstallResult>('updater_install_cli_command');
  }
</script>

<script lang="ts">
  import { onMount } from 'svelte';
  import { isTauriRuntime } from '../../lib/engine/factory';
  import Icon from '../../lib/icons/Icon.svelte';
  import { toast } from '../../lib/ui/toastStore.svelte';

  interface Props {
    /** Explicitly show or hide the card (defaults to `isTauriRuntime()`). */
    forceVisible?: boolean;
    /** Optional initial preferences for preview/tests. */
    initialPreferences?: UpdaterPreferences | null;
    /** Optional initial update check outcome for preview/tests. */
    initialOutcome?: UpdateCheckOutcome | null;
    /** Injectable preferences loader (defaults to Tauri `updater_get_preferences`). */
    getPreferences?: () => Promise<UpdaterPreferences>;
    /** Injectable auto-check toggle (defaults to Tauri `updater_set_auto_check`). */
    setAutoCheck?: (enabled: boolean) => Promise<UpdaterPreferences>;
    /** Injectable manual update check (defaults to Tauri `updater_check_now`). */
    checkNow?: () => Promise<UpdateCheckOutcome>;
    /** Injectable CLI installer (defaults to Tauri `updater_install_cli_command`). */
    installCliCommand?: () => Promise<CliInstallResult>;
    /** Injectable update installer (defaults to Tauri `updater_install_update`). */
    installUpdate?: (info: UpdateInfo) => Promise<InstallUpdateResult>;
    /** Optional override handler invoked when the user clicks "Restart to Update". */
    onRestartToUpdate?: (info: UpdateInfo) => Promise<void> | void;
  }

  let {
    forceVisible,
    initialPreferences = null,
    initialOutcome = null,
    getPreferences = defaultGetPreferences,
    setAutoCheck = defaultSetAutoCheck,
    checkNow = defaultCheckNow,
    installCliCommand = defaultInstallCliCommand,
    installUpdate = defaultInstallUpdate,
    onRestartToUpdate,
  }: Props = $props();

  const shouldRender = $derived(forceVisible ?? isTauriRuntime());

  let preferences = $state<UpdaterPreferences | null>(null);
  let outcome = $state<UpdateCheckOutcome | null>(null);
  let loading = $state(false);
  let toggling = $state(false);
  let checking = $state(false);
  let restarting = $state(false);
  let installingCli = $state(false);
  let errorMessage = $state<string | null>(null);
  let cliResult = $state<CliInstallResult | null>(null);
  let cliError = $state<string | null>(null);

  $effect(() => {
    if (initialPreferences && !preferences) {
      preferences = initialPreferences;
    }
  });

  $effect(() => {
    if (initialOutcome && !outcome) {
      outcome = initialOutcome;
    }
  });

  onMount(() => {
    if (!shouldRender || preferences) return;
    loading = true;
    void getPreferences()
      .then((res) => {
        preferences = res;
      })
      .catch((err) => {
        errorMessage = err instanceof Error ? err.message : String(err);
      })
      .finally(() => {
        loading = false;
      });
  });

  const autoCheckEnabled = $derived(preferences?.auto_check_updates ?? true);

  const badgeInfo = $derived.by(() => {
    if (outcome?.kind === 'update_available') {
      return { label: `v${outcome.version} Ready`, tone: 'accent' as const };
    }
    if (loading) {
      return { label: 'Loading…', tone: 'neutral' as const };
    }
    if (!autoCheckEnabled) {
      return { label: 'Air-Gapped (Manual)', tone: 'neutral' as const };
    }
    return { label: 'Ed25519 Verified', tone: 'ok' as const };
  });

  async function handleToggleAutoCheck(event: Event): Promise<void> {
    if (toggling) return;
    const input = event.currentTarget as HTMLInputElement;
    const nextValue = input.checked;
    toggling = true;
    errorMessage = null;
    try {
      const updated = await setAutoCheck(nextValue);
      preferences = updated;
      toast.show(
        updated.auto_check_updates
          ? 'Automatic signed update checks enabled'
          : 'Automatic update checks disabled (zero background pings)',
      );
    } catch (err) {
      errorMessage = err instanceof Error ? err.message : String(err);
    } finally {
      toggling = false;
    }
  }

  async function handleCheckNow(): Promise<void> {
    if (checking) return;
    checking = true;
    errorMessage = null;
    try {
      const result = await checkNow();
      outcome = result;
      if (result.kind === 'update_available') {
        toast.show(`OpenDing v${result.version} is available`);
      } else if (result.kind === 'up_to_date') {
        toast.show(`OpenDing v${result.current_version} is up to date`);
      }
    } catch (err) {
      errorMessage = err instanceof Error ? err.message : String(err);
    } finally {
      checking = false;
    }
  }

  async function handleRestartToUpdate(info: UpdateInfo): Promise<void> {
    if (restarting) return;
    restarting = true;
    errorMessage = null;
    try {
      if (onRestartToUpdate) {
        await onRestartToUpdate(info);
      } else {
        const staged = await installUpdate(info);
        toast.show(staged.message || `Restarting to apply OpenDing v${info.version}…`);
      }
    } catch (err) {
      errorMessage = err instanceof Error ? err.message : String(err);
    } finally {
      restarting = false;
    }
  }

  async function handleInstallCli(): Promise<void> {
    if (installingCli) return;
    installingCli = true;
    cliError = null;
    try {
      const result = await installCliCommand();
      cliResult = result;
      toast.show(`Installed opending CLI at ${result.installed_path}`);
    } catch (err) {
      cliError = err instanceof Error ? err.message : String(err);
    } finally {
      installingCli = false;
    }
  }
</script>

{#if shouldRender}
  <section
    class="pref-card pref-card-wide updater-card"
    aria-label="Desktop Updates & CLI"
    data-testid="desktop-updater-settings"
  >
    <div class="pref-card-head">
      <div class="updater-title-group">
        <Icon name="check-circle" size={15} />
        <h2 class="pref-card-title">Desktop Updates &amp; CLI</h2>
      </div>
      <span
        class="pref-badge updater-badge"
        class:tone-ok={badgeInfo.tone === 'ok'}
        class:tone-accent={badgeInfo.tone === 'accent'}
        data-testid="updater-status-badge"
      >
        {badgeInfo.label}
      </span>
    </div>

    <p class="pref-desc">
      Updates are verified fail-closed with a pinned Ed25519 release key over HTTPS before
      installation.
    </p>

    <div class="updater-rows">
      <div class="updater-row">
        <label class="toggle-label" for="updater-auto-check-toggle">
          <input
            id="updater-auto-check-toggle"
            type="checkbox"
            checked={autoCheckEnabled}
            disabled={loading || toggling}
            data-testid="updater-auto-check-toggle"
            onchange={(e) => void handleToggleAutoCheck(e)}
          />
          <span class="toggle-copy">
            <span class="row-title">Check for updates automatically</span>
            <span class="row-hint" data-testid="updater-airgap-note">
              When turned off, OpenDing makes zero background update requests (air-gapped safe).
            </span>
          </span>
        </label>

        <button
          type="button"
          class="pref-secondary-btn"
          data-testid="updater-check-now"
          disabled={checking}
          onclick={() => void handleCheckNow()}
        >
          {checking ? 'Checking…' : 'Check Now'}
        </button>
      </div>

      {#if errorMessage}
        <div class="updater-error" role="alert" data-testid="updater-error">
          <strong>Update check failed:</strong>
          <span>{errorMessage}</span>
        </div>
      {/if}

      {#if outcome?.kind === 'update_available'}
        <div class="update-banner" role="status" data-testid="updater-available-banner">
          <div class="banner-head">
            <div class="banner-title-block">
              <strong data-testid="updater-available-version">
                OpenDing v{outcome.version} is available
              </strong>
              <span class="banner-meta">
                Current: v{outcome.current_version}
                {#if outcome.pub_date}
                  · {outcome.pub_date}
                {/if}
              </span>
            </div>
            <button
              type="button"
              class="pref-primary-btn"
              data-testid="updater-restart-btn"
              disabled={restarting}
              onclick={() => {
                if (outcome?.kind === 'update_available') {
                  void handleRestartToUpdate(outcome);
                }
              }}
            >
              {restarting ? 'Restarting…' : 'Restart to Update'}
            </button>
          </div>
          {#if outcome.notes}
            <p class="banner-notes" data-testid="updater-release-notes">{outcome.notes}</p>
          {/if}
        </div>
      {:else if outcome?.kind === 'up_to_date'}
        <p class="up-to-date-note" data-testid="updater-up-to-date">
          OpenDing v{outcome.current_version} is up to date.
        </p>
      {/if}

      <div class="updater-row">
        <div class="row-copy">
          <span class="row-title">Command-Line Interface</span>
          <span class="row-hint">
            Link the bundled <code>opending</code> binary into your local PATH for terminal and
            Wayland capture shortcuts.
          </span>
        </div>
        <button
          type="button"
          class="pref-secondary-btn"
          data-testid="updater-install-cli-btn"
          disabled={installingCli}
          onclick={() => void handleInstallCli()}
        >
          {installingCli ? 'Installing…' : 'Install opending CLI command'}
        </button>
      </div>

      {#if cliResult}
        <div class="cli-feedback" role="status" data-testid="updater-cli-result">
          <span>{cliResult.message}</span>
        </div>
      {/if}

      {#if cliError}
        <div class="updater-error" role="alert" data-testid="updater-cli-error">
          <strong>CLI installation failed:</strong>
          <span>{cliError}</span>
        </div>
      {/if}
    </div>
  </section>
{/if}

<style>
  .updater-card {
    background: var(--card);
    border: 1px solid var(--card-border);
    border-radius: 12px;
    padding: 15px 16px;
    display: flex;
    flex-direction: column;
    gap: 10px;
    grid-column: 1 / -1;
  }

  .pref-card-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
  }

  .updater-title-group {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    color: var(--accent);
  }

  .pref-card-title {
    margin: 0;
    font-size: 12px;
    font-weight: 680;
    letter-spacing: 0.04em;
    text-transform: uppercase;
    color: var(--muted);
  }

  .pref-badge {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--ink-soft);
    background: var(--input);
    border: 1px solid var(--line);
    border-radius: 999px;
    padding: 2px 9px;
  }

  .updater-badge.tone-ok,
  .updater-badge.tone-accent {
    color: var(--ink);
    background: var(--select);
    border-color: var(--select-border);
  }

  .pref-desc {
    margin: 0;
    font-size: 13px;
    line-height: 1.45;
    color: var(--ink-soft);
  }

  .updater-rows {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .updater-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
    padding: 10px 12px;
    border-radius: 9px;
    border: 1px solid var(--line);
    background: var(--input);
  }

  .toggle-label {
    display: inline-flex;
    align-items: flex-start;
    gap: 9px;
    cursor: pointer;
    flex: 1 1 240px;
  }

  .toggle-label input[type='checkbox'] {
    margin-top: 3px;
    accent-color: var(--accent);
  }

  .toggle-copy,
  .row-copy {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .row-title {
    font-size: 13px;
    font-weight: 620;
    color: var(--ink);
  }

  .row-hint {
    font-size: 11.5px;
    color: var(--muted);
    line-height: 1.4;
  }

  .row-hint code {
    font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
    font-size: 11px;
    background: var(--card);
    border: 1px solid var(--line);
    border-radius: 4px;
    padding: 0 4px;
    color: var(--ink);
  }

  .pref-primary-btn {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    padding: 7px 12px;
    border-radius: 8px;
    background: var(--accent);
    color: var(--accent-ink);
    font-size: 12.5px;
    font-weight: 620;
  }

  .pref-primary-btn:hover:not(:disabled) {
    background: color-mix(in srgb, var(--accent) 88%, #000000);
  }

  .pref-secondary-btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 6px 11px;
    border-radius: 8px;
    border: 1px solid var(--card-border);
    background: var(--card);
    color: var(--ink);
    font-size: 12.5px;
    font-weight: 560;
    flex-shrink: 0;
  }

  .pref-secondary-btn:hover:not(:disabled) {
    background: var(--row-hover);
  }

  .update-banner {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 12px 14px;
    border-radius: 10px;
    border: 1px solid var(--select-border);
    background: var(--select);
    color: var(--ink);
  }

  .banner-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
  }

  .banner-title-block {
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-size: 13.5px;
  }

  .banner-meta {
    font-size: 11.5px;
    color: var(--ink-soft);
  }

  .banner-notes {
    margin: 0;
    font-size: 12.5px;
    line-height: 1.45;
    color: var(--ink-soft);
    white-space: pre-wrap;
  }

  .up-to-date-note,
  .cli-feedback {
    margin: 0;
    padding: 8px 11px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: var(--input);
    font-size: 12.5px;
    color: var(--ink-soft);
  }

  .updater-error {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 10px 12px;
    border-radius: 9px;
    border: 1px solid color-mix(in srgb, var(--danger) 42%, var(--card-border));
    background: var(--danger-soft);
    color: var(--ink);
    font-size: 12.5px;
    line-height: 1.45;
  }
</style>
