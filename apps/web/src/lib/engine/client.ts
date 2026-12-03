/**
 * Runtime-agnostic OpenDing engine contract and domain types.
 *
 * Shared by the WebAssembly + IndexedDB adapter (browser) and the Tauri IPC
 * adapter (desktop, M3-1).
 */

export type ProcessingState = 'inbox' | 'processed';

export type TaskParent =
  | { area: string }
  | {
      project: {
        project_id: string;
        heading_id: string | null;
      };
    };

export type LifecycleState =
  | { status: 'open' }
  | { status: 'completed'; at: number }
  | { status: 'canceled'; at: number };

export type PlanningBucket = 'active' | { scheduled: string } | 'someday';

export type FieldPatch<T> = 'unchanged' | { set: T } | 'clear';

export type ActorType = 'human' | 'agent' | 'integration';

export type TagTarget = { task: string } | { project: string } | { area: string };

export type PurgeTarget = { task: string } | { project: string } | { heading: string };

export type OrderContext =
  | 'inbox'
  | { area: string }
  | { project: string }
  | { heading: string }
  | { checklist: string }
  | 'tags'
  | { personal_today: string };

export interface OccurrenceMeta {
  template_id: string;
  occurrence_date: string;
}

export interface Task {
  id: string;
  title: string;
  notes: string;
  processing: ProcessingState;
  parent: TaskParent | null;
  deadline: string | null;
  effort_minutes: number | null;
  lifecycle: LifecycleState;
  logged_at: number | null;
  trashed_at: number | null;
  assignee_id: string | null;
  created_by: string;
  updated_by: string;
  completed_by: string | null;
  repeat_occurrence: OccurrenceMeta | null;
  source_url: string | null;
  tag_ids: string[];
  created_at: number;
  updated_at: number;
}

export interface UserTaskPlan {
  user_id: string;
  task_id: string;
  planning: PlanningBucket;
  evening_intent: boolean;
  today_order: string | null;
  updated_at: number;
}

export interface Project {
  id: string;
  title: string;
  notes: string;
  area_id: string | null;
  planning: PlanningBucket;
  deadline: string | null;
  evening_intent: boolean;
  lifecycle: LifecycleState;
  logged_at: number | null;
  trashed_at: number | null;
  tag_ids: string[];
  created_by: string;
  updated_by: string;
  created_at: number;
  updated_at: number;
}

export interface Area {
  id: string;
  name: string;
  tag_ids: string[];
  created_by: string;
  updated_by: string;
  created_at: number;
  updated_at: number;
}

export interface HeadingRecord {
  id: string;
  project_id: string;
  title: string;
  archived_at: number | null;
  trashed_at: number | null;
  created_at: number;
  updated_at: number;
}

export interface HeadingTrashLinkRecord {
  heading_id: string;
  task_ids: string[];
}

export interface OrderEntry {
  context: OrderContext;
  item_id: string;
  position: string;
  updated_at: number;
}

export interface Snapshot {
  tasks: Task[];
  user_task_plans: UserTaskPlan[];
  projects: Project[];
  areas: Area[];
  headings: Array<Record<string, unknown>>;
  checklist_items: Array<Record<string, unknown>>;
  tags: Array<Record<string, unknown>>;
  reminders: Array<Record<string, unknown>>;
  repeat_templates: Array<Record<string, unknown>>;
  order_entries: OrderEntry[];
  external_refs: Array<Record<string, unknown>>;
  share_grants: Array<Record<string, unknown>>;
  heading_trash_links?: Record<string, string[]>;
}

/** Tag field clock shared with the v1 sync snapshot response. */
export interface TagFieldStamp {
  timestamp_ms: number;
  logical: number;
  node_id: number;
  actor_id: string;
  op_id: string;
}

export interface TagSyncMetadata {
  owner_id: string;
  deletion_clocks: Record<string, TagFieldStamp>;
  parent_clocks: Record<string, TagFieldStamp>;
  parent_sources: Record<string, string | null>;
}

/** Internal WASM/IndexedDB state, not the user-facing backup format. */
export interface StoredSnapshot extends Snapshot {
  tag_state_v1?: TagSyncMetadata | null;
}

/** Internal snapshot installation request. Never written to IndexedDB or exported. */
export interface SyncSnapshotInstall extends StoredSnapshot {
  sync_replay_v1: { pending: OpLogEntry[]; today: string };
}

export function publicSnapshot(snapshot: StoredSnapshot): Snapshot {
  if (!('tag_state_v1' in snapshot)) return snapshot;
  const { tag_state_v1: _tagState, ...plain } = snapshot;
  return plain;
}

export function createEmptySnapshot(): Snapshot {
  return {
    tasks: [],
    user_task_plans: [],
    projects: [],
    areas: [],
    headings: [],
    checklist_items: [],
    tags: [],
    reminders: [],
    repeat_templates: [],
    order_entries: [],
    external_refs: [],
    share_grants: [],
    heading_trash_links: {},
  };
}

export interface ActionMetadata {
  op_id: string;
  actor_id: string;
  actor_type: ActorType;
  timestamp_ms: number;
}

export interface ActorCapabilities {
  allow_permanent_purge: boolean;
}

export type DomainAction =
  | {
      type: 'create_task';
      task_id: string;
      title: string;
      notes: string;
      processing: ProcessingState;
      parent: TaskParent | null;
      deadline: string | null;
      effort_minutes: number | null;
      assignee_id: string | null;
      source_url: string | null;
      tag_ids: string[];
    }
  | {
      type: 'update_task_content';
      task_id: string;
      title: string | null;
      notes: string | null;
      assignee_id: FieldPatch<string>;
      source_url: FieldPatch<string>;
    }
  | {
      type: 'assign_personal_plan';
      user_id: string;
      task_id: string;
      planning: PlanningBucket;
      evening_intent: boolean;
      today_order: FieldPatch<string>;
    }
  | {
      type: 'assign_deadline';
      task_id: string;
      deadline: string | null;
    }
  | {
      type: 'set_effort';
      task_id: string;
      effort_minutes: number | null;
    }
  | {
      type: 'move_task';
      task_id: string;
      parent: TaskParent | null;
      processing: ProcessingState;
    }
  | {
      type: 'complete_task';
      task_id: string;
      completed_by: string;
    }
  | {
      type: 'cancel_task';
      task_id: string;
    }
  | {
      type: 'reopen_task';
      task_id: string;
    }
  | {
      type: 'log_completed';
      task_ids: string[];
      project_ids: string[];
    }
  | {
      type: 'trash_task';
      task_id: string;
    }
  | {
      type: 'restore_task';
      task_id: string;
    }
  | {
      type: 'purge_trashed';
      target: PurgeTarget;
    }
  | {
      type: 'convert_task_to_project';
      task_id: string;
      new_project_id: string;
      area_id: string | null;
    }
  | {
      type: 'create_project';
      project_id: string;
      title: string;
      notes: string;
      area_id: string | null;
      planning: PlanningBucket;
      deadline: string | null;
      tag_ids: string[];
    }
  | {
      type: 'update_project';
      project_id: string;
      title: string | null;
      notes: string | null;
      area_id: FieldPatch<string>;
      planning: PlanningBucket | null;
      deadline: FieldPatch<string>;
      evening_intent: boolean | null;
    }
  | {
      type: 'complete_project';
      project_id: string;
    }
  | {
      type: 'create_area';
      area_id: string;
      name: string;
      tag_ids: string[];
    }
  | {
      type: 'update_area';
      area_id: string;
      name: string;
    }
  | {
      type: 'create_heading';
      heading_id: string;
      project_id: string;
      title: string;
    }
  | {
      type: 'rename_heading';
      heading_id: string;
      title: string;
    }
  | {
      type: 'archive_heading';
      heading_id: string;
    }
  | {
      type: 'unarchive_heading';
      heading_id: string;
    }
  | {
      type: 'trash_heading';
      heading_id: string;
      trash_open_tasks: boolean;
    }
  | {
      type: 'restore_heading';
      heading_id: string;
    }
  | {
      type: 'upsert_checklist_item';
      item_id: string;
      task_id: string;
      text: string;
      completed: boolean;
    }
  | {
      type: 'toggle_checklist_item';
      item_id: string;
      completed: boolean;
    }
  | {
      type: 'delete_checklist_item';
      item_id: string;
    }
  | {
      type: 'upsert_tag';
      tag_id: string;
      name: string;
      parent_id: string | null;
      shortcut_slot: number | null;
    }
  | {
      type: 'delete_tag';
      tag_id: string;
    }
  | {
      type: 'set_item_tags';
      target: TagTarget;
      tag_ids: string[];
    }
  | {
      type: 'reorder_item';
      context: OrderContext;
      item_id: string;
      position: string;
    }
  | {
      type: 'upsert_reminder';
      reminder_id: string;
      task_id: string;
      time: string;
      timezone: string;
    }
  | {
      type: 'dismiss_reminder';
      reminder_id: string;
    }
  | {
      type: 'snooze_reminder';
      reminder_id: string;
      until: number;
    }
  | {
      type: 'upsert_repeat_template';
      template_id: string;
      target_kind: 'task' | 'project';
      title: string;
      notes: string;
      parent: TaskParent | null;
      mode: 'fixed_schedule' | 'after_completion';
      cadence: Record<string, unknown>;
      deadline_offset_days: number | null;
      reminder_time: string | null;
      end_date: string | null;
    }
  | {
      type: 'pause_repeat_template';
      template_id: string;
      paused: boolean;
    }
  | {
      type: 'stop_repeat_template';
      template_id: string;
    }
  | {
      type: 'upsert_external_ref';
      external_ref_id: string;
      task_id: string;
      provider: string;
      external_id: string;
      external_url: string;
      remote_status: string | null;
      sync_mode: 'link_only' | 'two_way_complete';
    };

export interface OpLogEntry {
  meta: ActionMetadata;
  action: DomainAction;
  synced: boolean;
}

export interface EntityRecord {
  kind: string;
  id: string;
  data: Record<string, unknown>;
}

export interface EntityKey {
  kind: string;
  id: string;
}

export interface UserPlanKey {
  user_id: string;
  task_id: string;
}

export interface OrderContextRecord {
  context_key: string;
  context: OrderContext;
  entries: OrderEntry[];
}

export interface EntityDeltas {
  upserted_entities: EntityRecord[];
  deleted_entities: EntityKey[];
  upserted_user_plans: UserTaskPlan[];
  deleted_user_plans: UserPlanKey[];
  upserted_orders: OrderContextRecord[];
  deleted_order_keys: string[];
  upserted_heading_trash_links?: HeadingTrashLinkRecord[];
  deleted_heading_trash_link_ids?: string[];
  tag_state_v1?: TagSyncMetadata;
}

export interface DispatchResult {
  op: OpLogEntry;
  affected_ids: string[];
  snapshot_json: string;
  entity_deltas: EntityDeltas;
}

export type ViewKind =
  | 'inbox'
  | 'today'
  | 'upcoming'
  | 'anytime'
  | 'someday'
  | 'logbook'
  | 'trash'
  | 'all';

export interface ViewQuery {
  view: ViewKind;
  today?: string;
  user_id?: string;
}

export interface ViewCounts {
  inbox: number;
  today: number;
  upcoming: number;
  anytime: number;
  someday: number;
  logbook: number;
  trash: number;
}

export interface ViewSnapshot {
  view: ViewKind;
  tasks: Task[];
  user_task_plans: UserTaskPlan[];
  projects: Project[];
  areas: Area[];
  counts: ViewCounts;
}

export interface ImportSummary {
  tasks: number;
  user_task_plans: number;
  projects: number;
  areas: number;
  headings: number;
  checklist_items: number;
  tags: number;
  reminders: number;
  repeat_templates: number;
  order_entries: number;
  external_refs: number;
  share_grants: number;
}

export interface QuickEntryParsed {
  title: string;
  tags: string[];
  deadline: string | null;
  effort_minutes: number | null;
  planning: PlanningBucket | null;
  evening_intent: boolean;
}

export interface EngineInitConfig {
  /** Override IndexedDB database name (defaults to `opending_v1`). */
  dbName?: string;
  /** Optional explicit user/actor UUID for single-user or multi-user attribution. */
  userId?: string;
  /** Optional actor type (defaults to `'human'`). */
  actorType?: ActorType;
  /** Optional read-only IndexedDB preview, delivered before the browser engine is ready. */
  onHydratedSnapshot?: (snapshot: Snapshot, userId: string) => void;
}

export interface DispatchOptions {
  opId?: string;
  actorId?: string;
  actorType?: ActorType;
  timestampMs?: number;
  capabilities?: ActorCapabilities;
  today?: string;
}

export type EngineEvent =
  | { type: 'initialized' }
  // Only adapters with complete, ordered deltas advertise them here. The dispatch
  // result alone is not a promise that an adapter can update a read model in place.
  | { type: 'mutation_committed'; result: DispatchResult; deltas?: EntityDeltas; revision?: number }
  | { type: 'snapshot_imported'; summary: ImportSummary };

export interface EngineClient {
  init(config?: EngineInitConfig): Promise<void>;
  dispatch(action: DomainAction, options?: DispatchOptions): Promise<DispatchResult>;
  queryView(view: ViewQuery): Promise<ViewSnapshot>;
  subscribe(listener: (event: EngineEvent) => void): () => void;
  exportJson(): Promise<string>;
  importJson(payload: string): Promise<ImportSummary>;
  /** Atomically transform the latest durable snapshot. The transform can be retried on conflict. */
  transformSnapshotJson?(transform: (payload: string) => string): Promise<ImportSummary>;
  parseQuickEntry(input: string, todayIso?: string): Promise<QuickEntryParsed>;
  getUserId(): string;
  close(): Promise<void>;
}

/** Formats local wall-clock calendar date as `YYYY-MM-DD` (never UTC timestamp). */
export function localTodayIso(now: Date = new Date()): string {
  const year = now.getFullYear().toString().padStart(4, '0');
  const month = (now.getMonth() + 1).toString().padStart(2, '0');
  const day = now.getDate().toString().padStart(2, '0');
  return `${year}-${month}-${day}`;
}
