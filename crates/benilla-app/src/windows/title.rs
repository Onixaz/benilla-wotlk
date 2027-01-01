//! The titles: `CharTitles.dbc` and the active player's title fields, read by the title verbs at
//! the call through the live view; the known-titles watch's `KNOWN_TITLES_UPDATE`, which 12340
//! registers once per known-titles u64 (`0x778`, `0x780`, `0x788`), each firing the event with
//! `"player"` (`0x6cddd0`); and `SMSG_TITLE_EARNED`'s chat line.

use bevy::prelude::*;

use benilla_formats::QuestRewardTables;
use benilla_protocol::field::FIELD_PLAYER_KNOWN_TITLES;
use benilla_protocol::{ObjectFields, SessionEvent, SessionEventKind};
use benilla_ui::script::{PlayerTitles, TitleRow};

use crate::net::NetHandlerApp;
use crate::windows::quest::rewards::QuestRewardTablesRes;
use benilla_session::net::{ObjectStore, SelfPlayer};

pub(crate) struct UiTitlePlugin;

impl Plugin for UiTitlePlugin {
    fn build(&self, app: &mut App) {
        // The world text's rows, for the render's overhead names.
        app.add_systems(
            PostUpdate,
            feed_overhead_rows.in_set(crate::game_loop::RenderStep::World),
        )
        .net_handler(SessionEventKind::TitleEarned, on_title_earned);
    }
}

/// `CharTitles.dbc`'s rows in file order, as the overhead name reads them.
fn title_rows(tables: &QuestRewardTables) -> Vec<TitleRow> {
    tables.char_titles().iter().map(row_of).collect()
}

fn row_of(r: &benilla_formats::CharTitle) -> TitleRow {
    TitleRow {
        mask_id: r.mask_id,
        name: r.name.clone(),
        name1: r.name1.clone(),
    }
}

/// The row whose mask id is `mask`, the first in file order (`0x719900`).
pub(crate) fn title_row(tables: &QuestRewardTables, mask: i64) -> Option<TitleRow> {
    tables
        .char_titles()
        .iter()
        .find(|r| i64::from(r.mask_id) == mask)
        .map(row_of)
}

/// The player's title fields; `PLAYER_BYTES_3` byte 0 is the gender `GetTitleName` reads (`0x51b546`).
pub(crate) fn player_titles(fields: &ObjectFields) -> PlayerTitles {
    PlayerTitles {
        chosen: fields.player_chosen_title(),
        known: fields.player_known_titles(),
        female: fields.player_gender_byte() == Some(1),
    }
}

/// The overhead name's copy of the rows, for the world-text pass that runs without the VM.
fn feed_overhead_rows(
    tables: Option<Res<QuestRewardTablesRes>>,
    strings: Option<ResMut<crate::units::nameplates::PvpNameStrings>>,
) {
    let (Some(tables), Some(mut strings)) = (tables, strings) else {
        return;
    };
    if tables.is_changed() {
        strings.set_rows(title_rows(&tables.0));
    }
}

/// The known-titles watch an edge at `index` belongs to, 0..3; `None` off the field.
pub(crate) fn known_titles_watch(index: u16) -> Option<u16> {
    index
        .checked_sub(FIELD_PLAYER_KNOWN_TITLES)
        .filter(|&i| i < 6)
        .map(|i| i / 2)
}

/// `SMSG_TITLE_EARNED` (`0x50c520`): `NEW_TITLE_EARNED` or `OLD_TITLE_LOST` around the title filled with the player's name, added to the chat log in the handler (`0x50c70c` -> `0x509dd0`). Nothing for a mask no row has or with no player. The earn effect plays in `creature_anim`.
fn on_title_earned(In(ev): In<SessionEvent>, world: &mut World) {
    let SessionEvent::TitleEarned { mask_id, earned } = ev else {
        return;
    };
    // The player and the row first (`0x50c59a`, `0x50c5a2`): with either missing there is no line,
    // and no name is asked.
    let Ok(Some((me, row, female))) = world.run_system_cached_with(earned_title_row, mask_id)
    else {
        return;
    };
    // Then our name with `follow` on (`0x50c5cc`, `0x50c5e7`, `0x50c60d`, `0x50c61b` ->
    // `0x72a000`): under an image aura it is the aura's caster's (out of view by guid, `0x72a18a`
    // -> `0x74d750`); while it is not cached, the unit name's text for a unit it cannot name
    // (`0x72a24d`-`0x72a267`).
    let name = crate::units::nameplates::world_unit_text(world, me, true);
    let Some(title) = benilla_ui::script::chosen_title_name(
        |_| Some(row),
        mask_id as i32,
        female,
        0,
        &name,
        |_| None,
    ) else {
        return;
    };
    let key = if earned {
        "NEW_TITLE_EARNED"
    } else {
        "OLD_TITLE_LOST"
    };
    let Some(template) = crate::ui_host::script::live::with_live_world(world, |s| {
        crate::windows::chat::combat::global_string(s, key).unwrap_or_default()
    }) else {
        return;
    };
    crate::windows::chat::add_chat_line_now(world, 0, template.replacen("%s", &title, 1));
}

/// Our player's guid, the row `mask_id` names (`0x719900`) and our gender (`PLAYER_BYTES_3` byte
/// 0): `None` with no player or no row (`0x50c59a`, `0x50c5a2`), or for a mask id not above 0.
fn earned_title_row(
    In(mask_id): In<u32>,
    tables: Option<Res<QuestRewardTablesRes>>,
    self_q: Query<(&benilla_session::net::Guid, &ObjectStore), With<SelfPlayer>>,
) -> Option<(u64, TitleRow, bool)> {
    let tables = tables?;
    let (guid, store) = self_q.iter().next()?;
    let mask = mask_id as i32;
    if mask <= 0 {
        return None;
    }
    let row = title_row(&tables.0, i64::from(mask))?;
    Some((guid.0, row, store.0.player_gender_byte() == Some(1)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::names::NameCache;
    use benilla_session::net::{ClientCommand, GuidIndex, NetCommands};
    use bevy::ecs::system::RunSystemOnce;

    const IMAGE_SPELL: u32 = 58836;

    fn player_guid(counter: u64) -> u64 {
        counter | (u64::from(benilla_protocol::guid::HIGH_PLAYER) << 48)
    }

    /// The handler's inputs without stock data: our player `me` in view, one `CharTitles.dbc` row
    /// (mask 1), the two lines' strings, and the receiver of what is sent.
    fn title_world(me: u64) -> (World, crossbeam_channel::Receiver<ClientCommand>) {
        let mut world = World::new();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        world.init_resource::<crate::windows::chat::ChatLog>();
        world.init_resource::<NameCache>();
        world.init_resource::<crate::units::names::NameWaits>();
        world.init_resource::<GuidIndex>();
        let (tx, rx) = crossbeam_channel::unbounded();
        world.insert_resource(NetCommands(tx));
        world.insert_resource(QuestRewardTablesRes(
            QuestRewardTables::from_rows(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
            )
            .with_char_titles(vec![benilla_formats::CharTitle {
                id: 1,
                name: "%s the Patient".into(),
                name1: "%s the Patient".into(),
                mask_id: 1,
            }]),
        ));
        let script = benilla_ui::script::UiScript::new().unwrap();
        script
            .run(r#"NEW_TITLE_EARNED = "Earned: %s" OLD_TITLE_LOST = "Lost: %s""#)
            .unwrap();
        world.insert_non_send_resource(script);
        let held = world
            .spawn((
                benilla_session::net::Guid(me),
                ObjectStore::default(),
                SelfPlayer,
            ))
            .id();
        world.resource_mut::<GuidIndex>().0.insert(me, held);
        (world, rx)
    }

    fn lines(world: &World) -> Vec<String> {
        world
            .resource::<crate::windows::chat::ChatLog>()
            .pending_events()
            .into_iter()
            .map(|(_, text)| text)
            .collect()
    }

    fn name_queries(rx: &crossbeam_channel::Receiver<ClientCommand>) -> Vec<u64> {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::NameQuery { guid } => Some(guid),
                _ => None,
            })
            .collect()
    }

    fn earned(world: &mut World, mask_id: u32) {
        let ev = SessionEvent::TitleEarned {
            mask_id,
            earned: true,
        };
        world.run_system_once_with(on_title_earned, ev).unwrap();
    }

    /// `0x50c520` takes our player and the title's row first (`0x50c59a`, `0x50c5a2`) and only then
    /// reads our name (`0x72a000`, which asks on a miss): a mask id no row has gives no line and
    /// sends no name query, even with our name not cached. A known row with the name not cached asks
    /// once, and the line shows the unit name's text for a name it lacks: `UNKNOWNOBJECT` through
    /// the string lookup, else "Unknown Being" (`0x72a24d`-`0x72a267`).
    #[test]
    fn an_unknown_title_asks_no_name() {
        let me = player_guid(1);
        let (mut world, rx) = title_world(me);
        earned(&mut world, 99);
        assert!(lines(&world).is_empty(), "no row: no line");
        assert_eq!(
            name_queries(&rx),
            Vec::<u64>::new(),
            "no row: nothing asked"
        );
        earned(&mut world, 0);
        assert_eq!(
            name_queries(&rx),
            Vec::<u64>::new(),
            "mask 0: nothing asked"
        );
        earned(&mut world, 1);
        assert_eq!(name_queries(&rx), vec![me], "a row: our name is asked");
        assert_eq!(
            lines(&world),
            ["Earned: Unknown Being the Patient"],
            "no UNKNOWNOBJECT while not cached"
        );
        world
            .non_send_resource::<benilla_ui::script::UiScript>()
            .run(r#"UNKNOWNOBJECT = "Unknown" UNKNOWNOBJECT_P1 = "Someone""#)
            .unwrap();
        earned(&mut world, 1);
        assert_eq!(
            lines(&world)[1],
            "Earned: Someone the Patient",
            "the plural twin first"
        );
    }

    /// The title line names our player with `follow` on (`0x50c5cc`, `0x50c5e7`, `0x50c60d`,
    /// `0x50c61b` -> `0x72a000`): under an applied aura 279 (`SPELL_AURA_INITIALIZE_IMAGES`) the
    /// title carries its caster's name.
    #[test]
    fn the_title_line_names_us_by_our_image_auras_caster() {
        let (me, mage) = (player_guid(1), player_guid(2));
        let (mut world, _rx) = title_world(me);
        world
            .resource_mut::<NameCache>()
            .insert_player(me, "Probesix".into(), None);
        world
            .resource_mut::<NameCache>()
            .insert_player(mage, "Jaina".into(), None);
        earned(&mut world, 1);
        assert_eq!(lines(&world), ["Earned: Probesix the Patient"]);
        let held = world.resource::<GuidIndex>().0[&me];
        world
            .entity_mut(held)
            .insert(crate::units::unit_auras::UnitAuras::of(
                mage,
                &[(0, IMAGE_SPELL, 0x1)],
            ));
        world.insert_resource(crate::windows::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(
                [(
                    IMAGE_SPELL,
                    benilla_formats::SpellDisplay {
                        effect_apply_aura: [279, 0, 0],
                        ..Default::default()
                    },
                )]
                .into_iter()
                .collect(),
            ),
            ..crate::windows::action::Spells::empty_for_tests()
        });
        earned(&mut world, 1);
        assert_eq!(
            lines(&world),
            ["Earned: Probesix the Patient", "Earned: Jaina the Patient"],
            "the title carries the caster's name"
        );
    }

    /// Our image aura's caster out of view is named by guid (`0x72a18a` -> `0x74d750`): the
    /// title carries its name joined with its realm (`0x4fd220`).
    #[test]
    fn the_title_line_names_an_out_of_view_caster_with_its_realm() {
        let (me, mage) = (player_guid(1), player_guid(2));
        let (mut world, _rx) = title_world(me);
        world
            .resource_mut::<NameCache>()
            .insert_player(me, "Probesix".into(), None);
        world
            .resource_mut::<NameCache>()
            .insert_player(mage, "Jaina".into(), None);
        world
            .resource_mut::<NameCache>()
            .set_player_realm(mage, "Dalaran".into());
        let held = world.resource::<GuidIndex>().0[&me];
        world
            .entity_mut(held)
            .insert(crate::units::unit_auras::UnitAuras::of(
                mage,
                &[(0, IMAGE_SPELL, 0x1)],
            ));
        world.insert_resource(crate::windows::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(
                [(
                    IMAGE_SPELL,
                    benilla_formats::SpellDisplay {
                        effect_apply_aura: [279, 0, 0],
                        ..Default::default()
                    },
                )]
                .into_iter()
                .collect(),
            ),
            ..crate::windows::action::Spells::empty_for_tests()
        });
        earned(&mut world, 1);
        assert_eq!(lines(&world), ["Earned: Jaina-Dalaran the Patient"]);
    }

    #[test]
    fn each_known_titles_u64_is_one_watch() {
        assert_eq!(known_titles_watch(FIELD_PLAYER_KNOWN_TITLES - 1), None);
        assert_eq!(known_titles_watch(FIELD_PLAYER_KNOWN_TITLES), Some(0));
        assert_eq!(known_titles_watch(FIELD_PLAYER_KNOWN_TITLES + 1), Some(0));
        assert_eq!(known_titles_watch(FIELD_PLAYER_KNOWN_TITLES + 5), Some(2));
        assert_eq!(known_titles_watch(FIELD_PLAYER_KNOWN_TITLES + 6), None);
    }
}
