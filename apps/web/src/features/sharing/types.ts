/**
 * Typed DTOs for OpenDing container sharing, invites, and RBAC membership.
 *
 * Matches `crates/opending-server/src/sharing/{routes,service}.rs` and
 * `crates/opending-core/src/model/sharing.rs` byte-for-byte.
 */

export type ResourceType = 'area' | 'project';

export type ShareRole = 'owner' | 'editor' | 'viewer';

export type ShareScope = { area: string } | { project: string };

export interface ShareGrant {
  scope: ShareScope;
  user_id: string;
  role: ShareRole;
  granted_by: string;
  created_at: number;
  updated_at: number;
}

export interface MemberInfo {
  user_id: string;
  email: string | null;
  username: string | null;
  display_name: string | null;
  role: ShareRole;
  inherited_from_area: string | null;
  granted_by: string;
  created_at: number;
  updated_at: number;
}

export interface ListMembersResponse {
  members: MemberInfo[];
}

export interface CreateInviteInput {
  role: ShareRole;
  email?: string | null;
  username?: string | null;
  max_uses?: number | null;
  expires_in_secs?: number | null;
  expires_at?: number | null;
}

export interface ShareInvite {
  id: string;
  scope: ShareScope;
  role: ShareRole;
  token_hash: string;
  created_by: string;
  max_uses: number | null;
  use_count: number;
  expires_at: number | null;
  revoked_at: number | null;
  created_at: number;
}

export type CreateInviteResult =
  | {
      kind: 'direct_grant';
      grant: ShareGrant;
    }
  | {
      kind: 'token_invite';
      invite: ShareInvite;
      token: string;
    };

export interface ChangeRoleRequest {
  role: ShareRole;
}

export interface ShareGrantResponse {
  grant: ShareGrant;
}

export interface ScopeRevokedEvent {
  user_id: string;
  resource_type: ResourceType;
  resource_id: string;
}

export interface RemoveMemberResponse {
  revoked: ScopeRevokedEvent[];
}

export class SharingApiError extends Error {
  readonly status: number;
  readonly code: string;

  constructor(status: number, code: string, message: string) {
    super(message);
    this.name = 'SharingApiError';
    this.status = status;
    this.code = code;
  }
}

export function extractShareScopeTarget(scope: ShareScope): {
  resourceType: ResourceType;
  resourceId: string;
} {
  if ('area' in scope) {
    return { resourceType: 'area', resourceId: scope.area };
  }
  return { resourceType: 'project', resourceId: scope.project };
}

export function parseInviteTokenFromPath(pathname: string): string | null {
  const match = /^\/invite\/([^/?#]+)\/?$/.exec(pathname.trim());
  if (!match || !match[1]) return null;
  try {
    return decodeURIComponent(match[1]);
  } catch {
    return match[1];
  }
}

export function formatMemberHandle(member: Pick<MemberInfo, 'username' | 'display_name' | 'email' | 'user_id'>): string {
  if (member.username) return `@${member.username}`;
  if (member.display_name) return `@${member.display_name}`;
  if (member.email) return `@${member.email.split('@')[0]}`;
  return `@${member.user_id.slice(0, 6)}`;
}

export function formatMemberDisplayName(
  member: Pick<MemberInfo, 'display_name' | 'username' | 'email' | 'user_id'>,
): string {
  return member.display_name || member.username || member.email || member.user_id.slice(0, 8);
}
