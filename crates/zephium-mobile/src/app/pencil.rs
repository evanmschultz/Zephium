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
//! Only the active tab's page receives the event, and only while it is shown.

use std::cell::RefCell;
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

use super::pages;
use crate::pencil_event::{
    event_unix_ms, script, Dedup, Detail, Hover, Kind, Phase, PreferredAction, SAME_EVENT_SECONDS,
    SAME_TAP_SECONDS,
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
        })
    }
}

thread_local! {
    /// The one delegate of every interaction; interactions hold it weakly.
    static DELEGATE: RefCell<Option<Retained<PencilDelegate>>> = const { RefCell::new(None) };
    static DEDUP: RefCell<Dedup> = RefCell::new(Dedup::default());
}

/// Seconds since boot, on UIKit's event clock.
fn uptime() -> f64 {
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

fn now_unix_ms() -> f64 {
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

/// Gives page view `web`, and once the window's root view that holds it,
/// a pencil interaction. The views keep their interactions.
pub(crate) fn attach(mtm: MainThreadMarker, app: &AppHandle, web: &UIView) {
    add_interaction(mtm, app, web);
    if let Some(root) = web.superview() {
        if !has_pencil_interaction(&root) {
            add_interaction(mtm, app, &root);
        }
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
    };
    let preferred = PreferredAction::from_raw(raw.0);
    let time = event_unix_ms(now_unix_ms(), uptime(), input.uptime);
    pages::run_in_active(app, move |web| {
        let hover = input.hover.and_then(|pose| {
            let page: &UIView = web;
            let point = match &pose.view {
                Some(from) => from.convertPoint_toView(pose.point, Some(page)),
                None => pose.point,
            };
            // SAFETY: `scrollView` of a live WKWebView, on the main thread.
            let scroll: Retained<UIScrollView> = unsafe { msg_send![web, scrollView] };
            Hover::from_view(
                point.x,
                point.y,
                scroll.zoomScale(),
                pose.altitude,
                pose.azimuth,
            )
        });
        script(&Detail::new(
            input.kind,
            input.phase,
            preferred,
            hover,
            time,
        ))
    });
}

/// Sends a made-up pencil event through the same path as UIKit's; a
/// development check. `hover` is a point in the page view.
#[cfg(debug_assertions)]
pub(crate) fn fake(app: &AppHandle, kind: Kind, phase: Phase, hover: Option<(f64, f64)>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let hover = hover.map(|(x, y)| Pose {
        view: None,
        point: CGPoint::new(x, y),
        altitude: 0.8,
        azimuth: 0.5,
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
