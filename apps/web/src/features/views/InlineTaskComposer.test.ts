import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { describe, expect, it, vi } from 'vitest';
import InlineTaskComposer from './InlineTaskComposer.svelte';

function createDeferred<T = void>() {
  let resolve!: (value: T | PromiseLike<T>) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe('InlineTaskComposer', () => {
  it('auto-focuses when opened and retains focus across consecutive async Enter submissions without disabling input', async () => {
    const created: string[] = [];
    const deferreds = [createDeferred<void>(), createDeferred<void>(), createDeferred<void>()];
    let callIdx = 0;

    const onCreate = vi.fn((title: string) => {
      created.push(title);
      return deferreds[callIdx++]!.promise;
    });
    const onClose = vi.fn();

    const view = render(InlineTaskComposer, {
      props: {
        open: false,
        placeholder: 'New to-do…',
        ariaLabel: 'New to-do',
        testId: 'test-composer',
        onCreate,
        onClose,
      },
    });

    expect(screen.queryByTestId('test-composer')).not.toBeInTheDocument();

    await view.rerender({
      open: true,
      placeholder: 'New to-do…',
      ariaLabel: 'New to-do',
      testId: 'test-composer',
      onCreate,
      onClose,
    });
    await tick();

    const input = screen.getByTestId('test-composer-input') as HTMLInputElement;
    await waitFor(() => expect(document.activeElement).toBe(input));

    for (const [idx, title] of ['First task', 'Second task', 'Third task'].entries()) {
      await fireEvent.input(input, { target: { value: title } });
      await fireEvent.keyDown(input, { key: 'Enter' });

      // Input MUST remain enabled and focused while async submit is in flight
      expect(input).not.toBeDisabled();
      expect(input).toHaveAttribute('aria-busy', 'true');
      expect(input.value).toBe('');
      expect(document.activeElement).toBe(input);

      deferreds[idx]!.resolve();
      await waitFor(() => expect(input).not.toHaveAttribute('aria-busy'));
      await tick();

      expect(input).not.toBeDisabled();
      expect(input.value).toBe('');
      expect(document.activeElement).toBe(input);
    }

    expect(created).toEqual(['First task', 'Second task', 'Third task']);
    expect(onCreate).toHaveBeenCalledTimes(3);
    expect(onClose).not.toHaveBeenCalled();
  });

  it('guards against re-entrant Enter submissions while an async create is pending', async () => {
    const pending = createDeferred<void>();
    const onCreate = vi.fn(() => pending.promise);
    const onClose = vi.fn();

    render(InlineTaskComposer, {
      props: {
        open: true,
        testId: 'reentrant-composer',
        onCreate,
        onClose,
      },
    });

    const input = screen.getByTestId('reentrant-composer-input') as HTMLInputElement;
    await waitFor(() => expect(document.activeElement).toBe(input));

    await fireEvent.input(input, { target: { value: 'Single submission' } });
    await fireEvent.keyDown(input, { key: 'Enter' });

    // Rapid second Enter while pending must neither re-submit nor close on empty draft
    await fireEvent.keyDown(input, { key: 'Enter' });
    await fireEvent.input(input, { target: { value: 'Typed during submit' } });
    await fireEvent.keyDown(input, { key: 'Enter' });

    expect(onCreate).toHaveBeenCalledTimes(1);
    expect(onCreate).toHaveBeenCalledWith('Single submission');
    expect(onClose).not.toHaveBeenCalled();

    pending.resolve();
    await waitFor(() => expect(input).not.toHaveAttribute('aria-busy'));
    expect(document.activeElement).toBe(input);
    // User's typed next task was preserved
    expect(input.value).toBe('Typed during submit');
  });

  it('restores draft and keeps focus when onCreate returns false or throws', async () => {
    const onCreate = vi
      .fn<(title: string) => Promise<boolean>>()
      .mockResolvedValueOnce(false)
      .mockRejectedValueOnce(new Error('network failure'))
      .mockResolvedValueOnce(true);
    const onClose = vi.fn();

    render(InlineTaskComposer, {
      props: {
        open: true,
        testId: 'retry-composer',
        onCreate,
        onClose,
      },
    });

    const input = screen.getByTestId('retry-composer-input') as HTMLInputElement;
    await waitFor(() => expect(document.activeElement).toBe(input));

    // Returns false -> restores draft and retains focus
    await fireEvent.input(input, { target: { value: 'Retry me' } });
    await fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() => expect(input.value).toBe('Retry me'));
    expect(document.activeElement).toBe(input);
    expect(onClose).not.toHaveBeenCalled();

    // Throws -> restores draft and retains focus
    await fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() => expect(input).not.toHaveAttribute('aria-busy'));
    expect(input.value).toBe('Retry me');
    expect(document.activeElement).toBe(input);

    // Succeeds on third attempt -> clears and retains focus
    await fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() => expect(input.value).toBe(''));
    expect(document.activeElement).toBe(input);
    expect(onCreate).toHaveBeenCalledTimes(3);
  });

  it('does not clobber re-typed draft when a prior async create fails', async () => {
    const pending = createDeferred<boolean>();
    const onCreate = vi.fn(() => pending.promise);
    const onClose = vi.fn();

    render(InlineTaskComposer, {
      props: {
        open: true,
        testId: 'retype-composer',
        onCreate,
        onClose,
      },
    });

    const input = screen.getByTestId('retype-composer-input') as HTMLInputElement;
    await waitFor(() => expect(document.activeElement).toBe(input));

    await fireEvent.input(input, { target: { value: 'Original draft' } });
    await fireEvent.keyDown(input, { key: 'Enter' });
    await fireEvent.input(input, { target: { value: 'Fresh draft' } });

    pending.resolve(false);
    await waitFor(() => expect(input).not.toHaveAttribute('aria-busy'));

    expect(input.value).toBe('Fresh draft');
    expect(document.activeElement).toBe(input);
  });

  it('closes cleanly on Escape (stopping propagation) and on empty/whitespace Enter', async () => {
    const onCreate = vi.fn();
    const onClose = vi.fn();
    const parentKeydown = vi.fn();

    const host = document.createElement('div');
    host.addEventListener('keydown', parentKeydown);
    document.body.appendChild(host);

    const view = render(InlineTaskComposer, {
      target: host,
      props: {
        open: true,
        testId: 'dismiss-composer',
        onCreate,
        onClose,
      },
    });

    const input = screen.getByTestId('dismiss-composer-input') as HTMLInputElement;
    await waitFor(() => expect(document.activeElement).toBe(input));

    // Empty Enter dismisses without calling onCreate
    await fireEvent.input(input, { target: { value: '   ' } });
    await fireEvent.keyDown(input, { key: 'Enter' });
    expect(onCreate).not.toHaveBeenCalled();
    expect(onClose).toHaveBeenCalledTimes(1);

    // Escape dismisses and stops propagation to parent
    input.focus();
    await fireEvent.input(input, { target: { value: 'Abandon me' } });
    await fireEvent.keyDown(input, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(2);
    expect(parentKeydown).not.toHaveBeenCalled();
    expect(input.value).toBe('');

    view.unmount();
    host.remove();
  });

  it('ignores Enter while IME composition is active and stays safe if unmounted during async submit', async () => {
    const pending = createDeferred<void>();
    const onCreate = vi.fn(() => pending.promise);
    const onClose = vi.fn();

    const view = render(InlineTaskComposer, {
      props: {
        open: true,
        testId: 'ime-composer',
        onCreate,
        onClose,
      },
    });

    const input = screen.getByTestId('ime-composer-input') as HTMLInputElement;
    await waitFor(() => expect(document.activeElement).toBe(input));

    await fireEvent.input(input, { target: { value: '日本語' } });
    await fireEvent.keyDown(input, { key: 'Enter', isComposing: true });
    expect(onCreate).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();

    // Real Enter followed by unmount while promise is still pending
    await fireEvent.keyDown(input, { key: 'Enter' });
    expect(onCreate).toHaveBeenCalledWith('日本語');

    view.unmount();
    pending.resolve();
    await tick();
    expect(onClose).not.toHaveBeenCalled();
  });
});
