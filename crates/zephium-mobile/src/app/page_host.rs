//! The page views' host and the floating navigation button.
//!
//! Every page view lives in one transparent host view that fills the window
//! above the chrome. The host lets a touch reach a page only where the page
//! shows (`crate::layout::Placement`); elsewhere the touch falls through to
//! the chrome under it. The host, the chrome and the button sit in the
//! window host (`super::keys`), whose keyboard shortcuts work whichever of
//! them has the focus.
//!
//! The button is a native view above the host, so it works on every page
//! and never depends on page content. It never takes a touch itself: its
//! taps and drags are read by recognizers on the window's root view that
//! take only finger and pointer touches inside the button, so an Apple
//! Pencil stroke that starts or passes on it reaches the page under it. A
//! keyboard (focus, Space, Return) and VoiceOver work the button directly.
//! It fades while Apple Pencil draws or hovers near it.
//!
//! While an applet fills the screen the button is the Back button: it shows
//! a back chevron, says "Back to Zephium", and a press goes back to what was
//! in front before the applet. A long press, VoiceOver's action and
//! Option-Command-T open the switcher with the spaces and the applets.

use std::cell::{Cell, RefCell};
use std::ptr::null_mut;

use block2::RcBlock;
use objc2::encode::{Encode, Encoding};
use objc2::rc::{Allocated, Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject, Sel};
use objc2::{
    define_class, msg_send, sel, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSNumber, NSObjectProtocol, NSString};
use objc2_ui_kit::{
    UIEvent, UIEventType, UIGestureRecognizer, UIGestureRecognizerDelegate,
    UIHoverGestureRecognizer, UIResponder, UIView, UIViewAutoresizing,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tauri::{AppHandle, Manager};

use super::{ops, Shared, MAIN_WINDOW};
use crate::layout::{Layout, PageRect, Placement};
use crate::nav_button::{self, Anchor, DeviceClass, Insets, Room, FADED_ALPHA, TARGET, VISIBLE};
use crate::pencil_event::is_pencil_pose;

/// `UITouchTypeDirect`, `UITouchTypePencil`, `UITouchTypeIndirectPointer`
/// (UITouch.h).
const TOUCH_DIRECT: isize = 0;
const TOUCH_PENCIL: isize = 2;
const TOUCH_POINTER: isize = 3;
/// `UIGestureRecognizerState` values (UIGestureRecognizer.h).
const STATE_BEGAN: isize = 1;
const STATE_CHANGED: isize = 2;
const STATE_ENDED: isize = 3;
const STATE_FAILED: isize = 5;
/// `UIKeyboardHIDUsage` of Return, Space and the keypad's Enter
/// (UIKeyConstants.h).
const KEY_RETURN: isize = 0x28;
const KEY_SPACE: isize = 0x2C;
const KEY_ENTER: isize = 0x58;
/// `UIBlurEffectStyleSystemMaterial` (UIBlurEffect.h): adapts to light and
/// dark, and turns opaque under Reduce Transparency.
const BLUR_SYSTEM_MATERIAL: isize = 8;
/// `UIImageSymbolWeightSemibold` and `UIViewContentModeCenter`.
const WEIGHT_SEMIBOLD: isize = 6;
const CONTENT_MODE_CENTER: isize = 4;
/// `UIUserInterfaceIdiomPad` (UIDevice.h).
const IDIOM_PAD: isize = 1;
/// `UIViewLayoutRegionAdaptivityAxisHorizontal` (UIViewLayoutRegion.h).
const ADAPT_HORIZONTAL: usize = 1;
/// How long a fade or a settle takes, unless Reduce Motion is on.
const ANIMATION_SECONDS: f64 = 0.2;
/// How much of the dimmed page the dimming hides.
const DIM_ALPHA: f64 = 0.45;
/// A light rim keeps the button's edge visible on a dark page in dark mode;
/// on a light page its shadow does that.
const RIM_WHITE_ALPHA: f64 = 0.32;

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

define_class!(
    #[unsafe(super(UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ZephiumPageHost"]
    /// Holds the page views; see the module docs.
    pub(crate) struct PageHost;

    impl PageHost {
        #[unsafe(method(hitTest:withEvent:))]
        fn hit_test(&self, point: CGPoint, event: Option<&UIEvent>) -> *mut AnyObject {
            if !takes_touch(point) {
                return null_mut();
            }
            // SAFETY: UIView `hitTest:withEvent:`, on the main thread.
            let hit: *mut AnyObject =
                unsafe { msg_send![super(self), hitTest: point, withEvent: event] };
            // The host itself is no target: a point it holds no page at
            // belongs to the chrome under it.
            if std::ptr::eq(hit.cast_const(), std::ptr::from_ref(self).cast()) {
                null_mut()
            } else {
                hit
            }
        }

        #[unsafe(method(layoutSubviews))]
        fn layout_subviews(&self) {
            // SAFETY: UIView `layoutSubviews`; subclasses call super.
            unsafe {
                let () = msg_send![super(self), layoutSubviews];
            }
            with_host(|host| host.place_button(false));
        }

        #[unsafe(method(safeAreaInsetsDidChange))]
        fn safe_area_changed(&self) {
            // SAFETY: as above.
            unsafe {
                let () = msg_send![super(self), safeAreaInsetsDidChange];
            }
            self.setNeedsLayout();
        }
    }
);

pub(crate) struct ButtonIvars {
    app: AppHandle,
}

define_class!(
    #[unsafe(super(UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ZephiumNavigationButton"]
    #[ivars = ButtonIvars]
    /// The floating button; see the module docs.
    pub(crate) struct NavButton;

    impl NavButton {
        /// No touch lands here, so a Pencil stroke goes to the page under
        /// it; a pointer's hover and the focus and accessibility systems
        /// still find the button.
        #[unsafe(method(pointInside:withEvent:))]
        fn point_inside(&self, point: CGPoint, event: Option<&UIEvent>) -> Bool {
            if event.is_some_and(|event| event.r#type() == UIEventType::Touches) {
                return Bool::NO;
            }
            // SAFETY: UIView `pointInside:withEvent:`, on the main thread.
            unsafe { msg_send![super(self), pointInside: point, withEvent: event] }
        }

        #[unsafe(method(canBecomeFocused))]
        fn can_become_focused(&self) -> Bool {
            Bool::new(!self.isHidden())
        }

        #[unsafe(method(accessibilityActivate))]
        fn accessibility_activate(&self) -> Bool {
            press(&self.ivars().app);
            Bool::YES
        }

        #[unsafe(method(pressesBegan:withEvent:))]
        fn presses_began(&self, presses: &AnyObject, event: Option<&AnyObject>) {
            if !activates(presses) {
                // SAFETY: UIResponder `pressesBegan:withEvent:`; what this
                // view does not handle goes on up the chain.
                unsafe {
                    let () = msg_send![super(self), pressesBegan: presses, withEvent: event];
                }
            }
        }

        #[unsafe(method(pressesEnded:withEvent:))]
        fn presses_ended(&self, presses: &AnyObject, event: Option<&AnyObject>) {
            if activates(presses) {
                press(&self.ivars().app);
            } else {
                // SAFETY: as above.
                unsafe {
                    let () = msg_send![super(self), pressesEnded: presses, withEvent: event];
                }
            }
        }
    }
);

pub(crate) struct ControlIvars {
    app: AppHandle,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ZephiumNavigationControl"]
    #[ivars = ControlIvars]
    /// Target and delegate of the button's and the page's recognizers, and
    /// the keyboard's observer.
    pub(crate) struct NavControl;

    // Plain methods: UIKit asks `respondsToSelector:` for each.
    impl NavControl {
        #[unsafe(method(buttonTap:))]
        fn button_tap(&self, recognizer: &UIGestureRecognizer) {
            if state(recognizer) == STATE_ENDED {
                press(&self.ivars().app);
            }
        }

        #[unsafe(method(buttonHold:))]
        fn button_hold(&self, recognizer: &UIGestureRecognizer) {
            if state(recognizer) == STATE_BEGAN {
                hold(&self.ivars().app);
            }
        }

        /// VoiceOver's action on the Back button: the switcher.
        #[unsafe(method(switcherAction:))]
        fn switcher_action(&self, _action: &AnyObject) -> Bool {
            hold(&self.ivars().app);
            Bool::YES
        }

        #[unsafe(method(buttonDrag:))]
        fn button_drag(&self, recognizer: &UIGestureRecognizer) {
            let phase = state(recognizer);
            let point = with_host(|host| {
                recognizer.locationInView(host.root.load().as_deref())
            });
            if let Some(point) = point {
                drag(&self.ivars().app, phase, point);
            }
        }

        #[unsafe(method(pageTouch:))]
        fn page_touch(&self, recognizer: &UIGestureRecognizer) {
            if matches!(state(recognizer), STATE_BEGAN | STATE_ENDED) {
                page_touched(&self.ivars().app);
            }
        }

        #[unsafe(method(hover:))]
        fn hover(&self, recognizer: &UIHoverGestureRecognizer) {
            let phase = state(recognizer);
            with_host(|host| {
                let root = host.root.load();
                let pencil = is_pencil_pose(recognizer.altitudeAngle(), recognizer.zOffset());
                host.hover = (pencil && matches!(phase, STATE_BEGAN | STATE_CHANGED)).then(|| {
                    let point = recognizer.locationInView(root.as_deref());
                    (point.x, point.y)
                });
                host.fade();
            });
        }

        #[unsafe(method(keyboard:))]
        fn keyboard(&self, notification: &AnyObject) {
            keyboard_changed(notification);
        }

        #[unsafe(method(gestureRecognizer:shouldReceiveTouch:))]
        fn should_receive(&self, recognizer: &AnyObject, touch: &AnyObject) -> Bool {
            Bool::new(receives(recognizer, touch))
        }

        #[unsafe(method(gestureRecognizer:shouldRecognizeSimultaneouslyWithGestureRecognizer:))]
        fn simultaneous(&self, recognizer: &AnyObject, _other: &AnyObject) -> Bool {
            // The page's and the Pencil's watchers never take a touch from
            // anyone; the button's own recognizers take theirs alone.
            Bool::new(with_host(|host| !host.is_button_recognizer(recognizer)).unwrap_or(true))
        }

        #[unsafe(method(gestureRecognizer:shouldBeRequiredToFailByGestureRecognizer:))]
        fn required_to_fail(&self, recognizer: &AnyObject, other: &AnyObject) -> Bool {
            // A finger on the button is the button's: the page under it and
            // the chrome wait until the button's recognizers give it up.
            Bool::new(
                with_host(|host| {
                    host.is_button_recognizer(recognizer) && !host.is_ours(other)
                })
                .unwrap_or(false),
            )
        }
    }

    unsafe impl NSObjectProtocol for NavControl {}
    unsafe impl UIGestureRecognizerDelegate for NavControl {}
);

pub(crate) struct WatchIvars {
    down: Cell<usize>,
}

define_class!(
    #[unsafe(super(UIGestureRecognizer, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ZephiumPencilWatch"]
    #[ivars = WatchIvars]
    /// Counts Apple Pencil touches anywhere in the window and recognizes
    /// nothing: it never takes a touch from the page.
    pub(crate) struct PencilWatch;

    impl PencilWatch {
        #[unsafe(method(touchesBegan:withEvent:))]
        fn touches_began(&self, touches: &AnyObject, event: &AnyObject) {
            // SAFETY: UIGestureRecognizerSubclass.h: subclasses call super.
            unsafe {
                let () = msg_send![super(self), touchesBegan: touches, withEvent: event];
            }
            self.ivars().down.set(self.ivars().down.get() + count(touches));
            self.changed();
        }

        #[unsafe(method(touchesEnded:withEvent:))]
        fn touches_ended(&self, touches: &AnyObject, event: &AnyObject) {
            // SAFETY: as above.
            unsafe {
                let () = msg_send![super(self), touchesEnded: touches, withEvent: event];
            }
            self.lifted(touches);
        }

        #[unsafe(method(touchesCancelled:withEvent:))]
        fn touches_cancelled(&self, touches: &AnyObject, event: &AnyObject) {
            // SAFETY: as above.
            unsafe {
                let () = msg_send![super(self), touchesCancelled: touches, withEvent: event];
            }
            self.lifted(touches);
        }

        #[unsafe(method(reset))]
        fn reset(&self) {
            // SAFETY: as above.
            unsafe {
                let () = msg_send![super(self), reset];
            }
            self.ivars().down.set(0);
            self.changed();
        }
    }

    unsafe impl NSObjectProtocol for PencilWatch {}
);

impl PencilWatch {
    fn lifted(&self, touches: &AnyObject) {
        let down = self.ivars().down.get().saturating_sub(count(touches));
        self.ivars().down.set(down);
        if down == 0 {
            // The stroke is over: failing ends the sequence, and UIKit
            // resets this recognizer for the next one.
            // SAFETY: UIGestureRecognizerSubclass.h `setState:`, from a
            // subclass, on the main thread.
            unsafe {
                let () = msg_send![self, setState: STATE_FAILED];
            }
        }
        self.changed();
    }

    fn changed(&self) {
        let down = self.ivars().down.get() > 0;
        with_host(|host| {
            host.pencil_down = down;
            host.fade();
        });
    }
}

/// Everything the host keeps, on the main thread.
struct Host {
    root: Weak<UIView>,
    container: Retained<PageHost>,
    button: Retained<NavButton>,
    dim: Retained<UIView>,
    /// Kept alive here: recognizers and the notification centre hold their
    /// target weakly.
    _control: Retained<NavControl>,
    button_tap: Retained<UIGestureRecognizer>,
    button_drag: Retained<UIGestureRecognizer>,
    /// A long press on the Back button; on only while it is one.
    button_hold: Retained<UIGestureRecognizer>,
    /// The button's symbol, swapped when an applet comes or goes.
    glyph: Option<Retained<UIView>>,
    /// VoiceOver's switcher action, set on the button while it is Back.
    switcher_action: Option<Retained<AnyObject>>,
    /// An applet fills the screen: the button is the Back button.
    applet: bool,
    page_tap: Retained<UIGestureRecognizer>,
    page_drag: Retained<UIGestureRecognizer>,
    hover_watch: Retained<UIGestureRecognizer>,
    pencil_watch: Retained<PencilWatch>,
    class: DeviceClass,
    anchor: Anchor,
    layout: Option<Layout>,
    placement: Option<Placement>,
    /// Where a drag holds the button's centre, while one goes on.
    dragging: Option<(f64, f64)>,
    /// The part of the window's height the keyboard covers.
    keyboard: f64,
    pencil_down: bool,
    hover: Option<(f64, f64)>,
    faded: bool,
    status_hidden: Option<bool>,
    dim_parts: Option<Vec<PageRect>>,
}

thread_local! {
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
}

/// Runs `work` on the host, if there is one and it is not already in use
/// further up the stack (UIKit can call back while the host works).
fn with_host<T>(work: impl FnOnce(&mut Host) -> T) -> Option<T> {
    HOST.try_with(|host| {
        let mut host = host.try_borrow_mut().ok()?;
        host.as_mut().map(work)
    })
    .ok()
    .flatten()
}

fn state(recognizer: &AnyObject) -> isize {
    // SAFETY: UIGestureRecognizer `state` (NSInteger), on the main thread.
    unsafe { msg_send![recognizer, state] }
}

/// The number of objects in a set.
fn count(set: &AnyObject) -> usize {
    // SAFETY: NSSet `count`.
    unsafe { msg_send![set, count] }
}

/// Whether one of `presses` is Space, Return or Enter.
fn activates(presses: &AnyObject) -> bool {
    // SAFETY: NSSet `allObjects`, NSArray access, UIPress `key` (iOS 13.4,
    // nullable) and UIKey `keyCode`, on the main thread.
    unsafe {
        let list: Retained<AnyObject> = msg_send![presses, allObjects];
        let total: usize = msg_send![&*list, count];
        (0..total).any(|index| {
            let press: Retained<AnyObject> = msg_send![&*list, objectAtIndex: index];
            let key: Option<Retained<AnyObject>> = msg_send![&*press, key];
            key.is_some_and(|key| {
                let code: isize = msg_send![&*key, keyCode];
                matches!(code, KEY_RETURN | KEY_SPACE | KEY_ENTER)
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

fn insets(raw: objc2_ui_kit::UIEdgeInsets) -> Insets {
    Insets {
        top: raw.top,
        right: raw.right,
        bottom: raw.bottom,
        left: raw.left,
    }
}

fn reduce_motion() -> bool {
    objc2_ui_kit::UIAccessibilityIsReduceMotionEnabled()
}

/// Runs `change` animated, or at once under Reduce Motion.
fn animate(change: impl Fn() + 'static) {
    if reduce_motion() {
        change();
        return;
    }
    let block = RcBlock::new(change);
    // SAFETY: UIView `animateWithDuration:animations:` with a block, on the
    // main thread.
    unsafe {
        let () = msg_send![
            UIView::class(),
            animateWithDuration: ANIMATION_SECONDS,
            animations: &*block
        ];
    }
}

fn class_named(name: &std::ffi::CStr) -> Option<&'static AnyClass> {
    AnyClass::get(name)
}

/// UIColor's label colour, which follows light and dark.
fn label_color() -> Option<Retained<AnyObject>> {
    let class = class_named(c"UIColor")?;
    // SAFETY: UIColor `labelColor` (iOS 13), on the main thread.
    unsafe { msg_send![class, labelColor] }
}

/// The system background, mostly hidden: the dimming over a page while a
/// sheet is open, light or dark as the chrome's scrim is.
fn dim_color() -> Option<Retained<AnyObject>> {
    let class = class_named(c"UIColor")?;
    // SAFETY: UIColor `systemBackgroundColor` (iOS 13) and
    // `colorWithAlphaComponent:`, on the main thread.
    unsafe {
        let base: Retained<AnyObject> = msg_send![class, systemBackgroundColor];
        msg_send![&*base, colorWithAlphaComponent: DIM_ALPHA]
    }
}

fn set_background(view: &AnyObject, color: Option<&AnyObject>) {
    // SAFETY: UIView `setBackgroundColor:` (nullable), on the main thread.
    unsafe {
        let () = msg_send![view, setBackgroundColor: color];
    }
}

/// A plain view, made on the main thread.
fn plain_view(mtm: MainThreadMarker, frame: CGRect) -> Retained<UIView> {
    // SAFETY: UIView's designated initializer.
    unsafe { msg_send![UIView::alloc(mtm), initWithFrame: frame] }
}

fn recognizer(
    class: &std::ffi::CStr,
    target: &NavControl,
    action: Sel,
) -> Option<Retained<UIGestureRecognizer>> {
    let class = class_named(class)?;
    // SAFETY: UIGestureRecognizer's designated initializer with a target and
    // its action; recognizers keep the target weakly, and `Host` keeps it.
    unsafe {
        let made: Allocated<UIGestureRecognizer> = msg_send![class, alloc];
        let made: Retained<UIGestureRecognizer> =
            msg_send![made, initWithTarget: target, action: action];
        let () = msg_send![&*made, setDelegate: target];
        Some(made)
    }
}

fn touch_types(recognizer: &AnyObject, types: &[isize]) {
    let numbers: Vec<Retained<NSNumber>> = types.iter().map(|t| NSNumber::new_isize(*t)).collect();
    let list = NSArray::from_retained_slice(&numbers);
    // SAFETY: UIGestureRecognizer `setAllowedTouchTypes:` with an array of
    // UITouchType numbers, on the main thread.
    unsafe {
        let () = msg_send![recognizer, setAllowedTouchTypes: &*list];
    }
}

/// A recognizer that only watches: it delays and cancels nothing.
fn watching(recognizer: &AnyObject) {
    // SAFETY: UIGestureRecognizer property setters, on the main thread.
    unsafe {
        let () = msg_send![recognizer, setCancelsTouchesInView: false];
        let () = msg_send![recognizer, setDelaysTouchesBegan: false];
        let () = msg_send![recognizer, setDelaysTouchesEnded: false];
    }
}

/// The kind of device this is.
fn device_class() -> DeviceClass {
    let Some(class) = class_named(c"UIDevice") else {
        return DeviceClass::Phone;
    };
    // SAFETY: UIDevice `currentDevice` and `userInterfaceIdiom`, on the
    // main thread.
    let idiom: isize = unsafe {
        let device: Retained<AnyObject> = msg_send![class, currentDevice];
        msg_send![&*device, userInterfaceIdiom]
    };
    if idiom == IDIOM_PAD {
        DeviceClass::Pad
    } else {
        DeviceClass::Phone
    }
}

/// The view that holds the chrome: the main window's root view.
pub(crate) fn root_view(app: &AppHandle) -> Option<Retained<UIView>> {
    let window = app.get_webview_window(MAIN_WINDOW)?;
    let handle = window.window_handle().ok()?;
    let RawWindowHandle::UiKit(handle) = handle.as_raw() else {
        return None;
    };
    // SAFETY: the handle's view is the live root UIView of the main window,
    // read on the main thread.
    let view: &UIView = unsafe { handle.ui_view.cast::<UIView>().as_ref() };
    Some(objc2::Message::retain(view))
}

/// The view controller of `root`, whose status bar and home indicator
/// the app sets.
fn controller(root: &UIView) -> Option<Retained<AnyObject>> {
    // SAFETY: UIResponder `nextResponder` of a view controller's root view
    // is the controller; on the main thread.
    unsafe { msg_send![root, nextResponder] }
}

fn make_button(
    mtm: MainThreadMarker,
    app: &AppHandle,
) -> (Retained<NavButton>, Option<Retained<UIView>>) {
    let frame = CGRect {
        origin: CGPoint::new(0.0, 0.0),
        size: CGSize::new(TARGET, TARGET),
    };
    let this = NavButton::alloc(mtm).set_ivars(ButtonIvars { app: app.clone() });
    // SAFETY: UIView's designated initializer.
    let button: Retained<NavButton> = unsafe { msg_send![super(this), initWithFrame: frame] };
    let inset = (TARGET - VISIBLE) / 2.0;
    let disc = CGRect {
        origin: CGPoint::new(inset, inset),
        size: CGSize::new(VISIBLE, VISIBLE),
    };
    let mut shown_glyph = None;
    // SAFETY: documented UIKit calls with their documented argument types,
    // on the main thread; every class is guarded.
    unsafe {
        let layer: Retained<AnyObject> = msg_send![&*button, layer];
        let () = msg_send![&*layer, setShadowOpacity: 0.28_f32];
        let () = msg_send![&*layer, setShadowRadius: 6.0_f64];
        let () = msg_send![&*layer, setShadowOffset: CGSize::new(0.0, 1.0)];
        if let (Some(blur), Some(effect_view)) = (
            class_named(c"UIBlurEffect"),
            class_named(c"UIVisualEffectView"),
        ) {
            let effect: Retained<AnyObject> =
                msg_send![blur, effectWithStyle: BLUR_SYSTEM_MATERIAL];
            let made: Allocated<UIView> = msg_send![effect_view, alloc];
            let material: Retained<UIView> = msg_send![made, initWithEffect: &*effect];
            material.setFrame(disc);
            material.setUserInteractionEnabled(false);
            let layer: Retained<AnyObject> = msg_send![&*material, layer];
            let () = msg_send![&*layer, setCornerRadius: VISIBLE / 2.0];
            let () = msg_send![&*material, setClipsToBounds: true];
            if let Some(color) = class_named(c"UIColor") {
                let rim: Retained<AnyObject> =
                    msg_send![color, colorWithWhite: 1.0_f64, alpha: RIM_WHITE_ALPHA];
                // The UIColor outlives the call that reads its CGColor.
                let cg: CgColor = msg_send![&*rim, CGColor];
                let () = msg_send![&*layer, setBorderWidth: 1.0_f64];
                let () = msg_send![&*layer, setBorderColor: cg];
            }
            button.addSubview(&material);
            if let Some(glyph) = glyph(disc) {
                let content: Retained<UIView> = msg_send![&*material, contentView];
                glyph.setFrame(CGRect {
                    origin: CGPoint::new(0.0, 0.0),
                    size: disc.size,
                });
                content.addSubview(&glyph);
                shown_glyph = Some(glyph);
            }
        }
        let () = msg_send![&*button, setIsAccessibilityElement: true];
        let traits = objc2_ui_kit::UIAccessibilityTraitButton;
        let () = msg_send![&*button, setAccessibilityTraits: traits];
        let id = NSString::from_str("zephium-navigation-button");
        let () = msg_send![&*button, setAccessibilityIdentifier: &*id];
        // A trackpad or mouse pointer takes the system's effect over it
        // (iOS 13.4).
        if let Some(pointer) = class_named(c"UIPointerInteraction") {
            let made: Allocated<AnyObject> = msg_send![pointer, alloc];
            let interaction: Retained<AnyObject> =
                msg_send![made, initWithDelegate: null_mut::<AnyObject>()];
            let () = msg_send![&*button, addInteraction: &*interaction];
        }
        // The focus ring follows the round button (iOS 15).
        if let (Some(halo), Some(path)) = (
            class_named(c"UIFocusHaloEffect"),
            class_named(c"UIBezierPath"),
        ) {
            let oval: Retained<AnyObject> = msg_send![path, bezierPathWithOvalInRect: disc];
            let effect: Retained<AnyObject> = msg_send![halo, effectWithPath: &*oval];
            let () = msg_send![&*button, setFocusEffect: &*effect];
        }
    }
    button.setHidden(true);
    button.set_label(false, false);
    (button, shown_glyph)
}

/// The symbol named `name` at the button's size, or `None` when the system
/// has no such symbol.
fn symbol(name: &str) -> Option<Retained<AnyObject>> {
    let (image_class, config_class) = (
        class_named(c"UIImage")?,
        class_named(c"UIImageSymbolConfiguration")?,
    );
    let name = NSString::from_str(name);
    // SAFETY: UIImageSymbolConfiguration and UIImage (`systemImageNamed:`
    // returns nil for an unknown name) with their documented argument
    // types, on the main thread.
    unsafe {
        let config: Retained<AnyObject> =
            msg_send![config_class, configurationWithPointSize: 17.0_f64, weight: WEIGHT_SEMIBOLD];
        msg_send![image_class, systemImageNamed: &*name, withConfiguration: &*config]
    }
}

/// The browsing symbol ([`nav_button::BROWSING_GLYPH`]), in the label
/// colour so it reads on the material in light and dark.
fn glyph(frame: CGRect) -> Option<Retained<UIView>> {
    let image_view = class_named(c"UIImageView")?;
    let image = symbol(nav_button::glyph(false));
    // SAFETY: UIImageView calls with their documented argument types, on
    // the main thread.
    unsafe {
        let made: Allocated<UIView> = msg_send![image_view, alloc];
        let view: Retained<UIView> = msg_send![made, initWithImage: image.as_deref()];
        view.setFrame(frame);
        let () = msg_send![&*view, setContentMode: CONTENT_MODE_CENTER];
        if let Some(tint) = label_color() {
            let () = msg_send![&*view, setTintColor: &*tint];
        }
        Some(view)
    }
}

/// Shows the browsing symbol, or the Back button's while an applet fills
/// the screen.
fn set_glyph(view: &UIView, back: bool) {
    let image = symbol(nav_button::glyph(back));
    // SAFETY: UIImageView `setImage:` (nullable), on the main thread.
    unsafe {
        let () = msg_send![view, setImage: image.as_deref()];
    }
}

impl NavButton {
    fn set_label(&self, navigation_shown: bool, back: bool) {
        let label = NSString::from_str(nav_button::label(navigation_shown, back));
        // SAFETY: UIAccessibility `setAccessibilityLabel:`, on the main
        // thread.
        unsafe {
            let () = msg_send![self, setAccessibilityLabel: &*label];
        }
    }
}

/// Whether `a` and `b` are the same object.
fn same(a: &AnyObject, b: &AnyObject) -> bool {
    std::ptr::eq(a, b)
}

impl Host {
    fn is_button_recognizer(&self, recognizer: &AnyObject) -> bool {
        same(&self.button_tap, recognizer)
            || same(&self.button_drag, recognizer)
            || same(&self.button_hold, recognizer)
    }

    /// Makes the button the Back button while an applet fills the screen,
    /// or the browsing button again.
    fn set_back(&mut self, applet: bool) {
        if self.applet == applet {
            return;
        }
        self.applet = applet;
        if let Some(glyph) = &self.glyph {
            set_glyph(glyph, applet);
        }
        let actions = if applet {
            self.switcher_action.iter().cloned().collect()
        } else {
            Vec::new()
        };
        let list = NSArray::from_retained_slice(&actions);
        // SAFETY: UIAccessibility `setAccessibilityCustomActions:` with an
        // array of UIAccessibilityCustomAction, on the main thread.
        unsafe {
            let () = msg_send![&*self.button, setAccessibilityCustomActions: &*list];
        }
    }

    fn is_ours(&self, recognizer: &AnyObject) -> bool {
        self.is_button_recognizer(recognizer)
            || same(&self.page_tap, recognizer)
            || same(&self.page_drag, recognizer)
            || same(&self.hover_watch, recognizer)
            || same(&self.pencil_watch, recognizer)
    }

    fn button_shown(&self) -> bool {
        self.placement.as_ref().is_some_and(|p| p.button)
    }

    fn navigation_shown(&self) -> bool {
        self.placement.as_ref().is_none_or(|p| p.navigation)
    }

    /// The room the button floats in now.
    fn room(&self) -> Option<Room> {
        let root = self.root.load()?;
        let bounds = root.bounds();
        let (width, height) = (bounds.size.width, bounds.size.height);
        let whole = PageRect {
            x: 0.0,
            y: 0.0,
            width,
            height,
        };
        // While the bars show, the button stays over the page's part.
        let area = if self.navigation_shown() {
            self.layout
                .and_then(|layout| layout.page_rect(width, height))
                .unwrap_or(whole)
        } else {
            whole
        };
        let safe = insets(root.safeAreaInsets());
        Some(Room {
            window_width: width,
            window_height: height,
            area,
            safe,
            corners: corner_insets(&root).unwrap_or(safe),
            keyboard: self.keyboard,
        })
    }

    fn center(&self) -> Option<(f64, f64)> {
        self.dragging
            .or_else(|| self.room().map(|room| room.center(self.anchor)))
    }

    /// Puts the button at its place, or where a drag holds it.
    fn place_button(&mut self, animated: bool) {
        let shown = self.button_shown();
        self.button.setHidden(!shown);
        if !shown {
            return;
        }
        let Some((x, y)) = self.center() else {
            return;
        };
        let button = self.button.clone();
        let center = CGPoint::new(x, y);
        if animated {
            animate(move || button.setCenter(center));
        } else {
            button.setCenter(center);
        }
        self.fade();
    }

    /// Fades the button while Apple Pencil draws or hovers near it.
    fn fade(&mut self) {
        let center = self.center().unwrap_or((f64::NAN, f64::NAN));
        let faded = nav_button::faded(self.pencil_down, self.hover, center);
        if faded == self.faded {
            return;
        }
        self.faded = faded;
        let button = self.button.clone();
        let alpha = if faded { FADED_ALPHA } else { 1.0 };
        animate(move || button.setAlpha(alpha));
    }

    /// Dims the visible page while a sheet is open over it.
    fn dim(&mut self, mtm: MainThreadMarker) {
        let parts = self
            .placement
            .as_ref()
            .filter(|p| p.dimmed)
            .and_then(|p| p.visible.clone());
        if parts == self.dim_parts {
            return;
        }
        match &parts {
            Some(parts) => {
                if let Some(root) = self.root.load() {
                    let bounds = root.bounds();
                    self.dim.setFrame(bounds);
                    let mask = mask_view(mtm, bounds.size, parts);
                    self.dim.setMaskView(Some(&mask));
                }
                self.dim.setHidden(false);
            }
            None => {
                self.dim.setHidden(true);
                self.dim.setMaskView(None);
            }
        }
        self.dim_parts = parts;
    }

    /// Hides the status bar and lets the home indicator fade in the
    /// whole-screen layout.
    fn status_bar(&mut self, whole: bool) {
        if self.status_hidden == Some(whole) {
            return;
        }
        let Some(controller) = self.root.load().and_then(|root| controller(&root)) else {
            return;
        };
        // SAFETY: `respondsToSelector:`, and the root controller's own
        // BOOL setters (tao's controller adds them and updates the status
        // bar and home indicator), on the main thread.
        unsafe {
            let responds: bool =
                msg_send![&*controller, respondsToSelector: sel!(setPrefersStatusBarHidden:)];
            if responds {
                let () = msg_send![&*controller, setPrefersStatusBarHidden: whole];
            }
            let responds: bool = msg_send![
                &*controller,
                respondsToSelector: sel!(setPrefersHomeIndicatorAutoHidden:)
            ];
            if responds {
                let () = msg_send![&*controller, setPrefersHomeIndicatorAutoHidden: whole];
            }
        }
        self.status_hidden = Some(whole);
    }
}

/// The safe area adapted to the window's corners (iPadOS 26 window
/// controls), where the system has it.
fn corner_insets(root: &UIView) -> Option<Insets> {
    let class = class_named(c"UIViewLayoutRegion")?;
    // SAFETY: `respondsToSelector:`; UIViewLayoutRegion
    // `safeAreaLayoutRegionWithCornerAdaptation:` and UIView
    // `edgeInsetsForLayoutRegion:` (both iOS 26), guarded; main thread.
    unsafe {
        let responds: bool = msg_send![root, respondsToSelector: sel!(edgeInsetsForLayoutRegion:)];
        if !responds {
            return None;
        }
        let region: Retained<AnyObject> =
            msg_send![class, safeAreaLayoutRegionWithCornerAdaptation: ADAPT_HORIZONTAL];
        let raw: objc2_ui_kit::UIEdgeInsets = msg_send![root, edgeInsetsForLayoutRegion: &*region];
        Some(insets(raw))
    }
}

/// A mask that shows `parts` (in the masked view's coordinates) of a view
/// of `size`.
fn mask_view(mtm: MainThreadMarker, size: CGSize, parts: &[PageRect]) -> Retained<UIView> {
    let mask = plain_view(
        mtm,
        CGRect {
            origin: CGPoint::new(0.0, 0.0),
            size,
        },
    );
    let opaque = label_color();
    for part in parts {
        let piece = plain_view(mtm, cg_rect(*part));
        set_background(&piece, opaque.as_deref());
        mask.addSubview(&piece);
    }
    mask
}

/// Cuts page view `web` to `parts` (in its own coordinates), or shows all
/// of it for `None`.
pub(crate) fn mask(web: &UIView, parts: Option<&[PageRect]>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    match parts {
        Some(parts) => {
            let mask = mask_view(mtm, web.bounds().size, parts);
            web.setMaskView(Some(&mask));
        }
        None => web.setMaskView(None),
    }
}

/// Whether a touch at `point` (window points) goes to the page there.
fn takes_touch(point: CGPoint) -> bool {
    with_host(|host| {
        host.placement
            .as_ref()
            .is_some_and(|placement| placement.takes_touch(point.x, point.y))
    })
    .unwrap_or(false)
}

/// Whether `recognizer` takes `touch`: the button's take a finger or a
/// pointer inside the button; the page's take any touch outside it; the
/// Pencil's watcher takes every Pencil touch.
fn receives(recognizer: &AnyObject, touch: &AnyObject) -> bool {
    // SAFETY: UITouch `type`, on the main thread.
    let kind: isize = unsafe { msg_send![touch, type] };
    with_host(|host| {
        let Some(root) = host.root.load() else {
            return false;
        };
        // SAFETY: UITouch `locationInView:`, on the main thread.
        let at: CGPoint = unsafe { msg_send![touch, locationInView: &*root] };
        let on_button = host.button_shown() && {
            let frame = host.button.frame();
            at.x >= frame.origin.x
                && at.x < frame.origin.x + frame.size.width
                && at.y >= frame.origin.y
                && at.y < frame.origin.y + frame.size.height
        };
        if host.is_button_recognizer(recognizer) {
            on_button && matches!(kind, TOUCH_DIRECT | TOUCH_POINTER)
        } else if same(&host.page_tap, recognizer) || same(&host.page_drag, recognizer) {
            // A drag of the button is no touch on the page.
            !on_button
        } else {
            true
        }
    })
    .unwrap_or(false)
}

/// The navigation shortcut, Option-Command-T: the navigation shows if
/// hidden, hides if shown. While an applet fills the screen the bars never
/// show; the switcher opens instead.
pub(crate) fn toggle(app: &AppHandle) {
    let (applet, shown) =
        with_host(|host| (host.applet, host.navigation_shown())).unwrap_or((false, true));
    if applet {
        ops::open_switcher(app);
    } else {
        ops::set_navigation(app, !shown);
    }
}

/// The button was pressed (a tap, Space or Return, VoiceOver): the Back
/// button leaves the applet; the browsing button shows or hides the bars.
fn press(app: &AppHandle) {
    if with_host(|host| host.applet).unwrap_or(false) {
        if let Err(error) = ops::leave_applet(app) {
            eprintln!("zephium-mobile: the applet was not left: {error}");
        }
    } else {
        toggle(app);
    }
}

/// A long press on the Back button, or VoiceOver's action: the switcher.
fn hold(app: &AppHandle) {
    if with_host(|host| host.applet).unwrap_or(false) {
        ops::open_switcher(app);
    }
}

/// A drag of the button: it follows the finger, and settles at the
/// nearest place when let go.
fn drag(app: &AppHandle, phase: isize, point: CGPoint) {
    let settled = with_host(|host| match phase {
        STATE_BEGAN | STATE_CHANGED => {
            let bounds = host.root.load().map(|root| root.bounds());
            let (x, y) = bounds.map_or((point.x, point.y), |b| {
                (
                    point.x.clamp(0.0, b.size.width),
                    point.y.clamp(0.0, b.size.height),
                )
            });
            host.dragging = Some((x, y));
            host.place_button(false);
            None
        }
        _ => {
            let held = host.dragging.take()?;
            let anchor = host.room()?.nearest(held);
            host.anchor = anchor;
            host.place_button(true);
            Some((host.class, anchor))
        }
    })
    .flatten();
    if let Some((class, anchor)) = settled {
        ops::set_button_anchor(app, class, anchor);
    }
}

/// A tap or a scroll on the page hides the navigation the person asked for.
fn page_touched(app: &AppHandle) {
    ops::set_navigation(app, false);
}

/// The keyboard moved: keep the button above it.
fn keyboard_changed(notification: &AnyObject) {
    // SAFETY: NSNotification `name` and `userInfo`, NSDictionary
    // `objectForKey:`, NSValue `CGRectValue`, UIView `window`, UIWindow
    // `screen`, UIScreen `coordinateSpace` and UIView
    // `convertRect:fromCoordinateSpace:`, on the main thread.
    let covered = unsafe {
        let hiding = {
            let name: Retained<NSString> = msg_send![notification, name];
            name.isEqualToString(objc2_ui_kit::UIKeyboardWillHideNotification)
        };
        if hiding {
            Some(0.0)
        } else {
            let info: Option<Retained<AnyObject>> = msg_send![notification, userInfo];
            let value: Option<Retained<AnyObject>> = info.and_then(
                |info| msg_send![&*info, objectForKey: objc2_ui_kit::UIKeyboardFrameEndUserInfoKey],
            );
            let root = with_host(|host| host.root.load()).flatten();
            match (value, root) {
                (Some(value), Some(root)) => {
                    let frame: CGRect = msg_send![&*value, CGRectValue];
                    let window: Option<Retained<AnyObject>> = msg_send![&*root, window];
                    let screen: Option<Retained<AnyObject>> =
                        window.and_then(|window| msg_send![&*window, screen]);
                    screen.map(|screen| {
                        let space: Retained<AnyObject> = msg_send![&*screen, coordinateSpace];
                        let local: CGRect =
                            msg_send![&*root, convertRect: frame, fromCoordinateSpace: &*space];
                        let height = root.bounds().size.height;
                        if local.size.height > 0.0 && local.origin.y < height {
                            (height - local.origin.y).max(0.0)
                        } else {
                            0.0
                        }
                    })
                }
                _ => None,
            }
        }
    };
    if let Some(covered) = covered {
        with_host(|host| {
            host.keyboard = covered;
            host.place_button(true);
        });
    }
}

/// Makes the host in `root` once, over the chrome, with its button.
fn ensure(mtm: MainThreadMarker, app: &AppHandle, root: &UIView) {
    let exists = HOST.with_borrow(|host| {
        host.as_ref()
            .is_some_and(|host| host.root.load().is_some_and(|r| same(&r, root)))
    });
    if exists {
        return;
    }
    // The window host holds the chrome; the page host and the button go in
    // it over the chrome, so the shortcuts reach all of them.
    let window = super::keys::window_host(mtm, app, root);
    let bounds = window.bounds();
    let this = PageHost::alloc(mtm).set_ivars(());
    // SAFETY: UIView's designated initializer.
    let container: Retained<PageHost> = unsafe { msg_send![super(this), initWithFrame: bounds] };
    container.setAutoresizingMask(
        UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight,
    );
    window.addSubview(&container);

    let dim = plain_view(mtm, bounds);
    dim.setUserInteractionEnabled(false);
    dim.setHidden(true);
    set_background(&dim, dim_color().as_deref());
    container.addSubview(&dim);

    let (button, glyph) = make_button(mtm, app);
    window.addSubview(&button);

    let control = NavControl::alloc(mtm).set_ivars(ControlIvars { app: app.clone() });
    // SAFETY: NSObject's designated initializer.
    let control: Retained<NavControl> = unsafe { msg_send![super(control), init] };
    let made = (
        recognizer(c"UITapGestureRecognizer", &control, sel!(buttonTap:)),
        recognizer(c"UIPanGestureRecognizer", &control, sel!(buttonDrag:)),
        recognizer(c"UITapGestureRecognizer", &control, sel!(pageTouch:)),
        recognizer(c"UIPanGestureRecognizer", &control, sel!(pageTouch:)),
        recognizer(c"UIHoverGestureRecognizer", &control, sel!(hover:)),
        recognizer(c"UILongPressGestureRecognizer", &control, sel!(buttonHold:)),
    );
    let (
        Some(button_tap),
        Some(button_drag),
        Some(page_tap),
        Some(page_drag),
        Some(hover_watch),
        Some(button_hold),
    ) = made
    else {
        return;
    };
    for ours in [&button_tap, &button_drag, &button_hold] {
        touch_types(ours, &[TOUCH_DIRECT, TOUCH_POINTER]);
        // SAFETY: UIGestureRecognizer `setDelaysTouchesBegan:`: a touch on
        // the button never reaches the page or the chrome under it.
        unsafe {
            let () = msg_send![&**ours, setDelaysTouchesBegan: true];
        }
        ours.setEnabled(false);
        root.addGestureRecognizer(ours);
    }
    for ours in [&page_tap, &page_drag] {
        watching(ours);
        ours.setEnabled(false);
        container.addGestureRecognizer(ours);
    }
    watching(&hover_watch);
    root.addGestureRecognizer(&hover_watch);

    let watch = PencilWatch::alloc(mtm).set_ivars(WatchIvars { down: Cell::new(0) });
    // SAFETY: UIGestureRecognizer's designated initializer with no target.
    let pencil_watch: Retained<PencilWatch> = unsafe {
        msg_send![super(watch), initWithTarget: null_mut::<AnyObject>(), action: None::<Sel>]
    };
    touch_types(&pencil_watch, &[TOUCH_PENCIL]);
    watching(&pencil_watch);
    // SAFETY: UIGestureRecognizer `setDelegate:`, on the main thread.
    unsafe {
        let () = msg_send![&*pencil_watch, setDelegate: &*control];
    }
    root.addGestureRecognizer(&pencil_watch);

    observe_keyboard(&control);
    let switcher_action = switcher_action(&control);

    let class = device_class();
    let anchor = app.state::<Shared>().model().button.get(class);
    HOST.with_borrow_mut(|host| {
        *host = Some(Host {
            root: Weak::from(root),
            container,
            button,
            dim,
            _control: control,
            button_tap,
            button_drag,
            button_hold,
            glyph,
            switcher_action,
            applet: false,
            page_tap,
            page_drag,
            hover_watch,
            pencil_watch,
            class,
            anchor,
            layout: None,
            placement: None,
            dragging: None,
            keyboard: 0.0,
            pencil_down: false,
            hover: None,
            faded: false,
            status_hidden: None,
            dim_parts: None,
        });
    });
}

/// VoiceOver's "Show spaces and applets" action for the Back button, as a
/// long press does.
fn switcher_action(control: &NavControl) -> Option<Retained<AnyObject>> {
    let class = class_named(c"UIAccessibilityCustomAction")?;
    let name = NSString::from_str(nav_button::SWITCHER_ACTION);
    // SAFETY: UIAccessibilityCustomAction `initWithName:target:selector:`
    // with a method of the target that takes the action and returns BOOL;
    // the action holds its target weakly and `Host` keeps the target.
    unsafe {
        let made: Allocated<AnyObject> = msg_send![class, alloc];
        msg_send![made, initWithName: &*name, target: control, selector: sel!(switcherAction:)]
    }
}

fn observe_keyboard(control: &NavControl) {
    let Some(center_class) = class_named(c"NSNotificationCenter") else {
        return;
    };
    // SAFETY: NSNotificationCenter `defaultCenter` and
    // `addObserver:selector:name:object:` with a method of the observer
    // that takes the notification; the observer lives as long as the app.
    unsafe {
        let center: Retained<AnyObject> = msg_send![center_class, defaultCenter];
        for name in [
            objc2_ui_kit::UIKeyboardWillChangeFrameNotification,
            objc2_ui_kit::UIKeyboardWillHideNotification,
        ] {
            let () = msg_send![
                &*center,
                addObserver: control,
                selector: sel!(keyboard:),
                name: name,
                object: null_mut::<AnyObject>()
            ];
        }
    }
}

/// Moves page view `web`, just made in `root`, into the host. On the main
/// thread.
pub(crate) fn adopt(app: &AppHandle, root: &UIView, web: &UIView) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    ensure(mtm, app, root);
    with_host(|host| {
        host.container.insertSubview_belowSubview(web, &host.dim);
    });
}

/// The host for the window of `app`, made when missing; the view new page
/// views go in, when there is one.
pub(crate) fn prepare(app: &AppHandle) -> Option<Retained<UIView>> {
    let mtm = MainThreadMarker::new()?;
    let root = root_view(app)?;
    ensure(mtm, app, &root);
    Some(root)
}

/// The page host and the floating button, once made: the split's divider
/// and focus mark go between them (`super::split_host`). On the main thread.
pub(crate) fn layers() -> Option<(Retained<UIView>, Retained<UIView>)> {
    with_host(|host| {
        (
            host.container.clone().into_super(),
            host.button.clone().into_super(),
        )
    })
}

/// Whether a sheet of the chrome is open, as the chrome last reported. On
/// the main thread.
pub(crate) fn sheet_open() -> bool {
    HOST.try_with(|host| {
        host.try_borrow().ok().and_then(|host| {
            let layout = host.as_ref()?.layout.as_ref()?;
            Some(layout.overlay || layout.cover.is_some())
        })
    })
    .ok()
    .flatten()
    .unwrap_or(false)
}

/// The page shown now and how, and whether it is an applet that fills the
/// screen; the button, the dimming, the status bar and the recognizers
/// follow. On the main thread.
pub(crate) fn update(layout: Option<Layout>, placement: Option<Placement>, applet: bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    with_host(|host| {
        host.layout = layout;
        host.placement = placement;
        host.set_back(applet);
        let shown = host.button_shown();
        let navigation = host.navigation_shown();
        let dismissable = shown && navigation;
        host.button_tap.setEnabled(shown);
        host.button_drag.setEnabled(shown);
        host.button_hold.setEnabled(shown && applet);
        host.page_tap.setEnabled(dismissable);
        host.page_drag.setEnabled(dismissable);
        host.button.set_label(navigation, applet);
        host.dim(mtm);
        host.status_bar(layout.is_some_and(|layout| layout.whole));
        if !shown {
            host.dragging = None;
        }
        host.place_button(false);
    });
}

/// What the host shows now; a development check.
#[cfg(debug_assertions)]
pub(crate) fn describe() -> serde_json::Value {
    use serde_json::json;
    let rect = |r: CGRect| json!([r.origin.x, r.origin.y, r.size.width, r.size.height]);
    with_host(|host| {
        let root = host.root.load();
        let button = &host.button;
        // SAFETY: UIAccessibility getters, UIView `isFocused`, the root
        // controller's status bar getter (guarded) and `maskView`, on the
        // main thread.
        let (label, is_button, focusable, status_hidden) = unsafe {
            let label: Option<Retained<NSString>> = msg_send![&**button, accessibilityLabel];
            let traits: u64 = msg_send![&**button, accessibilityTraits];
            let is_button = traits & objc2_ui_kit::UIAccessibilityTraitButton != 0;
            let focusable: bool = msg_send![&**button, canBecomeFocused];
            let status = root.as_deref().and_then(controller).map(|c| {
                let hidden: bool = msg_send![&*c, prefersStatusBarHidden];
                hidden
            });
            (label.map(|l| l.to_string()), is_button, focusable, status)
        };
        let pages: Vec<serde_json::Value> = host
            .container
            .subviews()
            .iter()
            .filter(|view| !same(view, &host.dim))
            .map(|view| {
                let mask = view.maskView().map(|mask| {
                    mask.subviews()
                        .iter()
                        .map(|part| rect(part.frame()))
                        .collect::<Vec<_>>()
                });
                json!({"frame": rect(view.frame()), "hidden": view.isHidden(), "mask": mask})
            })
            .collect();
        let probe = |x: f64, y: f64| {
            let point = CGPoint::new(x, y);
            json!({"at": [x, y], "page": takes_touch_locked(host, point)})
        };
        let bounds = root.as_ref().map(|r| r.bounds());
        let probes: Vec<serde_json::Value> = bounds
            .map(|b| {
                let (w, h) = (b.size.width, b.size.height);
                // The far right and bottom show a placement left at an
                // old, smaller window size.
                vec![
                    probe(w / 2.0, 4.0),
                    probe(w / 2.0, h / 2.0),
                    probe(w / 2.0, h - 4.0),
                    probe(4.0, h / 2.0),
                    probe(w - 4.0, h / 2.0),
                    probe(w / 2.0, h - 60.0),
                ]
            })
            .unwrap_or_default();
        // SAFETY: UIGestureRecognizer `allowedTouchTypes` and NSObject
        // `description`, on the main thread.
        let types = |r: &UIGestureRecognizer| unsafe {
            let list: Option<Retained<AnyObject>> = msg_send![r, allowedTouchTypes];
            let text: Option<Retained<NSString>> = list.and_then(|l| msg_send![&*l, description]);
            text.map(|t| t.to_string().replace(['\n', ' '], ""))
        };
        json!({
            "button": {
                "shown": !button.isHidden(),
                "frame": rect(button.frame()),
                "alpha": button.alpha(),
                "label": label,
                "isButtonTrait": is_button,
                "focusable": focusable,
                "anchor": host.anchor,
                "class": format!("{:?}", host.class),
                "tapTouchTypes": types(&host.button_tap),
                "dragTouchTypes": types(&host.button_drag),
                "tapEnabled": host.button_tap.isEnabled(),
                "holdEnabled": host.button_hold.isEnabled(),
                "back": host.applet,
            },
            "pencilWatchTouchTypes": types(&host.pencil_watch),
            "pageDismissEnabled": host.page_tap.isEnabled(),
            "navigation": host.navigation_shown(),
            "placement": host.placement.as_ref().map(|p| json!({
                "frame": [p.frame.x, p.frame.y, p.frame.width, p.frame.height],
                "visible": p.visible.as_ref().map(|v| v.iter().map(|r| [r.x, r.y, r.width, r.height]).collect::<Vec<_>>()),
                "touches": p.touches,
                "dimmed": p.dimmed,
            })),
            "dim": {"hidden": host.dim.isHidden(), "parts": host.dim_parts.as_ref().map(|v| v.iter().map(|r| [r.x, r.y, r.width, r.height]).collect::<Vec<_>>())},
            "pages": pages,
            "probes": probes,
            "statusBarHidden": status_hidden,
            "keyboard": host.keyboard,
            "corners": root.as_deref().and_then(corner_insets).map(|c| [c.top, c.right, c.bottom, c.left]),
            "safe": root.as_ref().map(|r| { let s = r.safeAreaInsets(); [s.top, s.right, s.bottom, s.left] }),
            "window": bounds.map(rect),
        })
    })
    .unwrap_or(serde_json::Value::Null)
}

#[cfg(debug_assertions)]
fn takes_touch_locked(host: &Host, point: CGPoint) -> bool {
    host.placement
        .as_ref()
        .is_some_and(|placement| placement.takes_touch(point.x, point.y))
}

/// A press of the button as VoiceOver and Full Keyboard Access make it:
/// through its `accessibilityActivate`; a development check.
#[cfg(debug_assertions)]
pub(crate) fn fake_press(_app: &AppHandle) {
    let button = with_host(|host| host.button.clone());
    if let Some(button) = button {
        // SAFETY: UIAccessibility `accessibilityActivate`, on the main
        // thread.
        let _: bool = unsafe { msg_send![&*button, accessibilityActivate] };
    }
}

/// A drag of the button from its place to `to`; a development check.
#[cfg(debug_assertions)]
pub(crate) fn fake_drag(app: &AppHandle, to: (f64, f64)) {
    drag(app, STATE_BEGAN, CGPoint::new(to.0, to.1));
    drag(app, STATE_ENDED, CGPoint::new(to.0, to.1));
}

/// A tap on the page; a development check.
#[cfg(debug_assertions)]
pub(crate) fn fake_page_touch(app: &AppHandle) {
    page_touched(app);
}

/// Apple Pencil down or up, or hovering at a window point; a development
/// check.
#[cfg(debug_assertions)]
pub(crate) fn fake_pencil(down: bool, hover: Option<(f64, f64)>) {
    with_host(|host| {
        host.pencil_down = down;
        host.hover = hover;
        host.fade();
    });
}
