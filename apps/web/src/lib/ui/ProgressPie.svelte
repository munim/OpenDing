<script lang="ts">
  interface Props {
    /** Progress ratio from 0 to 1 (clamped automatically) */
    value: number;
    size?: number;
    label?: string;
    class?: string;
  }

  let { value, size = 17, label, class: className = '' }: Props = $props();

  const OUTER_RADIUS = 6.8;
  const INNER_RADIUS = OUTER_RADIUS - 1.3;
  const CENTER = 10;

  const ratio = $derived(Number.isFinite(value) ? Math.min(1, Math.max(0, value)) : 0);
  const percent = $derived(Math.round(ratio * 100));
  const isFull = $derived(ratio >= 0.999);
  const hasWedge = $derived(ratio > 0 && !isFull);

  const wedgePath = $derived.by(() => {
    if (!hasWedge) return '';
    const angle = ratio * Math.PI * 2 - Math.PI / 2;
    const x = CENTER + INNER_RADIUS * Math.cos(angle);
    const y = CENTER + INNER_RADIUS * Math.sin(angle);
    const largeArc = ratio > 0.5 ? 1 : 0;
    return `M ${CENTER} ${CENTER} L ${CENTER} ${CENTER - INNER_RADIUS} A ${INNER_RADIUS} ${INNER_RADIUS} 0 ${largeArc} 1 ${x.toFixed(2)} ${y.toFixed(2)} Z`;
  });
</script>

<svg
  class={`progress-pie ${className}`.trim()}
  width={size}
  height={size}
  viewBox="0 0 20 20"
  role={label ? 'img' : undefined}
  aria-label={label}
  aria-hidden={label ? undefined : 'true'}
  data-progress={percent}
>
  <circle
    cx={CENTER}
    cy={CENTER}
    r={OUTER_RADIUS}
    fill="none"
    stroke="var(--accent)"
    stroke-width="1.5"
  />
  {#if isFull}
    <circle cx={CENTER} cy={CENTER} r={INNER_RADIUS} fill="var(--accent)" data-pie-part="full" />
  {:else if hasWedge}
    <path d={wedgePath} fill="var(--accent)" data-pie-part="wedge" />
  {/if}
</svg>

<style>
  .progress-pie {
    display: inline-block;
    flex: none;
    vertical-align: middle;
  }
</style>
