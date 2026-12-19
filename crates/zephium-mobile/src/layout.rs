//! Where the page view sits inside the window, and which part of it shows.
//!
//! The chrome reports CSS-pixel insets of the page area. A WKWebView at its
//! default zoom maps one CSS pixel to one UIKit point, so the insets apply to
//! the root view's bounds unchanged.
//!
//! In the standard layout the page view is the page area: it is resized,
//! never covered, when a bar or the iPad's sidebar takes room. In the
//! whole-screen layout the page view always fills the window, so showing or
//! hiding the navigation never resizes the page (a drawing canvas keeps its
//! size); while the navigation shows, the page is cut to the page area and
//! the bars show beside it.
//!
//! A sheet that leaves part of the page area free (the phone's menu, every
//! panel on an iPad) keeps the page visible around it, dimmed. The chrome
//! draws that sheet under the page view, so native cuts the sheet's rect out
//! of the page and gives every touch to the chrome, where a tap outside the
//! sheet closes it.

use serde::Deserialize;

/// A rectangle as the chrome reports it, in CSS px.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
pub struct Cover {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Insets the chrome reports through `chrome_set_layout`. The chrome also
/// sends its viewport's `width` and `height`; native reads the window's size
/// from its own bounds and ignores them, but their change makes the report
/// new, so a window that turns or resizes with the same insets is placed again.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Layout {
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub left: f64,
    /// A full-screen chrome sheet is open: no page view is shown.
    pub overlay: bool,
    /// The whole-screen page layout is on.
    #[serde(default)]
    pub whole: bool,
    /// The chrome shows its bars; the insets above are their room.
    #[serde(default)]
    pub navigation: bool,
    /// A sheet that leaves the page partly visible: its rect.
    #[serde(default)]
    pub cover: Option<Cover>,
}

/// A rectangle in UIKit points, origin at the top left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl PageRect {
    fn right(self) -> f64 {
        self.x + self.width
    }

    fn bottom(self) -> f64 {
        self.y + self.height
    }

    /// Whether `(x, y)` lies inside; the right and bottom edges are outside.
    pub fn contains(self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    fn from_edges(left: f64, top: f64, right: f64, bottom: f64) -> Option<Self> {
        (right - left >= 1.0 && bottom - top >= 1.0).then_some(Self {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        })
    }

    /// The part of `self` inside `other`; `None` when less than a point
    /// of it is.
    pub fn intersect(self, other: PageRect) -> Option<PageRect> {
        Self::from_edges(
            self.x.max(other.x),
            self.y.max(other.y),
            self.right().min(other.right()),
            self.bottom().min(other.bottom()),
        )
    }

    /// The parts of `self` outside `hole`: up to four bands.
    fn minus(self, hole: PageRect) -> Vec<PageRect> {
        let left = hole.x.max(self.x);
        let right = hole.right().min(self.right());
        let top = hole.y.max(self.y);
        let bottom = hole.bottom().min(self.bottom());
        if right - left < 1.0 || bottom - top < 1.0 {
            return vec![self];
        }
        [
            Self::from_edges(self.x, self.y, self.right(), top),
            Self::from_edges(self.x, bottom, self.right(), self.bottom()),
            Self::from_edges(self.x, top, left, bottom),
            Self::from_edges(right, top, self.right(), bottom),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

/// Where the active page view goes and how it is shown.
#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    /// The page view's frame in the window.
    pub frame: PageRect,
    /// The parts of the window where the page shows; `None`: all of
    /// `frame`. The rest of the frame is cut away and its touches go to the
    /// chrome under it.
    pub visible: Option<Vec<PageRect>>,
    /// The page takes the touches on its visible parts. False while a sheet
    /// is open over it: they go to the chrome, which closes the sheet.
    pub touches: bool,
    /// A sheet is open over the visible page, which is dimmed.
    pub dimmed: bool,
    /// The floating navigation button shows.
    pub button: bool,
    /// The bars show (in the whole-screen layout, over the page).
    pub navigation: bool,
    /// An applet fills the window and the floating button takes the person
    /// back to Zephium.
    pub back: bool,
}

/// Largest inset accepted, in points; bigger than any iPad screen.
const MAX_INSET: f64 = 4096.0;

fn finite(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(-MAX_INSET, 2.0 * MAX_INSET)
    } else {
        0.0
    }
}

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
        let cover = self.cover.and_then(|c| {
            let c = Cover {
                x: finite(c.x),
                y: finite(c.y),
                width: finite(c.width).max(0.0),
                height: finite(c.height).max(0.0),
            };
            (c.width >= 1.0 && c.height >= 1.0).then_some(c)
        });
        Self {
            top: clamp(self.top),
            right: clamp(self.right),
            bottom: clamp(self.bottom),
            left: clamp(self.left),
            overlay: self.overlay,
            whole: self.whole,
            navigation: self.navigation,
            cover,
        }
    }

    /// The page area inside a window of the given size, or `None` when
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

    /// Where the active page view goes in a window of the given size, or
    /// `None` when it is hidden.
    pub fn placement(self, window_width: f64, window_height: f64) -> Option<Placement> {
        let layout = self.sanitized();
        let area = layout.page_rect(window_width, window_height)?;
        let cover = layout.cover.map(|c| PageRect {
            x: c.x,
            y: c.y,
            width: c.width,
            height: c.height,
        });
        let whole = layout.whole;
        // Whole screen with no bars: the page is all there is.
        let bare = whole && !layout.navigation && cover.is_none();
        let frame = if whole {
            PageRect {
                x: 0.0,
                y: 0.0,
                width: window_width,
                height: window_height,
            }
        } else {
            area
        };
        let visible = match cover {
            Some(hole) => Some(area.minus(hole)),
            None if bare || !whole => None,
            None => Some(vec![area]),
        };
        if visible.as_ref().is_some_and(Vec::is_empty) {
            return None;
        }
        Some(Placement {
            frame,
            visible,
            touches: cover.is_none(),
            dimmed: cover.is_some(),
            button: whole && cover.is_none(),
            navigation: !bare,
            back: false,
        })
    }

    /// The layout an applet in front gets: the bare whole screen whatever
    /// the page-layout setting says, with no bars. An open sheet still
    /// hides the applet, or cuts its panel out of it.
    pub fn for_applet(self) -> Self {
        Self {
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
            whole: true,
            navigation: false,
            ..self
        }
    }

    /// Where an applet in front goes: see [`Self::for_applet`]. Its button
    /// is the Back button.
    pub fn applet_placement(self, window_width: f64, window_height: f64) -> Option<Placement> {
        self.for_applet()
            .placement(window_width, window_height)
            .map(|placed| Placement {
                back: placed.button,
                navigation: false,
                ..placed
            })
    }
}

impl Placement {
    /// Whether a touch at `(x, y)` in the window goes to the page.
    pub fn takes_touch(&self, x: f64, y: f64) -> bool {
        if !self.touches {
            return false;
        }
        match &self.visible {
            Some(parts) => parts.iter().any(|part| part.contains(x, y)),
            None => self.frame.contains(x, y),
        }
    }

    /// The smallest rect around every visible part.
    pub fn visible_bounds(&self) -> PageRect {
        let Some(parts) = self.visible.as_ref().filter(|parts| !parts.is_empty()) else {
            return self.frame;
        };
        let left = parts.iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
        let top = parts.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
        let right = parts
            .iter()
            .map(|p| p.right())
            .fold(f64::NEG_INFINITY, f64::max);
        let bottom = parts
            .iter()
            .map(|p| p.bottom())
            .fold(f64::NEG_INFINITY, f64::max);
        PageRect::from_edges(left, top, right, bottom).unwrap_or(self.frame)
    }

    /// This placement cut to one pane of a split (`crate::split`): the
    /// page view takes the pane's rect and shows where both the pane and
    /// this placement show. `None` when none of the pane shows. A pane is
    /// never an applet alone, so it has no Back button.
    pub fn pane(&self, rect: PageRect) -> Option<Placement> {
        let visible = match &self.visible {
            None => rect.intersect(self.frame).map(|part| vec![part]),
            Some(parts) => Some(
                parts
                    .iter()
                    .filter_map(|part| part.intersect(rect))
                    .collect::<Vec<_>>(),
            ),
        }?;
        if visible.is_empty() {
            return None;
        }
        let whole = visible.len() == 1 && visible[0] == rect;
        Some(Placement {
            frame: rect,
            visible: (!whole).then_some(visible),
            back: false,
            ..self.clone()
        })
    }

    /// The visible parts in the page view's own coordinates; `None` when
    /// the whole view shows.
    pub fn visible_in_frame(&self) -> Option<Vec<PageRect>> {
        let frame = self.frame;
        self.visible.as_ref().map(|parts| {
            parts
                .iter()
                .map(|part| PageRect {
                    x: part.x - frame.x,
                    y: part.y - frame.y,
                    width: part.width,
                    height: part.height,
                })
                .collect()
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
            ..Layout::default()
        }
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> PageRect {
        PageRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn page_rect_cases() {
        let cases = [
            (
                "phone portrait",
                layout(100.0, 0.0, 80.0, 0.0, false),
                (402.0, 874.0),
                Some(rect(0.0, 100.0, 402.0, 694.0)),
            ),
            (
                "ipad sidebar",
                layout(60.0, 0.0, 0.0, 320.0, false),
                (1210.0, 834.0),
                Some(rect(320.0, 60.0, 890.0, 774.0)),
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
                Some(rect(0.0, 0.0, 100.0, 200.0)),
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
        let parsed: Layout = serde_json::from_str(
            r#"{"top":1,"right":2,"bottom":3,"left":4,"overlay":false,"whole":true,"navigation":true,"cover":{"x":5,"y":6,"width":7,"height":8}}"#,
        )
        .unwrap();
        assert!(parsed.whole && parsed.navigation);
        // The chrome's viewport size rides along; native takes it and ignores it.
        let sized: Layout = serde_json::from_str(
            r#"{"top":1,"right":2,"bottom":3,"left":4,"overlay":false,"whole":false,"navigation":false,"cover":null,"width":402,"height":874}"#,
        )
        .unwrap();
        assert_eq!(sized, layout(1.0, 2.0, 3.0, 4.0, false));
        assert_eq!(
            parsed.cover,
            Some(Cover {
                x: 5.0,
                y: 6.0,
                width: 7.0,
                height: 8.0
            })
        );
    }

    const PHONE: (f64, f64) = (402.0, 874.0);
    const PAD: (f64, f64) = (1210.0, 834.0);

    #[test]
    fn standard_resizes_the_page_to_its_area() {
        // The iPad's sidebar takes 320 pt: the page view gets the rest, so a
        // desktop-width page lays out in 890 pt and is never cut.
        let placed = Layout {
            left: 320.0,
            top: 24.0,
            navigation: true,
            ..Layout::default()
        }
        .placement(PAD.0, PAD.1)
        .unwrap();
        assert_eq!(placed.frame, rect(320.0, 24.0, 890.0, 810.0));
        assert_eq!(placed.visible, None);
        assert!(placed.touches && !placed.dimmed && !placed.button);
        assert!(placed.takes_touch(400.0, 400.0));
        assert!(!placed.takes_touch(100.0, 400.0), "the sidebar's touch");
    }

    #[test]
    fn whole_screen_without_bars_fills_the_window() {
        let placed = Layout {
            whole: true,
            ..Layout::default()
        }
        .placement(PHONE.0, PHONE.1)
        .unwrap();
        assert_eq!(placed.frame, rect(0.0, 0.0, 402.0, 874.0));
        assert_eq!(placed.visible, None);
        assert!(placed.touches && placed.button && !placed.navigation);
        assert!(placed.takes_touch(1.0, 1.0));
    }

    #[test]
    fn whole_screen_with_bars_cuts_the_page_but_keeps_its_size() {
        let placed = Layout {
            top: 62.0,
            bottom: 90.0,
            whole: true,
            navigation: true,
            ..Layout::default()
        }
        .placement(PHONE.0, PHONE.1)
        .unwrap();
        assert_eq!(placed.frame, rect(0.0, 0.0, 402.0, 874.0), "no resize");
        assert_eq!(placed.visible, Some(vec![rect(0.0, 62.0, 402.0, 722.0)]));
        assert!(placed.button && placed.navigation && placed.touches);
        assert!(placed.takes_touch(200.0, 400.0));
        assert!(!placed.takes_touch(200.0, 850.0), "the phone bar's touch");
        assert!(!placed.takes_touch(200.0, 10.0));
        assert_eq!(
            placed.visible_in_frame(),
            Some(vec![rect(0.0, 62.0, 402.0, 722.0)])
        );
    }

    #[test]
    fn a_menu_keeps_the_page_visible_around_it_and_dimmed() {
        // The phone's menu rises over the bottom 400 pt of the page area.
        let placed = Layout {
            top: 62.0,
            bottom: 90.0,
            navigation: true,
            cover: Some(Cover {
                x: 0.0,
                y: 474.0,
                width: 402.0,
                height: 400.0,
            }),
            ..Layout::default()
        }
        .placement(PHONE.0, PHONE.1)
        .unwrap();
        assert_eq!(placed.frame, rect(0.0, 62.0, 402.0, 722.0));
        assert_eq!(placed.visible, Some(vec![rect(0.0, 62.0, 402.0, 412.0)]));
        assert!(placed.dimmed && !placed.touches && !placed.button);
        assert!(!placed.takes_touch(200.0, 100.0), "a tap closes the sheet");
        assert_eq!(
            placed.visible_in_frame(),
            Some(vec![rect(0.0, 0.0, 402.0, 412.0)])
        );
    }

    #[test]
    fn an_ipad_panel_cuts_a_hole() {
        let placed = Layout {
            top: 24.0,
            left: 320.0,
            whole: true,
            navigation: true,
            cover: Some(Cover {
                x: 400.0,
                y: 48.0,
                width: 560.0,
                height: 500.0,
            }),
            ..Layout::default()
        }
        .placement(PAD.0, PAD.1)
        .unwrap();
        assert_eq!(placed.frame, rect(0.0, 0.0, 1210.0, 834.0));
        assert_eq!(
            placed.visible,
            Some(vec![
                rect(320.0, 24.0, 890.0, 24.0),
                rect(320.0, 548.0, 890.0, 286.0),
                rect(320.0, 48.0, 80.0, 500.0),
                rect(960.0, 48.0, 250.0, 500.0),
            ])
        );
        assert!(placed.dimmed && !placed.button);
    }

    #[test]
    fn a_cover_outside_the_page_or_broken_changes_nothing() {
        let base = Layout {
            top: 62.0,
            bottom: 90.0,
            navigation: true,
            ..Layout::default()
        };
        let outside = Layout {
            cover: Some(Cover {
                x: 0.0,
                y: 800.0,
                width: 402.0,
                height: 74.0,
            }),
            ..base
        }
        .placement(PHONE.0, PHONE.1)
        .unwrap();
        assert_eq!(outside.visible, Some(vec![rect(0.0, 62.0, 402.0, 722.0)]));
        let broken = Layout {
            cover: Some(Cover {
                x: f64::NAN,
                y: 0.0,
                width: 0.0,
                height: f64::INFINITY,
            }),
            ..base
        }
        .placement(PHONE.0, PHONE.1)
        .unwrap();
        assert_eq!(broken.visible, None);
        assert!(broken.touches);
    }

    #[test]
    fn a_cover_over_the_whole_page_hides_it() {
        let placed = Layout {
            cover: Some(Cover {
                x: -10.0,
                y: -10.0,
                width: 500.0,
                height: 900.0,
            }),
            ..Layout::default()
        }
        .placement(PHONE.0, PHONE.1);
        assert_eq!(placed, None);
    }

    #[test]
    fn an_applet_takes_the_bare_whole_screen_in_either_layout() {
        // (name, layout the chrome reported, expected frame, visible, button)
        let standard = Layout {
            top: 62.0,
            bottom: 90.0,
            navigation: true,
            ..Layout::default()
        };
        let whole_with_bars = Layout {
            whole: true,
            ..standard
        };
        let pad_sidebar = Layout {
            top: 24.0,
            left: 320.0,
            navigation: true,
            ..Layout::default()
        };
        let cases = [
            ("standard", standard, PHONE),
            ("whole with bars shown", whole_with_bars, PHONE),
            ("ipad sidebar", pad_sidebar, PAD),
            ("ipad split view, narrow", pad_sidebar, (375.0, 834.0)),
        ];
        for (name, reported, (w, h)) in cases {
            let placed = reported.applet_placement(w, h).unwrap();
            assert_eq!(placed.frame, rect(0.0, 0.0, w, h), "{name}");
            assert_eq!(placed.visible, None, "{name}");
            assert!(
                placed.touches && !placed.dimmed && !placed.navigation,
                "{name}"
            );
            assert!(placed.button && placed.back, "{name}: the Back button");
            assert!(placed.takes_touch(1.0, 1.0), "{name}");
            assert!(placed.takes_touch(w - 1.0, h - 1.0), "{name}");
        }
        // A web page never gets the Back button.
        assert!(!whole_with_bars.placement(PHONE.0, PHONE.1).unwrap().back);
    }

    #[test]
    fn a_sheet_still_hides_or_cuts_an_applet() {
        let full = Layout {
            overlay: true,
            navigation: true,
            ..Layout::default()
        };
        assert_eq!(full.applet_placement(PHONE.0, PHONE.1), None);
        let panel = Layout {
            top: 24.0,
            left: 320.0,
            navigation: true,
            cover: Some(Cover {
                x: 400.0,
                y: 48.0,
                width: 560.0,
                height: 500.0,
            }),
            ..Layout::default()
        };
        let placed = panel.applet_placement(PAD.0, PAD.1).unwrap();
        assert_eq!(placed.frame, rect(0.0, 0.0, PAD.0, PAD.1));
        assert!(placed.dimmed && !placed.touches && !placed.button && !placed.back);
        // The bars never show: the page shows all around the panel.
        assert!(!placed.navigation);
        assert_eq!(placed.visible.as_ref().map(Vec::len), Some(4));
        assert!(!placed.takes_touch(100.0, 400.0), "a tap closes the panel");
    }

    #[test]
    fn a_pane_shows_where_its_placement_does() {
        // (name, layout, pane rect, expected visible, or None for all)
        let bare = Layout {
            whole: true,
            ..Layout::default()
        };
        let bars = Layout {
            top: 24.0,
            left: 320.0,
            whole: true,
            navigation: true,
            ..Layout::default()
        };
        let standard = Layout {
            top: 24.0,
            navigation: true,
            ..Layout::default()
        };
        let left = rect(0.0, 0.0, 601.0, 834.0);
        let right = rect(609.0, 0.0, 601.0, 834.0);
        let cases: [(&str, Layout, PageRect, Option<Vec<PageRect>>); 4] = [
            ("bare whole screen: all of it", bare, left, None),
            (
                "the bars cut the left pane under the sidebar",
                bars,
                left,
                Some(vec![rect(320.0, 24.0, 281.0, 810.0)]),
            ),
            (
                "the bars cut only the top of the right pane",
                bars,
                right,
                Some(vec![rect(609.0, 24.0, 601.0, 810.0)]),
            ),
            (
                "standard: a pane inside the page area",
                standard,
                rect(0.0, 24.0, 601.0, 810.0),
                None,
            ),
        ];
        for (name, layout, pane, expected) in cases {
            let base = layout.placement(PAD.0, PAD.1).unwrap();
            let placed = base.pane(pane).unwrap();
            assert_eq!(placed.frame, pane, "{name}");
            assert_eq!(placed.visible, expected, "{name}");
            assert!(!placed.back, "{name}");
            assert_eq!(placed.touches, base.touches, "{name}");
        }
        // A pane wholly under a panel does not show.
        let panel = Layout {
            whole: true,
            cover: Some(Cover {
                x: 0.0,
                y: 0.0,
                width: 700.0,
                height: 834.0,
            }),
            ..Layout::default()
        }
        .placement(PAD.0, PAD.1)
        .unwrap();
        assert_eq!(panel.pane(left), None);
        assert!(panel.pane(right).unwrap().dimmed);
    }

    #[test]
    fn visible_bounds_cases() {
        let whole = Layout {
            whole: true,
            ..Layout::default()
        }
        .placement(PAD.0, PAD.1)
        .unwrap();
        assert_eq!(whole.visible_bounds(), rect(0.0, 0.0, PAD.0, PAD.1));
        let panel = Layout {
            top: 24.0,
            left: 320.0,
            whole: true,
            navigation: true,
            cover: Some(Cover {
                x: 400.0,
                y: 48.0,
                width: 560.0,
                height: 500.0,
            }),
            ..Layout::default()
        }
        .placement(PAD.0, PAD.1)
        .unwrap();
        assert_eq!(panel.visible_bounds(), rect(320.0, 24.0, 890.0, 810.0));
        assert_eq!(
            rect(0.0, 0.0, 10.0, 10.0).intersect(rect(5.0, 5.0, 10.0, 10.0)),
            Some(rect(5.0, 5.0, 5.0, 5.0))
        );
        assert_eq!(
            rect(0.0, 0.0, 10.0, 10.0).intersect(rect(20.0, 0.0, 5.0, 5.0)),
            None
        );
    }

    #[test]
    fn a_full_sheet_hides_the_page_in_either_layout() {
        for whole in [false, true] {
            let placed = Layout {
                overlay: true,
                whole,
                navigation: true,
                ..Layout::default()
            }
            .placement(PHONE.0, PHONE.1);
            assert_eq!(placed, None, "whole {whole}");
        }
    }
}
