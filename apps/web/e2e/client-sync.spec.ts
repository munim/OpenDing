import { expect, test, type Page } from '@playwright/test';

interface WireOpEnvelope {
  protocol_version: number;
  op_id: string;
  actor_id: string;
  actor_type: 'human' | 'agent' | 'integration';
  timestamp_ms: number;
  client_seq: number;
  action: Record<string, unknown>;
}

interface WireServerOpRecord {
  server_seq: number;
  received_at_ms: number;
  envelope: WireOpEnvelope;
}

interface NodeIncomingMessage {
  method?: string;
  url?: string;
  headers: Record<string, string | string[] | undefined>;
  on(event: 'data', listener: (chunk: Uint8Array) => void): void;
  on(event: 'end', listener: () => void): void;
}

interface NodeServerResponse {
  setHeader(name: string, value: string): void;
  writeHead(statusCode: number, headers?: Record<string, string>): void;
  end(body?: string): void;
}

interface NodeSocket {
  destroyed: boolean;
  writable: boolean;
  write(data: string | Uint8Array): void;
  end(): void;
  destroy(): void;
  on(event: 'data', listener: (chunk: Uint8Array) => void): void;
  on(event: 'close' | 'error', listener: () => void): void;
}

interface NodeHttpServer {
  listen(port: number, host: string, cb: () => void): void;
  address(): { port: number } | string | null;
  close(cb: () => void): void;
  on(event: 'upgrade', listener: (req: NodeIncomingMessage, socket: NodeSocket) => void): void;
}

interface NodeHttpModule {
  createServer(handler: (req: NodeIncomingMessage, res: NodeServerResponse) => void): NodeHttpServer;
}

interface NodeCryptoModule {
  createHash(algorithm: string): {
    update(data: string): { digest(encoding: 'base64'): string };
  };
}

const WS_MAGIC_GUID = '258EAFA5-E914-47DA-95CA-C5AB0DC85B11';
const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder();

function concatBytes(chunks: readonly Uint8Array[]): Uint8Array {
  let total = 0;
  for (const chunk of chunks) total += chunk.length;
  const out = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.length;
  }
  return out;
}

function encodeWsTextFrame(text: string): Uint8Array {
  const payload = textEncoder.encode(text);
  const len = payload.length;
  if (len < 126) {
    const frame = new Uint8Array(2 + len);
    frame[0] = 0x81;
    frame[1] = len;
    frame.set(payload, 2);
    return frame;
  }
  if (len < 65536) {
    const frame = new Uint8Array(4 + len);
    frame[0] = 0x81;
    frame[1] = 126;
    const view = new DataView(frame.buffer);
    view.setUint16(2, len, false);
    frame.set(payload, 4);
    return frame;
  }
  const frame = new Uint8Array(10 + len);
  frame[0] = 0x81;
  frame[1] = 127;
  const view = new DataView(frame.buffer);
  view.setBigUint64(2, BigInt(len), false);
  frame.set(payload, 10);
  return frame;
}

async function createTestSyncRelay(expectedToken: string) {
  const httpSpecifier = 'node:http';
  const cryptoSpecifier = 'node:crypto';
  const http = (await import(httpSpecifier)) as NodeHttpModule;
  const crypto = (await import(cryptoSpecifier)) as NodeCryptoModule;

  let seq = 0;
  const opLog: WireServerOpRecord[] = [];
  const seenOpIds = new Set<string>();
  const wsSockets = new Set<NodeSocket>();
  const wsWaiters: Array<() => void> = [];

  const tasks = new Map<string, Record<string, unknown>>();

  function applyOpToSnapshot(env: WireOpEnvelope): void {
    const action = env.action;
    if (action.type === 'create_task' && typeof action.task_id === 'string') {
      if (!tasks.has(action.task_id)) {
        tasks.set(action.task_id, {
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
      }
    } else if (action.type === 'complete_task' && typeof action.task_id === 'string') {
      const existing = tasks.get(action.task_id);
      if (existing) {
        existing.lifecycle = { status: 'completed', at: env.timestamp_ms };
        existing.completed_by = action.completed_by ?? env.actor_id;
        existing.updated_at = env.timestamp_ms;
      }
    }
  }

  function broadcast(frame: unknown): void {
    const encoded = encodeWsTextFrame(JSON.stringify(frame));
    for (const socket of wsSockets) {
      if (!socket.destroyed && socket.writable) {
        socket.write(encoded);
      }
    }
  }

  function singleHeader(value: string | string[] | undefined): string {
    if (Array.isArray(value)) return value[0] ?? '';
    return value ?? '';
  }

  function setCors(req: NodeIncomingMessage, res: NodeServerResponse): void {
    const origin = singleHeader(req.headers.origin);
    res.setHeader('Access-Control-Allow-Origin', origin || '*');
    if (origin) {
      res.setHeader('Access-Control-Allow-Credentials', 'true');
    }
    res.setHeader('Access-Control-Allow-Headers', 'Content-Type, Authorization');
    res.setHeader('Access-Control-Allow-Methods', 'GET, POST, OPTIONS');
  }

  const server = http.createServer((req, res) => {
    setCors(req, res);

    if (req.method === 'OPTIONS') {
      res.writeHead(204);
      res.end();
      return;
    }

    const reqUrl = new URL(req.url ?? '/', 'http://127.0.0.1');
    const authHeader = singleHeader(req.headers.authorization);
    if (authHeader !== `Bearer ${expectedToken}`) {
      res.writeHead(401, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ code: 'unauthorized', message: 'invalid token' }));
      return;
    }

    if (req.method === 'GET' && reqUrl.pathname === '/api/v1/sync/snapshot') {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(
        JSON.stringify({
          protocol_version: 1,
          entities: {
            tasks: Array.from(tasks.values()),
            projects: [],
            areas: [],
            headings: [],
            checklist_items: [],
            tags: [],
            reminders: [],
            repeat_templates: [],
            external_refs: [],
          },
          user_task_plans: [],
          order_entries: [],
          shares: [],
          latest_seq: seq,
          compaction_watermark: 0,
          server_time_ms: Date.now(),
        }),
      );
      return;
    }

    if (req.method === 'GET' && reqUrl.pathname === '/api/v1/sync/pull') {
      const since = Number(reqUrl.searchParams.get('since') ?? '0') || 0;
      const limit = Math.min(
        500,
        Math.max(1, Number(reqUrl.searchParams.get('limit') ?? '500') || 500),
      );
      const matching = opLog.filter((rec) => rec.server_seq > since);
      const page = matching.slice(0, limit);
      const nextSeq = page.length > 0 ? page[page.length - 1].server_seq : since;

      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(
        JSON.stringify({
          protocol_version: 1,
          ops: page,
          revoked_scopes: [],
          next_seq: nextSeq,
          next_cursor: nextSeq,
          has_more: matching.length > limit,
          latest_seq: seq,
          server_time_ms: Date.now(),
        }),
      );
      return;
    }

    if (req.method === 'POST' && reqUrl.pathname === '/api/v1/sync/push') {
      const chunks: Uint8Array[] = [];
      req.on('data', (chunk) => chunks.push(chunk));
      req.on('end', () => {
        const body = JSON.parse(textDecoder.decode(concatBytes(chunks))) as {
          ops?: WireOpEnvelope[];
        };
        const incoming = Array.isArray(body.ops) ? body.ops : [];
        const acceptedIds: string[] = [];
        const duplicateIds: string[] = [];
        const newlyCommitted: WireServerOpRecord[] = [];

        for (const env of incoming) {
          if (seenOpIds.has(env.op_id)) {
            duplicateIds.push(env.op_id);
            continue;
          }
          seenOpIds.add(env.op_id);
          seq += 1;
          applyOpToSnapshot(env);
          const record: WireServerOpRecord = {
            server_seq: seq,
            received_at_ms: Date.now(),
            envelope: env,
          };
          opLog.push(record);
          newlyCommitted.push(record);
          acceptedIds.push(env.op_id);
        }

        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(
          JSON.stringify({
            protocol_version: 1,
            accepted_op_ids: acceptedIds,
            duplicate_op_ids: duplicateIds,
            rejected: [],
            latest_seq: seq,
            acks: acceptedIds.map((opId, idx) => ({
              op_id: opId,
              server_seq: newlyCommitted[idx]?.server_seq ?? seq,
              status: 'applied',
            })),
            server_cursor: seq,
            server_time_ms: Date.now(),
          }),
        );

        if (newlyCommitted.length > 0) {
          broadcast({
            type: 'ops_available',
            latest_seq: seq,
            ops: newlyCommitted,
          });
        }
      });
      return;
    }

    res.writeHead(404, { 'Content-Type': 'application/json' });
    res.end(JSON.stringify({ code: 'not_found', message: 'not found' }));
  });

  server.on('upgrade', (req, socket) => {
    const reqUrl = new URL(req.url ?? '/', 'http://127.0.0.1');
    const token = reqUrl.searchParams.get('token');
    const key = singleHeader(req.headers['sec-websocket-key']);
    if (reqUrl.pathname !== '/api/v1/realtime/ws' || token !== expectedToken || !key) {
      socket.write('HTTP/1.1 401 Unauthorized\r\n\r\n');
      socket.destroy();
      return;
    }

    const accept = crypto
      .createHash('sha1')
      .update(`${key}${WS_MAGIC_GUID}`)
      .digest('base64');

    socket.write(
      [
        'HTTP/1.1 101 Switching Protocols',
        'Upgrade: websocket',
        'Connection: Upgrade',
        `Sec-WebSocket-Accept: ${accept}`,
        '\r\n',
      ].join('\r\n'),
    );

    wsSockets.add(socket);
    for (const wake of wsWaiters.splice(0)) wake();

    socket.on('data', (buf) => {
      if (buf.length > 0 && (buf[0] & 0x0f) === 0x08) {
        socket.end();
      }
    });

    const cleanup = () => {
      wsSockets.delete(socket);
    };
    socket.on('close', cleanup);
    socket.on('error', cleanup);
  });

  return {
    async start(): Promise<string> {
      await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
      const addr = server.address();
      if (!addr || typeof addr === 'string') {
        throw new Error('Failed to bind test sync relay port');
      }
      return `http://127.0.0.1:${addr.port}`;
    },
    async waitForWsClients(count: number, timeoutMs = 5_000): Promise<void> {
      const deadline = Date.now() + timeoutMs;
      while (wsSockets.size < count) {
        const remaining = deadline - Date.now();
        if (remaining <= 0) {
          throw new Error(`Timed out waiting for ${count} WS clients (have ${wsSockets.size})`);
        }
        await new Promise<void>((resolve) => {
          const timer = setTimeout(resolve, Math.min(100, remaining));
          wsWaiters.push(() => {
            clearTimeout(timer);
            resolve();
          });
        });
      }
    },
    async stop(): Promise<void> {
      for (const s of wsSockets) {
        s.destroy();
      }
      wsSockets.clear();
      await new Promise<void>((resolve) => server.close(() => resolve()));
    },
  };
}

async function openInbox(page: Page, isMobile: boolean): Promise<void> {
  if (isMobile) {
    await page.getByTestId('mtab-inbox').click();
  } else {
    await page.getByTestId('nav-inbox').click();
  }
}

async function expectZeroOverflow(page: Page): Promise<void> {
  const dims = await page.evaluate(() => ({
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth: window.innerWidth,
  }));
  expect(dims.scrollWidth).toBeLessThanOrEqual(dims.innerWidth);
}

test('propagates tasks live in <500ms over WebSocket between two browser contexts and flushes offline captures on reconnect', async ({
  browser,
}, testInfo) => {
  const isMobile = testInfo.project.name === 'phone';
  const token = 'e2e-sync-token-001';
  const userId = '11111111-1111-4111-8111-111111111111';
  const relay = await createTestSyncRelay(token);
  const relayUrl = await relay.start();

  const contextOptions = isMobile
    ? {
        viewport: { width: 390, height: 844 },
        deviceScaleFactor: 2,
        hasTouch: true,
        isMobile: true,
      }
    : {
        viewport: { width: 1360, height: 880 },
        deviceScaleFactor: 2,
      };

  const contextA = await browser.newContext(contextOptions);
  const contextB = await browser.newContext(contextOptions);

  try {
    const initPayload = {
      baseUrl: relayUrl,
      accessToken: token,
      userId,
      credentials: 'omit' as const,
    };

    const injectConfig = (cfg: typeof initPayload) => {
      (window as unknown as { __OPENDING_SYNC_CONFIG__?: typeof cfg }).__OPENDING_SYNC_CONFIG__ =
        cfg;
    };

    await contextA.addInitScript(injectConfig, initPayload);
    await contextB.addInitScript(injectConfig, initPayload);

    const pageA = await contextA.newPage();
    const pageB = await contextB.newPage();

    const pageErrorsA: string[] = [];
    const pageErrorsB: string[] = [];
    const consoleErrorsA: string[] = [];
    const consoleErrorsB: string[] = [];
    let contextAOffline = false;
    pageA.on('pageerror', (err) => pageErrorsA.push(err.message));
    pageB.on('pageerror', (err) => pageErrorsB.push(err.message));
    pageA.on('console', (msg) => {
      if (msg.type() === 'error' && !contextAOffline) {
        consoleErrorsA.push(msg.text());
      }
    });
    pageB.on('console', (msg) => {
      if (msg.type() === 'error') {
        consoleErrorsB.push(msg.text());
      }
    });

    await Promise.all([pageA.goto('/'), pageB.goto('/')]);
    await Promise.all([
      expect(pageA.locator('[data-testid="shell"][data-engine-ready="true"]')).toBeVisible(),
      expect(pageB.locator('[data-testid="shell"][data-engine-ready="true"]')).toBeVisible(),
    ]);

    await relay.waitForWsClients(2);

    await Promise.all([openInbox(pageA, isMobile), openInbox(pageB, isMobile)]);
    await Promise.all([expectZeroOverflow(pageA), expectZeroOverflow(pageB)]);

    // 1. Live <500ms WS propagation from Context A -> Context B
    const liveTaskTitle = 'Live WS Sync Task Alpha';
    let submitBtnA = pageA.getByTestId('qe-save');
    if (isMobile) {
      await pageA.getByTestId('mtab-add').click();
      await expect(pageA.getByTestId('qe-card')).toBeVisible();
      await pageA.getByTestId('mob-quick-entry-input').fill(liveTaskTitle);
      submitBtnA = pageA.getByTestId('mob-quick-entry-submit');
    } else {
      await pageA.getByTestId('dock-new-task').click();
      await expect(pageA.getByTestId('qe-card')).toBeVisible();
      await pageA.getByTestId('qe-title').fill(liveTaskTitle);
      submitBtnA = pageA.getByTestId('qe-save');
    }

    const taskOnA = pageA.getByTestId('inbox-task-list').getByText(liveTaskTitle, { exact: true });
    const taskOnB = pageB.getByTestId('inbox-task-list').getByText(liveTaskTitle, { exact: true });

    // Record the exact timestamp when the click lands on Context A's submit button so
    // Playwright's pre-click actionability checks under parallel worker load aren't billed
    // to WebSocket propagation latency, and watch Context B via browser-side waitFor.
    await submitBtnA.evaluate((btn) => {
      btn.addEventListener(
        'click',
        () => {
          (window as unknown as { __OPENDING_SYNC_CLICK_AT__?: number }).__OPENDING_SYNC_CLICK_AT__ =
            Date.now();
        },
        { once: true, capture: true },
      );
    });

    const propagatedOnB = taskOnB
      .waitFor({ state: 'visible', timeout: 2_000 })
      .then(() => Date.now());

    await submitBtnA.click();

    // Context A commits locally immediately; Context B receives live WS OpsAvailable within <500ms
    const [, receivedAt, startedAt] = await Promise.all([
      taskOnA.waitFor({ state: 'visible', timeout: 2_000 }),
      propagatedOnB,
      pageA.evaluate(
        () =>
          (window as unknown as { __OPENDING_SYNC_CLICK_AT__?: number })
            .__OPENDING_SYNC_CLICK_AT__ ?? 0,
      ),
    ]);
    expect(startedAt).toBeGreaterThan(0);
    const propagationMs = receivedAt - startedAt;
    expect(propagationMs).toBeLessThan(500);

    // Verify SyncStatusPill & Diagnostics Popover show Synced + WebSocket (live)
    if (!isMobile) {
      const pillA = pageA.getByTestId('sync-status-pill');
      await expect(pillA).toHaveAttribute('data-sync-state', 'synced');
      await pillA.click();
      await expect(pageA.getByTestId('sync-diagnostics-surface')).toBeVisible();
      await expect(pageA.getByTestId('sync-diag-channel')).toHaveText('WebSocket (live)');
      await expectZeroOverflow(pageA);
      await pageA.keyboard.press('Escape');
      await expect(pageA.getByTestId('sync-diagnostics-surface')).toBeHidden();
    } else {
      await pageA.getByTestId('mob-more-btn').click();
      await expect(pageA.getByTestId('mobile-sync-overflow')).toBeVisible();
      await expect(pageA.getByTestId('sync-status-pill')).toHaveAttribute(
        'data-sync-state',
        'synced',
      );
      await expectZeroOverflow(pageA);
      await pageA.keyboard.press('Escape');
    }

    // 2. Offline capture in Context A + reconnect flush to Context B
    contextAOffline = true;
    await contextA.setOffline(true);

    const offlineTaskTitle = 'Captured Offline In Tunnel';
    if (isMobile) {
      await pageA.getByTestId('mtab-add').click();
      await expect(pageA.getByTestId('qe-card')).toBeVisible();
      await pageA.getByTestId('mob-quick-entry-input').fill(offlineTaskTitle);
      await pageA.getByTestId('mob-quick-entry-submit').click();
      await expect(pageA.getByTestId('qe-card')).toBeHidden();
    } else {
      await pageA.getByTestId('dock-new-task').click();
      await expect(pageA.getByTestId('qe-card')).toBeVisible();
      await pageA.getByTestId('qe-title').fill(offlineTaskTitle);
      await pageA.getByTestId('qe-save').click();
      await expect(pageA.getByTestId('qe-card')).toBeHidden();
    }

    // Context A renders immediately locally while offline
    await expect(
      pageA.getByTestId('inbox-task-list').getByText(offlineTaskTitle, { exact: true }),
    ).toBeVisible();
    if (!isMobile) {
      await expect(pageA.getByTestId('sync-status-pill')).toHaveAttribute(
        'data-sync-state',
        'offline',
      );
      await expect(pageA.getByTestId('sync-pending-badge')).toHaveText('1');
    }

    // Context B must NOT have the offline task yet
    await expect(
      pageB.getByTestId('inbox-task-list').getByText(offlineTaskTitle, { exact: true }),
    ).toHaveCount(0);

    // Reconnect Context A -> durable outbox flushes and Context B receives live delta
    await contextA.setOffline(false);
    contextAOffline = false;

    await expect(
      pageB.getByTestId('inbox-task-list').getByText(offlineTaskTitle, { exact: true }),
    ).toBeVisible({ timeout: 5_000 });
    if (!isMobile) {
      await expect(pageA.getByTestId('sync-status-pill')).toHaveAttribute(
        'data-sync-state',
        'synced',
      );
    }

    await Promise.all([expectZeroOverflow(pageA), expectZeroOverflow(pageB)]);
    expect(consoleErrorsA).toEqual([]);
    expect(consoleErrorsB).toEqual([]);
    expect(pageErrorsA).toEqual([]);
    expect(pageErrorsB).toEqual([]);
  } finally {
    await contextA.close();
    await contextB.close();
    await relay.stop();
  }
});
