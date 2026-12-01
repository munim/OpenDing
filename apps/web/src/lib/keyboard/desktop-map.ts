import type { KeyPlatformAdapter, ShortcutBinding } from './router';

export type ShortcutRuntimeMode = 'desktop' | 'web';

export type ShortcutGroupId =
  | 'creation'
  | 'schedule'
  | 'lifecycle'
  | 'navigation'
  | 'selection'
  | 'workspace';

export interface ShortcutDescriptor {
  readonly id: string;
  readonly group: ShortcutGroupId;
  readonly keys: readonly string[];
  readonly description: string;
  /** Optional display hint (e.g. grouping Alt+1..Alt+6 in ShortcutsHub) */
  readonly hubGroupSummary?: string;
}

export interface ShortcutMapDefinition {
  readonly mode: ShortcutRuntimeMode;
  readonly label: string;
  readonly bindings: readonly ShortcutDescriptor[];
}

export interface DuplicateBindingConflict {
  readonly combo: string;
  readonly bindingIds: readonly string[];
}

export interface ShortcutValidationResult {
  readonly valid: boolean;
  readonly duplicates: readonly DuplicateBindingConflict[];
}

export interface ShortcutHubGroup {
  readonly id: ShortcutGroupId;
  readonly title: string;
  readonly items: ReadonlyArray<{
    readonly id: string;
    readonly keys: string;
    readonly description: string;
  }>;
}

export interface DesktopKeyAdapterOptions {
  readonly isDesktop?: boolean;
  readonly isMac?: boolean;
}

const GROUP_TITLES: Record<ShortcutGroupId, string> = {
  creation: 'Creation',
  schedule: 'Schedule & Metadata',
  lifecycle: 'Lifecycle & Editing',
  navigation: 'Navigation & Search',
  selection: 'Multi-Select & Batch Dock',
  workspace: 'Workspace & Appearance',
};

function detectMacPlatform(): boolean {
  if (typeof navigator === 'undefined') return false;
  const platform =
    (navigator as Navigator & { userAgentData?: { platform?: string } }).userAgentData?.platform ??
    navigator.platform ??
    navigator.userAgent ??
    '';
  return /mac|iphone|ipad|ipod/i.test(platform);
}

/**
 * Returns true when running inside the Tauri v2 desktop runtime (`window.__TAURI_INTERNALS__`).
 * Accepts an explicit boolean override for deterministic unit tests and previews.
 */
export function isDesktopRuntime(override?: boolean): boolean {
  if (typeof override === 'boolean') {
    return override;
  }
  if (typeof window === 'undefined') {
    return false;
  }
  const win = window as unknown as Record<string, unknown>;
  return '__TAURI_INTERNALS__' in win && win.__TAURI_INTERNALS__ !== undefined;
}

function buildTagQuickKeyDescriptors(group: ShortcutGroupId): readonly ShortcutDescriptor[] {
  return [1, 2, 3, 4, 5, 6].map((slot) => ({
    id: `tag-quick-key-${slot}`,
    group,
    keys: [`Alt+${slot}`],
    description: `Toggle quick-key tag slot ${slot} on active task or filter globally`,
  }));
}

/**
 * Browser-safe keyboard map used on the Web runtime.
 * Uses `Mod+K` / `/` for Command & Search Sheet and avoids browser-reserved shortcuts like `Mod+N`, `Mod+T`, `Mod+W`.
 */
export const WEB_SHORTCUT_MAP: ShortcutMapDefinition = {
  mode: 'web',
  label: 'Web Browser-Safe',
  bindings: [
    // Creation
    {
      id: 'quick-entry',
      group: 'creation',
      keys: ['Ctrl+Space'],
      description: 'Open Quick Entry',
    },

    // Navigation & Search
    {
      id: 'quick-find',
      group: 'navigation',
      keys: ['Mod+k', '/'],
      description: 'Open Command & Search Sheet',
    },
    {
      id: 'nav-inbox',
      group: 'navigation',
      keys: ['1'],
      description: 'Switch to Inbox',
    },
    {
      id: 'nav-today',
      group: 'navigation',
      keys: ['2'],
      description: 'Switch to Today',
    },
    {
      id: 'nav-upcoming',
      group: 'navigation',
      keys: ['3'],
      description: 'Switch to Upcoming',
    },
    {
      id: 'nav-anytime',
      group: 'navigation',
      keys: ['4'],
      description: 'Switch to Anytime',
    },
    {
      id: 'nav-someday',
      group: 'navigation',
      keys: ['5'],
      description: 'Switch to Someday',
    },
    {
      id: 'nav-logbook',
      group: 'navigation',
      keys: ['6'],
      description: 'Switch to Logbook',
    },
    {
      id: 'open-shortcuts-hub',
      group: 'navigation',
      keys: ['?'],
      description: 'Open this Keyboard Shortcuts reference',
    },

    // Schedule & Editing
    {
      id: 'open-schedule',
      group: 'schedule',
      keys: ['s'],
      description: 'Schedule quick capture preset',
    },
    {
      id: 'log-completed-sweep',
      group: 'lifecycle',
      keys: ['Shift+Mod+y'],
      description: 'Log completed items to Logbook',
    },
    ...buildTagQuickKeyDescriptors('schedule'),

    // Multi-Select & Batch Dock
    {
      id: 'select-all-visible',
      group: 'selection',
      keys: ['Mod+a'],
      description: 'Select all visible tasks in current view',
    },
    {
      id: 'clear-selection-or-hub',
      group: 'selection',
      keys: ['Escape'],
      description: 'Clear selection or dismiss top floating surface',
    },
    {
      id: 'undo-task-mutation',
      group: 'selection',
      keys: ['Mod+z'],
      description: 'Undo last edit or entire batch operation in one step',
    },

    // Workspace & Appearance
    {
      id: 'toggle-focus',
      group: 'workspace',
      keys: ['f'],
      description: 'Toggle Focus Mode (collapse / restore sidebar)',
    },
    {
      id: 'toggle-theme',
      group: 'workspace',
      keys: ['t'],
      description: 'Switch between Calm Paper and Graphite Dark',
    },
    {
      id: 'open-preferences-view',
      group: 'workspace',
      keys: ['Mod+,'],
      description: 'Open Preferences & Local Backup',
    },
  ],
};

/**
 * Conflict-free Things-style desktop-native shortcut matrix automatically activated inside Tauri.
 * Uses `Mod+K` for Complete and `Mod+F` / `Mod+P` for Command & Search Sheet so there are zero conflicts.
 */
export const DESKTOP_SHORTCUT_MAP: ShortcutMapDefinition = {
  mode: 'desktop',
  label: 'Desktop Native',
  bindings: [
    // Creation
    {
      id: 'quick-entry',
      group: 'creation',
      keys: ['Ctrl+Space'],
      description: 'Open Quick Entry',
    },
    {
      id: 'new-task',
      group: 'creation',
      keys: ['Mod+n'],
      description: 'New task',
    },
    {
      id: 'new-below-selection',
      group: 'creation',
      keys: ['Space'],
      description: 'New task below selection (when row focused)',
    },
    {
      id: 'new-project',
      group: 'creation',
      keys: ['Alt+Mod+n'],
      description: 'New project',
    },
    {
      id: 'new-heading',
      group: 'creation',
      keys: ['Shift+Mod+n'],
      description: 'New heading in current project',
    },
    {
      id: 'add-checklist',
      group: 'creation',
      keys: ['Shift+Mod+c'],
      description: 'Add checklist item to selected task',
    },

    // Schedule & Metadata
    {
      id: 'open-schedule',
      group: 'schedule',
      keys: ['Mod+s'],
      description: 'Open When picker',
    },
    {
      id: 'schedule-today',
      group: 'schedule',
      keys: ['Mod+t'],
      description: 'Schedule for Today',
    },
    {
      id: 'schedule-evening',
      group: 'schedule',
      keys: ['Mod+e'],
      description: 'Schedule for This Evening',
    },
    {
      id: 'schedule-anytime',
      group: 'schedule',
      keys: ['Mod+r'],
      description: 'Move to Anytime',
    },
    {
      id: 'schedule-someday',
      group: 'schedule',
      keys: ['Mod+o'],
      description: 'Move to Someday',
    },
    {
      id: 'edit-deadline',
      group: 'schedule',
      keys: ['Shift+Mod+d'],
      description: 'Set or edit Deadline',
    },
    {
      id: 'edit-repeat',
      group: 'schedule',
      keys: ['Shift+Mod+r'],
      description: 'Configure Repeat cadence',
    },
    {
      id: 'edit-tags',
      group: 'schedule',
      keys: ['Shift+Mod+t'],
      description: 'Edit Tags',
    },
    ...buildTagQuickKeyDescriptors('schedule'),

    // Lifecycle & Edit
    {
      id: 'complete-task',
      group: 'lifecycle',
      keys: ['Mod+k'],
      description: 'Complete selected task',
    },
    {
      id: 'cancel-task',
      group: 'lifecycle',
      keys: ['Alt+Mod+k'],
      description: 'Cancel selected task',
    },
    {
      id: 'log-completed-sweep',
      group: 'lifecycle',
      keys: ['Shift+Mod+y'],
      description: 'Log completed items to Logbook',
    },
    {
      id: 'move-task',
      group: 'lifecycle',
      keys: ['Shift+Mod+m'],
      description: 'Move selected task to another list',
    },
    {
      id: 'duplicate-task',
      group: 'lifecycle',
      keys: ['Mod+d'],
      description: 'Duplicate selected task',
    },
    {
      id: 'reorder-up',
      group: 'lifecycle',
      keys: ['Mod+ArrowUp'],
      description: 'Move selected task up in list',
    },
    {
      id: 'reorder-down',
      group: 'lifecycle',
      keys: ['Mod+ArrowDown'],
      description: 'Move selected task down in list',
    },

    // Navigation & Search
    {
      id: 'quick-find',
      group: 'navigation',
      keys: ['Mod+f', 'Mod+p'],
      description: 'Open Command & Search Sheet',
    },
    {
      id: 'show-parent-list',
      group: 'navigation',
      keys: ['Mod+l'],
      description: 'Show parent project or area',
    },
    {
      id: 'nav-inbox',
      group: 'navigation',
      keys: ['Mod+1'],
      description: 'Switch to Inbox',
    },
    {
      id: 'nav-today',
      group: 'navigation',
      keys: ['Mod+2'],
      description: 'Switch to Today',
    },
    {
      id: 'nav-upcoming',
      group: 'navigation',
      keys: ['Mod+3'],
      description: 'Switch to Upcoming',
    },
    {
      id: 'nav-anytime',
      group: 'navigation',
      keys: ['Mod+4'],
      description: 'Switch to Anytime',
    },
    {
      id: 'nav-someday',
      group: 'navigation',
      keys: ['Mod+5'],
      description: 'Switch to Someday',
    },
    {
      id: 'nav-logbook',
      group: 'navigation',
      keys: ['Mod+6'],
      description: 'Switch to Logbook',
    },
    {
      id: 'open-shortcuts-hub',
      group: 'navigation',
      keys: ['?'],
      description: 'Open this Keyboard Shortcuts reference',
    },

    // Multi-Select & Batch Dock
    {
      id: 'select-all-visible',
      group: 'selection',
      keys: ['Mod+a'],
      description: 'Select all visible tasks in current view',
    },
    {
      id: 'clear-selection-or-hub',
      group: 'selection',
      keys: ['Escape'],
      description: 'Clear selection or dismiss top floating surface',
    },
    {
      id: 'undo-task-mutation',
      group: 'selection',
      keys: ['Mod+z'],
      description: 'Undo last edit or entire batch operation in one step',
    },

    // Workspace & Appearance
    {
      id: 'toggle-focus',
      group: 'workspace',
      keys: ['Mod+\\'],
      description: 'Toggle Focus Mode (collapse / restore sidebar)',
    },
    {
      id: 'toggle-theme',
      group: 'workspace',
      keys: ['Alt+Mod+t'],
      description: 'Switch between Calm Paper and Graphite Dark',
    },
    {
      id: 'open-preferences-view',
      group: 'workspace',
      keys: ['Mod+,'],
      description: 'Open Preferences & Local Backup',
    },
  ],
};

/**
 * Returns the active shortcut map for the current runtime (Desktop native vs Web browser-safe).
 */
export function getActiveShortcutMap(isDesktop?: boolean): ShortcutMapDefinition {
  return isDesktopRuntime(isDesktop) ? DESKTOP_SHORTCUT_MAP : WEB_SHORTCUT_MAP;
}

/**
 * Canonicalizes a shortcut combo string so semantically identical combinations
 * (e.g. `Mod+Shift+Y` and `Shift+CmdOrCtrl+y`) normalize to the exact same key.
 */
export function canonicalizeCombo(spec: string): string {
  const parts = spec
    .split('+')
    .map((part) => part.trim())
    .filter(Boolean);

  const modifiers = new Set<string>();
  let keyPart = '';

  for (const part of parts) {
    const lower = part.toLowerCase();
    if (lower === 'mod' || lower === 'cmdorctrl') {
      modifiers.add('mod');
    } else if (lower === 'meta' || lower === 'cmd' || lower === 'command') {
      modifiers.add('meta');
    } else if (lower === 'ctrl' || lower === 'control') {
      modifiers.add('ctrl');
    } else if (lower === 'alt' || lower === 'option') {
      modifiers.add('alt');
    } else if (lower === 'shift') {
      modifiers.add('shift');
    } else if (lower === 'esc') {
      keyPart = 'escape';
    } else if (lower === 'space' || lower === 'spacebar' || part === ' ') {
      keyPart = 'space';
    } else {
      keyPart = lower;
    }
  }

  const orderedMods = ['alt', 'ctrl', 'meta', 'mod', 'shift'].filter((m) => modifiers.has(m));
  return [...orderedMods, keyPart].filter(Boolean).join('+');
}

/**
 * Validates that a shortcut map contains ZERO duplicate keybindings across every binding.
 */
export function validateNoDuplicateBindings(
  map: ShortcutMapDefinition | readonly ShortcutDescriptor[],
): ShortcutValidationResult {
  const descriptors = Array.isArray(map) ? map : (map as ShortcutMapDefinition).bindings;
  const comboOwners = new Map<string, string[]>();

  for (const descriptor of descriptors) {
    for (const spec of descriptor.keys) {
      const canonical = canonicalizeCombo(spec);
      const owners = comboOwners.get(canonical) ?? [];
      owners.push(descriptor.id);
      comboOwners.set(canonical, owners);
    }
  }

  const duplicates: DuplicateBindingConflict[] = [];
  for (const [combo, bindingIds] of comboOwners.entries()) {
    if (bindingIds.length > 1) {
      duplicates.push({ combo, bindingIds });
    }
  }

  return {
    valid: duplicates.length === 0,
    duplicates,
  };
}

/**
 * Creates a [`KeyPlatformAdapter`] for `createKeyboardRouter` that automatically overrides
 * bindings with the Desktop-native keymap when running inside Tauri (`__TAURI_INTERNALS__`).
 */
export function createDesktopKeyAdapter(options: DesktopKeyAdapterOptions = {}): KeyPlatformAdapter {
  const desktop = isDesktopRuntime(options.isDesktop);
  const isMac = options.isMac ?? detectMacPlatform();
  const activeMap = getActiveShortcutMap(desktop);
  const byId = new Map<string, readonly string[]>(
    activeMap.bindings.map((descriptor) => [descriptor.id, descriptor.keys]),
  );

  return {
    isMac,
    resolveKeys(binding: ShortcutBinding): string | readonly string[] {
      return byId.get(binding.id) ?? binding.keys;
    },
  };
}

function formatSingleCombo(spec: string, isMac: boolean): string {
  const parts = spec
    .split('+')
    .map((part) => part.trim())
    .filter(Boolean);

  let hasAlt = false;
  let hasCtrl = false;
  let hasMeta = false;
  let hasShift = false;
  let keyPart = '';

  for (const part of parts) {
    const lower = part.toLowerCase();
    if (lower === 'mod' || lower === 'cmdorctrl') {
      if (isMac) hasMeta = true;
      else hasCtrl = true;
    } else if (lower === 'meta' || lower === 'cmd' || lower === 'command') {
      hasMeta = true;
    } else if (lower === 'ctrl' || lower === 'control') {
      hasCtrl = true;
    } else if (lower === 'alt' || lower === 'option') {
      hasAlt = true;
    } else if (lower === 'shift') {
      hasShift = true;
    } else {
      keyPart = part;
    }
  }

  const formattedKey = (() => {
    const lower = keyPart.toLowerCase();
    if (lower === 'escape' || lower === 'esc') return 'Esc';
    if (lower === 'space' || lower === 'spacebar' || keyPart === ' ') return 'Space';
    if (lower === 'arrowup') return '↑';
    if (lower === 'arrowdown') return '↓';
    if (lower === 'arrowleft') return '←';
    if (lower === 'arrowright') return '→';
    if (keyPart.length === 1) return keyPart.toUpperCase();
    return keyPart;
  })();

  if (isMac) {
    const mods = `${hasCtrl ? '⌃' : ''}${hasAlt ? '⌥' : ''}${hasShift ? '⇧' : ''}${hasMeta ? '⌘' : ''}`;
    return `${mods}${formattedKey}`;
  }

  const tokens: string[] = [];
  if (hasCtrl) tokens.push('Ctrl');
  if (hasAlt) tokens.push('Alt');
  if (hasShift) tokens.push('Shift');
  if (hasMeta) tokens.push('Meta');
  tokens.push(formattedKey);
  return tokens.join('+');
}

/**
 * Guard for Desktop `Space` ("New below selection"): returns true ONLY when the task row
 * element itself has focus (never a nested child button/checkbox/input) and the row is
 * neither trashed nor read-only.
 */
export function canTriggerNewBelowSelection(
  activeElement: Element | null,
  options?: { isReadOnly?: boolean; isTrashed?: boolean },
): boolean {
  if (!activeElement || !activeElement.matches('[data-testid="engine-task-row"]')) {
    return false;
  }
  if (options?.isReadOnly || options?.isTrashed) {
    return false;
  }
  if (
    activeElement.getAttribute('aria-disabled') === 'true' ||
    activeElement.getAttribute('data-readonly') === 'true' ||
    activeElement.getAttribute('data-trashed') === 'true'
  ) {
    return false;
  }
  return true;
}

/**
 * Formats one or more shortcut specs into crisp platform-appropriate keycap labels.
 */
export function formatShortcutForDisplay(
  keys: string | readonly string[],
  isMac: boolean = detectMacPlatform(),
): string {
  const list = typeof keys === 'string' ? [keys] : keys;
  return list.map((spec) => formatSingleCombo(spec, isMac)).join(' / ');
}

/**
 * Builds grouped shortcut reference cards dynamically from the active runtime's shortcut map.
 */
export function buildShortcutHubGroups(
  isDesktop?: boolean,
  isMac: boolean = detectMacPlatform(),
): readonly ShortcutHubGroup[] {
  const map = getActiveShortcutMap(isDesktop);
  const groupOrder: readonly ShortcutGroupId[] =
    map.mode === 'desktop'
      ? ['creation', 'schedule', 'lifecycle', 'navigation', 'selection', 'workspace']
      : ['creation', 'navigation', 'schedule', 'lifecycle', 'selection', 'workspace'];

  const groups: ShortcutHubGroup[] = [];

  for (const groupId of groupOrder) {
    const descriptors = map.bindings.filter((b) => b.group === groupId);
    if (descriptors.length === 0) continue;

    const items: Array<{ id: string; keys: string; description: string }> = [];
    let addedNavRange = false;
    let addedTagQuickKeys = false;

    for (const descriptor of descriptors) {
      if (descriptor.id.startsWith('nav-')) {
        if (!addedNavRange) {
          addedNavRange = true;
          const rangeKeys =
            map.mode === 'desktop'
              ? `${formatSingleCombo('Mod+1', isMac)} – ${formatSingleCombo('Mod+6', isMac)}`
              : '1 – 6';
          items.push({
            id: 'nav-views-range',
            keys: rangeKeys,
            description: 'Switch Inbox, Today, Upcoming, Anytime, Someday, Logbook',
          });
        }
        continue;
      }

      if (descriptor.id.startsWith('tag-quick-key-')) {
        if (!addedTagQuickKeys) {
          addedTagQuickKeys = true;
          items.push({
            id: 'tag-quick-keys-range',
            keys: `${formatSingleCombo('Alt+1', isMac)} – ${formatSingleCombo('Alt+6', isMac)}`,
            description: 'Toggle quick-key tags on active task or filter globally',
          });
        }
        continue;
      }

      items.push({
        id: descriptor.id,
        keys: formatShortcutForDisplay(descriptor.keys, isMac),
        description: descriptor.description,
      });
    }

    if (items.length > 0) {
      groups.push({
        id: groupId,
        title: GROUP_TITLES[groupId],
        items,
      });
    }
  }

  return groups;
}
