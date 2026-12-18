//! Where the page view sits inside the window.
//!
//! The chrome reports CSS-pixel insets of the page area. A WKWebView at its
//! default zoom maps one CSS pixel to one UIKit point, so the insets apply to
//! the root view's bounds unchanged.

use serde::Deserialize;

/// Insets the chrome reports through `chrome_set_layout`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Layout {
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub left: f64,
    /// A full-screen chrome sheet is open: no page view is shown.
    pub overlay: bool,
}

/// A rectangle in UIKit points, origin at the top left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Largest inset accepted, in points; bigger than any iPad screen.
const MAX_INSET: f64 = 4096.0;

impl Layout {
    /// The insets with every value made finite and kept within bounds.
    pub fn sanitized(self) -> Self {
        let clamp = |v: f64| {
            if v.is_finite() {
                v.clamp(0.0, MAX_INSET)
            } else {
                0.0
            }
        };
        Self {
            top: clamp(self.top),
            right: clamp(self.right),
            bottom: clamp(self.bottom),
            left: clamp(self.left),
            overlay: self.overlay,
        }
    }

    /// The page rectangle inside a window of the given size, or `None` when
    /// the page must be hidden (a sheet covers it, or no area is left).
    pub fn page_rect(self, window_width: f64, window_height: f64) -> Option<PageRect> {
        let insets = self.sanitized();
        if insets.overlay || !window_width.is_finite() || !window_height.is_finite() {
            return None;
        }
        let width = window_width - insets.left - insets.right;
        let height = window_height - insets.top - insets.bottom;
        if width < 1.0 || height < 1.0 {
            return None;
        }
        Some(PageRect {
            x: insets.left,
            y: insets.top,
            width,
            height,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(top: f64, right: f64, bottom: f64, left: f64, overlay: bool) -> Layout {
        Layout {
            top,
            right,
            bottom,
            left,
            overlay,
        }
    }

    #[test]
    fn page_rect_cases() {
        let cases = [
            (
                "phone portrait",
                layout(100.0, 0.0, 80.0, 0.0, false),
                (402.0, 874.0),
                Some(PageRect {
                    x: 0.0,
                    y: 100.0,
                    width: 402.0,
                    height: 694.0,
                }),
            ),
            (
                "ipad sidebar",
                layout(60.0, 0.0, 0.0, 320.0, false),
                (1210.0, 834.0),
                Some(PageRect {
                    x: 320.0,
                    y: 60.0,
                    width: 890.0,
                    height: 774.0,
                }),
            ),
            (
                "sheet open",
                layout(0.0, 0.0, 0.0, 0.0, true),
                (402.0, 874.0),
                None,
            ),
            (
                "insets eat the window",
                layout(500.0, 0.0, 500.0, 0.0, false),
                (402.0, 874.0),
                None,
            ),
            (
                "negative and NaN insets count as zero",
                layout(-5.0, f64::NAN, f64::INFINITY, 0.0, false),
                (100.0, 200.0),
                Some(PageRect {
                    x: 0.0,
                    y: 0.0,
                    width: 100.0,
                    height: 200.0,
                }),
            ),
            (
                "window size unknown",
                layout(0.0, 0.0, 0.0, 0.0, false),
                (f64::NAN, 10.0),
                None,
            ),
        ];
        for (name, insets, (w, h), expected) in cases {
            assert_eq!(insets.page_rect(w, h), expected, "{name}");
        }
    }

    #[test]
    fn layout_parses_the_wire_shape() {
        let parsed: Layout =
            serde_json::from_str(r#"{"top":1,"right":2,"bottom":3,"left":4,"overlay":false}"#)
                .unwrap();
        assert_eq!(parsed, layout(1.0, 2.0, 3.0, 4.0, false));
    }
}
