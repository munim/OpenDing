<script lang="ts">
  import { untrack } from 'svelte';
  import Icon from '../../lib/icons/Icon.svelte';
  import FloatingSurface from '../../lib/ui/FloatingSurface.svelte';
  import { toast } from '../../lib/ui/toastStore.svelte';
  import { authStore as defaultAuthStore, type AuthStore } from '../auth';
  import {
    sharingStore as defaultSharingStore,
    shareResourceKey,
    type SharingStore,
  } from './sharingStore.svelte';
  import {
    formatMemberDisplayName,
    type MemberInfo,
    type ResourceType,
    type ShareRole,
  } from './types';

  interface Props {
    open?: boolean;
    anchor?: HTMLElement | null;
    resourceType: ResourceType;
    resourceId: string;
    resourceName: string;
    parentAreaId?: string | null;
    auth?: AuthStore;
    store?: SharingStore;
    onClose?: () => void;
    onRequireAuth?: () => void;
    onLeftResource?: () => void;
  }

  let {
    open = $bindable(false),
    anchor = null,
    resourceType,
    resourceId,
    resourceName,
    parentAreaId = null,
    auth = defaultAuthStore,
    store = defaultSharingStore,
    onClose,
    onRequireAuth,
    onLeftResource,
  }: Props = $props();

  let inviteTarget = $state('');
  let inviteRole = $state<ShareRole>('editor');
  let inviteBusy = $state(false);
  let linkBusy = $state(false);
  let generatedLink = $state<string | null>(null);
  let generatedLinkExpiresAt = $state<number | null>(null);
  let confirmRemoveUserId = $state<string | null>(null);
  let mutatingUserId = $state<string | null>(null);
  let sheetError = $state<string | null>(null);
  let lastResourceKey = $state<string>('');

  const key = $derived(shareResourceKey(resourceType, resourceId));
  const members = $derived(store.getEffectiveMembers(resourceType, resourceId, parentAreaId));
  const isLoading = $derived(Boolean(store.loadingKeys[key]));
  const currentUserId = $derived(auth.user?.id ?? null);
  const currentRole = $derived(
    store.getUserRole(resourceType, resourceId, currentUserId, parentAreaId),
  );
  // Owner can manage members; an unshared list with 0 loaded members belongs to current user.
  const canManage = $derived(
    auth.isAuthenticated && (currentRole === 'owner' || members.length === 0),
  );

  $effect(() => {
    const isOpen = open;
    const isAuthed = auth.isAuthenticated;
    const rType = resourceType;
    const rId = resourceId;
    const nextKey = shareResourceKey(rType, rId);
    untrack(() => {
      if (!isOpen || nextKey !== lastResourceKey) {
        generatedLink = null;
        generatedLinkExpiresAt = null;
        inviteTarget = '';
        confirmRemoveUserId = null;
        sheetError = null;
      }
      lastResourceKey = nextKey;
      if (isOpen && isAuthed && rId) {
        void store.loadMembers(rType, rId).catch(() => {
          // Keep existing cached list on transient error
        });
      }
    });
  });

  function buildInviteUrl(token: string): string {
    if (typeof window !== 'undefined' && window.location?.origin && window.location.origin !== 'null') {
      return `${window.location.origin.replace(/\/+$/, '')}/invite/${encodeURIComponent(token)}`;
    }
    return `/invite/${encodeURIComponent(token)}`;
  }

  async function handleDirectInvite(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    const raw = inviteTarget.trim();
    if (!raw || inviteBusy) return;

    sheetError = null;
    inviteBusy = true;
    try {
      const payload = raw.includes('@')
        ? { email: raw, role: inviteRole }
        : { username: raw.replace(/^@/, ''), role: inviteRole };
      await store.createInvite(resourceType, resourceId, payload);
      inviteTarget = '';
      toast.show(`Shared "${resourceName}" with ${raw}`);
    } catch (err) {
      sheetError = err instanceof Error ? err.message : 'Could not send invite.';
    } finally {
      inviteBusy = false;
    }
  }

  async function handleGenerateLink(): Promise<void> {
    if (linkBusy) return;
    sheetError = null;
    linkBusy = true;
    try {
      const result = await store.createInvite(resourceType, resourceId, {
        role: inviteRole,
      });
      if (result.kind === 'token_invite') {
        generatedLink = buildInviteUrl(result.token);
        generatedLinkExpiresAt = result.invite.expires_at;
        toast.show('Invite link created');
      }
    } catch (err) {
      sheetError = err instanceof Error ? err.message : 'Could not create invite link.';
    } finally {
      linkBusy = false;
    }
  }

  async function handleCopyLink(): Promise<void> {
    if (!generatedLink) return;
    try {
      await navigator.clipboard.writeText(generatedLink);
      toast.show('Copied invite link');
    } catch {
      toast.show('Copy failed — select link manually');
    }
  }

  async function handleRoleChange(member: MemberInfo, nextRole: ShareRole): Promise<void> {
    if (member.role === nextRole) return;
    sheetError = null;
    mutatingUserId = member.user_id;
    try {
      await store.changeMemberRole(resourceType, resourceId, member.user_id, nextRole);
      toast.show(`Updated ${formatMemberDisplayName(member)} to ${nextRole}`);
    } catch (err) {
      sheetError = err instanceof Error ? err.message : 'Could not update role.';
    } finally {
      mutatingUserId = null;
    }
  }

  async function handleConfirmRemove(member: MemberInfo): Promise<void> {
    sheetError = null;
    mutatingUserId = member.user_id;
    const isSelf = member.user_id === currentUserId;
    try {
      await store.removeMemberOrLeave(resourceType, resourceId, member.user_id);
      confirmRemoveUserId = null;
      if (isSelf) {
        toast.show(`Left "${resourceName}"`);
        open = false;
        onClose?.();
        onLeftResource?.();
      } else {
        toast.show(`Removed ${formatMemberDisplayName(member)}`);
      }
    } catch (err) {
      sheetError = err instanceof Error ? err.message : 'Could not update membership.';
    } finally {
      mutatingUserId = null;
    }
  }

  function formatExpiry(ts: number | null): string {
    if (!ts) return 'Expires in 7 days';
    return `Expires ${new Date(ts).toLocaleDateString(undefined, { month: 'short', day: 'numeric' })}`;
  }
</script>

<FloatingSurface
  bind:open
  {anchor}
  align="end"
  label={`Share ${resourceName}`}
  mobileTitle={`Share ${resourceName}`}
  testId="share-sheet"
  {onClose}
>
  <div class="share-sheet-body">
    <div class="share-head">
      <div class="share-title-line">
        <span class="share-head-ico"><Icon name="share" size={14.5} /></span>
        <h3>Share “{resourceName}”</h3>
      </div>
      <p class="share-calm-note" data-testid="share-private-today-note">
        Everyone keeps their own private Today &amp; This Evening plan.
      </p>
    </div>

    {#if !auth.isAuthenticated}
      <div class="share-offline-box" data-testid="share-signin-prompt">
        <p>Connect to an OpenDing server to invite collaborators to this {resourceType}.</p>
        <button
          type="button"
          class="share-primary-btn"
          data-testid="share-open-auth-btn"
          onclick={() => {
            open = false;
            onClose?.();
            if (onRequireAuth) {
              onRequireAuth();
            } else {
              auth.openAuthSheet();
            }
          }}
        >
          Sign In to Share
        </button>
      </div>
    {:else}
      {#if canManage}
        <form class="invite-form" onsubmit={(e) => void handleDirectInvite(e)}>
          <div class="invite-row">
            <input
              type="text"
              class="share-input"
              data-testid="share-invite-input"
              bind:value={inviteTarget}
              placeholder="Username or email"
              aria-label="Collaborator username or email"
            />
            <select
              class="share-select"
              data-testid="share-invite-role"
              bind:value={inviteRole}
              aria-label="Invite role"
            >
              <option value="editor">Editor</option>
              <option value="viewer">Viewer</option>
              <option value="owner">Owner</option>
            </select>
            <button
              type="submit"
              class="share-primary-btn"
              data-testid="share-invite-submit"
              disabled={inviteBusy || !inviteTarget.trim()}
            >
              {inviteBusy ? 'Inviting…' : 'Invite'}
            </button>
          </div>
        </form>

        <div class="link-section">
          <div class="link-head">
            <span class="link-label">Or share an expiring link ({inviteRole})</span>
            <button
              type="button"
              class="share-secondary-btn"
              data-testid="share-generate-link-btn"
              disabled={linkBusy}
              onclick={() => void handleGenerateLink()}
            >
              {linkBusy ? 'Creating…' : 'Generate link'}
            </button>
          </div>

          {#if generatedLink}
            <div class="generated-link-box" data-testid="share-generated-link-box">
              <code class="generated-link-url" data-testid="share-generated-link">
                {generatedLink}
              </code>
              <div class="generated-link-actions">
                <span class="link-expiry">{formatExpiry(generatedLinkExpiresAt)}</span>
                <button
                  type="button"
                  class="share-secondary-btn"
                  data-testid="share-copy-link-btn"
                  onclick={() => void handleCopyLink()}
                >
                  Copy link
                </button>
              </div>
            </div>
          {/if}
        </div>
      {/if}

      {#if sheetError}
        <div class="share-error" role="alert" data-testid="share-error">{sheetError}</div>
      {/if}

      <div class="members-wrap" data-testid="share-members-list">
        <div class="members-head">
          <span>Members</span>
          <span class="members-count">{members.length}</span>
        </div>

        {#if isLoading && members.length === 0}
          <p class="members-empty">Loading members…</p>
        {:else if members.length === 0}
          <p class="members-empty">Only you have access to this {resourceType} right now.</p>
        {:else}
          <ul class="members-ul">
            {#each members as member (member.user_id)}
              {@const isSelf = member.user_id === currentUserId}
              {@const isInherited = Boolean(member.inherited_from_area)}
              {@const canEditThisMember = canManage && !isInherited}
              {@const canRemoveOrLeave = (canManage && !isInherited) || (isSelf && !isInherited)}
              <li class="member-row" data-testid={`share-member-${member.user_id}`}>
                <div class="member-info">
                  <div class="member-name-row">
                    <span class="member-name">{formatMemberDisplayName(member)}</span>
                    {#if isSelf}
                      <span class="self-tag">you</span>
                    {/if}
                  </div>
                  <span class="member-sub">
                    {member.username ? `@${member.username}` : (member.email ?? member.user_id)}
                    {#if isInherited}
                      · via Area
                    {/if}
                  </span>
                </div>

                <div class="member-controls">
                  {#if canEditThisMember}
                    <select
                      class="member-role-select"
                      data-testid={`share-role-${member.user_id}`}
                      aria-label={`Role for ${formatMemberDisplayName(member)}`}
                      value={member.role}
                      disabled={mutatingUserId === member.user_id}
                      onchange={(e) =>
                        void handleRoleChange(
                          member,
                          (e.currentTarget as HTMLSelectElement).value as ShareRole,
                        )}
                    >
                      <option value="owner">Owner</option>
                      <option value="editor">Editor</option>
                      <option value="viewer">Viewer</option>
                    </select>
                  {:else}
                    <span class="member-role-label" data-testid={`share-role-label-${member.user_id}`}>
                      {member.role}
                    </span>
                  {/if}

                  {#if canRemoveOrLeave}
                    {#if confirmRemoveUserId === member.user_id}
                      <div class="inline-confirm" data-testid={`share-confirm-${member.user_id}`}>
                        <button
                          type="button"
                          class="confirm-yes-btn"
                          data-testid={`share-confirm-yes-${member.user_id}`}
                          disabled={mutatingUserId === member.user_id}
                          onclick={() => void handleConfirmRemove(member)}
                        >
                          {isSelf ? 'Leave' : 'Remove'}
                        </button>
                        <button
                          type="button"
                          class="confirm-no-btn"
                          data-testid={`share-confirm-no-${member.user_id}`}
                          onclick={() => (confirmRemoveUserId = null)}
                        >
                          Cancel
                        </button>
                      </div>
                    {:else}
                      <button
                        type="button"
                        class="member-remove-btn"
                        data-testid={`share-remove-${member.user_id}`}
                        disabled={mutatingUserId === member.user_id}
                        onclick={() => (confirmRemoveUserId = member.user_id)}
                      >
                        {isSelf ? 'Leave' : 'Remove'}
                      </button>
                    {/if}
                  {/if}
                </div>
              </li>
            {/each}
          </ul>
        {/if}
      </div>
    {/if}
  </div>
</FloatingSurface>

<style>
  .share-sheet-body {
    display: flex;
    flex-direction: column;
    gap: 12px;
    width: min(370px, calc(100vw - 32px));
    max-width: 100%;
    padding: 4px 2px;
    box-sizing: border-box;
  }

  .share-head {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .share-title-line {
    display: flex;
    align-items: center;
    gap: 7px;
  }

  .share-head-ico {
    display: inline-flex;
    align-items: center;
    color: var(--muted);
  }

  .share-head h3 {
    margin: 0;
    font-size: 14px;
    font-weight: 650;
    color: var(--popover-text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .share-calm-note {
    margin: 0;
    font-size: 12px;
    color: var(--popover-muted);
    line-height: 1.4;
  }

  .share-offline-box {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 10px;
    border-radius: 9px;
    background: var(--input);
    border: 1px solid var(--line);
    font-size: 12.5px;
    color: var(--popover-muted);
  }

  .share-offline-box p {
    margin: 0;
    line-height: 1.4;
  }

  .invite-form {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .invite-row {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }

  .share-input {
    flex: 1;
    min-width: 130px;
    height: 34px;
    padding: 0 9px;
    border-radius: 7px;
    border: 1px solid var(--line);
    background-color: var(--input);
    color: var(--ink);
    font-size: 12.8px;
    box-sizing: border-box;
  }

  .share-select {
    height: 34px;
    padding: 0 28px 0 9px;
    border-radius: 7px;
    border: 1px solid var(--line);
    background-color: var(--input);
    color: var(--ink);
    font-size: 12.4px;
  }

  .member-role-select {
    min-height: 28px;
    height: 28px;
    padding: 0 24px 0 8px;
    border-radius: 7px;
    border: 1px solid var(--line);
    background-color: var(--input);
    background-position: right 7px center;
    color: var(--ink);
    font-size: 12px;
  }

  .share-primary-btn,
  .share-secondary-btn {
    height: 34px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    padding: 0 11px;
    border-radius: 7px;
    font-size: 12.4px;
    font-weight: 560;
    flex: none;
  }

  .share-primary-btn {
    background: var(--accent);
    color: var(--accent-ink);
  }

  .share-primary-btn:disabled {
    opacity: 0.55;
  }

  .share-secondary-btn {
    background: var(--card);
    color: var(--ink-soft);
    border: 1px solid var(--line);
  }

  .share-secondary-btn:hover:not(:disabled) {
    background: var(--row-hover);
  }

  .link-section {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding-top: 8px;
    border-top: 1px solid var(--line);
  }

  .link-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
  }

  .link-label {
    font-size: 12px;
    color: var(--popover-muted);
  }

  .generated-link-box {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px;
    border-radius: 8px;
    background: var(--input);
    border: 1px solid var(--line);
  }

  .generated-link-url {
    font-size: 11.4px;
    color: var(--ink);
    overflow-wrap: anywhere;
  }

  .generated-link-actions {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .link-expiry {
    font-size: 11px;
    color: var(--muted);
  }

  .share-error {
    padding: 7px 9px;
    border-radius: 7px;
    background: var(--danger-soft);
    color: var(--danger);
    font-size: 12px;
  }

  .members-wrap {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-top: 8px;
    border-top: 1px solid var(--line);
  }

  .members-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    font-size: 11.5px;
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--muted);
  }

  .members-count {
    font-variant-numeric: tabular-nums;
  }

  .members-empty {
    margin: 0;
    font-size: 12.2px;
    color: var(--muted);
  }

  .members-ul {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .member-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 6px 8px;
    border-radius: 8px;
    background: var(--paper);
    border: 1px solid var(--line);
    flex-wrap: wrap;
  }

  .member-info {
    display: flex;
    flex-direction: column;
    gap: 1px;
    min-width: 0;
    flex: 1;
  }

  .member-name-row {
    display: flex;
    align-items: center;
    gap: 5px;
  }

  .member-name {
    font-size: 12.6px;
    font-weight: 600;
    color: var(--ink);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .self-tag {
    font-size: 10.5px;
    padding: 0 5px;
    border-radius: 999px;
    background: var(--accent-soft);
    color: var(--accent);
    font-weight: 600;
  }

  .member-sub {
    font-size: 11.4px;
    color: var(--muted);
    overflow-wrap: anywhere;
  }

  .member-controls {
    display: flex;
    align-items: center;
    gap: 5px;
    flex: none;
  }

  .member-role-label {
    font-size: 11.5px;
    text-transform: capitalize;
    color: var(--muted);
    padding: 2px 6px;
    border-radius: 6px;
    background: var(--input);
  }

  .member-remove-btn {
    padding: 4px 7px;
    border-radius: 6px;
    font-size: 11.5px;
    color: var(--muted);
  }

  .member-remove-btn:hover:not(:disabled) {
    color: var(--danger);
    background: var(--danger-soft);
  }

  .inline-confirm {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }

  .confirm-yes-btn {
    padding: 4px 8px;
    border-radius: 6px;
    font-size: 11.5px;
    font-weight: 600;
    background: var(--danger);
    color: var(--danger-ink);
  }

  .confirm-no-btn {
    padding: 4px 7px;
    border-radius: 6px;
    font-size: 11.5px;
    color: var(--muted);
    background: var(--input);
  }
</style>
