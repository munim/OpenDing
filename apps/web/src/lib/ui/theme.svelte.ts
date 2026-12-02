export type ThemeMode = 'paper' | 'graphite' | 'system';
export type ResolvedTheme = 'paper' | 'graphite';

const STORAGE_KEY = 'opending-theme';

function readStoredMode(): ThemeMode {
  if (typeof window === 'undefined') return 'system';
  try {
    const saved = window.localStorage.getItem(STORAGE_KEY);
    if (saved === 'paper' || saved === 'graphite' || saved === 'system') {
      return saved;
    }
  } catch {
    // Ignore storage errors in restricted environments
  }
  const root = typeof document !== 'undefined' ? document.documentElement : undefined;
  // Without the HTML bootstrap, a fixture can provide its own initial theme.
  // The bootstrap sets a resolved theme, not a stored user preference.
  if (root && !root.hasAttribute('data-theme-boot')) {
    const attr = root.dataset.theme;
    if (attr === 'paper' || attr === 'graphite') return attr;
  }
  return 'system';
}

function readQuickEntryTheme(): ResolvedTheme | undefined {
  if (typeof window === 'undefined' || window.location.pathname.replace(/\/+$/, '') !== '/quick-entry') {
    return undefined;
  }
  const param = new URLSearchParams(window.location.search).get('theme');
  return param === 'paper' || param === 'graphite' ? param : undefined;
}

function applyTheme(theme: ResolvedTheme): void {
  if (typeof document === 'undefined') return;
  document.documentElement.dataset.theme = theme;
  const meta = document.querySelector<HTMLMetaElement>('meta[name="theme-color"]');
  if (meta) meta.content = theme === 'graphite' ? '#181a1e' : '#fbfbfc';
}

class ThemeStore {
  mode = $state<ThemeMode>(readStoredMode());
  private readonly quickEntryTheme = readQuickEntryTheme();
  private systemDark = $state(false);
  resolved = $derived<ResolvedTheme>(
    this.quickEntryTheme ?? (this.mode === 'system' ? (this.systemDark ? 'graphite' : 'paper') : this.mode),
  );

  constructor() {
    try {
      const mq =
        typeof window !== 'undefined' ? window.matchMedia?.('(prefers-color-scheme: dark)') : undefined;
      if (mq) {
        this.systemDark = mq.matches;
        const onChange = (event: MediaQueryListEvent) => {
          this.systemDark = event.matches;
          if (this.mode === 'system') applyTheme(this.resolved);
        };
        if (mq.addEventListener) mq.addEventListener('change', onChange);
        else mq.addListener?.(onChange);
      }
    } catch {
      // System appearance is unavailable in some environments.
    }
    applyTheme(this.resolved);
    // Let CSS follow data-theme after the bootstrap.
    if (typeof document !== 'undefined' && document.documentElement.hasAttribute('data-theme-boot')) {
      document.documentElement.style.removeProperty('color-scheme');
    }
  }

  setMode(next: ThemeMode): void {
    this.mode = next;
    try {
      window.localStorage.setItem(STORAGE_KEY, next);
    } catch {
      // Ignore storage errors
    }
    applyTheme(this.resolved);
  }

  toggle(): ResolvedTheme {
    const next: ResolvedTheme = this.resolved === 'paper' ? 'graphite' : 'paper';
    this.setMode(next);
    return next;
  }
}

export const theme = new ThemeStore();
