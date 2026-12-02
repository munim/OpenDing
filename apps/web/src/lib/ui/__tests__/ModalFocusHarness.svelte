<script lang="ts">
  import Modal from '../Modal.svelte';

  let outerOpen = $state(false);
  let innerOpen = $state(false);
</script>

<button type="button" onclick={() => (outerOpen = true)}>Open outer</button>
<Modal bind:open={outerOpen} label="Outer">
  <button type="button" onclick={() => (innerOpen = true)}>Open inner</button>
  <Modal bind:open={innerOpen} label="Inner">
    <button type="button">Inner first</button>
    <button type="button">Inner last</button>
  </Modal>
</Modal>
