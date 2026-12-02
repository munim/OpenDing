import { cleanup, render, screen, within } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { Button, EmptyState, focusTrap, Modal, SettingsRow, SettingsSection, type FocusTrapOptions } from '../index';

function snippet(html: string) {
  return createRawSnippet(() => ({ render: () => html }));
}

afterEach(cleanup);

it('exports Modal and the standalone focus trap', () => {
  render(Modal, { open: true, label: 'Details', children: snippet('<p>Details body</p>') });
  expect(screen.getByRole('dialog', { name: 'Details' })).toBeVisible();

  const options: FocusTrapOptions = { active: false };
  const trap = focusTrap(document.createElement('div'), options);
  expect(trap.update).toBeTypeOf('function');
  trap.destroy();
});

describe('Button', () => {
  it.each(['primary', 'secondary', 'ghost', 'danger'] as const)('renders the %s variant', (variant) => {
    render(Button, { variant, children: snippet('<span>Save changes</span>') });
    const button = screen.getByRole('button', { name: 'Save changes' });
    expect(button).toHaveClass(variant, 'md');
    expect(button).toHaveAttribute('type', 'button');
    expect(button).toBeEnabled();
  });

  it('renders a named icon-only button and forwards native events', () => {
    const onclick = vi.fn();
    render(Button, { icon: 'plus', size: 'sm', 'aria-label': 'Add task', onclick });
    const button = screen.getByRole<HTMLButtonElement>('button', { name: 'Add task' });
    expect(button).toHaveClass('sm');
    expect(button.querySelector('svg')).toHaveAttribute('data-icon', 'plus');
    expect(button.querySelector('svg')).toHaveAttribute('aria-hidden', 'true');
    button.click();
    expect(onclick).toHaveBeenCalledOnce();
  });

  it('honors explicit type and blocks native clicks when disabled or loading', async () => {
    const onclick = vi.fn();
    const { rerender } = render(Button, {
      type: 'submit', icon: 'check-circle', onclick, children: snippet('<span>Save changes</span>'),
    });
    const button = screen.getByRole<HTMLButtonElement>('button', { name: 'Save changes' });
    expect(button).toHaveAttribute('type', 'submit');

    await rerender({ disabled: true });
    expect(button).toBeDisabled();
    expect(button).not.toHaveAttribute('aria-busy');
    button.click();

    await rerender({ disabled: false, loading: true });
    expect(button).toBeDisabled();
    expect(button).toHaveAttribute('aria-busy', 'true');
    expect(button).toHaveAccessibleName('Save changes');
    expect(button.querySelector('svg')).toHaveAttribute('data-icon', 'clock');
    button.click();
    expect(onclick).not.toHaveBeenCalled();

    await rerender({ loading: false });
    expect(button).toBeEnabled();
    expect(button).not.toHaveAttribute('aria-busy');
    expect(button.querySelector('svg')).toHaveAttribute('data-icon', 'check-circle');
    button.click();
    expect(onclick).toHaveBeenCalledOnce();
  });
});

describe('Settings primitives', () => {
  it('labels the section and renders its description and body snippet', async () => {
    const { rerender } = render(SettingsSection, {
      title: 'Preferences',
      description: 'Choose how OpenDing appears.',
      children: snippet('<p>Theme options</p>'),
    });
    const section = screen.getByRole('region', { name: 'Preferences' });
    expect(section).toHaveAccessibleDescription('Choose how OpenDing appears.');
    expect(within(section).getByRole('heading', { name: 'Preferences' })).toBeVisible();
    expect(within(section).getByText('Theme options')).toBeVisible();

    await rerender({ description: undefined });
    expect(section).not.toHaveAttribute('aria-describedby');
    expect(within(section).queryByText('Choose how OpenDing appears.')).not.toBeInTheDocument();
  });

  it('associates the row label with its control', () => {
    render(SettingsRow, {
      label: 'Graphite Dark',
      description: 'Use the dark theme.',
      controlId: 'graphite-theme',
      control: snippet('<input id="graphite-theme" type="checkbox">'),
    });
    expect(screen.getByRole('checkbox', { name: 'Graphite Dark' })).toBeEnabled();
    expect(screen.getByText('Use the dark theme.')).toBeVisible();
  });

  it('allows plain row text when the control has its own label', () => {
    render(SettingsRow, {
      label: 'Account', control: snippet('<button type="button">Sign out</button>'),
    });
    expect(screen.getByText('Account').tagName).toBe('SPAN');
    expect(screen.getByRole('button', { name: 'Sign out' })).toBeVisible();
  });
});

describe('EmptyState', () => {
  it('renders the heading, hint, decorative icon, and optional action', async () => {
    const { container, rerender } = render(EmptyState, {
      icon: 'inbox', title: 'Inbox is empty', hint: 'Capture a task to get started.',
    });
    expect(screen.getByRole('heading', { name: 'Inbox is empty' })).toBeVisible();
    expect(screen.getByText('Capture a task to get started.')).toBeVisible();
    expect(container.querySelector('svg[data-icon="inbox"]')).toHaveAttribute('aria-hidden', 'true');
    expect(screen.queryByRole('button')).not.toBeInTheDocument();

    await rerender({ action: snippet('<button type="button">Add task</button>') });
    expect(screen.getByRole('button', { name: 'Add task' })).toBeEnabled();
  });
});
