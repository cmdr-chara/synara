//! Upstream code-theme preset catalog (apps/web/src/theme/theme.seed.generated.ts),
//! extracted verbatim into assets/theme-seeds.json. Each preset carries the
//! accent/ink/surface triple plus semantic diff/skill colors per variant.

use serde_json::Value;

fn catalog() -> Value {
    static CATALOG: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    CATALOG
        .get_or_init(|| {
            serde_json::from_str(include_str!("../assets/theme-seeds.json"))
                .unwrap_or_else(|_| serde_json::json!({}))
        })
        .clone()
}

/// The seed for one preset+variant, or None when the preset does not ship
/// that variant upstream (e.g. dracula has no light variant).
pub(crate) fn seed(preset_id: &str, variant: &str) -> Option<Value> {
    catalog()
        .get(preset_id)
        .and_then(|p| p.get(variant))
        .cloned()
}
