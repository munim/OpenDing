import type { MobileViewOptionsState } from './types';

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
    logMode: 'manual',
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

  toggleLogMode(): void {
    this.viewOptions.logMode = this.viewOptions.logMode === 'manual' ? 'immediate' : 'manual';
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
      logMode: 'manual',
      selectMode: false,
      calendarVisible: true,
    };
  }
}

export const mobileShell = new MobileShellStore();
