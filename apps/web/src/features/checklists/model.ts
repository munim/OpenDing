import type { EngineClient, OrderEntry } from '../../lib/engine/client';

export interface ChecklistItemEntity {
  id: string;
  task_id: string;
  text: string;
  completed: boolean;
  created_at: number;
  updated_at: number;
}

export type ChecklistAction =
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
      type: 'reorder_item';
      context: { checklist: string };
      item_id: string;
      position: string;
    };

export interface DispatchOutcome {
  dispatched: boolean;
  fallback: boolean;
  error?: string;
}

export function extractChecklistItems(
  raw: ReadonlyArray<Record<string, unknown>>,
): ChecklistItemEntity[] {
  const result: ChecklistItemEntity[] = [];
  for (const item of raw) {
    if (
      typeof item.id === 'string' &&
      typeof item.task_id === 'string' &&
      typeof item.text === 'string'
    ) {
      result.push({
        id: item.id,
        task_id: item.task_id,
        text: item.text,
        completed: Boolean(item.completed),
        created_at: typeof item.created_at === 'number' ? item.created_at : 0,
        updated_at: typeof item.updated_at === 'number' ? item.updated_at : 0,
      });
    }
  }
  return result;
}

export function sortChecklistItems(
  taskId: string,
  items: readonly ChecklistItemEntity[],
  orderEntries: readonly OrderEntry[] = [],
): ChecklistItemEntity[] {
  const posByItemId = new Map<string, string>();
  for (const entry of orderEntries) {
    if (
      typeof entry.context === 'object' &&
      entry.context !== null &&
      'checklist' in entry.context &&
      entry.context.checklist === taskId
    ) {
      posByItemId.set(entry.item_id, entry.position);
    }
  }

  return items
    .filter((item) => item.task_id === taskId)
    .slice()
    .sort((a, b) => {
      const posA = posByItemId.get(a.id);
      const posB = posByItemId.get(b.id);
      if (posA !== undefined && posB !== undefined && posA !== posB) {
        return posA < posB ? -1 : 1;
      }
      if (posA !== undefined && posB === undefined) return -1;
      if (posA === undefined && posB !== undefined) return 1;
      if (a.created_at !== b.created_at) return a.created_at - b.created_at;
      return a.id.localeCompare(b.id);
    });
}

/**
 * Generates deterministic, strictly ascending lexorank keys for a list of length `count`.
 */
export function buildSequenceOrderKeys(count: number): string[] {
  const keys: string[] = [];
  for (let i = 0; i < count; i += 1) {
    keys.push(String((i + 1) * 1000).padStart(8, '0'));
  }
  return keys;
}

/**
 * Splits a multi-line pasted block into cleaned checklist step strings,
 * stripping common list prefixes (`- `, `* `, `• `, `[ ] `, `[x] `, `1. `, `2) `).
 */
export function parsePastedChecklistLines(raw: string): string[] {
  if (!raw) return [];
  return raw
    .replace(/\r\n?/g, '\n')
    .split('\n')
    .map((line) =>
      line
        .trim()
        .replace(/^(?:[-*•–—]\s+)?\[(?: |x|X)\]\s*/, '')
        .replace(/^(?:[-*•–—])\s+/, '')
        .replace(/^\d+[.)]\s+/, '')
        .trim(),
    )
    .filter((line) => line.length > 0);
}

export function generateChecklistId(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  return 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, (c) => {
    const r = Math.floor(Math.random() * 16);
    const v = c === 'x' ? r : (r & 0x3) | 0x8;
    return v.toString(16);
  });
}

async function dispatchChecklistAction(
  engineClient: EngineClient | null | undefined,
  action: ChecklistAction,
): Promise<DispatchOutcome> {
  if (!engineClient) {
    return { dispatched: false, fallback: true };
  }
  try {
    await engineClient.dispatch(action);
    return { dispatched: true, fallback: false };
  } catch (err) {
    return {
      dispatched: false,
      fallback: true,
      error: err instanceof Error ? err.message : String(err),
    };
  }
}

export function dispatchUpsertChecklistItem(
  engineClient: EngineClient | null | undefined,
  params: { itemId: string; taskId: string; text: string; completed: boolean },
): Promise<DispatchOutcome> {
  return dispatchChecklistAction(engineClient, {
    type: 'upsert_checklist_item',
    item_id: params.itemId,
    task_id: params.taskId,
    text: params.text,
    completed: params.completed,
  });
}

export function dispatchToggleChecklistItem(
  engineClient: EngineClient | null | undefined,
  params: { itemId: string; completed: boolean },
): Promise<DispatchOutcome> {
  return dispatchChecklistAction(engineClient, {
    type: 'toggle_checklist_item',
    item_id: params.itemId,
    completed: params.completed,
  });
}

export function dispatchDeleteChecklistItem(
  engineClient: EngineClient | null | undefined,
  itemId: string,
): Promise<DispatchOutcome> {
  return dispatchChecklistAction(engineClient, {
    type: 'delete_checklist_item',
    item_id: itemId,
  });
}

export function dispatchReorderChecklistItem(
  engineClient: EngineClient | null | undefined,
  params: { taskId: string; itemId: string; position: string },
): Promise<DispatchOutcome> {
  return dispatchChecklistAction(engineClient, {
    type: 'reorder_item',
    context: { checklist: params.taskId },
    item_id: params.itemId,
    position: params.position,
  });
}
