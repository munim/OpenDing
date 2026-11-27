import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import MobileProjectNotesPreview from '../MobileProjectNotesPreview.svelte';

describe('MobileProjectNotesPreview', () => {
  it('starts collapsed with 2-line preview and expands/collapses on toggle', async () => {
    const onNotesChange = vi.fn();
    const onExpandedChange = vi.fn();

    render(MobileProjectNotesPreview, {
      props: {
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

    await fireEvent.input(editor, { target: { value: 'Updated mobile project notes' } });
    expect(onNotesChange).toHaveBeenCalledWith('Updated mobile project notes');

    // Collapse again
    await fireEvent.click(toggle);
    expect(wrap).not.toHaveClass('mob-desc-open');
    expect(toggle).toHaveTextContent('▾ Expand & edit notes');
    expect(onExpandedChange).toHaveBeenCalledWith(false);
    expect(screen.getByTestId('mob-proj-notes-preview')).toHaveTextContent(
      'Updated mobile project notes',
    );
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
});
