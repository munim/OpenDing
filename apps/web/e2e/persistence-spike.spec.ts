import { expect, test } from '@playwright/test';

test('persists WASM + IndexedDB tasks across full browser reload with zero external network calls', async ({
  page,
}, testInfo) => {
  const consoleErrors: string[] = [];
  const pageErrors: string[] = [];
  const unexpectedRequests: string[] = [];
  const isolationHeaders: string[] = [];

  page.on('console', (msg) => {
    if (msg.type() === 'error') {
      consoleErrors.push(msg.text());
    }
  });
  page.on('pageerror', (err) => {
    pageErrors.push(err.message);
  });
  page.on('request', (req) => {
    const url = new URL(req.url());
    const isLocalOrigin = url.hostname === '127.0.0.1' || url.hostname === 'localhost';
    const isApiCall = url.pathname.startsWith('/api') || url.pathname.startsWith('/v1');
    if (!isLocalOrigin || isApiCall) {
      unexpectedRequests.push(req.url());
    }
  });
  page.on('response', (res) => {
    const headers = res.headers();
    if (headers['cross-origin-opener-policy'] || headers['cross-origin-embedder-policy']) {
      isolationHeaders.push(res.url());
    }
  });

  await page.goto('/');
  await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');
  expect(await page.evaluate(() => window.crossOriginIsolated)).toBe(false);

  const taskTitle = 'Persist across browser reload';
  if (testInfo.project.name === 'desktop') {
    await page.getByTestId('nav-inbox').click();
    await expect(page.getByTestId('inbox-view')).toBeVisible();
    await page.getByTestId('dock-new-task').click();
    await expect(page.getByTestId('qe-card')).toBeVisible();
    await page.getByTestId('qe-title').fill(`${taskTitle} ~20m !2026-12-15`);
    await page.getByTestId('qe-save').click();
    await expect(page.getByTestId('qe-card')).toBeHidden();
  } else {
    await page.getByTestId('mtab-inbox').click();
    await expect(page.getByTestId('inbox-view')).toBeVisible();
    await page.getByTestId('mtab-add').click();
    await expect(page.getByTestId('qe-card')).toBeVisible();
    await page.getByTestId('mob-quick-entry-input').fill(`${taskTitle} ~20m !2026-12-15`);
    await page.getByTestId('mob-quick-entry-submit').click();
    await expect(page.getByTestId('qe-card')).toBeHidden();
  }

  // Task created via opending-wasm + committed durably to IndexedDB appears in Inbox.
  const persistedRow = page.getByTestId('engine-task-row').filter({ hasText: taskTitle });
  await expect(persistedRow).toBeVisible();
  await expect(persistedRow).toContainText('20m');
  await expect(persistedRow).toContainText('2026-12-15');

  // Full browser reload — must hydrate from IndexedDB without any backend/network API.
  await page.reload();
  await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');

  const inboxNav =
    testInfo.project.name === 'desktop'
      ? page.getByTestId('nav-inbox')
      : page.getByTestId('mtab-inbox');
  await inboxNav.click();

  const reloadedRow = page.getByTestId('engine-task-row').filter({ hasText: taskTitle });
  await expect(reloadedRow).toBeVisible();
  await expect(reloadedRow).toContainText('20m');
  await expect(reloadedRow).toContainText('2026-12-15');

  // Complete task (immediately logs to Logbook by default), reload again, and confirm it persists in IndexedDB.
  await reloadedRow.locator('button.chk').click();
  await expect(reloadedRow).toHaveCount(0);

  await page.reload();
  await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');
  if (testInfo.project.name === 'desktop') {
    await page.getByTestId('nav-logbook').click();
  } else {
    await page.getByTestId('mtab-lists').click();
    await page.getByTestId('drawer-nav-logbook').click();
  }
  await expect(page.getByTestId('engine-task-row').filter({ hasText: taskTitle })).toHaveClass(
    /completed/,
  );

  expect(unexpectedRequests).toEqual([]);
  expect(isolationHeaders).toEqual([]);
  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);
});
