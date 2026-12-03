import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import EditorTagPicker from '../../task-editor/pickers/TagPicker.svelte';
import QuickTagPicker from '../pickers/TagPicker.svelte';

function searchFor(input: HTMLElement, value: string): Promise<boolean> {
  return fireEvent.input(input, { target: { value } });
}

const pressEnter = (input: HTMLElement) => fireEvent.keyDown(input, { key: 'Enter' });

describe('shared Tag picker adapters', () => {
  it('keeps Quick Entry draft options, validation, focus, and sheet dismissal', async () => {
    const onToggleTag = vi.fn();
    const onCreateTag = vi.fn();
    const onClose = vi.fn();
    const { rerender } = render(QuickTagPicker, {
      props: {
        open: true,
        anchor: null,
        forceMode: 'sheet',
        availableTags: ['Build', 'BuildTools', 'BUILD'],
        selectedTags: ['build', 'Local'],
        onToggleTag,
        onCreateTag,
        onClose,
      },
    });
    const sheet = screen.getByRole('dialog', { name: 'Select or create tags' });
    const input = within(sheet).getByTestId('qe-tag-search');
    const list = within(sheet).getByRole('listbox', { name: 'Tag options' });
    expect(sheet).toHaveAttribute('data-testid', 'qe-pop-tags');
    expect(sheet).toHaveAttribute('data-surface-mode', 'sheet');
    expect(sheet).toHaveAttribute('aria-modal', 'true');
    expect(within(list).getAllByRole('option')).toHaveLength(3);
    expect(within(list).getByTestId('qe-tag-opt-build')).toHaveAttribute('aria-selected', 'true');
    expect(within(list).getByTestId('qe-tag-opt-local')).toHaveAttribute('aria-selected', 'true');
    await waitFor(() => expect(input).toHaveFocus());

    await searchFor(input, '##bu');
    expect(screen.getByTestId('qe-tag-create')).toBeInTheDocument();
    await pressEnter(input);
    expect(onToggleTag).toHaveBeenCalledWith('Build');
    expect(onCreateTag).not.toHaveBeenCalled();
    expect(input).toHaveValue('##bu');

    await searchFor(input, '#tag with spaces');
    expect(screen.queryByTestId('qe-tag-create')).not.toBeInTheDocument();
    await searchFor(input, ' #new/tag ');
    const create = screen.getByTestId('qe-tag-create');
    create.focus();
    await fireEvent.click(create);
    expect(onCreateTag).toHaveBeenCalledWith('new/tag');
    expect(input).toHaveValue('');
    await waitFor(() => expect(input).toHaveFocus());

    await searchFor(input, 'Build');
    expect(screen.queryByTestId('qe-tag-create')).not.toBeInTheDocument();
    await fireEvent.keyDown(input, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId('qe-pop-tags')).not.toBeInTheDocument();
    await rerender({ open: false });
    await rerender({ open: true });
    const reopened = screen.getByTestId('qe-tag-search');
    expect(reopened).toHaveValue('');
    await waitFor(() => expect(reopened).toHaveFocus());
  });

  it('keeps Task Editor hierarchy, exact-name order, and deferred toggle timing', async () => {
    let finishToggle = () => {};
    const onToggleTag = vi.fn(() => new Promise<void>((resolve) => { finishToggle = resolve; }));
    const onCreateTag = vi.fn();
    const onClose = vi.fn();
    render(EditorTagPicker, {
      props: {
        open: true,
        allTags: [
          { id: 'nested', name: '#Build', parent_id: 'work', shortcut_slot: 2 },
          { id: 'work', name: 'Work', parent_id: null, shortcut_slot: null },
          { id: 'root', name: 'Build', parent_id: null, shortcut_slot: null },
        ],
        directTagIds: ['root'],
        inheritedTagIds: ['nested'],
        onToggleTag,
        onCreateTag,
        onClose,
      },
    });
    const dialog = screen.getByRole('dialog', { name: 'Tags' });
    const input = within(dialog).getByRole('textbox', { name: 'Filter or create tag' });
    const [root, nested] = within(dialog)
      .getByRole('listbox', { name: 'Available tags' })
      .querySelectorAll('[data-testid="tag-opt-Build"]');
    expect(root).toHaveTextContent('✓');
    expect(nested).toHaveTextContent('⌥2');
    expect(nested).toHaveTextContent('inherited');
    expect(nested).toHaveStyle({ paddingLeft: '24px' });
    await waitFor(() => expect(input).toHaveFocus());

    await searchFor(input, '#build');
    await pressEnter(input);
    expect(onToggleTag).toHaveBeenCalledWith('nested');
    expect(onCreateTag).not.toHaveBeenCalled();
    expect(input).toHaveValue('#build');
    expect(onClose).not.toHaveBeenCalled();
    finishToggle();
    await waitFor(() => expect(input).toHaveValue(''));
    expect(input).toHaveFocus();

    await searchFor(input, '#tag with spaces');
    expect(screen.getByTestId('tag-picker-create')).toBeInTheDocument();
    await pressEnter(input);
    expect(onCreateTag).toHaveBeenCalledWith('tag with spaces');
    expect(input).toHaveValue('');
    expect(dialog).toBeInTheDocument();
    await fireEvent.keyDown(input, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId('picker-tags')).not.toBeInTheDocument();
  });
});
