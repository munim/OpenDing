<script lang="ts">
  import type { EngineClient } from '../../lib/engine/client';
  import { localTodayIso } from '../../lib/engine/client';
  import { isTauriRuntime } from '../../lib/engine/factory';
  import {
    OVERDUE_STYLE_LABELS,
    overdueStyle,
    type OverdueStyle,
  } from '../../lib/ui/overdueStyle.svelte';
  import { theme, type ThemeMode } from '../../lib/ui/theme.svelte';
  import {
    getSurfaceStackSize,
    registerSurfaceLayer,
    wasSurfaceJustDismissed,
  } from '../../lib/ui/surfaceStack';
  import { toast } from '../../lib/ui/toastStore.svelte';
  import { viewport } from '../../lib/ui/viewport.svelte';
  import type { LogMode } from '../views/model';
  import AccountSettingsSection from '../auth/AccountSettingsSection.svelte';
  import { authStore as defaultAuthStore, type AuthStore } from '../auth/authStore.svelte';
  import PatManagerSection from '../auth/PatManagerSection.svelte';
  import {
    validateBackupJson,
    type BackupPreviewCounts,
  } from './backupValidation';
  import {
    formatBackupFilename,
    formatMarkdownFilename,
    triggerFileDownload,
  } from './download';
  import IntegrationRow, { type StatusPillTone } from './IntegrationRow.svelte';
  import { exportSnapshotToMarkdown } from './markdownExport';
  import SettingsIcon from './SettingsIcon.svelte';
  import {
    INTEGRATION_ITEMS,
    getCategoryMeta,
    getVisibleCategories,
    groupSearchResultsByCategory,
    normalizeSearchQuery,
    resolveValidCategory,
    type IntegrationKey,
    type IntegrationMeta,
    type PreferenceCategory,
    type PreferenceSectionId,
  } from './settingsCatalog';

  const integrationModules = {
    calendar: () => import('../integrations/CalendarSettings.svelte'),
    mcp: () => import('../integrations/McpSettings.svelte'),
    webhooks: () => import('../integrations/WebhooksSettings.svelte'),
    email: () => import('../integrations/EmailSettings.svelte'),
  } satisfies Record<IntegrationKey, () => Promise<unknown>>;

  function reportSettingsError(error: unknown): void {
    console.error('OpenDing settings section failed to render', error);
  }

  export interface IntegrationStatusOverride {
    label: string;
    tone?: StatusPillTone;
  }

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
    presentation?: 'modal' | 'inline';
    initialCategory?: PreferenceCategory;
    onClose?: () => void;
    authStore?: AuthStore;
    integrationStatuses?: Partial<Record<IntegrationKey, IntegrationStatusOverride>>;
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
    presentation = 'inline',
    initialCategory = 'general',
    onClose,
    authStore = defaultAuthStore,
    integrationStatuses,
  }: Props = $props();

  const THEME_OPTIONS: ReadonlyArray<{ id: ThemeMode; label: string; hint: string }> = [
    { id: 'paper', label: 'Calm Paper', hint: 'Bright matte white' },
    { id: 'graphite', label: 'Graphite Dark', hint: 'Low-glare charcoal' },
    { id: 'system', label: 'System', hint: 'Follow OS appearance' },
  ];

  const OVERDUE_STYLE_OPTIONS: ReadonlyArray<{
    id: OverdueStyle;
    label: string;
    isDefault?: boolean;
    hint: string;
  }> = [
    {
      id: 'checkbox',
      label: OVERDUE_STYLE_LABELS.checkbox,
      isDefault: true,
      hint: 'Warm-amber checkbox outline with compact age',
    },
    {
      id: 'subline',
      label: OVERDUE_STYLE_LABELS.subline,
      hint: 'Neutral checkbox with amber dot and relative age',
    },
    {
      id: 'section',
      label: OVERDUE_STYLE_LABELS.section,
      hint: 'Collapsible carried-over group with reschedule',
    },
  ];

  function selectOverdueStyle(next: OverdueStyle): void {
    overdueStyle.setStyle(next);
    const matched = OVERDUE_STYLE_OPTIONS.find((opt) => opt.id === next);
    toast.show(`Overdue style: ${matched?.label ?? next}`);
  }

  function handleOverdueRadioKeydown(event: KeyboardEvent, currentIndex: number): void {
    let nextIndex: number | null = null;
    if (event.key === 'ArrowRight' || event.key === 'ArrowDown') {
      nextIndex = (currentIndex + 1) % OVERDUE_STYLE_OPTIONS.length;
    } else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') {
      nextIndex = (currentIndex - 1 + OVERDUE_STYLE_OPTIONS.length) % OVERDUE_STYLE_OPTIONS.length;
    } else if (event.key === 'Home') {
      nextIndex = 0;
    } else if (event.key === 'End') {
      nextIndex = OVERDUE_STYLE_OPTIONS.length - 1;
    }
    if (nextIndex === null) return;
    event.preventDefault();
    const nextOpt = OVERDUE_STYLE_OPTIONS[nextIndex];
    if (!nextOpt) return;
    selectOverdueStyle(nextOpt.id);
    const group = (event.currentTarget as HTMLElement | null)?.closest('[role="radiogroup"]');
    const radios = group?.querySelectorAll<HTMLButtonElement>('[role="radio"]');
    radios?.[nextIndex]?.focus();
  }

  const INTEGRATION_BY_KEY: Record<IntegrationKey, IntegrationMeta> = {
    calendar: INTEGRATION_ITEMS[0]!,
    mcp: INTEGRATION_ITEMS[1]!,
    webhooks: INTEGRATION_ITEMS[2]!,
    email: INTEGRATION_ITEMS[3]!,
  };

  let fileInputEl = $state<HTMLInputElement | null>(null);
  let searchInputEl = $state<HTMLInputElement | null>(null);
  let dialogEl = $state<HTMLDivElement | null>(null);
  let layerDepth = $state(0);
  let exportBusy = $state(false);
  let importBusy = $state(false);
  let importError = $state<string | null>(null);
  let pendingImport = $state<{
    filename: string;
    normalizedJson: string;
    counts: BackupPreviewCounts;
  } | null>(null);

  let userSelectedCategory = $state<PreferenceCategory | null>(null);
  let searchQuery = $state('');
  let expandedIntegrations = $state<Record<IntegrationKey, boolean>>({
    calendar: false,
    mcp: false,
    webhooks: false,
    email: false,
  });

  const showHotkeysSection = $derived(showDesktopHotkeys ?? isTauriRuntime());
  const showUpdaterSection = $derived(showDesktopUpdater ?? isTauriRuntime());
  const isDesktopRuntime = $derived(showHotkeysSection || showUpdaterSection);

  const visibleCategories = $derived(getVisibleCategories(isDesktopRuntime));
  const activeCategory = $derived<PreferenceCategory>(
    resolveValidCategory(userSelectedCategory ?? initialCategory, isDesktopRuntime),
  );
  const activeCategoryMeta = $derived(getCategoryMeta(activeCategory));

  const normalizedQuery = $derived(normalizeSearchQuery(searchQuery));
  const isSearching = $derived(normalizedQuery.length > 0);
  const searchGroups = $derived.by(() => {
    if (!isSearching) return [];
    return groupSearchResultsByCategory(searchQuery, isDesktopRuntime)
      .map((group) => ({
        category: group.category,
        entries: group.entries.filter((entry) => {
          if (entry.id === 'desktop-hotkeys') return showHotkeysSection;
          if (entry.id === 'desktop-updater') return showUpdaterSection;
          return true;
        }),
      }))
      .filter((group) => group.entries.length > 0);
  });
  const totalSearchMatches = $derived(
    searchGroups.reduce((sum, group) => sum + group.entries.length, 0),
  );

  const isModal = $derived(presentation === 'modal');

  function handleClose(): void {
    if (onClose) {
      onClose();
    } else {
      onBack();
    }
  }

  function handleModalEscape(): void {
    if (searchQuery.trim().length > 0) {
      searchQuery = '';
      return;
    }
    handleClose();
  }

  function handleBackdropClick(event: MouseEvent): void {
    if (event.target === event.currentTarget && !wasSurfaceJustDismissed()) {
      handleClose();
    }
  }

  function selectCategory(category: PreferenceCategory): void {
    userSelectedCategory = category;
    if (searchQuery) {
      searchQuery = '';
    }
  }

  function clearSearch(): void {
    searchQuery = '';
    searchInputEl?.focus();
  }

  function toggleIntegration(key: IntegrationKey): void {
    expandedIntegrations = {
      ...expandedIntegrations,
      [key]: !expandedIntegrations[key],
    };
  }

  function getCategoryCue(
    categoryId: PreferenceCategory,
  ): { label: string; tone: StatusPillTone } | null {
    if (categoryId === 'account') {
      if (authStore.isAuthenticated) {
        return { label: 'Signed in', tone: 'ok' };
      }
      if (authStore.isAuthExpired) {
        return { label: 'Expired', tone: 'warn' };
      }
      return { label: 'Local', tone: 'muted' };
    }
    if (categoryId === 'desktop' && updateAvailable) {
      return { label: 'Update available', tone: 'accent' };
    }
    if (categoryId === 'data') {
      if (isOffline) {
        return { label: 'Offline', tone: 'muted' };
      }
      if (!isDesktopRuntime && updateAvailable) {
        return { label: 'Update', tone: 'accent' };
      }
    }
    return null;
  }

  function getIntegrationStatus(key: IntegrationKey): { label: string; tone: StatusPillTone } {
    const custom = integrationStatuses?.[key];
    if (custom) {
      return {
        label: custom.label,
        tone: custom.tone ?? 'neutral',
      };
    }

    if (!authStore.isAuthenticated) {
      return { label: 'Local only', tone: 'muted' };
    }

    if (key === 'mcp') {
      const hasMcpToken = authStore.tokens.some((token) => token.scopes.includes('mcp'));
      return hasMcpToken
        ? { label: 'Enabled', tone: 'ok' }
        : { label: 'Not configured', tone: 'neutral' };
    }

    return { label: 'Not configured', tone: 'neutral' };
  }

  $effect(() => {
    if (!isModal || typeof window === 'undefined') return;

    const previouslyFocused =
      typeof document !== 'undefined' && document.activeElement instanceof HTMLElement
        ? document.activeElement
        : null;

    if (dialogEl && typeof document !== 'undefined' && !dialogEl.contains(document.activeElement)) {
      dialogEl.focus();
    }

    const registration = registerSurfaceLayer({
      id: Symbol('PreferencesModal'),
      close: handleClose,
      onEscape: handleModalEscape,
      containsTarget: (target) =>
        target instanceof Node && dialogEl !== null && dialogEl.contains(target),
      containsAnchor: () => false,
    });
    layerDepth = registration.getDepth();

    // Fallback for Escape events dispatched directly on window (e.g. unit tests)
    const onWindowKeydown = (event: KeyboardEvent): void => {
      if (
        event.key === 'Escape' &&
        !event.defaultPrevented &&
        getSurfaceStackSize() <= layerDepth + 1
      ) {
        event.preventDefault();
        handleModalEscape();
      }
    };

    window.addEventListener('keydown', onWindowKeydown);

    return () => {
      registration.unregister();
      window.removeEventListener('keydown', onWindowKeydown);
      if (previouslyFocused && typeof document !== 'undefined' && document.contains(previouslyFocused)) {
        previouslyFocused.focus();
      }
    };
  });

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

{#snippet appearanceRow()}
  <div class="pref-row pref-row-stack" data-testid="pref-section-appearance">
    <div class="pref-row-head">
      <div class="pref-row-copy">
        <h3 class="pref-row-title">Appearance</h3>
        <p class="pref-row-desc">
          Choose Calm Paper, Graphite Dark, or match your system preference.
        </p>
      </div>
      <span class="pref-badge" data-testid="pref-active-theme">{theme.mode}</span>
    </div>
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
  </div>
{/snippet}

{#snippet loggingRow()}
  <div class="pref-row pref-row-stack" data-testid="pref-section-logging">
    <div class="pref-row-head">
      <div class="pref-row-copy">
        <h3 class="pref-row-title">Logging Policy</h3>
        <p class="pref-row-desc">
          Control whether completed tasks stay visible until you sweep them or move to Logbook
          immediately.
        </p>
      </div>
      <span class="pref-badge" data-testid="pref-active-log-mode">{logMode}</span>
    </div>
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
  </div>
{/snippet}

{#snippet overdueStyleRow()}
  <div class="pref-row pref-row-stack" data-testid="pref-section-overdue-style">
    <div class="pref-row-head">
      <div class="pref-row-copy">
        <h3 class="pref-row-title">Overdue Style</h3>
        <p class="pref-row-desc">
          Choose how carried-over tasks are indicated in lists: amber checkbox with compact age, a
          quiet sub-line marker, or a collapsible Carried Over section.
        </p>
      </div>
      <span class="pref-badge" data-testid="pref-active-overdue-style">
        {OVERDUE_STYLE_LABELS[overdueStyle.style]}
      </span>
    </div>
    <div class="segmented" role="radiogroup" aria-label="Overdue style">
      {#each OVERDUE_STYLE_OPTIONS as opt, index (opt.id)}
        <button
          type="button"
          role="radio"
          aria-checked={overdueStyle.style === opt.id}
          class="seg-btn seg-btn-preview"
          class:active={overdueStyle.style === opt.id}
          data-testid={`pref-overdue-style-${opt.id}`}
          onclick={() => selectOverdueStyle(opt.id)}
          onkeydown={(event) => handleOverdueRadioKeydown(event, index)}
        >
          <span class="seg-label-row">
            <span class="seg-label">{opt.label}</span>
            {#if opt.isDefault}
              <span class="seg-default-tag">Default</span>
            {/if}
          </span>
          <span class="seg-hint">{opt.hint}</span>
          <span
            class="overdue-preview"
            aria-hidden="true"
            data-testid={`pref-overdue-preview-${opt.id}`}
          >
            {#if opt.id === 'checkbox'}
              <span class="overdue-preview-row">
                <span class="overdue-preview-check is-amber"></span>
                <span class="overdue-preview-bar"></span>
                <span class="overdue-preview-age">2d</span>
              </span>
            {:else if opt.id === 'subline'}
              <span class="overdue-preview-row is-subline">
                <span class="overdue-preview-check"></span>
                <span class="overdue-preview-body">
                  <span class="overdue-preview-bar"></span>
                  <span class="overdue-preview-sub">
                    <span class="overdue-preview-dot"></span>
                    <span class="overdue-preview-sub-age">2d ago</span>
                  </span>
                </span>
              </span>
            {:else}
              <span class="overdue-preview-section">
                <span class="overdue-preview-sec-head">
                  <span class="overdue-preview-sec-title">
                    <svg
                      class="overdue-preview-chevron"
                      width="8"
                      height="8"
                      viewBox="0 0 12 12"
                      fill="none"
                      stroke="currentColor"
                      stroke-width="1.8"
                      stroke-linecap="round"
                      stroke-linejoin="round"
                      aria-hidden="true"
                    >
                      <path d="M2.5 4.25L6 7.75L9.5 4.25" />
                    </svg>
                    <span>Carried over</span>
                  </span>
                  <span class="overdue-preview-sec-action">Reschedule</span>
                </span>
                <span class="overdue-preview-row is-section">
                  <span class="overdue-preview-check"></span>
                  <span class="overdue-preview-bar"></span>
                  <span class="overdue-preview-date">Nov 30</span>
                </span>
              </span>
            {/if}
          </span>
        </button>
      {/each}
    </div>
  </div>
{/snippet}

{#snippet backupsGroup()}
  <div class="pref-group" data-testid="pref-section-backups">
    <div class="pref-row pref-row-stack">
      <div class="pref-row-head">
        <div class="pref-row-copy">
          <h3 class="pref-row-title">Local Data &amp; Backups</h3>
          <p class="pref-row-desc">
            All workspace data lives locally in IndexedDB. Export a lossless JSON backup for full
            restore, or export clean Markdown for portable notes.
          </p>
        </div>
        <span class="pref-stats" data-testid="pref-workspace-stats">
          {taskCount} tasks · {projectCount} projects · {areaCount} areas · {tagCount} tags
        </span>
      </div>

      <div class="data-actions">
        <button
          type="button"
          class="pref-primary-btn"
          data-testid="pref-export-json"
          disabled={!engineClient || exportBusy}
          onclick={() => void handleExportJson()}
        >
          <SettingsIcon name="archive-box" size={15} />
          <span>Export JSON Backup</span>
        </button>

        <button
          type="button"
          class="pref-secondary-btn"
          data-testid="pref-export-md"
          disabled={!engineClient || exportBusy}
          onclick={() => void handleExportMarkdown()}
        >
          <SettingsIcon name="notes" size={15} />
          <span>Export Markdown (.md)</span>
        </button>

        <button
          type="button"
          class="pref-secondary-btn"
          data-testid="pref-import-btn"
          disabled={!engineClient || importBusy}
          onclick={() => fileInputEl?.click()}
        >
          <SettingsIcon name="share" size={15} />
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
    </div>
  </div>
{/snippet}

{#snippet offlineGroup()}
  <div class="pref-group" data-testid="pref-section-offline">
    <div class="pref-row pref-row-stack">
      <div class="pref-row-head">
        <div class="pref-row-copy">
          <h3 class="pref-row-title">Offline &amp; App Shell</h3>
          <p class="pref-row-desc">
            {offlineReady
              ? 'App shell and WebAssembly engine are cached for offline cold boot.'
              : 'Local IndexedDB persistence is active; app shell caches automatically.'}
          </p>
        </div>
        <span class="pref-badge" data-testid="pref-connection-status">
          {isOffline ? 'Offline (Local)' : 'Online'}
        </span>
      </div>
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
    </div>
  </div>
{/snippet}

{#snippet loadingSettings()}
  <p class="loading-settings" role="status">Loading settings…</p>
{/snippet}

{#snippet failedSettings(_error: unknown, retry: () => void)}
  <div class="loading-settings" role="alert">
    <p>Could not load this settings section.</p>
    <button type="button" class="pref-secondary-btn" onclick={retry}>Retry</button>
  </div>
{/snippet}

{#snippet integrationItem(key: IntegrationKey)}
  {@const meta = INTEGRATION_BY_KEY[key]}
  {@const status = getIntegrationStatus(key)}
  <IntegrationRow
    id={key}
    title={meta.title}
    summary={meta.summary}
    icon={meta.icon}
    statusLabel={status.label}
    statusTone={status.tone}
    expanded={expandedIntegrations[key]}
    onToggle={() => toggleIntegration(key)}
  >
    <svelte:boundary failed={failedSettings} onerror={reportSettingsError}>
      {#await integrationModules[key]()}
        {@render loadingSettings()}
      {:then { default: IntegrationSettings }}
        <IntegrationSettings store={authStore} />
      {/await}
    </svelte:boundary>
  </IntegrationRow>
{/snippet}

{#snippet renderSingleSection(sectionId: PreferenceSectionId)}
  {#if sectionId === 'appearance'}
    <div class="pref-group">
      {@render appearanceRow()}
    </div>
  {:else if sectionId === 'logging'}
    <div class="pref-group">
      {@render loggingRow()}
    </div>
  {:else if sectionId === 'overdue-style'}
    <div class="pref-group">
      {@render overdueStyleRow()}
    </div>
  {:else if sectionId === 'account'}
    <div class="pref-group embedded-section">
      <AccountSettingsSection store={authStore} {onOpenAuth} {onWipeLocalCache} />
    </div>
  {:else if sectionId === 'pats'}
    <div class="pref-group embedded-section">
      <PatManagerSection store={authStore} />
    </div>
  {:else if sectionId === 'push'}
    <div class="pref-group embedded-section">
      <svelte:boundary failed={failedSettings} onerror={reportSettingsError}>
        {#await import('../push/PushNotificationsSettings.svelte')}
          {@render loadingSettings()}
        {:then { default: PushNotificationsSettings }}
          <PushNotificationsSettings store={authStore} />
        {/await}
      </svelte:boundary>
    </div>
  {:else if sectionId === 'calendar'}
    <div class="pref-group">
      {@render integrationItem('calendar')}
    </div>
  {:else if sectionId === 'mcp'}
    <div class="pref-group">
      {@render integrationItem('mcp')}
    </div>
  {:else if sectionId === 'webhooks'}
    <div class="pref-group">
      {@render integrationItem('webhooks')}
    </div>
  {:else if sectionId === 'email'}
    <div class="pref-group">
      {@render integrationItem('email')}
    </div>
  {:else if sectionId === 'backups'}
    {@render backupsGroup()}
  {:else if sectionId === 'import'}
    <div class="pref-group embedded-section">
      <svelte:boundary failed={failedSettings} onerror={reportSettingsError}>
        {#await import('../import-export/ImportWizard.svelte')}
          {@render loadingSettings()}
        {:then { default: ImportWizard }}
          <ImportWizard {engineClient} {todayIso} {onImported} />
        {/await}
      </svelte:boundary>
    </div>
  {:else if sectionId === 'offline'}
    {@render offlineGroup()}
  {:else if sectionId === 'desktop-hotkeys' && showHotkeysSection}
    <div class="pref-group embedded-section">
      <svelte:boundary failed={failedSettings} onerror={reportSettingsError}>
        {#await import('./DesktopHotkeySettings.svelte')}
          {@render loadingSettings()}
        {:then { default: DesktopHotkeySettings }}
          <DesktopHotkeySettings forceVisible={showHotkeysSection} />
        {/await}
      </svelte:boundary>
    </div>
  {:else if sectionId === 'desktop-updater' && showUpdaterSection}
    <div class="pref-group embedded-section">
      <svelte:boundary failed={failedSettings} onerror={reportSettingsError}>
        {#await import('./DesktopUpdaterSettings.svelte')}
          {@render loadingSettings()}
        {:then { default: DesktopUpdaterSettings }}
          <DesktopUpdaterSettings forceVisible={showUpdaterSection} />
        {/await}
      </svelte:boundary>
    </div>
  {/if}
{/snippet}

{#snippet shellContent()}
  <nav class="prefs-sidebar" aria-label="Settings navigation">
    <div class="sidebar-top">
      <div class="sidebar-brand">
        {#if !isModal}
          <button
            type="button"
            class="icon-nav-btn back-btn"
            data-testid="preferences-back"
            onclick={onBack}
            aria-label={backLabel}
          >
            <SettingsIcon name="arrow-left" size={15} />
            <span class="back-label">{backLabel}</span>
          </button>
        {/if}
        <div class="sidebar-title-row">
          <span class="head-ico" aria-hidden="true">
            <SettingsIcon name="sliders" size={18} />
          </span>
          <h1 class="sidebar-title">Preferences</h1>
        </div>
      </div>

      {#if isModal && viewport.isMobile}
        <button
          type="button"
          class="close-btn"
          data-testid="preferences-close"
          aria-label="Close Preferences"
          onclick={handleClose}
        >
          <SettingsIcon name="close" size={16} />
        </button>
      {/if}
    </div>

    <div class="search-wrap">
      <span class="search-ico" aria-hidden="true">
        <SettingsIcon name="search" size={14} />
      </span>
      <input
        bind:this={searchInputEl}
        type="search"
        class="search-input"
        placeholder="Search settings…"
        aria-label="Search settings"
        data-testid="preferences-search"
        bind:value={searchQuery}
      />
      {#if searchQuery.length > 0}
        <button
          type="button"
          class="search-clear"
          aria-label="Clear settings search"
          data-testid="preferences-search-clear"
          onclick={clearSearch}
        >
          <SettingsIcon name="close" size={13} />
        </button>
      {/if}
    </div>

    <div
      class="category-nav"
      role="tablist"
      aria-label="Settings categories"
      data-testid="preferences-category-nav"
    >
      {#each visibleCategories as cat (cat.id)}
        {@const cue = getCategoryCue(cat.id)}
        {@const isSelected = !isSearching && activeCategory === cat.id}
        <button
          type="button"
          role="tab"
          aria-selected={isSelected}
          aria-controls="preferences-content-pane"
          class="category-btn"
          class:active={isSelected}
          data-testid={`pref-cat-${cat.id}`}
          onclick={() => selectCategory(cat.id)}
        >
          <span class="cat-main">
            <span class="cat-ico" aria-hidden="true">
              <SettingsIcon name={cat.icon} size={15} />
            </span>
            <span class="cat-label">{viewport.isMobile ? cat.shortLabel : cat.label}</span>
          </span>
          {#if cue}
            <span
              class={`cat-cue tone-${cue.tone}`}
              data-testid={`pref-cat-cue-${cat.id}`}
            >
              {cue.label}
            </span>
          {/if}
        </button>
      {/each}
    </div>
  </nav>

  <div
    id="preferences-content-pane"
    class="prefs-pane"
    role="tabpanel"
    aria-label={isSearching ? 'Settings search results' : activeCategoryMeta.label}
    data-testid="preferences-content-pane"
  >
    <header class="pane-header">
      <div class="pane-header-copy">
        {#if isSearching}
          <h2 class="pane-title">
            <span class="pane-title-ico" aria-hidden="true">
              <SettingsIcon name="search" size={17} />
            </span>
            <span>Search Results</span>
          </h2>
          <p class="pane-sub" data-testid="preferences-search-summary">
            {totalSearchMatches === 0
              ? `No matches for "${searchQuery.trim()}"`
              : `${totalSearchMatches} matching ${totalSearchMatches === 1 ? 'setting' : 'settings'} across ${searchGroups.length} ${searchGroups.length === 1 ? 'category' : 'categories'}`}
          </p>
        {:else}
          <h2 class="pane-title" data-testid="preferences-pane-title">
            <span class="pane-title-ico" aria-hidden="true">
              <SettingsIcon name={activeCategoryMeta.icon} size={17} />
            </span>
            <span>{activeCategoryMeta.label}</span>
          </h2>
          <p class="pane-sub">{activeCategoryMeta.description}</p>
        {/if}
      </div>

      {#if isModal && !viewport.isMobile}
        <button
          type="button"
          class="close-btn"
          data-testid="preferences-close"
          aria-label="Close Preferences"
          onclick={handleClose}
        >
          <SettingsIcon name="close" size={16} />
        </button>
      {/if}
    </header>

    <div class="pane-body">
      {#if isSearching}
        {#if searchGroups.length === 0}
          <div class="search-empty" data-testid="preferences-search-empty">
            <span class="search-empty-ico" aria-hidden="true">
              <SettingsIcon name="search" size={22} />
            </span>
            <p class="search-empty-title">No settings match "{searchQuery.trim()}"</p>
            <p class="search-empty-hint">
              Try searching for theme, logging, 2FA, passkey, calendar, webhook, import, or backup.
            </p>
            <button
              type="button"
              class="pref-secondary-btn"
              data-testid="preferences-search-reset"
              onclick={clearSearch}
            >
              Clear search
            </button>
          </div>
        {:else}
          <div class="search-results-stack" data-testid="preferences-search-results">
            {#each searchGroups as group (group.category.id)}
              <section
                class="search-category-block"
                aria-label={group.category.label}
                data-testid={`pref-search-group-${group.category.id}`}
              >
                <div class="search-category-head">
                  <span class="search-category-label">
                    <SettingsIcon name={group.category.icon} size={14} />
                    <span>{group.category.label}</span>
                  </span>
                  <button
                    type="button"
                    class="search-jump-btn"
                    onclick={() => selectCategory(group.category.id)}
                  >
                    Open {group.category.shortLabel}
                  </button>
                </div>

                <div class="section-stack">
                  {#each group.entries as entry (entry.id)}
                    {@render renderSingleSection(entry.id)}
                  {/each}
                </div>
              </section>
            {/each}
          </div>
        {/if}
      {:else if activeCategory === 'general'}
        <div class="section-stack" data-testid="pref-panel-general">
          <div class="pref-group">
            {@render appearanceRow()}
            {@render loggingRow()}
            {@render overdueStyleRow()}
          </div>
        </div>
      {:else if activeCategory === 'account'}
        <div class="section-stack" data-testid="pref-panel-account">
          <div class="pref-group embedded-section">
            <AccountSettingsSection store={authStore} {onOpenAuth} {onWipeLocalCache} />
          </div>
          <div class="pref-group embedded-section">
            <PatManagerSection store={authStore} />
          </div>
        </div>
      {:else if activeCategory === 'notifications'}
        <div class="section-stack" data-testid="pref-panel-notifications">
          {@render renderSingleSection('push')}
        </div>
      {:else if activeCategory === 'integrations'}
        <div class="section-stack" data-testid="pref-panel-integrations">
          <div class="pref-group" data-testid="integrations-list">
            {#each INTEGRATION_ITEMS as item (item.key)}
              {@render integrationItem(item.key)}
            {/each}
          </div>
        </div>
      {:else if activeCategory === 'data'}
        <div class="section-stack" data-testid="pref-panel-data">
          {@render backupsGroup()}
          {@render renderSingleSection('import')}
          {@render offlineGroup()}
        </div>
      {:else if activeCategory === 'desktop' && isDesktopRuntime}
        <div class="section-stack" data-testid="pref-panel-desktop">
          {@render renderSingleSection('desktop-hotkeys')}
          {@render renderSingleSection('desktop-updater')}
        </div>
      {/if}
    </div>
  </div>
{/snippet}

{#if isModal}
  <div
    class="prefs-backdrop"
    style:z-index={layerDepth > 0 ? `calc(var(--z-surface) + ${layerDepth} * 2)` : undefined}
    data-testid="preferences-backdrop"
    role="presentation"
    onclick={handleBackdropClick}
  >
    <div
      bind:this={dialogEl}
      class="prefs-shell prefs-modal"
      role="dialog"
      aria-modal="true"
      aria-label="Preferences"
      data-testid="preferences-view"
      data-presentation="modal"
      tabindex="-1"
    >
      {@render shellContent()}
    </div>
  </div>
{:else}
  <section
    class="prefs-shell prefs-inline"
    data-testid="preferences-view"
    data-presentation="inline"
    aria-label="Preferences"
  >
    {@render shellContent()}
  </section>
{/if}

<style>
  .loading-settings {
    margin: 0;
    padding: 14px;
    color: var(--muted);
    font-size: 13px;
  }

  .prefs-backdrop {
    position: fixed;
    inset: 0;
    z-index: var(--z-modal);
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 24px;
    background: var(--scrim);
    backdrop-filter: blur(4px);
  }

  .prefs-shell {
    display: flex;
    min-height: 0;
    background: var(--paper);
    color: var(--ink);
    border: 1px solid var(--card-border);
    border-radius: 14px;
    overflow: hidden;
  }

  .prefs-modal {
    width: min(920px, calc(100vw - 48px));
    height: min(680px, calc(100vh - 64px));
    box-shadow: var(--popover-shadow);
  }

  .prefs-inline {
    width: 100%;
    min-height: 560px;
  }

  /* Left Category Sidebar */
  .prefs-sidebar {
    width: 228px;
    flex: 0 0 228px;
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 14px 10px;
    background: var(--rail);
    border-right: 1px solid var(--line);
    min-height: 0;
  }

  .sidebar-top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 0 4px;
  }

  .sidebar-brand {
    display: flex;
    flex-direction: column;
    gap: 6px;
    min-width: 0;
  }

  .back-btn {
    align-self: flex-start;
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-size: 12px;
    font-weight: 560;
    color: var(--muted);
    padding: 3px 7px 3px 4px;
    border-radius: 7px;
  }

  .back-btn:hover {
    color: var(--ink);
    background: var(--rail-hover);
  }

  .sidebar-title-row {
    display: inline-flex;
    align-items: center;
    gap: 8px;
  }

  .head-ico {
    display: inline-flex;
    align-items: center;
    color: var(--accent);
  }

  .sidebar-title {
    margin: 0;
    font-size: 16px;
    font-weight: 680;
    letter-spacing: -0.015em;
    color: var(--ink);
  }

  .close-btn {
    width: 30px;
    height: 30px;
    border-radius: 8px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    color: var(--muted);
    flex: none;
  }

  .close-btn:hover {
    background: var(--row-hover);
    color: var(--ink);
  }

  .search-wrap {
    position: relative;
    display: flex;
    align-items: center;
    padding: 0 2px;
  }

  .search-ico {
    position: absolute;
    left: 11px;
    display: inline-flex;
    color: var(--muted);
    pointer-events: none;
  }

  .search-input {
    width: 100%;
    height: 32px;
    padding: 0 28px 0 30px;
    border-radius: 8px;
    border: 1px solid var(--line);
    background: var(--card);
    color: var(--ink);
    font-size: 12.5px;
  }

  .search-input::placeholder {
    color: var(--muted-faint);
  }

  .search-input:focus {
    outline: none;
    border-color: var(--focus);
    box-shadow: 0 0 0 2px var(--accent-soft);
  }

  .search-clear {
    position: absolute;
    right: 6px;
    width: 22px;
    height: 22px;
    border-radius: 6px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    color: var(--muted);
  }

  .search-clear:hover {
    background: var(--row-hover);
    color: var(--ink);
  }

  .category-nav {
    display: flex;
    flex-direction: column;
    gap: 2px;
    overflow-y: auto;
    min-height: 0;
  }

  .category-btn {
    width: 100%;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 8px 9px;
    border-radius: 8px;
    text-align: left;
    color: var(--ink-soft);
    font-size: 13px;
    font-weight: 520;
    transition: background-color 110ms ease, color 110ms ease;
  }

  .category-btn:hover {
    background: var(--rail-hover);
    color: var(--ink);
  }

  .category-btn.active {
    background: var(--rail-active);
    color: var(--ink);
    font-weight: 620;
  }

  .category-btn:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: -2px;
  }

  .cat-main {
    display: inline-flex;
    align-items: center;
    gap: 9px;
    min-width: 0;
  }

  .cat-ico {
    display: inline-flex;
    align-items: center;
    color: var(--muted);
    flex: none;
  }

  .category-btn.active .cat-ico {
    color: var(--accent);
  }

  .cat-label {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .cat-cue {
    font-size: 10.5px;
    font-weight: 620;
    line-height: 1;
    padding: 3px 6px;
    border-radius: 999px;
    border: 1px solid var(--line);
    background: var(--card);
    color: var(--muted);
    white-space: nowrap;
    flex: none;
  }

  .cat-cue.tone-ok {
    background: var(--mint-soft);
    border-color: color-mix(in srgb, var(--mint) 36%, var(--line));
    color: var(--mint);
  }

  .cat-cue.tone-accent {
    background: var(--accent-soft);
    border-color: var(--select-border);
    color: var(--accent);
  }

  .cat-cue.tone-warn {
    background: var(--danger-soft);
    border-color: color-mix(in srgb, var(--danger) 35%, var(--line));
    color: var(--danger);
  }

  .cat-cue.tone-muted {
    background: var(--input);
    border-color: var(--line);
    color: var(--muted);
  }

  /* Right Content Pane */
  .prefs-pane {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    background: var(--paper);
  }

  .pane-header {
    position: sticky;
    top: 0;
    /* Keep the header above scrolling settings, below the global surface layers. */
    z-index: 2;
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 12px;
    padding: 16px 22px 14px;
    border-bottom: 1px solid var(--line);
    background: var(--paper);
  }

  .pane-header-copy {
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 0;
  }

  .pane-title {
    margin: 0;
    display: inline-flex;
    align-items: center;
    gap: 8px;
    font-size: 18px;
    font-weight: 680;
    letter-spacing: -0.015em;
    color: var(--ink);
  }

  .pane-title-ico {
    display: inline-flex;
    align-items: center;
    color: var(--accent);
  }

  .pane-sub {
    margin: 0;
    font-size: 12.5px;
    color: var(--muted);
    line-height: 1.4;
  }

  .pane-body {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 18px 22px 24px;
  }

  .section-stack {
    display: flex;
    flex-direction: column;
    gap: 14px;
  }

  /* Grouped Row Lists */
  .pref-group {
    background: var(--card);
    border: 1px solid var(--line);
    border-radius: 11px;
    overflow: hidden;
  }

  .pref-group :global(.integration-item + .integration-item) {
    border-top: 1px solid var(--line);
  }

  .pref-row {
    padding: 14px 16px;
    display: flex;
    flex-direction: column;
    gap: 11px;
  }

  .pref-row + .pref-row {
    border-top: 1px solid var(--line);
  }

  .pref-row-head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
  }

  .pref-row-copy {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
    flex: 1;
  }

  .pref-row-title {
    margin: 0;
    font-size: 13.5px;
    font-weight: 640;
    color: var(--ink);
  }

  .pref-row-desc {
    margin: 0;
    font-size: 12.5px;
    line-height: 1.45;
    color: var(--muted);
  }

  .pref-badge {
    font-size: 11px;
    font-weight: 600;
    color: var(--ink-soft);
    background: var(--input);
    border: 1px solid var(--line);
    border-radius: 999px;
    padding: 3px 9px;
    text-transform: capitalize;
    white-space: nowrap;
  }

  .pref-stats {
    font-size: 12px;
    color: var(--muted);
    font-variant-numeric: tabular-nums;
  }

  /* Flatten embedded section cards to avoid card-inside-card clutter */
  .embedded-section {
    padding: 14px 16px;
  }

  .embedded-section :global(> section) {
    border: none;
    border-radius: 0;
    background: transparent;
    padding: 0;
    box-shadow: none;
  }

  /* Segmented Controls */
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
    padding: 9px 11px;
    border-radius: 9px;
    border: 1px solid var(--line);
    background: var(--input);
    color: var(--ink);
    text-align: left;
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

  .seg-btn-preview {
    gap: 5px;
    padding: 10px 11px;
  }

  .seg-label-row {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }

  .seg-default-tag {
    font-size: 10px;
    font-weight: 620;
    line-height: 1.2;
    padding: 1.5px 6px;
    border-radius: 999px;
    color: var(--muted);
    background: var(--card);
    border: 1px solid var(--line);
  }

  .overdue-preview {
    --overdue-amber: #c27803;
    --overdue-amber-muted: #9a5b13;
    --overdue-amber-soft: rgba(194, 120, 3, 0.1);
    display: block;
    width: 100%;
    margin-top: auto;
    padding: 8px 10px;
    border-radius: 7px;
    border: 1px solid var(--line);
    background: var(--card);
  }

  :global([data-theme='graphite']) .overdue-preview {
    --overdue-amber: #f59e0b;
    --overdue-amber-muted: #fbbf24;
    --overdue-amber-soft: rgba(245, 158, 11, 0.14);
  }

  .seg-btn.active .overdue-preview {
    border-color: var(--select-border);
  }

  .overdue-preview-row {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 22px;
  }

  .overdue-preview-row.is-subline {
    align-items: flex-start;
  }

  .overdue-preview-check {
    width: 13px;
    height: 13px;
    flex: none;
    border-radius: 3.5px;
    border: 1.5px solid var(--check);
    background: transparent;
  }

  .overdue-preview-row.is-subline .overdue-preview-check {
    margin-top: 1px;
  }

  .overdue-preview-check.is-amber {
    border-color: var(--overdue-amber);
    background: var(--overdue-amber-soft);
  }

  .overdue-preview-bar {
    display: block;
    height: 6px;
    flex: 1;
    max-width: 68%;
    border-radius: 999px;
    background: var(--ink-soft);
    opacity: 0.24;
  }

  .overdue-preview-age {
    margin-left: auto;
    font-size: 10.5px;
    font-weight: 620;
    line-height: 1;
    font-variant-numeric: tabular-nums;
    color: var(--overdue-amber-muted);
  }

  .overdue-preview-body {
    display: flex;
    flex-direction: column;
    gap: 5px;
    flex: 1;
    min-width: 0;
    padding-top: 3px;
  }

  .overdue-preview-body .overdue-preview-bar {
    flex: none;
    width: 72%;
    max-width: none;
  }

  .overdue-preview-sub {
    display: inline-flex;
    align-items: center;
    gap: 5px;
  }

  .overdue-preview-dot {
    width: 5px;
    height: 5px;
    border-radius: 999px;
    background: var(--overdue-amber);
    flex: none;
  }

  .overdue-preview-sub-age {
    font-size: 10px;
    font-weight: 580;
    line-height: 1;
    font-variant-numeric: tabular-nums;
    color: var(--overdue-amber-muted);
  }

  .overdue-preview-section {
    display: flex;
    flex-direction: column;
    gap: 5px;
  }

  .overdue-preview-sec-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    padding-bottom: 4px;
    border-bottom: 1px solid var(--line);
  }

  .overdue-preview-sec-title {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    font-size: 9.5px;
    font-weight: 620;
    line-height: 1;
    color: var(--ink-soft);
    white-space: nowrap;
  }

  .overdue-preview-chevron {
    flex: none;
    color: var(--muted);
  }

  .overdue-preview-sec-action {
    font-size: 9px;
    font-weight: 560;
    line-height: 1;
    color: var(--muted);
    white-space: nowrap;
  }

  .overdue-preview-row.is-section {
    min-height: 16px;
    gap: 6px;
  }

  .overdue-preview-date {
    margin-left: auto;
    font-size: 9.5px;
    font-weight: 540;
    line-height: 1;
    font-variant-numeric: tabular-nums;
    color: var(--muted);
    white-space: nowrap;
  }

  /* Data Actions & Import States */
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
    color: var(--accent-ink);
    font-size: 13px;
    font-weight: 620;
  }

  .pref-primary-btn:hover:not(:disabled) {
    filter: brightness(0.95);
    background: var(--accent);
  }

  .prefs-shell :global(
      :is(
          .acct-primary-btn,
          .pat-primary-btn,
          .push-primary-btn,
          .cal-primary-btn,
          .email-primary-btn,
          .wh-primary-btn,
          .mcp-primary-btn,
          .wizard-primary-btn,
          .pref-primary-btn
        ):hover:not(:disabled)
    ) {
    background: var(--accent);
    filter: brightness(0.95);
  }

  .prefs-shell :global(
      :is(
        .acct-primary-btn,
        .pat-primary-btn,
        .push-primary-btn,
        .cal-primary-btn,
        .email-primary-btn,
        .wh-primary-btn,
        .mcp-primary-btn,
        .wizard-primary-btn
      )
    ) {
    color: var(--accent-ink);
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
    padding-top: 10px;
    border-top: 1px solid var(--line);
    font-size: 13px;
    color: var(--ink);
  }

  /* Cross-Category Search Results */
  .search-results-stack {
    display: flex;
    flex-direction: column;
    gap: 18px;
  }

  .search-category-block {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .search-category-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 0 2px;
  }

  .search-category-label {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 11.5px;
    font-weight: 680;
    letter-spacing: 0.04em;
    text-transform: uppercase;
    color: var(--muted);
  }

  .search-jump-btn {
    font-size: 12px;
    font-weight: 560;
    color: var(--accent);
    padding: 2px 6px;
    border-radius: 6px;
  }

  .search-jump-btn:hover {
    background: var(--accent-soft);
  }

  .search-empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    text-align: center;
    gap: 8px;
    padding: 40px 20px;
    border: 1px dashed var(--line);
    border-radius: 12px;
    color: var(--muted);
  }

  .search-empty-ico {
    width: 40px;
    height: 40px;
    border-radius: 999px;
    background: var(--input);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    color: var(--muted);
  }

  .search-empty-title {
    margin: 0;
    font-size: 14px;
    font-weight: 620;
    color: var(--ink);
  }

  .search-empty-hint {
    margin: 0;
    max-width: 340px;
    font-size: 12.5px;
    line-height: 1.45;
    color: var(--muted);
  }

  /* Responsive Full-Screen Sheet (<= 780px per ADR 0002) */
  @media (max-width: 780px) {
    .prefs-backdrop {
      padding: 0;
      align-items: stretch;
      justify-content: stretch;
    }

    .prefs-shell {
      flex-direction: column;
    }

    .prefs-modal {
      width: 100vw;
      height: 100dvh;
      max-width: none;
      max-height: none;
      border-radius: 0;
      border: none;
    }

    .prefs-inline {
      min-height: 0;
      border-radius: 12px;
    }

    .prefs-sidebar {
      width: 100%;
      flex: none;
      border-right: none;
      border-bottom: 1px solid var(--line);
      padding: 12px 12px 10px;
      gap: 10px;
    }

    .sidebar-brand {
      flex-direction: row;
      align-items: center;
      gap: 10px;
    }

    .category-nav {
      flex-direction: row;
      flex-wrap: nowrap;
      overflow-x: auto;
      -webkit-overflow-scrolling: touch;
      gap: 6px;
      padding-bottom: 2px;
    }

    .category-btn {
      width: auto;
      flex: none;
      padding: 7px 11px;
      border-radius: 999px;
      border: 1px solid var(--line);
      background: var(--card);
    }

    .category-btn.active {
      background: var(--select);
      border-color: var(--select-border);
      color: var(--ink);
    }

    .pane-header {
      padding: 12px 14px 10px;
    }

    .pane-body {
      padding: 14px;
    }

    .segmented {
      grid-template-columns: 1fr;
    }
  }
</style>
