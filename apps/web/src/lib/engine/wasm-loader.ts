/**
 * Typed loader for the wasm-pack generated `opending-wasm` bundle.
 */

export interface WasmEngineInstance {
  apply_action(actionJson: string): unknown;
  query_view(queryJson: string): unknown;
  export_snapshot_json(): string;
  import_snapshot_json(payload: string): unknown;
  parse_quick_entry(input: string, todayIso: string): unknown;
  free?(): void;
}

export interface WasmRuntimeAdapter {
  preload?(): Promise<void>;
  createEngine(snapshotJson?: string | null): Promise<WasmEngineInstance>;
  coreVersion(): Promise<string>;
}

interface GeneratedWasmModule {
  default: (moduleOrPath?: unknown) => Promise<unknown>;
  WasmEngine: new (snapshotJson?: string | null) => WasmEngineInstance;
  core_version: () => string;
}

let wasmModulePromise: Promise<GeneratedWasmModule> | null = null;

function loadGeneratedWasmModule(): Promise<GeneratedWasmModule> {
  if (!wasmModulePromise) {
    wasmModulePromise = (async () => {
      const mod = (await import('../wasm-pkg/opending_wasm.js')) as unknown as GeneratedWasmModule;
      await mod.default();
      return mod;
    })().catch((err: unknown) => {
      // A failed speculative fetch must not poison the actual engine initialization.
      wasmModulePromise = null;
      throw err;
    });
  }
  return wasmModulePromise;
}

export async function preloadWasm(): Promise<void> {
  await loadGeneratedWasmModule();
}

export function createBrowserWasmRuntime(): WasmRuntimeAdapter {
  return {
    preload: preloadWasm,
    async createEngine(snapshotJson?: string | null): Promise<WasmEngineInstance> {
      const mod = await loadGeneratedWasmModule();
      return new mod.WasmEngine(snapshotJson ?? null);
    },
    async coreVersion(): Promise<string> {
      const mod = await loadGeneratedWasmModule();
      return mod.core_version();
    },
  };
}
