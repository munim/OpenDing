import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import EditingPresenceBanner from './EditingPresenceBanner.svelte';

describe('EditingPresenceBanner', () => {
  it('renders nothing when notice is null or blank', () => {
    const { rerender } = render(EditingPresenceBanner, {
      props: {
        notice: null,
        softReadOnly: true,
        overrideActive: false,
        onEditAnyway: vi.fn(),
      },
    });
    expect(screen.queryByTestId('editing-presence-banner')).not.toBeInTheDocument();

    rerender({
      notice: '   ',
      softReadOnly: true,
      overrideActive: false,
      onEditAnyway: vi.fn(),
    });
    expect(screen.queryByTestId('editing-presence-banner')).not.toBeInTheDocument();
  });

  it('renders collaborator and same-user notices with monochrome SVG icon (zero emojis) and Edit anyway button when softReadOnly', async () => {
    const onEditAnyway = vi.fn();
    const { rerender } = render(EditingPresenceBanner, {
      props: {
        notice: 'Alice is editing',
        softReadOnly: true,
        overrideActive: false,
        onEditAnyway,
      },
    });

    const banner = screen.getByTestId('editing-presence-banner');
    expect(banner).toHaveTextContent('Alice is editing');
    expect(banner.querySelector('svg')).toBeInTheDocument();
    expect(banner.textContent).not.toMatch(/[\p{Emoji_Presentation}\p{Extended_Pictographic}]/u);

    const btn = screen.getByTestId('presence-edit-anyway');
    expect(btn).toHaveAttribute('type', 'button');
    expect(btn).toHaveTextContent('Edit anyway');

    await fireEvent.click(btn);
    expect(onEditAnyway).toHaveBeenCalledTimes(1);

    await rerender({
      notice: 'Editing on another device',
      softReadOnly: true,
      overrideActive: false,
      onEditAnyway,
    });
    expect(screen.getByTestId('editing-presence-banner')).toHaveTextContent(
      'Editing on another device',
    );
    expect(screen.getByTestId('presence-edit-anyway')).toBeInTheDocument();
  });

  it('renders quiet notice without Edit anyway button when overrideActive is true or softReadOnly is false (Viewer lock)', async () => {
    const onEditAnyway = vi.fn();
    const { rerender } = render(EditingPresenceBanner, {
      props: {
        notice: 'Alice is editing',
        softReadOnly: true,
        overrideActive: true,
        onEditAnyway,
      },
    });

    expect(screen.getByTestId('editing-presence-banner')).toHaveTextContent('Alice is editing');
    expect(screen.queryByTestId('presence-edit-anyway')).not.toBeInTheDocument();

    await rerender({
      notice: 'Alice is editing',
      softReadOnly: false,
      overrideActive: false,
      onEditAnyway: undefined,
    });
    expect(screen.getByTestId('editing-presence-banner')).toHaveTextContent('Alice is editing');
    expect(screen.queryByTestId('presence-edit-anyway')).not.toBeInTheDocument();
  });
});
