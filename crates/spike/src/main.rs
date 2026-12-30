//! gpui feasibility probes (Phase 1). Scratch code, one probe per first argument:
//!
//! 1  dashboard: undecorated dark window, bottom-right of the work area
//! 2  band: PopUp tool window, topmost, no taskbar entry
//! 3  raise: window opened without focus, activated later by a timer
//!
//! Measured from outside with PowerShell; the probe only draws.

use std::rc::Rc;
use std::time::Duration;
use std::sync::Arc;

use gpui::{
    ease_in_out, img, linear_color_stop, linear_gradient, uniform_list, Animation, AnimationExt,
    App, Application, Bounds, Context, FocusHandle, ImageSource, KeyDownEvent, MouseButton,
    ObjectFit, Pixels, Render, RenderImage, TitlebarOptions, Window, WindowBounds,
    WindowControlArea, WindowKind, WindowOptions, div, point, prelude::*, px, rgb, size,
};
use gpui_platform_windows::WindowsPlatform;

const BG: u32 = 0x0d0e11;
const TEXT: u32 = 0xe8ecf4;
const MUTED: u32 = 0x808694;
const ACCENT: u32 = 0xa76cff;

struct Probe {
    label: String,
}

impl Render for Probe {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .size_full()
            .overflow_hidden()
            // the title bar: a drag region with two buttons, like the dashboard's
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(8.0))
                    .py(px(6.0))
                    .window_control_area(WindowControlArea::Drag)
                    .child(div().text_sm().child(self.label.clone()))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_1()
                            .child(
                                div()
                                    .window_control_area(WindowControlArea::Min)
                                    .text_sm()
                                    .px(px(8.0))
                                    .child("gear"),
                            )
                            .child(
                                div()
                                    .window_control_area(WindowControlArea::Close)
                                    .text_sm()
                                    .px(px(8.0))
                                    .text_color(rgb(MUTED))
                                    .child("x"),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .px(px(10.0))
                    .py(px(6.0))
                    .child(div().text_sm().child("status: Idle"))
                    .child(div().text_sm().child("daemon  1.3.3"))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(ACCENT))
                            .child("Tracked apps 0"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .on_mouse_down(MouseButton::Left, |_ev, _window, _cx| {
                                // probe: clicks land
                            })
                            .child("Packs 0"),
                    ),
            )
    }
}

fn main() {
    let probe = std::env::args().nth(1).unwrap_or_else(|| "1".into());
    let platform = WindowsPlatform::new(false).expect("windows platform");
    Application::with_platform(Rc::new(platform)).run(move |cx: &mut App| {
        eprintln!("probe: run started ({probe})");
        match probe.as_str() {
            "1" => open_dashboard(cx),
            "2" => open_band(cx),
            "3" => open_raised_later(cx),
            "4" => open_key_capture(cx),
            "5" => open_image(cx),
            "6" => open_list(cx),
            // two windows in one process: does the idle vsync cost scale
            // per window? (the dashboard and the settings window coexist)
            "7" => {
                open_dashboard(cx);
                open_band(cx);
            }
            other => {
                eprintln!("unknown probe {other}");
                cx.quit();
            }
        }
        cx.activate(true);
    });
}

// ---- probe 4: raw key capture (hotkey editor shape) ----

struct KeyProbe {
    focus: FocusHandle,
    captured: String,
}

impl Render for KeyProbe {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .size_full()
            .p_3()
            .gap_2()
            .key_context("Probe")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, _window, cx| {
                cx.stop_propagation();
                let mods = if ev.keystroke.modifiers.modified() {
                    format!("{:?} ", ev.keystroke.modifiers)
                } else {
                    String::new()
                };
                this.captured = format!("{}{}", mods, ev.keystroke.key);
                eprintln!("probe: captured '{}{}'", mods, ev.keystroke.key);
                cx.notify();
            }))
            .child(div().text_sm().text_color(rgb(MUTED)).child("press any key, incl. End / Home / ctrl+alt+k"))
            .child(
                div()
                    .text_lg()
                    .text_color(rgb(ACCENT))
                    .child(self.captured.clone()),
            )
    }
}

fn open_key_capture(cx: &mut App) {
    let work = work_area();
    let bounds = bounds_in(px, work, 380.0, 160.0);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                appears_transparent: true,
                title: Some("key capture".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        |window, cx| {
            let focus = cx.focus_handle();
            let view = cx.new(|_| KeyProbe {
                focus: focus.clone(),
                captured: "(none yet)".into(),
            });
            window.focus(&focus, cx);
            view
        },
    )
    .detach_and_log_err(cx);
}

// ---- probe 5: decoded PNG into a 2:3 tile ----

struct ImgProbe;

impl Render for ImgProbe {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let png = include_bytes!("../../armoury/assets/ArmouryDaemon-preview64.png");
        let decoded = image::load_from_memory(png).expect("png decodes");
        let frame = image::Frame::new(decoded.to_rgba8());
        let render_image = Arc::new(RenderImage::new(vec![frame]));
        div()
            .flex()
            .flex_row()
            .gap_2()
            .bg(rgb(BG))
            .size_full()
            .p_3()
            .text_color(rgb(TEXT))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        img(ImageSource::Render(render_image.clone()))
                            .w(px(108.0))
                            .h(px(162.0))
                            .object_fit(ObjectFit::Cover),
                    )
                    .child(div().text_xs().text_color(rgb(MUTED)).child("icon 2:3 cover")),
            )
            .child(
                img(ImageSource::Render(render_image))
                    .w(px(162.0))
                    .h(px(108.0))
                    .object_fit(ObjectFit::Fill),
            )
    }
}

fn open_image(cx: &mut App) {
    let work = work_area();
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds_in(px, work, 320.0, 220.0))),
            titlebar: Some(TitlebarOptions {
                appears_transparent: true,
                title: Some("image".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        |_, cx| cx.new(|_| ImgProbe),
    )
    .detach_and_log_err(cx);
}

// ---- probe 6: virtualized list + gradient + capped animation ----

struct ListProbe;

impl Render for ListProbe {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .size_full()
            .child(
                uniform_list("rows", 400, move |range, _, _| {
                    range
                        .map(|row| {
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .px(px(10.0))
                                .h(px(28.0))
                                .when(row % 8 == 0, |el| {
                                    el.bg(linear_gradient(
                                        90.0,
                                        linear_color_stop(rgb(0xa76cff), 0.0),
                                        linear_color_stop(rgb(0xe954be), 1.0),
                                    ))
                                })
                                .child(div().text_sm().child(format!("app {row}")))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(MUTED))
                                        .child(if row % 8 == 0 { "gradient row" } else { "" }),
                                )
                        })
                        .collect()
                })
                .flex_1(),
            )
            .child(
                // the band's pulse: animation capped at 30 fps so a running
                // pulse costs a bounded number of frames, not every frame
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px(px(10.0))
                    .py(px(6.0))
                    .child(
                        div()
                            .size(px(12.0))
                            .rounded(px(6.0))
                            .bg(rgb(ACCENT))
                            .with_animation(
                                "pulse",
                                Animation::new(Duration::from_millis(1200))
                                    .repeat()
                                    .with_easing(ease_in_out),
                                move |el, t| el.opacity(0.35 + 0.65 * t),
                            ),
                    )
                    .child(div().text_xs().text_color(rgb(MUTED)).child("pulse 30fps cap")),
            )
    }
}

fn open_list(cx: &mut App) {
    let work = work_area();
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds_in(px, work, 320.0, 300.0))),
            titlebar: Some(TitlebarOptions {
                appears_transparent: true,
                title: Some("list".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        |_, cx| cx.new(|_| ListProbe),
    )
    .detach_and_log_err(cx);
}

/// The primary display's work area in physical pixels, via Win32: gpui's
/// display bounds are the full monitor, and the dashboard anchors above the tray.
fn work_area() -> (f64, f64, f64, f64) {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    let mut rect = RECT::default();
    unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut rect as *mut _ as _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .expect("SPI_GETWORKAREA");
    }
    (
        rect.left as f64,
        rect.top as f64,
        rect.right as f64,
        rect.bottom as f64,
    )
}

fn bounds_in(px_value: fn(f32) -> Pixels, work: (f64, f64, f64, f64), w: f32, h: f32) -> Bounds<Pixels> {
    let (left, top, right, bottom) = work;
    Bounds {
        origin: point(
            px_value((right - left) as f32 - w),
            px_value((bottom - top) as f32 - h),
        ),
        size: size(px_value(w), px_value(h)),
    }
}

fn open_window_at(cx: &mut App, bounds: Bounds<Pixels>, kind: WindowKind, focus: bool, label: &str) {
    let label = label.to_string();
    let task = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                appears_transparent: true,
                title: Some(label.clone().into()),
                ..Default::default()
            }),
            kind,
            focus,
            ..Default::default()
        },
        move |_, cx| cx.new(|_| Probe { label: label.clone() }),
    );
    cx.spawn(async move |cx| match task.await {
        Ok(_) => eprintln!("probe: window opened"),
        Err(e) => eprintln!("probe: open_window failed: {e:#}"),
    })
    .detach();
}

fn open_dashboard(cx: &mut App) {
    let work = work_area();
    open_window_at(cx, bounds_in(px, work, 380.0, 220.0), WindowKind::Normal, true, "ArmouryDaemon");
}

fn open_band(cx: &mut App) {
    let work = work_area();
    let (left, top, right, _bottom) = work;
    let width = (right - left) as f32 * 0.9;
    let height = (work.3 - work.1) as f32 * 0.35;
    let bounds = Bounds {
        origin: point(px(left as f32 + ((right - left) as f32 - width) / 2.0), px(top as f32 + (work.3 - work.1) as f32 - height - 8.0)),
        size: size(px(width), px(height)),
    };
    // PopUp: WS_EX_TOOLWINDOW + topmost + no taskbar button (gpui_platform_windows)
    open_window_at(cx, bounds, WindowKind::PopUp, false, "ArmouryDaemon Console");
}

fn open_raised_later(cx: &mut App) {
    let work = work_area();
    // focus: false opens without taking the foreground
    let task = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds_in(px, work, 380.0, 220.0))),
            titlebar: Some(TitlebarOptions {
                appears_transparent: true,
                ..Default::default()
            }),
            kind: WindowKind::Normal,
            focus: false,
            ..Default::default()
        },
        |_, cx| cx.new(|_| Probe { label: "raise probe".into() }),
    );
    // 2 s later, activate it like a tray click would
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(std::time::Duration::from_secs(2))
            .await;
        let handle = task.await.ok();
        let _ = cx.update(|cx| {
            if let Some(handle) = handle {
                let _ = handle.update(cx, |_, window, _| window.activate_window());
            }
        });
    })
    .detach();
}
