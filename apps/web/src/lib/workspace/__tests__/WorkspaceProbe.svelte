<script lang="ts">
  import { untrack } from 'svelte';
  import { getWorkspaceContext, setWorkspaceContext, type WorkspaceContext } from '..';

  let { stores }: { stores: WorkspaceContext } = $props();
  setWorkspaceContext(untrack(() => stores));
  const { workspace, modals, mutations } = getWorkspaceContext();
</script>

<p data-testid="workspace-probe">{workspace.snapshot.openCountByProject.get('project') ?? 0}:{modals.getModal('quick-find')?.initialQuery ?? 'closed'}:{String(mutations.canUndo)}</p>
