//! Fork: the applet stage. The shell gives the desktop's applet view the room
//! it asks for: `Whole` takes every page off the stage, `Side` lays the web
//! split tree out beside the applet's strip.

use super::*;
use crate::shell::applet_stage::{
    AppletEdge, AppletStage, MAX_SIDE_RATIO, MIN_SIDE_RATIO, MIN_SIDE_WIDTH,
};

fn last_region(engine: &FakeEngine) -> Option<Rect> {
    engine
        .layout_regions
        .lock()
        .unwrap()
        .last()
        .copied()
        .flatten()
}

fn stage(shell: &mut Shell, stage: AppletStage) {
    shell.handle(Command::AppletStageSet {
        stage,
        focus_page: false,
    });
}

fn focus_calls(engine: &FakeEngine) -> Vec<String> {
    engine
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|call| call.starts_with("focus "))
        .cloned()
        .collect()
}

fn region() -> Rect {
    Rect::new(100.0, 10.0, 1000.0, 700.0)
}

#[test]
fn no_stage_leaves_the_content_region_to_pages() {
    let regions = AppletStage::None.regions(region(), 8.0);
    assert_eq!(regions.pages, Some(region()));
    assert_eq!(regions.applet, None);
}

#[test]
fn the_whole_stage_gives_the_applet_everything() {
    let regions = AppletStage::Whole.regions(region(), 8.0);
    assert_eq!(regions.pages, None);
    assert_eq!(regions.applet, Some(region()));
    assert!(AppletStage::Whole.hides_pages());
    assert!(!AppletStage::None.hides_pages());
    assert!(!AppletStage::Side {
        edge: AppletEdge::Left,
        ratio: 0.5
    }
    .hides_pages());
}

#[test]
fn a_side_stage_splits_the_region_at_either_edge() {
    // (edge, ratio, applet rect, pages rect) in a 1000 wide region with an
    // 8 point gap: 992 points to share.
    let cases = [
        (
            AppletEdge::Left,
            0.5,
            Rect::new(100.0, 10.0, 496.0, 700.0),
            Rect::new(604.0, 10.0, 496.0, 700.0),
        ),
        (
            AppletEdge::Right,
            0.5,
            Rect::new(604.0, 10.0, 496.0, 700.0),
            Rect::new(100.0, 10.0, 496.0, 700.0),
        ),
        (
            AppletEdge::Left,
            0.25,
            Rect::new(100.0, 10.0, 248.0, 700.0),
            Rect::new(356.0, 10.0, 744.0, 700.0),
        ),
        (
            AppletEdge::Right,
            0.25,
            Rect::new(852.0, 10.0, 248.0, 700.0),
            Rect::new(100.0, 10.0, 744.0, 700.0),
        ),
    ];
    for (edge, ratio, applet, pages) in cases {
        let regions = AppletStage::Side { edge, ratio }.regions(region(), 8.0);
        assert_eq!(regions.applet, Some(applet), "{edge:?} {ratio}");
        assert_eq!(regions.pages, Some(pages), "{edge:?} {ratio}");
    }
}

#[test]
fn a_side_ratio_is_held_between_its_bounds_and_each_part_keeps_room() {
    let wide = Rect::new(0.0, 0.0, 2000.0, 700.0);
    let share = |ratio: f64| {
        AppletStage::Side {
            edge: AppletEdge::Left,
            ratio,
        }
        .regions(wide, 8.0)
        .applet
        .unwrap()
        .width
    };
    assert_eq!(share(0.0), 1992.0 * MIN_SIDE_RATIO);
    assert_eq!(share(1.0), 1992.0 * MAX_SIDE_RATIO);
    assert_eq!(share(f64::NAN), 996.0, "not a number is the middle");
    assert_eq!(share(f64::INFINITY), 996.0);

    // In a region where the bounded share would leave either part too
    // narrow, the narrow part keeps its least width.
    let narrow = Rect::new(0.0, 0.0, 600.0, 400.0);
    let left = AppletStage::Side {
        edge: AppletEdge::Left,
        ratio: 0.2,
    }
    .regions(narrow, 8.0);
    assert_eq!(left.applet.unwrap().width, MIN_SIDE_WIDTH);
    assert_eq!(left.pages.unwrap().width, 592.0 - MIN_SIDE_WIDTH);
    let right = AppletStage::Side {
        edge: AppletEdge::Right,
        ratio: 0.8,
    }
    .regions(narrow, 8.0);
    assert_eq!(right.pages.unwrap().width, MIN_SIDE_WIDTH);
}

#[test]
fn a_region_too_narrow_to_share_goes_to_the_applet() {
    let narrow = Rect::new(0.0, 0.0, MIN_SIDE_WIDTH * 2.0, 400.0);
    let regions = AppletStage::Side {
        edge: AppletEdge::Right,
        ratio: 0.5,
    }
    .regions(narrow, 8.0);
    assert_eq!(regions.pages, None);
    assert_eq!(regions.applet, Some(narrow));
}

#[test]
fn the_whole_stage_hides_every_page_view_and_keeps_its_page() {
    let (mut shell, engine, screen) = setup();
    shell.handle(Command::Bootstrap);
    let first = active_id(&screen);
    navigate_and_commit(&mut shell, first, "example.com");
    assert_eq!(engine.last_layout(), vec![first.to_string()]);

    stage(&mut shell, AppletStage::Whole);
    assert_eq!(engine.last_layout(), Vec::<String>::new());
    assert_eq!(last_region(&engine), None, "no page view has a place");
    assert_eq!(shell.visible_tree(), None);
    assert_eq!(shell.content_region(), Rect::default());
    assert!(
        shell.items.tab(first).is_some_and(TabState::has_view),
        "the page stays alive behind the applet"
    );

    stage(&mut shell, AppletStage::None);
    assert_eq!(engine.last_layout(), vec![first.to_string()]);
    assert!(last_region(&engine).is_some());
    assert_eq!(shell.visible_tree(), Some(Pane::Leaf(first)));
}

#[test]
fn the_whole_stage_hides_both_panes_of_a_split() {
    let (mut shell, engine, screen) = setup();
    shell.handle(Command::Bootstrap);
    let first = active_id(&screen);
    navigate_and_commit(&mut shell, first, "example.com");
    shell.handle(Command::Open);
    let second = active_id(&screen);
    navigate_and_commit(&mut shell, second, "github.com");
    shell.handle(Command::SplitWith {
        other: first,
        axis: Axis::Row,
    });
    assert_eq!(engine.last_layout().len(), 2);

    stage(&mut shell, AppletStage::Whole);
    assert_eq!(engine.last_layout(), Vec::<String>::new());
    // A tab opened while the applet holds the window stays off the stage.
    shell.handle(Command::Activate(first));
    assert_eq!(engine.last_layout(), Vec::<String>::new());

    stage(&mut shell, AppletStage::None);
    assert_eq!(engine.last_layout().len(), 2, "the split comes back whole");
}

#[test]
fn a_side_stage_lays_the_web_split_out_in_the_rest() {
    let (mut shell, engine, screen) = setup();
    shell.handle(Command::Bootstrap);
    let first = active_id(&screen);
    navigate_and_commit(&mut shell, first, "example.com");
    let full = last_region(&engine).expect("the page has a place");
    let gap = shell.windows.focused().unwrap().metrics.gap;

    let side = AppletStage::Side {
        edge: AppletEdge::Left,
        ratio: 0.3,
    };
    stage(&mut shell, side);
    let want = side.regions(full, gap);
    assert_eq!(last_region(&engine), want.pages);
    assert_eq!(shell.content_region(), want.pages.unwrap());
    assert_eq!(engine.last_layout(), vec![first.to_string()]);
    let pages = want.pages.unwrap();
    let applet = want.applet.unwrap();
    assert_eq!(pages.x, full.x + applet.width + gap);
    assert_eq!(pages.x + pages.width, full.x + full.width);

    stage(&mut shell, AppletStage::None);
    assert_eq!(last_region(&engine), Some(full));
}

#[test]
fn the_same_stage_again_lays_nothing_out() {
    let (mut shell, engine, screen) = setup();
    shell.handle(Command::Bootstrap);
    let first = active_id(&screen);
    navigate_and_commit(&mut shell, first, "example.com");
    stage(&mut shell, AppletStage::Whole);
    let layouts = engine.layout_regions.lock().unwrap().len();
    stage(&mut shell, AppletStage::Whole);
    assert_eq!(engine.layout_regions.lock().unwrap().len(), layouts);
    // A ratio that is not a number is kept as the middle, not refused.
    stage(
        &mut shell,
        AppletStage::Side {
            edge: AppletEdge::Right,
            ratio: f64::NAN,
        },
    );
    assert_eq!(
        shell.applet_stage,
        AppletStage::Side {
            edge: AppletEdge::Right,
            ratio: 0.5
        }
    );
}

#[test]
fn the_desktop_can_ask_for_a_stage_without_naming_its_type() {
    assert!(matches!(
        Command::applet_stage_whole(),
        Command::AppletStageSet {
            stage: AppletStage::Whole,
            focus_page: false
        }
    ));
    assert!(matches!(
        Command::applet_stage_none(true),
        Command::AppletStageSet {
            stage: AppletStage::None,
            focus_page: true
        }
    ));
}

#[test]
fn leaving_for_a_page_gives_it_the_keyboard_after_it_shows_again() {
    let (mut shell, engine, screen) = setup();
    shell.handle(Command::Bootstrap);
    let first = active_id(&screen);
    navigate_and_commit(&mut shell, first, "example.com");
    shell.handle(Command::applet_stage_whole());
    assert!(focus_calls(&engine).is_empty());

    shell.handle(Command::applet_stage_none(true));
    assert_eq!(focus_calls(&engine), vec![format!("focus {first}")]);
    let calls = engine.calls.lock().unwrap().clone();
    let shown = calls
        .iter()
        .rposition(|call| call.starts_with("layout@") && call.ends_with(&first.to_string()))
        .expect("the page is laid out again");
    let focused = calls
        .iter()
        .rposition(|call| call.starts_with("focus "))
        .unwrap();
    assert!(shown < focused, "the layout comes before the focus");

    // Leaving for the chrome leaves the keyboard where the desktop puts it.
    shell.handle(Command::applet_stage_whole());
    shell.handle(Command::applet_stage_none(false));
    assert_eq!(focus_calls(&engine).len(), 1);
}
