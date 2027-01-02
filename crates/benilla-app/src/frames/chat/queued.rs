//! The chat's own steps on the handler queue ([`UiEvents`]): a line through the chat add, and a
//! system line filled from the VM's template, each in turn with the events around it.

use bevy::prelude::*;

use benilla_ui::script::UiScript;

use super::feed::{add_now, ChatLine};
use crate::ui_host::script::live::{QueuedStep, UiEvents};

/// An argument a system line's template takes.
pub(crate) enum LineArg {
    S(String),
    D(i64),
}

/// A system chat line, its template read off the VM and filled (`0x5498f6`, `0x5cfb20`).
struct SystemLine(&'static str, Vec<LineArg>);

/// A chat line goes through the chat add at its step (`0x509dd0` runs inside its caller).
impl QueuedStep for ChatLine {
    fn run(self: Box<Self>, world: &mut World) {
        add_now(world, *self);
    }

    #[cfg(test)]
    fn name(&self) -> &'static str {
        "<chat>"
    }
}

impl QueuedStep for SystemLine {
    fn run(self: Box<Self>, world: &mut World) {
        system_line(world, self.0, &self.1);
    }

    #[cfg(test)]
    fn name(&self) -> &'static str {
        self.0
    }
}

impl UiEvents {
    /// Add the system chat line `key`'s template names, filled with `args` as the handler runs.
    pub(crate) fn system_line(&mut self, key: &'static str, args: Vec<LineArg>) {
        self.step(SystemLine(key, args));
    }

    /// Add `line` through the chat add in turn with the events around it (`0x509dd0`).
    pub(crate) fn chat(&mut self, line: ChatLine) {
        self.step(line);
    }

    /// The kind and text of every chat event line queued, in order.
    #[cfg(test)]
    pub(crate) fn chat_events(
        &self,
    ) -> Vec<(
        Option<benilla_ui::frames::chat::event::ChatEventKind>,
        String,
    )> {
        self.steps()
            .filter_map(|line| match line {
                ChatLine::Event(e) => Some((e.kind, e.text.clone())),
                _ => None,
            })
            .collect()
    }

    /// The text of every chat event line queued, in order.
    #[cfg(test)]
    pub(crate) fn chat_texts(&self) -> Vec<String> {
        self.chat_events().into_iter().map(|(_, t)| t).collect()
    }

    /// Every chat line queued, taken in order; the rest stays.
    #[cfg(test)]
    pub(crate) fn take_chat(&mut self) -> Vec<ChatLine> {
        self.take_steps(|_| true)
    }
}

/// A handler's system line added at its step (`0x5498f6`, `0x5cfb20` -> `0x509dd0`): its template
/// read off the VM and filled, then recorded and its `CHAT_MSG_SYSTEM` raised before the handler's
/// next step; a missing or empty template adds nothing.
fn system_line(world: &mut World, key: &'static str, args: &[LineArg]) {
    use benilla_ui::strings::Arg;
    let args: Vec<Arg> = args
        .iter()
        .map(|a| match a {
            LineArg::S(s) => Arg::S(s),
            LineArg::D(d) => Arg::D(*d),
        })
        .collect();
    let text = world
        .get_non_send_resource::<UiScript>()
        .and_then(|script| super::combat::global_string(script, key))
        .map(|t| benilla_ui::strings::fill(&t, &args))
        .filter(|t| !t.is_empty());
    if let Some(text) = text {
        super::add_chat_line_now(world, 0, text);
    }
}
