export function formatBackupFilename(dateIso: string): string {
  return `opending-backup-${dateIso}.json`;
}

export function formatMarkdownFilename(dateIso: string): string {
  return `opending-export-${dateIso}.md`;
}

export function triggerFileDownload(filename: string, content: string, mimeType: string): void {
  if (typeof document === 'undefined' || typeof URL === 'undefined') return;
  const blob = new Blob([content], { type: mimeType });
  const url = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = url;
  link.download = filename;
  link.style.display = 'none';
  document.body.appendChild(link);
  link.click();
  link.remove();
  setTimeout(() => {
    URL.revokeObjectURL(url);
  }, 1000);
}
