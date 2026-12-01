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

interface MockAuthSyncController {
  setSessionExpired(expired: boolean): void;
  getPushedActionTypes(): string[];
  getPushedTitles(): string[];
  getPasskeyFinishCalls(): number;
}

async function setupLoginUxBackend(page: Page): Promise<MockAuthSyncController> {
  let activeUser: typeof ALICE | null = null;
  let sessionExpired = false;
  let syncSeq = 0;
  let passkeyFinishCalls = 0;
  const pushedActionTypes: string[] = [];
  const pushedTitles: string[] = [];
  const syncTasks = new Map<string, Record<string, unknown>>();
  const syncPlans = new Map<string, Record<string, unknown>>();

  await page.routeWebSocket('**/api/v1/realtime/ws**', () => {
    // Keep WS cleanly open in mock backend.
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
          passkeys: { enabled: true },
          signup_policy: 'open',
          bootstrap_required: false,
          oidc: { enabled: true, provider: 'authentik', display_name: 'Authentik SSO' },
        }),
      });
      return;
    }

    if (path === '/api/v1/auth/login' && method === 'POST') {
      activeUser = ALICE;
      sessionExpired = false;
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

    if (path === '/api/v1/auth/passkeys/login/start' && method === 'POST') {
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          challenge_id: 'chg-e2e-1',
          challenge: 'AQIDBA',
          rp_id: url.hostname,
          allow_credentials: [],
        }),
      });
      return;
    }

    if (path === '/api/v1/auth/passkeys/login/finish' && method === 'POST') {
      passkeyFinishCalls += 1;
      activeUser = ALICE;
      sessionExpired = false;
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
      sessionExpired = false;
      await route.fulfill({ status: 204, body: '' });
      return;
    }

    if (path === '/api/v1/auth/me' && method === 'GET') {
      if (!activeUser || sessionExpired) {
        await route.fulfill({
          status: 401,
          contentType: 'application/json',
          body: JSON.stringify({ code: 'unauthorized', message: 'Session expired' }),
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

    if (path === '/api/v1/sync/snapshot' && method === 'GET') {
      if (!activeUser || sessionExpired) {
        await route.fulfill({
          status: 401,
          contentType: 'application/json',
          body: JSON.stringify({ code: 'unauthorized', message: 'Session expired' }),
        });
        return;
      }
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({
          protocol_version: 1,
          entities: {
            tasks: Array.from(syncTasks.values()),
            projects: [],
            areas: [],
            headings: [],
            checklist_items: [],
            tags: [],
            reminders: [],
            repeat_templates: [],
            external_refs: [],
          },
          user_task_plans: Array.from(syncPlans.values()),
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
      if (!activeUser || sessionExpired) {
        await route.fulfill({
          status: 401,
          contentType: 'application/json',
          body: JSON.stringify({ code: 'unauthorized', message: 'Session expired' }),
        });
        return;
      }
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
        if (typeof action.type === 'string') {
          pushedActionTypes.push(action.type);
        }
        if (action.type === 'create_task' && typeof action.task_id === 'string') {
          if (typeof action.title === 'string') pushedTitles.push(action.title);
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
          if (typeof action.title === 'string') {
            pushedTitles.push(action.title);
            if (existing) existing.title = action.title;
          }
          if (typeof action.notes === 'string' && existing) {
            existing.notes = action.notes;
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
      if (!activeUser || sessionExpired) {
        await route.fulfill({
          status: 401,
          contentType: 'application/json',
          body: JSON.stringify({ code: 'unauthorized', message: 'Session expired' }),
        });
        return;
      }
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

    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({}),
    });
  });

  return {
    setSessionExpired(expired: boolean) {
      sessionExpired = expired;
    },
    getPushedActionTypes() {
      return [...pushedActionTypes];
    },
    getPushedTitles() {
      return [...pushedTitles];
    },
    getPasskeyFinishCalls() {
      return passkeyFinishCalls;
    },
  };
}

test.describe('Issue #56 Login UX, First-Run Welcome & In-Place Auth Recovery', () => {
  test('first-run welcome prompt offers Continue locally (persisted) and Sign in to server', async ({
    page,
    context,
  }, testInfo) => {
    test.skip(testInfo.project.name !== 'desktop', 'Desktop login UX verification');

    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on('console', (msg) => {
      if (msg.type() === 'error') consoleErrors.push(msg.text());
    });
    page.on('pageerror', (err) => pageErrors.push(err.message));

    await setupLoginUxBackend(page);
    await page.goto('/');
    await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');

    // Unobtrusive first-run welcome card appears on empty local launch
    const welcome = page.getByTestId('first-run-welcome-modal');
    await expect(welcome).toBeVisible();

    // Continue locally dismisses welcome and persists across reload
    await page.getByTestId('first-run-continue-local').click();
    await expect(welcome).toHaveCount(0);

    await page.reload();
    await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');
    await expect(page.getByTestId('first-run-welcome-modal')).toHaveCount(0);

    // Fresh page with cleared first-run flag: Sign in to server opens AuthScreen with smart collapsed URL
    const freshPage = await context.newPage();
    await freshPage.addInitScript(() => {
      window.localStorage.removeItem('opending-first-run-completed');
      window.localStorage.removeItem('opending-auth-mode');
    });
    await setupLoginUxBackend(freshPage);
    await freshPage.goto('/');
    await expect(freshPage.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');
    await expect(freshPage.getByTestId('first-run-welcome-modal')).toBeVisible();

    await freshPage.getByTestId('first-run-sign-in').click();
    await expect(freshPage.getByTestId('first-run-welcome-modal')).toHaveCount(0);
    await expect(freshPage.getByTestId('auth-screen')).toBeVisible();
    await expect(freshPage.getByTestId('auth-server-compact')).toBeVisible();
    await expect(freshPage.getByTestId('auth-server-url')).toHaveCount(0);

    await freshPage.close();
    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  test('sidebar footer, SyncStatusPill Sign in CTA, smart Change server toggle, password toggle, and Passkey sign-in', async ({
    page,
  }, testInfo) => {
    test.skip(testInfo.project.name !== 'desktop', 'Desktop login UX verification');

    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on('console', (msg) => {
      if (msg.type() === 'error') consoleErrors.push(msg.text());
    });
    page.on('pageerror', (err) => pageErrors.push(err.message));

    await page.addInitScript(() => {
      window.localStorage.setItem('opending-first-run-completed', '1');
      const enc = new TextEncoder();
      Object.defineProperty(navigator, 'credentials', {
        configurable: true,
        value: {
          get: async () => ({
            id: 'cred-e2e-1',
            rawId: new Uint8Array([1, 2, 3, 4]).buffer,
            response: {
              clientDataJSON: enc.encode('{"type":"webauthn.get"}').buffer,
              authenticatorData: new Uint8Array([9, 8, 7]).buffer,
              signature: new Uint8Array([4, 5, 6]).buffer,
            },
          }),
        },
      });
    });

    const backend = await setupLoginUxBackend(page);
    await page.goto('/');
    await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');

    // 1. Entry point via SyncStatusPill popover in local_only mode
    const syncPill = page.getByTestId('sync-status-pill');
    await expect(syncPill).toHaveAttribute('data-sync-state', 'local_only');
    await syncPill.click();
    const syncSignInBtn = page.getByTestId('sync-diag-signin-btn');
    await expect(syncSignInBtn).toBeVisible();

    // Hover preserves accent background (not base.css --row-hover) and Graphite Dark uses high-contrast ink
    const syncBgBeforeHover = await syncSignInBtn.evaluate(
      (el) => getComputedStyle(el).backgroundColor,
    );
    await syncSignInBtn.hover();
    await expect(syncSignInBtn).toHaveCSS('background-color', syncBgBeforeHover);
    expect(syncBgBeforeHover).toMatch(/^rgb\(/);
    await page.evaluate(() => {
      document.documentElement.dataset.theme = 'graphite';
    });
    await syncSignInBtn.hover();
    await expect(syncSignInBtn).toHaveCSS('background-color', 'rgb(91, 154, 255)');
    await expect(syncSignInBtn).toHaveCSS('color', 'rgb(11, 18, 32)');
    await page.evaluate(() => {
      document.documentElement.dataset.theme = 'paper';
    });

    await syncSignInBtn.click();
    await expect(page.getByTestId('auth-screen')).toBeVisible();

    // Verify auth-submit-btn preserves accent background on hover and dark-theme contrast
    const authSubmitBtn = page.getByTestId('auth-submit-btn');
    const authBgBeforeHover = await authSubmitBtn.evaluate(
      (el) => getComputedStyle(el).backgroundColor,
    );
    await authSubmitBtn.hover();
    await expect(authSubmitBtn).toHaveCSS('background-color', authBgBeforeHover);
    expect(authBgBeforeHover).toMatch(/^rgb\(/);
    await page.evaluate(() => {
      document.documentElement.dataset.theme = 'graphite';
    });
    await authSubmitBtn.hover();
    await expect(authSubmitBtn).toHaveCSS('background-color', 'rgb(91, 154, 255)');
    await expect(authSubmitBtn).toHaveCSS('color', 'rgb(11, 18, 32)');
    await page.evaluate(() => {
      document.documentElement.dataset.theme = 'paper';
    });

    await page.keyboard.press('Escape');
    await expect(page.getByTestId('auth-screen')).toHaveCount(0);

    // 2. Entry point via Sidebar footer account trigger
    const sidebarAuthBtn = page.getByTestId('sidebar-account-trigger');
    await expect(sidebarAuthBtn).toHaveAttribute('data-auth-state', 'local');
    await expect(page.getByTestId('sidebar-account-label')).toHaveText('Sign in');
    await sidebarAuthBtn.click();
    await expect(page.getByTestId('auth-screen')).toBeVisible();

    // 3. Smart server URL collapse + Change server toggle
    await expect(page.getByTestId('auth-server-compact')).toBeVisible();
    await expect(page.getByTestId('auth-server-url')).toHaveCount(0);
    await page.getByTestId('auth-change-server').click();
    await expect(page.getByTestId('auth-server-url')).toBeVisible();
    await page.getByTestId('auth-change-server').click();
    await expect(page.getByTestId('auth-server-compact')).toBeVisible();

    // 4. Password visibility toggle
    const pwInput = page.getByTestId('auth-password');
    await expect(pwInput).toHaveAttribute('type', 'password');
    await page.getByTestId('auth-password-toggle').click();
    await expect(pwInput).toHaveAttribute('type', 'text');
    await page.getByTestId('auth-password-toggle').click();
    await expect(pwInput).toHaveAttribute('type', 'password');

    // 5. Passkey sign-in flow end-to-end
    const passkeyBtn = page.getByTestId('auth-passkey-btn');
    await expect(passkeyBtn).toBeVisible();
    await passkeyBtn.click();

    await expect(page.getByTestId('auth-screen')).toHaveCount(0);
    await expect(sidebarAuthBtn).toHaveAttribute('data-auth-state', 'signed-in');
    await expect(page.getByTestId('sidebar-account-label')).toHaveText('Alice');
    await expect(syncPill).toHaveAttribute('data-sync-state', 'synced');
    expect(backend.getPasskeyFinishCalls()).toBe(1);

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  test('auth_expired preserves open task editor draft and pending ops across in-place re-authentication', async ({
    page,
  }, testInfo) => {
    test.skip(testInfo.project.name !== 'desktop', 'Desktop in-place recovery verification');

    const pageErrors: string[] = [];
    page.on('pageerror', (err) => pageErrors.push(err.message));

    await page.addInitScript(() => {
      window.localStorage.setItem('opending-first-run-completed', '1');
    });

    const backend = await setupLoginUxBackend(page);
    await page.goto('/');
    await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');

    // Sign in via sidebar footer
    await page.getByTestId('sidebar-account-trigger').click();
    await expect(page.getByTestId('auth-screen')).toBeVisible();
    await page.getByTestId('auth-email').fill('alice@example.com');
    await page.getByTestId('auth-password').fill('alice-secret-password');
    await page.getByTestId('auth-submit-btn').click();

    const syncPill = page.getByTestId('sync-status-pill');
    await expect(syncPill).toHaveAttribute('data-sync-state', 'synced');

    // Create a task in Inbox and sync it
    await page.getByTestId('nav-inbox').click();
    await page.getByTestId('quick-entry-trigger').click();
    await expect(page.getByTestId('qe-card')).toBeVisible();
    await page.getByTestId('qe-title').fill('Draft launch brief');
    await page.getByTestId('qe-title').press('Enter');
    await expect(page.getByTestId('qe-card')).toBeHidden();
    const row = page.getByTestId('engine-task-row').filter({ hasText: 'Draft launch brief' });
    await expect(row).toBeVisible();
    await expect(syncPill).toHaveAttribute('data-sync-state', 'synced');

    // Open TaskEditorCard and begin editing
    await row.dblclick();
    const editorCard = page.getByTestId('task-editor-card');
    await expect(editorCard).toBeVisible();

    // Expire the server session while the editor is open and user edits the task
    backend.setSessionExpired(true);

    const titleInput = page.getByTestId('task-editor-title');
    await titleInput.fill('Draft launch brief — revised during expiry');
    await titleInput.blur();

    // Debounced push hits 401 -> sync transitions to auth_expired with pending op preserved
    await expect(syncPill).toHaveAttribute('data-sync-state', 'auth_expired');
    await expect(page.getByTestId('sync-pending-badge')).toBeVisible();

    // Sidebar footer also reflects expired session without dropping open editor
    const sidebarAuthBtn = page.getByTestId('sidebar-account-trigger');
    await expect(sidebarAuthBtn).toHaveAttribute('data-auth-state', 'expired');
    await expect(page.getByTestId('sidebar-account-label')).toHaveText('Re-sign in');
    await expect(editorCard).toBeVisible();
    await expect(titleInput).toHaveValue('Draft launch brief — revised during expiry');

    // Trigger in-place re-authentication from SyncStatusPill diagnostics popover
    await syncPill.click();
    await expect(page.getByTestId('sync-diag-resignin-btn')).toBeVisible();
    await page.getByTestId('sync-diag-resignin-btn').click();

    await expect(page.getByTestId('auth-screen')).toBeVisible();
    await expect(page.getByTestId('auth-expired-banner')).toBeVisible();
    // Task editor remains mounted in place behind the auth popover
    await expect(editorCard).toBeVisible();

    // Re-authenticate in place
    await page.getByTestId('auth-email').fill('alice@example.com');
    await page.getByTestId('auth-password').fill('alice-secret-password');
    await page.getByTestId('auth-submit-btn').click();

    // Auth sheet closes, task editor + draft remain intact, and pending op flushes cleanly
    await expect(page.getByTestId('auth-screen')).toHaveCount(0);
    await expect(editorCard).toBeVisible();
    await expect(titleInput).toHaveValue('Draft launch brief — revised during expiry');
    await expect(syncPill).toHaveAttribute('data-sync-state', 'synced');
    await expect(sidebarAuthBtn).toHaveAttribute('data-auth-state', 'signed-in');
    expect(backend.getPushedTitles()).toContain('Draft launch brief — revised during expiry');
    expect(pageErrors).toEqual([]);
  });

  test('mobile view options SyncStatusPill triggers Sign in to AuthScreen cleanly', async ({
    page,
  }, testInfo) => {
    test.skip(testInfo.project.name !== 'phone', 'Mobile SyncStatusPill verification');

    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on('console', (msg) => {
      if (msg.type() === 'error') consoleErrors.push(msg.text());
    });
    page.on('pageerror', (err) => pageErrors.push(err.message));

    await setupLoginUxBackend(page);
    await page.goto('/');
    await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');

    // First-run welcome card sits cleanly above the bottom mobile tab bar without overlap
    const welcome = page.getByTestId('first-run-welcome-modal');
    const tabbar = page.getByTestId('mobile-tabbar');
    await expect(welcome).toBeVisible();
    await expect(tabbar).toBeVisible();
    const [welcomeBox, tabbarBox] = await Promise.all([
      welcome.boundingBox(),
      tabbar.boundingBox(),
    ]);
    expect(welcomeBox).not.toBeNull();
    expect(tabbarBox).not.toBeNull();
    expect(welcomeBox!.y + welcomeBox!.height).toBeLessThanOrEqual(tabbarBox!.y);

    await page.getByTestId('first-run-continue-local').click();
    await expect(welcome).toHaveCount(0);

    await page.getByTestId('mob-more-btn').click();
    await expect(page.getByTestId('options-surface')).toBeVisible();
    const syncPill = page.getByTestId('sync-status-pill');
    await expect(syncPill).toHaveAttribute('data-sync-state', 'local_only');
    await syncPill.click();

    await expect(page.getByTestId('sync-diag-signin-btn')).toBeVisible();
    await page.getByTestId('sync-diag-signin-btn').click();
    await expect(page.getByTestId('auth-screen')).toBeVisible();
    await expect(page.getByTestId('auth-server-compact')).toBeVisible();

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });
});
