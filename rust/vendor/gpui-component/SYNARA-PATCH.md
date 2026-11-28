# Synara local patch

Base: `gpui-component` 0.11.0 from crates.io, Apache-2.0.

Only these files differ from the published crate:

- `src/theme/mono_font.rs`
- `src/theme/system_font.rs`

The patch replaces startup font validation by full system-font enumeration with targeted font-resolution probes. The selected font families and fallback order are unchanged; on macOS this avoids charging CoreText font enumeration to `gpui_component::init` during the first window path.
