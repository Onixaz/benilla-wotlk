//! [`feed_actions`] drains the sound half of the lines the VM's verbs showed in their call.

use super::MessageSink;

#[allow(clippy::type_complexity)] // a Bevy system's full input set
pub(super) fn feed_actions(mut script: crate::ui_script::InTurn, mut sink: MessageSink) {
    let Some(mut script) = script.turn() else {
        return;
    };

    // The sound half of the lines verbs displayed inline, their events already fired in the call.
    for key in script.take_message_sounds() {
        if let Some(record) = benilla_ui::messages::by_key(key) {
            sink.sounds.push(record);
        }
    }
}
