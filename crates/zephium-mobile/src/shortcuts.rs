//! Hardware keyboard shortcuts: each one's name, keys and place in the
//! iPadOS menu bar, and the tab and zoom steps they take. Pure, so it is
//! tested on any host; `app/keys.rs` hands the table to UIKit.
//!
//! The keys are Safari's on iPad and the Mac wherever Safari has one. Every
//! shortcut holds Command or Control, so plain typing, arrows, Tab, Escape
//! and the editing keys (Command-C, V, X, Z, A) stay with the page.

/// `UIKeyModifierShift`, `UIKeyModifierControl`, `UIKeyModifierAlternate`
/// and `UIKeyModifierCommand` (UICommand.h).
pub const SHIFT: isize = 1 << 17;
pub const CONTROL: isize = 1 << 18;
pub const OPTION: isize = 1 << 19;
pub const COMMAND: isize = 1 << 20;

/// What a shortcut does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shortcut {
    NewTab,
    NewPrivateTab,
    OpenAddress,
    CloseTab,
    ReopenClosedTab,
    Find,
    FindNext,
    FindPrevious,
    Reload,
    ZoomIn,
    ZoomOut,
    ActualSize,
    ToggleSidebar,
    ToggleNavigation,
    ShowAllTabs,
    Back,
    Forward,
    ShowHistory,
    NextTab,
    PreviousTab,
    /// Tab 1 to 8 by place; 9 is the last tab, as in Safari.
    ShowTab(u8),
    /// Space 1 to 9 by place, as on the Mac.
    ShowSpace(u8),
    NextSpace,
    PreviousSpace,
    Settings,
    /// Escape while a chrome sheet is open, wherever the focus is.
    CloseSheet,
    /// Leaves the applet that fills the screen, as its Back button does.
    LeaveApplet,
    /// Gives the keys to the left or right pane of a split (iPad).
    FocusLeftPane,
    FocusRightPane,
    /// Moves the divider of a split one step left or right (iPad).
    DividerLeft,
    DividerRight,
}

/// The menu of the iPadOS menu bar a shortcut sits in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    /// The app's own menu, where Settings goes.
    App,
    File,
    Edit,
    View,
    History,
    Window,
}

/// One key combination for a shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    pub shortcut: Shortcut,
    pub title: &'static str,
    /// UIKeyCommand `input`: the key's character without modifiers.
    pub input: &'static str,
    pub modifiers: isize,
    pub menu: Menu,
    /// Shown in the menu bar and the Command overlay; a hidden binding is a
    /// second key for a shortcut shown elsewhere.
    pub shown: bool,
}

const fn shown(
    shortcut: Shortcut,
    title: &'static str,
    input: &'static str,
    modifiers: isize,
    menu: Menu,
) -> Binding {
    Binding {
        shortcut,
        title,
        input,
        modifiers,
        menu,
        shown: true,
    }
}

const fn hidden(binding: Binding) -> Binding {
    Binding {
        shown: false,
        ..binding
    }
}

impl Binding {
    /// What tells this binding's key command apart from every other: UIKit
    /// refuses (and raises an exception for) two commands with the same
    /// action and property list. A shown binding is its shortcut's id; a
    /// hidden one adds its keys.
    pub fn key(&self) -> String {
        let id = self.shortcut.id();
        if self.shown {
            id
        } else {
            format!("{id} {} {:#x}", self.input.escape_debug(), self.modifiers)
        }
    }
}

/// Every binding, in menu order.
pub const BINDINGS: &[Binding] = &[
    shown(Shortcut::NewTab, "New Tab", "t", COMMAND, Menu::File),
    shown(
        Shortcut::NewPrivateTab,
        "New Private Tab",
        "n",
        SHIFT | COMMAND,
        Menu::File,
    ),
    shown(
        Shortcut::OpenAddress,
        "Open Location",
        "l",
        COMMAND,
        Menu::File,
    ),
    shown(Shortcut::CloseTab, "Close Tab", "w", COMMAND, Menu::File),
    shown(
        Shortcut::ReopenClosedTab,
        "Reopen Closed Tab",
        "t",
        SHIFT | COMMAND,
        Menu::File,
    ),
    shown(Shortcut::Find, "Find on Page", "f", COMMAND, Menu::Edit),
    shown(Shortcut::FindNext, "Find Next", "g", COMMAND, Menu::Edit),
    shown(
        Shortcut::FindPrevious,
        "Find Previous",
        "g",
        SHIFT | COMMAND,
        Menu::Edit,
    ),
    shown(Shortcut::Reload, "Reload Page", "r", COMMAND, Menu::View),
    shown(Shortcut::ZoomIn, "Zoom In", "+", COMMAND, Menu::View),
    // Command-plus is typed as Command-equals on most keyboards.
    hidden(shown(Shortcut::ZoomIn, "Zoom In", "=", COMMAND, Menu::View)),
    shown(Shortcut::ZoomOut, "Zoom Out", "-", COMMAND, Menu::View),
    shown(
        Shortcut::ActualSize,
        "Actual Size",
        "0",
        COMMAND,
        Menu::View,
    ),
    shown(
        Shortcut::ToggleSidebar,
        "Show or Hide Sidebar",
        "l",
        SHIFT | COMMAND,
        Menu::View,
    ),
    // Safari on iPad gives Option-Command-T no meaning; on the Mac it is
    // Show/Hide Toolbar.
    shown(
        Shortcut::ToggleNavigation,
        "Show or Hide Navigation",
        "t",
        OPTION | COMMAND,
        Menu::View,
    ),
    shown(
        Shortcut::ShowAllTabs,
        "Show All Tabs",
        "\\",
        SHIFT | COMMAND,
        Menu::View,
    ),
    shown(Shortcut::Back, "Back", "[", COMMAND, Menu::History),
    shown(Shortcut::Forward, "Forward", "]", COMMAND, Menu::History),
    shown(
        Shortcut::ShowHistory,
        "Show History",
        "y",
        COMMAND,
        Menu::History,
    ),
    shown(
        Shortcut::NextTab,
        "Show Next Tab",
        "\t",
        CONTROL,
        Menu::Window,
    ),
    shown(
        Shortcut::PreviousTab,
        "Show Previous Tab",
        "\t",
        CONTROL | SHIFT,
        Menu::Window,
    ),
    // Safari's second pair. UIKit may report Shift-] as "}" or as "]", so
    // both are bound.
    hidden(shown(
        Shortcut::NextTab,
        "Show Next Tab",
        "]",
        SHIFT | COMMAND,
        Menu::Window,
    )),
    hidden(shown(
        Shortcut::NextTab,
        "Show Next Tab",
        "}",
        SHIFT | COMMAND,
        Menu::Window,
    )),
    hidden(shown(
        Shortcut::PreviousTab,
        "Show Previous Tab",
        "[",
        SHIFT | COMMAND,
        Menu::Window,
    )),
    hidden(shown(
        Shortcut::PreviousTab,
        "Show Previous Tab",
        "{",
        SHIFT | COMMAND,
        Menu::Window,
    )),
    shown(
        Shortcut::ShowTab(1),
        "Show Tab 1",
        "1",
        COMMAND,
        Menu::Window,
    ),
    shown(
        Shortcut::ShowTab(2),
        "Show Tab 2",
        "2",
        COMMAND,
        Menu::Window,
    ),
    shown(
        Shortcut::ShowTab(3),
        "Show Tab 3",
        "3",
        COMMAND,
        Menu::Window,
    ),
    shown(
        Shortcut::ShowTab(4),
        "Show Tab 4",
        "4",
        COMMAND,
        Menu::Window,
    ),
    shown(
        Shortcut::ShowTab(5),
        "Show Tab 5",
        "5",
        COMMAND,
        Menu::Window,
    ),
    shown(
        Shortcut::ShowTab(6),
        "Show Tab 6",
        "6",
        COMMAND,
        Menu::Window,
    ),
    shown(
        Shortcut::ShowTab(7),
        "Show Tab 7",
        "7",
        COMMAND,
        Menu::Window,
    ),
    shown(
        Shortcut::ShowTab(8),
        "Show Tab 8",
        "8",
        COMMAND,
        Menu::Window,
    ),
    shown(
        Shortcut::ShowTab(9),
        "Show Last Tab",
        "9",
        COMMAND,
        Menu::Window,
    ),
    // The Mac's keys for spaces. Option-Command-Arrow has no meaning in a
    // page or a text field on iPad.
    shown(
        Shortcut::NextSpace,
        "Next Space",
        "UIKeyInputRightArrow",
        OPTION | COMMAND,
        Menu::Window,
    ),
    shown(
        Shortcut::PreviousSpace,
        "Previous Space",
        "UIKeyInputLeftArrow",
        OPTION | COMMAND,
        Menu::Window,
    ),
    shown(
        Shortcut::ShowSpace(1),
        "Switch to Space 1",
        "1",
        CONTROL,
        Menu::Window,
    ),
    shown(
        Shortcut::ShowSpace(2),
        "Switch to Space 2",
        "2",
        CONTROL,
        Menu::Window,
    ),
    shown(
        Shortcut::ShowSpace(3),
        "Switch to Space 3",
        "3",
        CONTROL,
        Menu::Window,
    ),
    shown(
        Shortcut::ShowSpace(4),
        "Switch to Space 4",
        "4",
        CONTROL,
        Menu::Window,
    ),
    shown(
        Shortcut::ShowSpace(5),
        "Switch to Space 5",
        "5",
        CONTROL,
        Menu::Window,
    ),
    shown(
        Shortcut::ShowSpace(6),
        "Switch to Space 6",
        "6",
        CONTROL,
        Menu::Window,
    ),
    shown(
        Shortcut::ShowSpace(7),
        "Switch to Space 7",
        "7",
        CONTROL,
        Menu::Window,
    ),
    shown(
        Shortcut::ShowSpace(8),
        "Switch to Space 8",
        "8",
        CONTROL,
        Menu::Window,
    ),
    shown(
        Shortcut::ShowSpace(9),
        "Switch to Space 9",
        "9",
        CONTROL,
        Menu::Window,
    ),
    // Only while an applet fills the screen; a page keeps the keys
    // otherwise. The Mac's "Back to Browser" takes the same keys
    // (Shift-Command-B is the Mac's bookmarks).
    shown(
        Shortcut::LeaveApplet,
        "Back to Zephium",
        "b",
        OPTION | COMMAND,
        Menu::View,
    ),
    // A split's panes and divider, only while one shows. Command-[ and ] are
    // Back and Forward, and Option-Command-Arrow switches spaces, so the
    // panes take Option-Command-[ and ], and the divider adds Shift to the
    // spaces' arrows.
    shown(
        Shortcut::FocusLeftPane,
        "Focus Left Pane",
        "[",
        OPTION | COMMAND,
        Menu::Window,
    ),
    shown(
        Shortcut::FocusRightPane,
        "Focus Right Pane",
        "]",
        OPTION | COMMAND,
        Menu::Window,
    ),
    shown(
        Shortcut::DividerLeft,
        "Move Divider Left",
        "UIKeyInputLeftArrow",
        SHIFT | OPTION | COMMAND,
        Menu::Window,
    ),
    shown(
        Shortcut::DividerRight,
        "Move Divider Right",
        "UIKeyInputRightArrow",
        SHIFT | OPTION | COMMAND,
        Menu::Window,
    ),
    shown(Shortcut::Settings, "Settings…", ",", COMMAND, Menu::App),
    // Escape is the page's own key; it is taken only while a sheet of the
    // chrome is open (see `available`), and is in no menu.
    hidden(shown(
        Shortcut::CloseSheet,
        "Close",
        "\u{1b}",
        0,
        Menu::Window,
    )),
];

impl Shortcut {
    /// A stable name, carried in each key command's property list and used
    /// by the test page and the development driver.
    pub fn id(self) -> String {
        match self {
            Self::NewTab => "new-tab".into(),
            Self::NewPrivateTab => "new-private-tab".into(),
            Self::OpenAddress => "open-address".into(),
            Self::CloseTab => "close-tab".into(),
            Self::ReopenClosedTab => "reopen-closed-tab".into(),
            Self::Find => "find".into(),
            Self::FindNext => "find-next".into(),
            Self::FindPrevious => "find-previous".into(),
            Self::Reload => "reload".into(),
            Self::ZoomIn => "zoom-in".into(),
            Self::ZoomOut => "zoom-out".into(),
            Self::ActualSize => "actual-size".into(),
            Self::ToggleSidebar => "toggle-sidebar".into(),
            Self::ToggleNavigation => "toggle-navigation".into(),
            Self::ShowAllTabs => "show-all-tabs".into(),
            Self::Back => "back".into(),
            Self::Forward => "forward".into(),
            Self::ShowHistory => "show-history".into(),
            Self::NextTab => "next-tab".into(),
            Self::PreviousTab => "previous-tab".into(),
            Self::ShowTab(number) => format!("tab-{number}"),
            Self::ShowSpace(number) => format!("space-{number}"),
            Self::NextSpace => "next-space".into(),
            Self::PreviousSpace => "previous-space".into(),
            Self::Settings => "settings".into(),
            Self::CloseSheet => "close-sheet".into(),
            Self::LeaveApplet => "leave-applet".into(),
            Self::FocusLeftPane => "focus-left-pane".into(),
            Self::FocusRightPane => "focus-right-pane".into(),
            Self::DividerLeft => "divider-left".into(),
            Self::DividerRight => "divider-right".into(),
        }
    }

    /// The shortcut named `id`; `None` for a name no binding has.
    pub fn from_id(id: &str) -> Option<Self> {
        BINDINGS
            .iter()
            .map(|binding| binding.shortcut)
            .find(|shortcut| shortcut.id() == id)
    }

    /// The shortcut a key command carries in its property list
    /// ([`Binding::key`]); `None` for one no binding has.
    pub fn from_key(key: &str) -> Option<Self> {
        BINDINGS
            .iter()
            .find(|binding| binding.key() == key)
            .map(|binding| binding.shortcut)
    }

    /// The title the menu shows for it.
    pub fn title(self) -> &'static str {
        BINDINGS
            .iter()
            .find(|binding| binding.shortcut == self)
            .map_or("", |binding| binding.title)
    }
}

/// What the shortcuts can act on now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Context {
    pub tabs: usize,
    /// The active tab shows a page (not a new tab's start page).
    pub page: bool,
    /// That page loaded: there is something to find in or zoom.
    pub loaded: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    /// A closed tab can be reopened.
    pub closed: bool,
    /// A sheet of the chrome is open.
    pub sheet: bool,
    /// Spaces there are to switch between.
    pub spaces: usize,
    /// An applet fills the screen.
    pub applet: bool,
    /// Two panes show side by side.
    pub split: bool,
}

/// Whether `shortcut` can act now. One that cannot is greyed in the menu
/// bar, and its keys go on to the page.
pub fn available(shortcut: Shortcut, now: Context) -> bool {
    match shortcut {
        Shortcut::CloseTab => now.tabs > 0,
        Shortcut::ReopenClosedTab => now.closed,
        Shortcut::Reload => now.page,
        Shortcut::Find
        | Shortcut::FindNext
        | Shortcut::FindPrevious
        | Shortcut::ZoomIn
        | Shortcut::ZoomOut
        | Shortcut::ActualSize => now.page && now.loaded,
        Shortcut::Back => now.can_go_back,
        Shortcut::Forward => now.can_go_forward,
        Shortcut::NextTab | Shortcut::PreviousTab => now.tabs > 1,
        Shortcut::ShowTab(number) => numbered_tab(now.tabs, number).is_some(),
        Shortcut::ShowSpace(number) => {
            (1..=9).contains(&number) && usize::from(number) <= now.spaces
        }
        Shortcut::NextSpace | Shortcut::PreviousSpace => now.spaces > 1,
        Shortcut::NewTab
        | Shortcut::NewPrivateTab
        | Shortcut::OpenAddress
        | Shortcut::ToggleSidebar
        | Shortcut::ToggleNavigation
        | Shortcut::ShowAllTabs
        | Shortcut::ShowHistory
        | Shortcut::Settings => true,
        Shortcut::CloseSheet => now.sheet,
        Shortcut::LeaveApplet => now.applet,
        Shortcut::FocusLeftPane
        | Shortcut::FocusRightPane
        | Shortcut::DividerLeft
        | Shortcut::DividerRight => now.split,
    }
}

/// The tab one step on from `current` in a list of `len`, wrapping
/// around; the first or last tab when none is active.
pub fn step_tab(len: usize, current: Option<usize>, forward: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let next = match current.filter(|&index| index < len) {
        None if forward => 0,
        None => len - 1,
        Some(index) if forward => (index + 1) % len,
        Some(index) => (index + len - 1) % len,
    };
    Some(next)
}

/// The tab Command-`number` shows in a list of `len`: 1 to 8 by place,
/// 9 the last.
pub fn numbered_tab(len: usize, number: u8) -> Option<usize> {
    match number {
        9 => len.checked_sub(1),
        1..=8 => Some(usize::from(number) - 1).filter(|&index| index < len),
        _ => None,
    }
}

/// Safari's page zoom steps.
pub const ZOOM_STEPS: [f64; 11] = [0.5, 0.75, 0.85, 1.0, 1.15, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];

/// The page zoom after a zoom shortcut, from `current`.
pub fn zoom_after(shortcut: Shortcut, current: f64) -> f64 {
    let current = if current.is_finite() && current > 0.0 {
        current
    } else {
        1.0
    };
    // A zoom between two steps (set by no shortcut) moves to the next step
    // in the asked direction; float noise counts as the step itself.
    const SLACK: f64 = 0.001;
    match shortcut {
        Shortcut::ZoomIn => ZOOM_STEPS
            .iter()
            .copied()
            .find(|step| *step > current + SLACK)
            .unwrap_or(ZOOM_STEPS[ZOOM_STEPS.len() - 1]),
        Shortcut::ZoomOut => ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|step| *step < current - SLACK)
            .unwrap_or(ZOOM_STEPS[0]),
        Shortcut::ActualSize => 1.0,
        _ => current,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_binding_holds_command_or_control() {
        for binding in BINDINGS
            .iter()
            .filter(|b| b.shortcut != Shortcut::CloseSheet)
        {
            assert!(
                binding.modifiers & (COMMAND | CONTROL) != 0,
                "{} would take a plain key",
                binding.title
            );
        }
    }

    #[test]
    fn the_page_keeps_its_editing_and_navigation_keys() {
        // (input, modifiers) a page or a text field must still receive.
        let kept: [(&str, isize); 14] = [
            ("c", COMMAND),
            ("v", COMMAND),
            ("x", COMMAND),
            ("z", COMMAND),
            ("z", SHIFT | COMMAND),
            ("a", COMMAND),
            ("b", COMMAND),
            ("i", COMMAND),
            ("u", COMMAND),
            ("\t", 0),
            ("\t", SHIFT),
            ("\u{1b}", 0),
            (" ", 0),
            ("\r", 0),
        ];
        // Escape is taken only while a sheet is open; `available_cases`.
        let page_keys = || {
            BINDINGS
                .iter()
                .filter(|b| b.shortcut != Shortcut::CloseSheet)
        };
        for (input, modifiers) in kept {
            assert!(
                !page_keys().any(|b| b.input == input && b.modifiers == modifiers),
                "{input:?} with {modifiers:#x} is taken"
            );
        }
        // An arrow only with Option and Command, which no page or field uses
        // on iPad (the Mac's keys for spaces), and Shift added for the
        // divider; never a function key.
        for binding in BINDINGS {
            let arrow = binding.input.ends_with("Arrow");
            let held = binding.modifiers & !SHIFT;
            assert!(
                !binding.input.starts_with("UIKeyInput") || (arrow && held == OPTION | COMMAND),
                "{} takes an arrow or a function key",
                binding.title
            );
        }
    }

    #[test]
    fn no_two_bindings_share_keys() {
        for (index, a) in BINDINGS.iter().enumerate() {
            for b in &BINDINGS[index + 1..] {
                assert!(
                    !(a.input == b.input && a.modifiers == b.modifiers),
                    "{} and {} share keys",
                    a.title,
                    b.title
                );
            }
        }
    }

    #[test]
    fn every_shortcut_has_one_shown_binding() {
        let mut seen = std::collections::HashSet::new();
        for binding in BINDINGS.iter().filter(|b| b.shown) {
            assert!(
                seen.insert(binding.shortcut),
                "{} shown twice",
                binding.title
            );
        }
        for binding in BINDINGS
            .iter()
            .filter(|b| b.shortcut != Shortcut::CloseSheet)
        {
            assert!(
                seen.contains(&binding.shortcut),
                "{} is only hidden",
                binding.title
            );
        }
    }

    #[test]
    fn every_binding_has_its_own_key() {
        let mut keys = std::collections::HashSet::new();
        for binding in BINDINGS {
            let key = binding.key();
            assert_eq!(Shortcut::from_key(&key), Some(binding.shortcut), "{key}");
            assert!(keys.insert(key.clone()), "{key} twice");
        }
        assert_eq!(Shortcut::from_key("zoom-in"), Some(Shortcut::ZoomIn));
        assert_eq!(
            Shortcut::from_key("zoom-in = 0x100000"),
            Some(Shortcut::ZoomIn)
        );
        assert_eq!(Shortcut::from_key("zoom-in = 0x0"), None);
        assert_eq!(Shortcut::from_key(""), None);
    }

    #[test]
    fn ids_round_trip_and_are_unique() {
        let mut ids = std::collections::HashSet::new();
        for binding in BINDINGS.iter().filter(|b| b.shown) {
            let id = binding.shortcut.id();
            assert_eq!(Shortcut::from_id(&id), Some(binding.shortcut), "{id}");
            assert!(ids.insert(id));
        }
        assert_eq!(Shortcut::from_id("tab-10"), None);
        assert_eq!(Shortcut::from_id(""), None);
        assert_eq!(Shortcut::from_id("NEW-TAB"), None);
    }

    #[test]
    fn safari_keys() {
        let keys = |shortcut: Shortcut| {
            BINDINGS
                .iter()
                .filter(|b| b.shortcut == shortcut)
                .map(|b| (b.input, b.modifiers))
                .collect::<Vec<_>>()
        };
        let cases: [(Shortcut, &[(&str, isize)]); 13] = [
            (Shortcut::NewTab, &[("t", COMMAND)]),
            (Shortcut::CloseTab, &[("w", COMMAND)]),
            (Shortcut::ReopenClosedTab, &[("t", SHIFT | COMMAND)]),
            (Shortcut::OpenAddress, &[("l", COMMAND)]),
            (Shortcut::Reload, &[("r", COMMAND)]),
            (Shortcut::Back, &[("[", COMMAND)]),
            (Shortcut::Forward, &[("]", COMMAND)]),
            (Shortcut::Find, &[("f", COMMAND)]),
            (Shortcut::ToggleSidebar, &[("l", SHIFT | COMMAND)]),
            (Shortcut::Settings, &[(",", COMMAND)]),
            (
                Shortcut::NextTab,
                &[
                    ("\t", CONTROL),
                    ("]", SHIFT | COMMAND),
                    ("}", SHIFT | COMMAND),
                ],
            ),
            (Shortcut::ZoomIn, &[("+", COMMAND), ("=", COMMAND)]),
            (Shortcut::LeaveApplet, &[("b", OPTION | COMMAND)]),
        ];
        for (shortcut, expected) in cases {
            assert_eq!(keys(shortcut), expected, "{shortcut:?}");
        }
    }

    #[test]
    fn spaces_take_the_macs_keys() {
        let keys = |shortcut: Shortcut| {
            BINDINGS
                .iter()
                .filter(|b| b.shortcut == shortcut)
                .map(|b| (b.input, b.modifiers))
                .collect::<Vec<_>>()
        };
        assert_eq!(keys(Shortcut::ShowSpace(1)), [("1", CONTROL)]);
        assert_eq!(keys(Shortcut::ShowSpace(9)), [("9", CONTROL)]);
        assert_eq!(
            keys(Shortcut::NextSpace),
            [("UIKeyInputRightArrow", OPTION | COMMAND)]
        );
        assert_eq!(
            keys(Shortcut::PreviousSpace),
            [("UIKeyInputLeftArrow", OPTION | COMMAND)]
        );
        assert_eq!(Shortcut::from_id("space-4"), Some(Shortcut::ShowSpace(4)));
    }

    #[test]
    fn available_cases() {
        let page = Context {
            tabs: 3,
            page: true,
            loaded: true,
            can_go_back: true,
            can_go_forward: false,
            closed: false,
            sheet: false,
            spaces: 3,
            applet: false,
            split: false,
        };
        let start = Context {
            tabs: 1,
            page: false,
            loaded: false,
            ..Context::default()
        };
        let failed = Context {
            loaded: false,
            ..page
        };
        let none = Context::default();
        // (name, shortcut, now, expected)
        let cases = [
            ("back with history", Shortcut::Back, page, true),
            ("forward without", Shortcut::Forward, page, false),
            ("reload a page", Shortcut::Reload, page, true),
            (
                "reload a failed page retries",
                Shortcut::Reload,
                failed,
                true,
            ),
            ("reload the start page", Shortcut::Reload, start, false),
            ("find on a page", Shortcut::Find, page, true),
            ("find on a failed page", Shortcut::FindNext, failed, false),
            ("zoom the start page", Shortcut::ZoomIn, start, false),
            ("close a tab", Shortcut::CloseTab, start, true),
            ("close with no tab", Shortcut::CloseTab, none, false),
            (
                "reopen with none closed",
                Shortcut::ReopenClosedTab,
                page,
                false,
            ),
            (
                "reopen",
                Shortcut::ReopenClosedTab,
                Context {
                    closed: true,
                    ..none
                },
                true,
            ),
            ("next of one tab", Shortcut::NextTab, start, false),
            ("next of three", Shortcut::PreviousTab, page, true),
            ("tab 3 of 3", Shortcut::ShowTab(3), page, true),
            ("tab 4 of 3", Shortcut::ShowTab(4), page, false),
            ("last tab", Shortcut::ShowTab(9), page, true),
            ("last of none", Shortcut::ShowTab(9), none, false),
            ("new tab always", Shortcut::NewTab, none, true),
            ("settings always", Shortcut::Settings, none, true),
            ("sidebar always", Shortcut::ToggleSidebar, none, true),
            ("space 3 of 3", Shortcut::ShowSpace(3), page, true),
            ("space 4 of 3", Shortcut::ShowSpace(4), page, false),
            ("next of three spaces", Shortcut::NextSpace, page, true),
            ("next of one space", Shortcut::PreviousSpace, start, false),
            ("escape is the page's", Shortcut::CloseSheet, page, false),
            (
                "escape closes a sheet",
                Shortcut::CloseSheet,
                Context {
                    sheet: true,
                    ..page
                },
                true,
            ),
            (
                "a web page keeps Option-Command-B",
                Shortcut::LeaveApplet,
                page,
                false,
            ),
            (
                "leave the applet in front",
                Shortcut::LeaveApplet,
                Context {
                    applet: true,
                    ..page
                },
                true,
            ),
        ];
        for (name, shortcut, now, expected) in cases {
            assert_eq!(available(shortcut, now), expected, "{name}");
        }
        // The panes' and the divider's keys act only while a split shows;
        // otherwise they go on to the page.
        let split = Context {
            split: true,
            ..page
        };
        for shortcut in [
            Shortcut::FocusLeftPane,
            Shortcut::FocusRightPane,
            Shortcut::DividerLeft,
            Shortcut::DividerRight,
        ] {
            assert!(!available(shortcut, page), "{shortcut:?} without a split");
            assert!(available(shortcut, split), "{shortcut:?} in a split");
        }
    }

    #[test]
    fn split_keys_clash_with_nothing_and_leave_the_page_its_keys() {
        let keys = |shortcut: Shortcut| {
            BINDINGS
                .iter()
                .filter(|b| b.shortcut == shortcut)
                .map(|b| (b.input, b.modifiers))
                .collect::<Vec<_>>()
        };
        assert_eq!(keys(Shortcut::FocusLeftPane), [("[", OPTION | COMMAND)]);
        assert_eq!(keys(Shortcut::FocusRightPane), [("]", OPTION | COMMAND)]);
        assert_eq!(
            keys(Shortcut::DividerLeft),
            [("UIKeyInputLeftArrow", SHIFT | OPTION | COMMAND)]
        );
        assert_eq!(
            keys(Shortcut::DividerRight),
            [("UIKeyInputRightArrow", SHIFT | OPTION | COMMAND)]
        );
        // Back, Forward, the spaces and leaving an applet keep their keys.
        assert_eq!(keys(Shortcut::Back), [("[", COMMAND)]);
        assert_eq!(keys(Shortcut::Forward), [("]", COMMAND)]);
        assert_eq!(
            keys(Shortcut::NextSpace),
            [("UIKeyInputRightArrow", OPTION | COMMAND)]
        );
        assert_eq!(keys(Shortcut::LeaveApplet), [("b", OPTION | COMMAND)]);
        // Shift-Option-Arrow and Shift-Command-Arrow select text in a field.
        for (input, modifiers) in [
            ("UIKeyInputLeftArrow", SHIFT | OPTION),
            ("UIKeyInputRightArrow", SHIFT | COMMAND),
        ] {
            assert!(
                !BINDINGS
                    .iter()
                    .any(|b| b.input == input && b.modifiers == modifiers),
                "{input} {modifiers:#x} is the field's"
            );
        }
    }

    #[test]
    fn step_tab_cases() {
        // (name, len, current, forward, expected)
        let cases = [
            ("empty", 0, None, true, None),
            ("next", 3, Some(0), true, Some(1)),
            ("next wraps", 3, Some(2), true, Some(0)),
            ("previous", 3, Some(2), false, Some(1)),
            ("previous wraps", 3, Some(0), false, Some(2)),
            ("one tab stays", 1, Some(0), true, Some(0)),
            ("none active, next", 3, None, true, Some(0)),
            ("none active, previous", 3, None, false, Some(2)),
            ("stale index", 2, Some(5), true, Some(0)),
        ];
        for (name, len, current, forward, expected) in cases {
            assert_eq!(step_tab(len, current, forward), expected, "{name}");
        }
    }

    #[test]
    fn numbered_tab_cases() {
        // (name, len, number, expected)
        let cases = [
            ("first", 3, 1, Some(0)),
            ("third", 3, 3, Some(2)),
            ("past the end", 3, 4, None),
            ("nine is the last", 3, 9, Some(2)),
            ("nine of twelve is the last", 12, 9, Some(11)),
            ("eight of twelve", 12, 8, Some(7)),
            ("nine with none", 0, 9, None),
            ("zero", 3, 0, None),
            ("ten", 12, 10, None),
        ];
        for (name, len, number, expected) in cases {
            assert_eq!(numbered_tab(len, number), expected, "{name}");
        }
    }

    #[test]
    fn zoom_cases() {
        // (name, shortcut, from, expected)
        let cases = [
            ("in from 100", Shortcut::ZoomIn, 1.0, 1.15),
            ("out from 100", Shortcut::ZoomOut, 1.0, 0.85),
            ("in stops at 300", Shortcut::ZoomIn, 3.0, 3.0),
            ("out stops at 50", Shortcut::ZoomOut, 0.5, 0.5),
            ("in from between steps", Shortcut::ZoomIn, 1.2, 1.25),
            ("out from between steps", Shortcut::ZoomOut, 1.2, 1.15),
            (
                "float noise is the step",
                Shortcut::ZoomIn,
                1.150_000_1,
                1.25,
            ),
            ("reset", Shortcut::ActualSize, 2.5, 1.0),
            ("not a number", Shortcut::ZoomIn, f64::NAN, 1.15),
            ("zero", Shortcut::ZoomOut, 0.0, 0.85),
            ("other shortcut keeps it", Shortcut::Reload, 1.5, 1.5),
        ];
        for (name, shortcut, from, expected) in cases {
            let got = zoom_after(shortcut, from);
            assert!((got - expected).abs() < 1e-9, "{name}: {got}");
        }
    }
}
