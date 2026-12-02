export type OverdueStyle = 'checkbox' | 'subline' | 'section';

export const OVERDUE_STYLE_STORAGE_KEY = 'opending-overdue-style';
export const DEFAULT_OVERDUE_STYLE: OverdueStyle = 'checkbox';

export const OVERDUE_STYLE_ORDER: readonly OverdueStyle[] = [
  'checkbox',
  'subline',
  'section',
] as const;

export const OVERDUE_STYLE_LABELS: Readonly<Record<OverdueStyle, string>> = {
  checkbox: 'Checkbox & Age',
  subline: 'Sub-line Context',
  section: 'Carried Over Section',
};

export const OVERDUE_STYLE_SHORT_LABELS: Readonly<Record<OverdueStyle, string>> = {
  checkbox: 'Checkbox',
  subline: 'Sub-line',
  section: 'Section',
};

export function isOverdueStyle(value: unknown): value is OverdueStyle {
  return value === 'checkbox' || value === 'subline' || value === 'section';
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
    const currentIndex = OVERDUE_STYLE_ORDER.indexOf(this.style);
    const next: OverdueStyle =
      OVERDUE_STYLE_ORDER[(currentIndex + 1) % OVERDUE_STYLE_ORDER.length] ?? DEFAULT_OVERDUE_STYLE;
    this.setStyle(next);
    return next;
  }
}

export const overdueStyle = new OverdueStyleStore();
