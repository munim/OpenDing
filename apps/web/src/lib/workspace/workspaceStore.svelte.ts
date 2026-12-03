import {
  createEmptySnapshot,
  localTodayIso,
  type EngineClient,
  type EngineEvent,
  type Snapshot,
  type UserTaskPlan,
  type ViewCounts,
} from '../engine/client';
import { WorkspaceIndex, type WorkspaceSnapshot } from './workspaceIndex.svelte';

export type { WorkspaceSnapshot } from './workspaceIndex.svelte';

const emptyCounts: Readonly<ViewCounts> = {
  inbox: 0,
  today: 0,
  upcoming: 0,
  anytime: 0,
  someday: 0,
  logbook: 0,
  trash: 0,
};

interface EngineConnection {
  client: EngineClient;
  generation: number;
  revision?: number;
  counted?: { generation: number; today: string };
  needsSnapshot: boolean;
  pending: Promise<void> | null;
  unsubscribe?: () => void;
}

/** Owns the engine's read model, not routing, viewport, or auth/sync policy. */
export class WorkspaceStore {
  #indexed = $state.raw(new WorkspaceIndex(createEmptySnapshot()));
  #engineCounts = $state.raw<Readonly<ViewCounts>>(emptyCounts);
  #engineClient = $state.raw<EngineClient | null>(null);
  #initialHydrated = $state(false);
  #engineError = $state<string | null>(null);
  #engineUserId = $state('');
  #authUserId = $state<string | null>(null);
  #connection: EngineConnection | null = null;

  get snapshot(): WorkspaceSnapshot {
    return this.#indexed.snapshot;
  }

  get planByTask(): ReadonlyMap<string, UserTaskPlan> {
    return this.#indexed.plansFor(this.activeUserId);
  }

  get engineCounts(): Readonly<ViewCounts> {
    return this.#engineCounts;
  }

  get engineClient(): EngineClient | null {
    return this.#engineClient;
  }

  get engineReady(): boolean {
    return this.#engineClient !== null;
  }

  get engineError(): string | null {
    return this.#engineError;
  }

  get initialHydrated(): boolean {
    return this.#initialHydrated;
  }

  get engineUserId(): string {
    return this.#engineUserId;
  }

  get activeUserId(): string {
    return this.#authUserId || this.#engineUserId;
  }

  /** Apply the browser's read-only preview before attaching the initialized engine. */
  hydratePreview(snapshot: Snapshot, userId: string): void {
    if (this.#connection) return;
    this.#indexed = new WorkspaceIndex(snapshot);
    this.#engineUserId = userId;
    this.#initialHydrated = true;
  }

  /** The shell owns engine creation/closure; the store owns its snapshot subscription. */
  onEngineReady(client: EngineClient, previewInvalidated = false): Promise<void> {
    if (this.#connection?.client === client) return this.refreshSnapshot();
    if (this.#connection) this.detachEngine();
    this.#engineUserId = client.getUserId();
    const connection: EngineConnection = {
      client, generation: 0, pending: null, needsSnapshot: previewInvalidated || !this.#initialHydrated,
    };
    this.#connection = connection;
    connection.unsubscribe = client.subscribe((event) => this.#onEngineEvent(connection, event));
    return this.refreshSnapshot();
  }

  /** Pass the effective auth identity (including a retained expired session), or null for local. */
  onAuthUserChanged(userId: string | null): Promise<void> {
    const previous = this.activeUserId;
    this.#authUserId = userId;
    const connection = this.#connection;
    if (!connection || this.activeUserId === previous) return Promise.resolve();
    this.#invalidateRead(connection, true);
    return this.refreshSnapshot();
  }

  /** Mutation callbacks join the event's refresh rather than invalidating its read. */
  refreshSnapshot(): Promise<void> {
    const connection = this.#connection;
    if (!connection) return Promise.resolve();
    if (connection.pending) return connection.pending;
    if (connection.revision !== undefined && connection.counted?.generation === connection.generation &&
      connection.counted.today === localTodayIso() && this.#engineError === null) return Promise.resolve();
    return (connection.pending = Promise.resolve().then(() => this.#drainRefreshes(connection)));
  }

  setEngineError(error: unknown): void {
    this.#engineError = error instanceof Error ? error.message : String(error);
  }

  detachEngine(): void {
    const connection = this.#connection;
    this.#connection = null;
    connection?.unsubscribe?.();
    this.#engineClient = null;
    this.#engineUserId = '';
    this.#initialHydrated = false;
    this.#engineError = null;
    this.#engineCounts = emptyCounts;
    this.#indexed = new WorkspaceIndex(createEmptySnapshot());
  }

  #onEngineEvent(connection: EngineConnection, event: EngineEvent): void {
    if (this.#connection !== connection) return;
    // Only a contiguous committed delta can advance this baseline. Every replacement
    // (including resync and tab reload) invalidates any pending full or counts read.
    const patched = !connection.needsSnapshot && event.type === 'mutation_committed' &&
      (connection.revision === undefined || event.revision === connection.revision + 1) &&
      this.#indexed.apply(event.deltas);
    if (patched && event.type === 'mutation_committed') connection.revision = event.revision;
    // The delta is visible synchronously, before dispatch resolves to legacy callbacks.
    this.#invalidateRead(connection, !patched);
    void this.refreshSnapshot().catch(() => {
      // Refresh errors are already exposed through engineError.
    });
  }

  #invalidateRead(connection: EngineConnection, full: boolean): void {
    connection.generation += 1;
    if (full) {
      connection.needsSnapshot = true;
      connection.revision = undefined;
    }
  }

  async #drainRefreshes(connection: EngineConnection): Promise<void> {
    const { client } = connection;
    try {
      while (this.#connection === connection) {
        const generation = connection.generation;
        const today = localTodayIso();
        const [view, exported] = await Promise.allSettled([
          // Counts don't depend on the queried view. Avoid materializing the full task list.
          client.queryView({ view: 'trash', today, user_id: this.activeUserId || undefined }),
          connection.needsSnapshot ? client.exportJson() : null,
        ]);
        if (this.#connection !== connection) return;
        if (generation !== connection.generation) continue;
        if (view.status === 'rejected') throw view.reason;
        if (exported.status === 'rejected') throw exported.reason;

        if (exported.value !== null) {
          this.#indexed = new WorkspaceIndex(JSON.parse(exported.value) as Snapshot);
          connection.needsSnapshot = false;
        }
        connection.counted = { generation, today };
        this.#engineCounts = view.value.counts;
        this.#initialHydrated = true;
        this.#engineError = null;
        this.#engineClient = client;
        return;
      }
    } catch (error) {
      this.setEngineError(error);
      throw error;
    } finally {
      connection.pending = null;
    }
  }
}
