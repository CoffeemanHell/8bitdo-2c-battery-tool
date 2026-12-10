#![cfg_attr(windows, windows_subsystem = "windows")]
//! 8BitDo Ultimate 2C battery tool: a small GPUI front end over bd2c-core. All checks live in the core; this window only
//! asks it to check first, shows what a write would do, and writes after an explicit second click.

use bd2c_core::device::Mode;
use bd2c_core::flow::{self, Ctx, Expect, FwState, Goal, Kind, Patches, Status};
use bd2c_core::store::Store;
use bd2c_core::transport::SystemBackend;
use bd2c_core::{fetch, Error};
use gpui::prelude::*;
use gpui::{
    div, px, relative, rgb, rgba, size, App, Application, Bounds, Context, Div, FontWeight, TitlebarOptions, Window, WindowBounds,
    WindowOptions,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

// Zed's One Dark palette.
const TITLE_BAR: u32 = 0x3b414d;
const EDITOR: u32 = 0x282c34;
const PANEL: u32 = 0x2f343e;
const ELEMENT: u32 = 0x2e343e;
const ELEMENT_HOVER: u32 = 0x363c47;
const BORDER: u32 = 0x464b57;
const BORDER_VARIANT: u32 = 0x363c46;
const TEXT: u32 = 0xdce0e5;
const MUTED: u32 = 0xa9afbc;
const ACCENT: u32 = 0x74ade8;
const GOOD: u32 = 0xa1c181;
const WARN: u32 = 0xdfc184;
const BAD: u32 = 0xd07277;

const DISCLAIMER: &str = "This app rewrites the firmware of your 8BitDo Ultimate 2C controller (firmware 1.09) and its 2.4 GHz dongle (firmware 1.03) so the battery level reaches your system. \
It never touches the bootloader, so a failed write can be undone with Restore, and it checks a backup of the very device first. Still, it comes with NO WARRANTY, probably voids \
your warranty, breaks 8BitDo's own apps while installed, and is not affiliated with 8BitDo. Use it at your own risk.";

type Progress = Arc<Mutex<(String, u64, u64)>>;

#[derive(Clone)]
struct Pending {
    kind: Kind,
    goal: Goal,
    summary: String,
    /// The unit and the image that were checked and shown: the write only puts that image on that unit.
    expect: Expect,
}

/// What one check returns: the backup it took (if any), the check's own result, and the devices read again after a backup.
type Checked = (Option<flow::Saved>, Result<flow::Report, Error>, Option<Vec<flow::Status>>);

struct Tool {
    accepted: bool,
    devices: Vec<Status>,
    busy: Option<&'static str>,
    /// A firmware write is running: the window must not close until it is done.
    writing: bool,
    /// Where backups and the operations log are kept: next to the program.
    data_dir: String,
    progress: Progress,
    /// (is an error, text)
    message: Option<(bool, String)>,
    pending: Option<Pending>,
    /// The original controller firmware is needed and may be downloaded.
    download: Option<(Kind, Goal, [u8; 32])>,
    stock: Option<Arc<Vec<u8>>>,
    /// Where the automatic backup of this check went; kept through a firmware download, dropped on Refresh.
    backup_note: Option<String>,
}

fn with_ctx<R>(accepted: bool, progress: Progress, f: impl FnOnce(&Ctx) -> R) -> R {
    let (store, patches) = (Store::default_location(), Patches::builtin());
    let report = move |label: &str, done: u64, total: u64| *progress.lock().unwrap() = (label.to_string(), done, total);
    f(&Ctx { backend: &SystemBackend, store: &store, patches: &patches, progress: &report, accepted, step: Duration::from_millis(300) })
}

fn kind_name(k: Option<Kind>) -> &'static str {
    match k {
        Some(Kind::Controller) => "Controller",
        Some(Kind::Dongle) => "2.4 GHz dongle",
        None => "Unknown device",
    }
}

fn state_name(s: Option<FwState>) -> &'static str {
    match s {
        Some(FwState::Stock) => "original firmware",
        Some(FwState::Battery) => "battery firmware installed",
        Some(FwState::Unknown) => "firmware not recognised",
        None => "firmware not read",
    }
}

impl Tool {
    fn new(cx: &mut Context<Self>) -> Self {
        let mut t = Tool {
            accepted: false,
            devices: vec![],
            busy: None,
            writing: false,
            data_dir: Store::default_location().dir().display().to_string(),
            progress: Arc::default(),
            message: None,
            pending: None,
            download: None,
            stock: None,
            backup_note: None,
        };
        t.refresh(cx);
        t
    }

    /// Runs `job` on a worker thread (the device calls block), then `done` here. The window repaints while it runs.
    fn start<R: Send + 'static>(
        &mut self,
        what: &'static str,
        cx: &mut Context<Self>,
        job: impl FnOnce(&Ctx) -> R + Send + 'static,
        done: impl FnOnce(&mut Self, R, &mut Context<Self>) + 'static,
    ) {
        self.busy = Some(what);
        *self.progress.lock().unwrap() = (String::new(), 0, 0);
        cx.notify();
        let (progress, accepted) = (self.progress.clone(), self.accepted);
        let finished = Arc::new(AtomicBool::new(false));
        let flag = finished.clone();
        let task = cx.background_executor().spawn(async move {
            let r = with_ctx(accepted, progress, job);
            flag.store(true, Ordering::Relaxed);
            r
        });
        cx.spawn(async move |this, cx| {
            while !finished.load(Ordering::Relaxed) {
                cx.background_executor().timer(Duration::from_millis(150)).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            }
            let r = task.await;
            this.update(cx, |this, cx| {
                this.busy = None;
                done(this, r, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.start("Reading the device…", cx, flow::scan, |this, r, _| {
            // The device set may have changed: a confirmation shown for an earlier one no longer applies.
            this.pending = None;
            this.download = None;
            this.backup_note = None;
            match r {
                Ok(d) => this.devices = d,
                Err(e) => {
                    this.devices.clear();
                    this.message = Some((true, e.to_string()));
                }
            }
        });
    }

    /// The check the user asked for: a new operation, so a backup note from an earlier one no longer applies.
    fn check(&mut self, kind: Kind, goal: Goal, expect: Expect, cx: &mut Context<Self>) {
        self.backup_note = None;
        self.run_check(kind, goal, expect, cx);
    }

    /// The check: nothing is written. If it passes, the user sees what would change and confirms. Also the retry after a
    /// firmware download, which keeps the note of the backup its first run took.
    fn run_check(&mut self, kind: Kind, goal: Goal, expect: Expect, cx: &mut Context<Self>) {
        self.pending = None;
        self.download = None;
        let stock = self.stock.clone();
        self.start(
            "Checking…",
            cx,
            move |ctx| -> Result<Checked, Error> {
                // The same-unit backup the write requires is taken here, once, when the unit has none.
                let saved = flow::ensure_backup_for(ctx, kind, goal)?;
                // A new backup changes the unit's count: read the devices again rather than guess which row it belongs to.
                let devices = saved.as_ref().and_then(|_| flow::scan(ctx).ok());
                Ok((saved, flow::change_for(ctx, kind, goal, false, stock.as_deref().map(Vec::as_slice), &expect), devices))
            },
            move |this, r, _| {
                let (saved, r, devices) = match r {
                    Ok(x) => x,
                    Err(e) => return this.message = Some((true, e.to_string())),
                };
                if let Some(d) = devices {
                    this.devices = d;
                }
                if let Some(saved) = saved {
                    this.backup_note = Some(saved.note());
                }
                // Whatever the check found, the user is told where the backup went.
                let note = this.backup_note.clone();
                let with_note = |text: String| match &note {
                    Some(n) => format!("{n}\n\n{text}"),
                    None => text,
                };
                match r {
                    Ok(r) if r.pending => {
                        this.message = note.map(|n| (false, n));
                        this.pending =
                            Some(Pending { kind, goal, summary: r.message, expect: Expect { unit: Some(r.unit), target: Some(r.target) } })
                    }
                    Ok(r) => this.message = Some((false, with_note(r.message))),
                    Err(Error::NeedStock { unit }) => {
                        this.message = note.map(|n| (false, n));
                        this.download = Some((kind, goal, unit))
                    }
                    Err(e) => this.message = Some((true, with_note(e.to_string()))),
                }
            },
        );
    }

    fn write(&mut self, p: Pending, cx: &mut Context<Self>) {
        self.pending = None;
        self.writing = true;
        let stock = self.stock.clone();
        self.start(
            "Writing. Don't unplug anything…",
            cx,
            move |ctx| flow::change_for(ctx, p.kind, p.goal, true, stock.as_deref().map(Vec::as_slice), &p.expect),
            |this, r, cx| {
                this.writing = false;
                this.message = Some(match r {
                    Ok(r) => (false, r.message),
                    Err(e) => (true, e.to_string()),
                });
                this.refresh(cx);
            },
        );
    }

    fn download(&mut self, kind: Kind, goal: Goal, unit: [u8; 32], cx: &mut Context<Self>) {
        self.download = None;
        self.start(
            "Downloading firmware 1.09 from 8BitDo…",
            cx,
            |_| fetch::controller_stock(),
            move |this, r, cx| match r {
                Ok(s) => {
                    this.stock = Some(Arc::new(s));
                    // The retry may only reach the unit that asked for the download.
                    this.run_check(kind, goal, Expect { unit: Some(unit), ..Default::default() }, cx);
                }
                Err(e) => this.message = Some((true, e.to_string())),
            },
        );
    }

    /// The one device the buttons act on.
    fn target(&self) -> Option<(Kind, &Status)> {
        match self.devices.as_slice() {
            [s] if s.mode != Mode::DonglePaired => s.kind.map(|k| (k, s)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Style {
    /// Zed's tinted accent button: the one action to take.
    Primary,
    Subtle,
}

fn button(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    style: Style,
    cx: &mut Context<Tool>,
    on: impl Fn(&mut Tool, &mut Context<Tool>) + 'static,
) -> impl IntoElement {
    let (bg, fg, border) = match style {
        Style::Primary => (rgba(0x74ade826), ACCENT, rgba(0x74ade859)),
        Style::Subtle => (rgba(ELEMENT << 8 | 0xff), TEXT, rgba(BORDER_VARIANT << 8 | 0xff)),
    };
    div()
        .id(id)
        .h_7()
        .px_3()
        .flex()
        .items_center()
        .rounded_md()
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(rgb(fg))
        .text_sm()
        .child(label)
        .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(rgb(ELEMENT_HOVER))).on_click(cx.listener(move |this, _, _, cx| on(this, cx))))
        .when(!enabled, |d| d.opacity(0.45))
}

/// A Zed panel: a small muted header over a bordered body.
fn panel(title: &'static str) -> Div {
    div().flex().flex_col().rounded_md().border_1().border_color(rgb(BORDER_VARIANT)).bg(rgb(PANEL)).child(
        div()
            .px_3()
            .py_1p5()
            .border_b_1()
            .border_color(rgb(BORDER_VARIANT))
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(MUTED))
            .child(title.to_uppercase()),
    )
}

fn body() -> Div {
    div().flex().flex_col().gap_2().p_3()
}

fn dot(color: u32) -> Div {
    div().size_2().flex_none().rounded_full().bg(rgb(color))
}

/// A notice with a coloured bar on its left edge, like Zed's callouts.
fn callout(color: u32) -> Div {
    div().flex().flex_col().gap_2().p_3().rounded_md().border_1().border_l_4().border_color(rgb(color)).bg(rgb(PANEL))
}

impl Render for Tool {
    fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let idle = self.busy.is_none();
        let target = self.target().map(|(k, s)| (k, s.backups));
        let (has_target, backups) = (target.is_some(), target.map_or(0, |t| t.1));
        let kind = target.map(|t| t.0).unwrap_or(Kind::Controller);
        let (label, done, total) = self.progress.lock().unwrap().clone();

        // One notice for the whole situation, shown to the right of the device list.
        let warning = (self.devices.len() > 1).then(|| {
            let names: Vec<_> = self.devices.iter().map(|s| kind_name(s.kind)).collect();
            format!(
                "⚠ {} devices are connected ({}). Writing needs exactly one: unplug the others, then press Refresh.",
                names.len(),
                names.join(" + ")
            )
        });
        let devices = if self.devices.is_empty() {
            vec![div().text_sm().text_color(rgb(MUTED)).child(
                "No controller or dongle found. Connect the controller by USB cable, or the dongle on its own with the controller turned off.",
            )]
        } else {
            self.devices
                .iter()
                .map(|s| {
                    let mode = match s.mode {
                        Mode::Cable => "USB cable",
                        Mode::Boot => "update mode",
                        Mode::Dongle => "idle",
                        Mode::DonglePaired => "controller connected through it",
                    };
                    let color = match s.state {
                        Some(FwState::Battery) => GOOD,
                        Some(FwState::Stock) => ACCENT,
                        Some(FwState::Unknown) => WARN,
                        None => BAD,
                    };
                    let version = s.version.map(|v| format!(", firmware {:.2}", f64::from(v) / 100.0)).unwrap_or_default();
                    let staged = if s.staged_update { " A firmware update is staged." } else { "" };
                    div().flex().items_start().gap_2().child(div().pt_1p5().child(dot(color))).child(
                        div().flex().flex_col().child(div().text_sm().child(format!("{} ({mode})", kind_name(s.kind)))).child(
                            div().text_xs().text_color(rgb(MUTED)).child(match s.state {
                                None => s.note.clone(),
                                st => format!("{}{version}. Backups of this unit: {}.{staged}", state_name(st), s.backups),
                            }),
                        ),
                    )
                })
                .collect()
        };

        let accepted = self.accepted;
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(EDITOR))
            .text_color(rgb(TEXT))
            .text_sm()
            // title bar
            .child(
                div()
                    .h_9()
                    .flex_none()
                    .px_3()
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(rgb(TITLE_BAR))
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(div().font_weight(FontWeight::MEDIUM).child("8BitDo Ultimate 2C battery tool"))
                    .child(button("refresh", "Refresh", idle, Style::Subtle, cx, Tool::refresh)),
            )
            // content
            .child(
                div()
                    .id("content")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_3()
                    .child(
                        panel("Before you start").child(
                            body()
                                .child(div().text_xs().text_color(rgb(MUTED)).child(DISCLAIMER))
                                .child(div().text_xs().text_color(rgb(MUTED)).child(format!("Backups and a log of every operation are kept next to this program, in {} (private: they hold your pairings). Nothing is written anywhere else.", self.data_dir)))
                                .child(
                                    div()
                                        .id("accept")
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.accepted = !this.accepted;
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .size_4()
                                                .flex_none()
                                                .rounded_sm()
                                                .border_1()
                                                .border_color(rgb(if accepted { ACCENT } else { BORDER }))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_xs()
                                                .when(accepted, |d| d.bg(rgba(0x74ade840)).text_color(rgb(ACCENT)).child("✓")),
                                        )
                                        .child("I understand and accept the risks"),
                                ),
                        ),
                    )
                    .child(panel("Device").child(body().child(
                        div().flex().items_start().justify_between().gap_3().child(div().flex().flex_col().gap_2().children(devices)).when(
                            warning.is_some(),
                            |d| {
                                d.child(
                                    div()
                                        .max_w_80()
                                        .px_2()
                                        .py_1()
                                        .rounded_md()
                                        .border_1()
                                        .border_color(rgba(BAD << 8 | 0x99))
                                        .bg(rgba(BAD << 8 | 0x26))
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(BAD))
                                        .child(warning.clone().unwrap_or_default()),
                                )
                            },
                        ),
                    )))
                    .child(
                        panel("Actions").child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_2()
                                .p_3()
                                .child(button("install", "Install battery firmware", idle && has_target, Style::Primary, cx, move |this, cx| {
                                    this.check(kind, Goal::Install, Expect::default(), cx)
                                }))
                                .child(button(
                                    "restore-backup",
                                    "Restore latest backup",
                                    idle && has_target && backups > 0,
                                    Style::Subtle,
                                    cx,
                                    move |this, cx| this.check(kind, Goal::RestoreBackup, Expect::default(), cx),
                                ))
                                .child(button("restore-original", "Restore original firmware", idle && has_target, Style::Subtle, cx, move |this, cx| {
                                    this.check(kind, Goal::RestoreOriginal, Expect::default(), cx)
                                })),
                        ),
                    )
                    .when_some(self.pending.clone(), |d, p| {
                        d.child(
                            callout(WARN)
                                .child(div().child(p.summary.clone()))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(button("write", "Write it", idle && accepted, Style::Primary, cx, move |this, cx| this.write(p.clone(), cx)))
                                        .child(button("cancel", "Cancel", idle, Style::Subtle, cx, |this, cx| {
                                            this.pending = None;
                                            cx.notify();
                                        })),
                                )
                                .when(!accepted, |d| d.child(div().text_xs().text_color(rgb(BAD)).child("Tick the box above to enable writing."))),
                        )
                    })
                    .when_some(self.download, |d, (k, g, u)| {
                        d.child(
                            callout(ACCENT)
                                .child(div().child(
                                    "The original controller firmware 1.09 is needed and none is stored locally. Download it from 8BitDo's update server \
                                     (http://dl.8bitdo.com:8080)? It is only used if its SHA-256 matches the known one.",
                                ))
                                .child(
                                    div()
                                        .flex()
                                        .gap_2()
                                        .child(button("download", "Download", idle, Style::Primary, cx, move |this, cx| this.download(k, g, u, cx)))
                                        .child(button("no-download", "Cancel", idle, Style::Subtle, cx, |this, cx| {
                                            this.download = None;
                                            cx.notify();
                                        })),
                                ),
                        )
                    })
                    .when_some(self.message.clone(), |d, (bad, text)| {
                        d.child(callout(if bad { BAD } else { GOOD }).child(div().child(text)))
                    }),
            )
            // status bar
            .child(
                div()
                    .h_6()
                    .flex_none()
                    .px_3()
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(rgb(TITLE_BAR))
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(match self.busy {
                                Some(what) => what.to_string(),
                                None => "Ready".to_string(),
                            })
                            .when(self.busy.is_some() && total > 0, |d| {
                                d.child(format!("{label} {}%", done * 100 / total.max(1))).child(
                                    div()
                                        .w_32()
                                        .h_1()
                                        .rounded_full()
                                        .bg(rgb(BORDER_VARIANT))
                                        .child(div().h_1().rounded_full().bg(rgb(ACCENT)).w(relative(done as f32 / total.max(1) as f32))),
                                )
                            }),
                    )
                    .child(concat!("bd2c ", env!("CARGO_PKG_VERSION"))),
            )
    }
}

fn main() {
    Application::new().run(|cx: &mut App| {
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(760.), px(720.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions { title: Some("8BitDo Ultimate 2C battery tool".into()), ..Default::default() }),
                ..Default::default()
            },
            |window, cx| {
                let tool = cx.new(Tool::new);
                // Closing mid-write would stop the program with the flash half written: refuse until it is done.
                let view = tool.clone();
                window.on_window_should_close(cx, move |_, cx| !view.read(cx).writing);
                tool
            },
        )
        .unwrap();
        cx.activate(true);
    });
}
