import { isEditableTarget } from '../../lib/keyboard/router';

export interface TypeToSearchOptions {
  /** Single-key shortcuts reserved by the global keyboard router (lowercase). */
  reservedKeys?: ReadonlySet<string>;
  /** True when any modal/popover/editor/palette is already open. */
  isBlocked?: boolean;
}

export const DEFAULT_RESERVED_SINGLE_KEYS: ReadonlySet<string> = new Set([
  'f',
  't',
  's',
  '/',
  '?',
  '1',
  '2',
  '3',
  '4',
  '5',
  '6',
]);

/**
 * Determines whether a global `keydown` event outside editable inputs should
 * trigger Quick Find pre-seeded with the typed printable character.
 */
export function shouldTriggerTypeToSearch(
  event: KeyboardEvent,
  options: TypeToSearchOptions = {},
): boolean {
  if (event.defaultPrevented || event.isComposing) return false;
  if (options.isBlocked) return false;
  if (event.metaKey || event.ctrlKey || event.altKey) return false;
  if (isEditableTarget(event.target)) return false;

  const key = event.key;
  if (key.length !== 1) return false;
  if (!/\S/.test(key)) return false;

  const reserved = options.reservedKeys ?? DEFAULT_RESERVED_SINGLE_KEYS;
  if (reserved.has(key.toLowerCase()) || reserved.has(key)) {
    return false;
  }

  return true;
}
