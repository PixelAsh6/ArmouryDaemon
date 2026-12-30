//! The console band's toolkit-free model: the launch state machine, the picker
//! state, the hint wording and the pure decisions. The egui shell
//! (`console_ui.rs`) renders from these; the gpui shell (Phase 4) will render
//! from the same things. The tests run unchanged against the model.
//!
//! The band's layout math and the input handling stay in the shell: the band's
//! geometry is what the shell draws, and the pad handling is the shell's event
//! loop. What a NEW shell needs is here.

use armoury_core::config::TrackedApp;
use armoury_core::protocol::{ArtListing, ArtPhoto, ArtSlot, Request, Response};
use eframe::egui;
use std::collections::HashMap;
use std::time::Duration;

/// The hints the band's bottom line shows, one per situation.
pub(crate) const PAD_HINT: &str =
    "A  open      B  close      X  add app      Y  remove      Down  menu      Left / Right  scroll";
pub(crate) const KEY_HINT: &str =
    "Arrows / WASD move · Enter open · Esc close · Delete remove · Down opens the menu";
pub(crate) const EMPTY_HINT: &str = "No apps yet — press X to add one";
pub(crate) const LAUNCHING_HINT: &str = "starting…";
/// The hint line of the ≡ menu.
pub(crate) const MENU_HINT: &str = "A  choose      B  back      Up / Down  move";
/// The hint line of the artwork picker.
pub(crate) const PICKER_HINT: &str =
    "A  take it      B  back      Left / Right  scroll      Up / Down  slot";

/// The ≡ menu: choose artwork, or drop the automatic pick.
pub(crate) const MENU_ENTRIES: [&str; 2] = ["Choose artwork…", "Use automatic again"];

/// How long a launch may stay unanswered before the band says it failed.
pub(crate) const LAUNCH_TIMEOUT: Duration = Duration::from_secs(8);

/// The band's launch state: nothing asked for, a launch in flight, or a failure to show.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Launch {
    Idle,
    Pending,
    Failed(String),
}

/// What the band is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum View {
    /// The tile strip.
    Band,
    /// The ≡ menu.
    Menu,
    /// The artwork picker.
    Picker,
}

/// The artwork picker: the photos of the focused app, one list per slot.
pub(crate) struct Picker {
    /// The slot the user is on.
    pub slot: ArtSlot,
    /// The photos of each slot, once the daemon has answered.
    pub lists: HashMap<ArtSlot, ArtListing>,
    /// The highlighted photo of each slot.
    pub sel: HashMap<ArtSlot, usize>,
    /// A page the console asked for and has not got yet (no repeat requests).
    pub asked: Option<(ArtSlot, u32)>,
    /// The app the picker is for: its name and its exe.
    pub target: (String, String),
    /// A photo is being saved.
    pub busy: bool,
    /// The last thing that happened.
    pub note: String,
    /// The last thing that happened went wrong.
    pub note_bad: bool,
}

impl Picker {
    /// The photos of the slot the user is on.
    pub(crate) fn items(&self) -> &[ArtPhoto] {
        self.lists
            .get(&self.slot)
            .map(|l| l.items.as_slice())
            .unwrap_or(&[])
    }

    /// The page the slot shows.
    pub(crate) fn page(&self, slot: ArtSlot) -> u32 {
        self.lists.get(&slot).map(|l| l.page).unwrap_or(0)
    }
}

/// Apply the daemon's answer to a launch request. True = the band closes (the game
/// started); false = it stays open and shows why the launch failed.
pub(crate) fn apply_launch_ack(state: &mut Launch, ok: bool, message: String) -> bool {
    if ok {
        *state = Launch::Idle;
        true
    } else {
        *state = Launch::Failed(message);
        false
    }
}

/// The hint line, its font size and its colour. A launch in flight and a failed launch
/// take the line over: the user has to see that the game did not start. The menu and the
/// picker have their own hints: they say what the keys do there.
pub(crate) fn hint_line(
    n: usize,
    pad: bool,
    launch: &Launch,
    view: View,
) -> (String, f32, egui::Color32) {
    match view {
        View::Menu => (MENU_HINT.to_string(), 14.0, egui::Color32::from_rgb(128, 134, 148)),
        View::Picker => (PICKER_HINT.to_string(), 14.0, egui::Color32::from_rgb(128, 134, 148)),
        View::Band => match launch {
            Launch::Failed(message) => (
                shorten(message, 140),
                16.0,
                egui::Color32::from_rgb(255, 138, 122),
            ),
            Launch::Pending => (
                LAUNCHING_HINT.to_string(),
                16.0,
                egui::Color32::from_rgb(128, 134, 148),
            ),
            Launch::Idle => {
                let (text, size) = if n == 0 {
                    (EMPTY_HINT, 18.0)
                } else if pad {
                    (PAD_HINT, 14.0)
                } else {
                    (KEY_HINT, 14.0)
                };
                (text.to_string(), size, egui::Color32::from_rgb(128, 134, 148))
            }
        },
    }
}

/// One message from the pipe reader thread to the drawing thread.
pub(crate) enum Ev {
    Response(Response),
    Eof,
}

/// Decoded cover art from the worker: the key plus RGBA pixels (`None` = nothing readable yet).
pub(crate) struct ArtMsg {
    pub key: String,
    pub image: Option<(Vec<u8>, u32, u32)>,
}

/// Extracted exe icon from the worker.
pub(crate) struct IconMsg {
    pub key: String,
    pub rgba: Vec<u8>,
    pub w: u32,
    pub h: u32,
}

/// Which request "remove" sends for an entry: a tracked app is only hidden from the band (the
/// daemon keeps tracking it), a console-only pin is unpinned for good.
pub(crate) fn remove_request(tracked: &[TrackedApp], exe: &str) -> Request {
    if is_tracked(tracked, exe) {
        Request::HideFromConsole { exe: exe.to_string() }
    } else {
        Request::RemoveConsoleApp { exe: exe.to_string() }
    }
}

/// Does the status's tracked list hold this exe, matched by base name like the band matches?
pub(crate) fn is_tracked(tracked: &[TrackedApp], exe: &str) -> bool {
    let base = basename_lower(exe);
    tracked.iter().any(|a| basename_lower(&a.exe) == base)
}

/// Lowercased file name of a path-ish string.
pub(crate) fn basename_lower(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_else(|| path.to_ascii_lowercase())
}

/// Trim long names for a tile, keeping the start readable.
pub(crate) fn short_name(name: &str, max: usize) -> String {
    let mut out: String = name.chars().take(max).collect();
    if name.chars().count() > max {
        out.push('…');
    }
    out
}

/// Trim a long message so it still fits the band.
pub(crate) fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() > max {
        let mut out: String = text.chars().take(max).collect();
        out.push('…');
        out
    } else {
        text.to_string()
    }
}

/// The monogram fallback: the first character, upper-cased.
pub(crate) fn first_char(name: &str) -> String {
    name.chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_default()
}

/// Step a wrap-around selection by `step` with `len` entries (0 = stay).
pub(crate) fn wrap(selected: usize, step: i32, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    (selected as i32 + step).rem_euclid(len as i32) as usize
}
