import type { Area, Project, Task, UserTaskPlan } from '../../lib/engine/client';
import type { IconName } from '../../lib/icons/icons';
import type { OverdueStyle } from '../../lib/ui/overdueStyle.svelte';
import type { ChecklistItemEntity } from '../task-editor/model';
import type { TagEntity } from '../views/model';
import type { AppRoute } from '../views/router.svelte';

export type PaletteScope = 'all' | 'lists' | 'tasks' | 'tags' | 'actions';

export interface PaletteScopeTab {
  id: PaletteScope;
  label: string;
}

export const PALETTE_SCOPES: readonly PaletteScopeTab[] = [
  { id: 'all', label: 'All' },
  { id: 'lists', label: 'Lists & Projects' },
  { id: 'tasks', label: 'To-Dos' },
  { id: 'tags', label: '#Tags' },
  { id: 'actions', label: 'Commands' },
] as const;

export type PaletteCommandId =
  | 'quick-entry'
  | 'focus-mode'
  | 'log-completed'
  | 'switch-theme'
  | 'toggle-overdue-style'
  | 'new-project'
  | 'new-area'
  | 'manage-tags'
  | 'shortcuts'
  | 'deep-search';

export type PaletteIconTone =
  | 'default'
  | 'inbox'
  | 'today'
  | 'upcoming'
  | 'anytime'
  | 'someday'
  | 'logbook'
  | 'trash'
  | 'evening'
  | 'danger'
  | 'teal'
  | 'accent';

export interface PaletteEntry {
  id: string;
  group: 'Lists & Projects' | 'Special Views' | 'To-Dos' | '#Tags' | 'Commands';
  title: string;
  meta: string;
  shortcut?: string;
  icon?: IconName;
  iconTone?: PaletteIconTone;
  /** When set, renders a live SVG `ProgressPie` instead of a monochrome `Icon`. */
  progressPie?: number;
  route?: AppRoute;
  taskId?: string;
  command?: PaletteCommandId;
  /** Optional snippet explaining a Stage-2 Deep Search match (notes / checklist / logbook). */
  matchHint?: string;
}

export interface PaletteSearchInput {
  query: string;
  scope: PaletteScope;
  deepSearch: boolean;
  tasks: readonly Task[];
  plans: readonly UserTaskPlan[];
  projects: readonly Project[];
  areas: readonly Area[];
  tags: readonly TagEntity[];
  checklistItems: readonly ChecklistItemEntity[];
  archivedHeadingIds?: ReadonlySet<string>;
  todayIso: string;
  userId?: string;
  resolvedTheme: 'paper' | 'graphite';
  overdueStyle?: OverdueStyle;
  focusMode: boolean;
  unloggedCompletedCount: number;
}
