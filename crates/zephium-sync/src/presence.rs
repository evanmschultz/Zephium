//! Presence: each device's open tabs, published by that device and never
//! merged. A phone sends its own with each state exchange; the Mac keeps
//! the newest copy per linked device and answers every other device's.

use serde::{Deserialize, Serialize};

use crate::wire::{valid_id, MAX_MODEL_CHARS, MAX_TITLE_BYTES, MAX_URL_BYTES};

/// Open tabs one device publishes at most.
pub const MAX_PRESENCE_TABS: usize = 500;
/// Serialized bytes one device's tabs fill at most, so the answer listing
/// every device stays under the body bound.
pub const PRESENCE_BYTES_BUDGET: usize = 192 * 1024;
/// The kind the Mac lists itself as.
pub const MAC_KIND: &str = "Mac";

/// One open tab of a device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresenceTab {
    pub url: String,
    pub title: String,
    /// The shared space the tab belongs to on that device, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    /// The tab in front on that device.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub active: bool,
}

impl PresenceTab {
    fn is_valid(&self) -> bool {
        !self.url.is_empty()
            && self.url.len() <= MAX_URL_BYTES
            && self.title.len() <= MAX_TITLE_BYTES
            && self.space.as_deref().is_none_or(valid_id)
    }

    /// Bytes this tab adds to a message, an upper bound for budgets.
    fn wire_bytes(&self) -> usize {
        2 * (self.url.len() + self.title.len()) + self.space.as_ref().map_or(0, String::len) + 64
    }
}

/// A device's open tabs as it publishes them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Presence {
    pub tabs: Vec<PresenceTab>,
}

impl Presence {
    /// The tabs a device may publish: web pages only, the tab in front
    /// first, then in order, until [`MAX_PRESENCE_TABS`] or the byte budget.
    /// A private tab must never be passed in.
    pub fn bounded(tabs: impl IntoIterator<Item = PresenceTab>) -> Self {
        let mut tabs: Vec<PresenceTab> = tabs
            .into_iter()
            .filter(|tab| tab.is_valid() && zephium_core::navigation::is_allowed_str(&tab.url))
            .collect();
        // One tab is in front; it goes first so a cut never drops it.
        if let Some(front) = tabs.iter().position(|tab| tab.active) {
            let tab = tabs.remove(front);
            tabs.insert(0, tab);
        }
        for tab in tabs.iter_mut().skip(1) {
            tab.active = false;
        }
        let mut kept = Vec::new();
        let mut bytes = 0usize;
        for tab in tabs {
            let size = tab.wire_bytes();
            if kept.len() == MAX_PRESENCE_TABS || bytes + size > PRESENCE_BYTES_BUDGET {
                break;
            }
            bytes += size;
            kept.push(tab);
        }
        Self { tabs: kept }
    }

    pub fn is_valid(&self) -> bool {
        self.tabs.len() <= MAX_PRESENCE_TABS
            && self.tabs.iter().all(PresenceTab::is_valid)
            && self.tabs.iter().map(PresenceTab::wire_bytes).sum::<usize>() <= PRESENCE_BYTES_BUDGET
            && self.tabs.iter().filter(|tab| tab.active).count() <= 1
    }
}

/// Another linked device as an answer lists it, with its open tabs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    /// [`MAC_KIND`], or what a phone said it is ("iPhone", "iPad").
    pub kind: String,
    /// When the Mac last heard from it, in Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<i64>,
    pub tabs: Vec<PresenceTab>,
}

/// A device kind as a phone names itself.
pub(crate) fn valid_kind(kind: &str) -> bool {
    !kind.is_empty()
        && kind.chars().count() <= MAX_MODEL_CHARS
        && !kind.chars().any(char::is_control)
}

impl DeviceView {
    pub fn is_valid(&self) -> bool {
        valid_id(&self.id)
            && self.name.chars().count() <= crate::sidecar::MAX_DEVICE_NAME_CHARS
            && valid_kind(&self.kind)
            && Presence {
                tabs: self.tabs.clone(),
            }
            .is_valid()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(url: &str, active: bool) -> PresenceTab {
        PresenceTab {
            url: url.into(),
            title: "T".into(),
            space: None,
            active,
        }
    }

    #[test]
    fn bounded_keeps_web_pages_with_the_front_tab_first() {
        let tabs = vec![
            tab("https://a.example/", false),
            tab("file:///etc/passwd", false),
            tab("https://front.example/", true),
            tab("https://b.example/", false),
        ];
        let presence = Presence::bounded(tabs);
        let urls: Vec<&str> = presence.tabs.iter().map(|tab| tab.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://front.example/",
                "https://a.example/",
                "https://b.example/"
            ]
        );
        assert!(presence.is_valid());
    }

    #[test]
    fn bounded_stops_at_the_count_and_the_byte_budget() {
        let many =
            (0..MAX_PRESENCE_TABS + 20).map(|n| tab(&format!("https://e.example/{n}"), false));
        assert_eq!(Presence::bounded(many).tabs.len(), MAX_PRESENCE_TABS);
        let long = format!("https://e.example/{}", "x".repeat(MAX_URL_BYTES - 40));
        let heavy = Presence::bounded((0..100).map(|_| tab(&long, false)));
        assert!(heavy.tabs.len() < 100);
        assert!(heavy.is_valid());
    }

    #[test]
    fn presence_out_of_bounds_is_refused() {
        let cases = [
            (
                "too many",
                vec![tab("https://a.example/", false); MAX_PRESENCE_TABS + 1],
            ),
            ("empty url", vec![tab("", false)]),
            ("two in front", vec![tab("https://a.example/", true); 2]),
            (
                "bad space id",
                vec![PresenceTab {
                    space: Some("a b".into()),
                    ..tab("https://a.example/", false)
                }],
            ),
        ];
        for (name, tabs) in cases {
            assert!(!Presence { tabs }.is_valid(), "{name}");
        }
    }
}
