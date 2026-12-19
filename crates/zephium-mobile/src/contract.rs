//! Values that cross the chrome IPC boundary. `frame/src/app/mobile/ipc.ts`
//! mirrors these by hand; every field is camelCase on the wire.

use serde::{Deserialize, Serialize};

/// Event that carries the whole [`State`] after every change.
pub const STATE_EVENT: &str = "mobile://state";

/// Event that carries a short message the chrome shows as a notice.
pub const NOTICE_EVENT: &str = "mobile://notice";

/// Event that asks the chrome to act, as a hardware keyboard shortcut
/// pressed while a page has focus does; carries a [`ChromeCommand`].
pub const COMMAND_EVENT: &str = "mobile://command";

/// What [`COMMAND_EVENT`] asks of the chrome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChromeCommand {
    /// Show the navigation and put the focus in the address field.
    Address,
    /// Start a new tab: the address field, for a tab made once submitted.
    NewTab,
    NewPrivateTab,
    /// Show or hide the iPad sidebar; a phone shows its tabs.
    ToggleSidebar,
    /// Show every tab.
    Tabs,
    History,
    Settings,
    /// Close the open sheet (Escape).
    CloseSheet,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub tabs: Vec<Tab>,
    pub active_id: Option<String>,
    pub sync: SyncStatus,
    pub settings: Settings,
    /// In the whole-screen page layout: the person asked for the navigation
    /// (the floating button, a shortcut). The chrome also shows it, whatever
    /// this says, while no page is shown or a sheet is open.
    #[serde(default)]
    pub navigation: bool,
    /// What this device is ("iPhone", "iPad"), as the system says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// Two tabs side by side on an iPad, while there are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<SplitView>,
}

/// The split as the chrome sees it: which tab is on each side, and whether
/// it shows now. It shows while one of its tabs is in front (the focused
/// pane) and the window is wide enough; otherwise the tab in front fills the
/// page area alone, an applet the whole screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitView {
    pub left: String,
    pub right: String,
    pub shown: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tab {
    pub id: String,
    pub url: String,
    pub title: String,
    pub loading: bool,
    /// Load progress from 0.0 to 1.0.
    pub progress: f64,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub private: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub favicon_url: Option<String>,
    /// Why the last load failed, in words a person can act on. The page view
    /// is hidden while it is set, and the chrome shows it with a retry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    pub paired: bool,
    pub enabled: bool,
    /// Unix seconds of the last successful sync.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_name: Option<String>,
    /// A pairing the person confirmed that the Mac has not approved yet, or
    /// one that just ended unapproved. `paired` stays false for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing: Option<PairingStatus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PairingStage {
    /// Asking the Mac; no code yet.
    Asking,
    /// The code shows; the owner approves or rejects it on the Mac.
    Waiting,
    /// Rejected, expired or refused: the pairing is forgotten.
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingStatus {
    pub stage: PairingStage,
    pub mac_name: String,
    /// The six digits, spaced: "472 915".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// What the person reads now.
    pub message: String,
    /// Why the last ask did not reach the Mac, while it goes on asking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchEngine {
    #[default]
    Duckduckgo,
    Google,
}

/// How a page shares the screen with the navigation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PageLayout {
    /// The page takes the whole screen; a small floating button brings the
    /// navigation back over it.
    #[default]
    Whole,
    /// The bars stay, and the page gets the room they leave.
    Standard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub search_engine: SearchEngine,
    pub content_blocking: bool,
    /// Absent from settings kept before it existed: the default applies.
    #[serde(default)]
    pub page_layout: PageLayout,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            search_engine: SearchEngine::default(),
            content_blocking: true,
            page_layout: PageLayout::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub id: i64,
    pub url: String,
    pub title: String,
    /// Unix seconds.
    pub visited_at: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_uses_the_camel_case_wire_names() {
        let state = State {
            tabs: vec![Tab {
                id: "t1".into(),
                url: "https://example.com/".into(),
                title: "Example".into(),
                loading: false,
                progress: 1.0,
                can_go_back: true,
                can_go_forward: false,
                private: false,
                favicon_url: None,
                error: None,
            }],
            active_id: Some("t1".into()),
            sync: SyncStatus::default(),
            settings: Settings::default(),
            navigation: false,
            device: Some("iPad".into()),
            split: None,
        };
        let value = serde_json::to_value(&state).unwrap();
        assert!(value.get("split").is_none());
        let split = serde_json::to_value(State {
            split: Some(SplitView {
                left: "t1".into(),
                right: "t2".into(),
                shown: true,
            }),
            ..state.clone()
        })
        .unwrap();
        assert_eq!(
            split["split"],
            serde_json::json!({"left": "t1", "right": "t2", "shown": true})
        );
        assert_eq!(value["activeId"], "t1");
        assert_eq!(value["tabs"][0]["canGoBack"], true);
        assert!(value["tabs"][0].get("faviconUrl").is_none());
        assert!(value["tabs"][0].get("error").is_none());
        assert_eq!(value["settings"]["searchEngine"], "duckduckgo");
        assert_eq!(value["settings"]["contentBlocking"], true);
        assert_eq!(value["settings"]["pageLayout"], "whole");
        assert_eq!(value["navigation"], false);
        assert_eq!(value["sync"]["paired"], false);
    }

    #[test]
    fn page_layout_cases() {
        let cases = [
            (
                "kept before the setting existed",
                r#"{"searchEngine":"google","contentBlocking":false}"#,
                Some(PageLayout::Whole),
            ),
            (
                "standard",
                r#"{"searchEngine":"google","contentBlocking":false,"pageLayout":"standard"}"#,
                Some(PageLayout::Standard),
            ),
            (
                "whole",
                r#"{"searchEngine":"google","contentBlocking":true,"pageLayout":"whole"}"#,
                Some(PageLayout::Whole),
            ),
            (
                "unknown layout",
                r#"{"searchEngine":"google","contentBlocking":true,"pageLayout":"zen"}"#,
                None,
            ),
        ];
        for (name, json, expected) in cases {
            let parsed: Option<Settings> = serde_json::from_str(json).ok();
            assert_eq!(parsed.map(|s| s.page_layout), expected, "{name}");
        }
    }

    #[test]
    fn chrome_command_wire_names() {
        let cases = [
            (ChromeCommand::Address, "address"),
            (ChromeCommand::NewTab, "newTab"),
            (ChromeCommand::NewPrivateTab, "newPrivateTab"),
            (ChromeCommand::ToggleSidebar, "toggleSidebar"),
            (ChromeCommand::Tabs, "tabs"),
            (ChromeCommand::History, "history"),
            (ChromeCommand::Settings, "settings"),
            (ChromeCommand::CloseSheet, "closeSheet"),
        ];
        for (command, wire) in cases {
            assert_eq!(serde_json::to_value(command).unwrap(), wire);
        }
    }

    #[test]
    fn settings_refuse_an_unknown_search_engine() {
        let parsed: Result<Settings, _> =
            serde_json::from_str(r#"{"searchEngine":"bing","contentBlocking":true}"#);
        assert!(parsed.is_err());
    }
}
