import { createContext } from 'svelte';
import { ModalStore } from './modalStore.svelte';
import { createTaskMutations, type TaskMutations, type WorkspaceMutationOptions } from './taskMutations';
import { WorkspaceStore } from './workspaceStore.svelte';

export interface WorkspaceContext {
  readonly workspace: WorkspaceStore;
  readonly modals: ModalStore;
  readonly mutations: TaskMutations;
}

/** Create stores and their command controller for one workspace shell. */
export function createWorkspaceContext(options: WorkspaceMutationOptions): WorkspaceContext {
  const workspace = new WorkspaceStore();
  return { workspace, modals: new ModalStore(), mutations: createTaskMutations(workspace, options) };
}

export const [getWorkspaceContext, setWorkspaceContext] = createContext<WorkspaceContext>();
