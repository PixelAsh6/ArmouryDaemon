//! The gpui UI (Phase 3): the same pipe client and model as the egui shell
//! (`ui.rs` + `ui_model.rs`), rendered with gpui. Selected with
//! `ARMOURY_UI_BACKEND=gpui` while the port runs its strangler phase.
//!
//! Window facts this shell relies on (all verified in the spike): a window
//! opens exactly at its requested client bounds (the OS frame extends ~8 px
//! past them per side, invisible); a window costs no frames while nothing
//! changes; windows are shown only after their first frame.
//!
//! Events: the pipe reader is a plain thread; its messages cross into the
//! foreground executor through a futures unbounded channel (a never-blocking
//! send), and a task on the dashboard entity applies them to the model and
//! wakes the window. The uptime row wakes once a second.

use crate::ui_gpui_input::TextField;
use crate::ui_model::*;
use armoury_core::config::TrackedApp;
use armoury_core::protocol::{read_msg, write_msg, Request, Response};
use armoury_core::status::PackStatus;
use eframe::egui::Rect as EguiRect;
use futures::channel::mpsc::{self};
use futures::StreamExt;
use gpui::{
    div, point, prelude::*, px, rgb, size, App as GpuiApp, Application, Bounds, Context, Entity,
    Pixels, SharedString, TitlebarOptions, Window, WindowBounds, WindowControlArea, WindowOptions,
};
use gpui_platform_windows::WindowsPlatform;
use interprocess::local_socket::{prelude::*, ConnectOptions, GenericNamespaced};
use std::io::{BufReader, Write};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub(crate) const BG: u32 = 0x15161a;
pub(crate) const SURFACE: u32 = 0x1d1f26;
pub(crate) const TEXT: u32 = 0xe8ecf4;
pub(crate) const MUTED: u32 = 0x8b90a0;
pub(crate) const ACCENT: u32 = 0xa76cff;
pub(crate) const GREEN: u32 = 0x34d399;
pub(crate) const AMBER: u32 = 0xfbbf24;
pub(crate) const BLUE: u32 = 0x60a5fa;
pub(crate) const RED: u32 = 0xf87171;

const APPLIED_MARKER: &str = "· applied";
const NOTE_MARKER: &str = "!";
const UPDATE_MARKER: &str = "↑";

/// The color the status line carries, mirroring `status_line`'s egui colors.
fn status_color(text: &str) -> u32 {
    if text.starts_with("Idle") {
        GREEN
    } else if text.starts_with("Triggered") {
        AMBER
    } else if text.starts_with("Cooling") {
        BLUE
    } else {
        MUTED
    }
}

/// What the dashboard's tasks receive: pipe messages and native-picker answers.
enum AppEvent {
    Pipe(Box<Response>),
    /// The daemon went away: the egui shell exits, and so does this one.
    PipeClosed,
    Picked(Picked),
    /// A background job (catalog fetch, pack download) put its result in the
    /// model: drain the follow-ups and redraw.
    Wake,
}

/// Everything the dashboard renders from, shared with the worker threads the
/// same way the egui shell shares its `Shared`.
pub(crate) struct Shell {
    pub(crate) shared: Arc<Mutex<Shared>>,
    /// Pipe writer: the dashboard's requests leave through here.
    out: Mutex<Box<dyn Write + Send>>,
    apps: AppSlot,
    apps_worker: AppListWorker,
    /// Native file-dialog results come back through here.
    pub(crate) pick_tx: Option<crossbeam_channel::Sender<Picked>>,
    /// Background jobs signal through here that their result is in the model.
    pub(crate) wake_tx: Mutex<Option<crossbeam_channel::Sender<()>>>,
    /// The packs window, weakly, so only one exists (the settings window owns it).
    pub(crate) packs: Mutex<Option<gpui::WeakEntity<crate::ui_gpui_packs::PacksView>>>,
}

impl Shell {
    /// Nudge the event loop: a background job put its result in the model.
    pub(crate) fn wake(&self) {
        if let Some(tx) = self.wake_tx.lock().unwrap().as_ref() {
            let _ = tx.send(());
        }
    }

    pub(crate) fn request(&self, req: &Request) {
        let mut out = self.out.lock().unwrap();
        if let Err(e) = write_msg(&mut *out, req) {
            log::warn!("failed to send request: {e}");
        }
    }
}

/// The dashboard's root view.
struct Dashboard {
    shell: Arc<Shell>,
    /// Search field for the running-app picker.
    search: Entity<TextField>,
    /// The dropdown a pack row has open: (pack id, setting key).
    open_dropdown: Option<(String, String)>,
    /// The settings window, weakly: it clears itself when the window goes.
    settings: Option<gpui::WeakEntity<crate::ui_gpui_settings::SettingsView>>,
}

impl Dashboard {
    fn request(&self, req: &Request) {
        self.shell.request(req);
    }

    /// A background catalog job finished: hand verified downloads to the
    /// daemon and start the next queued download, one at a time.
    fn drain_catalog_jobs(&mut self) {
        let ready: Vec<PendingInstall> = {
            let mut s = self.shell.shared.lock().unwrap();
            std::mem::take(&mut s.pending_installs)
        };
        for ready in &ready {
            log::info!(
                "installing catalog {} {} from {}",
                ready.entry.kind,
                ready.entry.id,
                ready.path.display()
            );
            self.request(&pending_install_request(ready));
        }
        let next = {
            let mut s = self.shell.shared.lock().unwrap();
            next_update_to_start(&mut s)
        };
        if let Some(entry) = next {
            log::info!("catalog: update all, next is {}", entry.id);
            let wake = self.shell.wake_tx.lock().unwrap().clone();
            download_pack(&self.shell.shared, &entry, &catalogue_url(), wake);
        }
    }

    /// Open the settings window: to the dashboard's left in the chain, sized
    /// from its own content. One at a time.
    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .settings
            .as_ref()
            .and_then(|w| w.upgrade())
            .is_some()
        {
            return;
        }
        self.shell.shared.lock().unwrap().settings_open = true;
        let dash = window.bounds();
        let scale = system_scale();
        let Some((left, top, right, bottom)) = work_area_physical_px() else {
            return;
        };
        let work = EguiRect {
            min: eframe::egui::pos2(left as f32, top as f32),
            max: eframe::egui::pos2(right as f32, bottom as f32),
        };
        // A first guess at the size, replaced by the measured one on the
        // window's first render.
        let guess_w = 360.0 * scale;
        let guess_h = 420.0 * scale;
        let pos = place_left_px_in(
            work,
            dash.left().to_f64() as f32,
            dash.bottom().to_f64() as f32,
            eframe::egui::vec2(guess_w, guess_h),
        );
        let bounds = Bounds {
            origin: point(px(pos.x), px(pos.y)),
            size: size(px(guess_w), px(guess_h)),
        };
        let shell = Arc::clone(&self.shell);
        let opening = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    appears_transparent: true,
                    title: Some("Settings".into()),
                    ..Default::default()
                }),
                focus: true,
                ..Default::default()
            },
            move |window, cx| cx.new(|cx| crate::ui_gpui_settings::SettingsView::new(shell, window, cx)),
        );
        cx.spawn(async move |this, cx| {
            let Ok(handle) = opening.await else {
                return;
            };
            let Ok(entity) = handle.entity(cx) else {
                return;
            };
            let _ = this.update(cx, |this, _| {
                this.settings = Some(entity.downgrade());
            });
        })
        .detach();
    }

    /// Apply one app event to the model. `wake` asks for a redraw.
    fn apply(&mut self, event: AppEvent, cx: &mut Context<Self>) {
        match event {
            AppEvent::Pipe(resp) => {
                let mut s = self.shell.shared.lock().unwrap();
                match *resp {
                    Response::HelloAck {
                        daemon_version,
                        status,
                    } => {
                        s.daemon_version = daemon_version;
                        s.status = Some(status);
                        s.connected = true;
                    }
                    Response::Status { status } => {
                        s.status = Some(status);
                        s.connected = true;
                    }
                    Response::Focus => {
                        // The raise path: the daemon already called
                        // AllowSetForegroundWindow for this process. gpui's
                        // activate goes through the window; wired in the
                        // parity pass with the topmost-pulse fallback.
                        log::info!("focus requested by daemon");
                    }
                    Response::PackOp { ok, message } => {
                        s.last_pack_op = Some((ok, message));
                        s.module_versions_requested = true;
                        if !s.catalog_installing.is_empty() {
                            s.catalog_installing.remove(0);
                        }
                    }
                    Response::ConsoleOp { ok, message } => {
                        s.last_console_op = Some((ok, message));
                    }
                }
                drop(s);
                cx.notify();
            }
            AppEvent::PipeClosed => {
                log::info!("daemon went away — exiting");
                std::process::exit(0);
            }
            AppEvent::Wake => self.drain_catalog_jobs(),
            AppEvent::Picked(picked) => match picked {
                Picked::TrackedApp(path) => {
                    let name = path
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.display().to_string());
                    let exe = path.display().to_string();
                    log::info!("picked {exe}");
                    // track by exe name (the user's rule), not the window title
                    self.request(&Request::AddTrackedApp { name, exe });
                }
                Picked::PackJson(path) => {
                    log::info!("pack picked: {}", path.display());
                    let outcome = consent_for(path);
                    let mut s = self.shell.shared.lock().unwrap();
                    match outcome {
                        Ok(consent) => s.consent = Some(consent),
                        Err(e) => s.last_pack_op = Some((false, e)),
                    }
                    drop(s);
                    cx.notify();
                }
            },
        }
    }

    /// One row of the dashboard's status table.
    fn row_label(key: &str, value: String) -> impl IntoElement {
        div()
            .flex()
            .flex_row()
            .justify_between()
            .child(
                div()
                    .text_size(px(15.0))
                    .text_color(rgb(MUTED))
                    .child(key.to_string()),
            )
            .child(div().text_size(px(15.0)).child(value))
    }
}

impl Render for Dashboard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (status_text, color, rows, tracked, running, packs, paused, console_open, outdated) = {
            let s = self.shell.shared.lock().unwrap();
            let (status_text, _egui_color) = status_line(s.status.as_ref());
            let text = status_text.clone();
            let text_color = status_color(&status_text);
            let version_text = if s.connected {
                format!("v{}", s.daemon_version)
            } else {
                "offline".to_string()
            };
            let uptime = s
                .status
                .as_ref()
                .map(|st| fmt_uptime(st.uptime_secs))
                .unwrap_or_else(|| "-".to_string());
            let rows = vec![
                ("daemon".to_string(), version_text),
                ("uptime".to_string(), uptime),
                ("cooldown".to_string(), cooldown_row(s.status.as_ref())),
                (
                    "packs".to_string(),
                    format!("{}", s.status.as_ref().map_or(0, |st| st.packs.len())),
                ),
            ];
            let tracked = s
                .status
                .as_ref()
                .map(|st| st.tracked_apps.clone())
                .unwrap_or_default();
            let running = s
                .status
                .as_ref()
                .map(|st| st.tracked_apps_running.clone())
                .unwrap_or_default();
            let packs = s
                .status
                .as_ref()
                .map(|st| st.packs.clone())
                .unwrap_or_default();
            let paused = s.status.as_ref().is_some_and(|st| st.paused);
            let console_open = s
                .status
                .as_ref()
                .map(|st| st.console_open.clone())
                .unwrap_or_default();
            let outdated = outdated_packs(&s.catalog, &packs);
            (
                text, text_color, rows, tracked, running, packs, paused, console_open,
                outdated,
            )
        };

        let query = self
            .search
            .read(cx)
            .content
            .trim()
            .to_ascii_lowercase();
        let picker_open = !query.is_empty();
        // the walk runs only while the picker can show results
        self.shell.apps_worker.set_demand(picker_open);
        let list_ready = read_apps(&self.shell.apps).is_some();

        div()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .size_full()
            .overflow_hidden()
            // ---- title bar: drag region, refresh, close ----
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(8.0))
                    .pt(px(6.0))
                    .pb(px(2.0))
                    .window_control_area(WindowControlArea::Drag)
                    .child(div().text_size(px(17.0)).child("ArmouryDaemon"))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_1()
                            .child(
                                div()
                                    .id("open-settings")
                                    .text_size(px(14.0))
                                    .px(px(8.0))
                                    .text_color(rgb(MUTED))
                                    .hover(|s| s.text_color(rgb(TEXT)))
                                    .on_click(cx.listener(|this, _ev, window, cx| {
                                        this.open_settings(window, cx);
                                    }))
                                    .child("Settings"),
                            )
                            .child(
                                div()
                                    .window_control_area(WindowControlArea::Close)
                                    .text_size(px(14.0))
                                    .px(px(8.0))
                                    .text_color(rgb(MUTED))
                                    .child("✕"),
                            ),
                    ),
            )
            // ---- status line + rows ----
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px(px(8.0))
                    .py(px(4.0))
                    .child(
                        div()
                            .text_size(px(17.0))
                            .text_color(rgb(color))
                            .child(status_text.clone()),
                    )
                    .when(paused, |el| {
                        el.child(
                            div()
                                .text_size(px(15.0))
                                .text_color(rgb(AMBER))
                                .child("All packs are paused"),
                        )
                    })
                    .children(
                        rows.iter()
                            .map(|(key, value)| Self::row_label(key, value.clone())),
                    ),
            )
            // ---- tracked apps ----
            .child(section_header("Tracked apps"))
            .children(tracked.iter().map(|app: &TrackedApp| {
                let running =
                    running.iter().any(|name| name.eq_ignore_ascii_case(&app.name));
                let exe = app.exe.clone();
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(8.0))
                    .py(px(1.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(8.0))
                                    .h(px(8.0))
                                    .rounded(px(4.0))
                                    .bg(rgb(if running { GREEN } else { MUTED })),
                            )
                            .child(div().text_size(px(15.0)).child(app.name.clone())),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("rm-{exe}")))
                            .text_size(px(14.0))
                            .text_color(rgb(MUTED))
                            .on_click(cx.listener(move |this, _ev, _window, _cx| {
                                this.request(&Request::RemoveTrackedApp {
                                    exe: exe.clone(),
                                });
                            }))
                            .child("remove"),
                    )
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .px(px(8.0))
                    .pb(px(4.0))
                    // The editable search field (the gpui input example,
                    // ported); the filter above reads its entity.
                    .child(self.search.clone())
                    .child(
                        div()
                            .id("browse-app")
                            .px(px(8.0))
                            .py(px(4.0))
                            .bg(rgb(SURFACE))
                            .rounded(px(4.0))
                            .text_size(px(15.0))
                            .on_click(cx.listener(|this, _ev, _window, _cx| {
                                if let Some(tx) = this.shell.pick_tx.clone() {
                                    spawn_picker(tx, PickerKind::TrackedApp);
                                }
                            }))
                            .child("Browse…"),
                    ),
            )
            .children(if picker_open {
                let apps = read_apps(&self.shell.apps);
                let list: &[(String, String)] = match &apps {
                    Some(list) => list.as_slice(),
                    None => &[],
                };
                let total = list.len();
                let matches: Vec<(String, String)> = list
                    .iter()
                    .filter(|(_, exe)| !tracked.iter().any(|a| a.exe.eq_ignore_ascii_case(exe)))
                    .filter(|(_, exe)| file_name(exe).to_lowercase().contains(&query))
                    .map(|(_title, exe)| (file_name(exe), exe.clone()))
                    .take(APP_MATCH_ROWS)
                    .collect();
                let mut items: Vec<gpui::AnyElement> = Vec::new();
                if matches.is_empty() {
                    items.push(
                        div()
                            .px(px(8.0))
                            .text_size(px(14.0))
                            .text_color(rgb(MUTED))
                            .child(no_match_message(list_ready))
                            .into_any_element(),
                    );
                }
                for (name, exe) in matches.iter() {
                    let add_id = format!("add-{exe}");
                    let name_owned = name.clone();
                    let exe_owned = exe.clone();
                    let name_for_child = name_owned.clone();
                    items.push(
                        div()
                            .id(add_id)
                            .px(px(8.0))
                            .py(px(2.0))
                            .text_size(px(15.0))
                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                this.request(&Request::AddTrackedApp {
                                    name: name_owned.clone(),
                                    exe: exe_owned.clone(),
                                });
                                this.search.update(cx, |field, cx| field.clear(cx));
                            }))
                            .child(name_for_child)
                            .into_any_element(),
                    );
                }
                if let Some(note) = more_matches_note(total, matches.len()) {
                    items.push(
                        div()
                            .px(px(8.0))
                            .text_size(px(13.0))
                            .text_color(rgb(MUTED))
                            .child(note)
                            .into_any_element(),
                    );
                }
                items
            } else {
                Vec::new()
            })
            // ---- packs ----
            .child(section_header("Packs"))
            .child(self.render_packs(cx, &packs, &console_open, &outdated))
    }
}

impl Dashboard {
    /// The packs section: the console policy row, then one row per pack.
    fn render_packs(
        &self,
        cx: &mut Context<Self>,
        packs: &[PackStatus],
        console_open: &str,
        outdated: &[(String, String, String)],
    ) -> impl IntoElement {
        let mut col = div().flex().flex_col().gap_1().px(px(8.0)).pb(px(8.0));

        // The console launcher row: its policy dropdown (the checkbox reads
        // `never` vs anything else, exactly like the egui shell's checkbox).
        let on = console_open != "never";
        let next_mode = if on { "never" } else { "pad" }.to_string();
        col = col.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id("console-open")
                        .text_size(px(15.0))
                        .px(px(4.0))
                        .on_click(cx.listener(|this, _ev, _window, _cx| {
                            this.request(&Request::ShowConsole);
                        }))
                        .child("‹"),
                )
                .child(
                    div()
                        .id("console-toggle")
                        .text_size(px(15.0))
                        .on_click(cx.listener(move |this, _ev, _window, _cx| {
                            this.request(&Request::SetConsoleOpen { mode: next_mode.clone() });
                        }))
                        .child(checkbox_glyph(on)),
                )
                .child(div().text_size(px(15.0)).child(CONSOLE_FEATURE)),
        );

        if packs.is_empty() {
            col = col.child(
                div()
                    .text_size(px(14.0))
                    .text_color(rgb(MUTED))
                    .child(NO_PACKS_HINT),
            );
        }

        for pack in sorted_packs(packs) {
            col = col.child(self.pack_row(cx, pack, outdated));
        }
        col
    }

    /// One pack row: enable, name, markers, and its first enum dropdown.
    fn pack_row(
        &self,
        cx: &mut Context<Self>,
        pack: &PackStatus,
        outdated: &[(String, String, String)],
    ) -> impl IntoElement {
        let setting = pack.settings.iter().find(|s| s.kind == "enum");
        let dropdown_open = self
            .open_dropdown
            .as_ref()
            .is_some_and(|(id, key)| {
                id == &pack.id && setting.as_ref().is_some_and(|s| s.key == *key)
            });

        let enabled = pack.enabled;
        let toggle_id = pack.id.clone();
        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .py(px(1.0))
            .child(
                div()
                    .id(format!("pack-en-{}", pack.id))
                    .text_size(px(15.0))
                    .px(px(4.0))
                    .on_click(cx.listener(move |this, _ev, _window, _cx| {
                        this.request(&Request::SetPackEnabled {
                            id: toggle_id.clone(),
                            enabled: !enabled,
                        });
                    }))
                    .child(checkbox_glyph(pack.enabled)),
            )
            .child(div().text_size(px(15.0)).child(pack.name.clone()));

        if pack.applied {
            row = row.child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(GREEN))
                    .child(APPLIED_MARKER),
            );
        }
        if outdated.iter().any(|(id, _, _)| *id == pack.id) {
            row = row.child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(BLUE))
                    .child(UPDATE_MARKER),
            );
        }
        if pack.note.is_some() {
            // the note's full sentence rides a hover in the egui shell; the gpui
            // hover lands in the parity pass, the marker speaks meanwhile
            row = row.child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(AMBER))
                    .child(NOTE_MARKER),
            );
        }

        if let Some(setting) = setting {
            let current_value = setting.value.clone().unwrap_or_default();
            let current = current_value.clone();
            let key = setting.key.clone();
            let key_for_toggle = key.clone();
            let pack_id = pack.id.clone();
            let open_now = dropdown_open;
            row = row.child(
                div()
                    .id(format!("pack-dd-{}", pack.id))
                    .min_w(px(130.0))
                    .px(px(6.0))
                    .py(px(2.0))
                    .bg(rgb(SURFACE))
                    .rounded(px(4.0))
                    .text_size(px(14.0))
                    .on_click(cx.listener(move |this, _ev, _window, _cx| {
                        this.open_dropdown = if open_now {
                            None
                        } else {
                            Some((pack_id.clone(), key_for_toggle.clone()))
                        };
                    }))
                    .child(current_value),
            );
            if dropdown_open {
                let values = setting.values.clone();
                let chosen = current.clone();
                for value in values {
                    let value_for_child = value.clone();
                    let pack_id = pack.id.clone();
                    let key = key.clone();
                    let is_current = value == chosen;
                    let value_id = format!("pack-val-{}-{value}", pack.id);
                    row = row.child(
                        div()
                            .id(value_id)
                            .min_w(px(130.0))
                            .px(px(6.0))
                            .py(px(2.0))
                            .bg(rgb(SURFACE))
                            .text_size(px(14.0))
                            .text_color(rgb(if is_current { ACCENT } else { TEXT }))
                            .on_click(cx.listener(move |this, _ev, _window, _cx| {
                                this.request(&Request::SetPackValue {
                                    id: pack_id.clone(),
                                    key: key.clone(),
                                    value: value.clone(),
                                });
                                this.open_dropdown = None;
                            }))
                            .child(value_for_child),
                    );
                }
            }
        }
        row
    }
}

/// The tiny section heading.
fn section_header(label: &str) -> impl IntoElement {
    div()
        .px(px(8.0))
        .pt(px(6.0))
        .pb(px(2.0))
        .text_size(px(15.0))
        .child(label.to_string())
}

/// A checkbox glyph: the same on/off square the egui checkbox draws, as text.
fn checkbox_glyph(on: bool) -> &'static str {
    if on { "☑" } else { "☐" }
}

/// Run the native picker on a worker thread (the dialog runs its own modal loop).
pub(crate) fn spawn_picker(tx: crossbeam_channel::Sender<Picked>, kind: PickerKind) {
    thread::spawn(move || match pick_dialog(&kind) {
        Some(path) => {
            let _ = tx.send(match kind {
                PickerKind::TrackedApp => Picked::TrackedApp(path),
                PickerKind::PackJson => Picked::PackJson(path),
            });
        }
        None => log::info!("file picker cancelled"),
    });
}

/// Which native dialog to open. Named apart from the model's `Picker` (the
/// artwork picker state), which the glob import puts in scope here.
#[allow(dead_code, reason = "PackJson arrives with the packs window in gpui")]
pub(crate) enum PickerKind {
    TrackedApp,
    PackJson,
}

fn pick_dialog(kind: &PickerKind) -> Option<PathBuf> {
    match kind {
        PickerKind::TrackedApp => {
            crate::pick::open_dialog("Pick an application to track", "Applications", "*.exe")
        }
        PickerKind::PackJson => crate::pick::open_dialog(
            "Pick a pack.json to install",
            "ArmouryDaemon packs",
            "pack.json",
        ),
    }
}

/// Work-area rectangle in physical pixels, as an egui rect (the model's chain
/// math takes that shape for now).
fn work_area() -> Option<EguiRect> {
    work_area_physical_px().map(|(l, t, r, b)| {
        EguiRect::from_min_max(
            eframe::egui::pos2(l as f32, t as f32),
            eframe::egui::pos2(r as f32, b as f32),
        )
    })
}

/// The dashboard's bounds: bottom-right of the primary work area, flush above
/// the tray, exactly like the egui shell's `initial_geometry`.
fn dashboard_bounds() -> Bounds<Pixels> {
    const EST_WIDTH: f32 = MIN_WINDOW_WIDTH;
    const EST_HEIGHT: f32 = 218.0;
    let (right, bottom) = work_area()
        .map(|w| (w.right(), w.bottom()))
        .unwrap_or((1920.0, 1032.0));
    Bounds {
        origin: point(
            px((right - EST_WIDTH + UI_MARGIN).round()),
            px((bottom - EST_HEIGHT + UI_MARGIN).round()),
        ),
        size: size(px(EST_WIDTH), px(EST_HEIGHT)),
    }
}

pub fn run() {
    if let Err(e) = armoury_core::logging::init("ui") {
        eprintln!("logging init failed: {e}");
    }
    log::info!("gpui ui starting (v{})", armoury_core::VERSION);

    // ---- connect to the daemon (retry briefly: the daemon just spawned us) ----
    let pipe_name = armoury_core::pipe_name();
    let mut stream = None;
    for attempt in 0..50 {
        let Ok(name) = pipe_name.as_str().to_ns_name::<GenericNamespaced>() else {
            break;
        };
        match ConnectOptions::new().name(name).connect_sync() {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(e) => {
                if attempt == 49 {
                    log::error!("could not connect to daemon: {e}");
                    std::process::exit(1);
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
    let Some(stream) = stream else {
        log::error!("invalid pipe name");
        std::process::exit(1);
    };
    let (recv_half, mut send_half) = stream.split();
    if let Err(e) = write_msg(&mut send_half, &Request::UiHello { pid: std::process::id() }) {
        log::error!("hello failed: {e}");
        std::process::exit(1);
    }
    log::info!("connected to daemon");

    let (pipe_tx, pipe_rx) = crossbeam_channel::unbounded::<AppEvent>();
    thread::spawn(move || {
        let mut reader = BufReader::new(recv_half);
        let mut line = String::new();
        loop {
            match read_msg::<_, Response>(&mut reader, &mut line) {
                Ok(Some(resp)) => {
                    if pipe_tx.send(AppEvent::Pipe(Box::new(resp))).is_err() {
                        break;
                    }
                }
                Ok(None) => {
                    let _ = pipe_tx.send(AppEvent::PipeClosed);
                    break;
                }
                Err(e) => {
                    log::warn!("pipe read error: {e}");
                    let _ = pipe_tx.send(AppEvent::PipeClosed);
                    break;
                }
            }
        }
    });

    let apps: AppSlot = Arc::new(Mutex::new(None));
    let apps_worker = AppListWorker::start(&apps);
    let (pick_tx, pick_rx) = crossbeam_channel::unbounded::<Picked>();
    let shell = Arc::new(Shell {
        shared: Arc::new(Mutex::new(Shared {
            outbox: None,
            pick_tx: Some(pick_tx.clone()),
            module_versions_requested: true,
            ..Default::default()
        })),
        out: Mutex::new(Box::new(send_half) as Box<dyn Write + Send>),
        apps,
        apps_worker,
        pick_tx: Some(pick_tx.clone()),
        wake_tx: Mutex::new(None),
        packs: Mutex::new(None),
    });

    // Reader thread and picker results cross into the foreground executor
    // through a never-blocking channel.
    let (event_tx, event_rx) = mpsc::unbounded::<AppEvent>();
    {
        let forward = event_tx.clone();
        thread::spawn(move || {
            while let Ok(ev) = pipe_rx.recv() {
                if forward.unbounded_send(ev).is_err() {
                    break;
                }
            }
        });
    }
    {
        let forward = event_tx.clone();
        thread::spawn(move || {
            while let Ok(picked) = pick_rx.recv() {
                if forward.unbounded_send(AppEvent::Picked(picked)).is_err() {
                    break;
                }
            }
        });
    }
    {
        let forward = event_tx;
        let (wake_tx, wake_rx) = crossbeam_channel::unbounded::<()>();
        *shell.wake_tx.lock().unwrap() = Some(wake_tx);
        thread::spawn(move || {
            for () in wake_rx.iter() {
                if forward.unbounded_send(AppEvent::Wake).is_err() {
                    break;
                }
            }
        });
    }

    let platform = WindowsPlatform::new(false).expect("windows platform");
    Application::with_platform(Rc::new(platform)).run(move |cx: &mut GpuiApp| {
        crate::ui_gpui_input::bind_text_keys(cx);
        let bounds = dashboard_bounds();
        let shell = Arc::clone(&shell);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    appears_transparent: true,
                    title: Some("ArmouryDaemon".into()),
                    ..Default::default()
                }),
                focus: true,
                ..Default::default()
            },
            move |_, cx| {
                cx.new(|cx| {
                    // The picker's search field: an editable entity; the
                    // dashboard observes it so the filter tracks typing.
                    let search = cx.new(|cx| TextField::new("search apps", "", cx));
                    cx.observe(&search, |_, _, cx| cx.notify()).detach();
                    let dashboard = Dashboard {
                        shell,
                        search,
                        open_dropdown: None,
                        settings: None,
                    };
                    // Drain the events on the entity: each one applies to the
                    // model and wakes the window.
                    let mut events = event_rx;
                    cx.spawn(async move |this, cx| {
                        while let Some(event) = events.next().await {
                            let wake = this.update(cx, |dashboard: &mut Dashboard, cx: &mut Context<Dashboard>| {
                                dashboard.apply(event, cx);
                            });
                            if wake.is_err() {
                                break; // the dashboard is gone
                            }
                        }
                    })
                    .detach();
                    // The uptime row beats once a second while the window lives.
                    cx.spawn(async move |this, cx| loop {
                        cx.background_executor()
                            .timer(Duration::from_secs(1))
                            .await;
                        if this.update(cx, |_, cx| cx.notify()).is_err() {
                            break;
                        }
                    })
                    .detach();
                    dashboard
                })
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
