use super::super::{devices_of, SyncDevicesView};
use super::*;
use zephium_core::ids::{ItemId, ProfileId, SpaceId};
use zephium_core::spaces::SpaceLook;
use zephium_sync::library::Change;

fn tab(url: &str) -> SyncTab {
    SyncTab {
        id: ItemId::generate(),
        url: url.into(),
        title: url.into(),
        folder: None,
        active: false,
        shown: false,
    }
}

fn space(name: &str) -> SyncSpace {
    SyncSpace {
        id: SpaceId::generate(),
        name: name.into(),
        look: SpaceLook::default(),
        essentials: Vec::new(),
        pinned: Vec::new(),
        open: Vec::new(),
        shown: false,
        shown_elsewhere: false,
    }
}

/// Work, in front, with two Essentials, a pinned tab and the open tab in
/// front; Play, behind, with one Essential.
fn snapshot() -> SyncLibrarySnapshot {
    let mut work = space("Work");
    work.essentials = vec![tab("https://mail.example/"), tab("https://chat.example/")];
    work.pinned = vec![tab("https://wiki.example/")];
    let mut front = tab("https://news.example/");
    front.active = true;
    front.shown = true;
    work.open = vec![front];
    work.shown = true;
    let mut play = space("Play");
    play.essentials = vec![tab("https://game.example/")];
    SyncLibrarySnapshot {
        profile: ProfileId::generate(),
        spaces: vec![work, play],
    }
}

fn id_of(tab: &SyncTab) -> String {
    tab.id.to_string()
}

#[test]
fn an_add_to_a_space_not_in_front_keeps_the_device_id() {
    let held = snapshot();
    let new = ItemId::generate();
    let (applied, edits) = decide(
        &held,
        &Op::ItemAdd {
            id: new.to_string(),
            space: held.spaces[1].id.to_string(),
            section: Section::Essentials,
            url: "https://pad.example/".into(),
            title: "Pad".into(),
            before: Some(id_of(&held.spaces[1].essentials[0])),
            folder: None,
        },
        false,
    );
    assert_eq!(applied.outcome, Outcome::Applied);
    assert_eq!(
        edits,
        [SyncLibraryEdit::AddTab {
            id: new,
            space: held.spaces[1].id,
            section: SyncSection::Essentials,
            url: "https://pad.example/".into(),
            title: "Pad".into(),
            before: Some(held.spaces[1].essentials[0].id),
            folder: None,
        }]
    );
}

#[test]
fn a_retried_add_and_a_stale_edit_change_nothing() {
    let held = snapshot();
    let kept = &held.spaces[0].essentials[0];
    let again = Op::ItemAdd {
        id: id_of(kept),
        space: held.spaces[0].id.to_string(),
        section: Section::Essentials,
        url: kept.url.clone(),
        title: kept.title.clone(),
        before: None,
        folder: None,
    };
    assert_eq!(
        decide(&held, &again, false),
        (Applied::outcome(Outcome::Unchanged), Vec::new())
    );
    let stale = Op::ItemRemove {
        id: id_of(kept),
        expect_url: "https://elsewhere.example/".into(),
    };
    assert_eq!(
        decide(&held, &stale, false),
        (Applied::outcome(Outcome::Conflict), Vec::new())
    );
    let renamed = Op::SpaceUpdate {
        id: held.spaces[0].id.to_string(),
        name: Some(Change {
            from: "Office".into(),
            to: "Desk".into(),
        }),
        look: None,
    };
    assert_eq!(decide(&held, &renamed, false).0.outcome, Outcome::Conflict);
}

#[test]
fn a_remove_deletes_and_is_recorded_unless_careful() {
    let held = snapshot();
    let kept = &held.spaces[0].essentials[0];
    let remove = Op::ItemRemove {
        id: id_of(kept),
        expect_url: kept.url.clone(),
    };
    let (applied, edits) = decide(&held, &remove, false);
    assert_eq!(applied.outcome, Outcome::Applied);
    assert!(matches!(
        applied.removed,
        Some(Removed::Item { section: Section::Essentials, ref item, .. }) if item.id == id_of(kept)
    ));
    assert_eq!(edits, [SyncLibraryEdit::RemoveTab(kept.id)]);

    // Careful: it becomes an unloaded open tab and nothing closes.
    let (applied, edits) = decide(&held, &remove, true);
    assert_eq!(applied, Applied::outcome(Outcome::Applied));
    assert_eq!(
        edits,
        [SyncLibraryEdit::MoveTab {
            id: kept.id,
            space: held.spaces[0].id,
            section: SyncSection::Open,
            before: None,
        }]
    );
}

#[test]
fn a_space_delete_follows_the_mode_and_the_windows() {
    let held = snapshot();
    let delete = |n: usize| Op::SpaceDelete {
        id: held.spaces[n].id.to_string(),
    };
    // Careful: a space with things in it, or one a window shows, stays.
    assert_eq!(decide(&held, &delete(1), true).0.outcome, Outcome::Refused);
    let mut empty = held.clone();
    empty.spaces[0].essentials.clear();
    empty.spaces[0].pinned.clear();
    empty.spaces[0].open.clear();
    assert_eq!(
        decide(&empty, &delete(0), true).0.outcome,
        Outcome::Refused,
        "shown in the window"
    );

    // By default it goes with everything in it, open tabs too, recorded.
    let (applied, edits) = decide(&held, &delete(0), false);
    assert_eq!(applied.outcome, Outcome::Applied);
    let Some(Removed::Space { space, open }) = applied.removed else {
        panic!("recorded");
    };
    assert_eq!(space.essentials.len(), 2);
    assert_eq!(open.len(), 1);
    assert_eq!(edits, [SyncLibraryEdit::DeleteSpace(held.spaces[0].id)]);

    // Another window shows it: the Mac keeps it.
    let mut elsewhere = held.clone();
    elsewhere.spaces[1].shown_elsewhere = true;
    assert_eq!(
        decide(&elsewhere, &delete(1), false).0.outcome,
        Outcome::Refused
    );
}

#[test]
fn a_new_space_keeps_its_id_and_place() {
    let held = snapshot();
    let made = SpaceId::generate();
    let (applied, edits) = decide(
        &held,
        &Op::SpaceCreate {
            id: made.to_string(),
            name: "Read".into(),
            look: SpaceLook::default(),
            before: Some(held.spaces[1].id.to_string()),
        },
        false,
    );
    assert_eq!(applied.outcome, Outcome::Applied);
    assert_eq!(
        edits,
        [
            SyncLibraryEdit::CreateSpace {
                id: made,
                name: "Read".into(),
                look: SpaceLook::default(),
            },
            SyncLibraryEdit::OrderSpaces(vec![held.spaces[0].id, made, held.spaces[1].id]),
        ]
    );
    let (_, last) = decide(
        &held,
        &Op::SpaceCreate {
            id: made.to_string(),
            name: "Read".into(),
            look: SpaceLook::default(),
            before: None,
        },
        false,
    );
    assert_eq!(last.len(), 1, "last needs no order");
}

#[test]
fn moves_keep_the_order_sent_and_a_shown_tab_stays_in_its_space() {
    let held = snapshot();
    let work = &held.spaces[0];
    let (applied, edits) = decide(
        &held,
        &Op::ItemMove {
            id: id_of(&work.essentials[1]),
            space: work.id.to_string(),
            section: Section::Essentials,
            before: Some(id_of(&work.essentials[0])),
            expect_space: work.id.to_string(),
        },
        false,
    );
    assert_eq!(applied.outcome, Outcome::Applied);
    assert!(edits.contains(&SyncLibraryEdit::MoveTab {
        id: work.essentials[1].id,
        space: work.id,
        section: SyncSection::Essentials,
        before: Some(work.essentials[0].id),
    }));

    let shown = Op::ItemMove {
        id: id_of(&work.open[0]),
        space: held.spaces[1].id.to_string(),
        section: Section::Pinned,
        before: None,
        expect_space: work.id.to_string(),
    };
    assert_eq!(decide(&held, &shown, false).0.outcome, Outcome::Refused);
}

#[test]
fn edits_put_the_snapshot_back_together() {
    // Applying the edits in order to the before state gives the after state.
    let held = snapshot();
    let (spaces, open) = library_of(&held);
    let mut after = spaces.clone();
    after.swap(0, 1);
    after[0].essentials.reverse();
    let moved = after[1].essentials.remove(0);
    after[1].pinned.insert(0, moved.clone());
    let edits = edits_between((&spaces, &open), (&after, &open));
    assert!(edits.contains(&SyncLibraryEdit::OrderSpaces(vec![
        held.spaces[1].id,
        held.spaces[0].id
    ])));
    assert!(edits.contains(&SyncLibraryEdit::MoveTab {
        id: ItemId::parse(&moved.id).unwrap(),
        space: held.spaces[0].id,
        section: SyncSection::Pinned,
        before: Some(held.spaces[0].pinned[0].id),
    }));
    assert!(!edits
        .iter()
        .any(|edit| matches!(edit, SyncLibraryEdit::RemoveTab(_))));
}

#[test]
fn the_shell_failing_every_edit_means_refused() {
    let applied = Applied::outcome(Outcome::Applied);
    assert_eq!(
        settled(
            applied.clone(),
            SyncLibraryApplied {
                applied: 0,
                failed: 1
            }
        )
        .outcome,
        Outcome::Refused
    );
    assert_eq!(
        settled(
            applied,
            SyncLibraryApplied {
                applied: 1,
                failed: 0
            }
        )
        .outcome,
        Outcome::Applied
    );
}

#[test]
fn this_mac_shows_its_open_tabs_by_space_with_the_front_one_marked() {
    let held = snapshot();
    let tabs = presence_of(&held);
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0].url, "https://news.example/");
    assert_eq!(tabs[0].space, Some(held.spaces[0].id.to_string()));
    assert!(tabs[0].active);
}

#[test]
fn a_mac_delete_keeps_the_whole_space() {
    let held = snapshot();
    let Some(Removed::Space { space, open }) =
        record_of(&SyncLibraryLoss::Space(held.spaces[0].clone()))
    else {
        panic!("a shared space");
    };
    assert_eq!(space.name, "Work");
    assert_eq!(
        (space.essentials.len(), space.pinned.len(), open.len()),
        (2, 1, 1)
    );
}

fn linked_sidecar(dir: &std::path::Path) -> zephium_sync::sidecar::Sidecar {
    let sidecar = zephium_sync::sidecar::Sidecar::open(dir).unwrap();
    sidecar.add_device("iPhone", 1).unwrap();
    sidecar
}

fn unkept(held: &SyncLibrarySnapshot, at: usize) -> SyncLibraryLoss {
    let work = &held.spaces[0];
    SyncLibraryLoss::Unkept {
        space: work.id,
        space_name: work.name.clone(),
        section: SyncSection::Essentials,
        before: work.essentials.get(at + 1).map(|next| next.id),
        tab: work.essentials[at].clone(),
    }
}

#[test]
fn a_delete_made_here_is_kept_and_offered_for_undo() {
    let held = snapshot();
    let work = &held.spaces[0];
    let dir = tempfile::tempdir().unwrap();
    let sidecar = linked_sidecar(dir.path());
    let mut slot = None;
    let at = Instant::now();
    let closed = SyncLibraryLoss::Tab {
        space: work.id,
        space_name: work.name.clone(),
        section: SyncSection::Pinned,
        tab: work.pinned[0].clone(),
    };
    assert!(keep_losses(
        &sidecar,
        "Studio",
        &[closed],
        50,
        &mut slot,
        at
    ));
    let trash = sidecar.trash(50).unwrap();
    assert_eq!(trash.len(), 1);
    assert_eq!(trash[0].by, "Studio");
    let Some(Offer { view, action, .. }) = slot.clone() else {
        panic!("offered for undo");
    };
    assert_eq!((view.kind, view.count), (SyncUndoKind::Removed, 1));
    assert_eq!(view.title, "https://wiki.example/");
    assert_eq!(action, UndoAction::Restore(vec![trash[0].id]));

    // A space deleted here is kept whole; its confirm already warned, so
    // the offer stays as it was.
    assert!(keep_losses(
        &sidecar,
        "Studio",
        &[SyncLibraryLoss::Space(held.spaces[1].clone())],
        51,
        &mut slot,
        at
    ));
    assert_eq!(sidecar.trash(51).unwrap().len(), 2);
    assert_eq!(slot.unwrap().view, view);
}

#[test]
fn essentials_that_became_open_tabs_are_offered_back_together() {
    let held = snapshot();
    let dir = tempfile::tempdir().unwrap();
    let sidecar = linked_sidecar(dir.path());
    let mut slot = None;
    let at = Instant::now();
    keep_losses(&sidecar, "Studio", &[unkept(&held, 0)], 50, &mut slot, at);
    let first = slot.clone().unwrap().view;
    assert_eq!((first.kind, first.count), (SyncUndoKind::Essentials, 1));
    // The next one, a moment later, joins the same offer under a new key.
    keep_losses(
        &sidecar,
        "Studio",
        &[unkept(&held, 1)],
        50,
        &mut slot,
        at + Duration::from_secs(1),
    );
    let Some(Offer { view, action, .. }) = slot.clone() else {
        panic!("offered");
    };
    assert_eq!(view.count, 2);
    assert_ne!(view.key, first.key);
    let UndoAction::Keep(back) = action else {
        panic!("kept again, not restored");
    };
    assert_eq!(
        back.iter().map(|keep| keep.id).collect::<Vec<_>>(),
        [
            held.spaces[0].essentials[0].id,
            held.spaces[0].essentials[1].id
        ]
    );
    assert_eq!(back[0].before, Some(held.spaces[0].essentials[1].id));
    // The devices drop them: each is kept for 30 days, under a new id, as
    // the open tab here keeps its own.
    let trash = sidecar.trash(50).unwrap();
    assert_eq!(trash.len(), 2);
    for (keep, tab) in back.iter().zip(&held.spaces[0].essentials) {
        let record = keep.record.expect("a record");
        let entry = trash.iter().find(|entry| entry.id == record).unwrap();
        let Removed::Item {
            space,
            space_name,
            section,
            item,
        } = &entry.removed
        else {
            panic!("an item: {entry:?}");
        };
        assert_eq!(
            (space.as_str(), space_name.as_str(), *section),
            (
                held.spaces[0].id.to_string().as_str(),
                "Work",
                Section::Essentials
            )
        );
        assert_eq!(item.url, tab.url);
        assert_ne!(item.id, tab.id.to_string());
    }
    // Kept again by Undo, they are not left to restore.
    forget_records(&sidecar, &back);
    assert!(sidecar.trash(50).unwrap().is_empty());

    // Later, it is an offer of its own.
    keep_losses(
        &sidecar,
        "Studio",
        &[unkept(&held, 1)],
        50,
        &mut slot,
        at + UNDO_JOINS + Duration::from_secs(1),
    );
    assert_eq!(slot.unwrap().view.count, 1);
}

#[test]
fn an_offer_held_past_its_time_is_still_undone_by_its_key() {
    let held = snapshot();
    let dir = tempfile::tempdir().unwrap();
    let sidecar = linked_sidecar(dir.path());
    let long_ago = Instant::now()
        .checked_sub(UNDO_FOR * 3)
        .expect("the clock runs past a minute");
    let mut slot = None;
    keep_losses(
        &sidecar,
        "Studio",
        &[unkept(&held, 0)],
        50,
        &mut slot,
        long_ago,
    );
    let key = slot.as_ref().unwrap().view.key.clone();
    assert!(take_offer(&mut slot, "undo-0").is_none(), "another key");
    assert!(slot.is_some());
    assert_eq!(take_offer(&mut slot, &key).unwrap().view.key, key);
    assert!(take_offer(&mut slot, &key).is_none(), "once");
}

#[test]
fn without_a_linked_device_or_in_the_careful_mode_nothing_is_offered() {
    let held = snapshot();
    let dir = tempfile::tempdir().unwrap();
    let alone = zephium_sync::sidecar::Sidecar::open(dir.path()).unwrap();
    let mut slot = None;
    let closed = SyncLibraryLoss::Space(held.spaces[1].clone());
    assert!(!keep_losses(
        &alone,
        "Studio",
        &[closed, unkept(&held, 0)],
        50,
        &mut slot,
        Instant::now()
    ));
    assert!(alone.trash(50).unwrap().is_empty() && slot.is_none());

    alone.add_device("iPad", 1).unwrap();
    alone.set_careful_deletes(true).unwrap();
    let pinned = SyncLibraryLoss::Tab {
        space: held.spaces[0].id,
        space_name: "Work".into(),
        section: SyncSection::Pinned,
        tab: held.spaces[0].pinned[0].clone(),
    };
    assert!(keep_losses(
        &alone,
        "Studio",
        &[pinned, unkept(&held, 0)],
        50,
        &mut slot,
        Instant::now()
    ));
    assert_eq!(alone.trash(50).unwrap().len(), 1, "still kept");
    assert!(slot.is_none(), "nothing spread as a removal");
}

#[test]
fn a_restored_space_puts_its_folder_tabs_back_in_order() {
    let held = snapshot();
    let (spaces, open) = library_of(&held);
    let mut after = spaces.clone();
    let back = |n: usize, url: &str, folder: Option<&str>| LibItem {
        id: ItemId::from(900 + n as u128).to_string(),
        url: url.into(),
        title: url.into(),
        folder: folder.map(str::to_owned),
    };
    let restored = vec![
        back(1, "https://a.example/", None),
        back(2, "https://f1.example/", Some("Reading")),
        back(3, "https://f2.example/", Some("Reading")),
        back(4, "https://b.example/", None),
    ];
    after[1].pinned = restored.clone();
    let edits = edits_between((&spaces, &open), (&after, &open));
    let adds: Vec<(String, Option<ItemId>, Option<String>)> = edits
        .iter()
        .filter_map(|edit| match edit {
            SyncLibraryEdit::AddTab {
                url,
                before,
                folder,
                ..
            } => Some((url.clone(), *before, folder.clone())),
            _ => None,
        })
        .collect();
    let id = |item: &LibItem| ItemId::parse(&item.id);
    assert_eq!(
        adds,
        [
            ("https://b.example/".to_owned(), None, None),
            ("https://a.example/".to_owned(), id(&restored[3]), None),
            (
                "https://f1.example/".to_owned(),
                None,
                Some("Reading".into())
            ),
            (
                "https://f2.example/".to_owned(),
                None,
                Some("Reading".into())
            ),
        ]
    );
}

#[test]
fn the_sidebar_lists_linked_devices_with_their_tabs() {
    use zephium_sync::presence::Presence;
    let dir = tempfile::tempdir().unwrap();
    let sidecar = zephium_sync::sidecar::Sidecar::open(dir.path()).unwrap();
    assert_eq!(devices_of(&sidecar), SyncDevicesView::default());
    let phone = sidecar.add_device("iPhone", 1).unwrap();
    let waiting = sidecar.add_pending_device("iPad", 1).unwrap();
    let tabs = Presence::bounded([PresenceTab {
        url: "https://reading.example/".into(),
        title: "Reading".into(),
        space: None,
        active: true,
    }]);
    sidecar
        .save_presence(&phone.id, Some("iPhone"), &tabs, 5)
        .unwrap();
    sidecar
        .save_presence(&waiting.id, Some("iPad"), &tabs, 5)
        .unwrap();
    sidecar.set_careful_deletes(true).unwrap();
    let view = devices_of(&sidecar);
    assert!(view.careful);
    assert_eq!(view.devices.len(), 1, "only a linked device");
    assert_eq!(view.devices[0].name, "iPhone");
    assert_eq!(view.devices[0].kind, "iPhone");
    assert_eq!(view.devices[0].tabs[0].url, "https://reading.example/");
    assert!(view.devices[0].tabs[0].active);
}

#[test]
fn an_edit_the_shell_had_not_started_when_the_hub_gave_up_changes_nothing() {
    let held = snapshot();
    let kept = &held.spaces[0].essentials[0];
    let remove = Op::ItemRemove {
        id: id_of(kept),
        expect_url: kept.url.clone(),
    };
    let turn = Arc::new(ShellTurn::default());
    let slot = Arc::new(Mutex::new(None));
    let decide = decider(remove.clone(), false, Arc::clone(&turn), Arc::clone(&slot));
    let (_reply, answer) = sync_channel::<Option<SyncLibraryApplied>>(1);
    assert_eq!(
        wait_for(&answer, Some(&turn), Duration::ZERO),
        Err(HostError),
        "the hub answers that the browser is busy"
    );
    // The shell reaches the queued edit later: it decides and changes nothing.
    assert!(decide(&held).is_empty());
    assert!(slot.lock().unwrap().is_none());

    // The same edit, not called off, removes the Essential.
    let slot = Arc::new(Mutex::new(None));
    let fresh = decider(
        remove,
        false,
        Arc::new(ShellTurn::default()),
        Arc::clone(&slot),
    );
    assert_eq!(fresh(&held), [SyncLibraryEdit::RemoveTab(kept.id)]);
    assert!(slot.lock().unwrap().is_some());
}

#[test]
fn a_shell_turn_that_started_is_waited_for_past_the_wait() {
    let turn = Arc::new(ShellTurn::default());
    let (reply, answer) = sync_channel(1);
    assert!(turn.start());
    let shell = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        reply.send(Some(7)).unwrap();
    });
    assert_eq!(
        wait_for(&answer, Some(&turn), Duration::from_millis(1)),
        Ok(7)
    );
    shell.join().unwrap();
    assert!(!turn.call_off(), "a started turn is never called off");
}
