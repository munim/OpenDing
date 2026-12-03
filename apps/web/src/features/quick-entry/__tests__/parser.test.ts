import { describe, expect, it } from 'vitest';
import {
  formatEffortMinutes,
  formatHumanDate,
  sanitizeSourceUrl,
} from '../dateUtils';
import {
  absorbCaptureTokens,
  finalizeCaptureTokens,
  parseNaturalDate,
  splitPasteLines,
} from '../parser';

const TODAY = '2026-11-27'; // Friday
const PROJECTS = [
  { id: 'proj-core', title: 'OpenDing Core' },
  { id: 'proj-backend', title: 'Backend' },
];
const AREAS = [{ id: 'area-work', name: 'Work' }];

describe('Quick Entry token parser & paste splitter', () => {
  it('absorbs all whitespace-terminated token kinds cleanly', () => {
    const res = absorbCaptureTokens(
      'Ship parser #core #deep-work ~1h30m @backend !dec 2 next fri ',
      TODAY,
      PROJECTS,
      AREAS,
    );

    expect(res.cleanTitle).toBe('Ship parser');
    expect(res.tags).toEqual(['core', 'deep-work']);
    expect(res.effortMinutes).toBe(90);
    expect(res.dest).toEqual({ projectId: 'proj-backend' });
    expect(res.deadline).toBe('2026-12-02');
    expect(res.when).toEqual({
      planning: { scheduled: '2026-12-04' },
      evening_intent: false,
    });
  });

  it('supports tonight, tomorrow, +3d, !fri, !YYYY-MM-DD, ~20m, ~1h, and multi-word @project', () => {
    const a = absorbCaptureTokens('Review spec tonight !fri ~20m @OpenDing Core ', TODAY, PROJECTS);
    expect(a.cleanTitle).toBe('Review spec');
    expect(a.when).toEqual({ planning: { scheduled: TODAY }, evening_intent: true });
    expect(a.deadline).toBe('2026-12-04');
    expect(a.effortMinutes).toBe(20);
    expect(a.dest).toEqual({ projectId: 'proj-core' });

    const b = absorbCaptureTokens('Deploy +3d !2026-12-15 ~1h ', TODAY, PROJECTS);
    expect(b.cleanTitle).toBe('Deploy');
    expect(b.when).toEqual({ planning: { scheduled: '2026-11-30' }, evening_intent: false });
    expect(b.deadline).toBe('2026-12-15');
    expect(b.effortMinutes).toBe(60);

    const c = absorbCaptureTokens('Follow up tomorrow @opending-core ', TODAY, PROJECTS);
    expect(c.cleanTitle).toBe('Follow up');
    expect(c.when).toEqual({ planning: { scheduled: '2026-11-28' }, evening_intent: false });
    expect(c.dest).toEqual({ projectId: 'proj-core' });
  });

  it('never prematurely eats half-typed trailing tokens in live mode', () => {
    const cases = [
      'Buy milk #gro',
      'Write tests ~20m',
      'Write tests ~1h',
      'Fix bug @backend',
      'Fix bug @OpenDing Core',
      'Ship !fri',
      'Ship !dec 2',
      'Ship !2026-12-02',
      'Ship tonight',
      'Ship tomorrow',
      'Ship next fri',
      'Ship +3d',
    ];

    for (const input of cases) {
      const res = absorbCaptureTokens(input, TODAY, PROJECTS, AREAS);
      expect(res.extractedTokens).toEqual([]);
      expect(res.cleanTitle).toBe(input);
    }

    // Finalize mode absorbs end-of-input tokens on submit
    const fin = finalizeCaptureTokens('Ship !dec 2 #core ~15m +3d', TODAY, PROJECTS, AREAS);
    expect(fin.cleanTitle).toBe('Ship');
    expect(fin.deadline).toBe('2026-12-02');
    expect(fin.tags).toEqual(['core']);
    expect(fin.effortMinutes).toBe(15);
    expect(fin.when).toEqual({ planning: { scheduled: '2026-11-30' }, evening_intent: false });
  });

  it('uses the longest completed live phrase, reserving @ for destinations', () => {
    const projects = [...PROJECTS, { id: 'proj-short', title: 'OpenDing' }];
    const live = absorbCaptureTokens('Ship @tomorrow ~1hrs20mins ~1.5h @OpenDing Core', TODAY, projects);
    expect(live.cleanTitle).toBe('Ship @tomorrow ~1.5h Core');
    expect(live.when).toBeNull();
    expect(live.effortMinutes).toBe(80);
    expect(live.dest).toEqual({ projectId: 'proj-short' });
    expect(live.extractedTokens.map((token) => token.raw)).toEqual(['~1hrs20mins', '@OpenDing']);
    expect(absorbCaptureTokens('Ship !dec 2 2027', TODAY)).toMatchObject({
      cleanTitle: 'Ship 2027', deadline: '2026-12-02',
    });

    const finalized = finalizeCaptureTokens('Ship @"OpenDing Core" !dec 2 2027', TODAY, projects);
    expect(finalized.cleanTitle).toBe('Ship');
    expect(finalized.dest).toEqual({ projectId: 'proj-core' });
    expect(finalized.deadline).toBe('2027-12-02');
  });

  it('unescapes quoted destinations without changing quoted literals', () => {
    const project = { id: 'proj-escaped', title: 'Client "North"\\Ops' };
    const destination = String.raw`@"Client \"North\"\\Ops"`;
    const literal = String.raw`"keep \"quoted\" and \\slashes"`;
    const title = `Ship ${literal} ${destination}`;

    expect(absorbCaptureTokens(title, TODAY, [project])).toMatchObject({
      cleanTitle: title,
      extractedTokens: [],
    });
    const live = absorbCaptureTokens(`${title} `, TODAY, [project]);
    expect(live).toMatchObject({
      cleanTitle: `Ship ${literal}`,
      dest: { projectId: project.id },
      extractedTokens: [{ raw: destination }],
    });
    expect(finalizeCaptureTokens(title, TODAY, [project])).toEqual(live);
  });

  it('preserves URLs with #anchors and quoted literals verbatim', () => {
    const urlInput =
      'Check https://example.com/docs#anchor and http://docs.rs/foo?x=1#section #docs ';
    const resUrl = absorbCaptureTokens(urlInput, TODAY, PROJECTS, AREAS);
    expect(resUrl.cleanTitle).toBe(
      'Check https://example.com/docs#anchor and http://docs.rs/foo?x=1#section',
    );
    expect(resUrl.tags).toEqual(['docs']);

    const quotedInput = 'Review "tomorrow #fake @backend !fri ~15m" notes #real ';
    const resQuoted = absorbCaptureTokens(quotedInput, TODAY, PROJECTS, AREAS);
    expect(resQuoted.cleanTitle).toBe('Review "tomorrow #fake @backend !fri ~15m" notes');
    expect(resQuoted.tags).toEqual(['real']);
    expect(resQuoted.dest).toBeNull();
    expect(resQuoted.deadline).toBeNull();
    expect(resQuoted.effortMinutes).toBeNull();
    expect(resQuoted.when).toBeNull();
  });

  it('splits pasted multi-line lists and strips bullet, checkbox, and numbered markers', () => {
    const pasted = [
      '',
      '  - Buy milk',
      '* Walk the dog',
      '• Call mom',
      '[ ] Write parser tests',
      '- [ ] Ship M1-8',
      '1. First step',
      '2) Second step',
      '   -   ',
      '-10 degrees outside',
      '1.5 hours deep work',
    ].join('\n');

    expect(splitPasteLines(pasted)).toEqual([
      'Buy milk',
      'Walk the dog',
      'Call mom',
      'Write parser tests',
      'Ship M1-8',
      'First step',
      'Second step',
      '-10 degrees outside',
      '1.5 hours deep work',
    ]);
  });

  it('parses natural dates and formats effort/human dates deterministically', () => {
    expect(parseNaturalDate('tonight', TODAY)).toEqual({
      planning: { scheduled: TODAY },
      evening_intent: true,
    });
    expect(parseNaturalDate('next fri', TODAY)).toEqual({
      planning: { scheduled: '2026-12-04' },
      evening_intent: false,
    });
    expect(parseNaturalDate('someday', TODAY)).toEqual({
      planning: 'someday',
      evening_intent: false,
    });
    expect(formatHumanDate(TODAY, TODAY)).toBe('Today');
    expect(formatHumanDate('2026-11-28', TODAY)).toBe('Tomorrow');
    expect(formatHumanDate('2026-12-02', TODAY)).toBe('Dec 2');
    expect(formatEffortMinutes(90)).toBe('1h 30m');
    expect(formatEffortMinutes(20)).toBe('20m');
  });

  it('rejects dangerous URL schemes and accepts safe URLs', () => {
    expect(sanitizeSourceUrl('javascript:alert(1)').ok).toBe(false);
    expect(sanitizeSourceUrl('  JaVaScRiPt:alert(1)').ok).toBe(false);
    expect(sanitizeSourceUrl('data:text/html,<script>alert(1)</script>').ok).toBe(false);
    expect(sanitizeSourceUrl('vbscript:msgbox(1)').ok).toBe(false);

    expect(sanitizeSourceUrl('https://example.com/spec#v58')).toEqual({
      ok: true,
      url: 'https://example.com/spec#v58',
      error: null,
    });
    expect(sanitizeSourceUrl('example.com/docs')).toEqual({
      ok: true,
      url: 'https://example.com/docs',
      error: null,
    });
  });
});
