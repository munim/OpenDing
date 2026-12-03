import { describe, expect, it } from 'vitest';
import {
  absorbCaptureTokens,
  finalizeCaptureTokens,
  formatEffortMinutes,
  parseDurationToken,
  parseEffortToken,
  scanShorthandSegments,
  splitPasteLines,
} from '@opending/date-shorthand';

const today = '2026-11-25';
const projects = [
  { id: 'release', title: 'Release' },
  { id: 'launch', title: 'Release Today Launch' },
  { id: 'tonight-project', title: 'Tonight' },
  { id: 'ux', title: 'Web Platform' },
];
const areas = [{ id: 'home', name: 'Home Ops' }, { id: 'ux-area', name: 'Web Platform' }];

describe('shorthand absorption', () => {
  it('keeps exact UTF-16 spans, first-seen tags and last-seen scalar values', () => {
    const title = 'Plan 🚀 #Équipe @Web_Platform ~15m #équipe !fri @next fri  ~1h30m @Home\tOps ';
    const result = absorbCaptureTokens(title, today, projects, areas);
    expect(result).toMatchObject({
      cleanTitle: 'Plan 🚀',
      tags: ['Équipe'],
      effortMinutes: 90,
      dest: { areaId: 'home' },
      deadline: '2026-11-27',
      when: { planning: { scheduled: '2026-12-04' }, evening_intent: false },
    });
    expect(result.extractedTokens.map((token) => token.raw)).toEqual([
      '#Équipe', '@Web_Platform', '~15m', '#équipe', '!fri', '@next fri', '~1h30m', '@Home\tOps',
    ]);
    expect(result.extractedTokens[0].start).toBe('Plan 🚀 '.length);
    for (const { start, end, raw } of result.extractedTokens) {
      expect(title.slice(start, end)).toBe(raw);
    }
  });

  it.each([
    '#tag', '~15m', '@Web_Platform', '@today', 'tomorrow', '!Dec 2, 2027', '@Release Today Launch', 'Dec 2 2027',
  ])(
    'leaves a non-terminated %s in live text', (token) => {
      const result = absorbCaptureTokens(`Plan ${token}`, today, projects, areas);
      expect(result.cleanTitle).toBe(`Plan ${token}`);
      expect(result.extractedTokens).toEqual([]);
    },
  );

  it('finalizes the last token, with a matching destination taking precedence over @when', () => {
    const result = finalizeCaptureTokens('Plan @next week !Dec 2, 2027 @Tonight #tag', today, projects);
    expect(result).toMatchObject({
      cleanTitle: 'Plan',
      dest: { projectId: 'tonight-project' },
      deadline: '2027-12-02',
      tags: ['tag'],
      when: { planning: { scheduled: '2026-11-30' }, evening_intent: false },
    });
    expect(finalizeCaptureTokens('Plan @tonight', today).when?.evening_intent).toBe(true);
    expect(finalizeCaptureTokens('Plan !tonight !someday !2026-02-30', today).extractedTokens).toEqual([]);
  });

  it('prefers a project on a name tie and handles quoted areas', () => {
    expect(finalizeCaptureTokens('Plan @"Web Platform"', today, projects, areas).dest).toEqual({ projectId: 'ux' });
    expect(finalizeCaptureTokens('Plan @"Home Ops"', today, projects, areas).dest).toEqual({ areaId: 'home' });
  });

  it('preserves quotes, URL fragments, emails and embedded marker text verbatim', () => {
    const keep = String.raw`Read "#keep  \"quoted\" tomorrow" https://x.test/#anchor mailto:name@x.test www.x.test/~15m a@b.test foo#bar #tag,`;
    const result = finalizeCaptureTokens(`${keep} #actual`, today);
    expect(result.cleanTitle).toBe(keep);
    expect(result.tags).toEqual(['actual']);
    expect(result.when).toBeNull();
    expect(finalizeCaptureTokens('Keep @"unknown #tag today', today).cleanTitle).toBe('Keep @"unknown #tag today');
    expect(finalizeCaptureTokens('Keep @"Web Platform", #tag', today, projects).cleanTitle).toBe('Keep @"Web Platform",');
  });

  it('does not absorb a URL as a word of an unquoted destination', () => {
    const title = 'Check @Docs https://x.test/#section';
    const dest = [{ id: 'docs', title: 'Docs https://x.test/#section' }];
    expect(finalizeCaptureTokens(title, today, dest).cleanTitle).toBe(title);
    expect(scanShorthandSegments(title).map((token) => token.kind)).toEqual(['word', 'word', 'url']);
  });
});

describe('duration and paste helpers', () => {
  it('supports integer capture duration and clipper decimal estimates without conflating them', () => {
    expect(parseEffortToken('~1hrs30mins')).toBe(90);
    expect(parseEffortToken('~1.5h')).toBeNull();
    expect(parseEffortToken('~65535m')).toBe(65_535);
    expect(parseEffortToken('~65536m')).toBeNull();
    expect(parseEffortToken('~0m')).toBeNull();
    expect(parseEffortToken('~1m30m')).toBeNull();
    expect(parseDurationToken('~1.5h', 'clipper')).toBe(90);
    expect(parseDurationToken('~2H30M', 'clipper')).toBe(150);
    expect(parseDurationToken('~24.01h', 'clipper')).toBeNull();
    expect(parseDurationToken('~2hrs30mins', 'clipper')).toBeNull();
    expect(formatEffortMinutes(90)).toBe('1h 30m');
  });

  it('splits pasted lines and strips only list markers at boundaries', () => {
    expect(splitPasteLines('  - [x] ship\r\n1) ☐ verify\r• send\n\n✓ done\n-15m\n3.14 pie\n*bold*\n[]bare'))
      .toEqual(['ship', 'verify', 'send', 'done', '-15m', '3.14 pie', '*bold*', '[]bare']);
  });
});
