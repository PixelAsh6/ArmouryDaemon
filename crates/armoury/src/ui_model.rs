//! The UI's toolkit-free model: the state the windows show and the pure
//! decisions they make, with no egui rendering in it. The egui shell
//! (`ui.rs`) renders from this; the gpui shell (Phase 3) will render from
//! the same things. The tests that came with these items run unchanged
//! against the model.
//!
//! Two honest exceptions until the egui shell is gone: the chain-placement
//! math is typed on egui's `Pos2`/`Vec2`/`Rect`, which are plain math types
//! (no windowing, no GPU), so the gpui side converts at the boundary; and
//! `egui::Context`-touching helpers stayed in `ui.rs`, where they die with
//! it.

use crate::catalog::{self, CatalogPack, EngineGate};
use armoury_core::config::{
    CONSOLE_OPEN_ALWAYS, CONSOLE_OPEN_NEVER, CONSOLE_OPEN_PAD,
};
use armoury_core::protocol::Request;
use armoury_core::status::{PackStatus, RunState, StatusSnapshot};
use eframe::egui::{self, Color32, Rect};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub(crate) const MIN_WINDOW_WIDTH: f32 = 380.0;
/// The narrowest a pack, the settings or a panel window may be. It is a floor, not a target:
/// a window grows to fit its content (2026-10-29: the pack windows all sat at the old
/// 330 floor, so every one of them was wider than its content).
pub(crate) const MIN_SETTINGS_WIDTH: f32 = 200.0;
/// The width a module's footer is measured at. The footer wraps to the window, so a long
/// description costs lines instead of making the window wide: the console's cover-art line
/// alone used to stretch its window to 679 pt.
pub(crate) const PACK_FOOTER_WIDTH: f32 = 200.0;
/// The install-packs window: wide enough for a wrapped description, tall enough for a
/// handful of packs. The list scrolls when the catalog is longer.
pub(crate) const INSTALL_PACKS_WIDTH: f32 = 430.0;
pub(crate) const INSTALL_PACKS_HEIGHT: f32 = 470.0;
/// The shortest the Packs window may become when its catalogue is empty: the title bar,
/// the buttons and the foot of the window, with nothing in between.
pub(crate) const INSTALL_PACKS_MIN_HEIGHT: f32 = 260.0;
/// The height of the foot of the install-packs window: the rule and the "Local pack"
/// button. The list above it leaves this much room, so the button is inside the
/// window whatever the catalog holds.
pub(crate) const INSTALL_PACKS_FOOTER_HEIGHT: f32 = 62.0;
/// Inner padding of every window (text must never hug the border). Five, so a control sits
/// 5 pt from the edge on every side (2026-10-29: 10 left too much empty frame in the
/// narrow pack windows).
pub(crate) const PAD: i8 = 5;
pub(crate) const PAD_F: f32 = PAD as f32;
/// Distance from the work area's right and bottom edges when a window opens above the tray.
pub(crate) const UI_MARGIN: f32 = 0.0;
/// The gap between the windows of the chain, in physical pixels: always 5, whatever the
/// display's scale is.
pub(crate) const CHAIN_GAP_PX: f32 = 5.0;

/// Open a folder in Explorer, creating it first: "Reveal logs" may be the first thing a
/// user clicks.
pub(crate) fn open_folder(path: &PathBuf) {
    let _ = std::fs::create_dir_all(path);
    if let Err(e) = std::process::Command::new("explorer").arg(path).spawn() {
        log::warn!("failed to open {}: {e}", path.display());
    }
}

/// The packs folder the daemon reads and writes: beside the executable (the install
/// folder), otherwise the repository root of a dev build. Mirrors the daemon's search order.
pub(crate) fn packs_dir() -> PathBuf {
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
        let beside = dir.join("packs");
        if beside.is_dir() {
            return beside;
        }
        if let Some(repo) = dir.parent().and_then(|d| d.parent()).map(|d| d.join("packs"))
            && repo.is_dir()
        {
            return repo;
        }
        return beside;
    }
    PathBuf::from("packs")
}
/// The chain's margin from the work area's edges, in physical pixels.
pub(crate) const UI_MARGIN_PX: f32 = 0.0;
/// The Packs section's empty state: nothing is installed yet, and the catalogue is one
/// click away.
pub(crate) const NO_PACKS_HINT: &str = "No packs installed yet.\nFind them in Settings → Packs.";

/// The console launcher arrives as a helper pack (C2), so this row is its policy, not a
/// daemon feature: one dropdown saying when the pack opens itself, in both packs lists.
pub(crate) const CONSOLE_FEATURE: &str = "Console bar";
/// What the SteamGridDB field shows instead of the key: a row of dots.
pub(crate) const SGDB_MASK: &str = "••••••••••••";
/// Auto-open modes in dropdown order: (value stored in config.json, label).
pub(crate) const CONSOLE_OPEN_MODES: [(&str, &str); 3] = [
    (CONSOLE_OPEN_ALWAYS, "Always open"),
    (CONSOLE_OPEN_PAD, "On pad connect"),
    (CONSOLE_OPEN_NEVER, "Never"),
];

pub(crate) fn console_open_label(mode: &str) -> &'static str {
    CONSOLE_OPEN_MODES
        .iter()
        .find(|(value, _)| *value == mode)
        .map(|(_, label)| *label)
        .unwrap_or("On pad connect")
}

/// The name a pack row shows: the pack's own name, or its id when it has none.
pub(crate) fn pack_row_name<'a>(name: &'a str, id: &'a str) -> &'a str {
    if name.is_empty() { id } else { name }
}

/// What a pack row is sorted by: the name on the row in lower case, and the id when two
/// names are the same, so the order never wobbles.
pub(crate) fn pack_row_order<'a>(name: &'a str, id: &'a str) -> (String, &'a str) {
    (pack_row_name(name, id).to_lowercase(), id)
}

/// The installed packs in the order the dashboard and the settings window show them.
pub(crate) fn sorted_packs(packs: &[PackStatus]) -> Vec<&PackStatus> {
    let mut rows: Vec<&PackStatus> = packs.iter().collect();
    rows.sort_by(|a, b| pack_row_order(&a.name, &a.id).cmp(&pack_row_order(&b.name, &b.id)));
    rows
}

/// The catalogue entries in the order the install-packs window shows them.
pub(crate) fn sorted_catalog(entries: &[CatalogPack]) -> Vec<&CatalogPack> {
    let mut rows: Vec<&CatalogPack> = entries.iter().collect();
    rows.sort_by(|a, b| pack_row_order(&a.name, &a.id).cmp(&pack_row_order(&b.name, &b.id)));
    rows
}

/// The status line: the state the daemon reports, in the user's words.
pub(crate) fn status_line(st: Option<&StatusSnapshot>) -> (String, Color32) {
    match st {
        Some(st) => match st.state {
            RunState::Idle => ("Idle".to_string(), Color32::from_rgb(52, 211, 153)),
            RunState::Triggered => (
                match &st.trigger_source {
                    Some(src) => format!("Triggered — {src}"),
                    None => "Triggered".to_string(),
                },
                Color32::from_rgb(251, 191, 36),
            ),
            RunState::Cooldown => (
                {
                    match st.cooldown_remaining_ms {
                        Some(ms) => format!("Cooling down — {}s", ms / 1000),
                        None => "Cooling down".to_string(),
                    }
                },
                Color32::from_rgb(96, 165, 250),
            ),
        },
        None => ("Waiting for daemon…".to_string(), Color32::GRAY),
    }
}

/// The value of the cooldown row: what is left to settle, and the change that is waiting
/// behind the window, if there is one.
pub(crate) fn cooldown_row(st: Option<&StatusSnapshot>) -> String {
    let st = match st {
        Some(st) => st,
        None => return "—".to_string(),
    };
    let mut text = match st.cooldown_remaining_ms {
        Some(ms) => format!("{}s left", ms / 1000),
        None => format!("{}s", st.cooldown_seconds),
    };
    match st.cooldown_action.as_deref() {
        Some("apply") => text.push_str(" · waiting to apply"),
        Some("revert") => text.push_str(" · waiting to revert"),
        Some(_) => text.push_str(" · change waiting"),
        None => {}
    }
    text
}

/// The uptime row: `h:mm:ss` once hours are involved, `mm:ss` before.
pub(crate) fn fmt_uptime(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// The file name of a path string, or the whole string when there is none.
pub(crate) fn file_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

/// The line under a module's settings: what this module does, in its own terms. The
/// tracked-app sentence is only true of a pack that follows an app, so a helper (the console)
/// and a mode (idle, killswitch) name their own work instead.
pub(crate) fn pack_footer(pack: &PackStatus) -> &'static str {
    match pack.id.as_str() {
        "console" => {
            "A cover-art launcher for its pinned games; opens on pad connect, at daemon start, or never."
        }
        "idle" => {
            "Blacks out every screen and mutes every output; any real key ends it. Packs keep switching."
        }
        "killswitch" => {
            "Hides and mutes every running tracked app; the same hotkey brings them back."
        }
        _ if pack.applied => "Applied right now.",
        _ => "Applies when a tracked app starts.",
    }
}

/// What the SteamGridDB field shows: the key never leaves the daemon, so a key that is set
/// shows as a row of dots and no key shows a prompt for one.
pub(crate) fn sgdb_field_hint(status: Option<&StatusSnapshot>) -> &'static str {
    if status.is_some_and(|st| st.sgdb_api_key_set) {
        SGDB_MASK
    } else {
        "paste your API key…"
    }
}

/// How many matches the picker's inline list shows at once.
pub(crate) const APP_MATCH_ROWS: usize = 8;

/// What the picker says when nothing matches. While the list is still being built
/// "no match" would be a lie: the app may well be running.
pub(crate) fn no_match_message(ready: bool) -> &'static str {
    if ready {
        "No running app matches — it has to be open, or use Browse…"
    } else {
        "Looking for running apps…"
    }
}

/// The line under a list of matches that was cut short: how many matches are not
/// shown. A list that reads as the whole truth but is not is a lie, so the count is
/// always said.
pub(crate) fn more_matches_note(total: usize, shown: usize) -> Option<String> {
    let more = total.checked_sub(shown)?;
    if more == 0 {
        return None;
    }
    let word = if more == 1 { "match" } else { "matches" };
    Some(format!("… {more} more {word} — type to narrow the list"))
}

/// What the button on a catalog row does.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PackButton {
    /// The pack is not installed: download it.
    Download,
    /// A newer version is available: update it.
    Update,
    /// The installed version is the current one: there is nothing to do.
    Installed(String),
}

/// The button a catalog row shows: the catalog's version against the installed one.
pub(crate) fn pack_button(catalog_version: &str, installed_version: Option<&str>) -> PackButton {
    match installed_version {
        None => PackButton::Download,
        Some(current) if catalog::is_newer(catalog_version, current) => PackButton::Update,
        Some(current) => PackButton::Installed(current.to_string()),
    }
}

/// The one line the settings panel shows after a catalog check: what the repo holds and
/// which of those packs are out of date.
pub(crate) fn catalog_check_summary(
    catalog: &Result<Vec<CatalogPack>, String>,
    packs: &[PackStatus],
) -> String {
    let entries = match catalog {
        Err(message) => return format!("Last check failed: {message}"),
        Ok(entries) => entries,
    };
    if entries.is_empty() {
        return "Last check: the packs repo has no packs.".to_string();
    }
    let installable: Vec<&CatalogPack> = entries
        .iter()
        .filter(|entry| entry.engine_gate() == EngineGate::Supported)
        .collect();
    if installable.is_empty() {
        return format!(
            "Last check: {} packs — none can be installed by this daemon",
            entries.len()
        );
    }
    let available: Vec<String> = installable
        .iter()
        .filter(|entry| {
            packs
                .iter()
                .find(|p| p.id == entry.id)
                .is_some_and(|p| catalog::is_newer(&entry.version, &p.version))
        })
        .map(|entry| {
            let name = if entry.name.is_empty() {
                &entry.id
            } else {
                &entry.name
            };
            format!("{name} v{}", entry.version)
        })
        .collect();
    match available.len() {
        0 => format!("Last check: {} packs — all up to date", installable.len()),
        1 => format!("Last check: {} is available", available[0]),
        _ => format!(
            "Last check: {} packs are out of date: {}",
            available.len(),
            available.join(", ")
        ),
    }
}

/// The installed packs the repo has a newer version of, as (id, name, version) - the packs
/// an "Update all" would update.
pub(crate) fn outdated_packs(
    catalog_state: &Option<Result<Vec<CatalogPack>, String>>,
    packs: &[PackStatus],
) -> Vec<(String, String, String)> {
    let Some(Ok(entries)) = catalog_state else {
        return Vec::new();
    };
    entries
        .iter()
        .filter(|entry| entry.engine_gate() == EngineGate::Supported)
        .filter_map(|entry| {
            let installed = packs.iter().find(|p| p.id == entry.id)?;
            if !catalog::is_newer(&entry.version, &installed.version) {
                return None;
            }
            let name = if entry.name.is_empty() {
                entry.id.clone()
            } else {
                entry.name.clone()
            };
            Some((entry.id.clone(), name, entry.version.clone()))
        })
        .collect()
}

/// The next pack of an "Update all", or `None` while one is still coming down or a
/// consent sheet is up. Pure: the caller starts the download it names.
pub(crate) fn next_update_to_start(shared: &mut Shared) -> Option<CatalogPack> {
    if !shared.catalog_installing.is_empty() {
        return None; // the one before this is still coming down
    }
    if shared.consent.is_some() {
        return None; // one pack at a time: this one is waiting for the user's answer
    }
    shared.update_queue.pop_front()
}

/// The file a catalogue download lands in: the temp folder, under a name only the entry's
/// own id and kind can make. The id comes from the network, so it is not trusted with the
/// file system.
pub(crate) fn catalog_temp_path(id: &str, suffix: &str) -> PathBuf {
    let safe: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    std::env::temp_dir().join(format!("{}{safe}{suffix}", catalog::TEMP_PREFIX))
}

/// The download itself, on a worker thread. `url` is the catalogue manifest to read.
///
/// The pack is marked as on its way before the thread starts, so the row that asked for it
/// says so at once. When the download ends, the verified file waits for the daemon. A pack
/// that does not match the manifest never gets that far: the error goes to the user and
/// nothing is installed.
pub(crate) fn download_pack(
    shared: &Arc<Mutex<Shared>>,
    entry: &CatalogPack,
    url: &str,
    // Signalled when the download's result is in the model, so an event-driven
    // shell can redraw at once (the egui shell beats instead).
    wake: Option<crossbeam_channel::Sender<()>>,
) {
    let shared = Arc::clone(shared);
    let entry = entry.clone();
    let url = url.to_string();
    {
        let mut s = shared.lock().unwrap();
        s.catalog_installing.push(entry.id.clone());
    }
    // The download runs on its own thread: the thread that draws the window returns at
    // once, so the window keeps drawing while the pack comes down.
    thread::spawn(move || {
        // A pack's temp file holds the pack.json the daemon's installer reads, a
        // helper's holds the archive the daemon extracts itself: the suffix says which
        // is which, and the daemon refuses to read one out of the other's shape.
        let suffix = if entry.kind == "helper" {
            catalog::TEMP_HELPER_SUFFIX
        } else {
            catalog::TEMP_PACK_SUFFIX
        };
        let dest = catalog_temp_path(&entry.id, suffix);
        log::info!("catalog: downloading {}", entry.id);
        let started = Instant::now();
        let result = catalog::download_to(&url, &entry, &dest);
        {
            let mut s = shared.lock().unwrap();
            match result {
                Ok(()) => {
                    log::info!(
                        "catalog: downloaded {} in {} ms",
                        entry.id,
                        started.elapsed().as_millis()
                    );
                    if entry.kind == "helper" {
                        s.pending_installs.push(PendingInstall {
                            path: dest,
                            entry: entry.clone(),
                            deny: Vec::new(),
                        });
                    } else {
                        // Feature 8: a pack is shown before it is installed - what it does,
                        // and what it asks for. The row stops saying "installing…": the
                        // consent block is what is happening now.
                        s.catalog_installing.retain(|id| id != &entry.id);
                        match consent_for(dest) {
                            Ok(consent) if s.consent.is_none() => s.consent = Some(consent),
                            Ok(consent) => {
                                // One sheet at a time: the pack that is already waiting keeps
                                // its place, and this one goes back in the queue.
                                log::info!(
                                    "catalog: {} waits - a consent sheet is already up",
                                    entry.id
                                );
                                let _ = std::fs::remove_file(&consent.path);
                                s.update_queue.push_back(entry.clone());
                            }
                            Err(e) => s.last_pack_op = Some((false, e)),
                        }
                    }
                }
                Err(e) => {
                    // The pack never lands: the row must not keep saying "installing…".
                    s.catalog_installing.retain(|id| id != &entry.id);
                    s.last_pack_op = Some((false, e));
                }
            }
        }
        // The result is here now: an event-driven shell redraws at once, not at
        // its next tick. The egui shell beats while the window is open, so it
        // passes `None`.
        drop(wake);
    });
}

/// The pipe request a verified download waits for: a helper names its manifest
/// entry (the daemon re-verifies the bytes), a pack names the file to install.
pub(crate) fn pending_install_request(ready: &PendingInstall) -> Request {
    if ready.entry.kind == "helper" {
        Request::InstallHelper {
            id: ready.entry.id.clone(),
            name: ready.entry.name.clone(),
            version: ready.entry.version.clone(),
            entry: ready.entry.entry.clone().unwrap_or_default(),
            file: ready.path.display().to_string(),
            sha256: ready.entry.sha256.clone(),
            size: ready.entry.size,
        }
    } else {
        Request::InstallPack {
            source: ready.path.display().to_string(),
            deny: ready.deny.clone(),
        }
    }
}

/// "Update all": queue every outdated, supported, not-applied, not-in-flight pack.
/// Returns the one-line result the window shows, or `None` when nothing was
/// outdated (the queue stays empty, the button should not have been there).
pub(crate) fn queue_outdated(shared: &Arc<Mutex<Shared>>) -> Option<String> {
    let mut s = shared.lock().unwrap();
    let entries = match &s.catalog {
        Some(Ok(entries)) => entries.clone(),
        _ => return None,
    };
    let packs = s
        .status
        .as_ref()
        .map(|st| st.packs.clone())
        .unwrap_or_default();
    let mut skipped = 0;
    let mut queued = 0;
    for entry in &entries {
        if entry.engine_gate() != EngineGate::Supported {
            continue;
        }
        let Some(installed) = packs.iter().find(|p| p.id == entry.id) else {
            continue;
        };
        if !catalog::is_newer(&entry.version, &installed.version) {
            continue;
        }
        if installed.applied {
            // Its captured values belong to the version on disk: swap the files now and
            // the revert would restore a state the new version never wrote.
            skipped += 1;
            continue;
        }
        if s.catalog_installing.contains(&entry.id)
            || s.update_queue.iter().any(|q| q.id == entry.id)
        {
            continue;
        }
        s.update_queue.push_back(entry.clone());
        queued += 1;
    }
    if skipped == 0 && queued == 0 {
        return None;
    }
    Some(match (queued, skipped) {
        (0, n) => format!("{n} pack(s) are applied - they update once they revert"),
        (q, 0) => format!("{q} pack(s) queued; they download one at a time"),
        (q, n) => format!("{q} queued, {n} waiting for their revert"),
    })
}

/// The catalogue to read: the one the config names, else the official one.
pub(crate) fn catalogue_url() -> String {
    let configured = armoury_core::config::load_or_create()
        .ok()
        .and_then(|cfg| cfg.catalog_url);
    catalog::url_or_default(configured.as_deref())
}

/// What a native file dialog came back with.
#[derive(Debug, Clone)]
pub(crate) enum Picked {
    /// An executable chosen to be a tracked app.
    TrackedApp(PathBuf),
    /// A `pack.json` chosen for installation.
    PackJson(PathBuf),
}

/// One verified catalogue download waiting for the daemon: where the file sits and the
/// signed manifest entry it was verified against.
#[derive(Clone)]
pub(crate) struct PendingInstall {
    pub path: PathBuf,
    pub entry: CatalogPack,
    /// The capabilities the user unticked in the preview (feature 8).
    pub deny: Vec<String>,
}

/// Feature 8: a pack that has been fetched (or picked from disk) and waits for the user to
/// agree to what it does. Nothing is installed until this is accepted.
pub(crate) struct Consent {
    pub entry: CatalogPack,
    pub path: PathBuf,
    /// What the pack will do, in plain words, one line per effect.
    pub summary: Vec<String>,
    /// (capability, what it lets the pack do, granted). Unticking one cuts it from the
    /// pack's grant set; the rest of the pack still runs.
    pub capabilities: Vec<(String, String, bool)>,
}

/// Read a pack file and build its consent sheet. A file that does not parse is refused here,
/// before anything is installed.
pub(crate) fn consent_for(path: PathBuf) -> Result<Consent, String> {
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let pack = armoury_core::pack::Pack::parse(&text)?;
    let capabilities = armoury_core::pack::ALL_CAPABILITIES
        .iter()
        .filter(|capability| pack.capabilities.grants(**capability))
        .map(|capability| {
            (
                capability.name().to_string(),
                capability.effect().to_string(),
                true,
            )
        })
        .collect();
    Ok(Consent {
        entry: CatalogPack {
            id: pack.id.clone(),
            name: pack.name.clone(),
            version: pack.version.clone(),
            description: String::new(),
            kind: "pack".to_string(),
            file: String::new(),
            sha256: String::new(),
            size: None,
            min_engine: None,
            entry: None,
        },
        path,
        summary: crate::packs::describe(&pack),
        capabilities,
    })
}

/// Feature 6: the settings window's hotkey editor. It keeps the typed text, which field is
/// recording a combination, and the two conflict lines, so a repaint never loses an edit.
#[derive(Default)]
pub(crate) struct HotkeyEditor {
    pub idle: String,
    pub killswitch: String,
    /// `Some(true)` = recording the idle combination, `Some(false)` = the killswitch.
    pub recording: Option<bool>,
    /// Why each combination is a bad idea, as `hotkey::conflict` saw it.
    pub conflicts: (Option<String>, Option<String>),
    /// Something that went wrong with the last edit (an unreadable key, a refused pair).
    pub message: Option<String>,
}

/// One message from the pipe reader thread to the drawing thread.
pub(crate) enum UiEvent {
    /// Boxed: a response carries a whole status snapshot, which dwarfs the other variant.
    Response(Box<Response>),
    Eof,
}

/// The state every window reads and writes, behind the `Arc<Mutex<..>>` the drawing
/// thread shares with the worker threads.
#[derive(Default)]
pub(crate) struct Shared {
    pub status: Option<StatusSnapshot>,
    pub connected: bool,
    pub daemon_version: String,
    /// Outer rect (logical points) of the core window, for stacking the child windows.
    pub core_rect: Option<Rect>,
    pub settings_open: bool,
    /// 0 = settling, 1 = positioned (waiting for confirmation), 2 = shown
    pub settings_stage: u8,
    /// Safety valve: reveal anyway if placement cannot be confirmed in time.
    pub settings_deadline: Option<Instant>,
    pub settings_target: Option<egui::Pos2>,
    /// The size we last asked each child window to take, so content that appears later
    /// (a new pack row, a longer message) can never be clipped.
    pub settings_size: Option<egui::Vec2>,
    /// The settings window's viewport, so another window can ask for its repaints.
    pub settings_viewport: Option<egui::ViewportId>,
    /// The install-packs window (the catalog list) and its placement state.
    pub install_packs_open: bool,
    pub install_packs_stage: u8,
    pub install_packs_deadline: Option<Instant>,
    /// When the window was asked for, so the log can say how long it took to appear.
    pub install_packs_requested_at: Option<Instant>,
    /// The root has come back for the install-packs window it created.
    pub install_packs_asked: bool,
    pub install_packs_target: Option<egui::Pos2>,
    pub install_packs_size: Option<egui::Vec2>,
    pub pack_sizes: HashMap<String, egui::Vec2>,
    /// When each pack window was asked for, so a viewport that never reports its size
    /// still gets placed and shown instead of hanging invisibly.
    pub pack_first_seen: HashMap<String, Instant>,
    /// The settings window's number boxes, kept as text so they can be emptied while typing.
    pub cooldown_text: String,
    pub failsafe_text: String,
    /// The settings window's SteamGridDB key field (kept so an in-progress edit survives repaints).
    pub sgdb_text: String,
    /// Requests raised from child viewports, drained by the root App.
    pub outbox: Option<crossbeam_channel::Sender<Request>>,
    /// File dialogs started from a child viewport report back through this.
    pub pick_tx: Option<crossbeam_channel::Sender<Picked>>,
    /// Result of the last pack install/remove, shown in the settings window.
    pub last_pack_op: Option<(bool, String)>,
    /// The installed helpers' versions, per id, read from their module.json records on a
    /// worker thread after every catalogue check and every pack op.
    pub helper_versions: HashMap<String, String>,
    /// A helper-version re-read is waiting for the app's next tick.
    pub module_versions_requested: bool,
    /// Result of the last console-app add/remove, shown in the settings window.
    pub last_console_op: Option<(bool, String)>,
    /// Catalog (Phase 8) state for the settings window.
    pub catalog: Option<Result<Vec<CatalogPack>, String>>,
    pub catalog_check_requested: bool,
    pub catalog_checking: bool,
    /// The packs that are on their way, in the order they were asked for.
    pub catalog_installing: Vec<String>,
    /// Verified catalogue downloads waiting for the daemon's install request.
    pub pending_installs: Vec<PendingInstall>,
    /// "Update all" hands the outdated packs over here, and the root starts the next one
    /// when the daemon has answered for the one before it: one download at a time.
    pub update_queue: std::collections::VecDeque<CatalogPack>,
    /// Feature 6: the settings window's hotkey editor.
    pub hotkeys: HotkeyEditor,
    /// The pack window that is recording a key chord, as (pack id, setting key). One at a
    /// time: the keyboard belongs to whoever asked for it last.
    pub pack_recording: Option<(String, String)>,
    /// Feature 8: the pack waiting for consent. Nothing installs while one is here.
    pub consent: Option<Consent>,
    /// Feature 10: where the last diagnostics bundle was written (or why it was not).
    pub diagnostics: Option<String>,
    /// Per-pack windows: ids in open order.
    pub open_packs: Vec<String>,
    /// Per-pack window placement state: (stage 0 settle / 1 positioned / 2 shown, target).
    pub pack_windows: HashMap<String, (u8, Option<egui::Pos2>)>,
    /// The child windows in chain order, right to left: the settings window and the pack
    /// windows, in the order they joined the chain.
    pub chain: Vec<ChainItem>,
    /// Where each chain window is expected and how far it got there.
    pub chain_place: HashMap<ChainItem, Placement>,
}

impl Shared {
    /// The settings window closed: it leaves the chain.
    pub fn close_settings(&mut self) {
        self.settings_open = false;
        self.chain.retain(|c| *c != ChainItem::Settings);
        self.chain_place.remove(&ChainItem::Settings);
        // Feature 6: a window that closes mid-record must not leave the hook suspended — the
        // hotkeys would stop working and nothing would say why.
        self.hotkeys.recording = None;
        crate::hotkey::suspend(false);
    }

    /// The install-packs window closed: it leaves the chain.
    pub fn close_install_packs(&mut self) {
        self.install_packs_open = false;
        self.install_packs_requested_at = None;
        self.install_packs_asked = false;
        self.chain.retain(|c| *c != ChainItem::InstallPacks);
        self.chain_place.remove(&ChainItem::InstallPacks);
    }
}

use armoury_core::protocol::Response;

/// One window in the chain: the settings window, the install-packs window or a pack's own
/// window.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) enum ChainItem {
    Settings,
    InstallPacks,
    Pack(String),
}

/// The chain: the dashboard sits in the bottom-right corner and every other window is placed to
/// its left. The anchor is the left edge of the leftmost window already on screen, so a new
/// window always lands immediately to the left of its neighbour. Physical pixels.
pub(crate) fn chain_anchor(core_left_px: f32, others: &[f32]) -> f32 {
    others.iter().fold(core_left_px, |a, l| a.min(*l))
}

/// The chain: the new window goes immediately to the left of `anchor_left_px`, bottom-aligned
/// to the dashboard, and is clamped to the work area so it never lands off-screen. Everything
/// is in physical pixels: the gap is exactly `CHAIN_GAP_PX` and the bottom edges coincide.
pub(crate) fn place_left_px_in(
    work: Rect,
    anchor_left_px: f32,
    core_bottom_px: f32,
    size_px: egui::Vec2,
) -> egui::Pos2 {
    let x = (anchor_left_px - CHAIN_GAP_PX - size_px.x).max(work.left() + UI_MARGIN_PX);
    // The bottom edge comes from the dashboard, so the whole chain stands on one line. The
    // clamp only kicks in when the window does not fit the work area.
    let y = (core_bottom_px - size_px.y)
        .max(work.top() + UI_MARGIN_PX)
        .min(work.bottom() - size_px.y - UI_MARGIN_PX);
    egui::pos2(x, y)
}

/// Clamp a window's top-left corner into the work area, in physical pixels.
pub(crate) fn clamp_to_work_area_px(pos: egui::Pos2, work: Rect, size: egui::Vec2) -> egui::Pos2 {
    let max_x = (work.right() - size.x).max(work.left());
    let max_y = (work.bottom() - size.y).max(work.top());
    egui::pos2(
        pos.x.clamp(work.left(), max_x),
        pos.y.clamp(work.top(), max_y),
    )
}

/// Is this the rect of a window that is really on screen?
///
/// Our own windows are found by **title**, and a title can belong to a window that is
/// minimized (Windows parks it at about -32000), hidden, or left over from another instance of
/// the daemon. None of those is where the user sees anything, so no placement may be computed
/// from one.
pub(crate) fn on_screen_rect(rect: Rect) -> bool {
    /// Anything parked this far out is minimized or hidden, not a second monitor: Windows
    /// parks a minimized window at -32000, and a real layout on a monitor to the left stops
    /// long before.
    const PARKED: f32 = -10_000.0;
    rect.width() >= 150.0
        && rect.height() >= 50.0
        && rect.min.x > PARKED
        && rect.min.y > PARKED
}

/// One window in the chain, as the re-anchor sees it.
#[derive(Clone)]
pub(crate) struct ChainWindow {
    pub item: ChainItem,
    /// The window's size, in physical pixels.
    pub size_px: egui::Vec2,
    /// Where the window is now, in physical pixels.
    pub current_px: egui::Pos2,
    /// The user dragged the window: it keeps its place.
    pub dragged: bool,
}

/// The chain rule: every window goes immediately left of the one to its right, bottom-aligned
/// to the dashboard and clamped to the work area. A window the user dragged keeps its place
/// and still anchors the window to its left. The order of `windows` (right to left) is kept.
/// Everything is in physical pixels, so the gap is exactly `CHAIN_GAP_PX` and every bottom
/// edge is exactly the dashboard's.
pub(crate) fn reanchor_chain(
    work: Rect,
    core_left_px: f32,
    core_bottom_px: f32,
    windows: &[ChainWindow],
) -> Vec<(ChainItem, egui::Pos2)> {
    let mut out = Vec::with_capacity(windows.len());
    let mut edges: Vec<f32> = Vec::with_capacity(windows.len());
    for w in windows {
        let pos = if w.dragged {
            w.current_px
        } else {
            place_left_px_in(
                work,
                chain_anchor(core_left_px, &edges),
                core_bottom_px,
                w.size_px,
            )
        };
        edges.push(pos.x);
        out.push((w.item.clone(), pos));
    }
    out
}

/// Where a chain window was asked to sit and how its moves are told apart from the
/// user's drags.
#[derive(Default, Clone, Copy)]
pub(crate) struct Placement {
    /// The position we last asked for.
    pub requested: Option<egui::Pos2>,
    /// The window was seen at the requested position since the last request. Only then can
    /// a deviation be read as the user moving it.
    pub settled: bool,
    /// When the window was first seen away from the requested position.
    pub off_since: Option<Instant>,
}

impl Placement {
    /// Remember the position we just asked for. The window is somewhere else until the OS
    /// applies it, so a mismatch right after this is not a drag.
    pub fn request(&mut self, pos: egui::Pos2) {
        self.requested = Some(pos);
        self.settled = false;
        self.off_since = None;
    }
}

/// How far the window may sit from the position we asked for before it counts as moved.
pub(crate) const DRAG_SLACK: f32 = 4.0;
/// How long the window has to sit away from the position we asked for before it is read
/// as the user moving it. Our own resize moves the window too, and the OS applies it a
/// moment later: that gap must never be read as a drag.
pub(crate) const DRAG_SETTLE: Duration = Duration::from_millis(300);

/// What the window's actual position says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Spot {
    /// The window is where it belongs.
    Home,
    /// The window is somewhere else, but it may be our own resize still landing.
    Away,
    /// The user moved the window: it stays where they put it.
    Dragged(egui::Pos2),
}

/// Read the window's actual position. A position that differs from the one we asked for is
/// not a drag on its own: our own resize moves the window too, and the OS applies it a
/// moment later. The window has to sit away from the requested position for `DRAG_SETTLE`,
/// and only after it has been where we asked for it, before it counts as the user moving
/// it.
pub(crate) fn classify(place: &mut Placement, pos: egui::Pos2, pinned: bool, now: Instant) -> Spot {
    let Some(req) = place.requested else {
        return Spot::Home;
    };
    if (pos - req).length() <= DRAG_SLACK {
        place.settled = true;
        place.off_since = None;
        return Spot::Home;
    }
    if pinned {
        // The window sits in the corner of the work area: that is where it belongs, whatever
        // the position we asked for was.
        place.off_since = None;
        return Spot::Home;
    }
    if !place.settled {
        // The window has not been where we asked for it since the last request: this is our
        // own resize still being applied, not a drag.
        place.off_since = None;
        return Spot::Away;
    }
    let since = *place.off_since.get_or_insert(now);
    if now.saturating_duration_since(since) >= DRAG_SETTLE {
        place.off_since = None;
        return Spot::Dragged(pos);
    }
    Spot::Away
}

// ---------------------------------------------------------------------------
// The running-app list and the work area: toolkit-free Win32 queries shared by
// both shells (the egui shell imports them from here since the model exists).

/// System DPI scale (primary monitor) — usable before any window exists.
pub(crate) fn system_scale() -> f32 {
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
    let dpi = unsafe { GetDpiForSystem() };
    if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
}

/// Physical-pixel work area of the primary monitor.
pub(crate) fn work_area_physical_px() -> Option<(i32, i32, i32, i32)> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETWORKAREA, SystemParametersInfoW};
    let mut work: RECT = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            &mut work as *mut _ as *mut core::ffi::c_void,
            0,
        )
    };
    if ok == 0 {
        None
    } else {
        Some((work.left, work.top, work.right, work.bottom))
    }
}


/// The running apps the picker offers: (window title, exe path).
pub(crate) type AppList = Arc<Vec<(String, String)>>;
/// Where the worker publishes the latest list. `None` until the first refresh lands.
pub(crate) type AppSlot = Arc<Mutex<Option<AppList>>>;

/// How often the worker refreshes the running-app list (~2 s is plenty).
pub(crate) const APPS_REFRESH_EVERY: Duration = Duration::from_secs(2);

/// Publish the latest list into the slot. The slot holds one snapshot, never a queue.
pub(crate) fn publish_apps(slot: &AppSlot, list: Vec<(String, String)>) {
    *slot.lock().unwrap() = Some(Arc::new(list));
}

/// The latest published list, or `None` while the first refresh has not landed yet.
pub(crate) fn read_apps(slot: &AppSlot) -> Option<AppList> {
    slot.lock().unwrap().clone()
}

/// The worker that keeps the running-app list fresh — **while the picker needs it**.
///
/// Building the list costs a process-table walk plus a query per process (~13 ms), and the
/// only reader is the add-app picker. So the walk runs on a worker thread, the egui thread
/// only reads the latest snapshot, and the walk happens **only while the picker is
/// open** (`set_demand`): with the dashboard sitting idle there is no walk at all, which
/// is most of the UI process's open-state cost.
///
/// The worker stops when the UI closes: it is woken up at once and ends its loop.
pub(crate) struct AppListWorker {
    /// Asks the worker to stop.
    stop: Option<crossbeam_channel::Sender<()>>,
    /// Says the worker has ended.
    done: Option<crossbeam_channel::Receiver<()>>,
    /// The worker's thread.
    join: Option<thread::JoinHandle<()>>,
    /// True while the picker can read the list: the worker walks only then.
    demand: Arc<std::sync::atomic::AtomicBool>,
}

impl AppListWorker {
    /// Start the worker. It parks until the picker demands the list, then refreshes it
    /// every `APPS_REFRESH_EVERY` for as long as the demand lasts.
    pub(crate) fn start(slot: &AppSlot) -> Self {
        let (stop_tx, stop_rx) = crossbeam_channel::bounded(1);
        let (done_tx, done_rx) = crossbeam_channel::bounded(1);
        let slot = Arc::clone(slot);
        let demand = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let demand_loop = Arc::clone(&demand);
        let join = thread::spawn(move || {
            loop {
                // Parked: nobody reads the list. The short poll keeps the stop
                // answer quick and the first walk within ~300 ms of the demand.
                if !demand_loop.load(std::sync::atomic::Ordering::Relaxed) {
                    match stop_rx.recv_timeout(Duration::from_millis(300)) {
                        // Asked to stop, or nobody is listening any more.
                        Ok(()) | Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                        Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                    }
                }
                let list = list_running_apps();
                publish_apps(&slot, list);
                match stop_rx.recv_timeout(APPS_REFRESH_EVERY) {
                    Ok(()) | Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                }
            }
            log::info!("the running-app worker stopped");
            let _ = done_tx.send(());
        });
        Self {
            stop: Some(stop_tx),
            done: Some(done_rx),
            join: Some(join),
            demand,
        }
    }

    /// Say whether the picker can read the list right now. The worker reacts within
    /// ~300 ms in either direction.
    pub(crate) fn set_demand(&self, demanded: bool) {
        self.demand
            .store(demanded, std::sync::atomic::Ordering::Relaxed);
    }

    /// Ask the worker to stop. It is woken up at once.
    pub(crate) fn stop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.try_send(());
        }
    }

    /// Wait for the worker to end. `true` when it is gone.
    pub(crate) fn wait_stopped(&mut self, limit: Duration) -> bool {
        let Some(rx) = &self.done else {
            return true;
        };
        if rx.recv_timeout(limit).is_err() {
            return false;
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        true
    }
}

impl Drop for AppListWorker {
    fn drop(&mut self) {
        // The UI is gone: the worker must not outlive it.
        self.stop();
    }
}

/// Every running process: (window title or empty, exe path), deduplicated by path.
/// The picker lists all of them (user decision 2026-10-18) — background apps like G-Helper have no
/// window at all, and they are exactly the kind of thing people want to track.
pub(crate) fn list_running_apps() -> Vec<(String, String)> {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GWL_EXSTYLE, GW_OWNER, GetWindow, GetWindowLongPtrW, GetWindowTextLengthW,
        GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, WS_EX_TOOLWINDOW,
    };

    // pid -> a visible top-level window title, used as a friendly label when there is one
    static TITLES: Mutex<Vec<(u32, String)>> = Mutex::new(Vec::new());
    unsafe extern "system" fn collect_titles(hwnd: HWND, _lparam: LPARAM) -> windows_sys::core::BOOL {
        unsafe {
            if IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            if !GetWindow(hwnd, GW_OWNER).is_null() {
                return 1;
            }
            if GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & (WS_EX_TOOLWINDOW as isize) != 0 {
                return 1;
            }
            let len = GetWindowTextLengthW(hwnd);
            if len <= 0 {
                return 1;
            }
            let mut buf = vec![0u16; (len + 1) as usize];
            let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if n <= 0 {
                return 1;
            }
            buf.truncate(n as usize);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != 0
                && let Ok(mut titles) = TITLES.lock()
                && !titles.iter().any(|(p, _)| *p == pid)
            {
                titles.push((pid, String::from_utf16_lossy(&buf)));
            }
        }
        1
    }

    if let Ok(mut titles) = TITLES.lock() {
        titles.clear();
    }
    unsafe {
        EnumWindows(Some(collect_titles), 0);
    }
    let titles = TITLES.lock().map(|t| t.clone()).unwrap_or_default();

    let own = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let mut out: Vec<(String, String)> = Vec::new();

    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap.is_null() || snap == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
        return out;
    }
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut ok = unsafe { Process32FirstW(snap, &mut entry) } != 0;
    while ok {
        let pid = entry.th32ProcessID;
        if pid != 0 && pid != 4
            && let Some(path) = crate::watch::process_path(pid)
        {
            if !own.is_empty() && path.eq_ignore_ascii_case(&own) {
                ok = unsafe { Process32NextW(snap, &mut entry) } != 0;
                continue;
            }
            if !out.iter().any(|(_, p)| p.eq_ignore_ascii_case(&path)) {
                let title = titles
                    .iter()
                    .find(|(p, _)| *p == pid)
                    .map(|(_, t)| t.clone())
                    .unwrap_or_default();
                out.push((title, path));
            }
        }
        ok = unsafe { Process32NextW(snap, &mut entry) } != 0;
    }
    unsafe { windows_sys::Win32::Foundation::CloseHandle(snap) };
    out.sort_by_key(|(_, path)| {
        path.rsplit(['\\', '/'])
            .next()
            .unwrap_or(path)
            .to_ascii_lowercase()
    });
    out
}

