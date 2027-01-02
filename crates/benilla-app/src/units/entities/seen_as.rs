//! Humanoids seen as a creature: while our player holds an aura of type 233 (Beer Goggles,
//! Underbelly Elixir, Turkey Vision), each humanoid that passes `0x72cc30` is drawn as one of the
//! creature template's displays, as the unit's update does (`0x72e270`, from `0x73439b`). The
//! drawn display moves `NetEntity::display_id` alone, so `UNIT_FIELD_DISPLAYID` still sets the
//! model scale (`0x72cbb0`) and the native display the collision box (`0x726053`).

use benilla_formats::{Reaction, SpellDisplay};
use benilla_protocol::EntityKind;
use bevy::prelude::*;

use crate::target::{party_of, reaction_from_player, Factions};
use crate::units::creature_anim::spell_visual::spell_visual_id;
use crate::units::creature_anim::{KitPush, PlaySeq, SpellVisuals};
use crate::units::creature_type::CreatureTypeSources;
use crate::units::names::NameCache;
use benilla_session::net::{Guid, NetCommands, NetEntity, ObjectStore, Reputations, SelfPlayer};

/// The aura type the reference's own-aura walk hands to `0x6d73b0` (`0x7249fc`, `0x71ea00`).
const SPELL_AURA_CREATURE_VISION: u32 = 233;
/// `CreatureType.dbc` id 7, the one type `0x72cc30` changes (`0x72cc38`).
const HUMANOID: u32 = 7;

/// What our aura shows humanoids as: the creature entry (`0xc9eab0`, 0 for none) and MiscValueB
/// bit 0, which limits it to hostile players (`0xc9eab4`).
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq)]
pub(crate) struct CreatureVision {
    entry: u32,
    players_only: bool,
}

/// Our aura of `spell` came or went and left `vision`: every unit that passes it plays the spell's
/// target impact kit (`0x6d73d0` over the objects, `0x6d7320`), its end over every humanoid.
#[derive(Message, Clone, Copy, Debug, PartialEq)]
pub(crate) struct VisionMoved {
    vision: CreatureVision,
    spell: u32,
}

impl CreatureVision {
    /// One of our auras came or went. The last one added stands, and any removal clears it,
    /// whatever else we hold (`0x71ea00` stores zeros). The move, for a spell of the type.
    pub(crate) fn aura_moved(
        &mut self,
        id: u32,
        spell: &SpellDisplay,
        removed: bool,
    ) -> Option<VisionMoved> {
        let mut moved = None;
        for (i, &aura) in spell.effect_apply_aura.iter().enumerate() {
            if aura != SPELL_AURA_CREATURE_VISION {
                continue;
            }
            let entry = u32::try_from(spell.effect_misc_value[i]).unwrap_or(0);
            *self = if removed || entry == 0 {
                Self::default()
            } else {
                Self {
                    entry,
                    players_only: spell.effect_misc_value_b[i] & 1 != 0,
                }
            };
            moved = Some(VisionMoved {
                vision: *self,
                spell: id,
            });
        }
        moved
    }
}

/// The creature a unit is drawn as: the entry it wears (`[unit+0x9d0]`) and its own pick of that
/// template's displays (`[unit+0x9d4]`).
#[derive(Component, Clone, Copy, Debug, PartialEq)]
#[component(storage = "SparseSet")]
pub(crate) struct SeenAsCreature {
    entry: u32,
    display: u32,
}

impl SeenAsCreature {
    /// The display drawn in place of the unit's own: only while its displayed and native displays
    /// match, so a morphed or shapeshifted unit keeps its form (`0x72d94a`-`0x72d966`).
    pub(super) fn display_over(&self, store: &ObjectStore) -> Option<u32> {
        (self.display != 0 && store.0.unit_displayid() == store.0.unit_native_displayid())
            .then_some(self.display)
    }

    #[cfg(test)]
    pub(super) fn showing(display: u32) -> Self {
        Self { entry: 1, display }
    }

    /// Whether a creature's display stands in the field, which closes the native-display leg of
    /// the form gate (`0x7202f7`).
    pub(super) fn has_display(&self) -> bool {
        self.display != 0
    }
}

/// Who is changed (`0x72cc30`): a humanoid other than our own player; under MiscValueB bit 0 only
/// a player, and one our reaction toward is hostile or worse (`0x514080`).
fn is_changed_unit(
    vision: CreatureVision,
    creature_type: u32,
    own: bool,
    player: bool,
    reaction: impl FnOnce() -> u8,
) -> bool {
    creature_type == HUMANOID
        && !own
        && (!vision.players_only || player && reaction() <= Reaction::Hostile as u8)
}

/// One of the template's set displays (`0x72e2d9`-`0x72e317`): the roll is taken over their count
/// and indexes the four slots from the first. `None` with none set.
fn pick_display(slots: [u32; 4], roll: u32) -> Option<u32> {
    let set = slots.iter().filter(|&&d| d != 0).count() as u32;
    (set != 0).then(|| slots[(roll % set) as usize])
}

/// What a [`VisionMoved`] plays: the kit's id from the catalogs, and the kit lane.
type VisionKits<'w, 's> = (
    Option<Res<'w, SpellVisuals>>,
    Option<ResMut<'w, PlaySeq>>,
    Option<ResMut<'w, Messages<KitPush>>>,
    Local<'s, Vec<VisionMoved>>,
);

/// Play each aura move's kit on the units it changes (`0x6d7320`), then give each unit its creature
/// and take it back (`0x72e270`), ahead of the display swap.
#[allow(clippy::type_complexity, clippy::too_many_arguments)] // a Bevy system's inputs
pub(super) fn update_seen_as(
    mut commands: Commands,
    vision: Res<CreatureVision>,
    mut units: Query<(
        Entity,
        &Guid,
        &mut NetEntity,
        &ObjectStore,
        Option<&SeenAsCreature>,
        Has<SelfPlayer>,
    )>,
    selves: Query<&ObjectStore, With<SelfPlayer>>,
    names: Option<Res<NameCache>>,
    spells: Option<Res<crate::windows::action::Spells>>,
    factions: Option<Res<Factions>>,
    reputations: Option<Res<Reputations>>,
    group: Option<Res<crate::windows::party::GroupState>>,
    net: Option<Res<NetCommands>>,
    mut moved: MessageReader<VisionMoved>,
    (visuals, mut play_seq, mut pushes, mut moves): VisionKits,
) {
    moves.clear();
    moves.extend(moved.read());
    let (Some(names), Some(net)) = (names, net) else {
        return;
    };
    let types = CreatureTypeSources::of_resources(&names, spells.as_deref());
    let none = Reputations::default();
    let reputations = reputations.as_deref().unwrap_or(&none);
    let party = party_of(group.as_deref());
    let me = selves.iter().next();
    for (entity, guid, mut net_entity, store, worn, own) in &mut units {
        if !matches!(net_entity.kind, EntityKind::Unit | EntityKind::Player) {
            continue;
        }
        // Nothing to give, nothing to take back and nothing to play.
        if vision.entry == 0 && worn.is_none() && moves.is_empty() {
            continue;
        }
        let passes = |vision: CreatureVision| {
            is_changed_unit(
                vision,
                types.of(store),
                own,
                net_entity.kind == EntityKind::Player,
                // With no player object the reaction is not asked and the unit passes
                // (`0x72cc76`).
                || {
                    me.map_or(0, |me| {
                        reaction_from_player(
                            factions.as_deref(),
                            reputations,
                            party,
                            Some(store),
                            Some(me),
                        )
                    })
                },
            )
        };
        for &VisionMoved { vision, spell } in moves.iter() {
            let kit = spells
                .as_deref()
                .zip(visuals.as_deref())
                .and_then(|(s, v)| {
                    let visual = spell_visual_id(s.catalog.get(spell)?);
                    Some(v.0.stages(visual)?.target_impact).filter(|&kit| kit != 0)
                });
            let (Some(kit_id), Some(seq), Some(pushes)) = (kit, play_seq.as_mut(), pushes.as_mut())
            else {
                continue;
            };
            if passes(vision) {
                // The play's type 6 is type 1's case (`0x745d7c`).
                pushes.write(KitPush {
                    entity,
                    kit_id,
                    seq: seq.next(),
                    stage: 1,
                });
            }
        }
        let changed = vision.entry != 0 && passes(*vision);
        if !changed {
            if worn.is_some() {
                commands.entity(entity).remove::<SeenAsCreature>();
                net_entity.set_changed();
            }
            continue;
        }
        if worn.is_some_and(|w| w.entry == vision.entry) {
            continue;
        }
        // A template not in yet is asked for once, and the unit waits (`0x72e2cb`).
        let Some(record) = names.creature_record(vision.entry) else {
            let _ = names.resolve_creature(vision.entry, guid.0, &net);
            continue;
        };
        let [b, c, d] = record.other_display_ids;
        let slots = [record.display_id, b, c, d];
        let Some(pick) = pick_display(slots, rand::random()) else {
            continue;
        };
        debug!(
            "creature vision: guid {:016x} is creature {} display {pick}",
            guid.0, vision.entry
        );
        commands.entity(entity).insert(SeenAsCreature {
            entry: vision.entry,
            display: pick,
        });
        // The display swap reads the component on this change.
        net_entity.set_changed();
    }
}

/// The game's init zeroes the creature (`0x6e45f2`).
fn start_session_vision(mut vision: ResMut<CreatureVision>) {
    *vision = CreatureVision::default();
}

pub(super) fn register(app: &mut App) {
    app.init_resource::<CreatureVision>()
        .add_message::<VisionMoved>()
        .add_systems(
            OnEnter(benilla_session::char_select::ClientState::InWorld),
            start_session_vision,
        );
}

#[cfg(test)]
#[path = "seen_as_tests.rs"]
mod tests;
