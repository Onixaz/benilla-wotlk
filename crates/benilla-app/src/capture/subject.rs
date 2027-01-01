//! The lighting matrix's subject: one creature or chest spawned through the live path at its
//! scenario's spot once the scene is resident, as the wire would spawn it.

use super::*;
use scenarios::Subject;

/// The matrix's creature, the Timber Wolf (vmangos `creature_template` 69: level 2, faction
/// template 32, display 604).
const WOLF_ENTRY: u32 = 69;
const WOLF_GUID: u64 = (0xF130u64 << 48) | ((WOLF_ENTRY as u64) << 24) | 0x69;
const WOLF_DISPLAY: u32 = 604;
const WOLF_FACTION: u32 = 32;

/// The matrix's chest: `GameObjectDisplayInfo` 259, `TreasureChest01.mdx`. GameObject guids carry
/// the `0xF110` high word; the default descriptor holds the closed rest pose.
const CHEST_DISPLAY: u32 = 259;
const CHEST_GUID: u64 = (0xF110u64 << 48) | 0x744;

/// A subject's Bevy yaw, facing the `front` camera on the sun's bearing (azimuth 45°), so `front`
/// shows the lit side and `rear` the unlit one.
const SUBJECT_YAW: f32 = 2.36;

/// Spawn the scenario's subject once, when every streamed tile is resident.
pub(super) fn seed_subject(
    mut ctx: ResMut<CaptureCtx>,
    mut commands: Commands,
    progress: Res<WorldLoadProgress>,
) {
    let Some(Subject { kind, at }) = ctx.scenario.and_then(|s| s.subject) else {
        return;
    };
    if ctx.subject_seeded || !(progress.total > 0 && progress.ready == progress.total) {
        return;
    }
    ctx.subject_seeded = true;
    use benilla_protocol::messages::ObjectFields;
    let transform = Transform {
        translation: wow_to_bevy(at),
        rotation: Quat::from_rotation_y(SUBJECT_YAW),
        ..default()
    };
    match kind {
        SubjectKind::Creature => {
            commands.spawn((
                benilla_session::net::Guid(WOLF_GUID),
                benilla_session::net::NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: Some(WOLF_DISPLAY),
                    scale: 1.0,
                },
                benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_LEVEL, 2),
                    (
                        benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE,
                        WOLF_FACTION,
                    ),
                ])),
                transform,
                Visibility::default(),
            ));
        }
        SubjectKind::Chest => {
            commands.spawn((
                benilla_session::net::Guid(CHEST_GUID),
                benilla_session::net::NetEntity {
                    kind: benilla_protocol::EntityKind::GameObject,
                    display_id: Some(CHEST_DISPLAY),
                    scale: 1.0,
                },
                benilla_session::net::ObjectStore(ObjectFields::default()),
                transform,
                Visibility::default(),
            ));
        }
    }
}
