export { SharingApiClient, type SharingApiClientOptions } from './api';
export { default as AssigneePicker } from './AssigneePicker.svelte';
export { default as InviteAcceptView } from './InviteAcceptView.svelte';
export { default as ShareSheet } from './ShareSheet.svelte';
export {
  shareResourceKey,
  sharingStore,
  SharingStore,
  type TaskSharingState,
  type UserDirectoryEntry,
} from './sharingStore.svelte';
export {
  extractShareScopeTarget,
  formatMemberDisplayName,
  formatMemberHandle,
  parseInviteTokenFromPath,
  SharingApiError,
  type ChangeRoleRequest,
  type CreateInviteInput,
  type CreateInviteResult,
  type ListMembersResponse,
  type MemberInfo,
  type RemoveMemberResponse,
  type ResourceType,
  type ScopeRevokedEvent,
  type ShareGrant,
  type ShareGrantResponse,
  type ShareInvite,
  type ShareRole,
  type ShareScope,
} from './types';
