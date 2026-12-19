//! Apple Pencil double-tap and squeeze for web pages: every page view hears
//! them as the `applet-pencil` event (see `crate::pencil_event`).
//!
//! UIKit calls a `UIPencilInteraction`'s delegate when "the interaction's
//! view is in a visible view hierarchy" (UIPencilInteraction.h); it names no
//! focus or first responder. So the window's root view, which holds the
//! chrome and every page view and is always visible, gets one interaction,
//! and each page view gets its own as well, in case WebKit's content view
//! ever keeps the event to its own view. Whichever fires first is sent; the
//! same event seen by a second interaction is dropped by its timestamp.
//! The shown page under the pencil's hover point receives the event, in a
//! split either pane; with no point over a page, the active tab's page
//! receives it, with no point, and only while it is shown.
//!
//! Hover and touch samples, the page's calls and the ink surface live in
//! `pencil_page.rs`; this file also holds what both share: the clocks, the
//! coordinate conversion and what the app has learned of the pencil.

use std::cell::{Cell, RefCell};
use std::time::{SystemTime, UNIX_EPOCH};

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, NSObject, ProtocolObject};
use objc2::{define_class, msg_send, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_core_foundation::CGPoint;
use objc2_foundation::NSObjectProtocol;
use objc2_ui_kit::{
    UIInteraction, UIPencilHoverPose, UIPencilInteraction, UIPencilInteractionDelegate,
    UIPencilInteractionSqueeze, UIPencilInteractionTap, UIScrollView, UIView,
};
use tauri::AppHandle;
use wry::WryWebView;

use super::pages;
use crate::pencil_event::{
    document_point, event_unix_ms, script, Capabilities, Dedup, Detail, Hover, Kind, Phase,
    PreferredAction, SAME_EVENT_SECONDS, SAME_TAP_SECONDS,
};

pub(crate) struct PencilIvars {
    app: AppHandle,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ZephiumPencilDelegate"]
    #[ivars = PencilIvars]
    pub(crate) struct PencilDelegate;

    // The delegate methods are plain methods: the protocol's runtime copy
    // before iOS 17.5 lacks the tap and squeeze methods, and UIKit asks
    // `respondsToSelector:` for each. From 17.5 UIKit calls
    // `pencilInteraction:didReceiveTap:` and never the older tap method.
    impl PencilDelegate {
        #[unsafe(method(pencilInteractionDidTap:))]
        fn did_tap(&self, _interaction: &UIPencilInteraction) {
            self.deliver(Input {
                kind: Kind::Tap,
                phase: Phase::Ended,
                uptime: uptime(),
                window: SAME_TAP_SECONDS,
                hover: None,
            });
        }

        #[unsafe(method(pencilInteraction:didReceiveTap:))]
        fn did_receive_tap(&self, interaction: &UIPencilInteraction, tap: &UIPencilInteractionTap) {
            self.deliver(Input {
                kind: Kind::Tap,
                phase: Phase::Ended,
                uptime: tap.timestamp(),
                window: SAME_EVENT_SECONDS,
                hover: Pose::of(interaction, tap.hoverPose()),
            });
        }

        #[unsafe(method(pencilInteraction:didReceiveSqueeze:))]
        fn did_receive_squeeze(
            &self,
            interaction: &UIPencilInteraction,
            squeeze: &UIPencilInteractionSqueeze,
        ) {
            let Some(phase) = Phase::from_raw(squeeze.phase().0) else {
                return;
            };
            self.deliver(Input {
                kind: Kind::Squeeze,
                phase,
                uptime: squeeze.timestamp(),
                window: SAME_EVENT_SECONDS,
                hover: Pose::of(interaction, squeeze.hoverPose()),
            });
        }
    }

    unsafe impl NSObjectProtocol for PencilDelegate {}

    unsafe impl UIPencilInteractionDelegate for PencilDelegate {}
);

/// One pencil event as UIKit reported it.
pub(crate) struct Input {
    kind: Kind,
    phase: Phase,
    /// Seconds since boot, UIKit's event clock.
    uptime: f64,
    /// Deliveries this close in time are the same event.
    window: f64,
    hover: Option<Pose>,
}

/// Where the pencil hovered, in the coordinates of `view`; `None` means
/// the page view's own coordinates.
struct Pose {
    view: Option<Retained<UIView>>,
    point: CGPoint,
    altitude: f64,
    azimuth: f64,
    roll: f64,
    z: f64,
}

impl Pose {
    fn of(
        interaction: &UIPencilInteraction,
        pose: Option<Retained<UIPencilHoverPose>>,
    ) -> Option<Self> {
        let pose = pose?;
        Some(Self {
            view: interaction.view(),
            point: pose.location(),
            altitude: pose.altitudeAngle(),
            azimuth: pose.azimuthAngle(),
            // UIPencilHoverPose (iOS 17.5, like the pose itself): 0 for a
            // pencil without roll; z 0 at the glass to 1 at the range's edge.
            roll: pose.rollAngle(),
            z: pose.zOffset(),
        })
    }
}

thread_local! {
    /// The one delegate of every interaction; interactions hold it weakly.
    static DELEGATE: RefCell<Option<Retained<PencilDelegate>>> = const { RefCell::new(None) };
    static DEDUP: RefCell<Dedup> = RefCell::new(Dedup::default());
    /// What the app has seen the pencil do in this run; each new page view
    /// starts its `appletHost.pencil` from it.
    static CAPABILITIES: Cell<Capabilities> = Cell::new(Capabilities::default());
}

/// What the app has seen the pencil do so far.
pub(crate) fn capabilities() -> Capabilities {
    CAPABILITIES.get()
}

/// Learns from events sent to a page; what is new seeds every page view's
/// next documents.
pub(crate) fn learn(details: &[Detail]) {
    let mut caps = CAPABILITIES.get();
    let mut changed = false;
    for detail in details {
        changed |= caps.learn(detail);
    }
    if changed {
        CAPABILITIES.set(caps);
        super::pencil_page::reseed(caps);
    }
}

/// The scroll view of page view `web`.
pub(crate) fn scroll_view(web: &WryWebView) -> Retained<UIScrollView> {
    // SAFETY: `scrollView` of a live WKWebView, nonnull per WKWebView.h, on
    // the main thread.
    unsafe { msg_send![web, scrollView] }
}

/// The document point (CSS px) of `point` in `from`, a view in the same
/// window as page view `web`: through the scroll view, whose own
/// coordinates include the scroll offset and the content insets, then
/// divided by its zoom scale.
pub(crate) fn document_point_of(
    web: &WryWebView,
    from: &UIView,
    point: CGPoint,
) -> Option<(f64, f64)> {
    let scroll = scroll_view(web);
    let in_scroll = from.convertPoint_toView(point, Some(&scroll));
    document_point(in_scroll.x, in_scroll.y, scroll.zoomScale())
}

/// Seconds since boot, on UIKit's event clock.
pub(crate) fn uptime() -> f64 {
    let Some(class) = AnyClass::get(c"NSProcessInfo") else {
        return 0.0;
    };
    // SAFETY: NSProcessInfo `processInfo` and `systemUptime`, documented
    // as thread safe.
    unsafe {
        let info: Retained<NSObject> = msg_send![class, processInfo];
        msg_send![&*info, systemUptime]
    }
}

pub(crate) fn now_unix_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64() * 1000.0)
}

impl PencilDelegate {
    fn shared(mtm: MainThreadMarker, app: &AppHandle) -> Retained<Self> {
        DELEGATE.with_borrow_mut(|delegate| {
            delegate
                .get_or_insert_with(|| {
                    let this = Self::alloc(mtm).set_ivars(PencilIvars { app: app.clone() });
                    // SAFETY: NSObject's designated initializer.
                    unsafe { msg_send![super(this), init] }
                })
                .clone()
        })
    }

    fn deliver(&self, input: Input) {
        deliver(&self.ivars().app, self.mtm(), input);
    }
}

fn add_interaction(mtm: MainThreadMarker, app: &AppHandle, view: &UIView) {
    let delegate = PencilDelegate::shared(mtm, app);
    let interaction = UIPencilInteraction::new(mtm);
    interaction.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    view.addInteraction(ProtocolObject::from_ref(&*interaction));
}

fn has_pencil_interaction(view: &UIView) -> bool {
    view.interactions().iter().any(|interaction| {
        // SAFETY: NSObject `isKindOfClass:` with a class object.
        unsafe { msg_send![&*interaction, isKindOfClass: UIPencilInteraction::class()] }
    })
}

/// Gives page view `web`, and once the window's root view `root` that
/// holds the chrome and the pages, a pencil interaction. The views keep
/// their interactions.
pub(crate) fn attach(mtm: MainThreadMarker, app: &AppHandle, web: &UIView, root: &UIView) {
    add_interaction(mtm, app, web);
    if !has_pencil_interaction(root) {
        add_interaction(mtm, app, root);
    }
}

/// Sends one pencil event to the active page, once. On the main thread.
fn deliver(app: &AppHandle, mtm: MainThreadMarker, input: Input) {
    let first = DEDUP
        .with_borrow_mut(|dedup| dedup.first(input.kind, input.phase, input.uptime, input.window));
    if !first {
        return;
    }
    let raw = match input.kind {
        Kind::Tap => UIPencilInteraction::preferredTapAction(mtm),
        Kind::Squeeze => UIPencilInteraction::preferredSqueezeAction(mtm),
        // Hover and samples come from `pencil_page`, never from here.
        Kind::Hover | Kind::Sample => return,
    };
    let preferred = PreferredAction::from_raw(raw.0);
    let time = event_unix_ms(now_unix_ms(), uptime(), input.uptime);
    // The page under the pencil gets the event, in a split either pane; with
    // no page under it, the active one gets it without the point.
    // A made-up pose (the development driver) has no view: its point is in
    // the active page's view, so it stays with the active page.
    let at = input
        .hover
        .as_ref()
        .and_then(|pose| pose.view.clone().map(|view| (view, pose.point)));
    let made_up = input.hover.as_ref().is_some_and(|pose| pose.view.is_none());
    let at_ref = at.as_ref().map(|(view, point)| (&**view, *point));
    pages::run_in_pencil_target(app, at_ref, move |web, with_point| {
        let keep = with_point || made_up;
        let hover = input.hover.filter(|_| keep).and_then(|pose| {
            let page: &UIView = web;
            let from = pose.view.as_deref().unwrap_or(page);
            Hover::new(
                document_point_of(web, from, pose.point)?,
                pose.altitude,
                pose.azimuth,
                Some(pose.roll),
                Some(pose.z),
            )
        });
        let detail = Detail::new(input.kind, input.phase, preferred, hover, time);
        learn(&[detail]);
        script(&[detail])
    });
}

/// Sends a made-up pencil event through the same path as UIKit's; a
/// development check. `hover` is a point in the page view.
#[cfg(debug_assertions)]
pub(crate) fn fake(app: &AppHandle, kind: Kind, phase: Phase, hover: Option<FakePose>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let hover = hover.map(|pose| Pose {
        view: None,
        point: CGPoint::new(pose.x, pose.y),
        altitude: 0.8,
        azimuth: 0.5,
        roll: pose.roll,
        z: pose.z,
    });
    deliver(
        app,
        mtm,
        Input {
            kind,
            phase,
            uptime: uptime(),
            window: SAME_EVENT_SECONDS,
            hover,
        },
    );
}

/// A made-up pencil pose for the development driver: a point in the page
/// view, a roll in radians and a z from 0 to 1.
#[cfg(debug_assertions)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct FakePose {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) roll: f64,
    pub(crate) z: f64,
}
