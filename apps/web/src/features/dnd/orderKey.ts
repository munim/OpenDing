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
 * Sorts items deterministically by their `OrderKey` in `context`.
 * Items with explicit positions come before unpositioned items (matching `opending-core`),
 * and ties or unpositioned items use `fallbackCompare` (defaulting to relative input order).
 */
export function sortItemsByOrderContext<T extends { id: string }>(
  items: readonly T[],
  entries: readonly OrderEntry[],
  context: OrderContext | null,
  fallbackCompare?: (a: T, b: T, indexA: number, indexB: number) => number,
): T[] {
  const orderMap =
    context && entries.length > 0 ? buildOrderMapForContext(entries, context) : null;
  if ((!orderMap || orderMap.size === 0) && !fallbackCompare) {
    return [...items];
  }

  return items
    .map((item, index) => ({ item, index, pos: orderMap?.get(item.id) ?? null }))
    .sort((a, b) => {
      if (a.pos !== null && b.pos !== null) {
        if (a.pos < b.pos) return -1;
        if (a.pos > b.pos) return 1;
        return fallbackCompare
          ? fallbackCompare(a.item, b.item, a.index, b.index)
          : a.index - b.index;
      }
      if (a.pos !== null) return -1;
      if (b.pos !== null) return 1;
      return fallbackCompare
        ? fallbackCompare(a.item, b.item, a.index, b.index)
        : a.index - b.index;
    })
    .map((entry) => entry.item);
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
  return sortItemsByOrderContext(tasks, entries, context);
}

/**
 * Sorts project headings matching `opending-core`'s `build_project` comparator:
 * explicit `OrderContext::Project(projectId)` `OrderKey` ascending (positioned before
 * unpositioned), falling back to `created_at` ascending then `id` ascending (or input
 * order when `created_at` is absent on fixture headings).
 */
export function sortHeadingsByOrderContext<T extends { id: string; created_at?: number }>(
  headings: readonly T[],
  entries: readonly OrderEntry[],
  projectId: string,
): T[] {
  return sortItemsByOrderContext(
    headings,
    entries,
    { project: projectId },
    (a, b, indexA, indexB) => {
      if (typeof a.created_at === 'number' && typeof b.created_at === 'number') {
        if (a.created_at !== b.created_at) return a.created_at - b.created_at;
        if (a.id < b.id) return -1;
        if (a.id > b.id) return 1;
      }
      return indexA - indexB;
    },
  );
}

export interface ItemReorderComputation {
  itemId: string;
  position: string;
  previousPosition: string | null;
}

export interface ReorderComputation {
  taskId: string;
  position: string;
  previousPosition: string | null;
}

/**
 * Computes fractional `OrderKey` positions for inserting `draggedIds` immediately
 * before (`edge === 'above'`) or after (`edge === 'below'`) `targetItemId` inside
 * `orderedIds` using `existingPositions`.
 *
 * Automatically assigns baseline keys to neighboring unpositioned items when needed
 * so every emitted `reorder_item` strictly establishes the requested visual order.
 */
export function computeItemReorderPositions(params: {
  orderedIds: readonly string[];
  draggedIds: readonly string[];
  targetItemId: string;
  edge: 'above' | 'below';
  existingPositions: ReadonlyMap<string, string>;
}): ItemReorderComputation[] {
  const { orderedIds, draggedIds, targetItemId, edge, existingPositions } = params;
  const draggedSet = new Set(draggedIds);
  const orderedDragged = orderedIds.filter((id) => draggedSet.has(id));
  const movingIds =
    orderedDragged.length > 0
      ? orderedDragged
      : draggedIds.filter((id) => id !== targetItemId);

  if (movingIds.length === 0 || draggedSet.has(targetItemId)) {
    return [];
  }

  const remaining = orderedIds.filter((id) => !draggedSet.has(id));
  const targetIdx = remaining.indexOf(targetItemId);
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

  const updates: ItemReorderComputation[] = [];
  if (needsRebaseline && remaining.length > 0) {
    const baseline = generateNKeysBetween(null, null, remaining.length);
    for (let i = 0; i < remaining.length; i += 1) {
      const id = remaining[i]!;
      const pos = baseline[i]!;
      effectiveKeys.set(id, pos);
      const prevPos = existingPositions.get(id) ?? null;
      if (prevPos !== pos) {
        updates.push({
          itemId: id,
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
      itemId: id,
      position: newKeys[i]!,
      previousPosition: existingPositions.get(id) ?? null,
    });
  }

  return updates;
}

/**
 * Task-typed alias around `computeItemReorderPositions`.
 */
export function computeReorderPositions(params: {
  orderedIds: readonly string[];
  draggedIds: readonly string[];
  targetTaskId: string;
  edge: 'above' | 'below';
  existingPositions: ReadonlyMap<string, string>;
}): ReorderComputation[] {
  return computeItemReorderPositions({
    orderedIds: params.orderedIds,
    draggedIds: params.draggedIds,
    targetItemId: params.targetTaskId,
    edge: params.edge,
    existingPositions: params.existingPositions,
  }).map((u) => ({
    taskId: u.itemId,
    position: u.position,
    previousPosition: u.previousPosition,
  }));
}

export interface ItemReorderInversePosition {
  itemId: string;
  position: string;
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
export function computeItemReorderInversePositions(params: {
  orderedIds: readonly string[];
  updates: readonly ItemReorderComputation[];
}): ItemReorderInversePosition[] {
  const { orderedIds, updates } = params;
  if (updates.length === 0) return [];

  const allHadPrevious = updates.every((u) => u.previousPosition !== null);
  if (allHadPrevious) {
    return updates.map((u) => ({
      itemId: u.itemId,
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
    if (!seen.has(upd.itemId)) {
      seen.add(upd.itemId);
      preOrder.push(upd.itemId);
    }
  }

  const baselineKeys = generateNKeysBetween(null, null, preOrder.length);
  return preOrder.map((itemId, idx) => ({
    itemId,
    position: baselineKeys[idx]!,
  }));
}

export function computeReorderInversePositions(params: {
  orderedIds: readonly string[];
  updates: readonly ReorderComputation[];
}): ReorderInversePosition[] {
  return computeItemReorderInversePositions({
    orderedIds: params.orderedIds,
    updates: params.updates.map((u) => ({
      itemId: u.taskId,
      position: u.position,
      previousPosition: u.previousPosition,
    })),
  }).map((inv) => ({
    taskId: inv.itemId,
    position: inv.position,
  }));
}

