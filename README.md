# Pyre

A Rust-native Minecraft launcher. Fast, ad-free by construction (no ad SDKs, no analytics, no sponsored placements), with every knob in one place.

Four launch profiles in one binary: **Java Edition**, **Bedrock Edition**, **Rust Edition** ([Horizon](https://github.com/horizon-rust/horizon)) and **Rust Bedrock** ([Cinnabar](https://github.com/cinnabar-mc/cinnabar)).

Runs on Windows 10/11 and on macOS 10.15+ (universal app bundle: Intel x86_64 + Apple silicon arm64).

## Ready-to-run executable

`Pyre.exe` in this folder (release build, no console window, artwork + icon + fonts embedded — including the Windows icon resource, so Explorer and the taskbar show the Pyre art).

Release assets use generic names on every computer: `Pyre-<version>-windows-x64.exe`, `Pyre-<version>-macos-universal.zip`, `Pyre-<version>-macos-universal.dmg` and `SHA256SUMS.txt`.

On macOS, `bash macos/build-app.sh` produces `dist/Pyre.app`, `dist/Pyre-<version>-macos-universal.zip` and `dist/Pyre-<version>-macos-universal.dmg`.

## Build & run

### Windows

```powershell
cd path\to\pyre-launcher
cargo build --release
# -> target\release\pyre.exe (self-contained single file)
```

Requirements:
- Windows 10/11 with MSVC Build Tools 2022 and the Windows SDK (`rc.exe` is used by `build.rs` to embed `assets/icon.ico`)
- Java 21 recommended for the Java Edition profile (Pyre auto-detects installed JDKs/JREs)
- Java 25 (or none — Pyre downloads Mojang's runtime) and Minecraft 26.3 files (or a Microsoft account that owns Java Edition) for Horizon
- Microsoft Store Minecraft Bedrock for the Bedrock Edition profile (optional)

### macOS

```bash
bash macos/build-app.sh          # add --locked to pin Cargo.lock
# -> dist/Pyre.app, dist/Pyre-<version>-macos-universal.zip, dist/Pyre-<version>-macos-universal.dmg
```

`macos/build-app.sh` builds both Rust targets (`x86_64-apple-darwin` with `MACOSX_DEPLOYMENT_TARGET=10.15`, `aarch64-apple-darwin` with `11.0`), merges them with `lipo` into `dist/Pyre.app/Contents/MacOS/pyre`, writes `Info.plist` from `macos/Info.plist` plus `Contents/Resources/Pyre.icns` from `assets/icon.icns`, ad-hoc signs the bundle with `codesign`, and packages a zip (`ditto`) and a drag-to-Applications DMG (`hdiutil`). `LSMinimumSystemVersion` is `10.15.0`: Intel Macs on macOS 10.15+ run the x86_64 slice, Apple silicon Macs run the arm64 slice. For a quick development run without a bundle, `cargo run --release` also works. `.github/workflows/macos.yml` is the CI workflow: it runs the tests on macOS and Windows, builds the universal macOS zip/DMG and `Pyre-<version>-windows-x64.exe`, and on a `v*` tag publishes all of them plus `SHA256SUMS.txt` to GitHub Releases.

macOS requirements:
- macOS with Xcode Command Line Tools (`lipo`, `codesign`, `ditto`, `hdiutil`, `iconutil`); Rust targets `x86_64-apple-darwin` and `aarch64-apple-darwin` (added automatically by `build-app.sh` via `rustup target add`)
- Java 21 recommended for Java Edition — Pyre scans `JAVA_HOME`, `/Library/Java/JavaVirtualMachines`, `~/Library/Java/JavaVirtualMachines`, Homebrew `openjdk*` (`/opt/homebrew/opt`, `/usr/local/opt`), SDKMAN and `~/.jdks` and skips the `/usr/bin/java` stub
- Java 25 (or none — Pyre downloads Mojang's macOS runtime, which unpacks to `jre.bundle/Contents/Home`) and Minecraft 26.3 files (or a Microsoft account that owns Java Edition) for Horizon
- The Microsoft Store Bedrock profile is Windows-only; on macOS use Rust Bedrock (Cinnabar), which Pyre installs from the official DMG into `~/Applications/Cinnabar.app`
- Locally built bundles are ad-hoc signed and open directly; if a downloaded copy carries a quarantine flag, clear it with `xattr -dr com.apple.quarantine /Applications/Pyre.app` or right-click -> Open

## The four launch profiles

| Profile | What it launches |
|---|---|
| **Java Edition** | Official Minecraft Java via Mojang's manifest. Vanilla or Fabric (Settings -> Loader). |
| **Rust Edition** | [Horizon](https://github.com/horizon-rust/horizon) — Minecraft Java 26.3 rewritten in Rust. No Java at runtime. |
| **Bedrock Edition** | Opens the official Microsoft Store Bedrock app (`Minecraft.Windows`). Windows only; on macOS use Rust Bedrock. |
| **Rust Bedrock** | [Cinnabar](https://github.com/cinnabar-mc/cinnabar) — Minecraft Bedrock rewritten in Rust. Signs in inside the game. |

### Rust Edition -> Horizon

Pyre does what Horizon's own launcher does (the same flows as MIT-licensed RustLauncherMC):

1. **Pick a build** — on the Play tab with Rust Edition selected, the Horizon build picker next to the `HORIZON · RUST` pill chooses between **Latest nightly** (the rolling nightly, auto-updating, default), any **installed build** kept on disk, and any tagged **release** from GitHub (`v0.2.97`, `v0.2.96`, ...; the list is cached for six hours and has a Refresh action).
2. **Install** — for the latest nightly Pyre looks up Horizon's `nightly` GitHub release; for a pinned release it looks up `releases/tags/<tag>`. Either way it downloads `SHA256SUMS` + `SHA256SUMS.sig`, verifies the Ed25519 signature against Horizon's release key, downloads the archive for this computer (`horizon-windows-x64.zip` / `horizon-windows-arm64.zip`, `horizon-macos-arm64.zip` / `horizon-macos-x64.zip`), checks its SHA-256 and unpacks it into `<Pyre data>/horizon/versions/<version>/` (`%APPDATA%\Pyre\horizon` on Windows, `~/Library/Application Support/Pyre/horizon` on macOS). On Unix the archive's executable bits are kept and `horizon-client` / `horizon-prepare` are marked executable. The newest two builds plus the pinned build are kept. Horizon nightlies ship both macOS archives; tagged releases currently publish only `horizon-macos-arm64.zip`, so Intel Macs use nightlies or installed builds that include `horizon-macos-x64.zip`.
3. **Prepare** — runs the build's `horizon-prepare --check`; if resources are missing, uses your Minecraft 26.3 files from the official launcher folder (`%APPDATA%\.minecraft` on Windows, `~/Library/Application Support/minecraft` on macOS) when they match the build's `research-lock.json` pins, otherwise (signed in with Microsoft) downloads 26.3 from Mojang into `<Pyre data>/horizon/minecraft/`. The 26.3 server jar goes to `horizon/server-jars/`, and Java 25 is taken from your system or downloaded from Mojang into `horizon/runtime/` (on macOS the runtime lives under `jre.bundle/Contents/Home` and manifest symlinks/directories/executable bits are recreated). Progress is parsed from the preparer's JSON stream. A positive `--check` result is cached per build in `versions/<version>/.pyre-boot.json` and revalidated against the preparer, `research-lock.json` and prepared-resource sentinels, so warm launches skip the prepare check until something changes.
4. **Launch** — asks the build `--launch-api` (the working options and executable flag scans are cached per build, so warm launches skip re-reading the 200 MB client binary and the probe), passes only the options it supports, hands a signed-in Microsoft session over stdin (`--session-stdin`), sets the game folder to `<Pyre data>/horizon/home`, and watches stderr for `Horizon: crash report saved to ...`.

Offline mode works without sign-in once resources are prepared; online servers need a Microsoft account that owns Java Edition. If GitHub is unreachable, Pyre falls back to the newest Horizon build already installed. The chosen build is saved as `horizon_version` in `<Pyre data>/config.json` (empty = Latest nightly).

### Rust Bedrock -> Cinnabar

1. **Find or install** — uses an existing install first: on Windows `Program Files\Cinnabar\cinnabar.exe`, on macOS `~/Applications/Cinnabar.app` or `/Applications/Cinnabar.app`. Otherwise it fetches `SHA256SUMS.txt` and the asset for this computer from the selected channel — **Beta** = GitHub's latest tagged release, **Nightly** = the rolling `nightly` tag (switch in Settings) — checks the SHA-256, installs, and deletes the cached package.
   - **Windows** downloads `Cinnabar-x64.msi` (`Cinnabar-arm64.msi` on Windows on Arm) and runs `msiexec /i ... /passive /norestart`.
   - **macOS** downloads `Cinnabar-arm64.dmg` (Apple silicon) or `Cinnabar-x86_64.dmg` (Intel), mounts it read-only with `hdiutil attach`, copies `Cinnabar.app` out of the image into `~/Applications`, detaches the image and deletes the cached DMG.
2. **Launch** — Windows runs `cinnabar.exe`; macOS runs `~/Applications/Cinnabar.app/Contents/MacOS/cinnabar`. Cinnabar handles Microsoft sign-in, the EULA and its own updates. Worlds, logs and settings live in `%LOCALAPPDATA%\Cinnabar` (Windows) or `~/Library/Application Support/Cinnabar` (macOS).

Cinnabar is licensed under PolyForm Noncommercial 1.0.0; Pyre only downloads official releases from GitHub and never bundles or modifies them.

## Features

- **Discord Rich Presence** — enabled by default using Pyre's built-in Discord application (`476907979069849620`), so Discord shows **Pyre** as the activity with the selected edition, current tab or launch job, active modpack and elapsed time. Pyre connects only to Discord's local IPC socket (named pipe on Windows, Unix socket on macOS) and reconnects automatically whenever Discord starts. Settings -> Discord Rich Presence toggles it and accepts an optional numeric Discord Application ID override (also read from `PYRE_DISCORD_CLIENT_ID`); blank or non-numeric values fall back to the built-in app.
- **Installed mod updates** — the installed list lives in a sidebar beside search results on the Mods tab, never above them. Pyre scans the active Java instance's `.jar` files at startup, after jobs and when the active instance changes, and shows available updates with per-mod **Update** and **Remove** controls plus **Update all**. Modrinth jars (including manually copied ones) are matched by SHA-512 via Modrinth's update endpoint; CurseForge jars installed by Pyre are checked through the CurseForge API when an API key is set. Updates download to a staging file, verify SHA-1 when provided, replace the old jar safely and refresh `<instance>/.pyre/installed.json`.
- **One-click in-app updates (Windows + macOS)** — when a newer GitHub release exists, the Play tab shows an update banner with **Update to x.y.z & restart** and the nav-bar pill also starts the update directly. One click downloads `Pyre-<version>-windows-x64.exe` or `Pyre-<version>-macos-universal.zip` with live progress, verifies it against the release's `SHA256SUMS.txt`, stages a detached helper that swaps `Pyre.exe` or `Pyre.app` in place after Pyre exits and relaunches it, then shows **Restarting...**. If an attempt fails, Pyre keeps running on the current version and the button becomes **Retry** without re-checking. Startup checks can be turned off; Settings -> Launcher Updates still has **Check now** and manual update controls.
- **Bedrock Store** — a dedicated tab backed by CurseForge's Minecraft Bedrock catalog (game id 78022) through the keyless public `api.curse.tools` mirror. Class selector: Add-ons, Texture Packs, Maps, Skins, Scripts. Packages (`.mcaddon`, `.mcpack`, `.mcworld`, ...) save into `<Pyre data>/bedrock/addons/`; press **Open** on a library file to hand it to Minecraft's own importer.
- **Per-version Java instances** — every Minecraft version keeps its own folder under `instances/versions/<version>/` (mods, saves, configs, shaderpacks). Switching versions leaves the old version's files intact and creates/seeds the new version's instance. `options.txt`, `servers.dat` and `resourcepacks/` stay synced across all managed Java instances (version instances and modpack instances) through `shared/`, newest edit wins, and deleting a resource pack removes it everywhere. Existing `instances/java/` content is migrated automatically to the selected version's instance on first start.
- **Modpacks (Fabric)** — dedicated **Packs** tab: search Modrinth `.mrpack` and CurseForge modpacks (both keyless), or import a local `.mrpack` / CurseForge pack `.zip` by path or drag-and-drop onto the window. Each pack installs into its own instance under `instances/packs/<id>/` with `pack.json`; pressing **Use this pack** makes Java launches and content installs use that pack's exact Minecraft version and Fabric loader. Forge, NeoForge and Quilt packs are rejected up front.
- **Java mod porting to Horizon** — port a Java mod version into a real Horizon content mod: Pyre reads the jar's assets and data, upgrades legacy folders and JSON to Horizon's format, declares blocks/items/recipes/loot/worldgen, reports anything that still needs Java, and emits `<id>.hmod`. Ports that Horizon can run are installed into `horizon/home/horizon-mods/` and enabled in `horizon-mods.txt`; ports with Java code or content Horizon cannot run are reported as partly/no-run and still leave a reviewable archive.
- **Mods / Resource Packs / Shaders tabs** — search and one-click install into the active Java instance. Search and source controls stay pinned at the top; results scroll on the left while the installed-files sidebar sits on the right.
  - **Modrinth**: keyless, Fabric-filtered by your selected Minecraft version; required dependencies resolved automatically (depth <= 3).
  - **CurseForge**: needs a free API key from https://console.curseforge.com/ pasted into Settings -> Mod & Pack Sources. Class IDs: 6 mods, 12 resource packs, 6552 shaders; Fabric loader filter.
- **FPS pack** (auto-install on first Fabric launch, or manual via "Install FPS Pack"): Sodium, Lithium, FerriteCore, ImmediatelyFast, EntityCulling, Krypton, Dynamic FPS, Fabric API.
- **GC presets**: Aikar G1 (max FPS), ZGC generational (Java 21+, falls back to Aikar below 21), Tuned G1, Off. `-Xms == -Xmx`, AlwaysPreTouch, StringDedup, G1 tuning flags.
- **`options.txt` merging**: render distance, simulation distance, max FPS, particles, graphics, entity shadows, VSync, fullscreen, custom resolution — merged into existing options, preserving your other settings.
- **Microsoft account sign-in** (optional): device-code OAuth flow, Xbox Live -> XSTS -> Minecraft services exchange, refresh token persisted locally in `<Pyre data>/config.json`. Used by Java Edition online play and by Horizon (online servers + fetching Minecraft 26.3 files from Mojang). Offline mode works with a local name.
- **Performance**: all downloads are atomic and hash-checked, parallel library/asset downloads, and a full Java launch pipeline (libraries, natives extraction, classpath, arg-file support, asset index + objects). On macOS native extraction keeps `.dylib` / `.jnilib` (skips `.dll` / `.so`), Java launches get `-XstartOnFirstThread`, and JDKs are found in system, Homebrew, SDKMAN and user bundle folders.
- **Zero ads, zero telemetry** — Pyre only talks to: Mojang, Fabric Meta, Modrinth, CurseForge (with your key) and the keyless `api.curse.tools` mirror (Bedrock Store + keyless modpack index), Microsoft/Xbox endpoints (only when you sign in), and GitHub (Horizon/Cinnabar releases, checksums, and Pyre launcher updates).
- Logs tab with copy/clear, file logging to `<Pyre data>/logs/pyre.log`.

## Data location

`<Pyre data>` is `%APPDATA%\Pyre\` on Windows and `~/Library/Application Support/Pyre/` on macOS.

- `config.json` — all settings (auto-saved; includes `auto_update_check` and `active_modpack`)
- `instances/versions/<version>/` — per-Minecraft-version Java instances (mods, resourcepacks, shaderpacks, saves, options.txt, servers.dat); old `instances/java/` is migrated automatically; `.pyre/installed.json` stores install metadata for update detection
- `instances/packs/<id>/` — each installed Fabric modpack instance (mods, resourcepacks, shaderpacks, saves, `pack.json` storing the pinned Minecraft version + Fabric loader, `.pyre/installed.json` for launcher-installed mod metadata)
- `shared/` — shared `options.txt`, `servers.dat` and `resourcepacks/` mirrored across every managed Java instance
- `bedrock/addons/` — downloaded Bedrock Store packages (`.mcaddon`, `.mcpack`, `.mcworld`, ...)
- `cache/updates/` — temporary launcher update downloads and swap helper scripts (cleaned up after relaunch)
- `versions/`, `libraries/`, `assets/`, `natives/`, `cache/` — shared Java game data
- `horizon/versions/` — installed Horizon builds: nightlies and pinned tagged releases (newest two plus the pinned build kept); `horizon/minecraft/`, `horizon/server-jars/`, `horizon/runtime/` (on macOS Java 25 ends up in `runtime/<component>/mac-os[-arm64]/…/jre.bundle/Contents/Home`), `horizon/home/` (game folder: saves, options, logs, crash reports)
- `cache/cinnabar/` — temporary MSI/DMG download (deleted after install)

Other locations:
- Official Minecraft folder: `%APPDATA%\.minecraft\` on Windows, `~/Library/Application Support/minecraft/` on macOS (read for Horizon's Minecraft 26.3 files)
- Cinnabar program: `C:\Program Files\Cinnabar\` on Windows (official MSI); `~/Applications/Cinnabar.app` (installed by Pyre) or `/Applications/Cinnabar.app` on macOS
- Cinnabar data: `%LOCALAPPDATA%\Cinnabar\` on Windows, `~/Library/Application Support/Cinnabar/` on macOS

## Look & feel

- Custom hero key art (`assets/hero.png`) and app icon (`assets/icon.png`), procedurally generated by `tools/gen-art.ps1` and embedded into the binary (`include_bytes!`), so a single binary carries its own artwork. On Windows `assets/icon.ico` (multi-size, generated from `icon.png`) is compiled into the executable by `build.rs` via `winresource`. On macOS `assets/icon.icns` (generated from `icon.png` by `tools/make-icns.ps1`) goes into `Pyre.app/Contents/Resources/Pyre.icns` and `macos/Info.plist` points Finder and the Dock at it.
- Bundled fonts: Segoe UI (regular / semibold / bold) and Consolas (`assets/fonts/`), embedded in the exe — no font dependency on the host.
- Gradient-painted edition cards, gradient launch buttons with hover lift and glow, painted pills/chips, rounded masked imagery, soft shadows, dark + light themes, 8 accent presets plus a custom color picker, UI scale and compact mode.
- `src/theme.rs` holds fonts, texture loading (`image` crate, PNG only), gradients, rounded-corner image masking, and painted control primitives.

## Project layout

- `src/main.rs` — entry point, eframe window, app icon, window sizing
- `src/app.rs` — app state, events, background jobs, installed-mod update scanning/apply jobs, pending launcher-update retry state, Discord presence sync, Java launch pipeline, Horizon/Cinnabar launch orchestration (`launch_horizon`, `launch_cinnabar`, `monitor_horizon`), theming and macOS `open` for folders
- `src/horizon.rs` — Horizon install/verify (Ed25519 + SHA-256), platform archives (Windows x64/arm64, macOS arm64/x64), unpack with executable bits, `research-lock.json` pins, Mojang 26.3/Java download with full asset/library/index completeness checks and automatic repair of partial copies (macOS `jre.bundle/Contents/Home`, symlinks, executable bits), `horizon-prepare` runner, Launch API + session stdin, per-build `.pyre-boot.json` flag/options/prepared-state boot cache
- `src/cinnabar.rs` — Cinnabar detection and install (Windows MSI, macOS DMG → `~/Applications/Cinnabar.app`), channel lookup, version query, launch
- `src/rust_common.rs` — shared GitHub release model, SHA-256 sums, verified downloads, `Ctx` progress callbacks, quiet child processes
- `src/theme.rs` — bundled fonts, textures, gradients, rounded image masking, painted pills/buttons
- `src/ui.rs` — top nav (with one-click update pill + progress), status bar, Play tab (update banner, hero, edition cards, launch/account/tips), Mods/Packs/Shaders/Bedrock tabs (two-column results + installed sidebar with mod update controls), Modpacks tab, version picker
- `src/ui_settings.rs` — Settings (including Cinnabar channel and Launcher Updates), Logs, auth modal, error toast
- `src/config.rs` — config schema, built-in Discord app ID fallback (`effective_discord_client_id`), GC/loader enums, paths (`versions_root`, `version_instance`, `shared_root`, `horizon_root`, `horizon_home`, `packs_root`, `bedrock_library`, `updates_dir`); `PYRE_DATA_DIR` overrides the data folder
- `src/instances.rs` — per-version instance migration/creation, shared settings/resource-pack sync, resource-pack removal across instances
- `src/updater.rs` — GitHub Releases update check, OS asset selection, SHA-256 verification, detached in-place swap helper (Windows exe + macOS `.app`)
- `src/cf.rs`, `src/bedrock_store.rs` — keyless CurseForge mirror client and the Bedrock Store catalog/library
- `src/modpacks.rs` — `.mrpack` / CurseForge modpack parsing, dependency downloads, atomic instance staging, local import, keyless CurseForge modpack search/versions
- `src/discord_rpc.rs` — zero-dependency Discord IPC client (pipe/socket discovery, handshake, correctly framed `SET_ACTIVITY` payloads naming Pyre, close/error reply handling, reconnect loop) for Rich Presence
- `src/net.rs` — HTTP agent, atomic downloads, parallel downloads
- `src/perf.rs` — JVM argument builder, FPS pack list, options.txt merge
- `src/auth.rs` — offline session, Microsoft device-code auth + refresh
- `src/mods.rs` — Modrinth + CurseForge search/install, FPS pack, per-instance install metadata (`.pyre/installed.json`), SHA-512 + CurseForge installed-mod update scanning and safe in-place updates
- `src/porter.rs`, `src/horizon_store.rs` — Java-mod → Horizon content-mod porter (legacy layout/JSON upgrades, block/item/recipe/loot/worldgen declarations, `.hmod` writer) and Horizon registry store plus strict `.hmod` installer/validator
- `src/mc.rs` — Mojang manifest, Fabric Meta install, Java detection (Windows and macOS), full Java launch pipeline, Bedrock launch (Windows only)
- `build.rs` — embeds `assets/icon.ico` and version metadata into `Pyre.exe` (Windows targets only)
- `macos/` — `Info.plist` (`com.pyre.launcher`, `LSMinimumSystemVersion` 10.15.0) and `build-app.sh` (universal app bundle, ad-hoc signing, zip + DMG)
- `.github/workflows/macos.yml` — CI: tests on macOS + Windows, universal mac zip/DMG and Windows x64 exe builds, tag-triggered GitHub Release with generic asset names and `SHA256SUMS.txt`
- `assets/` — generated hero art, icon (`icon.png`, `icon.ico`, `icon.icns`), bundled fonts; `tools/gen-art.ps1` regenerates the art, `tools/make-icns.ps1` regenerates `icon.icns`
