import type { OrderContext, OrderEntry, Task } from '../../lib/engine/client';

/**
 * ASCII-sorted base-62 alphabet (`0` < `9` < `A` < `Z` < `a` < `z`),
 * matching Rust `OrderKey(String)` UTF-8 byte lexicographic ordering.
 */
export const BASE62_ALPHABET =
  '0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz';

const BASE = BASE62_ALPHABET.length; // 62

function digitOf(ch: string): number {
  const idx = BASE62_ALPHABET.indexOf(ch);
  if (idx === -1) {
    throw new Error(`Invalid base-62 OrderKey character: "${ch}"`);
  }
  return idx;
}

export function isValidOrderKey(key: string): boolean {
  if (!key || key.length === 0) return false;
  for (let i = 0; i < key.length; i += 1) {
    if (BASE62_ALPHABET.indexOf(key[i]!) === -1) return false;
  }
  return true;
}

/**
 * Generates a base-62 fractional lexicographic `OrderKey` strictly between
 * `prev` (lower bound, or unbounded if null/undefined) and
 * `next` (upper bound, or unbounded if null/undefined).
 *
 * Invariants:
 * - Result is non-empty base-62 and never ends in `'0'`.
 * - If `prev` is provided: `prev < result`.
 * - If `next` is provided: `result < next`.
 */
export function generateKeyBetween(
  prev?: string | null,
  next?: string | null,
): string {
  const a = prev ?? '';
  const b = next ?? '';

  if (a !== '' && !isValidOrderKey(a)) {
    throw new Error(`Invalid lower OrderKey: "${a}"`);
  }
  if (b !== '' && !isValidOrderKey(b)) {
    throw new Error(`Invalid upper OrderKey: "${b}"`);
  }
  if (a !== '' && b !== '' && a >= b) {
    throw new Error(`Lower OrderKey "${a}" must be strictly less than "${b}"`);
  }

  let i = 0;
  let prefix = '';

  while (true) {
    const da = i < a.length ? digitOf(a[i]!) : 0;
    const db = b === '' ? BASE : i < b.length ? digitOf(b[i]!) : 0;

    if (da === db) {
      if (b !== '' && i >= b.length) {
        // Defensive guard for non-canonical external keys ending in '0' (e.g. 'a' vs 'a0')
        return `${prefix}V`;
      }
      prefix += BASE62_ALPHABET[da]!;
      i += 1;
      continue;
    }

    if (db - da > 1) {
      const mid = Math.floor((da + db) / 2);
      return prefix + BASE62_ALPHABET[mid]!;
    }

    // Adjacent digits (db === da + 1): keep da and bisect between suffix of `a` and virtual upper bound BASE.
    prefix += BASE62_ALPHABET[da]!;
    i += 1;
    while (true) {
      const nextDa = i < a.length ? digitOf(a[i]!) : 0;
      if (nextDa < BASE - 1) {
        const mid = Math.floor((nextDa + BASE) / 2);
        return prefix + BASE62_ALPHABET[mid]!;
      }
      prefix += BASE62_ALPHABET[BASE - 1]!;
      i += 1;
    }
  }
}

/**
 * Generates `count` strictly ascending base-62 `OrderKey` values between `prev` and `next`
 * using balanced recursive bisection to keep key lengths compact.
 */
export function generateNKeysBetween(
  prev: string | null | undefined,
  next: string | null | undefined,
  count: number,
): string[] {
  if (count <= 0) return [];
  if (count === 1) return [generateKeyBetween(prev, next)];

  const midIndex = Math.floor(count / 2);
  const midKey = generateKeyBetween(prev, next);
  const left = generateNKeysBetween(prev, midKey, midIndex);
  const right = generateNKeysBetween(midKey, next, count - midIndex - 1);
  return [...left, midKey, ...right];
}

export function orderContextKey(context: OrderContext): string {
  if (typeof context === 'string') return context;
  if ('area' in context) return `area:${context.area}`;
  if ('project' in context) return `project:${context.project}`;
  if ('heading' in context) return `heading:${context.heading}`;
  if ('checklist' in context) return `checklist:${context.checklist}`;
  return `personal_today:${context.personal_today}`;
}

export function buildOrderMapForContext(
  entries: readonly OrderEntry[],
  context: OrderContext,
): Map<string, string> {
  const targetKey = orderContextKey(context);
  const map = new Map<string, string>();
  for (const entry of entries) {
    if (orderContextKey(entry.context) === targetKey) {
      map.set(entry.item_id, entry.position);
    }
  }
  return map;
}

/**
 * Sorts tasks deterministically by their `OrderKey` in `context`.
 * Tasks with explicit positions come before unpositioned tasks (matching `opending-core`),
 * and ties preserve their relative input order.
 */
export function sortTasksByOrderContext(
  tasks: readonly Task[],
  entries: readonly OrderEntry[],
  context: OrderContext | null,
): Task[] {
  if (!context || entries.length === 0) return [...tasks];
  const orderMap = buildOrderMapForContext(entries, context);
  if (orderMap.size === 0) return [...tasks];

  return tasks
    .map((task, index) => ({ task, index, pos: orderMap.get(task.id) ?? null }))
    .sort((a, b) => {
      if (a.pos !== null && b.pos !== null) {
        if (a.pos < b.pos) return -1;
        if (a.pos > b.pos) return 1;
        return a.index - b.index;
      }
      if (a.pos !== null) return -1;
      if (b.pos !== null) return 1;
      return a.index - b.index;
    })
    .map((entry) => entry.task);
}

export interface ReorderComputation {
  taskId: string;
  position: string;
  previousPosition: string | null;
}

/**
 * Computes fractional `OrderKey` positions for inserting `draggedIds` immediately
 * before (`edge === 'above'`) or after (`edge === 'below'`) `targetTaskId` inside
 * `orderedIds` using `existingPositions`.
 *
 * Automatically assigns baseline keys to neighboring unpositioned items when needed
 * so every emitted `reorder_item` strictly establishes the requested visual order.
 */
export function computeReorderPositions(params: {
  orderedIds: readonly string[];
  draggedIds: readonly string[];
  targetTaskId: string;
  edge: 'above' | 'below';
  existingPositions: ReadonlyMap<string, string>;
}): ReorderComputation[] {
  const { orderedIds, draggedIds, targetTaskId, edge, existingPositions } = params;
  const draggedSet = new Set(draggedIds);
  const orderedDragged = orderedIds.filter((id) => draggedSet.has(id));
  const movingIds =
    orderedDragged.length > 0
      ? orderedDragged
      : draggedIds.filter((id) => id !== targetTaskId);

  if (movingIds.length === 0 || draggedSet.has(targetTaskId)) {
    return [];
  }

  const remaining = orderedIds.filter((id) => !draggedSet.has(id));
  const targetIdx = remaining.indexOf(targetTaskId);
  if (targetIdx === -1) return [];

  const insertIdx = edge === 'above' ? targetIdx : targetIdx + 1;

  // Ensure every remaining item has a strictly ascending baseline key when any
  // neighbor lacks an explicit OrderEntry or keys are out of monotonic order.
  const effectiveKeys = new Map<string, string>();
  let needsRebaseline = false;
  let lastSeen: string | null = null;
  for (const id of remaining) {
    const pos = existingPositions.get(id);
    if (!pos || (lastSeen !== null && pos <= lastSeen)) {
      needsRebaseline = true;
      break;
    }
    effectiveKeys.set(id, pos);
    lastSeen = pos;
  }

  const updates: ReorderComputation[] = [];
  if (needsRebaseline && remaining.length > 0) {
    const baseline = generateNKeysBetween(null, null, remaining.length);
    for (let i = 0; i < remaining.length; i += 1) {
      const id = remaining[i]!;
      const pos = baseline[i]!;
      effectiveKeys.set(id, pos);
      const prevPos = existingPositions.get(id) ?? null;
      if (prevPos !== pos) {
        updates.push({
          taskId: id,
          position: pos,
          previousPosition: prevPos,
        });
      }
    }
  }

  const prevId = insertIdx > 0 ? remaining[insertIdx - 1] : undefined;
  const nextId = insertIdx < remaining.length ? remaining[insertIdx] : undefined;
  const prevKey = prevId ? effectiveKeys.get(prevId) ?? null : null;
  const nextKey = nextId ? effectiveKeys.get(nextId) ?? null : null;

  const newKeys = generateNKeysBetween(prevKey, nextKey, movingIds.length);
  for (let i = 0; i < movingIds.length; i += 1) {
    const id = movingIds[i]!;
    updates.push({
      taskId: id,
      position: newKeys[i]!,
      previousPosition: existingPositions.get(id) ?? null,
    });
  }

  return updates;
}

export interface ReorderInversePosition {
  taskId: string;
  position: string;
}

/**
 * Computes inverse `reorder_item` positions to restore the pre-drop visual order
 * (`orderedIds`). When all updated items already had explicit `previousPosition`
 * keys, restores those exact keys; when any updated item was previously unpositioned
 * (`previousPosition === null`), synthesizes strictly ascending baseline keys across
 * `orderedIds` so single-step Undo cleanly restores the original visual order.
 */
export function computeReorderInversePositions(params: {
  orderedIds: readonly string[];
  updates: readonly ReorderComputation[];
}): ReorderInversePosition[] {
  const { orderedIds, updates } = params;
  if (updates.length === 0) return [];

  const allHadPrevious = updates.every((u) => u.previousPosition !== null);
  if (allHadPrevious) {
    return updates.map((u) => ({
      taskId: u.taskId,
      position: u.previousPosition!,
    }));
  }

  const preOrder: string[] = [];
  const seen = new Set<string>();
  for (const id of orderedIds) {
    if (!seen.has(id)) {
      seen.add(id);
      preOrder.push(id);
    }
  }
  for (const upd of updates) {
    if (!seen.has(upd.taskId)) {
      seen.add(upd.taskId);
      preOrder.push(upd.taskId);
    }
  }

  const baselineKeys = generateNKeysBetween(null, null, preOrder.length);
  return preOrder.map((taskId, idx) => ({
    taskId,
    position: baselineKeys[idx]!,
  }));
}

