//! The phone's tab list: the authority the chrome renders from.

use serde::{Deserialize, Serialize};

use crate::contract::{Settings, State, SyncStatus, Tab};

/// URL a new tab opens when none is given.
pub const NEW_TAB_URL: &str = "about:blank";

/// Most tabs kept at once; opening past it is refused.
pub const MAX_TABS: usize = 500;

#[derive(Debug, Default)]
pub struct Model {
    tabs: Vec<Tab>,
    active_id: Option<String>,
    next_id: u64,
    pub settings: Settings,
    pub sync: SyncStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelError {
    UnknownTab,
    TooManyTabs,
}

impl std::fmt::Display for ModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::UnknownTab => "unknown tab",
            Self::TooManyTabs => "too many tabs",
        })
    }
}

impl std::error::Error for ModelError {}

/// The tabs kept across a relaunch. Private tabs are never kept.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedTabs {
    pub tabs: Vec<SavedTab>,
    /// Index into `tabs` of the tab that was active.
    pub active: Option<usize>,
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
        if self.tabs.len() >= MAX_TABS {
            return Err(ModelError::TooManyTabs);
        }
        self.next_id += 1;
        let id = format!("t{}", self.next_id);
        let at = self
            .active_id
            .as_deref()
            .and_then(|a| self.tabs.iter().position(|t| t.id == a))
            .map_or(self.tabs.len(), |i| i + 1);
        self.tabs.insert(
            at,
            Tab {
                id: id.clone(),
                url: url.to_owned(),
                title: String::new(),
                loading: url != NEW_TAB_URL,
                progress: 0.0,
                can_go_back: false,
                can_go_forward: false,
                private,
                favicon_url: None,
                error: None,
            },
        );
        self.active_id = Some(id.clone());
        Ok(id)
    }

    /// Closes a tab. When it was active, its right neighbour (else its left)
    /// becomes active.
    pub fn close(&mut self, id: &str) -> Result<(), ModelError> {
        let index = self
            .tabs
            .iter()
            .position(|t| t.id == id)
            .ok_or(ModelError::UnknownTab)?;
        self.tabs.remove(index);
        if self.active_id.as_deref() == Some(id) {
            let next = self
                .tabs
                .get(index)
                .or_else(|| index.checked_sub(1).and_then(|i| self.tabs.get(i)));
            self.active_id = next.map(|t| t.id.clone());
        }
        Ok(())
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
        SavedTabs {
            tabs: kept
                .into_iter()
                .map(|t| SavedTab {
                    url: t.url.clone(),
                    title: t.title.clone(),
                })
                .collect(),
            active,
        }
    }

    /// Opens the saved tabs, after any already open. Tabs whose address
    /// cannot be loaded are skipped. None of them loads until shown.
    pub fn restore(&mut self, saved: SavedTabs) {
        let mut active = None;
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
            self.next_id += 1;
            let id = format!("t{}", self.next_id);
            if saved.active == Some(index) {
                active = Some(id.clone());
            }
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
    fn open_stops_at_the_cap() {
        let mut model = Model::default();
        for _ in 0..MAX_TABS {
            model.open(NEW_TAB_URL, false).unwrap();
        }
        assert_eq!(model.open(NEW_TAB_URL, false), Err(ModelError::TooManyTabs));
    }
}
