//! Hardware keyboard shortcuts. The table, the keys a page keeps and when a
//! shortcut can act are `crate::shortcuts`.
//!
//! The window's root view holds one [`WindowHost`], and the host holds the
//! chrome's web view, the page host with every page view, and the floating
//! button. Whichever of them has the keyboard focus, its responder chain
//! reaches the host, and the host performs every shortcut
//! (`zephiumShortcut:`). On iPadOS 26 and later the shortcuts are the app's
//! main menu, which the menu bar and the Command overlay show. Before that
//! the host lists them as its key commands, which the Command overlay shows.
//! A shortcut that cannot act now is greyed out, and its keys go on to the
//! page.

use std::cell::{Cell, RefCell};
use std::ptr::{null_mut, NonNull};

use block2::RcBlock;
use objc2::rc::{Allocated, Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject, Sel};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_core_foundation::CGPoint;
use objc2_foundation::{NSArray, NSString};
use objc2_ui_kit::{UIApplication, UIEvent, UIResponder, UIView, UIViewAutoresizing};
use tauri::{AppHandle, Manager};

use super::pages::PageAction;
use super::{ops, pages, ui, Shared};
use crate::contract::ChromeCommand;
use crate::shortcuts::{self, Binding, Context, Menu, Shortcut, BINDINGS};
use crate::split::{self, Side};

/// `UIMenuElementAttributesHidden` (UIMenuElement.h).
const ATTRIBUTE_HIDDEN: usize = 1 << 2;
/// `UIMenuSystemElementGroupPreferenceRemoved` (UIMenuSystem.h, iOS 26).
const GROUP_REMOVED: isize = 1;

#[link(name = "UIKit", kind = "framework")]
extern "C" {
    // UIMenu.h, iOS 13.
    static UIMenuApplication: &'static NSString;
    static UIMenuFile: &'static NSString;
    static UIMenuEdit: &'static NSString;
    static UIMenuView: &'static NSString;
    static UIMenuWindow: &'static NSString;
    static UIMenuPreferences: &'static NSString;
    static UIMenuTextSize: &'static NSString;
    // UITextField.h, iOS 2.
    static UITextFieldTextDidEndEditingNotification: &'static NSString;
}

/// The identifiers of the menus this app adds to the menu bar.
const HISTORY_MENU: &str = "com.evanmschultz.zephium.menu.history";
const SETTINGS_MENU: &str = "com.evanmschultz.zephium.menu.settings";

pub(crate) struct WindowIvars {
    app: AppHandle,
}

define_class!(
    #[unsafe(super(UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ZephiumWindowHost"]
    #[ivars = WindowIvars]
    /// Holds the chrome, the pages and the button; see the module docs.
    pub(crate) struct WindowHost;

    impl WindowHost {
        /// The host itself is no touch target: what no view in it takes
        /// goes to the root view, as before the host existed.
        #[unsafe(method(hitTest:withEvent:))]
        fn hit_test(&self, point: CGPoint, event: Option<&UIEvent>) -> *mut AnyObject {
            // SAFETY: UIView `hitTest:withEvent:`, on the main thread.
            let hit: *mut AnyObject =
                unsafe { msg_send![super(self), hitTest: point, withEvent: event] };
            if std::ptr::eq(hit.cast_const(), std::ptr::from_ref(self).cast()) {
                null_mut()
            } else {
                hit
            }
        }

        /// It takes the keyboard focus when nothing else in the window has
        /// it, so the shortcuts work before anything was touched.
        #[unsafe(method(canBecomeFirstResponder))]
        fn can_become_first_responder(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(keyCommands))]
        fn key_commands(&self) -> *mut AnyObject {
            responder_commands()
        }

        #[unsafe(method(canPerformAction:withSender:))]
        fn can_perform(&self, action: Sel, sender: Option<&AnyObject>) -> Bool {
            if action == sel!(zephiumShortcut:) {
                let shortcut = sender.and_then(read_command).map(|(shortcut, _)| shortcut);
                return Bool::new(shortcut.is_some_and(|s| can_act(&self.ivars().app, s)));
            }
            // SAFETY: UIResponder `canPerformAction:withSender:`, on the
            // main thread.
            unsafe { msg_send![super(self), canPerformAction: action, withSender: sender] }
        }

        #[unsafe(method(zephiumShortcut:))]
        fn shortcut(&self, sender: Option<&AnyObject>) {
            if let Some((shortcut, keys)) = sender.and_then(read_command) {
                perform(&self.ivars().app, shortcut, keys);
            }
        }

        /// A native text field gave up the focus. The find bar's does when it
        /// closes, and leaves the focus nowhere; the shown page takes it
        /// back once UIKit is done moving it.
        #[unsafe(method(fieldEnded:))]
        fn field_ended(&self, _note: Option<&AnyObject>) {
            // SAFETY: NSObject `performSelector:withObject:afterDelay:`
            // (NSRunLoop.h) with a method of this class that takes one
            // object; on the main thread.
            unsafe {
                let () = msg_send![
                    self,
                    performSelector: sel!(refocus:),
                    withObject: null_mut::<AnyObject>(),
                    afterDelay: 0.0f64
                ];
            }
        }

        #[unsafe(method(refocus:))]
        fn refocus(&self, _sender: Option<&AnyObject>) {
            ensure_focus(&self.ivars().app);
        }

        /// Reached only when the focus is inside the host; see [`ensure_focus`].
        #[unsafe(method(zephiumProbe:))]
        fn probe(&self, _sender: Option<&AnyObject>) {
            PROBED.set(true);
        }
    }
);

struct Window {
    host: Retained<WindowHost>,
    chrome: Option<Weak<UIView>>,
}

thread_local! {
    static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
    /// The key commands, made once.
    static COMMANDS: RefCell<Option<Retained<NSArray<AnyObject>>>> = const { RefCell::new(None) };
    /// The shortcuts are in the main menu (iPadOS 26 and later).
    static IN_MAIN_MENU: Cell<bool> = const { Cell::new(false) };
    static PROBED: Cell<bool> = const { Cell::new(false) };
}

/// The host in `root`, made once: the chrome's web view moves into it, and
/// the caller adds the page host and the button. On the main thread.
pub(crate) fn window_host(
    mtm: MainThreadMarker,
    app: &AppHandle,
    root: &UIView,
) -> Retained<UIView> {
    let existing = WINDOW.with_borrow(|window| {
        window
            .as_ref()
            .filter(|w| w.host.superview().is_some_and(|s| std::ptr::eq(&*s, root)))
            .map(|w| w.host.clone())
    });
    if let Some(host) = existing {
        return host.into_super();
    }
    // The chrome is the first web view wry put in the root view; a page view
    // just made sits after it until the page host takes it.
    let chrome = first_web_view(root);
    let this = WindowHost::alloc(mtm).set_ivars(WindowIvars { app: app.clone() });
    // SAFETY: UIView's designated initializer.
    let host: Retained<WindowHost> =
        unsafe { msg_send![super(this), initWithFrame: root.bounds()] };
    host.setAutoresizingMask(
        UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight,
    );
    root.addSubview(&host);
    if let Some(chrome) = &chrome {
        // Its frame is the root's bounds, the host's too, so it stays put.
        host.addSubview(chrome);
    }
    observe_fields(&host);
    WINDOW.with_borrow_mut(|window| {
        *window = Some(Window {
            host: host.clone(),
            chrome: chrome.as_deref().map(Weak::from),
        });
    });
    host.into_super()
}

/// `host` hears when a native text field ends editing.
fn observe_fields(host: &WindowHost) {
    let Some(center_class) = AnyClass::get(c"NSNotificationCenter") else {
        return;
    };
    // SAFETY: NSNotificationCenter `defaultCenter` and
    // `addObserver:selector:name:object:` with a method of the observer that
    // takes the notification; the host lives as long as the window.
    unsafe {
        let center: Retained<AnyObject> = msg_send![center_class, defaultCenter];
        let () = msg_send![
            &*center,
            addObserver: host,
            selector: sel!(fieldEnded:),
            name: UITextFieldTextDidEndEditingNotification,
            object: null_mut::<AnyObject>()
        ];
    }
}

fn first_web_view(root: &UIView) -> Option<Retained<UIView>> {
    let web_class = AnyClass::get(c"WKWebView")?;
    root.subviews().iter().find(|view| {
        // SAFETY: NSObject `isKindOfClass:`.
        unsafe { msg_send![&**view, isKindOfClass: web_class] }
    })
}

/// The chrome's web view, once the host holds it.
pub(crate) fn chrome_view() -> Option<Retained<UIView>> {
    WINDOW.with_borrow(|window| window.as_ref()?.chrome.as_ref()?.load())
}

/// Gives the keyboard focus to the chrome. On the main thread.
pub(crate) fn focus_chrome() {
    if let Some(chrome) = chrome_view() {
        // SAFETY: UIResponder `becomeFirstResponder`, on the main thread.
        let _: bool = unsafe { msg_send![&*chrome, becomeFirstResponder] };
    }
}

/// Whether the keyboard focus is inside the host: a shortcut sent to the
/// focus would reach it.
fn focus_inside() -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    PROBED.set(false);
    let application = UIApplication::sharedApplication(mtm);
    // SAFETY: UIApplication `sendAction:to:from:forEvent:` with no target
    // sends the action along the focus's responder chain, at once; on the
    // main thread.
    let _: bool = unsafe {
        msg_send![
            &*application,
            sendAction: sel!(zephiumProbe:),
            to: null_mut::<AnyObject>(),
            from: null_mut::<AnyObject>(),
            forEvent: null_mut::<AnyObject>()
        ]
    };
    PROBED.get()
}

/// Whether a native sheet or alert is over the window: it has the focus.
fn covered(host: &WindowHost) -> bool {
    let Some(window) = host.window() else {
        return true;
    };
    let Some(top) = ui::window_presenter(&window) else {
        return true;
    };
    // SAFETY: UIWindow `rootViewController` (nullable), on the main thread.
    let root: Option<Retained<AnyObject>> = unsafe { msg_send![&*window, rootViewController] };
    !root.is_some_and(|root| std::ptr::eq(Retained::as_ptr(&root), Retained::as_ptr(&top)))
}

/// When the keyboard focus is nowhere in the host (at launch, after the
/// focused page closed), the shown page takes it, else the chrome, so the
/// shortcuts and the arrow keys work at once. A native sheet or alert keeps
/// its focus. On the main thread.
pub(crate) fn ensure_focus(app: &AppHandle) {
    let Some(host) = WINDOW.with_borrow(|w| w.as_ref().map(|w| w.host.clone())) else {
        return;
    };
    if covered(&host) || focus_inside() {
        return;
    }
    if !pages::focus_shown(app) {
        focus_chrome();
    }
    if !focus_inside() {
        // SAFETY: UIResponder `becomeFirstResponder`, on the main thread.
        let _: bool = unsafe { msg_send![&*host, becomeFirstResponder] };
    }
}

/// The shortcut a key command or menu command carries, and its keys.
fn read_command(sender: &AnyObject) -> Option<(Shortcut, Option<(String, isize)>)> {
    // SAFETY: `respondsToSelector:` first, then UICommand `propertyList`
    // and UIKeyCommand `input` (nullable) and `modifierFlags`; on the main
    // thread.
    unsafe {
        let has_list: bool = msg_send![sender, respondsToSelector: sel!(propertyList)];
        if !has_list {
            return None;
        }
        let list: Option<Retained<AnyObject>> = msg_send![sender, propertyList];
        let list = list?;
        let key = list.downcast_ref::<NSString>()?.to_string();
        let shortcut = Shortcut::from_key(&key)?;
        let has_input: bool = msg_send![sender, respondsToSelector: sel!(input)];
        let keys = if has_input {
            let input: Option<Retained<NSString>> = msg_send![sender, input];
            let flags: isize = msg_send![sender, modifierFlags];
            input.map(|input| (input.to_string(), flags))
        } else {
            None
        };
        Some((shortcut, keys))
    }
}

/// What the shortcuts can act on now.
fn context(app: &AppHandle) -> Context {
    // The space shown's tabs and the spaces first: neither may be read
    // while the tab list is locked.
    let tabs = ops::shown_tabs(app).len();
    let spaces = super::library::space_count(app);
    let shared = app.state::<Shared>();
    let model = shared.model();
    let tab = model.active_id().and_then(|id| model.tab(id));
    let page = tab.is_some_and(|tab| !pages::is_blank(&tab.url));
    Context {
        tabs,
        spaces,
        page,
        loaded: page && tab.is_some_and(|tab| tab.error.is_none()),
        can_go_back: tab.is_some_and(|tab| tab.can_go_back),
        can_go_forward: tab.is_some_and(|tab| tab.can_go_forward),
        closed: model.can_reopen(),
        sheet: super::page_host::sheet_open(),
        applet: model.applet_alone(),
        split: model.split_shown(),
    }
}

fn can_act(app: &AppHandle, shortcut: Shortcut) -> bool {
    shortcuts::available(shortcut, context(app))
}

/// Performs `shortcut`, pressed on `keys` (none from a menu). On the main
/// thread.
pub(crate) fn perform(app: &AppHandle, shortcut: Shortcut, keys: Option<(String, isize)>) {
    // Told first: the shortcut may close or leave the test page.
    pages::tell_test_page(app, shortcut, keys.as_ref());
    let result = match shortcut {
        Shortcut::NewTab => chrome(app, ChromeCommand::NewTab),
        Shortcut::NewPrivateTab => chrome(app, ChromeCommand::NewPrivateTab),
        Shortcut::OpenAddress => {
            focus_chrome();
            ops::show_address(app);
            Ok(())
        }
        Shortcut::CloseTab => ops::close_active(app),
        Shortcut::ReopenClosedTab => ops::reopen_tab(app),
        Shortcut::Find => ops::find_active(app, None),
        Shortcut::FindNext => ops::find_active(app, Some(true)),
        Shortcut::FindPrevious => ops::find_active(app, Some(false)),
        Shortcut::Reload => ops::active_page_action(app, PageAction::Reload),
        Shortcut::Back => ops::active_page_action(app, PageAction::Back),
        Shortcut::Forward => ops::active_page_action(app, PageAction::Forward),
        Shortcut::ZoomIn | Shortcut::ZoomOut | Shortcut::ActualSize => {
            ops::zoom_active(app, shortcut)
        }
        Shortcut::ToggleSidebar => {
            ops::chrome_command(app, ChromeCommand::ToggleSidebar);
            Ok(())
        }
        Shortcut::ToggleNavigation => {
            super::page_host::toggle(app);
            Ok(())
        }
        Shortcut::ShowAllTabs => chrome(app, ChromeCommand::Tabs),
        Shortcut::ShowHistory => chrome(app, ChromeCommand::History),
        Shortcut::Settings => chrome(app, ChromeCommand::Settings),
        Shortcut::NextTab => ops::step_tab(app, true),
        Shortcut::PreviousTab => ops::step_tab(app, false),
        Shortcut::ShowTab(number) => ops::show_tab(app, number),
        Shortcut::ShowSpace(number) => super::library::show_space(app, number),
        Shortcut::NextSpace => super::library::step_space(app, true),
        Shortcut::PreviousSpace => super::library::step_space(app, false),
        Shortcut::LeaveApplet => ops::leave_applet(app),
        Shortcut::FocusLeftPane => ops::focus_pane(app, Side::Left),
        Shortcut::FocusRightPane => ops::focus_pane(app, Side::Right),
        Shortcut::DividerLeft => ops::step_split(app, -split::STEP).map(drop),
        Shortcut::DividerRight => ops::step_split(app, split::STEP).map(drop),
        Shortcut::CloseSheet => {
            ops::chrome_command(app, ChromeCommand::CloseSheet);
            // The page under the sheet gets the keys back, as in Safari.
            pages::focus_active(app);
            Ok(())
        }
    };
    if let Err(error) = result {
        eprintln!(
            "zephium-mobile: shortcut {} not done: {error}",
            shortcut.id()
        );
    }
}

/// A shortcut that opens a sheet of the chrome: the chrome takes the focus,
/// so its field or list gets the keys.
fn chrome(app: &AppHandle, command: ChromeCommand) -> Result<(), String> {
    focus_chrome();
    ops::chrome_command(app, command);
    Ok(())
}

fn key_command(binding: &Binding) -> Option<Retained<AnyObject>> {
    let class = AnyClass::get(c"UIKeyCommand")?;
    let title = NSString::from_str(binding.title);
    let input = NSString::from_str(binding.input);
    let key = NSString::from_str(&binding.key());
    // SAFETY: UIKeyCommand
    // `commandWithTitle:image:action:input:modifierFlags:propertyList:`
    // (iOS 13) with no image and a property list unique to the binding,
    // `setWantsPriorityOverSystemBehavior:` (iOS 15) and UIMenuElement
    // `setAttributes:`; on the main thread.
    unsafe {
        let command: Retained<AnyObject> = msg_send![
            class,
            commandWithTitle: &*title,
            image: null_mut::<AnyObject>(),
            action: sel!(zephiumShortcut:),
            input: &*input,
            modifierFlags: binding.modifiers,
            propertyList: &*key
        ];
        let () = msg_send![&*command, setWantsPriorityOverSystemBehavior: true];
        if !binding.shown {
            let () = msg_send![&*command, setAttributes: ATTRIBUTE_HIDDEN];
        }
        Some(command)
    }
}

fn commands_of(menu: Option<Menu>) -> Vec<Retained<AnyObject>> {
    BINDINGS
        .iter()
        .filter(|binding| menu.is_none_or(|menu| binding.menu == menu))
        .filter_map(key_command)
        .collect()
}

/// The host's key commands: every shortcut, unless the main menu has them.
fn responder_commands() -> *mut AnyObject {
    if IN_MAIN_MENU.get() {
        return null_mut();
    }
    let list = COMMANDS.with_borrow_mut(|cached| {
        cached
            .get_or_insert_with(|| NSArray::from_retained_slice(&commands_of(None)))
            .clone()
    });
    Retained::autorelease_return(list).cast()
}

/// Puts the shortcuts in the main menu, where iPadOS 26 and later have one
/// (`UIMainMenuSystem`); otherwise they stay the host's key commands. The
/// system's own Find, Sidebar and Toolbar items go: the app's take their
/// keys. With `ours` false the main menu is the system's alone and the key
/// commands are used, as on an older system (a development check). On the
/// main thread, early.
pub(crate) fn install_main_menu(ours: bool) {
    let (Some(system_class), Some(config_class)) = (
        AnyClass::get(c"UIMainMenuSystem"),
        AnyClass::get(c"UIMainMenuSystemConfiguration"),
    ) else {
        return;
    };
    // SAFETY: UIMainMenuSystemConfiguration `init` and its preference
    // setters, UIMainMenuSystem `sharedSystem` and
    // `setBuildConfiguration:buildHandler:` (all iOS 26, guarded by the
    // class lookups); the handler gets a UIMenuBuilder; on the main thread.
    unsafe {
        let made: Allocated<AnyObject> = msg_send![config_class, alloc];
        let config: Retained<AnyObject> = msg_send![made, init];
        if ours {
            let () = msg_send![&*config, setFindingPreference: GROUP_REMOVED];
            let () = msg_send![&*config, setSidebarPreference: GROUP_REMOVED];
            let () = msg_send![&*config, setToolbarPreference: GROUP_REMOVED];
        }
        let handler = RcBlock::new(move |builder: NonNull<AnyObject>| {
            if ours {
                build_menu(builder.as_ref());
            }
        });
        let system: Retained<AnyObject> = msg_send![system_class, sharedSystem];
        let () = msg_send![&*system, setBuildConfiguration: &*config, buildHandler: &*handler];
    }
    IN_MAIN_MENU.set(ours);
}

/// Adds the shortcuts to the menus Safari has them in. UIKit raises an
/// exception for two commands with one action and property list, so each
/// binding carries its own (`Binding::key`).
fn build_menu(builder: &AnyObject) {
    let inline = |menu: Menu| ui::menu("", None, true, &commands_of(Some(menu)));
    // SAFETY: UIMenuBuilder insert, find and replace calls with menus made
    // here and UIKit's own menu identifiers (iOS 13); an identifier the
    // menu lacks makes the call do nothing. On the main thread.
    unsafe {
        // Format › Font › Bigger and Smaller hold Command-plus and
        // Command-minus, which zoom the page in a browser.
        let () = msg_send![builder, removeMenuForIdentifier: UIMenuTextSize];
        if let Some(file) = inline(Menu::File) {
            let () =
                msg_send![builder, insertChildMenu: &*file, atStartOfMenuForIdentifier: UIMenuFile];
        }
        if let Some(edit) = inline(Menu::Edit) {
            let () =
                msg_send![builder, insertChildMenu: &*edit, atEndOfMenuForIdentifier: UIMenuEdit];
        }
        if let Some(view) = inline(Menu::View) {
            let () =
                msg_send![builder, insertChildMenu: &*view, atStartOfMenuForIdentifier: UIMenuView];
        }
        let history_id = NSString::from_str(HISTORY_MENU);
        if let Some(history) = ui::menu(
            "History",
            Some(&history_id),
            false,
            &commands_of(Some(Menu::History)),
        ) {
            let () = msg_send![builder, insertSiblingMenu: &*history, afterMenuForIdentifier: UIMenuView];
        }
        if let Some(window) = inline(Menu::Window) {
            let () = msg_send![builder, insertChildMenu: &*window, atStartOfMenuForIdentifier: UIMenuWindow];
        }
        // Settings… takes the place of the system's own, which opens the
        // app's page in the Settings app.
        let preferences: Option<Retained<AnyObject>> =
            msg_send![builder, menuForIdentifier: UIMenuPreferences];
        let settings_id = NSString::from_str(SETTINGS_MENU);
        let settings = ui::menu(
            "",
            Some(if preferences.is_some() {
                UIMenuPreferences
            } else {
                &settings_id
            }),
            true,
            &commands_of(Some(Menu::App)),
        );
        if let Some(settings) = settings {
            if preferences.is_some() {
                let () = msg_send![builder, replaceMenuForIdentifier: UIMenuPreferences, withMenu: &*settings];
            } else {
                let () = msg_send![builder, insertChildMenu: &*settings, atEndOfMenuForIdentifier: UIMenuApplication];
            }
        }
    }
    #[cfg(debug_assertions)]
    record_menu(builder);
}

#[cfg(debug_assertions)]
thread_local! {
    /// This app's commands as the last menu build left them; a development
    /// check.
    static BUILT: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Notes this app's commands in the menus just built; a development check.
#[cfg(debug_assertions)]
fn record_menu(builder: &AnyObject) {
    let history_id = NSString::from_str(HISTORY_MENU);
    let mut lines = Vec::new();
    // SAFETY: UIMenuBuilder `menuForIdentifier:` (nullable) with UIKit's
    // identifiers and ours, and UIMenu `title`; on the main thread.
    unsafe {
        for id in [
            UIMenuApplication,
            UIMenuFile,
            UIMenuEdit,
            UIMenuView,
            &*history_id,
            UIMenuWindow,
        ] {
            let menu: Option<Retained<AnyObject>> = msg_send![builder, menuForIdentifier: id];
            match menu {
                Some(menu) => {
                    let title: Retained<NSString> = msg_send![&*menu, title];
                    walk_menu(&menu, &title.to_string(), &mut lines);
                }
                None => lines.push(format!("no menu {id}")),
            }
        }
    }
    BUILT.with_borrow_mut(|built| *built = lines);
}

#[cfg(debug_assertions)]
fn walk_menu(menu: &AnyObject, top: &str, lines: &mut Vec<String>) {
    let Some(menu_class) = AnyClass::get(c"UIMenu") else {
        return;
    };
    // SAFETY: UIMenu `children` and NSArray `count` and `objectAtIndex:`;
    // UIKeyCommand getters only after `respondsToSelector:`; on the main
    // thread.
    unsafe {
        let children: Retained<AnyObject> = msg_send![menu, children];
        let count: usize = msg_send![&*children, count];
        for index in 0..count {
            let child: Retained<AnyObject> = msg_send![&*children, objectAtIndex: index];
            let is_menu: bool = msg_send![&*child, isKindOfClass: menu_class];
            if is_menu {
                walk_menu(&child, top, lines);
                continue;
            }
            let has_input: bool = msg_send![&*child, respondsToSelector: sel!(input)];
            if !has_input {
                continue;
            }
            let action: Option<Sel> = msg_send![&*child, action];
            if action != Some(sel!(zephiumShortcut:)) {
                continue;
            }
            let title: Retained<NSString> = msg_send![&*child, title];
            let input: Option<Retained<NSString>> = msg_send![&*child, input];
            let flags: isize = msg_send![&*child, modifierFlags];
            let attributes: usize = msg_send![&*child, attributes];
            let hidden = if attributes & ATTRIBUTE_HIDDEN == 0 {
                ""
            } else {
                " hidden"
            };
            lines.push(format!(
                "{top}: {title} {:?} {flags:#x}{hidden}",
                input.map(|i| i.to_string()).unwrap_or_default()
            ));
        }
    }
}

/// The key commands UIKit reads from the focus's responder chain and the
/// main menu's state; a development check.
#[cfg(debug_assertions)]
pub(crate) fn describe(app: &AppHandle) -> serde_json::Value {
    use serde_json::json;
    let host = WINDOW.with_borrow(|w| w.as_ref().map(|w| w.host.clone()));
    let listed: Vec<String> = host
        .as_ref()
        .map(|host| {
            // SAFETY: UIResponder `keyCommands` and UIKeyCommand getters, on
            // the main thread.
            unsafe {
                let list: Option<Retained<AnyObject>> = msg_send![&**host, keyCommands];
                list.map(|list| {
                    let count: usize = msg_send![&*list, count];
                    (0..count)
                        .map(|index| {
                            let command: Retained<AnyObject> =
                                msg_send![&*list, objectAtIndex: index];
                            let title: Retained<NSString> = msg_send![&*command, title];
                            let input: Option<Retained<NSString>> = msg_send![&*command, input];
                            let flags: isize = msg_send![&*command, modifierFlags];
                            format!(
                                "{title} {:?} {flags:#x}",
                                input.map(|i| i.to_string()).unwrap_or_default()
                            )
                        })
                        .collect()
                })
                .unwrap_or_default()
            }
        })
        .unwrap_or_default();
    let available: Vec<String> = BINDINGS
        .iter()
        .filter(|b| b.shown && can_act(app, b.shortcut))
        .map(|b| b.shortcut.id())
        .collect();
    let chrome_in_host = chrome_view()
        .zip(host.as_ref())
        .is_some_and(|(chrome, host)| {
            chrome
                .superview()
                .is_some_and(|s| std::ptr::eq(&*s, &***host))
        });
    json!({
        "mainMenu": IN_MAIN_MENU.get(),
        "mainMenuSystem": AnyClass::get(c"UIMainMenuSystem").is_some(),
        "keyCommands": listed,
        "available": available,
        "focusInside": focus_inside(),
        "chromeInHost": chrome_in_host,
        "menuBar": BUILT.with_borrow(Clone::clone),
        "chromeFocused": chrome_view().is_some_and(|chrome| holds_focus(&chrome)),
        "pageFocused": pages::active_view(app).is_some_and(|page| holds_focus(&page)),
    })
}

/// Whether `view` or a view in it is the first responder; a development
/// check.
#[cfg(debug_assertions)]
fn holds_focus(view: &UIView) -> bool {
    view.isFirstResponder() || view.subviews().iter().any(|sub| holds_focus(&sub))
}

/// Whether `web`'s responder chain reaches the host, as UIKit walks it for
/// a shortcut; a development check.
#[cfg(debug_assertions)]
pub(crate) fn chain_reaches_host(web: &AnyObject) -> bool {
    let Some(host) = WINDOW.with_borrow(|w| w.as_ref().map(|w| w.host.clone())) else {
        return false;
    };
    let target: *const AnyObject = Retained::as_ptr(&host).cast();
    // SAFETY: UIResponder `nextResponder`, on the main thread.
    let mut next: Option<Retained<AnyObject>> = unsafe { msg_send![web, nextResponder] };
    while let Some(responder) = next {
        if std::ptr::eq(Retained::as_ptr(&responder), target) {
            return true;
        }
        // SAFETY: as above.
        next = unsafe { msg_send![&*responder, nextResponder] };
    }
    false
}
