<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { HTMLButtonAttributes } from 'svelte/elements';
  import Icon from '../icons/Icon.svelte';
  import type { IconName } from '../icons/icons';

  type Content = { children: Snippet } | { children?: never; icon: IconName; 'aria-label': string };
  type Props = Omit<HTMLButtonAttributes, 'children' | 'aria-busy'> &
    Content & {
      variant?: 'primary' | 'secondary' | 'ghost' | 'danger';
      size?: 'sm' | 'md';
      loading?: boolean;
      icon?: IconName;
    };

  let {
    variant = 'secondary',
    size = 'md',
    type,
    loading = false,
    disabled = false,
    icon,
    children,
    class: className,
    ...attributes
  }: Props = $props();
</script>

<button
  {...attributes}
  class={[variant, size, className]}
  type={type ?? 'button'}
  disabled={disabled || loading}
  aria-busy={loading || undefined}
>
  {#if loading}
    <Icon name="clock" size={size === 'sm' ? 14 : 16} />
  {:else if icon}
    <Icon name={icon} size={size === 'sm' ? 14 : 16} />
  {/if}
  {@render children?.()}
</button>

<style>
  button {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    border: 1px solid transparent;
    border-radius: 7px;
    text-align: center;
    color: var(--ink);
    font-weight: 600;
  }

  .sm {
    min-height: 28px;
    padding: 3px 8px;
    font-size: 13px;
  }

  .md {
    min-height: 36px;
    padding: 5px 12px;
  }

  .primary {
    background: var(--accent);
    color: var(--accent-ink, #ffffff);
    --button-hover: color-mix(in srgb, var(--accent) 90%, black);
  }

  .secondary {
    background: var(--card);
    border-color: var(--card-border);
    --button-hover: var(--rail-hover);
  }

  .ghost {
    background: transparent;
  }

  .danger {
    background: var(--danger);
    color: var(--danger-ink, #ffffff);
    --button-hover: color-mix(in srgb, var(--danger) 90%, black);
  }

  :global([data-theme='graphite']) .primary {
    color: var(--accent-ink, #0b1220);
  }

  :global([data-theme='graphite']) .danger {
    color: var(--danger-ink, #0b1220);
  }

  button:hover:not(:disabled) {
    background: var(--button-hover, var(--row-hover));
  }

  button[aria-busy='true'] {
    cursor: progress;
    opacity: 1;
  }
</style>
