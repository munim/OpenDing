import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import MarkdownNotes from './MarkdownNotes.svelte';
import { parseInline, parseMarkdown, sanitizeUrl } from './markdown';

describe('markdown parser & XSS safety', () => {
  it('parses bold, italic, inline code, bullet lists, numbered lists, and safe http(s) links', () => {
    const src = [
      'Ship **calm** *notes* with `code` and [Docs](https://opending.dev/docs).',
      'Visit http://example.org/spec, please.',
      '- First **bullet**',
      '* Second *bullet*',
      '• Third bullet',
      '1. Step one',
      '2. Step `two`',
    ].join('\n');

    const blocks = parseMarkdown(src);
    expect(blocks.map((b) => b.kind)).toEqual(['paragraph', 'paragraph', 'ul', 'ol']);

    const firstPara = blocks[0];
    expect(firstPara?.kind).toBe('paragraph');
    if (firstPara?.kind === 'paragraph') {
      expect(firstPara.tokens).toEqual([
        { type: 'text', text: 'Ship ' },
        { type: 'bold', text: 'calm' },
        { type: 'text', text: ' ' },
        { type: 'italic', text: 'notes' },
        { type: 'text', text: ' with ' },
        { type: 'code', text: 'code' },
        { type: 'text', text: ' and ' },
        { type: 'link', label: 'Docs', href: 'https://opending.dev/docs' },
        { type: 'text', text: '.' },
      ]);
    }

    const secondPara = blocks[1];
    if (secondPara?.kind === 'paragraph') {
      expect(secondPara.tokens).toEqual([
        { type: 'text', text: 'Visit ' },
        { type: 'link', label: 'http://example.org/spec', href: 'http://example.org/spec' },
        { type: 'text', text: ', please.' },
      ]);
    }

    const ul = blocks[2];
    expect(ul?.kind).toBe('ul');
    if (ul?.kind === 'ul') {
      expect(ul.items).toHaveLength(3);
    }

    const ol = blocks[3];
    expect(ol?.kind).toBe('ol');
    if (ol?.kind === 'ol') {
      expect(ol.start).toBe(1);
      expect(ol.items).toHaveLength(2);
    }
  });

  it('rejects javascript:, data:, vbscript:, and obfuscated URL schemes', () => {
    expect(sanitizeUrl('javascript:alert(1)')).toBeNull();
    expect(sanitizeUrl('JaVaScRiPt:alert(1)')).toBeNull();
    expect(sanitizeUrl('  \u0000java\tscript:alert(1)')).toBeNull();
    expect(sanitizeUrl('data:text/html,<script>alert(1)</script>')).toBeNull();
    expect(sanitizeUrl('vbscript:msgbox(1)')).toBeNull();
    expect(sanitizeUrl('file:///etc/passwd')).toBeNull();
    expect(sanitizeUrl('https://example.com/ok')).toBe('https://example.com/ok');
    expect(sanitizeUrl('http://localhost:5173/test')).toBe('http://localhost:5173/test');
  });

  it('keeps [[WikiLinks]] inert as plain text (pruned v62 cutline)', () => {
    const tokens = parseInline('See [[Project Alpha]] for details');
    expect(tokens).toEqual([{ type: 'text', text: 'See [[Project Alpha]] for details' }]);
  });

  it('prevents XSS payloads in rendered MarkdownNotes DOM without using {@html}', () => {
    const xssPayload = [
      '<img src=x onerror=alert(1)>',
      '<img onerror=alert(1)>',
      '**<img onerror=alert(1)>**',
      '<script>alert(1)</script>',
      'javascript:alert(1)',
      'data:text/html,<script>alert(1)</script>',
      '[x](javascript:alert(1))',
      '[y](data:text/html,<script>alert(1)</script>)',
      '[z](vbscript:msgbox(1))',
      'Safe [link](https://example.com/safe)',
    ].join('\n');

    const { container } = render(MarkdownNotes, {
      props: {
        value: xssPayload,
        testId: 'xss-notes',
      },
    });

    // Zero injected HTML elements
    expect(container.querySelector('img')).toBeNull();
    expect(container.querySelector('script')).toBeNull();

    // Only the safe https:// link becomes an <a> element
    const anchors = container.querySelectorAll('a');
    expect(anchors).toHaveLength(1);
    expect(anchors[0]?.getAttribute('href')).toBe('https://example.com/safe');
    expect(anchors[0]?.getAttribute('target')).toBe('_blank');
    expect(anchors[0]?.getAttribute('rel')).toBe('noopener noreferrer');

    // Malicious markup is escaped safely as literal text
    expect(container.textContent).toContain('<img src=x onerror=alert(1)>');
    expect(container.textContent).toContain('<img onerror=alert(1)>');
    expect(container.textContent).toContain('<script>alert(1)</script>');
    expect(container.querySelector('strong')?.textContent).toBe('<img onerror=alert(1)>');

    // Zero Craft formatting toolbar
    expect(container.querySelector('[data-rich-cmd]')).toBeNull();
  });

  it('switches from rendered preview to raw-syntax textarea on click and commits on blur', async () => {
    const onCommit = vi.fn();
    render(MarkdownNotes, {
      props: {
        value: 'Initial **bold** line',
        testId: 'live-notes',
        onCommit,
      },
    });

    const preview = screen.getByTestId('live-notes-preview');
    expect(preview.querySelector('strong')?.textContent).toBe('bold');

    await fireEvent.click(preview);

    const textarea = screen.getByTestId('live-notes-input') as HTMLTextAreaElement;
    expect(textarea.value).toBe('Initial **bold** line');

    await fireEvent.input(textarea, { target: { value: 'Updated *italic* `fn()`' } });
    expect(onCommit).not.toHaveBeenCalled();
    const nextField = document.createElement('input');
    const blur = new FocusEvent('blur', { relatedTarget: nextField });
    await fireEvent(textarea, blur);

    expect(onCommit).toHaveBeenCalledExactlyOnceWith('Updated *italic* `fn()`', blur);
    const updatedPreview = screen.getByTestId('live-notes-preview');
    expect(updatedPreview.querySelector('em')?.textContent).toBe('italic');
    expect(updatedPreview.querySelector('code')?.textContent).toBe('fn()');
  });

  it('fires onFocus, preserves textarea value & caret during external value updates, and adopts remote on clean blur', async () => {
    const onFocus = vi.fn();
    const onCommit = vi.fn();
    const { rerender } = render(MarkdownNotes, {
      props: {
        value: 'Hello world',
        testId: 'sync-notes',
        onFocus,
        onCommit,
      },
    });

    await fireEvent.click(screen.getByTestId('sync-notes-preview'));
    const textarea = screen.getByTestId('sync-notes-input') as HTMLTextAreaElement;
    expect(onFocus).toHaveBeenCalledTimes(1);

    textarea.setSelectionRange(5, 5);
    await rerender({
      value: 'Remote synced update',
      testId: 'sync-notes',
      onFocus,
      onCommit,
    });

    // While focused, textarea value and caret stay untouched
    expect(textarea.value).toBe('Hello world');
    expect(textarea.selectionStart).toBe(5);
    expect(textarea.selectionEnd).toBe(5);
    expect(onCommit).not.toHaveBeenCalled();

    // Clean blur adopts remote update
    await fireEvent.blur(textarea);
    expect(onCommit).toHaveBeenCalledExactlyOnceWith('Remote synced update', expect.any(FocusEvent));
    expect(screen.getByTestId('sync-notes-preview')).toHaveTextContent('Remote synced update');
  });

  it('commits local edit on dirty blur even when external value updated while focused', async () => {
    const onCommit = vi.fn();
    const { rerender } = render(MarkdownNotes, {
      props: {
        value: 'Initial',
        testId: 'dirty-notes',
        onCommit,
      },
    });

    await fireEvent.click(screen.getByTestId('dirty-notes-preview'));
    const textarea = screen.getByTestId('dirty-notes-input') as HTMLTextAreaElement;
    await fireEvent.input(textarea, { target: { value: 'Local edit' } });

    await rerender({
      value: 'Remote overwrite attempt',
      testId: 'dirty-notes',
      onCommit,
    });

    expect(textarea.value).toBe('Local edit');
    expect(onCommit).not.toHaveBeenCalled();
    await fireEvent.blur(textarea);
    expect(onCommit).toHaveBeenCalledExactlyOnceWith('Local edit', expect.any(FocusEvent));
    expect(screen.getByTestId('dirty-notes-preview')).toHaveTextContent('Local edit');
  });
});
