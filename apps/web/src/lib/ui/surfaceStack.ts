export interface SurfaceLayerEntry {
  id: symbol;
  close: () => void;
  containsTarget: (target: EventTarget | null) => boolean;
  containsAnchor: (target: EventTarget | null) => boolean;
}

const stack: SurfaceLayerEntry[] = [];
let listenersAttached = false;

function handleKeydown(event: KeyboardEvent): void {
  if (event.key !== 'Escape' || stack.length === 0) return;
  const top = stack[stack.length - 1];
  event.preventDefault();
  event.stopPropagation();
  top.close();
}

function handlePointerdown(event: PointerEvent): void {
  if (stack.length === 0) return;
  const target = event.target;
  const top = stack[stack.length - 1];
  if (top.containsTarget(target) || top.containsAnchor(target)) {
    return;
  }
  top.close();
}

function syncListeners(): void {
  if (typeof document === 'undefined') return;
  if (stack.length > 0 && !listenersAttached) {
    document.addEventListener('keydown', handleKeydown, true);
    document.addEventListener('pointerdown', handlePointerdown, true);
    listenersAttached = true;
  } else if (stack.length === 0 && listenersAttached) {
    document.removeEventListener('keydown', handleKeydown, true);
    document.removeEventListener('pointerdown', handlePointerdown, true);
    listenersAttached = false;
  }
}

export function registerSurfaceLayer(entry: SurfaceLayerEntry): {
  unregister: () => void;
  getDepth: () => number;
} {
  stack.push(entry);
  syncListeners();

  return {
    unregister() {
      const idx = stack.findIndex((item) => item.id === entry.id);
      if (idx !== -1) {
        stack.splice(idx, 1);
      }
      syncListeners();
    },
    getDepth() {
      const idx = stack.findIndex((item) => item.id === entry.id);
      return idx === -1 ? 0 : idx;
    },
  };
}

export function getSurfaceStackSize(): number {
  return stack.length;
}
