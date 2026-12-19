# zephium-mobile

The Zephium app for iPhone and iPad. It is a Tauri app: the chrome (tabs,
address bar, history, settings) is Svelte code from `frame/`, and each page
is a raw WKWebView that wry adds over the chrome. Pages never get the Tauri
IPC bridge.

History syncs with the Mac app over Tailscale. The Mac is the hub and the
phone is the client. Sync is on by default once paired and can be turned off.

Bundle id `com.evanmschultz.zephium` (a placeholder). It lives in
`tauri.conf.json`, `gen/apple/project.yml` and `scripts/testflight.sh`; change
all three, then run `xcodegen generate --spec project.yml` in `gen/apple`. No
Apple team id is kept in the repository: signing takes it from
`APPLE_DEVELOPMENT_TEAM` at build time.

## Layout

- `src/`: Rust. `contract.rs`, `input.rs`, `layout.rs`, `model.rs`,
  `nav_button.rs`, `backend.rs`, `files.rs`, `pairing.rs`, `pencil_event.rs`,
  `schedule.rs` build and test on any host.
  `src/app/` is iOS only.
- `test-pages/`: pages built into the app for checks on a device.
- `scripts/`: `build-chrome.sh`, `content-rules.sh`, `xcode-build-rust.sh`
  (the Xcode build phase) and `testflight.sh`.
- `tools/swift`: a shim that adds `--build-system native` to `swift`. Xcode 27
  builds Swift packages with a build system that breaks the Tauri Swift
  package for iOS. Put `tools/` first on `PATH` for any iOS cargo build.
- `gen/apple/`: the Xcode project, made by `tauri ios init`.

## Build and run

You need Xcode 27 with an iOS simulator runtime, the Rust iOS targets, and
`pnpm install --frozen-lockfile` at the repository root.

```sh
rustup target add aarch64-apple-ios-sim aarch64-apple-ios

# Host checks (any OS)
cargo test -p zephium-mobile --locked
cargo clippy -p zephium-mobile --all-targets --locked -- -D warnings

# Rust for iOS
PATH="$PWD/crates/zephium-mobile/tools:$PATH" \
  cargo check -p zephium-mobile --locked --target aarch64-apple-ios-sim

# The app for a simulator. The build phase builds the chrome, the content
# rules and the Rust library.
cd crates/zephium-mobile/gen/apple
xcodebuild -project zephium-mobile.xcodeproj -scheme zephium-mobile_iOS \
  -configuration debug -sdk iphonesimulator \
  -destination 'generic/platform=iOS Simulator' \
  -derivedDataPath "$TMPDIR/zephium-dd" CODE_SIGNING_ALLOWED=NO build
xcrun simctl boot <udid>
xcrun simctl install <udid> "$TMPDIR/zephium-dd/Build/Products/debug-iphonesimulator/Zephium.app"
xcrun simctl launch <udid> com.evanmschultz.zephium
```

Find a device id with `xcrun simctl list devices`. Several runtimes can hold
a device of the same name, so use the id.

Plain `xcodebuild` works because `scripts/xcode-build-rust.sh` replaces
`tauri ios xcode-script`, which only runs under `tauri ios dev` or
`tauri ios build`.

Rust output from the app goes to the unified log, subsystem
`com.evanmschultz.zephium`:
`xcrun simctl spawn <udid> log show --last 1m --predicate 'subsystem == "com.evanmschultz.zephium"'`.

An unsigned device archive (a link check) is the same command with
`-configuration release -sdk iphoneos -destination 'generic/platform=iOS'`,
`-archivePath <path>` and `archive`.

## Page layout

Settings › Page layout: **Whole screen** (the default) or **Standard**.

- Standard: the bars stay and the page view is resized to the room they
  leave, the iPad sidebar too (`src/layout.rs`).
- Whole screen: the page view fills the window, the status bar hides and the
  home indicator fades. A small round button with the browsing symbol
  (`nav_button::BROWSING_GLYPH`) floats over the page, at first in the middle of the right edge
  (`src/app/page_host.rs`, its places and fade in `src/nav_button.rs`). Tap it to show the bars over the page, tap it again
  or tap or scroll the page to put them away; the page is never resized, so
  a drawing canvas keeps its size. Drag it: it settles at the nearest corner
  or edge middle, clear of the Dynamic Island, the home indicator, the
  keyboard and the window's corners, and each kind of device keeps its
  place. Apple Pencil never moves or presses it: a stroke that starts on it
  goes to the page, and it fades while the Pencil draws or hovers near it.
  A new tab, a page that did not load, a notice and any open sheet always
  show the bars.
- Keyboard: Option-Command-T shows or hides the bars (Safari on iPad gives
  it no meaning; it is the Mac's usual Show/Hide Toolbar); Command-L shows
  them and opens the address field. Both work while a page or the chrome
  has focus. VoiceOver names the button "Show navigation" or "Hide
  navigation"; Space or Return presses it when it has the keyboard focus.
- Applets: an applet has one tab, reused each time it opens, in no space:
  it is left out of the spaces' tab lists, the tab grid and its count, and
  the switcher lists it under Applets, after the spaces. While an applet is
  in front it fills the window whatever the page layout is, the bars never
  show, and the button is the Back button (`chevron.backward`, "Back to
  Zephium"): a press goes back to what was in front before the applet. A
  long press, VoiceOver's "Show spaces and applets" action and
  Option-Command-T open the tab grid with the switcher; Option-Command-B
  leaves the applet (the Mac's Back to Browser takes the same keys). A hidden applet's view is never dropped, so it is as
  it was left.
- A sheet that leaves part of the page free (the phone's menu, every iPad
  panel) keeps the page visible around it, dimmed; a tap there closes the
  sheet.
- Split (iPad only): "Open beside" in a tab's menu, or in an applet's menu
  in the switcher, puts it beside the tab in front, and the two share the
  page area (`src/split.rs`, on `zephium_core::split`, held to two panes
  for now). The tab in front is the focused pane: the address bar, Apple
  Pencil, the shortcuts and an applet's replies go to it. A touch in the
  other pane focuses it; a thick ring, not only a colour, marks the focused
  pane. The divider (`src/app/split_host.rs`) has a 44-point target; a
  finger, the Pencil or a pointer drags it, the arrows move it once it has
  the keyboard focus, and VoiceOver adjusts it ("Divider between ..." with
  each pane's share). The share stays between a fifth and four fifths, and
  each pane at least 280 points while there is room. An applet in a pane
  is a pane: the bars stay and it has no Back button. Another tab in front
  shows alone and the split waits; either pane's menu offers "Close split",
  and closing a pane's tab ends it. The split is kept across a relaunch,
  unless a pane is private. A window narrower than 700 points (Split View,
  Stage Manager, a narrow portrait) shows the focused pane alone, an applet
  over the whole screen, until it is wide again. An iPhone never splits.

The debug driver (`src/app/debug.rs`) drives it: `nav_press`, `nav_key`
(`toggle` or `address`), `nav_drag` (`to`), `nav_page_touch`,
`nav_pencil` (`down`, `hover`) and `nav_describe`; for a split,
`split_beside` (`id` or `applet`), `split_close`, `split_touch`
(`at`), `split_drag` (`x`), `split_adjust` (`up`) and
`split_describe`.

## Keyboard and trackpad

Hardware keyboard shortcuts are UIKit key commands on a container view that
holds the chrome and the pages (`src/app/keys.rs`, the table in
`src/shortcuts.rs`), so they work whether the page or the chrome has the
focus. On iPadOS 26 and later they are in the menu bar (File, Edit, View,
History, Window, and Settings… in the app menu); before that the
hold-Command overlay lists them. A shortcut that cannot act now (Back with
no history, Find on the start page) is greyed out and its keys go on to the
page. Plain keys, arrows, Tab, Escape and Command-C, V, X, Z and A always
reach the page or the field.

| Keys | Does |
| --- | --- |
| Command-T, Shift-Command-N | New tab, new private tab |
| Command-L | Open the address field |
| Command-W, Shift-Command-T | Close the tab, reopen the last closed tab |
| Command-R | Reload |
| Command-[ and Command-] | Back and forward |
| Command-F, Command-G, Shift-Command-G | Find on the page, next, previous |
| Command-plus (or =), Command-minus, Command-0 | Zoom in, out, actual size |
| Control-Tab, Control-Shift-Tab, Shift-Command-] and [ | Next and previous tab |
| Command-1 to 8, Command-9 | That tab, the last tab |
| Shift-Command-L | Show or hide the sidebar (the tabs on a phone) |
| Option-Command-T | Show or hide the navigation (in an applet: the switcher) |
| Option-Command-B | Back to Zephium, out of the applet in front (only then) |
| Option-Command-[ and Option-Command-] | Focus the left or right pane (iPad, while two panes show) |
| Shift-Option-Command-Left and Right | Move the divider between two panes (iPad, while they show) |
| Shift-Command-\\ | Show all tabs |
| Command-Y | History |
| Command-comma | Settings |
| Escape | Closes an open sheet (only while one is open) |

The chrome works from the keyboard too: Tab and Shift-Tab move through its
controls (WebKit on iOS tabs only between fields, so the chrome moves the
focus itself), the arrows, Home and End move in the tab list, Return or
Space presses, Escape closes a sheet and Shift-F10 or a secondary click on a
sidebar tab opens its menu (Duplicate, Copy link, Close).

A secondary click (or touch and hold) on a link offers Open in New Tab and
Open in Background before WebKit's own Copy Link, Share and the rest.
Pointer hover, two-finger scroll, pinch and the two-finger swipe back and
forward reach the page as in Safari. The chrome does not pinch-zoom, like
Safari's own bars: a zoomed chrome would no longer match the page's place,
which native cuts by CSS px. Its text follows Dynamic Type instead (every
size is in rem, and `boot.ts` sets the root to `-apple-system-body`), and
iOS Zoom magnifies the whole screen.

Settings › Keyboard and trackpad › Test opens a built-in test page
(`test-pages/keyboard.html`) with a pass light for each signal: plain keys,
arrows, Tab, Escape, editing keys, typing, a shortcut the browser took and
that its keys did not also reach the page, hover, secondary click, the
contextmenu event, wheel and pinch.

The debug driver drives it: `{"op": "shortcut", "value": "zoom-in"}` runs a
shortcut by id, `keys` reports the menu bar's commands, which shortcuts
can act and where the focus is, `key_mode` (`menu` or `responder`)
switches between the menu bar and the overlay, `focus` (`chrome`,
`page` or anything else to let the app choose), `page_state` (zoom and
the find bar), `link_menu` (`url`), `open_background` (`url`) and
`keyboard_test`. Real key presses reach the simulator with
`idb ui key --command <HID usage>`.

## Pencil events

Every page view hears Apple Pencil (iPad only). `src/pencil_event.rs` is the
event contract, `src/pencil_host.rs` the page's calls, each with its tests;
`src/app/pencil.rs` reads double-tap and squeeze and `src/app/pencil_page.rs`
does hover, touch samples, haptics and the ink surface.

- At document start, in the main frame of every page (private tabs too),
  `window.appletHost` is frozen, not writable, not configurable:
  `{name: "zephium", version: 1, pencil, pencilStream, pencilFeedback, inkSurface}`.
- `pencil` is a frozen object (truthy, as before)
  `{model, hover, squeeze, roll, haptics}`. UIKit names no Pencil model, so
  `model` is `"pro"` once a squeeze or a non-zero roll has been seen, else
  `"unknown"`; each flag turns true when an event shows it (`haptics` with
  `"pro"`). A new document starts from what the app saw in this run.
- Every event is dispatched on `window` as `applet-pencil`:

  ```js
  window.addEventListener("applet-pencil", (event) => {
    const { v, kind, phase, preferred, hover, x, y, roll, time } = event.detail;
  });
  ```

  | Field | Value |
  | --- | --- |
  | `v` | `1` |
  | `kind` | `"tap"`, `"squeeze"`, `"hover"` or `"sample"` |
  | `phase` | `"began"`, `"changed"`, `"ended"` or `"cancelled"`; a tap is always `"ended"` |
  | `preferred` | Taps and squeezes: the person's choice in Settings: `"ignore"`, `"switch-eraser"`, `"switch-previous"`, `"show-color-palette"`, `"show-ink-attributes"`, `"show-contextual-palette"`, `"run-shortcut"` or `"unknown"` |
  | `hover` | Taps and squeezes when the pencil hovered (iOS 17.5 and later), and every hover event: `{x, y, altitude, azimuth, roll, z}`; `z` is 0 at the glass to 1 at the edge of range, `roll` is 0 from a pencil without roll |
  | `x`, `y`, `roll` | Samples only: the tip; `roll` absent before iOS 17.5 |
  | `time` | Unix milliseconds of the event itself (three decimals), comparable with `Date.now()` and `performance.timeOrigin + event.timeStamp` |

  Coordinates are CSS px in the layout viewport, like `clientX`/`clientY`:
  the app turns UIKit's point into a document point (through the scroll
  view and its zoom scale) and the dispatching script subtracts the layout
  viewport's origin (`visualViewport.pageLeft - offsetLeft`).
- Taps and squeezes go to the active tab's page while it is shown.
- `appletHost.pencilStream({hover, samples})` turns this page view's hover
  events (Apple Pencil only, at most one `changed` per display frame) and
  touch samples (each Apple Pencil touch UIKit reports, coalesced ones
  included) on or off. Off by default, and off again when the main-frame
  document changes or the tab closes.
- `appletHost.pencilFeedback("snap", {x, y})` plays
  `UICanvasFeedbackGenerator`'s alignment haptic at that viewport point
  (iOS 17.5; a Pencil Pro plays it, other hardware nothing).
- `appletHost.inkSurface(on)` turns off, for this page view, Scribble (a
  `UIScribbleInteraction` that refuses to begin, on the page view and
  WebKit's text input view), link previews, drag interactions, and the
  long-press callout and text selection outside text fields (a style sheet
  added from the app's own content world). Off, or a new document, puts all
  of it back.
- The calls post a short JSON string to this page view's own script message
  handler, `zephiumApplet`. It takes only main-frame messages, at most 256
  bytes, that parse as exactly one of the three calls, at most 20 at once
  and 60 a second. It reaches nothing else: page views have no Tauri or wry
  IPC.
- The names `appletHost` and `applet-pencil` are working names.
- Pages own their strokes: a canvas with `touch-action: none` keeps a Pencil
  stroke from scrolling and from pull-to-refresh. The back and forward edge
  swipes do not take Pencil touches (their recognizers allow touch types
  direct, indirect and pointer only). The hover and sample recognizers
  cancel and delay no touch, recognize alongside every other recognizer and
  never leave the possible state.

Settings > Apple Pencil > Open Pencil test opens a page built into the app
(`test-pages/pencil.html`, at `https://pencil-test.zephium.invalid/`,
never fetched and never kept in history): a drawing pad, every pointer and
host value live, both streams (on at load), ink surface, snap, a Scribble
text field, and a check per signal that turns green when the signal arrives
with a plausible value, including the median position and clock offset of
host samples against pointer events over a stroke.

In debug builds the development driver's `{"op": "pencil_test"}` opens it;
`{"op": "pencil", "kind": "tap" | "squeeze", "phase": "ended", "hover": [x, y], "z": 0.3, "roll": 0}`,
`{"op": "pencil", "kind": "hover", "phase": "began", "point": [x, y], "z": 0.4}` and
`{"op": "pencil", "kind": "sample", "phase": "changed", "points": [[x, y]], "roll": 0.2}`
send made-up events (points in the page view) through the same paths as
UIKit's; `{"op": "pencil_page"}` reports the active page view's Pencil
state and `{"op": "zoom", "scale": 2}` zooms it.

## Pair with the Mac and sync

1. Install and open the Zephium Mac app built from this fork, and have
   Tailscale on and signed in on the Mac and on the device. The Mac listens
   for sync only on Tailscale addresses (100.64.0.0/10 and
   fd7a:115c:a1e0::/48), port 47821, and only while a device is linked or
   waiting to link.
2. On the Mac: Zephium > Settings > Sync. The page says whether Tailscale is
   connected and under what name; Check again reads it anew. Choose Link a
   device, keep or change the suggested name (iPhone, iPad, ...), and choose
   Show code. The app draws the QR code itself; the link it holds is never
   written to disk or a log.
3. On the device: Settings > Sync > Scan code opens the camera scanner (or
   point the Camera app at the code and tap the Zephium banner). Zephium
   asks "Pair with your Mac?", naming the Mac. Tap Pair. Nothing is kept
   before that tap, because any web page can open a `zephium-sync://` link
   too; a page inside Zephium cannot open one at all. The scanner says
   "This is not a Zephium pairing code" for any other code, and a plain
   message where there is no camera (the simulator) or the camera is off
   for Zephium in Settings.
4. The device asks the Mac to link and shows a six-digit code: "Check that
   your Mac shows 472 915, then click Approve on the Mac." The Mac's dialog
   changes from "Waiting for the device to scan…" to "<name> asks to link.
   Check that it shows this code: 472 915" with Approve and Reject. If the
   dialog was closed, Settings > Sync lists the device under "Waiting for
   your approval" with the same code and buttons.
5. Approve: the device says "Paired with …" and syncs; the Mac lists it
   under Linked devices ("Approved, waiting for the device" until the
   device first reaches it, then "Last synced …").
   Reject, or ten minutes without an answer: the device says so and forgets
   that pairing. A device that was locked or offline keeps asking past the
   ten minutes until the Mac answers yes or no. Cancel on the device
   withdraws the request on the Mac. Until approved, the Mac answers every
   request from the device with a signed refusal, and no history goes
   either way.

The code is `HMAC-SHA256(code secret, "zephium-sync pairing code v1\n"
device "\n" share "\n" value)`, its first four bytes as a big-endian number
mod 1 000 000; `share` is the device's random value and `value` the Mac's.
Once approved, the device signs with a key derived the same way
(`zephium_sync::auth::linked_secret`), so someone who only saw the QR code
cannot sign as it. If a second device asks with the same code, it is
refused and the Mac shows the request as contested: reject it and make a
new code. Devices linked before approval existed stay linked as they were.

A code works once and for ten minutes; a request waits ten minutes from
when the device asked. Closing the dialog before a device asked withdraws
the code; an unused code or unanswered request is refused and removed by
the Mac. For a device that cannot scan, Show link instead under
the code reveals the link with a Copy button; paste it under Settings > Sync
> Paste a link instead on the device.

In debug builds the development driver's
`{"op": "open_url", "link": "zephium-sync://pair?..."}` has the app open a link
through iOS, as the Camera app would, and
`{"op": "alert_tap", "title": "Pair"}` taps a button of the dialog on top.
`{"op": "state"}` shows the pairing's code, `{"op": "pairing_cancel"}`
forgets it and `{"op": "scan"}` opens the scanner. Its output redacts the
link.

Without the Mac app's window (a headless Mac),
`cargo run -p zephium-sync --release -- pair --name iphone` prints a link
instead (add `--host <magicdns-name>` and `--ip <tailnet-ip>` if it cannot
find them). It follows the same ten-minute rule. Paste it under Settings >
Sync > Paste a link instead. The link holds the secret: do not share it or
leave it in a log. When the device asks, `zephium-sync list` shows its
code; `zephium-sync approve <name>` or `reject <name>` answers it.

`zephium-sync list`, `revoke <name-or-id>`, `off` and `on` manage devices.
The default data folder is the release app's, `app.zephium`. A development
build uses another; pass `--data-dir ~/Library/Application\ Support/app.zephium.dev`.

The phone syncs at launch, on coming to the front (at most every 30 s),
every 5 minutes while in front, after pairing, on demand, and when it leaves
the front (inside a UIKit background task). There is no `BGTaskScheduler`
refresh. If the Mac cannot be reached the settings sheet says
"Mac not reachable – is Tailscale on?". The "On your Mac" list reads the Mac's
saved session when you open it, never during a sync.

Do not run `zephium-sync serve` on a running app's data folder. It is for
tests, with `--test-bind 127.0.0.1:PORT`.

## TestFlight

Needs an Apple Developer team, an App Store Connect app record for the bundle
id, an internal TestFlight group, and an App Store Connect API key whose role
may use cloud-managed distribution certificates (Admin), or an Apple
Distribution certificate in the login keychain.

```sh
# APPLE_API_KEY, APPLE_API_ISSUER, APPLE_API_KEY_PATH, APPLE_DEVELOPMENT_TEAM
crates/zephium-mobile/scripts/testflight.sh --dry-run    # print the commands
crates/zephium-mobile/scripts/testflight.sh --no-upload  # build, export, check
crates/zephium-mobile/scripts/testflight.sh              # and upload
```

The script runs `tauri ios build --ci --target aarch64 --export-method
app-store-connect` with `--config` setting `bundle.iOS.bundleVersion` to the
build number: UTC Unix seconds by default, or `BUILD_NUMBER`. (`--build-number`
would append a fourth version part, which `CFBundleVersion` refuses.) It
then unpacks the `.ipa` and checks the bundle id, the build number and that
`get-task-allow` is not true, and uploads with `xcrun altool --upload-package
<ipa> --api-key --api-issuer --p8-file-path`. The Tauri build writes the team
id and the build number into `project.pbxproj`, `Info.plist` and
`ExportOptions.plist`; the script puts those files back afterwards. It never
prints the key values.

The app declares no non-exempt encryption (`ITSAppUsesNonExemptEncryption`
is false) and carries a privacy manifest in
`gen/apple/zephium-mobile_iOS/PrivacyInfo.xcprivacy`. The bundled blocker rules
ship with their license files; the owner has to accept the CC-BY-SA and GPL
notices before a public release.

## CI

`.github/workflows/mobile.yml` runs on changes to this crate, the sync, store
and core crates, the mobile frame files and `vendor/`. It checks and lints the
Rust for iOS on `macos-15`, and builds the unsigned simulator app on
`macos-26`. That second job does not block a merge, because the runner image's
Xcode has not been proven to build this project (it was made with Xcode 27.3).
Signing and upload never run in CI.

## Merging upstream

- `Cargo.lock`: take upstream's file, then run `cargo update --workspace`.
  It changes only workspace members, so this crate, `zephium-sync` and the
  `zephium-sync` line under `zephium-desktop` come back, and no external crate
  moves. Build with `--locked` afterwards.
- Upstream files this fork edits: `desktop/Cargo.toml` (one line at the end of
  the macOS dependency table) and `desktop/src/lib.rs` (two lines after
  `APP_STORE.set`, which start the sync server). Re-apply them if a merge
  conflicts. The frame also lists the mobile entry in its lint and
  architecture configs (`frame/architecture.config.js`,
  `frame/eslint.config.js`, `frame/.prettierignore`).
- `vendor/`: the mobile app's edits under `vendor/` are in `vendor/tao`, each
  described in its `UPSTREAM.md` (the iOS scene configuration and the
  launch URL). Add no other. If upstream changes a fork, follow that fork's
  `REBASE.md`, then prepare the graphs and check them as CI does:

  ```sh
  cargo fetch --locked
  for fork in adblock tauri tauri-runtime-wry wry; do
    cargo fetch --locked --manifest-path "vendor/${fork}/Cargo.toml"
  done
  cargo xtask check-security-fork-locks
  ```

  Every iOS build writes `vendor/tauri/mobile/ios-api/Package.resolved`. The
  fork ignores it; delete it if it shows in `git status`.
- Advisory exceptions expire on 2026-12-31. Every exception in `deny.toml`
  carries `expires-unix=1798675200`, and `cargo xtask check-advisory-exceptions`
  reports expired ones. After that date the `policy` job (`cargo deny`) fails
  on this fork until upstream's renewal is merged. Merge upstream before then
  and run `cargo xtask check-advisory-exceptions` after each merge.
- After a merge run the host checks above, the iOS `cargo check`, and the
  simulator build.
