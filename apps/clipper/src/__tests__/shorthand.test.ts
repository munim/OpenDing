import { describe, expect, it } from 'vitest';
import { addDaysToLocalDate, formatDuration, formatLocalIsoDate, parseInlineShorthand } from '../lib/shorthand';

describe('Inline shorthand token parser', () => {
  const refDate = new Date(2026, 10, 28, 10, 30, 0); // 2026-11-28 local

  it('parses tomorrow, #tags, ~duration, @project, and !YYYY-MM-DD deadline', () => {
    const parsed = parseInlineShorthand(
      'Read distributed systems paper tomorrow #reading #systems ~45m @research !2026-12-01',
      refDate,
    );

    expect(parsed.title).toBe('Read distributed systems paper');
    expect(parsed.when).toEqual({
      kind: 'tomorrow',
      date: '2026-11-29',
      evening: false,
      token: 'tomorrow',
    });
    expect(parsed.deadline).toBe('2026-12-01');
    expect(parsed.tags).toEqual(['reading', 'systems']);
    expect(parsed.project).toBe('research');
    expect(parsed.estimateMinutes).toBe(45);
  });

  it('parses tonight with evening flag and hour/compound duration formats', () => {
    const p1 = parseInlineShorthand('Review PR #code tonight ~1h', refDate);
    expect(p1.title).toBe('Review PR');
    expect(p1.when).toEqual({
      kind: 'tonight',
      date: '2026-11-28',
      evening: true,
      token: 'tonight',
    });
    expect(p1.estimateMinutes).toBe(60);

    const p2 = parseInlineShorthand('Deep dive ~1.5h', refDate);
    expect(p2.estimateMinutes).toBe(90);

    const p3 = parseInlineShorthand('Workshop prep ~2h30m', refDate);
    expect(p3.estimateMinutes).toBe(150);
    expect(formatDuration(150)).toBe('2h 30m');
    expect(formatDuration(15)).toBe('15m');
    expect(formatDuration(60)).toBe('1h');
  });

  it('supports quoted multi-word @project names and deduplicates #tags case-insensitively', () => {
    const parsed = parseInlineShorthand(
      'Ship clipper @"Web Platform" #clipper #Clipper #web',
      refDate,
    );

    expect(parsed.title).toBe('Ship clipper');
    expect(parsed.project).toBe('Web Platform');
    expect(parsed.tags).toEqual(['clipper', 'web']);
  });

  it('does not corrupt email addresses, URLs, or invalid calendar deadlines', () => {
    const parsed = parseInlineShorthand(
      'Reply to alice@example.com about https://example.com#section !2026-02-30',
      refDate,
    );

    expect(parsed.project).toBeNull();
    expect(parsed.tags).toEqual([]);
    expect(parsed.deadline).toBeNull();
    expect(parsed.title).toBe(
      'Reply to alice@example.com about https://example.com#section !2026-02-30',
    );
  });

  it('preserves quoted literals and keeps bare project precedence', () => {
    const parsed = parseInlineShorthand(
      'Find "tomorrow  #hidden !2028-02-29 ~2h @hidden" @inbox @"Work Projects" #visible',
      refDate,
    );

    expect(parsed).toEqual({
      title: 'Find "tomorrow  #hidden !2028-02-29 ~2h @hidden"',
      when: null,
      deadline: null,
      tags: ['visible'],
      project: 'inbox',
      estimateMinutes: null,
    });
  });

  it('keeps Clipper duration rounding, compound syntax, and the 24-hour limit', () => {
    const parsed = parseInlineShorthand('Review ~24h ~24.1h ~0.4m ~1hr30m ~1.5MIN', refDate);
    expect(parsed.estimateMinutes).toBe(2);
    expect(parsed.title).toBe('Review ~24.1h ~0.4m ~1hr30m');
  });

  it('uses the local calendar for TMR and keeps the Clipper date grammar', () => {
    const yearEnd = new Date(2026, 11, 31, 23, 30);
    expect(formatLocalIsoDate(yearEnd)).toBe('2026-12-31');
    expect(addDaysToLocalDate(yearEnd, 1)).toBe('2027-01-01');

    const parsed = parseInlineShorthand(
      'Plan next Friday TMR tmrw !tomorrow !0099-01-01 !2100-02-29 !2000-02-29',
      yearEnd,
    );
    expect(parsed.title).toBe('Plan next Friday tmrw !tomorrow !0099-01-01 !2100-02-29');
    expect(parsed.when).toEqual({ kind: 'tomorrow', date: '2027-01-01', evening: false, token: 'TMR' });
    expect(parsed.deadline).toBe('2000-02-29');
  });

  it('supports today and someday schedule keywords', () => {
    const today = parseInlineShorthand('Pay invoice today', refDate);
    expect(today.when?.kind).toBe('today');
    expect(today.when?.date).toBe('2026-11-28');

    const someday = parseInlineShorthand('Learn Rust macros someday', refDate);
    expect(someday.when?.kind).toBe('someday');
    expect(someday.when?.date).toBeNull();
  });
});
