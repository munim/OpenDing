<script lang="ts">
  import Icon from '../../lib/icons/Icon.svelte';
  import type { IconName } from '../../lib/icons/icons';
  import type { SettingsIconName } from './settingsCatalog';

  interface Props {
    name: SettingsIconName;
    size?: number;
    class?: string;
  }

  let { name, size = 16, class: className = '' }: Props = $props();

  const CORE_ICON_SET = new Set<string>([
    'sliders',
    'user',
    'archive-box',
    'calendar',
    'bolt',
    'search',
    'notes',
    'share',
    'check-circle',
  ]);

  const isCoreIcon = $derived(CORE_ICON_SET.has(name));
</script>

{#if isCoreIcon}
  <Icon name={name as IconName} {size} class={className} />
{:else}
  <svg
    class={`settings-svg-icon ${className}`.trim()}
    data-settings-icon={name}
    width={size}
    height={size}
    viewBox="0 0 20 20"
    fill="none"
    stroke="currentColor"
    stroke-width="1.7"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    {#if name === 'bell'}
      <path d="M5.4 8.6a4.6 4.6 0 1 1 9.2 0c0 3.4 1.3 4.8 1.9 5.5H3.5c.6-.7 1.9-2.1 1.9-5.5Z" />
      <path d="M8.3 16.5a1.9 1.9 0 0 0 3.4 0" />
    {:else if name === 'plug'}
      <path d="M7.4 3.4v3.4M12.6 3.4v3.4" />
      <path d="M5.2 6.8h9.6v2.7a4.8 4.8 0 0 1-9.6 0V6.8Z" />
      <path d="M10 14.3v2.7" />
    {:else if name === 'monitor'}
      <rect x="2.8" y="3.6" width="14.4" height="10" rx="2" />
      <path d="M7.2 16.6h5.6M10 13.6v3" />
    {:else if name === 'webhook'}
      <circle cx="10" cy="5.2" r="2.1" />
      <circle cx="5.2" cy="14.4" r="2.1" />
      <circle cx="14.8" cy="14.4" r="2.1" />
      <path d="M8.9 7.1 6.3 12.5M11.1 7.1l2.6 5.4M7.3 14.4h5.4" />
    {:else if name === 'mail'}
      <rect x="2.8" y="4.4" width="14.4" height="11.2" rx="2" />
      <path d="m3.6 5.6 6.4 4.8 6.4-4.8" />
    {:else if name === 'chevron-right'}
      <path d="m7.6 5.2 4.8 4.8-4.8 4.8" />
    {:else if name === 'close'}
      <path d="m5.4 5.4 9.2 9.2M14.6 5.4l-9.2 9.2" />
    {:else if name === 'arrow-left'}
      <path d="M15.4 10H4.6M8.8 5.8 4.6 10l4.2 4.2" />
    {/if}
  </svg>
{/if}

<style>
  .settings-svg-icon {
    display: inline-block;
    flex: none;
    vertical-align: middle;
  }
</style>
