//! Values that cross the chrome IPC boundary. `frame/src/app/mobile/ipc.ts`
//! mirrors these by hand; every field is camelCase on the wire.

use serde::{Deserialize, Serialize};

/// Event that carries the whole [`State`] after every change.
pub const STATE_EVENT: &str = "mobile://state";

/// Event that carries a short message the chrome shows as a notice.
pub const NOTICE_EVENT: &str = "mobile://notice";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub tabs: Vec<Tab>,
    pub active_id: Option<String>,
    pub sync: SyncStatus,
    pub settings: Settings,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub search_engine: SearchEngine,
    pub content_blocking: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            search_engine: SearchEngine::default(),
            content_blocking: true,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    pub url: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MacSpace {
    pub name: String,
    pub favorites: Vec<Link>,
    pub pinned: Vec<Link>,
    pub today: Vec<Link>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MacSession {
    pub spaces: Vec<MacSpace>,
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
        };
        let value = serde_json::to_value(&state).unwrap();
        assert_eq!(value["activeId"], "t1");
        assert_eq!(value["tabs"][0]["canGoBack"], true);
        assert!(value["tabs"][0].get("faviconUrl").is_none());
        assert!(value["tabs"][0].get("error").is_none());
        assert_eq!(value["settings"]["searchEngine"], "duckduckgo");
        assert_eq!(value["settings"]["contentBlocking"], true);
        assert_eq!(value["sync"]["paired"], false);
    }

    #[test]
    fn settings_refuse_an_unknown_search_engine() {
        let parsed: Result<Settings, _> =
            serde_json::from_str(r#"{"searchEngine":"bing","contentBlocking":true}"#);
        assert!(parsed.is_err());
    }
}
