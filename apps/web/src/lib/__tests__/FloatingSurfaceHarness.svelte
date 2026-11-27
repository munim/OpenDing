<script lang="ts">
  import FloatingSurface from '../ui/FloatingSurface.svelte';

  interface Props {
    initialOuterOpen?: boolean;
    initialInnerOpen?: boolean;
    forceMode?: 'auto' | 'popover' | 'sheet';
  }

  let {
    initialOuterOpen = false,
    initialInnerOpen = false,
    forceMode = 'auto',
  }: Props = $props();

  let outerOpen = $state(false);
  let innerOpen = $state(false);
  let outerAnchor = $state<HTMLButtonElement | null>(null);
  let innerAnchor = $state<HTMLButtonElement | null>(null);

  $effect.pre(() => {
    outerOpen = initialOuterOpen;
    innerOpen = initialInnerOpen;
  });
</script>

<div>
  <button type="button" data-testid="outside-btn">Outside</button>
  <button
    bind:this={outerAnchor}
    type="button"
    data-testid="open-outer"
    onclick={() => (outerOpen = true)}
  >
    Open Outer
  </button>

  <FloatingSurface
    bind:open={outerOpen}
    anchor={outerAnchor}
    label="Outer surface"
    mobileTitle="Outer Sheet"
    {forceMode}
    testId="outer-surface"
  >
    <p>Outer body</p>
    <button
      bind:this={innerAnchor}
      type="button"
      data-testid="open-inner"
      onclick={() => (innerOpen = true)}
    >
      Open Inner
    </button>
  </FloatingSurface>

  <FloatingSurface
    bind:open={innerOpen}
    anchor={innerAnchor}
    label="Inner surface"
    mobileTitle="Inner Sheet"
    {forceMode}
    testId="inner-surface"
  >
    <p>Inner body</p>
  </FloatingSurface>
</div>
