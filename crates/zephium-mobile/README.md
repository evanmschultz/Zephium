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
  `backend.rs`, `files.rs`, `pairing.rs`, `pencil_event.rs`, `schedule.rs`
  build and test on any host.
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

## Pencil events

Every page view hears Apple Pencil's double-tap and squeeze (iPad only).
`src/pencil_event.rs` is the contract and its tests; `src/app/pencil.rs`
reads UIKit.

- At document start, in the main frame of every page (private tabs too),
  `window.appletHost` is `{name: "zephium", version: 1, pencil: true}`:
  frozen, not writable, not configurable. It carries no function and no IPC; a page tests it to know
  the events will come.
- Each pencil event is dispatched on `window` of the active tab's page, and
  only while that page is shown:

  ```js
  window.addEventListener("applet-pencil", (event) => {
    const { v, kind, phase, preferred, hover, time } = event.detail;
  });
  ```

  | Field | Value |
  | --- | --- |
  | `v` | `1` |
  | `kind` | `"tap"` or `"squeeze"` |
  | `phase` | `"began"`, `"changed"`, `"ended"` or `"cancelled"`; a tap is always `"ended"` |
  | `preferred` | The person's choice in Settings for that gesture: `"ignore"`, `"switch-eraser"`, `"switch-previous"`, `"show-color-palette"`, `"show-ink-attributes"`, `"show-contextual-palette"`, `"run-shortcut"` or `"unknown"` |
  | `hover` | Absent when there is none, or `{x, y, altitude, azimuth}` when the pencil hovered (iOS 17.5 and later): `x` and `y` in viewport CSS px (exact when the page is not pinch-zoomed), angles in radians |
  | `time` | Unix milliseconds of the event, comparable with `Date.now()` |

- The names `appletHost` and `applet-pencil` are working names.
- Squeeze needs iOS 17.5 and a pencil that has it. Before 17.5 only the tap
  arrives, without `hover`. The app does not perform `preferred`;
  the page decides.
- The window's root view and each page view carry a `UIPencilInteraction`;
  one event seen by both is sent once.
- Pages own their strokes: a canvas with `touch-action: none` keeps a Pencil
  stroke from scrolling and from pull-to-refresh. The back and forward edge
  swipes do not take Pencil touches.

Settings > Apple Pencil > Open Pencil test opens a page built into the app
(`test-pages/pencil.html`, at `https://pencil-test.zephium.invalid/`,
never fetched and never kept in history). It shows the flag, counts taps and
squeezes, logs each event's detail, draws with pointer events, and switches
between pen and eraser on each tap. In debug builds the development driver's
`{"op": "pencil_test"}` opens it and
`{"op": "pencil", "kind": "tap" | "squeeze", "phase": "ended", "hover": [x, y]}`
sends a made-up event through the same path as UIKit's.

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
3. Point the iPhone's or iPad's Camera at the code and tap the Zephium
   banner. Zephium opens and asks "Pair with your Mac?", naming the Mac. Tap
   Pair. Nothing is kept before that tap, because any web page can open a
   `zephium-sync://` link too; a page inside Zephium cannot open one at all.
   The phone keeps the link in its app data folder (file mode 0600) and
   syncs at once.
4. The Mac's dialog changes from "Waiting for the device…" to "Linked:
   <name>" when that first signed request arrives, then closes. The device
   is listed under Linked devices, with when it last synced and a Remove
   button.

A code works once and for ten minutes. Closing the dialog before the device
used it withdraws it; an unused code older than ten minutes is refused and
removed by the Mac. For a device that cannot scan, Show link instead under
the code reveals the link with a Copy button; paste it under Settings > Sync
> Paste a link instead on the device.

In debug builds the development driver's
`{"op": "open_url", "link": "zephium-sync://pair?..."}` has the app open a link
through iOS, as the Camera app would, and
`{"op": "alert_tap", "title": "Pair"}` taps a button of the dialog on top.
Its output redacts the link.

Without the Mac app's window (a headless Mac),
`cargo run -p zephium-sync --release -- pair --name iphone` prints a link
instead (add `--host <magicdns-name>` and `--ip <tailnet-ip>` if it cannot
find them). It follows the same ten-minute rule. Paste it under Settings >
Sync > Paste a link instead. The link holds the secret: do not share it or
leave it in a log.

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
