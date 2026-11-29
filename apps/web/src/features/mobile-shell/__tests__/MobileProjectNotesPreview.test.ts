import { fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { clearAllFieldDrafts, loadFieldDraft, makeDraftKey, saveFieldDraft } from '../../../lib/drafts';
import MobileProjectNotesPreview from '../MobileProjectNotesPreview.svelte';

describe('MobileProjectNotesPreview', () => {
  afterEach(() => {
    clearAllFieldDrafts();
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' });
    vi.restoreAllMocks();
  });

  it('starts collapsed with 2-line preview, buffers edits locally while typing, and commits on collapse/blur', async () => {
    const onNotesChange = vi.fn();
    const onExpandedChange = vi.fn();

    render(MobileProjectNotesPreview, {
      props: {
        projectId: 'p-mob-1',
        notes: 'Line one of project overview.\nLine two with details.\nLine three hidden until expanded.',
        onNotesChange,
        onExpandedChange,
      },
    });

    const wrap = screen.getByTestId('mob-proj-notes-wrap');
    const toggle = screen.getByTestId('mob-desc-toggle');

    expect(wrap).not.toHaveClass('mob-desc-open');
    expect(toggle).toHaveTextContent('▾ Expand & edit notes');
    expect(toggle).toHaveAttribute('aria-expanded', 'false');
    expect(screen.getByTestId('mob-proj-notes-preview')).toBeInTheDocument();
    expect(screen.queryByTestId('mob-proj-notes-editor')).not.toBeInTheDocument();

    // Expand via toggle
    await fireEvent.click(toggle);
    expect(wrap).toHaveClass('mob-desc-open');
    expect(toggle).toHaveTextContent('▴ Collapse notes');
    expect(toggle).toHaveAttribute('aria-expanded', 'true');
    expect(onExpandedChange).toHaveBeenCalledWith(true);

    const editor = screen.getByTestId('mob-proj-notes-editor');
    expect(editor).toBeInTheDocument();

    // Typing updates local draft only — zero keystroke dispatch
    await fireEvent.input(editor, { target: { value: 'Updated mobile project notes' } });
    expect(onNotesChange).not.toHaveBeenCalled();
    expect(
      loadFieldDraft(
        makeDraftKey('project', 'p-mob-1', 'notes'),
        'Line one of project overview.\nLine two with details.\nLine three hidden until expanded.',
      ),
    ).toBe('Updated mobile project notes');

    // Collapse flushes dirty notes and clears local draft
    await fireEvent.click(toggle);
    expect(onNotesChange).toHaveBeenCalledTimes(1);
    expect(onNotesChange).toHaveBeenCalledWith('Updated mobile project notes', 'p-mob-1');
    expect(wrap).not.toHaveClass('mob-desc-open');
    expect(toggle).toHaveTextContent('▾ Expand & edit notes');
    expect(onExpandedChange).toHaveBeenCalledWith(false);
    expect(screen.getByTestId('mob-proj-notes-preview')).toHaveTextContent(
      'Updated mobile project notes',
    );
    expect(loadFieldDraft(makeDraftKey('project', 'p-mob-1', 'notes'), 'old')).toBeNull();
  });

  it('calls onEditingChange(false) when unmounted while expanded and focused', async () => {
    const onEditingChange = vi.fn();
    const { unmount } = render(MobileProjectNotesPreview, {
      props: {
        notes: 'Notes being edited during unmount.',
        expanded: true,
        onEditingChange,
      },
    });

    const editor = screen.getByTestId('mob-proj-notes-editor');
    await fireEvent.focus(editor);
    expect(onEditingChange).toHaveBeenCalledWith(true);

    unmount();
    expect(onEditingChange).toHaveBeenLastCalledWith(false);
  });

  it('expands directly when tapping the collapsed preview surface', async () => {
    render(MobileProjectNotesPreview, {
      props: {
        notes: 'Tap preview to edit directly.',
      },
    });

    await fireEvent.click(screen.getByTestId('mob-proj-notes-preview'));
    expect(screen.getByTestId('mob-proj-notes-editor')).toBeInTheDocument();
    expect(screen.getByTestId('mob-desc-toggle')).toHaveTextContent('▴ Collapse notes');
  });

  it('protects focused textarea from remote updates, handles clean vs dirty blur, flushes on visibilitychange/pagehide, preserves draft on failure, and resets on readOnly downgrade', async () => {
    const projectId = 'p-mob-sync';
    saveFieldDraft(makeDraftKey('project', projectId, 'notes'), 'Recovered mob notes', 'Persisted');

    let failNext = true;
    const onNotesChange = vi.fn(async () => {
      if (failNext) return false;
      return true;
    });

    const { rerender } = render(MobileProjectNotesPreview, {
      props: {
        projectId,
        notes: 'Persisted',
        expanded: true,
        onNotesChange,
      },
    });

    const editor = screen.getByTestId('mob-proj-notes-editor') as HTMLTextAreaElement;
    expect(editor.value).toBe('Recovered mob notes');

    // Failed save on visibilitychange preserves local crash-recovery draft
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
    document.dispatchEvent(new Event('visibilitychange'));
    await vi.waitFor(() => {
      expect(onNotesChange).toHaveBeenCalledWith('Recovered mob notes', projectId);
    });
    expect(loadFieldDraft(makeDraftKey('project', projectId, 'notes'), 'Persisted')).toBe(
      'Recovered mob notes',
    );

    // Succeeding retry on pagehide clears local draft
    failNext = false;
    window.dispatchEvent(new Event('pagehide'));
    await vi.waitFor(() => {
      expect(loadFieldDraft(makeDraftKey('project', projectId, 'notes'), 'Persisted')).toBeNull();
    });

    // Focus clean textarea; remote update arrives -> caret & value preserved, clean blur adopts remote
    onNotesChange.mockClear();
    await fireEvent.focus(editor);
    editor.setSelectionRange(4, 4);
    await rerender({
      projectId,
      notes: 'Remote synced notes',
      expanded: true,
      onNotesChange,
    });
    expect(editor.value).toBe('Recovered mob notes');
    expect(editor.selectionStart).toBe(4);

    await fireEvent.blur(editor);
    expect(onNotesChange).not.toHaveBeenCalled();
    expect(editor.value).toBe('Remote synced notes');

    // Edit locally then downgrade to Viewer (readOnly: true) -> resets displayed text to persisted value
    await fireEvent.focus(editor);
    await fireEvent.input(editor, { target: { value: 'Unsaved before viewer downgrade' } });
    await rerender({
      projectId,
      notes: 'Remote synced notes',
      expanded: true,
      readOnly: true,
      onNotesChange,
    });
    expect(editor.value).toBe('Remote synced notes');
  });
});
