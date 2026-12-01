import type { MobileViewOptionsState } from './types';

export const LOG_MODE_STORAGE_KEY = 'opending-log-mode';

export function readStoredLogMode(): MobileViewOptionsState['logMode'] {
  if (typeof window === 'undefined') return 'immediate';
  try {
    const saved = window.localStorage.getItem(LOG_MODE_STORAGE_KEY);
    if (saved === 'manual' || saved === 'immediate') return saved;
  } catch {
    // Ignore restricted storage
  }
  return 'immediate';
}

function writeStoredLogMode(mode: MobileViewOptionsState['logMode']): void {
  if (typeof window === 'undefined') return;
  try {
    window.localStorage.setItem(LOG_MODE_STORAGE_KEY, mode);
  } catch {
    // Ignore restricted storage
  }
}

export class MobileShellStore {
  drawerOpen = $state(false);
  tagsStripOpen = $state(false);
  activeTag = $state<string | null>(null);
  viewOptionsOpen = $state(false);
  quickEntryOpen = $state(false);
  isEditingTask = $state(false);
  headerScrolled = $state(false);
  titleRevealed = $state(false);
  collapsedAreas = $state<Record<string, boolean>>({});
  viewOptions = $state<MobileViewOptionsState>({
    groupByProject: false,
    logMode: readStoredLogMode(),
    selectMode: false,
    calendarVisible: true,
  });

  openDrawer(): void {
    this.drawerOpen = true;
  }

  closeDrawer(): void {
    this.drawerOpen = false;
  }

  toggleDrawer(): void {
    this.drawerOpen = !this.drawerOpen;
  }

  toggleTagsStrip(): void {
    this.tagsStripOpen = !this.tagsStripOpen;
  }

  selectTag(tag: string | null): void {
    this.activeTag = this.activeTag === tag ? null : tag;
  }

  clearTag(): void {
    this.activeTag = null;
  }

  setEditingTask(editing: boolean): void {
    this.isEditingTask = editing;
    if (typeof document !== 'undefined') {
      document.body.classList.toggle('is-editing-task', editing);
    }
  }

  toggleArea(areaId: string): void {
    this.collapsedAreas = {
      ...this.collapsedAreas,
      [areaId]: !this.collapsedAreas[areaId],
    };
  }

  isAreaCollapsed(areaId: string): boolean {
    return Boolean(this.collapsedAreas[areaId]);
  }

  toggleGroupByProject(): void {
    this.viewOptions.groupByProject = !this.viewOptions.groupByProject;
  }

  setLogMode(mode: MobileViewOptionsState['logMode']): void {
    this.viewOptions.logMode = mode;
    writeStoredLogMode(mode);
  }

  toggleLogMode(): void {
    const next = this.viewOptions.logMode === 'manual' ? 'immediate' : 'manual';
    this.setLogMode(next);
  }

  toggleSelectMode(): void {
    this.viewOptions.selectMode = !this.viewOptions.selectMode;
  }

  toggleCalendarVisible(): void {
    this.viewOptions.calendarVisible = !this.viewOptions.calendarVisible;
  }

  reset(): void {
    this.drawerOpen = false;
    this.tagsStripOpen = false;
    this.activeTag = null;
    this.viewOptionsOpen = false;
    this.quickEntryOpen = false;
    this.setEditingTask(false);
    this.headerScrolled = false;
    this.titleRevealed = false;
    this.collapsedAreas = {};
    this.viewOptions = {
      groupByProject: false,
      logMode: readStoredLogMode(),
      selectMode: false,
      calendarVisible: true,
    };
  }
}

export const mobileShell = new MobileShellStore();
