import { describe, expect, it } from 'vitest';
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
    expect(declarations(layout, '.spine-title-line')).toContain('line-height: var(--task-title-line-height);');
    expect(declarations(desktopRow, '.te-title-line')).toContain('align-items: flex-start;');
    expect(declarations(mobileRow, '.mob-row-surface')).toContain('align-items: start;');
    expect(declarations(mobileRow, '.mob-title-line')).toContain('align-items: flex-start;');
    expect(declarations(mobileRow, '.mob-title')).toContain('line-height: var(--task-title-line-height);');
  });

  it('keeps title markers and chips within the row title line height', () => {
    expect(desktopRow).toContain('class="spine-title-chip te-chk-badge"');
    expect(viewRow).toContain('class="spine-title-chip start-prefix"');
    const chip = declarations(layout, '.spine-title-chip');
    expect(chip).toContain('block-size: 18px;');
    expect(chip).toContain('line-height: 1;');
    expect(chip).toContain('margin-block-start: calc((var(--task-title-line-height) - 18px) / 2);');
    expect(declarations(mobileRow, '.mob-overdue-dot')).toContain(
      'margin-block-start: calc((var(--task-title-line-height) - 7px) / 2);',
    );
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
