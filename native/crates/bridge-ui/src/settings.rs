//! Editing the host's settings document without owning it.
//!
//! Same contract as the C# `SettingsDocument`: read the document, change one
//! path, post the whole thing back. Paths use the host's snake_case field names.

use serde_json::{json, Value};

pub fn get<'a>(doc: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = doc;
    for segment in path.split('.') {
        current = current.get(segment)?;
    }
    Some(current)
}

pub fn get_number(doc: &Value, path: &str) -> Option<f64> {
    get(doc, path).and_then(Value::as_f64)
}

pub fn get_bool(doc: &Value, path: &str) -> Option<bool> {
    get(doc, path).and_then(Value::as_bool)
}

pub fn get_string(doc: &Value, path: &str) -> Option<String> {
    get(doc, path)
        .and_then(Value::as_str)
        .map(|text| text.to_string())
}

/// Set one path. Returns false when an intermediate object is missing.
pub fn set(doc: &mut Value, path: &str, value: Value) -> bool {
    let segments: Vec<&str> = path.split('.').collect();
    let mut current = doc;
    for (index, segment) in segments.iter().enumerate() {
        if index + 1 == segments.len() {
            if let Some(object) = current.as_object_mut() {
                object.insert((*segment).to_string(), value);
                return true;
            }
            return false;
        }
        match current.get_mut(*segment) {
            Some(next) => current = next,
            None => return false,
        }
    }
    false
}

/// The document the settings page writes when the user asks for a reset.
pub fn defaults() -> Value {
    json!({
        "schema": 1,
        "device": {
            "backend": "simulated",
            "model_id": "velota-fuzzy63-v2-mock",
            "hid_path": null,
            "auto_reconnect": true
        },
        "source": {
            "kind": "test-pattern",
            "static_color": 0x3d7bff,
            "monitor": 0,
            "region": { "x": 0.0, "y": 0.0, "w": 1.0, "h": 1.0 },
            "mapping": {
                "kind": "grid",
                "region": { "x": 0.0, "y": 0.0, "w": 1.0, "h": 1.0 },
                "margin": 0.02
            },
            "stale_after_ms": 500
        },
        "lighting": {
            "target_fps": "fps30",
            "dual_led": "same-color",
            "write_budget": 24,
            "full_frame": false,
            "enabled": true,
            "color": {
                "brightness": 1.0,
                "saturation": 1.0,
                "gamma": 1.0,
                "dark_boost": 0.0,
                "smoothing": 0.0,
                "max_level": 255
            }
        },
        "general": {
            "launch_at_login": false,
            "start_minimized": false,
            "close_to_tray": true,
            "release_on_exit": true,
            "disable_native_effect": false,
            "log_level": "info",
            "experimental": false,
            "allow_non_lighting_writes": false
        },
        "diagnostics": { "record_traffic": false, "recording_dir": null }
    })
}
