import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  AssigneePicker,
  InviteAcceptView,
  ShareSheet,
  SharingStore,
  type MemberInfo,
  type ShareRole,
} from '..';
import type { Project, Task } from '../../../lib/engine';
import { AuthStore, type UserProfileResponse } from '../../auth';
import { ProjectView } from '../../projects';
import { TaskEditorCard, TaskRow } from '../../task-editor';

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

const ALICE_ID = 'aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa';
const BOB_ID = 'bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb';
const PROJ_ID = 'pppppppp-pppp-pppp-pppp-pppppppppppp';

function makeUser(id: string, username: string, displayName: string): UserProfileResponse {
  return {
    id,
    email: `${username}@example.com`,
    username,
    display_name: displayName,
    role: 'member',
    scopes: ['read', 'write_tasks', 'sync'],
    actor_type: 'human',
    forbid_hard_delete: false,
    totp_enabled: false,
    passkey_count: 0,
  };
}

function makeMember(
  userId: string,
  username: string,
  displayName: string,
  role: ShareRole,
): MemberInfo {
  return {
    user_id: userId,
    email: `${username}@example.com`,
    username,
    display_name: displayName,
    role,
    inherited_from_area: null,
    granted_by: ALICE_ID,
    created_at: 1_700_000_000_000,
    updated_at: 1_700_000_000_000,
  };
}

function makeProject(overrides: Partial<Project> = {}): Project {
  return {
    id: PROJ_ID,
    title: 'Shared Launch',
    notes: 'Coordinate launch checklist',
    area_id: null,
    planning: 'active',
    deadline: null,
    evening_intent: false,
    lifecycle: { status: 'open' },
    logged_at: null,
    trashed_at: null,
    tag_ids: [],
    created_by: ALICE_ID,
    updated_by: ALICE_ID,
    created_at: 1_700_000_000_000,
    updated_at: 1_700_000_000_000,
    ...overrides,
  };
}

function makeTask(id: string, overrides: Partial<Task> = {}): Task {
  return {
    id,
    title: `Task ${id}`,
    notes: 'Shared notes',
    processing: 'processed',
    parent: { project: { project_id: PROJ_ID, heading_id: null } },
    deadline: null,
    effort_minutes: null,
    lifecycle: { status: 'open' },
    logged_at: null,
    trashed_at: null,
    assignee_id: null,
    created_by: ALICE_ID,
    updated_by: ALICE_ID,
    completed_by: null,
    repeat_occurrence: null,
    source_url: null,
    tag_ids: [],
    created_at: 1_700_000_000_000,
    updated_at: 1_700_000_000_000,
    ...overrides,
  };
}

afterEach(() => {
  cleanup();
});

describe('ShareSheet', () => {
  it('invites collaborator, generates expiring invite link, changes role, and removes with inline confirm', async () => {
    let members: MemberInfo[] = [makeMember(ALICE_ID, 'alice', 'Alice', 'owner')];

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = (init?.method ?? 'GET').toUpperCase();

      if (url.endsWith(`/api/v1/shares/project/${PROJ_ID}/members`) && method === 'GET') {
        return jsonResponse({ members });
      }
      if (url.endsWith(`/api/v1/shares/project/${PROJ_ID}/invites`) && method === 'POST') {
        const body = JSON.parse(String(init?.body ?? '{}')) as {
          role: ShareRole;
          email?: string;
          username?: string;
        };
        if (body.username || body.email) {
          members = [...members, makeMember(BOB_ID, 'bob', 'Bob', body.role)];
          return jsonResponse(
            {
              kind: 'direct_grant',
              grant: {
                scope: { project: PROJ_ID },
                user_id: BOB_ID,
                role: body.role,
                granted_by: ALICE_ID,
                created_at: 1000,
                updated_at: 1000,
              },
            },
            201,
          );
        }
        return jsonResponse(
          {
            kind: 'token_invite',
            token: 'inv_tok_789',
            invite: {
              id: 'inv-1',
              scope: { project: PROJ_ID },
              role: body.role,
              token_hash: 'hash',
              created_by: ALICE_ID,
              max_uses: 1,
              use_count: 0,
              expires_at: Date.now() + 7 * 86_400_000,
              revoked_at: null,
              created_at: Date.now(),
            },
          },
          201,
        );
      }
      if (url.endsWith(`/api/v1/shares/project/${PROJ_ID}/members/${BOB_ID}`) && method === 'PATCH') {
        const body = JSON.parse(String(init?.body ?? '{}')) as { role: ShareRole };
        members = members.map((m) => (m.user_id === BOB_ID ? { ...m, role: body.role } : m));
        return jsonResponse({
          grant: {
            scope: { project: PROJ_ID },
            user_id: BOB_ID,
            role: body.role,
            granted_by: ALICE_ID,
            created_at: 1000,
            updated_at: 2000,
          },
        });
      }
      if (url.endsWith(`/api/v1/shares/project/${PROJ_ID}/members/${BOB_ID}`) && method === 'DELETE') {
        members = members.filter((m) => m.user_id !== BOB_ID);
        return jsonResponse({
          revoked: [{ user_id: BOB_ID, resource_type: 'project', resource_id: PROJ_ID }],
        });
      }
      return jsonResponse({ error: { code: 'not_found', message: 'not found' } }, 404);
    });

    const auth = new AuthStore(fetchMock as typeof fetch);
    auth.reset('https://tasks.example.com');
    auth.mode = 'authenticated';
    auth.user = makeUser(ALICE_ID, 'alice', 'Alice');

    const store = new SharingStore({
      getBaseUrl: () => auth.serverUrl,
      fetchImpl: fetchMock as typeof fetch,
    });

    render(ShareSheet, {
      props: {
        open: true,
        resourceType: 'project',
        resourceId: PROJ_ID,
        resourceName: 'Shared Launch',
        auth,
        store,
      },
    });

    expect(screen.getByTestId('share-private-today-note')).toHaveTextContent(
      'Everyone keeps their own private Today & This Evening plan.',
    );

    // Direct invite Bob as Editor
    await fireEvent.input(screen.getByTestId('share-invite-input'), {
      target: { value: 'bob' },
    });
    await fireEvent.click(screen.getByTestId('share-invite-submit'));

    expect(await screen.findByTestId(`share-member-${BOB_ID}`)).toBeInTheDocument();

    // Generate expiring invite link
    await fireEvent.click(screen.getByTestId('share-generate-link-btn'));
    expect(await screen.findByTestId('share-generated-link')).toHaveTextContent('/invite/inv_tok_789');

    // Change Bob's role to Viewer
    const roleSelect = screen.getByTestId(`share-role-${BOB_ID}`) as HTMLSelectElement;
    await fireEvent.change(roleSelect, { target: { value: 'viewer' } });
    await waitFor(() => {
      expect(store.getUserRole('project', PROJ_ID, BOB_ID)).toBe('viewer');
    });

    // Remove Bob with inline confirmation
    await fireEvent.click(screen.getByTestId(`share-remove-${BOB_ID}`));
    expect(screen.getByTestId(`share-confirm-${BOB_ID}`)).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId(`share-confirm-yes-${BOB_ID}`));

    await waitFor(() => {
      expect(screen.queryByTestId(`share-member-${BOB_ID}`)).not.toBeInTheDocument();
    });
  });

  it('clears generated invite link and invite input when resourceId changes or sheet closes', async () => {
    const OTHER_PROJ_ID = 'qqqqqqqq-qqqq-qqqq-qqqq-qqqqqqqqqqqq';
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = (init?.method ?? 'GET').toUpperCase();
      if (url.includes('/members') && method === 'GET') {
        return jsonResponse({ members: [makeMember(ALICE_ID, 'alice', 'Alice', 'owner')] });
      }
      if (url.includes('/invites') && method === 'POST') {
        return jsonResponse(
          {
            kind: 'token_invite',
            token: 'secret_link_proj_a',
            invite: {
              id: 'inv-clear-1',
              scope: { project: PROJ_ID },
              role: 'editor',
              token_hash: 'h',
              created_by: ALICE_ID,
              max_uses: 1,
              use_count: 0,
              expires_at: Date.now() + 86_400_000,
              revoked_at: null,
              created_at: Date.now(),
            },
          },
          201,
        );
      }
      return jsonResponse({}, 404);
    });

    const auth = new AuthStore(fetchMock as typeof fetch);
    auth.reset('https://tasks.example.com');
    auth.mode = 'authenticated';
    auth.user = makeUser(ALICE_ID, 'alice', 'Alice');

    const store = new SharingStore({
      auth,
      getBaseUrl: () => auth.serverUrl,
      fetchImpl: fetchMock as typeof fetch,
    });

    const { rerender } = render(ShareSheet, {
      props: {
        open: true,
        resourceType: 'project',
        resourceId: PROJ_ID,
        resourceName: 'Project A',
        auth,
        store,
      },
    });

    await fireEvent.input(screen.getByTestId('share-invite-input'), {
      target: { value: 'carol' },
    });
    await fireEvent.click(screen.getByTestId('share-generate-link-btn'));
    expect(await screen.findByTestId('share-generated-link')).toHaveTextContent('secret_link_proj_a');

    // Switch to another project -> link and input must reset immediately
    await rerender({
      open: true,
      resourceType: 'project',
      resourceId: OTHER_PROJ_ID,
      resourceName: 'Project B',
      auth,
      store,
    });

    await waitFor(() => {
      expect(screen.queryByTestId('share-generated-link-box')).not.toBeInTheDocument();
      expect((screen.getByTestId('share-invite-input') as HTMLInputElement).value).toBe('');
    });

    // Generate link again and close sheet -> closing must also reset link & input
    await fireEvent.input(screen.getByTestId('share-invite-input'), {
      target: { value: 'dave' },
    });
    await fireEvent.click(screen.getByTestId('share-generate-link-btn'));
    expect(await screen.findByTestId('share-generated-link')).toHaveTextContent('secret_link_proj_a');

    await rerender({
      open: false,
      resourceType: 'project',
      resourceId: OTHER_PROJ_ID,
      resourceName: 'Project B',
      auth,
      store,
    });
    await rerender({
      open: true,
      resourceType: 'project',
      resourceId: OTHER_PROJ_ID,
      resourceName: 'Project B',
      auth,
      store,
    });

    await waitFor(() => {
      expect(screen.queryByTestId('share-generated-link-box')).not.toBeInTheDocument();
      expect((screen.getByTestId('share-invite-input') as HTMLInputElement).value).toBe('');
    });
  });

  it('allows a non-owner collaborator to leave a shared resource with inline confirm', async () => {
    let members: MemberInfo[] = [
      makeMember(ALICE_ID, 'alice', 'Alice', 'owner'),
      makeMember(BOB_ID, 'bob', 'Bob', 'viewer'),
    ];
    let leftApiCalled = false;

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = (init?.method ?? 'GET').toUpperCase();
      if (url.endsWith(`/api/v1/shares/project/${PROJ_ID}/members`) && method === 'GET') {
        return jsonResponse({ members });
      }
      if (url.endsWith(`/api/v1/shares/project/${PROJ_ID}/members/${BOB_ID}`) && method === 'DELETE') {
        leftApiCalled = true;
        members = members.filter((m) => m.user_id !== BOB_ID);
        return jsonResponse({
          revoked: [{ user_id: BOB_ID, resource_type: 'project', resource_id: PROJ_ID }],
        });
      }
      return jsonResponse({}, 404);
    });

    const auth = new AuthStore(fetchMock as typeof fetch);
    auth.reset('https://tasks.example.com');
    auth.mode = 'authenticated';
    auth.user = makeUser(BOB_ID, 'bob', 'Bob');

    const store = new SharingStore({
      auth,
      getBaseUrl: () => auth.serverUrl,
      fetchImpl: fetchMock as typeof fetch,
    });
    store.seedMembers('project', PROJ_ID, members);

    const onClose = vi.fn();
    const onLeftResource = vi.fn();

    render(ShareSheet, {
      props: {
        open: true,
        resourceType: 'project',
        resourceId: PROJ_ID,
        resourceName: 'Shared Launch',
        auth,
        store,
        onClose,
        onLeftResource,
      },
    });

    // Non-owner cannot invite or remove others, but can Leave their own membership
    expect(screen.queryByTestId('share-invite-input')).not.toBeInTheDocument();
    expect(screen.queryByTestId(`share-remove-${ALICE_ID}`)).not.toBeInTheDocument();

    const leaveBtn = screen.getByTestId(`share-remove-${BOB_ID}`);
    expect(leaveBtn).toHaveTextContent('Leave');
    await fireEvent.click(leaveBtn);

    const confirmLeaveBtn = screen.getByTestId(`share-confirm-yes-${BOB_ID}`);
    expect(confirmLeaveBtn).toHaveTextContent('Leave');
    await fireEvent.click(confirmLeaveBtn);

    await waitFor(() => {
      expect(leftApiCalled).toBe(true);
      expect(onLeftResource).toHaveBeenCalledTimes(1);
      expect(onClose).toHaveBeenCalledTimes(1);
      expect(store.getUserRole('project', PROJ_ID, BOB_ID)).toBeNull();
    });
  });

  it('clears sharingStore members and userDirectory on sign-out even without wipeLocalCache', async () => {
    const fetchMock = vi.fn(async () => new Response(null, { status: 204 }));
    const auth = new AuthStore(fetchMock as typeof fetch);
    auth.reset('https://tasks.example.com');
    auth.mode = 'authenticated';
    auth.user = makeUser(ALICE_ID, 'alice', 'Alice');

    const store = new SharingStore({
      auth,
      getBaseUrl: () => auth.serverUrl,
      fetchImpl: fetchMock as typeof fetch,
    });
    store.seedMembers('project', PROJ_ID, [
      makeMember(ALICE_ID, 'alice', 'Alice', 'owner'),
      makeMember(BOB_ID, 'bob', 'Bob', 'viewer'),
    ]);

    expect(store.isShared('project', PROJ_ID)).toBe(true);
    expect(store.resolveDisplayName(BOB_ID)).toBe('Bob');

    // Sign out WITHOUT wiping local cache
    await auth.logout({ wipeLocalCache: false });

    expect(store.isShared('project', PROJ_ID)).toBe(false);
    expect(store.getDirectMembers('project', PROJ_ID)).toEqual([]);
    expect(store.resolveDisplayName(BOB_ID)).toBeNull();
  });
});

describe('InviteAcceptView', () => {
  it('prompts sign-in first when signed out and accepts invite when authenticated', async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = (init?.method ?? 'GET').toUpperCase();
      if (url.endsWith('/api/v1/auth/providers')) {
        return jsonResponse({
          local: { enabled: true },
          signup_policy: 'open',
          bootstrap_required: false,
          oidc: { enabled: false },
        });
      }
      if (url.endsWith('/api/v1/shares/invites/tok-abc/accept') && method === 'POST') {
        return jsonResponse({
          grant: {
            scope: { project: PROJ_ID },
            user_id: BOB_ID,
            role: 'viewer',
            granted_by: ALICE_ID,
            created_at: 1000,
            updated_at: 1000,
          },
        });
      }
      if (url.endsWith(`/api/v1/shares/project/${PROJ_ID}/members`)) {
        return jsonResponse({
          members: [
            makeMember(ALICE_ID, 'alice', 'Alice', 'owner'),
            makeMember(BOB_ID, 'bob', 'Bob', 'viewer'),
          ],
        });
      }
      return jsonResponse({}, 404);
    });

    const auth = new AuthStore(fetchMock as typeof fetch);
    auth.reset('https://tasks.example.com');
    const store = new SharingStore({
      getBaseUrl: () => auth.serverUrl,
      fetchImpl: fetchMock as typeof fetch,
    });
    const onAccepted = vi.fn();

    render(InviteAcceptView, {
      props: { token: 'tok-abc', auth, store, onAccepted },
    });

    // Signed out -> sign-in required
    expect(screen.getByTestId('invite-signin-required')).toBeInTheDocument();
    expect(screen.queryByTestId('invite-accept-btn')).not.toBeInTheDocument();

    // Become authenticated -> Accept button appears
    auth.mode = 'authenticated';
    auth.user = makeUser(BOB_ID, 'bob', 'Bob');

    const acceptBtn = await screen.findByTestId('invite-accept-btn');
    await fireEvent.click(acceptBtn);

    await waitFor(() => {
      expect(onAccepted).toHaveBeenCalledWith(
        expect.objectContaining({ resourceType: 'project', resourceId: PROJ_ID }),
      );
    });
  });
});

describe('AssigneePicker & TaskRow sharing visibility', () => {
  it('renders zero assignee pill on personal unshared tasks and renders @assignee only on shared tasks', async () => {
    const members = [
      makeMember(ALICE_ID, 'alice', 'Alice', 'owner'),
      makeMember(BOB_ID, 'bob', 'Bob', 'editor'),
    ];
    const onSelectAssignee = vi.fn();

    const { rerender } = render(AssigneePicker, {
      props: {
        isShared: false,
        assigneeId: null,
        members: [],
        onSelectAssignee,
      },
    });
    expect(screen.queryByTestId('pill-assignee')).not.toBeInTheDocument();

    await rerender({
      isShared: true,
      assigneeId: BOB_ID,
      members,
      onSelectAssignee,
    });

    const pill = screen.getByTestId('pill-assignee');
    expect(pill).toHaveTextContent('@bob');
    await fireEvent.click(pill);
    await fireEvent.click(screen.getByTestId(`assignee-opt-${ALICE_ID}`));
    expect(onSelectAssignee).toHaveBeenCalledWith(ALICE_ID);
  });

  it('shows Completed by meta in Logbook rows and hides assignee on unshared TaskRow', () => {
    const completedTask = makeTask('t-done', {
      assignee_id: BOB_ID,
      completed_by: ALICE_ID,
      lifecycle: { status: 'completed', at: Date.now() },
      logged_at: Date.now(),
    });

    render(TaskRow, {
      props: {
        context: {
          task: completedTask,
          tags: [],
          isEvening: false,
          isOverdue: false,
          isToday: false,
          showStopDate: true,
        },
        todayIso: '2026-11-28',
        isShared: true,
        assigneeLabel: '@bob',
        completedByLabel: 'Alice',
      },
    });

    expect(screen.getByTestId('row-assignee-t-done')).toHaveTextContent('@bob');
    expect(screen.getByTestId('row-completed-by-t-done')).toHaveTextContent('Completed by Alice');
  });
});

describe('Viewer read-only locking', () => {
  it('hides member count badge on personal ProjectView and enforces Read-only (Viewer) lock when viewer', () => {
    const project = makeProject();

    const { unmount } = render(ProjectView, {
      props: {
        project,
        tasks: [],
        plans: [],
        projects: [project],
        areas: [],
        tags: [],
        headings: [],
        todayIso: '2026-11-28',
        isShared: false,
        memberCount: 0,
        shareRole: null,
        onOpenShare: vi.fn(),
      },
    });

    expect(screen.getByTestId('project-share-btn')).toBeInTheDocument();
    expect(screen.queryByTestId('share-member-count')).not.toBeInTheDocument();
    expect(screen.queryByTestId('viewer-readonly-banner')).not.toBeInTheDocument();
    unmount();

    render(ProjectView, {
      props: {
        project,
        tasks: [],
        plans: [],
        projects: [project],
        areas: [],
        tags: [],
        headings: [],
        todayIso: '2026-11-28',
        isShared: true,
        memberCount: 2,
        shareRole: 'viewer',
        onOpenShare: vi.fn(),
      },
    });

    expect(screen.getByTestId('share-member-count')).toHaveTextContent('2');
    expect(screen.getByTestId('viewer-readonly-banner')).toHaveTextContent('Read-only (Viewer)');
    expect(screen.getByTestId('proj-plan-pill')).toBeDisabled();
    expect(screen.getByTestId('proj-deadline-pill')).toBeDisabled();
    expect(screen.getByTestId('proj-tags-pill')).toBeDisabled();
    expect(screen.queryByTestId('proj-add-heading-inline')).not.toBeInTheDocument();
  });

  it('blocks shared edits in TaskEditorCard for Viewer while allowing personal When/Today scheduling', async () => {
    const task = makeTask('t-view', { title: 'Review architecture', assignee_id: BOB_ID });
    const members = [
      makeMember(ALICE_ID, 'alice', 'Alice', 'owner'),
      makeMember(BOB_ID, 'bob', 'Bob', 'viewer'),
    ];
    const onSaveContent = vi.fn();
    const onToggleComplete = vi.fn();
    const onSelectWhen = vi.fn();

    render(TaskEditorCard, {
      props: {
        task,
        todayIso: '2026-11-28',
        allTags: [],
        projects: [makeProject()],
        areas: [],
        headings: [],
        isShared: true,
        readOnly: true,
        shareMembers: members,
        onSaveContent,
        onToggleComplete,
        onSelectWhen,
        onClearWhen: vi.fn(),
        onSelectDeadline: vi.fn(),
        onMoveTask: vi.fn(),
        onCreateProjectAndMove: vi.fn(),
        onToggleTag: vi.fn(),
        onCreateAndAttachTag: vi.fn(),
        onSetEffort: vi.fn(),
        onSetReminder: vi.fn(),
        onSaveRepeat: vi.fn(),
        onDuplicate: vi.fn(),
        onConvertToProject: vi.fn(),
        onToggleCancel: vi.fn(),
        onTrash: vi.fn(),
        onClose: vi.fn(),
      },
    });

    expect(screen.getByTestId('editor-viewer-lock')).toHaveTextContent('Read-only (Viewer)');
    expect(screen.getByTestId('task-editor-title')).toBeDisabled();
    expect(screen.getByTestId('task-editor-notes')).toBeDisabled();
    expect(screen.getByTestId('pill-assignee')).toBeDisabled();
    expect(screen.queryByTestId('editor-more-btn')).not.toBeInTheDocument();

    // Personal When pill MUST remain enabled so Viewer can plan into their own Today & This Evening
    const whenBtn = screen.getByTestId('pill-when');
    expect(whenBtn).not.toBeDisabled();
    await fireEvent.click(whenBtn);
    const todayOpt = await screen.findByTestId('when-preset-today');
    await fireEvent.click(todayOpt);

    expect(onSelectWhen).toHaveBeenCalledWith('t-view', { scheduled: '2026-11-28' }, false);

    await fireEvent.click(whenBtn);
    const eveningOpt = await screen.findByTestId('when-preset-evening');
    await fireEvent.click(eveningOpt);

    expect(onSelectWhen).toHaveBeenCalledWith('t-view', { scheduled: '2026-11-28' }, true);
    expect(onSaveContent).not.toHaveBeenCalled();
    expect(onToggleComplete).not.toHaveBeenCalled();
  });

  it('disables TaskRow completion checkbox, drag grip, and Space completion when readOnly', async () => {
    const task = makeTask('t-ro', { title: 'Locked shared task' });
    const onToggleComplete = vi.fn();
    const onExpand = vi.fn();

    render(TaskRow, {
      props: {
        context: {
          task,
          tags: [],
          isEvening: false,
          isOverdue: false,
          isToday: false,
        },
        todayIso: '2026-11-28',
        isShared: true,
        readOnly: true,
        onToggleComplete,
        onExpand,
      },
    });

    const row = screen.getByTestId('engine-task-row');
    expect(row).toHaveAttribute('draggable', 'false');
    expect(screen.queryByTestId('drag-grip-t-ro')).not.toBeInTheDocument();

    const checkbox = screen.getByRole('button', { name: 'Complete "Locked shared task"' });
    expect(checkbox).toBeDisabled();
    await fireEvent.click(checkbox);
    await fireEvent.keyDown(row, { key: ' ' });
    expect(onToggleComplete).not.toHaveBeenCalled();

    // Viewer can still expand the task to view details and schedule into personal Today/Evening
    await fireEvent.keyDown(row, { key: 'Enter' });
    expect(onExpand).toHaveBeenCalledWith('t-ro');
  });
});
