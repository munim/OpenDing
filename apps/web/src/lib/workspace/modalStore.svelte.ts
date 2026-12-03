import type { PreferenceCategory } from '../../features/preferences/settingsCatalog';
import type { QuickEntryInitialContext } from '../../features/quick-entry/types';
import type { ResourceType } from '../../features/sharing/types';

export interface ShareSheetTarget {
  resourceType: ResourceType;
  resourceId: string;
  resourceName: string;
  parentAreaId: string | null;
}

type ToggleableModalKind = 'options' | 'nested-theme' | 'schedule' | 'tags-surface';

export type WorkspaceModal =
  | { kind: 'quick-find'; initialQuery: string }
  | { kind: 'quick-entry'; contextOverride: QuickEntryInitialContext | null }
  | { kind: 'preferences'; initialCategory: PreferenceCategory }
  | { kind: 'tag-manager' }
  | { kind: 'shortcuts-hub' }
  | { kind: 'share-sheet'; anchor: HTMLElement | null; target: ShareSheetTarget }
  | { [K in ToggleableModalKind]: { kind: K; anchor: HTMLElement | null } }[ToggleableModalKind];

export type WorkspaceModalKind = WorkspaceModal['kind'];

type OpenModals = {
  [K in WorkspaceModalKind]?: Readonly<Extract<WorkspaceModal, { kind: K }>>;
};

function dismiss(open: OpenModals, kind: WorkspaceModalKind): void {
  delete open[kind];
  if (kind === 'options') delete open['nested-theme'];
}

/** Workspace-owned overlays only. Auth sheets and the navigation drawer have separate owners. */
export class ModalStore {
  #open = $state.raw<OpenModals>({});

  getModal<K extends WorkspaceModalKind>(kind: K): OpenModals[K] {
    return this.#open[kind];
  }

  isOpen(kind: WorkspaceModalKind): boolean {
    return this.#open[kind] !== undefined;
  }

  openModal(modal: WorkspaceModal): void {
    const next = { ...this.#open };
    switch (modal.kind) {
      case 'quick-find':
        dismiss(next, 'quick-entry');
        break;
      case 'quick-entry':
        dismiss(next, 'quick-find');
        dismiss(next, 'options');
        dismiss(next, 'schedule');
        dismiss(next, 'tags-surface');
        break;
      case 'preferences':
        dismiss(next, 'quick-find');
        dismiss(next, 'options');
        // Preferences, Tags, and Shortcuts are mutually exclusive workspace destinations.
        dismiss(next, 'quick-entry');
        dismiss(next, 'tag-manager');
        dismiss(next, 'shortcuts-hub');
        break;
      case 'tag-manager':
        dismiss(next, 'quick-entry');
        dismiss(next, 'preferences');
        dismiss(next, 'shortcuts-hub');
        break;
      case 'shortcuts-hub':
        dismiss(next, 'quick-entry');
        dismiss(next, 'preferences');
        dismiss(next, 'tag-manager');
        break;
      case 'nested-theme':
        if (!next.options) return;
        break;
    }
    this.#open = { ...next, [modal.kind]: modal };
  }

  /** Clicking the same trigger dismisses; another trigger moves the anchored surface. */
  toggleAnchoredModal(kind: ToggleableModalKind, anchor: HTMLElement | null = null): void {
    const modal = this.#open[kind];
    if (modal && (kind === 'nested-theme' || anchor === null || anchor === modal.anchor)) {
      this.closeModal(kind);
    } else {
      this.openModal({ kind, anchor });
    }
  }

  closeModal(kind: WorkspaceModalKind): void {
    if (!this.isOpen(kind)) return;
    const next = { ...this.#open };
    dismiss(next, kind);
    this.#open = next;
  }

  closeAll(): void {
    this.#open = {};
  }
}
