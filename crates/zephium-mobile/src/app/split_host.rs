//! The split's divider and focus mark on an iPad, and the touch that
//! focuses a pane. The panes themselves are page views that
//! `super::pages` places; the math is `crate::split`.
//!
//! The divider is a native view between the page host and the floating
//! button, over the gap between the panes. Its touch target is 44 points
//! wide. A finger, Apple Pencil or a pointer drags it; a hardware keyboard
//! moves it with the arrows once it has the focus, and from anywhere with
//! Shift-Option-Command-Left and Right; VoiceOver adjusts it (swipe up or
//! down) and its label names both panes. The focus mark is a thick ring
//! around the focused pane: a shape, not only a colour. A touch in the
//! other pane focuses it.

use std::cell::RefCell;
use std::ptr::null_mut;

use objc2::encode::{Encode, Encoding};
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject, Sel};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSObjectProtocol, NSString};
use objc2_ui_kit::{UIGestureRecognizer, UIGestureRecognizerDelegate, UIResponder, UIView};
use tauri::AppHandle;

use super::{ops, page_host};
use crate::layout::PageRect;
use crate::split::{self, SplitLayout};

/// `UIGestureRecognizerState` values (UIGestureRecognizer.h).
const STATE_BEGAN: isize = 1;
const STATE_CHANGED: isize = 2;
/// `UIKeyboardHIDUsage` of the arrows, Home and End (UIKeyConstants.h).
const KEY_RIGHT: isize = 0x4F;
const KEY_LEFT: isize = 0x50;
const KEY_HOME: isize = 0x4A;
const KEY_END: isize = 0x4D;
/// The ring around the focused pane, in points, and its inner edge.
const RING: f64 = 3.0;
const RING_EDGE: f64 = 1.0;
/// The grip drawn in the middle of the divider, in points.
const GRIP_WIDTH: f64 = 5.0;
const GRIP_HEIGHT: f64 = 44.0;

/// A `CGColorRef`, as UIColor `CGColor` returns it and CALayer
/// `setBorderColor:` takes it. The colour belongs to its UIColor.
#[repr(transparent)]
#[derive(Clone, Copy)]
struct CgColor(*const std::ffi::c_void);

// SAFETY: a pointer to the opaque `CGColor` struct, as CoreGraphics
// declares `CGColorRef`.
unsafe impl Encode for CgColor {
    const ENCODING: Encoding = Encoding::Pointer(&Encoding::Struct("CGColor", &[]));
}

/// The split as it shows now.
pub(crate) struct Shown {
    pub(crate) layout: SplitLayout,
    /// The focused pane's tab, the tab in front.
    pub(crate) focused: String,
    /// What each pane shows, left first, as VoiceOver names it.
    pub(crate) names: [String; 2],
    /// Where the page area shows: the divider and the ring stay in it.
    pub(crate) bounds: PageRect,
    /// Touches reach the panes: no sheet is open over them.
    pub(crate) touches: bool,
}

pub(crate) struct DividerIvars {
    app: AppHandle,
}

define_class!(
    #[unsafe(super(UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ZephiumSplitDivider"]
    #[ivars = DividerIvars]
    /// The divider between the panes; see the module docs.
    pub(crate) struct Divider;

    impl Divider {
        #[unsafe(method(canBecomeFocused))]
        fn can_become_focused(&self) -> Bool {
            Bool::new(!self.isHidden())
        }

        #[unsafe(method(accessibilityIncrement))]
        fn accessibility_increment(&self) {
            self.step(split::STEP);
        }

        #[unsafe(method(accessibilityDecrement))]
        fn accessibility_decrement(&self) {
            self.step(-split::STEP);
        }

        #[unsafe(method(pressesBegan:withEvent:))]
        fn presses_began(&self, presses: &AnyObject, event: Option<&AnyObject>) {
            match key(presses) {
                Some(KEY_LEFT) => self.step(-split::STEP),
                Some(KEY_RIGHT) => self.step(split::STEP),
                Some(KEY_HOME) => self.step(-1.0),
                Some(KEY_END) => self.step(1.0),
                // SAFETY: UIResponder `pressesBegan:withEvent:`; what this
                // view does not handle goes on up the chain.
                _ => unsafe {
                    let () = msg_send![super(self), pressesBegan: presses, withEvent: event];
                },
            }
        }

        #[unsafe(method(pressesEnded:withEvent:))]
        fn presses_ended(&self, presses: &AnyObject, event: Option<&AnyObject>) {
            if !matches!(key(presses), Some(KEY_LEFT | KEY_RIGHT | KEY_HOME | KEY_END)) {
                // SAFETY: as above.
                unsafe {
                    let () = msg_send![super(self), pressesEnded: presses, withEvent: event];
                }
            }
        }
    }
);

impl Divider {
    /// Moves the divider by `by` and says the new shares at once, so
    /// VoiceOver reads them after an adjustment.
    fn step(&self, by: f64) {
        if let Ok(ratio) = ops::step_split(&self.ivars().app, by) {
            let value = with_split(|host| {
                host.shown
                    .as_ref()
                    .map(|shown| split::divider_value(ratio, &shown.names[0], &shown.names[1]))
            })
            .flatten();
            if let Some(value) = value {
                set_text(self, Spoken::Value, &value);
            }
        }
    }
}

pub(crate) struct ControlIvars {
    app: AppHandle,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ZephiumSplitControl"]
    #[ivars = ControlIvars]
    /// Target and delegate of the divider's drag and the pane touch.
    pub(crate) struct Control;

    impl Control {
        #[unsafe(method(drag:))]
        fn drag(&self, recognizer: &UIGestureRecognizer) {
            let phase = state(recognizer);
            let ratio = with_split(|host| {
                let shown = host.shown.as_ref()?;
                let space = host.divider.superview();
                let at = recognizer.locationInView(space.as_deref());
                Some(shown.layout.ratio_at(at.x))
            })
            .flatten();
            if let Some(ratio) = ratio {
                let done = !matches!(phase, STATE_BEGAN | STATE_CHANGED);
                ops::set_split_ratio(&self.ivars().app, ratio, done);
            }
        }

        #[unsafe(method(paneTouch:))]
        fn pane_touch(&self, recognizer: &UIGestureRecognizer) {
            if state(recognizer) != STATE_BEGAN {
                return;
            }
            let tab = with_split(|host| {
                let shown = host.shown.as_ref()?;
                let space = host.divider.superview();
                let at = recognizer.locationInView(space.as_deref());
                let tab = shown.layout.pane_at(at.x, at.y)?;
                (tab != shown.focused).then(|| tab.to_owned())
            })
            .flatten();
            if let Some(tab) = tab {
                let app = &self.ivars().app;
                match ops::activate(app, &tab) {
                    // A touch moved the focus: VoiceOver hears where.
                    Ok(()) => ops::announce_focused(app, &tab),
                    Err(error) => eprintln!("zephium-mobile: the pane was not focused: {error}"),
                }
            }
        }

        #[unsafe(method(gestureRecognizer:shouldRecognizeSimultaneouslyWithGestureRecognizer:))]
        fn simultaneous(&self, _recognizer: &AnyObject, _other: &AnyObject) -> Bool {
            // The pane touch only watches; the page keeps its own gestures.
            Bool::YES
        }
    }

    unsafe impl NSObjectProtocol for Control {}
    unsafe impl UIGestureRecognizerDelegate for Control {}
);

struct SplitHost {
    divider: Retained<Divider>,
    mark: Retained<UIView>,
    /// Kept alive here: recognizers hold their target weakly.
    _control: Retained<Control>,
    pane_touch: Retained<UIGestureRecognizer>,
    shown: Option<Shown>,
}

thread_local! {
    static SPLIT: RefCell<Option<SplitHost>> = const { RefCell::new(None) };
}

/// Runs `work` on the split's views, if they exist and are not in use
/// further up the stack.
fn with_split<T>(work: impl FnOnce(&mut SplitHost) -> T) -> Option<T> {
    SPLIT
        .try_with(|host| {
            let mut host = host.try_borrow_mut().ok()?;
            host.as_mut().map(work)
        })
        .ok()
        .flatten()
}

/// Whether this is an iPad: an iPhone never splits.
pub(crate) fn is_pad() -> bool {
    super::device_model().is_some_and(|model| model.starts_with("iPad"))
}

/// The share the left pane shows now, and `ratio` clamped as this
/// window shows it. On the main thread.
pub(crate) fn shown_ratio() -> Option<(f64, SplitLayout)> {
    with_split(|host| {
        host.shown
            .as_ref()
            .map(|shown| (shown.layout.ratio, shown.layout.clone()))
    })
    .flatten()
}

fn state(recognizer: &AnyObject) -> isize {
    // SAFETY: UIGestureRecognizer `state` (NSInteger), on the main thread.
    unsafe { msg_send![recognizer, state] }
}

/// The key code of the first of `presses` that has a key.
fn key(presses: &AnyObject) -> Option<isize> {
    // SAFETY: NSSet `allObjects`, NSArray access, UIPress `key` (iOS 13.4,
    // nullable) and UIKey `keyCode`, on the main thread.
    unsafe {
        let list: Retained<AnyObject> = msg_send![presses, allObjects];
        let total: usize = msg_send![&*list, count];
        (0..total).find_map(|index| {
            let press: Retained<AnyObject> = msg_send![&*list, objectAtIndex: index];
            let key: Option<Retained<AnyObject>> = msg_send![&*press, key];
            key.map(|key| {
                let code: isize = msg_send![&*key, keyCode];
                code
            })
        })
    }
}

fn cg_rect(rect: PageRect) -> CGRect {
    CGRect {
        origin: CGPoint::new(rect.x, rect.y),
        size: CGSize::new(rect.width, rect.height),
    }
}

fn class_named(name: &std::ffi::CStr) -> Option<&'static AnyClass> {
    AnyClass::get(name)
}

/// A UIColor by its class getter (`labelColor`, `systemBlueColor`, ...).
fn color(getter: Sel) -> Option<Retained<AnyObject>> {
    let class = class_named(c"UIColor")?;
    // SAFETY: a UIColor class getter that takes nothing and returns a
    // colour, on the main thread; every getter used here is iOS 13.
    unsafe { msg_send![class, performSelector: getter] }
}

fn set_background(view: &AnyObject, color: Option<&AnyObject>) {
    // SAFETY: UIView `setBackgroundColor:` (nullable), on the main thread.
    unsafe {
        let () = msg_send![view, setBackgroundColor: color];
    }
}

/// What VoiceOver reads of a view: its label, or its value.
#[derive(Clone, Copy)]
enum Spoken {
    Label,
    Value,
}

fn set_text(view: &AnyObject, spoken: Spoken, text: &str) {
    let text = NSString::from_str(text);
    // SAFETY: UIAccessibility `setAccessibilityLabel:` and
    // `setAccessibilityValue:` with a string, on the main thread.
    unsafe {
        match spoken {
            Spoken::Label => {
                let () = msg_send![view, setAccessibilityLabel: &*text];
            }
            Spoken::Value => {
                let () = msg_send![view, setAccessibilityValue: &*text];
            }
        }
    }
}

/// A ring of `width` in `color` drawn inside `view`'s edge.
fn ring(view: &UIView, width: f64, color: Option<&AnyObject>, radius: f64) {
    // SAFETY: CALayer border and corner setters and UIColor `CGColor`
    // (the UIColor outlives the call that reads it), on the main thread.
    unsafe {
        let layer: Retained<AnyObject> = msg_send![view, layer];
        let () = msg_send![&*layer, setBorderWidth: width];
        let () = msg_send![&*layer, setCornerRadius: radius];
        if let Some(color) = color {
            let cg: CgColor = msg_send![color, CGColor];
            let () = msg_send![&*layer, setBorderColor: cg];
        }
    }
}

/// A plain view, made on the main thread.
fn plain_view(mtm: MainThreadMarker, frame: CGRect) -> Retained<UIView> {
    // SAFETY: UIView's designated initializer.
    unsafe { msg_send![UIView::alloc(mtm), initWithFrame: frame] }
}

fn recognizer(
    class: &std::ffi::CStr,
    target: &Control,
    action: Sel,
) -> Option<Retained<UIGestureRecognizer>> {
    let class = class_named(class)?;
    // SAFETY: UIGestureRecognizer's designated initializer with a target and
    // its action; recognizers keep the target weakly, and `SplitHost`
    // keeps it.
    unsafe {
        let made: Allocated<UIGestureRecognizer> = msg_send![class, alloc];
        let made: Retained<UIGestureRecognizer> =
            msg_send![made, initWithTarget: target, action: action];
        Some(made)
    }
}

/// Makes the divider, the ring and the pane touch once, between the page
/// host and the floating button.
fn ensure(mtm: MainThreadMarker, app: &AppHandle) {
    if SPLIT.with_borrow(Option::is_some) {
        return;
    }
    let Some((container, button)) = page_host::layers() else {
        return;
    };
    let Some(window) = container.superview() else {
        return;
    };
    let zero = CGRect {
        origin: CGPoint::new(0.0, 0.0),
        size: CGSize::new(split::TARGET, split::TARGET),
    };
    let this = Divider::alloc(mtm).set_ivars(DividerIvars { app: app.clone() });
    // SAFETY: UIView's designated initializer.
    let divider: Retained<Divider> = unsafe { msg_send![super(this), initWithFrame: zero] };
    divider.setHidden(true);
    // The gap, filled, and a grip in its middle; both follow the divider's
    // height and stay centred in its target.
    let line = plain_view(mtm, zero);
    line.setUserInteractionEnabled(false);
    set_background(&line, color(sel!(opaqueSeparatorColor)).as_deref());
    divider.addSubview(&line);
    let grip = plain_view(mtm, zero);
    grip.setUserInteractionEnabled(false);
    set_background(&grip, color(sel!(secondaryLabelColor)).as_deref());
    ring(&grip, 0.0, None, GRIP_WIDTH / 2.0);
    divider.addSubview(&grip);
    // SAFETY: UIAccessibility setters, the adjustable trait (iOS 2) and
    // UIPointerInteraction (iOS 13.4, guarded), on the main thread.
    unsafe {
        let () = msg_send![&*divider, setIsAccessibilityElement: true];
        let traits = objc2_ui_kit::UIAccessibilityTraitAdjustable;
        let () = msg_send![&*divider, setAccessibilityTraits: traits];
        let id = NSString::from_str("zephium-split-divider");
        let () = msg_send![&*divider, setAccessibilityIdentifier: &*id];
        if let Some(pointer) = class_named(c"UIPointerInteraction") {
            let made: Allocated<AnyObject> = msg_send![pointer, alloc];
            let interaction: Retained<AnyObject> =
                msg_send![made, initWithDelegate: null_mut::<AnyObject>()];
            let () = msg_send![&*divider, addInteraction: &*interaction];
        }
    }
    window.insertSubview_belowSubview(&divider, &button);

    let mark = plain_view(mtm, zero);
    mark.setUserInteractionEnabled(false);
    mark.setHidden(true);
    // SAFETY: UIAccessibility `setAccessibilityElementsHidden:`: the ring is
    // drawing only; the focused pane is the tab in front.
    unsafe {
        let () = msg_send![&*mark, setAccessibilityElementsHidden: true];
    }
    ring(&mark, RING, color(sel!(systemBlueColor)).as_deref(), 6.0);
    // A thin edge inside the ring keeps it clear on a page of the same hue.
    let edge = plain_view(mtm, zero);
    edge.setUserInteractionEnabled(false);
    ring(
        &edge,
        RING_EDGE,
        color(sel!(systemBackgroundColor)).as_deref(),
        4.0,
    );
    mark.addSubview(&edge);
    window.insertSubview_belowSubview(&mark, &divider);

    let control = Control::alloc(mtm).set_ivars(ControlIvars { app: app.clone() });
    // SAFETY: NSObject's designated initializer.
    let control: Retained<Control> = unsafe { msg_send![super(control), init] };
    let (Some(drag), Some(pane_touch)) = (
        recognizer(c"UIPanGestureRecognizer", &control, sel!(drag:)),
        recognizer(c"UILongPressGestureRecognizer", &control, sel!(paneTouch:)),
    ) else {
        return;
    };
    divider.addGestureRecognizer(&drag);
    // SAFETY: UILongPressGestureRecognizer and UIGestureRecognizer property
    // setters: it begins at touch down and only watches, delaying and
    // cancelling nothing; on the main thread.
    unsafe {
        let () = msg_send![&*pane_touch, setMinimumPressDuration: 0.0f64];
        let () = msg_send![&*pane_touch, setAllowableMovement: f64::MAX];
        let () = msg_send![&*pane_touch, setCancelsTouchesInView: false];
        let () = msg_send![&*pane_touch, setDelaysTouchesBegan: false];
        let () = msg_send![&*pane_touch, setDelaysTouchesEnded: false];
        let () = msg_send![&*pane_touch, setDelegate: &*control];
    }
    pane_touch.setEnabled(false);
    container.addGestureRecognizer(&pane_touch);
    SPLIT.with_borrow_mut(|host| {
        *host = Some(SplitHost {
            divider,
            mark,
            _control: control,
            pane_touch,
            shown: None,
        });
    });
}

/// The part of `rect` between `bounds`' top and bottom.
fn within(rect: PageRect, bounds: PageRect) -> Option<PageRect> {
    rect.intersect(PageRect {
        x: rect.x,
        width: rect.width,
        ..bounds
    })
}

/// Shows the divider and the ring for `shown`, or hides them. On the main
/// thread.
pub(crate) fn update(app: &AppHandle, shown: Option<Shown>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    if shown.is_some() {
        ensure(mtm, app);
    }
    with_split(|host| {
        host.pane_touch
            .setEnabled(shown.as_ref().is_some_and(|s| s.touches));
        let divider = shown
            .as_ref()
            .filter(|s| s.touches)
            .and_then(|s| within(s.layout.target(), s.bounds));
        match (&shown, divider) {
            (Some(shown), Some(target)) => {
                host.divider.setFrame(cg_rect(target));
                let subviews = host.divider.subviews();
                if let Some(line) = subviews.iter().next() {
                    line.setFrame(cg_rect(PageRect {
                        x: (target.width - split::GAP) / 2.0,
                        y: 0.0,
                        width: split::GAP,
                        height: target.height,
                    }));
                }
                if let Some(grip) = subviews.iter().nth(1) {
                    grip.setFrame(cg_rect(PageRect {
                        x: (target.width - GRIP_WIDTH) / 2.0,
                        y: ((target.height - GRIP_HEIGHT) / 2.0).max(0.0),
                        width: GRIP_WIDTH,
                        height: GRIP_HEIGHT.min(target.height),
                    }));
                }
                let [left, right] = &shown.names;
                set_text(
                    &host.divider,
                    Spoken::Label,
                    &split::divider_label(left, right),
                );
                set_text(
                    &host.divider,
                    Spoken::Value,
                    &split::divider_value(shown.layout.ratio, left, right),
                );
                host.divider.setHidden(false);
            }
            _ => host.divider.setHidden(true),
        }
        let mark = shown
            .as_ref()
            .filter(|s| s.touches)
            .and_then(|s| s.layout.rect_of(&s.focused)?.intersect(s.bounds));
        match mark {
            Some(rect) => {
                host.mark.setFrame(cg_rect(rect));
                if let Some(edge) = host.mark.subviews().iter().next() {
                    edge.setFrame(cg_rect(PageRect {
                        x: RING,
                        y: RING,
                        width: (rect.width - 2.0 * RING).max(0.0),
                        height: (rect.height - 2.0 * RING).max(0.0),
                    }));
                }
                host.mark.setHidden(false);
            }
            None => host.mark.setHidden(true),
        }
        host.shown = shown;
    });
}

/// What the split shows now; a development check.
#[cfg(debug_assertions)]
pub(crate) fn describe() -> serde_json::Value {
    use serde_json::json;
    let rect = |r: CGRect| json!([r.origin.x, r.origin.y, r.size.width, r.size.height]);
    with_split(|host| {
        // SAFETY: UIAccessibility getters, on the main thread.
        let (label, value, traits) = unsafe {
            let label: Option<Retained<NSString>> = msg_send![&*host.divider, accessibilityLabel];
            let value: Option<Retained<NSString>> = msg_send![&*host.divider, accessibilityValue];
            let traits: u64 = msg_send![&*host.divider, accessibilityTraits];
            (label, value, traits)
        };
        // SAFETY: as above.
        let adjustable = traits & unsafe { objc2_ui_kit::UIAccessibilityTraitAdjustable } != 0;
        json!({
            "shown": host.shown.as_ref().map(|s| json!({
                "focused": s.focused,
                "panes": s.layout.panes.iter().map(|(id, r)| json!({"id": id, "rect": [r.x, r.y, r.width, r.height]})).collect::<Vec<_>>(),
                "ratio": s.layout.ratio,
                "names": s.names,
            })),
            "divider": {
                "hidden": host.divider.isHidden(),
                "frame": rect(host.divider.frame()),
                "label": label.map(|l| l.to_string()),
                "value": value.map(|v| v.to_string()),
                "adjustable": adjustable,
            },
            "mark": {"hidden": host.mark.isHidden(), "frame": rect(host.mark.frame())},
            "paneTouch": host.pane_touch.isEnabled(),
        })
    })
    .unwrap_or(serde_json::Value::Null)
}

/// VoiceOver's adjustment of the divider, as its increment and decrement
/// make it; a development check.
#[cfg(debug_assertions)]
pub(crate) fn fake_adjust(up: bool) {
    let divider = with_split(|host| host.divider.clone());
    if let Some(divider) = divider {
        // SAFETY: UIAccessibility `accessibilityIncrement` and
        // `accessibilityDecrement`, on the main thread.
        unsafe {
            if up {
                let () = msg_send![&*divider, accessibilityIncrement];
            } else {
                let () = msg_send![&*divider, accessibilityDecrement];
            }
        }
    }
}

/// A touch at a window point, as the pane touch reads it; a development
/// check.
#[cfg(debug_assertions)]
pub(crate) fn fake_touch(app: &AppHandle, at: (f64, f64)) {
    let tab = with_split(|host| {
        let shown = host.shown.as_ref()?;
        let tab = shown.layout.pane_at(at.0, at.1)?;
        (tab != shown.focused).then(|| tab.to_owned())
    })
    .flatten();
    if let Some(tab) = tab {
        let _ = ops::activate(app, &tab);
    }
}

/// A drag of the divider to window x `to`; a development check.
#[cfg(debug_assertions)]
pub(crate) fn fake_drag(app: &AppHandle, to: f64) {
    let ratio = with_split(|host| host.shown.as_ref().map(|s| s.layout.ratio_at(to))).flatten();
    if let Some(ratio) = ratio {
        ops::set_split_ratio(app, ratio, true);
    }
}
