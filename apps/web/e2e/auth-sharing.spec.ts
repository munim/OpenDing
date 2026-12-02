import { expect, test, type Page } from '@playwright/test';

const ALICE = {
  id: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',
  email: 'alice@example.com',
  username: 'alice',
  display_name: 'Alice',
  role: 'admin' as const,
  scopes: ['read', 'write_tasks', 'sync', 'admin'],
  actor_type: 'human' as const,
  forbid_hard_delete: false,
  totp_enabled: false,
  passkey_count: 1,
};

const BOB = {
  id: 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb',
  email: 'bob@example.com',
  username: 'bob',
  display_name: 'Bob',
  role: 'member' as const,
  scopes: ['read', 'write_tasks', 'sync'],
  actor_type: 'human' as const,
  forbid_hard_delete: false,
  totp_enabled: false,
  passkey_count: 0,
};

interface MockMember {
  user_id: string;
  email: string;
  username: string;
  display_name: string;
  role: 'owner' | 'editor' | 'viewer';
  inherited_from_area: string | null;
  granted_by: string;
  created_at: number;
  updated_at: number;
}

interface MockTokenSummary {
  id: string;
  name: string;
  token_prefix: string;
  scopes: string[];
  expires_at: number | null;
  last_used_at: number | null;
  created_at: number;
}

async function setupMockBackend(page: Page) {
  let activeUser: typeof ALICE | typeof BOB | null = null;
  const membersByResource = new Map<string, MockMember[]>();
  const tokens: MockTokenSummary[] = [];
  let syncSeq = 0;
  const syncProjects = new Map<string, Record<string, unknown>>();
  const syncTasks = new Map<string, Record<string, unknown>>();
  const syncPlans = new Map<string, Record<string, unknown>>();

  await page.routeWebSocket('**/api/v1/realtime/ws**', () => {
    // Keep WebSocket open cleanly during mock E2E runs.
  });

  await page.route('**/api/v1/**', async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname;
    const method = req.method().toUpperCase();

    if (path === '/api/v1/auth/providers' && method === 'GET') {
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          local: { enabled: true },
          signup_policy: 'open',
          bootstrap_required: false,
          oidc: { enabled: true, provider: 'authentik', display_name: 'Authentik SSO' },
        }),
      });
      return;
    }

    if (path === '/api/v1/auth/login' && method === 'POST') {
      const body = JSON.parse(req.postData() ?? '{}') as { email?: string };
      const ident = (body.email ?? '').toLowerCase();
      if (ident.includes('bob')) {
        activeUser = BOB;
      } else {
        activeUser = ALICE;
      }
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          user: activeUser,
          expires_at_ms: Date.now() + 86_400_000,
        }),
      });
      return;
    }

    if (path === '/api/v1/auth/logout' && method === 'POST') {
      activeUser = null;
      await route.fulfill({ status: 204, body: '' });
      return;
    }

    if (path === '/api/v1/auth/me' && method === 'GET') {
      if (!activeUser) {
        await route.fulfill({
          status: 401,
          contentType: 'application/json',
          body: JSON.stringify({ code: 'unauthorized', message: 'Not authenticated' }),
        });
        return;
      }
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify(activeUser),
      });
      return;
    }

    if (path === '/api/v1/tokens' && method === 'GET') {
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ items: tokens }),
      });
      return;
    }

    if (path === '/api/v1/tokens' && method === 'POST') {
      const body = JSON.parse(req.postData() ?? '{}') as {
        name: string;
        scopes: string[];
        expires_at?: number | null;
      };
      const summary: MockTokenSummary = {
        id: `tok-${tokens.length + 1}`,
        name: body.name,
        token_prefix: 'od_pat_e2e123',
        scopes: body.scopes,
        expires_at: body.expires_at ?? null,
        last_used_at: null,
        created_at: Date.now(),
      };
      tokens.unshift(summary);
      await route.fulfill({
        status: 201,
        contentType: 'application/json',
        body: JSON.stringify({
          token: 'od_pat_e2e123_ONE_TIME_SECRET_TOKEN',
          summary,
        }),
      });
      return;
    }

    if (path.startsWith('/api/v1/tokens/') && method === 'DELETE') {
      const id = decodeURIComponent(path.slice('/api/v1/tokens/'.length));
      const idx = tokens.findIndex((t) => t.id === id);
      if (idx >= 0) tokens.splice(idx, 1);
      await route.fulfill({ status: 204, body: '' });
      return;
    }

    const membersMatch = /^\/api\/v1\/shares\/(area|project)\/([^/]+)\/members$/.exec(path);
    if (membersMatch && method === 'GET') {
      const key = `${membersMatch[1]}:${membersMatch[2]}`;
      const list = membersByResource.get(key) ?? [];
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ members: list }),
      });
      return;
    }

    const inviteMatch = /^\/api\/v1\/shares\/(area|project)\/([^/]+)\/invites$/.exec(path);
    if (inviteMatch && method === 'POST') {
      const resType = inviteMatch[1] as 'area' | 'project';
      const resId = inviteMatch[2]!;
      const key = `${resType}:${resId}`;
      const body = JSON.parse(req.postData() ?? '{}') as {
        role: 'owner' | 'editor' | 'viewer';
        email?: string;
        username?: string;
      };

      const existing = membersByResource.get(key) ?? [
        {
          user_id: ALICE.id,
          email: ALICE.email,
          username: ALICE.username,
          display_name: ALICE.display_name,
          role: 'owner',
          inherited_from_area: null,
          granted_by: ALICE.id,
          created_at: Date.now(),
          updated_at: Date.now(),
        },
      ];

      if (body.username || body.email) {
        const next: MockMember[] = [
          ...existing.filter((m) => m.user_id !== BOB.id),
          {
            user_id: BOB.id,
            email: BOB.email,
            username: BOB.username,
            display_name: BOB.display_name,
            role: body.role,
            inherited_from_area: null,
            granted_by: ALICE.id,
            created_at: Date.now(),
            updated_at: Date.now(),
          },
        ];
        membersByResource.set(key, next);
        await route.fulfill({
          status: 201,
          contentType: 'application/json',
          body: JSON.stringify({
            kind: 'direct_grant',
            grant: {
              scope: resType === 'project' ? { project: resId } : { area: resId },
              user_id: BOB.id,
              role: body.role,
              granted_by: ALICE.id,
              created_at: Date.now(),
              updated_at: Date.now(),
            },
          }),
        });
        return;
      }

      await route.fulfill({
        status: 201,
        contentType: 'application/json',
        body: JSON.stringify({
          kind: 'token_invite',
          token: 'e2e_invite_tok_42',
          invite: {
            id: 'inv-e2e-1',
            scope: resType === 'project' ? { project: resId } : { area: resId },
            role: body.role,
            token_hash: 'hash',
            created_by: ALICE.id,
            max_uses: 1,
            use_count: 0,
            expires_at: Date.now() + 7 * 86_400_000,
            revoked_at: null,
            created_at: Date.now(),
          },
        }),
      });
      return;
    }

    if (path === '/api/v1/sync/snapshot' && method === 'GET') {
      const uid = activeUser?.id ?? '';
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          protocol_version: 1,
          entities: {
            tasks: Array.from(syncTasks.values()),
            projects: Array.from(syncProjects.values()),
            areas: [],
            headings: [],
            checklist_items: [],
            tags: [],
            reminders: [],
            repeat_templates: [],
            external_refs: [],
          },
          user_task_plans: Array.from(syncPlans.values()).filter((p) => p.user_id === uid),
          order_entries: [],
          shares: [],
          latest_seq: syncSeq,
          compaction_watermark: 0,
          server_time_ms: Date.now(),
        }),
      });
      return;
    }

    if (path === '/api/v1/sync/push' && method === 'POST') {
      const body = JSON.parse(req.postData() ?? '{}') as {
        ops?: Array<{
          op_id: string;
          actor_id: string;
          timestamp_ms: number;
          action: Record<string, unknown>;
        }>;
      };
      const accepted: string[] = [];
      for (const env of body.ops ?? []) {
        syncSeq += 1;
        accepted.push(env.op_id);
        const action = env.action;
        if (action.type === 'create_project' && typeof action.project_id === 'string') {
          syncProjects.set(action.project_id, {
            id: action.project_id,
            title: action.title ?? '',
            notes: action.notes ?? '',
            area_id: action.area_id ?? null,
            planning: action.planning ?? 'active',
            deadline: action.deadline ?? null,
            evening_intent: false,
            lifecycle: { status: 'open' },
            logged_at: null,
            trashed_at: null,
            tag_ids: Array.isArray(action.tag_ids) ? action.tag_ids : [],
            created_by: env.actor_id,
            updated_by: env.actor_id,
            created_at: env.timestamp_ms,
            updated_at: env.timestamp_ms,
          });
        } else if (action.type === 'create_task' && typeof action.task_id === 'string') {
          syncTasks.set(action.task_id, {
            id: action.task_id,
            title: action.title ?? '',
            notes: action.notes ?? '',
            processing: action.processing ?? 'inbox',
            parent: action.parent ?? null,
            deadline: action.deadline ?? null,
            effort_minutes: action.effort_minutes ?? null,
            lifecycle: { status: 'open' },
            logged_at: null,
            trashed_at: null,
            assignee_id: action.assignee_id ?? null,
            created_by: env.actor_id,
            updated_by: env.actor_id,
            completed_by: null,
            repeat_occurrence: null,
            source_url: action.source_url ?? null,
            tag_ids: Array.isArray(action.tag_ids) ? action.tag_ids : [],
            created_at: env.timestamp_ms,
            updated_at: env.timestamp_ms,
          });
        } else if (action.type === 'update_task_content' && typeof action.task_id === 'string') {
          const existing = syncTasks.get(action.task_id);
          if (existing) {
            if (typeof action.title === 'string') existing.title = action.title;
            if (typeof action.notes === 'string') existing.notes = action.notes;
            const assigneePatch = action.assignee_id as { set?: string } | 'clear' | 'unchanged';
            if (assigneePatch === 'clear') existing.assignee_id = null;
            else if (typeof assigneePatch === 'object' && assigneePatch && 'set' in assigneePatch) {
              existing.assignee_id = assigneePatch.set ?? null;
            }
            existing.updated_at = env.timestamp_ms;
          }
        } else if (action.type === 'assign_personal_plan' && typeof action.task_id === 'string') {
          const uid = String(action.user_id ?? env.actor_id);
          syncPlans.set(`${uid}:${action.task_id}`, {
            user_id: uid,
            task_id: action.task_id,
            planning: action.planning ?? 'active',
            evening_intent: Boolean(action.evening_intent),
            today_order: null,
            updated_at: env.timestamp_ms,
          });
        }
      }
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          protocol_version: 1,
          accepted_op_ids: accepted,
          duplicate_op_ids: [],
          rejected: [],
          latest_seq: syncSeq,
          acks: accepted.map((opId) => ({
            op_id: opId,
            server_seq: syncSeq,
            status: 'applied',
          })),
          server_cursor: syncSeq,
          server_time_ms: Date.now(),
        }),
      });
      return;
    }

    if (path === '/api/v1/sync/pull' && method === 'GET') {
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          protocol_version: 1,
          ops: [],
          revoked_scopes: [],
          next_seq: syncSeq,
          next_cursor: syncSeq,
          has_more: false,
          latest_seq: syncSeq,
          server_time_ms: Date.now(),
        }),
      });
      return;
    }

    if (path === '/api/v1/calendar/events' && method === 'GET') {
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ events: [] }),
      });
      return;
    }

    if (path === '/api/v1/calendar/feeds' && method === 'GET') {
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ feeds: [] }),
      });
      return;
    }

    if (path === '/api/v1/calendar/outbound' && method === 'GET') {
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          enabled: false,
          feed_url: null,
          scope: 'scheduled_and_deadlines',
          include_notes: false,
        }),
      });
      return;
    }

    if (path === '/api/v1/notifications/channels' && method === 'GET') {
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ channels: [] }),
      });
      return;
    }

    if (path === '/api/v1/notifications/vapid-public-key' && method === 'GET') {
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ public_key: null }),
      });
      return;
    }

    if (path === '/api/v1/integrations/email' && method === 'GET') {
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ inboxes: [] }),
      });
      return;
    }

    if (path === '/api/v1/webhooks' && method === 'GET') {
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ webhooks: [] }),
      });
      return;
    }

    await route.fulfill({
      status: 404,
      contentType: 'application/json',
      body: JSON.stringify({ code: 'not_found', message: `Unhandled mock route: ${method} ${path}` }),
    });
  });
}

async function openPreferences(page: Page, isPhone: boolean): Promise<void> {
  if (isPhone) {
    await page.getByTestId('mtab-lists').click();
    await expect(page.getByTestId('mobile-lists-drawer')).toBeVisible();
    await page.getByTestId('drawer-prefs-btn').click();
  } else {
    await page.getByTestId('surface-options-trigger').click();
    await expect(page.getByTestId('options-surface')).toBeVisible();
    await page.getByTestId('open-preferences-view').click();
  }
  await expect(page.getByTestId('preferences-view')).toBeVisible();
}

async function createProject(page: Page, isPhone: boolean, title: string): Promise<void> {
  if (isPhone) {
    await page.getByTestId('mtab-lists').click();
    await expect(page.getByTestId('mobile-lists-drawer')).toBeVisible();
    await page.getByTestId('drawer-new-list-trigger').click();
  } else {
    await page.getByTestId('new-list-trigger').click();
  }
  await expect(page.getByTestId('inline-list-creator')).toBeVisible();
  await page.getByTestId('rc-name').fill(title);
  await page.getByTestId('rc-save').click();
  await expect(page.getByTestId('special-view-project')).toBeVisible();
}

async function openProjectByName(page: Page, isPhone: boolean, title: string): Promise<void> {
  if (isPhone) {
    await page.getByTestId('mtab-lists').click();
    await expect(page.getByTestId('mobile-lists-drawer')).toBeVisible();
    await page.getByTestId('mobile-lists-drawer').getByRole('button', { name: new RegExp(title) }).click();
  } else {
    await page.getByTestId('sidebar').getByRole('button', { name: new RegExp(title) }).click();
  }
  await expect(page.getByTestId('special-view-project')).toBeVisible();
}

async function openToday(page: Page, isPhone: boolean): Promise<void> {
  if (isPhone) {
    await page.getByTestId('mtab-today').click();
  } else {
    await page.getByTestId('nav-today').click();
  }
  await expect(page.getByTestId('today-view')).toBeVisible();
}

async function expectZeroOverflow(page: Page): Promise<void> {
  const overflow = await page.evaluate(() => ({
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth: window.innerWidth,
  }));
  expect(overflow.scrollWidth).toBeLessThanOrEqual(overflow.innerWidth);
}

test('User A invites User B to a Project, assigns task, enforces Viewer read-only lock, and keeps Today private', async ({
  page,
}, testInfo) => {
  const isPhone = testInfo.project.name === 'phone';
  const consoleErrors: string[] = [];
  const pageErrors: string[] = [];

  page.on('console', (msg) => {
    if (msg.type() === 'error') {
      consoleErrors.push(msg.text());
    }
  });
  page.on('pageerror', (err) => {
    pageErrors.push(err.message);
  });

  await setupMockBackend(page);
  await page.goto('/');
  await expect(page.getByTestId('workspace-sheet')).toBeVisible();
  await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');

  // 1. User A (Alice) opens Preferences, signs in via AuthScreen, and manages a scoped PAT
  await openPreferences(page, isPhone);
  await page.getByTestId('pref-cat-account').click();
  await expect(page.getByTestId('account-status-badge')).toHaveText('Local-only');
  await expectZeroOverflow(page);

  await page.getByTestId('account-signin-btn').click();
  await expect(page.getByTestId('auth-screen')).toBeVisible();
  await expect(page.getByTestId('auth-oidc-btn')).toContainText('Authentik SSO');

  await page.getByTestId('auth-email').fill('alice@example.com');
  await page.getByTestId('auth-password').fill('alice-secret-password');
  await page.getByTestId('auth-submit-btn').click();

  await expect(page.getByTestId('account-status-badge')).toHaveText('Signed in');
  await expect(page.getByTestId('account-display-name')).toHaveText('Alice');

  // Create MCP PAT -> verify hard-delete guard note, 1-time plaintext, dismiss, and revoke
  await page.getByTestId('pat-scope-mcp').check();
  await expect(page.getByTestId('pat-mcp-guard-note')).toContainText('forbid_hard_delete: true');
  await page.getByTestId('pat-name-input').fill('Agent MCP');
  await page.getByTestId('pat-create-btn').click();

  await expect(page.getByTestId('pat-plaintext-value')).toHaveText('od_pat_e2e123_ONE_TIME_SECRET_TOKEN');
  await expectZeroOverflow(page);
  await page.getByTestId('pat-dismiss-btn').click();
  await expect(page.getByTestId('pat-plaintext-box')).toHaveCount(0);

  await page.getByTestId('pat-revoke-tok-1').click();
  await expect(page.getByTestId('pat-item-tok-1')).toHaveCount(0);

  await page.getByTestId('preferences-close').click();
  await expect(page.getByTestId('preferences-view')).toHaveCount(0);

  // 2. User A creates a Project, verifies zero member count before sharing, adds task & plans into Alice's Today
  await createProject(page, isPhone, 'Shared Roadmap');
  await expect(page.getByTestId('share-member-count')).toHaveCount(0);

  if (isPhone) {
    await page.getByTestId('mtab-add').click();
    await expect(page.getByTestId('qe-card')).toBeVisible();
    await page.getByTestId('mob-quick-entry-input').fill('Draft launch spec');
    await page.getByTestId('mob-quick-entry-submit').click();
    await expect(page.getByTestId('qe-card')).toBeHidden();
  } else {
    await page.getByTestId('dock-new-task').click();
    await expect(page.getByTestId('qe-card')).toBeVisible();
    await page.getByTestId('qe-title').fill('Draft launch spec');
    await page.getByTestId('qe-save').click();
    await expect(page.getByTestId('qe-card')).toBeHidden();
  }
  const taskRow = page.getByTestId('engine-task-row').filter({ hasText: 'Draft launch spec' });
  await expect(taskRow).toBeVisible();

  // Personal/unshared task has ZERO assignee pill when opened
  if (isPhone) {
    await taskRow.click();
    await taskRow.click();
  } else {
    await taskRow.dblclick();
  }
  await expect(page.getByTestId('pill-assignee')).toHaveCount(0);

  // Schedule "Draft launch spec" into Alice's Today
  if (isPhone) {
    await page.getByTestId('mob-pill-when').click();
    await page.getByTestId('when-preset-today').click();
    await page.getByTestId('inline-task-editor-done').click();
  } else {
    await page.getByTestId('pill-when').click();
    await page.getByTestId('when-preset-today').click();
    await page.getByTestId('proj-effort-sum').click();
  }

  await openToday(page, isPhone);
  await expect(page.getByTestId('today-view')).toContainText('Draft launch spec');

  // 3. User A shares "Shared Roadmap" with User B (Bob) as Viewer & assigns task to @bob
  await openProjectByName(page, isPhone, 'Shared Roadmap');
  await page.getByTestId('project-share-btn').click();
  await expect(page.getByTestId('share-sheet')).toBeVisible();
  await expect(page.getByTestId('share-private-today-note')).toContainText(
    'Everyone keeps their own private Today & This Evening plan.',
  );
  await expectZeroOverflow(page);

  await page.getByTestId('share-invite-input').fill('bob@example.com');
  await page.getByTestId('share-invite-role').selectOption('viewer');
  await page.getByTestId('share-invite-submit').click();

  await expect(page.getByTestId(`share-member-${BOB.id}`)).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('share-member-count')).toHaveText('2');

  // Assign "Draft launch spec" to @bob
  const sharedTaskRow = page.getByTestId('engine-task-row').filter({ hasText: 'Draft launch spec' });
  if (isPhone) {
    await sharedTaskRow.click();
    await sharedTaskRow.click();
  } else {
    await sharedTaskRow.dblclick();
  }
  await expect(page.getByTestId('pill-assignee')).toBeVisible();
  await page.getByTestId('pill-assignee').click();
  await page.getByTestId(`assignee-opt-${BOB.id}`).click();
  await expect(page.getByTestId('pill-assignee')).toContainText('@bob');
  // Click outside editor card to close it cleanly
  if (isPhone) {
    await page.getByTestId('mobile-compact-header').click({ position: { x: 10, y: 10 } });
  } else {
    await page.getByTestId('proj-effort-sum').click();
  }
  await expect(sharedTaskRow).toContainText('@bob');

  // 4. Switch account from User A (Alice) to User B (Bob) without wiping local workspace
  await openPreferences(page, isPhone);
  // Also verify Graphite Dark theme parity on Preferences + Account & PAT sections
  await page.getByTestId('pref-theme-graphite').click();
  await expectZeroOverflow(page);
  await page.getByTestId('pref-cat-account').click();
  await page.getByTestId('account-signout-btn').click();
  await expect(page.getByTestId('account-status-badge')).toHaveText('Local-only');

  await page.getByTestId('account-signin-btn').click();
  await page.getByTestId('auth-email').fill('bob@example.com');
  await page.getByTestId('auth-password').fill('bob-secret-password');
  await page.getByTestId('auth-submit-btn').click();
  await expect(page.getByTestId('account-display-name')).toHaveText('Bob');
  await page.getByTestId('preferences-close').click();
  await expect(page.getByTestId('preferences-view')).toHaveCount(0);

  // 5. Verify User A's Today schedule NEVER appears in User B's Today!
  await openToday(page, isPhone);
  await expect(page.getByTestId('today-view')).not.toContainText('Draft launch spec');

  // 6. Verify User B sees Read-only (Viewer) lock on "Shared Roadmap", yet CAN schedule into Bob's own Today
  await openProjectByName(page, isPhone, 'Shared Roadmap');
  await expect(page.getByTestId('viewer-readonly-banner')).toContainText('Read-only (Viewer)');
  if (!isPhone) {
    await expect(page.getByTestId('proj-plan-pill')).toBeDisabled();
    await expect(page.getByTestId('proj-deadline-pill')).toBeDisabled();
  }
  await expect(page.getByTestId('quick-capture-input')).toHaveCount(0);
  await expectZeroOverflow(page);

  // Viewer opening Quick Entry from read-only Shared Roadmap defaults to Inbox and hides Shared Roadmap from destinations
  if (isPhone) {
    await page.getByTestId('mtab-add').click();
  } else {
    await page.getByTestId('dock-new-task').click();
  }
  await expect(page.getByTestId('qe-card')).toBeVisible();
  await expect(page.getByTestId('qe-dest-pill')).toContainText('Inbox');
  await page.getByTestId('qe-dest-pill').click();
  await expect(page.getByTestId('qe-pop-dest')).toBeVisible();
  await expect(page.getByTestId('qe-pop-dest')).not.toContainText('Shared Roadmap');
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('qe-pop-dest')).toBeHidden();
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('qe-card')).toBeHidden();

  const bobTaskRow = page.getByTestId('engine-task-row').filter({ hasText: 'Draft launch spec' });
  if (isPhone) {
    await bobTaskRow.click();
    await bobTaskRow.click();
  } else {
    await bobTaskRow.dblclick();
  }
  await expect(page.getByTestId('editor-viewer-lock')).toContainText('Read-only (Viewer)');
  await expect(page.getByTestId('task-editor-title')).toBeDisabled();
  await expect(page.getByTestId('pill-assignee')).toBeDisabled();

  // Viewer CAN still manage their own personal Today plan
  await page.getByTestId('pill-when').click();
  await page.getByTestId('when-preset-today').click();
  if (isPhone) {
    await page.getByTestId('viewer-readonly-banner').click();
  } else {
    await page.getByTestId('proj-effort-sum').click();
  }

  await openToday(page, isPhone);
  await expect(page.getByTestId('today-view')).toContainText('Draft launch spec');

  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);
});
