export type OverdueStyle = 'checkbox' | 'subline';

export const OVERDUE_STYLE_STORAGE_KEY = 'opending-overdue-style';
export const DEFAULT_OVERDUE_STYLE: OverdueStyle = 'checkbox';

export function isOverdueStyle(value: unknown): value is OverdueStyle {
  return value === 'checkbox' || value === 'subline';
}

function readStoredOverdueStyle(): OverdueStyle {
  if (typeof window === 'undefined') return DEFAULT_OVERDUE_STYLE;
  try {
    const saved = window.localStorage.getItem(OVERDUE_STYLE_STORAGE_KEY);
    if (isOverdueStyle(saved)) {
      return saved;
    }
  } catch {
    // Ignore storage errors in restricted environments
  }
  return DEFAULT_OVERDUE_STYLE;
}

function applyOverdueStyleAttribute(style: OverdueStyle): void {
  if (typeof document !== 'undefined') {
    document.documentElement.dataset.overdueStyle = style;
  }
}

export class OverdueStyleStore {
  style = $state<OverdueStyle>(readStoredOverdueStyle());

  constructor() {
    applyOverdueStyleAttribute(this.style);
  }

  setStyle(next: OverdueStyle): void {
    const resolved: OverdueStyle = isOverdueStyle(next) ? next : DEFAULT_OVERDUE_STYLE;
    this.style = resolved;
    if (typeof window !== 'undefined') {
      try {
        window.localStorage.setItem(OVERDUE_STYLE_STORAGE_KEY, resolved);
      } catch {
        // Ignore storage errors in restricted environments
      }
    }
    applyOverdueStyleAttribute(resolved);
  }

  toggle(): OverdueStyle {
    const next: OverdueStyle = this.style === 'checkbox' ? 'subline' : 'checkbox';
    this.setStyle(next);
    return next;
  }
}

export const overdueStyle = new OverdueStyleStore();
