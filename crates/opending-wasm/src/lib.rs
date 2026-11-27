//! WebAssembly bindings exposing `opending-core` to the web client.

use wasm_bindgen::prelude::wasm_bindgen;

/// Returns the `opending-core` crate version to JavaScript callers.
#[wasm_bindgen]
#[must_use]
pub fn core_version() -> String {
    opending_core::version().to_string()
}

#[cfg(test)]
mod tests {
    use super::core_version;

    #[test]
    fn exposes_core_version() {
        assert_eq!(core_version(), opending_core::version());
    }
}
