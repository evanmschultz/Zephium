//! What a page asks of Apple Pencil, for its own page view only: hover and
//! touch-sample streams, a Pencil Pro haptic, and the ink surface. The page
//! calls `window.appletHost`'s functions (`crate::pencil_event::
//! support_script`), which post a JSON string to this view's script message
//! handler; `crate::pencil_host` decides what passes.
//!
//! Why this handler and not wry's IPC: each page view gets its own
//! `WKScriptMessageHandler` on its own `WKUserContentController`, under one
//! name. It holds the tab's id and nothing else; it takes a message only
//! from the main frame, only as a short string that parses as exactly one of
//! the three calls, and only within a rate limit. Its only effects are on
//! this page view: two gesture recognizers, a haptic at a point, and the ink
//! settings below. The Tauri bridge, the chrome and every other app
//! function stay out of reach: page views carry no wry IPC handler at all.
//!
//! Streams and ink end when the page's document changes (WebKit's commit of
//! a new main-frame document, including back and forward) and when the tab
//! closes. A page that wants them again asks again.
//!
//! Our recognizers never take a touch from the page: they never leave the
//! possible state, cancel no touches, delay none, and recognize alongside
//! every other recognizer. The hover recognizer only reads the pose; the
//! sample recognizer only reads Apple Pencil touches.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ptr::null;

use block2::Block;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, AnyProtocol, Bool, NSObject, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_core_foundation::CGPoint;
use objc2_foundation::{NSArray, NSError, NSNumber, NSObjectProtocol, NSString};
use objc2_ui_kit::{
    UIGestureRecognizer, UIGestureRecognizerDelegate, UIHoverGestureRecognizer,
    UIScribbleInteractionDelegate, UIView,
};
use objc2_web_kit::{WKScriptMessageHandler, WKUserContentController};
use tauri::{AppHandle, Manager};
use wry::{WebViewExtIOS, WryWebView};

use super::pencil::{self, document_point_of, now_unix_ms, scroll_view, uptime};
use super::Shared;
use crate::pencil_event::{
    document_point, event_unix_ms, is_pencil_pose, script, scroll_point, support_script,
    Capabilities, Detail, Hover, HoverGate, Phase, MAX_SAMPLES_PER_SCRIPT, MESSAGE_HANDLER,
};
use crate::pencil_host::{ink_script, HostCall, RateLimit, Refusal, MAX_MESSAGE_BYTES};

/// `UITouchTypePencil` (UITouch.h).
const TOUCH_PENCIL: isize = 2;
/// `UIGestureRecognizerStateFailed` (UIGestureRecognizer.h).
const STATE_FAILED: isize = 5;
/// Display rate when the screen does not say.
const DEFAULT_FPS: f64 = 60.0;
/// `WKUserScriptInjectionTimeAtDocumentStart` (WKUserScript.h).
const INJECT_AT_DOCUMENT_START: isize = 0;
/// The content world the ink style sheet is added from.
const APP_WORLD: &str = "zephium";

pub(crate) struct ControlIvars {
    id: String,
    web: Weak<WryWebView>,
    gate: RefCell<HoverGate>,
    /// Seconds per display frame, read when hover starts.
    frame: Cell<f64>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ZephiumPencilPageControl"]
    #[ivars = ControlIvars]
    /// One page view's script message handler, hover target, and the
    /// delegate of its recognizers and Scribble interactions.
    pub(crate) struct PageControl;

    // Plain methods: UIKit and WebKit ask `respondsToSelector:` for each.
    impl PageControl {
        #[unsafe(method(hover:))]
        fn hover(&self, recognizer: &UIHoverGestureRecognizer) {
            self.hovered(recognizer);
        }

        #[unsafe(method(gestureRecognizer:shouldRecognizeSimultaneouslyWithGestureRecognizer:))]
        fn simultaneous(&self, _ours: &AnyObject, _other: &AnyObject) -> Bool {
            Bool::YES
        }

        #[unsafe(method(scribbleInteraction:shouldBeginAtLocation:))]
        fn scribble_may_begin(&self, _interaction: &AnyObject, _location: CGPoint) -> Bool {
            Bool::NO
        }
    }

    unsafe impl NSObjectProtocol for PageControl {}

    // The protocol's required method sits in its own block: a debug build
    // checks it there when the class is registered, and aborts otherwise.
    unsafe impl WKScriptMessageHandler for PageControl {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _controller: &AnyObject, message: &AnyObject) {
            let call = read_message(message);
            apply(&self.ivars().id, call);
        }
    }
    unsafe impl UIGestureRecognizerDelegate for PageControl {}
    unsafe impl UIScribbleInteractionDelegate for PageControl {}
);

pub(crate) struct SampleIvars {
    web: Weak<WryWebView>,
    /// Pencil touches down now.
    down: Cell<usize>,
}

define_class!(
    #[unsafe(super(UIGestureRecognizer, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ZephiumPencilSampleRecognizer"]
    #[ivars = SampleIvars]
    /// Reads Apple Pencil touches on a page view and recognizes nothing.
    pub(crate) struct SampleRecognizer;

    impl SampleRecognizer {
        #[unsafe(method(touchesBegan:withEvent:))]
        fn touches_began(&self, touches: &AnyObject, event: &AnyObject) {
            // SAFETY: UIGestureRecognizerSubclass.h: subclasses call super.
            unsafe {
                let () = msg_send![super(self), touchesBegan: touches, withEvent: event];
            }
            self.touched(touches, event, Phase::Began);
        }

        #[unsafe(method(touchesMoved:withEvent:))]
        fn touches_moved(&self, touches: &AnyObject, event: &AnyObject) {
            // SAFETY: as above.
            unsafe {
                let () = msg_send![super(self), touchesMoved: touches, withEvent: event];
            }
            self.touched(touches, event, Phase::Changed);
        }

        #[unsafe(method(touchesEnded:withEvent:))]
        fn touches_ended(&self, touches: &AnyObject, event: &AnyObject) {
            // SAFETY: as above.
            unsafe {
                let () = msg_send![super(self), touchesEnded: touches, withEvent: event];
            }
            self.touched(touches, event, Phase::Ended);
        }

        #[unsafe(method(touchesCancelled:withEvent:))]
        fn touches_cancelled(&self, touches: &AnyObject, event: &AnyObject) {
            // SAFETY: as above.
            unsafe {
                let () = msg_send![super(self), touchesCancelled: touches, withEvent: event];
            }
            self.touched(touches, event, Phase::Cancelled);
        }

        /// UIKit resets a recognizer after it ends, fails or is cancelled
        /// (also when a touch it saw is cancelled with no Ended reaching
        /// it): the next stroke counts its Pencil touches from zero.
        #[unsafe(method(reset))]
        fn reset(&self) {
            // SAFETY: UIGestureRecognizerSubclass.h: subclasses call super.
            unsafe {
                let () = msg_send![super(self), reset];
            }
            self.ivars().down.set(0);
        }
    }

    unsafe impl NSObjectProtocol for SampleRecognizer {}
);

/// What ink mode changed, to put back exactly.
struct Ink {
    link_preview: bool,
    /// Drag interactions that were enabled and are now off.
    drags: Vec<Retained<AnyObject>>,
    /// Scribble interactions added, with their views.
    scribbles: Vec<(Retained<UIView>, Retained<AnyObject>)>,
}

/// One page view's Pencil state.
struct View {
    control: Retained<PageControl>,
    controller: Retained<WKUserContentController>,
    hover: Option<Retained<UIHoverGestureRecognizer>>,
    samples: Option<Retained<SampleRecognizer>>,
    ink: Option<Ink>,
    limit: RateLimit,
    feedback: Option<Retained<AnyObject>>,
    #[cfg(debug_assertions)]
    refused: Vec<String>,
}

thread_local! {
    static VIEWS: RefCell<HashMap<String, View>> = RefCell::new(HashMap::new());
}

/// `object respondsToSelector: selector`.
fn responds(object: &AnyObject, selector: Sel) -> bool {
    // SAFETY: NSObject `respondsToSelector:`.
    unsafe { msg_send![object, respondsToSelector: selector] }
}

/// Runs `js` in the page world of `web`'s main frame, unless the view is
/// hidden. No result is needed.
fn run(web: &WryWebView, js: &str) {
    if web.isHidden() {
        return;
    }
    let js = NSString::from_str(js);
    // SAFETY: WKWebView `evaluateJavaScript:completionHandler:` with a
    // string and no handler (nullable), on the main thread.
    unsafe {
        let () = msg_send![
            web,
            evaluateJavaScript: &*js,
            completionHandler: null::<Block<dyn Fn(*mut AnyObject, *mut NSError)>>()
        ];
    }
}

/// Runs `js` in the main frame of `web` from the app's own content world:
/// the page's scripts cannot see its variables and the page's Content
/// Security Policy does not apply to it.
fn run_in_app_world(web: &WryWebView, js: &str) {
    let Some(worlds) = AnyClass::get(c"WKContentWorld") else {
        return;
    };
    let js = NSString::from_str(js);
    let name = NSString::from_str(APP_WORLD);
    // SAFETY: WKContentWorld `worldWithName:` and WKWebView
    // `evaluateJavaScript:inFrame:inContentWorld:completionHandler:` (iOS
    // 14; nil frame is the main frame, the handler is nullable), on the main
    // thread.
    unsafe {
        let world: Option<Retained<AnyObject>> = msg_send![worlds, worldWithName: &*name];
        let Some(world) = world else {
            return;
        };
        let () = msg_send![
            web,
            evaluateJavaScript: &*js,
            inFrame: null::<AnyObject>(),
            inContentWorld: &*world,
            completionHandler: null::<Block<dyn Fn(*mut AnyObject, *mut NSError)>>()
        ];
    }
}

/// Seconds per frame of the screen showing `web`.
fn frame_seconds(web: &WryWebView) -> f64 {
    // SAFETY: UIView `window` (nullable), UIWindow `screen` and UIScreen
    // `maximumFramesPerSecond` (NSInteger), on the main thread.
    let fps: isize = unsafe {
        let window: Option<Retained<AnyObject>> = msg_send![web, window];
        match window {
            Some(window) => {
                let screen: Option<Retained<AnyObject>> = msg_send![&*window, screen];
                screen.map_or(0, |screen| msg_send![&*screen, maximumFramesPerSecond])
            }
            None => 0,
        }
    };
    let fps = if fps > 0 { fps as f64 } else { DEFAULT_FPS };
    1.0 / fps
}

/// Checks a script message: main frame, a short string, one known call.
fn read_message(message: &AnyObject) -> Result<HostCall, Refusal> {
    // SAFETY: WKScriptMessage `frameInfo` and `body`, WKFrameInfo
    // `isMainFrame`, on the main thread. Both getters are read as nullable:
    // a page can post `undefined`.
    unsafe {
        let frame: Option<Retained<AnyObject>> = msg_send![message, frameInfo];
        let main: bool = frame.is_some_and(|frame| msg_send![&*frame, isMainFrame]);
        if !main {
            return Err(Refusal::Frame);
        }
        let body: Option<Retained<AnyObject>> = msg_send![message, body];
        let text = body
            .and_then(|body| body.downcast::<NSString>().ok())
            .ok_or(Refusal::Shape)?;
        if text.length() > MAX_MESSAGE_BYTES {
            return Err(Refusal::Shape);
        }
        HostCall::parse(&text.to_string())
    }
}

/// Applies one checked call to page view `id`.
fn apply(id: &str, call: Result<HostCall, Refusal>) {
    let _ = VIEWS.try_with(|views| {
        let Ok(mut views) = views.try_borrow_mut() else {
            return;
        };
        let Some(view) = views.get_mut(id) else {
            return;
        };
        let call = call.and_then(|call| {
            if view.limit.allow(uptime()) {
                Ok(call)
            } else {
                Err(Refusal::Rate)
            }
        });
        match call {
            Ok(HostCall::Stream { hover, samples }) => view.set_streams(hover, samples),
            Ok(HostCall::Feedback { x, y, .. }) => view.snap(x, y),
            Ok(HostCall::Ink { on }) => view.set_ink(on),
            #[cfg(debug_assertions)]
            Err(refusal) => {
                if view.refused.len() < 32 {
                    view.refused.push(format!("{refusal:?}"));
                }
            }
            #[cfg(not(debug_assertions))]
            Err(_) => {}
        }
    });
}

impl PageControl {
    fn new(mtm: MainThreadMarker, id: String, web: &WryWebView) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ControlIvars {
            id,
            web: Weak::from(web),
            gate: RefCell::new(HoverGate::default()),
            frame: Cell::new(1.0 / DEFAULT_FPS),
        });
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }

    fn hovered(&self, recognizer: &UIHoverGestureRecognizer) {
        let Some(web) = self.ivars().web.load() else {
            return;
        };
        // SAFETY: UIGestureRecognizer `state` (NSInteger), on the main thread.
        let state: isize = unsafe { msg_send![recognizer, state] };
        let Some(phase) = Phase::from_recognizer_state(state) else {
            return;
        };
        let scroll = scroll_view(&web);
        let point = recognizer.locationInView(Some(&scroll));
        let page: &UIView = &web;
        // UIHoverGestureRecognizer.h: zOffset 16.1, altitude and azimuth
        // 16.4 (this app needs 17), roll 17.5.
        let roll = responds(recognizer, sel!(rollAngle)).then(|| recognizer.rollAngle());
        let pose = HoverPose {
            point: document_point(point.x, point.y, scroll.zoomScale()),
            altitude: recognizer.altitudeAngle(),
            azimuth: recognizer.azimuthAngleInView(Some(page)),
            roll,
            z: recognizer.zOffset(),
        };
        self.send_hover(&web, phase, pose, uptime());
    }

    fn send_hover(&self, web: &WryWebView, phase: Phase, pose: HoverPose, at: f64) {
        let pencil = is_pencil_pose(pose.altitude, pose.z);
        let frame = self.ivars().frame.get();
        let Some(phase) = self
            .ivars()
            .gate
            .borrow_mut()
            .admit(phase, pencil, at, frame)
        else {
            return;
        };
        let Some(point) = pose.point else {
            return;
        };
        let Some(hover) = Hover::new(point, pose.altitude, pose.azimuth, pose.roll, Some(pose.z))
        else {
            return;
        };
        let time = event_unix_ms(now_unix_ms(), uptime(), at);
        let detail = Detail::hover(phase, hover, time);
        pencil::learn(&[detail]);
        run(web, &script(&[detail]));
    }
}

/// A hover pose read from UIKit; `point` in document CSS px.
#[derive(Debug, Clone, Copy)]
struct HoverPose {
    point: Option<(f64, f64)>,
    altitude: f64,
    azimuth: f64,
    roll: Option<f64>,
    z: f64,
}

/// One touch sample read from UIKit.
#[derive(Debug, Clone, Copy)]
struct Sample {
    phase: Phase,
    /// In the page view's scroll view.
    point: CGPoint,
    roll: Option<f64>,
    /// Seconds since boot.
    uptime: f64,
}

impl SampleRecognizer {
    fn new(mtm: MainThreadMarker, web: &WryWebView) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(SampleIvars {
            web: Weak::from(web),
            down: Cell::new(0),
        });
        // SAFETY: UIGestureRecognizer `init` (UIGestureRecognizer.h), no
        // target or action.
        unsafe { msg_send![super(this), init] }
    }

    fn touched(&self, touches: &AnyObject, event: &AnyObject, phase: Phase) {
        let samples = self.read(touches, event, phase);
        let down = self.ivars().down.get();
        let down = match phase {
            Phase::Began => down + samples.touches,
            Phase::Changed => down,
            Phase::Ended | Phase::Cancelled => down.saturating_sub(samples.touches),
        };
        self.ivars().down.set(down);
        if down == 0 && matches!(phase, Phase::Ended | Phase::Cancelled) {
            // Never recognized: fail, so UIKit resets this recognizer for
            // the next stroke without ever cancelling a page touch.
            // SAFETY: `setState:` is the subclass setter of
            // UIGestureRecognizerSubclass.h, on the main thread.
            unsafe {
                let () = msg_send![self, setState: STATE_FAILED];
            }
        }
        if let Some(web) = self.ivars().web.load() {
            deliver_samples(&web, &samples.list);
        }
    }

    /// The Apple Pencil touches in `touches`, each move with the samples
    /// UIKit coalesced into it.
    fn read(&self, touches: &AnyObject, event: &AnyObject, phase: Phase) -> Read {
        let mut read = Read::default();
        let Some(web) = self.ivars().web.load() else {
            return read;
        };
        let scroll = scroll_view(&web);
        // SAFETY: NSSet `allObjects`, NSArray `count`/`objectAtIndex:`,
        // UITouch `type`, `timestamp`, `preciseLocationInView:` (9.1) and
        // `rollAngle` (17.5, asked first), UIEvent
        // `coalescedTouchesForTouch:` (nullable), on the main thread.
        unsafe {
            let all: Retained<AnyObject> = msg_send![touches, allObjects];
            let count: usize = msg_send![&*all, count];
            for index in 0..count {
                let touch: Retained<AnyObject> = msg_send![&*all, objectAtIndex: index];
                let kind: isize = msg_send![&*touch, type];
                if kind != TOUCH_PENCIL {
                    continue;
                }
                read.touches += 1;
                let steps: Vec<Retained<AnyObject>> = match phase {
                    Phase::Changed => {
                        let coalesced: Option<Retained<AnyObject>> =
                            msg_send![event, coalescedTouchesForTouch: &*touch];
                        let list = coalesced.map_or_else(Vec::new, |list| {
                            let n: usize = msg_send![&*list, count];
                            (0..n)
                                .map(|i| msg_send![&*list, objectAtIndex: i])
                                .collect()
                        });
                        if list.is_empty() {
                            vec![touch]
                        } else {
                            list
                        }
                    }
                    _ => vec![touch],
                };
                for step in steps {
                    let point: CGPoint = msg_send![&*step, preciseLocationInView: &*scroll];
                    let uptime: f64 = msg_send![&*step, timestamp];
                    let roll =
                        responds(&step, sel!(rollAngle)).then(|| msg_send![&*step, rollAngle]);
                    read.list.push(Sample {
                        phase,
                        point,
                        roll,
                        uptime,
                    });
                }
            }
        }
        read
    }
}

#[derive(Default)]
struct Read {
    touches: usize,
    list: Vec<Sample>,
}

/// Sends `samples` (points in `web`'s scroll view) to the page, a bounded
/// number per script.
fn deliver_samples(web: &WryWebView, samples: &[Sample]) {
    if samples.is_empty() {
        return;
    }
    let zoom = scroll_view(web).zoomScale();
    let (now, uptime_now) = (now_unix_ms(), uptime());
    let details: Vec<Detail> = samples
        .iter()
        .filter_map(|sample| {
            let point = document_point(sample.point.x, sample.point.y, zoom)?;
            let time = event_unix_ms(now, uptime_now, sample.uptime);
            Detail::sample(sample.phase, point, sample.roll, time)
        })
        .collect();
    pencil::learn(&details);
    for chunk in details.chunks(MAX_SAMPLES_PER_SCRIPT) {
        run(web, &script(chunk));
    }
}

impl View {
    fn web(&self) -> Option<Retained<WryWebView>> {
        self.control.ivars().web.load()
    }

    fn set_streams(&mut self, hover: bool, samples: bool) {
        let Some(web) = self.web() else {
            return;
        };
        let mtm = self.control.mtm();
        let page: &UIView = &web;
        match (hover, self.hover.take()) {
            (true, Some(kept)) => self.hover = Some(kept),
            (true, None) => {
                self.control.ivars().gate.borrow_mut().reset();
                self.control.ivars().frame.set(frame_seconds(&web));
                // SAFETY: `hover:` is a method of the target taking the
                // recognizer; UIKit keeps the target weak and `self` keeps it.
                let recognizer = unsafe {
                    UIHoverGestureRecognizer::initWithTarget_action(
                        UIHoverGestureRecognizer::alloc(mtm),
                        Some(&self.control),
                        Some(sel!(hover:)),
                    )
                };
                attach_recognizer(page, &recognizer, &self.control);
                self.hover = Some(recognizer);
            }
            (false, Some(old)) => {
                page.removeGestureRecognizer(&old);
                self.control.ivars().gate.borrow_mut().reset();
            }
            (false, None) => {}
        }
        match (samples, self.samples.take()) {
            (true, Some(kept)) => self.samples = Some(kept),
            (true, None) => {
                let recognizer = SampleRecognizer::new(mtm, &web);
                let pencil_only =
                    NSArray::from_retained_slice(&[NSNumber::new_isize(TOUCH_PENCIL)]);
                // SAFETY: UIGestureRecognizer `setAllowedTouchTypes:` with an
                // NSArray of NSNumber, on the main thread.
                unsafe {
                    let () = msg_send![&*recognizer, setAllowedTouchTypes: &*pencil_only];
                }
                attach_recognizer(page, &recognizer, &self.control);
                self.samples = Some(recognizer);
            }
            (false, Some(old)) => page.removeGestureRecognizer(&old),
            (false, None) => {}
        }
    }

    fn snap(&mut self, x: f64, y: f64) {
        // The haptic plays only for a page that drives Pencil input through
        // this view: with samples or hover switched on.
        if self.samples.is_none() && self.hover.is_none() {
            return;
        }
        let Some(web) = self.web() else {
            return;
        };
        // UICanvasFeedbackGenerator and `feedbackGeneratorForView:` are iOS
        // 17.5: on an older system there is nothing to play.
        let Some(class) = AnyClass::get(c"UICanvasFeedbackGenerator") else {
            return;
        };
        if self.feedback.is_none() {
            // SAFETY: NSObject `respondsToSelector:` on the class object,
            // then UIFeedbackGenerator `feedbackGeneratorForView:`, which
            // attaches the generator to the view as an interaction; read as
            // nullable.
            self.feedback = unsafe {
                let can: bool =
                    msg_send![class, respondsToSelector: sel!(feedbackGeneratorForView:)];
                if can {
                    msg_send![class, feedbackGeneratorForView: &*web]
                } else {
                    None
                }
            };
        }
        let Some(generator) = &self.feedback else {
            return;
        };
        let scroll = scroll_view(&web);
        let Some((sx, sy)) = scroll_point(x, y, scroll.zoomScale()) else {
            return;
        };
        let page: &UIView = &web;
        let at = scroll.convertPoint_toView(CGPoint::new(sx, sy), Some(page));
        if !responds(generator, sel!(alignmentOccurredAtLocation:)) {
            return;
        }
        // SAFETY: UICanvasFeedbackGenerator `alignmentOccurredAtLocation:`
        // with a point in the generator's view, on the main thread.
        unsafe {
            let () = msg_send![&**generator, alignmentOccurredAtLocation: at];
        }
    }

    fn set_ink(&mut self, on: bool) {
        let Some(web) = self.web() else {
            return;
        };
        match (on, self.ink.is_some()) {
            (true, false) => {
                self.ink = Some(ink_on(&web, &self.control));
                run_in_app_world(&web, &ink_script(true));
            }
            (false, true) => {
                self.restore_ink(&web);
                run_in_app_world(&web, &ink_script(false));
            }
            _ => {}
        }
    }

    /// Puts back what ink mode changed in the views; the page's style sheet
    /// is the caller's.
    fn restore_ink(&mut self, web: &WryWebView) {
        let Some(ink) = self.ink.take() else {
            return;
        };
        // SAFETY: WKWebView `setAllowsLinkPreview:`, UIDragInteraction
        // `setEnabled:` and UIView `removeInteraction:`, on the main thread.
        unsafe {
            let () = msg_send![web, setAllowsLinkPreview: ink.link_preview];
            for drag in &ink.drags {
                let () = msg_send![&**drag, setEnabled: true];
            }
            for (view, interaction) in &ink.scribbles {
                let () = msg_send![&**view, removeInteraction: &**interaction];
            }
        }
    }

    /// The page's document changed or its tab closed: streams off, ink off.
    fn end(&mut self) {
        self.set_streams(false, false);
        if let Some(web) = self.web() {
            self.restore_ink(&web);
        }
    }
}

fn attach_recognizer(page: &UIView, recognizer: &UIGestureRecognizer, control: &PageControl) {
    recognizer.setCancelsTouchesInView(false);
    recognizer.setDelaysTouchesBegan(false);
    recognizer.setDelaysTouchesEnded(false);
    // SAFETY: UIGestureRecognizer `setDelegate:` (weak) with an object that
    // answers `gestureRecognizer:shouldRecognizeSimultaneouslyWith...:`.
    unsafe {
        let () = msg_send![recognizer, setDelegate: control];
    }
    page.addGestureRecognizer(recognizer);
}

/// The page view, its scroll view and the scroll view's children: where
/// WebKit keeps its interactions.
fn ink_views(web: &WryWebView) -> Vec<Retained<UIView>> {
    let scroll = scroll_view(web);
    let page: &UIView = web;
    let mut views = vec![page.retain()];
    views.extend(scroll.subviews().iter());
    views.push(Retained::into_super(scroll));
    views
}

fn ink_on(web: &WryWebView, control: &PageControl) -> Ink {
    let text_input = AnyProtocol::get(c"UITextInput");
    let drag_class = AnyClass::get(c"UIDragInteraction");
    let scribble_class = AnyClass::get(c"UIScribbleInteraction");
    let mut ink = Ink {
        // SAFETY: WKWebView `allowsLinkPreview`, on the main thread.
        link_preview: unsafe { msg_send![web, allowsLinkPreview] },
        drags: Vec::new(),
        scribbles: Vec::new(),
    };
    // SAFETY: as above, setter.
    unsafe {
        let () = msg_send![web, setAllowsLinkPreview: false];
    }
    let page_view: &UIView = web;
    for view in ink_views(web) {
        if let Some(drag_class) = drag_class {
            // SAFETY: UIView `interactions` (an NSArray), NSObject
            // `isKindOfClass:`, UIDragInteraction `isEnabled`/`setEnabled:`,
            // on the main thread.
            unsafe {
                let list: Retained<AnyObject> = msg_send![&*view, interactions];
                let count: usize = msg_send![&*list, count];
                for index in 0..count {
                    let interaction: Retained<AnyObject> = msg_send![&*list, objectAtIndex: index];
                    let is_drag: bool = msg_send![&*interaction, isKindOfClass: drag_class];
                    let enabled: bool = is_drag && msg_send![&*interaction, isEnabled];
                    if enabled {
                        let () = msg_send![&*interaction, setEnabled: false];
                        ink.drags.push(interaction);
                    }
                }
            }
        }
        // Scribble writes into text inputs: the page view and WebKit's
        // content view, which adopts UITextInput.
        let is_page = std::ptr::eq(&*view, page_view);
        // SAFETY: NSObject `conformsToProtocol:`.
        let is_input: bool = text_input
            .is_some_and(|protocol| unsafe { msg_send![&*view, conformsToProtocol: protocol] });
        if !(is_page || is_input) {
            continue;
        }
        let Some(class) = scribble_class else {
            continue;
        };
        // SAFETY: UIScribbleInteraction `initWithDelegate:` (iOS 14, the
        // delegate held weakly; `control` answers
        // `scribbleInteraction:shouldBeginAtLocation:` with NO) and UIView
        // `addInteraction:`, on the main thread.
        unsafe {
            let made: Option<Retained<AnyObject>> =
                msg_send![msg_send![class, alloc], initWithDelegate: control];
            if let Some(interaction) = made {
                let () = msg_send![&*view, addInteraction: &*interaction];
                ink.scribbles.push((view, interaction));
            }
        }
    }
    ink
}

/// Gives page view `view` of tab `id` its message handler. Once, when the
/// view is made, before it loads anything.
pub(crate) fn attach(mtm: MainThreadMarker, id: &str, view: &wry::WebView) {
    let web = view.webview();
    let control = PageControl::new(mtm, id.to_owned(), &web);
    let controller = view.manager();
    let name = NSString::from_str(MESSAGE_HANDLER);
    // SAFETY: WKUserContentController `addScriptMessageHandler:name:` on
    // this view's own controller with a name nothing else uses; the
    // controller keeps the handler until `detach` or the view goes.
    unsafe {
        controller.addScriptMessageHandler_name(ProtocolObject::from_ref(&*control), &name);
    }
    VIEWS.with_borrow_mut(|views| {
        views.insert(
            id.to_owned(),
            View {
                control,
                controller,
                hover: None,
                samples: None,
                ink: None,
                limit: RateLimit::default(),
                feedback: None,
                #[cfg(debug_assertions)]
                refused: Vec::new(),
            },
        );
    });
}

/// Gives every page view's next documents `seed` as what the app knows of
/// the pencil. The support script is the only user script a page view has:
/// wry adds its own only with an IPC handler, which page views never get.
pub(crate) fn reseed(seed: Capabilities) {
    let Some(class) = AnyClass::get(c"WKUserScript") else {
        return;
    };
    let source = NSString::from_str(&support_script(seed));
    let _ = VIEWS.try_with(|views| {
        let Ok(views) = views.try_borrow() else {
            return;
        };
        for view in views.values() {
            // SAFETY: WKUserScript `initWithSource:injectionTime:forMainFrameOnly:`
            // (WKUserScriptInjectionTimeAtDocumentStart is 0) and
            // WKUserContentController `removeAllUserScripts`/`addUserScript:`,
            // on the main thread.
            unsafe {
                let script: Option<Retained<AnyObject>> = msg_send![
                    msg_send![class, alloc],
                    initWithSource: &*source,
                    injectionTime: INJECT_AT_DOCUMENT_START,
                    forMainFrameOnly: true
                ];
                let Some(script) = script else {
                    return;
                };
                let controller: &AnyObject = &view.controller;
                let () = msg_send![controller, removeAllUserScripts];
                super::applet_door::add_door_script(controller);
                let () = msg_send![controller, addUserScript: &*script];
            }
        }
    });
}

/// The main-frame document of tab `id` changed: what the old page asked
/// for ends.
pub(crate) fn document_changed(id: &str) {
    let _ = VIEWS.try_with(|views| {
        if let Ok(mut views) = views.try_borrow_mut() {
            if let Some(view) = views.get_mut(id) {
                view.end();
            }
        }
    });
}

/// Tab `id` closes: ends everything and removes the handler.
pub(crate) fn detach(id: &str) {
    let removed = VIEWS.with_borrow_mut(|views| views.remove(id));
    if let Some(mut view) = removed {
        view.end();
        let name = NSString::from_str(MESSAGE_HANDLER);
        // SAFETY: WKUserContentController `removeScriptMessageHandlerForName:`
        // for the name `attach` added, on the main thread.
        unsafe { view.controller.removeScriptMessageHandlerForName(&name) };
    }
}

fn active_id(app: &AppHandle) -> Option<String> {
    app.state::<Shared>().model().active_id().map(str::to_owned)
}

/// Sends a made-up hover at `(x, y)` in the active page view through the
/// same gate and conversion as UIKit's, if the page turned hover on; a
/// development check.
#[cfg(debug_assertions)]
pub(crate) fn fake_hover(app: &AppHandle, phase: Phase, pose: pencil::FakePose, altitude: f64) {
    let Some(id) = active_id(app) else {
        return;
    };
    let control = VIEWS.with_borrow(|views| {
        views
            .get(&id)
            .filter(|view| view.hover.is_some())
            .map(|view| view.control.clone())
    });
    let Some(control) = control else {
        return;
    };
    let Some(web) = control.ivars().web.load() else {
        return;
    };
    let page: &UIView = &web;
    let pose = HoverPose {
        point: document_point_of(&web, page, CGPoint::new(pose.x, pose.y)),
        altitude,
        azimuth: 0.5,
        roll: Some(pose.roll),
        z: pose.z,
    };
    control.send_hover(&web, phase, pose, uptime());
}

/// Sends made-up touch samples at points in the active page view, stamped
/// `age` seconds ago, through the same path as UIKit's, if the page turned
/// samples on; a development check.
#[cfg(debug_assertions)]
pub(crate) fn fake_samples(
    app: &AppHandle,
    phase: Phase,
    points: &[(f64, f64)],
    roll: f64,
    age: f64,
) {
    let Some(id) = active_id(app) else {
        return;
    };
    let web = VIEWS.with_borrow(|views| {
        views
            .get(&id)
            .filter(|view| view.samples.is_some())
            .and_then(View::web)
    });
    let Some(web) = web else {
        return;
    };
    let scroll = scroll_view(&web);
    let page: &UIView = &web;
    let at = uptime() - age;
    let samples: Vec<Sample> = points
        .iter()
        .map(|&(x, y)| Sample {
            phase,
            point: page.convertPoint_toView(CGPoint::new(x, y), Some(&scroll)),
            roll: Some(roll),
            uptime: at,
        })
        .collect();
    deliver_samples(&web, &samples);
}

/// What the active page view's Pencil state is, for the development driver.
#[cfg(debug_assertions)]
pub(crate) fn describe(app: &AppHandle) -> serde_json::Value {
    use serde_json::json;
    let Some(id) = active_id(app) else {
        return serde_json::Value::Null;
    };
    VIEWS.with_borrow(|views| {
        let Some(view) = views.get(&id) else {
            return serde_json::Value::Null;
        };
        let Some(web) = view.web() else {
            return serde_json::Value::Null;
        };
        let scroll = scroll_view(&web);
        // SAFETY: property getters of a live WKWebView, its scroll view and
        // gesture recognizers, on the main thread.
        unsafe {
            let link_preview: bool = msg_send![&*web, allowsLinkPreview];
            let swipes: bool = msg_send![&*web, allowsBackForwardNavigationGestures];
            let offset: CGPoint = msg_send![&*scroll, contentOffset];
            let page: &UIView = &web;
            let frame = page.frame();
            let recognizer = |r: &UIGestureRecognizer| {
                let types: Option<Retained<AnyObject>> = msg_send![r, allowedTouchTypes];
                let types: Option<Retained<NSString>> =
                    types.and_then(|types| msg_send![&*types, description]);
                json!({
                    "cancelsTouchesInView": r.cancelsTouchesInView(),
                    "delaysTouchesBegan": r.delaysTouchesBegan(),
                    "delaysTouchesEnded": r.delaysTouchesEnded(),
                    "allowedTouchTypes": types.map(|t| t.to_string().replace(['\n', ' '], "")),
                })
            };
            let drags_off = view.ink.as_ref().map_or(0, |ink| ink.drags.len());
            let scribbles = view.ink.as_ref().map_or(Vec::new(), |ink| {
                ink.scribbles
                    .iter()
                    .map(|(v, _)| v.class().name().to_string_lossy().into_owned())
                    .collect()
            });
            json!({
                "tab": id,
                "hover": view.hover.as_deref().map(|r| recognizer(r)),
                "samples": view.samples.as_deref().map(|r| recognizer(r)),
                "frameSeconds": view.control.ivars().frame.get(),
                "ink": view.ink.is_some(),
                "allowsLinkPreview": link_preview,
                "allowsBackForwardNavigationGestures": swipes,
                "dragInteractionsTurnedOff": drags_off,
                "scribbleBlockedOn": scribbles,
                "feedbackGenerator": view.feedback.as_ref().map(|g| g.class().name().to_string_lossy().into_owned()),
                "refused": view.refused,
                "zoomScale": scroll.zoomScale(),
                "zoomRange": [scroll.minimumZoomScale(), scroll.maximumZoomScale()],
                "contentOffset": [offset.x, offset.y],
                "pageFrame": [frame.origin.x, frame.origin.y, frame.size.width, frame.size.height],
                "capabilities": pencil::capabilities(),
            })
        }
    })
}

/// Sets the active page's zoom scale, as a pinch would; a development check.
#[cfg(debug_assertions)]
pub(crate) fn zoom(app: &AppHandle, scale: f64) {
    let Some(id) = active_id(app) else {
        return;
    };
    let web = VIEWS.with_borrow(|views| views.get(&id).and_then(View::web));
    if let Some(web) = web {
        scroll_view(&web).setZoomScale_animated(scale, false);
    }
}
