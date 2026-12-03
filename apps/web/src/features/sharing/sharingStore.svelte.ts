import { SvelteSet } from 'svelte/reactivity';
import type { Project, Task } from '../../lib/engine/client';
import type { FetchLike } from '../auth/api';
import { authStore, type AuthStore } from '../auth/authStore.svelte';
import { SharingApiClient } from './api';
import {
  extractShareScopeTarget,
  formatMemberDisplayName,
  formatMemberHandle,
  type CreateInviteInput,
  type CreateInviteResult,
  type MemberInfo,
  type RemoveMemberResponse,
  type ResourceType,
  type ShareGrant,
  type ShareRole,
} from './types';

const ROLE_RANK: Record<ShareRole, number> = {
  viewer: 1,
  editor: 2,
  owner: 3,
};

export interface UserDirectoryEntry {
  id: string;
  displayName: string;
  username: string | null;
  email: string | null;
}

export interface TaskSharingState {
  isShared: boolean;
  role: ShareRole | null;
  readOnly: boolean;
  members: MemberInfo[];
  resourceType: ResourceType | null;
  resourceId: string | null;
}

export function shareResourceKey(resourceType: ResourceType, resourceId: string): string {
  return `${resourceType}:${resourceId}`;
}

function mergeMembers(primary: readonly MemberInfo[], inherited: readonly MemberInfo[]): MemberInfo[] {
  const byUser: Record<string, MemberInfo> = {};
  for (const m of inherited) {
    byUser[m.user_id] = m;
  }
  for (const m of primary) {
    const prev = byUser[m.user_id];
    if (!prev || ROLE_RANK[m.role] >= ROLE_RANK[prev.role]) {
      byUser[m.user_id] = m;
    }
  }
  return Object.values(byUser).sort((a, b) => {
    const rankDiff = ROLE_RANK[b.role] - ROLE_RANK[a.role];
    if (rankDiff !== 0) return rankDiff;
    return formatMemberDisplayName(a).localeCompare(formatMemberDisplayName(b));
  });
}

function membersIndicateShared(members: readonly MemberInfo[]): boolean {
  if (members.length > 1) return true;
  if (members.length === 1 && members[0]!.role !== 'owner') return true;
  return false;
}

export class SharingStore {
  membersByKey = $state<Record<string, MemberInfo[]>>({});
  loadingKeys = $state<Record<string, boolean>>({});
  userDirectory = $state<Record<string, UserDirectoryEntry>>({});

  private api: SharingApiClient;
  private getBaseUrl: () => string;

  constructor(options: { auth?: AuthStore; getBaseUrl?: () => string; fetchImpl?: FetchLike } = {}) {
    const auth = options.auth ?? authStore;
    this.getBaseUrl = options.getBaseUrl ?? (() => auth.serverUrl);
    this.api = new SharingApiClient({
      getBaseUrl: this.getBaseUrl,
      fetchImpl: options.fetchImpl,
    });
    auth.onSessionCleared(() => {
      this.clear();
    });
  }

  configure(options: { getBaseUrl?: () => string; fetchImpl?: FetchLike }): void {
    if (options.getBaseUrl) {
      this.getBaseUrl = options.getBaseUrl;
    }
    this.api = new SharingApiClient({
      getBaseUrl: this.getBaseUrl,
      fetchImpl: options.fetchImpl,
    });
  }

  registerUser(entry: UserDirectoryEntry): void {
    this.userDirectory = {
      ...this.userDirectory,
      [entry.id]: entry,
    };
  }

  private indexMembersIntoDirectory(members: readonly MemberInfo[]): void {
    if (members.length === 0) return;
    const next = { ...this.userDirectory };
    for (const m of members) {
      next[m.user_id] = {
        id: m.user_id,
        displayName: formatMemberDisplayName(m),
        username: m.username,
        email: m.email,
      };
    }
    this.userDirectory = next;
  }

  seedMembers(resourceType: ResourceType, resourceId: string, members: MemberInfo[]): void {
    const key = shareResourceKey(resourceType, resourceId);
    this.membersByKey = {
      ...this.membersByKey,
      [key]: [...members],
    };
    this.indexMembersIntoDirectory(members);
  }

  getDirectMembers(resourceType: ResourceType, resourceId: string): MemberInfo[] {
    return this.membersByKey[shareResourceKey(resourceType, resourceId)] ?? [];
  }

  getEffectiveMembers(
    resourceType: ResourceType,
    resourceId: string,
    parentAreaId?: string | null,
  ): MemberInfo[] {
    const direct = this.getDirectMembers(resourceType, resourceId);
    if (resourceType === 'project' && parentAreaId) {
      const inherited = this.getDirectMembers('area', parentAreaId).map((m) => ({
        ...m,
        inherited_from_area: m.inherited_from_area ?? parentAreaId,
      }));
      return mergeMembers(direct, inherited);
    }
    return direct;
  }

  isShared(
    resourceType: ResourceType,
    resourceId: string,
    parentAreaId?: string | null,
  ): boolean {
    return membersIndicateShared(this.getEffectiveMembers(resourceType, resourceId, parentAreaId));
  }

  getMemberCount(
    resourceType: ResourceType,
    resourceId: string,
    parentAreaId?: string | null,
  ): number {
    const effective = this.getEffectiveMembers(resourceType, resourceId, parentAreaId);
    return membersIndicateShared(effective) ? effective.length : 0;
  }

  getSharedResourceKeys(projects: readonly Project[]): ReadonlySet<string> {
    const keys = new SvelteSet<string>();
    for (const [key, members] of Object.entries(this.membersByKey)) {
      if (membersIndicateShared(members)) {
        keys.add(key);
      }
    }
    for (const p of projects) {
      if (p.area_id && keys.has(shareResourceKey('area', p.area_id))) {
        keys.add(shareResourceKey('project', p.id));
      }
    }
    return keys;
  }

  getUserRole(
    resourceType: ResourceType,
    resourceId: string,
    currentUserId: string | null | undefined,
    parentAreaId?: string | null,
  ): ShareRole | null {
    if (!currentUserId) return null;
    const effective = this.getEffectiveMembers(resourceType, resourceId, parentAreaId);
    const match = effective.find((m) => m.user_id === currentUserId);
    return match?.role ?? null;
  }

  getTaskSharingState(
    task: Task,
    projects: readonly Project[],
    currentUserId: string | null | undefined,
  ): TaskSharingState {
    if (!task.parent) {
      return {
        isShared: false,
        role: null,
        readOnly: false,
        members: [],
        resourceType: null,
        resourceId: null,
      };
    }

    if ('project' in task.parent) {
      const projectId = task.parent.project.project_id;
      const proj = projects.find((p) => p.id === projectId);
      const members = this.getEffectiveMembers('project', projectId, proj?.area_id ?? null);
      const shared = membersIndicateShared(members);
      const role = currentUserId
        ? (members.find((m) => m.user_id === currentUserId)?.role ?? null)
        : null;
      return {
        isShared: shared,
        role,
        readOnly: role === 'viewer',
        members: shared ? members : [],
        resourceType: 'project',
        resourceId: projectId,
      };
    }

    const areaId = task.parent.area;
    const members = this.getEffectiveMembers('area', areaId);
    const shared = membersIndicateShared(members);
    const role = currentUserId
      ? (members.find((m) => m.user_id === currentUserId)?.role ?? null)
      : null;
    return {
      isShared: shared,
      role,
      readOnly: role === 'viewer',
      members: shared ? members : [],
      resourceType: 'area',
      resourceId: areaId,
    };
  }

  resolveAssigneeLabel(assigneeId: string | null | undefined, members?: readonly MemberInfo[]): string | null {
    if (!assigneeId) return null;
    const fromMembers = members?.find((m) => m.user_id === assigneeId);
    if (fromMembers) return formatMemberHandle(fromMembers);
    const dir = this.userDirectory[assigneeId];
    if (dir) {
      return dir.username ? `@${dir.username}` : `@${dir.displayName}`;
    }
    return `@${assigneeId.slice(0, 6)}`;
  }

  resolveDisplayName(userId: string | null | undefined): string | null {
    if (!userId) return null;
    const dir = this.userDirectory[userId];
    if (dir) return dir.displayName;
    return null;
  }

  async loadMembers(resourceType: ResourceType, resourceId: string): Promise<MemberInfo[]> {
    const key = shareResourceKey(resourceType, resourceId);
    this.loadingKeys = { ...this.loadingKeys, [key]: true };
    try {
      const res = await this.api.listMembers(resourceType, resourceId);
      this.membersByKey = {
        ...this.membersByKey,
        [key]: res.members,
      };
      this.indexMembersIntoDirectory(res.members);
      return res.members;
    } finally {
      this.loadingKeys = { ...this.loadingKeys, [key]: false };
    }
  }

  async createInvite(
    resourceType: ResourceType,
    resourceId: string,
    input: CreateInviteInput,
  ): Promise<CreateInviteResult> {
    const result = await this.api.createInvite(resourceType, resourceId, input);
    if (result.kind === 'direct_grant') {
      await this.loadMembers(resourceType, resourceId).catch(() => {
        // Optimistic fallback if follow-up list fails
      });
    }
    return result;
  }

  async acceptInvite(token: string): Promise<ShareGrant> {
    const res = await this.api.acceptInvite(token);
    const { resourceType, resourceId } = extractShareScopeTarget(res.grant.scope);
    await this.loadMembers(resourceType, resourceId).catch(() => {
      // Non-fatal if listMembers fails immediately after accept
    });
    return res.grant;
  }

  async changeMemberRole(
    resourceType: ResourceType,
    resourceId: string,
    userId: string,
    role: ShareRole,
  ): Promise<ShareGrant> {
    const res = await this.api.changeMemberRole(resourceType, resourceId, userId, role);
    const key = shareResourceKey(resourceType, resourceId);
    const existing = this.membersByKey[key] ?? [];
    this.membersByKey = {
      ...this.membersByKey,
      [key]: existing.map((m) =>
        m.user_id === userId ? { ...m, role: res.grant.role, updated_at: res.grant.updated_at } : m,
      ),
    };
    return res.grant;
  }

  async removeMemberOrLeave(
    resourceType: ResourceType,
    resourceId: string,
    userId: string,
  ): Promise<RemoveMemberResponse> {
    const res = await this.api.removeMemberOrLeave(resourceType, resourceId, userId);
    const key = shareResourceKey(resourceType, resourceId);
    const existing = this.membersByKey[key] ?? [];
    this.membersByKey = {
      ...this.membersByKey,
      [key]: existing.filter((m) => m.user_id !== userId),
    };
    return res;
  }

  clear(): void {
    this.membersByKey = {};
    this.loadingKeys = {};
    this.userDirectory = {};
  }
}

export const sharingStore = new SharingStore();
