//! The spell-visual data (`SpellVisual.dbc` × `SpellVisualKit.dbc`) and the cast-edge router, the
//! one place spell ids resolve to animations, sounds and effect models.

pub(super) mod held_prop;
#[cfg(test)]
mod tests;

use std::cell::Cell;

use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::prelude::*;

use benilla_formats::{SpellVisualCatalog, VisualKit, VisualStages};
use benilla_protocol::messages::ObjectType;
use benilla_protocol::EntityKind;

use crate::items::{ItemObject, Items};
use crate::spell::aura_visual::AuraProc;
use crate::units::entities::mount::MountAnim;
use crate::units::entities::ItemDisplays;
use crate::units::unit_auras::UnitAuras;
use benilla_assets::{LockRecover, WorldAssets};
use benilla_session::net::{ChannelChanged, FieldChanged, NetCommands, NetEntity, ObjectStore};

use super::select;
use super::{
    anim_kit_flag, AnimKitEffect, AnimKitEffectAdd, AnimKitEffects, AnimPlayFlags,
    BaseAnimRecompute, CastEvent, CastEventKind, CastHold, EmoteAnim, ItemModel, KitRepick,
    PrecastAnim, PrecastKind, SpellGoTargets, WoundAnim,
};

/// The missile model when none resolves (`0x7339e1`).
pub(crate) const ERROR_CUBE: &str = "Spells\\ErrorCube.mdx";

/// The [`SpellKitFx`] reap key for the loot sparkle, outside the spell id range; the reference keys
/// these nodes by attach tag and node flag. A unit wears at most one.
const LOOT_FX_KEY: u32 = u32::MAX;

/// Wire result 187, the one reason byte the end-cast keeps the held model for (`0x7feeb0`).
const LAUNCH_RESULT: u8 = 187;

/// Whether a cast's end drops its held missile model and fizzles its missiles: a failure of a numbered cast whose
/// `SpellMissile` row has flag 1, tested on the reason byte as sent (`0x7feeb0`).
fn end_cast_clears_hold(
    spells: &crate::frames::action::Spells,
    spell_id: u32,
    cast_count: u8,
    wire_reason: u8,
) -> bool {
    wire_reason != LAUNCH_RESULT
        && cast_count != 0
        && spells.catalog.get(spell_id).is_some_and(|d| d.flies_aim)
}

/// The attachment the loot sparkle, ding and mount poof hang from (`0x6f9260`), else the unit base.
/// A per-effect table value, as its model is (`0x6f75b0`), not a constant: a new user reads its
/// row.
const HARDCODED_FX_ATTACH: u16 = 0x13;

/// The level-up effect's `SpellVisualEffectName` name.
const LEVEL_UP_EFFECT: &str = "HARDCODED Unit Level Up";

/// The slots an area kit plays at a point: head, base and world (`0x74566c`).
const AREA_PLAY_TAGS: [u16; 3] = [0x14, 0x13, benilla_formats::WORLD_EFFECT_TAG];

/// The mount cloud, hardcoded index 6: row 1185, the druid-morph puff.
const MOUNT_POOF_EFFECT: &str = "HARDCODED Mount Poof";

/// `SpellVisual.dbc` × `SpellVisualKit.dbc`; absent without client data.
#[derive(Resource)]
pub(crate) struct SpellVisuals(pub(crate) SpellVisualCatalog);

/// A kit's sound edge (kit field 13 → `SoundEntries.dbc`), rung at kit start, consumed by
/// `crate::sound` in emission order.
#[derive(Message, Clone, Copy, Debug)]
pub(crate) enum SpellKitSound {
    /// Ring this kit at the unit. A looping kit (`SoundEntries` flag 0x200) under a `hold` loops
    /// until its own effect ends (`0x6f8843`); with none it plays once.
    Play {
        entity: Entity,
        kit_sound: u32,
        spell_id: u32,
        /// The `SpellVisualKit` that plays it, which a kit clear matches.
        kit_id: u32,
        hold: Option<LoopHold>,
    },
    /// The precast effects of `spell_id` on the unit end (`0x7fec2f`).
    EndPrecast { entity: Entity, spell_id: u32 },
    /// Every effect of the spell on the unit ends (`0x743b40` with force 1).
    EndSpell { entity: Entity, spell_id: u32 },
    /// Every effect of the kit on the unit ends, of any spell (`0x744ca0`): the old channel
    /// object's (`0x73a557`).
    EndKit { entity: Entity, kit_id: u32 },
    /// Ring this kit at a world point: once (`0x7453f8`), or a flight's targeting kit as `hold`'s loop (`0x745454`).
    PlayAt {
        pos: Vec3,
        kit_sound: u32,
        /// Whether one of the kit's effect models plays it, as [`kit_sound_by_model`].
        by_model: bool,
        /// The unit that plays the kit, if one does.
        caster: Option<Entity>,
        hold: Option<(Entity, u32, u32, LoopHold)>,
    },
}

/// The effect a looping kit sound belongs to, by what ends it besides its spell's clear and the
/// unit's effect-list clear. Every play type but these drops the loop bit (`0x7453f2`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoopHold {
    /// Type 4: a precast kit, until the cast ends (`0x7fec2f`).
    Precast,
    /// Type 2: a channel's (`0x72bd70`) or an aura's (`0x724c86`) kit.
    State,
    /// A DynamicObject's kit, until the object is gone. It loops whatever its `SoundEntries` flag
    /// (`0x7050b9`).
    Area,
    /// A missile's targeting kit, by its flight's fade stamp (`0x6ff410`).
    Targeting(u32),
    /// A kit played once, which no spell's clear ends (`0x743b7a`).
    OneShot,
}

/// An effect's place in the order a kit's are made in, the first carrying the sound (`0x745230`).
pub(crate) fn effect_order(tag: u16, row: bool) -> usize {
    const ORDER: [u16; 12] = [
        0x14,
        benilla_formats::WORLD_EFFECT_TAG,
        0x13,
        0x15,
        0x16,
        0x11,
        0x22,
        2,
        1,
        0x17,
        0x18,
        0x19,
    ];
    let slot = ORDER.iter().position(|&t| t == tag && !row);
    slot.unwrap_or(ORDER.len())
}

/// A kit's camera shake (kit field 14 → `SpellEffectCameraShakes.dbc`), consumed by
/// [`crate::player::camera_shake`]: once per kit play at every stage, never cancelled.
#[derive(Message, Clone, Copy, Debug)]
pub(crate) enum SpellKitShake {
    /// At the unit's position.
    Play { entity: Entity, group: u32 },
    /// At a world point, the kit play's `extra` override: a missile's ground arrival.
    PlayAt { pos: Vec3, group: u32 },
}

/// Which owner's reap can kill a persistent effect. The reference's reap, by spell id and a force
/// flag, spares stage-2 nodes (flag `0x1000`) unless `force` is set, which only the aura-remove
/// path does, so a cast's GO never takes the same spell's aura models.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FxClass {
    /// Channel and other holds, which a cast's end leaves.
    Hold,
    /// A precast kit's models, which a cast's end takes (`0x7fec2f`).
    PrecastKit,
    /// Stage 2 under a live aura, reaped only by [`arm_aura_state_fx`].
    AuraState,
    /// The missile model held on the caster during the cast, one per unit: a new hold, the
    /// missile's release or an interrupt drops it at once (`0x722950`).
    Precast,
    /// A missile's targeting kit at stage 2, keyed by the flight's fade stamp, which only its
    /// models carry (`0x744bd0`, `0x6ff410`).
    Targeting(u32),
}

impl FxClass {
    /// Whether a reap of this class takes an instance of `other`: the aura's force clear takes the
    /// targeting kits' stage-2 models too (`0x743b40`).
    pub(crate) fn reaps(self, other: FxClass) -> bool {
        self == other || (self == FxClass::AuraState && matches!(other, FxClass::Targeting(_)))
    }
}

/// The kit stage an instance's model runs its animation lifecycle as: the reference's per-stage
/// completion callback. Independent of [`FxClass`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FxStage {
    /// Stages 0 and 1: one pass, then `Decay` (159) if the model has one.
    OneShot,
    /// Stage 2: after birth, loop `Hold` (158) if the model has one, `Decay` (159) on reap; a model
    /// with no `Hold` stays parked on its birth.
    State,
    /// Stages 3 and 4: re-arm the sequence that just completed, forever.
    Relive,
}

/// One effect model a play hangs on a unit. Record id and tag are the reference's same-slot replace
/// key: the effect add (`0x6f94c0`) first destroys the owner's nodes with the same record at the
/// same tag (`0x6f8a60`), while two rows naming one `.mdx` coexist.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FxSlot {
    /// The M2 attachment, or [`benilla_formats::WORLD_EFFECT_TAG`] for the field-12 world plant,
    /// which the replace walk skips.
    pub(crate) tag: u16,
    /// The `SpellVisualEffectName` record id.
    pub(crate) effect: u32,
    /// The model-cache key.
    pub(crate) path: String,
    /// The model's uniform local scale, 1 for a kit slot; a GameObject's loot sparkle sizes to its
    /// object (`0x70d0f1`).
    pub(crate) scale: f32,
    /// The `SpellVisualKitModelAttach` row that places it, its offset and turn (`0x6f84f0`).
    pub(crate) attach: Option<benilla_formats::ModelAttach>,
    /// Kit flag `0x200`: its particles and ribbons keep their own alpha (`0x74483a`).
    pub(crate) own_alpha: bool,
    /// The kit that plays it, which a kit clear matches (`0x744ca0`); 0 for an effect of no kit.
    pub(crate) kit_id: u32,
    /// The kit's anim, which the effect carries in the unit's effect list (`0x71f591`).
    pub(crate) kit_anim: Option<super::KitAnim>,
}

/// A kit's attach-point effect models (kit fields 3 to 11 → `SpellVisualEffectName`), consumed by
/// `crate::units::entities::spell_fx` in emission order.
#[derive(Message, Clone)]
pub(crate) enum SpellKitFx {
    /// Attach the kit's models. A persistent one lives until a matching [`Self::Reap`] and replaces
    /// the unit's live persistent instances of the same `(spell_id, class)`; otherwise it ends
    /// after one pass of its first sequence.
    Begin {
        entity: Entity,
        spell_id: u32,
        persistent: bool,
        class: FxClass,
        /// The models' animation lifecycle ([`FxStage`]).
        stage: FxStage,
        effects: Vec<FxSlot>,
    },
    /// Despawn the unit's persistent effects matching `(spell_id, class)`.
    Reap {
        entity: Entity,
        spell_id: u32,
        class: FxClass,
    },
    /// A flagged row's held missile model ([`FxClass::Precast`]): drops the unit's last at once,
    /// then holds `slot` when the unit's body is built and has the slot's attachment (`0x722950`).
    Hold {
        entity: Entity,
        spell_id: u32,
        /// The cast count the end-cast clear matches (`0x722acb`).
        cast_count: u8,
        /// The edge's `PlaySeq` stamp: a [`MissileRelease`] stamped earlier leaves it.
        seq: u64,
        slot: Option<FxSlot>,
    },
}

/// A release of a caster's missiles outside its animation, applied in `seq` order with the
/// [`MissileSpawn`]s by `crate::units::entities::missile`.
#[derive(Message, Clone, Copy, Debug, PartialEq)]
pub(crate) struct MissileRelease {
    pub(crate) caster: Entity,
    pub(crate) seq: u64,
    pub(crate) kind: ReleaseKind,
}

/// What a [`MissileRelease`] does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ReleaseKind {
    /// Launch the caster's queue now and drop its held model (`0x72e240`).
    Fire,
    /// Drop the held model of this cast count alone (`0x71bff0`) and fizzle its missiles in
    /// flight (`0x6ff250`).
    Clear { cast_count: u8, spell_id: u32 },
    /// Our flying cast's GO: its missiles of this cast count land `delay` seconds from now
    /// (`0x80f5df`, `0x6ff210`).
    Retime { cast_id: u8, delay: f32 },
}

/// A kit play whose `CharProc` slots name a beam, the dispatcher's chain case, run at the kit tail
/// and by a channel's start. Consumed by `crate::units::entities::chain_beam`.
#[derive(Message, Clone, Copy)]
pub(crate) struct ChainProcPlay {
    /// The caster end, owner of the hop array.
    pub(crate) entity: Entity,
    /// `0` for a bare kit push, which never builds a beam.
    pub(crate) spell_id: u32,
    pub(crate) proc: benilla_formats::ChainProc,
    /// The playing kit, which a location beam's area kit must differ from (`0x726b2c`).
    pub(crate) kit_id: u32,
    /// The unit a stage-2 play's guid names (flag `0x1000`, `0x745409`), the beam's source.
    pub(crate) from: Option<Entity>,
}

/// A unit's channel leaving `spell_id` (`0x73eb50`), from [`route_cast_visuals`], which clears the
/// spell's effects, to [`arm_aura_state_fx`], which unarms its aura slots.
#[derive(Message, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChannelSpellLeft {
    pub(crate) entity: Entity,
    pub(crate) spell_id: u32,
}

/// The clear of every effect of a spell on a unit (`0x743b40` with force 1), as an armed aura slot
/// leaves or a channel ends; consumed by `crate::units::entities::chain_beam` for persistent beams.
#[derive(Message, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SpellEffectClear {
    pub(crate) entity: Entity,
    pub(crate) spell_id: u32,
}

/// The clear of an object's whole effect list (`0x744ac0`), read by every effect owner: kit models,
/// beams, kit sounds, anim-rate nodes, item swaps, held point plays and the unit's missiles.
#[derive(Message, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UnitEffectClear {
    pub(crate) entity: Entity,
    pub(crate) mode: EffectListClear,
}

/// How a [`UnitEffectClear`] ends each effect.
///
/// Where one frame holds both for one object, the death came first, whichever message did: an
/// object that is disabled gets no death any more (`0x4d7682` before `0x4d76be`). What the death
/// ends is off the object's list (`0x6f87c9`), out of the release's reach; the release frees what
/// the death spared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EffectListClear {
    /// The unit's death, mode 0 (`0x729362`): every effect but a death-persistent spell's goes to
    /// the destroy list, its meshes at once and its particles draining (`0x744b62`, `0x6f87c0`).
    Death,
    /// The object's disable or teardown, a nonzero mode (`0x7355a7`): every effect is released at
    /// once (`0x744bae`).
    Release,
}

impl EffectListClear {
    /// Whether this clear ends an effect of `spell_id`: a death spares `AttributesEx3 & 0x100000`
    /// (`0x744b54`).
    pub(crate) fn ends(
        self,
        spells: Option<&crate::frames::action::Spells>,
        spell_id: u32,
    ) -> bool {
        const SPELL_ATTR_EX3_DEATH_PERSISTENT: u32 = 0x10_0000;
        self == Self::Release
            || !spells
                .and_then(|s| s.catalog.get(spell_id))
                .is_some_and(|d| d.attributes_ex3 & SPELL_ATTR_EX3_DEATH_PERSISTENT != 0)
    }

    /// Clears of one object by frame, with whether the effect ends in a death, its particles
    /// draining, for a spell that does not persist through death. A persistent one's never does.
    #[cfg(test)]
    pub(crate) fn death_and_release_for_tests() -> Vec<(Vec<Vec<Self>>, bool)> {
        use EffectListClear::{Death, Release};
        vec![
            (vec![vec![Death, Release]], true),
            // As one frame's packets write them: the release at once, the death off the fields.
            (vec![vec![Release, Death]], true),
            (vec![vec![Death], vec![Release]], true),
            (vec![vec![Release]], false),
            (vec![vec![Release], vec![Death]], false),
        ]
    }

    /// A catalog in which `id` alone persists through death, for the owners' tests.
    #[cfg(test)]
    pub(crate) fn death_persistent_for_tests(id: u32) -> crate::frames::action::Spells {
        let display = benilla_formats::SpellDisplay {
            attributes_ex3: 0x10_0000,
            ..Default::default()
        };
        crate::frames::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays([(id, display)].into()),
            ..crate::frames::action::Spells::empty_for_tests()
        }
    }
}

#[cfg(test)]
mod list_clear_tests {
    use super::*;

    /// A death spares a death-persistent spell's effects alone; a release spares nothing.
    #[test]
    fn a_death_spares_only_death_persistent_spells() {
        let spells = EffectListClear::death_persistent_for_tests(20707);
        let death = EffectListClear::Death;
        assert!(!death.ends(Some(&spells), 20707), "Soulstone's stays");
        assert!(death.ends(Some(&spells), 133), "any other goes");
        assert!(
            death.ends(None, 20707),
            "no client data: nothing is known to persist"
        );
        assert!(EffectListClear::Release.ends(Some(&spells), 20707));
    }

    /// The death edge, health falling to 0 or the dead flag rising, clears the unit's list once
    /// per edge; a heal or a create edge clears nothing.
    #[test]
    fn a_death_edge_clears_the_units_effect_list() {
        use benilla_protocol::field::{
            FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_HEALTH, UNIT_DYNFLAG_DEAD,
        };
        let mut app = App::new();
        app.add_message::<FieldChanged>()
            .add_message::<benilla_session::net::ChannelChanged>()
            .add_message::<SpellKitFx>()
            .add_message::<UnitEffectClear>()
            .add_systems(Update, arm_unit_edge_fx);
        let unit = app.world_mut().spawn_empty().id();
        let edge = |index, old, new| FieldChanged {
            entity: unit,
            guid: 7,
            kind: benilla_protocol::messages::ObjectType::Unit,
            index,
            old,
            new,
        };
        let clears = |app: &mut App| -> Vec<UnitEffectClear> {
            app.world_mut()
                .resource_mut::<Messages<UnitEffectClear>>()
                .drain()
                .collect()
        };
        app.world_mut()
            .write_message(edge(FIELD_UNIT_HEALTH, 50, 20));
        app.update();
        assert!(clears(&mut app).is_empty(), "a hit is no death");
        app.world_mut()
            .write_message(edge(FIELD_UNIT_HEALTH, 20, 0));
        app.update();
        let death = UnitEffectClear {
            entity: unit,
            mode: EffectListClear::Death,
        };
        assert_eq!(clears(&mut app), vec![death]);
        app.world_mut()
            .write_message(edge(FIELD_UNIT_DYNAMIC_FLAGS, 0, UNIT_DYNFLAG_DEAD));
        app.update();
        assert_eq!(clears(&mut app), vec![death], "the dead flag rising");
    }
}

/// The clear of one kit's effects on a unit (`0x744bd0`), the precast kit's at a cast's end
/// (`0x7fec2f`), a missile's targeting kit at its flight's end (`0x6ff410`) and
/// the channel spell's kits on the old channel object (`0x73a557`); consumed by
/// `crate::units::entities::spell_fx` for models, `crate::units::entities::chain_beam` for
/// persistent beams and `crate::spell::aura_visual` for anim-rate effects.
#[derive(Message, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct KitEffectClear {
    pub(crate) entity: Entity,
    pub(crate) kit_id: u32,
    /// `0x744cb3`-`0x744cbf`: when `Some`, only an effect of this spell is cleared.
    pub(crate) spell_id: Option<u32>,
    /// `0x744cc1`-`0x744cce`: when `Some`, only an effect carrying this fade stamp is cleared.
    pub(crate) fade: Option<u32>,
}

/// A missile's item model (`0x733820`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MissileItem {
    /// Column 8's 0 with the GO's ammo: the ammo model (`0x73398e`).
    Ammo(u32),
    /// Column 8's -1 to -3: a held slot's item, sized by the caster's seat for it (`0x7338f1`).
    Held(ItemModel),
    /// Column 8's -4 and -5: the GO's ammo by its own folder, unsized (`0x73392d`).
    Wire(ItemModel),
}

/// One projectile per target on the GO's Speed > 0 branch, consumed by
/// `crate::units::entities::missile`.
#[derive(Message, Clone)]
pub(crate) struct MissileSpawn {
    pub(crate) caster: Entity,
    pub(crate) spell_id: u32,
    /// `SpellVisual` column 8's model, or `ERROR_CUBE` when none resolves; `None` when the model is
    /// [`Self::item`].
    pub(crate) path: Option<String>,
    /// The item model flown when [`Self::path`] is `None`.
    pub(crate) item: Option<MissileItem>,
    /// The attach tag the missile homes to
    /// ([`benilla_formats::VisualStages::missile_dest_attachment`]); `None` aims at the target's
    /// base.
    pub(crate) dest_tag: Option<u16>,
    /// `Spell.dbc` Speed; flight time is distance over speed.
    pub(crate) speed: f32,
    /// `None` for a hit; for a miss the `SpellMissInfo`, where the missile still flies.
    pub(crate) targets: Vec<(Entity, Option<u8>)>,
    /// Each reflecting target and the outcome on the caster of the flight it sends back.
    pub(crate) reflects: Vec<(Entity, u8)>,
    /// A reflect of this spell glances off instead (`AttributesEx7 & 0x20000000`, `0x732ff0`).
    pub(crate) reflect_glances: bool,
    /// The model's `SpellVisualEffectName` scale (`0x732ff0`).
    pub(crate) scale: f32,
    /// A located cast's point (the dest, else the source, `0x7334c1`): one projectile flies at it,
    /// arriving as [`super::CastEventKind::GroundImpact`].
    pub(crate) ground_aim: Option<Vec3>,
    /// `SpellVisual` field 10: the sound the projectile loops in flight (the missile's `+0x40`).
    pub(crate) missile_sound: Option<u32>,
    /// Launch at the cast animation's release event, not at GO; the reference launches at GO only
    /// when the cast kit plays no body animation.
    pub(crate) awaits_release: bool,
    /// The GO's trajectory, with the spell's `SpellMissile.dbc` row.
    pub(crate) trajectory: Option<(super::Trajectory, Option<benilla_formats::SpellMissileRec>)>,
    /// The visual rows' launch, aim, ground and motion columns.
    pub(crate) shape: crate::units::entities::MissileShape,
    /// A fixed launch point, for a missile with no caster to leave from (`0x802825`).
    pub(crate) from: Option<Vec3>,
    /// The targets one missile carries, landing on them at its point or hopping them (`0x733600`).
    pub(crate) list: Option<crate::units::entities::TargetList>,
    /// The transport a point aim follows and the point in its frame; `ground_aim` is its place at
    /// the GO.
    pub(crate) aim_deck: Option<(Entity, Vec3)>,
    /// The GO's `PlaySeq` stamp, which orders it among the [`MissileRelease`]s.
    pub(crate) seq: u64,
}

/// Load `SpellVisual.dbc` and `SpellVisualKit.dbc` off the patch chain at startup.
pub(super) fn load_spell_visuals(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_spell_visual_catalog(&mut chain)
    };
    match loaded {
        Ok(cat) => {
            info!(
                "anim: {} SpellVisual / {} SpellVisualKit rows",
                cat.len(),
                cat.kit_len()
            );
            commands.insert_resource(SpellVisuals(cat));
        }
        Err(e) => warn!("anim: SpellVisual/SpellVisualKit failed to load: {e:#}"),
    }
}

/// The lookups behind the ranged fallback: caster → ranged weapon display → `ItemDisplayInfo`
/// column 10.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct WeaponVisualSrc<'w, 's> {
    displays: Option<Res<'w, ItemDisplays>>,
    items: Option<Res<'w, Items>>,
    net: Option<Res<'w, NetCommands>>,
    creatures: Option<Res<'w, crate::units::entities::Creatures>>,
    // `Without<ItemObject>`: an item's store overlaps the unit indices, so a unit read of it
    // answers item fields.
    units: Query<'w, 's, (Option<&'static NetEntity>, &'static ObjectStore), Without<ItemObject>>,
}

impl WeaponVisualSrc<'_, '_> {
    /// The caster's ranged weapon's substitute `SpellVisual` id.
    fn caster(&mut self, caster: Entity) -> Option<u32> {
        let (net_entity, store) = self.units.get(caster).ok()?;
        let s = &store.0;
        let display_id = match net_entity?.kind {
            EntityKind::Unit => s
                .unit_virtual_item_entry(2)
                .and_then(|e| self.displays.as_deref()?.item_dbc.get(&e))
                .map(|r| r.display),
            // 17: vmangos `EQUIPMENT_SLOT_RANGED`.
            EntityKind::Player => s
                .player_visible_item_entry(17)
                .filter(|e| *e != 0)
                .and_then(|entry| self.items.as_deref()?.held(entry, self.net.as_deref()?))
                .map(|t| t.display_info_id),
            _ => None,
        }
        .filter(|d| *d != 0)?;
        let visual = self
            .displays
            .as_deref()?
            .catalog
            .get(display_id)?
            .spell_visual;
        (visual != 0).then_some(visual)
    }

    /// The item a held slot (0 main, 1 off, 2 ranged) shows, a missile's model for column 8's
    /// -1 to -3 (`0x732400`): a creature's `Item.dbc` row, a player's visible item, whose main and
    /// off hand a disarm empties (`0x6e05d0`).
    fn held_item(&mut self, caster: Entity, slot: u8) -> Option<ItemModel> {
        let (net_entity, store) = self.units.get(caster).ok()?;
        let s = &store.0;
        let (display_id, inventory_type) = match net_entity?.kind {
            EntityKind::Unit => s
                .unit_virtual_item_entry(slot)
                .and_then(|e| self.displays.as_deref()?.item_dbc.get(&e))
                .map(|r| (r.display, u32::from(r.inventory_type)))?,
            EntityKind::Player => {
                let held = |slot: u8| {
                    s.player_visible_item_entry(PLAYER_VISIBLE_HELD + slot)
                        .filter(|e| *e != 0)
                        .and_then(|entry| self.items.as_deref()?.held(entry, self.net.as_deref()?))
                };
                let item = held(slot)?;
                let weapon = |t: Option<crate::items::HeldTemplate>| {
                    t.is_some_and(|t| t.class as u8 == super::ITEM_CLASS_WEAPON)
                };
                let disarmed = hand_disarmed(
                    slot,
                    s.unit_flags(),
                    s.unit_flags2(),
                    weapon(held(0)),
                    weapon(Some(item)),
                );
                (!disarmed).then_some((item.display_info_id, item.inventory_type))?
            }
            _ => return None,
        };
        // A head item's file takes the race row its sex byte names, else none (`0x7321ad`).
        if inventory_type == 1 {
            let sex = s
                .unit_displayid()
                .and_then(|d| u32::try_from(d).ok())
                .and_then(|d| self.creatures.as_deref()?.display_race_sex(d))
                .map(|(_, sex)| sex)
                .or_else(|| s.unit_gender())?;
            self.displays.as_deref()?.helm_prefixes.get(&sex)?;
        }
        (display_id != 0).then_some(ItemModel {
            display_id,
            inventory_type,
        })
    }
}

/// Whether a disarm empties a player's held slot (`0x718fc0`): the main hand's weapon under
/// `UNIT_FLAG_DISARMED`, else the off hand's, or the off hand by `UNIT_FIELD_FLAGS2 & 0x80`.
fn hand_disarmed(slot: u8, flags: u32, flags2: u32, main_weapon: bool, own_weapon: bool) -> bool {
    let flagged = flags & super::UNIT_FLAG_DISARMED != 0;
    match slot {
        0 => flagged && main_weapon,
        1 => (flagged && !main_weapon && own_weapon) || flags2 & 0x80 != 0,
        _ => false,
    }
}

/// The player's first held visible item slot, the main hand; the off hand and ranged follow.
const PLAYER_VISIBLE_HELD: u8 = 15;

/// Whether `violenceLevel` is below 2, as [`track_violence_level`] keeps it.
static LOW_VIOLENCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The spell's visual pick (`0x7fa290`): below violence level 2 a spell's second visual, when it
/// has one.
pub(crate) fn spell_visual_id(d: &benilla_formats::SpellDisplay) -> u32 {
    pick_visual(d, low_violence())
}

/// Whether `violenceLevel` is below 2, the gate the spell visual and item art picks share.
pub(crate) fn low_violence() -> bool {
    LOW_VIOLENCE.load(std::sync::atomic::Ordering::Relaxed)
}

fn pick_visual(d: &benilla_formats::SpellDisplay, low_violence: bool) -> u32 {
    if low_violence && d.visual_low_violence != 0 {
        d.visual_low_violence
    } else {
        d.visual
    }
}

/// `violenceLevel`'s change callback (`0x7f39b0`) into [`LOW_VIOLENCE`], as the CVar moves.
pub(super) fn track_violence_level(
    ev: On<crate::runtime::cvars::CvarChanged>,
    cvars: Option<Res<crate::runtime::cvars::Cvars>>,
) {
    if let Some(c) = cvars.filter(|_| ev.key() == "violencelevel") {
        LOW_VIOLENCE.store(is_low_violence(&c), std::sync::atomic::Ordering::Relaxed);
    }
}

/// Whether these CVars' `violenceLevel` is below 2.
pub(crate) fn is_low_violence(cvars: &crate::runtime::cvars::Cvars) -> bool {
    super::blood::violence_level(Some(cvars)) < 2
}

/// A spell's effective `SpellVisual` row ([`spell_visual_id`]). A ranged spell (`Attributes & 0x2`)
/// fills its row's zero slots, never state or channel, from the caster's ranged weapon visual; a
/// basic shot has no row and takes it whole.
fn resolve_stages(
    spells: &crate::frames::action::Spells,
    visuals: &SpellVisualCatalog,
    spell_id: u32,
    weapon_visual: impl FnOnce() -> Option<u32>,
) -> Option<VisualStages> {
    let def = spells.catalog.get(spell_id)?;
    let own = visuals.stages(spell_visual_id(def)).copied();
    if !def.ranged_slot() {
        return own; // no fill
    }
    let Some(weapon) = weapon_visual().and_then(|v| visuals.stages(v)) else {
        return own;
    };
    // No own row: the reference zeroes the row before the same fill.
    Some(own.unwrap_or_default().merged_over_weapon(weapon))
}

/// One stage's kit from `spell_id`'s visual chain.
fn resolve_kit(
    spells: &crate::frames::action::Spells,
    visuals: &SpellVisualCatalog,
    spell_id: u32,
    stage: impl Fn(&VisualStages) -> u32,
    weapon_visual: impl FnOnce() -> Option<u32>,
) -> Option<VisualKit> {
    let kit_id = stage(&resolve_stages(spells, visuals, spell_id, weapon_visual)?);
    (kit_id != 0)
        .then(|| visuals.kit(kit_id).copied())
        .flatten()
}

/// [`resolve_kit`] plus one `fx` trace line saying why a basic shot's kit did or did not resolve:
/// `weapon=not-consulted` (not ranged), `weapon=none` (no ranged visual) or the weapon visual id.
fn resolve_kit_traced(
    stage_name: &str,
    entity: Entity,
    spells: &crate::frames::action::Spells,
    visuals: &SpellVisualCatalog,
    spell_id: u32,
    stage: impl Fn(&VisualStages) -> u32,
    weapon_visual: impl FnOnce() -> Option<u32>,
) -> Option<VisualKit> {
    // `None`: the fallback never ran (a non-ranged spell); `Some(v)`: it ran and returned `v`.
    let consulted: Cell<Option<Option<u32>>> = Cell::new(None);
    let kit = resolve_kit(spells, visuals, spell_id, &stage, || {
        let visual = weapon_visual();
        consulted.set(Some(visual));
        visual
    });
    if benilla_assets::trace::enabled() {
        let def = spells.catalog.get(spell_id);
        let weapon = match consulted.get() {
            None => "not-consulted".to_string(),
            Some(None) => "none".to_string(),
            Some(Some(visual)) => visual.to_string(),
        };
        // Re-derived from the recorded weapon visual, never a second lookup.
        let kit_id = resolve_stages(spells, visuals, spell_id, || consulted.get().flatten())
            .map_or(0, |s| stage(&s));
        benilla_assets::trace::line(
            "fx",
            &format!(
                "kit {stage_name} unit={entity} spell={spell_id} own_visual={} ranged_slot={} \
                 weapon={weapon} kit={kit_id} anim={:?}",
                def.map_or(0, spell_visual_id),
                def.is_some_and(|d| d.ranged_slot()),
                kit.and_then(|k| k.anim_id),
            ),
        );
    }
    kit
}

/// A cast's strike sound, `SpellVisual` dword 14, the ranged weapon's filled in (`0x763600`).
pub(crate) fn held_strike_sound(
    spells: &crate::frames::action::Spells,
    visuals: &SpellVisualCatalog,
    spell_id: u32,
    weapon_visual: impl FnOnce() -> Option<u32>,
) -> Option<u32> {
    resolve_stages(spells, visuals, spell_id, weapon_visual)?.strike_sound
}

/// The strike sound of a unit's running cast (`0x763570`): a work key's and an unanswered hit key's.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct StrikeSounds<'w, 's> {
    casting: Query<'w, 's, &'static super::Casting>,
    spells: Option<Res<'w, crate::frames::action::Spells>>,
    visuals: Option<Res<'w, SpellVisuals>>,
    weapon: WeaponVisualSrc<'w, 's>,
}

impl StrikeSounds<'_, '_> {
    /// The kit `unit`'s cast strikes with, `None` with no cast running (`0x76357c`).
    pub(crate) fn of(&mut self, unit: Entity) -> Option<u32> {
        let spell_id = self.casting.get(unit).ok()?.spell_id;
        let (spells, visuals) = (self.spells.as_deref()?, self.visuals.as_deref()?);
        let weapon = &mut self.weapon;
        held_strike_sound(spells, &visuals.0, spell_id, || weapon.caster(unit))
    }
}

/// A reached ground-aim targeting kit at its point: its area-subset models loop there while the
/// caster holds them (`0x744ac0`), and its sound rings there (`0x74547b`).
fn play_point_targeting_kit(
    (caster, spell_id): (Entity, u32),
    kit: &VisualKit,
    (at, deck): PointAt,
    visuals: &SpellVisualCatalog,
    sounds: &mut MessageWriter<SpellKitSound>,
    bursts: &mut MessageWriter<crate::units::entities::dest_fx::GroundBurst>,
) {
    let mut by_model = false;
    for (path, attach, scale, first) in area_kit_models(visuals, kit) {
        by_model = true;
        bursts.write(crate::units::entities::dest_fx::GroundBurst {
            path: path.to_string(),
            pos: at,
            attach,
            scale,
            turn: Quat::IDENTITY,
            owner: Some((caster, spell_id)),
            spell_id,
            kit_id: kit.id,
            looping: true,
            ride: deck_ride(deck, caster),
            voice: kit.sound.filter(|_| first),
        });
    }
    if let Some(kit_sound) = kit.sound {
        sounds.write(SpellKitSound::PlayAt {
            pos: at,
            kit_sound,
            by_model,
            caster: Some(caster),
            hold: Some((caster, spell_id, kit.id, LoopHold::Targeting(0))),
        });
    }
}

/// Whether one of a kit's effect models plays its sound on a unit, as it loads (`0x6f9840`), and
/// not the unit itself (`0x73b463`).
pub(crate) fn kit_sound_by_model(visuals: &SpellVisualCatalog, kit_id: u32) -> bool {
    visuals
        .kit(kit_id)
        .is_some_and(|kit| !resolve_kit_effects(visuals, kit).is_empty())
}

/// Whether a kit's one-shot sound may be a sound of our own unit (`0x6f9bad`-`0x6f9bc5`): one of the
/// kit's effect models plays it, and the spell's first visual has no flag 0x10 (`0x7453a3`).
pub(crate) fn kit_sound_can_be_own(
    spells: Option<&crate::frames::action::Spells>,
    visuals: &SpellVisualCatalog,
    spell_id: u32,
    kit_id: u32,
) -> bool {
    !spells.is_some_and(|s| sound_stays(s, visuals, spell_id))
        && kit_sound_by_model(visuals, kit_id)
}

/// A kit's effect models on a unit: its slots, its weapon effects (`0x73a6c0`) and its
/// `SpellVisualKitModelAttach` rows (`0x745a7e`); one naming no model path is skipped.
fn resolve_kit_effects(visuals: &SpellVisualCatalog, kit: &VisualKit) -> Vec<FxSlot> {
    let own_alpha = kit.flags & benilla_formats::kit_flag::OWN_MODEL_ALPHA != 0;
    let kit_anim = super::KitAnim::of(kit);
    let slot = |tag, effect, attach| {
        visuals.effect_path(effect).map(|path| FxSlot {
            tag,
            effect,
            path: path.to_string(),
            scale: 1.0,
            attach,
            own_alpha,
            kit_id: kit.id,
            kit_anim,
        })
    };
    let rows = visuals.model_attachments(kit.id).iter().filter_map(|a| {
        let tag = u16::try_from(a.attachment).unwrap_or(benilla_formats::WORLD_EFFECT_TAG);
        slot(tag, a.effect, Some(*a))
    });
    // A weapon effect may carry the sound; 12340 then sounds it again after (`0x745942`, a bug).
    kit.effects()
        .chain(kit.weapon_effects())
        .filter_map(|(tag, effect)| slot(tag, effect, None))
        .chain(rows)
        .collect()
}

/// Whether kit `id` makes no model on a unit, or `at_point`, its sound then an effect of its own (`0x6f7e40`).
pub(crate) fn kit_makes_no_model(visuals: &SpellVisualCatalog, id: u32, at_point: bool) -> bool {
    visuals.kit(id).is_some_and(|kit| {
        if at_point {
            area_kit_models(visuals, kit).next().is_none()
        } else {
            resolve_kit_effects(visuals, kit).is_empty()
        }
    })
}

/// The held missile model of a flagged row: column 8's file at column 16's attachment, `None`
/// for column 16's -1 or a column 8 naming no file (`0x722950`).
fn precast_missile_slot(visuals: &SpellVisualCatalog, stages: &VisualStages) -> Option<FxSlot> {
    let tag = stages.precast_missile_attachment()?;
    let path = visuals.effect_path(stages.missile_model)?;
    Some(FxSlot {
        tag,
        effect: stages.missile_model,
        path: path.to_string(),
        scale: 1.0,
        attach: None,
        own_alpha: false,
        kit_id: 0,
        kit_anim: None,
    })
}

/// A kit's weapon effects stow the unit's weapons unless the spell keeps its sheath,
/// `Attributes & 0x40000` (`0x73a717`); a ranged-slot spell then draws its ranged weapon again, as
/// the anim leg that follows does (`0x73b181`).
fn stow_for_weapon_effects(
    sheaths: &mut super::SheathCalls,
    spells: &crate::frames::action::Spells,
    entity: Entity,
    spell_id: u32,
    kit: &VisualKit,
) {
    if kit.weapon_effects().next().is_none() {
        return;
    }
    let def = spells.catalog.get(spell_id);
    if def.is_some_and(|d| d.attributes & 0x40000 != 0) {
        return;
    }
    sheaths.set(entity, 0);
    if def.is_some_and(|d| d.ranged_slot()) {
        sheaths.set(entity, 2);
    }
}

/// The weapon draws at the head of a cast's start visuals (`0x7fa2e0`), run in the turn that sets
/// the cast state (`0x8053f8`, `0x80547d`), our own send's or a start packet's.
pub(crate) fn draw_for_cast_start(world: &mut World, caster: Entity, spell_id: u32) {
    let draws = world
        .run_system_cached_with(cast_start_draws, (caster, spell_id))
        .unwrap_or_default();
    for state in draws.into_iter().flatten() {
        super::set_sheath_state(world, caster, state);
    }
}

/// [`draw_for_cast_start`]'s states, in order: a ranged-slot spell's ranged weapon
/// (`0x7fa301`-`0x7fa30f`), then the melee weapons of a visual whose missile is a hand's item,
/// column 8 at -1 or -2 (`0x7fa35c`-`0x7fa37b`).
fn cast_start_draws(
    In((caster, spell_id)): In<(Entity, u32)>,
    visuals: Option<Res<SpellVisuals>>,
    spells: Option<Res<crate::frames::action::Spells>>,
    mut weapon_src: WeaponVisualSrc,
) -> [Option<u8>; 2] {
    const MAIN_HAND: u32 = -1i32 as u32;
    const OFF_HAND: u32 = -2i32 as u32;
    let Some(spells) = spells else {
        return [None; 2];
    };
    let ranged = spells
        .catalog
        .get(spell_id)
        .is_some_and(|d| d.ranged_slot());
    let thrown = visuals
        .and_then(|v| resolve_stages(&spells, &v.0, spell_id, || weapon_src.caster(caster)))
        .is_some_and(|s| s.missile_gate != 0 && matches!(s.missile_model, MAIN_HAND | OFF_HAND));
    [ranged.then_some(2), thrown.then_some(1)]
}

/// The stage-2 lifecycle a kit's models run: kit flag `0x20` re-arms the birth (`0x7449e2`).
fn state_stage(kit: &VisualKit) -> FxStage {
    if kit.flags & benilla_formats::kit_flag::AURA_LOOPS_BIRTH != 0 {
        FxStage::Relive
    } else {
        FxStage::State
    }
}

/// A server-pushed kit (`SMSG_PLAY_SPELL_VISUAL` at stage 0, `SMSG_PLAY_SPELL_IMPACT` at stage 1),
/// played with spell id 0: its effects end only on their own (`0x800610`/`0x8006c0`).
#[derive(Message, Clone, Copy)]
pub(crate) struct KitPush {
    pub(crate) entity: Entity,
    pub(crate) kit_id: u32,
    /// [`super::PlaySeq`] stamp at the wire drain, in packet order.
    pub(crate) seq: u64,
    /// The kit play's stage: 0 for the visual (`0x800610`) and the environmental damage kit
    /// (`0x755365`), 1 for the impact (`0x8006c0`); stage 0 latches the special idle (`0x73b38e`).
    pub(crate) stage: u8,
}

/// How long a kit waits for its beam before it is dropped unplayed (`0x72af9f`, `0x728196`).
const BEAM_WAIT_SECS: f32 = 10.0;

/// The attachment key of an ordinary play and of every connect but a target-less bolt's (`0x7fb15a`).
pub(crate) const NO_BEAM_KEY: i32 = -1;

/// What a held play does once its beam reaches it.
enum WaitPlay {
    /// The unit's kit play, with the point of a play split between the unit and a point (`0x7280c9`).
    Kit {
        kit: Box<VisualKit>,
        play: KitPlay,
        seq: u64,
        at: Option<PointAt>,
    },
    /// An area kit the unit plays at a point: a location beam's (`0x726b2c`), the GO's instant
    /// area kit (`0x80ee85`) or a landing's (`0x700e20`).
    Area { kit_id: u32, at: PointAt },
    /// An aura's state kit (`0x724c86`), armed by [`arm_aura_state_fx`].
    AuraState,
    /// A cast's precast kit, its hold and loop.
    Precast { kit: Box<VisualKit>, seq: u64 },
    /// A channel's kit, its hold, loop and beam.
    Channel { kit: Box<VisualKit> },
    /// A missile's targeting kit, on its target or at a ground aim on its caster (`0x702941`); the
    /// replay carries no fade time, so the flight's end never reaps it (`0x6ff410`).
    Targeting { kit_id: u32, at: Option<PointAt> },
}

/// One play held until a beam reaches its unit, the unit's delayed kit (`0x728050`).
struct BeamKitWait {
    entity: Entity,
    spell_id: u32,
    /// The attachment a connect must carry (`0x722760`): [`NO_BEAM_KEY`], or a location beam's
    /// sequence for its area kit.
    key: i32,
    what: WaitPlay,
    deadline: f32,
    reached: bool,
}

/// The plays waiting on a beam: held by the kit players, reached by the beam tick
/// (`crate::units::entities::chain_beam`), played by [`route_cast_visuals`] and, for an aura's
/// state kit, [`arm_aura_state_fx`].
#[derive(Resource, Default)]
pub(crate) struct BeamKitWaits {
    waits: Vec<BeamKitWait>,
    /// The clock the deadlines run on, stamped by [`route_cast_visuals`].
    now: f32,
}

impl BeamKitWaits {
    pub(crate) fn is_empty(&self) -> bool {
        self.waits.is_empty()
    }

    /// A beam reached `entity` with attachment `key`: its plays waiting on `spell_id` with that key
    /// go (`0x722760`).
    pub(crate) fn reach(&mut self, entity: Entity, spell_id: u32, key: i32) {
        for w in &mut self.waits {
            if w.entity == entity && w.spell_id == spell_id && w.key == key {
                w.reached = true;
            }
        }
    }

    fn hold(&mut self, entity: Entity, spell_id: u32, key: i32, what: WaitPlay, now: f32) {
        self.waits.push(BeamKitWait {
            entity,
            spell_id,
            key,
            what,
            deadline: now + BEAM_WAIT_SECS,
            reached: false,
        });
    }

    /// A location beam's area kit, held on its caster under the beam's sequence (`0x726b2c`).
    pub(crate) fn hold_area(
        &mut self,
        caster: Entity,
        spell_id: u32,
        sequence: i32,
        kit_id: u32,
        pos: Vec3,
        now: f32,
    ) {
        // The beam's location is a world point (`0x715400`).
        let what = WaitPlay::Area {
            kit_id,
            at: (pos, None),
        };
        self.hold(caster, spell_id, sequence, what, now);
    }

    /// A missile's targeting kit, held on its target or, with its ground aim, on its caster, under
    /// the ordinary key. 12340's replay zeroes the saved play's caster guid (`0x72820b`-`0x72820e`),
    /// so it names no beam source; the hold needs none (`0x702906` stamps one for the direct play).
    pub(crate) fn hold_targeting(
        &mut self,
        unit: Entity,
        spell_id: u32,
        kit_id: u32,
        at: Option<PointAt>,
        now: f32,
    ) {
        let what = WaitPlay::Targeting { kit_id, at };
        self.hold(unit, spell_id, NO_BEAM_KEY, what, now);
    }

    /// The reached targeting plays held at a point: `(unit, kit, point)`.
    #[cfg(test)]
    pub(crate) fn reached_targeting_points(&self) -> Vec<(Entity, u32, Vec3)> {
        let point = |w: &BeamKitWait| match w.what {
            WaitPlay::Targeting {
                kit_id,
                at: Some((at, _)),
                ..
            } if w.reached => Some((w.entity, kit_id, at)),
            _ => None,
        };
        self.waits.iter().filter_map(point).collect()
    }

    /// The reached kit and area plays, taken out; an unreached play past its deadline is dropped
    /// unplayed (`0x728140`).
    fn take_reached(&mut self, now: f32) -> Vec<BeamKitWait> {
        self.now = now;
        let (reached, held) = std::mem::take(&mut self.waits)
            .into_iter()
            .filter(|w| w.reached || now < w.deadline)
            .partition(|w| w.reached && !matches!(w.what, WaitPlay::AuraState));
        self.waits = held;
        reached
    }

    /// The reached aura state kits, taken out.
    fn take_reached_auras(&mut self) -> Vec<(Entity, u32)> {
        let mut reached = Vec::new();
        self.waits.retain(|w| {
            let take = w.reached && matches!(w.what, WaitPlay::AuraState);
            if take {
                reached.push((w.entity, w.spell_id));
            }
            !take
        });
        reached
    }
}

/// Whether the spell's first visual draws a beam, the wait's gate (`0x72af76`).
fn draws_beam(
    spells: &crate::frames::action::Spells,
    visuals: &SpellVisualCatalog,
    spell: u32,
) -> bool {
    spells
        .catalog
        .get(spell)
        .and_then(|d| visuals.stages(d.visual))
        .is_some_and(|s| visuals.has_chain_effect(s))
}

/// Whether a unit's play of `kit` for `spell_id` waits for the spell's beam (`0x72af60`); an
/// object's never does (`0x743570`).
pub(crate) fn kit_waits_for_beam(
    spells: &crate::frames::action::Spells,
    visuals: &SpellVisualCatalog,
    spell_id: u32,
    kit: &VisualKit,
) -> bool {
    kit.flags & benilla_formats::kit_flag::BEAM_WAIT != 0 && draws_beam(spells, visuals, spell_id)
}

/// Where a kit play may wait: the waits, and which entities are units.
struct BeamHold<'a> {
    waits: &'a mut BeamKitWaits,
    is_unit: &'a dyn Fn(Entity) -> bool,
}

/// Whether this kit play waits for the spell's beam instead of playing (`0x72af60`).
fn waits_for_beam(
    entity: Entity,
    spell_id: u32,
    kit: &VisualKit,
    visuals: &SpellVisualCatalog,
    out: &KitOut,
) -> bool {
    out.waits.as_ref().is_some_and(|h| (h.is_unit)(entity))
        && kit_waits_for_beam(out.spells, visuals, spell_id, kit)
}

/// Hold a unit's kit play on its beam, under the ordinary key.
fn hold_kit(out: &mut KitOut, entity: Entity, spell_id: u32, what: WaitPlay) {
    if let Some(h) = out.waits.as_mut() {
        let now = h.waits.now;
        h.waits.hold(entity, spell_id, NO_BEAM_KEY, what, now);
    }
}

/// The anim-kit effect lanes of a kit play: the unit's effect list add and the live torso anim the
/// cast-kit compare reads (`0x73b254`).
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct KitEffectLanes<'w, 's> {
    anim_effects: MessageWriter<'w, AnimKitEffectAdd>,
    torso: TorsoAnims<'w, 's>,
    /// The dispatcher's node cases (tint, anim rate, alpha), run for a replayed targeting kit
    /// (`0x72819c` -> `0x745230` -> `0x73b43b` -> `0x7265c0`).
    procs: MessageWriter<'w, AuraProc>,
    /// The channel field's spell clear (`0x743b40`).
    spell_clears: MessageWriter<'w, SpellEffectClear>,
    /// Our own spells' modifiers, which our cast time takes (`0x6d696e`).
    mods: Option<Res<'w, crate::spell::SpellModifiers>>,
    /// The cast-time test's spell rank: the skill lines and the worn weapons' templates.
    skill_lines: Option<Res<'w, crate::frames::spellbook::SkillLines>>,
    items: Option<Res<'w, Items>>,
}

/// The kit lanes [`route_cast_visuals`] writes but does not own, and the beam waits with their
/// clock, bundled into one param because the system is at Bevy's 16-`SystemParam` limit.
type KitSpawnWriters<'w, 's> = (
    MessageWriter<'w, MissileSpawn>,
    MessageWriter<'w, crate::units::entities::dest_fx::GroundBurst>,
    MessageWriter<'w, ChainProcPlay>,
    MessageWriter<'w, SpellKitShake>,
    MessageWriter<'w, crate::units::weapon_trail::TrailArm>,
    MessageWriter<'w, BaseAnimRecompute>,
    MessageWriter<'w, DelayedAreaKit>,
    MessageWriter<'w, crate::spell::aura_visual::BodyProcPlay>,
    MessageWriter<'w, MissileRelease>,
    MessageWriter<'w, ChannelSpellLeft>,
    MessageWriter<'w, KitEffectClear>,
    Option<ResMut<'w, BeamKitWaits>>,
    Res<'w, Time>,
    MessageWriter<'w, PrecastAnim>,
    // Our trajectory casts whose visuals played at the press (`0x809f80`).
    Option<ResMut<'w, crate::units::vehicle::LocalTrajectoryGos>>,
    KitEffectLanes<'w, 's>,
);

/// The writers one kit play fans out to.
struct KitOut<'a, 'w1, 'w2, 'w3, 'w4, 'w5, 'w6, 'w7, 'w8, 'w9, 's9, 'w10, 'w11> {
    oneshots: &'a mut MessageWriter<'w1, EmoteAnim>,
    wounds: &'a mut MessageWriter<'w2, WoundAnim>,
    sounds: &'a mut MessageWriter<'w3, SpellKitSound>,
    fx: &'a mut MessageWriter<'w4, SpellKitFx>,
    /// The kit's beam, the dispatcher's chain case.
    chain: &'a mut MessageWriter<'w5, ChainProcPlay>,
    shakes: &'a mut MessageWriter<'w6, SpellKitShake>,
    /// The kit's weapon-trail arm (type-8 case), a latch drawn from the unit's next animation.
    trails: &'a mut MessageWriter<'w7, crate::units::weapon_trail::TrailArm>,
    /// The base recompute a state-stage kit's anim id spends itself on.
    recomputes: &'a mut MessageWriter<'w8, BaseAnimRecompute>,
    /// The stow a kit's weapon effects ask for ([`stow_for_weapon_effects`]).
    sheaths: &'a mut super::SheathCalls<'w9, 's9>,
    /// The spell table, for the plays' attribute gates.
    spells: &'a crate::frames::action::Spells,
    /// The flash and procedural fade cases of the dispatcher.
    body: &'a mut MessageWriter<'w10, crate::spell::aura_visual::BodyProcPlay>,
    /// The anim-kit effect add a state or hold play writes (`0x73b30d`, `0x73b3fa`); `None` for a
    /// play whose type never adds one.
    anim_effects: Option<&'a mut MessageWriter<'w11, AnimKitEffectAdd>>,
    /// The live torso anim the cast-kit compare reads (`0x73b254`).
    torso_anim: &'a dyn Fn(Entity) -> Option<u16>,
    /// Where a beam spell's flag-`0x1` kit waits; `None` plays it at once, as a released play does.
    waits: Option<BeamHold<'a>>,
}

/// The dispatcher's flash and fade cases for one kit play, every filled slot in order (`0x7265c0`).
fn play_body_procs(
    body: &mut MessageWriter<crate::spell::aura_visual::BodyProcPlay>,
    entity: Entity,
    spell_id: u32,
    kit: &VisualKit,
) {
    for proc in kit
        .char_procs()
        .filter(crate::spell::aura_visual::is_body_proc)
    {
        body.write(crate::spell::aura_visual::BodyProcPlay {
            entity,
            spell_id,
            proc,
        });
    }
}

/// The kit player's play type (`0x745230`'s switch), which sets the play flag bit it adds.
#[allow(dead_code)] // the channel and targeting flag words have no reader yet
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KitKind {
    /// Type 0: a cast kit (`0x80`, one-shot `0x20`).
    Cast,
    /// Types 1, 5, 6 and 8: impact kits (one-shot `0x20`).
    Impact,
    /// Type 2: the state stage (`0x21000`, the `0x1000` override bit).
    State,
    /// Type 3: `0x22000`.
    Channel,
    /// Type 4: a precast hold (`0x40`).
    Precast,
    /// Type 7: `0x22000`.
    Targeting,
}

/// Whether the spell's own first `SpellVisual` row has flag 0x10 (`0x7453a3`), the effect flag
/// 0x200000 that leaves an effect's sounds where they start.
fn sound_stays(
    spells: &crate::frames::action::Spells,
    visuals: &SpellVisualCatalog,
    spell_id: u32,
) -> bool {
    let display = spells.catalog.get(spell_id);
    display
        .and_then(|d| visuals.stages(d.visual))
        .is_some_and(|s| s.flags & 0x10 != 0)
}

/// [`sound_stays`] for a sound whose spell may have no row (`0x74532d`), which follows.
pub(crate) fn effect_sound_stays(
    spells: Option<&crate::frames::action::Spells>,
    visuals: Option<&SpellVisuals>,
    spell_id: u32,
) -> bool {
    spells
        .zip(visuals)
        .is_some_and(|(s, v)| sound_stays(s, &v.0, spell_id))
}

/// The effect flag word a unit kit play gives its effect-list entries (`0x745230`, `0x6f802d`):
/// the play type's bits, the raw-anim bit for kit flags `0x4` or `0x8` (`0x7453b5`), a mount aura's
/// `0x800000` (`0x74542a`-`0x74544c`) and `0x6f802d`'s `0x800`.
fn kit_effect_flags(
    spells: &crate::frames::action::Spells,
    visuals: &SpellVisualCatalog,
    spell_id: u32,
    kit: &VisualKit,
    kind: KitKind,
) -> u32 {
    let display = spells.catalog.get(spell_id);
    let mut flags = 0u32;
    if kit.shake.is_some() {
        flags |= 0x10;
    }
    if display.is_some_and(|d| d.missile > 0) {
        flags |= 0x40_0000;
    }
    if sound_stays(spells, visuals, spell_id) {
        flags |= 0x20_0000;
    }
    let raw_kit = benilla_formats::kit_flag::RAW_ANIM | benilla_formats::kit_flag::NO_TIER_RESOLVE;
    if kit.flags & raw_kit != 0 {
        flags |= anim_kit_flag::RAW_ANIM;
    }
    match kind {
        KitKind::Cast => flags = (flags & !0x21) | 0x20 | 0x80,
        KitKind::Impact => flags = (flags & !0x21) | 0x20,
        KitKind::State => {
            flags |= anim_kit_flag::STATE_STAGE;
            if display.is_some_and(|d| {
                d.effect_apply_aura
                    .contains(&benilla_formats::SPELL_AURA_MOUNTED)
            }) {
                flags |= anim_kit_flag::MOUNT_AURA;
            }
        }
        KitKind::Channel => {
            if display.is_some() {
                flags = (flags & !0x21) | 0x20;
            }
            flags |= 0x22_000;
        }
        KitKind::Precast => flags |= 0x40,
        KitKind::Targeting => flags |= 0x22_000,
    }
    flags | anim_kit_flag::ADDED
}

/// The anim the spell's own first `SpellVisual` row's cast kit names (`0x745230`'s cast-kit read
/// at `0x73b224`): a positive anim (`0x73b24c`), else `None`.
fn cast_kit_anim(
    spells: &crate::frames::action::Spells,
    visuals: &SpellVisualCatalog,
    spell_id: u32,
) -> Option<u16> {
    let visual = spells.catalog.get(spell_id)?.visual;
    let cast = visuals.stages(visual)?.cast;
    if cast == 0 {
        return None;
    }
    visuals.kit(cast).and_then(|k| k.anim_id).filter(|&a| a > 0)
}

/// A unit's current torso anim (`0x717260`) from its live driver, for the kit play's cast-kit
/// compare (`0x73b254`): the key bone's clip, else bone 0's. A unit without a loaded driver reads
/// as `None`, as the reference returns `-1`.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct TorsoAnims<'w, 's> {
    units: Query<
        'w,
        's,
        (
            &'static super::AnimDriver,
            &'static benilla_world::rig_anim::AnimPlayer,
            &'static benilla_assets::ModelAnimations,
        ),
    >,
}

impl TorsoAnims<'_, '_> {
    fn torso(&self, entity: Entity) -> Option<u16> {
        let (drv, player, anims) = self.units.get(entity).ok()?;
        drv.torso_anim(player, anims)
    }
}

/// The state-stage anim leg of `0x73b140` (`0x73b2af`-`0x73b3ff`): adds the kit's anim-kit effect
/// unless the channel hold carries it to the hold branch (`0x73b2b9`, `0x73b39d`), and re-picks the
/// base when the torso plays another anim (`0x73b319`-`0x73b34b`); a dead or dying id is played
/// directly by the driver's [`BaseAnimRecompute`] handling (`0x73b32b`-`0x73b33e`). The arg-12
/// model-effect gate (`0x73b2be`, `0x73b39d`) is not modelled: benilla's kit model FX are not
/// unit effect-list entries, so this unit effect is the one that carries `0x1000` either way.
#[allow(clippy::too_many_arguments)]
fn play_state_kit_anim(
    entity: Entity,
    spell_id: u32,
    kit: &VisualKit,
    torso: Option<u16>,
    fade: u32,
    spells: &crate::frames::action::Spells,
    visuals: &SpellVisualCatalog,
    recomputes: &mut MessageWriter<BaseAnimRecompute>,
    anim_effects: &mut MessageWriter<AnimKitEffectAdd>,
) {
    let Some(anim) = super::KitAnim::of(kit) else {
        return;
    };
    let flags = kit_effect_flags(spells, visuals, spell_id, kit, KitKind::State);
    let same_anim = cast_kit_anim(spells, visuals, spell_id).is_some_and(|a| Some(a) == torso);
    // `0x73b298`: a state play carries `0x1000`; the channel hold is the cast kit's anim on the
    // torso (`0x73b254`).
    let hold_channel = flags & 0x1000 != 0 && same_anim;
    let effect = AnimKitEffect {
        spell_id,
        kit_id: kit.id,
        anim,
        fade,
        flags,
    };
    let re_picks = torso != Some(anim.anim_id);
    anim_effects.write(AnimKitEffectAdd {
        entity,
        effect,
        repick: match (re_picks, hold_channel) {
            (false, _) => KitRepick::None,
            (true, false) => KitRepick::After,
            (true, true) => KitRepick::Before,
        },
    });
    if re_picks {
        recomputes.write(BaseAnimRecompute {
            entity,
            anim_id: anim.anim_id,
            play: kit_anim_play(spells, visuals, spell_id, kit),
        });
    }
}

/// One kit play's policy on the reference's kit player:
/// - `persistent`: the effect models outlive the play (a precast or channel hold).
/// - `effects`: whether the models spawn; `false` for the impact hand-off's state stage, whose
///   models [`arm_aura_state_fx`] owns.
/// - `sound`: whether the kit sound rings; its leg has no self test at any stage.
#[derive(Clone, Copy)]
struct KitPlay {
    persistent: bool,
    effects: bool,
    sound: bool,
    /// The models' animation lifecycle ([`FxStage`]).
    stage: FxStage,
    /// The kit player's play type: the state stage compares rather than plays (`0x73b2af`).
    kind: KitKind,
    /// The play's caster guid as an entity; only a state-stage play hands it to the beam.
    caster: Option<Entity>,
    /// The models' reap class.
    class: FxClass,
    /// A type-0 play (the GO's, `0x800dd0`'s trajectory press, a stage-0 push): its anim carries
    /// [`AnimPlayFlags::LATCHES`].
    latches: bool,
    /// The play's fade stamp (`[play+0x30]`, the effect's `[+0xa0]` at `0x6f8033`): a targeting kit's
    /// flight stamp (`0x70292c`), 0 for every other play.
    fade: u32,
    /// The play lays the hit's own severity-0 flinch behind its anim (`0x73b413`-`0x73b41d`).
    flinch: bool,
}

impl KitPlay {
    /// Stages 0 and 1: self-terminating models, every leg on.
    const DISCRETE: Self = Self {
        persistent: false,
        effects: true,
        sound: true,
        stage: FxStage::OneShot,
        kind: KitKind::Impact,
        caster: None,
        class: FxClass::Hold,
        latches: false,
        fade: 0,
        flinch: false,
    };

    /// What holds the play's looping sound: a cast or impact kit's plays once (`0x7453f2`).
    fn loop_hold(&self) -> Option<LoopHold> {
        match (self.kind, self.class) {
            (KitKind::Cast | KitKind::Impact | KitKind::Channel, _) => None,
            (KitKind::Precast, _) => Some(LoopHold::Precast),
            (_, FxClass::Targeting(fade)) => Some(LoopHold::Targeting(fade)),
            _ => Some(LoopHold::State),
        }
    }
}

/// A kit play's anim flags: its own, and the weapons kept by `Attributes & 0x40000` (`0x73b1c9`)
/// or by a missile model of -1 or -2 in the spell's own first `SpellVisual` row, never the
/// low-violence pick nor the ranged weapon's merge (`0x74532f`, `0x73b1dc`).
fn kit_anim_play(
    spells: &crate::frames::action::Spells,
    visuals: &SpellVisualCatalog,
    spell_id: u32,
    kit: &VisualKit,
) -> AnimPlayFlags {
    let mut play = AnimPlayFlags::from_kit(kit.flags);
    let Some(def) = spells.catalog.get(spell_id) else {
        return play;
    };
    let weapon_missile = visuals
        .stages(def.visual)
        .is_some_and(|s| matches!(s.missile_model as i32, -2 | -1));
    if def.attributes & 0x40000 != 0 || weapon_missile {
        play.0 |= AnimPlayFlags::KEEP_WEAPONS;
    }
    play
}

fn play_kit(
    entity: Entity,
    spell_id: u32,
    kit: &VisualKit,
    play: KitPlay,
    seq: u64,
    visuals: &SpellVisualCatalog,
    out: &mut KitOut,
) {
    // The whole play waits for the beam to reach this unit (`0x72af60`).
    if waits_for_beam(entity, spell_id, kit, visuals, out) {
        let what = WaitPlay::Kit {
            kit: Box::new(*kit),
            play,
            seq,
            at: None,
        };
        hold_kit(out, entity, spell_id, what);
        return;
    }
    if let Some(anim_id) = kit.anim_id {
        if play.kind == KitKind::State {
            // `0x73b2af`: the state stage's anim leg. The state kit's effect lands in the unit's
            // effect list; the driver picks the override from it (`0x71e400`).
            let torso = (out.torso_anim)(entity);
            if let Some(anim_effects) = out.anim_effects.as_deref_mut() {
                play_state_kit_anim(
                    entity,
                    spell_id,
                    kit,
                    torso,
                    play.fade,
                    out.spells,
                    visuals,
                    out.recomputes,
                    anim_effects,
                );
            } else {
                out.recomputes.write(BaseAnimRecompute {
                    entity,
                    anim_id,
                    play: kit_anim_play(out.spells, visuals, spell_id, kit),
                });
            }
        } else {
            let mut play_flags = kit_anim_play(out.spells, visuals, spell_id, kit);
            play_flags.0 |= AnimPlayFlags::KIT;
            if play.latches {
                play_flags.0 |= AnimPlayFlags::LATCHES;
            }
            out.oneshots.write(EmoteAnim {
                entity,
                anim_id,
                seq,
                via_player: false,
                play: play_flags,
            });
        }
    }
    if play.flinch {
        out.wounds.write(WoundAnim {
            entity,
            seq,
            after_kit: true,
        });
    }
    if let Some(kit_sound) = kit.sound.filter(|_| play.sound) {
        out.sounds.write(SpellKitSound::Play {
            entity,
            kit_sound,
            spell_id,
            kit_id: kit.id,
            hold: play.loop_hold(),
        });
    }
    // The camera shake plays at every stage: 12340's `0x73b4ce` arg-12 gate has no counterpart
    // because benilla's kit model FX play no shake.
    if let Some(group) = kit.shake {
        out.shakes.write(SpellKitShake::Play { entity, group });
    }
    // The beam case runs for every chain slot of every play, ungated by `play.effects`.
    for proc in kit.char_procs().filter_map(|p| p.as_chain()) {
        out.chain.write(ChainProcPlay {
            entity,
            spell_id,
            proc,
            kit_id: kit.id,
            // Of the unit plays built here only the state stage sets `0x1000` (`0x745409`).
            from: play.caster.filter(|_| play.kind == KitKind::State),
        });
    }
    play_body_procs(out.body, entity, spell_id, kit);
    // The trail, drawn by its own play whatever the kit's anim (`0x73b440`).
    if let Some(trail) = kit.trail_proc() {
        out.trails
            .write(crate::units::weapon_trail::TrailArm { entity, trail });
    }
    if !play.effects {
        return;
    }
    stow_for_weapon_effects(out.sheaths, out.spells, entity, spell_id, kit);
    let effects = resolve_kit_effects(visuals, kit);
    if !effects.is_empty() {
        out.fx.write(SpellKitFx::Begin {
            entity,
            spell_id,
            persistent: play.persistent,
            class: play.class,
            stage: play.stage,
            effects,
        });
    }
}

/// The lanes a unit kit play fans out to from outside the cast router: the missile's targeting kit.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct UnitKitLanes<'w, 's> {
    oneshots: MessageWriter<'w, EmoteAnim>,
    wounds: MessageWriter<'w, WoundAnim>,
    pub(crate) sounds: MessageWriter<'w, SpellKitSound>,
    pub(crate) fx: MessageWriter<'w, SpellKitFx>,
    pub(crate) kit_clears: MessageWriter<'w, KitEffectClear>,
    chain: MessageWriter<'w, ChainProcPlay>,
    shakes: MessageWriter<'w, SpellKitShake>,
    trails: MessageWriter<'w, crate::units::weapon_trail::TrailArm>,
    recomputes: MessageWriter<'w, BaseAnimRecompute>,
    anim_effects: MessageWriter<'w, AnimKitEffectAdd>,
    sheaths: super::SheathCalls<'w, 's>,
    body: MessageWriter<'w, crate::spell::aura_visual::BodyProcPlay>,
    procs: MessageWriter<'w, AuraProc>,
    spells: Option<Res<'w, crate::frames::action::Spells>>,
    torso: TorsoAnims<'w, 's>,
}

impl UnitKitLanes<'_, '_> {
    /// A missile's targeting kit on its target at stage 2, the whole kit player with the caster as
    /// the play's guid and the flight's fade stamp (`0x702906`, `0x702923`). Only the models take
    /// the stamp: the dispatcher's beams and anim rate get none (`0x73b434`), so the flight's
    /// clear leaves them (`0x744cc8`).
    pub(crate) fn play_targeting_kit(
        &mut self,
        target: Entity,
        caster: Entity,
        spell_id: u32,
        kit: &VisualKit,
        fade: u32,
        visuals: &SpellVisualCatalog,
    ) {
        let Some(spells) = self.spells.as_deref() else {
            return; // no client data
        };
        let torso = self.torso.torso(target);
        let torso_of = move |_: Entity| torso;
        let mut out = KitOut {
            oneshots: &mut self.oneshots,
            wounds: &mut self.wounds,
            sounds: &mut self.sounds,
            fx: &mut self.fx,
            chain: &mut self.chain,
            shakes: &mut self.shakes,
            trails: &mut self.trails,
            recomputes: &mut self.recomputes,
            anim_effects: Some(&mut self.anim_effects),
            sheaths: &mut self.sheaths,
            spells,
            body: &mut self.body,
            torso_anim: &torso_of,
            // The missile's arm holds a waiting kit before it plays (`0x72af60`).
            waits: None,
        };
        let play = KitPlay {
            persistent: true,
            stage: state_stage(kit),
            kind: KitKind::State,
            caster: Some(caster),
            class: FxClass::Targeting(fade),
            fade,
            ..KitPlay::DISCRETE
        };
        // Stage 2 never plays the anim, so no one-shot takes the sequence stamp.
        play_kit(target, spell_id, kit, play, 0, visuals, &mut out);
        play_proc_nodes(&mut self.procs, target, spell_id, kit);
    }
}

/// The dispatcher's node cases (tint, anim rate, alpha) for one kit play, keyed by spell, the anim
/// rate also by kit for a kit clear to match (`0x7265c0`).
fn play_proc_nodes(
    procs: &mut MessageWriter<AuraProc>,
    entity: Entity,
    spell_id: u32,
    kit: &VisualKit,
) {
    let nodes: Vec<crate::spell::aura_visual::AuraNode> = kit
        .char_procs()
        .filter_map(crate::spell::aura_visual::node_for)
        .collect();
    if !nodes.is_empty() {
        procs.write(AuraProc::Begin {
            entity,
            spell_id,
            nodes,
            kit_id: kit.id,
            body_only: kit.flags & benilla_formats::kit_flag::FADE_BODY_ONLY != 0,
        });
    }
}

/// A kit played at a world point rather than on a unit, the area kits' form (`0x745230` with a
/// position): each effect slot's model once at the point, the sound and the shake there. The
/// anim, beam and trail legs need a unit and do not run.
#[allow(clippy::too_many_arguments)] // the kit, its point and the three lanes it writes
fn play_kit_at(
    kit: &VisualKit,
    pos: Vec3,
    (spell_id, holder): (u32, Option<Entity>),
    ride: Option<crate::game_world::transport::DeckRide>,
    visuals: &SpellVisualCatalog,
    sounds: &mut MessageWriter<SpellKitSound>,
    shakes: &mut MessageWriter<SpellKitShake>,
    bursts: &mut MessageWriter<crate::units::entities::dest_fx::GroundBurst>,
) {
    let slots = kit.effects();
    play_models_at(
        kit,
        slots,
        pos,
        (spell_id, holder),
        ride,
        visuals,
        sounds,
        shakes,
        bursts,
    );
}

/// An area kit at a point: its head, world, base and attach models (`0x745230`), with no caster base and world alone (`0x802385`).
#[allow(clippy::too_many_arguments)] // the kit, its point and the three lanes it writes
fn play_area_kit_at(
    kit: &VisualKit,
    pos: Vec3,
    (spell_id, holder): (u32, Option<Entity>),
    ride: Option<crate::game_world::transport::DeckRide>,
    visuals: &SpellVisualCatalog,
    sounds: &mut MessageWriter<SpellKitSound>,
    shakes: &mut MessageWriter<SpellKitShake>,
    bursts: &mut MessageWriter<crate::units::entities::dest_fx::GroundBurst>,
) {
    let slots = area_slots(kit).filter(|&(tag, _)| holder.is_some() || tag != AREA_PLAY_TAGS[0]);
    play_models_at(
        kit,
        slots,
        pos,
        (spell_id, holder),
        ride,
        visuals,
        sounds,
        shakes,
        bursts,
    );
}

/// The slots an area or targeting kit plays at a point.
fn area_slots(kit: &VisualKit) -> impl Iterator<Item = (u16, u32)> + '_ {
    kit.effects()
        .filter(|(tag, _)| AREA_PLAY_TAGS.contains(tag))
}

/// The models a kit held at a point plants, `(path, attach row, scale)`, and whether it is the first, which sounds (`0x745230`).
pub(crate) fn area_kit_models<'a>(
    visuals: &'a SpellVisualCatalog,
    kit: &VisualKit,
) -> impl Iterator<Item = (&'a str, Option<benilla_formats::ModelAttach>, f32, bool)> {
    let rows = visuals.model_attachments(kit.id).iter();
    let rows = rows.map(|a| (0, a.effect, Some(*a)));
    let models: Vec<_> = area_slots(kit)
        .map(|(tag, e)| (tag, e, None))
        .chain(rows)
        .filter_map(|(tag, e, row)| Some((tag, e, row, visuals.effect_path(e)?)))
        .collect();
    let order = |i: &usize| effect_order(models[*i].0, models[*i].2.is_some());
    let first = (0..models.len()).min_by_key(order);
    let models = models.into_iter().enumerate();
    models.map(move |(i, (_, effect, attach, path))| {
        let scale = point_scale(visuals, effect);
        (path, attach, scale, first == Some(i))
    })
}

/// A model placed at a point: its row's scale from 1 (`0x6f8ae0`).
fn point_scale(visuals: &SpellVisualCatalog, effect: u32) -> f32 {
    visuals.effect_scale(effect).map_or(1.0, |s| s.planted(1.0))
}

/// The models `slots` names and the kit's attach rows at a point, with its sound and shake. On a
/// transport the models ride it (`0x6fa0b6`); the sound and shake ring once at its place now
/// (`0x6f7720`).
#[allow(clippy::too_many_arguments)] // the kit, its point and the three lanes it writes
fn play_models_at(
    kit: &VisualKit,
    slots: impl Iterator<Item = (u16, u32)>,
    pos: Vec3,
    (spell_id, holder): (u32, Option<Entity>),
    ride: Option<crate::game_world::transport::DeckRide>,
    visuals: &SpellVisualCatalog,
    sounds: &mut MessageWriter<SpellKitSound>,
    shakes: &mut MessageWriter<SpellKitShake>,
    bursts: &mut MessageWriter<crate::units::entities::dest_fx::GroundBurst>,
) {
    let owner = holder.map(|unit| (unit, spell_id));
    let rows = visuals.model_attachments(kit.id).iter();
    let rows = rows
        .filter(|_| owner.is_some())
        .map(|a| (0, a.effect, Some(*a)));
    let models: Vec<_> = slots
        .map(|(tag, e)| (tag, e, None))
        .chain(rows)
        .filter_map(|(tag, e, row)| Some((tag, e, row, visuals.effect_path(e)?)))
        .collect();
    // With no model the sound is an effect of its unit's list (`0x6f7e60`); with no caster only a model sounds (`0x802374`).
    let carried = !models.is_empty();
    let order = |i: &usize| effect_order(models[*i].0, models[*i].2.is_some());
    let first = match owner {
        Some(_) => (0..models.len()).min_by_key(order),
        None => carried.then_some(0),
    };
    for (i, (_, effect, attach, path)) in models.into_iter().enumerate() {
        bursts.write(crate::units::entities::dest_fx::GroundBurst {
            path: path.to_string(),
            pos,
            attach,
            scale: point_scale(visuals, effect),
            turn: Quat::IDENTITY,
            owner,
            spell_id,
            kit_id: kit.id,
            looping: false,
            ride,
            voice: kit.sound.filter(|_| first == Some(i)),
        });
    }
    if let Some(kit_sound) = kit.sound.filter(|_| carried || owner.is_some()) {
        // Impacts and area plays with a spell clear the loop bit (`0x7453f8`, `0x745467`).
        let own = owner.filter(|_| !carried);
        sounds.write(SpellKitSound::PlayAt {
            pos,
            kit_sound,
            by_model: carried,
            caster: owner.map(|(unit, _)| unit),
            hold: own.map(|(unit, spell)| (unit, spell, kit.id, LoopHold::OneShot)),
        });
    }
    if let Some(group) = kit.shake {
        shakes.write(SpellKitShake::PlayAt { pos, group });
    }
}

/// `SpellVisual` column 24 at a dest point, deferred: for a GO, to when a missile of the spell's
/// speed would land there, the reference queueing it on the caster stamped
/// `now + distance / speed` (`0x80efb6`, `0x80e7f3`); for a dest-location notify, by its delay.
#[derive(Message, Clone, Copy, Debug, PartialEq)]
pub(crate) struct DelayedAreaKit {
    pub(crate) kit_id: u32,
    pub(crate) pos: Vec3,
    pub(crate) wait: AreaKitWait,
    /// The transport the point is on and the point in its frame, placed through it when due;
    /// `pos` is its place at the GO.
    pub(crate) deck: Option<(Entity, Vec3)>,
    /// The unit whose kit player holds it, through which its models ride the transport and in
    /// whose effect list they are, and the spell.
    pub(crate) source: Option<(Entity, u32)>,
    /// The spell, which a cast with no caster has too.
    pub(crate) spell_id: u32,
}

/// How long a [`DelayedAreaKit`] waits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum AreaKitWait {
    /// The flight from the caster to `to` at `Spell.dbc` Speed, yards per second, above 0: at once
    /// with no caster position.
    Flight {
        caster: Entity,
        speed: f32,
        to: Vec3,
    },
    /// The flight from a fixed point at Speed.
    FlightFrom { from: Vec3, speed: f32 },
    /// A fixed wait, in seconds.
    Secs(f32),
}

/// How long a [`DelayedAreaKit`] waits: the source-to-point distance over the speed, at once
/// with no source.
fn area_kit_delay(from: Option<Vec3>, pos: Vec3, speed: f32) -> f32 {
    from.map_or(0.0, |c| c.distance(pos) / speed)
}

/// A dest-location cast's visuals off `SMSG_NOTIFY_DEST_LOC_SPELL_CAST` ([`play_no_caster_dest`]).
#[allow(clippy::too_many_arguments)] // a Bevy system's full input set
pub(super) fn play_dest_loc_casts(
    mut casts: MessageReader<super::DestLocCast>,
    spells: Option<Res<crate::frames::action::Spells>>,
    visuals: Option<Res<SpellVisuals>>,
    mut sounds: MessageWriter<SpellKitSound>,
    mut shakes: MessageWriter<SpellKitShake>,
    mut bursts: MessageWriter<crate::units::entities::dest_fx::GroundBurst>,
    mut delayed: MessageWriter<DelayedAreaKit>,
    mut missiles: MessageWriter<MissileSpawn>,
    me: Query<Entity, With<benilla_session::net::SelfPlayer>>,
) {
    let (Some(spells), Some(visuals)) = (spells.as_deref(), visuals.as_deref()) else {
        casts.clear();
        return;
    };
    for c in casts.read() {
        play_no_caster_dest(
            c,
            spells,
            &visuals.0,
            NoCasterOut {
                sounds: &mut sounds,
                shakes: &mut shakes,
                bursts: &mut bursts,
                delayed: &mut delayed,
                missiles: &mut missiles,
            },
            me.iter().next(),
        );
    }
}

/// The lanes [`play_no_caster_dest`] writes.
struct NoCasterOut<'a, 'w1, 'w2, 'w3, 'w4, 'w5> {
    sounds: &'a mut MessageWriter<'w1, SpellKitSound>,
    shakes: &'a mut MessageWriter<'w2, SpellKitShake>,
    bursts: &'a mut MessageWriter<'w3, crate::units::entities::dest_fx::GroundBurst>,
    delayed: &'a mut MessageWriter<'w4, DelayedAreaKit>,
    missiles: &'a mut MessageWriter<'w5, MissileSpawn>,
}

/// The no-caster dest visuals (`0x8022d0`), off the spell's first visual unpicked: column 23 at
/// once, then a missile or column 24; `player` is our own, where such a missile lands.
fn play_no_caster_dest(
    c: &super::DestLocCast,
    spells: &crate::frames::action::Spells,
    visuals: &SpellVisualCatalog,
    out: NoCasterOut,
    player: Option<Entity>,
) {
    let Some(display) = spells.catalog.get(c.spell_id) else {
        return;
    };
    let Some(stages) = visuals.stages(display.visual).copied() else {
        return;
    };
    if let Some(kit) = visuals.kit(stages.instant_area_kit) {
        // Placed once: a no-caster effect has no unit to re-place it through (`0x6f7d79`).
        play_area_kit_at(
            kit,
            c.dest,
            (c.spell_id, None),
            None,
            visuals,
            out.sounds,
            out.shakes,
            out.bursts,
        );
    }
    let speed = display.speed;
    let missile = stages.missile_gate != 0 && stages.missile_model != 0 && speed > 0.0;
    if let Some(player) = player.filter(|_| missile) {
        // An item model (-1 to -5) has no caster to take it from: the error cube (`0x80249a`).
        let item_model = (-5..=-1).contains(&(stages.missile_model as i32));
        let path = (!item_model)
            .then(|| visuals.effect_path(stages.missile_model))
            .flatten()
            .unwrap_or(ERROR_CUBE);
        let mut shape =
            crate::units::entities::MissileShape::of(Some(&stages), Some(&stages), Some(&stages));
        shape.source = None;
        shape.impact_offset = Vec3::ZERO;
        // A flight with no caster arms no targeting kit (`0x7022d0`).
        shape.targeting_kit = 0;
        let scale = visuals
            .effect_scale(stages.missile_model)
            .map_or(1.0, |s| s.scale);
        out.missiles.write(MissileSpawn {
            // It lands on our own player, the no-caster arm of `0x700e20`.
            caster: player,
            spell_id: c.spell_id,
            path: Some(path.to_string()),
            item: None,
            dest_tag: None,
            speed,
            targets: Vec::new(),
            reflects: Vec::new(),
            reflect_glances: false,
            scale,
            ground_aim: Some(c.dest),
            missile_sound: stages.missile_sound,
            awaits_release: false,
            trajectory: c
                .trajectory
                .map(|t| (t, visuals.missile(display.missile).copied())),
            shape,
            from: Some(c.src),
            list: None,
            aim_deck: None,
            // No caster queue to order against.
            seq: 0,
        });
        return;
    }
    if visuals.kit(stages.impact_area_kit).is_none() {
        return;
    }
    out.delayed.write(DelayedAreaKit {
        kit_id: stages.impact_area_kit,
        pos: c.dest,
        // A trajectory missile lands at the packet's delay (`0x80266f`).
        wait: if missile && c.trajectory.is_none() {
            AreaKitWait::FlightFrom { from: c.src, speed }
        } else {
            AreaKitWait::Secs(c.delay_ms as f32 / 1000.0)
        },
        deck: None,
        source: None,
        spell_id: c.spell_id,
    });
}

/// Queue each [`DelayedAreaKit`] and play the due ones at their point ([`play_kit_at`]).
pub(super) fn play_delayed_area_kits(
    mut queued: MessageReader<DelayedAreaKit>,
    casters: Query<&GlobalTransform>,
    visuals: Option<Res<SpellVisuals>>,
    time: Res<Time>,
    mut sounds: MessageWriter<SpellKitSound>,
    mut shakes: MessageWriter<SpellKitShake>,
    mut bursts: MessageWriter<crate::units::entities::dest_fx::GroundBurst>,
    mut pending: Local<Vec<(f32, DelayedAreaKit)>>,
) {
    let now = time.elapsed_secs();
    for q in queued.read() {
        let wait = match q.wait {
            AreaKitWait::Flight { caster, speed, to } => {
                let from = casters.get(caster).ok().map(|g| g.translation());
                area_kit_delay(from, to, speed)
            }
            AreaKitWait::FlightFrom { from, speed } => area_kit_delay(Some(from), q.pos, speed),
            AreaKitWait::Secs(secs) => secs,
        };
        pending.push((now + wait, *q));
    }
    if pending.is_empty() {
        return;
    }
    let Some(visuals) = visuals.as_deref() else {
        pending.clear();
        return; // no client data
    };
    pending.retain(
        |&(
            due,
            DelayedAreaKit {
                kit_id,
                pos,
                deck,
                source,
                spell_id,
                ..
            },
        )| {
            if now < due {
                return true;
            }
            // A transport's point plays where the transport is now (`0x80f276`).
            let pos = deck
                .and_then(|(d, local)| {
                    Some(crate::units::entities::deck_place(
                        local,
                        casters.get(d).ok()?,
                    ))
                })
                .unwrap_or(pos);
            let ride = source.and_then(|(u, _)| deck_ride(deck, u));
            if let Some(kit) = visuals.0.kit(kit_id) {
                play_area_kit_at(
                    kit,
                    pos,
                    (spell_id, source.map(|(unit, _)| unit)),
                    ride,
                    &visuals.0,
                    &mut sounds,
                    &mut shakes,
                    &mut bursts,
                );
            }
            false
        },
    );
}

/// The GO's missiles by its targets' kind (`0x80f493`): a multi-target spell flies one missile with
/// every target, at the point or hopping them (`0x800180`); any other flies one per unit or object,
/// else one at the point carrying the group, hits and misses apart (`0x7fffb0`).
fn go_missiles(
    go: &SpellGoTargets,
    display: &benilla_formats::SpellDisplay,
    visual_flags: u32,
    base: MissileSpawn,
) -> Vec<MissileSpawn> {
    use crate::units::entities::{ListedUnit, TargetList};
    let mask = go.target_mask;
    let located = mask & TARGET_LOCATIONS != 0;
    // A located missile aims at the dest, else the source (`0x7334c1`).
    // A point on a transport keeps its transport as the missile's (`0x7334d7`, `0x7334fb`).
    let (point, deck) = if mask & TARGET_DEST != 0 {
        (go.dest, go.dest_deck)
    } else {
        (go.src, go.src_deck)
    };
    let listed = |hits: bool| -> Vec<ListedUnit> {
        go.list
            .iter()
            .filter(|&&(_, result, _)| (result == 0) == hits)
            .map(|&(guid, result, reflect)| ListedUnit {
                guid,
                result,
                reflect,
            })
            .collect()
    };
    let mut out = Vec::new();
    if display.attributes_ex4 & ATTR_EX4_MULTI_TARGET_MISSILE != 0 {
        let units: Vec<ListedUnit> = go
            .list
            .iter()
            .map(|&(guid, result, reflect)| ListedUnit {
                guid,
                result,
                reflect,
            })
            .collect();
        // With no target and no point the missile is dropped (`0x7337e9`).
        if located || !units.is_empty() {
            let list = TargetList {
                results: !units.is_empty(),
                units,
                bounce: true,
                points: Vec::new(),
            };
            out.push(MissileSpawn {
                ground_aim: point.filter(|_| located),
                aim_deck: deck.filter(|_| located),
                list: Some(list),
                ..base.clone()
            });
        }
        // The extra points ride one more missile, aimed at the first (`0x80f50e`, `0x733e20`).
        if let Some(first) = go.points.first() {
            out.push(MissileSpawn {
                ground_aim: Some(first.world),
                aim_deck: first.deck.map(|d| (d, first.at)),
                list: Some(TargetList {
                    points: go.points.clone(),
                    bounce: true,
                    ..TargetList::default()
                }),
                ..base
            });
        }
        return out;
    }
    let unit_targets = !located || visual_flags & VISUAL_FLAG_UNIT_MISSILES != 0;
    let groups: [(Vec<MissileTarget>, bool); 2] = [
        (go.hits.iter().map(|&e| (e, None)).collect(), true),
        (
            go.misses.iter().map(|&(e, c)| (e, Some(c))).collect(),
            false,
        ),
    ];
    for (targets, hits) in groups {
        // The misses make missiles only when there are some (`0x80f544`).
        if !hits && targets.is_empty() {
            continue;
        }
        if !targets.is_empty() && mask & TARGET_UNIT_OR_OBJECT != 0 && unit_targets {
            out.push(MissileSpawn {
                targets,
                ..base.clone()
            });
        } else if located
            && (!targets.is_empty() || visual_flags & VISUAL_FLAG_NO_EMPTY_MISSILE == 0)
        {
            let units = listed(hits);
            out.push(MissileSpawn {
                ground_aim: point,
                aim_deck: deck,
                list: (!units.is_empty()).then_some(TargetList {
                    units,
                    results: !hits,
                    bounce: false,
                    points: Vec::new(),
                }),
                ..base.clone()
            });
        }
    }
    // One missile per extra point, carrying no list (`0x80f5a0`, `0x733820`).
    for p in &go.points {
        out.push(MissileSpawn {
            ground_aim: Some(p.world),
            aim_deck: p.deck.map(|d| (d, p.at)),
            ..base.clone()
        });
    }
    out
}

/// A per-target missile's target and, for a miss, its `SpellMissInfo`.
type MissileTarget = (Entity, Option<u8>);

/// The targets' unit and object bits, a per-target missile's gate (`0x800005`).
const TARGET_UNIT_OR_OBJECT: u32 = 0x802;
/// The source and dest location bits (`0x7fffe3`), and the dest alone (`0x7334c1`).
const TARGET_LOCATIONS: u32 = 0x60;
const TARGET_DEST: u32 = 0x40;
/// `AttributesEx4` `0x40000`: one missile carries every target (`0x80f493`).
const ATTR_EX4_MULTI_TARGET_MISSILE: u32 = 0x4_0000;
/// `SpellVisual` flags: a located cast still flies per unit (`0x7fffef`); no empty located
/// missile (`0x8000d3`).
const VISUAL_FLAG_UNIT_MISSILES: u32 = 0x1;
const VISUAL_FLAG_NO_EMPTY_MISSILE: u32 = 0x100;

/// A missile's item model by column 8 (`0x7338e2`): -1 to -3 the held slot's item, -4 and -5 the
/// ammo by its own folder, 0 the ammo model; `None` for a file id, or an item with no display.
fn missile_item(
    model: u32,
    ammo: Option<ItemModel>,
    held: impl FnOnce(u8) -> Option<ItemModel>,
) -> Option<MissileItem> {
    match model as i32 {
        m @ -3..=-1 => held((-1 - m) as u8).map(MissileItem::Held),
        -5 | -4 => ammo.map(MissileItem::Wire),
        0 => ammo.map(|a| MissileItem::Ammo(a.display_id)),
        _ => None,
    }
}

/// A GO whose caster is no unit (`0x80ed20`): no cast kit and no missile. A GameObject's dest and
/// extra points take the no-caster path when its row plays column 24 itself (`0x80f051`,
/// `0x80f3d8`); at Speed 0 each hit plays its target impact kit (`0x801f10`).
#[allow(clippy::too_many_arguments)] // the router's lanes, passed through
fn play_object_caster_go(
    go: &SpellGoTargets,
    display: &benilla_formats::SpellDisplay,
    plays_impact_area: bool,
    game_object: bool,
    player: Option<Entity>,
    spells: &crate::frames::action::Spells,
    visuals: &SpellVisualCatalog,
    out: &mut KitOut,
    (bursts, delayed, missiles): (
        &mut MessageWriter<crate::units::entities::dest_fx::GroundBurst>,
        &mut MessageWriter<DelayedAreaKit>,
        &mut MessageWriter<MissileSpawn>,
    ),
) {
    if benilla_assets::trace::enabled_for("fx") {
        benilla_assets::trace::line(
            "fx",
            &format!(
                "go object caster={} spell={} game_object={game_object} dest_kits={} dest={:?} \
                 points={} hits={}",
                go.caster,
                go.spell_id,
                game_object && plays_impact_area,
                go.dest,
                go.points.len(),
                go.hits.len()
            ),
        );
    }
    if game_object && plays_impact_area {
        let points = go.points.iter().map(|p| p.world);
        for at in go.dest.into_iter().chain(points) {
            let cast = super::DestLocCast {
                spell_id: go.spell_id,
                src: at,
                dest: at,
                delay_ms: 0,
                // Only a row with no missile gets here (`0x80ef53`), so no trajectory flies.
                trajectory: None,
            };
            let lanes = NoCasterOut {
                sounds: out.sounds,
                shakes: out.shakes,
                bursts,
                delayed,
                missiles,
            };
            play_no_caster_dest(&cast, spells, visuals, lanes, player);
        }
    }
    if display.speed > 0.0 {
        return;
    }
    let flinch = display.is_harmful();
    for &target in &go.hits {
        let play = ImpactPlay {
            spell_id: go.spell_id,
            missile: None,
            weapon_visual: None,
            on_caster: false,
            at: None,
            flinch,
            seq: go.seq,
        };
        play_impact(target, play, spells, visuals, out, bursts);
    }
}

/// Whether `SMSG_SPELL_GO` plays column 24 itself (`0x80ef23`): not when a missile carries it to
/// the landing (`HasMissile` and Speed > 0, `0x80ef53`), nor for a row that draws a beam
/// (`0x80ef71`).
fn go_plays_impact_area(visuals: &SpellVisualCatalog, stages: &VisualStages, speed: f32) -> bool {
    !(stages.missile_gate != 0 && speed > 0.0) && !visuals.has_chain_effect(stages)
}

/// A point a kit plays at: its world place now, and the transport it is on with the point in its
/// frame.
type PointAt = (Vec3, Option<(Entity, Vec3)>);

/// The ride of a point the unit `source` plays a kit at, when the point is on a transport.
fn deck_ride(
    deck: Option<(Entity, Vec3)>,
    source: Entity,
) -> Option<crate::game_world::transport::DeckRide> {
    deck.map(|(deck, local)| crate::game_world::transport::DeckRide {
        deck,
        local,
        source,
    })
}

/// One spell landing on one unit.
#[derive(Clone, Copy)]
struct ImpactPlay {
    spell_id: u32,
    /// A missile's arrival; an instant hit plays its impact kit alone, with no guid (`0x801f10`).
    missile: Option<MissileHit>,
    /// The ranged fallback of an instant hit's merged row; `None` on arrival (`0x703586`).
    weapon_visual: Option<u32>,
    /// The unit is the caster: the caster impact kit, else the target impact kit (`0x800d00`).
    on_caster: bool,
    /// Play the impact kit's models, sound and shake at this point, not on the unit (`0x702e5a`).
    at: Option<PointAt>,
    /// Lay the victim's severity-0 wound flinch beside the kit.
    flinch: bool,
    seq: u64,
}

/// A missile landing on a unit, as its hit reads it (`0x702db0`).
#[derive(Clone, Copy)]
struct MissileHit {
    /// The caster both of its plays carry (`0x702f5f`).
    caster: Entity,
    /// What the target holds of the spell as the missile arrives (`0x702f11`).
    aura: AuraHeld,
}

impl MissileHit {
    /// The hit on `target` of a missile `caster` fired for `spell_id`.
    fn on(
        caster: Entity,
        target: Option<(&ObjectStore, Option<&UnitAuras>)>,
        spell_id: u32,
    ) -> Self {
        let aura = target.map_or(AuraHeld::default(), |(store, auras)| {
            AuraHeld::of(store, auras, spell_id)
        });
        Self { caster, aura }
    }

    /// The arrival replays the state kit on a target holding the aura (`0x702f2e`).
    fn plays_state(&self, kit: &VisualKit) -> bool {
        self.aura.replays(kit.flags)
    }
}

/// What a missile's target holds of the spell when it arrives (`0x702f11`).
#[derive(Clone, Copy, Debug, Default)]
struct AuraHeld {
    /// Alive and holding the spell in a slot (`0x702f25`).
    held: bool,
    /// Holding it with an effect bit set (`0x702f3f`).
    applied: bool,
}

impl AuraHeld {
    /// The target's hold of `spell_id`: a dead or unknown unit holds nothing.
    fn of(store: &ObjectStore, auras: Option<&UnitAuras>, spell_id: u32) -> Self {
        let alive = store.0.unit_health().unwrap_or(0) > 0;
        let auras = auras.filter(|_| alive);
        Self {
            held: auras.is_some_and(|a| a.holds_spell(spell_id)),
            applied: auras.is_some_and(|a| a.has_applied(spell_id)),
        }
    }

    /// Whether the state kit replays: held, and applied under kit flag `0x80` (`0x702f2e`).
    fn replays(self, kit_flags: u32) -> bool {
        self.held && (self.applied || kit_flags & benilla_formats::kit_flag::ACTIVE_AURA_ONLY == 0)
    }
}

/// An aura's effect-index bits, its active test (`0x728300`, `0x72f8e1`).
const AURA_EFFECT_BITS: u8 = 0x7;

/// The impact kit a unit takes: column 14 on the caster, else 15, then column 3 (`0x800d00`).
fn impact_kit<'a>(
    visuals: &'a SpellVisualCatalog,
    stages: &VisualStages,
    on_caster: bool,
) -> Option<&'a VisualKit> {
    let own = if on_caster {
        stages.caster_impact
    } else {
        stages.target_impact
    };
    [own, stages.impact]
        .into_iter()
        .filter(|&id| id != 0)
        .find_map(|id| visuals.kit(id))
}

/// The unit-impact hand-off: the impact kit (stage 1), then for a missile the state kit's anim,
/// sound and beams when [`MissileHit::plays_state`], its models owned by [`arm_aura_state_fx`].
/// A harmful instant hit's flinch is its kit play's own, behind the anim (`0x73b41d`), and there is
/// none without a kit (`0x801ff7`); a missile's comes ahead of the kit whatever it plays (`0x702de9`).
fn play_impact(
    entity: Entity,
    impact: ImpactPlay,
    spells: &crate::frames::action::Spells,
    visuals: &SpellVisualCatalog,
    out: &mut KitOut,
    bursts: &mut MessageWriter<crate::units::entities::dest_fx::GroundBurst>,
) {
    let ImpactPlay {
        spell_id,
        missile,
        weapon_visual,
        on_caster,
        at,
        flinch,
        seq,
    } = impact;
    if flinch && missile.is_some() {
        out.wounds.write(WoundAnim {
            entity,
            seq,
            after_kit: false,
        });
    }
    let Some(stages) = resolve_stages(spells, visuals, spell_id, || weapon_visual) else {
        return;
    };
    let discrete = KitPlay {
        caster: missile.map(|m| m.caster),
        flinch: flinch && missile.is_none(),
        ..KitPlay::DISCRETE
    };
    if let Some(kit) = impact_kit(visuals, &stages, on_caster) {
        match at {
            None => play_kit(entity, spell_id, kit, discrete, seq, visuals, out),
            // The play waits whole, its point kept with it (`0x72af60`).
            Some(at) if waits_for_beam(entity, spell_id, kit, visuals, out) => {
                let what = WaitPlay::Kit {
                    kit: Box::new(*kit),
                    play: discrete,
                    seq,
                    at: Some(at),
                };
                hold_kit(out, entity, spell_id, what);
            }
            Some(at) => play_kit_split(
                entity, spell_id, kit, at, discrete, seq, visuals, out, bursts,
            ),
        }
    }
    if let Some(kit) = (stages.state != 0)
        .then(|| visuals.kit(stages.state))
        .flatten()
        .filter(|kit| missile.is_some_and(|m| m.plays_state(kit)))
    {
        let play = KitPlay {
            effects: false,
            kind: KitKind::State,
            stage: FxStage::State,
            ..discrete
        };
        play_kit(entity, spell_id, kit, play, seq, visuals, out);
    }
}

/// Clear the kit's effects of any spell at cast end or channel retarget (`0x7fec2f`, `0x73a557`).
fn clear_visual_kit(
    clears: &mut MessageWriter<KitEffectClear>,
    entity: Entity,
    kit: Option<&VisualKit>,
) {
    if let Some(kit) = kit {
        clears.write(KitEffectClear {
            entity,
            kit_id: kit.id,
            spell_id: None,
            fade: None,
        });
    }
}

/// The unit's cast state clears with its precast (`0x7fec00`), for the end of its running cast alone
/// (`0x7fed81`-`0x7fed9f`); `held` when the hold is this spell's. Never the channel's kit (`0x7fec2f`).
#[allow(clippy::too_many_arguments)]
fn clear_cast_state(
    commands: &mut Commands,
    pending: &mut EntityHashMap<Option<u32>>,
    precasts_on: &mut EntityHashMap<u32>,
    ev: &CastEvent,
    held: bool,
    store: Option<&ObjectStore>,
    weapon: impl FnOnce() -> Option<u32>,
    spells: &crate::frames::action::Spells,
    visuals: &SpellVisualCatalog,
    out: &mut KitOut,
    clears: &mut MessageWriter<KitEffectClear>,
) {
    let (entity, spell_id) = (ev.entity, ev.spell_id);
    if held {
        end_cast_hold(commands, pending, entity, store, spells, visuals);
    }
    if precasts_on.get(&entity) == Some(&spell_id) {
        precasts_on.remove(&entity);
    }
    repick_base(commands, spells, visuals, ev);
    // Whatever the hold: a precast kit with no anim still starts a loop.
    out.sounds
        .write(SpellKitSound::EndPrecast { entity, spell_id });
    out.fx.write(SpellKitFx::Reap {
        entity,
        spell_id,
        class: FxClass::PrecastKit,
    });
    let kit = resolve_kit(spells, visuals, spell_id, |s| s.precast, weapon);
    clear_visual_kit(clears, entity, kit.as_ref());
}

/// The end of a cast that is not the running one: a torso on the anim of the spell's own precast kit
/// ends it and picks again (`0x7fecd8`-`0x7fed79`).
fn end_torso_precast(
    precasts: &mut MessageWriter<PrecastAnim>,
    spells: &crate::frames::action::Spells,
    visuals: &SpellVisualCatalog,
    ev: &CastEvent,
) {
    let kit = resolve_kit(spells, visuals, ev.spell_id, |s| s.precast, || None);
    if let Some(anim_id) = kit.and_then(|k| k.anim_id).filter(|&a| a > 0) {
        precasts.write(PrecastAnim {
            entity: ev.entity,
            anim_id,
            seq: ev.seq,
            play: AnimPlayFlags::default(),
            kind: PrecastKind::End,
        });
    }
}

/// The cast-state clear's base re-pick (`0x7fec7a`): the spell's own visual, no weapon fallback,
/// whose precast kit names a start or an anim (`0x7fec68`).
fn repick_base(
    commands: &mut Commands,
    spells: &crate::frames::action::Spells,
    visuals: &SpellVisualCatalog,
    ev: &CastEvent,
) {
    let kit = resolve_kit(spells, visuals, ev.spell_id, |s| s.precast, || None);
    if kit.is_some_and(|k| k.rearms_base) {
        let (entity, seq) = (ev.entity, ev.seq);
        commands.queue(move |w: &mut World| super::RepickBy::ALWAYS.stamp_at(w, entity, seq));
    }
}

/// An impact kit split between the unit and a point: the unit keeps the anim, beam and trail
/// legs; the models, sound and shake go to the point.
#[allow(clippy::too_many_arguments)]
fn play_kit_split(
    entity: Entity,
    spell_id: u32,
    kit: &VisualKit,
    (at, deck): PointAt,
    base: KitPlay,
    seq: u64,
    visuals: &SpellVisualCatalog,
    out: &mut KitOut,
    bursts: &mut MessageWriter<crate::units::entities::dest_fx::GroundBurst>,
) {
    let unit_legs = VisualKit {
        shake: None,
        ..*kit
    };
    let play = KitPlay {
        effects: false,
        sound: false,
        ..base
    };
    play_kit(entity, spell_id, &unit_legs, play, seq, visuals, out);
    let ride = deck_ride(deck, entity);
    let owner = (spell_id, Some(entity));
    play_kit_at(
        kit, at, owner, ride, visuals, out.sounds, out.shakes, bursts,
    );
}

/// A cast's precast kit: the `0x400` ranged hold, the [`CastHold`], the anim's own play, the sound
/// and the persistent models; the whole play waits for the spell's beam when its kit says so
/// (`0x72af60`). `timed` when the caster's own cast time is above 0 (`0x73b275`).
#[allow(clippy::too_many_arguments)]
fn play_precast_kit(
    commands: &mut Commands,
    pending: &mut EntityHashMap<Option<u32>>,
    precasts: &mut MessageWriter<PrecastAnim>,
    entity: Entity,
    spell_id: u32,
    kit: &VisualKit,
    timed: bool,
    seq: u64,
    visuals: &SpellVisualCatalog,
    out: &mut KitOut,
) {
    if waits_for_beam(entity, spell_id, kit, visuals, out) {
        let what = WaitPlay::Precast {
            kit: Box::new(*kit),
            seq,
        };
        hold_kit(out, entity, spell_id, what);
        return;
    }
    let spells = out.spells;
    // The `0x400` weapon-visual hold: a ranged visual play sets it, any other clears it; it keeps
    // a remote shooter drawn.
    let ranged = spells
        .catalog
        .get(spell_id)
        .is_some_and(|d| d.ranged_slot());
    // Fallible: `model_fade::apply_despawn_fade` is unordered against this chain and can despawn
    // the unit before these commands apply.
    if ranged {
        commands.entity(entity).try_insert(super::RangedHold);
    } else {
        commands.entity(entity).try_remove::<super::RangedHold>();
    }
    // A start anim of 0 plays (`0x73b1f9`) but is never offered (`0x722590`).
    let start_anim = kit.start_anim.filter(|&a| a > 0);
    let held = kit.anim_id.filter(|&a| a > 0);
    if held.is_some() || start_anim.is_some() {
        commands.entity(entity).try_insert(CastHold {
            anim_id: held.unwrap_or(0),
            spell_id,
            ranged,
            start_anim,
            seq,
            play: AnimPlayFlags::from_kit(kit.flags),
        });
        pending.insert(entity, Some(spell_id));
    }
    play_precast_anim(precasts, entity, spell_id, kit, timed, seq, visuals, out);
    if let Some(kit_sound) = kit.sound {
        out.sounds.write(SpellKitSound::Play {
            entity,
            kit_sound,
            spell_id,
            kit_id: kit.id,
            hold: Some(LoopHold::Precast),
        });
    }
    stow_for_weapon_effects(out.sheaths, spells, entity, spell_id, kit);
    // Persistent until the cast resolves, re-armed forever (stage 4).
    let effects = resolve_kit_effects(visuals, kit);
    if !effects.is_empty() {
        out.fx.write(SpellKitFx::Begin {
            entity,
            spell_id,
            persistent: true,
            class: FxClass::PrecastKit,
            stage: FxStage::Relive,
            effects,
        });
    }
}

/// A precast kit's anim leg (`0x73b1ef`-`0x73b401`).
#[allow(clippy::too_many_arguments)]
fn play_precast_anim(
    precasts: &mut MessageWriter<PrecastAnim>,
    entity: Entity,
    spell_id: u32,
    kit: &VisualKit,
    timed: bool,
    seq: u64,
    visuals: &SpellVisualCatalog,
    out: &mut KitOut,
) {
    let play = kit_anim_play(out.spells, visuals, spell_id, kit);
    let mut anim = |anim_id, kind| {
        precasts.write(PrecastAnim {
            entity,
            anim_id,
            seq,
            play,
            kind,
        });
    };
    // A start anim of 0 or more plays whatever the cast time (`0x73b1f9`, `0x73b202`).
    if let Some(start) = kit.start_anim {
        anim(start, PrecastKind::Start);
        return;
    }
    // With no cast time the kit's anim never plays (`0x73b358`).
    let Some(anim_id) = kit.anim_id.filter(|_| timed) else {
        return;
    };
    let cast_kit = cast_kit_anim(out.spells, visuals, spell_id);
    let holds = cast_kit.is_some() && cast_kit == (out.torso_anim)(entity);
    anim(anim_id, PrecastKind::Hold { cast_kit });
    // Over the cast kit's own anim the kit's goes to the effect list (`0x73b3fa`).
    if let Some((anim, anim_effects)) = super::KitAnim::of(kit)
        .filter(|_| holds)
        .zip(out.anim_effects.as_deref_mut())
    {
        let flags = kit_effect_flags(out.spells, visuals, spell_id, kit, KitKind::Precast);
        anim_effects.write(AnimKitEffectAdd {
            entity,
            effect: AnimKitEffect {
                spell_id,
                kit_id: kit.id,
                anim,
                fade: 0,
                flags,
            },
            repick: KitRepick::None,
        });
    }
}

/// The hold a channel kit offers, never Stand (`0x722597`).
fn channel_hold(spell_id: u32, kit: &VisualKit) -> Option<CastHold> {
    let anim_id = kit.anim_id.filter(|&a| a != super::select::STAND)?;
    Some(CastHold {
        anim_id,
        spell_id,
        ranged: false, // no basic shot channels
        start_anim: None,
        seq: 0,
        play: AnimPlayFlags::from_kit(kit.flags),
    })
}

/// A cast's hold ends, and the channel the unit's field still names is offered again: every base
/// pick reads the field (`0x722518`-`0x722594`), which a recast of a running channel leaves as is.
fn end_cast_hold(
    commands: &mut Commands,
    pending: &mut EntityHashMap<Option<u32>>,
    entity: Entity,
    store: Option<&ObjectStore>,
    spells: &crate::frames::action::Spells,
    visuals: &SpellVisualCatalog,
) {
    let channel = store.map_or(0, |s| s.0.unit_channel_spell());
    let kit = resolve_kit(spells, visuals, channel, |s| s.channel, || None);
    let hold = kit.and_then(|k| channel_hold(channel, &k));
    match hold {
        Some(hold) => commands.entity(entity).try_insert(hold),
        None => commands.entity(entity).try_remove::<CastHold>(),
    };
    pending.insert(entity, hold.map(|h| h.spell_id));
}

/// A channel's kit: the [`CastHold`], the sound, the beams, the trail, the body procs and the
/// persistent models; the whole play waits for the spell's beam when its kit says so (`0x72af60`).
/// `over`: a later update of this frame already ended the channel, and with it its beam (`0x73ebb4`).
#[allow(clippy::too_many_arguments)]
fn play_channel_kit(
    commands: &mut Commands,
    pending: &mut EntityHashMap<Option<u32>>,
    entity: Entity,
    spell_id: u32,
    kit: &VisualKit,
    visuals: &SpellVisualCatalog,
    out: &mut KitOut,
    over: bool,
) {
    if waits_for_beam(entity, spell_id, kit, visuals, out) {
        if !over {
            let what = WaitPlay::Channel {
                kit: Box::new(*kit),
            };
            hold_kit(out, entity, spell_id, what);
        }
        return;
    }
    if kit.anim_id == Some(super::select::STAND) {
        // A channel kit is a state play (`0x72bd70`): Stand is never offered as its hold
        // (`0x722597`), so it only re-picks the base (`0x73b34b`), and not over the anim the GO's
        // cast kit put on the torso (`0x72bd62`).
        if cast_kit_anim(out.spells, visuals, spell_id).is_none() {
            out.recomputes.write(BaseAnimRecompute {
                entity,
                anim_id: super::select::STAND,
                play: kit_anim_play(out.spells, visuals, spell_id, kit),
            });
        }
    } else if let Some(hold) = channel_hold(spell_id, kit) {
        // Fallible: a unit mid-stream-out is un-indexed but still in this query.
        commands.entity(entity).try_insert(hold);
        pending.insert(entity, Some(spell_id));
    }
    if let Some(kit_sound) = kit.sound {
        out.sounds.write(SpellKitSound::Play {
            entity,
            kit_sound,
            spell_id,
            kit_id: kit.id,
            hold: Some(LoopHold::State),
        });
    }
    // The CharProc dispatcher's second caller: Drain Life's beam is reached only here, on the
    // rising edge, and lives until the field clears; every chain slot runs.
    for proc in kit
        .char_procs()
        .filter_map(|p| p.as_chain())
        .filter(|_| !over)
    {
        out.chain.write(ChainProcPlay {
            entity,
            spell_id,
            proc,
            kit_id: kit.id,
            from: None,
        });
    }
    // The trail arm from the same caller: kit 370 (Whirlwind Primer) is reached here.
    if let Some(trail) = kit.trail_proc() {
        out.trails
            .write(crate::units::weapon_trail::TrailArm { entity, trail });
    }
    play_body_procs(out.body, entity, spell_id, kit);
    stow_for_weapon_effects(out.sheaths, out.spells, entity, spell_id, kit);
    // Persistent while the field holds, with the stage-2 lifecycle.
    let effects = resolve_kit_effects(visuals, kit);
    if !effects.is_empty() {
        out.fx.write(SpellKitFx::Begin {
            entity,
            spell_id,
            persistent: true,
            class: FxClass::Hold,
            stage: state_stage(kit),
            effects,
        });
    }
}

/// An area kit a unit plays at a point, or its hold on the spell's beam (`0x72af60`).
#[allow(clippy::too_many_arguments)]
fn play_unit_area_kit(
    entity: Entity,
    spell_id: u32,
    kit: &VisualKit,
    (pos, deck): PointAt,
    visuals: &SpellVisualCatalog,
    out: &mut KitOut,
    bursts: &mut MessageWriter<crate::units::entities::dest_fx::GroundBurst>,
) {
    if waits_for_beam(entity, spell_id, kit, visuals, out) {
        let what = WaitPlay::Area {
            kit_id: kit.id,
            at: (pos, deck),
        };
        hold_kit(out, entity, spell_id, what);
        return;
    }
    let ride = deck_ride(deck, entity);
    let owner = (spell_id, Some(entity));
    play_area_kit_at(
        kit, pos, owner, ride, visuals, out.sounds, out.shakes, bursts,
    );
}
/// A unit the cast router reads: its store, its auras for a missile's hit and whether it is us.
type CastUnit = (
    Entity,
    &'static ObjectStore,
    Option<&'static UnitAuras>,
    Has<benilla_session::net::SelfPlayer>,
);

/// Each update's channel change, and the guid lookup for the old object.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct ChannelEdges<'w, 's> {
    updates: MessageReader<'w, 's, ChannelChanged>,
    index: Option<Res<'w, benilla_session::net::GuidIndex>>,
}

/// The cast-edge router: wire [`CastEvent`]s and the public channel field → animation intents.
///
/// - Start: the precast kit's anims become the [`CastHold`] and a [`PrecastAnim`], its sound rings.
/// - Go: the hold drops and the cast kit plays; the GO's targets play their impacts inline when
///   `Spell.dbc` Speed is 0, else fly a [`MissileSpawn`].
/// - Impact: a missile arrived on this unit ([`play_impact`]).
/// - Fail: the hold drops silently, when the failed cast is the running one.
/// - Channel: each update of the channel object or spell ([`ChannelChanged`]), as the field
///   handler has it (`0x73f4f0` -> `0x73eb50`); observers have no packet. It ends the old spell,
///   then a set field plays the channel kit again.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(super) fn route_cast_visuals(
    mut commands: Commands,
    mut events: MessageReader<CastEvent>,
    mut go_targets: MessageReader<SpellGoTargets>,
    mut pushes: MessageReader<KitPush>,
    mut oneshots: MessageWriter<EmoteAnim>,
    mut wounds: MessageWriter<WoundAnim>,
    mut sounds: MessageWriter<SpellKitSound>,
    mut fx: MessageWriter<SpellKitFx>,
    mut sheaths: super::SheathCalls,
    mut spawns: KitSpawnWriters<'_, '_>,
    visuals: Option<Res<SpellVisuals>>,
    spells: Option<Res<crate::frames::action::Spells>>,
    mut weapon_src: WeaponVisualSrc,
    units: Query<CastUnit, Without<ItemObject>>,
    (holds, created, mut precasts_on): (
        Query<&CastHold>,
        Query<Entity, (Added<ObjectStore>, Without<ItemObject>)>,
        // The spell whose precast kit plays on each unit, an animless kit's too.
        Local<EntityHashMap<u32>>,
    ),
    mut channels: ChannelEdges,
) {
    let (Some(visuals), Some(spells)) = (visuals.as_deref(), spells.as_deref()) else {
        return; // no client data
    };
    // Disjoint borrows: the beam writer rides `out` while the missile and burst writers stay free.
    let (
        missiles,
        bursts,
        chains,
        shakes,
        trails,
        recomputes,
        delayed,
        body,
        releases,
        channel_left,
        waits,
        time,
    ) = (
        &mut spawns.0,
        &mut spawns.1,
        &mut spawns.2,
        &mut spawns.3,
        &mut spawns.4,
        &mut spawns.5,
        &mut spawns.6,
        &mut spawns.7,
        &mut spawns.8,
        &mut spawns.9,
        &mut spawns.11,
        &spawns.12,
    );
    let kit_clears = &mut spawns.10;
    let precasts = &mut spawns.13;
    let local_gos = &mut spawns.14;
    let effect_lanes = &mut spawns.15;
    let anim_effects = &mut effect_lanes.anim_effects;
    let torso_anims = &effect_lanes.torso;
    let procs = &mut effect_lanes.procs;
    let spell_clears = &mut effect_lanes.spell_clears;
    let mods = &effect_lanes.mods;
    let (skill_lines, items) = (&effect_lanes.skill_lines, &effect_lanes.items);
    let torso_of = |entity: Entity| torso_anims.torso(entity);
    // Nothing watches the waits for changes.
    let reached = waits.as_mut().map_or_else(Vec::new, |w| {
        w.bypass_change_detection()
            .take_reached(time.elapsed_secs())
    });
    let mut out = KitOut {
        oneshots: &mut oneshots,
        wounds: &mut wounds,
        sounds: &mut sounds,
        fx: &mut fx,
        chain: chains,
        shakes,
        trails,
        recomputes,
        sheaths: &mut sheaths,
        spells,
        body,
        anim_effects: Some(anim_effects),
        torso_anim: &torso_of,
        waits: None,
    };
    // The caster's own cast time getter (`0x73b275`).
    let timed = |e: Entity, spell_id: u32| {
        let unit = units.get(e).ok();
        let own = unit.is_some_and(|u| u.3);
        let player = unit.is_some_and(|u| u.3 || u.1 .0.object_type() == Some(ObjectType::Player));
        let mods = mods.as_deref().filter(|_| own);
        spells.catalog.get(spell_id).is_some_and(|d| {
            let level = crate::spell::unit_spell_level(
                d,
                unit.map(|u| u.1),
                own,
                skill_lines.as_deref().map(|s| &*s.catalog),
                Some(&spells.catalog),
                items.as_deref(),
            );
            spells.has_cast_time(d, level, player, mods)
        })
    };
    // `holds` lags one command flush and an instant cast's START and GO drain together, so
    // `pending` overlays this frame's hold writes (else the cast pose sticks).
    let mut pending: EntityHashMap<Option<u32>> = EntityHashMap::default();
    // A reached play goes through the kit player again, past the wait (`0x7227f7`). 12340's tick
    // reads the end bits its last render set (`0x4f91d4` runs before `0x4f91d9`), so this is the
    // frame after the drawn reach there too.
    for w in reached {
        if commands.get_entity(w.entity).is_err() {
            continue;
        }
        match w.what {
            WaitPlay::Kit { kit, play, seq, at } => {
                // `0x728140` rebuilds the held play with the caster guid (`0x72820b`-`0x72820e`)
                // and fade stamp (`0x728211`) zeroed before replaying it through `0x745230`, so
                // no other-unit source or fade rides the replay.
                let play = KitPlay {
                    caster: None,
                    fade: 0,
                    ..play
                };
                match at {
                    None => play_kit(w.entity, w.spell_id, &kit, play, seq, &visuals.0, &mut out),
                    Some(at) => play_kit_split(
                        w.entity, w.spell_id, &kit, at, play, seq, &visuals.0, &mut out, bursts,
                    ),
                }
            }
            WaitPlay::Area {
                kit_id,
                at: (pos, deck),
            } => {
                delayed.write(DelayedAreaKit {
                    kit_id,
                    pos,
                    wait: AreaKitWait::Secs(0.0),
                    deck,
                    source: Some((w.entity, w.spell_id)),
                    spell_id: w.spell_id,
                });
            }
            WaitPlay::Precast { kit, seq } => {
                precasts_on.insert(w.entity, w.spell_id);
                play_precast_kit(
                    &mut commands,
                    &mut pending,
                    precasts,
                    w.entity,
                    w.spell_id,
                    &kit,
                    timed(w.entity, w.spell_id),
                    seq,
                    &visuals.0,
                    &mut out,
                )
            }
            WaitPlay::Channel { kit } => play_channel_kit(
                &mut commands,
                &mut pending,
                w.entity,
                w.spell_id,
                &kit,
                &visuals.0,
                &mut out,
                false,
            ),
            WaitPlay::Targeting { kit_id, at } => {
                let Some(kit) = visuals.0.kit(kit_id) else {
                    continue;
                };
                match at {
                    None => {
                        // `0x702906` -> `0x745230` (type 2) -> `0x73b140` -> `0x73b43b` ->
                        // `0x7265c0`: the replayed type-2 play is the whole kit player, models,
                        // sound, the state stage's anim-kit effect (`0x73b30d`) and recompute
                        // (`0x73b34b`), and the dispatcher's node cases. The replay's saved play
                        // zeroes the caster guid (`0x72820b`-`0x72820e`) and fade stamp
                        // (`0x728211`): no beam source, and the effect carries fade 0.
                        let play = KitPlay {
                            persistent: true,
                            stage: state_stage(kit),
                            kind: KitKind::State,
                            caster: None,
                            class: FxClass::Hold,
                            ..KitPlay::DISCRETE
                        };
                        play_kit(w.entity, w.spell_id, kit, play, 0, &visuals.0, &mut out);
                        play_proc_nodes(procs, w.entity, w.spell_id, kit);
                    }
                    Some(at) => play_point_targeting_kit(
                        (w.entity, w.spell_id),
                        kit,
                        at,
                        &visuals.0,
                        out.sounds,
                        bursts,
                    ),
                }
            }
            WaitPlay::AuraState => {}
        }
    }
    // An object's kit never waits (`0x743570`).
    let is_unit = |e: Entity| units.get(e).is_ok_and(|(_, s, ..)| s.is_unit());
    // A caster known to be an object of another type than a unit, a GameObject's trap or totem.
    let object_type = |e: Entity| {
        units
            .get(e)
            .ok()
            .and_then(|(_, s, ..)| s.0.object_type())
            .filter(|t| !matches!(t, ObjectType::Unit | ObjectType::Player))
    };
    out.waits = waits.as_mut().map(|w| BeamHold {
        waits: w.bypass_change_detection(),
        is_unit: &is_unit,
    });

    let held_spell = |pending: &EntityHashMap<Option<u32>>, entity: Entity| -> Option<u32> {
        match pending.get(&entity) {
            Some(&overlaid) => overlaid,
            None => holds.get(entity).ok().map(|h| h.spell_id),
        }
    };

    for p in pushes.read() {
        // No kit-level scan, but each slot's same-(record, tag) replace swaps the old batch out;
        // the driver's same-id dedup keeps a looping clip running.
        if let Some(kit) = visuals.0.kit(p.kit_id) {
            // `SMSG_PLAY_SPELL_VISUAL` plays type 0, `SMSG_PLAY_SPELL_IMPACT` type 1 (`0x800610`,
            // `0x8006c0`).
            let play = KitPlay {
                kind: if p.stage == 0 {
                    KitKind::Cast
                } else {
                    KitKind::Impact
                },
                latches: p.stage == 0,
                ..KitPlay::DISCRETE
            };
            play_kit(p.entity, 0, kit, play, p.seq, &visuals.0, &mut out);
        }
    }

    for ev in events.read() {
        // A despawn applied at the net sync point can outlive a cast edge from the same batch;
        // skip a dead subject whole.
        if commands.get_entity(ev.entity).is_err() {
            continue;
        }
        // A caster that is no unit plays no start or cast visuals (`0x806891`, `0x80ee08`).
        let start_or_go = matches!(
            ev.kind,
            CastEventKind::Start { .. } | CastEventKind::Sent | CastEventKind::Go { .. }
        );
        if start_or_go && object_type(ev.entity).is_some() {
            continue;
        }
        let me = units.get(ev.entity).is_ok_and(|(.., me)| me);
        match ev.kind {
            // Our own start packet launches our missiles, whether or not it set the state
            // (`0x806a0b`).
            CastEventKind::Start { visuals: false } => {
                if me {
                    releases.write(MissileRelease {
                        caster: ev.entity,
                        seq: ev.seq,
                        kind: ReleaseKind::Fire,
                    });
                }
            }
            // The held state's anims and its precast kit's effects go with it (`0x7fec1c`, `0x7fec2f`),
            // and the new spell's kit says whether the base re-picks (`0x7fec68`). 12340 bug: over a
            // started cast it clears the new spell's kit in the held one's place (`0x80545a`).
            CastEventKind::Replaced => {
                let hold = held_spell(&pending, ev.entity);
                if let Some(prior) = precasts_on.remove(&ev.entity).or(hold) {
                    if hold == Some(prior) {
                        let store = units.get(ev.entity).ok().map(|(_, s, ..)| s);
                        end_cast_hold(
                            &mut commands,
                            &mut pending,
                            ev.entity,
                            store,
                            spells,
                            &visuals.0,
                        );
                    }
                    out.sounds.write(SpellKitSound::EndPrecast {
                        entity: ev.entity,
                        spell_id: prior,
                    });
                    // The kit clear lands before the frame's plays: this ends one played in it.
                    out.fx.write(SpellKitFx::Reap {
                        entity: ev.entity,
                        spell_id: prior,
                        class: FxClass::PrecastKit,
                    });
                    let kit = resolve_kit(
                        spells,
                        &visuals.0,
                        prior,
                        |s| s.precast,
                        || weapon_src.caster(ev.entity),
                    );
                    clear_visual_kit(kit_clears, ev.entity, kit.as_ref());
                }
                commands.entity(ev.entity).try_remove::<super::RangedHold>(); // `0x72e44c`
                repick_base(&mut commands, spells, &visuals.0, ev);
            }
            CastEventKind::Start { visuals: true } | CastEventKind::Sent => {
                if let Some(kit) = resolve_kit_traced(
                    "precast",
                    ev.entity,
                    spells,
                    &visuals.0,
                    ev.spell_id,
                    |s| s.precast,
                    || weapon_src.caster(ev.entity),
                ) {
                    precasts_on.insert(ev.entity, ev.spell_id);
                    play_precast_kit(
                        &mut commands,
                        &mut pending,
                        precasts,
                        ev.entity,
                        ev.spell_id,
                        &kit,
                        timed(ev.entity, ev.spell_id),
                        ev.seq,
                        &visuals.0,
                        &mut out,
                    );
                }
                // Our own start packet launches our missiles and drops any held model right after the
                // start visuals (`0x806a0b`), so a hold of our own draws only from a send to it.
                if me && ev.kind != CastEventKind::Sent {
                    releases.write(MissileRelease {
                        caster: ev.entity,
                        seq: ev.seq,
                        kind: ReleaseKind::Fire,
                    });
                } else if let Some(s) = resolve_stages(spells, &visuals.0, ev.spell_id, || {
                    weapon_src.caster(ev.entity)
                })
                .filter(VisualStages::holds_precast_missile)
                {
                    // A flagged row holds column 8's model at column 16 until the release
                    // (`0x7fa41d`).
                    out.fx.write(SpellKitFx::Hold {
                        entity: ev.entity,
                        spell_id: ev.spell_id,
                        cast_count: ev.cast_count,
                        seq: ev.seq,
                        slot: precast_missile_slot(&visuals.0, &s),
                    });
                }
            }
            CastEventKind::OtherEnd => end_torso_precast(precasts, spells, &visuals.0, ev),
            CastEventKind::Go { ends_cast } => {
                if ends_cast {
                    let held = held_spell(&pending, ev.entity) == Some(ev.spell_id);
                    let store = units.get(ev.entity).ok().map(|(_, s, ..)| s);
                    clear_cast_state(
                        &mut commands,
                        &mut pending,
                        &mut precasts_on,
                        ev,
                        held,
                        store,
                        || weapon_src.caster(ev.entity),
                        spells,
                        &visuals.0,
                        &mut out,
                        kit_clears,
                    );
                }
                // A ranged-slot GO redraws ranged before the cast kit (gate `Attributes & 0x2`,
                // stages 0 and 4): what redraws a bow an emote lowered.
                if spells
                    .catalog
                    .get(ev.spell_id)
                    .is_some_and(|d| d.ranged_slot())
                {
                    out.sheaths.set(ev.entity, 2);
                }
                // A trajectory cast of ours played its cast kit at the press (`0x80e1b0`).
                let local = local_gos
                    .as_deref()
                    .is_some_and(|l| l.answers(ev.entity, ev.spell_id, ev.seq));
                // For a basic shot the cast kit is the fire clip, from the ranged fallback.
                if let Some(kit) = resolve_kit_traced(
                    "cast",
                    ev.entity,
                    spells,
                    &visuals.0,
                    ev.spell_id,
                    |s| s.cast,
                    || weapon_src.caster(ev.entity),
                ) {
                    // The `0x400` hold re-asserted per shot, or cleared for a non-ranged play.
                    if spells
                        .catalog
                        .get(ev.spell_id)
                        .is_some_and(|d| d.ranged_slot())
                    {
                        commands.entity(ev.entity).try_insert(super::RangedHold);
                    } else {
                        commands.entity(ev.entity).try_remove::<super::RangedHold>();
                    }
                    if !local {
                        play_kit(
                            ev.entity,
                            ev.spell_id,
                            &kit,
                            KitPlay {
                                latches: true,
                                kind: KitKind::Cast,
                                ..KitPlay::DISCRETE
                            },
                            ev.seq,
                            &visuals.0,
                            &mut out,
                        );
                    }
                }
            }
            CastEventKind::Impact {
                on_caster,
                at,
                caster,
            } => {
                // Every living target flinches; the kit comes off the spell's own row (`0x703586`).
                play_impact(
                    ev.entity,
                    ImpactPlay {
                        spell_id: ev.spell_id,
                        missile: Some(MissileHit::on(
                            caster,
                            units.get(ev.entity).ok().map(|(_, s, a, _)| (s, a)),
                            ev.spell_id,
                        )),
                        weapon_visual: None,
                        on_caster,
                        at: at.map(|a| (a, None)),
                        flinch: true,
                        seq: ev.seq,
                    },
                    spells,
                    &visuals.0,
                    &mut out,
                    bursts,
                );
            }
            CastEventKind::AreaImpact { caster } => {
                play_impact(
                    ev.entity,
                    ImpactPlay {
                        spell_id: ev.spell_id,
                        missile: Some(MissileHit::on(
                            caster,
                            units.get(ev.entity).ok().map(|(_, s, a, _)| (s, a)),
                            ev.spell_id,
                        )),
                        weapon_visual: None,
                        on_caster: ev.entity == caster,
                        at: None,
                        flinch: false,
                        seq: ev.seq,
                    },
                    spells,
                    &visuals.0,
                    &mut out,
                    bursts,
                );
            }
            CastEventKind::PointImpact { pos, deck } => {
                // The target kit at the point, stage 1, with no state kit and no flinch.
                play_impact(
                    ev.entity,
                    ImpactPlay {
                        spell_id: ev.spell_id,
                        missile: None,
                        weapon_visual: None,
                        on_caster: false,
                        at: Some((pos, deck)),
                        flinch: false,
                        seq: ev.seq,
                    },
                    spells,
                    &visuals.0,
                    &mut out,
                    bursts,
                );
            }
            CastEventKind::GroundImpact { pos, deck } => {
                // A missile arrived at a point: `SpellVisual` column 24, the impact area kit, which
                // `SMSG_SPELL_GO` leaves to the landing when a missile flies (`0x80ef53`), plays
                // there.
                let area = resolve_kit(
                    spells,
                    &visuals.0,
                    ev.spell_id,
                    |s| s.impact_area_kit,
                    || None,
                );
                // The landing plays it through its caster's kit player (`0x700e20`).
                if let Some(kit) = area {
                    play_unit_area_kit(
                        ev.entity,
                        ev.spell_id,
                        &kit,
                        (pos, deck),
                        &visuals.0,
                        &mut out,
                        bursts,
                    );
                }
            }
            CastEventKind::Fail {
                interrupt,
                wire_reason,
                ends_cast,
            } => {
                if ends_cast {
                    let held = held_spell(&pending, ev.entity) == Some(ev.spell_id);
                    let store = units.get(ev.entity).ok().map(|(_, s, ..)| s);
                    clear_cast_state(
                        &mut commands,
                        &mut pending,
                        &mut precasts_on,
                        ev,
                        held,
                        store,
                        || weapon_src.caster(ev.entity),
                        spells,
                        &visuals.0,
                        &mut out,
                        kit_clears,
                    );
                } else {
                    // A refused re-press leaves the running cast its whole precast (`0x7fed91`).
                    end_torso_precast(precasts, spells, &visuals.0, ev);
                }
                // An interrupt launches the caster's missiles and drops its held model (`0x72ed80`).
                if interrupt {
                    releases.write(MissileRelease {
                        caster: ev.entity,
                        seq: ev.seq,
                        kind: ReleaseKind::Fire,
                    });
                }
                if end_cast_clears_hold(spells, ev.spell_id, ev.cast_count, wire_reason) {
                    releases.write(MissileRelease {
                        caster: ev.entity,
                        seq: ev.seq,
                        kind: ReleaseKind::Clear {
                            cast_count: ev.cast_count,
                            spell_id: ev.spell_id,
                        },
                    });
                }
            }
        }
    }

    // Speed 0 plays every impact now, Speed > 0 flies the missiles [`go_missiles`] picks.
    for go in go_targets.read() {
        let Some(display) = spells.catalog.get(go.spell_id) else {
            continue;
        };
        // A caster that is no unit takes the plain visual pick, no ranged fill (`0x80edb9`).
        let unit = object_type(go.caster).is_none();
        // Resolved once per GO; every consumer below reads the merged row.
        let wv = unit.then(|| weapon_src.caster(go.caster)).flatten();
        let stages = resolve_stages(spells, &visuals.0, go.spell_id, || wv);
        // Column 23 at the dest and each extra point at once (`0x80ee85`, `0x80f1cc`), then 24 when
        // no missile carries it, now at Speed 0, else at the would-be landing (`0x80efb6`).
        let kits = stages.map(|s| {
            let impact = go_plays_impact_area(&visuals.0, &s, display.speed)
                .then(|| visuals.0.kit(s.impact_area_kit))
                .flatten();
            (visuals.0.kit(s.instant_area_kit), impact, s.impact_area_kit)
        });
        if !unit {
            play_object_caster_go(
                go,
                display,
                kits.is_some_and(|(_, impact, _)| impact.is_some()),
                object_type(go.caster) == Some(ObjectType::GameObject),
                units.iter().find(|(.., me)| *me).map(|(e, ..)| e),
                spells,
                &visuals.0,
                &mut out,
                (bursts, delayed, missiles),
            );
            continue;
        }
        // One landing time serves every point, the last point's when there are some (`0x80e978`).
        let landing = go.points.last().map(|p| p.world).or(go.dest);
        let dest = go.dest.map(|d| (d, go.dest_deck));
        let points = go
            .points
            .iter()
            .map(|p| (p.world, p.deck.map(|d| (d, p.at))));
        for (at, deck) in dest.into_iter().chain(points) {
            let Some((instant, impact, impact_id)) = kits else {
                break;
            };
            if let Some(kit) = instant {
                play_unit_area_kit(
                    go.caster,
                    go.spell_id,
                    kit,
                    (at, deck),
                    &visuals.0,
                    &mut out,
                    bursts,
                );
            }
            let Some(kit) = impact else {
                continue;
            };
            if display.speed > 0.0 {
                delayed.write(DelayedAreaKit {
                    kit_id: impact_id,
                    pos: at,
                    wait: AreaKitWait::Flight {
                        caster: go.caster,
                        speed: display.speed,
                        to: landing.unwrap_or(at),
                    },
                    deck,
                    source: Some((go.caster, go.spell_id)),
                    spell_id: go.spell_id,
                });
            } else {
                let ride = deck_ride(deck, go.caster);
                play_area_kit_at(
                    kit,
                    at,
                    (go.spell_id, Some(go.caster)),
                    ride,
                    &visuals.0,
                    out.sounds,
                    out.shakes,
                    bursts,
                );
            }
        }
        if display.speed <= 0.0 {
            // A hit flinches after its kit iff harmful; the caster takes its own kit (`0x801feb`).
            let flinch = display.is_harmful();
            for &target in &go.hits {
                play_impact(
                    target,
                    ImpactPlay {
                        spell_id: go.spell_id,
                        missile: None,
                        weapon_visual: wv,
                        on_caster: target == go.caster,
                        at: None,
                        flinch,
                        seq: go.seq,
                    },
                    spells,
                    &visuals.0,
                    &mut out,
                    bursts,
                );
            }
            // A reflect the caster takes plays its own impact kit on it (`0x80f44b`).
            if display.attributes_ex7 & 0x2000_0000 == 0 {
                if let Some(kit) = stages
                    .as_ref()
                    .and_then(|s| impact_kit(&visuals.0, s, true))
                {
                    for _ in 0..go.reflected {
                        let play = KitPlay::DISCRETE;
                        play_kit(
                            go.caster,
                            go.spell_id,
                            kit,
                            play,
                            go.seq,
                            &visuals.0,
                            &mut out,
                        );
                    }
                }
            }
        } else {
            // A trajectory cast of ours already launched its missile locally (`0x80e1b0`): the GO
            // only gives it the server's delay (`0x80f48d`).
            if local_gos
                .as_deref_mut()
                .is_some_and(|l| l.take(go.caster, go.spell_id))
            {
                if let Some(t) = go.trajectory {
                    releases.write(MissileRelease {
                        caster: go.caster,
                        seq: go.seq,
                        kind: ReleaseKind::Retime {
                            cast_id: t.cast_id,
                            delay: t.delay,
                        },
                    });
                }
                continue;
            }
            // Missiles need a visual row with a missile or an ammo model (`0x7fffb0`, `0x800120`).
            let ammo = go.ammo.filter(|a| a.display_id != 0);
            let flies = stages.is_some_and(|s| s.missile_gate != 0 || ammo.is_some());
            let item = stages.and_then(|s| {
                missile_item(s.missile_model, ammo, |slot| {
                    weapon_src.held_item(go.caster, slot)
                })
            });
            // A model id naming no file, or an item with no display, draws the error cube.
            let path = match (stages, item) {
                (_, Some(_)) => None,
                (Some(s), None) if s.missile_model as i32 >= 1 => Some(
                    visuals
                        .0
                        .effect_path(s.missile_model)
                        .unwrap_or(ERROR_CUBE)
                        .to_string(),
                ),
                _ => Some(ERROR_CUBE.to_string()),
            };
            // An out-of-table ordinal reads adjacent `.rdata` in the reference; here, the base.
            let dest_tag = stages.and_then(|s| s.missile_dest_attachment());
            let missile_sound = stages.and_then(|s| s.missile_sound);
            // The release gate (inverted): only an anim above Stand holds the missile (`0x80f5b9`).
            let awaits_release = stages
                .filter(|s| s.cast != 0)
                .and_then(|s| visuals.0.kit(s.cast))
                .is_some_and(|k| k.anim_id.is_some_and(|a| a > 0));
            let base = MissileSpawn {
                caster: go.caster,
                spell_id: go.spell_id,
                path,
                item,
                dest_tag,
                speed: display.speed,
                targets: Vec::new(),
                reflects: go.reflects.clone(),
                reflect_glances: display.attributes_ex7 & 0x2000_0000 != 0,
                scale: stages
                    .and_then(|s| visuals.0.effect_scale(s.missile_model))
                    .map_or(1.0, |s| s.scale),
                ground_aim: None,
                missile_sound,
                awaits_release,
                trajectory: go
                    .trajectory
                    .map(|t| (t, visuals.0.missile(display.missile).copied())),
                // The own row (`0x7332e0`), the merged row, the unpicked first (`0x702570`).
                shape: crate::units::entities::MissileShape::of(
                    visuals.0.stages(spell_visual_id(display)),
                    stages.as_ref(),
                    visuals.0.stages(display.visual),
                ),
                from: None,
                list: None,
                aim_deck: None,
                seq: go.seq,
            };
            let flags = stages.map_or(0, |s| s.flags);
            for spawn in go_missiles(go, display, flags, base)
                .into_iter()
                .filter(|_| flies)
            {
                missiles.write(spawn);
            }
            // A missile row with no cast animation releases the caster's missiles at GO, a held
            // model with them even when this GO made none (`0x80f5c1`).
            if !awaits_release && stages.is_some_and(|s| s.missile_gate != 0) {
                releases.write(MissileRelease {
                    caster: go.caster,
                    seq: go.seq,
                    kind: ReleaseKind::Fire,
                });
            }
        }
    }

    // Locally launched trajectory casts fly their missile immediately at release (`0x809f80`,
    // `0x80de60`), before `SMSG_SPELL_GO` arrives.
    if let Some(launches) = local_gos
        .as_deref_mut()
        .map(|l| std::mem::take(&mut l.launches))
    {
        for launch in launches {
            let Some(display) = spells.catalog.get(launch.spell_id) else {
                continue;
            };
            if display.speed <= 0.0 {
                continue;
            }
            let wv = weapon_src.caster(launch.caster);
            let stages = resolve_stages(spells, &visuals.0, launch.spell_id, || wv);
            if !stages.is_some_and(|s| s.missile_gate != 0) {
                continue;
            }
            let item = stages.and_then(|s| {
                missile_item(s.missile_model, None, |slot| {
                    weapon_src.held_item(launch.caster, slot)
                })
            });
            let path = match (stages, item) {
                (_, Some(_)) => None,
                (Some(s), None) if s.missile_model as i32 >= 1 => Some(
                    visuals
                        .0
                        .effect_path(s.missile_model)
                        .unwrap_or(ERROR_CUBE)
                        .to_string(),
                ),
                _ => Some(ERROR_CUBE.to_string()),
            };
            missiles.write(MissileSpawn {
                caster: launch.caster,
                spell_id: launch.spell_id,
                path,
                item,
                dest_tag: stages.and_then(|s| s.missile_dest_attachment()),
                speed: display.speed,
                targets: Vec::new(),
                reflects: Vec::new(),
                reflect_glances: display.attributes_ex7 & 0x2000_0000 != 0,
                scale: stages
                    .and_then(|s| visuals.0.effect_scale(s.missile_model))
                    .map_or(1.0, |s| s.scale),
                ground_aim: Some(launch.dest),
                missile_sound: stages.and_then(|s| s.missile_sound),
                awaits_release: false,
                trajectory: Some((
                    launch.trajectory,
                    visuals.0.missile(display.missile).copied(),
                )),
                shape: crate::units::entities::MissileShape::of(
                    visuals.0.stages(spell_visual_id(display)),
                    stages.as_ref(),
                    visuals.0.stages(display.visual),
                ),
                from: None,
                list: None,
                aim_deck: None,
                seq: launch.seq,
            });
        }
    }

    // The channel, each update's end and start in the order the updates arrived; observers get no
    // packet (the `MSG_CHANNEL_*` are self-only).
    let updates: Vec<ChannelChanged> = channels.updates.read().copied().collect();
    // A new unit's create fires no handler; its init starts the channel off the field (`0x73ffec`).
    let new_units = created
        .iter()
        .filter(|&e| updates.iter().all(|u| u.entity != e))
        .map(|entity| ChannelChanged {
            entity,
            old_spell: 0,
            old_object: None,
        });
    let edges: Vec<ChannelChanged> = new_units.chain(updates.iter().copied()).collect();
    for (i, edge) in edges.iter().enumerate() {
        let (entity, prev) = (edge.entity, edge.old_spell);
        let Ok((_, store, ..)) = units.get(entity) else {
            continue;
        };
        // The start reads the live field (`0x73ec68`): ahead of a later update of this frame, that
        // is the later one's old value.
        let later = edges[i + 1..].iter().find(|l| l.entity == entity);
        let cur = later.map_or_else(|| store.0.unit_channel_spell(), |l| l.old_spell);
        // Clear the previous object's state, impact and both impact variants (`0x73a557`-`0x73a592`).
        if prev != 0 && store.is_unit() {
            let target = edge
                .old_object
                .and_then(|guid| channels.index.as_ref()?.0.get(&guid).copied());
            if let (Some(target), Some(stages)) =
                (target, resolve_stages(spells, &visuals.0, prev, || None))
            {
                for id in [
                    stages.state,
                    stages.impact,
                    stages.caster_impact,
                    stages.target_impact,
                ] {
                    if id != 0 {
                        clear_visual_kit(kit_clears, target, visuals.0.kit(id));
                        // The effects' looping sounds stop with them (`0x6f885d`).
                        out.sounds.write(SpellKitSound::EndKit {
                            entity: target,
                            kit_id: id,
                        });
                    }
                }
            }
        }
        // The old spell ends on the caster, the same spell again too (`0x73eb50`), ahead of the
        // new channel's kit (`0x73ebb4`, `0x73ecf6`).
        if prev != 0 {
            out.sounds.write(SpellKitSound::EndSpell {
                entity,
                spell_id: prev,
            });
            clear_spell_visuals(out.fx, procs, spell_clears, entity, prev);
            channel_left.write(ChannelSpellLeft {
                entity,
                spell_id: prev,
            });
        }
        if cur != 0 {
            // No ranged fallback on the channel.
            if let Some(kit) = resolve_kit(spells, &visuals.0, cur, |s| s.channel, || None) {
                play_channel_kit(
                    &mut commands,
                    &mut pending,
                    entity,
                    cur,
                    &kit,
                    &visuals.0,
                    &mut out,
                    later.is_some(),
                );
            }
        } else if prev != 0 && held_spell(&pending, entity) == Some(prev) {
            // Only the ending channel's own hold drops; an in-flight precast survives.
            commands.entity(entity).try_remove::<CastHold>();
            pending.insert(entity, None);
        }
    }
    // Streamed units despawn on range-out; drop their cache rows.
    precasts_on.retain(|e, _| units.contains(*e));
}

/// One aura slot as the applied core keeps it (`unit+0xedc`): the slot's live spell and effect
/// bit, and the spell the core stored there (`0x72499a`), which a visible add or display-change
/// re-add sets (`0x728e70`) and a channel clear undoes (`0x73eb50`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct ArmedSlot {
    slot: u8,
    spell_id: u32,
    /// An effect bit was set, the reader's add and removal test (`0x72f8e1`).
    active: bool,
    /// The stored spell id (`0x72499a`), 0 for none: it can differ from the live spell when a
    /// higher-priority stored spell keeps the slot (`0x72490a`-`0x724923`).
    stored: u32,
}

/// What [`arm_aura_state_fx`] keeps between frames.
#[derive(Default)]
pub(crate) struct AuraArmState {
    /// Every streamed unit's slots, live or holding a spell with no effect bit, in slot order.
    slots: EntityHashMap<Vec<ArmedSlot>>,
    /// Each unit's `UnitAuras::all_packets` as last scanned, for the `ALL` re-add arm.
    all_seen: EntityHashMap<u64>,
    /// Our own `PLAYER_FIELD_BYTES2` byte 3 as last seen.
    vision: u8,
    /// The spell whose state kit waits for the unit's model (`unit+0xa8c`), one per unit.
    deferred: EntityHashMap<u32>,
}

/// The lanes a clear and a play fan out to beyond the model, proc and sound writers, and the
/// display swaps and model loads the applied core answers.
type AuraArmLanes<'w, 's> = (
    MessageWriter<'w, ChainProcPlay>,
    MessageWriter<'w, SpellEffectClear>,
    MessageReader<'w, 's, ChannelSpellLeft>,
    MessageReader<'w, 's, crate::units::entities::DisplaySwapped>,
    Query<'w, 's, (), With<crate::units::entities::VisualAttached>>,
    MessageWriter<'w, SpellKitShake>,
    MessageWriter<'w, crate::units::weapon_trail::TrailArm>,
    Option<ResMut<'w, BeamKitWaits>>,
    Res<'w, Time>,
    MessageWriter<'w, AnimKitEffectAdd>,
    TorsoAnims<'w, 's>,
    // Each unit's mount animation (`unit+0xb7c`), set by a mount aura's add and reset on its
    // removal for our own player (`0x724820`, `0x71e930`).
    Query<'w, 's, &'static mut MountAnim>,
    Option<ResMut<'w, held_prop::HandProps>>,
);

/// One state-kit play the applied core admits: the unit, the spell and the play's guid;
/// `reached` when a beam has already reached its wait.
struct StatePlay {
    entity: Entity,
    spell_id: u32,
    from: Option<Entity>,
    reached: bool,
}

/// The spell-keyed clear (`0x743b40` with force 1): every model class, the proc nodes and fades
/// (`0x71ab80`, `0x7178e0`), the kits' loops and the persistent beams.
fn clear_spell_effects(
    fx: &mut MessageWriter<SpellKitFx>,
    procs: &mut MessageWriter<AuraProc>,
    sounds: &mut MessageWriter<SpellKitSound>,
    clears: &mut MessageWriter<SpellEffectClear>,
    entity: Entity,
    spell_id: u32,
) {
    sounds.write(SpellKitSound::EndSpell { entity, spell_id });
    clear_spell_visuals(fx, procs, clears, entity, spell_id);
}

/// The clear's effects, without the loops they play.
fn clear_spell_visuals(
    fx: &mut MessageWriter<SpellKitFx>,
    procs: &mut MessageWriter<AuraProc>,
    clears: &mut MessageWriter<SpellEffectClear>,
    entity: Entity,
    spell_id: u32,
) {
    for class in [FxClass::AuraState, FxClass::Hold, FxClass::PrecastKit] {
        fx.write(SpellKitFx::Reap {
            entity,
            spell_id,
            class,
        });
    }
    procs.write(AuraProc::Reap { entity, spell_id });
    clears.write(SpellEffectClear { entity, spell_id });
}

/// Apply this frame's anim-kit effect adds and the clears that end them: the spell-keyed clear
/// (`0x743b40`), the kit clear (`0x744bd0`) and the effect-list clear (`0x744ac0`). Clears run
/// before adds, as the aura removal core precedes the add core (`0x72f5d0`).
pub(crate) fn apply_anim_kit_effects(
    mut commands: Commands,
    mut adds: MessageReader<AnimKitEffectAdd>,
    mut spell_clears: MessageReader<SpellEffectClear>,
    mut kit_clears: MessageReader<KitEffectClear>,
    mut list_clears: MessageReader<UnitEffectClear>,
    spells: Option<Res<crate::frames::action::Spells>>,
    mut effects: Query<&mut AnimKitEffects>,
) {
    let adds: Vec<AnimKitEffectAdd> = adds.read().copied().collect();
    let spell_clears: Vec<SpellEffectClear> = spell_clears.read().copied().collect();
    let kit_clears: Vec<KitEffectClear> = kit_clears.read().copied().collect();
    let list_clears: Vec<UnitEffectClear> = list_clears.read().copied().collect();
    for mut effects in &mut effects {
        if effects.unsettled() {
            effects.settle();
        }
    }
    for clear in spell_clears {
        if let Ok(mut effects) = effects.get_mut(clear.entity) {
            effects.clear_spell(clear.spell_id);
        }
    }
    for clear in kit_clears {
        if let Ok(mut effects) = effects.get_mut(clear.entity) {
            effects.clear_kit(clear.kit_id, clear.spell_id, clear.fade);
        }
    }
    for clear in list_clears {
        if let Ok(mut effects) = effects.get_mut(clear.entity) {
            effects.clear_list(|id| !clear.mode.ends(spells.as_deref(), id));
        }
    }
    let mut fresh: EntityHashMap<AnimKitEffects> = EntityHashMap::default();
    for add in adds {
        if let Ok(mut effects) = effects.get_mut(add.entity) {
            effects.add(add.effect, add.repick);
        } else {
            fresh
                .entry(add.entity)
                .or_default()
                .add(add.effect, add.repick);
        }
    }
    for (entity, effects) in fresh {
        if let Ok(mut entity) = commands.get_entity(entity) {
            entity.try_insert(effects);
        }
    }
}

/// The mount animation a spell's first `SpellVisual` row's state kit names (`0x724820`,
/// `0x71e930`): the kit's `AnimID` when at least 0, for a spell with a mount aura (78) in any
/// effect slot (`SpellVisualID[0]`, never the low-violence pick).
fn mount_anim_of(
    spells: &crate::frames::action::Spells,
    visuals: &SpellVisualCatalog,
    spell_id: u32,
) -> Option<u16> {
    let display = spells.catalog.get(spell_id)?;
    if !display
        .effect_apply_aura
        .contains(&benilla_formats::SPELL_AURA_MOUNTED)
    {
        return None;
    }
    if display.visual == 0 {
        return None;
    }
    let kit_id = visuals.stages(display.visual)?.state;
    if kit_id == 0 {
        return None;
    }
    visuals.kit(kit_id)?.anim_id
}

/// Arm and reap each aura slot's state kit (stage 2) off the unit's [`UnitAuras`], per slot as
/// 12340 does: a slot taking a spell plays its kit, also on a unit streamed in mid-aura (its first
/// `SMSG_AURA_UPDATE_ALL`), and a slot losing it clears the spell. 12340's applied core
/// (`0x724820`) stores the slot's spell whatever its visual, skips a slot already holding it or a
/// stored spell of higher priority (`0x72490a`-`0x724923`), and plays the spell's `SpellVisual`
/// state kit (column 4, `+0x10`) at stage 2 through the unit's kit
/// player (`0x745230`) with that slot's creator as the play's guid (`0x724c77`). Its removal core
/// (`0x71e930`) runs only for a stored slot: it clears every effect of the spell on the unit
/// (`0x743b40(spellId, force=1)`, `0x71ebda`), so losing one of two slots holding a spell takes
/// what the other drew, then plays the state-done kit ([`StateDoneKit`]). The aura reader removes
/// before it adds (`0x72f5d0`). The add edge rings the kit sound and plays the kit's anim only when
/// it is dead or dying: stage 2 compares it with what the unit plays, a mismatch spent on a [`BaseAnimRecompute`].
/// `CharProc` columns go out as [`AuraProc`] edges and beams, and a kit arms for any leg (Stealth's
/// kit 312 is one `CharProc`).
///
/// A unit's channel leaving a spell ([`ChannelSpellLeft`]) unstores that spell's slots
/// (`0x73eb50`), so their later removal plays nothing and they replay only on a new add
/// or a display change, which re-adds every slot from the last (`0x728e70`, `0x73e692`).
///
/// A kit with an anim-rate `CharProc` (11) on a unit whose model is not loaded stores the spell
/// instead of playing (`0x724bf0`, `0x724c63`); the model's load plays it with no guid if the unit
/// still holds the spell (`0x73ea6d`, `0x73eacf`).
///
/// A detection aura's kit shows only to a viewer who shares its vision: the applied core skips the
/// kit when the spell's [`aura_vision_mask`](benilla_formats::SpellDisplay::aura_vision_mask) has
/// no bit in our own `PLAYER_FIELD_BYTES2` byte 3 (`0x724979`), and a change of that byte adds or
/// removes every slot whose mask holds a changed bit (`0x727a70`), so a guard's Stealth Detection
/// eye is hidden from anyone who cannot see stealth.
#[allow(clippy::too_many_arguments)]
pub(crate) fn arm_aura_state_fx(
    // Re-run on a table change and on first sight (a standing aura is a state); the full sweep
    // runs once per DBC-resource arrival.
    units: Query<(Entity, &UnitAuras)>,
    changed: Query<Entity, Changed<UnitAuras>>,
    self_store: Query<(Entity, &ObjectStore), With<benilla_session::net::SelfPlayer>>,
    visuals: Option<Res<SpellVisuals>>,
    spells: Option<Res<crate::frames::action::Spells>>,
    mut fx: MessageWriter<SpellKitFx>,
    mut procs: MessageWriter<AuraProc>,
    mut sounds: MessageWriter<SpellKitSound>,
    mut recomputes: MessageWriter<BaseAnimRecompute>,
    mut done: MessageWriter<StateDoneKit>,
    mut sheaths: super::SheathCalls,
    mut body: MessageWriter<crate::spell::aura_visual::BodyProcPlay>,
    lanes: AuraArmLanes,
    index: Res<benilla_session::net::GuidIndex>,
    pending: Option<Res<crate::units::entities::PendingMissiles>>,
    mut state: Local<AuraArmState>,
) {
    let (
        mut chain,
        mut clears,
        mut channel_left,
        mut swaps,
        loaded,
        mut shakes,
        mut trails,
        mut waits,
        time,
        mut anim_effects,
        torsos,
        mut mount_anims,
        mut props,
    ) = lanes;
    // No active player sees nothing gated (`0x72496a` returns on a null player).
    let self_player = self_store.iter().next();
    let self_entity = self_player.map(|(entity, _)| entity);
    let vision = self_player
        .and_then(|(_, s)| s.0.player_aura_vision())
        .unwrap_or(0);
    let vision_changed = std::mem::replace(&mut state.vision, vision) ^ vision;
    let full_sweep = vision_changed != 0
        || visuals.as_ref().is_some_and(|v| v.is_changed())
        || spells.as_ref().is_some_and(|s| s.is_changed());
    let (Some(visuals), Some(spells)) = (visuals.as_deref(), spells.as_deref()) else {
        channel_left.clear();
        swaps.clear();
        return; // no client data
    };
    let state_kit = |spell_id: u32| resolve_kit(spells, &visuals.0, spell_id, |s| s.state, || None);
    let shown = |spell_id: u32| {
        let mask = spells
            .catalog
            .get(spell_id)
            .map_or(0, |d| d.aura_vision_mask());
        (mask, mask == 0 || vision & mask != 0)
    };
    // `0x724820`'s stored-slot gates before the store (`0x72499a`): the same stored spell
    // returns (`0x7248ce`-`0x7248d0`), a stored spell whose row has a higher priority returns
    // (`0x7248f8`-`0x724923`), and the vision gate returns when hidden (`0x724979`).
    let store_gate = |stored: u32, new_spell: u32| {
        if stored != 0 {
            if stored == new_spell {
                return false;
            }
            if let Some(current) = spells.catalog.get(stored) {
                let incoming = spells.catalog.get(new_spell).map_or(0, |d| d.priority);
                if current.priority > incoming {
                    return false;
                }
            }
        }
        shown(new_spell).1
    };
    // The slot's own creator is the play's guid (`0x724c77`); an unstreamed one names no unit.
    let creator = |guid: u64| {
        Some(guid)
            .filter(|&g| g != 0)
            .map(|g| index.0.get(&g).copied().unwrap_or(Entity::PLACEHOLDER))
    };
    let mut plays: Vec<StatePlay> = Vec::new();
    // A held state kit the beam reached plays now, past the wait (`0x7227f7`).
    let reached = waits.as_mut().map_or_else(Vec::new, |w| {
        w.bypass_change_detection().take_reached_auras()
    });
    plays.extend(
        reached
            .into_iter()
            .filter(|&(entity, _)| units.contains(entity))
            .map(|(entity, spell_id)| StatePlay {
                entity,
                spell_id,
                from: None,
                reached: true,
            }),
    );
    // The applied core's play leg for a stored slot: the missile gate, then the model gate.
    let mut admit = |deferred: &mut EntityHashMap<u32>, entity: Entity, spell_id: u32, from| {
        // A missile row's kit waits for the missile still queued on this unit (`0x724b92`).
        let queued = || pending.as_ref().is_some_and(|p| p.queues(entity, spell_id));
        if resolve_stages(spells, &visuals.0, spell_id, || None)
            .is_some_and(|s| s.missile_gate != 0)
            && queued()
        {
            return;
        }
        let Some(kit) = state_kit(spell_id) else {
            return; // no state kit
        };
        let anim_rate = kit
            .char_procs()
            .any(|p| p.ty == benilla_formats::char_proc_type::ANIM_RATE);
        if anim_rate && !loaded.contains(entity) {
            deferred.insert(entity, spell_id);
            return;
        }
        plays.push(StatePlay {
            entity,
            spell_id,
            from,
            reached: false,
        });
    };
    // The router ran first this frame and cleared the spell's effects.
    for left in channel_left.read() {
        for s in state.slots.get_mut(&left.entity).into_iter().flatten() {
            // `0x73eb50` clears every stored slot holding the leaving channel spell.
            if s.stored == left.spell_id {
                s.stored = 0;
            }
        }
    }
    let scan = if full_sweep {
        units.iter().collect::<Vec<_>>()
    } else {
        changed.iter().filter_map(|e| units.get(e).ok()).collect()
    };
    for (entity, auras) in scan {
        let prev = state.slots.remove(&entity).unwrap_or_default();
        // `0x72f904`-`0x72f97d`: an `ALL` packet calls the applied core for every live slot.
        let all_count = auras.all_packets();
        let all_applied = all_count != state.all_seen.insert(entity, all_count).unwrap_or(0);
        // Every slot now, live or holding a spell with no effect bit (`0x72f7a1`), in slot order.
        let mut now: Vec<(u8, u32, bool, u64)> = auras
            .iter()
            .map(|a| {
                (
                    a.slot,
                    a.spell_id,
                    a.flags & AURA_EFFECT_BITS != 0,
                    a.caster,
                )
            })
            .chain(
                auras
                    .inactive()
                    .map(|(slot, spell_id, caster)| (slot, spell_id, false, caster)),
            )
            .collect();
        now.sort_by_key(|&(slot, ..)| slot);
        let now_state = |slot: u8| {
            now.iter()
                .find(|&&(s, ..)| s == slot)
                .map(|&(_, spell_id, active, _)| (spell_id, active))
        };
        // `0x72f7a1`-`0x72f7cc`: a touched slot leaves when it held a spell with an effect bit and
        // is not the same spell still live, or its new spell is zero.
        let leaves = |p: &ArmedSlot| {
            let (spell_id, active) = now_state(p.slot).unwrap_or((0, false));
            (p.spell_id != 0 && p.active && !(spell_id == p.spell_id && active)) || spell_id == 0
        };
        // The removal core clears a stored slot before any add (`0x72f5d0`); its mount reset runs
        // before the stored-slot check, for every slot that leaves (`0x71e930`, `0x71eb0f`).
        // Each entry is `(stored spell, leaving spell)`: the stored one keys the effect clear
        // (`0x71ebda`) and the leaving one the state-done kit (`0x71ebe2`-`0x71ebe3`).
        let mut vanished: Vec<u32> = Vec::new();
        let mut removed: Vec<(u32, u32)> = Vec::new();
        for p in prev.iter().filter(|p| leaves(p)) {
            vanished.push(p.spell_id);
            if p.stored != 0 {
                removed.push((p.stored, p.spell_id));
            }
        }
        let mut added = Vec::new();
        let mut next = Vec::with_capacity(now.len());
        for &(slot, spell_id, active, caster) in &now {
            let (mask, shown) = shown(spell_id);
            let old = prev.iter().find(|p| p.slot == slot);
            let old_stored = old.map_or(0, |p| p.stored);
            // `0x72f7a1`-`0x72f7cc`: the old live slot was active and is not the same spell still
            // live, so the removal core ran for it above and cleared its stored slot.
            let left = old.is_some_and(|p| {
                p.spell_id != 0 && p.active && !(p.spell_id == spell_id && active)
            });
            // `0x727a70` removes a slot whose mask hits the changed vision bits when now hidden.
            let hidden = mask & vision_changed != 0 && !shown;
            if hidden {
                vanished.push(spell_id);
                if !left && old_stored != 0 {
                    removed.push((old_stored, spell_id));
                }
            }
            // The stored slot is cleared by a removal (`0x71e930`), else kept across frames.
            let mut stored = if left || hidden { 0 } else { old_stored };
            // `0x72f8e4`-`0x72f97d`: the reader adds a touched slot turning active with a new
            // spell, and an `ALL` packet re-adds every live slot whose spell has a Spell.dbc row
            // (`0x72f919`-`0x72f939`); `0x727a70` re-adds a slot whose mask gained vision.
            let reader_add = active
                && if all_applied {
                    spells.catalog.get(spell_id).is_some()
                } else {
                    !old.is_some_and(|p| p.spell_id == spell_id && p.active)
                };
            let vision_add = mask & vision_changed != 0 && shown;
            if (reader_add || vision_add) && store_gate(stored, spell_id) {
                // `0x72499a` stores the spell; the mount arm and kit play follow the store.
                stored = spell_id;
                added.push((spell_id, caster));
            }
            next.push(ArmedSlot {
                slot,
                spell_id,
                active,
                stored,
            });
        }
        state.slots.insert(entity, next);
        // `0x71e930`: our own player's mount animation returns to 91 when a mount aura's state kit
        // AnimID it still holds leaves; another unit keeps the value.
        if Some(entity) == self_entity {
            if let Ok(mut mount) = mount_anims.get_mut(entity) {
                for spell_id in vanished
                    .iter()
                    .copied()
                    .chain(removed.iter().map(|&(_, leaving)| leaving))
                {
                    if let Some(anim) = mount_anim_of(spells, &visuals.0, spell_id) {
                        if mount.0 == anim && mount.0 != select::MOUNT {
                            mount.0 = select::MOUNT;
                        }
                    }
                }
            }
        }
        for (stored, leaving) in removed {
            debug!("anim: aura state kit reaped ({entity}, spell {stored})");
            clear_spell_effects(
                &mut fx,
                &mut procs,
                &mut sounds,
                &mut clears,
                entity,
                stored,
            );
            // Then the state-done kit (`0x71ebe2`-`0x71ebe3`) from the leaving spell's row.
            done.write(StateDoneKit {
                entity,
                spell_id: leaving,
            });
        }
        for (spell_id, caster) in added {
            // `0x724820`: a mount aura stores its first visual's state kit AnimID as the unit's
            // mount animation, for every unit.
            if let Some(anim) = mount_anim_of(spells, &visuals.0, spell_id) {
                if let Ok(mut mount) = mount_anims.get_mut(entity) {
                    if mount.0 != anim {
                        mount.0 = anim;
                    }
                }
            }
            admit(&mut state.deferred, entity, spell_id, creator(caster));
        }
    }
    // A display change re-adds every slot from the last through the applied core (`0x728e70`,
    // calls at `0x728f3e`), active or not; a stored one is skipped and a hidden one stays unstored.
    for swap in swaps.read() {
        let AuraArmState {
            slots, deferred, ..
        } = &mut *state;
        let (Ok((entity, auras)), Some(slots)) =
            (units.get(swap.entity), slots.get_mut(&swap.entity))
        else {
            continue;
        };
        for s in slots.iter_mut().rev() {
            // `0x728ed9`-`0x728f34`: an empty slot or one with no Spell row is skipped.
            if s.spell_id == 0 || spells.catalog.get(s.spell_id).is_none() {
                continue;
            }
            if !store_gate(s.stored, s.spell_id) {
                continue;
            }
            s.stored = s.spell_id;
            // `0x724a69`-`0x724acf`: the re-add's aura-78 arm stores the kit's AnimID too.
            if let Some(anim) = mount_anim_of(spells, &visuals.0, s.spell_id) {
                if let Ok(mut mount) = mount_anims.get_mut(entity) {
                    if mount.0 != anim {
                        mount.0 = anim;
                    }
                }
            }
            // The slot's creator guid is the play's guid (`0x724c77`), live or inactive.
            let from = auras
                .iter()
                .find(|a| a.slot == s.slot)
                .map(|a| a.caster)
                .or_else(|| auras.inactive_caster(s.slot))
                .and_then(creator);
            admit(deferred, entity, s.spell_id, from);
        }
    }
    // The model's load plays the stored spell's kit with no guid if the unit still holds the spell
    // in any slot (`0x7282a0`, `0x73ea6d`).
    if !state.deferred.is_empty() {
        state.deferred.retain(|&entity, &mut spell_id| {
            let Ok((_, auras)) = units.get(entity) else {
                return false; // despawned
            };
            if !loaded.contains(entity) {
                return true;
            }
            if auras.holds_spell(spell_id) {
                plays.push(StatePlay {
                    entity,
                    spell_id,
                    from: None,
                    reached: false,
                });
            }
            false
        });
    }
    for StatePlay {
        entity,
        spell_id,
        from,
        reached,
    } in plays
    {
        let Some(kit) = state_kit(spell_id) else {
            continue;
        };
        // A beam spell's flag-0x1 state kit waits for the beam to reach this unit (`0x72af60`).
        if let Some(w) = waits
            .as_mut()
            .filter(|_| !reached && kit_waits_for_beam(spells, &visuals.0, spell_id, &kit))
        {
            let now = time.elapsed_secs();
            w.bypass_change_detection().hold(
                entity,
                spell_id,
                NO_BEAM_KEY,
                WaitPlay::AuraState,
                now,
            );
            continue;
        }
        let effects = resolve_kit_effects(&visuals.0, &kit);
        for proc in kit.char_procs().filter_map(|p| p.as_chain()) {
            chain.write(ChainProcPlay {
                entity,
                spell_id,
                proc,
                kit_id: kit.id,
                from,
            });
        }
        debug!(
            "anim: aura state kit armed ({entity}, spell {spell_id}): {} model(s)",
            effects.len()
        );
        stow_for_weapon_effects(&mut sheaths, spells, entity, spell_id, &kit);
        // The gate reads this play's models as up again.
        if let Some(p) = props.as_mut() {
            p.played(entity, spell_id);
        }
        play_body_procs(&mut body, entity, spell_id, &kit);
        if let Some(trail) = kit.trail_proc() {
            trails.write(crate::units::weapon_trail::TrailArm { entity, trail });
        }
        // The camera shake plays at every stage, gated on nothing.
        if let Some(group) = kit.shake {
            shakes.write(SpellKitShake::Play { entity, group });
        }
        if !effects.is_empty() {
            fx.write(SpellKitFx::Begin {
                entity,
                spell_id,
                persistent: true,
                class: FxClass::AuraState,
                stage: state_stage(&kit),
                effects,
            });
        }
        play_proc_nodes(&mut procs, entity, spell_id, &kit);
        // Ungated; a same-frame duplicate of the impact hand-off's collapses downstream.
        if let Some(kit_sound) = kit.sound {
            sounds.write(SpellKitSound::Play {
                entity,
                kit_sound,
                spell_id,
                kit_id: kit.id,
                hold: Some(LoopHold::State),
            });
        }
        // The state-stage anim leg, on the add edge only: an aura refreshed in place keeps its
        // spell, and the slot already storing it is skipped (`0x7248a8`). Its effect leaves
        // through the effect-list clears (`0x743b40`, `0x744bd0`, `0x744ac0`).
        play_state_kit_anim(
            entity,
            spell_id,
            &kit,
            torsos.torso(entity),
            0,
            spells,
            &visuals.0,
            &mut recomputes,
            &mut anim_effects,
        );
    }
    // Streamed units despawn on range-out; drop their rows.
    state.slots.retain(|e, _| units.contains(*e));
    state.all_seen.retain(|e, _| units.contains(*e));
}

/// Arm (`0x717ba0`) and reap (`0x717c20`) the loot sparkle on a dead lootable unit and on a corpse
/// object with `CORPSE_FIELD_DYNAMIC_FLAGS` bit 0: the `"HARDCODED Loot Art"` row at `0x13`.
/// Edge-driven with no viewer or distance logic, since the server strips the flag per viewer; the
/// falling edge reaps with no fade.
pub(super) fn arm_loot_fx(
    // Re-read on an edge of any of the four fields and on first sight (armed at build).
    units: Query<(Entity, &ObjectStore, &benilla_session::net::NetEntity)>,
    arrived: Query<Entity, (Added<ObjectStore>, Without<ItemObject>)>,
    mut edges: MessageReader<FieldChanged>,
    visuals: Option<Res<SpellVisuals>>,
    mut fx: MessageWriter<SpellKitFx>,
    mut armed: Local<EntityHashSet>,
) {
    let full_sweep = visuals.as_ref().is_some_and(|v| v.is_changed());
    let Some((effect, path)) = visuals.as_ref().and_then(|v| v.0.loot_art_effect()) else {
        return; // no client data or no such row
    };
    let scan = if full_sweep {
        units.iter().collect::<Vec<_>>()
    } else {
        use benilla_protocol::field::{
            FIELD_CORPSE_DYNAMIC_FLAGS, FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_HEALTH,
            FIELD_UNIT_MAXHEALTH,
        };
        let mut due: EntityHashSet = arrived.iter().collect();
        due.extend(
            edges
                .read()
                .filter(|e| {
                    e.unit_field(FIELD_UNIT_DYNAMIC_FLAGS)
                        || e.unit_field(FIELD_UNIT_HEALTH)
                        || e.unit_field(FIELD_UNIT_MAXHEALTH)
                        || (e.kind == benilla_protocol::messages::ObjectType::Corpse
                            && e.index == FIELD_CORPSE_DYNAMIC_FLAGS)
                })
                .map(|e| e.entity),
        );
        due.into_iter().filter_map(|e| units.get(e).ok()).collect()
    };
    for (entity, store, net) in scan {
        // A corpse object's sparkle: bit 0 rising spawns the same row at the same tag. A
        // GameObject's is [`arm_go_loot_fx`]'s, and its store's indices are not unit fields.
        let lootable = match net.kind {
            benilla_protocol::EntityKind::Corpse => store.0.corpse_lootable(),
            benilla_protocol::EntityKind::Unit | benilla_protocol::EntityKind::Player => {
                store.0.unit_is_dead() && store.0.unit_lootable()
            }
            _ => continue,
        };
        if lootable && armed.insert(entity) {
            fx.write(SpellKitFx::Begin {
                entity,
                spell_id: LOOT_FX_KEY,
                persistent: true,
                class: FxClass::Hold,
                // A unit's loot art loops its first sequence. A corpse's is a bare model with no
                // sequence armed; this plumbing has no such instance, so it runs `OneShot`
                // persistent.
                stage: if net.kind == benilla_protocol::EntityKind::Corpse {
                    FxStage::OneShot
                } else {
                    FxStage::Relive
                },
                effects: vec![FxSlot {
                    tag: HARDCODED_FX_ATTACH,
                    effect,
                    path: path.to_string(),
                    scale: 1.0,
                    attach: None,
                    own_alpha: false,
                    kit_id: 0,
                    kit_anim: None,
                }],
            });
        } else if !lootable && armed.remove(&entity) {
            fx.write(SpellKitFx::Reap {
                entity,
                spell_id: LOOT_FX_KEY,
                class: FxClass::Hold,
            });
        }
    }
    // Streamed units despawn on range-out; drop their rows.
    armed.retain(|e| units.contains(*e));
}

/// `GAMEOBJECT_DYNAMIC` bit `0x08`, the loot sparkle a quest object wears (`0x71121c`).
const GO_DYNFLAG_SPARKLE: u32 = 0x08;

/// The GameObject loot sparkle's uniform local scale (`0x70d0f1`): the object's scale × its model's
/// bounding-box Z extent (stored at model load, `0x713f7a`) × 1.15, clamped to 1..5.
fn go_loot_fx_scale(object_scale: f32, height: f32) -> f32 {
    let s = object_scale * height * 1.15;
    if s.is_nan() {
        1.0
    } else {
        s.clamp(1.0, 5.0)
    }
}

/// Whether a `GAMEOBJECT_DYNAMIC` edge re-runs the sparkle check: only a flip of bit `0x08`
/// (`0x712b68`).
fn go_sparkle_edge(old: u32, new: u32) -> bool {
    (old ^ new) & GO_DYNFLAG_SPARKLE != 0
}

/// The resource-tracking inputs of the object tracking check, the sparkle's second leg.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct GoTrackSrc<'w> {
    templates: Option<Res<'w, crate::game_world::go_templates::GameObjectTemplates>>,
    locks: Option<Res<'w, crate::game_world::go_templates::Locks>>,
    factions: Option<Res<'w, crate::target::Factions>>,
    reputations: Option<Res<'w, benilla_session::net::Reputations>>,
    index: Option<Res<'w, benilla_session::net::GuidIndex>>,
    self_guid: Option<Res<'w, benilla_session::net::SelfGuid>>,
    group: Option<Res<'w, crate::frames::party::GroupState>>,
}

/// Arm and reap a GameObject's loot sparkle (`0x711210`): the `"HARDCODED Loot Art"` row at `0x13`
/// while `GAMEOBJECT_DYNAMIC` carries bit `0x08` or our resource tracking finds the object
/// (`0x6dca90`), sized by [`go_loot_fx_scale`]; the model's local matrix is what its flag `0x8000`
/// enables (`0x70d144`). It runs when the bit flips, when the model loads (`0x71403a`), and for every
/// object when our tracking mask or death changes (`0x6d5290`); a model not yet loaded arms nothing
/// (`0x70d0a8`). Losing both legs releases it with no fade (`0x711286`).
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(super) fn arm_go_loot_fx(
    objects: Query<(
        Entity,
        &ObjectStore,
        &benilla_session::net::NetEntity,
        &benilla_session::net::Guid,
        Option<&crate::units::entities::OverheadFallback>,
    )>,
    loaded: Query<Entity, Changed<crate::units::entities::OverheadFallback>>,
    mut edges: MessageReader<FieldChanged>,
    self_store: Query<&ObjectStore, With<benilla_session::net::SelfPlayer>>,
    track: GoTrackSrc,
    visuals: Option<Res<SpellVisuals>>,
    mut fx: MessageWriter<SpellKitFx>,
    mut armed: Local<EntityHashSet>,
    mut seen_self: Local<(u32, bool)>,
) {
    use benilla_protocol::field::FIELD_GAMEOBJECT_DYNAMIC;
    let me = self_store.iter().next();
    let mask = me.map_or(0, |m| m.0.player_track_resources());
    // `PLAYER_FLAGS` ghost bit or no health: the tracking check's dead gate.
    let self_dead =
        me.is_some_and(|m| m.0.unit_health().unwrap_or(1) == 0 || m.0.player_flags() & 0x10 != 0);
    let self_moved = std::mem::replace(&mut *seen_self, (mask, self_dead)) != (mask, self_dead);
    // A template or lock arriving matters only while something is tracked.
    let tables_moved = mask != 0
        && (track.templates.as_ref().is_some_and(|t| t.is_changed())
            || track.locks.as_ref().is_some_and(|l| l.is_changed()));
    let full_sweep = self_moved || tables_moved || visuals.as_ref().is_some_and(|v| v.is_changed());
    let Some((effect, path)) = visuals.as_ref().and_then(|v| v.0.loot_art_effect()) else {
        edges.clear();
        return; // no client data or no such row
    };
    let scan: Vec<_> = if full_sweep {
        edges.clear();
        objects.iter().collect()
    } else {
        let mut due: EntityHashSet = loaded.iter().collect();
        due.extend(
            edges
                .read()
                .filter(|e| {
                    e.kind == benilla_protocol::messages::ObjectType::GameObject
                        && e.index == FIELD_GAMEOBJECT_DYNAMIC
                        && go_sparkle_edge(e.old, e.new)
                })
                .map(|e| e.entity),
        );
        due.into_iter()
            .filter_map(|e| objects.get(e).ok())
            .collect()
    };
    for (entity, store, net, guid, height) in scan {
        if net.kind != benilla_protocol::EntityKind::GameObject {
            continue;
        }
        let f = &store.0;
        let wanted = f.gameobject_dynamic_flags() & GO_DYNFLAG_SPARKLE != 0
            || crate::game_world::go_templates::can_track_object(
                self_dead,
                f.gameobject_type_id(),
                || {
                    // The creator is a player, which this scan's GameObject-keyed query holds too.
                    let creator = |g| {
                        let &e = track.index.as_deref()?.0.get(&g)?;
                        objects.get(e).ok().map(|(_, s, ..)| s)
                    };
                    let empty = benilla_session::net::Reputations::default();
                    let reaction = Some(crate::target::ring::gameobject_reaction(
                        track.factions.as_deref(),
                        track.reputations.as_deref().unwrap_or(&empty),
                        crate::target::party_of(track.group.as_deref()),
                        f.gameobject_created_by().and_then(creator),
                        f.gameobject_faction(),
                        me,
                    ));
                    let traps = crate::target::trap::TrapViewer {
                        locks: track.locks.as_deref().map(|l| &l.0),
                        me: me.map(|m| &m.0),
                        self_guid: track.self_guid.as_deref().and_then(|g| g.0),
                        group: track.group.as_deref(),
                    };
                    let lock_id = track
                        .templates
                        .as_deref()
                        .and_then(|t| t.get(guid.0))
                        .map_or(0, |t| t.lock_id);
                    crate::target::cursor_mode::go_can_use(
                        f.gameobject_type_id(),
                        f.gameobject_flags(),
                        f.gameobject_dynamic_flags(),
                        reaction,
                        traps.trap_open(f, lock_id, |g| creator(g).map(|s| &s.0)),
                    )
                },
                mask,
                track
                    .templates
                    .as_deref()
                    .and_then(|t| t.get(guid.0))
                    .map_or(0, |t| t.lock_id),
                track.locks.as_deref().map(|l| &l.0),
            );
        if wanted {
            // No-op while the effect stands or the model is not loaded (`0x70d089`, `0x70d0af`).
            let Some(height) = height else { continue };
            if !armed.insert(entity) {
                continue;
            }
            let scale = go_loot_fx_scale(net.scale, height.0);
            fx.write(SpellKitFx::Begin {
                entity,
                spell_id: LOOT_FX_KEY,
                persistent: true,
                class: FxClass::Hold,
                // A bare model with no sequence armed, as the corpse's.
                stage: FxStage::OneShot,
                effects: vec![FxSlot {
                    tag: HARDCODED_FX_ATTACH,
                    effect,
                    path: path.to_string(),
                    scale,
                    attach: None,
                    own_alpha: false,
                    kit_id: 0,
                    kit_anim: None,
                }],
            });
        } else if armed.remove(&entity) {
            fx.write(SpellKitFx::Reap {
                entity,
                spell_id: LOOT_FX_KEY,
                class: FxClass::Hold,
            });
        }
    }
    // A despawned object takes its effect with it; drop its row.
    armed.retain(|e| objects.contains(*e));
}

/// A unit's field edges that touch its effects. Its death, health falling to 0 or the dead flag
/// rising (`0x73f330`, `0x740570`), clears its effect list ([`EffectListClear::Death`]); a unit
/// streaming in dead clears nothing, as create edges are suppressed. The level-up ding: any
/// streamed unit's `UNIT_FIELD_LEVEL` change spawns [`LEVEL_UP_EFFECT`], independent of
/// `SMSG_LEVELUP_INFO`; a unit streaming in does not ding. Its sound is the model's own `$SND`
/// event.
pub(super) fn arm_unit_edge_fx(
    mut commands: Commands,
    mut edges: MessageReader<FieldChanged>,
    visuals: Option<Res<SpellVisuals>>,
    mut fx: MessageWriter<SpellKitFx>,
) {
    use benilla_protocol::field::{FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_HEALTH, UNIT_DYNFLAG_DEAD};
    for e in edges.read() {
        let died = (e.unit_field(FIELD_UNIT_HEALTH) && e.old > 0 && e.new == 0)
            || (e.unit_field(FIELD_UNIT_DYNAMIC_FLAGS)
                && e.old & UNIT_DYNFLAG_DEAD == 0
                && e.new & UNIT_DYNFLAG_DEAD != 0);
        if died {
            debug!("anim: {} died, its effect list clears", e.entity);
            // Deferred, so the owners that read it need no order against this system.
            commands.write_message(UnitEffectClear {
                entity: e.entity,
                mode: EffectListClear::Death,
            });
        }
        if !e.unit_field(benilla_protocol::field::FIELD_UNIT_LEVEL) {
            continue;
        }
        let Some((effect, path)) = visuals
            .as_ref()
            .and_then(|v| v.0.hardcoded_effect(LEVEL_UP_EFFECT))
        else {
            continue; // no client data or no such row
        };
        debug!(
            "anim: level {} → {}, the ding flashes ({})",
            e.old, e.new, e.entity
        );
        fx.write(SpellKitFx::Begin {
            entity: e.entity,
            spell_id: 0,
            persistent: false,
            class: FxClass::Hold,
            // Self-terminates on its own 1.867 s clip.
            stage: FxStage::OneShot,
            effects: vec![FxSlot {
                tag: HARDCODED_FX_ATTACH,
                effect,
                path: path.to_string(),
                scale: 1.0,
                attach: None,
                own_alpha: false,
                kit_id: 0,
                kit_anim: None,
            }],
        });
    }
}

/// The mount poof: a `UNIT_FIELD_MOUNTDISPLAYID` change to nonzero on any unit spawns
/// [`MOUNT_POOF_EFFECT`] on the rider as a one-shot (`0x740528`), over a running one's slot.
pub(super) fn arm_mount_poof_fx(
    mut edges: MessageReader<FieldChanged>,
    visuals: Option<Res<SpellVisuals>>,
    mut fx: MessageWriter<SpellKitFx>,
) {
    for e in edges.read() {
        // A dismount spawns nothing; the edge stream skips creation.
        if !e.unit_field(benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID) || e.new == 0 {
            continue;
        }
        let Some((effect, path)) = visuals
            .as_ref()
            .and_then(|v| v.0.hardcoded_effect(MOUNT_POOF_EFFECT))
        else {
            continue; // no client data or no such row
        };
        debug!(
            "anim: mount display {} → {}, the poof puffs ({})",
            e.old, e.new, e.entity
        );
        fx.write(SpellKitFx::Begin {
            entity: e.entity,
            spell_id: 0,
            persistent: false,
            class: FxClass::Hold,
            // Destroyed at first completion; the shipped model runs 2.8 s.
            stage: FxStage::OneShot,
            effects: vec![FxSlot {
                tag: HARDCODED_FX_ATTACH,
                effect,
                path: path.to_string(),
                scale: 1.0,
                attach: None,
                own_alpha: false,
                kit_id: 0,
                kit_anim: None,
            }],
        });
    }
}

/// The achievement earn effect, hardcoded index 0xb (`0x5b310b`, name at `0xa329a8`).
const ACHIEVEMENT_EFFECT: &str = "HARDCODED Achievement Base";

/// Whether `SMSG_ACHIEVEMENT_EARNED` plays the earn effect (`0x5b30c5`-`0x5b30d3`): not silent,
/// a known row, and the row's flag `0x4` clear. Any player in view, not only ours.
pub(super) fn earn_effect_plays(
    db: Option<&benilla_ui::script::AchievementDb>,
    achievement: u32,
    silent: bool,
) -> bool {
    !silent
        && db
            .and_then(|d| d.get(achievement))
            .is_some_and(|a| a.flags & 0x4 == 0)
}

/// An earned title's and a reputation rank-up's effect, hardcoded index 9 (`0x50c681`, `0x5d2307`,
/// name at `0xa329dc`).
const REPUTATION_EFFECT: &str = "HARDCODED Reputation";

/// The earn effect on `entity` (`0x5b30d5`-`0x5b311e`): a one-shot at `0x13` (`[0xa32b20]`),
/// replacing an earlier one through the same-slot replace (`0x6f8a60`).
pub(crate) fn achievement_earn_fx(visuals: &SpellVisuals, entity: Entity) -> Option<SpellKitFx> {
    hardcoded_one_shot(visuals, entity, ACHIEVEMENT_EFFECT)
}

/// An earned title's (`0x50c643`-`0x50c690`) and a reputation rank-up's effect
/// (`0x5d22cc`-`0x5d2319`) on our player, the same one-shot.
pub(crate) fn reputation_fx(visuals: &SpellVisuals, entity: Entity) -> Option<SpellKitFx> {
    hardcoded_one_shot(visuals, entity, REPUTATION_EFFECT)
}

fn hardcoded_one_shot(visuals: &SpellVisuals, entity: Entity, name: &str) -> Option<SpellKitFx> {
    let (effect, path) = visuals.0.hardcoded_effect(name)?;
    Some(SpellKitFx::Begin {
        entity,
        spell_id: 0,
        persistent: false,
        class: FxClass::Hold,
        stage: FxStage::OneShot,
        effects: vec![FxSlot {
            tag: HARDCODED_FX_ATTACH,
            effect,
            path: path.to_string(),
            scale: 1.0,
            attach: None,
            own_alpha: false,
            kit_id: 0,
            kit_anim: None,
        }],
    })
}

/// The pending-morph latch, the reference's `[unit+0xd54]`: armed on every aura add and remove of
/// an [`is_morph_spell`] spell; the display rebuild replays its impact kit, the shapeshift cloud
/// both ways. Shift-out works because the aura fields apply before `DISPLAYID`.
#[derive(Resource, Default)]
pub(crate) struct MorphLatch(EntityHashMap<u32>);

/// The latch-arm predicate: an effect slot with `Effect` 6 (APPLY_AURA) whose aura is 36
/// (MOD_SHAPESHIFT) or 56 (TRANSFORM), slot-paired, with no other gate.
fn is_morph_spell(spells: &crate::frames::action::Spells, spell_id: u32) -> bool {
    const SPELL_EFFECT_APPLY_AURA: u32 = 6;
    const SPELL_AURA_MOD_SHAPESHIFT: u32 = 36;
    const SPELL_AURA_TRANSFORM: u32 = 56;
    spells.catalog.get(spell_id).is_some_and(|d| {
        d.effects.iter().zip(&d.effect_apply_aura).any(|(&e, &a)| {
            e == SPELL_EFFECT_APPLY_AURA
                && (a == SPELL_AURA_MOD_SHAPESHIFT || a == SPELL_AURA_TRANSFORM)
        })
    })
}

/// Arm [`MorphLatch`] from aura-slot edges, as the add watcher and the remove tail both arm it: old
/// spell first, new second, so a form swap latches the form entered. A slot edge is a [`UnitAuras`]
/// change diffed against the slots last seen; first sight emits no edge, as the reference's
/// watchers fire on deltas only.
pub(super) fn arm_morph_latch(
    units: Query<(), With<ObjectStore>>,
    changed: Query<(Entity, &UnitAuras), Changed<UnitAuras>>,
    spells: Option<Res<crate::frames::action::Spells>>,
    mut latch: ResMut<MorphLatch>,
    mut seen: Local<EntityHashMap<std::collections::BTreeMap<u8, u32>>>,
) {
    for (entity, auras) in &changed {
        let now: std::collections::BTreeMap<u8, u32> =
            auras.iter().map(|a| (a.slot, a.spell_id)).collect();
        let Some(before) = seen.insert(entity, now.clone()) else {
            continue;
        };
        let Some(spells) = spells.as_deref() else {
            continue;
        };
        let slots: std::collections::BTreeSet<u8> =
            before.keys().chain(now.keys()).copied().collect();
        for slot in slots {
            let (old, new) = (before.get(&slot).copied(), now.get(&slot).copied());
            if old == new {
                continue;
            }
            for spell_id in [old, new].into_iter().flatten() {
                if is_morph_spell(spells, spell_id) {
                    debug!("anim: morph latch armed ({entity}, spell {spell_id})");
                    latch.0.insert(entity, spell_id);
                }
            }
        }
    }
    seen.retain(|e, _| units.contains(*e));
    // The latch dies with a despawned unit.
    latch.0.retain(|e, _| units.contains(*e));
}

/// An aura's end on a unit whose slot the applied core armed: its spell's state-done kit plays.
#[derive(Message, Clone, Copy, Debug)]
pub(crate) struct StateDoneKit {
    pub(crate) entity: Entity,
    pub(crate) spell_id: u32,
}

/// The removal core's tail (`0x71ebef`-`0x71ec4c`): the `SpellVisual` row's state-done kit
/// (column 5, `+0x14`) through the kit player at stage 8, which takes the one-shot handler with
/// stages 1, 5 and 6 (`0x745230`), so every leg plays and the models end after one pass.
pub(super) fn play_state_done_kits(
    mut ends: MessageReader<StateDoneKit>,
    visuals: Option<Res<SpellVisuals>>,
    spells: Option<Res<crate::frames::action::Spells>>,
    mut play_seq: ResMut<super::PlaySeq>,
    mut oneshots: MessageWriter<EmoteAnim>,
    mut wounds: MessageWriter<WoundAnim>,
    mut sounds: MessageWriter<SpellKitSound>,
    mut fx: MessageWriter<SpellKitFx>,
    mut chain: MessageWriter<ChainProcPlay>,
    mut shakes: MessageWriter<SpellKitShake>,
    mut trails: MessageWriter<crate::units::weapon_trail::TrailArm>,
    mut recomputes: MessageWriter<BaseAnimRecompute>,
    mut sheaths: super::SheathCalls,
    mut body: MessageWriter<crate::spell::aura_visual::BodyProcPlay>,
    mut waits: Option<ResMut<BeamKitWaits>>,
) {
    let (Some(visuals), Some(spells)) = (visuals.as_deref(), spells.as_deref()) else {
        ends.clear();
        return; // no client data
    };
    let no_torso = |_: Entity| None;
    for end in ends.read() {
        let Some(kit) = resolve_kit(spells, &visuals.0, end.spell_id, |s| s.state_done, || None)
        else {
            continue; // no state-done kit
        };
        debug!(
            "anim: aura state-done kit plays ({}, spell {})",
            end.entity, end.spell_id
        );
        let mut out = KitOut {
            oneshots: &mut oneshots,
            wounds: &mut wounds,
            sounds: &mut sounds,
            fx: &mut fx,
            chain: &mut chain,
            shakes: &mut shakes,
            trails: &mut trails,
            recomputes: &mut recomputes,
            sheaths: &mut sheaths,
            spells,
            body: &mut body,
            anim_effects: None,
            torso_anim: &no_torso,
            // Only a unit carries an aura, so its state-done kit may wait (`0x72af60`).
            waits: waits.as_mut().map(|w| BeamHold {
                waits: w.bypass_change_detection(),
                is_unit: &|_| true,
            }),
        };
        play_kit(
            end.entity,
            end.spell_id,
            &kit,
            KitPlay::DISCRETE,
            play_seq.next(),
            &visuals.0,
            &mut out,
        );
    }
}

/// The rebuild's impact-kit replay: a display swap with the latch armed plays the latched impact
/// kit and clears it, a frame later on the rebuilt body. The same-record, same-tag replace is not
/// built, so a cold-cache shift-in briefly shows two clouds.
pub(super) fn replay_morph_kit(
    mut swaps: MessageReader<crate::units::entities::DisplaySwapped>,
    visuals: Option<Res<SpellVisuals>>,
    spells: Option<Res<crate::frames::action::Spells>>,
    mut latch: ResMut<MorphLatch>,
    mut play_seq: ResMut<super::PlaySeq>,
    mut oneshots: MessageWriter<EmoteAnim>,
    mut wounds: MessageWriter<WoundAnim>,
    mut sounds: MessageWriter<SpellKitSound>,
    mut fx: MessageWriter<SpellKitFx>,
    mut chain: MessageWriter<ChainProcPlay>,
    mut shakes: MessageWriter<SpellKitShake>,
    mut trails: MessageWriter<crate::units::weapon_trail::TrailArm>,
    mut recomputes: MessageWriter<BaseAnimRecompute>,
    mut sheaths: super::SheathCalls,
    mut body: MessageWriter<crate::spell::aura_visual::BodyProcPlay>,
    mut waits: Option<ResMut<BeamKitWaits>>,
) {
    let no_torso = |_: Entity| None;
    for swap in swaps.read() {
        // Cleared even when the kit resolves to nothing.
        let Some(spell_id) = latch.0.remove(&swap.entity) else {
            continue; // no latch
        };
        let (Some(visuals), Some(spells)) = (visuals.as_deref(), spells.as_deref()) else {
            continue; // no client data
        };
        let Some(kit) = resolve_kit(spells, &visuals.0, spell_id, |s| s.impact, || None) else {
            continue; // no impact kit
        };
        debug!("anim: morph replay ({}, spell {spell_id})", swap.entity);
        let mut out = KitOut {
            oneshots: &mut oneshots,
            wounds: &mut wounds,
            sounds: &mut sounds,
            fx: &mut fx,
            chain: &mut chain,
            shakes: &mut shakes,
            trails: &mut trails,
            recomputes: &mut recomputes,
            sheaths: &mut sheaths,
            spells,
            body: &mut body,
            anim_effects: None,
            torso_anim: &no_torso,
            // Only a unit latches a morph, so its replayed impact kit may wait (`0x72af60`).
            waits: waits.as_mut().map(|w| BeamHold {
                waits: w.bypass_change_detection(),
                is_unit: &|_| true,
            }),
        };
        play_kit(
            swap.entity,
            spell_id,
            &kit,
            KitPlay::DISCRETE,
            play_seq.next(),
            &visuals.0,
            &mut out,
        );
    }
}
