//! The daily-quest slots' watch (`0x6d9f20`).

use bevy::prelude::*;

use crate::frames::chat::LineArg;
use crate::ui_host::script::live::UiEvents;
use benilla_session::net::{ObjectStore, SelfPlayer};

/// The latch of an all-free day already told (`0xc9ec6c`), so a reset's many slots print one line.
#[derive(Resource, Default)]
struct FreshDayTold(bool);

/// One moved daily slot of ours: every giver's status asked again (`0x6d9f67`), then the dailies left
/// of the 25 as a system line (`0x6da057`), an all-free day's once.
pub(crate) fn slot_watch(world: &mut World) {
    crate::units::quest_markers::ask_all(world);
    let mut me = world.query_filtered::<&ObjectStore, With<SelfPlayer>>();
    let Some(done) = me
        .iter(world)
        .next()
        .map(|s| s.0.player_daily_quests_completed())
    else {
        return;
    };
    let told = world.get_resource_or_init::<FreshDayTold>().0;
    if done == 0 && told {
        return;
    }
    world.resource_mut::<FreshDayTold>().0 = done == 0;
    let left = super::DAILY_QUEST_CAP - i64::from(done);
    if let Some(mut ui) = world.get_resource_mut::<UiEvents>() {
        if left == 0 {
            ui.system_line("NO_DAILY_QUESTS_REMAINING", Vec::new());
        } else {
            ui.system_line("DAILY_QUESTS_REMAINING", vec![LineArg::D(left)]);
        }
    }
}
