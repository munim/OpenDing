<script lang="ts">
  import type { Snippet } from 'svelte';

  interface Props {
    title: string;
    description?: string;
    children: Snippet;
  }

  let { title, description, children }: Props = $props();
  const headingId = $props.id();
  const descriptionId = `${headingId}-description`;
</script>

<section aria-labelledby={headingId} aria-describedby={description ? descriptionId : undefined}>
  <header>
    <h2 id={headingId}>{title}</h2>
    {#if description}<p id={descriptionId}>{description}</p>{/if}
  </header>
  <div class="rows">{@render children()}</div>
</section>

<style>
  section {
    display: grid;
    gap: 16px;
    padding: 16px;
    border: 1px solid var(--card-border);
    border-radius: 12px;
    background: var(--card);
    color: var(--ink);
  }

  h2 {
    margin: 0;
    font-size: 16px;
    font-weight: 600;
  }

  p {
    margin: 4px 0 0;
    color: var(--muted);
    font-size: 13px;
  }

  .rows {
    display: grid;
    gap: 12px;
  }
</style>
