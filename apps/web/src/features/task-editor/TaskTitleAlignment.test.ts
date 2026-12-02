import { describe, expect, it } from 'vitest';
import taskRowWithPeek from '../checklists/TaskRowWithPeek.svelte?raw';
import mobileEditor from '../mobile-interactions/MobileTaskEditor.svelte?raw';
import mobileRow from '../mobile-interactions/MobileTaskRow.svelte?raw';
import viewRow from '../views/TaskRow.svelte?raw';
import desktopEditor from './TaskEditorCard.svelte?raw';
import desktopRow from './TaskRow.svelte?raw';

const nodeProcess = (globalThis as typeof globalThis & {
  process: {
    cwd(): string;
    getBuiltinModule(id: string): { readFileSync(path: string, encoding: string): string };
  };
}).process;
const layout = nodeProcess
  .getBuiltinModule('node:fs')
  .readFileSync(`${nodeProcess.cwd()}/src/styles/layout.css`, 'utf8');

function declarations(source: string, selector: string): string {
  const escapedSelector = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const rule = new RegExp(`^ *${escapedSelector} *\\{([^}]*)\\}`, 'gm');
  return Array.from(source.matchAll(rule), ([, body]) => body).join('\n');
}

describe('first-line checkbox alignment', () => {
  it.each([
    ['desktop row', desktopRow, layout, '.spine-row'],
    ['view row', viewRow, layout, '.spine-row'],
    ['mobile row', mobileRow, mobileRow, '.mob-row-surface'],
    ['desktop editor', desktopEditor, desktopEditor, '.te-card-head'],
    ['mobile editor', mobileEditor, mobileEditor, '.mob-ed-top'],
  ])('puts the %s checkbox in the shared first-line box', (_name, source, styles, selector) => {
    expect(source).toMatch(/class="task-title-check">\s*(?:\{#if selectMode\}\s*)?<button/);
    expect(declarations(styles, selector)).toMatch(/--task-title-line-height: \d+px;/);
    const check = declarations(layout, '.task-title-check');
    expect(check).toContain('align-items: center;');
    expect(check).toContain(
      'block-size: calc(var(--task-title-line-height) + 2 * var(--task-title-padding, 0px));',
    );
  });

  it('keeps collapsed titles at the top even with wrapped text and metadata', () => {
    expect(declarations(layout, '.spine-row')).toContain('align-items: start;');
    const spineTitleLine = declarations(layout, '.spine-title-line');
    expect(spineTitleLine).toContain('display: flex;');
    expect(spineTitleLine).toContain('align-items: flex-start;');
    expect(spineTitleLine).toContain('line-height: var(--task-title-line-height);');
    expect(declarations(mobileRow, '.mob-row-surface')).toContain('align-items: start;');
    const mobTitleLine = declarations(mobileRow, '.mob-title-line');
    expect(mobTitleLine).toContain('display: block;');
    expect(mobTitleLine).toContain('line-height: var(--task-title-line-height);');
    expect(declarations(mobileRow, '.mob-title')).toContain('line-height: var(--task-title-line-height);');
  });

  it('flows notes, checklist badges, and trailing chips inline after wrapped titles on desktop and mobile', () => {
    const spineTitleFlow = declarations(layout, '.spine-title-flow');
    expect(spineTitleFlow).toContain('display: block;');
    expect(spineTitleFlow).not.toContain('display: flex;');

    const teTitleLine = declarations(desktopRow, '.te-title-line');
    expect(teTitleLine).toContain('display: block;');
    expect(teTitleLine).not.toContain('display: flex;');

    const inlineChip = declarations(layout, '.spine-title-flow > .spine-title-chip');
    expect(inlineChip).toContain('margin-block: 0;');
    expect(inlineChip).toContain('vertical-align: middle;');

    expect(desktopRow).toContain('class="spine-title-flow te-title-line"');
    expect(viewRow).toContain('class="spine-title-flow"');
    expect(viewRow).toContain('class="spine-title-chip views-notes-glyph"');
    expect(viewRow).toContain('{@render titleInline(context)}');
    expect(taskRowWithPeek).toContain('{#snippet titleInline(ctx)}');
    expect(taskRowWithPeek).toContain('class="spine-title-chip chk-badge-btn"');

    const mobTitleLine = declarations(mobileRow, '.mob-title-line');
    expect(mobTitleLine).toContain('display: block;');
    expect(mobTitleLine).not.toContain('display: flex;');
    const mobTitleChip = declarations(mobileRow, '.mob-title-chip');
    expect(mobTitleChip).toContain('block-size: 19px;');
    expect(mobTitleChip).toContain('vertical-align: middle;');
    expect(mobileRow).toMatch(
      /class="mob-title-line">[\s\S]*data-testid="mob-notes-glyph"[\s\S]*data-testid="mob-checklist-peek-btn"[\s\S]*<\/div>\s*\{#if hasMetaLine\}/,
    );
  });

  it('keeps title markers and chips within the row title line height', () => {
    expect(desktopRow).toContain('class="spine-title-chip te-chk-badge"');
    expect(viewRow).toContain('class="spine-title-chip start-prefix"');
    const chip = declarations(layout, '.spine-title-chip');
    expect(chip).toContain('block-size: 18px;');
    expect(chip).toContain('line-height: 1;');
    expect(chip).toContain('margin-block-start: calc((var(--task-title-line-height) - 18px) / 2);');
    expect(desktopRow).not.toContain('te-overdue-pill');
    expect(viewRow).not.toContain('views-overdue-pill');
    expect(mobileRow).not.toContain('mob-overdue-pill');
    expect(mobileRow).toContain('class="mob-overdue-age"');
    expect(mobileRow).toContain('class="mob-overdue-subline"');
    expect(mobileRow).not.toMatch(/class="mob-title-line"[\s\S]*mob-overdue-dot[\s\S]*class="mob-meta-line"/);
  });

  it.each([
    ['desktop', desktopEditor, '.te-card-head'],
    ['mobile', mobileEditor, '.mob-ed-top'],
  ])('anchors the %s editor checkbox while its title field grows', (_name, source, selector) => {
    expect(declarations(source, selector)).toContain('align-items: flex-start;');
    expect(source).toMatch(/class="task-title-field [^"]+">\s*<textarea/);
    expect(source).toContain('class="task-title-mirror" aria-hidden="true"');
    expect(declarations(layout, '.task-title-field')).toContain('line-height: var(--task-title-line-height);');
    expect(declarations(layout, '.task-title-mirror')).toContain('visibility: hidden;');
  });
});
