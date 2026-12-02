import { mount } from 'svelte';
import './app.css';
import App, { startEngineBoot } from './App.svelte';
import QuickEntryStandalone from './features/quick-entry/QuickEntryStandalone.svelte';
import { isTauriRuntime, preloadWasm } from './lib/engine';

const target = document.getElementById('app');

if (!target) {
  throw new Error('OpenDing root container #app not found');
}

const pathname = window.location.pathname.replace(/\/+$/, '') || '/';
const isQuickEntryRoute = pathname === '/quick-entry';

let browserBoot: ReturnType<typeof startEngineBoot> | undefined;
if (!isQuickEntryRoute && !isTauriRuntime() && import.meta.env.MODE !== 'test') {
  void preloadWasm().catch(() => undefined);
  browserBoot = startEngineBoot();
}

const app = isQuickEntryRoute
  ? mount(QuickEntryStandalone, { target })
  : mount(App, {
      target,
      props: {
        takeBrowserBoot: () => {
          const boot = browserBoot;
          browserBoot = undefined;
          return boot;
        },
      },
    });

export default app;
