import { expect, test } from '@playwright/test';

const THEMES = ['paper', 'graphite'] as const;

for (const themeId of THEMES) {
  test(`standalone /quick-entry HUD renders cleanly in ${themeId} theme with zero clipping and full workflows`, async ({
    page,
  }) => {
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

    await page.addInitScript((id: string) => {
      window.localStorage.setItem('opending-theme', id);
    }, themeId);

    await page.goto('/quick-entry');

    const card = page.getByTestId('qe-card');
    await expect(card).toBeVisible();

    // Theme applied cleanly & document background is transparent with zero sidebar
    const layoutMetrics = await page.evaluate(() => ({
      theme: document.documentElement.dataset.theme,
      bodyBg: getComputedStyle(document.body).backgroundColor,
      sidebarCount: document.querySelectorAll('aside').length,
      scrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
    }));
    expect(layoutMetrics.theme).toBe(themeId);
    expect(layoutMetrics.bodyBg).toBe('rgba(0, 0, 0, 0)');
    expect(layoutMetrics.sidebarCount).toBe(0);
    expect(layoutMetrics.scrollWidth).toBeLessThanOrEqual(layoutMetrics.innerWidth);

    // Card fits inside viewport with zero clipping
    const cardBoxBefore = await card.boundingBox();
    expect(cardBoxBefore).not.toBeNull();
    expect(cardBoxBefore!.x).toBeGreaterThanOrEqual(0);
    expect(cardBoxBefore!.x + cardBoxBefore!.width).toBeLessThanOrEqual(layoutMetrics.innerWidth);

    // Cold-open auto-focus on title & monochrome Inbox pill
    const title = page.getByTestId('qe-title');
    await expect(title).toBeFocused();
    await expect(page.getByTestId('qe-dest-pill')).toContainText('Inbox');
    await expect(page.getByTestId('qe-dest-pill')).not.toHaveClass(/\bfilled\b/);

    // Sub-picker wrapped in FloatingSurface must NOT stretch Quick Entry card width
    await page.getByTestId('qe-when-pill').click();
    await expect(page.getByTestId('qe-pop-when')).toBeVisible();
    const cardBoxWithPicker = await card.boundingBox();
    expect(Math.abs(cardBoxWithPicker!.width - cardBoxBefore!.width)).toBeLessThanOrEqual(1);

    // Esc closes sub-picker first without dismissing Quick Entry
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('qe-pop-when')).toBeHidden();
    await expect(card).toBeVisible();

    // Live token absorption + Backspace undo + URL #anchor safety
    await title.fill('Review https://example.com/docs#anchor ');
    await expect(title).toHaveValue('Review https://example.com/docs#anchor ');
    await expect(page.getByTestId('qe-tok-tag-anchor')).toHaveCount(0);

    await title.fill('Draft release notes #release ~30m tonight ');
    await expect(title).toHaveValue('Draft release notes ');
    await expect(page.getByTestId('qe-tok-tag-release')).toBeVisible();
    await expect(page.getByTestId('qe-tok-mins')).toContainText('30m');
    await expect(page.getByTestId('qe-when-pill')).toContainText('This Evening');
    await expect(page.getByTestId('qe-when-pill')).toHaveClass(/\bfilled\b/);

    // Backspace undo immediately restores raw token string
    await title.press('Backspace');
    await expect(title).toHaveValue('Draft release notes #release ~30m tonight');
    await expect(page.getByTestId('qe-tok-tag-release')).toHaveCount(0);

    // Rapid capture (+ Next) increments green session chip and keeps focus
    await title.fill('Rapid item 1 ~15m ');
    await page.getByTestId('qe-save-next').click();
    await expect(page.getByTestId('qe-session-chip')).toHaveText('✓ 1 captured');
    await expect(title).toHaveValue('');
    await expect(title).toBeFocused();

    await title.fill('Rapid item 2');
    await page.getByTestId('qe-save-next').click();
    await expect(page.getByTestId('qe-session-chip')).toHaveText('✓ 2 captured');

    // Paste burst -> As checklist + Create N to-dos
    await title.evaluate((el) => {
      const dt = new DataTransfer();
      dt.setData('text/plain', '- Step Alpha\n* Step Beta\n1. Step Gamma');
      el.dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true }));
    });
    await expect(page.getByTestId('qe-burst-bar')).toBeVisible();
    await expect(page.getByTestId('qe-burst-create')).toContainText('Create 3 to-dos');
    await page.getByTestId('qe-burst-checklist').click();
    await expect(page.getByTestId('qe-checklist-wrap')).toBeVisible();
    await expect(page.getByTestId('qe-cl-input-0')).toHaveValue('Step Beta');
    await expect(page.getByTestId('qe-cl-input-1')).toHaveValue('Step Gamma');

    // Paste burst -> Create N to-dos commits cleanly
    await title.evaluate((el) => {
      const dt = new DataTransfer();
      dt.setData('text/plain', '• Bulk One\n[ ] Bulk Two');
      el.dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true }));
    });
    await expect(page.getByTestId('qe-burst-create')).toContainText('Create 2 to-dos');
    await page.getByTestId('qe-burst-create').click();
    await expect(page.getByTestId('qe-standalone-stage')).toHaveAttribute('data-committed', '4');

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });
}
