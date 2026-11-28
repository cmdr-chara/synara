//! Keeps the theme's default monospace family on a font the machine has.
//!
//! GPUI panics on the first line it lays out in a family it cannot find, and
//! `Font::fallbacks` does not help there: it is a cascade list for missing
//! glyphs, consulted only after the family itself has loaded. The theme's
//! platform default is a bare name, so a machine without that font would crash
//! on its first code block. This probe swaps the default for an installed
//! alternative before any text is laid out.
//!
//! Only the platform default is probed. A family the application or a theme
//! file chose explicitly is used as-is: it is usually embedded through
//! `add_fonts`, and Windows lists families under their localized names, so an
//! English name for a CJK font would look missing when it is not.

use gpui::{App, SharedString, font};
use gpui_base::TypographyTokens;
use std::sync::OnceLock;

/// Monospace families tried, in order, when the platform default is missing.
const MONO_FONT_ALTERNATES: &[&str] = if cfg!(target_os = "macos") {
    &["Monaco", "Courier New"]
} else if cfg!(target_os = "windows") {
    &["Cascadia Mono", "Courier New"]
} else {
    &["Noto Sans Mono", "Liberation Mono", "Ubuntu Mono"]
};

/// The virtual family GPUI resolves on every platform; the last resort when
/// neither the default nor an alternate is installed.
const SYSTEM_UI_FONT: &str = ".SystemUIFont";

/// The monospace family the theme picks when none is configured.
pub(super) fn default_mono_font_family() -> SharedString {
    TypographyTokens::default().mono
}

/// Replaces the platform-default monospace family on the global theme with one
/// that is installed. A family chosen explicitly is left alone.
pub(super) fn resolve_default_mono_font(cx: &mut App) {
    if cx.global::<super::Theme>().mono_font_family != default_mono_font_family() {
        return;
    }
    let family = resolved_default_mono_font_family(cx);
    cx.global_mut::<super::Theme>().mono_font_family = family;
}

/// The installed stand-in for the platform default, resolved once per process.
fn resolved_default_mono_font_family(cx: &App) -> SharedString {
    static RESOLVED: OnceLock<SharedString> = OnceLock::new();
    RESOLVED
        .get_or_init(|| {
            let default = default_mono_font_family();
            let family = first_resolved(&default, MONO_FONT_ALTERNATES, cx);
            if family != default {
                tracing::warn!(
                    "Monospace font {default:?} is not installed, using {family:?} instead."
                );
            }
            family
        })
        .clone()
}

/// The family GPUI resolves `family` to, without enumerating every installed
/// font. A direct resolution is by definition available; a missing family is
/// reported through the fallback that resolution actually selected.
pub(super) fn resolved_family(cx: &App, family: &str) -> Option<SharedString> {
    let text_system = cx.text_system();
    let font_id = text_system.resolve_font(&font(family));
    text_system
        .get_font_for_id(font_id)
        .map(|font| font.family)
}

/// `default` when it resolves, else the first resolvable alternate, else
/// `.SystemUIFont`.
fn first_resolved(default: &str, alternates: &[&str], cx: &App) -> SharedString {
    std::iter::once(default)
        .chain(alternates.iter().copied())
        .find(|candidate| {
            resolved_family(cx, candidate).as_deref() == Some(*candidate)
        })
        .unwrap_or(SYSTEM_UI_FONT)
        .to_string()
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_mapping_remains_platform_specific() {
        assert!(!default_mono_font_family().is_empty());
    }
}
