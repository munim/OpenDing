const CHANNEL_NAME = 'opending-workspace-sync';

type Invalidation =
  | { type: 'mutation_committed'; opId: string }
  | { type: 'snapshot_replaced' }
  | { type: 'sync_completed'; cursor: number };

export type TabMessage = Invalidation & { tabId: string; dbName: string };

/** Broadcasts only hints to re-read durable state, never state to apply. */
export class TabCoordinator {
  readonly tabId = globalThis.crypto?.randomUUID?.() ?? Math.random().toString(36).slice(2);
  private channel: BroadcastChannel | null = null;

  constructor(
    private readonly dbName: string,
    private readonly onInvalidation?: (message: TabMessage) => void,
  ) {
    if (!onInvalidation) return;
    try {
      if (typeof window !== 'undefined' && typeof window.BroadcastChannel === 'function') {
        this.channel = new window.BroadcastChannel(CHANNEL_NAME);
        this.channel.addEventListener('message', this.onMessage);
      }
    } catch {
      // Some environments expose the API but disallow opening a channel.
      this.dispose();
    }
  }

  private readonly onMessage = (event: MessageEvent<TabMessage>): void => {
    const message = event.data;
    if (this.channel && message?.dbName === this.dbName && message.tabId !== this.tabId) {
      this.onInvalidation?.(message);
    }
  };

  broadcast(message: Invalidation): void {
    try {
      this.channel?.postMessage({ ...message, tabId: this.tabId, dbName: this.dbName });
    } catch {
      // A missed advisory notification must not turn a durable write into a failure.
    }
  }

  async withLock<T>(lockName: string, fn: () => Promise<T>): Promise<T> {
    const locks = typeof navigator === 'undefined' ? undefined : navigator.locks;
    return locks ? locks.request(this.scopedLock(lockName), fn) : fn();
  }

  async withSyncLock<T>(lockName: string, fn: () => Promise<T>): Promise<T | null> {
    const locks = typeof navigator === 'undefined' ? undefined : navigator.locks;
    if (!locks) return fn();
    return locks.request(this.scopedLock(lockName), { ifAvailable: true }, (lock) =>
      lock ? fn() : null,
    );
  }

  private scopedLock(lockName: string): string {
    return `${CHANNEL_NAME}:${lockName}:${this.dbName}`;
  }

  dispose(): void {
    this.channel?.removeEventListener('message', this.onMessage);
    this.channel?.close();
    this.channel = null;
  }
}
