import { expect, it, vi } from 'vitest';
import { TabCoordinator } from '../tabCoordinator';
import { installTabApis } from './tabCoordinator.fixtures';

it('filters self echoes and other databases and unregisters a queued delivery on dispose', async () => {
  const apis = installTabApis();
  const onA = vi.fn();
  const onB = vi.fn();
  const onOther = vi.fn();
  const a = new TabCoordinator('db', onA);
  const b = new TabCoordinator('db', onB);
  const other = new TabCoordinator('other', onOther);
  try {
    a.broadcast({ type: 'mutation_committed', opId: 'one' });
    await Promise.resolve();
    expect(onA).not.toHaveBeenCalled();
    expect(onOther).not.toHaveBeenCalled();
    expect(onB).toHaveBeenCalledExactlyOnceWith({ type: 'mutation_committed', opId: 'one', dbName: 'db', tabId: a.tabId });

    a.broadcast({ type: 'snapshot_replaced' });
    b.dispose();
    await Promise.resolve();
    expect(onB).toHaveBeenCalledOnce();
    expect(apis.channels.size).toBe(2);
  } finally {
    a.dispose();
    b.dispose();
    other.dispose();
    apis.restore();
  }
  expect(apis.channels.size).toBe(0);
});

it.each([true, false])('excludes a second sync but queues blocking work (Web Locks=%s)', async (locks) => {
  const apis = installTabApis({ locks });
  const a = new TabCoordinator('db');
  const b = new TabCoordinator('db');
  const other = new TabCoordinator('other');
  let release!: () => void;
  const gate = new Promise<void>((resolve) => { release = resolve; });
  try {
    const running = a.withSyncLock('sync', async () => { await gate; return 'a'; });
    const contender = vi.fn(async () => 'b');
    await expect(b.withSyncLock('sync', contender)).resolves.toBeNull();
    const queued = b.withLock('sync', contender);
    await expect(other.withSyncLock('sync', async () => 'other')).resolves.toBe('other');
    expect(contender).not.toHaveBeenCalled();
    release();
    await expect(running).resolves.toBe('a');
    await expect(queued).resolves.toBe('b');
    await expect(b.withSyncLock('sync', contender)).resolves.toBe('b');
  } finally {
    release();
    apis.restore();
  }
});

it('runs without browser APIs and propagates callback failures', async () => {
  const apis = installTabApis({ locks: false, broadcast: false });
  const coordinator = new TabCoordinator('db', vi.fn());
  try {
    expect(apis.channels.size).toBe(0);
    coordinator.broadcast({ type: 'snapshot_replaced' });
    await expect(coordinator.withSyncLock('sync', async () => 1)).resolves.toBe(1);
    await expect(coordinator.withLock('snapshot', async () => { throw new Error('write failed'); })).rejects.toThrow('write failed');
  } finally {
    coordinator.dispose();
    apis.restore();
  }
});
