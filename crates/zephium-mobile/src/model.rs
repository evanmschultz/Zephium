//! The phone's tab list: the authority the chrome renders from.

use serde::{Deserialize, Serialize};

use crate::contract::{Settings, SplitView, State, SyncStatus, Tab};
use crate::nav_button::ButtonPlaces;
use crate::split::{self, PaneSplit, Side};

/// URL a new tab opens when none is given.
pub const NEW_TAB_URL: &str = "about:blank";

/// Most tabs kept at once; opening past it is refused.
pub const MAX_TABS: usize = 500;

/// Most closed tabs kept for Reopen Closed Tab.
pub const MAX_CLOSED: usize = 20;

/// A closed tab that Reopen Closed Tab can bring back where it was.
#[derive(Debug, Clone, PartialEq)]
struct ClosedTab {
    url: String,
    title: String,
    private: bool,
    index: usize,
}

#[derive(Debug, Default)]
pub struct Model {
    tabs: Vec<Tab>,
    active_id: Option<String>,
    next_id: u64,
    pub settings: Settings,
    pub sync: SyncStatus,
    /// The person asked for the navigation in the whole-screen layout.
    pub navigation: bool,
    /// Where the floating navigation button rests; kept with the settings.
    pub button: ButtonPlaces,
    /// Closed tabs, newest last; never written to disk.
    closed: Vec<ClosedTab>,
    /// What this device is ("iPhone", "iPad"), read once at launch.
    pub device: Option<String>,
    /// Where leaving the applet in front goes: what was in front before the
    /// first applet opened. Never written to disk.
    return_to: Option<ReturnTo>,
    /// Two tabs side by side on an iPad. It shows while one of them is in
    /// front, and the one in front is the focused pane.
    split: Option<PaneSplit>,
    /// The window is wide enough for two panes; native sets it.
    split_fits: bool,
}

/// What was in front before an applet took the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ReturnTo {
    Tab(String),
    /// The start page: no tab was in front.
    Start,
}

/// Where leaving the applet in front went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Leave {
    /// No applet is in front; nothing changed.
    NotInApplet,
    /// The tab that was in front before is in front again.
    Tab(String),
    /// The start page shows again, as before the applet opened.
    Start,
    /// What was before is not known (a relaunch) or is gone: no tab is in
    /// front, and the caller picks one.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelError {
    UnknownTab,
    TooManyTabs,
    NotAnApplet,
    /// "Open beside" needs another tab in front to go beside.
    NothingBeside,
}

impl std::fmt::Display for ModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::UnknownTab => "unknown tab",
            Self::TooManyTabs => "too many tabs",
            Self::NotAnApplet => "not an applet",
            Self::NothingBeside => "no other page is in front to open it beside",
        })
    }
}

impl std::error::Error for ModelError {}

/// The tabs kept across a relaunch. Private tabs are never kept.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedTabs {
    pub tabs: Vec<SavedTab>,
    /// Index into `tabs` of the tab that was active.
    pub active: Option<usize>,
    /// The two tabs side by side; absent from files kept before splits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<SavedSplit>,
}

/// A split kept across a relaunch: indexes into [`SavedTabs::tabs`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedSplit {
    pub left: usize,
    pub right: usize,
    pub ratio: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedTab {
    pub url: String,
    pub title: String,
}

/// What a page view reports about itself.
#[derive(Debug, Clone, PartialEq)]
pub struct PageState {
    pub url: Option<String>,
    pub title: String,
    pub loading: bool,
    pub progress: f64,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

/// Longest saved URL or title, in bytes; longer ones are not restored.
const MAX_SAVED_TEXT: usize = 16 * 1024;

fn restorable(url: &str) -> bool {
    url == NEW_TAB_URL
        || url::Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
        || crate::applet::is_applet_url(url)
}

impl Model {
    pub fn snapshot(&self) -> State {
        State {
            tabs: self.tabs.clone(),
            active_id: self.active_id.clone(),
            sync: self.sync.clone(),
            settings: self.settings,
            navigation: self.navigation,
            device: self.device.clone(),
            split: self.split.as_ref().and_then(|split| {
                Some(SplitView {
                    left: split.at(Side::Left)?.to_owned(),
                    right: split.at(Side::Right)?.to_owned(),
                    shown: self.split_shown(),
                })
            }),
        }
    }

    pub fn active_id(&self) -> Option<&str> {
        self.active_id.as_deref()
    }

    pub fn tab(&self, id: &str) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    pub fn tab_mut(&mut self, id: &str) -> Result<&mut Tab, ModelError> {
        self.tabs
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or(ModelError::UnknownTab)
    }

    /// Opens a tab after the active one and makes it active.
    pub fn open(&mut self, url: &str, private: bool) -> Result<String, ModelError> {
        let at = self.active_index().map_or(self.tabs.len(), |i| i + 1);
        let id = self.insert(at, url, String::new(), private)?;
        self.active_id = Some(id.clone());
        Ok(id)
    }

    /// Opens a tab after the active one and leaves the active tab as it is,
    /// as a link opened in the background does. With no tab open, the new
    /// one is active.
    pub fn open_background(&mut self, url: &str, private: bool) -> Result<String, ModelError> {
        let at = self.active_index().map_or(self.tabs.len(), |i| i + 1);
        let id = self.insert(at, url, String::new(), private)?;
        if self.active_id.is_none() {
            self.active_id = Some(id.clone());
        }
        Ok(id)
    }

    /// Brings back the tab closed last, where it was, and makes it active.
    /// `None` when no closed tab is kept.
    pub fn reopen(&mut self) -> Result<Option<String>, ModelError> {
        if self.tabs.len() >= MAX_TABS {
            return Err(ModelError::TooManyTabs);
        }
        let Some(closed) = self.closed.pop() else {
            return Ok(None);
        };
        let at = closed.index.min(self.tabs.len());
        let id = self.insert(at, &closed.url, closed.title, closed.private)?;
        self.active_id = Some(id.clone());
        Ok(Some(id))
    }

    fn insert(
        &mut self,
        at: usize,
        url: &str,
        title: String,
        private: bool,
    ) -> Result<String, ModelError> {
        if self.tabs.len() >= MAX_TABS {
            return Err(ModelError::TooManyTabs);
        }
        self.next_id += 1;
        let id = format!("t{}", self.next_id);
        self.tabs.insert(
            at.min(self.tabs.len()),
            Tab {
                id: id.clone(),
                url: url.to_owned(),
                title,
                loading: url != NEW_TAB_URL,
                progress: 0.0,
                can_go_back: false,
                can_go_forward: false,
                private,
                favicon_url: None,
                error: None,
            },
        );
        Ok(id)
    }

    /// Where the active tab is in the list.
    pub fn active_index(&self) -> Option<usize> {
        let active = self.active_id.as_deref()?;
        self.tabs.iter().position(|t| t.id == active)
    }

    /// Whether Reopen Closed Tab has a tab to bring back.
    pub fn can_reopen(&self) -> bool {
        !self.closed.is_empty()
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    /// The id of the tab at `index`.
    pub fn id_at(&self, index: usize) -> Option<&str> {
        self.tabs.get(index).map(|t| t.id.as_str())
    }

    /// Closes a tab. When it was active, its right neighbour (else its left)
    /// becomes active.
    pub fn close(&mut self, id: &str) -> Result<(), ModelError> {
        let index = self
            .tabs
            .iter()
            .position(|t| t.id == id)
            .ok_or(ModelError::UnknownTab)?;
        let tab = self.tabs.remove(index);
        let was_applet = crate::applet::is_applet_url(&tab.url);
        // A pane closing ends the split; the tab beside it stays in front.
        let partner = self.split_partner(id);
        if self.split.as_ref().is_some_and(|split| split.contains(id)) {
            self.split = None;
        }
        if tab.url != NEW_TAB_URL {
            if self.closed.len() >= MAX_CLOSED {
                self.closed.remove(0);
            }
            self.closed.push(ClosedTab {
                url: tab.url,
                title: tab.title,
                private: tab.private,
                index,
            });
        }
        if self.active_id.as_deref() == Some(id) {
            // A closed applet goes back to what was before it; any other
            // tab's neighbour comes forward, never an applet.
            let back = if was_applet && partner.is_none() {
                self.return_target()
            } else {
                None
            };
            self.active_id = match (partner, back) {
                (Some(partner), _) => Some(partner),
                (None, Some(ReturnTo::Tab(id))) => Some(id),
                (None, Some(ReturnTo::Start)) => None,
                (None, None) => self.browsing_neighbour(index),
            };
        }
        Ok(())
    }

    /// The tab nearest `index` that is not an applet: right, then left.
    fn browsing_neighbour(&self, index: usize) -> Option<String> {
        let browsing = |t: &&Tab| !crate::applet::is_applet_url(&t.url);
        self.tabs
            .iter()
            .skip(index)
            .find(browsing)
            .or_else(|| self.tabs.iter().take(index).rev().find(browsing))
            .map(|t| t.id.clone())
    }

    /// Whether tab `id` shows an applet.
    pub fn is_applet_tab(&self, id: &str) -> bool {
        self.tab(id)
            .is_some_and(|t| crate::applet::is_applet_url(&t.url))
    }

    /// Whether the tab in front shows an applet.
    pub fn applet_in_front(&self) -> bool {
        self.active_id().is_some_and(|id| self.is_applet_tab(id))
    }

    /// Whether the applet in front fills the screen: it is not a pane of a
    /// split that shows. Only then has it the Back button and its keys.
    pub fn applet_alone(&self) -> bool {
        self.applet_in_front() && !self.split_shown()
    }

    /// The two tabs side by side, shown or not.
    pub fn split(&self) -> Option<&PaneSplit> {
        self.split.as_ref()
    }

    /// Whether the split shows: the window is wide enough and one of its
    /// tabs is in front, the focused pane.
    pub fn split_shown(&self) -> bool {
        self.split_fits
            && self
                .split
                .as_ref()
                .zip(self.active_id.as_deref())
                .is_some_and(|(split, active)| split.contains(active))
    }

    /// Native says whether the window is wide enough for two panes.
    /// Returns whether that changed.
    pub fn set_split_fits(&mut self, fits: bool) -> bool {
        let changed = self.split_fits != fits;
        self.split_fits = fits;
        changed
    }

    /// The tab beside `id` in the split, when `id` is in it.
    pub fn split_partner(&self, id: &str) -> Option<String> {
        self.split.as_ref()?.other(id).map(str::to_owned)
    }

    /// Opens tab `id` beside the tab in front, which keeps its pane; `id`
    /// becomes the focused pane. In a split already, `id` takes the other
    /// pane's place. Refused with no other tab in front.
    pub fn open_beside(&mut self, id: &str) -> Result<(), ModelError> {
        if self.tab(id).is_none() {
            return Err(ModelError::UnknownTab);
        }
        let focused = self
            .active_id
            .clone()
            .filter(|focused| focused != id)
            .ok_or(ModelError::NothingBeside)?;
        match self.split.as_mut() {
            Some(split) if split.contains(&focused) => {
                if !split.contains(id) {
                    let other = split.other(&focused).map(str::to_owned);
                    if let Some(other) = other {
                        split.replace(&other, id);
                    }
                }
            }
            _ => self.split = PaneSplit::two(&focused, id, split::EVEN),
        }
        self.active_id = Some(id.to_owned());
        Ok(())
    }

    /// Opens applet `name` beside the tab in front: its tab when it has
    /// one, else a new one. The applet is a pane, not the whole screen.
    pub fn open_applet_beside(&mut self, name: &str) -> Result<String, ModelError> {
        let focused = self.active_id.clone().ok_or(ModelError::NothingBeside)?;
        if self.applet_tab(name) == Some(focused.as_str()) {
            return Err(ModelError::NothingBeside);
        }
        let id = self.applet_tab_or_new(name)?;
        self.open_beside(&id)?;
        Ok(id)
    }

    /// Ends the split: the focused pane fills the page area. Returns
    /// whether there was one.
    pub fn close_split(&mut self) -> bool {
        self.split.take().is_some()
    }

    /// Focuses the pane on `side` of the split that shows. Returns the tab
    /// that took the focus, or `None` when nothing changed.
    pub fn focus_pane(&mut self, side: Side) -> Option<String> {
        if !self.split_shown() {
            return None;
        }
        let tab = self.split.as_ref()?.at(side)?.to_owned();
        if self.active_id.as_deref() == Some(tab.as_str()) {
            return None;
        }
        self.active_id = Some(tab.clone());
        Some(tab)
    }

    /// Sets how the split shares the width. Returns whether it changed.
    pub fn set_split_ratio(&mut self, ratio: f64) -> bool {
        self.split
            .as_mut()
            .is_some_and(|split| split.set_ratio(ratio))
    }

    /// The tab that shows applet `name`; one applet has one tab.
    pub fn applet_tab(&self, name: &str) -> Option<&str> {
        self.tabs
            .iter()
            .find(|t| crate::applet::applet_name_of(&t.url).as_deref() == Some(name))
            .map(|t| t.id.as_str())
    }

    /// Brings applet `name` to the front: its tab when it has one, else a
    /// new one, kept after every other tab. What was in front before is
    /// remembered for [`Self::leave_applet`]; going from one applet to
    /// another keeps what was before the first.
    pub fn open_applet(&mut self, name: &str) -> Result<String, ModelError> {
        let id = self.applet_tab_or_new(name)?;
        if !self.applet_in_front() {
            self.return_to = Some(match self.active_id.take() {
                Some(before) => ReturnTo::Tab(before),
                None => ReturnTo::Start,
            });
        }
        self.active_id = Some(id.clone());
        Ok(id)
    }

    /// Applet `name`'s tab, made after every other tab when it has none.
    fn applet_tab_or_new(&mut self, name: &str) -> Result<String, ModelError> {
        let url = format!("{}://{name}/", crate::applet::APPLET_SCHEME);
        if crate::applet::applet_name_of(&url).as_deref() != Some(name) {
            return Err(ModelError::NotAnApplet);
        }
        match self.applet_tab(name) {
            Some(id) => Ok(id.to_owned()),
            None => self.insert(self.tabs.len(), &url, String::new(), false),
        }
    }

    /// What leaving an applet goes back to, when it is still there.
    fn return_target(&self) -> Option<ReturnTo> {
        match self.return_to.as_ref()? {
            ReturnTo::Tab(id) if self.tab(id).is_some() && !self.is_applet_tab(id) => {
                Some(ReturnTo::Tab(id.clone()))
            }
            ReturnTo::Tab(_) => None,
            ReturnTo::Start => Some(ReturnTo::Start),
        }
    }

    /// Leaves the applet in front for what was in front before it. The
    /// applet's tab stays open, so its page keeps its state.
    pub fn leave_applet(&mut self) -> Leave {
        if !self.applet_alone() {
            return Leave::NotInApplet;
        }
        let target = self.return_target();
        self.return_to = None;
        match target {
            Some(ReturnTo::Tab(id)) => {
                self.active_id = Some(id.clone());
                Leave::Tab(id)
            }
            Some(ReturnTo::Start) => {
                self.active_id = None;
                Leave::Start
            }
            None => {
                self.active_id = None;
                Leave::Unknown
            }
        }
    }

    /// Leaves no tab in front, so the start page shows: a space with no
    /// tab of its own was switched to.
    pub fn deactivate(&mut self) {
        self.active_id = None;
    }

    pub fn activate(&mut self, id: &str) -> Result<(), ModelError> {
        if self.tab(id).is_none() {
            return Err(ModelError::UnknownTab);
        }
        self.active_id = Some(id.to_owned());
        Ok(())
    }

    /// Takes in what a page view reports. Returns whether the tab changed.
    pub fn apply_page(&mut self, id: &str, page: PageState) -> bool {
        let Ok(tab) = self.tab_mut(id) else {
            return false;
        };
        let before = tab.clone();
        if let Some(url) = page.url.filter(|url| !url.is_empty()) {
            tab.url = url;
        }
        tab.title = page.title;
        tab.loading = page.loading;
        // Whole steps of 5 % are enough for a bar and keep events few.
        tab.progress = if page.loading {
            (page.progress.clamp(0.0, 1.0) * 20.0).round() / 20.0
        } else {
            1.0
        };
        tab.can_go_back = page.can_go_back;
        tab.can_go_forward = page.can_go_forward;
        // A new load replaces a failure; the failure itself arrives after
        // its load has stopped.
        if page.loading {
            tab.error = None;
        }
        *tab != before
    }

    /// Notes why tab `id`'s load failed. Returns whether the tab changed.
    pub fn fail_load(&mut self, id: &str, error: &str) -> bool {
        let Ok(tab) = self.tab_mut(id) else {
            return false;
        };
        let changed = tab.error.as_deref() != Some(error) || tab.loading;
        tab.error = Some(error.to_owned());
        tab.loading = false;
        tab.progress = 1.0;
        changed
    }

    /// The tabs to keep across a relaunch: every tab but the private ones.
    pub fn saved_tabs(&self) -> SavedTabs {
        let kept: Vec<&Tab> = self.tabs.iter().filter(|t| !t.private).collect();
        let active = self
            .active_id
            .as_deref()
            .and_then(|a| kept.iter().position(|t| t.id == a));
        let index = |id: &str| kept.iter().position(|t| t.id == id);
        let split = self.split.as_ref().and_then(|split| {
            Some(SavedSplit {
                left: index(split.at(Side::Left)?)?,
                right: index(split.at(Side::Right)?)?,
                ratio: split.ratio(),
            })
        });
        SavedTabs {
            tabs: kept
                .into_iter()
                .map(|t| SavedTab {
                    url: t.url.clone(),
                    title: t.title.clone(),
                })
                .collect(),
            active,
            split,
        }
    }

    /// Opens the saved tabs, after any already open. Tabs whose address
    /// cannot be loaded are skipped. None of them loads until shown.
    pub fn restore(&mut self, saved: SavedTabs) {
        let mut active = None;
        // The id each saved tab got, for the split.
        let mut made: Vec<Option<String>> = vec![None; saved.tabs.len()];
        for (index, tab) in saved.tabs.into_iter().enumerate() {
            if self.tabs.len() >= MAX_TABS {
                break;
            }
            if tab.url.len() > MAX_SAVED_TEXT
                || tab.title.len() > MAX_SAVED_TEXT
                || !restorable(&tab.url)
            {
                continue;
            }
            // One applet has one tab.
            if crate::applet::applet_name_of(&tab.url)
                .is_some_and(|name| self.applet_tab(&name).is_some())
            {
                continue;
            }
            self.next_id += 1;
            let id = format!("t{}", self.next_id);
            if saved.active == Some(index) {
                active = Some(id.clone());
            }
            made[index] = Some(id.clone());
            self.tabs.push(Tab {
                id,
                url: tab.url,
                title: tab.title,
                loading: false,
                progress: 0.0,
                can_go_back: false,
                can_go_forward: false,
                private: false,
                favicon_url: None,
                error: None,
            });
        }
        self.active_id = active
            .or_else(|| self.active_id.clone())
            .or_else(|| self.tabs.last().map(|t| t.id.clone()));
        if self.split.is_none() {
            let id = |index: usize| made.get(index).cloned().flatten();
            self.split = saved
                .split
                .and_then(|kept| PaneSplit::two(&id(kept.left)?, &id(kept.right)?, kept.ratio));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(model: &Model) -> Vec<&str> {
        model.tabs.iter().map(|t| t.id.as_str()).collect()
    }

    #[test]
    fn open_inserts_after_the_active_tab_and_activates_it() {
        let mut model = Model::default();
        let a = model.open("https://a.test/", false).unwrap();
        let b = model.open("https://b.test/", false).unwrap();
        model.activate(&a).unwrap();
        let c = model.open(NEW_TAB_URL, true).unwrap();
        assert_eq!(ids(&model), [a.as_str(), c.as_str(), b.as_str()]);
        assert_eq!(model.active_id(), Some(c.as_str()));
        let tab = model.tab(&c).unwrap();
        assert!(tab.private);
        assert!(!tab.loading);
    }

    #[test]
    fn close_cases() {
        // (name, tabs to open, tab index to activate, tab index to close, expected active index after)
        let cases = [
            ("active middle picks right", 3, 1, 1, Some(1)),
            ("active last picks left", 3, 2, 2, Some(1)),
            ("inactive keeps active", 3, 0, 2, Some(0)),
            ("only tab leaves none", 1, 0, 0, None),
        ];
        for (name, count, active, close, expected) in cases {
            let mut model = Model::default();
            let opened: Vec<String> = (0..count)
                .map(|i| model.open(&format!("https://{i}.test/"), false).unwrap())
                .collect();
            model.activate(&opened[active]).unwrap();
            model.close(&opened[close]).unwrap();
            let expected_id = expected.map(|i: usize| model.tabs[i].id.clone());
            assert_eq!(model.active_id().map(str::to_owned), expected_id, "{name}");
        }
    }

    #[test]
    fn deactivate_shows_the_start_page_and_keeps_every_tab() {
        let mut model = Model::default();
        let a = model.open("https://a.test/", false).unwrap();
        model.deactivate();
        assert_eq!(model.active_id(), None);
        assert_eq!(ids(&model), [a.as_str()]);
        assert_eq!(model.saved_tabs().active, None);
        model.activate(&a).unwrap();
        assert_eq!(model.active_id(), Some(a.as_str()));
    }

    #[test]
    fn unknown_ids_are_refused() {
        let mut model = Model::default();
        assert_eq!(model.close("t9"), Err(ModelError::UnknownTab));
        assert_eq!(model.activate("t9"), Err(ModelError::UnknownTab));
        assert!(model.tab_mut("t9").is_err());
    }

    #[test]
    fn saved_tabs_skip_private_tabs_and_restore_in_order() {
        let mut model = Model::default();
        let a = model.open("https://a.test/", false).unwrap();
        model.open("https://secret.test/", true).unwrap();
        let c = model.open("https://c.test/", false).unwrap();
        model.tab_mut(&a).unwrap().title = "A".into();
        model.activate(&c).unwrap();
        let saved = model.saved_tabs();
        assert_eq!(saved.active, Some(1));
        assert_eq!(saved.tabs.len(), 2);
        assert!(saved.tabs.iter().all(|t| !t.url.contains("secret")));

        let json = serde_json::to_string(&saved).unwrap();
        let mut restored = Model::default();
        restored.restore(serde_json::from_str(&json).unwrap());
        let urls: Vec<&str> = restored.tabs.iter().map(|t| t.url.as_str()).collect();
        assert_eq!(urls, ["https://a.test/", "https://c.test/"]);
        assert_eq!(restored.tabs[0].title, "A");
        assert_eq!(
            restored.active_id().map(str::to_owned),
            Some(restored.tabs[1].id.clone())
        );
        assert!(restored.tabs.iter().all(|t| !t.loading));
    }

    #[test]
    fn restore_skips_addresses_that_cannot_load() {
        let saved = SavedTabs {
            tabs: [
                "javascript:alert(1)",
                "file:///etc/hosts",
                "about:blank",
                "https://ok.test/",
            ]
            .into_iter()
            .map(|url| SavedTab {
                url: url.into(),
                title: String::new(),
            })
            .collect(),
            active: Some(0),
            split: None,
        };
        let mut model = Model::default();
        model.restore(saved);
        let urls: Vec<&str> = model.tabs.iter().map(|t| t.url.as_str()).collect();
        assert_eq!(urls, ["about:blank", "https://ok.test/"]);
        // The saved active tab was skipped; the last one is shown.
        assert_eq!(model.active_id(), Some(model.tabs[1].id.as_str()));
    }

    #[test]
    fn apply_page_reports_changes_only() {
        let mut model = Model::default();
        let id = model.open("https://a.test/", false).unwrap();
        let page = PageState {
            url: Some("https://a.test/next".into()),
            title: "Next".into(),
            loading: true,
            progress: 0.42,
            can_go_back: true,
            can_go_forward: false,
        };
        assert!(model.apply_page(&id, page.clone()));
        let tab = model.tab(&id).unwrap();
        assert_eq!(tab.url, "https://a.test/next");
        assert!((tab.progress - 0.4).abs() < f64::EPSILON);
        assert!(!model.apply_page(&id, page.clone()));
        assert!(!model.apply_page("t99", page.clone()));
        let done = PageState {
            url: None,
            loading: false,
            ..page
        };
        assert!(model.apply_page(&id, done));
        let tab = model.tab(&id).unwrap();
        assert_eq!(tab.url, "https://a.test/next");
        assert!((tab.progress - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn a_failed_load_holds_until_the_next_load_starts() {
        let mut model = Model::default();
        let id = model.open("http://down.test/", false).unwrap();
        assert!(model.fail_load(&id, "offline"));
        assert!(!model.fail_load(&id, "offline"));
        let tab = model.tab(&id).unwrap();
        assert_eq!(tab.error.as_deref(), Some("offline"));
        assert!(!tab.loading);
        let stopped = PageState {
            url: None,
            title: String::new(),
            loading: false,
            progress: 1.0,
            can_go_back: false,
            can_go_forward: false,
        };
        model.apply_page(&id, stopped.clone());
        assert!(model.tab(&id).unwrap().error.is_some(), "a stop keeps it");
        model.apply_page(
            &id,
            PageState {
                loading: true,
                ..stopped
            },
        );
        assert!(
            model.tab(&id).unwrap().error.is_none(),
            "a new load clears it"
        );
    }

    #[test]
    fn open_background_keeps_the_active_tab() {
        let mut model = Model::default();
        let first = model.open_background("https://a.test/", false).unwrap();
        assert_eq!(
            model.active_id(),
            Some(first.as_str()),
            "no tab: it is active"
        );
        let b = model.open("https://b.test/", false).unwrap();
        let c = model.open("https://c.test/", false).unwrap();
        model.activate(&b).unwrap();
        let back = model.open_background("https://link.test/", true).unwrap();
        assert_eq!(model.active_id(), Some(b.as_str()));
        assert_eq!(
            ids(&model),
            [first.as_str(), b.as_str(), back.as_str(), c.as_str()]
        );
        let tab = model.tab(&back).unwrap();
        assert!(tab.private && tab.loading);
    }

    #[test]
    fn reopen_brings_back_the_last_closed_tab_where_it_was() {
        let mut model = Model::default();
        let a = model.open("https://a.test/", false).unwrap();
        let b = model.open("https://b.test/", true).unwrap();
        let c = model.open("https://c.test/", false).unwrap();
        model.tab_mut(&b).unwrap().title = "B".into();
        model.close(&b).unwrap();
        let blank = model.open(NEW_TAB_URL, false).unwrap();
        model.close(&blank).unwrap();
        model.activate(&a).unwrap();

        assert!(model.can_reopen());
        let back = model.reopen().unwrap().expect("a closed tab");
        assert_eq!(model.active_id(), Some(back.as_str()));
        assert_eq!(ids(&model), [a.as_str(), back.as_str(), c.as_str()]);
        let tab = model.tab(&back).unwrap();
        assert_eq!(tab.url, "https://b.test/");
        assert_eq!(tab.title, "B");
        assert!(tab.private && tab.loading);
        // A blank tab is not kept, so nothing is left.
        assert!(!model.can_reopen());
        assert_eq!(model.reopen(), Ok(None));
    }

    #[test]
    fn reopen_cases() {
        // (name, tabs opened, closed in this order, expected reopened urls in order)
        let cases: [(&str, usize, Vec<usize>, Vec<&str>); 3] = [
            (
                "newest first",
                3,
                vec![0, 2],
                vec!["https://2.test/", "https://0.test/"],
            ),
            (
                "index past the end goes last",
                2,
                vec![1, 0],
                vec!["https://0.test/", "https://1.test/"],
            ),
            ("nothing closed", 2, vec![], vec![]),
        ];
        for (name, count, close, expected) in cases {
            let mut model = Model::default();
            let opened: Vec<String> = (0..count)
                .map(|i| model.open(&format!("https://{i}.test/"), false).unwrap())
                .collect();
            for index in close {
                model.close(&opened[index]).unwrap();
            }
            let mut got = Vec::new();
            while let Some(id) = model.reopen().unwrap() {
                got.push(model.tab(&id).unwrap().url.clone());
            }
            assert_eq!(got, expected, "{name}");
        }
    }

    #[test]
    fn closed_tabs_are_bounded() {
        let mut model = Model::default();
        for i in 0..MAX_CLOSED + 5 {
            let id = model.open(&format!("https://{i}.test/"), false).unwrap();
            model.close(&id).unwrap();
        }
        let mut reopened = 0;
        while model.reopen().unwrap().is_some() {
            reopened += 1;
        }
        assert_eq!(reopened, MAX_CLOSED);
        assert_eq!(model.tab_count(), MAX_CLOSED);
        // The oldest five were dropped: the last reopened is tab 5.
        assert_eq!(
            model.tab(model.id_at(0).unwrap()).unwrap().url,
            "https://5.test/"
        );
    }

    #[test]
    fn reopen_stops_at_the_cap() {
        let mut model = Model::default();
        let closing = model.open("https://gone.test/", false).unwrap();
        model.close(&closing).unwrap();
        for _ in 0..MAX_TABS {
            model.open(NEW_TAB_URL, false).unwrap();
        }
        assert_eq!(model.reopen(), Err(ModelError::TooManyTabs));
        assert_eq!(model.tab_count(), MAX_TABS);
    }

    #[test]
    fn active_index_and_id_at() {
        let mut model = Model::default();
        assert_eq!(model.active_index(), None);
        let a = model.open("https://a.test/", false).unwrap();
        let b = model.open("https://b.test/", false).unwrap();
        assert_eq!(model.active_index(), Some(1));
        assert_eq!(model.id_at(0), Some(a.as_str()));
        assert_eq!(model.id_at(1), Some(b.as_str()));
        assert_eq!(model.id_at(2), None);
    }

    const LARA: &str = "applet://lara/";

    #[test]
    fn an_applet_has_one_tab_reused_on_open() {
        let mut model = Model::default();
        let a = model.open("https://a.test/", false).unwrap();
        let b = model.open("https://b.test/", false).unwrap();
        model.activate(&a).unwrap();
        let lara = model.open_applet("lara").unwrap();
        // Kept after every other tab, not beside the one in front.
        assert_eq!(ids(&model), [a.as_str(), b.as_str(), lara.as_str()]);
        assert_eq!(model.tab(&lara).unwrap().url, LARA);
        assert!(model.applet_in_front());
        assert_eq!(model.leave_applet(), Leave::Tab(a.clone()));
        model.activate(&b).unwrap();
        assert_eq!(model.open_applet("lara").unwrap(), lara, "the same tab");
        assert_eq!(model.tab_count(), 3);
        assert_eq!(model.applet_tab("lara"), Some(lara.as_str()));
        assert_eq!(model.applet_tab("other"), None);
        assert_eq!(
            model.open_applet("Not An Applet"),
            Err(ModelError::NotAnApplet)
        );
        assert_eq!(model.open_applet("lara/x"), Err(ModelError::NotAnApplet));
    }

    #[test]
    fn leave_applet_cases() {
        // (name, what is in front before: None the start page, open a second
        // applet first, close the tab before leaving, expected)
        enum Before {
            Tab,
            Start,
        }
        let cases = [
            ("back to the tab", Before::Tab, false, false, "tab"),
            (
                "back to the start page",
                Before::Start,
                false,
                false,
                "start",
            ),
            (
                "applet to applet keeps the first place",
                Before::Tab,
                true,
                false,
                "tab",
            ),
            (
                "the tab before was closed",
                Before::Tab,
                false,
                true,
                "unknown",
            ),
        ];
        for (name, before, second, close, expected) in cases {
            let mut model = Model::default();
            let a = model.open("https://a.test/", false).unwrap();
            if matches!(before, Before::Start) {
                model.deactivate();
            }
            model.open_applet("lara").unwrap();
            if second {
                model.open_applet("notes").unwrap();
            }
            if close {
                model.close(&a).unwrap();
            }
            let got = model.leave_applet();
            let want = match expected {
                "tab" => Leave::Tab(a.clone()),
                "start" => Leave::Start,
                _ => Leave::Unknown,
            };
            assert_eq!(got, want, "{name}");
            assert!(!model.applet_in_front(), "{name}");
            // The applet tabs stay open.
            assert!(model.applet_tab("lara").is_some(), "{name}");
            assert_eq!(model.leave_applet(), Leave::NotInApplet, "{name}");
        }
    }

    #[test]
    fn an_applet_restored_at_launch_has_no_place_to_return_to() {
        let mut model = Model::default();
        model.restore(SavedTabs {
            tabs: ["https://a.test/", LARA, LARA, "applet://notes/"]
                .into_iter()
                .map(|url| SavedTab {
                    url: url.into(),
                    title: String::new(),
                })
                .collect(),
            active: Some(1),
            split: None,
        });
        let urls: Vec<&str> = model.tabs.iter().map(|t| t.url.as_str()).collect();
        assert_eq!(
            urls,
            ["https://a.test/", LARA, "applet://notes/"],
            "one tab each"
        );
        assert!(model.applet_in_front());
        assert_eq!(model.leave_applet(), Leave::Unknown);
        assert_eq!(model.active_id(), None);
    }

    #[test]
    fn closing_tabs_never_brings_an_applet_forward() {
        let mut model = Model::default();
        let a = model.open("https://a.test/", false).unwrap();
        let b = model.open("https://b.test/", false).unwrap();
        let lara = model.open_applet("lara").unwrap();
        // Closing the applet goes back to what was before it.
        model.close(&lara).unwrap();
        assert_eq!(model.active_id(), Some(b.as_str()));
        model.open_applet("lara").unwrap();
        model.activate(&b).unwrap();
        // The last web tab closes: its left neighbour comes forward, not
        // the applet on its right.
        model.close(&b).unwrap();
        assert_eq!(model.active_id(), Some(a.as_str()));
        model.close(&a).unwrap();
        assert_eq!(model.active_id(), None, "only the applet is left");
        assert_eq!(model.tab_count(), 1);
    }

    fn web(model: &mut Model, n: usize) -> Vec<String> {
        (0..n)
            .map(|i| model.open(&format!("https://{i}.test/"), false).unwrap())
            .collect()
    }

    /// A model whose window is wide enough for a split.
    fn wide() -> Model {
        let mut model = Model::default();
        model.set_split_fits(true);
        model
    }

    #[test]
    fn open_beside_puts_two_tabs_side_by_side_and_focuses_the_new_one() {
        let mut model = wide();
        let tabs = web(&mut model, 3);
        model.activate(&tabs[0]).unwrap();
        model.open_beside(&tabs[2]).unwrap();
        let split = model.split().unwrap();
        assert_eq!(split.tabs(), [tabs[0].as_str(), tabs[2].as_str()]);
        assert_eq!(
            model.active_id(),
            Some(tabs[2].as_str()),
            "the focused pane"
        );
        assert!(model.split_shown());
        // Beside again from the focused pane: the new tab takes the other
        // pane's place, and the focused one keeps its own.
        model.open_beside(&tabs[1]).unwrap();
        assert_eq!(
            model.split().unwrap().tabs(),
            [tabs[1].as_str(), tabs[2].as_str()]
        );
        assert_eq!(model.active_id(), Some(tabs[1].as_str()));
        // Refusals: the tab in front itself, an unknown tab, nothing in front.
        assert_eq!(model.open_beside(&tabs[1]), Err(ModelError::NothingBeside));
        assert_eq!(model.open_beside("t99"), Err(ModelError::UnknownTab));
        model.deactivate();
        assert_eq!(model.open_beside(&tabs[0]), Err(ModelError::NothingBeside));
    }

    #[test]
    fn split_shown_cases() {
        // (name, window fits, tab in front: index or None, expected)
        let cases = [
            ("a pane in front", true, Some(0), true),
            ("the other pane in front", true, Some(1), true),
            ("a tab outside the split in front", true, Some(2), false),
            ("the start page in front", true, None, false),
            ("a narrow window", false, Some(0), false),
        ];
        for (name, fits, front, expected) in cases {
            let mut model = Model::default();
            model.set_split_fits(fits);
            let tabs = web(&mut model, 3);
            model.activate(&tabs[0]).unwrap();
            model.open_beside(&tabs[1]).unwrap();
            match front {
                Some(index) => model.activate(&tabs[index]).unwrap(),
                None => model.deactivate(),
            }
            assert_eq!(model.split_shown(), expected, "{name}");
            assert_eq!(
                model.snapshot().split.map(|split| split.shown),
                Some(expected),
                "{name}"
            );
            // The split stays until it is closed.
            assert!(model.split().is_some(), "{name}");
        }
    }

    #[test]
    fn focus_moves_between_panes_only_while_the_split_shows() {
        let mut model = wide();
        let tabs = web(&mut model, 3);
        model.activate(&tabs[0]).unwrap();
        model.open_beside(&tabs[1]).unwrap();
        assert_eq!(model.focus_pane(Side::Left), Some(tabs[0].clone()));
        assert_eq!(model.active_id(), Some(tabs[0].as_str()));
        assert_eq!(model.focus_pane(Side::Left), None, "already focused");
        assert_eq!(model.focus_pane(Side::Right), Some(tabs[1].clone()));
        model.activate(&tabs[2]).unwrap();
        assert_eq!(model.focus_pane(Side::Left), None, "not shown");
        assert_eq!(model.active_id(), Some(tabs[2].as_str()));
    }

    #[test]
    fn closing_a_pane_ends_the_split_and_keeps_the_other_in_front() {
        // (name, close the focused pane, expected in front after)
        for focused in [true, false] {
            let mut model = wide();
            let tabs = web(&mut model, 4);
            model.activate(&tabs[0]).unwrap();
            model.open_beside(&tabs[3]).unwrap();
            let closing = if focused { &tabs[3] } else { &tabs[0] };
            model.close(closing).unwrap();
            assert!(model.split().is_none(), "focused {focused}");
            let expected = if focused { &tabs[0] } else { &tabs[3] };
            assert_eq!(
                model.active_id(),
                Some(expected.as_str()),
                "focused {focused}: the pane beside, not a neighbour"
            );
        }
        // Closing a tab outside the split keeps it.
        let mut model = wide();
        let tabs = web(&mut model, 3);
        model.activate(&tabs[0]).unwrap();
        model.open_beside(&tabs[1]).unwrap();
        model.close(&tabs[2]).unwrap();
        assert!(model.split().is_some());
        assert!(model.close_split());
        assert!(!model.close_split());
        assert_eq!(model.active_id(), Some(tabs[1].as_str()));
    }

    #[test]
    fn an_applet_beside_a_page_is_a_pane_not_the_whole_screen() {
        let mut model = wide();
        let tabs = web(&mut model, 2);
        model.activate(&tabs[0]).unwrap();
        let lara = model.open_applet_beside("lara").unwrap();
        assert_eq!(
            model.split().unwrap().tabs(),
            [tabs[0].as_str(), lara.as_str()]
        );
        assert!(model.applet_in_front());
        assert!(!model.applet_alone(), "a pane, not the whole screen");
        // The Back rule is for an applet alone.
        assert_eq!(model.leave_applet(), Leave::NotInApplet);
        // Beside itself is refused; another applet's tab goes beside.
        assert_eq!(
            model.open_applet_beside("lara"),
            Err(ModelError::NothingBeside)
        );
        assert_eq!(
            model.open_applet_beside("Not An Applet"),
            Err(ModelError::NotAnApplet)
        );
        // A narrow window shows the applet alone: it has its Back button.
        model.set_split_fits(false);
        assert!(model.applet_alone());
        model.set_split_fits(true);
        // Opening it alone from the switcher while a page of the split is
        // in front reuses its tab, which is in the split: the split shows.
        model.activate(&tabs[0]).unwrap();
        assert_eq!(model.open_applet("lara").unwrap(), lara);
        assert!(model.split_shown() && !model.applet_alone());
        // Another applet opened alone fills the screen; Back goes to the pane
        // that was focused, and the split shows again.
        model.open_applet("notes").unwrap();
        assert!(model.applet_alone());
        assert_eq!(model.focus_pane(Side::Left), None, "the split is not shown");
        assert_eq!(model.leave_applet(), Leave::Tab(tabs[0].clone()));
        assert!(model.split_shown());
        // With nothing in front, nothing to go beside.
        model.deactivate();
        assert_eq!(
            model.open_applet_beside("notes"),
            Err(ModelError::NothingBeside)
        );
    }

    #[test]
    fn the_split_is_saved_and_restored() {
        let mut model = wide();
        let tabs = web(&mut model, 3);
        model.activate(&tabs[0]).unwrap();
        model.open_beside(&tabs[2]).unwrap();
        assert!(model.set_split_ratio(0.3));
        assert!(!model.set_split_ratio(0.3));
        let saved = model.saved_tabs();
        let kept = saved.split.unwrap();
        assert_eq!((kept.left, kept.right), (0, 2));
        assert!((kept.ratio - 0.3).abs() < 1e-9);
        // Through the file's JSON, as a relaunch reads it.
        let json = serde_json::to_string(&saved).unwrap();
        let read: SavedTabs = serde_json::from_str(&json).unwrap();
        let mut back = wide();
        back.restore(read);
        let split = back.split().expect("restored");
        let urls: Vec<&str> = split
            .tabs()
            .into_iter()
            .map(|id| back.tab(id).unwrap().url.as_str())
            .collect();
        assert_eq!(urls, ["https://0.test/", "https://2.test/"]);
        assert!((split.ratio() - 0.3).abs() < 1e-9);
        assert!(back.split_shown(), "the focused pane is in front again");
        // A file from before splits has none.
        let old: SavedTabs =
            serde_json::from_str(r#"{"tabs":[{"url":"https://a.test/","title":""}],"active":0}"#)
                .unwrap();
        assert_eq!(old.split, None);
        assert!(!json.is_empty() && !serde_json::to_string(&old).unwrap().contains("split"));
    }

    #[test]
    fn a_split_with_a_private_or_lost_tab_is_not_restored() {
        // A private pane is never kept, so neither is its split.
        let mut model = wide();
        let a = model.open("https://a.test/", false).unwrap();
        let secret = model.open("https://secret.test/", true).unwrap();
        model.activate(&a).unwrap();
        model.open_beside(&secret).unwrap();
        assert_eq!(model.saved_tabs().split, None);
        // (name, saved split) whose tabs do not all come back.
        let cases = [
            (
                "an index past the end",
                SavedSplit {
                    left: 0,
                    right: 9,
                    ratio: 0.5,
                },
            ),
            (
                "a tab skipped at restore",
                SavedSplit {
                    left: 0,
                    right: 1,
                    ratio: 0.5,
                },
            ),
            (
                "one tab twice",
                SavedSplit {
                    left: 0,
                    right: 0,
                    ratio: 0.5,
                },
            ),
        ];
        for (name, split) in cases {
            let mut back = wide();
            back.restore(SavedTabs {
                tabs: ["https://a.test/", "javascript:alert(1)"]
                    .into_iter()
                    .map(|url| SavedTab {
                        url: url.into(),
                        title: String::new(),
                    })
                    .collect(),
                active: Some(0),
                split: Some(split),
            });
            assert!(back.split().is_none(), "{name}");
            assert_eq!(back.tab_count(), 1, "{name}");
        }
        // A ratio out of range comes back clamped.
        let mut back = wide();
        back.restore(SavedTabs {
            tabs: ["https://a.test/", "https://b.test/"]
                .into_iter()
                .map(|url| SavedTab {
                    url: url.into(),
                    title: String::new(),
                })
                .collect(),
            active: Some(0),
            split: Some(SavedSplit {
                left: 1,
                right: 0,
                ratio: f64::NAN,
            }),
        });
        let split = back.split().unwrap();
        assert!((split.ratio() - split::EVEN).abs() < 1e-9);
        assert_eq!(split.at(Side::Left), back.id_at(1));
    }

    #[test]
    fn open_stops_at_the_cap() {
        let mut model = Model::default();
        for _ in 0..MAX_TABS {
            model.open(NEW_TAB_URL, false).unwrap();
        }
        assert_eq!(model.open(NEW_TAB_URL, false), Err(ModelError::TooManyTabs));
    }
}
