//! WebAssembly bindings exposing `opending-core` to the web client.

pub mod engine;
pub mod quick_entry;

use std::sync::Once;

use opending_core::DomainError;
use serde::Serialize;
use wasm_bindgen::prelude::{JsValue, wasm_bindgen};

pub use engine::{
    ActionEnvelope, ActionInput, DispatchResult, EngineCore, EntityDeltas, EntityKey, EntityRecord,
    HeadingTrashLinkRecord, ImportSummary, OrderContextRecord, PartialActionMetadata, UserPlanKey,
    ViewCounts, ViewKind, ViewQuery, ViewSnapshot,
};
pub use quick_entry::{QuickEntryParsed, parse_quick_entry as parse_quick_entry_core};

static PANIC_HOOK_INIT: Once = Once::new();

fn init_panic_hook_once() {
    PANIC_HOOK_INIT.call_once(console_error_panic_hook::set_once);
}

fn to_js_value<T: Serialize>(value: &T) -> Result<JsValue, JsValue> {
    let serializer = serde_wasm_bindgen::Serializer::json_compatible();
    value
        .serialize(&serializer)
        .map_err(|err| JsValue::from_str(&err.to_string()))
}

fn domain_err_to_js(err: DomainError) -> JsValue {
    JsValue::from_str(&err.to_string())
}

/// Returns the `opending-core` crate version to JavaScript callers.
#[wasm_bindgen]
#[must_use]
pub fn core_version() -> String {
    opending_core::version().to_string()
}

/// Stateful WebAssembly domain engine bridging `opending-core` and browser IndexedDB.
#[wasm_bindgen]
#[derive(Debug)]
pub struct WasmEngine {
    core: EngineCore,
}

#[wasm_bindgen]
impl WasmEngine {
    /// Constructs a new `WasmEngine`, optionally hydrating from a JSON `Snapshot`.
    #[wasm_bindgen(constructor)]
    pub fn new(snapshot_json: Option<String>) -> Result<WasmEngine, JsValue> {
        init_panic_hook_once();
        let core =
            EngineCore::from_snapshot_json(snapshot_json.as_deref()).map_err(domain_err_to_js)?;
        Ok(Self { core })
    }

    /// Validates and applies a JSON-serialized `DomainAction` (or `ActionEnvelope`),
    /// returning a structured `DispatchResult` including `op`, `affected_ids`,
    /// `snapshot_json`, and `entity_deltas` for durable IndexedDB persistence.
    pub fn apply_action(&mut self, action_json: &str) -> Result<JsValue, JsValue> {
        let result = self
            .core
            .apply_action_json(action_json)
            .map_err(domain_err_to_js)?;
        to_js_value(&result)
    }

    /// Evaluates a JSON-serialized `ViewQuery` against current workspace state.
    pub fn query_view(&self, query_json: &str) -> Result<JsValue, JsValue> {
        let view = self
            .core
            .query_view_json(query_json)
            .map_err(domain_err_to_js)?;
        to_js_value(&view)
    }

    /// Exports the full workspace `Snapshot` as JSON.
    pub fn export_snapshot_json(&self) -> Result<String, JsValue> {
        self.core.export_snapshot_json().map_err(domain_err_to_js)
    }

    /// Validates and imports a full workspace `Snapshot` JSON payload, returning `ImportSummary`.
    pub fn import_snapshot_json(&mut self, payload: &str) -> Result<JsValue, JsValue> {
        let summary = self
            .core
            .import_snapshot_json(payload)
            .map_err(domain_err_to_js)?;
        to_js_value(&summary)
    }

    /// Parses quick-entry shorthand (`#tag`, `!deadline`, `~15m`, `tonight`/`tomorrow`/`today`)
    /// relative to `today_iso` (`YYYY-MM-DD`).
    pub fn parse_quick_entry(&self, input: &str, today_iso: &str) -> Result<JsValue, JsValue> {
        let parsed = parse_quick_entry_core(input, today_iso).map_err(domain_err_to_js)?;
        to_js_value(&parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::core_version;

    #[test]
    fn exposes_core_version() {
        assert_eq!(core_version(), opending_core::version());
    }
}
