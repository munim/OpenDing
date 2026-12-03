import { describe, expect, it } from 'vitest';
import { ModalStore } from '..';

const contextOverride = { title: 'Draft title', defaultDest: { projectId: 'p' } };

describe('ModalStore', () => {
  it('switches between Quick Entry and seeded Quick Find without retaining dismissed payloads', () => {
    const modals = new ModalStore();
    modals.openModal({ kind: 'schedule', anchor: null });
    modals.openModal({ kind: 'tags-surface', anchor: null });
    modals.openModal({ kind: 'quick-find', initialQuery: 'seed' });
    modals.openModal({ kind: 'quick-entry', contextOverride });
    expect(modals.getModal('quick-entry')?.contextOverride).toEqual(contextOverride);
    expect(modals.getModal('quick-find')).toBeUndefined();
    expect(modals.isOpen('schedule')).toBe(false);
    expect(modals.isOpen('tags-surface')).toBe(false);

    modals.openModal({ kind: 'quick-find', initialQuery: 'new seed' });
    expect(modals.getModal('quick-entry')).toBeUndefined();
    expect(modals.getModal('quick-find')?.initialQuery).toBe('new seed');
    modals.closeModal('quick-find');
    expect(modals.getModal('quick-find')).toBeUndefined();
  });

  it('keeps preferences, tags and shortcuts mutually exclusive', () => {
    const modals = new ModalStore();
    modals.openModal({ kind: 'tag-manager' });
    modals.openModal({ kind: 'shortcuts-hub' });
    expect(modals.isOpen('tag-manager')).toBe(false);
    expect(modals.isOpen('shortcuts-hub')).toBe(true);

    modals.openModal({ kind: 'quick-find', initialQuery: '' });
    modals.openModal({ kind: 'options', anchor: null });
    modals.openModal({ kind: 'nested-theme', anchor: null });
    modals.openModal({ kind: 'preferences', initialCategory: 'data' });
    expect(modals.getModal('preferences')?.initialCategory).toBe('data');
    expect(modals.isOpen('shortcuts-hub')).toBe(false);
    expect(modals.isOpen('quick-find')).toBe(false);
    expect(modals.isOpen('options')).toBe(false);
    expect(modals.isOpen('nested-theme')).toBe(false);

    modals.openModal({ kind: 'tag-manager' });
    expect(modals.isOpen('preferences')).toBe(false);
  });

  it('retargets an anchored surface and dismisses it on the same trigger, including child theme', () => {
    const modals = new ModalStore();
    const first = document.createElement('button');
    const second = document.createElement('button');
    modals.toggleAnchoredModal('nested-theme', first);
    expect(modals.isOpen('nested-theme')).toBe(false);
    modals.toggleAnchoredModal('options', first);
    expect(modals.getModal('options')?.anchor).toBe(first);
    modals.toggleAnchoredModal('options', second);
    expect(modals.getModal('options')?.anchor).toBe(second);
    modals.toggleAnchoredModal('nested-theme', first);
    expect(modals.getModal('nested-theme')?.anchor).toBe(first);
    modals.toggleAnchoredModal('options', second);
    expect(modals.getModal('options')).toBeUndefined();
    expect(modals.getModal('nested-theme')).toBeUndefined();
  });

  it('closeAll releases anchors and typed sharing payloads alongside workspace destinations', () => {
    const modals = new ModalStore();
    const anchor = document.createElement('button');
    const target = { resourceType: 'project', resourceId: 'p', resourceName: 'Project', parentAreaId: 'a' } as const;
    modals.openModal({ kind: 'tag-manager' });
    modals.openModal({ kind: 'share-sheet', anchor, target });
    modals.toggleAnchoredModal('tags-surface', anchor);
    expect(modals.getModal('share-sheet')).toEqual({ kind: 'share-sheet', anchor, target });
    expect(modals.isOpen('tag-manager')).toBe(true);

    modals.closeAll();
    expect(modals.getModal('share-sheet')).toBeUndefined();
    expect(modals.getModal('tags-surface')).toBeUndefined();
    expect(modals.isOpen('tag-manager')).toBe(false);
  });
});
