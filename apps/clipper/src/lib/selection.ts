export const DEFAULT_MAX_SELECTION_LENGTH = 4000;

/**
 * Normalizes highlighted text extracted from an active page:
 * - strips zero-width / BOM invisible characters
 * - normalizes CRLF/CR to LF
 * - trims trailing horizontal spaces per line
 * - collapses 3+ consecutive newlines to a single blank line
 * - clamps to maxLength cleanly with a trailing ellipsis
 */
export function normalizeSelectionText(
  raw: string | null | undefined,
  maxLength = DEFAULT_MAX_SELECTION_LENGTH,
): string {
  if (!raw || maxLength <= 0) {
    return '';
  }

  const cleaned = raw
    .replace(/[\u200B-\u200D\uFEFF]/g, '')
    .replace(/\r\n?/g, '\n')
    .split('\n')
    .map((line) => line.replace(/[ \t]+$/g, ''))
    .join('\n')
    .replace(/\n{3,}/g, '\n\n')
    .trim();

  if (!cleaned) {
    return '';
  }

  if (cleaned.length <= maxLength) {
    return cleaned;
  }

  if (maxLength === 1) {
    return '…';
  }

  const budget = maxLength - 1;
  const slice = cleaned.slice(0, budget);
  const lastBreak = Math.max(slice.lastIndexOf(' '), slice.lastIndexOf('\n'));
  const cut = lastBreak >= Math.floor(budget * 0.7) ? slice.slice(0, lastBreak) : slice;
  return `${cut.trimEnd()}…`;
}
