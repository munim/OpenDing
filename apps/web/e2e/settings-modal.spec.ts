import { expect, test, type Page } from '@playwright/test';

const THEMES = ['paper', 'graphite'] as const;
const EMOJI_PATTERN = /\p{Extended_Pictographic}/u;

async function assertZeroOverflow(page: Page): Promise<void> {
  const metrics = await page.evaluate(() => ({
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth: window.innerWidth,
  }));
  expect(metrics.scrollWidth).toBeLessThanOrEqual(metrics.innerWidth);
}

async function openDesktopSettingsViaButton(page: Page): Promise<void> {
  await page.getByTestId('surface-options-trigger').click();
  await expect(page.getByTestId('options-surface')).toBeVisible();
  await page.getByTestId('open-preferences-view').click();
  await expect(page.getByTestId('preferences-view')).toBeVisible();
}

async function openMobileSettingsViaDrawer(page: Page): Promise<void> {
  await page.getByTestId('mtab-lists').click();
  await expect(page.getByTestId('mobile-lists-drawer')).toBeVisible();
  await page.getByTestId('drawer-prefs-btn').click();
  await expect(page.getByTestId('preferences-view')).toBeVisible();
}

test.describe('Issue #57 Categorized Settings Modal', () => {
  for (const themeId of THEMES) {
    test(`desktop modal geometry, categories, expandable integrations, search/Escape stack, and button hover in ${themeId}`, async ({
      page,
    }, testInfo) => {
      test.skip(testInfo.project.name !== 'desktop', 'Desktop 1360x880 verification');

      const consoleErrors: string[] = [];
      const pageErrors: string[] = [];
      page.on('console', (msg) => {
        if (msg.type() === 'error') consoleErrors.push(msg.text());
      });
      page.on('pageerror', (err) => pageErrors.push(err.message));

      await page.addInitScript((id: string) => {
        window.localStorage.setItem('opending-theme', id);
        window.localStorage.setItem('opending-first-run-completed', '1');
      }, themeId);

      await page.goto('/');
      await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');
      await expect(page.getByTestId('today-view')).toBeVisible();

      // 1. Open via sidebar options trigger -> centered desktop modal over Today view
      await openDesktopSettingsViaButton(page);
      const modal = page.getByTestId('preferences-view');
      await expect(modal).toHaveAttribute('data-presentation', 'modal');
      await expect(modal).toHaveAttribute('role', 'dialog');
      await expect(modal).toHaveAttribute('aria-modal', 'true');

      // Underlying Today view stays mounted behind the modal
      await expect(page.getByTestId('today-view')).toBeAttached();

      // Centered desktop modal with left sidebar + right content pane
      const modalBox = await modal.boundingBox();
      const sidebarBox = await page.getByTestId('preferences-category-nav').boundingBox();
      const paneBox = await page.getByTestId('preferences-content-pane').boundingBox();
      expect(modalBox).not.toBeNull();
      expect(sidebarBox).not.toBeNull();
      expect(paneBox).not.toBeNull();
      expect(modalBox!.x).toBeGreaterThan(20);
      expect(modalBox!.y).toBeGreaterThan(20);
      expect(modalBox!.width).toBeLessThan(1300);
      expect(sidebarBox!.x).toBeLessThan(paneBox!.x);
      await assertZeroOverflow(page);

      // Zero emojis in Settings chrome
      const modalText = await modal.innerText();
      expect(EMOJI_PATTERN.test(modalText)).toBe(false);

      // 2. Global shortcuts underneath are blocked while Settings modal is open
      await page.keyboard.press('1');
      await expect(page.getByTestId('preferences-view')).toBeVisible();
      await expect(page.getByTestId('today-view')).toBeAttached();

      // Close via close button, then re-open with Cmd/Ctrl+,
      await page.getByTestId('preferences-close').click();
      await expect(page.getByTestId('preferences-view')).toHaveCount(0);
      await expect(page.getByTestId('today-view')).toBeVisible();

      await page.keyboard.press('ControlOrMeta+Comma');
      await expect(page.getByTestId('preferences-view')).toBeVisible();

      // 3. All 5 web categories visible; Desktop gated to Tauri
      for (const cat of ['general', 'account', 'notifications', 'integrations', 'data']) {
        await expect(page.getByTestId(`pref-cat-${cat}`)).toBeVisible();
      }
      await expect(page.getByTestId('pref-cat-desktop')).toHaveCount(0);

      // Appearance switch (Calm Paper <-> Graphite Dark) & Logging Policy toggle
      const alternateTheme = themeId === 'paper' ? 'graphite' : 'paper';
      await page.getByTestId(`pref-theme-${alternateTheme}`).click();
      await expect
        .poll(() => page.evaluate(() => document.documentElement.dataset.theme))
        .toBe(alternateTheme);
      await page.getByTestId(`pref-theme-${themeId}`).click();
      await expect
        .poll(() => page.evaluate(() => document.documentElement.dataset.theme))
        .toBe(themeId);

      await expect(page.getByTestId('pref-active-log-mode')).toHaveText('immediate');
      await page.getByTestId('pref-log-manual').click();
      await expect(page.getByTestId('pref-active-log-mode')).toHaveText('manual');
      await page.getByTestId('pref-log-immediate').click();
      await expect(page.getByTestId('pref-active-log-mode')).toHaveText('immediate');

      // 4. Category navigation & primary button hover preservation against base.css:57
      await page.getByTestId('pref-cat-account').click();
      await expect(page.getByTestId('pref-panel-account')).toBeVisible();
      const signInBtn = page.getByTestId('account-signin-btn');
      await expect(signInBtn).toBeVisible();
      const signInBgBefore = await signInBtn.evaluate((el) => getComputedStyle(el).backgroundColor);
      await signInBtn.hover();
      const signInBgHover = await signInBtn.evaluate((el) => getComputedStyle(el).backgroundColor);
      expect(signInBgHover).toBe(signInBgBefore);

      await page.getByTestId('pref-cat-notifications').click();
      await expect(page.getByTestId('pref-panel-notifications')).toBeVisible();

      await page.getByTestId('pref-cat-data').click();
      await expect(page.getByTestId('pref-panel-data')).toBeVisible();
      const exportBtn = page.getByTestId('pref-export-json');
      const exportBgBefore = await exportBtn.evaluate((el) => getComputedStyle(el).backgroundColor);
      await exportBtn.hover();
      const exportBgHover = await exportBtn.evaluate((el) => getComputedStyle(el).backgroundColor);
      expect(exportBgHover).toBe(exportBgBefore);

      // 5. Compact expandable integration rows with aria-expanded toggle
      await page.getByTestId('pref-cat-integrations').click();
      await expect(page.getByTestId('pref-panel-integrations')).toBeVisible();
      for (const key of ['calendar', 'mcp', 'webhooks', 'email']) {
        await expect(page.getByTestId(`integration-toggle-${key}`)).toHaveAttribute(
          'aria-expanded',
          'false',
        );
        await expect(page.getByTestId(`integration-panel-${key}`)).toHaveCount(0);
      }

      const mcpToggle = page.getByTestId('integration-toggle-mcp');
      await mcpToggle.click();
      await expect(mcpToggle).toHaveAttribute('aria-expanded', 'true');
      await expect(page.getByTestId('integration-panel-mcp')).toBeVisible();
      await mcpToggle.click();
      await expect(mcpToggle).toHaveAttribute('aria-expanded', 'false');
      await expect(page.getByTestId('integration-panel-mcp')).toHaveCount(0);

      // 6. Cross-category search + Escape clears search first, second Escape closes modal
      const searchInput = page.getByTestId('preferences-search');
      await searchInput.fill('webhook');
      await expect(page.getByTestId('pref-search-group-integrations')).toBeVisible();
      await expect(page.getByTestId('integration-toggle-webhooks')).toBeVisible();

      await searchInput.fill('2FA');
      await expect(page.getByTestId('pref-search-group-account')).toBeVisible();
      await expect(page.getByTestId('account-settings-section')).toBeVisible();

      await page.keyboard.press('Escape');
      await expect(page.getByTestId('preferences-view')).toBeVisible();
      await expect(searchInput).toHaveValue('');
      await expect(page.getByTestId('preferences-search-results')).toHaveCount(0);

      await page.keyboard.press('Escape');
      await expect(page.getByTestId('preferences-view')).toHaveCount(0);
      await expect(page.getByTestId('today-view')).toBeVisible();

      // 7. Clicking backdrop closes modal cleanly
      await page.keyboard.press('ControlOrMeta+Comma');
      await expect(page.getByTestId('preferences-view')).toBeVisible();
      await page.getByTestId('preferences-backdrop').click({ position: { x: 8, y: 8 } });
      await expect(page.getByTestId('preferences-view')).toHaveCount(0);

      expect(consoleErrors).toEqual([]);
      expect(pageErrors).toEqual([]);
    });

    test(`mobile phone 390x844 full-screen settings sheet preserves active view with zero overflow in ${themeId}`, async ({
      page,
    }, testInfo) => {
      test.skip(testInfo.project.name !== 'phone', 'Mobile 390x844 verification');

      const consoleErrors: string[] = [];
      const pageErrors: string[] = [];
      page.on('console', (msg) => {
        if (msg.type() === 'error') consoleErrors.push(msg.text());
      });
      page.on('pageerror', (err) => pageErrors.push(err.message));

      await page.addInitScript((id: string) => {
        window.localStorage.setItem('opending-theme', id);
        window.localStorage.setItem('opending-first-run-completed', '1');
      }, themeId);

      await page.goto('/');
      await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');
      await expect(page.getByTestId('today-view')).toBeVisible();

      await openMobileSettingsViaDrawer(page);
      const modal = page.getByTestId('preferences-view');
      await expect(modal).toHaveAttribute('data-presentation', 'modal');
      await expect(modal).toHaveAttribute('aria-modal', 'true');

      // Underlying Today view stays mounted behind the full-screen sheet
      await expect(page.getByTestId('today-view')).toBeAttached();

      // Full-screen sheet dimensions + single close button + zero horizontal overflow
      const modalBox = await modal.boundingBox();
      expect(modalBox).not.toBeNull();
      expect(modalBox!.width).toBeGreaterThanOrEqual(389);
      expect(modalBox!.height).toBeGreaterThanOrEqual(840);
      await expect(page.getByTestId('preferences-close')).toHaveCount(1);
      await assertZeroOverflow(page);

      // Category navigation on mobile pill bar
      await page.getByTestId('pref-cat-account').click();
      await expect(page.getByTestId('pref-panel-account')).toBeVisible();
      await assertZeroOverflow(page);

      await page.getByTestId('pref-cat-integrations').click();
      await expect(page.getByTestId('pref-panel-integrations')).toBeVisible();
      await page.getByTestId('integration-toggle-calendar').click();
      await expect(page.getByTestId('integration-toggle-calendar')).toHaveAttribute(
        'aria-expanded',
        'true',
      );
      await expect(page.getByTestId('integration-panel-calendar')).toBeVisible();
      await assertZeroOverflow(page);

      await page.getByTestId('pref-cat-data').click();
      await expect(page.getByTestId('pref-panel-data')).toBeVisible();
      await assertZeroOverflow(page);

      // Search + clear on mobile
      const searchInput = page.getByTestId('preferences-search');
      await searchInput.fill('backup');
      await expect(page.getByTestId('pref-search-group-data')).toBeVisible();
      await page.getByTestId('preferences-search-clear').click();
      await expect(searchInput).toHaveValue('');

      // Close full-screen sheet and verify Today view is immediately visible
      await page.getByTestId('preferences-close').click();
      await expect(page.getByTestId('preferences-view')).toHaveCount(0);
      await expect(page.getByTestId('today-view')).toBeVisible();
      await assertZeroOverflow(page);

      expect(consoleErrors).toEqual([]);
      expect(pageErrors).toEqual([]);
    });
  }

  test('desktop signed-in account footer deep-links directly to Account & Security category', async ({
    page,
  }, testInfo) => {
    test.skip(testInfo.project.name !== 'desktop', 'Desktop sidebar account deep-link check');

    await page.addInitScript(() => {
      window.localStorage.setItem('opending-first-run-completed', '1');
    });

    await page.route('**/api/v1/**', async (route) => {
      const url = new URL(route.request().url());
      const path = url.pathname;
      const method = route.request().method();
      const json = (body: unknown, status = 200) =>
        route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });

      if (path === '/api/v1/auth/providers' && method === 'GET') {
        // Keep the legacy response without signup_policy to cover the fallback on sign-in.
        return json({ password: true, oidc: false, passkeys: false });
      }
      if (path === '/api/v1/auth/login' && method === 'POST') {
        return json({
          expires_at_ms: Date.now() + 3_600_000,
          user: {
            id: '11111111-1111-4111-8111-111111111111',
            email: 'alice@example.com',
            username: 'alice',
            display_name: 'Alice',
            role: 'member',
            scopes: ['read', 'write_tasks', 'sync'],
            actor_type: 'human',
            forbid_hard_delete: false,
            totp_enabled: false,
            passkey_count: 0,
          },
        });
      }
      if (path === '/api/v1/auth/me' && method === 'GET') {
        return json({
          id: '11111111-1111-4111-8111-111111111111',
          email: 'alice@example.com',
          username: 'alice',
          display_name: 'Alice',
          role: 'member',
          scopes: ['read', 'write_tasks', 'sync'],
          actor_type: 'human',
          forbid_hard_delete: false,
          totp_enabled: false,
          passkey_count: 0,
        });
      }
      if (path === '/api/v1/tokens' && method === 'GET') return json({ items: [] });
      if (path === '/api/v1/sync/snapshot' && method === 'GET') {
        return json({
          latest_seq: 0,
          snapshot: {
            tasks: [],
            user_task_plans: [],
            projects: [],
            areas: [],
            headings: [],
            checklist_items: [],
            tags: [],
            reminders: [],
            repeat_templates: [],
            order_entries: [],
            external_refs: [],
            share_grants: [],
          },
        });
      }
      if (path === '/api/v1/sync/pull' && method === 'GET') {
        return json({ ops: [], latest_seq: 0, has_more: false });
      }
      if (path === '/api/v1/sync/push' && method === 'POST') {
        return json({ acked: [], rejected: [], latest_seq: 0 });
      }
      if (path === '/api/v1/calendar/events' && method === 'GET') return json({ events: [] });
      if (path === '/api/v1/calendar/feeds' && method === 'GET') return json({ feeds: [] });
      if (path === '/api/v1/calendar/outbound' && method === 'GET') {
        return json({ enabled: false, feed_url: null });
      }
      if (path === '/api/v1/notifications/channels' && method === 'GET') return json({ channels: [] });
      if (path === '/api/v1/notifications/vapid-public-key' && method === 'GET') {
        return json({ public_key: null });
      }
      if (path === '/api/v1/integrations/email' && method === 'GET') {
        return json({ enabled: false, alias_address: null });
      }
      if (path === '/api/v1/webhooks' && method === 'GET') return json({ webhooks: [] });
      return json({ code: 'not_found', message: `Unhandled: ${method} ${path}` }, 404);
    });

    await page.goto('/');
    await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');

    // Sign in via sidebar footer
    await page.getByTestId('sidebar-account-trigger').click();
    await expect(page.getByTestId('auth-screen')).toBeVisible();
    await page.getByTestId('auth-email').fill('alice@example.com');
    await page.getByTestId('auth-password').fill('alice-secret-password');
    await page.getByTestId('auth-submit-btn').click();
    await expect(page.getByTestId('sidebar-account-label')).toHaveText('Alice');

    // Clicking signed-in sidebar account footer opens Settings modal directly on Account & Security
    await page.getByTestId('sidebar-account-trigger').click();
    await expect(page.getByTestId('preferences-view')).toBeVisible();
    await expect(page.getByTestId('pref-cat-account')).toHaveAttribute('aria-selected', 'true');
    await expect(page.getByTestId('pref-panel-account')).toBeVisible();
    await expect(page.getByTestId('account-display-name')).toHaveText('Alice');
    await expect(page.getByTestId('pref-cat-cue-account')).toHaveText('Signed in');

    // Escape closes modal cleanly
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('preferences-view')).toHaveCount(0);
  });
});
