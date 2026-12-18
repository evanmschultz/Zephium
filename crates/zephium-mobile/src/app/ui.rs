//! What a page asks of the person, and the native sheets a tab opens: script
//! dialogs, camera and microphone prompts, pages that open or close windows,
//! a link's context menu, the share sheet and find in page.
//!
//! wry's own UI delegate on iOS answers none of the script dialogs and denies
//! camera and microphone, so every page view gets this delegate instead.
//! UIKit is driven through messages here, as the bindings in use do not
//! cover these classes.

use std::cell::RefCell;
use std::ffi::CStr;
use std::ptr::{null_mut, NonNull};
use std::rc::Rc;

use block2::{Block, RcBlock};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject};
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSObjectProtocol, NSString, NSURL};
use tauri::AppHandle;
use wry::WryWebView;

use super::ops;

/// WKPermissionDecision: let WebKit ask the person, as Safari does.
const PERMISSION_PROMPT: isize = 0;
/// UIAlertControllerStyle.alert and UIAlertActionStyle values.
const ALERT_STYLE: isize = 1;
const ACTION_DEFAULT: isize = 0;
const ACTION_CANCEL: isize = 1;
/// `UIAlertActionStyleDestructive`.
const ACTION_DESTRUCTIVE: isize = 2;
/// Longest dialog text shown, in characters.
const MAX_DIALOG_CHARS: usize = 2_000;

pub(crate) struct UiIvars {
    app: AppHandle,
    private: bool,
    tab: String,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ZephiumPageUIDelegate"]
    #[ivars = UiIvars]
    pub(crate) struct PageUiDelegate;

    // Methods of WKUIDelegate. They are plain methods rather than a protocol
    // impl: WebKit asks `respondsToSelector:` for each, and objc2 would check
    // a protocol impl against the runtime's protocol.
    impl PageUiDelegate {
        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn alert(
            &self,
            web: &AnyObject,
            message: &NSString,
            frame: &AnyObject,
            done: &Block<dyn Fn()>,
        ) {
            let done = done.copy();
            let answer = Answer::new(move |_| done.call(()));
            ask(web, frame, message, &answer, &[("OK", ACTION_DEFAULT, Choice::Cancel)], None);
        }

        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn confirm(
            &self,
            web: &AnyObject,
            message: &NSString,
            frame: &AnyObject,
            done: &Block<dyn Fn(Bool)>,
        ) {
            let done = done.copy();
            let answer = Answer::new(move |choice| {
                done.call((Bool::new(matches!(choice, Choice::Ok(_))),));
            });
            let buttons = [
                ("Cancel", ACTION_CANCEL, Choice::Cancel),
                ("OK", ACTION_DEFAULT, Choice::Ok(None)),
            ];
            ask(web, frame, message, &answer, &buttons, None);
        }

        #[unsafe(method(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:))]
        fn prompt(
            &self,
            web: &AnyObject,
            prompt: &NSString,
            default_text: Option<&NSString>,
            frame: &AnyObject,
            done: &Block<dyn Fn(*mut NSString)>,
        ) {
            let done = done.copy();
            let answer = Answer::new(move |choice| {
                let text = match choice {
                    Choice::Ok(text) => text,
                    Choice::Cancel => None,
                };
                let pointer = text
                    .as_deref()
                    .map_or(null_mut(), |text| std::ptr::from_ref(text).cast_mut());
                done.call((pointer,));
            });
            let buttons = [
                ("Cancel", ACTION_CANCEL, Choice::Cancel),
                ("OK", ACTION_DEFAULT, Choice::Ok(None)),
            ];
            let default_text = default_text.map(|text| NSString::from_str(&text.to_string()));
            ask(web, frame, prompt, &answer, &buttons, Some(default_text.as_deref()));
        }

        #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
        fn media_capture(
            &self,
            _web: &AnyObject,
            _origin: &AnyObject,
            _frame: &AnyObject,
            _kind: isize,
            decide: &Block<dyn Fn(isize)>,
        ) {
            // WebKit then asks the person, and iOS asks once per app.
            decide.call((PERMISSION_PROMPT,));
        }

        #[unsafe(method(webView:requestDeviceOrientationAndMotionPermissionForOrigin:initiatedByFrame:decisionHandler:))]
        fn motion(
            &self,
            _web: &AnyObject,
            _origin: &AnyObject,
            _frame: &AnyObject,
            decide: &Block<dyn Fn(isize)>,
        ) {
            decide.call((PERMISSION_PROMPT,));
        }

        #[unsafe(method(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn create_web_view(
            &self,
            _web: &AnyObject,
            _configuration: &AnyObject,
            action: &AnyObject,
            _features: &AnyObject,
        ) -> *mut AnyObject {
            // SAFETY: `request` of a live WKNavigationAction and `URL` of its
            // NSURLRequest, on the main thread.
            let url: Option<Retained<NSURL>> = unsafe {
                let request: Option<Retained<AnyObject>> = msg_send![action, request];
                request.and_then(|request| msg_send![&*request, URL])
            };
            let url = url.and_then(|url| url.absoluteString()).map(|url| url.to_string());
            let web = url.filter(|url| url.starts_with("https://") || url.starts_with("http://"));
            if let Some(url) = web {
                let ivars = self.ivars();
                if let Err(error) = ops::open_tab(&ivars.app, Some(&url), ivars.private) {
                    eprintln!("zephium-mobile: window.open tab not opened: {error}");
                }
            }
            // The page gets no window object back; the new tab loads by itself.
            null_mut()
        }

        /// A link's menu: a secondary click, or touch and hold.
        #[unsafe(method(webView:contextMenuConfigurationForElement:completionHandler:))]
        fn context_menu(
            &self,
            _web: &AnyObject,
            element: &AnyObject,
            done: &Block<dyn Fn(*mut AnyObject)>,
        ) {
            let ivars = self.ivars();
            // Not a web link: WebKit's own menu, or none.
            let configuration =
                link_of(element).and_then(|url| link_configuration(&ivars.app, ivars.private, url));
            let pointer = configuration
                .as_deref()
                .map_or(null_mut(), |c| std::ptr::from_ref(c).cast_mut());
            done.call((pointer,));
        }

        /// A tap on the link's preview opens it here, as Safari does.
        #[unsafe(method(webView:contextMenuForElement:willCommitWithAnimator:))]
        fn context_menu_commit(&self, _web: &AnyObject, element: &AnyObject, _animator: &AnyObject) {
            if let Some(url) = link_of(element) {
                let ivars = self.ivars();
                if let Err(error) = ops::navigate(&ivars.app, ivars.tab.clone(), &url) {
                    eprintln!("zephium-mobile: link not opened: {error}");
                }
            }
        }

        #[unsafe(method(webViewDidClose:))]
        fn did_close(&self, _web: &AnyObject) {
            let ivars = self.ivars();
            let _ = ops::close_tab(&ivars.app, ivars.tab.clone());
        }
    }

    unsafe impl NSObjectProtocol for PageUiDelegate {}
);

impl PageUiDelegate {
    /// Makes the delegate and sets it on `web`, which keeps it weakly: the
    /// caller holds the returned value as long as the view.
    pub(crate) fn install(
        mtm: MainThreadMarker,
        app: AppHandle,
        tab: String,
        private: bool,
        web: &WryWebView,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(UiIvars { app, private, tab });
        // SAFETY: NSObject's designated initializer.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        // SAFETY: `setUIDelegate:` of a live WKWebView with an object that
        // answers the WKUIDelegate methods it implements, on the main thread.
        unsafe {
            let () = msg_send![web, setUIDelegate: &*this];
        }
        this
    }
}

fn class(name: &CStr) -> Option<&'static AnyClass> {
    AnyClass::get(name)
}

fn bounded(text: &NSString) -> Retained<NSString> {
    let text = text.to_string();
    if text.chars().count() <= MAX_DIALOG_CHARS {
        return NSString::from_str(&text);
    }
    let cut: String = text.chars().take(MAX_DIALOG_CHARS).collect();
    NSString::from_str(&format!("{cut}…"))
}

/// The host of the frame that asks, so a dialog says which site speaks.
fn origin_title(frame: &AnyObject) -> Retained<NSString> {
    // SAFETY: `securityOrigin` of a live WKFrameInfo and `host` of the
    // WKSecurityOrigin, on the main thread.
    let host: Option<Retained<NSString>> = unsafe {
        let origin: Option<Retained<AnyObject>> = msg_send![frame, securityOrigin];
        origin.and_then(|origin| msg_send![&*origin, host])
    };
    host.filter(|host| host.length() > 0)
        .map_or_else(|| NSString::from_str("This page"), |host| bounded(&host))
}

/// The view controller on top of the one that holds `view`, which may
/// present.
fn presenter(view: &AnyObject) -> Option<Retained<AnyObject>> {
    // SAFETY: UIView `window`, on the main thread.
    let window: Option<Retained<AnyObject>> = unsafe { msg_send![view, window] };
    let window = window?;
    window_presenter(&window)
}

/// The view controller on top of `window`'s root, which may present; none
/// while one is leaving.
pub(crate) fn window_presenter(window: &AnyObject) -> Option<Retained<AnyObject>> {
    // SAFETY: UIWindow `rootViewController` and UIViewController
    // `presentedViewController` and `isBeingDismissed`, on the main thread.
    unsafe {
        let root: Option<Retained<AnyObject>> = msg_send![window, rootViewController];
        let mut top = root?;
        loop {
            let next: Option<Retained<AnyObject>> = msg_send![&*top, presentedViewController];
            let Some(next) = next else {
                return Some(top);
            };
            let leaving: bool = msg_send![&*next, isBeingDismissed];
            if leaving {
                return None;
            }
            top = next;
        }
    }
}

/// What a person chose in a dialog; `Ok` carries a prompt's text.
#[derive(Clone)]
enum Choice {
    Ok(Option<Retained<NSString>>),
    Cancel,
}

/// A page's completion handler, called exactly once: with the person's
/// choice, or with `Cancel` when the dialog goes away unanswered (WebKit
/// raises an exception for a handler dropped uncalled).
struct Answer {
    reply: RefCell<Option<Reply>>,
}

type Reply = Box<dyn FnOnce(Choice)>;

impl Answer {
    fn new(reply: impl FnOnce(Choice) + 'static) -> Rc<Self> {
        Rc::new(Self {
            reply: RefCell::new(Some(Box::new(reply))),
        })
    }

    fn give(&self, choice: Choice) {
        let reply = self.reply.borrow_mut().take();
        if let Some(reply) = reply {
            reply(choice);
        }
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        self.give(Choice::Cancel);
    }
}

/// Shows a dialog over the page and answers through `answer`. With a
/// prompt's default text in `field`, it has a text field and OK sends the
/// field's text. Unshown, it answers `Cancel` at once.
fn ask(
    web: &AnyObject,
    frame: &AnyObject,
    message: &NSString,
    answer: &Rc<Answer>,
    buttons: &[(&str, isize, Choice)],
    field: Option<Option<&NSString>>,
) {
    let (Some(alerts), Some(action_class)) = (class(c"UIAlertController"), class(c"UIAlertAction"))
    else {
        answer.give(Choice::Cancel);
        return;
    };
    let Some(presenter) = presenter(web) else {
        answer.give(Choice::Cancel);
        return;
    };
    let title = origin_title(frame);
    let message = bounded(message);
    // SAFETY: documented UIAlertController, UIAlertAction and UITextField
    // calls with their documented argument types, on the main thread.
    unsafe {
        let alert: Retained<AnyObject> = msg_send![
            alerts,
            alertControllerWithTitle: &*title,
            message: &*message,
            preferredStyle: ALERT_STYLE
        ];
        let mut text_field: Option<Weak<AnyObject>> = None;
        if let Some(default_text) = field {
            let () = msg_send![
                &*alert,
                addTextFieldWithConfigurationHandler: std::ptr::null::<Block<dyn Fn(NonNull<AnyObject>)>>()
            ];
            let fields: Option<Retained<AnyObject>> = msg_send![&*alert, textFields];
            let first: Option<Retained<AnyObject>> =
                fields.and_then(|fields| msg_send![&*fields, firstObject]);
            if let Some(first) = first {
                let () = msg_send![&*first, setText: default_text];
                text_field = Some(Weak::from_retained(&first));
            }
        }
        for (label, style, choice) in buttons {
            let answer = Rc::clone(answer);
            let choice = choice.clone();
            let text_field = text_field.clone();
            let block = RcBlock::new(move |_: NonNull<AnyObject>| {
                let choice = match (&choice, &text_field) {
                    (Choice::Ok(_), Some(field)) => {
                        let text: Option<Retained<NSString>> =
                            field.load().and_then(|field| msg_send![&*field, text]);
                        Choice::Ok(text)
                    }
                    _ => choice.clone(),
                };
                answer.give(choice);
            });
            let title = NSString::from_str(label);
            let action: Retained<AnyObject> = msg_send![
                action_class,
                actionWithTitle: &*title,
                style: *style,
                handler: &*block
            ];
            let () = msg_send![&*alert, addAction: &*action];
        }
        let () = msg_send![
            &*presenter,
            presentViewController: &*alert,
            animated: true,
            completion: std::ptr::null::<Block<dyn Fn()>>()
        ];
    }
}

/// One button of an [`alert`]; its action runs at most once.
pub(crate) struct Button {
    label: &'static str,
    style: isize,
    action: Box<dyn FnOnce()>,
}

impl Button {
    pub(crate) fn new(label: &'static str, action: impl FnOnce() + 'static) -> Self {
        Self {
            label,
            style: ACTION_DEFAULT,
            action: Box::new(action),
        }
    }

    pub(crate) fn cancel(label: &'static str, action: impl FnOnce() + 'static) -> Self {
        Self {
            label,
            style: ACTION_CANCEL,
            action: Box::new(action),
        }
    }

    /// A button for an act the person should weigh, drawn in red.
    pub(crate) fn destructive(label: &'static str, action: impl FnOnce() + 'static) -> Self {
        Self {
            label,
            style: ACTION_DESTRUCTIVE,
            action: Box::new(action),
        }
    }
}

/// Shows an app alert over `presenter` (see [`window_presenter`]). Each
/// button runs its action when tapped. False when UIKit has no alert class;
/// the buttons are then dropped unrun.
pub(crate) fn alert(
    presenter: &AnyObject,
    title: &str,
    message: &str,
    buttons: Vec<Button>,
) -> bool {
    let (Some(alerts), Some(action_class)) = (class(c"UIAlertController"), class(c"UIAlertAction"))
    else {
        return false;
    };
    let title = NSString::from_str(title);
    let message = NSString::from_str(message);
    // SAFETY: documented UIAlertController and UIAlertAction calls with their
    // documented argument types, on the main thread.
    unsafe {
        let alert: Retained<AnyObject> = msg_send![
            alerts,
            alertControllerWithTitle: &*title,
            message: &*message,
            preferredStyle: ALERT_STYLE
        ];
        for button in buttons {
            let action = RefCell::new(Some(button.action));
            let block = RcBlock::new(move |_: NonNull<AnyObject>| {
                let action = action.borrow_mut().take();
                if let Some(action) = action {
                    action();
                }
            });
            let label = NSString::from_str(button.label);
            let action: Retained<AnyObject> = msg_send![
                action_class,
                actionWithTitle: &*label,
                style: button.style,
                handler: &*block
            ];
            let () = msg_send![&*alert, addAction: &*action];
        }
        let () = msg_send![
            presenter,
            presentViewController: &*alert,
            animated: true,
            completion: std::ptr::null::<Block<dyn Fn()>>()
        ];
    }
    true
}

/// Opens the system share sheet for `url` over the page view `web`.
pub(crate) fn share(web: &AnyObject, url: &str) {
    let (Some(sheet_class), Some(array_class), Some(url)) = (
        class(c"UIActivityViewController"),
        class(c"NSArray"),
        NSURL::URLWithString(&NSString::from_str(url)),
    ) else {
        return;
    };
    let Some(presenter) = presenter(web) else {
        return;
    };
    // SAFETY: documented UIActivityViewController and popover calls with
    // their documented argument types, on the main thread.
    unsafe {
        let items: Retained<AnyObject> = msg_send![array_class, arrayWithObject: &*url];
        let sheet: Retained<AnyObject> = msg_send![msg_send![sheet_class, alloc], initWithActivityItems: &*items, applicationActivities: std::ptr::null::<AnyObject>()];
        // On iPad the sheet is a popover and must name where it points.
        let popover: Option<Retained<AnyObject>> =
            msg_send![&*sheet, popoverPresentationController];
        if let Some(popover) = popover {
            let bounds: CGRect = msg_send![web, bounds];
            let () = msg_send![&*popover, setSourceView: web];
            let anchor = CGRect {
                origin: CGPoint::new(bounds.size.width / 2.0, bounds.size.height),
                size: CGSize::new(1.0, 1.0),
            };
            let () = msg_send![&*popover, setSourceRect: anchor];
        }
        let () = msg_send![
            &*presenter,
            presentViewController: &*sheet,
            animated: true,
            completion: std::ptr::null::<Block<dyn Fn()>>()
        ];
    }
}

/// Turns on WebKit's find interaction for `web`.
pub(crate) fn enable_find(web: &AnyObject) {
    // SAFETY: `setFindInteractionEnabled:` of WKWebView (iOS 16), on the main
    // thread; this app needs iOS 17.
    unsafe {
        let () = msg_send![web, setFindInteractionEnabled: true];
    }
}

/// Shows the find bar over `web`.
pub(crate) fn find(web: &AnyObject) {
    // SAFETY: WKWebView `findInteraction` (iOS 16) and UIFindInteraction
    // `presentFindNavigatorShowingReplace:`, on the main thread.
    unsafe {
        let interaction: Option<Retained<AnyObject>> = msg_send![web, findInteraction];
        if let Some(interaction) = interaction {
            let () = msg_send![&*interaction, presentFindNavigatorShowingReplace: false];
        }
    }
}

/// Goes to the next (`forward`) or the previous match of the find bar over
/// `web`; shows the bar when it is not open, as Safari does.
pub(crate) fn find_step(web: &AnyObject, forward: bool) {
    // SAFETY: WKWebView `findInteraction` (iOS 16) and UIFindInteraction
    // `isFindNavigatorVisible`, `findNext`, `findPrevious` and
    // `presentFindNavigatorShowingReplace:`, on the main thread.
    unsafe {
        let interaction: Option<Retained<AnyObject>> = msg_send![web, findInteraction];
        let Some(interaction) = interaction else {
            return;
        };
        let visible: bool = msg_send![&*interaction, isFindNavigatorVisible];
        if !visible {
            let () = msg_send![&*interaction, presentFindNavigatorShowingReplace: false];
        } else if forward {
            let () = msg_send![&*interaction, findNext];
        } else {
            let () = msg_send![&*interaction, findPrevious];
        }
    }
}

/// Whether the find bar shows over `web`, and its highlighted result and
/// result count; a development check.
#[cfg(debug_assertions)]
pub(crate) fn find_visible(web: &AnyObject) -> (bool, isize, isize) {
    // SAFETY: as in [`find_step`], and UIFindInteraction `activeFindSession`
    // (nullable) with UIFindSession `highlightedResultIndex` and
    // `resultCount` (iOS 16).
    unsafe {
        let interaction: Option<Retained<AnyObject>> = msg_send![web, findInteraction];
        let Some(interaction) = interaction else {
            return (false, 0, 0);
        };
        let visible: bool = msg_send![&*interaction, isFindNavigatorVisible];
        let session: Option<Retained<AnyObject>> = msg_send![&*interaction, activeFindSession];
        let (index, count) = session.map_or((0, 0), |session| {
            (
                msg_send![&*session, highlightedResultIndex],
                msg_send![&*session, resultCount],
            )
        });
        (visible, index, count)
    }
}

/// VoiceOver says `text`, when it is on.
pub(crate) fn announce(text: &str) {
    let text = NSString::from_str(text);
    // SAFETY: UIAccessibilityPostNotification with the announcement
    // notification and a string, on the main thread.
    unsafe {
        objc2_ui_kit::UIAccessibilityPostNotification(
            objc2_ui_kit::UIAccessibilityAnnouncementNotification,
            Some(&text),
        );
    }
}

/// A UIMenu titled `title` of `children` (UIMenuElements); `inline` shows
/// them in their parent, set off by a line.
pub(crate) fn menu(
    title: &str,
    identifier: Option<&NSString>,
    inline: bool,
    children: &[Retained<AnyObject>],
) -> Option<Retained<AnyObject>> {
    let menu_class = class(c"UIMenu")?;
    let title = NSString::from_str(title);
    let children = objc2_foundation::NSArray::from_retained_slice(children);
    // SAFETY: UIMenu `menuWithTitle:image:identifier:options:children:`
    // (iOS 13) with no image; `UIMenuOptionsDisplayInline` is 1 << 0.
    unsafe {
        msg_send![
            menu_class,
            menuWithTitle: &*title,
            image: null_mut::<AnyObject>(),
            identifier: identifier,
            options: usize::from(inline),
            children: &*children
        ]
    }
}

/// A UIAction titled `title` with SF Symbol `symbol` that runs `act`.
fn action(title: &str, symbol: &str, act: impl Fn() + 'static) -> Option<Retained<AnyObject>> {
    let (Some(action_class), Some(image_class)) = (class(c"UIAction"), class(c"UIImage")) else {
        return None;
    };
    let title = NSString::from_str(title);
    let symbol = NSString::from_str(symbol);
    let handler = RcBlock::new(move |_action: NonNull<AnyObject>| act());
    // SAFETY: UIImage `systemImageNamed:` (nil for an unknown name) and
    // UIAction `actionWithTitle:image:identifier:handler:` (iOS 13), on the
    // main thread.
    unsafe {
        let image: Option<Retained<AnyObject>> = msg_send![image_class, systemImageNamed: &*symbol];
        msg_send![
            action_class,
            actionWithTitle: &*title,
            image: image.as_deref(),
            identifier: null_mut::<AnyObject>(),
            handler: &*handler
        ]
    }
}

/// The web address of the link a context menu is for, if it has one.
fn link_of(element: &AnyObject) -> Option<String> {
    // SAFETY: WKContextMenuElementInfo `linkURL` (iOS 13, nullable), on the
    // main thread.
    let url: Option<Retained<NSURL>> = unsafe { msg_send![element, linkURL] };
    let url = url?.absoluteString()?.to_string();
    let scheme = url.split_once(':')?.0.to_ascii_lowercase();
    matches!(scheme.as_str(), "http" | "https").then_some(url)
}

/// The longest link shown as a menu's title, in characters.
const MAX_MENU_TITLE_CHARS: usize = 120;

/// The app's own items for a link: a new tab, a background tab.
fn link_items(app: &AppHandle, private: bool, url: &str) -> Vec<Retained<AnyObject>> {
    let (new_app, new_url) = (app.clone(), url.to_owned());
    let (back_app, back_url) = (app.clone(), url.to_owned());
    [
        action("Open in New Tab", "plus.square.on.square", move || {
            if let Err(error) = ops::open_tab(&new_app, Some(&new_url), private) {
                eprintln!("zephium-mobile: link not opened: {error}");
            }
        }),
        action(
            "Open in Background",
            "square.on.square",
            move || match ops::open_background(&back_app, &back_url, private) {
                Ok(_) => announce("Opened in a background tab"),
                Err(error) => eprintln!("zephium-mobile: link not opened: {error}"),
            },
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The context menu of a link: the app's items, then WebKit's own
/// (`suggested`: Open, Copy Link, Share and, for a linked picture, Save to
/// Photos).
fn link_menu(
    app: &AppHandle,
    private: bool,
    url: &str,
    suggested: Option<&AnyObject>,
) -> Option<Retained<AnyObject>> {
    let mut children = vec![menu("", None, true, &link_items(app, private, url))?];
    if let Some(suggested) = suggested {
        // SAFETY: NSArray `count` and `objectAtIndex:` of the UIMenuElement
        // array UIKit passes, on the main thread.
        let elements: Vec<Retained<AnyObject>> = unsafe {
            let count: usize = msg_send![suggested, count];
            (0..count)
                .map(|index| msg_send![suggested, objectAtIndex: index])
                .collect()
        };
        if let Some(theirs) = menu("", None, true, &elements).filter(|_| !elements.is_empty()) {
            children.push(theirs);
        }
    }
    let title: String = url.chars().take(MAX_MENU_TITLE_CHARS).collect();
    menu(&title, None, false, &children)
}

/// The context menu configuration of a link in a page of tab `private`.
fn link_configuration(app: &AppHandle, private: bool, url: String) -> Option<Retained<AnyObject>> {
    let config_class = class(c"UIContextMenuConfiguration")?;
    let app = app.clone();
    let provider = RcBlock::new(move |suggested: NonNull<AnyObject>| -> *mut AnyObject {
        // SAFETY: UIKit passes a live NSArray for the call.
        let suggested = unsafe { suggested.as_ref() };
        link_menu(&app, private, &url, Some(suggested))
            .map_or(null_mut(), Retained::autorelease_return)
    });
    // SAFETY: UIContextMenuConfiguration
    // `configurationWithIdentifier:previewProvider:actionProvider:` (iOS 13)
    // with no identifier, WebKit's own preview and this action provider.
    unsafe {
        msg_send![
            config_class,
            configurationWithIdentifier: null_mut::<AnyObject>(),
            previewProvider: std::ptr::null::<Block<dyn Fn() -> *mut AnyObject>>(),
            actionProvider: &*provider
        ]
    }
}

/// The titles of a link's context menu, as UIKit gets it, with no WebKit
/// items; a development check.
#[cfg(debug_assertions)]
pub(crate) fn link_menu_titles(app: &AppHandle, url: &str) -> Vec<String> {
    fn titles(element: &AnyObject, out: &mut Vec<String>) {
        // SAFETY: UIMenuElement `title`, and UIMenu `children` after
        // `isKindOfClass:`, on the main thread.
        unsafe {
            let title: Retained<NSString> = msg_send![element, title];
            out.push(title.to_string());
            let Some(menu_class) = class(c"UIMenu") else {
                return;
            };
            let is_menu: bool = msg_send![element, isKindOfClass: menu_class];
            if is_menu {
                let children: Retained<AnyObject> = msg_send![element, children];
                let count: usize = msg_send![&*children, count];
                for index in 0..count {
                    let child: Retained<AnyObject> = msg_send![&*children, objectAtIndex: index];
                    titles(&child, out);
                }
            }
        }
    }
    let mut out = Vec::new();
    if let Some(menu) = link_menu(app, false, url, None) {
        titles(&menu, &mut out);
    }
    out
}

/// Views whose gesture recognizers can see a touch on the page: the page
/// view, its subviews to `depth`, and the views above it.
#[cfg(debug_assertions)]
fn touch_views(web: &AnyObject, depth: usize) -> Vec<Retained<AnyObject>> {
    fn below(view: &AnyObject, depth: usize, out: &mut Vec<Retained<AnyObject>>) {
        out.push(objc2::Message::retain(view));
        if depth == 0 {
            return;
        }
        // SAFETY: UIView `subviews`, an NSArray of UIView, on the main thread.
        unsafe {
            let subviews: Retained<AnyObject> = msg_send![view, subviews];
            let count: usize = msg_send![&*subviews, count];
            for index in 0..count {
                let child: Retained<AnyObject> = msg_send![&*subviews, objectAtIndex: index];
                below(&child, depth - 1, out);
            }
        }
    }
    let mut views = Vec::new();
    below(web, depth, &mut views);
    // SAFETY: UIView `superview`, on the main thread.
    let mut up: Option<Retained<AnyObject>> = unsafe { msg_send![web, superview] };
    while let Some(view) = up {
        // SAFETY: as above.
        up = unsafe { msg_send![&*view, superview] };
        views.push(view);
    }
    views
}

/// The gesture recognizers of `view`.
#[cfg(debug_assertions)]
fn recognizers(view: &AnyObject) -> Vec<Retained<AnyObject>> {
    // SAFETY: UIView `gestureRecognizers`, an NSArray or nil, on the main
    // thread.
    unsafe {
        let list: Option<Retained<AnyObject>> = msg_send![view, gestureRecognizers];
        let Some(list) = list else {
            return Vec::new();
        };
        let count: usize = msg_send![&*list, count];
        (0..count)
            .map(|index| msg_send![&*list, objectAtIndex: index])
            .collect()
    }
}

/// Turns on the back and forward edge swipes. WebKit installs them only
/// when the setting changes on a view that is in a window, so the setting wry
/// made before the view had a window is made again. UIKit's swipes answer
/// fingers, trackpads and mice, never Apple Pencil, so a pencil stroke from
/// the edge of a drawing canvas stays a stroke.
pub(crate) fn enable_swipes(web: &AnyObject) {
    // SAFETY: WKWebView `setAllowsBackForwardNavigationGestures:`, on the
    // main thread.
    unsafe {
        let () = msg_send![web, setAllowsBackForwardNavigationGestures: false];
        let () = msg_send![web, setAllowsBackForwardNavigationGestures: true];
    }
}

/// The gesture recognizers that can see a touch on `web`, by view, with the
/// touch types each takes; a development check.
#[cfg(debug_assertions)]
pub(crate) fn gestures(web: &AnyObject) -> Vec<String> {
    let mut out = Vec::new();
    for view in touch_views(web, 2) {
        for recognizer in recognizers(&view) {
            // SAFETY: UIGestureRecognizer `allowedTouchTypes` and NSObject
            // `description`, on the main thread.
            let described: Option<Retained<NSString>> = unsafe {
                let types: Option<Retained<AnyObject>> = msg_send![&*recognizer, allowedTouchTypes];
                types.and_then(|types| msg_send![&*types, description])
            };
            out.push(format!(
                "{} > {} {}",
                view.class().name().to_string_lossy(),
                recognizer.class().name().to_string_lossy(),
                described
                    .map(|d| d.to_string().replace(['\n', ' '], ""))
                    .unwrap_or_default()
            ));
        }
    }
    out
}
