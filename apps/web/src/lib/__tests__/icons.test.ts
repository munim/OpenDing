import { render } from '@testing-library/svelte';
import { describe, expect, it } from 'vitest';
import Icon from '../icons/Icon.svelte';
import { ICON_NAMES } from '../icons/icons';
import ProgressPie from '../ui/ProgressPie.svelte';

const EMOJI_PATTERN = /\p{Extended_Pictographic}/u;

describe('Unified Monochrome SVG Icon Kit', () => {
  it('exposes all 29 required monochrome SVG icons with zero emojis', () => {
    expect(ICON_NAMES).toHaveLength(29);

    for (const name of ICON_NAMES) {
      const { container, unmount } = render(Icon, { props: { name } });
      const svg = container.querySelector('svg');
      expect(svg, `Icon "${name}" must render an <svg>`).not.toBeNull();
      expect(svg).toHaveAttribute('data-icon', name);
      expect(svg).toHaveAttribute('stroke', 'currentColor');
      expect(svg).toHaveAttribute('aria-hidden', 'true');

      const strokeWidth = Number(svg?.getAttribute('stroke-width'));
      expect(strokeWidth).toBeGreaterThanOrEqual(1.6);
      expect(strokeWidth).toBeLessThanOrEqual(1.8);
      expect(svg?.children.length).toBeGreaterThan(0);
      expect(EMOJI_PATTERN.test(container.textContent ?? '')).toBe(false);
      unmount();
    }
  });

  it('sets accessible role and label when label prop is provided', () => {
    const { container } = render(Icon, { props: { name: 'sliders', label: 'Preferences' } });
    const svg = container.querySelector('svg');
    expect(svg).toHaveAttribute('role', 'img');
    expect(svg).toHaveAttribute('aria-label', 'Preferences');
    expect(svg).not.toHaveAttribute('aria-hidden');
  });
});

describe('ProgressPie', () => {
  it('renders empty ring at 0%, wedge at 50%, and full inner circle at 100%', () => {
    const empty = render(ProgressPie, { props: { value: 0 } });
    expect(empty.container.querySelector('svg')).toHaveAttribute('data-progress', '0');
    expect(empty.container.querySelector('[data-pie-part="wedge"]')).toBeNull();
    expect(empty.container.querySelector('[data-pie-part="full"]')).toBeNull();
    empty.unmount();

    const half = render(ProgressPie, { props: { value: 0.5 } });
    expect(half.container.querySelector('svg')).toHaveAttribute('data-progress', '50');
    expect(half.container.querySelector('[data-pie-part="wedge"]')).not.toBeNull();
    expect(half.container.querySelector('[data-pie-part="full"]')).toBeNull();
    half.unmount();

    const full = render(ProgressPie, { props: { value: 1 } });
    expect(full.container.querySelector('svg')).toHaveAttribute('data-progress', '100');
    expect(full.container.querySelector('[data-pie-part="full"]')).not.toBeNull();
    full.unmount();
  });

  it('clamps out-of-range ratios safely', () => {
    const low = render(ProgressPie, { props: { value: -0.5 } });
    expect(low.container.querySelector('svg')).toHaveAttribute('data-progress', '0');
    low.unmount();

    const high = render(ProgressPie, { props: { value: 1.8 } });
    expect(high.container.querySelector('svg')).toHaveAttribute('data-progress', '100');
    expect(high.container.querySelector('[data-pie-part="full"]')).not.toBeNull();
    high.unmount();
  });
});
