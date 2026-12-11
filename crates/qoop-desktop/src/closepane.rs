//! Closing one pane of a split tab: the close mark on the pane's header sends the same
//! `CloseTerminal` the terminal interface's close sends, and asks first, in a small dialog over
//! a scrim like Go to's, when an agent in it is working, starting or blocked
//! (`qoop_tui::tabs::close_asks`, the rule the terminal interface asks by). The other panes of
//! the tab take the space; when the pane closed is the one the page is on, the page moves to
//! the first pane left.
//!
//! Keep it has the keys when the dialog opens, so a stray Enter never ends an agent: Escape,
//! a click on the scrim and Keep it all leave the pane as it is; Tab goes between the two.

use gpui::{
    AnyElement, Context, FocusHandle, FontWeight, KeyDownEvent, MouseButton, Role, Window, div,
    prelude::*, px,
};
use qoop_runtime::control::{ControlRequest, ControlResponse, TerminalStream};

use crate::app::{Desk, Page};
use crate::link;
use crate::state;
use crate::theme::{Theme, c, ca};
use crate::ui;

/// The question on screen: which pane, in whose words, and its two buttons' focus.
pub struct ClosePane {
    terminal: TerminalStream,
    name: String,
    state: String,
    keep: FocusHandle,
    close: FocusHandle,
}

impl Desk {
    /// A click on a pane's close mark: closed at once, or asked first when its agent is busy.
    pub(crate) fn close_pane(
        &mut self,
        terminal: TerminalStream,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_said = None;
        match self.model.row(terminal) {
            Some(row) if qoop_tui::tabs::close_asks(row) => {
                let (name, state) = (state::title_of(row), row.state.clone());
                let keep = cx.focus_handle();
                window.focus(&keep, cx);
                self.closing = Some(ClosePane {
                    terminal,
                    name,
                    state,
                    keep,
                    close: cx.focus_handle(),
                });
            }
            _ => self.send_close(terminal),
        }
        cx.notify();
    }

    /// The close goes to the pane's own machine's daemon, and its answer is read by its id.
    fn send_close(&mut self, terminal: TerminalStream) {
        let id = link::fresh_id("close");
        self.close_ids.insert(id.clone(), terminal);
        self.ask(ControlRequest::CloseTerminal { id, terminal });
    }

    /// The dialog is answered: Close sends the close, Keep it leaves the pane. The keys go back
    /// to the terminal either way.
    fn close_pane_answer(&mut self, close: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(asked) = self.closing.take() else {
            return;
        };
        if close {
            self.send_close(asked.terminal);
        }
        window.focus(&self.term_focus, cx);
        cx.notify();
    }

    /// While the dialog is open it has every key: nothing reaches a terminal or a chord.
    pub(crate) fn close_pane_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(asked) = self.closing.as_ref() else {
            return false;
        };
        let on_close = asked.close.is_focused(window);
        let (keep, close) = (asked.keep.clone(), asked.close.clone());
        match event.keystroke.key.as_str() {
            "escape" => self.close_pane_answer(false, window, cx),
            "tab" => {
                window.focus(if on_close { &keep } else { &close }, cx);
                cx.notify();
            }
            "enter" | "space" => self.close_pane_answer(on_close, window, cx),
            _ => {}
        }
        cx.stop_propagation();
        true
    }

    /// The answer to a close this window sent: the page moves off a pane that is gone, and a
    /// refusal is said on that pane's header. Not an answer to a close of ours: not taken.
    pub(crate) fn close_pane_came(
        &mut self,
        answer: &ControlResponse,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(terminal) = self.close_ids.remove(answer.request_id()) else {
            return false;
        };
        match answer {
            ControlResponse::Failed { reason, .. } => {
                self.close_said = Some((terminal, reason.clone()));
            }
            _ => {
                // The panes left, in the tab's own order, read before the list changes.
                let left: Vec<TerminalStream> = self
                    .model
                    .tree_of(terminal)
                    .leaves()
                    .into_iter()
                    .filter(|t| *t != terminal)
                    .collect();
                if self.page == Page::Session(terminal)
                    && let Some(next) = left.first()
                {
                    self.open(Page::Session(*next), window, cx);
                }
            }
        }
        cx.notify();
        true
    }

    /// The dialog: a panel over a scrim, the question, Keep it and Close.
    pub(crate) fn close_view(&mut self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(asked) = self.closing.as_ref() else {
            return div().into_any_element();
        };
        let question = format!("Close {}?", asked.name);
        let said = format!("It is {}. Closing it ends the agent.", asked.state);
        let keep = ui::pill("close-keep", "Keep it", t)
            .debug_selector(|| "close-keep".to_string())
            .track_focus(&asked.keep)
            .child("Keep it")
            .child(ui::kbd("esc", t))
            .on_click(cx.listener(|this, _, window, cx| this.close_pane_answer(false, window, cx)));
        let close = ui::pill("close-go", "Close", t)
            .debug_selector(|| "close-go".to_string())
            .track_focus(&asked.close)
            .text_color(c(t.fail_text))
            .child("Close")
            .on_click(cx.listener(|this, _, window, cx| this.close_pane_answer(true, window, cx)));
        div()
            .id("close-scrim")
            .debug_selector(|| "close-scrim".to_string())
            .absolute()
            .inset_0()
            // Every click and hover stops here; a click on it keeps the pane.
            .occlude()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px(px(12.))
            .py(px(12.))
            .bg(ca(if t.dark { 0x000000a0 } else { 0x26262640 }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_pane_answer(false, window, cx)),
            )
            .child(
                div()
                    .id("close-dialog")
                    .debug_selector(|| "close-dialog".to_string())
                    .role(Role::AlertDialog)
                    .aria_label(question.clone())
                    .w(px(420.))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .p(px(18.))
                    .rounded(px(14.))
                    .bg(c(t.pop))
                    .border_1()
                    .border_color(ca(t.line))
                    // A click inside is the panel's, never the scrim's.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(question),
                            )
                            .child(div().text_color(c(t.t1)).child(said)),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(keep)
                            .child(close),
                    ),
            )
            .into_any_element()
    }
}
