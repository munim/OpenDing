import { expect, test, type Page } from '@playwright/test';

interface NodeProcessLike {
  env: Record<string, string | undefined>;
  cwd(): string;
  platform: string;
}

interface NodeChildProcess {
  stdout: { on(event: 'data', listener: (chunk: Uint8Array) => void): void } | null;
  stderr: { on(event: 'data', listener: (chunk: Uint8Array) => void): void } | null;
  exitCode: number | null;
  killed: boolean;
  kill(signal?: string): boolean;
  on(event: 'exit', listener: (code: number | null, signal: string | null) => void): void;
  on(event: 'error', listener: (err: Error) => void): void;
}

interface NodeChildProcessModule {
  spawn(
    command: string,
    args: readonly string[],
    options?: {
      cwd?: string;
      env?: Record<string, string | undefined>;
      stdio?: 'pipe' | 'inherit';
    },
  ): NodeChildProcess;
  execFileSync(
    file: string,
    args: readonly string[],
    options?: { cwd?: string; stdio?: 'pipe' | 'inherit' },
  ): void;
}

interface NodeFsModule {
  existsSync(path: string): boolean;
  mkdtempSync(prefix: string): string;
  rmSync(path: string, options?: { recursive?: boolean; force?: boolean }): void;
}

interface NodeOsModule {
  tmpdir(): string;
}

interface NodePathModule {
  join(...paths: string[]): string;
  resolve(...paths: string[]): string;
}

interface NodeNetServer {
  listen(port: number, host: string, cb: () => void): void;
  address(): { port: number } | string | null;
  close(cb: () => void): void;
}

interface NodeNetModule {
  createServer(): NodeNetServer;
}

const textDecoder = new TextDecoder();

function getNodeProcess(): NodeProcessLike {
  const proc = (globalThis as { process?: NodeProcessLike }).process;
  if (!proc) {
    throw new Error('Node process object unavailable in Playwright worker');
  }
  return proc;
}

async function allocateFreePort(): Promise<number> {
  const netMod = 'node:net';
  const net = (await import(netMod)) as NodeNetModule;
  const server = net.createServer();
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const addr = server.address();
  await new Promise<void>((resolve) => server.close(() => resolve()));
  if (!addr || typeof addr === 'string') {
    throw new Error('Failed to allocate ephemeral TCP port for opending-server');
  }
  return addr.port;
}

async function resolveOrBuildServerBinary(): Promise<string> {
  const fsMod = 'node:fs';
  const pathMod = 'node:path';
  const cpMod = 'node:child_process';
  const fs = (await import(fsMod)) as NodeFsModule;
  const path = (await import(pathMod)) as NodePathModule;
  const cp = (await import(cpMod)) as NodeChildProcessModule;
  const proc = getNodeProcess();

  const envBin = proc.env.OPENDING_SERVER_BIN?.trim();
  if (envBin && fs.existsSync(envBin)) {
    return path.resolve(envBin);
  }

  const exeName = proc.platform === 'win32' ? 'opending-server.exe' : 'opending-server';
  const repoRoot = path.resolve(proc.cwd(), '../..');
  const defaultBin = path.join(repoRoot, 'target', 'debug', exeName);

  if (!fs.existsSync(defaultBin)) {
    cp.execFileSync('cargo', ['build', '-p', 'opending-server'], {
      cwd: repoRoot,
      stdio: 'inherit',
    });
  }

  if (!fs.existsSync(defaultBin)) {
    throw new Error(`Expected opending-server binary at ${defaultBin}`);
  }
  return defaultBin;
}

interface LiveServerHandle {
  baseUrl: string;
  stop(): Promise<void>;
}

async function startLiveOpendingServer(): Promise<LiveServerHandle> {
  const fsMod = 'node:fs';
  const osMod = 'node:os';
  const pathMod = 'node:path';
  const cpMod = 'node:child_process';
  const fs = (await import(fsMod)) as NodeFsModule;
  const os = (await import(osMod)) as NodeOsModule;
  const path = (await import(pathMod)) as NodePathModule;
  const cp = (await import(cpMod)) as NodeChildProcessModule;
  const proc = getNodeProcess();

  const binary = await resolveOrBuildServerBinary();
  const port = await allocateFreePort();
  const baseUrl = `http://127.0.0.1:${port}`;
  const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), 'opending-e2e-live-'));
  const dbPath = path.join(tempDir, 'opending.db');

  const logs: string[] = [];
  let exited = false;
  let exitInfo = '';

  const child = cp.spawn(binary, [], {
    env: {
      ...proc.env,
      OPENDING_DATABASE_URL: `sqlite://${dbPath}?mode=rwc`,
      OPENDING_BIND_ADDR: `127.0.0.1:${port}`,
      OPENDING_PUBLIC_URL: baseUrl,
      OPENDING_ALLOW_SIGNUP: 'open',
      OPENDING_CORS_ORIGINS: 'http://127.0.0.1:4173,http://localhost:4173',
      RUST_LOG: proc.env.RUST_LOG ?? 'opending_server=warn',
    },
    stdio: 'pipe',
  });

  child.stdout?.on('data', (chunk) => logs.push(textDecoder.decode(chunk)));
  child.stderr?.on('data', (chunk) => logs.push(textDecoder.decode(chunk)));
  child.on('exit', (code, signal) => {
    exited = true;
    exitInfo = `code=${String(code)} signal=${String(signal)}`;
  });

  const deadline = Date.now() + 20_000;
  let healthy = false;
  while (Date.now() < deadline) {
    if (exited) {
      fs.rmSync(tempDir, { recursive: true, force: true });
      throw new Error(`opending-server exited prematurely (${exitInfo}):\n${logs.join('')}`);
    }
    try {
      const resp = await fetch(`${baseUrl}/healthz`);
      if (resp.ok) {
        healthy = true;
        break;
      }
    } catch {
      // Server still binding listener
    }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }

  if (!healthy) {
    child.kill('SIGKILL');
    fs.rmSync(tempDir, { recursive: true, force: true });
    throw new Error(`Timed out waiting for opending-server /healthz at ${baseUrl}:\n${logs.join('')}`);
  }

  return {
    baseUrl,
    async stop(): Promise<void> {
      if (!exited && child.exitCode === null) {
        const exitPromise = new Promise<void>((resolve) => {
          child.on('exit', () => resolve());
        });
        child.kill('SIGTERM');
        await Promise.race([
          exitPromise,
          new Promise<void>((resolve) =>
            setTimeout(() => {
              if (!exited && child.exitCode === null) {
                child.kill('SIGKILL');
              }
              resolve();
            }, 3_000),
          ),
        ]);
      }
      fs.rmSync(tempDir, { recursive: true, force: true });
    },
  };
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

async function registerUserViaUi(
  page: Page,
  isPhone: boolean,
  serverUrl: string,
  user: { email: string; username: string; displayName: string; password: string },
): Promise<void> {
  await openPreferences(page, isPhone);
  await page.getByTestId('pref-cat-account').click();
  await page.getByTestId('account-signin-btn').click();
  await expect(page.getByTestId('auth-screen')).toBeVisible();

  const serverUrlInput = page.getByTestId('auth-server-url');
  if (!(await serverUrlInput.isVisible())) {
    await page.getByTestId('auth-change-server').click();
    await expect(serverUrlInput).toBeVisible();
  }
  await serverUrlInput.fill(serverUrl);
  await serverUrlInput.blur();
  if (await page.getByTestId('auth-change-server').isVisible()) {
    await page.getByTestId('auth-change-server').click();
    await expect(page.getByTestId('auth-server-display')).toHaveText(serverUrl);
  }
  await expect(page.getByTestId('auth-server-status')).toBeVisible({ timeout: 10_000 });

  await page.getByTestId('auth-tab-signup').click();
  await page.getByTestId('auth-email').fill(user.email);
  await page.getByTestId('auth-username').fill(user.username);
  await page.getByTestId('auth-display-name').fill(user.displayName);
  await page.getByTestId('auth-password').fill(user.password);
  await page.getByTestId('auth-submit-btn').click();

  await expect(page.getByTestId('account-status-badge')).toHaveText('Signed in', {
    timeout: 15_000,
  });
  await expect(page.getByTestId('account-display-name')).toHaveText(user.displayName);
  await page.getByTestId('preferences-close').click();
  await expect(page.getByTestId('preferences-view')).toHaveCount(0);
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
    await page
      .getByTestId('mobile-lists-drawer')
      .getByRole('button', { name: new RegExp(title) })
      .click();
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

async function waitForSynced(page: Page, isPhone: boolean): Promise<void> {
  if (isPhone) {
    await page.getByTestId('mob-more-btn').click();
    const pill = page.getByTestId('sync-status-pill').first();
    await expect(pill).toHaveAttribute('data-sync-state', 'synced', { timeout: 15_000 });
    await page.keyboard.press('Escape');
    return;
  }
  const pill = page.getByTestId('sync-status-pill').first();
  await expect(pill).toHaveAttribute('data-sync-state', 'synced', { timeout: 15_000 });
}

test.describe('Live multi-user sync E2E against real opending-server', () => {
  let server: LiveServerHandle;

  test.beforeAll(async () => {
    test.setTimeout(90_000);
    server = await startLiveOpendingServer();
  });

  test.afterAll(async () => {
    if (server) {
      await server.stop();
    }
  });

  test('Alice and Bob sync live over WebSocket, replay offline edits, and keep Today private', async ({
    browser,
  }, testInfo) => {
    test.setTimeout(60_000);
    const isPhone = testInfo.project.name === 'phone';
    const contextOptions = {
      baseURL: testInfo.project.use.baseURL,
      viewport: testInfo.project.use.viewport,
      deviceScaleFactor: testInfo.project.use.deviceScaleFactor,
      hasTouch: testInfo.project.use.hasTouch,
      isMobile: testInfo.project.use.isMobile,
    };

    const aliceContext = await browser.newContext(contextOptions);
    const bobContext = await browser.newContext(contextOptions);
    const pageErrors: string[] = [];

    try {
      const alicePage = await aliceContext.newPage();
      const bobPage = await bobContext.newPage();
      alicePage.on('pageerror', (err) => pageErrors.push(`alice: ${err.message}`));
      bobPage.on('pageerror', (err) => pageErrors.push(`bob: ${err.message}`));

      await Promise.all([alicePage.goto('/'), bobPage.goto('/')]);
      await Promise.all([
        expect(alicePage.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true', {
          timeout: 15_000,
        }),
        expect(bobPage.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true', {
          timeout: 15_000,
        }),
      ]);

      const runSuffix = `${isPhone ? 'm' : 'd'}${Date.now().toString(36)}`;

      // 1. Register & sign in Alice and Bob simultaneously against the live opending-server.
      await registerUserViaUi(alicePage, isPhone, server.baseUrl, {
        email: `alice-${runSuffix}@example.com`,
        username: `alice_${runSuffix}`,
        displayName: 'Alice',
        password: 'AlicePassword!2026',
      });
      await registerUserViaUi(bobPage, isPhone, server.baseUrl, {
        email: `bob-${runSuffix}@example.com`,
        username: `bob_${runSuffix}`,
        displayName: 'Bob',
        password: 'BobPassword!2026',
      });

      await Promise.all([waitForSynced(alicePage, isPhone), waitForSynced(bobPage, isPhone)]);

      const captureInProject = async (targetPage: typeof alicePage, title: string): Promise<void> => {
        if (isPhone) {
          await targetPage.getByTestId('mtab-add').click();
          await expect(targetPage.getByTestId('qe-card')).toBeVisible();
          await targetPage.getByTestId('mob-quick-entry-input').fill(title);
          await targetPage.getByTestId('mob-quick-entry-submit').click();
          await expect(targetPage.getByTestId('qe-card')).toBeHidden();
        } else {
          await targetPage.getByTestId('dock-new-task').click();
          await expect(targetPage.getByTestId('qe-card')).toBeVisible();
          await targetPage.getByTestId('qe-title').fill(title);
          await targetPage.getByTestId('qe-save').click();
          await expect(targetPage.getByTestId('qe-card')).toBeHidden();
        }
      };

      // 2. Alice creates a shared Project + initial task, then generates an Editor invite link.
      const projectName = `Live Roadmap ${runSuffix}`;
      await createProject(alicePage, isPhone, projectName);

      await captureInProject(alicePage, 'Shared launch checklist');
      await expect(
        alicePage.getByTestId('engine-task-row').filter({ hasText: 'Shared launch checklist' }),
      ).toBeVisible();
      await waitForSynced(alicePage, isPhone);

      await alicePage.getByTestId('project-share-btn').click();
      await expect(alicePage.getByTestId('share-sheet')).toBeVisible();
      await alicePage.getByTestId('share-invite-role').selectOption('editor');
      await alicePage.getByTestId('share-generate-link-btn').click();
      await expect(alicePage.getByTestId('share-generated-link')).toBeVisible({ timeout: 10_000 });
      const generatedLink = (
        await alicePage.getByTestId('share-generated-link').textContent()
      )?.trim();
      expect(generatedLink).toBeTruthy();
      const invitePath = new URL(generatedLink!).pathname;
      await alicePage.keyboard.press('Escape');
      await expect(alicePage.getByTestId('share-sheet')).toHaveCount(0);

      // 3. Bob visits the invite URL and accepts it via the real server.
      await bobPage.goto(invitePath);
      await expect(bobPage.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true', {
        timeout: 15_000,
      });
      await expect(bobPage.getByTestId('invite-accept-view')).toBeVisible({ timeout: 10_000 });
      await expect(bobPage.getByTestId('invite-accept-btn')).toBeVisible({ timeout: 10_000 });
      await bobPage.getByTestId('invite-accept-btn').click();

      await expect(bobPage.getByTestId('special-view-project')).toBeVisible({ timeout: 15_000 });
      await expect(
        bobPage.getByTestId('engine-task-row').filter({ hasText: 'Shared launch checklist' }),
      ).toBeVisible({ timeout: 15_000 });
      await waitForSynced(bobPage, isPhone);

      // 4. Live WebSocket propagation: Alice -> Bob and Bob -> Alice with ZERO manual reload!
      await captureInProject(alicePage, 'Alice live WS task');
      await expect(
        bobPage.getByTestId('engine-task-row').filter({ hasText: 'Alice live WS task' }),
      ).toBeVisible({ timeout: 10_000 });

      await captureInProject(bobPage, 'Bob live WS task');
      await expect(
        alicePage.getByTestId('engine-task-row').filter({ hasText: 'Bob live WS task' }),
      ).toBeVisible({ timeout: 10_000 });

      // 5. Offline toggle on Bob: Bob captures offline, reconnects, and Alice receives it live!
      await bobContext.setOffline(true);
      await captureInProject(bobPage, 'Bob offline queued task');
      await expect(
        bobPage.getByTestId('engine-task-row').filter({ hasText: 'Bob offline queued task' }),
      ).toBeVisible();
      await expect(
        alicePage.getByTestId('engine-task-row').filter({ hasText: 'Bob offline queued task' }),
      ).toHaveCount(0);

      await bobContext.setOffline(false);
      await waitForSynced(bobPage, isPhone);
      await expect(
        alicePage.getByTestId('engine-task-row').filter({ hasText: 'Bob offline queued task' }),
      ).toBeVisible({ timeout: 15_000 });

      // 6. Independent Personal Today views: Alice schedules shared task for Today; Bob's Today stays private!
      const aliceSharedRow = alicePage
        .getByTestId('engine-task-row')
        .filter({ hasText: 'Shared launch checklist' });
      if (isPhone) {
        await aliceSharedRow.click();
        await aliceSharedRow.click();
      } else {
        await aliceSharedRow.dblclick();
      }
      if (isPhone) {
        await alicePage.getByTestId('mob-pill-when').click();
        await alicePage.getByTestId('when-preset-today').click();
        await alicePage.getByTestId('inline-task-editor-done').click();
      } else {
        await alicePage.getByTestId('pill-when').click();
        await alicePage.getByTestId('when-preset-today').click();
        await alicePage.getByTestId('proj-effort-sum').click();
      }
      await waitForSynced(alicePage, isPhone);

      // Push a shared barrier task so we deterministically know Alice's Today op already reached server + Bob.
      await captureInProject(alicePage, 'Overlay sync barrier');
      await expect(
        bobPage.getByTestId('engine-task-row').filter({ hasText: 'Overlay sync barrier' }),
      ).toBeVisible({ timeout: 10_000 });

      await openToday(alicePage, isPhone);
      await expect(alicePage.getByTestId('today-view')).toContainText('Shared launch checklist');

      await openToday(bobPage, isPhone);
      await expect(bobPage.getByTestId('today-view')).not.toContainText('Shared launch checklist');

      // Confirm Bob still sees the shared project & tasks cleanly after returning to project view.
      await openProjectByName(bobPage, isPhone, projectName);
      await expect(
        bobPage.getByTestId('engine-task-row').filter({ hasText: 'Shared launch checklist' }),
      ).toBeVisible();

      expect(pageErrors).toEqual([]);
    } finally {
      await aliceContext.close();
      await bobContext.close();
    }
  });
});
