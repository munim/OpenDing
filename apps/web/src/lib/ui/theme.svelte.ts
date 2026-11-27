export type ThemeMode = 'paper' | 'graphite' | 'system';
export type ResolvedTheme = 'paper' | 'graphite';

const STORAGE_KEY = 'opending-theme';

function readSystemDark(): boolean {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
    return false;
  }
  return window.matchMedia('(prefers-color-scheme: dark)').matches;
}

function readStoredMode(): ThemeMode {
  if (typeof window === 'undefined') return 'paper';
  try {
    const saved = window.localStorage.getItem(STORAGE_KEY);
    if (saved === 'paper' || saved === 'graphite' || saved === 'system') {
      return saved;
    }
  } catch {
    // Ignore storage errors in restricted environments
  }
  const attr = typeof document !== 'undefined' ? document.documentElement.dataset.theme : undefined;
  if (attr === 'paper' || attr === 'graphite') {
    return attr;
  }
  return 'paper';
}

function applyThemeAttribute(theme: ResolvedTheme): void {
  if (typeof document !== 'undefined') {
    document.documentElement.dataset.theme = theme;
  }
}

class ThemeStore {
  mode = $state<ThemeMode>(readStoredMode());
  private systemDark = $state<boolean>(readSystemDark());
  resolved = $derived<ResolvedTheme>(
    this.mode === 'system' ? (this.systemDark ? 'graphite' : 'paper') : this.mode,
  );

  constructor() {
    applyThemeAttribute(this.resolved);
    if (typeof window !== 'undefined' && typeof window.matchMedia === 'function') {
      const mq = window.matchMedia('(prefers-color-scheme: dark)');
      const onChange = (event: MediaQueryListEvent) => {
        this.systemDark = event.matches;
        if (this.mode === 'system') {
          applyThemeAttribute(this.systemDark ? 'graphite' : 'paper');
        }
      };
      mq.addEventListener?.('change', onChange);
    }
  }

  setMode(next: ThemeMode): void {
    this.mode = next;
    try {
      window.localStorage.setItem(STORAGE_KEY, next);
    } catch {
      // Ignore storage errors
    }
    const nextResolved: ResolvedTheme =
      next === 'system' ? (this.systemDark ? 'graphite' : 'paper') : next;
    applyThemeAttribute(nextResolved);
  }

  toggle(): ResolvedTheme {
    const next: ResolvedTheme = this.resolved === 'paper' ? 'graphite' : 'paper';
    this.setMode(next);
    return next;
  }
}

export const theme = new ThemeStore();
