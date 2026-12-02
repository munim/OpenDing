import { expect, test } from '@playwright/test';

const THEMES = ['paper', 'graphite'] as const;

for (const themeId of THEMES) {
  test(`standalone /quick-entry HUD renders cleanly in ${themeId} theme with zero clipping and full workflows`, async ({
    page,
  }, testInfo) => {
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
      htmlBg: getComputedStyle(document.documentElement).backgroundColor,
      bodyBg: getComputedStyle(document.body).backgroundColor,
      sidebarCount: document.querySelectorAll('aside').length,
      scrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
      innerHeight: window.innerHeight,
    }));
    expect(layoutMetrics.theme).toBe(themeId);
    expect(layoutMetrics.htmlBg).toBe('rgba(0, 0, 0, 0)');
    expect(layoutMetrics.bodyBg).toBe('rgba(0, 0, 0, 0)');
    expect(layoutMetrics.sidebarCount).toBe(0);
    expect(layoutMetrics.scrollWidth).toBeLessThanOrEqual(layoutMetrics.innerWidth);

    // Card fits inside viewport with zero horizontal or vertical clipping
    const cardBoxBefore = await card.boundingBox();
    expect(cardBoxBefore).not.toBeNull();
    expect(cardBoxBefore!.x).toBeGreaterThanOrEqual(0);
    expect(cardBoxBefore!.y).toBeGreaterThanOrEqual(0);
    expect(cardBoxBefore!.x + cardBoxBefore!.width).toBeLessThanOrEqual(layoutMetrics.innerWidth);
    expect(cardBoxBefore!.y + cardBoxBefore!.height).toBeLessThanOrEqual(layoutMetrics.innerHeight);

    // Cold-open auto-focus on title & monochrome Inbox pill
    const title = page.getByTestId('qe-title');
    await expect(title).toBeFocused();
    await expect(page.getByTestId('qe-dest-pill')).toContainText('Inbox');
    await expect(page.getByTestId('qe-dest-pill')).not.toHaveClass(/\bfilled\b/);

    // Footer shortcut strip removed; toolbar shortcut tooltips intact; keycaps visible on desktop, hidden <=780px
    await expect(page.locator('.qe-kbd-hint')).toHaveCount(0);
    await expect(page.getByTestId('qe-when-pill')).toHaveAttribute('title', /⌘S/);
    await expect(page.getByTestId('qe-dest-pill')).toHaveAttribute('title', /⇧⌘M/);
    await expect(page.getByTestId('qe-btn-dl')).toHaveAttribute('title', /⇧⌘D/);
    await expect(page.getByTestId('qe-btn-checklist')).toHaveAttribute('title', /⇧⌘C/);
    await expect(page.getByTestId('qe-btn-tags')).toHaveAttribute('title', /⇧⌘T/);
    await expect(page.getByTestId('qe-btn-effort')).toHaveAttribute('title', /⇧⌘E/);
    await expect(page.getByTestId('qe-btn-link')).toHaveAttribute('title', /⇧⌘L/);

    const nextKeycap = page.getByTestId('qe-save-next').locator('.qe-btn-kbd');
    const saveKeycap = page.getByTestId('qe-save').locator('.qe-btn-kbd');
    await expect(nextKeycap).toHaveText('⌘↵');
    await expect(saveKeycap).toHaveText('↵');
    await expect(nextKeycap).toHaveAttribute('aria-hidden', 'true');
    await expect(saveKeycap).toHaveAttribute('aria-hidden', 'true');
    if (testInfo.project.name === 'desktop') {
      await expect(nextKeycap).toBeVisible();
      await expect(saveKeycap).toBeVisible();
      await expect(nextKeycap).not.toHaveCSS('display', 'none');
      await expect(saveKeycap).not.toHaveCSS('display', 'none');
    } else {
      await expect(nextKeycap).toBeHidden();
      await expect(saveKeycap).toBeHidden();
      await expect(nextKeycap).toHaveCSS('display', 'none');
      await expect(saveKeycap).toHaveCSS('display', 'none');
    }

    // Sub-picker wrapped in FloatingSurface must NOT stretch Quick Entry card width or clip viewport
    await page.getByTestId('qe-when-pill').click();
    const whenPop = page.getByTestId('qe-pop-when');
    await expect(whenPop).toBeVisible();
    const cardBoxWithPicker = await card.boundingBox();
    expect(Math.abs(cardBoxWithPicker!.width - cardBoxBefore!.width)).toBeLessThanOrEqual(1);
    await expect
      .poll(async () => {
        const box = await whenPop.boundingBox();
        if (!box) return false;
        return (
          box.x >= 0 &&
          box.y >= 0 &&
          box.x + box.width <= layoutMetrics.innerWidth &&
          box.y + box.height <= layoutMetrics.innerHeight
        );
      })
      .toBe(true);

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

test('standalone /quick-entry?theme=graphite overrides display theme without mutating stored theme and handles Esc dismiss', async ({
  page,
}) => {
  const consoleErrors: string[] = [];
  const pageErrors: string[] = [];
  page.on('console', (msg) => {
    if (msg.type() === 'error') consoleErrors.push(msg.text());
  });
  page.on('pageerror', (err) => pageErrors.push(err.message));

  await page.addInitScript(() => {
    window.localStorage.setItem('opending-theme', 'paper');
    (window as unknown as { __qeCloses?: number }).__qeCloses = 0;
    window.addEventListener('opending:quick-entry-close', () => {
      (window as unknown as { __qeCloses?: number }).__qeCloses =
        ((window as unknown as { __qeCloses?: number }).__qeCloses ?? 0) + 1;
    });
  });

  await page.goto('/quick-entry?theme=graphite');
  await expect(page.getByTestId('qe-card')).toBeVisible();

  const themeState = await page.evaluate(() => ({
    applied: document.documentElement.dataset.theme,
    stored: window.localStorage.getItem('opending-theme'),
  }));
  expect(themeState).toEqual({ applied: 'graphite', stored: 'paper' });

  await page.getByTestId('qe-title').fill('Unsaved draft');
  await page.keyboard.press('Escape');

  await expect(page.getByTestId('qe-title')).toHaveValue('');
  const closeCount = await page.evaluate(
    () => (window as unknown as { __qeCloses?: number }).__qeCloses ?? 0,
  );
  expect(closeCount).toBe(1);
  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);
});

function parseRgb(raw: string): [number, number, number] {
  const match = raw.match(/rgba?\(\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)/i);
  if (!match) {
    throw new Error(`Unexpected RGB color: ${raw}`);
  }
  return [Number(match[1]), Number(match[2]), Number(match[3])];
}

function relativeLuminance([r, g, b]: [number, number, number]): number {
  const toLin = (c: number) => {
    const s = c / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * toLin(r) + 0.7152 * toLin(g) + 0.0722 * toLin(b);
}

function contrastRatio(fg: string, bg: string): number {
  const l1 = relativeLuminance(parseRgb(fg));
  const l2 = relativeLuminance(parseRgb(bg));
  const hi = Math.max(l1, l2);
  const lo = Math.min(l1, l2);
  return (hi + 0.05) / (lo + 0.05);
}

for (const themeId of THEMES) {
  test(`in-app desktop floating Quick Entry modal preserves view, pre-fills context, wraps multi-line titles, and keeps primary button hover contrast in ${themeId}`, async ({
    page,
  }, testInfo) => {
    test.skip(testInfo.project.name !== 'desktop', 'Desktop 1360x880 verification only');

    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on('console', (msg) => {
      if (msg.type() === 'error') consoleErrors.push(msg.text());
    });
    page.on('pageerror', (err) => pageErrors.push(err.message));

    await page.addInitScript((id: string) => {
      window.localStorage.setItem('opending-theme', id);
    }, themeId);

    await page.goto('/');
    await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');
    await expect(page.getByTestId('today-view')).toBeVisible();

    // Desktop top quick-capture bar & header Quick Entry button must NOT be rendered
    await expect(page.locator('form.quick-capture')).toHaveCount(0);
    await expect(page.getByTestId('quick-capture-input')).toHaveCount(0);
    await expect(page.getByTestId('quick-entry-trigger')).toHaveCount(0);

    // Click bottom-dock New button -> opens floating modal over Today without navigating away
    const trigger = page.getByTestId('dock-new-task');
    await trigger.click();

    const card = page.getByTestId('qe-card');
    await expect(card).toBeVisible();
    await expect(card).toHaveAttribute('data-qe-mode', 'modal');
    await expect(page.getByTestId('today-view')).toBeVisible();
    await expect(page.getByTestId('qe-when-pill')).toContainText('Today');
    await expect(page.getByTestId('qe-when-pill')).toHaveClass(/\bfilled\b/);
    await expect(page.getByTestId('qe-dest-pill')).toContainText('Inbox');

    // Verify long title wraps across multiple lines without horizontal scrolling
    const title = page.getByTestId('qe-title');
    await expect(title).toBeFocused();
    await title.fill('Short');
    const singleLineHeight = await title.evaluate((el) => el.scrollHeight);

    // Check primary Save button hover contrast and inline keycap alignment/visibility in both themes
    await expect(page.locator('.qe-kbd-hint')).toHaveCount(0);
    const nextBtn = page.getByTestId('qe-save-next');
    const saveBtn = page.getByTestId('qe-save');
    const nextKbd = nextBtn.locator('.qe-btn-kbd');
    const saveKbd = saveBtn.locator('.qe-btn-kbd');
    await expect(nextKbd).toBeVisible();
    await expect(saveKbd).toBeVisible();
    await expect(nextKbd).not.toHaveCSS('display', 'none');
    await expect(saveKbd).not.toHaveCSS('display', 'none');
    const [nextBtnBox, nextKbdBox, saveBtnBox, saveKbdBox] = await Promise.all([
      nextBtn.boundingBox(),
      nextKbd.boundingBox(),
      saveBtn.boundingBox(),
      saveKbd.boundingBox(),
    ]);
    expect(nextBtnBox && nextKbdBox && saveBtnBox && saveKbdBox).toBeTruthy();
    expect(nextKbdBox!.width).toBeGreaterThan(8);
    expect(saveKbdBox!.width).toBeGreaterThan(8);
    expect(
      Math.abs(nextBtnBox!.y + nextBtnBox!.height / 2 - (nextKbdBox!.y + nextKbdBox!.height / 2)),
    ).toBeLessThanOrEqual(2);
    expect(
      Math.abs(saveBtnBox!.y + saveBtnBox!.height / 2 - (saveKbdBox!.y + saveKbdBox!.height / 2)),
    ).toBeLessThanOrEqual(2);
    // Keycaps render crisp non-transparent subtle badges in both Calm Paper and Graphite Dark
    const kbdColors = await Promise.all(
      [nextKbd, saveKbd].map((loc) =>
        loc.evaluate((el) => {
          const cs = getComputedStyle(el);
          return { color: cs.color, bg: cs.backgroundColor, border: cs.borderColor };
        }),
      ),
    );
    for (const styles of kbdColors) {
      expect(styles.color).not.toBe('rgba(0, 0, 0, 0)');
      expect(styles.bg).not.toBe('rgba(0, 0, 0, 0)');
      expect(styles.border).not.toBe('rgba(0, 0, 0, 0)');
    }

    await saveBtn.hover();
    const saveHoverColors = await saveBtn.evaluate((el) => {
      const cs = getComputedStyle(el);
      return { bg: cs.backgroundColor, fg: cs.color };
    });
    expect(contrastRatio(saveHoverColors.fg, saveHoverColors.bg)).toBeGreaterThanOrEqual(4.5);
    if (themeId === 'graphite') {
      expect(saveHoverColors.fg).toBe('rgb(11, 18, 32)');
    } else {
      expect(saveHoverColors.fg).toBe('rgb(255, 255, 255)');
    }

    const longTitle =
      'Coordinate cross-functional release checklist, verify floating quick entry wrapping across multiple lines without horizontal overflow, and confirm smooth capture';
    await title.fill(longTitle);
    const wrapMetrics = await title.evaluate((el) => ({
      scrollHeight: el.scrollHeight,
      scrollWidth: el.scrollWidth,
      clientWidth: el.clientWidth,
    }));
    expect(wrapMetrics.scrollHeight).toBeGreaterThan(singleLineHeight);
    expect(wrapMetrics.scrollWidth).toBeLessThanOrEqual(wrapMetrics.clientWidth + 1);

    // Cmd/Ctrl+Enter saves & keeps modal open with Today context preserved
    const isMac = await page.evaluate(() =>
      /mac|iphone|ipad|ipod/i.test(navigator.platform || navigator.userAgent || ''),
    );
    await title.press(isMac ? 'Meta+Enter' : 'Control+Enter');
    await expect(card).toBeVisible();
    await expect(page.getByTestId('qe-session-chip')).toHaveText('✓ 1 captured');
    await expect(title).toHaveValue('');
    await expect(title).toBeFocused();
    await expect(page.getByTestId('qe-when-pill')).toContainText('Today');
    await expect(page.getByTestId('today-flat-list')).toContainText(longTitle);

    // Plain Enter saves without inserting a newline and closes modal cleanly
    await title.fill('Follow up with design team');
    await title.press('Enter');
    await expect(card).toBeHidden();
    await expect(page.getByTestId('today-view')).toBeVisible();
    await expect(page.getByTestId('today-flat-list')).toContainText('Follow up with design team');
    await expect(trigger).toBeFocused();

    // Inbox view: no top quick-capture bar; Ctrl+Space hotkey opens modal with Inbox default
    await page.getByTestId('nav-inbox').click();
    await expect(page.getByTestId('inbox-view')).toBeVisible();
    await expect(page.locator('form.quick-capture')).toHaveCount(0);

    await page.keyboard.press('Control+Space');
    await expect(card).toBeVisible();
    await expect(page.getByTestId('qe-dest-pill')).toContainText('Inbox');
    await expect(page.getByTestId('qe-when-pill')).toContainText('When');
    await expect(page.getByTestId('qe-when-pill')).not.toHaveClass(/\bfilled\b/);
    // Modal-mode Escape hierarchy: 1st Escape closes When picker (modal stays open), 2nd Escape closes modal
    await page.getByTestId('qe-when-pill').click();
    await expect(page.getByTestId('qe-pop-when')).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('qe-pop-when')).toBeHidden();
    await expect(card).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(card).toBeHidden();
    await expect(page.getByTestId('inbox-view')).toBeVisible();

    // Area view: no top quick-capture bar; Quick Entry pre-fills Area destination without navigating away
    await page.getByTestId('new-list-trigger').click();
    await page.getByTestId('rc-tab-area').click();
    await page.getByTestId('rc-name').fill('Operations');
    await page.getByTestId('rc-save').click();
    await expect(page.getByTestId('special-view-area')).toContainText('Operations');
    await expect(page.locator('form.quick-capture')).toHaveCount(0);

    await trigger.click();
    await expect(card).toBeVisible();
    await expect(page.getByTestId('qe-dest-pill')).toContainText('Operations');
    await expect(page.getByTestId('special-view-area')).toBeVisible();
    await title.fill('Review ops playbook');
    await title.press('Enter');
    await expect(card).toBeHidden();
    await expect(page.getByTestId('special-view-area')).toBeVisible();
    await expect(page.getByTestId('area-loose-list')).toContainText('Review ops playbook');

    // Project view: no top quick-capture bar; Ctrl+Space pre-fills Project destination without navigating away
    await page.getByTestId('new-list-trigger').click();
    await page.getByTestId('rc-name').fill('Launch Pad');
    await page.getByTestId('rc-save').click();
    await expect(page.getByTestId('special-view-project')).toContainText('Launch Pad');
    await expect(page.locator('form.quick-capture')).toHaveCount(0);

    await page.keyboard.press('Control+Space');
    await expect(card).toBeVisible();
    await expect(page.getByTestId('qe-dest-pill')).toContainText('Launch Pad');
    await expect(page.getByTestId('special-view-project')).toBeVisible();
    await title.fill('Finalize launch checklist');
    await title.press('Enter');
    await expect(card).toBeHidden();
    await expect(page.getByTestId('special-view-project')).toBeVisible();
    await expect(page.getByTestId('project-unheaded-list')).toContainText(
      'Finalize launch checklist',
    );

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  test(`mobile Quick Entry sheet pre-fills Today context, wraps multi-line title, and keeps contrast in ${themeId}`, async ({
    page,
  }, testInfo) => {
    test.skip(testInfo.project.name !== 'phone', 'Mobile 390x844 verification only');

    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on('console', (msg) => {
      if (msg.type() === 'error') consoleErrors.push(msg.text());
    });
    page.on('pageerror', (err) => pageErrors.push(err.message));

    await page.addInitScript((id: string) => {
      window.localStorage.setItem('opending-theme', id);
    }, themeId);

    await page.goto('/');
    await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');
    await expect(page.getByTestId('today-view')).toBeVisible();

    await page.getByTestId('mtab-add').click();
    const card = page.getByTestId('qe-card');
    await expect(card).toBeVisible();
    await expect(card).toHaveAttribute('data-qe-mode', 'mobile-sheet');
    await expect(page.getByTestId('qe-when-pill')).toContainText('Today');
    await expect(page.locator('.qe-kbd-hint')).toHaveCount(0);
    const mobileKeycaps = card.locator('.qe-btn-kbd');
    await expect(mobileKeycaps).toHaveCount(2);
    await expect(mobileKeycaps.nth(0)).toBeHidden();
    await expect(mobileKeycaps.nth(1)).toBeHidden();
    await expect(mobileKeycaps.nth(0)).toHaveCSS('display', 'none');
    await expect(mobileKeycaps.nth(1)).toHaveCSS('display', 'none');

    const input = page.getByTestId('mob-quick-entry-input');
    await input.fill('Hi');
    const singleLineHeight = await input.evaluate((el) => el.scrollHeight);

    const longMobileTitle =
      'Verify mobile sheet multi-line wrapping without any horizontal overflow on 390px phone viewport';
    await input.fill(longMobileTitle);
    const wrapMetrics = await input.evaluate((el) => ({
      scrollHeight: el.scrollHeight,
      scrollWidth: el.scrollWidth,
      clientWidth: el.clientWidth,
      docScrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
    }));
    expect(wrapMetrics.scrollHeight).toBeGreaterThan(singleLineHeight);
    expect(wrapMetrics.scrollWidth).toBeLessThanOrEqual(wrapMetrics.clientWidth + 1);
    expect(wrapMetrics.docScrollWidth).toBeLessThanOrEqual(wrapMetrics.innerWidth);

    const saveBtn = page.getByTestId('mob-quick-entry-submit');
    const saveColors = await saveBtn.evaluate((el) => {
      const cs = getComputedStyle(el);
      return { bg: cs.backgroundColor, fg: cs.color };
    });
    expect(contrastRatio(saveColors.fg, saveColors.bg)).toBeGreaterThanOrEqual(4.5);

    await saveBtn.click();
    await expect(card).toBeHidden();
    await expect(page.getByTestId('today-view')).toBeVisible();
    await expect(
      page.getByTestId('engine-task-row').filter({ hasText: longMobileTitle }),
    ).toBeVisible();

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });
}
