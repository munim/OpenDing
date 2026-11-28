import type { WebExtApi, WebExtTab } from '../types/webext';
import { normalizeSelectionText } from './selection';
import { serverOriginPattern } from './url';

export interface ActiveTabContext {
  title: string;
  url: string;
  selection: string;
}

export function getWebExtApi(): WebExtApi | null {
  if (typeof window === 'undefined') {
    return null;
  }
  return window.browser ?? window.chrome ?? null;
}

async function queryActiveTab(api: WebExtApi): Promise<WebExtTab | null> {
  if (!api.tabs?.query) {
    return null;
  }
  try {
    const tabs = await new Promise<WebExtTab[]>((resolve, reject) => {
      const maybePromise = api.tabs!.query({ active: true, currentWindow: true }, (result) => {
        if (api.runtime?.lastError) {
          reject(new Error(api.runtime.lastError.message ?? 'tabs.query failed'));
          return;
        }
        resolve(result ?? []);
      });
      if (maybePromise && typeof (maybePromise as Promise<WebExtTab[]>).then === 'function') {
        (maybePromise as Promise<WebExtTab[]>).then(resolve, reject);
      }
    });
    return tabs[0] ?? null;
  } catch {
    return null;
  }
}

async function extractTabSelection(api: WebExtApi, tabId: number): Promise<string> {
  // Primary MV3 path (if browser exposes scripting on activeTab)
  if (api.scripting?.executeScript) {
    try {
      const results = await api.scripting.executeScript<string>({
        target: { tabId },
        func: () => (window.getSelection ? window.getSelection()?.toString() ?? '' : ''),
      });
      const raw = results?.[0]?.result;
      if (typeof raw === 'string') {
        return normalizeSelectionText(raw);
      }
    } catch {
      // Restricted pages (chrome://, about:, PDFs) deny script injection; degrade cleanly.
    }
  }

  // Firefox / Safari compat fallback under activeTab
  if (api.tabs?.executeScript) {
    try {
      const results = await new Promise<unknown[]>((resolve, reject) => {
        const maybePromise = api.tabs!.executeScript!(
          tabId,
          { code: 'window.getSelection ? String(window.getSelection()) : ""' },
          (res) => {
            if (api.runtime?.lastError) {
              reject(new Error(api.runtime.lastError.message ?? 'tabs.executeScript failed'));
              return;
            }
            resolve(res ?? []);
          },
        );
        if (maybePromise && typeof (maybePromise as Promise<unknown[]>).then === 'function') {
          (maybePromise as Promise<unknown[]>).then(resolve, reject);
        }
      });
      const raw = results?.[0];
      if (typeof raw === 'string') {
        return normalizeSelectionText(raw);
      }
    } catch {
      // Gracefully ignore when page does not allow activeTab selection read.
    }
  }

  return '';
}

export async function getActiveTabContext(): Promise<ActiveTabContext> {
  const api = getWebExtApi();
  if (!api) {
    return { title: '', url: '', selection: '' };
  }

  const tab = await queryActiveTab(api);
  if (!tab) {
    return { title: '', url: '', selection: '' };
  }

  const title = typeof tab.title === 'string' ? tab.title.trim() : '';
  const url = typeof tab.url === 'string' ? tab.url.trim() : '';
  const selection =
    typeof tab.id === 'number' && /^https?:\/\//i.test(url)
      ? await extractTabSelection(api, tab.id)
      : '';

  return { title, url, selection };
}

/**
 * Requests optional host permission for the configured self-hosted server origin
 * when running inside a WebExtension context.
 */
export async function ensureOriginPermission(serverUrl: string): Promise<boolean> {
  const pattern = serverOriginPattern(serverUrl);
  if (!pattern) {
    return false;
  }

  const api = getWebExtApi();
  if (!api?.permissions?.request) {
    return true;
  }

  try {
    if (api.permissions.contains) {
      const already = await new Promise<boolean>((resolve) => {
        const maybePromise = api.permissions!.contains!({ origins: [pattern] }, (granted) => {
          resolve(Boolean(granted));
        });
        if (maybePromise && typeof (maybePromise as Promise<boolean>).then === 'function') {
          (maybePromise as Promise<boolean>).then(resolve, () => resolve(false));
        }
      });
      if (already) {
        return true;
      }
    }

    return await new Promise<boolean>((resolve) => {
      const maybePromise = api.permissions!.request!({ origins: [pattern] }, (granted) => {
        resolve(Boolean(granted));
      });
      if (maybePromise && typeof (maybePromise as Promise<boolean>).then === 'function') {
        (maybePromise as Promise<boolean>).then(resolve, () => resolve(false));
      }
    });
  } catch {
    return false;
  }
}

export function openOptionsPage(): void {
  const api = getWebExtApi();
  if (api?.runtime?.openOptionsPage) {
    void api.runtime.openOptionsPage();
    return;
  }
  const url = api?.runtime?.getURL ? api.runtime.getURL('options.html') : 'options.html';
  window.open(url, '_blank', 'noopener');
}

export function openDesktopDeepLink(deepLinkUrl: string): void {
  if (!deepLinkUrl.startsWith('opending://')) {
    return;
  }
  const anchor = document.createElement('a');
  anchor.href = deepLinkUrl;
  anchor.rel = 'noopener noreferrer';
  anchor.style.display = 'none';
  document.body.appendChild(anchor);
  anchor.click();
  anchor.remove();
}
