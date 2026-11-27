<script lang="ts">
  import { toast } from './toastStore.svelte';

  function handleAction(): void {
    const action = toast.current?.action;
    toast.dismiss();
    action?.onClick();
  }
</script>

{#if toast.current}
  <div class="toast" role="status" aria-live="polite" data-testid="toast">
    <span>{toast.current.text}</span>
    {#if toast.current.action}
      <button type="button" class="toast-action" onclick={handleAction}>
        {toast.current.action.label}
      </button>
    {/if}
  </div>
{/if}
