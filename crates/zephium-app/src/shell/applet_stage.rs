//! Fork: an applet is a web app the desktop hosts in a view of its own (see
//! `desktop/src/applet`). It can take the whole window, like a space that
//! takes over the screen, or one side of the page area. The desktop places
//! and shows the applet's view; the shell only gives up the room it needs.
//!
//! - `Whole`: every engine page view leaves the stage, hidden and not just
//!   covered, so neither keyboard focus nor VoiceOver can reach a page
//!   behind the applet. Pages keep their state.
//! - `Side`: the content region is a two-leaf split tree
//!   (`zephium_core::split`): the applet is one leaf, the web split tree
//!   lays out in the other. The privileged chrome fills the window under
//!   both, so it can draw the divider in the gap and the applet's own bar.
//!   A later tree of more panes only grows this tree.
//!
//! While `Side` holds, every layout tells the desktop's watch where the
//! applet, its divider and the shared region are, once per change.

use std::sync::{Arc, Mutex};

use zephium_core::split;

use super::*;

/// How much of the window an applet takes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum AppletStage {
    /// No applet shows; pages have the stage.
    #[default]
    None,
    /// The applet takes the whole window under the desktop's band.
    Whole,
    /// The applet takes a strip at `edge`, `ratio` of the content width.
    Side { edge: AppletEdge, ratio: f64 },
}

/// The edge of the content region an applet beside the pages stands on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppletEdge {
    Left,
    Right,
}

/// The applet's share of the content width beside pages, at least.
pub(super) const MIN_SIDE_RATIO: f64 = 0.2;
/// The applet's share of the content width beside pages, at most.
pub(super) const MAX_SIDE_RATIO: f64 = 0.8;
/// The narrowest either part may be; a narrower region gives the applet all
/// of it.
pub(super) const MIN_SIDE_WIDTH: f64 = 240.0;

/// The two leaves of the side tree. They name no tab: the tree never leaves
/// this module.
const APPLET_LEAF: u128 = 1;
const PAGES_LEAF: u128 = 2;

/// Where pages and the applet go inside the content region.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct StageRegions {
    /// The room for the web split tree; none when pages leave the stage.
    pub(super) pages: Option<Rect>,
    /// The room for the applet's view; none when no applet shows there.
    pub(super) applet: Option<Rect>,
    /// The gap between the two, which the chrome draws as a divider.
    pub(super) divider: Option<Rect>,
}

/// Where an applet beside the pages stands, for the desktop: window points
/// from the top left, as the chrome's CSS pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AppletPlacement {
    /// The applet's whole strip: all of `region` when it is too narrow
    /// for both parts.
    pub applet: Rect,
    /// The gap between the applet and the pages; none when the applet
    /// takes the whole region.
    pub divider: Option<Rect>,
    /// The region the two share.
    pub region: Rect,
    pub gap: f64,
    /// The applet's share of the region, as the shell keeps it.
    pub ratio: f64,
    /// The share the applet's strip shows now, after the narrowest-part
    /// rule: 1 when it takes the whole region.
    pub share: f64,
    /// The applet stands at the right edge.
    pub right: bool,
}

impl AppletPlacement {
    /// The applet's share when the divider's middle is at window `x`: the
    /// split's own pointer rule, held between the stage's bounds.
    pub fn ratio_at(&self, x: f64) -> f64 {
        let at = split::ratio_for(
            split::Axis::Row,
            self.region,
            self.gap,
            x - self.gap / 2.0,
            self.region.y,
        );
        let share = if self.right { 1.0 - at } else { at };
        share.clamp(MIN_SIDE_RATIO, MAX_SIDE_RATIO)
    }
}

/// The desktop's ear for where the applet beside the pages stands; `None`
/// when no applet stands beside them.
#[derive(Clone)]
pub struct AppletWatch(Arc<dyn Fn(Option<AppletPlacement>) + Send + Sync>);

impl std::fmt::Debug for AppletWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AppletWatch")
    }
}

/// The watch and what it last heard: a layout that moves nothing says
/// nothing.
#[derive(Debug, Default)]
pub(super) struct SideWatch {
    watch: Option<AppletWatch>,
    told: Mutex<Option<AppletPlacement>>,
}

impl AppletStage {
    /// Every page view leaves the stage.
    pub(super) fn hides_pages(self) -> bool {
        matches!(self, Self::Whole)
    }

    /// The applet stands beside the pages.
    pub(super) fn is_side(self) -> bool {
        matches!(self, Self::Side { .. })
    }

    /// The stage as the shell keeps it: a ratio that is not a number is the
    /// middle, and any other is held between the bounds.
    pub(super) fn admitted(self) -> Self {
        match self {
            Self::Side { edge, ratio } => Self::Side {
                edge,
                ratio: if ratio.is_finite() {
                    ratio.clamp(MIN_SIDE_RATIO, MAX_SIDE_RATIO)
                } else {
                    0.5
                },
            },
            other => other,
        }
    }

    /// The side tree for a region with `room` points to share: the applet
    /// leaf first at the left edge, last at the right, each part at least
    /// `MIN_SIDE_WIDTH`.
    fn side_tree(edge: AppletEdge, ratio: f64, room: f64) -> split::Pane {
        let applet = (room * ratio).clamp(MIN_SIDE_WIDTH, room - MIN_SIDE_WIDTH);
        let applet_leaf = Box::new(split::Pane::Leaf(ItemId::from(APPLET_LEAF)));
        let pages_leaf = Box::new(split::Pane::Leaf(ItemId::from(PAGES_LEAF)));
        let (a, b, first) = match edge {
            AppletEdge::Left => (applet_leaf, pages_leaf, applet),
            AppletEdge::Right => (pages_leaf, applet_leaf, room - applet),
        };
        split::Pane::Branch {
            axis: split::Axis::Row,
            ratio: first / room,
            a,
            b,
        }
    }

    /// Splits `region`, the room pages would have with no applet, with
    /// `gap` between the parts.
    pub(super) fn regions(self, region: Rect, gap: f64) -> StageRegions {
        let whole = StageRegions {
            pages: None,
            applet: Some(region),
            divider: None,
        };
        match self.admitted() {
            Self::None => StageRegions {
                pages: Some(region),
                applet: None,
                divider: None,
            },
            Self::Whole => whole,
            Self::Side { edge, ratio } => {
                let gap = if gap.is_finite() { gap.max(0.0) } else { 0.0 };
                let room = region.width - gap;
                if !room.is_finite() || room < MIN_SIDE_WIDTH * 2.0 {
                    return whole;
                }
                let tree = Self::side_tree(edge, ratio, room);
                let mut out = StageRegions {
                    pages: None,
                    applet: None,
                    divider: split::dividers(&tree, region, gap)
                        .first()
                        .map(|divider| divider.strip),
                };
                for (leaf, rect) in split::layout(&tree, region, gap) {
                    if leaf == ItemId::from(APPLET_LEAF) {
                        out.applet = Some(rect);
                    } else {
                        out.pages = Some(rect);
                    }
                }
                out
            }
        }
    }

    /// Where the applet stands beside the pages in `region`, if it does:
    /// in a region too narrow for both parts, the whole region with no
    /// divider, so the desktop still places it and the chrome still draws
    /// its bar.
    pub(super) fn placement(self, region: Rect, gap: f64) -> Option<AppletPlacement> {
        let Self::Side { edge, ratio } = self.admitted() else {
            return None;
        };
        let parts = self.regions(region, gap);
        let applet = parts.applet?;
        let gap = if gap.is_finite() { gap.max(0.0) } else { 0.0 };
        let room = region.width - gap;
        let share = match parts.divider {
            Some(_) if room > 0.0 => applet.width / room,
            _ => 1.0,
        };
        Some(AppletPlacement {
            applet,
            divider: parts.divider,
            region,
            gap,
            ratio,
            share,
            right: edge == AppletEdge::Right,
        })
    }
}

impl Command {
    /// The stage command, for a host that cannot name `AppletStage`: no
    /// applet shows. `focus_page` gives the page in front the keyboard once
    /// it is back on the stage, when the person came to the applet from it.
    pub fn applet_stage_none(focus_page: bool) -> Self {
        Self::AppletStageSet {
            stage: AppletStage::None,
            focus_page,
        }
    }

    /// The stage command: the applet takes the whole window.
    pub fn applet_stage_whole() -> Self {
        Self::AppletStageSet {
            stage: AppletStage::Whole,
            focus_page: false,
        }
    }

    /// The stage command: the applet stands beside the pages, at the right
    /// edge when `right`, `ratio` of the content width. `focus_page` gives
    /// the page in front the keyboard, also when the stage does not change.
    pub fn applet_stage_side(right: bool, ratio: f64, focus_page: bool) -> Self {
        Self::AppletStageSet {
            stage: AppletStage::Side {
                edge: if right {
                    AppletEdge::Right
                } else {
                    AppletEdge::Left
                },
                ratio,
            },
            focus_page,
        }
    }

    /// Hands the shell the desktop's watch for an applet beside the pages.
    /// It hears where the applet stands after each layout that moves it,
    /// on the shell's thread, so it must return at once.
    pub fn applet_place_watch(
        watch: impl Fn(Option<AppletPlacement>) + Send + Sync + 'static,
    ) -> Self {
        Self::AppletPlaceWatch {
            watch: AppletWatch(Arc::new(watch)),
        }
    }
}

impl Shell {
    /// The room the web split tree has in `region` while the applet stage
    /// holds.
    pub(super) fn applet_pages_region(&self, region: Option<Rect>) -> Option<Rect> {
        let gap = self.windows.focused().map_or(0.0, |win| win.metrics.gap);
        region.and_then(|region| self.applet_stage.regions(region, gap).pages)
    }

    /// After a layout: tells the watch where the applet beside the pages
    /// stands in `region`, the whole content region, when that changed.
    pub(super) fn applet_placed(&self, region: Option<Rect>) {
        let Some(watch) = self.applet_side.watch.as_ref() else {
            return;
        };
        let gap = self.windows.focused().map_or(0.0, |win| win.metrics.gap);
        let now = region.and_then(|region| self.applet_stage.placement(region, gap));
        let mut told = self
            .applet_side
            .told
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if *told == now {
            return;
        }
        *told = now;
        drop(told);
        (watch.0)(now);
    }

    pub(super) fn set_applet_watch(&mut self, watch: AppletWatch) {
        self.applet_side.watch = Some(watch);
        // The new watch hears the present place at the next layout.
        *self
            .applet_side
            .told
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = None;
        let _ = self.relayout();
    }

    pub(super) fn set_applet_stage(&mut self, stage: AppletStage, focus_page: bool) {
        let stage = stage.admitted();
        if self.applet_stage != stage {
            self.applet_stage = stage;
            // A divider held across the change names a layout that is gone.
            self.drop_divider();
            let _ = self.relayout();
            self.maintain_views();
        }
        if !focus_page {
            return;
        }
        // Dispatched after the layout that puts the page back, so the engine
        // gives the keyboard to a view that shows.
        let front = self.windows.focused().and_then(|win| win.active);
        if let Some(id) = front.filter(|id| self.visible_tree().is_some_and(|t| t.contains(*id))) {
            let _ = self.engine.focus_page(id);
        }
    }
}
