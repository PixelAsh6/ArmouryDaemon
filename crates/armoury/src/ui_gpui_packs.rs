//! The gpui Packs window (Phase 3): the catalogue the egui shell renders as
//! `install_packs_ui`, on the shared model. Title bar, Check for updates and
//! Update all, the consent sheet above the list, one row per catalog entry
//! (name, version, state or button, description below), the last operation's
//! line, and the Local pack footer. The list scrolls inside a fixed-width
//! window whose height follows its content, capped by the work area.
//!
//! Downloads and catalogue fetches run on worker threads and signal through
//! the shell's wake sender; the dashboard's drain hands verified files to the
//! daemon and starts the next queued download.

use crate::catalog::EngineGate;
use crate::ui_gpui::{spawn_picker, PickerKind, Shell, ACCENT, BG, GREEN, MUTED, RED, SURFACE, TEXT};
use crate::ui_model::*;
use armoury_core::status::PackStatus;
use gpui::{
    div, prelude::*, px, rgb, App, Context, EventEmitter, FocusHandle, Focusable,
    SharedString, Window,
};
use std::sync::Arc;

const BODY: f32 = 15.0;
const SMALL: f32 = 12.0;
const SMALL_LINE: f32 = 16.0;
const LINE: f32 = 22.0;
const PAD: f32 = 12.0;
/// The list's cap: with the rest of the window, this keeps the whole thing
/// inside a normal work area. The rows scroll inside the list instead.
const LIST_MAX_H: f32 = 300.0;

/// What the packs window tells its opener.
enum PacksEvent {
    Closed,
}

impl EventEmitter<PacksEvent> for PacksView {}

/// The packs window's root view.
pub(crate) struct PacksView {
    shell: Arc<Shell>,
    focus: FocusHandle,
    /// The size last asked of the window, so resize is not called every frame.
    applied: Option<(f32, f32)>,
}

/// Fetch the catalogue again, on a worker thread; the wake nudges the redraw.
/// Shared by the window's button and its open path.
fn check_catalog(shell: &Arc<Shell>) {
    {
        let mut s = shell.shared.lock().unwrap();
        if s.catalog_checking {
            return;
        }
        s.catalog_check_requested = true;
        s.catalog_checking = true;
        // a fresh catalogue means fresh rows; the helper versions follow
        s.module_versions_requested = true;
    }
    let url = catalogue_url();
    let shell_for_thread = Arc::clone(shell);
    let started = std::time::Instant::now();
    log::info!("catalog: checking {url}");
    std::thread::spawn(move || {
        let result = crate::catalog::fetch(&url);
        {
            let mut s = shell_for_thread.shared.lock().unwrap();
            s.catalog_checking = false;
            s.catalog = Some(result.map(|catalog| catalog.entries().to_vec()));
        }
        log::info!("catalog: fetched in {} ms", started.elapsed().as_millis());
        shell_for_thread.wake();
    });
}

/// One catalogue row: its name and version, its state or button against the
/// right edge, its description below.
fn catalog_row(
    shell: &Arc<Shell>,
    cx: &mut Context<PacksView>,
    entry: &crate::catalog::CatalogPack,
    packs: &[PackStatus],
    installing: &[String],
    helper_versions: &std::collections::HashMap<String, String>,
) -> gpui::AnyElement {
    // A helper's installed state is its module.json record on disk (read by a
    // worker pass into `helper_versions`, never per frame); a pack's comes from
    // the daemon's status.
    let installed_version = if entry.kind == "helper" {
        helper_versions.get(&entry.id).map(String::as_str)
    } else {
        packs
            .iter()
            .find(|p| p.id == entry.id)
            .map(|p| p.version.as_str())
    };
    let name = if entry.name.is_empty() {
        &entry.id
    } else {
        &entry.name
    };
    let mut row = div()
        .flex()
        .flex_col()
        .gap_0p5()
        .pb(px(6.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(div().text_size(px(BODY)).child(name.clone()))
                        .children((!entry.version.is_empty()).then(|| {
                            div()
                                .text_size(px(SMALL))
                                .text_color(rgb(MUTED))
                                .child(format!("v{}", entry.version))
                        })),
                )
                .child(
                    // The state: a button when something can be done, words otherwise.
                    if installing.iter().any(|id| id == &entry.id) {
                        row_note("installing...").into_any_element()
                    } else if let EngineGate::Refused { reason, .. } = entry.engine_gate() {
                        row_note(&reason).into_any_element()
                    } else {
                        match pack_button(&entry.version, installed_version) {
                            PackButton::Download => action_button(
                                &format!("dl-{}", entry.id),
                                "Download",
                                cx,
                                {
                                    let shell = Arc::clone(shell);
                                    let entry = entry.clone();
                                    move |this, _w, _cx| {
                                        let wake = this.shell.wake_tx.lock().unwrap().clone();
                                        download_pack(&shell.shared, &entry, &catalogue_url(), wake);
                                    }
                                },
                            )
                            .into_any_element(),
                            PackButton::Update => action_button(
                                &format!("upd-{}", entry.id),
                                "Update",
                                cx,
                                {
                                    let shell = Arc::clone(shell);
                                    let entry = entry.clone();
                                    move |this, _w, _cx| {
                                        let wake = this.shell.wake_tx.lock().unwrap().clone();
                                        download_pack(&shell.shared, &entry, &catalogue_url(), wake);
                                    }
                                },
                            )
                            .into_any_element(),
                            PackButton::Installed(version) => {
                                row_note(&format!("v{version} installed")).into_any_element()
                            }
                        }
                    },
                ),
        );
    if !entry.description.is_empty() {
        row = row.child(
            div()
                .text_size(px(SMALL))
                .line_height(px(SMALL_LINE))
                .text_color(rgb(MUTED))
                .child(entry.description.clone()),
        );
    }
    row.into_any_element()
}

/// Weak gray state text on a catalog row.
fn row_note(text: &str) -> gpui::Div {
    div()
        .text_size(px(SMALL))
        .text_color(rgb(MUTED))
        .child(text.to_string())
}

/// A small labeled button (the settings window's style).
fn action_button(
    id: &str,
    label: &'static str,
    cx: &mut Context<PacksView>,
    action: impl Fn(&mut PacksView, &mut Window, &mut Context<PacksView>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(id.to_owned()))
        .px(px(8.0))
        .py(px(1.0))
        .bg(rgb(SURFACE))
        .rounded(px(4.0))
        .text_size(px(SMALL + 1.0))
        .text_color(rgb(TEXT))
        .hover(|s| s.text_color(rgb(ACCENT)))
        .on_click(cx.listener(move |this, _ev, window, cx| action(this, window, cx)))
        .child(label)
}

impl PacksView {
    pub(crate) fn new(shell: Arc<Shell>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // The window opens to do its job: fetch the catalogue if it is not here.
        let needs_check = {
            let s = shell.shared.lock().unwrap();
            s.catalog.is_none() && !s.catalog_checking
        };
        if needs_check {
            check_catalog(&shell);
        }
        // Alt+F4 goes through the same close path as the button.
        let shell_for_close = Arc::clone(&shell);
        window.on_window_should_close(cx, move |_window, _cx| {
            shell_for_close.shared.lock().unwrap().close_install_packs();
            true
        });
        Self {
            shell,
            focus: cx.focus_handle(),
            applied: None,
        }
    }
}

impl Render for PacksView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (catalog_state, catalog_checking, catalog_installing, last_op, packs, helper_versions) =
            {
                let s = self.shell.shared.lock().unwrap();
                (
                    s.catalog.clone(),
                    s.catalog_checking,
                    s.catalog_installing.clone(),
                    s.last_pack_op.clone(),
                    s.status
                        .as_ref()
                        .map(|st| st.packs.clone())
                        .unwrap_or_default(),
                    s.helper_versions.clone(),
                )
            };
        let consent_summary = {
            let s = self.shell.shared.lock().unwrap();
            s.consent.as_ref().map(|c| (c.entry.clone(), c.summary.clone(), c.capabilities.clone()))
        };
        let outdated = outdated_packs(&catalog_state, &packs);
        let queued_left = self.shell.shared.lock().unwrap().update_queue.len();

        // ---- size: fixed width; height follows the content, capped ----
        let scale = system_scale();
        let width = INSTALL_PACKS_WIDTH;
        let mut h = PAD * 2.0 + LINE + 8.0; // title + gap
        h += LINE + 4.0; // buttons row
        let mut body: Vec<gpui::AnyElement> = Vec::new();
        if let Some((entry, summary, capabilities)) = &consent_summary {
            let name = if entry.name.is_empty() {
                entry.id.clone()
            } else {
                entry.name.clone()
            };
            let sheet_h = 24.0 + (summary.len() as f32) * SMALL_LINE
                + 4.0
                + SMALL_LINE
                + (capabilities.len() as f32) * LINE
                + 34.0;
            h += sheet_h + 4.0;
            body.push(self.render_consent(cx, name, summary.clone(), capabilities.clone()));
        }
        if let Some((ok, message)) = &last_op {
            body.push(
                div()
                    .text_size(px(SMALL))
                    .line_height(px(SMALL_LINE))
                    .text_color(rgb(if *ok { GREEN } else { RED }))
                    .child(message.clone())
                    .into_any_element(),
            );
            h += SMALL_LINE + 4.0;
        }
        match &catalog_state {
            None => {
                let text = if catalog_checking {
                    "Fetching the catalogue from the repo..."
                } else {
                    "The catalog has not been fetched yet."
                };
                body.push(row_note(text).into_any_element());
                h += SMALL_LINE;
            }
            Some(Err(message)) => {
                body.push(
                    div()
                        .text_size(px(SMALL))
                        .line_height(px(SMALL_LINE))
                        .text_color(rgb(RED))
                        .child(message.clone())
                        .into_any_element(),
                );
                h += SMALL_LINE;
            }
            Some(Ok(entries)) if entries.is_empty() => {
                body.push(row_note("The catalogue has no modules yet.").into_any_element());
                h += SMALL_LINE;
            }
            Some(Ok(entries)) => {
                // The rows are shown by name: the catalogue's own order is the
                // repo's, not one to read.
                let list_rows: Vec<gpui::AnyElement> = sorted_catalog(entries)
                    .into_iter()
                    .map(|entry| {
                        catalog_row(
                            &self.shell,
                            cx,
                            entry,
                            &packs,
                            &catalog_installing,
                            &helper_versions,
                        )
                    })
                    .collect();
                let natural_list = list_rows.len() as f32 * 40.0;
                let list_h = natural_list.min(LIST_MAX_H);
                body.push(
                    div()
                        .id("catalog-list")
                        .flex()
                        .flex_col()
                        .max_h(px(list_h))
                        .overflow_y_scroll()
                        .children(list_rows)
                        .into_any_element(),
                );
                h += list_h;
            }
        }
        h += 6.0 + 1.0 + 4.0 + LINE; // separator + Local pack row
        let h = h.clamp(INSTALL_PACKS_MIN_HEIGHT, INSTALL_PACKS_HEIGHT.max(h).min(720.0));
        let want = (width * scale, h * scale);
        if self.applied != Some(want) {
            window.resize(gpui::size(px(want.0), px(want.1)));
            self.applied = Some(want);
        }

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
                    .child(div().text_size(px(16.0)).child("Packs"))
                    .child(
                        div()
                            .id("packs-close")
                            .text_size(px(14.0))
                            .px(px(8.0))
                            .text_color(rgb(MUTED))
                            .hover(|s| s.text_color(rgb(TEXT)))
                            .on_click(cx.listener(|this, _ev, window, cx| {
                                this.shell.shared.lock().unwrap().close_install_packs();
                                cx.emit(PacksEvent::Closed);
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
                    .px(px(PAD))
                    .pb(px(PAD))
                    // the catalog actions
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .pb(px(4.0))
                            .child(action_button("check-updates", "Check for updates", cx, {
                                let shell = Arc::clone(&self.shell);
                                move |_this, _w, _cx| check_catalog(&shell)
                            }))
                            .children((!outdated.is_empty()).then(|| {
                                let label = if queued_left > 0 {
                                    format!("Update all ({queued_left} left)")
                                } else {
                                    format!("Update all ({})", outdated.len())
                                };
                                action_button("update-all", Box::leak(label.into_boxed_str()), cx, {
                                    move |this, _w, _cx| {
                                        let message = queue_outdated(&this.shell.shared);
                                        if let Some(message) = message {
                                            this.shell.shared.lock().unwrap().last_pack_op =
                                                Some((true, message));
                                        }
                                    }
                                })
                            }))
                            .children(catalog_checking.then(|| row_note("Checking..."))),
                    )
                    // the consent sheet sits above the list, first thing read
                    .children(body)
                    // footer
                    .child(
                        div()
                            .mt(px(6.0))
                            .border_t_1()
                            .border_color(rgb(SURFACE))
                            .pt(px(4.0))
                            .child(action_button("local-pack", "Local pack", cx, |this, _w, _cx| {
                                if let Some(tx) = this.shell.pick_tx.clone() {
                                    spawn_picker(tx, PickerKind::PackJson);
                                }
                            })),
                    ),
            )
    }
}

impl PacksView {
    /// The consent sheet: what the pack will do, what it asks for (each
    /// capability untickable), Install and Cancel.
    fn render_consent(
        &self,
        cx: &mut Context<Self>,
        name: String,
        summary: Vec<String>,
        capabilities: Vec<(String, String, bool)>,
    ) -> gpui::AnyElement {
        let mut sheet = div()
            .flex()
            .flex_col()
            .gap_1()
            .p(px(6.0))
            .mb(px(4.0))
            .bg(rgb(0x181a20))
            .rounded(px(4.0))
            .child(
                div()
                    .text_size(px(BODY))
                    .text_color(rgb(TEXT))
                    .child(format!("{name} - what it will do")),
            )
            .children(summary.iter().map(|line| {
                div()
                    .text_size(px(SMALL))
                    .line_height(px(SMALL_LINE))
                    .text_color(rgb(MUTED))
                    .child(line.clone())
            }));
        if !capabilities.is_empty() {
            sheet = sheet
                .child(
                    div()
                        .text_size(px(SMALL))
                        .text_color(rgb(TEXT))
                        .child("It asks for:"),
                )
                .children(capabilities.iter().map(|(cap_name, effect, granted)| {
                    let cap_name = cap_name.clone();
                    div()
                        .id(SharedString::from(format!("cap-{cap_name}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                            let mut s = this.shell.shared.lock().unwrap();
                            if let Some(consent) = s.consent.as_mut() {
                                for (n, _, granted_slot) in consent.capabilities.iter_mut() {
                                    if n == &cap_name {
                                        *granted_slot = !*granted_slot;
                                    }
                                }
                            }
                            drop(s);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .text_size(px(BODY))
                                .text_color(rgb(if *granted { GREEN } else { MUTED }))
                                .child(if *granted { "\u{2611}" } else { "\u{2610}" }),
                        )
                        .child(div().text_size(px(SMALL)).child(effect.clone()))
                }));
        }
        sheet = sheet.child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .pt(px(4.0))
                .child(action_button("consent-install", "Install", cx, |this, _w, _cx| {
                    let mut s = this.shell.shared.lock().unwrap();
                    if let Some(consent) = s.consent.take() {
                        let deny = consent
                            .capabilities
                            .iter()
                            .filter(|(_, _, granted)| !granted)
                            .map(|(name, _, _)| name.clone())
                            .collect();
                        s.pending_installs.push(PendingInstall {
                            path: consent.path,
                            entry: consent.entry,
                            deny,
                        });
                    }
                    drop(s);
                    // the drain runs on the next wake; ask for one now
                    this.shell.wake();
                }))
                .child(action_button("consent-cancel", "Cancel", cx, |this, _w, _cx| {
                    let mut s = this.shell.shared.lock().unwrap();
                    let path = s.consent.as_ref().map(|c| c.path.clone());
                    s.consent = None;
                    drop(s);
                    if let Some(path) =
                        path.filter(|p| p.starts_with(std::env::temp_dir()))
                    {
                        let _ = std::fs::remove_file(path);
                    }
                    this.shell.wake();
                })),
        );
        sheet.into_any_element()
    }
}

impl Focusable for PacksView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        // The window never takes focus as a whole; buttons take it on click.
        self.focus.clone()
    }
}
