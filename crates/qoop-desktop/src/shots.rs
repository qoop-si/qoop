//! Real shots of the window without a window on screen: GPUI's headless renderer (Metal) draws
//! the app connected to a running daemon, and steps from `QOOP_SHOTS` drive it. Ignored by
//! default; run it with `--ignored` against an isolated stack, with `QOOP_RUNTIME_DIR=<s>`,
//! `XDG_CONFIG_HOME=<s>/c`, `XDG_DATA_HOME=<s>/d`, `QOOP_SHOTS_DIR=<out>` and
//! `QOOP_SHOTS="wait:3;shot:inbox;open:qass;shot:qass"` set.
//!
//! Steps, `;` apart: `wait:SECS`, `shot:NAME`, `open:inbox|board|schedules|settings|qass`,
//! `agent:N` (terminal N's page), `click:X,Y`, `dbl:X,Y`, `wheel:X,Y,LINES` (positive up),
//! `key:KEYS` (as `simulate_keystrokes` spells them, space apart; a letter nothing takes is
//! typed into the focused field), `move:X,Y`, `side:W` (the column W points wide). X and Y are
//! points of the 1440 x 900 window.

use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AppContext, HeadlessAppContext, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta, ScrollEvent, TouchPhase, point, px,
    size,
};

use crate::app::{Desk, Page};
use crate::element::{BACKGROUND, FOREGROUND};
use crate::link;

#[test]
#[ignore = "needs a running daemon (QOOP_RUNTIME_DIR) and a GPU; run by hand"]
fn shots() {
    let steps: &'static str = Box::leak(
        std::env::var("QOOP_SHOTS")
            .expect("QOOP_SHOTS")
            .into_boxed_str(),
    );
    let out = std::path::PathBuf::from(std::env::var("QOOP_SHOTS_DIR").expect("QOOP_SHOTS_DIR"));
    std::fs::create_dir_all(&out).expect("the shots folder");
    let text = Arc::new(gpui_apple::AppleTextSystem::new());
    let mut cx = HeadlessAppContext::with_platform(text, Arc::new(crate::ui::Assets), || {
        gpui_platform::current_headless_renderer()
    });
    let fonts: Vec<Cow<'static, [u8]>> = crate::theme::FONTS
        .iter()
        .map(|f| Cow::Borrowed(*f))
        .chain([Cow::Borrowed(qoop_tui::icons::FONT)])
        .collect();
    cx.text_system().add_fonts(fonts).expect("fonts");
    let dir = qoop_runtime::runtime_dir().expect("QOOP_RUNTIME_DIR");
    let (up, mut down, latest) =
        link::start(qoop_runtime::socket_path(&dir), (FOREGROUND, BACKGROUND));
    let config = qoop_tui::config::read();
    let handle = cx
        .open_window(size(px(1440.), px(900.)), |window, cx| {
            let desk = cx.new(|cx| Desk::new(up.clone(), latest.clone(), &config, window, cx));
            crate::app::wire(&desk, &mut down, window, cx);
            desk
        })
        .expect("a window");
    let any = handle.into();
    let pump = |cx: &mut HeadlessAppContext, secs: f32| {
        let ticks = (secs * 10.).ceil() as u32;
        for _ in 0..ticks {
            std::thread::sleep(Duration::from_millis(100));
            cx.advance_clock(Duration::from_millis(100));
            cx.run_until_parked();
        }
    };
    let input = |cx: &mut HeadlessAppContext, event: PlatformInput| {
        cx.update_window(any, |_, window, cx| {
            window.dispatch_event(event, cx);
        })
        .expect("the window");
        cx.run_until_parked();
    };
    let at = |arg: &str| -> Vec<f32> {
        arg.split(',')
            .map(|n| n.trim().parse().expect("a number"))
            .collect()
    };
    pump(&mut cx, 2.);
    for step in steps.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        let (verb, arg) = step.split_once(':').unwrap_or((step, ""));
        match verb {
            "wait" => pump(&mut cx, arg.parse().expect("seconds")),
            "shot" => {
                pump(&mut cx, 0.5);
                cx.update_window(any, |_, window, _| window.refresh()).ok();
                cx.run_until_parked();
                let image = cx.capture_screenshot(any).expect("a frame");
                image.save(out.join(format!("{arg}.png"))).expect("the png");
                eprintln!("shot {arg}");
            }
            "open" | "agent" => {
                let page = match (verb, arg) {
                    ("agent", n) => Page::Session(n.parse().expect("a terminal")),
                    (_, "inbox") => Page::Inbox,
                    (_, "board") => Page::Board,
                    (_, "schedules") => Page::Schedules,
                    (_, "settings") => Page::Settings,
                    (_, "qass") => Page::Qass,
                    (_, other) => panic!("no page {other}"),
                };
                cx.update_window(any, |root, window, cx| {
                    let desk = root.downcast::<Desk>().expect("the desk");
                    desk.update(cx, |d, cx| d.open(page, window, cx));
                })
                .expect("the window");
                pump(&mut cx, 1.);
            }
            "move" | "click" | "dbl" => {
                let p = at(arg);
                let position = point(px(p[0]), px(p[1]));
                input(
                    &mut cx,
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position,
                        pressed_button: None,
                        modifiers: Modifiers::none(),
                    }),
                );
                if verb != "move" {
                    let count = if verb == "dbl" { 2 } else { 1 };
                    for click_count in 1..=count {
                        input(
                            &mut cx,
                            PlatformInput::MouseDown(MouseDownEvent {
                                button: MouseButton::Left,
                                position,
                                modifiers: Modifiers::none(),
                                click_count,
                                first_mouse: false,
                            }),
                        );
                        input(
                            &mut cx,
                            PlatformInput::MouseUp(MouseUpEvent {
                                button: MouseButton::Left,
                                position,
                                modifiers: Modifiers::none(),
                                click_count,
                            }),
                        );
                    }
                }
                pump(&mut cx, 0.5);
            }
            "wheel" => {
                let p = at(arg);
                let position = point(px(p[0]), px(p[1]));
                input(
                    &mut cx,
                    PlatformInput::Scroll(ScrollEvent {
                        position,
                        delta: ScrollDelta::Lines(point(0., p[2])),
                        modifiers: Modifiers::none(),
                        touch_phase: TouchPhase::Moved,
                        ..Default::default()
                    }),
                );
                pump(&mut cx, 0.8);
            }
            "key" => {
                for k in arg.split_whitespace() {
                    let Ok(stroke) = Keystroke::parse(k) else {
                        panic!("no keystroke {k}");
                    };
                    // As typed: a key nothing takes is text for the focused field.
                    cx.update_window(any, |_, window, cx| {
                        window.dispatch_keystroke(stroke, cx);
                    })
                    .expect("the window");
                    cx.run_until_parked();
                }
                pump(&mut cx, 0.5);
            }
            "side" => {
                cx.update_window(any, |root, _, cx| {
                    let desk = root.downcast::<Desk>().expect("the desk");
                    desk.update(cx, |d, cx| {
                        d.side_w = arg.parse().expect("a width");
                        cx.notify();
                    });
                })
                .expect("the window");
                pump(&mut cx, 0.5);
            }
            other => panic!("no step {other}"),
        }
    }
}
