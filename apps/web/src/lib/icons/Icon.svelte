<script lang="ts">
  import { ICON_PRIMITIVES, type IconName } from './icons';

  interface Props {
    name: IconName;
    size?: number;
    strokeWidth?: number;
    label?: string;
    class?: string;
  }

  let { name, size = 18, strokeWidth = 1.7, label, class: className = '' }: Props = $props();

  const primitives = $derived(ICON_PRIMITIVES[name]);
  const clampedStroke = $derived(Math.min(1.8, Math.max(1.6, strokeWidth)));
</script>

<svg
  class={`ui-icon ${className}`.trim()}
  data-icon={name}
  width={size}
  height={size}
  viewBox="0 0 20 20"
  fill="none"
  stroke="currentColor"
  stroke-width={clampedStroke}
  stroke-linecap="round"
  stroke-linejoin="round"
  role={label ? 'img' : undefined}
  aria-label={label}
  aria-hidden={label ? undefined : 'true'}
>
  {#each primitives as item, index (index)}
    {#if item.tag === 'path'}
      <path
        d={item.d}
        fill={item.fill ?? 'none'}
        fill-opacity={item.fillOpacity}
        stroke={item.stroke ?? 'currentColor'}
      />
    {:else if item.tag === 'rect'}
      <rect
        x={item.x}
        y={item.y}
        width={item.width}
        height={item.height}
        rx={item.rx}
        fill={item.fill ?? 'none'}
        fill-opacity={item.fillOpacity}
        stroke={item.stroke ?? 'currentColor'}
      />
    {:else if item.tag === 'circle'}
      <circle
        cx={item.cx}
        cy={item.cy}
        r={item.r}
        fill={item.fill ?? 'none'}
        fill-opacity={item.fillOpacity}
        stroke={item.stroke ?? 'currentColor'}
      />
    {/if}
  {/each}
</svg>

<style>
  .ui-icon {
    display: inline-block;
    flex: none;
    vertical-align: middle;
  }
</style>
