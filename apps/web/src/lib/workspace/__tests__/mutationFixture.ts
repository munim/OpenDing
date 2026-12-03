import { vi } from 'vitest';
import { AuthStore } from '../../../features/auth/authStore.svelte';
import { createSelectionStore } from '../../../features/batch-dock/selectionStore.svelte';
import { SharingStore } from '../../../features/sharing/sharingStore.svelte';
import type { WorkspaceMutationOptions } from '../taskMutations';

export const today = '2026-12-02';

export function mutationFixture() {
  const state: { -readonly [K in keyof WorkspaceMutationOptions['state']]: WorkspaceMutationOptions['state'][K] } = {
    route: { kind: 'inbox' },
    todayIso: today,
    logMode: 'immediate',
    editingTaskId: null,
    mobileSelectedIds: [],
    capturePreset: 'inbox',
    overdueStyle: 'checkbox',
  };
  return {
    state,
    sharing: new SharingStore({ auth: new AuthStore() }),
    selection: createSelectionStore(),
    notify: vi.fn<WorkspaceMutationOptions['notify']>(),
    getAuthUserId: vi.fn<WorkspaceMutationOptions['getAuthUserId']>(),
    getActiveDragIds: vi.fn<WorkspaceMutationOptions['getActiveDragIds']>(() => []),
    resolveRowDropOrder: vi.fn<WorkspaceMutationOptions['resolveRowDropOrder']>(() => []),
    resolveTaskRepeatTemplate: vi.fn<WorkspaceMutationOptions['resolveTaskRepeatTemplate']>(),
    rememberRepeatTemplate: vi.fn(),
    recordProcessedInboxItem: vi.fn(),
    cancelEditingTask: vi.fn(() => { state.editingTaskId = null; }),
    exitMobileSelectMode: vi.fn(() => { state.mobileSelectedIds = []; }),
    requestProjectAddHeading: vi.fn(),
    navigateTo: vi.fn(),
    openProject: vi.fn(),
    openArea: vi.fn(),
    openInbox: vi.fn(),
    resetCapturePreset: vi.fn(() => { state.capturePreset = 'inbox'; }),
  } satisfies WorkspaceMutationOptions;
}
