import { onMount, untrack } from 'svelte';
import { setDraftScope } from '../drafts';
import { createEngineClient, type EngineClient, type Snapshot } from '../engine';
import { isDesktopRuntime } from '../keyboard/desktop-map';
import { readBootstrapRemoteSyncConfig, syncRuntime, type SyncState } from '../sync';
import { toast } from '../ui/toastStore.svelte';
import type { ModalStore } from './modalStore.svelte';
import type { WorkspaceStore } from './workspaceStore.svelte';
import type { DeepLinkAddEventPayload, TaskMutations } from './taskMutations';
import { authStore } from '../../features/auth/authStore.svelte';
import type { UserProfileResponse } from '../../features/auth/types';
import { pwaStore, registerServiceWorker, unregisterServiceWorkers, wrapEngineWithQuotaMonitor, type SwController } from '../../features/pwa';
import type { QuickEntryDefaultDest, QuickEntryInitialContext } from '../../features/quick-entry';
import { sharingStore } from '../../features/sharing/sharingStore.svelte';
import { parseInviteTokenFromPath, type ResourceType } from '../../features/sharing/types';
import { viewRouter, type AppRoute } from '../../features/views/router.svelte';

type EnginePreview = { snapshot: Snapshot; userId: string };

export interface EngineBoot {
  client: EngineClient;
  bootstrapSync: ReturnType<typeof readBootstrapRemoteSyncConfig>;
  preview: Promise<EnginePreview | null>;
  ready: Promise<void>;
  takePreviewInvalidation?: () => boolean;
}

export function startEngineBoot(): EngineBoot {
  const client = syncRuntime.wrapEngine(wrapEngineWithQuotaMonitor(createEngineClient()));
  const bootstrapSync = readBootstrapRemoteSyncConfig();
  // The engine can reload from a sibling tab between IDB preview and workspace mount.
  // A preview that missed any changes is not a valid baseline for live deltas.
  let previewInvalidated = false;
  const stopWatching = client.subscribe((event) => {
    if (event.type !== 'initialized') previewInvalidated = true;
  });
  const takePreviewInvalidation = () => {
    stopWatching();
    return previewInvalidated;
  };
  let resolvePreview!: (value: EnginePreview | null) => void;
  const preview = new Promise<EnginePreview | null>((resolve) => {
    resolvePreview = resolve;
  });
  const ready = client.init({
    userId: bootstrapSync?.userId || undefined,
    onHydratedSnapshot: (snapshot, userId) => resolvePreview({ snapshot, userId }),
  });
  // Tauri has no IDB preview. Also observe failures before the app mounts.
  void ready.then(() => resolvePreview(null), () => resolvePreview(null));
  return { client, bootstrapSync, preview, ready, takePreviewInvalidation };
}

export function invokeTauriCommand<T = unknown>(
  cmd: string,
  args?: Record<string, unknown>,
): Promise<T | undefined> {
  if (!isDesktopRuntime()) return Promise.resolve(undefined);
  const internals = (
    window as unknown as {
      __TAURI_INTERNALS__?: {
        invoke?: <R = unknown>(command: string, payload?: Record<string, unknown>) => Promise<R>;
      };
    }
  ).__TAURI_INTERNALS__;
  if (!internals?.invoke) return Promise.resolve(undefined);
  return internals.invoke<T>(cmd, args).catch(() => undefined);
}

type DeepLinkEventPayload =
  | DeepLinkAddEventPayload
  | {
      action: 'show';
      id: string;
    }
  | {
      action: 'search';
      query: string;
    };


interface LifetimeOptions {
  workspace: WorkspaceStore;
  modals: ModalStore;
  mutations: TaskMutations;
  desktopRuntime: boolean;
  takeBrowserBoot: () => EngineBoot | undefined;
  mountKeyboard: (target: Window) => () => void;
  navigateTo: (route: AppRoute) => void;
  handlePaletteSelectTask: (taskId: string) => void;
  openQuickFindWithSeed: (seed: string) => void;
  openQuickEntryModal: (context: QuickEntryInitialContext) => void;
}

/** Coordinate engine readiness, auth identity, remote sync and native/web listeners for one mount. */
export function createWorkspaceLifetime({
  workspace, modals, mutations, desktopRuntime, takeBrowserBoot, mountKeyboard, navigateTo,
  handlePaletteSelectTask, openQuickFindWithSeed, openQuickEntryModal,
}: LifetimeOptions) {
  const { allTasks, allProjects, allAreas, projectById } = $derived(workspace.snapshot);
  const engineReady = $derived(workspace.engineReady);
  const initialHydrated = $derived(workspace.initialHydrated);
  const engineError = $derived(workspace.engineError);
  const activeUserId = $derived(workspace.activeUserId);
  let showBootSkeleton = $state(false);
  let hasBootstrapSyncOverride = $state(false);
  let wiredAuthSyncKey: string | null = null;
  let inviteToken = $state<string | null>(
    typeof window !== 'undefined' ? parseInviteTokenFromPath(window.location.pathname) : null,
  );

  const effectiveSyncState = $derived<SyncState>(
    syncRuntime.status.kind === 'local_only' && authStore.isAuthExpired
      ? {
          kind: 'auth_expired',
          pendingOps: syncRuntime.pendingOps,
          lastSyncedAt: syncRuntime.lastSyncedAt,
          message:
            authStore.error || 'Your session expired. Sign in again to resume syncing.',
        }
      : syncRuntime.status,
  );

  let lastAuthenticatedUserId: string | null = null;

  $effect(() => {
    const user = authStore.user;
    const expired = authStore.isAuthExpired;
    lastAuthenticatedUserId = user?.id ?? (expired ? lastAuthenticatedUserId : null);
    // Observe auth, not the workspace or sharing state that this bridge updates.
    untrack(() => {
      void workspace.onAuthUserChanged(lastAuthenticatedUserId).catch(() => {
        // Refresh errors are exposed by the workspace.
      });
      if (user) {
        sharingStore.registerUser({
          id: user.id,
          displayName: user.display_name,
          username: user.username,
          email: user.email,
        });
      }
    });
  });

  $effect(() => {
    setDraftScope(activeUserId || 'local');
  });

  $effect(() => {
    const r = viewRouter.current;
    const isAuthed = authStore.isAuthenticated;
    if (!isAuthed) return;
    untrack(() => {
      if (r.kind === 'project') {
        void sharingStore.loadMembers('project', r.id).catch(() => {});
        const proj = projectById[r.id];
        if (proj?.area_id) {
          void sharingStore.loadMembers('area', proj.area_id).catch(() => {});
        }
      } else if (r.kind === 'area') {
        void sharingStore.loadMembers('area', r.id).catch(() => {});
      }
    });
  });

  let prevSyncStatusKind: SyncState['kind'] = 'local_only';

  $effect(() => {
    const status = syncRuntime.status;
    const enteredAuthExpired =
      status.kind === 'auth_expired' && prevSyncStatusKind !== 'auth_expired';
    prevSyncStatusKind = status.kind;
    if (enteredAuthExpired) {
      const message = status.message;
      untrack(() => {
        if (authStore.mode === 'authenticated') {
          authStore.markSessionExpired(message);
        }
      });
    }
  });

  $effect(() => {
    if (!engineReady || hasBootstrapSyncOverride) return;
    const signedInUser = authStore.isAuthenticated ? authStore.user : null;
    const serverUrl = authStore.serverUrl;
    const isExpired = authStore.isAuthExpired;
    if (signedInUser && serverUrl) {
      const nextKey = `${signedInUser.id}@${serverUrl}`;
      if (wiredAuthSyncKey !== nextKey) {
        wiredAuthSyncKey = nextKey;
        void (async () => {
          if (desktopRuntime) {
            try {
              await invokeTauriCommand('engine_init', {
                configJson: JSON.stringify({ user_id: signedInUser.id }),
              });
            } catch {
              // Proceed with remote sync even if identity re-init fails
            }
          }
          if (wiredAuthSyncKey !== nextKey) return;
          await syncRuntime.configureRemote({
            baseUrl: serverUrl,
            userId: signedInUser.id,
            mergeLocalOnSignIn: true,
          });
        })();
      } else if (syncRuntime.status.kind === 'auth_expired') {
        void syncRuntime.triggerSync();
      }
    } else if (!isExpired && wiredAuthSyncKey !== null) {
      wiredAuthSyncKey = null;
      void syncRuntime.configureRemote(null);
    }
  });

  function dismissInviteView(): void {
    inviteToken = null;
    if (typeof window !== 'undefined' && window.location.pathname.startsWith('/invite/')) {
      window.history.replaceState({}, '', '/');
    }
  }

  async function handleInviteAccepted(target: {
    resourceType: ResourceType;
    resourceId: string;
  }): Promise<void> {
    dismissInviteView();
    modals.closeAll();
    if (syncRuntime.remoteConfigured) {
      await syncRuntime.resyncFromSnapshot();
    }
    await workspace.refreshSnapshot();
    if (target.resourceType === 'project') {
      navigateTo({ kind: 'project', id: target.resourceId });
    } else {
      navigateTo({ kind: 'area', id: target.resourceId });
    }
  }

  const queuedDeepLinksBeforeReady: DeepLinkEventPayload[] = [];

  async function handleDeepLinkAction(payload: DeepLinkEventPayload): Promise<void> {
    if (!payload || typeof payload !== 'object') return;
    if (!engineReady) {
      queuedDeepLinksBeforeReady.push(payload);
      return;
    }
    if (payload.action === 'search') {
      const q = payload.query?.trim() ?? '';
      if (q) {
        openQuickFindWithSeed(q);
      }
      return;
    }
    if (payload.action === 'show') {
      const targetTask = allTasks.find((t) => t.id === payload.id);
      if (targetTask) {
        handlePaletteSelectTask(targetTask.id);
        return;
      }
      const targetProject = allProjects.find((p) => p.id === payload.id);
      if (targetProject) {
        navigateTo({ kind: 'project', id: targetProject.id });
        return;
      }
      const targetArea = allAreas.find((a) => a.id === payload.id);
      if (targetArea) {
        navigateTo({ kind: 'area', id: targetArea.id });
        return;
      }
      toast.show('Item not found');
      return;
    }
    if (payload.action === 'add') {
      const title = payload.title?.trim() ?? '';
      if (!title) return;
      if (payload.requires_confirmation === false) {
        await mutations.createTaskFromDeepLink(payload);
      } else {
        const listParent = mutations.resolveDeepLinkParent(payload.list);
        let defaultDest: QuickEntryDefaultDest = 'inbox';
        if (listParent && !mutations.isTargetContainerReadOnly(listParent)) {
          if ('project' in listParent) {
            defaultDest = { projectId: listParent.project.project_id };
          } else if ('area' in listParent) {
            defaultDest = { areaId: listParent.area };
          }
        }
        const whenRaw = payload.when?.trim();
        const whenValue =
          whenRaw && whenRaw.toLowerCase() === 'tonight' ? 'evening' : (whenRaw || undefined);
        openQuickEntryModal({
          title,
          notes: payload.notes,
          sourceUrl: payload.source_url,
          defaultDest,
          when: whenValue,
          tags: payload.tags ? [...payload.tags] : undefined,
        });
      }
    }
  }

  function onAuthenticated(user: UserProfileResponse): void {
    const wasExpired = syncRuntime.status.kind === 'auth_expired';
    toast.show(
      wasExpired
        ? `Signed in as ${user.display_name} — resuming sync`
        : `Signed in as ${user.display_name}`,
    );
    if (
      !hasBootstrapSyncOverride &&
      syncRuntime.remoteConfigured &&
      wiredAuthSyncKey === `${user.id}@${authStore.serverUrl}`
    ) {
      void syncRuntime.triggerSync();
    }
    void workspace.refreshSnapshot();
  }

  onMount(() => {
    let disposed = false;
    const detachKeyboard = mountKeyboard(window);

    const handleDeepLinkDomEvent = (event: Event): void => {
      const detail = (event as CustomEvent<DeepLinkEventPayload>).detail;
      if (detail) {
        void handleDeepLinkAction(detail);
      }
    };
    window.addEventListener('opending:deeplink', handleDeepLinkDomEvent);

    let unlistenTauriDeepLink: (() => void) | null = null;
    let tauriDeepLinkListenReady: Promise<void> = Promise.resolve();
    if (desktopRuntime) {
      void invokeTauriCommand<boolean>('get_window_focus_mode').then((savedFocusMode) => {
        if (!disposed && typeof savedFocusMode === 'boolean') {
          viewRouter.setFocusMode(savedFocusMode);
        }
      });

      const tauriInternals = (
        window as unknown as {
          __TAURI_INTERNALS__?: {
            invoke?: <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
            transformCallback?: (callback: (payload: unknown) => void, once?: boolean) => number;
          };
        }
      ).__TAURI_INTERNALS__;
      if (tauriInternals?.invoke && tauriInternals?.transformCallback) {
        const callbackId = tauriInternals.transformCallback((rawEvent) => {
          const wrapped = rawEvent as { payload?: DeepLinkEventPayload } | DeepLinkEventPayload;
          const payload =
            wrapped && typeof wrapped === 'object' && 'payload' in wrapped
              ? wrapped.payload
              : (wrapped as DeepLinkEventPayload);
          if (!disposed && payload) {
            void handleDeepLinkAction(payload);
          }
        });
        tauriDeepLinkListenReady = tauriInternals
          .invoke<number>('plugin:event|listen', {
            event: 'opending:deeplink',
            target: { kind: 'Any' },
            handler: callbackId,
          })
          .then((eventId) => {
            if (disposed) {
              void tauriInternals
                .invoke?.('plugin:event|unlisten', { event: 'opending:deeplink', eventId })
                ?.catch(() => undefined);
            } else {
              unlistenTauriDeepLink = () => {
                void tauriInternals
                  .invoke?.('plugin:event|unlisten', { event: 'opending:deeplink', eventId })
                  ?.catch(() => undefined);
              };
            }
          })
          .catch(() => undefined);
      }
    }

    const handlePopState = (): void => {
      inviteToken = parseInviteTokenFromPath(window.location.pathname);
    };
    window.addEventListener('popstate', handlePopState);
    void authStore.restoreSessionIfPreviouslySignedIn();

    const stopOnlineSync = pwaStore.syncOnlineStatus();
    let swController: SwController | null = null;
    if (import.meta.env.PROD && !isDesktopRuntime()) {
      void registerServiceWorker({
        onOfflineReady: () => {
          pwaStore.markOfflineReady();
        },
        onUpdateReady: (applyUpdate) => {
          pwaStore.markUpdateAvailable(applyUpdate);
          toast.show('Update ready — Reload', {
            duration: 0,
            action: {
              label: 'Reload',
              onClick: () => pwaStore.applyUpdate(),
            },
          });
        },
      }).then((controller) => {
        if (disposed) {
          controller?.dispose();
        } else {
          swController = controller;
        }
      });
    } else if (import.meta.env.DEV) {
      void unregisterServiceWorkers();
    }

    const unsubscribeScopeRevoked = syncRuntime.onScopeRevoked(
      ({ resourceType, resourceId, evictedProjectIds }) => {
        const current = viewRouter.current;
        const viewingRevoked =
          (current.kind === 'project' && evictedProjectIds.includes(current.id)) ||
          (resourceType === 'area' && current.kind === 'area' && current.id === resourceId);
        if (viewingRevoked) {
          navigateTo({ kind: 'today' });
          toast.show('Access to this shared list was removed');
        }
      },
    );
    const { client, bootstrapSync, preview, ready, takePreviewInvalidation } = takeBrowserBoot() ?? startEngineBoot();
    hasBootstrapSyncOverride = bootstrapSync !== null;
    const skeletonTimer = window.setTimeout(() => {
      showBootSkeleton = !initialHydrated && !engineError;
    }, 120);

    void (async () => {
      try {
        await Promise.all([
          ready,
          preview.then((value) => {
            if (disposed || !value) return;
            workspace.hydratePreview(value.snapshot, value.userId);
            window.clearTimeout(skeletonTimer);
          }),
        ]);
        if (disposed) {
          // The sync wrapper may have opened its outbox after the initial close.
          await client.close();
          return;
        }
        await workspace.onEngineReady(client, takePreviewInvalidation?.());
        if (disposed) return;
        if (desktopRuntime) {
          await tauriDeepLinkListenReady;
          while (!disposed) {
            const pending = await invokeTauriCommand<DeepLinkEventPayload | null>(
              'take_pending_deep_link',
            );
            if (disposed || !pending) break;
            await handleDeepLinkAction(pending);
          }
        }
        while (!disposed && queuedDeepLinksBeforeReady.length > 0) {
          const queued = queuedDeepLinksBeforeReady.shift();
          if (queued) {
            await handleDeepLinkAction(queued);
          }
        }
        if (bootstrapSync && !disposed) {
          void syncRuntime.configureRemote(bootstrapSync);
        }
      } catch (err) {
        if (!disposed) workspace.setEngineError(err);
      } finally {
        takePreviewInvalidation?.();
        window.clearTimeout(skeletonTimer);
      }
    })();

    return () => {
      disposed = true;
      takePreviewInvalidation?.();
      wiredAuthSyncKey = null;
      queuedDeepLinksBeforeReady.length = 0;
      window.clearTimeout(skeletonTimer);
      window.removeEventListener('opending:deeplink', handleDeepLinkDomEvent);
      unlistenTauriDeepLink?.();
      window.removeEventListener('popstate', handlePopState);
      stopOnlineSync();
      swController?.dispose();
      detachKeyboard();
      unsubscribeScopeRevoked();
      workspace.detachEngine();
      modals.closeAll();
      void client.close();
    };
  });

  return {
    get inviteToken() { return inviteToken; },
    get showBootSkeleton() { return showBootSkeleton; },
    get hasBootstrapSyncOverride() { return hasBootstrapSyncOverride; },
    get effectiveSyncState() { return effectiveSyncState; },
    dismissInviteView,
    handleInviteAccepted,
    onAuthenticated,
  };
}
