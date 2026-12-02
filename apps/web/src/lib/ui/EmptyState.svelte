<script lang="ts">
  import type { Snippet } from 'svelte';
  import Icon from '../icons/Icon.svelte';
  import type { IconName } from '../icons/icons';

  interface Props {
    icon: IconName;
    title: string;
    hint: string;
    action?: Snippet;
  }

  let { icon, title, hint, action }: Props = $props();
</script>

<div class="empty-state">
  <Icon name={icon} size={28} />
  <div>
    <h2>{title}</h2>
    <p>{hint}</p>
  </div>
  {@render action?.()}
</div>

<style>
  .empty-state {
    display: grid;
    justify-items: center;
    gap: 12px;
    padding: 24px 16px;
    text-align: center;
    color: var(--muted);
  }

  h2 {
    margin: 0;
    color: var(--ink);
    font-size: 16px;
    font-weight: 600;
  }

  p {
    max-width: 42ch;
    margin: 4px 0 0;
    font-size: 13px;
  }
</style>
