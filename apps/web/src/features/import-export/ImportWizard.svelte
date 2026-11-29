<script lang="ts">
  import type { EngineClient } from '../../lib/engine/client';
  import { localTodayIso } from '../../lib/engine/client';
  import Icon from '../../lib/icons/Icon.svelte';
  import { toast } from '../../lib/ui/toastStore.svelte';
  import { authStore, type FetchLike } from '../auth';
  import { ImportExportApiClient } from './api';
  import {
    commitImportLocal,
    detectImportFormat,
    previewImportLocal,
  } from './localParser';
  import {
    IMPORT_FORMAT_LABELS,
    type ImportFormat,
    type ImportMode,
    type ImportPreview,
  } from './types';

  interface Props {
    engineClient: EngineClient | null;
    todayIso?: string;
    onImported: () => Promise<void> | void;
    isAuthenticated?: boolean;
    serverUrl?: string;
    fetchImpl?: FetchLike;
  }

  let {
    engineClient,
    todayIso = localTodayIso(),
    onImported,
    isAuthenticated,
    serverUrl,
    fetchImpl,
  }: Props = $props();

  const MAX_IMPORT_FILE_BYTES = 16 * 1024 * 1024;

  const FORMAT_OPTIONS: ReadonlyArray<{ id: ImportFormat; label: string }> = [
    { id: 'opending_json', label: IMPORT_FORMAT_LABELS.opending_json },
    { id: 'things3_json', label: IMPORT_FORMAT_LABELS.things3_json },
    { id: 'todoist_json', label: IMPORT_FORMAT_LABELS.todoist_json },
    { id: 'todoist_csv', label: IMPORT_FORMAT_LABELS.todoist_csv },
    { id: 'markdown', label: IMPORT_FORMAT_LABELS.markdown },
  ];

  let fileInputEl = $state<HTMLInputElement | null>(null);
  let dragActive = $state(false);
  let filename = $state<string | null>(null);
  let rawContent = $state<string | null>(null);
  let format = $state<ImportFormat>('opending_json');
  let mode = $state<ImportMode>('merge');
  let preview = $state<ImportPreview | null>(null);
  let previewLoading = $state(false);
  let commitLoading = $state(false);
  let errorMessage = $state<string | null>(null);
  let lastSuccessMessage = $state<string | null>(null);

  const effectiveAuthenticated = $derived(isAuthenticated ?? authStore.isAuthenticated);
  const effectiveServerUrl = $derived(serverUrl ?? authStore.serverUrl);

  const apiClient = $derived(
    new ImportExportApiClient({
      getBaseUrl: () => effectiveServerUrl,
      fetchImpl,
    }),
  );

  const canCommit = $derived(
    preview !== null &&
      rawContent !== null &&
      !previewLoading &&
      !commitLoading &&
      (effectiveAuthenticated || engineClient !== null),
  );

  async function runPreview(
    targetFormat: ImportFormat,
    targetMode: ImportMode,
    content: string,
  ): Promise<void> {
    previewLoading = true;
    errorMessage = null;
    lastSuccessMessage = null;
    preview = null;

    try {
      if (effectiveAuthenticated) {
        const res = await apiClient.preview({
          format: targetFormat,
          mode: targetMode,
          content,
        });
        preview = {
          areas: res.areas,
          projects: res.projects,
          headings: res.headings,
          tasks: res.tasks,
          checklist_items: res.checklist_items,
          tags: res.tags,
          reminders: res.reminders,
          repeat_templates: res.repeat_templates,
          skipped: res.skipped,
          warnings: res.warnings ?? [],
        };
      } else {
        const parsed = previewImportLocal(targetFormat, content, {
          userId: engineClient?.getUserId(),
          todayIso,
        });
        preview = parsed.preview;
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      errorMessage = `${msg} Existing workspace data was not modified.`;
      preview = null;
    } finally {
      previewLoading = false;
    }
  }

  async function ingestFile(file: File): Promise<void> {
    errorMessage = null;
    lastSuccessMessage = null;
    if (file.size > MAX_IMPORT_FILE_BYTES) {
      errorMessage = `File "${file.name}" exceeds the 16 MiB import size limit. Existing workspace data was not modified.`;
      filename = null;
      rawContent = null;
      preview = null;
      return;
    }
    try {
      const text = await file.text();
      const detected = detectImportFormat(file.name, text);
      filename = file.name;
      rawContent = text;
      format = detected;
      await runPreview(detected, mode, text);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      errorMessage = `Could not read "${file.name}": ${msg}`;
      preview = null;
    }
  }

  function handleFileInputChange(event: Event): void {
    const input = event.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (file) {
      void ingestFile(file);
    }
  }

  function isFileDrag(event: DragEvent): boolean {
    const types = event.dataTransfer?.types;
    if (!types || types.length === 0) return true;
    return Array.from(types).includes('Files');
  }

  function extractDroppedFile(dataTransfer: DataTransfer | null): File | null {
    const direct = dataTransfer?.files?.[0];
    if (direct) return direct;
    const items = dataTransfer?.items;
    if (!items) return null;
    for (const item of Array.from(items)) {
      if (item.kind === 'file') {
        const file = item.getAsFile();
        if (file) return file;
      }
    }
    return null;
  }

  function handleDragOver(event: DragEvent): void {
    if (!isFileDrag(event)) return;
    event.preventDefault();
    if (event.dataTransfer) {
      event.dataTransfer.dropEffect = 'copy';
    }
    dragActive = true;
  }

  function handleDragLeave(event: DragEvent): void {
    const current = event.currentTarget as HTMLElement | null;
    const related = event.relatedTarget as Node | null;
    if (current && related && current.contains(related)) return;
    dragActive = false;
  }

  function handleDrop(event: DragEvent): void {
    if (!isFileDrag(event)) return;
    event.preventDefault();
    dragActive = false;
    const file = extractDroppedFile(event.dataTransfer);
    if (file) {
      void ingestFile(file);
    }
  }

  function handleFormatChange(event: Event): void {
    const select = event.currentTarget as HTMLSelectElement;
    const next = select.value as ImportFormat;
    format = next;
    if (rawContent !== null) {
      void runPreview(next, mode, rawContent);
    }
  }

  function handleModeChange(next: ImportMode): void {
    if (mode === next) return;
    mode = next;
    if (rawContent !== null) {
      void runPreview(format, next, rawContent);
    }
  }

  async function handleCommit(): Promise<void> {
    if (!canCommit || rawContent === null || preview === null) return;
    commitLoading = true;
    errorMessage = null;

    try {
      let summary: ImportPreview;
      if (effectiveAuthenticated) {
        const res = await apiClient.commit({
          format,
          mode,
          content: rawContent,
        });
        summary = res;
      } else {
        if (!engineClient) {
          throw new Error('Local storage engine is not ready.');
        }
        summary = await commitImportLocal(engineClient, format, mode, rawContent, todayIso);
      }

      await onImported();
      const msg = `Imported ${summary.tasks} tasks, ${summary.projects} projects, ${summary.areas} areas, ${summary.tags} tags`;
      lastSuccessMessage = msg;
      toast.show(msg);
      filename = null;
      rawContent = null;
      preview = null;
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      errorMessage = `Import rejected: ${msg}. Existing workspace data was preserved.`;
    } finally {
      commitLoading = false;
    }
  }

  function handleReset(): void {
    filename = null;
    rawContent = null;
    preview = null;
    errorMessage = null;
    lastSuccessMessage = null;
  }
</script>

<svelte:window ondragend={() => (dragActive = false)} />

<section
  class="wizard-card"
  data-testid="import-wizard"
  aria-label="Import from Things 3, Todoist, Markdown, or Backup"
>
  <div class="wizard-head">
    <div class="wizard-title-group">
      <h2 class="wizard-title">Import Wizard</h2>
      <span class="wizard-mode-badge" data-testid="import-wizard-target">
        {effectiveAuthenticated ? 'Cloud Sync' : 'Local Only'}
      </span>
    </div>
    <p class="wizard-desc">
      Drop a Things 3 JSON export, Todoist CSV/JSON, Markdown checklist, or lossless
      <code>opending-backup-v1</code> JSON to inspect a dry-run preview before committing.
    </p>
  </div>

  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div
    class="dropzone"
    class:drag-active={dragActive}
    data-testid="import-dropzone"
    ondragenter={handleDragOver}
    ondragover={handleDragOver}
    ondragleave={handleDragLeave}
    ondrop={handleDrop}
  >
    <div class="dropzone-icon">
      <Icon name="share" size={20} />
    </div>
    <div class="dropzone-copy">
      <strong>
        {#if filename}
          Selected: {filename}
        {:else}
          Drag &amp; drop a file here
        {/if}
      </strong>
      <span>Supports .json (OpenDing, Things 3, Todoist), .csv (Todoist), and .md (Markdown)</span>
    </div>
    <button
      type="button"
      class="wizard-secondary-btn"
      data-testid="import-wizard-browse"
      disabled={previewLoading || commitLoading}
      onclick={() => fileInputEl?.click()}
    >
      Choose File…
    </button>
    <input
      bind:this={fileInputEl}
      type="file"
      accept=".json,.csv,.md,.markdown,.txt,application/json,text/csv,text/markdown"
      class="sr-input"
      data-testid="import-wizard-file-input"
      aria-label="Choose import file"
      onchange={handleFileInputChange}
    />
  </div>

  {#if rawContent !== null}
    <div class="wizard-controls">
      <label class="control-field">
        <span class="control-label">Format</span>
        <select
          class="control-select"
          data-testid="import-wizard-format"
          value={format}
          disabled={previewLoading || commitLoading}
          onchange={handleFormatChange}
        >
          {#each FORMAT_OPTIONS as opt (opt.id)}
            <option value={opt.id}>{opt.label}</option>
          {/each}
        </select>
      </label>

      <div class="control-field">
        <span class="control-label">Conflict Mode</span>
        <div class="mode-toggle" role="radiogroup" aria-label="Import mode">
          <button
            type="button"
            role="radio"
            aria-checked={mode === 'merge'}
            class="mode-btn"
            class:active={mode === 'merge'}
            data-testid="import-mode-merge"
            disabled={previewLoading || commitLoading}
            onclick={() => handleModeChange('merge')}
          >
            Merge (Safe IDs)
          </button>
          <button
            type="button"
            role="radio"
            aria-checked={mode === 'replace'}
            class="mode-btn"
            class:active={mode === 'replace'}
            data-testid="import-mode-replace"
            disabled={previewLoading || commitLoading}
            onclick={() => handleModeChange('replace')}
          >
            Replace
          </button>
        </div>
      </div>
    </div>
  {/if}

  {#if previewLoading}
    <div class="wizard-status" data-testid="import-wizard-loading">
      Validating file and building dry-run preview…
    </div>
  {/if}

  {#if errorMessage}
    <div class="wizard-error" role="alert" data-testid="import-wizard-error">
      <strong>Import validation failed:</strong>
      <span>{errorMessage}</span>
    </div>
  {/if}

  {#if lastSuccessMessage && !preview}
    <div class="wizard-success" role="status" data-testid="import-wizard-success">
      {lastSuccessMessage}
    </div>
  {/if}

  {#if preview}
    <div class="wizard-preview" data-testid="import-wizard-preview">
      <div class="preview-header">
        <strong>Dry-run preview</strong>
        <span class="preview-format-pill">{IMPORT_FORMAT_LABELS[format]}</span>
      </div>

      <dl class="counts-grid" data-testid="import-wizard-counts">
        <div class="count-cell">
          <dt>Areas</dt>
          <dd data-testid="import-count-areas">{preview.areas}</dd>
        </div>
        <div class="count-cell">
          <dt>Projects</dt>
          <dd data-testid="import-count-projects">{preview.projects}</dd>
        </div>
        <div class="count-cell">
          <dt>Headings</dt>
          <dd data-testid="import-count-headings">{preview.headings}</dd>
        </div>
        <div class="count-cell">
          <dt>Tasks</dt>
          <dd data-testid="import-count-tasks">{preview.tasks}</dd>
        </div>
        <div class="count-cell">
          <dt>Checklists</dt>
          <dd data-testid="import-count-checklists">{preview.checklist_items}</dd>
        </div>
        <div class="count-cell">
          <dt>Tags</dt>
          <dd data-testid="import-count-tags">{preview.tags}</dd>
        </div>
        {#if preview.skipped > 0}
          <div class="count-cell">
            <dt>Skipped</dt>
            <dd data-testid="import-count-skipped">{preview.skipped}</dd>
          </div>
        {/if}
      </dl>

      {#if preview.warnings.length > 0}
        <div class="warnings-box" data-testid="import-wizard-warnings">
          <strong>Warnings ({preview.warnings.length})</strong>
          <ul>
            {#each preview.warnings as warning, idx (idx)}
              <li>{warning}</li>
            {/each}
          </ul>
        </div>
      {/if}

      <div class="preview-actions">
        <button
          type="button"
          class="wizard-primary-btn"
          data-testid="import-wizard-commit"
          disabled={!canCommit}
          onclick={() => void handleCommit()}
        >
          {commitLoading ? 'Importing…' : 'Confirm Import'}
        </button>
        <button
          type="button"
          class="wizard-secondary-btn"
          data-testid="import-wizard-cancel"
          disabled={commitLoading}
          onclick={handleReset}
        >
          Cancel
        </button>
      </div>
    </div>
  {/if}
</section>

<style>
  .wizard-card {
    grid-column: 1 / -1;
    background: var(--card);
    border: 1px solid var(--card-border);
    border-radius: 12px;
    padding: 15px 16px;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .wizard-head {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .wizard-title-group {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .wizard-title {
    margin: 0;
    font-size: 12px;
    font-weight: 680;
    letter-spacing: 0.04em;
    text-transform: uppercase;
    color: var(--muted);
  }

  .wizard-mode-badge {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--ink-soft);
    background: var(--input);
    border: 1px solid var(--line);
    border-radius: 999px;
    padding: 2px 9px;
  }

  .wizard-desc {
    margin: 0;
    font-size: 13px;
    line-height: 1.45;
    color: var(--ink-soft);
  }

  .dropzone {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
    padding: 14px 16px;
    border-radius: 10px;
    border: 1.5px dashed var(--card-border);
    background: var(--input);
    transition:
      border-color 120ms ease,
      background-color 120ms ease;
  }

  .dropzone.drag-active {
    border-color: var(--accent);
    background: var(--select);
  }

  .dropzone-icon {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    color: var(--accent);
  }

  .dropzone-copy {
    flex: 1 1 200px;
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-size: 13px;
    color: var(--ink);
  }

  .dropzone-copy span {
    font-size: 12px;
    color: var(--muted);
  }

  .sr-input {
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

  .wizard-controls {
    display: flex;
    flex-wrap: wrap;
    gap: 12px;
    align-items: flex-end;
  }

  .control-field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .control-label {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--muted);
  }

  .control-select {
    height: 36px;
    padding: 0 30px 0 10px;
    border-radius: 8px;
    border: 1px solid var(--card-border);
    background-color: var(--input);
    color: var(--ink);
    font-size: 13px;
  }

  .mode-toggle {
    display: inline-flex;
    gap: 4px;
    padding: 2px;
    border-radius: 9px;
    border: 1px solid var(--line);
    background: var(--input);
  }

  .mode-btn {
    padding: 5px 10px;
    border-radius: 7px;
    font-size: 12.5px;
    font-weight: 560;
    color: var(--ink-soft);
  }

  .mode-btn.active {
    background: var(--select);
    color: var(--ink);
    border: 1px solid var(--select-border);
  }

  .wizard-status {
    font-size: 13px;
    color: var(--muted);
  }

  .wizard-error {
    display: flex;
    flex-direction: column;
    gap: 3px;
    padding: 10px 12px;
    border-radius: 9px;
    border: 1px solid color-mix(in srgb, var(--danger) 42%, var(--card-border));
    background: var(--danger-soft);
    color: var(--ink);
    font-size: 13px;
  }

  .wizard-success {
    padding: 10px 12px;
    border-radius: 9px;
    border: 1px solid var(--select-border);
    background: var(--select);
    color: var(--ink);
    font-size: 13px;
    font-weight: 560;
  }

  .wizard-preview {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px 14px;
    border-radius: 10px;
    border: 1px solid var(--select-border);
    background: var(--select);
    color: var(--ink);
  }

  .preview-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    font-size: 13.5px;
  }

  .preview-format-pill {
    font-size: 11.5px;
    font-weight: 600;
    color: var(--ink-soft);
    background: var(--card);
    border: 1px solid var(--line);
    border-radius: 999px;
    padding: 2px 9px;
  }

  .counts-grid {
    margin: 0;
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(84px, 1fr));
    gap: 8px;
  }

  .count-cell {
    background: var(--card);
    border: 1px solid var(--line);
    border-radius: 8px;
    padding: 7px 9px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .count-cell dt {
    font-size: 11px;
    color: var(--muted);
  }

  .count-cell dd {
    margin: 0;
    font-size: 16px;
    font-weight: 700;
    font-variant-numeric: tabular-nums;
    color: var(--ink);
  }

  .warnings-box {
    padding: 9px 11px;
    border-radius: 8px;
    border: 1px solid var(--card-border);
    background: var(--card);
    font-size: 12.5px;
    color: var(--ink-soft);
  }

  .warnings-box ul {
    margin: 6px 0 0;
    padding-left: 18px;
  }

  .preview-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  .wizard-primary-btn {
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

  :global([data-theme='graphite']) .wizard-primary-btn {
    color: #0b1220;
  }

  .wizard-secondary-btn {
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

  .wizard-secondary-btn:hover:not(:disabled) {
    background: var(--row-hover);
  }
</style>
