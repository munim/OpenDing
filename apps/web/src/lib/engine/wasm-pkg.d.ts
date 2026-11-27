declare module '*/wasm-pkg/opending_wasm.js' {
  export class WasmEngine {
    constructor(snapshot_json?: string | null);
    free(): void;
    apply_action(action_json: string): unknown;
    query_view(query_json: string): unknown;
    export_snapshot_json(): string;
    import_snapshot_json(payload: string): unknown;
    parse_quick_entry(input: string, today_iso: string): unknown;
  }

  export function core_version(): string;

  export function initSync(module: { module: BufferSource | WebAssembly.Module } | BufferSource | WebAssembly.Module): unknown;

  export default function initWasm(moduleOrPath?: unknown): Promise<unknown>;
}
