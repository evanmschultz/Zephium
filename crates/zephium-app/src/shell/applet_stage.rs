//! Fork: an applet is a web app the desktop hosts in a view of its own (see
//! `desktop/src/applet`). It can take the whole window, like a space that
//! takes over the screen, or one side of the page area. The desktop places
//! and shows the applet's view; the shell only gives up the room it needs.
//!
//! - `Whole`: every engine page view leaves the stage, hidden and not just
//!   covered, so neither keyboard focus nor VoiceOver can reach a page
//!   behind the applet. Pages keep their state.
//! - `Side`: the web split tree lays out in what is left of the content
//!   region; the applet takes a strip at one edge. Not offered by the
//!   interface yet.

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

/// Where pages and the applet go inside the content region.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct StageRegions {
    /// The room for the web split tree; none when pages leave the stage.
    pub(super) pages: Option<Rect>,
    /// The room for the applet's view; none when no applet shows there.
    pub(super) applet: Option<Rect>,
}

impl AppletStage {
    /// Every page view leaves the stage.
    pub(super) fn hides_pages(self) -> bool {
        matches!(self, Self::Whole)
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

    /// Splits `region`, the room pages would have with no applet, with
    /// `gap` between the parts.
    pub(super) fn regions(self, region: Rect, gap: f64) -> StageRegions {
        match self.admitted() {
            Self::None => StageRegions {
                pages: Some(region),
                applet: None,
            },
            Self::Whole => StageRegions {
                pages: None,
                applet: Some(region),
            },
            Self::Side { edge, ratio } => {
                let gap = if gap.is_finite() { gap.max(0.0) } else { 0.0 };
                let room = region.width - gap;
                if room < MIN_SIDE_WIDTH * 2.0 {
                    return StageRegions {
                        pages: None,
                        applet: Some(region),
                    };
                }
                let applet = (room * ratio).clamp(MIN_SIDE_WIDTH, room - MIN_SIDE_WIDTH);
                let pages = room - applet;
                let (applet_x, pages_x) = match edge {
                    AppletEdge::Left => (region.x, region.x + applet + gap),
                    AppletEdge::Right => (region.x + pages + gap, region.x),
                };
                StageRegions {
                    pages: Some(Rect::new(pages_x, region.y, pages, region.height)),
                    applet: Some(Rect::new(applet_x, region.y, applet, region.height)),
                }
            }
        }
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
}

impl Shell {
    /// The room the web split tree has in `region` while the applet stage
    /// holds.
    pub(super) fn applet_pages_region(&self, region: Option<Rect>) -> Option<Rect> {
        let gap = self.windows.focused().map_or(0.0, |win| win.metrics.gap);
        region.and_then(|region| self.applet_stage.regions(region, gap).pages)
    }

    pub(super) fn set_applet_stage(&mut self, stage: AppletStage, focus_page: bool) {
        let stage = stage.admitted();
        if self.applet_stage == stage {
            return;
        }
        self.applet_stage = stage;
        // A divider held across the change names a layout that is gone.
        self.drop_divider();
        let _ = self.relayout();
        self.maintain_views();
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
