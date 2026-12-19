//! Two panes side by side on an iPad: which tabs they show, how they share
//! the width, and where each pane and the divider between them go. Pure, so
//! it is tested on any host; `app/split_host.rs` draws the divider and the
//! focus mark, and `app/pages.rs` places the two page views.
//!
//! The panes are a `zephium_core::split::Pane` tree, the Mac's own split
//! math, held to two leaves side by side for now. A later tmux-like tree
//! lifts that limit; the layout, the divider and the ratio clamps stay.
//! Phone tab ids are strings, so each leaf's `ItemId` maps to one here.
//!
//! An iPhone never splits, and a window narrower than [`MIN_WINDOW`] (Split
//! View, Stage Manager, a narrow portrait) shows only the focused pane until
//! it is wide again. The width alone decides it, never the bars, so showing
//! or hiding the bars never flips a split on and off.

use zephium_core::geometry::Rect;
use zephium_core::ids::ItemId;
use zephium_core::split::{self as tree, Axis, Pane};

use crate::layout::PageRect;

/// The gap between the two panes, in points; the divider is drawn in it.
pub const GAP: f64 = 8.0;
/// The narrowest window, in points, that shows two panes: an 11-inch iPad
/// or an iPad mini held upright does, half of a Split View does not.
pub const MIN_WINDOW: f64 = 700.0;
/// The narrowest a pane is made, in points, while the region has room.
pub const MIN_PANE: f64 = 280.0;
/// The ratio of the left pane is kept in this range.
pub const RATIO_MIN: f64 = 0.2;
pub const RATIO_MAX: f64 = 0.8;
/// One step of the divider by keyboard or VoiceOver.
pub const STEP: f64 = 0.05;
/// A new split shares the width evenly.
pub const EVEN: f64 = 0.5;
/// The side of the divider's touch target, in points.
pub const TARGET: f64 = crate::nav_button::TARGET;

/// One of the two panes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// Two tabs side by side and how the width is shared.
#[derive(Debug, Clone, PartialEq)]
pub struct PaneSplit {
    tree: Pane,
    /// The tab of each leaf: leaf `ItemId::from(n + 1)` shows `tabs[n]`.
    tabs: Vec<String>,
}

fn leaf(index: usize) -> ItemId {
    ItemId::from(index as u128 + 1)
}

/// A ratio made finite and kept in [`RATIO_MIN`] to [`RATIO_MAX`].
pub fn clamp_ratio(ratio: f64) -> f64 {
    if ratio.is_finite() {
        ratio.clamp(RATIO_MIN, RATIO_MAX)
    } else {
        EVEN
    }
}

/// The left pane's share as a whole percent, as VoiceOver reads it.
pub fn percent(ratio: f64) -> u32 {
    // Clamped first, so the cast neither wraps nor truncates.
    (clamp_ratio(ratio) * 100.0).round() as u32
}

fn rect(r: PageRect) -> Rect {
    Rect::new(r.x, r.y, r.width, r.height)
}

fn page(r: Rect) -> PageRect {
    PageRect {
        x: r.x,
        y: r.y,
        width: r.width,
        height: r.height,
    }
}

impl PaneSplit {
    /// `left` and `right` side by side; `None` for one tab twice.
    pub fn two(left: &str, right: &str, ratio: f64) -> Option<Self> {
        if left == right {
            return None;
        }
        let mut tree = Pane::leaf(leaf(0));
        if !tree.split(leaf(0), leaf(1), Axis::Row, false) {
            return None;
        }
        let mut split = Self {
            tree,
            tabs: vec![left.to_owned(), right.to_owned()],
        };
        split.set_ratio(ratio);
        Some(split)
    }

    fn tab_of(&self, id: ItemId) -> Option<&str> {
        (0..self.tabs.len())
            .find(|&index| leaf(index) == id)
            .map(|index| self.tabs[index].as_str())
    }

    /// The tabs, left first.
    pub fn tabs(&self) -> Vec<&str> {
        self.tree
            .tabs()
            .into_iter()
            .filter_map(|id| self.tab_of(id))
            .collect()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.tabs.iter().any(|tab| tab == id)
    }

    /// The tab on `side`.
    pub fn at(&self, side: Side) -> Option<&str> {
        let tabs = self.tabs();
        match side {
            Side::Left => tabs.first().copied(),
            Side::Right => tabs.get(1).copied(),
        }
    }

    /// The side tab `id` is on.
    pub fn side_of(&self, id: &str) -> Option<Side> {
        if self.at(Side::Left) == Some(id) {
            Some(Side::Left)
        } else if self.at(Side::Right) == Some(id) {
            Some(Side::Right)
        } else {
            None
        }
    }

    /// The tab beside `id`.
    pub fn other(&self, id: &str) -> Option<&str> {
        match self.side_of(id)? {
            Side::Left => self.at(Side::Right),
            Side::Right => self.at(Side::Left),
        }
    }

    /// The left pane's share of the width, as kept.
    pub fn ratio(&self) -> f64 {
        match &self.tree {
            Pane::Branch { ratio, .. } => *ratio,
            Pane::Leaf(_) => EVEN,
        }
    }

    /// Sets the left pane's share, clamped. Returns whether it changed.
    pub fn set_ratio(&mut self, ratio: f64) -> bool {
        let before = self.ratio();
        self.tree.set_ratio(&[], clamp_ratio(ratio));
        (self.ratio() - before).abs() > f64::EPSILON
    }

    /// Puts tab `new` in place of `old`. Refused when `old` is not
    /// shown or `new` already is.
    pub fn replace(&mut self, old: &str, new: &str) -> bool {
        if self.contains(new) {
            return false;
        }
        match self.tabs.iter_mut().find(|tab| tab.as_str() == old) {
            Some(tab) => {
                new.clone_into(tab);
                true
            }
            None => false,
        }
    }

    /// Where the panes go in `region`, the page area, in a window
    /// `window_width` wide; `None` when the window is too narrow for two,
    /// and the focused pane shows alone.
    pub fn layout(&self, window_width: f64, region: PageRect) -> Option<SplitLayout> {
        let usable = region.x.is_finite()
            && region.y.is_finite()
            && region.height >= 1.0
            && region.width.is_finite();
        if !usable || !window_width.is_finite() || window_width < MIN_WINDOW {
            return None;
        }
        let avail = region.width - GAP;
        // Two slivers are no split: the narrowest the region may be.
        if avail < MIN_PANE {
            return None;
        }
        let least = MIN_PANE.min(avail / 2.0) / avail;
        let ratio = self
            .ratio()
            .clamp(RATIO_MIN.max(least), RATIO_MAX.min(1.0 - least));
        let mut shown = self.tree.clone();
        shown.set_ratio(&[], ratio);
        let panes: Vec<(String, PageRect)> = tree::layout(&shown, rect(region), GAP)
            .into_iter()
            .filter_map(|(id, at)| self.tab_of(id).map(|tab| (tab.to_owned(), page(at))))
            .collect();
        let divider = tree::dividers(&shown, rect(region), GAP)
            .into_iter()
            .find(|divider| divider.path.is_empty())?;
        (panes.len() == 2).then(|| SplitLayout {
            region,
            panes,
            divider: page(divider.strip),
            ratio,
            least,
        })
    }
}

/// Where the two panes and the divider go.
#[derive(Debug, Clone, PartialEq)]
pub struct SplitLayout {
    /// The page area the panes share.
    pub region: PageRect,
    /// Each pane's tab and rect, left first.
    pub panes: Vec<(String, PageRect)>,
    /// The gap between them.
    pub divider: PageRect,
    /// The left pane's share as shown, after the clamps.
    pub ratio: f64,
    /// The smallest share a pane gets in this region.
    least: f64,
}

impl SplitLayout {
    /// The share the left pane gets when the divider is dragged to `x`,
    /// clamped as [`PaneSplit::layout`] clamps it.
    pub fn ratio_at(&self, x: f64) -> f64 {
        // The divider's middle follows the finger: the left pane ends half a
        // gap before it.
        let raw = tree::ratio_for(Axis::Row, rect(self.region), GAP, x - GAP / 2.0, 0.0);
        self.clamp(raw)
    }

    /// `ratio` clamped to what this region shows.
    pub fn clamp(&self, ratio: f64) -> f64 {
        clamp_ratio(ratio).clamp(RATIO_MIN.max(self.least), RATIO_MAX.min(1.0 - self.least))
    }

    /// The divider's touch target: [`TARGET`] wide, centred on the gap.
    pub fn target(&self) -> PageRect {
        let middle = self.divider.x + self.divider.width / 2.0;
        PageRect {
            x: middle - TARGET / 2.0,
            y: self.divider.y,
            width: TARGET,
            height: self.divider.height,
        }
    }

    /// The tab of the pane at `(x, y)`; none in the gap.
    pub fn pane_at(&self, x: f64, y: f64) -> Option<&str> {
        self.panes
            .iter()
            .find(|(_, at)| at.contains(x, y))
            .map(|(tab, _)| tab.as_str())
    }

    /// The rect of tab `id`'s pane.
    pub fn rect_of(&self, id: &str) -> Option<PageRect> {
        self.panes
            .iter()
            .find(|(tab, _)| tab == id)
            .map(|(_, at)| *at)
    }
}

/// Which shown page a pencil tap or squeeze goes to, and whether its hover
/// point goes with it. `under` is the tab whose shown page view holds the
/// pencil's point, when there is a point. The page under the pencil gets
/// it, with the point; with no page under the point, the active tab gets
/// it with no point, so one site never hears where the pencil is over
/// another.
pub fn pencil_target<'a>(active: &'a str, under: Option<&'a str>) -> (&'a str, bool) {
    match under {
        Some(tab) => (tab, true),
        None => (active, false),
    }
}

/// Whether two panes would show tabs of two spaces: both tabs are in a
/// space, and not the same one. An applet's tab is in no space, so it
/// stands beside a page of any space.
pub fn spaces_differ(a: Option<&str>, b: Option<&str>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if a != b)
}

/// The longest pane name a label carries, in characters.
const MAX_NAME: usize = 60;

/// What a pane shows, in a few words, for VoiceOver: an applet's name, a
/// page's title, else its host; "New Tab" for the start page.
pub fn pane_name(url: &str, title: &str) -> String {
    if let Some(name) = crate::applet::applet_name_of(url) {
        return name;
    }
    if url.is_empty() || url == crate::model::NEW_TAB_URL {
        return "New Tab".into();
    }
    let title = title.trim();
    let name = if title.is_empty() {
        url::Url::parse(url)
            .ok()
            .and_then(|parsed| parsed.host_str().map(str::to_owned))
            .unwrap_or_else(|| url.to_owned())
    } else {
        title.to_owned()
    };
    match name.char_indices().nth(MAX_NAME) {
        Some((cut, _)) => format!("{}…", &name[..cut]),
        None => name,
    }
}

/// The divider's VoiceOver label: it names both panes.
pub fn divider_label(left: &str, right: &str) -> String {
    format!("Divider between {left} and {right}")
}

/// The divider's VoiceOver value: each pane's share of the width.
pub fn divider_value(ratio: f64, left: &str, right: &str) -> String {
    let share = percent(ratio);
    format!(
        "{left} {share} percent, {right} {} percent",
        100 - share.min(100)
    )
}

/// What VoiceOver says when a shortcut moves the focus to a pane.
pub fn focused_text(name: &str) -> String {
    format!("Focused pane: {name}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_panes_never_show_two_spaces() {
        // (name, space of one pane, space of the other, differ)
        let cases = [
            ("one space", Some("home"), Some("home"), false),
            ("two spaces", Some("home"), Some("work"), true),
            ("an applet is in no space", None, Some("work"), false),
            ("spaces are not open", None, None, false),
        ];
        for (name, a, b, differ) in cases {
            assert_eq!(spaces_differ(a, b), differ, "{name}");
            assert_eq!(spaces_differ(b, a), differ, "{name}, either way");
        }
    }

    #[test]
    fn a_pencil_event_goes_to_the_page_under_it_or_the_active_one_with_no_point() {
        // (name, active, under, expected target, hover kept)
        let cases = [
            ("over the focused pane", "a", Some("a"), "a", true),
            ("over the other pane", "a", Some("b"), "b", true),
            ("over no page: the gap or the bars", "a", None, "a", false),
        ];
        for (name, active, under, target, hover) in cases {
            assert_eq!(pencil_target(active, under), (target, hover), "{name}");
        }
    }

    #[test]
    fn pane_name_cases() {
        let long = "x".repeat(80);
        // (name, url, title, expected)
        let cases = [
            ("an applet", "applet://lara/", "Lära", "lara".to_owned()),
            ("the start page", "about:blank", "", "New Tab".to_owned()),
            (
                "a title",
                "https://example.com/a",
                " Example ",
                "Example".to_owned(),
            ),
            (
                "no title: the host",
                "https://example.com/a",
                "",
                "example.com".to_owned(),
            ),
            (
                "a long title is cut",
                "https://a.test/",
                &long,
                format!("{}…", "x".repeat(60)),
            ),
        ];
        for (name, url, title, expected) in cases {
            assert_eq!(pane_name(url, title), expected, "{name}");
        }
    }

    #[test]
    fn the_divider_names_both_panes_and_their_shares() {
        assert_eq!(
            divider_label("lara", "example.com"),
            "Divider between lara and example.com"
        );
        assert_eq!(
            divider_value(0.4, "lara", "example.com"),
            "lara 40 percent, example.com 60 percent"
        );
        assert_eq!(focused_text("lara"), "Focused pane: lara");
    }

    fn area(x: f64, y: f64, width: f64, height: f64) -> PageRect {
        PageRect {
            x,
            y,
            width,
            height,
        }
    }

    /// An 11-inch iPad in landscape and upright.
    const LANDSCAPE: (f64, f64) = (1210.0, 834.0);
    const UPRIGHT: (f64, f64) = (834.0, 1210.0);

    #[test]
    fn two_refuses_one_tab_twice_and_keeps_its_order() {
        assert_eq!(PaneSplit::two("t1", "t1", EVEN), None);
        let split = PaneSplit::two("t1", "t2", EVEN).unwrap();
        assert_eq!(split.tabs(), ["t1", "t2"]);
        assert_eq!(split.at(Side::Left), Some("t1"));
        assert_eq!(split.at(Side::Right), Some("t2"));
        assert_eq!(split.side_of("t2"), Some(Side::Right));
        assert_eq!(split.side_of("t3"), None);
        assert_eq!(split.other("t1"), Some("t2"));
        assert_eq!(split.other("t2"), Some("t1"));
        assert_eq!(split.other("t3"), None);
        assert!(split.contains("t2") && !split.contains("t3"));
    }

    #[test]
    fn ratio_cases() {
        // (name, asked, kept)
        let cases = [
            ("even", 0.5, 0.5),
            ("a third", 0.33, 0.33),
            ("too small", 0.01, RATIO_MIN),
            ("too big", 0.99, RATIO_MAX),
            ("not a number", f64::NAN, EVEN),
            ("infinite", f64::INFINITY, EVEN),
        ];
        for (name, asked, kept) in cases {
            let split = PaneSplit::two("a", "b", asked).unwrap();
            assert!(
                (split.ratio() - kept).abs() < 1e-9,
                "{name}: {}",
                split.ratio()
            );
        }
        let mut split = PaneSplit::two("a", "b", EVEN).unwrap();
        assert!(split.set_ratio(0.6));
        assert!(!split.set_ratio(0.6), "unchanged");
        assert!(split.set_ratio(5.0));
        assert!((split.ratio() - RATIO_MAX).abs() < 1e-9);
    }

    #[test]
    fn replace_cases() {
        let mut split = PaneSplit::two("a", "b", EVEN).unwrap();
        assert!(!split.replace("a", "b"), "b is shown already");
        assert!(!split.replace("x", "c"), "x is not shown");
        assert!(split.replace("b", "c"));
        assert_eq!(split.tabs(), ["a", "c"]);
        assert!(split.replace("a", "d"));
        assert_eq!(split.tabs(), ["d", "c"]);
    }

    #[test]
    fn percent_cases() {
        assert_eq!(percent(0.5), 50);
        assert_eq!(percent(0.333), 33);
        assert_eq!(percent(0.0), 20, "clamped");
        assert_eq!(percent(f64::NAN), 50);
    }

    #[test]
    fn layout_cases() {
        // (name, window width, region, ratio, expected left and right
        // widths, or None for the focused pane alone)
        type Case = (&'static str, f64, PageRect, f64, Option<(f64, f64)>);
        let cases: [Case; 9] = [
            (
                "landscape, even",
                LANDSCAPE.0,
                area(0.0, 0.0, LANDSCAPE.0, LANDSCAPE.1),
                0.5,
                Some((601.0, 601.0)),
            ),
            (
                "landscape beside the sidebar",
                LANDSCAPE.0,
                area(320.0, 60.0, 890.0, 774.0),
                0.5,
                Some((441.0, 441.0)),
            ),
            (
                "upright fits",
                UPRIGHT.0,
                area(0.0, 0.0, UPRIGHT.0, UPRIGHT.1),
                0.5,
                Some((413.0, 413.0)),
            ),
            (
                "the narrow pane keeps its least width",
                UPRIGHT.0,
                area(0.0, 0.0, UPRIGHT.0, UPRIGHT.1),
                0.2,
                Some((280.0, 546.0)),
            ),
            (
                "a wide window lets the ratio reach its clamp",
                1600.0,
                area(0.0, 0.0, 1600.0, 1000.0),
                0.1,
                Some((318.4, 1273.6)),
            ),
            (
                "half of a Split View is too narrow",
                605.0,
                area(0.0, 0.0, 605.0, 834.0),
                0.5,
                None,
            ),
            (
                "Stage Manager's small window is too narrow",
                500.0,
                area(0.0, 0.0, 500.0, 600.0),
                0.5,
                None,
            ),
            (
                "a region too small for two panes",
                LANDSCAPE.0,
                area(0.0, 0.0, 200.0, 600.0),
                0.5,
                None,
            ),
            (
                "an unknown window size",
                f64::NAN,
                area(0.0, 0.0, 900.0, 600.0),
                0.5,
                None,
            ),
        ];
        for (name, window, region, ratio, expected) in cases {
            let split = PaneSplit::two("left", "right", ratio).unwrap();
            let got = split.layout(window, region);
            match (got, expected) {
                (None, None) => {}
                (Some(got), Some((left, right))) => {
                    let (l, r) = (got.panes[0].1, got.panes[1].1);
                    assert_eq!(got.panes[0].0, "left", "{name}");
                    assert!((l.width - left).abs() < 0.01, "{name}: left {}", l.width);
                    assert!((r.width - right).abs() < 0.01, "{name}: right {}", r.width);
                    // Side by side with the gap between, filling the region.
                    assert!((l.x - region.x).abs() < 1e-9, "{name}");
                    assert!((r.x - (l.x + l.width + GAP)).abs() < 1e-9, "{name}");
                    assert!((r.x + r.width - (region.x + region.width)).abs() < 1e-9);
                    assert_eq!(l.height, region.height, "{name}");
                    assert!((got.divider.x - (l.x + l.width)).abs() < 1e-9, "{name}");
                    assert!((got.divider.width - GAP).abs() < 1e-9, "{name}");
                }
                (got, expected) => panic!("{name}: {got:?} against {expected:?}"),
            }
        }
    }

    #[test]
    fn turning_keeps_the_ratio_kept_and_clamps_what_shows() {
        let split = PaneSplit::two("a", "b", 0.25).unwrap();
        let wide = split
            .layout(LANDSCAPE.0, area(0.0, 0.0, LANDSCAPE.0, LANDSCAPE.1))
            .unwrap();
        assert!((wide.ratio - 0.25).abs() < 1e-9);
        let upright = split
            .layout(UPRIGHT.0, area(0.0, 0.0, UPRIGHT.0, UPRIGHT.1))
            .unwrap();
        assert!(upright.ratio > 0.25, "a narrower region clamps it");
        assert!((split.ratio() - 0.25).abs() < 1e-9, "the kept ratio stays");
    }

    #[test]
    fn the_divider_follows_a_drag_within_the_clamps() {
        let split = PaneSplit::two("a", "b", EVEN).unwrap();
        let shown = split
            .layout(LANDSCAPE.0, area(0.0, 0.0, LANDSCAPE.0, LANDSCAPE.1))
            .unwrap();
        let avail = LANDSCAPE.0 - GAP;
        // The divider's middle at x: the left pane is x - GAP / 2 wide.
        let at = |x: f64| shown.ratio_at(x);
        assert!((at(400.0 + GAP / 2.0) - 400.0 / avail).abs() < 1e-9);
        assert!((at(0.0) - RATIO_MIN.max(MIN_PANE / avail)).abs() < 1e-9);
        assert!((at(5000.0) - RATIO_MAX.min(1.0 - MIN_PANE / avail)).abs() < 1e-9);
        assert!((at(f64::NAN) - EVEN).abs() < 1e-9);
        // The target is 44 pt, centred on the gap, as tall as the panes.
        let target = shown.target();
        assert!((target.width - TARGET).abs() < 1e-9);
        assert!(
            (target.x + TARGET / 2.0 - (shown.divider.x + GAP / 2.0)).abs() < 1e-9,
            "centred"
        );
        assert_eq!(target.height, LANDSCAPE.1);
    }

    #[test]
    fn a_touch_finds_its_pane() {
        let split = PaneSplit::two("a", "b", EVEN).unwrap();
        let shown = split
            .layout(LANDSCAPE.0, area(0.0, 0.0, LANDSCAPE.0, LANDSCAPE.1))
            .unwrap();
        assert_eq!(shown.pane_at(10.0, 10.0), Some("a"));
        assert_eq!(shown.pane_at(1200.0, 10.0), Some("b"));
        assert_eq!(shown.pane_at(604.0, 10.0), None, "the gap");
        assert_eq!(shown.rect_of("b").map(|r| r.x), Some(609.0));
        assert_eq!(shown.rect_of("c"), None);
    }
}
