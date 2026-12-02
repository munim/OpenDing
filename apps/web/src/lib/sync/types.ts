import type {
  ActorType,
  Area,
  DomainAction,
  OrderEntry,
  Project,
  Task,
  UserTaskPlan,
} from '../engine/client';

/** Wire protocol version matching `opending_core::wire::PROTOCOL_VERSION`. */
export const PROTOCOL_VERSION = 1;

/** Maximum operations sent per `POST /api/v1/sync/push` request. */
export const MAX_CLIENT_PUSH_BATCH = 200;

/** Default page size for `GET /api/v1/sync/pull`. */
export const DEFAULT_CLIENT_PULL_LIMIT = 500;

/** Wire envelope wrapping a single idempotent `DomainAction`. */
export interface OpEnvelope {
  protocol_version: number;
  op_id: string;
  actor_id: string;
  actor_type: ActorType;
  timestamp_ms: number;
  client_seq: number;
  action: DomainAction;
}

/** Server-sequenced operation record returned by pull and live delta frames. */
export interface ServerOpRecord {
  server_seq: number;
  received_at_ms: number;
  envelope: OpEnvelope;
}

export type PushOpStatus = 'applied' | 'duplicate' | 'rejected';

export interface ApiErrorBody {
  code: string;
  message: string;
  details?: Record<string, unknown> | null;
}

export interface SyncPushAck {
  op_id: string;
  server_seq: number;
  status: PushOpStatus;
  error?: ApiErrorBody | null;
}

export interface PushRequest {
  protocol_version: number;
  device_id: string;
  ops: OpEnvelope[];
}

export interface RejectedOp {
  op_id: string;
  code: string;
  reason: string;
}

export interface PushResponse {
  protocol_version: number;
  accepted_op_ids: string[];
  duplicate_op_ids: string[];
  rejected: RejectedOp[];
  latest_seq: number;
  acks: SyncPushAck[];
  server_cursor: number;
  server_time_ms: number;
}

export type ResourceType = 'area' | 'project';

export interface RevokedScopeNotice {
  server_seq: number;
  received_at_ms: number;
  resource_type: ResourceType;
  resource_id: string;
  scope_key: string;
}

export interface PullResponse {
  protocol_version: number;
  ops: ServerOpRecord[];
  revoked_scopes: RevokedScopeNotice[];
  next_seq: number;
  next_cursor: number;
  has_more: boolean;
  latest_seq: number;
  server_time_ms: number;
}

export interface SnapshotEntities {
  tasks: Task[];
  projects: Project[];
  areas: Area[];
  headings: Array<Record<string, unknown>>;
  checklist_items: Array<Record<string, unknown>>;
  tags: Array<Record<string, unknown>>;
  reminders: Array<Record<string, unknown>>;
  repeat_templates: Array<Record<string, unknown>>;
  external_refs: Array<Record<string, unknown>>;
}

export interface SyncSnapshotResponse {
  protocol_version: number;
  entities: SnapshotEntities;
  user_task_plans: UserTaskPlan[];
  order_entries: OrderEntry[];
  shares: Array<Record<string, unknown>>;
  heading_trash_links?: Record<string, string[]>;
  latest_seq: number;
  compaction_watermark: number;
  server_time_ms: number;
}

export type PresenceEntityKind = 'task' | 'project';

/**
 * Ephemeral soft editing presence record matching
 * `opending_server::realtime::hub::EditingPresenceRecord`.
 */
export interface EditingPresenceRecord {
  entity_kind: PresenceEntityKind;
  entity_id: string;
  user_id: string;
  display_name: string;
  client_id: string;
  field?: string;
  expires_at_ms: number;
}

/**
 * Compact live delta frame matching `opending_server::realtime::hub::LiveDeltaEvent`.
 */
export type LiveDeltaEvent =
  | {
      type: 'ops_available';
      latest_seq: number;
      ops: ServerOpRecord[];
    }
  | {
      type: 'scope_revoked';
      resource_type: ResourceType;
      resource_id: string;
    }
  | {
      type: 'heartbeat';
      server_time_ms: number;
    }
  | {
      type: 'resync_required';
      reason: string;
    }
  | {
      type: 'presence_update';
      entity_kind: PresenceEntityKind;
      entity_id: string;
      editors: EditingPresenceRecord[];
      revision: number;
      server_time_ms: number;
    }
  | {
      type: 'presence_snapshot';
      entries: EditingPresenceRecord[];
      revision: number;
      server_time_ms: number;
    };

export type SyncState =
  | { kind: 'local_only' }
  | { kind: 'syncing'; pendingOps: number; lastSyncedAt: number | null }
  | { kind: 'synced'; lastSyncedAt: number }
  | { kind: 'offline'; pendingOps: number; lastSyncedAt: number | null }
  | { kind: 'auth_expired'; pendingOps: number; lastSyncedAt: number | null; message: string }
  | {
      kind: 'error';
      message: string;
      retryAt: number | null;
      pendingOps: number;
      lastSyncedAt: number | null;
    };

export type RealtimeTransportState = 'disconnected' | 'connecting' | 'websocket' | 'sse';

export interface RejectedOpRecord {
  opId: string;
  code: string;
  reason: string;
  actionType: string;
  rejectedAt: number;
}

export interface RemoteSyncConfig {
  /** Base HTTP origin (e.g. `""` for same-origin or `"https://sync.example.com"`). */
  baseUrl: string;
  /** Optional PAT / bearer token (also forwarded via `?token=` on WS/SSE). */
  accessToken?: string | null;
  /** Optional authenticated user UUID for local-to-cloud plan attribution on sign-in merge. */
  userId?: string;
  /** When true on a fresh sign-in (`cursor === 0`), re-queue local snapshot entities before reconcile. */
  mergeLocalOnSignIn?: boolean;
  /** Fetch credentials policy (defaults to `'include'` for session cookie auth). */
  credentials?: RequestCredentials;
}

export interface SyncStatusSnapshot {
  state: SyncState;
  pendingOps: number;
  lastSyncedAt: number | null;
  cursor: number;
  deviceId: string;
  transport: RealtimeTransportState;
  rejectedOps: RejectedOpRecord[];
  remoteConfigured: boolean;
  deferredRemoteCount: number;
}

export interface ScopeRevokedEvent {
  resourceType: ResourceType;
  resourceId: string;
  evictedProjectIds: string[];
}
