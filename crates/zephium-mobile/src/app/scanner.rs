//! The in-app scanner for the QR code the Mac shows (Settings › Sync › Link a
//! device). AVFoundation's capture session reads QR metadata; VisionKit's
//! DataScannerViewController is Swift-only in the SDK (no Objective-C header
//! declares it), so it cannot be driven from here. The scanner fills the
//! screen with the camera, a frame to aim with, a hint and Cancel. A pairing
//! code goes the way a link the Camera app opens goes
//! ([`super::pair_link::scanned`]): the same confirm dialog. Any other code
//! says so and scanning goes on. No camera (as on the simulator) and a
//! refused camera each get a plain alert. Everything here runs on the main
//! thread but starting and stopping the session, which blocks.

use std::cell::{Cell, RefCell};

use block2::{Block, RcBlock};
use objc2::encode::{Encode, Encoding};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSObjectProtocol, NSString};
use objc2_ui_kit::{UIResponder, UIView};
use tauri::AppHandle;

use super::pages::{self, on_main};
use super::ui::{self, Button};
use super::{pair_link, scene};
use crate::pairing;

#[link(name = "AVFoundation", kind = "framework")]
extern "C" {
    static AVMediaTypeVideo: &'static NSString;
    static AVMetadataObjectTypeQRCode: &'static NSString;
    static AVLayerVideoGravityResizeAspectFill: &'static NSString;
}

extern "C" {
    static UIApplicationOpenSettingsURLString: &'static NSString;
    static UIFontTextStyleBody: &'static NSString;
    static UIAccessibilityAnnouncementNotification: u32;
    fn UIAccessibilityPostNotification(notification: u32, argument: *mut AnyObject);
    /// The main dispatch queue (`dispatch_get_main_queue()` is a macro for
    /// its address).
    static _dispatch_main_q: AnyObject;
}

/// AVAuthorizationStatus.
const AUTHORIZED: isize = 3;
const NOT_DETERMINED: isize = 0;
/// UIModalPresentationFullScreen, UIButtonTypeSystem,
/// UIControlEventTouchUpInside, UIControlStateNormal, NSTextAlignmentCenter.
const FULL_SCREEN: isize = 0;
const BUTTON_SYSTEM: isize = 1;
const TOUCH_UP_INSIDE: usize = 1 << 6;
const STATE_NORMAL: usize = 0;
const ALIGN_CENTER: isize = 1;
/// The aiming frame: its side as a share of the shorter screen side, and
/// its corner marks.
const FRAME_SHARE: f64 = 0.62;
const MARK_LENGTH: f64 = 28.0;
const MARK_WIDTH: f64 = 4.0;

/// Opens the scanner, or says why it cannot.
pub(crate) fn open(app: &AppHandle) {
    on_main(app, present);
}

fn present(app: &AppHandle) {
    let Some(presenter) = scene::front_window(app).and_then(|window| ui::window_presenter(&window))
    else {
        return;
    };
    let Some(devices) = AnyClass::get(c"AVCaptureDevice") else {
        no_camera(&presenter);
        return;
    };
    // SAFETY: AVCaptureDevice `defaultDeviceWithMediaType:` (nullable) and
    // `authorizationStatusForMediaType:` with the video media type, on the
    // main thread.
    let (device, status) = unsafe {
        let device: Option<Retained<AnyObject>> =
            msg_send![devices, defaultDeviceWithMediaType: AVMediaTypeVideo];
        let status: isize = msg_send![devices, authorizationStatusForMediaType: AVMediaTypeVideo];
        (device, status)
    };
    let Some(device) = device else {
        no_camera(&presenter);
        return;
    };
    match status {
        AUTHORIZED => show(app, &presenter, &device),
        NOT_DETERMINED => {
            let asked = app.clone();
            let block = RcBlock::new(move |granted: Bool| {
                let granted = granted.as_bool();
                on_main(&asked, move |app| {
                    if granted {
                        present(app);
                    } else if let Some(presenter) =
                        scene::front_window(app).and_then(|window| ui::window_presenter(&window))
                    {
                        denied(&presenter);
                    }
                });
            });
            // SAFETY: AVCaptureDevice `requestAccessForMediaType:
            // completionHandler:`; the block is copied and called once, on
            // any queue, so it only posts to the main thread.
            unsafe {
                let () = msg_send![
                    devices,
                    requestAccessForMediaType: AVMediaTypeVideo,
                    completionHandler: &*block
                ];
            }
        }
        _ => denied(&presenter),
    }
}

fn no_camera(presenter: &AnyObject) {
    ui::alert(
        presenter,
        pairing::NO_CAMERA_TITLE,
        pairing::NO_CAMERA_MESSAGE,
        vec![Button::cancel(pairing::OK_BUTTON, || {})],
    );
}

fn denied(presenter: &AnyObject) {
    ui::alert(
        presenter,
        pairing::CAMERA_DENIED_TITLE,
        pairing::CAMERA_DENIED_MESSAGE,
        vec![
            Button::cancel(pairing::CANCEL_BUTTON, || {}),
            Button::new(pairing::OPEN_SETTINGS_BUTTON, || {
                // SAFETY: a UIKit string constant, read on the main thread.
                let url = unsafe { UIApplicationOpenSettingsURLString }.to_string();
                pages::open_external(&url);
            }),
        ],
    );
}

/// A capture session moved to a worker thread to start or stop: both block.
struct Session(Retained<AnyObject>);

// SAFETY: AVCaptureSession is documented safe to start and stop from a
// background queue (Apple recommends it); nothing else touches it there.
unsafe impl Send for Session {}

impl Session {
    fn run(&self, on: bool) {
        let session = Session(self.0.clone());
        let _ = std::thread::Builder::new()
            .name("zephium-scan".into())
            .spawn(move || {
                // The whole wrapper moves here, not only its field.
                let session = session;
                // SAFETY: AVCaptureSession `startRunning` / `stopRunning`,
                // off the main thread as documented.
                unsafe {
                    if on {
                        let () = msg_send![&*session.0, startRunning];
                    } else {
                        let () = msg_send![&*session.0, stopRunning];
                    }
                }
            });
    }
}

pub(crate) struct ViewIvars {
    session: Session,
    preview: Retained<AnyObject>,
    marks: Vec<Retained<UIView>>,
    hint: Retained<AnyObject>,
    cancel: Retained<AnyObject>,
    delegate: RefCell<Option<Retained<ScanDelegate>>>,
}

define_class!(
    #[unsafe(super(UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ZephiumScanView"]
    #[ivars = ViewIvars]
    /// The scanner's whole screen; it runs the camera while in a window.
    pub(crate) struct ScanView;

    impl ScanView {
        #[unsafe(method(layoutSubviews))]
        fn layout_subviews(&self) {
            // SAFETY: UIView `layoutSubviews`; subclasses call super.
            unsafe {
                let () = msg_send![super(self), layoutSubviews];
            }
            self.lay_out();
        }

        #[unsafe(method(didMoveToWindow))]
        fn did_move_to_window(&self) {
            // SAFETY: UIView `didMoveToWindow`; subclasses call super.
            unsafe {
                let () = msg_send![super(self), didMoveToWindow];
            }
            // SAFETY: UIView `window` (nullable), on the main thread.
            let window: Option<Retained<AnyObject>> = unsafe { msg_send![self, window] };
            self.ivars().session.run(window.is_some());
        }
    }

    unsafe impl NSObjectProtocol for ScanView {}
);

pub(crate) struct DelegateIvars {
    app: AppHandle,
    /// A code was taken or Cancel tapped: nothing more is read.
    done: Cell<bool>,
    controller: Weak<AnyObject>,
    hint: Weak<AnyObject>,
    /// The last code read that was not ours, so it is said once.
    refused: RefCell<String>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ZephiumScanDelegate"]
    #[ivars = DelegateIvars]
    /// Hears the codes the camera reads, on the main queue, and Cancel.
    pub(crate) struct ScanDelegate;

    // Plain methods: AVFoundation and UIKit ask `respondsToSelector:`.
    impl ScanDelegate {
        #[unsafe(method(captureOutput:didOutputMetadataObjects:fromConnection:))]
        fn did_output(&self, _output: &AnyObject, objects: &AnyObject, _connection: &AnyObject) {
            if self.ivars().done.get() {
                return;
            }
            for text in qr_texts(objects) {
                if let Some(opened) = pairing::read_scanned(&text) {
                    self.finish(Some(opened));
                    return;
                }
                self.refuse(&text);
            }
        }

        #[unsafe(method(cancel:))]
        fn cancel(&self, _sender: &AnyObject) {
            self.finish(None);
        }
    }

    unsafe impl NSObjectProtocol for ScanDelegate {}
);

/// The text of each QR code in an array of AVMetadataObject.
fn qr_texts(objects: &AnyObject) -> Vec<String> {
    let mut texts = Vec::new();
    // SAFETY: NSArray `count`/`objectAtIndex:`, AVMetadataObject `type`
    // and AVMetadataMachineReadableCodeObject `stringValue` (nullable),
    // asked only of QR objects; on the main queue.
    unsafe {
        let count: usize = msg_send![objects, count];
        for index in 0..count {
            let object: Retained<AnyObject> = msg_send![objects, objectAtIndex: index];
            let kind: Option<Retained<NSString>> = msg_send![&*object, type];
            if kind.as_deref() != Some(AVMetadataObjectTypeQRCode) {
                continue;
            }
            let text: Option<Retained<NSString>> = msg_send![&*object, stringValue];
            if let Some(text) = text {
                texts.push(text.to_string());
            }
        }
    }
    texts
}

impl ScanDelegate {
    /// Closes the scanner; a pairing code then asks the person, as a link
    /// the Camera app opened does.
    fn finish(&self, opened: Option<pairing::Opened>) {
        if self.ivars().done.replace(true) {
            return;
        }
        let Some(controller) = self.ivars().controller.load() else {
            return;
        };
        let app = self.ivars().app.clone();
        let opened = RefCell::new(opened);
        let done = RcBlock::new(move || {
            if let Some(opened) = opened.borrow_mut().take() {
                pair_link::scanned(&app, opened);
            }
        });
        // SAFETY: UIViewController `dismissViewControllerAnimated:completion:`
        // with a block UIKit copies, on the main thread.
        unsafe {
            let () =
                msg_send![&*controller, dismissViewControllerAnimated: true, completion: &*done];
        }
    }

    /// Says a code is not ours, once per code, and keeps scanning.
    fn refuse(&self, text: &str) {
        if *self.ivars().refused.borrow() == text {
            return;
        }
        text.clone_into(&mut self.ivars().refused.borrow_mut());
        let message = NSString::from_str(pairing::NOT_A_PAIRING_CODE);
        if let Some(hint) = self.ivars().hint.load() {
            // SAFETY: UILabel `setText:`, then UIKit's announcement for
            // VoiceOver, on the main thread.
            unsafe {
                let () = msg_send![&*hint, setText: &*message];
                UIAccessibilityPostNotification(
                    UIAccessibilityAnnouncementNotification,
                    Retained::as_ptr(&message).cast_mut().cast(),
                );
            }
        }
    }
}

impl ScanView {
    fn lay_out(&self) {
        let bounds = self.bounds();
        let ivars = self.ivars();
        // SAFETY: UIView `safeAreaInsets`, CALayer `setFrame:`, UIView
        // `setFrame:` and `sizeThatFits:`, on the main thread.
        unsafe {
            let insets: Insets = msg_send![self, safeAreaInsets];
            let () = msg_send![&*ivars.preview, setFrame: bounds];
            let side = bounds.size.width.min(bounds.size.height) * FRAME_SHARE;
            let left = (bounds.size.width - side) / 2.0;
            let top = (bounds.size.height - side) / 2.0;
            let right = left + side;
            let bottom = top + side;
            let rects = [
                (left, top, MARK_LENGTH, MARK_WIDTH),
                (left, top, MARK_WIDTH, MARK_LENGTH),
                (right - MARK_LENGTH, top, MARK_LENGTH, MARK_WIDTH),
                (right - MARK_WIDTH, top, MARK_WIDTH, MARK_LENGTH),
                (left, bottom - MARK_WIDTH, MARK_LENGTH, MARK_WIDTH),
                (left, bottom - MARK_LENGTH, MARK_WIDTH, MARK_LENGTH),
                (
                    right - MARK_LENGTH,
                    bottom - MARK_WIDTH,
                    MARK_LENGTH,
                    MARK_WIDTH,
                ),
                (
                    right - MARK_WIDTH,
                    bottom - MARK_LENGTH,
                    MARK_WIDTH,
                    MARK_LENGTH,
                ),
            ];
            for (mark, (x, y, w, h)) in ivars.marks.iter().zip(rects) {
                mark.setFrame(rect(x, y, w, h));
            }
            let width = (bounds.size.width - 48.0).max(0.0);
            let fits: CGSize = msg_send![&*ivars.hint, sizeThatFits: CGSize::new(width, 400.0)];
            let () =
                msg_send![&*ivars.hint, setFrame: rect(24.0, bottom + 24.0, width, fits.height)];
            let fits: CGSize =
                msg_send![&*ivars.cancel, sizeThatFits: CGSize::new(bounds.size.width, 44.0)];
            let () = msg_send![
                &*ivars.cancel,
                setFrame: rect(16.0 + insets.left, 8.0 + insets.top, fits.width.max(44.0) + 16.0, 44.0)
            ];
        }
    }
}

/// UIEdgeInsets, which the UIKit bindings in use leave out.
#[repr(C)]
#[derive(Clone, Copy)]
struct Insets {
    top: f64,
    left: f64,
    bottom: f64,
    right: f64,
}

// SAFETY: the layout and encoding of UIEdgeInsets: four CGFloat (f64 on
// every iOS this app runs on) in this order.
unsafe impl Encode for Insets {
    const ENCODING: Encoding = Encoding::Struct(
        "UIEdgeInsets",
        &[f64::ENCODING, f64::ENCODING, f64::ENCODING, f64::ENCODING],
    );
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(width, height))
}

fn class(name: &std::ffi::CStr) -> Option<&'static AnyClass> {
    AnyClass::get(name)
}

/// Builds the scanner around `device` and presents it full screen.
fn show(app: &AppHandle, presenter: &AnyObject, device: &AnyObject) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let (
        Some(sessions),
        Some(inputs),
        Some(outputs),
        Some(previews),
        Some(labels),
        Some(buttons),
        Some(colors),
        Some(fonts),
        Some(controllers),
        Some(arrays),
    ) = (
        class(c"AVCaptureSession"),
        class(c"AVCaptureDeviceInput"),
        class(c"AVCaptureMetadataOutput"),
        class(c"AVCaptureVideoPreviewLayer"),
        class(c"UILabel"),
        class(c"UIButton"),
        class(c"UIColor"),
        class(c"UIFont"),
        class(c"UIViewController"),
        class(c"NSArray"),
    )
    else {
        no_camera(presenter);
        return;
    };
    // SAFETY: documented AVFoundation and UIKit calls with their documented
    // argument types, on the main thread. Nullable results are read as
    // Option; the delegate is kept by the view for as long as the session.
    unsafe {
        let session: Retained<AnyObject> = msg_send![sessions, new];
        let input: Option<Retained<AnyObject>> = msg_send![
            inputs,
            deviceInputWithDevice: device,
            error: std::ptr::null_mut::<*mut AnyObject>()
        ];
        let Some(input) = input else {
            no_camera(presenter);
            return;
        };
        let output: Retained<AnyObject> = msg_send![outputs, new];
        let can_in: bool = msg_send![&*session, canAddInput: &*input];
        let can_out: bool = msg_send![&*session, canAddOutput: &*output];
        if !can_in || !can_out {
            no_camera(presenter);
            return;
        }
        let () = msg_send![&*session, addInput: &*input];
        let () = msg_send![&*session, addOutput: &*output];
        let preview: Retained<AnyObject> = msg_send![previews, layerWithSession: &*session];
        let () = msg_send![&*preview, setVideoGravity: AVLayerVideoGravityResizeAspectFill];

        let white: Retained<AnyObject> = msg_send![colors, whiteColor];
        let black: Retained<AnyObject> = msg_send![colors, blackColor];
        let hint: Retained<AnyObject> = msg_send![labels, new];
        let () = msg_send![&*hint, setText: &*NSString::from_str(pairing::SCAN_HINT)];
        let () = msg_send![&*hint, setTextColor: &*white];
        let () = msg_send![&*hint, setNumberOfLines: 0isize];
        let () = msg_send![&*hint, setTextAlignment: ALIGN_CENTER];
        let body: Retained<AnyObject> =
            msg_send![fonts, preferredFontForTextStyle: UIFontTextStyleBody];
        let () = msg_send![&*hint, setFont: &*body];
        let () = msg_send![&*hint, setAdjustsFontForContentSizeCategory: true];

        let cancel: Retained<AnyObject> = msg_send![buttons, buttonWithType: BUTTON_SYSTEM];
        let () = msg_send![&*cancel, setTitle: &*NSString::from_str(pairing::CANCEL_BUTTON), forState: STATE_NORMAL];
        let () = msg_send![&*cancel, setTitleColor: &*white, forState: STATE_NORMAL];
        let label: Option<Retained<AnyObject>> = msg_send![&*cancel, titleLabel];
        if let Some(label) = label {
            let () = msg_send![&*label, setFont: &*body];
            let () = msg_send![&*label, setAdjustsFontForContentSizeCategory: true];
        }

        let marks: Vec<Retained<UIView>> = (0..8)
            .map(|_| {
                let mark = UIView::new(mtm);
                let () = msg_send![&*mark, setBackgroundColor: &*white];
                let () = msg_send![&*mark, setIsAccessibilityElement: false];
                mark
            })
            .collect();

        let view = ScanView::alloc(mtm).set_ivars(ViewIvars {
            session: Session(session.clone()),
            preview: preview.clone(),
            marks: marks.clone(),
            hint: hint.clone(),
            cancel: cancel.clone(),
            delegate: RefCell::new(None),
        });
        let view: Retained<ScanView> = msg_send![super(view), initWithFrame: CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0))];
        let () = msg_send![&*view, setBackgroundColor: &*black];
        let layer: Retained<AnyObject> = msg_send![&*view, layer];
        let () = msg_send![&*layer, addSublayer: &*preview];
        for mark in &marks {
            view.addSubview(mark);
        }
        let () = msg_send![&*view, addSubview: &*hint];
        let () = msg_send![&*view, addSubview: &*cancel];

        let controller: Retained<AnyObject> = msg_send![controllers, new];
        let () = msg_send![&*controller, setView: &*view];
        let () = msg_send![&*controller, setModalPresentationStyle: FULL_SCREEN];

        let delegate = ScanDelegate::alloc(mtm).set_ivars(DelegateIvars {
            app: app.clone(),
            done: Cell::new(false),
            controller: Weak::from_retained(&controller),
            hint: Weak::from_retained(&hint),
            refused: RefCell::new(String::new()),
        });
        let delegate: Retained<ScanDelegate> = msg_send![super(delegate), init];
        let main_queue: *const AnyObject = &raw const _dispatch_main_q;
        let () = msg_send![&*output, setMetadataObjectsDelegate: &*delegate, queue: main_queue];
        let types: Retained<AnyObject> =
            msg_send![arrays, arrayWithObject: AVMetadataObjectTypeQRCode];
        let () = msg_send![&*output, setMetadataObjectTypes: &*types];
        let () = msg_send![&*cancel, addTarget: &*delegate, action: sel!(cancel:), forControlEvents: TOUCH_UP_INSIDE];
        *view.ivars().delegate.borrow_mut() = Some(delegate);

        let () = msg_send![
            presenter,
            presentViewController: &*controller,
            animated: true,
            completion: std::ptr::null::<Block<dyn Fn()>>()
        ];
    }
}
