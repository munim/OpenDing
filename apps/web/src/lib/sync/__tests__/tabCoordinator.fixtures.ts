export function installTabApis({ broadcast = true, locks = true } = {}) {
  const channels = new Set<TestChannel>();
  const pending = new Map<string, Promise<unknown>>();
  const originalChannel = Object.getOwnPropertyDescriptor(window, 'BroadcastChannel');
  const originalLocks = Object.getOwnPropertyDescriptor(navigator, 'locks');

  class TestChannel extends EventTarget {
    constructor(private readonly name: string) {
      super();
      channels.add(this);
    }

    postMessage(data: unknown): void {
      // Deliberately echo to the sender, so tests exercise tabId filtering too.
      for (const channel of channels) {
        if (channel.name === this.name) {
          queueMicrotask(() => channel.dispatchEvent(new MessageEvent('message', { data })));
        }
      }
    }

    close(): void {
      channels.delete(this);
    }
  }

  const lockManager = {
    request<T>(
      name: string,
      options: { ifAvailable?: boolean } | ((lock: object | null) => Promise<T>),
      callback?: (lock: object | null) => Promise<T>,
    ): Promise<T> {
      const run = typeof options === 'function' ? options : callback!;
      const previous = pending.get(name);
      if (previous && typeof options !== 'function' && options.ifAvailable) {
        return Promise.resolve().then(() => run(null));
      }
      const result = (previous ?? Promise.resolve()).then(() => run({ name }));
      const settled = result.then(() => undefined, () => undefined).finally(() => {
        if (pending.get(name) === settled) pending.delete(name);
      });
      pending.set(name, settled);
      return result;
    },
  };

  Object.defineProperty(window, 'BroadcastChannel', { configurable: true, value: broadcast ? TestChannel : undefined });
  Object.defineProperty(navigator, 'locks', { configurable: true, value: locks ? lockManager : undefined });
  return {
    channels,
    restore(): void {
      if (originalChannel) Object.defineProperty(window, 'BroadcastChannel', originalChannel);
      else Reflect.deleteProperty(window, 'BroadcastChannel');
      if (originalLocks) Object.defineProperty(navigator, 'locks', originalLocks);
      else Reflect.deleteProperty(navigator, 'locks');
    },
  };
}
