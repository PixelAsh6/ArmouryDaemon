//! The gpui Settings window (Phase 3): the same surface the egui shell's
//! `settings_ui` renders, on the shared model. Sections: timing (cooldown,
//! idle failsafe), the daemon (version, self-update, diagnostics), packs
//! (installed list, remove, folder), logs and config. The hotkey editor and
//! the install-packs launcher join when their windows land.
//!
//! Sizing: egui needed width probes; gpui measures text directly, so the
//! window size is computed from shaped text each render and applied through
//! `Window::resize` when it changes. The chain places the window to the
//! dashboard's left with the same 5 px gap, at open time.

use crate::ui_gpui::{Shell, ACCENT, AMBER, BG, BLUE, GREEN, MUTED, RED, SURFACE, TEXT};
use crate::ui_gpui_input::TextField;
use crate::ui_model::*;
use armoury_core::protocol::Request;
use gpui::{
    div, prelude::*, px, rgb, App, Context, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, SharedString, Window,
};
use std::sync::Arc;

const LINE: f32 = 22.0;
const SMALL_LINE: f32 = 16.0;
const BODY: f32 = 15.0;
const SMALL: f32 = 12.0;
const FIELD_W: f32 = 60.0;
const PAD: f32 = 12.0;

/// What the settings window tells its opener.
enum SettingsEvent {
    Closed,
}

impl EventEmitter<SettingsEvent> for SettingsView {}

/// The settings window's root view.
pub(crate) struct SettingsView {
    shell: Arc<Shell>,
    cooldown: Entity<TextField>,
    failsafe_min: Entity<TextField>,
    fs_enabled: bool,
    focus: FocusHandle,
    /// The size last asked of the window, so resize is not called every frame.
    applied: Option<(f32, f32)>,
}

/// Canonical text for the cooldown box: the clamped value on success, the old
/// status value on a bad parse. Sends `SetCooldown` when the parse worked.
fn commit_cooldown(shell: &Shell, text: &str) -> String {
    match text.trim().parse::<u64>() {
        Ok(v) => {
            let v = v.clamp(5, 3600);
            shell.request(&Request::SetCooldown { seconds: v });
            v.to_string()
        }
        Err(_) => shell
            .shared
            .lock()
            .unwrap()
            .status
            .as_ref()
            .map(|st| st.cooldown_seconds)
            .unwrap_or(60)
            .to_string(),
    }
}

/// Canonical text for the failsafe-minutes box; sends `SetIdleFailsafe` with
/// `enabled` when the parse worked.
fn commit_failsafe(shell: &Shell, enabled: bool, text: &str) -> String {
    match text.trim().parse::<u64>() {
        Ok(v) => {
            let v = v.clamp(1, 1440);
            shell.request(&Request::SetIdleFailsafe { enabled, minutes: v });
            v.to_string()
        }
        Err(_) => shell
            .shared
            .lock()
            .unwrap()
            .status
            .as_ref()
            .map(|st| st.idle_failsafe_minutes)
            .unwrap_or(180)
            .to_string(),
    }
}

/// Shaped-text width in logical pixels, for the size computation. Measured on
/// the window's text system: the shaping path that will draw the text.
fn text_w(window: &Window, text: &str, size: f32, bold: bool) -> f32 {
    let font = gpui::Font {
        weight: if bold {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        },
        ..Default::default()
    };
    let run = gpui::TextRun {
        len: text.len(),
        font,
        color: gpui::black().into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(text.into(), px(size), &[run], None)
        .width
        .to_f64() as f32
}

/// How many lines a wrapped small note takes at `wrap_w` logical pixels.
fn wrapped_lines(window: &Window, text: &str, wrap_w: f32) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    (text_w(window, text, SMALL, false) / wrap_w.max(1.0)).ceil().max(1.0)
}

impl SettingsView {
    pub(crate) fn new(shell: Arc<Shell>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (cooldown, fs_enabled, fs_minutes) = {
            let s = shell.shared.lock().unwrap();
            (
                s.status
                    .as_ref()
                    .map(|st| st.cooldown_seconds)
                    .unwrap_or(60),
                s.status
                    .as_ref()
                    .map(|st| st.idle_failsafe_enabled)
                    .unwrap_or(true),
                s.status
                    .as_ref()
                    .map(|st| st.idle_failsafe_minutes)
                    .unwrap_or(180),
            )
        };
        let cooldown_field = cx.new(|cx| TextField::new("seconds", &cooldown.to_string(), cx));
        let failsafe_field = cx.new(|cx| TextField::new("minutes", &fs_minutes.to_string(), cx));

        // Enter commits (the field's Commit action); leaving the field commits
        // too, like the egui box's lost-focus commit.
        let shell_for_cd = Arc::clone(&shell);
        cooldown_field.update(cx, |field, _| {
            field.on_commit = Some(Box::new(move |text, _window, _cx| {
                Some(commit_cooldown(&shell_for_cd, text))
            }));
        });
        let shell_for_fs = Arc::clone(&shell);
        failsafe_field.update(cx, |field, _| {
            field.on_commit = Some(Box::new(move |text, _window, _cx| {
                Some(commit_failsafe(&shell_for_fs, true, text))
            }));
        });

        let cd_handle = cooldown_field.read(cx).focus_handle(cx);
        cx.on_focus_out(&cd_handle, window, |this, _event, _window, cx| {
            let text = this.cooldown.read(cx).content.to_string();
            let new = commit_cooldown(&this.shell, &text);
            this.cooldown.update(cx, |field, cx| field.reset_text(&new, cx));
        })
        .detach();
        let fs_handle = failsafe_field.read(cx).focus_handle(cx);
        cx.on_focus_out(&fs_handle, window, |this, _event, _window, cx| {
            let text = this.failsafe_min.read(cx).content.to_string();
            let new = commit_failsafe(&this.shell, this.fs_enabled, &text);
            this.failsafe_min.update(cx, |field, cx| field.reset_text(&new, cx));
        })
        .detach();

        // Alt+F4 and friends go through the same close path as the button, so
        // the model always learns the window is gone.
        let shell_for_close = Arc::clone(&shell);
        window.on_window_should_close(cx, move |_window, _cx| {
            shell_for_close.shared.lock().unwrap().close_settings();
            true
        });

        Self {
            shell,
            cooldown: cooldown_field,
            failsafe_min: failsafe_field,
            fs_enabled,
            focus: cx.focus_handle(),
            applied: None,
        }
    }

    /// Open the Packs window: immediately to the left of this window in the
    /// chain, one at a time.
    fn open_packs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let already_open = self
            .shell
            .packs
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|w| w.upgrade())
            .is_some();
        if already_open {
            return;
        }
        let dash = window.bounds();
        let scale = system_scale();
        let Some((left, top, right, bottom)) = work_area_physical_px() else {
            return;
        };
        let work = eframe::egui::Rect {
            min: eframe::egui::pos2(left as f32, top as f32),
            max: eframe::egui::pos2(right as f32, bottom as f32),
        };
        let guess_w = INSTALL_PACKS_WIDTH * scale;
        let guess_h = INSTALL_PACKS_HEIGHT * scale;
        let pos = place_left_px_in(
            work,
            dash.left().to_f64() as f32,
            dash.bottom().to_f64() as f32,
            eframe::egui::vec2(guess_w, guess_h),
        );
        let bounds = gpui::Bounds {
            origin: gpui::point(gpui::px(pos.x), gpui::px(pos.y)),
            size: gpui::size(gpui::px(guess_w), gpui::px(guess_h)),
        };
        let shell = Arc::clone(&self.shell);
        let opening = cx.open_window(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                titlebar: Some(gpui::TitlebarOptions {
                    appears_transparent: true,
                    title: Some("Packs".into()),
                    ..Default::default()
                }),
                focus: true,
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| crate::ui_gpui_packs::PacksView::new(shell, window, cx))
            },
        );
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let Ok(handle) = opening.await else {
                return;
            };
            let Ok(entity) = handle.entity(cx) else {
                return;
            };
            if let Some(settings) = weak.upgrade() {
                settings.update(cx, |settings, _| {
                    *settings.shell.packs.lock().unwrap() = Some(entity.downgrade());
                });
            }
        })
        .detach();
    }

    /// The checkbox's commit: the toggle plus the minutes currently in the box.
    fn set_failsafe(&mut self, cx: &mut Context<Self>) {
        let text = self.failsafe_min.read(cx).content.to_string();
        let minutes = text
            .trim()
            .parse::<u64>()
            .map(|v| v.clamp(1, 1440))
            .unwrap_or(180);
        self.shell
            .request(&Request::SetIdleFailsafe {
                enabled: self.fs_enabled,
                minutes,
            });
        cx.notify();
    }

    /// The window size the current content needs, in logical pixels, plus the
    /// wrapped notes (text, color, lines) the body renders.
    fn desired_size(&self, window: &Window) -> (f32, f32, Vec<(String, u32, f32)>) {
        let (packs, last_op, catalog, catalog_checking) = {
            let s = self.shell.shared.lock().unwrap();
            (
                s.status
                    .as_ref()
                    .map(|st| st.packs.clone())
                    .unwrap_or_default(),
                s.last_pack_op.clone(),
                s.catalog.clone(),
                s.catalog_checking,
            )
        };
        let (version, available, update_message, diagnostics) = {
            let s = self.shell.shared.lock().unwrap();
            (
                s.daemon_version.clone(),
                s.status
                    .as_ref()
                    .and_then(|st| st.update_available.clone()),
                s.status
                    .as_ref()
                    .map(|st| st.update_message.clone())
                    .unwrap_or_default(),
                s.diagnostics.clone(),
            )
        };
        // ---- width: the widest row, never the sum ----
        let title_row = text_w(window, "Settings", 16.0, true) + 8.0 + 24.0;
        let cooldown_row = text_w(window, "Cooldown", BODY, false)
            + 8.0
            + FIELD_W
            + 8.0
            + text_w(window, "s", BODY, false);
        let fs_rows = (text_w(window, "Idle failsafe", BODY, false) + 8.0 + 20.0)
            .max(
                text_w(window, "Leave idle after", BODY, false)
                    + 8.0
                    + FIELD_W
                    + 8.0
                    + text_w(window, "min", BODY, false),
            );
        let mut daemon_row = text_w(window, &format!("v{version}"), BODY, false)
            + 8.0
            + text_w(window, "Check for updates", BODY, false)
            + 20.0;
        if available.is_some() {
            daemon_row += text_w(window, "Update", BODY, false) + 24.0;
        }
        let diag_row = text_w(window, "Save diagnostics", BODY, false) + 20.0;
        let console_row = text_w(window, CONSOLE_FEATURE, BODY, false)
            + 10.0
            + text_w(window, "not installed", SMALL, false)
            + 10.0
            + text_w(window, "-", BODY, false);
        let pack_row_w = packs
            .iter()
            .map(|p| {
                text_w(window, &p.name, BODY, false)
                    + 10.0
                    + text_w(window, &format!("v{}", p.version), SMALL, false)
                    + 10.0
                    + text_w(window, "Remove", BODY, false)
                    + 20.0
            })
            .fold(console_row, f32::max);
        let folders_row = text_w(window, "Reveal logs", BODY, false)
            + 20.0
            + 8.0
            + text_w(window, "Open config folder", BODY, false)
            + 20.0;
        let w = title_row
            .max(cooldown_row)
            .max(fs_rows)
            .max(daemon_row)
            .max(diag_row)
            .max(pack_row_w)
            .max(folders_row)
            .max(MIN_SETTINGS_WIDTH)
            + PAD * 2.0;

        // ---- notes: (text, color, lines) ----
        let wrap = w - PAD * 2.0;
        let mut notes: Vec<(String, u32, f32)> = Vec::new();
        if let Some(new) = &available {
            notes.push((format!("v{new} is available"), BLUE, 1.0));
        }
        if !update_message.is_empty() {
            let lines = wrapped_lines(window, &update_message, wrap);
            notes.push((update_message.clone(), MUTED, lines));
        }
        if let Some(line) = &diagnostics {
            let lines = wrapped_lines(window, line, wrap);
            notes.push((line.clone(), MUTED, lines));
        }
        if let Some((ok, message)) = &last_op {
            let lines = wrapped_lines(window, message, wrap);
            notes.push((message.clone(), if *ok { GREEN } else { RED }, lines));
        }
        if catalog_checking {
            notes.push(("Checking the packs...".into(), MUTED, 1.0));
        } else if let Some(catalog) = &catalog {
            let summary = catalog_check_summary(catalog, &packs);
            let lines = wrapped_lines(window, &summary, wrap);
            let color = if catalog.is_ok() { MUTED } else { RED };
            notes.push((summary, color, lines));
        }

        // ---- height: every row summed ----
        let mut h = PAD * 2.0;
        h += LINE + 8.0; // title bar + gap
        h += LINE; // cooldown row
        h += LINE; // failsafe checkbox row
        h += LINE; // failsafe minutes row
        h += 14.0 + LINE + 8.0; // Daemon header + version row
        h += LINE + 8.0; // diagnostics button row
        h += 14.0 + LINE + 8.0; // Packs header (with count)
        h += LINE * (1.0 + packs.len() as f32); // console row + one per pack
        h += LINE + 8.0; // folder buttons row
        h += SMALL_LINE * notes.iter().map(|(_, _, lines)| *lines).sum::<f32>();
        h += 8.0 + LINE; // logs row

        (w, h, notes)
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (w, h, notes) = self.desired_size(window);
        let scale = system_scale();
        let want = (w * scale, h * scale);
        if self.applied != Some(want) {
            window.resize(gpui::size(px(want.0), px(want.1)));
            self.applied = Some(want);
        }

        let (packs, available) = {
            let s = self.shell.shared.lock().unwrap();
            (
                s.status
                    .as_ref()
                    .map(|st| st.packs.clone())
                    .unwrap_or_default(),
                s.status.as_ref().and_then(|st| st.update_available.clone()),
            )
        };
        let (version, console_version) = {
            let s = self.shell.shared.lock().unwrap();
            (s.daemon_version.clone(), s.helper_versions.get("console").cloned())
        };

        div()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .size_full()
            .overflow_hidden()
            // ---- title bar ----
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .window_control_area(gpui::WindowControlArea::Drag)
                    .px(px(PAD))
                    .pt(px(6.0))
                    .pb(px(4.0))
                    .child(div().text_size(px(16.0)).child("Settings"))
                    .child(
                        div()
                            .id("settings-close")
                            .text_size(px(14.0))
                            .px(px(8.0))
                            .text_color(rgb(MUTED))
                            .hover(|s| s.text_color(rgb(TEXT)))
                            .on_click(cx.listener(|this, _ev, window, cx| {
                                this.shell.shared.lock().unwrap().close_settings();
                                cx.emit(SettingsEvent::Closed);
                                window.remove_window();
                            }))
                            .child("\u{2715}"),
                    ),
            )
            // ---- body ----
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px(px(PAD))
                    .pb(px(PAD))
                    // timing
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(div().text_size(px(BODY)).child("Cooldown"))
                            .child(div().w(px(FIELD_W)).child(self.cooldown.clone()))
                            .child(div().text_size(px(BODY)).child("s")),
                    )
                    .child(
                        div()
                            .id("fs-toggle")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.fs_enabled = !this.fs_enabled;
                                this.set_failsafe(cx);
                            }))
                            .child(
                                div()
                                    .text_size(px(BODY))
                                    .text_color(rgb(if self.fs_enabled { GREEN } else { MUTED }))
                                    .child(if self.fs_enabled { "\u{2611}" } else { "\u{2610}" }),
                            )
                            .child(div().text_size(px(BODY)).child("Idle failsafe")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(div().text_size(px(BODY)).child("Leave idle after"))
                            .child(div().w(px(FIELD_W)).child(self.failsafe_min.clone()))
                            .child(div().text_size(px(BODY)).child("min")),
                    )
                    // daemon
                    .child(section_label("Daemon"))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(div().text_size(px(BODY)).child(format!("v{version}")))
                            .child(button("check-update", "Check for updates", cx, |this, _w, _cx| {
                                this.shell.request(&Request::CheckSelfUpdate);
                            }))
                            .children(available.clone().map(|_| {
                                button("install-update", "Update", cx, |this, _w, _cx| {
                                    this.shell.request(&Request::InstallSelfUpdate);
                                })
                            })),
                    )
                    .child(button("save-diagnostics", "Save diagnostics", cx, |this, _w, _cx| {
                        let scale = system_scale();
                        let layout = format!(
                            "backend: gpui\nscale_factor: {scale:.3}\nwork_area_px: {:?}",
                            work_area_physical_px()
                        );
                        let status = this.shell.shared.lock().unwrap().status.clone();
                        let dir = armoury_core::config::config_dir().join("diagnostics");
                        let line = match crate::diagnostics::write(&dir, status.as_ref(), &layout) {
                            Ok(path) => format!("written to {}", path.display()),
                            Err(e) => e,
                        };
                        log::info!("diagnostics: {line}");
                        this.shell.shared.lock().unwrap().diagnostics = Some(line);
                    }))
                    // packs
                    .child(section_label(&format!("Packs ({})", packs.len() + 1)))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .child(div().text_size(px(BODY)).child(CONSOLE_FEATURE))
                            .child(
                                div()
                                    .text_size(px(SMALL))
                                    .text_color(rgb(MUTED))
                                    .child(match &console_version {
                                        Some(v) => format!("v{v}"),
                                        None => "not installed".into(),
                                    }),
                            )
                            .child(div().text_size(px(BODY)).child("-")),
                    )
                    .children(sorted_packs(&packs).into_iter().map(|pack| {
                        let id = pack.id.clone();
                        div()
                            .id(SharedString::from(format!("pack-remove-{}", pack.id)))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .child(div().text_size(px(BODY)).child(pack.name.clone()))
                            .child(
                                div()
                                    .text_size(px(SMALL))
                                    .text_color(rgb(MUTED))
                                    .child(if pack.version.is_empty() {
                                        String::new()
                                    } else {
                                        format!("v{}", pack.version)
                                    }),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("pack-rm-btn-{}", pack.id)))
                                    .text_size(px(BODY))
                                    .text_color(rgb(MUTED))
                                    .hover(|s| s.text_color(rgb(RED)))
                                    .child("Remove"),
                            )
                            .on_click(cx.listener(move |this, _ev, _window, _cx| {
                                this.shell
                                    .request(&Request::RemovePack { id: id.clone() });
                            }))
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(button("open-packs", "Packs", cx, |this, window, cx| {
                                this.open_packs(window, cx);
                            }))
                            .child(button("open-packs-folder", "Open packs folder", cx, |_this, _w, _cx| {
                                open_folder(&packs_dir());
                            })),
                    )
                    // notes
                    .children(
                        notes
                            .iter()
                            .map(|(text, color, _)| note_line(text, *color).into_any_element()),
                    )
                    // logs + config
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(button("reveal-logs", "Reveal logs", cx, |_this, _w, _cx| {
                                open_folder(&armoury_core::config::config_dir().join("logs"));
                            }))
                            .child(button("open-config", "Open config folder", cx, |_this, _w, _cx| {
                                open_folder(&armoury_core::config::config_dir());
                            })),
                    ),
            )
    }
}

impl Focusable for SettingsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        // The window itself never takes focus; the fields do, on click.
        self.focus.clone()
    }
}

/// A small bold section label.
fn section_label(text: &str) -> gpui::Div {
    div()
        .text_size(px(BODY))
        .text_color(rgb(AMBER))
        .child(text.to_string())
}

/// One wrapped small note line, gray or colored.
fn note_line(text: &str, color: u32) -> gpui::Div {
    div()
        .text_size(px(SMALL))
        .line_height(px(SMALL_LINE))
        .text_color(rgb(color))
        .child(text.to_string())
}

/// A small labeled button: the dashboard's row style, reused here.
fn button(
    id: &'static str,
    label: &'static str,
    cx: &mut Context<SettingsView>,
    action: impl Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px(px(8.0))
        .py(px(2.0))
        .bg(rgb(SURFACE))
        .rounded(px(4.0))
        .text_size(px(BODY))
        .text_color(rgb(TEXT))
        .hover(|s| s.text_color(rgb(ACCENT)))
        .on_click(cx.listener(move |this, _ev, window, cx| action(this, window, cx)))
        .child(label)
}
