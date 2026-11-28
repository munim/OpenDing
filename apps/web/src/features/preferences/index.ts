export {
  validateBackupJson,
  type BackupPreviewCounts,
  type BackupValidationResult,
} from './backupValidation';
export {
  exportSnapshotToMarkdown,
  type MarkdownExportOptions,
} from './markdownExport';
export {
  formatBackupFilename,
  formatMarkdownFilename,
  triggerFileDownload,
} from './download';
export {
  default as DesktopHotkeySettings,
  keyboardEventToShortcut,
  type CompositorSnippet,
  type HotkeyBackendKind,
  type HotkeyBindings,
  type HotkeySlot,
  type HotkeyStatus,
  type HotkeyStatusSnapshot,
} from './DesktopHotkeySettings.svelte';
export {
  default as DesktopUpdaterSettings,
  type CliInstallResult,
  type InstallUpdateResult,
  type UpdateChannel,
  type UpdateCheckOutcome,
  type UpdateInfo,
  type UpdaterPreferences,
} from './DesktopUpdaterSettings.svelte';
export { default as PreferencesView } from './PreferencesView.svelte';
