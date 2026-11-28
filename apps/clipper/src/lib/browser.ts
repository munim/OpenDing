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
  if (!api.scripting?.executeScript) {
    return '';
  }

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
 * when running inside a WebExtension context. Calls `permissions.request` directly
 * without a preceding async `permissions.contains` check so Firefox/Safari MV3
 * preserve the synchronous user-gesture context.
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
    return await new Promise<boolean>((resolve) => {
      let settled = false;
      const done = (granted: boolean): void => {
        if (!settled) {
          settled = true;
          resolve(Boolean(granted));
        }
      };

      const maybePromise = api.permissions!.request!({ origins: [pattern] }, (granted) => {
        done(Boolean(granted));
      });
      if (maybePromise && typeof (maybePromise as Promise<boolean>).then === 'function') {
        (maybePromise as Promise<boolean>).then(
          (granted) => done(Boolean(granted)),
          () => done(false),
        );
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
