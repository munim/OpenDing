import { mount } from 'svelte';
import './app.css';
import App from './App.svelte';
import QuickEntryStandalone from './features/quick-entry/QuickEntryStandalone.svelte';

const target = document.getElementById('app');

if (!target) {
  throw new Error('OpenDing root container #app not found');
}

const pathname = window.location.pathname.replace(/\/+$/, '') || '/';
const isQuickEntryRoute = pathname === '/quick-entry';

const app = isQuickEntryRoute
  ? mount(QuickEntryStandalone, { target })
  : mount(App, { target });

export default app;
