/**
 * Typed Tauri IPC EngineClient stub ready for M3-1 desktop bridge integration.
 */

import type {
  DispatchOptions,
  DispatchResult,
  DomainAction,
  EngineClient,
  EngineEvent,
  EngineInitConfig,
  ImportSummary,
  QuickEntryParsed,
  ViewQuery,
  ViewSnapshot,
} from './client';

export class TauriEngineClient implements EngineClient {
  private readonly listeners = new Set<(event: EngineEvent) => void>();

  async init(_config?: EngineInitConfig): Promise<void> {
    throw new Error('TauriEngineClient IPC bridge is scheduled for M3-1');
  }

  async dispatch(_action: DomainAction, _options?: DispatchOptions): Promise<DispatchResult> {
    throw new Error('TauriEngineClient IPC bridge is scheduled for M3-1');
  }

  async queryView(_view: ViewQuery): Promise<ViewSnapshot> {
    throw new Error('TauriEngineClient IPC bridge is scheduled for M3-1');
  }

  subscribe(listener: (event: EngineEvent) => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  async exportJson(): Promise<string> {
    throw new Error('TauriEngineClient IPC bridge is scheduled for M3-1');
  }

  async importJson(_payload: string): Promise<ImportSummary> {
    throw new Error('TauriEngineClient IPC bridge is scheduled for M3-1');
  }

  async parseQuickEntry(_input: string, _todayIso?: string): Promise<QuickEntryParsed> {
    throw new Error('TauriEngineClient IPC bridge is scheduled for M3-1');
  }

  getUserId(): string {
    return '';
  }

  async close(): Promise<void> {
    this.listeners.clear();
  }
}
