use zephium_sync::library::Op;

use super::*;
use crate::library_fake::{fixed_id, FakeMac};
use crate::library_sync::StateExchange;

const NOW: i64 = 1_800_000_000;

fn refs<'a>(list: &'a [(&'a str, &'a str, bool)]) -> Vec<TabRef<'a>> {
    list.iter()
        .map(|(id, url, private)| TabRef {
            id,
            url,
            title: "T",
            private: *private,
        })
        .collect()
}

fn exchange(model: &mut LibraryModel, mac: &mut FakeMac) -> ExchangeOutcome {
    let mut ticket = model.begin_exchange(&mac.mac_id);
    let presence = ticket.presence();
    let result = mac
        .exchange(ticket.library_mut(), presence, Some("iPhone"))
        .unwrap();
    model.finish_exchange(ticket, result, NOW)
}

fn synced(mac: &mut FakeMac) -> LibraryModel {
    let mut model = LibraryModel::default();
    exchange(&mut model, mac);
    model
}

fn work() -> String {
    fixed_id(1)
}

fn home() -> String {
    fixed_id(2)
}

#[test]
fn tabs_from_before_spaces_go_to_the_first_space_once_spaces_arrive() {
    // A phone from before spaces: tabs.json and no library.json.
    let mut model = LibraryModel::from_saved(SavedLibrary::default());
    let tabs = [
        ("t1", "https://a.test/", false),
        ("t2", "https://b.test/", false),
    ];
    model.restore_tabs(&refs(&tabs), Some("t2"));
    let state = model.state();
    assert!(state.spaces.is_empty() && state.current_space_id.is_none());
    assert!(state.tab_spaces.is_empty(), "no space yet");
    assert!(model.presence().tabs.iter().all(|tab| tab.space.is_none()));

    let mut mac = FakeMac::sample();
    let outcome = exchange(&mut model, &mut mac);
    let state = model.state();
    assert_eq!(state.current_space_id, Some(work()));
    assert_eq!(state.tab_spaces.get("t1"), Some(&work()));
    assert_eq!(state.tab_spaces.get("t2"), Some(&work()));
    assert_eq!(state.spaces[0].tab_count, 2);
    // The tabs went out before they had a space: they go again at once.
    assert!(outcome.resend);
    let outcome = exchange(&mut model, &mut mac);
    assert!(!outcome.resend);
    let sent = mac.presence.clone().unwrap();
    assert_eq!(sent.tabs[0].url, "https://b.test/", "the front tab first");
    assert!(sent.tabs.iter().all(|tab| tab.space == Some(work())));
    // Reordering spaces later does not move them: they are in Work for good.
    mac.edit_on_mac(&Op::SpaceReorder {
        id: home(),
        before: Some(work()),
    });
    exchange(&mut model, &mut mac);
    assert_eq!(model.state().tab_spaces.get("t1"), Some(&work()));
    assert_eq!(model.to_saved().tabs[0].space, Some(work()));
}

#[test]
fn restored_tabs_take_their_saved_places_by_address() {
    let mut mac = FakeMac::sample();
    let mut saved = synced(&mut mac).to_saved();
    saved.tabs = vec![
        SavedTabPlace {
            url: "https://gone.test/".into(),
            space: Some(home()),
            item: None,
        },
        SavedTabPlace {
            url: "https://a.test/".into(),
            space: Some(home()),
            item: Some(fixed_id(21)),
        },
        SavedTabPlace {
            url: "https://b.test/".into(),
            space: Some(work()),
            item: None,
        },
    ];
    let mut model = LibraryModel::from_saved(saved);
    // The first saved tab could not be restored; the rest shifted.
    let tabs = [
        ("t1", "https://a.test/", false),
        ("t2", "https://b.test/", false),
        ("t3", "https://new.test/", false),
    ];
    model.restore_tabs(&refs(&tabs), None);
    let state = model.state();
    assert_eq!(state.tab_spaces.get("t1"), Some(&home()));
    assert_eq!(state.tab_items.get("t1"), Some(&fixed_id(21)));
    assert_eq!(state.tab_spaces.get("t2"), Some(&work()));
    assert_eq!(state.tab_spaces.get("t3"), Some(&work()), "no place: first");
}

#[test]
fn new_tabs_open_in_the_current_space_and_private_tabs_stay_here() {
    let mut mac = FakeMac::sample();
    let mut model = synced(&mut mac);
    model.select_space(&home()).unwrap();
    let change = model.sync_tabs(
        &refs(&[
            ("t1", "https://a.test/", false),
            ("t2", "https://secret.test/", true),
        ]),
        Some("t1"),
    );
    assert!(change.placement && change.presence);
    let state = model.state();
    assert_eq!(state.tab_spaces.get("t1"), Some(&home()));
    assert_eq!(state.tab_spaces.get("t2"), Some(&home()));
    assert_eq!(
        model.to_saved().tabs.len(),
        1,
        "a private tab is never kept"
    );
    assert!(model
        .presence()
        .tabs
        .iter()
        .all(|tab| tab.url != "https://secret.test/"));
    // A title change reaches other devices but needs no save.
    let change = model.sync_tabs(
        &[
            TabRef {
                id: "t1",
                url: "https://a.test/",
                title: "Now titled",
                private: false,
            },
            TabRef {
                id: "t2",
                url: "https://secret.test/",
                title: "T",
                private: true,
            },
        ],
        Some("t1"),
    );
    assert_eq!(
        change,
        TabsChange {
            placement: false,
            presence: true
        }
    );
    // A private tab closing reaches nobody and changes no saved place.
    let change = model.sync_tabs(
        &[TabRef {
            id: "t1",
            url: "https://a.test/",
            title: "Now titled",
            private: false,
        }],
        Some("t1"),
    );
    assert_eq!(change, TabsChange::default());
    model.move_tab("t1", &work()).unwrap();
    assert_eq!(model.space_of("t1"), Some(work()));
    assert_eq!(
        model.move_tab("t1", "gone"),
        Err(LibraryModelError::UnknownSpace)
    );
    assert_eq!(
        model.move_tab("t9", &work()),
        Err(LibraryModelError::UnknownTab)
    );
}

#[test]
fn edits_show_at_once_as_pending_and_are_confirmed_by_the_mac() {
    let mut mac = FakeMac::sample();
    let mut model = synced(&mut mac);
    model.sync_tabs(&refs(&[("t1", "https://shop.test/", false)]), Some("t1"));
    let id = model
        .add_item(
            "https://shop.test/",
            "Shop\u{7}",
            Shelf::Essentials,
            None,
            None,
            Some("t1"),
        )
        .unwrap();
    let space = model.create_space("  Trips ", Default::default()).unwrap();
    model.rename_space(&work(), "Job").unwrap();
    let state = model.state();
    let item = state.spaces[0].essentials.last().unwrap();
    assert_eq!((item.id.as_str(), item.pending), (id.as_str(), true));
    assert_eq!(item.title, "Shop", "control characters go");
    assert_eq!(state.tab_items.get("t1"), Some(&id));
    assert_eq!(
        state.current_space_id,
        Some(space.clone()),
        "a new space shows"
    );
    assert_eq!(state.spaces[2].name, "Trips");
    assert_eq!(state.sync.pending_edits, 3);

    let outcome = exchange(&mut model, &mut mac);
    assert!(outcome.notices.is_empty());
    let state = model.state();
    assert_eq!(state.sync.pending_edits, 0);
    assert!(!state.spaces[0].essentials.last().unwrap().pending);
    assert_eq!(mac.library.spaces[0].name, "Job");
    assert_eq!(mac.library.spaces[2].id, space);

    // The same address twice is the item already kept.
    let again = model
        .add_item(
            "https://shop.test/",
            "Shop",
            Shelf::Essentials,
            Some(&work()),
            None,
            None,
        )
        .unwrap();
    assert_eq!(again, id);
    assert_eq!(model.state().sync.pending_edits, 0, "nothing to send");
}

#[test]
fn an_edit_with_no_space_yet_is_refused_but_a_new_space_waits_for_the_mac() {
    let mut model = LibraryModel::default();
    assert_eq!(
        model.add_item("https://a.test/", "A", Shelf::Pinned, None, None, None),
        Err(LibraryModelError::NoSpace)
    );
    let space = model.create_space("Mine", Default::default()).unwrap();
    model
        .add_item("https://a.test/", "A", Shelf::Pinned, None, None, None)
        .unwrap();
    let mut mac = FakeMac::sample();
    exchange(&mut model, &mut mac);
    let names: Vec<&str> = mac.library.spaces.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Work", "Home", "Mine"]);
    assert_eq!(mac.library.spaces[2].pinned.len(), 1);
    assert_eq!(model.current_space(), Some(space));
}

#[test]
fn delete_warnings_say_what_spreads_and_what_is_refused() {
    let mut mac = FakeMac::sample();
    let mut model = synced(&mut mac);
    model.sync_tabs(&refs(&[("t1", "https://a.test/", false)]), Some("t1"));
    let warning = model.check_delete_space(&work(), true).unwrap();
    assert_eq!(
        warning,
        DeleteWarning {
            target: DeleteTarget::Space {
                id: work(),
                name: "Work".into()
            },
            refusal: None,
            spreads: true,
            careful_deletes: false,
            devices: vec!["Studio Mac".into(), "iPad".into()],
            items: 3,
            tabs_here: 1,
            restore_days: 30,
        }
    );
    let unpaired = model.check_delete_space(&work(), false).unwrap();
    assert!(!unpaired.spreads && unpaired.devices.is_empty());
    let item = model.check_remove_item(&fixed_id(13), true).unwrap();
    assert!(item.spreads);
    assert!(matches!(
        item.target,
        DeleteTarget::Item { shelf: Shelf::Pinned, ref space_name, .. } if space_name == "Work"
    ));

    // Careful: an item removed here stays open elsewhere, so nothing spreads,
    // and only an empty space can go.
    model.set_careful_deletes(true).unwrap();
    assert!(
        !model
            .check_remove_item(&fixed_id(13), true)
            .unwrap()
            .spreads
    );
    let careful = model.check_delete_space(&work(), true).unwrap();
    assert_eq!(careful.refusal, Some(DeleteRefusal::NotEmpty));
    assert!(!careful.spreads);
    assert_eq!(
        model.delete_space(&work()),
        Err(LibraryModelError::NotEmpty)
    );
    let empty = model.create_space("Empty", Default::default()).unwrap();
    let warning = model.check_delete_space(&empty, true).unwrap();
    assert_eq!((warning.refusal, warning.spreads), (None, true));

    // The last space never goes.
    let mut alone = FakeMac::new(zephium_sync::library::Library {
        spaces: vec![mac.library.spaces[1].clone()],
        ..Default::default()
    });
    let alone = synced(&mut alone);
    assert_eq!(
        alone.check_delete_space(&home(), true).unwrap().refusal,
        Some(DeleteRefusal::LastSpace)
    );
    assert_eq!(
        model.check_delete_space("gone", true),
        Err(LibraryModelError::UnknownSpace)
    );
}

#[test]
fn deleting_a_space_here_closes_its_tabs_here_and_spreads() {
    let mut mac = FakeMac::sample();
    let mut model = synced(&mut mac);
    model.sync_tabs(
        &refs(&[
            ("t1", "https://a.test/", false),
            ("t2", "https://b.test/", false),
        ]),
        Some("t1"),
    );
    model.move_tab("t2", &home()).unwrap();
    let edited = model.delete_space(&work()).unwrap();
    assert_eq!(
        edited.effects,
        [TabEffect::Close {
            tab_id: "t1".into()
        }]
    );
    exchange(&mut model, &mut mac);
    assert_eq!(mac.library.spaces.len(), 1);
    assert!(mac.open.is_empty(), "the Mac's tab in Work closed too");
    assert_eq!(mac.library.trash.len(), 1, "and the Mac keeps a record");
    assert_eq!(model.state().trash[0].kind, TrashKind::Space);
    assert_eq!(model.state().trash[0].count, 4);
}

#[test]
fn a_removal_elsewhere_follows_the_careful_mode() {
    for careful in [false, true] {
        let mut mac = FakeMac::sample();
        let mut model = synced(&mut mac);
        if careful {
            model.set_careful_deletes(true).unwrap();
            exchange(&mut model, &mut mac);
        }
        // t1 is the Mail Essential's tab; the wiki is not open here.
        model.sync_tabs(&refs(&[("t1", "https://mail.example/", false)]), None);
        model.place_tab("t1", Some(work()), Some(fixed_id(11)));
        for (id, url) in [
            (fixed_id(11), "https://mail.example/"),
            (fixed_id(13), "https://wiki.example/"),
        ] {
            mac.edit_on_mac(&Op::ItemRemove {
                id,
                expect_url: url.into(),
            });
        }
        let outcome = exchange(&mut model, &mut mac);
        let state = model.state();
        assert!(
            state.tab_items.is_empty(),
            "careful {careful}: the tab is plain now"
        );
        assert!(state.spaces[0].pinned.is_empty());
        if careful {
            assert_eq!(
                outcome.effects,
                [TabEffect::Open {
                    url: "https://wiki.example/".into(),
                    title: "Team wiki".into(),
                    space: Some(work()),
                    item: None,
                    activate: false,
                }],
                "what was removed elsewhere stays open here"
            );
            assert!(outcome.notices[0].contains("open here as tabs"));
        } else {
            assert!(outcome.effects.is_empty(), "no tab here closes");
            assert!(outcome.notices[0].contains("Restore within 30 days"));
            assert_eq!(state.trash.len(), 2);
        }
    }
}

#[test]
fn a_space_deleted_elsewhere_leaves_its_tabs_here_in_the_first_space() {
    let mut mac = FakeMac::sample();
    let mut model = synced(&mut mac);
    model.sync_tabs(&refs(&[("t1", "https://a.test/", false)]), Some("t1"));
    model.move_tab("t1", &home()).unwrap();
    model.select_space(&home()).unwrap();
    mac.edit_on_mac(&Op::SpaceDelete { id: home() });
    let outcome = exchange(&mut model, &mut mac);
    assert!(outcome.effects.is_empty());
    assert!(outcome.notices[0].contains("“Home” was deleted"));
    let state = model.state();
    assert_eq!(state.current_space_id, Some(work()));
    assert_eq!(state.tab_spaces.get("t1"), Some(&work()));
    // Restored from the record, the space has its tabs back.
    let entry = state.trash[0].id;
    model.restore_trash(entry).unwrap();
    assert_eq!(model.state().tab_spaces.get("t1"), Some(&home()));
    exchange(&mut model, &mut mac);
    assert_eq!(mac.library.spaces.len(), 2);
}

#[test]
fn a_conflicting_edit_is_declined_with_a_notice() {
    let mut mac = FakeMac::sample();
    let mut model = synced(&mut mac);
    model.rename_space(&work(), "Job").unwrap();
    mac.edit_on_mac(&Op::SpaceUpdate {
        id: work(),
        name: Some(zephium_sync::library::Change {
            from: "Work".into(),
            to: "Office".into(),
        }),
        look: None,
    });
    let outcome = exchange(&mut model, &mut mac);
    assert_eq!(model.state().spaces[0].name, "Office", "the Mac's wins");
    assert!(outcome.notices[0].contains("changed on another device first"));
    assert!(outcome.changed);
}

#[test]
fn an_edit_made_during_an_exchange_stays_queued_for_the_next() {
    let mut mac = FakeMac::sample();
    let mut model = synced(&mut mac);
    model.rename_space(&work(), "Job").unwrap();
    let mut ticket = model.begin_exchange(&mac.mac_id);
    // The person edits while the Mac answers.
    model.rename_space(&home(), "House").unwrap();
    let result = mac.exchange(ticket.library_mut(), None, None).unwrap();
    model.finish_exchange(ticket, result, NOW);
    let state = model.state();
    assert_eq!(state.sync.pending_edits, 1);
    assert_eq!(state.spaces[1].name, "House", "still shown");
    exchange(&mut model, &mut mac);
    assert_eq!(mac.library.spaces[1].name, "House");
}

#[test]
fn open_tabs_go_to_the_mac_only_when_they_changed() {
    let mut mac = FakeMac::sample();
    let mut model = synced(&mut mac);
    model.sync_tabs(&refs(&[("t1", "https://a.test/", false)]), Some("t1"));
    assert!(model.begin_exchange(&mac.mac_id).presence().is_some());
    exchange(&mut model, &mut mac);
    assert!(model.begin_exchange(&mac.mac_id).presence().is_none());
    assert!(
        model.begin_exchange("another_mac").presence().is_some(),
        "a new Mac gets them"
    );
    model.sync_tabs(&refs(&[("t1", "https://b.test/", false)]), Some("t1"));
    // A failed exchange is dropped: the tabs are sent again next time.
    let ticket = model.begin_exchange(&mac.mac_id);
    assert!(ticket.presence().is_some());
    drop(ticket);
    assert!(model.begin_exchange(&mac.mac_id).presence().is_some());
}

#[test]
fn unkeeping_and_opening_items() {
    let mut mac = FakeMac::sample();
    let mut model = synced(&mut mac);
    // Opening an Essential with no tab opens one bound to it.
    let edited = model.open_item(&fixed_id(21)).unwrap();
    assert_eq!(model.current_space(), Some(home()));
    let [TabEffect::Open {
        item,
        space,
        activate: true,
        ..
    }] = edited.effects.as_slice()
    else {
        panic!("one tab opens: {:?}", edited.effects);
    };
    assert_eq!(
        (item.clone(), space.clone()),
        (Some(fixed_id(21)), Some(home()))
    );
    model.place_tab("t5", space.clone(), item.clone());
    model.sync_tabs(&refs(&[("t5", "https://news.example/", false)]), Some("t5"));
    assert_eq!(
        model.open_item(&fixed_id(21)).unwrap().effects,
        [TabEffect::Activate {
            tab_id: "t5".into()
        }]
    );
    // Unkeeping a bound item keeps its tab as a plain tab.
    assert!(model.unkeep_item(&fixed_id(21)).unwrap().effects.is_empty());
    assert!(model.state().tab_items.is_empty());
    // Unkeeping one with no tab opens it in the background.
    let edited = model.unkeep_item(&fixed_id(13)).unwrap();
    assert!(matches!(
        edited.effects.as_slice(),
        [TabEffect::Open {
            activate: false,
            item: None,
            ..
        }]
    ));
    exchange(&mut model, &mut mac);
    assert!(mac.library.spaces[0].pinned.is_empty());
    assert!(
        mac.open
            .iter()
            .any(|tab| tab.item.url == "https://wiki.example/"),
        "the Mac keeps it open"
    );
    assert!(mac.library.trash.is_empty(), "nothing was deleted");
}

#[test]
fn removing_an_item_here_spreads_and_keeps_its_tab() {
    let mut mac = FakeMac::sample();
    let mut model = synced(&mut mac);
    model.sync_tabs(&refs(&[("t1", "https://wiki.example/", false)]), Some("t1"));
    model.place_tab("t1", Some(work()), Some(fixed_id(13)));
    let edited = model.remove_item(&fixed_id(13)).unwrap();
    assert!(edited.changed && edited.effects.is_empty());
    assert!(model.state().tab_items.is_empty());
    exchange(&mut model, &mut mac);
    assert!(mac.library.spaces[0].pinned.is_empty());
    assert_eq!(mac.library.trash.len(), 1);
    assert_eq!(model.state().trash[0].name, "Team wiki");
}

#[test]
fn a_page_the_mac_did_not_keep_is_declined_not_removed_elsewhere() {
    let mut mac = FakeMac::sample();
    let mut model = synced(&mut mac);
    model.sync_tabs(&refs(&[("t1", "https://kept.example/", false)]), Some("t1"));
    model
        .add_item(
            "https://kept.example/",
            "Kept",
            Shelf::Essentials,
            Some(&home()),
            None,
            Some("t1"),
        )
        .unwrap();
    assert_eq!(model.state().tab_items.len(), 1);
    // Meanwhile the Mac's library filled up.
    let held = 4;
    mac.library.spaces[0]
        .pinned
        .extend(
            (0..zephium_sync::library::MAX_LIBRARY_ITEMS - held).map(|n| {
                zephium_sync::library::LibItem {
                    id: fixed_id(1000 + u32::try_from(n).unwrap()),
                    url: format!("https://f{n}.example/"),
                    title: "F".into(),
                    folder: None,
                }
            }),
        );
    let outcome = exchange(&mut model, &mut mac);
    assert_eq!(outcome.notices, ["Your Mac did not take 1 change."]);
    assert!(outcome.effects.is_empty());
    assert!(model.state().tab_items.is_empty(), "the tab stays, plain");
}

#[test]
fn moving_an_item_checks_the_space_it_was_seen_in() {
    let mut mac = FakeMac::sample();
    let mut model = synced(&mut mac);
    model
        .move_item(&fixed_id(12), &home(), Shelf::Pinned, None)
        .unwrap();
    exchange(&mut model, &mut mac);
    assert_eq!(mac.library.spaces[1].pinned[0].id, fixed_id(12));
    assert_eq!(
        model.move_item("gone", &home(), Shelf::Pinned, None),
        Err(LibraryModelError::UnknownItem)
    );
    assert_eq!(
        model.move_item(&fixed_id(12), "gone", Shelf::Pinned, None),
        Err(LibraryModelError::UnknownSpace)
    );
}

#[test]
fn an_old_mac_is_noted_and_the_queue_is_kept() {
    let mut mac = FakeMac::sample();
    mac.supported = false;
    let mut model = LibraryModel::default();
    model.create_space("Mine", Default::default()).unwrap();
    let outcome = exchange(&mut model, &mut mac);
    assert!(outcome.unsupported && outcome.changed);
    let state = model.state();
    assert_eq!(state.sync.mac_supported, Some(false));
    assert_eq!(state.sync.pending_edits, 1);
}

#[test]
fn the_state_lists_devices_and_restorable_deletes_newest_first() {
    let mut mac = FakeMac::sample();
    mac.edit_on_mac(&Op::ItemRemove {
        id: fixed_id(13),
        expect_url: "https://wiki.example/".into(),
    });
    mac.now += 10;
    mac.edit_on_mac(&Op::ItemRemove {
        id: fixed_id(21),
        expect_url: "https://news.example/".into(),
    });
    let model = synced(&mut mac);
    let state = model.state();
    let names: Vec<&str> = state.trash.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["News", "Team wiki"]);
    assert_eq!(state.trash[0].by, "Studio Mac");
    assert_eq!(state.devices[0].name, "Studio Mac");
    assert_eq!(state.devices[0].tabs[0].space_id, Some(work()));
    assert_eq!(state.devices[1].tabs.len(), 2);
}
