import { ensureOriginPermission } from '../lib/browser';
import {
  testServerConnection,
  type ClipperSettings,
  type DeliveryMode,
  type FetchLike,
} from '../lib/delivery';
import { loadSettings, saveSettings } from '../lib/storage';
import { validateServerUrl } from '../lib/url';

export interface OptionsDeps {
  loadSettings?: () => Promise<ClipperSettings>;
  saveSettings?: (next: ClipperSettings) => Promise<ClipperSettings>;
  ensureOriginPermission?: (serverUrl: string) => Promise<boolean>;
  fetchImpl?: FetchLike;
}

export async function mountOptionsController(
  root: Document | HTMLElement,
  deps: OptionsDeps = {},
): Promise<void> {
  const q = <T extends HTMLElement>(selector: string): T => {
    const el = root.querySelector(selector);
    if (!el) {
      throw new Error(`Missing required options element: ${selector}`);
    }
    return el as T;
  };

  const form = q<HTMLFormElement>('#options-form');
  const serverUrlInput = q<HTMLInputElement>('#server-url');
  const patInput = q<HTMLInputElement>('#pat-input');
  const togglePatBtn = q<HTMLButtonElement>('#toggle-pat-btn');
  const modePatRadio = q<HTMLInputElement>('#mode-pat');
  const modeDesktopRadio = q<HTMLInputElement>('#mode-desktop');
  const stripTrackingCheckbox = q<HTMLInputElement>('#strip-tracking-default');
  const testBtn = q<HTMLButtonElement>('#test-connection-btn');
  const saveBtn = q<HTMLButtonElement>('#save-options-btn');
  const statusBanner = q<HTMLDivElement>('#options-status');

  const setStatus = (tone: 'info' | 'success' | 'error', message: string): void => {
    statusBanner.hidden = false;
    statusBanner.dataset.tone = tone;
    statusBanner.textContent = message;
  };

  const initial = await (deps.loadSettings ?? loadSettings)();
  serverUrlInput.value = initial.serverUrl;
  patInput.value = initial.pat;
  stripTrackingCheckbox.checked = initial.stripTracking;
  modePatRadio.checked = initial.deliveryMode === 'pat';
  modeDesktopRadio.checked = initial.deliveryMode === 'desktop';

  const readFormSettings = (): ClipperSettings => {
    const deliveryMode: DeliveryMode = modeDesktopRadio.checked ? 'desktop' : 'pat';
    return {
      serverUrl: serverUrlInput.value.trim(),
      pat: patInput.value.trim(),
      stripTracking: stripTrackingCheckbox.checked,
      deliveryMode,
    };
  };

  togglePatBtn.addEventListener('click', () => {
    const showing = patInput.type === 'text';
    patInput.type = showing ? 'password' : 'text';
    togglePatBtn.textContent = showing ? 'Show' : 'Hide';
    togglePatBtn.setAttribute('aria-pressed', showing ? 'false' : 'true');
  });

  testBtn.addEventListener('click', () => {
    void (async () => {
      const current = readFormSettings();
      const validated = validateServerUrl(current.serverUrl);
      if (!validated.ok) {
        setStatus('error', validated.error);
        return;
      }

      testBtn.disabled = true;
      testBtn.textContent = 'Testing…';
      setStatus('info', `Checking ${validated.baseUrl}…`);

      try {
        const granted = await (deps.ensureOriginPermission ?? ensureOriginPermission)(
          validated.baseUrl,
        );
        if (!granted) {
          setStatus('error', 'Host permission was not granted for this server origin.');
          return;
        }

        const res = await testServerConnection(validated.baseUrl, current.pat, deps.fetchImpl);
        if (res.ok) {
          setStatus('success', res.message);
        } else {
          setStatus('error', res.message);
        }
      } finally {
        testBtn.disabled = false;
        testBtn.textContent = 'Test Connection';
      }
    })();
  });

  form.addEventListener('submit', (event) => {
    event.preventDefault();
    void (async () => {
      const next = readFormSettings();
      if (next.deliveryMode === 'pat' || next.serverUrl.length > 0) {
        const validated = validateServerUrl(next.serverUrl);
        if (!validated.ok) {
          setStatus('error', validated.error);
          serverUrlInput.focus();
          return;
        }
        next.serverUrl = validated.baseUrl;
        serverUrlInput.value = validated.baseUrl;
      }

      saveBtn.disabled = true;
      try {
        await (deps.saveSettings ?? saveSettings)(next);
        setStatus('success', 'Settings saved.');
      } catch {
        setStatus('error', 'Failed to save settings to extension storage.');
      } finally {
        saveBtn.disabled = false;
      }
    })();
  });
}
