import type { DomainAction, EngineClient } from '../../lib/engine/client';
import type { ExtendedDomainAction } from './model';

export interface UndoEntry {
  label: string;
  inverseActions: ExtendedDomainAction[];
}

const MAX_UNDO_ENTRIES = 40;

export class TaskUndoStack {
  private entries: UndoEntry[] = [];

  push(entry: UndoEntry): void {
    if (entry.inverseActions.length === 0) return;
    this.entries.push(entry);
    if (this.entries.length > MAX_UNDO_ENTRIES) {
      this.entries.shift();
    }
  }

  get canUndo(): boolean {
    return this.entries.length > 0;
  }

  peek(): UndoEntry | undefined {
    return this.entries[this.entries.length - 1];
  }

  async undo(client: EngineClient): Promise<string | null> {
    const entry = this.entries.pop();
    if (!entry) return null;
    for (const action of entry.inverseActions) {
      await client.dispatch(action as DomainAction);
    }
    return entry.label;
  }

  async undoEntry(client: EngineClient, target: UndoEntry): Promise<string | null> {
    const index = this.entries.lastIndexOf(target);
    if (index === -1) return null;
    const [entry] = this.entries.splice(index, 1);
    if (!entry) return null;
    for (const action of entry.inverseActions) {
      await client.dispatch(action as DomainAction);
    }
    return entry.label;
  }

  clear(): void {
    this.entries = [];
  }
}
