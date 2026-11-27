export const MOBILE_BREAKPOINT = 780;

function readInitialWidth(): number {
  if (typeof window === 'undefined') return 1360;
  return window.innerWidth || 1360;
}

function readInitialMobile(): boolean {
  if (typeof window === 'undefined') return false;
  if (typeof window.matchMedia === 'function') {
    const mq = window.matchMedia(`(max-width: ${MOBILE_BREAKPOINT}px)`);
    if (typeof mq.matches === 'boolean') {
      return mq.matches || (window.innerWidth > 0 && window.innerWidth <= MOBILE_BREAKPOINT);
    }
  }
  return window.innerWidth <= MOBILE_BREAKPOINT;
}

class ViewportStore {
  width = $state<number>(readInitialWidth());
  isMobile = $state<boolean>(readInitialMobile());

  private initialized = false;
  private cleanupFn: (() => void) | null = null;

  constructor() {
    this.init();
  }

  init(): void {
    if (this.initialized || typeof window === 'undefined') return;
    this.initialized = true;

    const update = () => {
      const nextWidth = window.innerWidth;
      this.width = nextWidth;
      if (typeof window.matchMedia === 'function') {
        const mq = window.matchMedia(`(max-width: ${MOBILE_BREAKPOINT}px)`);
        this.isMobile = mq.matches || (nextWidth > 0 && nextWidth <= MOBILE_BREAKPOINT);
      } else {
        this.isMobile = nextWidth <= MOBILE_BREAKPOINT;
      }
    };

    update();
    window.addEventListener('resize', update, { passive: true });

    let mql: MediaQueryList | null = null;
    if (typeof window.matchMedia === 'function') {
      mql = window.matchMedia(`(max-width: ${MOBILE_BREAKPOINT}px)`);
      mql.addEventListener?.('change', update);
    }

    this.cleanupFn = () => {
      window.removeEventListener('resize', update);
      mql?.removeEventListener?.('change', update);
      this.initialized = false;
    };
  }

  setForTest(width: number): void {
    this.width = width;
    this.isMobile = width <= MOBILE_BREAKPOINT;
  }

  destroy(): void {
    this.cleanupFn?.();
    this.cleanupFn = null;
  }
}

export const viewport = new ViewportStore();
