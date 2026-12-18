//! A hand-written fake Mac for the library exchange, so the app layer and
//! the chrome can be built and tried without a Mac: [`FakeMac`] answers as
//! the Mac's hub does, by the same rule ([`zephium_sync::library::apply`]),
//! and [`sample_state`] is a filled [`LibraryState`] to draw from.

use zephium_sync::client::{StateSync, SyncError};
use zephium_sync::library::{
    self, LibItem, LibSpace, Library, OpResult, OpenTab, Outcome, PhoneLibrary, QueuedOp,
    TrashEntry, MAX_TRASH_IN_DOCUMENT,
};
use zephium_sync::presence::{DeviceView, Presence, PresenceTab, MAC_KIND};

use crate::library_contract::LibraryState;
use crate::library_model::{LibraryModel, TabRef};
use crate::library_sync::StateExchange;

/// A fixed id in the shape the library's own ids have.
pub fn fixed_id(n: u32) -> String {
    format!("01JG{n:022}")
}

fn item(n: u32, url: &str, title: &str) -> LibItem {
    LibItem {
        id: fixed_id(n),
        url: url.into(),
        title: title.into(),
        folder: None,
    }
}

/// A Mac in memory. Every field is open so a test or a demo can set the
/// scene; [`Self::edit_on_mac`] makes a change as the person at the Mac.
#[derive(Debug, Clone)]
pub struct FakeMac {
    pub mac_id: String,
    pub name: String,
    pub library: Library,
    /// The Mac's open tabs, by space.
    pub open: Vec<OpenTab>,
    /// Other linked devices, listed after the Mac.
    pub devices: Vec<DeviceView>,
    /// Answers as an unreachable Mac.
    pub offline: bool,
    /// False answers as a Mac from before shared spaces.
    pub supported: bool,
    /// The open tabs the last exchange carried.
    pub presence: Option<Presence>,
    /// Exchanges answered.
    pub exchanges: usize,
    /// Unix seconds the records of deletes get.
    pub now: i64,
    version: u64,
    next_trash: i64,
}

impl FakeMac {
    pub fn new(library: Library) -> Self {
        Self {
            mac_id: "mac_fake".into(),
            name: "Studio Mac".into(),
            library,
            open: Vec::new(),
            devices: Vec::new(),
            offline: false,
            supported: true,
            presence: None,
            exchanges: 0,
            now: 1_800_000_000,
            version: 1,
            next_trash: 0,
        }
    }

    /// Two spaces with Essentials and a kept tab, a tab open on the Mac,
    /// and an iPad with two tabs.
    pub fn sample() -> Self {
        let work = LibSpace {
            id: fixed_id(1),
            name: "Work".into(),
            look: Default::default(),
            essentials: vec![
                item(11, "https://mail.example/", "Mail"),
                item(12, "https://calendar.example/", "Calendar"),
            ],
            pinned: vec![item(13, "https://wiki.example/", "Team wiki")],
        };
        let home = LibSpace {
            id: fixed_id(2),
            name: "Home".into(),
            look: Default::default(),
            essentials: vec![item(21, "https://news.example/", "News")],
            pinned: Vec::new(),
        };
        let mut mac = Self::new(Library {
            spaces: vec![work, home],
            ..Library::default()
        });
        mac.open.push(OpenTab {
            space: fixed_id(1),
            item: item(31, "https://docs.example/plan", "Plan"),
        });
        mac.devices.push(DeviceView {
            id: "device_ipad".into(),
            name: "iPad".into(),
            kind: "iPad".into(),
            last_seen: Some(mac.now - 120),
            tabs: vec![
                PresenceTab {
                    url: "https://recipes.example/soup".into(),
                    title: "Soup".into(),
                    space: Some(fixed_id(2)),
                    active: true,
                },
                PresenceTab {
                    url: "https://docs.example/notes".into(),
                    title: "Notes".into(),
                    space: Some(fixed_id(1)),
                    active: false,
                },
            ],
        });
        mac
    }

    /// Applies `op` as the Mac applies an edit from `by`, keeping a record
    /// of what a synced delete removed.
    fn take(&mut self, op: &library::Op, by: &str) -> Outcome {
        let careful = self.library.settings.careful_deletes;
        let applied = library::apply(&mut self.library, op, careful, Some(&mut self.open));
        if let Some(removed) = applied.removed {
            self.next_trash += 1;
            self.library.trash.insert(
                0,
                TrashEntry {
                    id: self.next_trash,
                    removed_at: self.now,
                    by: by.to_owned(),
                    removed,
                },
            );
            self.library.trash.truncate(MAX_TRASH_IN_DOCUMENT);
        }
        if applied.outcome == Outcome::Applied {
            self.version += 1;
        }
        applied.outcome
    }

    /// A change made at the Mac itself.
    pub fn edit_on_mac(&mut self, op: &library::Op) -> Outcome {
        let name = self.name.clone();
        self.take(op, &name)
    }

    fn device_views(&self) -> Vec<DeviceView> {
        let mac = DeviceView {
            id: self.mac_id.clone(),
            name: self.name.clone(),
            kind: MAC_KIND.into(),
            last_seen: None,
            tabs: self
                .open
                .iter()
                .map(|tab| PresenceTab {
                    url: tab.item.url.clone(),
                    title: tab.item.title.clone(),
                    space: Some(tab.space.clone()),
                    active: false,
                })
                .collect(),
        };
        std::iter::once(mac)
            .chain(self.devices.iter().cloned())
            .collect()
    }
}

impl StateExchange for FakeMac {
    fn mac_id(&self) -> &str {
        &self.mac_id
    }

    fn exchange(
        &mut self,
        library: &mut PhoneLibrary,
        presence: Option<Presence>,
        kind: Option<&str>,
    ) -> Result<StateSync, SyncError> {
        if self.offline {
            return Err(SyncError::Unreachable);
        }
        if !self.supported {
            return Ok(StateSync::Unsupported);
        }
        library.bind(&self.mac_id);
        library.queue.retain(QueuedOp::is_valid);
        let by = kind.unwrap_or("iPhone").to_owned();
        let results: Vec<OpResult> = library
            .outgoing()
            .into_iter()
            .map(|queued| OpResult {
                outcome: self.take(&queued.op, &by),
                id: queued.id,
            })
            .collect();
        if presence.is_some() {
            self.presence = presence;
        }
        self.exchanges += 1;
        let version = format!("v{}", self.version);
        let document =
            (library.version.as_deref() != Some(version.as_str())).then(|| self.library.clone());
        let report = library.merge(version, document, &results);
        Ok(StateSync::Synced {
            report,
            devices: self.device_views(),
        })
    }
}

/// A filled state as the chrome would get it on an iPhone: the sample Mac's
/// spaces, three tabs here (one opened from an Essential), the Mac and an
/// iPad with their tabs, and one record of a synced delete.
pub fn sample_state() -> LibraryState {
    let mut mac = FakeMac::sample();
    mac.edit_on_mac(&library::Op::ItemRemove {
        id: fixed_id(21),
        expect_url: "https://news.example/".into(),
    });
    let mut model = LibraryModel::default();
    let tabs = [
        ("t1", "https://mail.example/inbox"),
        ("t2", "https://shop.example/cart"),
        ("t3", "https://maps.example/"),
    ];
    let refs: Vec<TabRef<'_>> = tabs
        .iter()
        .map(|(id, url)| TabRef {
            id,
            url,
            title: "Page",
            private: false,
        })
        .collect();
    model.restore_tabs(&refs, Some("t1"));
    let mut ticket = model.begin_exchange(&mac.mac_id);
    let presence = ticket.presence();
    if let Ok(result) = mac.exchange(ticket.library_mut(), presence, Some("iPhone")) {
        model.finish_exchange(ticket, result, mac.now);
    }
    model.place_tab("t1", Some(fixed_id(1)), Some(fixed_id(11)));
    // The third tab is in Home.
    let _ = model.move_tab("t3", &fixed_id(2));
    model.state()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sample_state_is_filled_for_the_chrome() {
        let state = sample_state();
        let names: Vec<&str> = state.spaces.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Work", "Home"]);
        assert_eq!(state.current_space_id, Some(fixed_id(1)));
        assert_eq!(state.tab_items.get("t1"), Some(&fixed_id(11)));
        assert_eq!(state.tab_spaces.get("t3"), Some(&fixed_id(2)));
        assert_eq!(state.devices.len(), 2);
        assert_eq!(state.devices[0].kind, "Mac");
        assert_eq!(state.trash.len(), 1);
        assert!(state.spaces[1].essentials.is_empty());
        let json = serde_json::to_value(&state).unwrap();
        assert_eq!(json["devices"][1]["tabs"][0]["spaceId"], fixed_id(2));
    }
}
