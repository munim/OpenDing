export interface ToastAction {
  label: string;
  onClick: () => void;
}

export interface ToastMessage {
  id: number;
  text: string;
  action?: ToastAction;
}

class ToastStore {
  current = $state<ToastMessage | null>(null);
  private nextId = 1;
  private timer: ReturnType<typeof setTimeout> | null = null;

  show(text: string, options?: { action?: ToastAction; duration?: number }): number {
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }

    const id = this.nextId++;
    this.current = {
      id,
      text,
      action: options?.action,
    };

    const duration = options?.duration ?? 3600;
    if (duration > 0) {
      this.timer = setTimeout(() => {
        if (this.current?.id === id) {
          this.current = null;
        }
        this.timer = null;
      }, duration);
    }

    return id;
  }

  dismiss(): void {
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
    this.current = null;
  }
}

export const toast = new ToastStore();
