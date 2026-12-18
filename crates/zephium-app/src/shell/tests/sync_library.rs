use super::*;
use crate::sync_library::{
    SyncLibraryApplied, SyncLibraryEdit, SyncLibraryRequest, SyncLibrarySnapshot, SyncSection,
};
use crate::SpaceCommand;
use zephium_core::spaces::SpaceLook;

fn browsed() -> (Shell, Screen, Arc<FakeStore>) {
    let store = Arc::new(FakeStore::default());
    let (mut shell, _engine, screen) = setup_with(store.clone());
    shell.handle(Command::Bootstrap);
    (shell, screen, store)
}

fn read(shell: &mut Shell) -> SyncLibrarySnapshot {
    let (reply, answer) = std::sync::mpsc::sync_channel(1);
    shell.handle(Command::SyncLibrary(Box::new(SyncLibraryRequest::Read {
        reply,
    })));
    answer.recv().unwrap().expect("a shared profile")
}

fn apply(shell: &mut Shell, edits: Vec<SyncLibraryEdit>) -> SyncLibraryApplied {
    let (reply, answer) = std::sync::mpsc::sync_channel(1);
    shell.handle(Command::SyncLibrary(Box::new(SyncLibraryRequest::Apply {
        decide: Arc::new(move |_| edits.clone()),
        reply,
    })));
    answer.recv().unwrap().expect("a shared profile")
}

fn current(shell: &Shell) -> SpaceId {
    shell.windows.focused().unwrap().space
}

fn add(id: ItemId, space: SpaceId, section: SyncSection, url: &str) -> SyncLibraryEdit {
    SyncLibraryEdit::AddTab {
        id,
        space,
        section,
        url: url.into(),
        title: "Kept".into(),
        before: None,
    }
}

fn applied(applied: usize, failed: usize) -> SyncLibraryApplied {
    SyncLibraryApplied { applied, failed }
}

#[test]
fn nothing_is_offered_before_the_first_window() {
    let store = Arc::new(FakeStore::default());
    let (mut shell, _engine, _screen) = setup_with(store);
    let (reply, answer) = std::sync::mpsc::sync_channel(1);
    shell.handle(Command::SyncLibrary(Box::new(SyncLibraryRequest::Read {
        reply,
    })));
    assert_eq!(answer.recv().unwrap(), None);
}

#[test]
fn a_read_lists_the_shared_spaces_with_their_tabs_in_order() {
    let (mut shell, screen, _store) = browsed();
    let home = current(&shell);
    let front = active_id(&screen);
    navigate_and_commit(&mut shell, front, "home.example");
    let kept = ItemId::generate();
    let pinned = ItemId::generate();
    assert_eq!(
        apply(
            &mut shell,
            vec![
                add(kept, home, SyncSection::Essentials, "https://mail.example/"),
                add(pinned, home, SyncSection::Pinned, "https://wiki.example/"),
            ]
        ),
        applied(2, 0)
    );
    let snapshot = read(&mut shell);
    assert_eq!(snapshot.spaces.len(), 1);
    let space = &snapshot.spaces[0];
    assert_eq!(space.id, home);
    assert!(space.shown && !space.shown_elsewhere);
    assert_eq!(space.essentials[0].id, kept);
    assert_eq!(space.essentials[0].url, "https://mail.example/");
    assert!(!space.essentials[0].active);
    assert_eq!(space.pinned[0].id, pinned);
    assert_eq!(space.open.len(), 1);
    assert_eq!(space.open[0].id, front);
    assert!(space.open[0].active && space.open[0].shown);
}

#[test]
fn a_device_adds_to_a_space_that_is_not_in_front_with_its_own_ids() {
    let (mut shell, screen, store) = browsed();
    let home = current(&shell);
    let front = active_id(&screen);
    let made = SpaceId::generate();
    let essential = ItemId::generate();
    let outcome = apply(
        &mut shell,
        vec![
            SyncLibraryEdit::CreateSpace {
                id: made,
                name: "Play".into(),
                look: SpaceLook::default(),
            },
            add(
                essential,
                made,
                SyncSection::Essentials,
                "https://game.example/",
            ),
        ],
    );
    assert_eq!(outcome, applied(2, 0));
    assert_eq!(current(&shell), home, "the window stays where it was");
    assert_eq!(active_id(&screen), front);
    assert_eq!(shell.spaces.get(made).unwrap().name, "Play");
    let item = shell.items.get(essential).expect("the device's id is kept");
    assert_eq!(item.placement, Placement::Favorites { space: made });
    assert!(!shell.items.tab(essential).unwrap().has_view(), "unloaded");
    assert!(last(&screen)
        .spaces
        .iter()
        .any(|space| space.id == made.to_string()));
    shell.handle(Command::Persist);
    assert!(
        store.saved.lock().unwrap().is_some(),
        "the next save keeps it"
    );

    // The same edit again adds nothing twice.
    let again = apply(
        &mut shell,
        vec![add(
            essential,
            made,
            SyncSection::Essentials,
            "https://game.example/",
        )],
    );
    assert_eq!(again, applied(0, 1));
    assert_eq!(read(&mut shell).spaces[1].essentials.len(), 1);
}

#[test]
fn a_device_never_fills_the_last_tab_places() {
    use crate::sync_library::SYNC_TAB_HEADROOM;
    use zephium_core::session::MAX_SESSION_ITEMS;
    let (mut shell, _screen, _store) = browsed();
    let space = current(&shell);
    let today = Placement::Space {
        space,
        section: SpaceSection::Today,
    };
    let room = MAX_SESSION_ITEMS - SYNC_TAB_HEADROOM - 1 - shell.held_items();
    for value in 0..room {
        assert!(shell
            .items
            .insert_tab(ItemId::from(100_000 + value as u128), today));
    }
    let last = apply(
        &mut shell,
        vec![add(
            ItemId::generate(),
            space,
            SyncSection::Open,
            "https://last.example/",
        )],
    );
    assert_eq!(last, applied(1, 0), "up to the owner's room");
    let over = apply(
        &mut shell,
        vec![add(
            ItemId::generate(),
            space,
            SyncSection::Essentials,
            "https://over.example/",
        )],
    );
    assert_eq!(over, applied(0, 1));
    assert_eq!(shell.held_items(), MAX_SESSION_ITEMS - SYNC_TAB_HEADROOM);
    assert!(
        shell.items.insert_tab(ItemId::generate(), today),
        "the owner still opens tabs"
    );
}

#[test]
fn moving_an_essential_to_open_tabs_closes_nothing() {
    let (mut shell, _screen, _store) = browsed();
    let home = current(&shell);
    let kept = ItemId::generate();
    apply(
        &mut shell,
        vec![add(
            kept,
            home,
            SyncSection::Essentials,
            "https://mail.example/",
        )],
    );
    let moved = apply(
        &mut shell,
        vec![SyncLibraryEdit::MoveTab {
            id: kept,
            space: home,
            section: SyncSection::Open,
            before: None,
        }],
    );
    assert_eq!(moved, applied(1, 0));
    let space = &read(&mut shell).spaces[0];
    assert!(space.essentials.is_empty());
    assert!(space.open.iter().any(|tab| tab.id == kept));
}

#[test]
fn a_removed_essential_is_gone_and_others_stay() {
    let (mut shell, screen, _store) = browsed();
    let home = current(&shell);
    let front = active_id(&screen);
    navigate_and_commit(&mut shell, front, "home.example");
    let (kept, other) = (ItemId::generate(), ItemId::generate());
    apply(
        &mut shell,
        vec![
            add(kept, home, SyncSection::Essentials, "https://mail.example/"),
            add(
                other,
                home,
                SyncSection::Essentials,
                "https://chat.example/",
            ),
        ],
    );
    assert_eq!(
        apply(&mut shell, vec![SyncLibraryEdit::RemoveTab(kept)]),
        applied(1, 0)
    );
    assert!(shell.items.get(kept).is_none());
    assert!(shell.items.get(other).is_some());
    assert_eq!(active_id(&screen), front, "the page in front stays");
    assert_eq!(
        apply(&mut shell, vec![SyncLibraryEdit::RemoveTab(kept)]),
        applied(0, 1),
        "already gone"
    );
}

#[test]
fn deleting_the_space_in_front_shows_another_and_the_last_space_stays() {
    let (mut shell, _screen, _store) = browsed();
    let home = current(&shell);
    let made = SpaceId::generate();
    let essential = ItemId::generate();
    apply(
        &mut shell,
        vec![
            SyncLibraryEdit::CreateSpace {
                id: made,
                name: "Play".into(),
                look: SpaceLook::default(),
            },
            add(
                essential,
                made,
                SyncSection::Essentials,
                "https://game.example/",
            ),
        ],
    );
    let switched = shell.handle_operation(Command::Space(Box::new(SpaceCommand::Switch(made))));
    assert_ne!(switched.outcome, OperationOutcome::Rejected);
    assert_eq!(current(&shell), made);
    assert_eq!(
        apply(&mut shell, vec![SyncLibraryEdit::DeleteSpace(made)]),
        applied(1, 0)
    );
    assert_eq!(current(&shell), home);
    assert!(shell.spaces.get(made).is_none());
    assert!(shell.items.get(essential).is_none());
    assert_eq!(
        apply(&mut shell, vec![SyncLibraryEdit::DeleteSpace(home)]),
        applied(0, 1),
        "a profile keeps one space"
    );
}

#[test]
fn spaces_are_renamed_and_ordered_as_sent() {
    let (mut shell, _screen, _store) = browsed();
    let home = current(&shell);
    let made = SpaceId::generate();
    apply(
        &mut shell,
        vec![SyncLibraryEdit::CreateSpace {
            id: made,
            name: "Play".into(),
            look: SpaceLook::default(),
        }],
    );
    let outcome = apply(
        &mut shell,
        vec![
            SyncLibraryEdit::UpdateSpace {
                id: home,
                name: "Work".into(),
                look: SpaceLook::default(),
            },
            SyncLibraryEdit::OrderSpaces(vec![made, home]),
        ],
    );
    assert_eq!(outcome, applied(2, 0));
    let snapshot = read(&mut shell);
    let names: Vec<&str> = snapshot
        .spaces
        .iter()
        .map(|space| space.name.as_str())
        .collect();
    assert_eq!(names, ["Play", "Work"]);
}

#[test]
fn another_profile_is_never_read_or_changed() {
    let (mut shell, _screen, _store) = browsed();
    let home = current(&shell);
    let shared = read(&mut shell).profile;
    let other = add_inactive_named_profile(&mut shell, u128::MAX - 8);
    let theirs = shell.spaces.first_for(other).unwrap();
    let snapshot = read(&mut shell);
    assert_eq!(snapshot.profile, shared, "the oldest profile stays shared");
    assert!(snapshot.spaces.iter().all(|space| space.id != theirs));
    let outcome = apply(
        &mut shell,
        vec![
            add(
                ItemId::generate(),
                theirs,
                SyncSection::Essentials,
                "https://x.example/",
            ),
            SyncLibraryEdit::UpdateSpace {
                id: theirs,
                name: "Mine".into(),
                look: SpaceLook::default(),
            },
            SyncLibraryEdit::OrderSpaces(vec![theirs, home]),
        ],
    );
    assert_eq!(outcome, applied(0, 3));
    assert_eq!(shell.spaces.get(theirs).unwrap().name, "Deletable");
}
