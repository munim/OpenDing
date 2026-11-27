export interface SelectionModifiers {
  shiftKey?: boolean;
  metaKey?: boolean;
  ctrlKey?: boolean;
}

export interface SelectionStore {
  readonly ids: readonly string[];
  readonly anchorId: string | null;
  readonly count: number;
  readonly hasSelection: boolean;
  isSelected: (taskId: string) => boolean;
  selectOnly: (taskId: string) => void;
  toggle: (taskId: string) => void;
  selectRange: (targetId: string, orderedVisibleIds: readonly string[]) => void;
  selectAll: (orderedVisibleIds: readonly string[]) => void;
  clear: () => void;
  prune: (validIds: ReadonlySet<string>) => void;
  handleRowClick: (
    taskId: string,
    modifiers: SelectionModifiers,
    orderedVisibleIds: readonly string[],
  ) => 'multi' | 'single';
}

export function createSelectionStore(): SelectionStore {
  let selectedIds = $state<string[]>([]);
  let anchorId = $state<string | null>(null);

  const selectedLookup = $derived<Record<string, true>>(
    Object.fromEntries(selectedIds.map((id) => [id, true as const])),
  );
  const count = $derived(selectedIds.length);
  const hasSelection = $derived(selectedIds.length > 0);

  function selectOnly(taskId: string): void {
    selectedIds = [taskId];
    anchorId = taskId;
  }

  function toggle(taskId: string): void {
    if (selectedLookup[taskId]) {
      const next = selectedIds.filter((id) => id !== taskId);
      selectedIds = next;
      if (anchorId === taskId) {
        anchorId = next.length > 0 ? next[next.length - 1]! : null;
      }
    } else {
      selectedIds = [...selectedIds, taskId];
      anchorId = taskId;
    }
  }

  function selectRange(targetId: string, orderedVisibleIds: readonly string[]): void {
    const targetIdx = orderedVisibleIds.indexOf(targetId);
    if (targetIdx === -1) {
      selectOnly(targetId);
      return;
    }

    const effectiveAnchor = anchorId ?? selectedIds[selectedIds.length - 1] ?? null;
    const anchorIdx = effectiveAnchor ? orderedVisibleIds.indexOf(effectiveAnchor) : -1;

    if (anchorIdx === -1) {
      selectOnly(targetId);
      return;
    }

    const start = Math.min(anchorIdx, targetIdx);
    const end = Math.max(anchorIdx, targetIdx);
    selectedIds = orderedVisibleIds.slice(start, end + 1);
    // Preserve anchorId so subsequent Shift+Click extends/shrinks from the original anchor.
    anchorId = effectiveAnchor;
  }

  function selectAll(orderedVisibleIds: readonly string[]): void {
    const unique: string[] = [];
    const seen: Record<string, true> = {};
    for (const id of orderedVisibleIds) {
      if (!seen[id]) {
        seen[id] = true;
        unique.push(id);
      }
    }
    selectedIds = unique;
    anchorId = unique.length > 0 ? unique[0]! : null;
  }

  function clear(): void {
    selectedIds = [];
    anchorId = null;
  }

  function prune(validIds: ReadonlySet<string>): void {
    if (selectedIds.length === 0) return;
    const filtered = selectedIds.filter((id) => validIds.has(id));
    if (filtered.length !== selectedIds.length) {
      selectedIds = filtered;
      if (anchorId && !validIds.has(anchorId)) {
        anchorId = filtered.length > 0 ? filtered[filtered.length - 1]! : null;
      }
    }
  }

  function handleRowClick(
    taskId: string,
    modifiers: SelectionModifiers,
    orderedVisibleIds: readonly string[],
  ): 'multi' | 'single' {
    if (modifiers.shiftKey) {
      selectRange(taskId, orderedVisibleIds);
      return 'multi';
    }
    if (modifiers.metaKey || modifiers.ctrlKey) {
      toggle(taskId);
      return 'multi';
    }
    selectOnly(taskId);
    return 'single';
  }

  return {
    get ids() {
      return selectedIds;
    },
    get anchorId() {
      return anchorId;
    },
    get count() {
      return count;
    },
    get hasSelection() {
      return hasSelection;
    },
    isSelected(taskId: string) {
      return Boolean(selectedLookup[taskId]);
    },
    selectOnly,
    toggle,
    selectRange,
    selectAll,
    clear,
    prune,
    handleRowClick,
  };
}

export const selectionStore = createSelectionStore();
