export interface ShortcutBinding {
  id: string;
  /** Shortcut spec such as "f", "Escape", "Mod+k", "Mod+Enter", "Shift+Mod+t", "?" */
  keys: string | readonly string[];
  handler: (event: KeyboardEvent) => void;
  /** Allow firing when focus is inside input, textarea, select, or contenteditable */
  allowInInput?: boolean;
  /** Optional predicate to gate activation (e.g. view or mode scope) */
  when?: (event: KeyboardEvent) => boolean;
  /** Prevent default browser behavior when matched (defaults to true) */
  preventDefault?: boolean;
  /** Higher priority bindings run first */
  priority?: number;
}

export interface KeyPlatformAdapter {
  readonly isMac: boolean;
  /** Optional platform override table (e.g. for Tauri native bindings in M3-5) */
  resolveKeys?: (binding: ShortcutBinding) => string | readonly string[];
}

interface ParsedCombo {
  key: string;
  meta: boolean;
  ctrl: boolean;
  alt: boolean;
  shift: boolean;
  requireShiftExact: boolean;
}

function detectMacPlatform(): boolean {
  if (typeof navigator === 'undefined') return false;
  const platform =
    (navigator as Navigator & { userAgentData?: { platform?: string } }).userAgentData?.platform ??
    navigator.platform ??
    navigator.userAgent ??
    '';
  return /mac|iphone|ipad|ipod/i.test(platform);
}

export function isEditableTarget(target: EventTarget | null): boolean {
  if (!target || !(target instanceof Element)) return false;
  const tag = target.tagName.toLowerCase();
  if (tag === 'input' || tag === 'textarea' || tag === 'select') {
    return true;
  }
  if (target instanceof HTMLElement && target.isContentEditable) {
    return true;
  }
  const editableAncestor = target.closest('[contenteditable]');
  if (editableAncestor) {
    const attr = editableAncestor.getAttribute('contenteditable');
    if (attr === '' || attr === 'true' || attr === 'plaintext-only') {
      return true;
    }
  }
  return false;
}

function normalizeKey(raw: string): string {
  const lower = raw.toLowerCase();
  if (lower === 'esc') return 'escape';
  if (lower === 'space' || lower === 'spacebar') return ' ';
  return lower;
}

const SHIFTED_PUNCTUATION = new Set(['?', '!', '@', '#', '$', '%', '^', '&', '*', '(', ')', '_', '+', '{', '}', '|', ':', '"', '<', '>', '~']);

function parseCombo(spec: string, isMac: boolean): ParsedCombo {
  const parts = spec.split('+').map((part) => part.trim()).filter(Boolean);
  let meta = false;
  let ctrl = false;
  let alt = false;
  let shift = false;
  let keyPart = '';

  for (const part of parts) {
    const lower = part.toLowerCase();
    if (lower === 'mod' || lower === 'cmdorctrl') {
      if (isMac) meta = true;
      else ctrl = true;
    } else if (lower === 'meta' || lower === 'cmd' || lower === 'command') {
      meta = true;
    } else if (lower === 'ctrl' || lower === 'control') {
      ctrl = true;
    } else if (lower === 'alt' || lower === 'option') {
      alt = true;
    } else if (lower === 'shift') {
      shift = true;
    } else {
      keyPart = part;
    }
  }

  const normalized = normalizeKey(keyPart);
  const isShiftedChar = SHIFTED_PUNCTUATION.has(keyPart);

  return {
    key: normalized,
    meta,
    ctrl,
    alt,
    shift,
    requireShiftExact: !isShiftedChar,
  };
}

function matchesCombo(event: KeyboardEvent, combo: ParsedCombo): boolean {
  if (normalizeKey(event.key) !== combo.key) return false;
  if (event.metaKey !== combo.meta) return false;
  if (event.ctrlKey !== combo.ctrl) return false;
  if (event.altKey !== combo.alt) return false;
  if (combo.requireShiftExact && event.shiftKey !== combo.shift) return false;
  return true;
}

export interface KeyboardRouter {
  register: (binding: ShortcutBinding) => () => void;
  setOverride: (id: string, keys: string | readonly string[]) => void;
  clearOverride: (id: string) => void;
  setPlatformAdapter: (adapter: KeyPlatformAdapter) => void;
  handleKeydown: (event: KeyboardEvent) => boolean;
  attach: (target?: EventTarget) => () => void;
  listBindings: () => readonly ShortcutBinding[];
}

export function createKeyboardRouter(initialAdapter?: Partial<KeyPlatformAdapter>): KeyboardRouter {
  let adapter: KeyPlatformAdapter = {
    isMac: initialAdapter?.isMac ?? detectMacPlatform(),
    resolveKeys: initialAdapter?.resolveKeys,
  };

  const bindings = new Map<string, ShortcutBinding>();
  const overrides = new Map<string, string | readonly string[]>();

  function getKeysForBinding(binding: ShortcutBinding): readonly string[] {
    const override = overrides.get(binding.id);
    const resolved = override ?? adapter.resolveKeys?.(binding) ?? binding.keys;
    return typeof resolved === 'string' ? [resolved] : resolved;
  }

  function handleKeydown(event: KeyboardEvent): boolean {
    if (event.defaultPrevented || event.isComposing) {
      return false;
    }

    const inEditable = isEditableTarget(event.target);

    const ordered = Array.from(bindings.values()).sort(
      (a, b) => (b.priority ?? 0) - (a.priority ?? 0),
    );

    for (const binding of ordered) {
      if (inEditable && !binding.allowInInput) {
        continue;
      }
      if (binding.when && !binding.when(event)) {
        continue;
      }
      const keySpecs = getKeysForBinding(binding);
      const matched = keySpecs.some((spec) =>
        matchesCombo(event, parseCombo(spec, adapter.isMac)),
      );
      if (!matched) continue;

      if (binding.preventDefault !== false) {
        event.preventDefault();
      }
      binding.handler(event);
      return true;
    }

    return false;
  }

  return {
    register(binding: ShortcutBinding) {
      bindings.set(binding.id, binding);
      return () => {
        if (bindings.get(binding.id) === binding) {
          bindings.delete(binding.id);
        }
      };
    },
    setOverride(id: string, keys: string | readonly string[]) {
      overrides.set(id, keys);
    },
    clearOverride(id: string) {
      overrides.delete(id);
    },
    setPlatformAdapter(next: KeyPlatformAdapter) {
      adapter = next;
    },
    handleKeydown,
    attach(target: EventTarget = window) {
      const listener = (event: Event) => {
        if (event instanceof KeyboardEvent) {
          handleKeydown(event);
        }
      };
      target.addEventListener('keydown', listener);
      return () => {
        target.removeEventListener('keydown', listener);
      };
    },
    listBindings() {
      return Array.from(bindings.values());
    },
  };
}
