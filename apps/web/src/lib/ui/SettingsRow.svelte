<script lang="ts">
  import type { Snippet } from 'svelte';

  interface Props {
    label: string;
    description?: string;
    /** Match the id of a labelable element in the control snippet, if present. */
    controlId?: string;
    control: Snippet;
  }

  let { label, description, controlId, control }: Props = $props();
</script>

<div class="row">
  <div class="copy">
    {#if controlId}
      <label for={controlId}>{label}</label>
    {:else}
      <span>{label}</span>
    {/if}
    {#if description}<p>{description}</p>{/if}
  </div>
  <div class="control">{@render control()}</div>
</div>

<style>
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px 16px;
  }

  .copy {
    flex: 1 1 10rem;
    overflow-wrap: anywhere;
  }

  label,
  span {
    font-weight: 600;
  }

  p {
    margin: 2px 0 0;
    color: var(--muted);
    font-size: 13px;
  }

  .control {
    max-width: 100%;
  }
</style>
