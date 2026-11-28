# Synara local patch

Base: `gpui-component` 0.11.0 from crates.io, Apache-2.0.

Only these files differ from the published crate:

- `src/theme/mono_font.rs`
- `src/theme/system_font.rs`
- `src/theme/registry.rs`
- `src/theme/theme_color.rs`
- `src/highlighter/registry.rs`

The font patch replaces startup font validation by full system-font enumeration with targeted font-resolution probes. The selected font families and fallback order are unchanged; on macOS this avoids charging CoreText font enumeration to `gpui_component::init` during the first window path.

The registry patch parses the bundled default theme once per thread and reuses those `ThemeConfig` values for both the theme registry and the derived default color table. Light and dark derived color/highlight tables are initialized lazily per mode instead of both being built during startup. Theme contents and fallback behavior are unchanged.
