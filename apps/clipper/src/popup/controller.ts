import {
  ensureOriginPermission,
  getActiveTabContext,
  openDesktopDeepLink,
  openOptionsPage,
  type ActiveTabContext,
} from '../lib/browser';
import {
  buildDesktopDeepLink,
  submitInboxCapture,
  type ClipperSettings,
  type FetchLike,
} from '../lib/delivery';
import { formatDuration, parseInlineShorthand } from '../lib/shorthand';
import { loadSettings } from '../lib/storage';
import { sanitizeClipUrl } from '../lib/url';

export interface PopupDeps {
  loadSettings?: () => Promise<ClipperSettings>;
  getActiveTabContext?: () => Promise<ActiveTabContext>;
  ensureOriginPermission?: (serverUrl: string) => Promise<boolean>;
  openOptionsPage?: () => void;
  openDesktopDeepLink?: (url: string) => void;
  closePopup?: () => void;
  fetchImpl?: FetchLike;
  now?: () => Date;
}

function createChip(kind: string, label: string): HTMLSpanElement {
  const chip = document.createElement('span');
  chip.className = 'token-chip';
  chip.dataset.kind = kind;
  chip.textContent = label;
  return chip;
}

export async function mountPopupController(
  root: Document | HTMLElement,
  deps: PopupDeps = {},
): Promise<void> {
  const q = <T extends HTMLElement>(selector: string): T => {
    const el = root.querySelector(selector);
    if (!el) {
      throw new Error(`Missing required popup element: ${selector}`);
    }
    return el as T;
  };

  const form = q<HTMLFormElement>('#clip-form');
  const titleInput = q<HTMLInputElement>('#clip-title');
  const notesInput = q<HTMLTextAreaElement>('#clip-notes');
  const tokenStrip = q<HTMLDivElement>('#token-strip');
  const urlPreview = q<HTMLDivElement>('#url-preview');
  const strippedBadge = q<HTMLSpanElement>('#stripped-badge');
  const stripToggle = q<HTMLInputElement>('#strip-tracking-toggle');
  const statusBanner = q<HTMLDivElement>('#status-banner');
  const modeBadge = q<HTMLSpanElement>('#mode-badge');
  const saveBtn = q<HTMLButtonElement>('#save-btn');
  const handoffBtn = q<HTMLButtonElement>('#handoff-btn');
  const openOptionsBtn = q<HTMLButtonElement>('#open-options-btn');

  const settings = await (deps.loadSettings ?? loadSettings)();
  const tab = await (deps.getActiveTabContext ?? getActiveTabContext)();

  const rawTabUrl = tab.url;
  let currentSanitizedUrl: string | null = null;
  let submitting = false;

  stripToggle.checked = settings.stripTracking;
  titleInput.value = tab.title;
  notesInput.value = tab.selection;

  const updateModeUi = (): void => {
    if (settings.deliveryMode === 'desktop') {
      modeBadge.textContent = 'Desktop HUD';
      saveBtn.textContent = 'Open in Desktop';
      handoffBtn.hidden = true;
    } else {
      modeBadge.textContent = 'Server PAT';
      saveBtn.textContent = 'Save to Inbox';
      handoffBtn.hidden = false;
    }
  };

  const setStatus = (tone: 'info' | 'success' | 'error', message: string): void => {
    statusBanner.hidden = false;
    statusBanner.dataset.tone = tone;
    statusBanner.textContent = message;
  };

  const clearStatus = (): void => {
    statusBanner.hidden = true;
    statusBanner.textContent = '';
  };

  const renderUrlPreview = (): void => {
    const result = sanitizeClipUrl(rawTabUrl, stripToggle.checked);
    currentSanitizedUrl = result.url;
    if (result.url) {
      urlPreview.textContent = result.url;
      if (result.strippedParams.length > 0) {
        const count = result.strippedParams.length;
        strippedBadge.hidden = false;
        strippedBadge.textContent =
          count === 1 ? '1 tracker stripped' : `${count} trackers stripped`;
      } else {
        strippedBadge.hidden = true;
        strippedBadge.textContent = '';
      }
    } else {
      urlPreview.textContent = rawTabUrl
        ? `Skipped (${result.rejectedReason ?? 'unsupported URL'})`
        : 'No active page URL';
      strippedBadge.hidden = true;
      strippedBadge.textContent = '';
    }
  };

  const renderTokens = (): void => {
    const parsed = parseInlineShorthand(titleInput.value, (deps.now ?? (() => new Date()))());
    tokenStrip.replaceChildren();

    if (parsed.when) {
      const label =
        parsed.when.kind === 'tonight'
          ? 'Tonight'
          : parsed.when.kind === 'tomorrow'
            ? `Tomorrow (${parsed.when.date})`
            : parsed.when.kind === 'today'
              ? `Today (${parsed.when.date})`
              : 'Someday';
      tokenStrip.appendChild(createChip('when', label));
    }
    if (parsed.deadline) {
      tokenStrip.appendChild(createChip('deadline', `Due ${parsed.deadline}`));
    }
    if (parsed.estimateMinutes !== null) {
      tokenStrip.appendChild(createChip('estimate', `~${formatDuration(parsed.estimateMinutes)}`));
    }
    if (parsed.project) {
      tokenStrip.appendChild(createChip('project', `@${parsed.project}`));
    }
    for (const tag of parsed.tags) {
      tokenStrip.appendChild(createChip('tag', `#${tag}`));
    }
  };

  const triggerDesktopHandoff = (): void => {
    const rawTitle = titleInput.value.trim();
    if (!rawTitle) {
      setStatus('error', 'Enter a title before handing off to Desktop.');
      titleInput.focus();
      return;
    }
    const deepLink = buildDesktopDeepLink({
      rawTitle,
      notes: notesInput.value,
      sourceUrl: rawTabUrl || null,
      stripTracking: stripToggle.checked,
      referenceDate: (deps.now ?? (() => new Date()))(),
    });
    (deps.openDesktopDeepLink ?? openDesktopDeepLink)(deepLink);
    setStatus('success', 'Handed off to OpenDing Desktop HUD.');
  };

  const handleSubmit = async (): Promise<void> => {
    if (submitting) {
      return;
    }
    clearStatus();

    if (settings.deliveryMode === 'desktop') {
      triggerDesktopHandoff();
      return;
    }

    if (!settings.pat.trim()) {
      setStatus(
        'error',
        'PAT not configured. Open Options to add a capture_inbox token, or click Desktop HUD.',
      );
      return;
    }

    submitting = true;
    saveBtn.disabled = true;
    saveBtn.textContent = 'Saving…';

    try {
      const granted = await (deps.ensureOriginPermission ?? ensureOriginPermission)(
        settings.serverUrl,
      );
      if (!granted) {
        setStatus(
          'error',
          'Host permission denied for configured server. Grant permission in Options or use Desktop HUD.',
        );
        return;
      }

      const result = await submitInboxCapture(
        {
          serverUrl: settings.serverUrl,
          pat: settings.pat,
          stripTracking: stripToggle.checked,
        },
        {
          rawTitle: titleInput.value,
          notes: notesInput.value,
          sourceUrl: currentSanitizedUrl ? rawTabUrl : null,
          stripTracking: stripToggle.checked,
          referenceDate: (deps.now ?? (() => new Date()))(),
        },
        deps.fetchImpl,
      );

      if (result.ok) {
        setStatus('success', result.message);
        const closeFn = deps.closePopup;
        if (closeFn) {
          closeFn();
        }
      } else {
        setStatus('error', result.message);
      }
    } finally {
      submitting = false;
      saveBtn.disabled = false;
      updateModeUi();
    }
  };

  titleInput.addEventListener('input', renderTokens);
  stripToggle.addEventListener('change', renderUrlPreview);
  openOptionsBtn.addEventListener('click', () => {
    (deps.openOptionsPage ?? openOptionsPage)();
  });
  handoffBtn.addEventListener('click', () => {
    triggerDesktopHandoff();
  });

  form.addEventListener('submit', (event) => {
    event.preventDefault();
    void handleSubmit();
  });

  notesInput.addEventListener('keydown', (event) => {
    if ((event.metaKey || event.ctrlKey) && event.key === 'Enter') {
      event.preventDefault();
      void handleSubmit();
    }
  });

  updateModeUi();
  renderUrlPreview();
  renderTokens();
  titleInput.focus();
  titleInput.setSelectionRange(titleInput.value.length, titleInput.value.length);
}
