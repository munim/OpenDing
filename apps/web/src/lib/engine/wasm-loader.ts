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
  createEngine(snapshotJson?: string | null): Promise<WasmEngineInstance>;
  coreVersion(): Promise<string>;
}

interface GeneratedWasmModule {
  default: (moduleOrPath?: unknown) => Promise<unknown>;
  WasmEngine: new (snapshotJson?: string | null) => WasmEngineInstance;
  core_version: () => string;
}

let wasmModulePromise: Promise<GeneratedWasmModule> | null = null;

async function loadGeneratedWasmModule(): Promise<GeneratedWasmModule> {
  if (!wasmModulePromise) {
    wasmModulePromise = (async () => {
      const mod = (await import('../wasm-pkg/opending_wasm.js')) as unknown as GeneratedWasmModule;
      await mod.default();
      return mod;
    })();
  }
  return wasmModulePromise;
}

export function createBrowserWasmRuntime(): WasmRuntimeAdapter {
  return {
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
