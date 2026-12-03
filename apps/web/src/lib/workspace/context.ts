import { createContext } from 'svelte';
import { ModalStore } from './modalStore.svelte';
import { WorkspaceStore } from './workspaceStore.svelte';

export interface WorkspaceContext {
  readonly workspace: WorkspaceStore;
  readonly modals: ModalStore;
}

/** Create one pair of stores per workspace shell, not a module-global instance. */
export function createWorkspaceContext(): WorkspaceContext {
  return { workspace: new WorkspaceStore(), modals: new ModalStore() };
}

export const [getWorkspaceContext, setWorkspaceContext] = createContext<WorkspaceContext>();
