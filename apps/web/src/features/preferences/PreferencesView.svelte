<script lang="ts">
  import type { EngineClient } from '../../lib/engine/client';
  import { localTodayIso } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import { theme, type ThemeMode } from '../../lib/ui/theme.svelte';
  import { toast } from '../../lib/ui/toastStore.svelte';
  import type { LogMode } from '../views/model';
  import {
    validateBackupJson,
    type BackupPreviewCounts,
  } from './backupValidation';
  import {
    formatBackupFilename,
    formatMarkdownFilename,
    triggerFileDownload,
  } from './download';
  import {
    AccountSettingsSection,
    PatManagerSection,
  } from '../auth';
  import EmailSettings from '../integrations/EmailSettings.svelte';
  import { ImportWizard } from '../import-export';
  import CalendarSettings from '../integrations/CalendarSettings.svelte';
  import McpSettings from '../integrations/McpSettings.svelte';
  import WebhooksSettings from '../integrations/WebhooksSettings.svelte';
  import { PushNotificationsSettings } from '../push';
  import DesktopHotkeySettings from './DesktopHotkeySettings.svelte';
  import DesktopUpdaterSettings from './DesktopUpdaterSettings.svelte';
  import { exportSnapshotToMarkdown } from './markdownExport';

  interface Props {
    backLabel?: string;
    engineClient: EngineClient | null;
    todayIso?: string;
    logMode: LogMode;
    taskCount: number;
    projectCount: number;
    areaCount: number;
    tagCount: number;
    isOffline?: boolean;
    offlineReady?: boolean;
    updateAvailable?: boolean;
    onBack: () => void;
    onChangeLogMode: (mode: LogMode) => void;
    onImported: () => Promise<void> | void;
    onApplyUpdate?: () => void;
    onDownloadFile?: (filename: string, content: string, mimeType: string) => void;
    onOpenAuth?: (tab?: 'signin' | 'signup') => void;
    onWipeLocalCache?: () => Promise<void> | void;
    showDesktopHotkeys?: boolean;
    showDesktopUpdater?: boolean;
  }

  let {
    backLabel = 'Back',
    engineClient,
    todayIso = localTodayIso(),
    logMode,
    taskCount,
    projectCount,
    areaCount,
    tagCount,
    isOffline = false,
    offlineReady = false,
    updateAvailable = false,
    onBack,
    onChangeLogMode,
    onImported,
    onApplyUpdate,
    onDownloadFile = triggerFileDownload,
    onOpenAuth,
    onWipeLocalCache,
    showDesktopHotkeys,
    showDesktopUpdater,
  }: Props = $props();

  let fileInputEl = $state<HTMLInputElement | null>(null);
  let exportBusy = $state(false);
  let importBusy = $state(false);
  let importError = $state<string | null>(null);
  let pendingImport = $state<{
    filename: string;
    normalizedJson: string;
    counts: BackupPreviewCounts;
  } | null>(null);

  const THEME_OPTIONS: ReadonlyArray<{ id: ThemeMode; label: string; hint: string }> = [
    { id: 'paper', label: 'Calm Paper', hint: 'Bright matte white' },
    { id: 'graphite', label: 'Graphite Dark', hint: 'Low-glare charcoal' },
    { id: 'system', label: 'System', hint: 'Follow OS appearance' },
  ];

  async function handleExportJson(): Promise<void> {
    if (!engineClient || exportBusy) return;
    exportBusy = true;
    try {
      const raw = await engineClient.exportJson();
      const validated = validateBackupJson(raw);
      if (!validated.ok) {
        throw new Error(validated.error);
      }
      const filename = formatBackupFilename(todayIso);
      onDownloadFile(filename, validated.normalizedJson, 'application/json;charset=utf-8');
      toast.show(`Exported ${filename}`);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      toast.show(`Export failed: ${msg}`);
    } finally {
      exportBusy = false;
    }
  }

  async function handleExportMarkdown(): Promise<void> {
    if (!engineClient || exportBusy) return;
    exportBusy = true;
    try {
      const raw = await engineClient.exportJson();
      const validated = validateBackupJson(raw);
      if (!validated.ok) {
        throw new Error(validated.error);
      }
      const markdown = exportSnapshotToMarkdown(validated.snapshot, {
        todayIso,
        userId: engineClient.getUserId(),
      });
      const filename = formatMarkdownFilename(todayIso);
      onDownloadFile(filename, markdown, 'text/markdown;charset=utf-8');
      toast.show(`Exported ${filename}`);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      toast.show(`Markdown export failed: ${msg}`);
    } finally {
      exportBusy = false;
    }
  }

  async function handleSelectBackupFile(event: Event): Promise<void> {
    const input = event.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (!file) return;

    importError = null;
    pendingImport = null;

    try {
      const text = await file.text();
      const result = validateBackupJson(text);
      if (!result.ok) {
        importError = `${result.error} Existing workspace data was not modified.`;
        return;
      }
      pendingImport = {
        filename: file.name,
        normalizedJson: result.normalizedJson,
        counts: result.counts,
      };
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      importError = `Could not read backup file: ${msg}. Existing workspace data was not modified.`;
    }
  }

  async function handleConfirmRestore(): Promise<void> {
    if (!engineClient || !pendingImport || importBusy) return;
    importBusy = true;
    importError = null;
    const preview = pendingImport;
    try {
      await engineClient.importJson(preview.normalizedJson);
      await onImported();
      pendingImport = null;
      toast.show(
        `Restored ${preview.counts.tasks} tasks, ${preview.counts.projects} projects, ${preview.counts.areas} areas`,
      );
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      importError = `Restore rejected: ${msg}. Existing workspace data was preserved.`;
    } finally {
      importBusy = false;
    }
  }

  function handleCancelRestore(): void {
    pendingImport = null;
    importError = null;
  }
</script>

<section class="prefs-view" data-testid="preferences-view" aria-label="Preferences">
  <div class="prefs-top">
    <button
      type="button"
      class="back-btn"
      data-testid="preferences-back"
      onclick={onBack}
    >
      ← {backLabel}
    </button>
  </div>

  <header class="prefs-head">
    <div class="title-row">
      <h1>
        <span class="head-ico">
          <Icon name="sliders" size={22} />
        </span>
        <span>Preferences</span>
      </h1>
    </div>
    <p class="head-sub">
      Appearance, logging policy, offline readiness, and local JSON / Markdown backups.
    </p>
  </header>

  <div class="prefs-grid">
    <section class="pref-card" aria-label="Appearance">
      <div class="pref-card-head">
        <h2 class="pref-card-title">Appearance</h2>
        <span class="pref-badge" data-testid="pref-active-theme">{theme.mode}</span>
      </div>
      <p class="pref-desc">Choose Calm Paper, Graphite Dark, or match your system preference.</p>
      <div class="segmented" role="radiogroup" aria-label="Theme">
        {#each THEME_OPTIONS as opt (opt.id)}
          <button
            type="button"
            role="radio"
            aria-checked={theme.mode === opt.id}
            class="seg-btn"
            class:active={theme.mode === opt.id}
            data-testid={`pref-theme-${opt.id}`}
            onclick={() => {
              theme.setMode(opt.id);
              toast.show(`Theme: ${opt.label}`);
            }}
          >
            <span class="seg-label">{opt.label}</span>
            <span class="seg-hint">{opt.hint}</span>
          </button>
        {/each}
      </div>
    </section>

    <section class="pref-card" aria-label="Logging Policy">
      <div class="pref-card-head">
        <h2 class="pref-card-title">Logging Policy</h2>
        <span class="pref-badge" data-testid="pref-active-log-mode">{logMode}</span>
      </div>
      <p class="pref-desc">
        Control whether completed tasks stay visible until you sweep them or move to Logbook
        immediately.
      </p>
      <div class="segmented segmented-2" role="radiogroup" aria-label="Logging policy">
        <button
          type="button"
          role="radio"
          aria-checked={logMode === 'manual'}
          class="seg-btn"
          class:active={logMode === 'manual'}
          data-testid="pref-log-manual"
          onclick={() => {
            onChangeLogMode('manual');
            toast.show('Logging set to Manual');
          }}
        >
          <span class="seg-label">Manual</span>
          <span class="seg-hint">Review before logging</span>
        </button>
        <button
          type="button"
          role="radio"
          aria-checked={logMode === 'immediate'}
          class="seg-btn"
          class:active={logMode === 'immediate'}
          data-testid="pref-log-immediate"
          onclick={() => {
            onChangeLogMode('immediate');
            toast.show('Logging set to Immediate');
          }}
        >
          <span class="seg-label">Immediate</span>
          <span class="seg-hint">Auto-log on completion</span>
        </button>
      </div>
    </section>

    <DesktopHotkeySettings forceVisible={showDesktopHotkeys} />

    <DesktopUpdaterSettings forceVisible={showDesktopUpdater} />

    <section class="pref-card pref-card-wide" aria-label="Local Backup & Export">
      <div class="pref-card-head">
        <h2 class="pref-card-title">Local Data &amp; Backups</h2>
        <span class="pref-stats" data-testid="pref-workspace-stats">
          {taskCount} tasks · {projectCount} projects · {areaCount} areas · {tagCount} tags
        </span>
      </div>
      <p class="pref-desc">
        All workspace data lives locally in IndexedDB. Export a lossless JSON backup for full
        restore, or export clean Markdown for portable notes.
      </p>

      <div class="data-actions">
        <button
          type="button"
          class="pref-primary-btn"
          data-testid="pref-export-json"
          disabled={!engineClient || exportBusy}
          onclick={() => void handleExportJson()}
        >
          <Icon name="archive-box" size={15} />
          <span>Export JSON Backup</span>
        </button>

        <button
          type="button"
          class="pref-secondary-btn"
          data-testid="pref-export-md"
          disabled={!engineClient || exportBusy}
          onclick={() => void handleExportMarkdown()}
        >
          <Icon name="notes" size={15} />
          <span>Export Markdown (.md)</span>
        </button>

        <button
          type="button"
          class="pref-secondary-btn"
          data-testid="pref-import-btn"
          disabled={!engineClient || importBusy}
          onclick={() => fileInputEl?.click()}
        >
          <Icon name="share" size={15} />
          <span>Import JSON Backup…</span>
        </button>

        <input
          bind:this={fileInputEl}
          type="file"
          accept=".json,application/json"
          class="sr-file-input"
          data-testid="pref-import-input"
          aria-label="Import JSON Backup file"
          onchange={(e) => void handleSelectBackupFile(e)}
        />
      </div>

      {#if importError}
        <div class="import-error" role="alert" data-testid="pref-import-error">
          <strong>Backup validation failed:</strong>
          <span>{importError}</span>
        </div>
      {/if}

      {#if pendingImport}
        <div class="import-preview" data-testid="pref-import-preview">
          <div class="preview-head">
            <strong>Ready to restore "{pendingImport.filename}"</strong>
            <span class="preview-counts" data-testid="pref-import-preview-counts">
              {pendingImport.counts.tasks} tasks, {pendingImport.counts.projects} projects, {pendingImport.counts.areas} areas, {pendingImport.counts.tags} tags
            </span>
          </div>
          <p class="preview-note">
            Confirming will atomically replace your current local workspace snapshot in IndexedDB.
          </p>
          <div class="preview-actions">
            <button
              type="button"
              class="pref-primary-btn"
              data-testid="pref-import-confirm"
              disabled={importBusy}
              onclick={() => void handleConfirmRestore()}
            >
              {importBusy ? 'Restoring…' : 'Confirm Restore'}
            </button>
            <button
              type="button"
              class="pref-secondary-btn"
              data-testid="pref-import-cancel"
              disabled={importBusy}
              onclick={handleCancelRestore}
            >
              Cancel
            </button>
          </div>
        </div>
      {/if}
    </section>

    <ImportWizard {engineClient} {todayIso} {onImported} />

    <section class="pref-card pref-card-wide" aria-label="Offline & Storage">
      <div class="pref-card-head">
        <h2 class="pref-card-title">Offline &amp; App Shell</h2>
        <span class="pref-badge" data-testid="pref-connection-status">
          {isOffline ? 'Offline (Local)' : 'Online'}
        </span>
      </div>
      <p class="pref-desc">
        {offlineReady
          ? 'App shell and WebAssembly engine are cached for offline cold boot.'
          : 'Local IndexedDB persistence is active; app shell caches automatically.'}
      </p>
      {#if updateAvailable && onApplyUpdate}
        <div class="update-row">
          <span>A newer version of OpenDing is ready.</span>
          <button
            type="button"
            class="pref-primary-btn"
            data-testid="pref-reload-update"
            onclick={onApplyUpdate}
          >
            Reload to Update
          </button>
        </div>
      {/if}
    </section>

    <AccountSettingsSection {onOpenAuth} {onWipeLocalCache} />

    <PushNotificationsSettings />

    <CalendarSettings />

    <McpSettings />

    <WebhooksSettings />

    <EmailSettings />

    <PatManagerSection />
  </div>
</section>

<style>
  .prefs-view {
    display: flex;
    flex-direction: column;
    gap: 14px;
  }

  .prefs-top {
    display: flex;
    align-items: center;
  }

  .back-btn {
    font-size: 12.5px;
    font-weight: 560;
    color: var(--muted);
    padding: 4px 10px;
    border-radius: 7px;
  }

  .back-btn:hover {
    color: var(--ink);
    background: var(--row-hover);
  }

  .prefs-head {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin-bottom: 2px;
  }

  .prefs-head h1 {
    margin: 0;
    display: inline-flex;
    align-items: center;
    gap: 9px;
    font-size: 24px;
    font-weight: 700;
    letter-spacing: -0.02em;
    color: var(--ink);
  }

  .prefs-head .head-sub {
    margin: 0;
    font-size: 13.5px;
    color: var(--muted);
  }

  .head-ico {
    display: inline-flex;
    align-items: center;
    color: var(--accent);
  }

  .prefs-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(280px, 1fr));
    gap: 14px;
  }

  .pref-card {
    background: var(--card);
    border: 1px solid var(--card-border);
    border-radius: 12px;
    padding: 15px 16px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .pref-card-wide {
    grid-column: 1 / -1;
  }

  .pref-card-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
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
    text-transform: capitalize;
  }

  .pref-stats {
    font-size: 12px;
    color: var(--muted);
    font-variant-numeric: tabular-nums;
  }

  .pref-desc {
    margin: 0;
    font-size: 13px;
    line-height: 1.45;
    color: var(--ink-soft);
  }

  .segmented {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 8px;
  }

  .segmented-2 {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }

  .seg-btn {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 2px;
    padding: 9px 10px;
    border-radius: 9px;
    border: 1px solid var(--line);
    background: var(--input);
    color: var(--ink);
  }

  .seg-btn:hover {
    border-color: var(--card-border);
    background: var(--row-hover);
  }

  .seg-btn.active {
    background: var(--select);
    border-color: var(--select-border);
  }

  .seg-label {
    font-size: 13px;
    font-weight: 620;
    color: var(--ink);
  }

  .seg-hint {
    font-size: 11.5px;
    color: var(--muted);
    line-height: 1.3;
  }

  .data-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    align-items: center;
  }

  .pref-primary-btn {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    padding: 8px 13px;
    border-radius: 9px;
    background: var(--accent);
    color: #ffffff;
    font-size: 13px;
    font-weight: 620;
  }

  :global([data-theme='graphite']) .pref-primary-btn {
    color: #0b1220;
  }

  .pref-primary-btn:hover:not(:disabled) {
    filter: brightness(0.95);
    background: var(--accent);
  }

  .pref-secondary-btn {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    padding: 8px 13px;
    border-radius: 9px;
    border: 1px solid var(--card-border);
    background: var(--input);
    color: var(--ink);
    font-size: 13px;
    font-weight: 560;
  }

  .pref-secondary-btn:hover:not(:disabled) {
    background: var(--row-hover);
  }

  .sr-file-input {
    position: absolute;
    width: 1px;
    height: 1px;
    padding: 0;
    margin: -1px;
    overflow: hidden;
    clip: rect(0, 0, 0, 0);
    white-space: nowrap;
    border: 0;
  }

  .import-error {
    display: flex;
    flex-direction: column;
    gap: 3px;
    padding: 10px 12px;
    border-radius: 9px;
    border: 1px solid color-mix(in srgb, var(--danger) 42%, var(--card-border));
    background: var(--danger-soft);
    color: var(--ink);
    font-size: 13px;
    line-height: 1.45;
  }

  .import-preview {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 12px 14px;
    border-radius: 10px;
    border: 1px solid var(--select-border);
    background: var(--select);
    color: var(--ink);
  }

  .preview-head {
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-size: 13.5px;
  }

  .preview-counts {
    font-size: 12.5px;
    font-weight: 600;
    color: var(--ink-soft);
    font-variant-numeric: tabular-nums;
  }

  .preview-note {
    margin: 0;
    font-size: 12.5px;
    color: var(--ink-soft);
  }

  .preview-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  .update-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    font-size: 13px;
    color: var(--ink);
  }

  @media (max-width: 540px) {
    .segmented {
      grid-template-columns: 1fr;
    }
  }
</style>
