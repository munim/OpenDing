import type { IconName } from '../../lib/icons/icons';

export type SmartListId =
  | 'inbox'
  | 'today'
  | 'upcoming'
  | 'anytime'
  | 'someday'
  | 'logbook'
  | 'trash';

export type MobileViewId = SmartListId | `project:${string}`;

export interface MobileNavCounts {
  inbox: number;
  today: number;
  upcoming: number;
  anytime: number;
  someday: number;
  logbook: number;
  trash: number;
}

export interface MobileAreaItem {
  id: string;
  name: string;
}

export interface MobileProjectItem {
  id: string;
  name: string;
  progress: number;
  areaId?: string | null;
  when?: 'today' | 'anytime' | 'someday';
  deadline?: string | null;
  notes?: string;
  completed?: boolean;
  openCount?: number;
  headings?: string[];
}

export interface MobileTagItem {
  id: string;
  label: string;
  count?: number;
}

export interface MobileViewOptionsState {
  groupByProject: boolean;
  logMode: 'manual' | 'immediate';
  selectMode: boolean;
  calendarVisible: boolean;
}

export type MobileProjectAction =
  | 'add-heading'
  | 'park-someday'
  | 'duplicate'
  | 'complete-project'
  | 'trash-project';

export interface MobileSmartListMeta {
  id: SmartListId;
  label: string;
  icon: IconName;
}

export const MOBILE_SMART_LISTS: readonly MobileSmartListMeta[] = [
  { id: 'inbox', label: 'Inbox', icon: 'inbox' },
  { id: 'today', label: 'Today', icon: 'star' },
  { id: 'upcoming', label: 'Upcoming', icon: 'calendar' },
  { id: 'anytime', label: 'Anytime', icon: 'layers' },
  { id: 'someday', label: 'Someday', icon: 'archive-box' },
  { id: 'logbook', label: 'Logbook', icon: 'check-circle' },
];
