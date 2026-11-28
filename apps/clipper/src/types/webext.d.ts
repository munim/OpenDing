/** Minimal typed WebExtension API surface used by OpenDing Web Clipper. */
export interface WebExtTab {
  id?: number;
  title?: string;
  url?: string;
}

export interface WebExtInjectionResult<T = unknown> {
  result?: T;
}

export interface WebExtStorageArea {
  get(
    keys?: string | string[] | Record<string, unknown> | null,
    callback?: (items: Record<string, unknown>) => void,
  ): Promise<Record<string, unknown>> | void;
  set(items: Record<string, unknown>, callback?: () => void): Promise<void> | void;
}

export interface WebExtApi {
  runtime?: {
    lastError?: { message?: string };
    openOptionsPage?: () => Promise<void> | void;
    getURL?: (path: string) => string;
  };
  storage?: {
    local: WebExtStorageArea;
  };
  tabs?: {
    query: (
      queryInfo: { active?: boolean; currentWindow?: boolean },
      callback?: (tabs: WebExtTab[]) => void,
    ) => Promise<WebExtTab[]> | void;
    create?: (
      createProperties: { url: string },
      callback?: (tab: WebExtTab) => void,
    ) => Promise<WebExtTab> | void;
    executeScript?: (
      tabId: number,
      details: { code: string },
      callback?: (results: unknown[]) => void,
    ) => Promise<unknown[]> | void;
  };
  scripting?: {
    executeScript?: <T>(injection: {
      target: { tabId: number };
      func: () => T;
    }) => Promise<WebExtInjectionResult<T>[]>;
  };
  permissions?: {
    contains?: (
      permissions: { origins?: string[] },
      callback?: (granted: boolean) => void,
    ) => Promise<boolean> | void;
    request?: (
      permissions: { origins?: string[] },
      callback?: (granted: boolean) => void,
    ) => Promise<boolean> | void;
  };
}

declare global {
  interface Window {
    chrome?: WebExtApi;
    browser?: WebExtApi;
  }
}
