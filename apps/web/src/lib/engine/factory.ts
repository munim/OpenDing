/**
 * Runtime detection factory selecting Tauri IPC (desktop) or WASM + IndexedDB (web).
 */

import type { EngineClient } from './client';
import { TauriEngineClient } from './tauri-client';
import { WasmEngineClient, type WasmEngineClientOptions } from './wasm-client';

export function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

export function createEngineClient(options?: WasmEngineClientOptions): EngineClient {
  if (isTauriRuntime()) {
    return new TauriEngineClient();
  }
  return new WasmEngineClient(options);
}
