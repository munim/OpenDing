import { describe, expect, it } from 'vitest';
import { DEFAULT_MAX_SELECTION_LENGTH, normalizeSelectionText } from '../lib/selection';

describe('Selection text normalization & clamping', () => {
  it('normalizes CRLF/CR newlines, strips zero-width chars, trims trailing line spaces, and collapses excess blank lines', () => {
    const raw = '  \uFEFFFirst line   \r\n\r\n\r\n\r\nSecond\u200B line\t\rThird line  ';
    expect(normalizeSelectionText(raw)).toBe('First line\n\nSecond line\nThird line');
  });

  it('returns empty string for null, undefined, or whitespace-only input', () => {
    expect(normalizeSelectionText(null)).toBe('');
    expect(normalizeSelectionText(undefined)).toBe('');
    expect(normalizeSelectionText('   \n\t\u200B  ')).toBe('');
  });

  it('clamps overly long selections to maxLength at word boundary with ellipsis', () => {
    const input = 'OpenDing makes task capture calm and fast across every browser you use.';
    const clamped = normalizeSelectionText(input, 35);

    expect(clamped.length).toBeLessThanOrEqual(35);
    expect(clamped.endsWith('…')).toBe(true);
    expect(clamped).toBe('OpenDing makes task capture calm…');
  });

  it('clamps massive highlights to DEFAULT_MAX_SELECTION_LENGTH', () => {
    const huge = 'word '.repeat(2000);
    const clamped = normalizeSelectionText(huge);
    expect(clamped.length).toBeLessThanOrEqual(DEFAULT_MAX_SELECTION_LENGTH);
    expect(clamped.endsWith('…')).toBe(true);
  });
});
