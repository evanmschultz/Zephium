use super::*;

/// A fixed valid id: ULID text from a small number.
pub(crate) fn id(n: u32) -> String {
    format!("01J{n:023}")
}

fn item(n: u32, url: &str) -> LibItem {
    LibItem {
        id: id(n),
        url: url.into(),
        title: format!("Title {n}"),
        folder: None,
    }
}

fn space(n: u32, name: &str, essentials: Vec<LibItem>, pinned: Vec<LibItem>) -> LibSpace {
    LibSpace {
        id: id(n),
        name: name.into(),
        look: SpaceLook::default(),
        essentials,
        pinned,
    }
}

/// Work (Essentials 11, 12; kept 13) and Home (Essential 21).
pub(crate) fn library() -> Library {
    Library {
        spaces: vec![
            space(
                1,
                "Work",
                vec![
                    item(11, "https://mail.example/"),
                    item(12, "https://docs.example/"),
                ],
                vec![item(13, "https://wiki.example/")],
            ),
            space(2, "Home", vec![item(21, "https://news.example/")], vec![]),
        ],
        ..Library::default()
    }
}

fn names(library: &Library) -> Vec<&str> {
    library
        .spaces
        .iter()
        .map(|space| space.name.as_str())
        .collect()
}

fn urls(list: &[LibItem]) -> Vec<&str> {
    list.iter().map(|item| item.url.as_str()).collect()
}

fn add(n: u32, space: u32, section: Section, url: &str) -> Op {
    Op::ItemAdd {
        id: id(n),
        space: id(space),
        section,
        url: url.into(),
        title: "T".into(),
        before: None,
        folder: None,
    }
}

fn run(library: &mut Library, op: &Op) -> Outcome {
    let careful = library.settings.careful_deletes;
    apply(library, op, careful, None).outcome
}

#[test]
fn spaces_are_created_renamed_reordered_and_bounded() {
    let mut lib = library();
    let create = Op::SpaceCreate {
        id: id(3),
        name: "Play".into(),
        look: SpaceLook::default(),
        before: Some(id(2)),
    };
    assert_eq!(run(&mut lib, &create), Outcome::Applied);
    assert_eq!(names(&lib), ["Work", "Play", "Home"]);
    assert_eq!(
        run(&mut lib, &create),
        Outcome::Unchanged,
        "a retry adds nothing"
    );

    let rename = |from: &str, to: &str| Op::SpaceUpdate {
        id: id(3),
        name: Some(Change {
            from: from.into(),
            to: to.into(),
        }),
        look: None,
    };
    assert_eq!(run(&mut lib, &rename("Other", "Games")), Outcome::Conflict);
    assert_eq!(
        names(&lib),
        ["Work", "Play", "Home"],
        "a conflict changes nothing"
    );
    assert_eq!(run(&mut lib, &rename("Play", "Games")), Outcome::Applied);
    assert_eq!(run(&mut lib, &rename("Play", "Games")), Outcome::Unchanged);

    let reorder = Op::SpaceReorder {
        id: id(1),
        before: None,
    };
    assert_eq!(run(&mut lib, &reorder), Outcome::Applied);
    assert_eq!(names(&lib), ["Games", "Home", "Work"]);
    assert_eq!(run(&mut lib, &reorder), Outcome::Unchanged);

    while lib.spaces.len() < MAX_LIBRARY_SPACES {
        let n = 100 + u32::try_from(lib.spaces.len()).unwrap();
        lib.spaces.push(space(n, "S", vec![], vec![]));
    }
    let one_more = Op::SpaceCreate {
        id: id(99),
        name: "More".into(),
        look: SpaceLook::default(),
        before: None,
    };
    assert_eq!(run(&mut lib, &one_more), Outcome::Refused);
}

#[test]
fn a_synced_space_delete_removes_everything_in_it_and_records_it() {
    let mut lib = library();
    let mut open = vec![
        OpenTab {
            space: id(1),
            item: item(31, "https://open.example/"),
        },
        OpenTab {
            space: id(2),
            item: item(32, "https://home-open.example/"),
        },
    ];
    let before = lib.clone();
    let applied = apply(
        &mut lib,
        &Op::SpaceDelete { id: id(1) },
        false,
        Some(&mut open),
    );
    assert_eq!(applied.outcome, Outcome::Applied);
    assert_eq!(names(&lib), ["Home"]);
    assert_eq!(open.len(), 1, "the open tab in the space closed too");
    let Some(removed) = applied.removed else {
        panic!("a synced delete is recorded");
    };
    assert_eq!(
        removed,
        Removed::Space {
            space: before.spaces[0].clone(),
            open: vec![item(31, "https://open.example/")],
        }
    );
    // Putting it back restores the space, its items and its open tab.
    for op in removed.restore_ops() {
        assert_eq!(
            apply(&mut lib, &op, false, Some(&mut open)).outcome,
            Outcome::Applied
        );
    }
    assert_eq!(names(&lib), ["Home", "Work"]);
    assert_eq!(lib.spaces[1], before.spaces[0]);
    assert_eq!(open.len(), 2);

    assert_eq!(
        run(&mut lib, &Op::SpaceDelete { id: id(77) }),
        Outcome::Unchanged,
        "already gone"
    );
    lib.spaces.truncate(1);
    assert_eq!(
        run(&mut lib, &Op::SpaceDelete { id: id(2) }),
        Outcome::Refused,
        "the last space stays"
    );
}

#[test]
fn the_careful_mode_deletes_only_an_empty_space() {
    let mut lib = library();
    let mut open = vec![OpenTab {
        space: id(2),
        item: item(32, "https://home-open.example/"),
    }];
    let delete = |n| Op::SpaceDelete { id: id(n) };
    assert_eq!(
        apply(&mut lib, &delete(1), true, Some(&mut open)).outcome,
        Outcome::Refused,
        "it holds Essentials"
    );
    lib.spaces[1].essentials.clear();
    assert_eq!(
        apply(&mut lib, &delete(2), true, Some(&mut open)).outcome,
        Outcome::Refused,
        "a tab is open in it"
    );
    open.clear();
    let applied = apply(&mut lib, &delete(2), true, Some(&mut open));
    assert_eq!(applied.outcome, Outcome::Applied);
    assert!(matches!(applied.removed, Some(Removed::Space { .. })));
    assert_eq!(names(&lib), ["Work"]);
}

#[test]
fn removing_an_item_syncs_or_keeps_it_open_in_the_careful_mode() {
    let remove = |n, url: &str| Op::ItemRemove {
        id: id(n),
        expect_url: url.into(),
    };
    // Synced: gone, and recorded.
    let mut lib = library();
    let mut open = Vec::new();
    let applied = apply(
        &mut lib,
        &remove(11, "https://mail.example/"),
        false,
        Some(&mut open),
    );
    assert_eq!(applied.outcome, Outcome::Applied);
    assert_eq!(urls(&lib.spaces[0].essentials), ["https://docs.example/"]);
    assert!(open.is_empty());
    assert_eq!(
        applied.removed,
        Some(Removed::Item {
            space: id(1),
            space_name: "Work".into(),
            section: Section::Essentials,
            item: item(11, "https://mail.example/"),
        })
    );
    // Careful: an unloaded open tab where it was, and nothing to record.
    let mut lib = library();
    let applied = apply(
        &mut lib,
        &remove(13, "https://wiki.example/"),
        true,
        Some(&mut open),
    );
    assert_eq!(applied, Applied::outcome(Outcome::Applied));
    assert!(lib.spaces[0].pinned.is_empty());
    assert_eq!(
        open,
        [OpenTab {
            space: id(1),
            item: item(13, "https://wiki.example/"),
        }]
    );
    // What the sender saw must still be so.
    let mut lib = library();
    assert_eq!(
        run(&mut lib, &remove(12, "https://other.example/")),
        Outcome::Conflict
    );
    assert_eq!(lib, library());
    assert_eq!(
        run(&mut lib, &remove(77, "https://x.example/")),
        Outcome::Unchanged
    );
}

#[test]
fn additions_land_once_and_in_the_first_space_when_theirs_is_gone() {
    let mut lib = library();
    let essential = add(40, 2, Section::Essentials, "https://new.example/");
    assert_eq!(run(&mut lib, &essential), Outcome::Applied);
    assert_eq!(run(&mut lib, &essential), Outcome::Unchanged, "same id");
    let same_url = add(41, 2, Section::Essentials, "https://new.example/");
    assert_eq!(run(&mut lib, &same_url), Outcome::Unchanged, "same address");
    assert_eq!(
        urls(&lib.spaces[1].essentials),
        ["https://news.example/", "https://new.example/"]
    );
    let orphan = add(42, 77, Section::Pinned, "https://orphan.example/");
    assert_eq!(run(&mut lib, &orphan), Outcome::Applied);
    assert_eq!(
        urls(&lib.spaces[0].pinned),
        ["https://wiki.example/", "https://orphan.example/"]
    );
    let first = Op::ItemAdd {
        id: id(43),
        space: id(1),
        section: Section::Essentials,
        url: "https://first.example/".into(),
        title: "T".into(),
        before: Some(id(11)),
        folder: None,
    };
    assert_eq!(run(&mut lib, &first), Outcome::Applied);
    assert_eq!(lib.spaces[0].essentials[0].url, "https://first.example/");

    let mut full = Library {
        spaces: vec![space(1, "Work", vec![], vec![])],
        ..Library::default()
    };
    full.spaces[0].pinned = (0..u32::try_from(MAX_LIBRARY_ITEMS).unwrap())
        .map(|n| item(1000 + n, &format!("https://e.example/{n}")))
        .collect();
    assert_eq!(
        run(
            &mut full,
            &add(9, 1, Section::Essentials, "https://x.example/")
        ),
        Outcome::Refused
    );
}

#[test]
fn a_move_applies_only_from_the_space_the_sender_saw() {
    let mut lib = library();
    let mut open = Vec::new();
    let moved = |expect: u32, section: Section| Op::ItemMove {
        id: id(12),
        space: id(2),
        section,
        before: None,
        expect_space: id(expect),
    };
    assert_eq!(
        apply(&mut lib, &moved(2, Section::Pinned), false, Some(&mut open)).outcome,
        Outcome::Conflict
    );
    assert_eq!(lib, library());
    assert_eq!(
        apply(&mut lib, &moved(1, Section::Pinned), false, Some(&mut open)).outcome,
        Outcome::Applied
    );
    assert_eq!(urls(&lib.spaces[1].pinned), ["https://docs.example/"]);
    assert_eq!(
        apply(&mut lib, &moved(2, Section::Pinned), false, Some(&mut open)).outcome,
        Outcome::Unchanged
    );
    // Out to the open tabs: it leaves the library, nothing closes. The
    // devices drop it, so it is recorded, under a new id.
    let unkept = apply(&mut lib, &moved(2, Section::Open), false, Some(&mut open));
    assert_eq!(unkept.outcome, Outcome::Applied);
    let Some(Removed::Item {
        space,
        space_name,
        section,
        item,
    }) = unkept.removed
    else {
        panic!("an unkept page is recorded: {unkept:?}");
    };
    assert_eq!(
        (space, space_name.as_str(), section),
        (id(2), "Home", Section::Pinned)
    );
    assert_eq!(item.url, "https://docs.example/");
    assert_ne!(item.id, id(12));
    assert!(lib.spaces[1].pinned.is_empty());
    assert_eq!(open.len(), 1);
    // In the careful mode the devices keep it open: no record.
    let mut careful = library();
    let kept_open = apply(
        &mut careful,
        &moved(1, Section::Open),
        true,
        Some(&mut Vec::new()),
    );
    assert_eq!(
        (kept_open.outcome, kept_open.removed),
        (Outcome::Applied, None)
    );
    // And back in from the open tabs.
    assert_eq!(
        apply(
            &mut lib,
            &moved(2, Section::Essentials),
            false,
            Some(&mut open)
        )
        .outcome,
        Outcome::Applied
    );
    assert!(open.is_empty());
    assert_eq!(
        run(
            &mut lib,
            &Op::ItemMove {
                id: id(77),
                space: id(1),
                section: Section::Pinned,
                before: None,
                expect_space: id(1),
            }
        ),
        Outcome::Refused,
        "gone"
    );
}

#[test]
fn edits_out_of_bounds_are_refused() {
    let good = add(40, 1, Section::Essentials, "https://a.example/");
    assert!(good.is_valid());
    let cases = [
        (
            "javascript address",
            add(40, 1, Section::Pinned, "javascript:alert(1)"),
        ),
        (
            "file address",
            add(40, 1, Section::Pinned, "file:///etc/passwd"),
        ),
        ("not a made id", {
            let mut op = good.clone();
            if let Op::ItemAdd { id, .. } = &mut op {
                *id = "abc".into();
            }
            op
        }),
        ("control in title", {
            let mut op = good.clone();
            if let Op::ItemAdd { title, .. } = &mut op {
                *title = "a\nb".into();
            }
            op
        }),
        (
            "untrimmed name",
            Op::SpaceCreate {
                id: id(5),
                name: " Work ".into(),
                look: SpaceLook::default(),
                before: None,
            },
        ),
        (
            "empty name",
            Op::SpaceCreate {
                id: id(5),
                name: String::new(),
                look: SpaceLook::default(),
                before: None,
            },
        ),
        (
            "bad colour",
            Op::SpaceCreate {
                id: id(5),
                name: "Work".into(),
                look: SpaceLook {
                    color: 200,
                    ..SpaceLook::default()
                },
                before: None,
            },
        ),
        (
            "update that changes nothing",
            Op::SpaceUpdate {
                id: id(1),
                name: None,
                look: None,
            },
        ),
        ("id with a space", Op::SpaceDelete { id: "a b".into() }),
        ("no record", Op::TrashRestore { entry: 0 }),
    ];
    for (name, op) in cases {
        assert!(!op.is_valid(), "{name}");
    }
}

#[test]
fn a_document_out_of_bounds_is_refused() {
    assert!(library().is_valid());
    let mut twice = library();
    twice.spaces[1]
        .essentials
        .push(item(11, "https://again.example/"));
    assert!(!twice.is_valid(), "an id twice");
    let mut crowded = library();
    crowded.spaces = (0..u32::try_from(MAX_LIBRARY_SPACES).unwrap() + 1)
        .map(|n| space(n, "S", vec![], vec![]))
        .collect();
    assert!(!crowded.is_valid(), "too many spaces");
    let mut long = library();
    long.spaces[0].essentials[0].url = "x".repeat(MAX_URL_BYTES + 1);
    assert!(!long.is_valid(), "address too long");
}

#[test]
fn edits_use_tagged_json() {
    let json = serde_json::to_value(Op::SpaceDelete { id: id(1) }).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"kind": "space_delete", "id": id(1)})
    );
    let op: Op = serde_json::from_value(serde_json::json!({
        "kind": "item_add", "id": id(4), "space": id(1), "section": "essentials",
        "url": "https://a.example/", "title": "A"
    }))
    .unwrap();
    assert_eq!(
        op,
        Op::ItemAdd {
            id: id(4),
            space: id(1),
            section: Section::Essentials,
            url: "https://a.example/".into(),
            title: "A".into(),
            before: None,
            folder: None,
        }
    );
}

// The phone's copy.

fn phone() -> PhoneLibrary {
    PhoneLibrary {
        mac_id: Some("mac_1".into()),
        version: Some("v1".into()),
        confirmed: library(),
        queue: Vec::new(),
    }
}

fn answered(phone: &PhoneLibrary, outcome: Outcome) -> Vec<OpResult> {
    phone
        .queue
        .iter()
        .map(|queued| OpResult {
            id: queued.id.clone(),
            outcome,
        })
        .collect()
}

#[test]
fn an_edit_shows_at_once_and_leaves_the_queue_when_confirmed() {
    let mut phone = phone();
    let essential = add(40, 2, Section::Essentials, "https://new.example/");
    assert_eq!(phone.edit(essential.clone()), Ok(Outcome::Applied));
    assert_eq!(phone.queue.len(), 1);
    assert_eq!(phone.view().spaces[1].essentials.len(), 2, "shown at once");
    assert_eq!(phone.confirmed, library(), "the Mac's copy is untouched");
    assert_eq!(phone.edit(essential), Ok(Outcome::Unchanged), "nothing new");
    assert_eq!(phone.queue.len(), 1, "a no-op is not queued");

    // The Mac took it and sends its document with it.
    let mut mac = library();
    run(
        &mut mac,
        &add(40, 2, Section::Essentials, "https://new.example/"),
    );
    let results = answered(&phone, Outcome::Applied);
    let report = phone.merge("v2".into(), Some(mac.clone()), &results);
    assert!(phone.queue.is_empty());
    assert_eq!(phone.view(), mac);
    assert_eq!(phone.version.as_deref(), Some("v2"));
    assert!(!report.changed, "what the phone shows was already so");
    assert!(report.removed.is_empty() && report.declined.is_empty());
}

#[test]
fn a_conflict_shows_the_macs_value_and_is_reported() {
    let mut phone = phone();
    let rename = Op::SpaceUpdate {
        id: id(1),
        name: Some(Change {
            from: "Work".into(),
            to: "Job".into(),
        }),
        look: None,
    };
    assert_eq!(phone.edit(rename), Ok(Outcome::Applied));
    assert_eq!(names(&phone.view()), ["Job", "Home"]);
    // Another device renamed it first.
    let mut mac = library();
    mac.spaces[0].name = "Office".into();
    let results = answered(&phone, Outcome::Conflict);
    let report = phone.merge("v2".into(), Some(mac), &results);
    assert_eq!(names(&phone.view()), ["Office", "Home"]);
    assert!(report.changed);
    assert_eq!(report.declined.len(), 1);
    assert_eq!(report.declined[0].1, Outcome::Conflict);
    assert!(phone.queue.is_empty());
}

#[test]
fn edits_not_yet_answered_apply_again_on_the_new_document() {
    let mut phone = phone();
    phone
        .edit(add(40, 2, Section::Essentials, "https://new.example/"))
        .unwrap();
    phone
        .edit(add(41, 1, Section::Pinned, "https://later.example/"))
        .unwrap();
    // The Mac answered only the first (a full queue goes in pieces), and
    // deleted Home meanwhile: the queued Essential for Home is not lost.
    let first = vec![OpResult {
        id: phone.queue[0].id.clone(),
        outcome: Outcome::Applied,
    }];
    let mut mac = library();
    run(
        &mut mac,
        &add(40, 2, Section::Essentials, "https://new.example/"),
    );
    mac.spaces.remove(1);
    let report = phone.merge("v2".into(), Some(mac), &first);
    assert_eq!(phone.queue.len(), 1);
    let view = phone.view();
    assert_eq!(
        urls(&view.spaces[0].pinned),
        ["https://wiki.example/", "https://later.example/"]
    );
    assert_eq!(report.removed_spaces.len(), 1);
    assert_eq!(
        report
            .removed
            .iter()
            .map(|removed| removed.item.url.as_str())
            .collect::<Vec<_>>(),
        ["https://news.example/", "https://new.example/"]
    );
    assert!(!report.careful);

    // An Essential queued for a space gone on the Mac shows in the first.
    phone
        .edit(add(42, 2, Section::Essentials, "https://home.example/"))
        .unwrap();
    assert_eq!(
        urls(&phone.view().spaces[0].essentials),
        [
            "https://mail.example/",
            "https://docs.example/",
            "https://home.example/"
        ]
    );
}

#[test]
fn removals_elsewhere_are_reported_and_own_removals_are_not() {
    let mut phone = phone();
    phone
        .edit(Op::ItemRemove {
            id: id(11),
            expect_url: "https://mail.example/".into(),
        })
        .unwrap();
    let mut mac = library();
    mac.settings.careful_deletes = true;
    mac.spaces[0].pinned.clear(); // removed on the Mac
    let report = phone.merge("v2".into(), Some(mac), &[]);
    assert!(report.careful);
    assert_eq!(
        report
            .removed
            .iter()
            .map(|removed| removed.item.id.clone())
            .collect::<Vec<_>>(),
        [id(13)],
        "the phone's own queued removal is not reported"
    );
    assert_eq!(report.removed[0].section, Section::Pinned);
    assert_eq!(report.removed[0].space_name, "Work");

    // A removal the Mac refused comes back.
    let results = answered(&phone, Outcome::Refused);
    let report = phone.merge("v2".into(), None, &results);
    assert!(report.changed);
    assert_eq!(phone.view().spaces[0].essentials.len(), 2);
    assert_eq!(report.declined[0].1, Outcome::Refused);
}

#[test]
fn an_essential_the_mac_closed_under_a_new_id_is_not_removed_elsewhere() {
    let mut phone = phone();
    // Closing an Essential on the Mac only unloads it, under a new id; the
    // pinned tab the Mac closed for good is gone.
    let mut mac = library();
    mac.spaces[0].essentials[0].id = id(19);
    mac.spaces[0].pinned.clear();
    let report = phone.merge("v2".into(), Some(mac), &[]);
    assert_eq!(
        report
            .removed
            .iter()
            .map(|removed| removed.item.id.clone())
            .collect::<Vec<_>>(),
        [id(13)]
    );
}

#[test]
fn edits_naming_an_item_the_mac_reloaded_follow_its_new_id() {
    let mut phone = phone();
    // Sent: a move of the Essential; made meanwhile: a removal of the kept
    // tab. On the Mac both were closed, and so only unloaded, under new ids.
    phone
        .edit(Op::ItemMove {
            id: id(11),
            space: id(2),
            section: Section::Essentials,
            before: None,
            expect_space: id(1),
        })
        .unwrap();
    let sent = answered(&phone, Outcome::Refused);
    phone
        .edit(Op::ItemRemove {
            id: id(13),
            expect_url: "https://wiki.example/".into(),
        })
        .unwrap();
    let mut mac = library();
    mac.spaces[0].essentials[0].id = id(19);
    mac.spaces[0].pinned[0].id = id(18);
    let report = phone.merge("v2".into(), Some(mac.clone()), &sent);
    assert_eq!(
        sorted(report.rebound.clone()),
        [(id(11), id(19)), (id(13), id(18))]
    );
    assert!(report.declined.is_empty(), "{:?}", report.declined);
    assert!(report.removed.is_empty(), "{:?}", report.removed);
    // Both go to the Mac again under the new ids, the older first.
    assert_eq!(phone.queue.len(), 2);
    assert_ne!(phone.queue[0].id, sent[0].id, "a new edit, not a resend");
    assert!(matches!(&phone.queue[0].op, Op::ItemMove { id: moved, .. } if *moved == id(19)));
    assert!(matches!(&phone.queue[1].op, Op::ItemRemove { id: gone, .. } if *gone == id(18)));
    let view = phone.view();
    assert!(view.spaces[1]
        .essentials
        .iter()
        .any(|item| item.id == id(19)));
    assert!(view.spaces[0].pinned.is_empty());

    // An edit the Mac applied is not sent again.
    let applied = answered(&phone, Outcome::Applied);
    let mut later = mac;
    later.spaces[1].essentials[0].id = id(17);
    phone.merge("v3".into(), Some(later), &applied);
    assert!(phone.queue.is_empty());
}

fn sorted(mut pairs: Vec<(String, String)>) -> Vec<(String, String)> {
    pairs.sort();
    pairs
}

#[test]
fn a_restore_puts_kept_tabs_back_in_their_folder() {
    let mut lib = library();
    lib.spaces[0].pinned[0].folder = Some("Reading".into());
    let before = lib.spaces[0].clone();
    let removed = apply(&mut lib, &Op::SpaceDelete { id: id(1) }, false, None)
        .removed
        .unwrap();
    let ops = removed.restore_ops();
    assert!(ops.iter().all(Op::is_valid));
    assert!(ops.iter().any(|op| matches!(
        op,
        Op::ItemAdd { folder: Some(name), .. } if name == "Reading"
    )));
    for op in &ops {
        assert_eq!(run(&mut lib, op), Outcome::Applied);
    }
    assert_eq!(lib.spaces[1], before, "the folder came back with its tab");

    // A folder name out of bounds makes the edit invalid.
    let mut bad = add(40, 1, Section::Pinned, "https://a.example/");
    if let Op::ItemAdd { folder, .. } = &mut bad {
        *folder = Some("x".repeat(MAX_FOLDER_NAME_CHARS + 1));
    }
    assert!(!bad.is_valid());
    if let Op::ItemAdd { folder, .. } = &mut bad {
        *folder = Some(" ".into());
    }
    assert!(!bad.is_valid());
}

#[test]
fn what_the_mac_did_not_take_is_declined_not_removed_elsewhere() {
    let mut phone = phone();
    phone
        .edit(add(40, 2, Section::Essentials, "https://new.example/"))
        .unwrap();
    phone
        .edit(Op::SpaceCreate {
            id: id(3),
            name: "Play".into(),
            look: SpaceLook::default(),
            before: None,
        })
        .unwrap();
    // The Mac's library was full, and so were its spaces.
    let results = answered(&phone, Outcome::Refused);
    let report = phone.merge("v2".into(), Some(library()), &results);
    assert_eq!(report.declined.len(), 2);
    assert!(report.removed.is_empty(), "{:?}", report.removed);
    assert!(report.removed_spaces.is_empty());
    assert_eq!(phone.view(), library());
}

#[test]
fn the_queue_is_bounded_and_another_mac_starts_over() {
    let mut phone = phone();
    assert_eq!(
        phone.edit(add(40, 1, Section::Pinned, "javascript:x")),
        Err(LibraryError::Invalid)
    );
    phone.queue = (0..u32::try_from(MAX_QUEUED_OPS).unwrap())
        .map(|n| QueuedOp {
            id: id(5000 + n),
            op: Op::SetCarefulDeletes {
                careful: n % 2 == 0,
            },
        })
        .collect();
    assert_eq!(
        phone.edit(add(40, 1, Section::Pinned, "https://a.example/")),
        Err(LibraryError::QueueFull)
    );
    assert_eq!(phone.outgoing().len(), MAX_OPS_PER_MESSAGE);

    phone.bind("mac_2");
    assert_eq!(phone.mac_id.as_deref(), Some("mac_2"));
    assert_eq!(phone.version, None);
    assert_eq!(phone.confirmed, Library::default());
    assert_eq!(
        phone.queue.len(),
        MAX_QUEUED_OPS,
        "edits stay for the new Mac"
    );
}

#[test]
fn a_restore_on_the_phone_puts_the_record_back() {
    let mut phone = phone();
    let mut mac = library();
    let removed = apply(
        &mut mac,
        &Op::ItemRemove {
            id: id(21),
            expect_url: "https://news.example/".into(),
        },
        false,
        None,
    )
    .removed
    .unwrap();
    mac.trash.push(TrashEntry {
        id: 7,
        removed_at: 100,
        by: "iPad".into(),
        removed,
    });
    phone.merge("v2".into(), Some(mac), &[]);
    assert!(phone.view().spaces[1].essentials.is_empty());
    assert_eq!(
        phone.edit(Op::TrashRestore { entry: 7 }),
        Ok(Outcome::Applied)
    );
    let view = phone.view();
    assert_eq!(urls(&view.spaces[1].essentials), ["https://news.example/"]);
    assert!(view.trash.is_empty());
    assert_eq!(
        phone.edit(Op::TrashRestore { entry: 8 }),
        Ok(Outcome::Refused)
    );
}

#[test]
fn a_phone_library_round_trips_as_json() {
    let mut phone = phone();
    phone
        .edit(add(40, 2, Section::Essentials, "https://new.example/"))
        .unwrap();
    let text = serde_json::to_string(&phone).unwrap();
    let back: PhoneLibrary = serde_json::from_str(&text).unwrap();
    assert_eq!(back, phone);
    let empty: PhoneLibrary = serde_json::from_str("{}").unwrap();
    assert_eq!(empty, PhoneLibrary::default());
}
