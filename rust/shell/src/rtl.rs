//! RTL layout mirroring driven by the active i18n locale.
//!
//! Same model as gpui-base's `LogicalStyledExt` (logical start/end helpers
//! that mirror in RTL), but reading the shell's own locale preference static
//! instead of an App global — so call sites need no `cx` threading. Arabic is
//! the only RTL locale upstream ships. Physical helpers keep their meaning;
//! the design canvas spatial surface deliberately stays physical.

use gpui_kit::base::LayoutDirection;
use gpui_kit::{div, AbsoluteLength, App, DefiniteLength, Div, JustifyContent, Length, Styled};

pub fn is_rtl() -> bool {
    is_rtl_locale(&crate::i18n::current_locale())
}

pub fn is_rtl_locale(locale: &str) -> bool {
    LayoutDirection::from_locale(locale).is_rtl()
}

/// Pushes the active i18n locale's direction into gpui-base's official
/// `LayoutDirection` global, so gpui-kit components and the shell's own
/// logical helpers mirror consistently. Called at startup and whenever the
/// language preference changes.
pub fn sync_layout_direction(cx: &mut App) {
    let direction = LayoutDirection::from_locale(&crate::i18n::current_locale());
    direction.set_global(cx);
}

/// A horizontal flex row whose first child sits on the start edge.
pub fn h_flex_dir() -> Div {
    if is_rtl() {
        div().flex().flex_row_reverse().items_center()
    } else {
        div().flex().flex_row().items_center()
    }
}

pub trait RtlStyledExt: Styled + Sized {
    /// Padding on the start edge (left in LTR, right in RTL).
    fn psd(self, length: impl Into<DefiniteLength>) -> Self {
        let length = length.into();
        if is_rtl() {
            self.pr(length)
        } else {
            self.pl(length)
        }
    }
    /// Padding on the end edge.
    fn ped(self, length: impl Into<DefiniteLength>) -> Self {
        let length = length.into();
        if is_rtl() {
            self.pl(length)
        } else {
            self.pr(length)
        }
    }
    /// Margin on the start edge.
    fn msd(self, length: impl Into<Length>) -> Self {
        let length = length.into();
        if is_rtl() {
            self.mr(length)
        } else {
            self.ml(length)
        }
    }
    /// Margin on the end edge.
    fn med(self, length: impl Into<Length>) -> Self {
        let length = length.into();
        if is_rtl() {
            self.ml(length)
        } else {
            self.mr(length)
        }
    }
    /// Absolute inset from the start edge of the positioned ancestor.
    fn inset_sd(self, length: impl Into<Length>) -> Self {
        let length = length.into();
        if is_rtl() {
            self.right(length)
        } else {
            self.left(length)
        }
    }
    /// Absolute inset from the end edge.
    fn inset_ed(self, length: impl Into<Length>) -> Self {
        let length = length.into();
        if is_rtl() {
            self.left(length)
        } else {
            self.right(length)
        }
    }
    /// Corner radius of both start corners.
    fn rounded_sd(self, radius: impl Into<AbsoluteLength>) -> Self {
        let radius = radius.into();
        if is_rtl() {
            self.rounded_r(radius)
        } else {
            self.rounded_l(radius)
        }
    }
    /// Corner radius of both end corners.
    fn rounded_ed(self, radius: impl Into<AbsoluteLength>) -> Self {
        let radius = radius.into();
        if is_rtl() {
            self.rounded_l(radius)
        } else {
            self.rounded_r(radius)
        }
    }
    /// Border width on the start edge.
    fn border_sd(mut self, width: impl Into<AbsoluteLength>) -> Self {
        let width = Some(width.into());
        let widths = &mut self.style().border_widths;
        if is_rtl() {
            widths.right = width;
        } else {
            widths.left = width;
        }
        self
    }
    /// Border width on the end edge.
    fn border_ed(mut self, width: impl Into<AbsoluteLength>) -> Self {
        let width = Some(width.into());
        let widths = &mut self.style().border_widths;
        if is_rtl() {
            widths.left = width;
        } else {
            widths.right = width;
        }
        self
    }
    /// Packs children against the row's start edge (CSS flex-start).
    fn justify_flex_start(mut self) -> Self {
        self.style().justify_content = Some(JustifyContent::FlexStart);
        self
    }
    /// Packs children against the row's end edge (CSS flex-end).
    fn justify_flex_end(mut self) -> Self {
        self.style().justify_content = Some(JustifyContent::FlexEnd);
        self
    }
    /// Text aligned to the start edge.
    fn text_start_d(self) -> Self {
        if is_rtl() {
            self.text_right()
        } else {
            self.text_left()
        }
    }
    /// Text aligned to the end edge.
    fn text_end_d(self) -> Self {
        if is_rtl() {
            self.text_left()
        } else {
            self.text_right()
        }
    }
}

impl<T: Styled> RtlStyledExt for T {}

/// Applies RTL-aware defaults at the window root: in RTL the base text
/// alignment is right, matching gpui-base's surface behavior.
pub fn root_text_align<T: Styled>(el: T) -> T {
    if is_rtl() {
        el.text_right()
    } else {
        el
    }
}

pub fn direction_for(locale: &str) -> &'static str {
    if LayoutDirection::from_locale(locale).is_rtl() {
        "rtl"
    } else {
        "ltr"
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rtl_locale_detection() {
        use super::is_rtl_locale;
        assert!(is_rtl_locale("ar"));
        assert!(is_rtl_locale("ar-EG"));
        assert!(!is_rtl_locale("en"));
        assert!(!is_rtl_locale("it"));
        assert!(!is_rtl_locale(""));
    }
}
