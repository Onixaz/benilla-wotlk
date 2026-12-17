//! The transfer packets' client side: `SMSG_TRANSFER_PENDING`'s control clear, the refusal line of `SMSG_TRANSFER_ABORTED` (12340 `0x403910`, a `TRANSFER_ABORT_*` GlobalString for the reason, filled with the map's name and shown as `CHAT_MSG_SYSTEM`), and the steps of a dynamic-difficulty change (`SMSG_CHANGEPLAYER_DIFFICULTY_RESULT`, `0x52c460`), each raised in its handler.

use bevy::prelude::*;

use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_formats::MapDifficulty;
use benilla_protocol::messages::DifficultyChangeResult;
use benilla_protocol::{SessionEvent, SessionEventKind};

use crate::net::NetHandlerApp;
use crate::ui_action::signals::SignalSink;
use crate::ui_action::{FillArg, UiError};
use crate::ui_chat::{ChatEvent, ChatEventKind};

/// `MapDifficulty.dbc`, for the difficulty refusal's own message; empty without client data.
#[derive(Resource, Default)]
pub(crate) struct MapDifficulties(pub(crate) Vec<MapDifficulty>);

pub(crate) struct UiTransferPlugin;

impl Plugin for UiTransferPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<MapDifficulties>()
            .net_handler(SessionEventKind::TransferPending, on_transfer_pending)
            .net_handler(SessionEventKind::TransferAborted, on_transfer_aborted)
            .net_handler(
                SessionEventKind::DifficultyChangeResult,
                on_difficulty_change,
            )
            .add_systems(Startup, load_map_difficulties.after(AssetSet::Open));
    }
}

fn load_map_difficulties(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_map_difficulties(&mut chain)
    };
    match loaded {
        Ok(rows) => commands.insert_resource(MapDifficulties(rows)),
        Err(e) => {
            warn!("ui_transfer: MapDifficulty.dbc failed — difficulty refusals fall back: {e:#}")
        }
    }
}

/// `SMSG_TRANSFER_PENDING` clears the client controls first (`0x4014ce` -> `0x5194c0`): the cursor cleared (`0x5194c4` -> `0x519280`), its signal raised at once, then our casts (`0x5194cc`), our own spell's targeting cursor first, as the handler's next step. The screen is [`crate::loading_screen`]'s, off the same latch.
fn on_transfer_pending(In(ev): In<SessionEvent>, world: &mut World) {
    if !matches!(ev, SessionEvent::TransferPending { .. }) {
        return;
    }
    crate::ui_script::live::with_live_world(world, |script| script.clear_cursor_payload());
    crate::spell::targeting::stop_own_spell_cursor_in_world(world);
    crate::net::handlers::step(world, cancel_player_spells, ());
}

/// The control clear's cast cancel (`0x5194cc` -> `0x809ac0`, which cancels through `0x806390` -> `0x806200`), its cast-bar end in the handler's turn.
pub(crate) fn cancel_player_spells(
    mut ui: ResMut<crate::ui_script::live::UiEvents>,
    mut cancel: crate::spell::SelfCancel,
) {
    cancel.cancel_player_spells();
    cancel.press.defer(&mut ui);
}

/// `SMSG_CHANGEPLAYER_DIFFICULTY_RESULT` by its jump table (`0x52c484`), including result 6's
/// cooldown deadline (`[0xbd1984]`).
#[allow(clippy::too_many_arguments)]
fn on_difficulty_change(
    In(ev): In<SessionEvent>,
    mut group: ResMut<crate::ui_party::GroupState>,
    mut ui: ResMut<crate::ui_script::live::UiEvents>,
    mut screen: ResMut<crate::loading_screen::LoadingScreen>,
    instance: Option<Res<crate::ui_instance::InstanceState>>,
    difficulties: Res<MapDifficulties>,
    time: Res<Time<Real>>,
) {
    let SessionEvent::DifficultyChangeResult(result) = ev else {
        return;
    };
    debug!("ui_transfer: difficulty change result {result:?}");
    match result {
        DifficultyChangeResult::Stored(dynamic) => {
            group.difficulties.dynamic = dynamic;
        }
        DifficultyChangeResult::Started(cooldown_secs) => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64);
            group.difficulty_cooldown_until = Some(now + i64::from(cooldown_secs));
            // The game UI's map (`0x52c573`).
            let map = instance.as_deref().and_then(|i| i.ui_map());
            screen.raise_for_difficulty_change(map, time.elapsed_secs());
        }
        // The screen released (`0x52c58d`), then `PLAYER_DIFFICULTY_CHANGED` (`0x52c5a5`), then `ERR_PLAYER_DIFFICULTY_CHANGED_S` with `PLAYER_DIFFICULTYn`, one past the stored difficulty (`0x52c5d7`).
        DifficultyChangeResult::Done => {
            screen.release_difficulty_change();
            ui.fire("PLAYER_DIFFICULTY_CHANGED", Vec::new());
            ui.line(UiError::args(
                "ERR_PLAYER_DIFFICULTY_CHANGED_S",
                vec![FillArg::Global(format!(
                    "PLAYER_DIFFICULTY{}",
                    u32::from(group.difficulties.dynamic) + 1
                ))],
            ));
        }
        // The row's message as a system line (`0x52c641`).
        DifficultyChangeResult::MapMessage(id) => {
            let message = difficulties
                .0
                .iter()
                .find(|row| row.id as u32 == id)
                .map(|row| row.message.clone())
                .filter(|m| !m.is_empty());
            if let Some(message) = message {
                ui.chat(ChatEvent::text_only(ChatEventKind::System, message).into());
            }
        }
        // The refusal's line in the handler's turn (`0x52c4e9`-`0x52c5e9`).
        other => {
            if let Some(line) = difficulty_refusal(other) {
                ui.line(line);
            }
        }
    }
}

/// `ChangePlayerDifficulty` past its map and raid-leader check (`0x52d8d0`): shows the cooldown
/// error while `[0xbd1984]` has not elapsed, else sends `CMSG_CHANGEPLAYER_DIFFICULTY` (`0x1fd`).
pub(crate) fn change_player_difficulty(
    world: &mut World,
    vm: &mut benilla_ui::script::UiScript,
    difficulty: u32,
) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let rem = world
        .get_resource::<crate::ui_party::GroupState>()
        .and_then(|g| g.difficulty_cooldown_remaining_at(now));
    if let Some(secs) = rem {
        crate::ui_action::show_line_with_vm(
            world,
            vm,
            "ui_transfer",
            UiError::args(
                "ERR_DIFFICULTY_CHANGE_COOLDOWN_S",
                vec![FillArg::Duration(u64::from(secs) * 1000)],
            ),
        );
        return;
    }
    if let Some(net) = world.get_resource::<crate::net::NetCommands>() {
        let _ = net
            .0
            .send(crate::net::ClientCommand::ChangePlayerDifficulty { difficulty });
    }
}

/// The refusal arms' error-display messages (`0x52c4e9`-`0x52c5e9`).
fn difficulty_refusal(result: DifficultyChangeResult) -> Option<UiError> {
    let key = match result {
        DifficultyChangeResult::Cooldown(seconds) => {
            return Some(UiError::args(
                "ERR_DIFFICULTY_CHANGE_COOLDOWN_S",
                vec![FillArg::Duration(u64::from(seconds) * 1000)],
            ));
        }
        DifficultyChangeResult::Refused(2) => "ERR_DIFFICULTY_CHANGE_WORLDSTATE",
        DifficultyChangeResult::Refused(3) => "ERR_DIFFICULTY_CHANGE_ENCOUNTER",
        DifficultyChangeResult::Refused(4) => "ERR_DIFFICULTY_CHANGE_COMBAT",
        DifficultyChangeResult::Refused(5) => "ERR_DIFFICULTY_CHANGE_PLAYER_BUSY",
        DifficultyChangeResult::Refused(7) => "ERR_DIFFICULTY_CHANGE_ALREADY_STARTED",
        _ => return None,
    };
    Some(UiError::key(key))
}

/// `SMSG_TRANSFER_ABORTED` (`0x403910`): the refusal's system line at the handler.
fn on_transfer_aborted(In(ev): In<SessionEvent>, world: &mut World) {
    if let SessionEvent::TransferAborted { map, reason, arg } = ev {
        if let Some(text) = abort_line(world, map, reason, arg) {
            crate::ui_chat::add_chat_line_now(world, 0, text);
        }
    }
}

/// What a reason shows: a GlobalString token, or `MapDifficulty.dbc`'s own message.
#[derive(Debug, PartialEq, Eq)]
enum AbortText {
    Token(String),
    Literal(String),
}

/// The reason's text by the handler's jump table (`0x403974`, table `0x403b2c`); 0, 5 and past 16
/// show nothing. A difficulty refusal takes the `(map, difficulty)` row's message, else
/// `TRANSFER_ABORT_DIFFICULTY<difficulty + 1>` (`0x403a2d`-`0x403a65`).
fn abort_text(
    reason: u8,
    arg: Option<u8>,
    difficulty_message: impl FnOnce(u8) -> Option<String>,
) -> Option<AbortText> {
    let token = |t: &str| Some(AbortText::Token(t.to_string()));
    let arg = arg.unwrap_or(0);
    match reason {
        1 => token("TRANSFER_ABORT_ERROR"),
        2 => token("TRANSFER_ABORT_MAX_PLAYERS"),
        3 | 12..=14 => token("TRANSFER_ABORT_NOT_FOUND"),
        4 => token("TRANSFER_ABORT_TOO_MANY_INSTANCES"),
        6 => token("TRANSFER_ABORT_ZONE_IN_COMBAT"),
        7 => token(&format!("TRANSFER_ABORT_INSUF_EXPAN_LVL{arg}")),
        8 => match difficulty_message(arg).filter(|m| !m.is_empty()) {
            Some(message) => Some(AbortText::Literal(message)),
            None => token(&format!("TRANSFER_ABORT_DIFFICULTY{}", u32::from(arg) + 1)),
        },
        9 => token(&format!("TRANSFER_ABORT_UNIQUE_MESSAGE{arg}")),
        10 => token("TRANSFER_ABORT_TOO_MANY_REALM_INSTANCES"),
        11 => token("TRANSFER_ABORT_NEED_GROUP"),
        15 => token("TRANSFER_ABORT_REALM_ONLY"),
        16 => token("TRANSFER_ABORT_MAP_NOT_ALLOWED"),
        _ => None,
    }
}

/// The refusal's line, the text's `%s` the map's `Map.dbc` name (`[map+0x14]`, `0x403acc`), read off the VM's strings at the handler. A map with no row, or text that resolves empty, shows nothing (`0x40395e`, `0x403ac5`-`0x403aca`).
fn abort_line(world: &World, map: u32, reason: u8, arg: Option<u8>) -> Option<String> {
    let Some(name) = world
        .get_resource::<benilla_assets::MapCatalogRes>()
        .and_then(|c| c.0.name(map))
    else {
        debug!("ui_transfer: map {map} has no Map.dbc row — no line");
        return None;
    };
    let message = |difficulty: u8| {
        world.get_resource::<MapDifficulties>().and_then(|d| {
            benilla_formats::find_map_difficulty(&d.0, map as i32, i32::from(difficulty))
                .map(|row| row.message.clone())
        })
    };
    let template = match abort_text(reason, arg, message)? {
        AbortText::Token(key) => world
            .get_non_send_resource::<benilla_ui::script::UiScript>()?
            .lua()
            .globals()
            .get::<String>(key)
            .ok(),
        AbortText::Literal(text) => Some(text),
    };
    let Some(template) = template.filter(|t| !t.is_empty()) else {
        debug!("ui_transfer: reason {reason} on map {map} resolves to nothing — no line");
        return None;
    };
    Some(benilla_ui::strings::fill(
        &template,
        &[benilla_ui::strings::Arg::S(name)],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A started difficulty change raises the screen over the game UI's map (`0x52c573`), not the object manager's.
    #[test]
    fn a_started_difficulty_change_raises_over_the_ui_map() {
        use bevy::ecs::system::RunSystemOnce;
        let raise = |ui_map: Option<u32>| {
            let mut world = World::new();
            world.init_resource::<crate::ui_party::GroupState>();
            world.init_resource::<crate::ui_script::live::UiEvents>();
            world.init_resource::<crate::loading_screen::LoadingScreen>();
            world.init_resource::<MapDifficulties>();
            world.init_resource::<Time<Real>>();
            world.init_resource::<crate::ui_instance::InstanceState>();
            if let Some(map) = ui_map {
                crate::ui_instance::load_map(&mut world, map);
            }
            world.insert_resource(crate::net::LoadedMap(Some(571)));
            world
                .run_system_once_with(
                    on_difficulty_change,
                    SessionEvent::DifficultyChangeResult(DifficultyChangeResult::Started(0)),
                )
                .unwrap();
            world
                .resource::<crate::loading_screen::LoadingScreen>()
                .map()
        };
        assert_eq!(raise(Some(36)), Some(36), "the UI's map");
        assert_eq!(raise(None), None, "no UI map before its first load");
    }

    fn token(t: &str) -> Option<AbortText> {
        Some(AbortText::Token(t.into()))
    }

    /// The jump table's arms (`0x403b2c`): the shared not-found text, the numbered families, and
    /// silence for 0, 5 and past 16.
    #[test]
    fn each_reason_names_its_global_string() {
        let none = |_| None;
        assert_eq!(
            abort_text(2, None, none),
            token("TRANSFER_ABORT_MAX_PLAYERS")
        );
        for reason in [3, 12, 13, 14] {
            assert_eq!(
                abort_text(reason, None, none),
                token("TRANSFER_ABORT_NOT_FOUND")
            );
        }
        assert_eq!(
            abort_text(7, Some(2), none),
            token("TRANSFER_ABORT_INSUF_EXPAN_LVL2")
        );
        assert_eq!(
            abort_text(9, Some(1), none),
            token("TRANSFER_ABORT_UNIQUE_MESSAGE1")
        );
        assert_eq!(
            abort_text(16, None, none),
            token("TRANSFER_ABORT_MAP_NOT_ALLOWED")
        );
        for reason in [0, 5, 17, 255] {
            assert_eq!(abort_text(reason, None, none), None, "{reason}");
        }
    }

    /// The refusal arms name their texts; the cooldown fills a duration, the steps none.
    #[test]
    fn each_difficulty_refusal_names_its_message() {
        use DifficultyChangeResult as R;
        let key = |r| difficulty_refusal(r).map(|e| e.key);
        assert_eq!(key(R::Refused(2)), Some("ERR_DIFFICULTY_CHANGE_WORLDSTATE"));
        assert_eq!(key(R::Refused(3)), Some("ERR_DIFFICULTY_CHANGE_ENCOUNTER"));
        assert_eq!(key(R::Refused(4)), Some("ERR_DIFFICULTY_CHANGE_COMBAT"));
        assert_eq!(
            key(R::Refused(5)),
            Some("ERR_DIFFICULTY_CHANGE_PLAYER_BUSY")
        );
        assert_eq!(
            key(R::Refused(7)),
            Some("ERR_DIFFICULTY_CHANGE_ALREADY_STARTED")
        );
        assert_eq!(
            difficulty_refusal(R::Cooldown(90)),
            Some(UiError::args(
                "ERR_DIFFICULTY_CHANGE_COOLDOWN_S",
                vec![FillArg::Duration(90_000)]
            ))
        );
        for step in [
            R::Stored(1),
            R::Started(5),
            R::Done,
            R::MapMessage(3),
            R::Other(10),
        ] {
            assert_eq!(key(step), None, "{step:?}");
        }
    }

    /// A difficulty refusal shows the row's message when it has one, else the numbered text one
    /// past the 0-based difficulty.
    #[test]
    fn a_difficulty_refusal_prefers_the_rows_message() {
        assert_eq!(
            abort_text(8, Some(1), |d| (d == 1).then(|| "row text".to_string())),
            Some(AbortText::Literal("row text".into()))
        );
        assert_eq!(
            abort_text(8, Some(1), |_| Some(String::new())),
            token("TRANSFER_ABORT_DIFFICULTY2")
        );
        assert_eq!(
            abort_text(8, Some(0), |_| None),
            token("TRANSFER_ABORT_DIFFICULTY1")
        );
    }
}
