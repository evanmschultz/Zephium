//! Fork: the applet stage. The shell gives the desktop's applet view the room
//! it asks for: `Whole` takes every page off the stage, `Side` lays the web
//! split tree out beside the applet's strip.

use super::*;
use crate::shell::applet_stage::{
    AppletEdge, AppletPlacement, AppletStage, MAX_SIDE_RATIO, MIN_SIDE_RATIO, MIN_SIDE_WIDTH,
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

#[test]
fn a_side_stage_is_a_two_leaf_split_with_its_divider_in_the_gap() {
    for edge in [AppletEdge::Left, AppletEdge::Right] {
        let regions = AppletStage::Side { edge, ratio: 0.3 }.regions(region(), 8.0);
        let (applet, pages) = (regions.applet.unwrap(), regions.pages.unwrap());
        let divider = regions.divider.expect("a divider stands between the parts");
        assert_eq!(divider.width, 8.0, "{edge:?}");
        assert_eq!((divider.y, divider.height), (region().y, region().height));
        let (first, second) = match edge {
            AppletEdge::Left => (applet, pages),
            AppletEdge::Right => (pages, applet),
        };
        assert_eq!(divider.x, first.x + first.width, "{edge:?}");
        assert_eq!(second.x, divider.x + divider.width, "{edge:?}");
    }
    assert_eq!(AppletStage::None.regions(region(), 8.0).divider, None);
    assert_eq!(AppletStage::Whole.regions(region(), 8.0).divider, None);
}

#[test]
fn a_pointer_on_the_divider_names_the_applet_share() {
    for (edge, right) in [(AppletEdge::Left, false), (AppletEdge::Right, true)] {
        let placement = AppletStage::Side { edge, ratio: 0.3 }
            .placement(region(), 8.0)
            .unwrap();
        assert_eq!(placement.right, right);
        let divider = placement.divider.unwrap();
        let middle = divider.x + divider.width / 2.0;
        assert!((placement.ratio_at(middle) - 0.3).abs() < 1e-9, "{edge:?}");
        // Dragged toward the applet's own edge, it narrows.
        let toward = if right { 100.0 } else { -100.0 };
        assert!(placement.ratio_at(middle + toward) < 0.3, "{edge:?}");
        // Far past either end, the share is held between its bounds.
        assert_eq!(
            placement.ratio_at(-10_000.0),
            if right {
                MAX_SIDE_RATIO
            } else {
                MIN_SIDE_RATIO
            }
        );
        assert_eq!(
            placement.ratio_at(10_000.0),
            if right {
                MIN_SIDE_RATIO
            } else {
                MAX_SIDE_RATIO
            }
        );
        assert_eq!(
            placement.ratio_at(f64::NAN),
            0.5,
            "not a number is the middle"
        );
    }
    assert_eq!(AppletStage::Whole.placement(region(), 8.0), None);
    let narrow = Rect::new(0.0, 0.0, MIN_SIDE_WIDTH * 2.0, 400.0);
    let side = AppletStage::Side {
        edge: AppletEdge::Left,
        ratio: 0.5,
    };
    let fallback = side
        .placement(narrow, 8.0)
        .expect("a narrow region still places the applet");
    assert_eq!(
        fallback.applet, narrow,
        "no room to stand beside: it takes all"
    );
    assert_eq!(fallback.divider, None);
    assert_eq!(fallback.share, 1.0);
}

#[test]
fn the_shown_share_is_the_strip_not_the_kept_ratio() {
    // 600 points to share: a kept 0.2 is held to 240 points, 40% shown.
    let tight = Rect::new(0.0, 0.0, 608.0, 400.0);
    let placement = AppletStage::Side {
        edge: AppletEdge::Right,
        ratio: 0.2,
    }
    .placement(tight, 8.0)
    .unwrap();
    assert_eq!(placement.ratio, 0.2);
    assert!((placement.share - 0.4).abs() < 1e-9, "{}", placement.share);
}

fn watched(shell: &mut Shell) -> Arc<Mutex<Vec<Option<AppletPlacement>>>> {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let ear = heard.clone();
    shell.handle(Command::applet_place_watch(move |placement| {
        ear.lock().unwrap().push(placement);
    }));
    heard
}

#[test]
fn the_desktop_hears_where_the_applet_beside_the_pages_stands_once_per_change() {
    let (mut shell, engine, screen) = setup();
    shell.handle(Command::Bootstrap);
    let first = active_id(&screen);
    navigate_and_commit(&mut shell, first, "example.com");
    let full = last_region(&engine).expect("the page has a place");
    let gap = shell.windows.focused().unwrap().metrics.gap;
    let heard = watched(&mut shell);
    assert!(
        heard.lock().unwrap().is_empty(),
        "nothing stands beside yet"
    );

    shell.handle(Command::applet_stage_side(true, 0.4, false));
    let want = AppletStage::Side {
        edge: AppletEdge::Right,
        ratio: 0.4,
    }
    .placement(full, gap);
    assert!(want.is_some());
    assert_eq!(*heard.lock().unwrap(), vec![want]);
    assert_eq!(
        last_region(&engine),
        want.map(|_| {
            AppletStage::Side {
                edge: AppletEdge::Right,
                ratio: 0.4,
            }
            .regions(full, gap)
            .pages
            .unwrap()
        })
    );

    // A layout that moves nothing says nothing.
    let _ = shell.relayout();
    assert_eq!(heard.lock().unwrap().len(), 1);

    // The window narrows: the applet moves with it.
    shell.handle(Command::SetWindowSize(Size::new(1000.0, 800.0)));
    assert_eq!(heard.lock().unwrap().len(), 2);
    let moved = heard.lock().unwrap()[1].unwrap();
    assert!(moved.region.width < full.width);

    shell.handle(Command::applet_stage_whole());
    assert_eq!(heard.lock().unwrap().last().copied(), Some(None));
    shell.handle(Command::applet_stage_none(false));
    assert_eq!(heard.lock().unwrap().len(), 3);
}

#[test]
fn a_chrome_overlay_takes_the_applet_beside_the_pages_off_the_stage_until_it_closes() {
    let (mut shell, _engine, screen) = setup();
    shell.handle(Command::Bootstrap);
    let first = active_id(&screen);
    navigate_and_commit(&mut shell, first, "example.com");
    let heard = watched(&mut shell);
    shell.handle(Command::applet_stage_side(false, 0.3, false));
    let before = heard.lock().unwrap().last().copied().flatten();
    assert!(before.is_some());
    shell.handle(Command::SetChromeModal(true));
    assert_eq!(
        heard.lock().unwrap().last().copied(),
        Some(None),
        "no native view stays over a chrome overlay"
    );
    shell.handle(Command::SetChromeModal(false));
    assert_eq!(heard.lock().unwrap().last().copied().flatten(), before);
}

#[test]
fn a_narrow_window_gives_the_applet_beside_the_pages_the_whole_region_and_back() {
    let (mut shell, _engine, screen) = setup();
    shell.handle(Command::Bootstrap);
    let first = active_id(&screen);
    navigate_and_commit(&mut shell, first, "example.com");
    let heard = watched(&mut shell);
    shell.handle(Command::applet_stage_side(true, 0.4, false));
    let wide = heard.lock().unwrap().last().copied().flatten().unwrap();
    assert!(wide.divider.is_some());

    // Too narrow for both parts: the applet takes the whole region, with no
    // divider, and the desktop still hears where it stands.
    shell.handle(Command::SetWindowSize(Size::new(
        MIN_SIDE_WIDTH * 2.0,
        600.0,
    )));
    let narrow = heard
        .lock()
        .unwrap()
        .last()
        .copied()
        .flatten()
        .expect("the narrow applet still has a place");
    assert_eq!(narrow.divider, None);
    assert_eq!(narrow.applet, narrow.region);
    assert!(narrow.right);

    // Wide again: the strip and its divider come back at the kept share.
    shell.handle(Command::SetWindowSize(Size::new(1400.0, 800.0)));
    let back = heard.lock().unwrap().last().copied().flatten().unwrap();
    assert!(back.divider.is_some());
    assert_eq!(back.ratio, 0.4);
}

/// A chrome that shows every page at once and keeps each frame it is given.
#[derive(Default)]
struct FrameChrome(Mutex<Vec<ChromeFrame>>);

impl GeometryChrome for FrameChrome {
    fn position(&self, frame: ChromeFrame) -> bool {
        self.0.lock().unwrap().push(frame);
        true
    }
}

impl PresentationChrome for FrameChrome {
    fn restore_browser_chrome(
        &self,
        _revision: u64,
        _items: ItemsState,
        _done: ChromePresentationCallback,
    ) -> ChromePresentationDispatch {
        ChromePresentationDispatch::Applied
    }

    fn apply_tab_for_presentation(
        &self,
        _presentation: ChromePresentation,
        _done: ChromePresentationCallback,
    ) -> ChromePresentationDispatch {
        ChromePresentationDispatch::Applied
    }
}

#[test]
fn beside_an_applet_the_chrome_fills_the_window_and_the_pages_stay_on_the_stage() {
    let engine = Arc::new(FakeEngine::default());
    let chrome = Arc::new(FrameChrome::default());
    let screen: Screen = Arc::new(Mutex::new(ItemsState {
        projection_revision: String::new(),
        profile: None,
        spaces: Vec::new(),
        active_space_id: None,
        nodes: Vec::new(),
        tabs: Vec::new(),
        active: None,
        split_group: None,
    }));
    let sink = screen.clone();
    let mut shell = Shell::new_with_failure(
        engine.clone(),
        Arc::new(FakeStore::default()),
        Arc::new(ImmediateAllowAllCompiler),
        Box::new(|_| {}),
        chrome.clone(),
        Box::new(move |p| apply_projection(&mut sink.lock().unwrap(), p)),
    );
    shell.disable_native_notification_source_for_test();
    shell.handle(Command::SetWindowSize(Size::new(1200.0, 800.0)));
    shell.handle(Command::Bootstrap);
    let first = active_id(&screen);
    navigate_and_commit(&mut shell, first, "example.com");
    let last = || chrome.0.lock().unwrap().last().copied();
    assert!(
        last().is_some_and(|frame| !frame.fill_width),
        "with no applet the chrome is the column"
    );
    shell.handle(Command::applet_stage_side(false, 0.3, false));
    assert!(last().is_some_and(|frame| frame.fill_width));
    assert!(shell
        .visible_tree()
        .is_some_and(|tree| tree.contains(first)));
    shell.handle(Command::applet_stage_none(false));
    assert!(last().is_some_and(|frame| !frame.fill_width));
}

#[test]
fn the_page_beside_an_applet_takes_the_keyboard_without_a_new_layout() {
    let (mut shell, engine, screen) = setup();
    shell.handle(Command::Bootstrap);
    let first = active_id(&screen);
    navigate_and_commit(&mut shell, first, "example.com");
    shell.handle(Command::applet_stage_side(false, 0.3, false));
    let layouts = engine.layout_regions.lock().unwrap().len();
    shell.handle(Command::applet_stage_side(false, 0.3, true));
    assert_eq!(engine.layout_regions.lock().unwrap().len(), layouts);
    assert_eq!(focus_calls(&engine), vec![format!("focus {first}")]);
}
