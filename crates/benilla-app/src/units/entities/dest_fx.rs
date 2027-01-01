//! Dest-anchored spell effects: what a ground cast shows at its point. A DynamicObject anchors a
//! persistent area effect with two visuals from `SpellVisual` column 25's kit, its own looping
//! model (`0x704b30`) and a shard emitter (`0x704f60`), outside the unit kit pipeline, and the area
//! kits play their models once at a point ([`GroundBurst`]).

use bevy::ecs::entity::EntityHashSet;
use bevy::prelude::*;

use crate::units::creature_anim::{
    EffectListClear, FxStage, KitEffectClear, LoopHold, SpellGoTargets, SpellKitSound, SpellVisuals,
};
use benilla_protocol::messages::ObjectType;
use benilla_protocol::EntityKind;
use benilla_session::net::{NetEntity, ObjectStore};
use benilla_world::scene_list::{MapLinkOrder, MapModel, ModelReach, SceneAnimLinked, SceneBounds};

use super::spell_fx::{
    attach_effect_visuals, burst_decay, end_root, ensure_model, keeps_full_rate, key_clock,
    release_root, update_clock, FxAnimLife, FxMaterials, FxRelive, SpellFx, ANIM_HOLD,
};
use super::MapLinks;

/// The `CharProcType` whose first kit slot the emitter takes (`0x705000`).
const PROC_TYPE_SHARD_EMITTER: i32 = 9;

/// The longest frame the emitter steps, 1/15 s (`0x7fc22f`).
const SHARD_STEP_CAP: f32 = 1.0 / 15.0;

/// How far above the centre a shard's ground search reaches, 16.67 yd (`0x7fc3b4`).
const SHARD_PROBE_RISE: f32 = 50.0 / 3.0;

/// The longest delay before a shard starts, `2 × trunc(255 × u)` ms (`0x7fc51a`).
const SHARD_DELAY_MAX_MS: f32 = 255.0;

/// The shard emitter's rate factor from the `spellEffectLevel` record's integer, read once at the
/// emitter's init (`0x7fb5e9`-`0x7fb5fe`), so a change reaches only
/// emitters created after it: `level × [0xa1ea9c] (1/9) × [0xa02a34] (0.9) + [0x9e3004] (0.1)`,
/// unclamped, and 1.0 with no record.
fn shard_rate_scale(spell_effect_level: Option<i32>) -> f32 {
    spell_effect_level.map_or(1.0, |level| level as f32 * 0.111_111_11 * 0.9 + 0.1)
}

/// A dest-anchored effect model: visual A, a shard or a GO burst.
#[derive(Component)]
pub(crate) struct GroundFx {
    /// The [`SpellFx`] model-cache key.
    path: String,
    /// Loop for life (visual A), or one pass of sequence 0 then despawn (a shard, a burst).
    looping: bool,
    /// Nothing draws before this `time.elapsed_secs()`, a shard's start delay (`0x7fb33b`).
    starts: f32,
    /// Parts attached (the model was ready).
    spawned: bool,
    loop_armed: bool,
    /// One-shot self-termination deadline (`time.elapsed_secs()`), set at attach.
    expires: Option<f32>,
    /// The unit whose effect list holds it and the effect's spell, 0 for none: it ends when that
    /// unit is gone or its effect list clears (`0x744ac0`).
    owner: Option<(Entity, u32)>,
    /// The spell whose kit it is, 0 for none ([`keeps_full_rate`]).
    spell_id: u32,
    /// The kit that plays it, which a kit clear on its unit matches (`0x744ca0`); 0 for none.
    kit_id: u32,
    /// The fade stamp a targeting kit's flight clears it by, 0 for any other's (`0x744cc8`).
    fade: u32,
    /// A looping kit's, which its spell's clear reaches (`0x743b7a`).
    held: bool,
    /// One pass and then the model's `Decay`, if it has one (`0x744870`): a burst, not a shard.
    decays: bool,
    /// Its flat quads project as ground decals, as a dest-anchored spell effect's do.
    ground_anchor: bool,
}

impl GroundFx {
    /// A looping model its spawner places, fades and despawns: the trajectory aim's impact
    /// models (`0x6fe9b0`), which no unit's effect list holds. A plain world model, not a
    /// dest-anchored effect: its flat quads draw as geometry, hidden and faded with the model,
    /// where a ground decal would ignore both (`0x6fde60` adds it as a static world object).
    pub(crate) fn marker(path: String) -> Self {
        Self {
            ground_anchor: false,
            ..Self::new(path, true)
        }
    }

    /// Whether `clear` ends it: its kit's on its unit, of its spell if that names one, and of its
    /// fade stamp (`0x744ca0`-`0x744cd0`).
    pub(super) fn ended_by(&self, clear: &KitEffectClear) -> bool {
        self.kit_id != 0
            && self.kit_id == clear.kit_id
            && clear.fade.is_none_or(|fade| fade == self.fade)
            && self.owner.is_some_and(|(unit, spell_id)| {
                unit == clear.entity && clear.spell_id.is_none_or(|id| id == spell_id)
            })
    }

    /// Whether the clear of `spell_id` on `unit` reaches it: a targeting kit's, not a burst.
    pub(super) fn held_by(&self, unit: Entity, spell_id: u32) -> bool {
        self.held && self.owner == Some((unit, spell_id))
    }

    /// Its spell's clear: it plays its `Decay` out (`0x743298`); `false` when its model is not loaded and it goes (`0x743261`).
    pub(super) fn clear(&mut self, now: f32) -> bool {
        self.looping = false;
        self.decays = true;
        self.expires = Some(now);
        self.spawned
    }

    /// A targeting kit's model playing its `Decay` out.
    #[cfg(test)]
    pub(crate) fn decaying_for_tests() -> Self {
        Self {
            looping: false,
            spawned: true,
            ..Self::new("Spells\\Base.m2".into(), true)
        }
    }

    /// Whether its spell's clear left it playing its `Decay` out.
    pub(crate) fn decaying(&self) -> bool {
        self.held && !self.looping && !self.decays
    }

    fn new(path: String, looping: bool) -> Self {
        Self {
            path,
            looping,
            starts: 0.0,
            spawned: false,
            loop_armed: false,
            expires: None,
            owner: None,
            spell_id: 0,
            kit_id: 0,
            fade: 0,
            held: looping,
            decays: false,
            ground_anchor: true,
        }
    }
}

/// `AnimationData.dbc` 127 `Birth`, which a DynamicObject's model plays ahead of the rest if it has
/// one (`0x704ed2`-`0x704f03`).
const ANIM_BIRTH: u16 = 127;

/// Visual A, the model a DynamicObject draws as itself: a child of the object's entity, whose map
/// entity it is (`0x7438ab`). It plays its first sequence once, then its `Hold` or, without one,
/// `Stand` for ever (`0x704af0`).
#[derive(Component)]
#[require(benilla_scene::scene_cull::SceneAreaModel)]
pub(crate) struct AreaModel;

/// The radius fit of a DynamicObject whose type byte is neither 1 (area spell) nor 2 (far sight)
/// (`0x704e25`-`0x704e9f`), on its [`AreaModel`] until the model loads; the row's own scale is
/// already on the transform.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub(crate) struct RadiusFit {
    /// `DYNAMICOBJECT_RADIUS`.
    radius: f32,
    /// The effect row's area effect size.
    row_radius: f32,
}

impl RadiusFit {
    /// The radius over the model's bounding sphere radius when that is above 0.001 (`0x9e56b0`),
    /// else over the row's when above 0, else 1.
    fn scale(self, sphere: f32) -> f32 {
        if sphere > 0.001 {
            self.radius / sphere
        } else if self.row_radius > 0.0 {
            self.radius / self.row_radius
        } else {
            1.0
        }
    }
}

/// A destroyed DynamicObject (not one out of range) whose loaded model has `Decay` stays: it plays
/// it once and is torn down at its end (`0x704a9c`-`0x704ae4`). `false` when nothing holds it.
pub(crate) fn hold_for_decay(world: &mut World, object: Entity) -> bool {
    let Some(model) = world
        .get::<Children>(object)
        .and_then(|c| c.iter().find(|&c| world.get::<AreaModel>(c).is_some()))
    else {
        return false;
    };
    let now = world.resource::<Time>().elapsed_secs();
    let clock = benilla_world::rig_anim::AnimClock::at((f64::from(now) * 1000.0).round() as i64);
    let mut playing = world.query::<(
        &benilla_assets::ModelAnimations,
        &mut benilla_world::rig_anim::AnimPlayer,
        &mut GroundFx,
    )>();
    let Ok((anims, mut player, mut fx)) = playing.get_mut(world, model) else {
        return false;
    };
    let Some(span) = burst_decay(anims, &mut player, &clock) else {
        return false;
    };
    fx.expires = Some(now + span);
    // Nothing re-arms over it.
    world.entity_mut(model).remove::<(FxAnimLife, FxRelive)>();
    true
}

/// A DynamicObject's loaded model with a `Decay`.
#[cfg(test)]
pub(crate) fn decaying_model_for_tests() -> impl Bundle {
    let decay = super::spell_fx::lifecycle_tests::clip(159, 0, false);
    (
        GroundFx {
            spawned: true,
            ..GroundFx::new("Spells\\Area.m2".into(), true)
        },
        AreaModel,
        super::spell_fx::lifecycle_tests::test_anims(&[decay]),
        benilla_world::rig_anim::AnimPlayer::default(),
    )
}

/// Visual B, a DynamicObject's shard emitter, a map entity of its own with no model (`0x7fb674`):
/// its shards are its children in the order it made them (`0x7fc31e`-`0x7fc334`). It outlives its
/// object, emitting nothing, until its last shard ends (`0x7fc563`-`0x7fc581`).
#[derive(Component)]
#[require(
    benilla_world::rig_anim::SceneMover,
    benilla_scene::scene_cull::SceneShardEmitter
)]
pub(crate) struct ShardEmitter {
    /// The DynamicObject.
    anchor: Entity,
    /// The `SpellVisualKitAreaModel` row the density picks (`0x7fbd70`).
    path: String,
    /// `DYNAMICOBJECT_RADIUS`: the wire radius is the spread.
    radius: f32,
    /// Shards per second: `CharParamOne` times the `spellEffectLevel` factor
    /// ([`shard_rate_scale`]), 1.0 at its default "9".
    rate: f32,
    /// Fractional emissions carried between frames.
    accum: f32,
    /// xorshift* state for the spawn offsets, seeded per emitter: no rand dependency.
    rng: u64,
}

/// One falling model of a [`ShardEmitter`], which its emitter's callback sets animating with the
/// emitter's own step (`0x7fb375`).
#[derive(Component)]
#[require(SceneAnimLinked(true), benilla_scene::scene_cull::SceneShard)]
pub(crate) struct Shard;

/// One effect model of an area kit played at a point: `SMSG_SPELL_GO`'s instant area kit at the
/// dest point, a missile's impact area kit where it lands.
#[derive(Message, Clone)]
pub(crate) struct GroundBurst {
    /// The `SpellVisualEffectName` model path.
    pub(crate) path: String,
    /// The dest point, in Bevy coordinates.
    pub(crate) pos: Vec3,
    /// A `SpellVisualKitModelAttach` row's offset and turn at the point.
    pub(crate) attach: Option<benilla_formats::ModelAttach>,
    /// The model's uniform scale.
    pub(crate) scale: f32,
    /// The turn it stands at, as a resist burst takes the missile's facing (`0x7031ea`).
    pub(crate) turn: Quat,
    /// The unit whose effect list holds it and the effect's spell, 0 for none (`0x6f93a0`,
    /// `0x6f7c40`); `None` for a cast with no caster, whose effects no unit holds.
    pub(crate) owner: Option<(Entity, u32)>,
    /// The spell whose kit it is, held by a unit or not, 0 for none ([`keeps_full_rate`]).
    pub(crate) spell_id: u32,
    /// The kit that plays it, 0 for a hardcoded effect or a footstep's (`0x6f93a0`, `0x723ded`).
    pub(crate) kit_id: u32,
    /// It loops for as long as its unit holds it, a targeting kit's; else it plays one pass.
    pub(crate) looping: bool,
    /// The transport the point is on, which the model rides while its unit lasts.
    pub(crate) ride: Option<crate::game_world::transport::DeckRide>,
    /// Its kit's sound, on the one model of the kit that carries it.
    pub(crate) voice: Option<u32>,
}

/// The model that carries its kit's sound, which ends with it (`0x6f8843`).
#[derive(Component, Clone, Copy)]
pub(crate) struct BurstVoice {
    pub(crate) kit_sound: u32,
    /// The point the kit played at.
    pub(crate) at: Vec3,
}

/// One cast flying at a point or a unit, until it would land (`0x804b20`).
struct InTransit {
    caster: u64,
    spell_id: u32,
    server_time: u32,
    arrives: f32,
}

/// The casts in flight, which a DynamicObject of the same cast waits on.
#[derive(Resource, Default)]
pub(super) struct SpellsInTransit(Vec<InTransit>);

impl SpellsInTransit {
    /// The lookup of `0x804cc0`, keyed as the object's fields name its cast.
    fn holds(&self, caster: u64, spell_id: u32, server_time: u32) -> bool {
        self.0
            .iter()
            .any(|s| s.caster == caster && s.spell_id == spell_id && s.server_time == server_time)
    }
}

/// A DynamicObject whose spell is still flying: nothing of it shows yet (`0x7049d0`, `0x704f60`).
#[derive(Component)]
#[component(storage = "SparseSet")]
pub(super) struct AwaitingTransit;

/// Note each GO of a travelling spell by the time it lands, and drop those landed (`0x804c10`).
pub(super) fn record_spells_in_transit(
    mut gos: MessageReader<SpellGoTargets>,
    spells: Option<Res<crate::windows::action::Spells>>,
    units: Query<&GlobalTransform>,
    stores: Query<&benilla_session::net::ObjectStore>,
    time: Res<Time>,
    mut list: ResMut<SpellsInTransit>,
) {
    let now = time.elapsed_secs();
    list.0.retain(|s| s.arrives > now);
    let Some(spells) = spells else {
        gos.clear();
        return;
    };
    for go in gos.read() {
        let speed = spells.catalog.get(go.spell_id).map_or(0.0, |d| d.speed);
        // A unit caster's alone (`0x80e780`).
        let object = stores.get(go.caster).is_ok_and(|s| {
            s.0.object_type()
                .is_some_and(|t| !matches!(t, ObjectType::Unit | ObjectType::Player))
        });
        let Some(from) = units.get(go.caster).ok().filter(|_| speed > 0.0 && !object) else {
            continue;
        };
        let first = go.hits.first().or(go.misses.first().map(|(e, _)| e));
        let to = go
            .dest
            .or_else(|| Some(units.get(*first?).ok()?.translation()));
        if let Some(to) = to {
            list.0.push(InTransit {
                caster: go.caster_guid,
                spell_id: go.spell_id,
                server_time: go.server_time,
                arrives: now + from.translation().distance(to) / speed,
            });
        }
    }
}

/// Whose a model held at a point is, on its unit's effect list as any other (`0x702941`).
pub(super) struct PointHold {
    pub(super) owner: (Entity, u32),
    pub(super) kit_id: u32,
    pub(super) fade: u32,
    /// Its kit's sound, on the one model that carries it.
    pub(super) voice: Option<u32>,
}

/// A model held at a point until its owner despawns it, a kit a flight rides on the ground.
pub(super) fn spawn_held_point_fx(
    commands: &mut Commands,
    path: &str,
    pos: Vec3,
    ride: Option<crate::game_world::transport::DeckRide>,
    attach: Option<benilla_formats::ModelAttach>,
    scale: f32,
    hold: PointHold,
) -> Entity {
    let (shift, turn) = attach.as_ref().map_or(
        (Vec3::ZERO, Quat::IDENTITY),
        super::spell_fx::model_attach_local,
    );
    let at = Transform::from_translation(pos + shift)
        .with_rotation(turn)
        .with_scale(Vec3::splat(scale));
    let held = GroundFx {
        owner: Some(hold.owner),
        spell_id: hold.owner.1,
        kit_id: hold.kit_id,
        fade: hold.fade,
        ..GroundFx::new(path.to_string(), true)
    };
    let mut e = commands.spawn((held, at, GlobalTransform::from(at), Visibility::default()));
    if let Some(ride) = ride {
        e.insert(crate::game_world::transport::DeckEffect { ride, shift });
    }
    if let Some(kit_sound) = hold.voice {
        e.insert(BurstVoice { kit_sound, at: pos });
    }
    e.id()
}

/// What the arm reads of a DynamicObject: its fields, its place and its own link order.
type AreaObject = (
    Entity,
    &'static NetEntity,
    &'static ObjectStore,
    &'static GlobalTransform,
    Option<&'static MapLinkOrder>,
);

/// Make a shard emitter's map entity (`0x7fb674`): a box and sphere of its radius about its place,
/// linked into every room they reach, set animating at any distance.
fn spawn_shard_emitter(
    commands: &mut Commands,
    emitter: ShardEmitter,
    at: Vec3,
    order: MapLinkOrder,
) -> Entity {
    let radius = emitter.radius;
    commands
        .spawn((
            emitter,
            MapModel {
                reach: ModelReach::Any,
                link_point: Vec3::ZERO,
                all_rooms: true,
            },
            SceneBounds {
                bbox: [Vec3::splat(-radius), Vec3::splat(radius)],
                radius,
            },
            order,
            Transform::from_translation(at),
            GlobalTransform::from_translation(at),
            Visibility::default(),
        ))
        .id()
}

/// Arm each new DynamicObject off its create's fields: visual A, the shard emitter and the area
/// sound. A re-cast is a new guid, never a re-create in place.
pub(super) fn arm_ground_effects(
    mut commands: Commands,
    created: Query<AreaObject, Added<ObjectStore>>,
    waiting: Query<AreaObject, With<AwaitingTransit>>,
    transit: Res<SpellsInTransit>,
    visuals: Option<Res<SpellVisuals>>,
    spells: Option<Res<crate::windows::action::Spells>>,
    fx: Option<ResMut<SpellFx>>,
    asset_server: Res<AssetServer>,
    mut sounds: MessageWriter<SpellKitSound>,
    spell_effect_level: Option<Res<crate::host::video::SpellEffectLevel>>,
    mut links: ResMut<MapLinks>,
) {
    let (Some(visuals), Some(spells), Some(mut fx)) = (visuals, spells, fx) else {
        return;
    };
    let level_scale = shard_rate_scale(spell_effect_level.map(|l| l.0));
    let flying = |store: &ObjectStore| {
        transit.holds(
            store.0.dynamicobject_caster().unwrap_or(0),
            store.0.dynamicobject_spell_id().unwrap_or(0),
            store.0.dynamicobject_cast_time().unwrap_or(0),
        )
    };
    // A waiting object arms the frame its spell lands (`0x7051b0`).
    let landed = waiting
        .iter()
        .filter(|(_, _, store, ..)| !flying(store))
        .map(|object| (object, true));
    let made = created.iter().map(|object| (object, false));
    for ((anchor, net, store, at, order), landed) in made.chain(landed) {
        if net.kind != EntityKind::DynamicObject {
            continue;
        }
        if flying(store) {
            commands.entity(anchor).insert(AwaitingTransit);
            continue;
        }
        commands.entity(anchor).remove::<AwaitingTransit>();
        let Some(spell_id) = store.0.dynamicobject_spell_id() else {
            continue;
        };
        let Some(stages) = spells.catalog.get(spell_id).and_then(|d| {
            visuals
                .0
                .stages(crate::units::creature_anim::spell_visual::spell_visual_id(
                    d,
                ))
        }) else {
            debug!("dest_fx: dynobj spell {spell_id} has no visual row — invisible area");
            continue;
        };
        let facing = store
            .0
            .dynamicobject_position()
            .map(|(_, f)| f)
            .unwrap_or(0.0);
        // Visual A (`0x704b30`): the persistent kit's world effect, else its base slot, at the
        // object's position with no terrain projection, turned by `DYNAMICOBJECT_FACING`; as a
        // child it goes with the anchor.
        if let Some((effect, path)) = visuals.0.persistent_area_model(stages) {
            let path = path.to_string();
            ensure_model(&mut fx, &asset_server, &path);
            // The row's scale when above 0 (`0x704e8a`-`0x704e9f`).
            let scale = visuals.0.effect_scale(effect).map_or(1.0, |s| {
                if s.scale > 0.0 {
                    s.scale
                } else {
                    1.0
                }
            });
            let child = commands
                .spawn((
                    GroundFx::new(path, true),
                    AreaModel,
                    Transform::from_rotation(Quat::from_rotation_y(facing))
                        .with_scale(Vec3::splat(scale)),
                    Visibility::default(),
                ))
                .id();
            if !matches!(store.0.dynamicobject_bytes().unwrap_or(0) & 0xff, 1 | 2) {
                commands.entity(child).insert(RadiusFit {
                    radius: store.0.dynamicobject_radius().unwrap_or(0.0),
                    row_radius: visuals.0.effect_area_size(effect).unwrap_or(0.0),
                });
            }
            // The dynamic object's model-loaded hook forces its model's projected batches by
            // attribute.
            if super::spell_fx::spell_forces_projection(Some(&*spells), spell_id) {
                commands
                    .entity(child)
                    .insert(benilla_world::model_render::ForcedProjection);
            }
            commands.entity(anchor).add_child(child);
        }
        // Visual B from the same kit, and the kit sound looped with or without it (`0x705059`).
        if let Some(kit) = visuals.0.kit(stages.persistent_area_kit) {
            if let Some(proc) = kit.char_procs().find(|p| p.ty == PROC_TYPE_SHARD_EMITTER) {
                let density = benilla_formats::shard_density(proc.params[0]);
                let path = visuals.0.area_model(density).to_string();
                ensure_model(&mut fx, &asset_server, &path);
                // Made in the object's own create, it links right after the object (`0x70532d`).
                let order = match order {
                    Some(&own) if !landed => super::emitter_link(own),
                    _ => links.head(),
                };
                spawn_shard_emitter(
                    &mut commands,
                    ShardEmitter {
                        anchor,
                        path,
                        radius: store.0.dynamicobject_radius().unwrap_or(0.0),
                        rate: proc.params[1] * level_scale,
                        accum: 0.0,
                        rng: 0x9e3779b97f4a7c15 ^ anchor.to_bits(),
                    },
                    at.translation(),
                    order,
                );
            }
            if let Some(kit_sound) = kit.sound {
                sounds.write(SpellKitSound::Play {
                    entity: anchor,
                    kit_sound,
                    spell_id,
                    kit_id: kit.id,
                    hold: Some(LoopHold::Area),
                });
            }
        }
        debug!(
            "dest_fx: dynobj armed — spell {spell_id}, kit={} model={:?} radius {:?}",
            stages.persistent_area_kit,
            visuals.0.persistent_area_model(stages).map(|(id, _)| id),
            store.0.dynamicobject_radius(),
        );
    }
}

/// Spawn the GO dest one-shots at once, never waiting on the DynamicObject create that follows.
pub(super) fn spawn_ground_bursts(
    mut commands: Commands,
    mut bursts: MessageReader<GroundBurst>,
    fx: Option<ResMut<SpellFx>>,
    asset_server: Res<AssetServer>,
) {
    let Some(mut fx) = fx else { return };
    for burst in bursts.read() {
        spawn_burst(&mut commands, &mut fx, &asset_server, burst);
    }
}

/// An effect a unit's key handler plays at a point, placed and given its model in that same step
/// ([`spawn_key_bursts`], [`attach_key_bursts`]).
#[derive(Message, Clone)]
pub(crate) struct KeyBurst(pub(crate) GroundBurst);

/// The point effects the units' key handlers made this frame.
#[derive(Resource, Default)]
pub(super) struct KeyPoints(EntityHashSet);

/// The key handlers' point effects, in the keys' order.
pub(super) fn spawn_key_bursts(
    mut commands: Commands,
    mut bursts: MessageReader<KeyBurst>,
    fx: Option<ResMut<SpellFx>>,
    asset_server: Res<AssetServer>,
    mut born: ResMut<KeyPoints>,
) {
    born.0.clear();
    let Some(mut fx) = fx else { return };
    for burst in bursts.read() {
        let made = spawn_burst(&mut commands, &mut fx, &asset_server, &burst.0);
        born.0.insert(made);
    }
}

fn spawn_burst(
    commands: &mut Commands,
    fx: &mut SpellFx,
    asset_server: &AssetServer,
    burst: &GroundBurst,
) -> Entity {
    ensure_model(fx, asset_server, &burst.path);
    // Deviation: the reference turns a row's offset by the caster's facing (`0x6f8c31`); a
    // point play carries no facing, so it lands unturned.
    let (shift, turn) = burst.attach.as_ref().map_or(
        (Vec3::ZERO, Quat::IDENTITY),
        super::spell_fx::model_attach_local,
    );
    let mut ground = GroundFx::new(burst.path.clone(), burst.looping);
    ground.owner = burst.owner;
    ground.spell_id = burst.spell_id;
    ground.kit_id = burst.kit_id;
    ground.decays = !burst.looping;
    let at = Transform::from_translation(burst.pos + shift)
        .with_rotation(burst.turn * turn)
        .with_scale(Vec3::splat(burst.scale));
    let mut e = commands.spawn((ground, at, GlobalTransform::from(at), Visibility::default()));
    if let Some(ride) = burst.ride {
        e.insert(crate::game_world::transport::DeckEffect { ride, shift });
    }
    if let Some(kit_sound) = burst.voice {
        e.insert(BurstVoice {
            kit_sound,
            at: burst.pos,
        });
    }
    e.id()
}

/// A living object, neither an emitter nor one of its shards: its disable stops its emitter
/// (`0x704963`), ahead of its model's fade-out.
type AreaAnchor = (
    Without<ShardEmitter>,
    Without<Shard>,
    Without<benilla_world::model_fade::DespawnFade>,
);

/// Emit `rate` shards per second (`0x7fc220`): a random direction at a uniform fraction of the
/// radius, so they crowd the centre, set on the ground and started up to 510 ms late. On a transport
/// the shards stand in its deck's frame (`0x7f9dc0`, `0x7fa1b0`, `0x7fc488`-`0x7fc499`), which
/// carries their places alone: their models keep the world's axes (`0x7fb3e5`, `0x7fb405`-
/// `0x7fb46e`). An emitter whose object is gone (`0x7f9ee0`) emits no more and goes with its last
/// shard (`0x7fc563`-`0x7fc581`).
pub(super) fn tick_shard_emitters(
    mut commands: Commands,
    time: Res<Time>,
    mut emitters: Query<
        (Entity, &mut ShardEmitter, &mut Transform, Option<&Children>),
        Without<Shard>,
    >,
    mut stood: Query<&mut Transform, With<Shard>>,
    // The object's place of this frame, as its step left it: it is a map entity of its own.
    anchors: Query<
        (
            &Transform,
            Option<&crate::game_world::transport::DeckPassenger>,
        ),
        AreaAnchor,
    >,
    ground: benilla_world::surface::TerrainHeight,
) {
    let now = time.elapsed_secs();
    for (entity, mut em, mut place, shards) in &mut emitters {
        let Ok((anchor, riding)) = anchors.get(em.anchor) else {
            if shards.is_none_or(|s| s.is_empty()) {
                commands.entity(entity).despawn();
            }
            continue;
        };
        let center = anchor.translation;
        if place.translation != center {
            place.translation = center;
        }
        let deck = riding.map_or(Quat::IDENTITY, |ride| {
            anchor.rotation * ride.local_rotation.inverse()
        });
        if place.rotation != deck {
            place.rotation = deck;
            for &shard in shards.into_iter().flatten() {
                if let Ok(mut shard) = stood.get_mut(shard) {
                    shard.rotation = deck.inverse();
                }
            }
        }
        em.accum += em.rate * time.delta_secs().min(SHARD_STEP_CAP);
        if em.accum < 1.0 {
            continue;
        }
        let height = |p: Vec3| ground.at(p);
        // Deviation: the reference rays the world up then down (`0x7fc3d8`, `0x7fc46c`); the
        // heightfield alone is cheap, so only an emitter standing on the terrain follows it.
        let on_terrain = height(center).is_some_and(|h| (h - center.y).abs() < 0.5);
        while em.accum >= 1.0 {
            em.accum -= 1.0;
            let mut next = || {
                em.rng ^= em.rng >> 12;
                em.rng ^= em.rng << 25;
                em.rng ^= em.rng >> 27;
                (em.rng.wrapping_mul(0x2545F4914F6CDD1D) >> 40) as f32 / (1u64 << 24) as f32
            };
            let (scale, angle, delay) = (next(), next() * std::f32::consts::TAU, next());
            let r = em.radius * scale;
            let mut at = center + Vec3::new(r * angle.cos(), 0.0, r * angle.sin());
            // Off terrain a flat disc; a probe miss takes the centre itself (`0x7fc4a3`).
            if on_terrain {
                match height(at).filter(|h| (h - center.y).abs() <= SHARD_PROBE_RISE) {
                    Some(h) => at.y = h,
                    None => at = center,
                }
            }
            let mut fx = GroundFx::new(em.path.clone(), false);
            fx.starts = now + 2.0 * (delay * SHARD_DELAY_MAX_MS).trunc() / 1000.0;
            commands.spawn((
                fx,
                Shard,
                Transform::from_translation(deck.inverse() * (at - center))
                    .with_rotation(deck.inverse()),
                GlobalTransform::from_translation(at),
                Visibility::default(),
                ChildOf(entity),
            ));
        }
    }
}

/// One instance the attach walks: a shard and an area model hang on what made them.
type PointModel = (
    Entity,
    &'static mut GroundFx,
    Option<&'static mut benilla_world::rig_anim::AnimPlayer>,
    (Has<Shard>, Has<AreaModel>),
    Option<&'static ChildOf>,
    Option<&'static RadiusFit>,
);

/// What gives a point effect its model and ends it.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct PointFx<'w, 's> {
    commands: Commands<'w, 's>,
    spells: Option<Res<'w, crate::windows::action::Spells>>,
    time: Res<'w, Time>,
    anim_clock: Option<Res<'w, benilla_world::rig_anim::AnimClock>>,
    instances: Query<'w, 's, PointModel>,
    emitters: Query<'w, 's, &'static mut benilla_world::particles::ParticleEmitter>,
    orders: Query<'w, 's, &'static MapLinkOrder>,
    links: ResMut<'w, MapLinks>,
    fx: Option<ResMut<'w, SpellFx>>,
    asset_server: Res<'w, AssetServer>,
    wow_materials: ResMut<'w, Assets<benilla_assets::materials::WowModelMaterial>>,
    tint_reg: ResMut<'w, super::spell_fx::FxTintAnims>,
    uv_reg: ResMut<'w, benilla_world::doodad_anim::UvAnimMaterials>,
    anim_table: ResMut<'w, benilla_world::mat_anim_table::MatAnimTable>,
    ibps: Res<'w, Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>,
    palettes: ResMut<'w, benilla_world::rig_palette::RigPalettes>,
}

/// Attach each pending instance's parts once its M2 builds and its start has come, start the
/// one-shot clocks, arm the loops and despawn expired one-shots (`0x6f8970`).
pub(super) fn attach_ground_fx_models(
    mut list_clears: MessageReader<crate::units::creature_anim::UnitEffectClear>,
    points: PointFx,
) {
    let cleared: Vec<_> = list_clears.read().copied().collect();
    tend_points(points, &cleared, None);
}

/// The models at the points of the units' key handlers, in the walk that fired the keys: each
/// starts on the walk's clock, and the animate that follows (`0x79ac13`) poses it.
pub(super) fn attach_key_bursts(points: PointFx, born: Res<KeyPoints>) {
    tend_points(points, &[], Some(&born));
}

/// [`attach_ground_fx_models`] over every point, or over those `born` in the scene's key walk alone.
fn tend_points(
    points: PointFx,
    cleared: &[crate::units::creature_anim::UnitEffectClear],
    born: Option<&KeyPoints>,
) {
    let PointFx {
        mut commands,
        spells,
        time,
        anim_clock,
        mut instances,
        mut emitters,
        orders,
        mut links,
        fx,
        asset_server,
        mut wow_materials,
        mut tint_reg,
        mut uv_reg,
        mut anim_table,
        ibps,
        mut palettes,
    } = points;
    let Some(mut fx) = fx else { return };
    let arm_clock = match born {
        Some(_) => key_clock(&time, anim_clock.as_deref()),
        None => update_clock(&time, None),
    };
    let now = time.elapsed_secs();
    for (entity, mut inst, mut player_at_end, (shard, area), parent, fit) in &mut instances {
        if born.is_some_and(|b| !b.0.contains(&entity)) {
            continue;
        }
        let end = inst.owner.and_then(|(o, spell_id)| {
            let ends = |mode: EffectListClear| {
                cleared.iter().any(|c| c.entity == o && c.mode == mode)
                    && mode.ends(spells.as_deref(), spell_id)
            };
            // A death moves it off the unit's list, out of reach of a release in the same frame
            // (`0x6f87c9`).
            if ends(EffectListClear::Death) {
                return Some(EffectListClear::Death);
            }
            // The unit's destructor releases its list as its disable does (`0x744bae`).
            (commands.get_entity(o).is_err() || ends(EffectListClear::Release))
                .then_some(EffectListClear::Release)
        });
        match end {
            Some(EffectListClear::Death) => {
                end_root(&mut commands, &mut emitters, entity);
                continue;
            }
            Some(EffectListClear::Release) => {
                release_root(&mut commands, &mut emitters, entity);
                continue;
            }
            None => {}
        }
        if !inst.spawned {
            if now < inst.starts {
                continue;
            }
            ensure_model(&mut fx, &asset_server, &inst.path);
            let Some(dm) = fx.models.get(&inst.path) else {
                continue; // unreachable: just inserted
            };
            // An area's completion callback plays `Hold` if the model has it, else `Stand`
            // (`0x704a00`); the bit it tests is `Hold`'s, set as the model loads (`0x704db4`-
            // `0x704dca`). No stock model has a `Birth` and no `Hold`.
            let stage = area.then(|| {
                let hold = dm.animations.as_ref().and_then(|a| a.find(ANIM_HOLD));
                hold.map_or(FxStage::Relive, |_| FxStage::State)
            });
            if !attach_effect_visuals(
                &mut commands,
                entity,
                dm,
                now,
                // A dest-anchored model's flat quads are ground decals; a marker's draw as geometry.
                inst.ground_anchor,
                // Chained to nothing: its trail goes with it and its pool finishes in place.
                super::spell_fx::EffectHost {
                    full_rate: keeps_full_rate(spells.as_deref(), inst.spell_id),
                    shadowless: shard,
                    arm_clock: Some(arm_clock),
                    ..default()
                },
                // Not a kit effect on a unit: its own span clock, the plain single-clip arm.
                stage,
                &mut FxMaterials {
                    store: &mut wow_materials,
                    tint: &mut tint_reg,
                    uv: &mut uv_reg,
                    table: &mut anim_table,
                },
                &ibps,
                &mut palettes,
                area.then_some(ANIM_BIRTH),
            ) {
                continue; // model still building
            }
            inst.spawned = true;
            if let Some(&fit) = fit {
                // Queued: a `Transform` query here would be ordered against the world plants.
                let factor = fit.scale(dm.sphere_radius_local);
                commands
                    .entity(entity)
                    .entry::<Transform>()
                    .and_modify(move |mut place| place.scale *= factor);
                commands.entity(entity).remove::<RadiusFit>();
            }
            // An area's lifecycle re-arms its sequences.
            inst.loop_armed = area;
            if area {
                // The object's own map entity: linked at its create, into every room its box
                // reaches (`0x2000`), from its collision box's centre (`0x7438e0`).
                let order = parent.and_then(|p| orders.get(p.parent()).ok());
                commands.entity(entity).insert((
                    super::map_model(dm, ModelReach::Near, dm.link_center_local, true),
                    order.copied().unwrap_or_default(),
                ));
            } else if !shard {
                commands
                    .entity(entity)
                    .insert((super::effect_map_model(dm), links.tail()));
            }
            if !inst.looping {
                // One pass of the first sequence, as `spell_fx`'s span clock times a kit.
                let span = dm.first_seq_span.unwrap_or(super::spell_fx::FALLBACK_SPAN);
                inst.expires = Some(now + span);
            }
            continue; // the AnimPlayer lands next frame
        }
        // A held model that is no DynamicObject's repeats its first clip.
        if inst.looping && !inst.loop_armed {
            if let Some(player) = player_at_end.as_deref_mut() {
                if let Some(state) = player.bone_mut(0) {
                    state.current.looping = true;
                }
                inst.loop_armed = true;
            }
        }
        if let Some(expires) = inst.expires {
            if now >= expires {
                // A held DynamicObject's `Decay` ends it (`0x704a40`).
                if let (true, Some(object)) = (area, parent) {
                    inst.expires = None;
                    commands
                        .entity(object.parent())
                        .queue_silenced(crate::net::tear_down);
                    continue;
                }
                // The pass's completion (`0x744870`): the model's `Decay`, once, then the end.
                let clock = benilla_world::rig_anim::AnimClock::at(
                    (f64::from(now) * 1000.0).round() as i64,
                );
                let decay = std::mem::take(&mut inst.decays)
                    .then(|| {
                        let dm = fx.models.get(&inst.path)?;
                        burst_decay(
                            dm.animations.as_ref()?,
                            player_at_end.as_deref_mut()?,
                            &clock,
                        )
                    })
                    .flatten();
                match decay {
                    Some(span) => inst.expires = Some(now + span),
                    None => end_root(&mut commands, &mut emitters, entity),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cast_is_in_transit_only_under_its_own_three_keys() {
        let list = SpellsInTransit(vec![InTransit {
            caster: 7,
            spell_id: 133,
            server_time: 900,
            arrives: 1.0,
        }]);
        assert!(list.holds(7, 133, 900));
        assert!(!list.holds(8, 133, 900));
        assert!(!list.holds(7, 116, 900));
        assert!(!list.holds(7, 133, 901));
    }

    /// A DynamicObject's kit sound is its area's loop (`0x705059`).
    #[test]
    fn a_dynamic_objects_sound_is_an_area_loop() {
        use benilla_formats::{SpellDisplay, SpellVisualCatalog, VisualKit, VisualStages};
        use benilla_protocol::field::FIELD_DYNAMICOBJECT_SPELLID;
        const SPELL: u32 = 10;
        const VISUAL: u32 = 1;
        const KIT: u32 = 5;
        const SOUND: u32 = 7;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_resource::<SpellFx>()
            .init_resource::<SpellsInTransit>()
            .init_resource::<MapLinks>()
            .add_message::<SpellKitSound>()
            .add_systems(Update, arm_ground_effects);
        let stages = VisualStages {
            persistent_area_kit: KIT,
            ..Default::default()
        };
        let kit = VisualKit {
            id: KIT,
            sound: Some(SOUND),
            ..Default::default()
        };
        app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
            [(VISUAL, stages)].into(),
            [(KIT, kit)].into(),
        )));
        let display = SpellDisplay {
            visual: VISUAL,
            ..Default::default()
        };
        app.insert_resource(crate::windows::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays([(SPELL, display)].into()),
            ..crate::windows::action::Spells::empty_for_tests()
        });
        let net = NetEntity {
            kind: EntityKind::DynamicObject,
            display_id: None,
            scale: 1.0,
        };
        let fields =
            benilla_protocol::ObjectFields::from_pairs(&[(FIELD_DYNAMICOBJECT_SPELLID, SPELL)]);
        // Placed, as its create places it.
        let at = Transform::from_xyz(3.0, 1.0, 2.0);
        let object = app.world_mut().spawn((net, at, ObjectStore(fields))).id();
        app.update();
        let mut sent = app.world_mut().resource_mut::<Messages<SpellKitSound>>();
        let sent: Vec<_> = sent.drain().collect();
        assert!(
            matches!(
                sent[..],
                [SpellKitSound::Play { entity, kit_sound: SOUND, hold: Some(LoopHold::Area), .. }]
                    if entity == object
            ),
            "{sent:?}"
        );
    }

    /// A unit's travelling GO is noted, a GameObject's never (`0x80e780`).
    #[test]
    fn only_a_unit_casters_go_is_in_transit() {
        const SPELL: u32 = 133;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<SpellsInTransit>()
            .add_message::<SpellGoTargets>()
            .add_systems(Update, record_spells_in_transit);
        app.insert_resource(crate::windows::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(std::collections::HashMap::from(
                [(
                    SPELL,
                    benilla_formats::SpellDisplay {
                        speed: 20.0,
                        ..Default::default()
                    },
                )],
            )),
            ..crate::windows::action::Spells::empty_for_tests()
        });
        let mut caster = |mask: u32| {
            app.world_mut()
                .spawn((
                    GlobalTransform::default(),
                    ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                        benilla_protocol::field::FIELD_OBJECT_TYPE,
                        mask,
                    )])),
                ))
                .id()
        };
        let (unit, trap) = (caster(0x9), caster(0x21));
        for (guid, caster) in [(1u64, unit), (2, trap)] {
            app.world_mut().write_message(SpellGoTargets {
                caster,
                spell_id: SPELL,
                hits: Vec::new(),
                misses: Vec::new(),
                list: Vec::new(),
                target_mask: 0x40,
                src: None,
                src_deck: None,
                dest: Some(Vec3::new(40.0, 0.0, 0.0)),
                dest_deck: None,
                points: Vec::new(),
                ammo: None,
                seq: 1,
                trajectory: None,
                reflected: 0,
                reflects: Vec::new(),
                caster_guid: guid,
                server_time: 900,
            });
        }
        app.update();
        let list = app.world().resource::<SpellsInTransit>();
        assert!(list.holds(1, SPELL, 900), "the unit's");
        assert!(!list.holds(2, SPELL, 900), "not the GameObject's");
    }

    /// A point play held by a unit, looping or one-pass, stays while the unit stands and goes with
    /// it (`0x744ac0`); one that no unit holds outlasts them.
    #[test]
    fn a_held_point_play_lives_until_its_unit_is_gone() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<Mesh>()
            .init_asset::<benilla_assets::M2Model>()
            .init_asset::<benilla_assets::materials::WowModelMaterial>()
            .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
            .init_resource::<SpellFx>()
            .init_resource::<super::super::spell_fx::FxTintAnims>()
            .init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
            .init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
            .init_resource::<benilla_world::rig_palette::RigPalettes>()
            .init_resource::<MapLinks>()
            .add_message::<GroundBurst>()
            .add_message::<crate::units::creature_anim::UnitEffectClear>()
            .add_systems(
                Update,
                (spawn_ground_bursts, attach_ground_fx_models).chain(),
            );
        let caster = app.world_mut().spawn_empty().id();
        let burst = |owner, looping| GroundBurst {
            path: "Spells\\Base.m2".to_string(),
            pos: Vec3::new(24.0, 0.0, 0.0),
            attach: None,
            scale: 1.0,
            turn: Quat::IDENTITY,
            owner,
            spell_id: 0,
            kit_id: 0,
            looping,
            ride: None,
            voice: None,
        };
        let held = Some((caster, 0));
        for (owner, looping) in [(held, true), (held, false), (None, false)] {
            app.world_mut().write_message(burst(owner, looping));
        }
        app.update();
        let live = |app: &mut App| -> Vec<(bool, Option<(Entity, u32)>)> {
            let mut q = app.world_mut().query::<&GroundFx>();
            q.iter(app.world()).map(|g| (g.looping, g.owner)).collect()
        };
        let mut now = live(&mut app);
        now.sort_by_key(|(looping, owner)| (*looping, owner.is_some()));
        assert_eq!(now, vec![(false, None), (false, held), (true, held)]);
        app.update();
        assert_eq!(live(&mut app).len(), 3, "held while the caster stands");
        app.world_mut().despawn(caster);
        app.update();
        assert_eq!(live(&mut app), vec![(false, None)], "gone with the caster");
    }

    /// A kit model at a point keeps its full rate where its spell has a missile row, whether a
    /// unit holds it (`0x745312`-`0x74531b`) or the cast has no caster (`0x802374`-`0x80237b`).
    #[test]
    fn a_missile_spells_point_models_keep_their_full_rate() {
        const PATH: &str = "Spells\\Emitter.mdx";
        let marks = |spell_id: u32, held: bool| {
            let mut app = App::new();
            app.add_plugins((MinimalPlugins, AssetPlugin::default()))
                .init_asset::<Image>()
                .init_asset::<Mesh>()
                .init_asset::<benilla_assets::M2Model>()
                .init_asset::<benilla_assets::materials::WowModelMaterial>()
                .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
                .init_resource::<SpellFx>()
                .init_resource::<super::super::spell_fx::FxTintAnims>()
                .init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
                .init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
                .init_resource::<benilla_world::rig_palette::RigPalettes>()
                .init_resource::<MapLinks>()
                .add_message::<GroundBurst>()
                .add_message::<crate::units::creature_anim::UnitEffectClear>()
                .add_systems(
                    Update,
                    (spawn_ground_bursts, attach_ground_fx_models).chain(),
                );
            let spells = [(47801, 8), (133, 0)].map(|(id, missile)| {
                let spell = benilla_formats::SpellDisplay {
                    missile,
                    ..Default::default()
                };
                (id, spell)
            });
            app.insert_resource(crate::windows::action::Spells {
                catalog: benilla_formats::SpellCatalog::from_displays(spells.into()),
                ..crate::windows::action::Spells::empty_for_tests()
            });
            let mut dm = crate::units::entities::empty_shell();
            dm.parts = Some(Vec::new());
            dm.emitters = vec![super::super::spell_fx::plain_effects().0];
            app.world_mut()
                .resource_mut::<SpellFx>()
                .models
                .insert(PATH.into(), dm);
            let holder = app.world_mut().spawn_empty().id();
            app.world_mut().write_message(GroundBurst {
                path: PATH.to_string(),
                pos: Vec3::ZERO,
                attach: None,
                scale: 1.0,
                turn: Quat::IDENTITY,
                owner: held.then_some((holder, spell_id)),
                spell_id,
                kit_id: 1,
                looping: true,
                ride: None,
                voice: None,
            });
            app.update();
            app.update();
            let mut q = app.world_mut().query_filtered::<
                Has<benilla_world::particles::FullEmissionRate>,
                With<benilla_world::particles::ParticleEmitter>,
            >();
            q.iter(app.world()).collect::<Vec<bool>>()
        };
        for held in [true, false] {
            assert_eq!(marks(47801, held), [true], "held {held}");
            assert_eq!(marks(133, held), [false], "no missile row, held {held}");
        }
    }

    /// A held point play is in its unit's effect list: a death ends it unless its spell persists
    /// through death, a release ends it whatever its spell (`0x744ac0`).
    #[test]
    fn a_held_point_play_goes_with_its_units_effect_list() {
        use crate::units::creature_anim::{EffectListClear, UnitEffectClear};
        const SOULSTONE: u32 = 20707;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<Mesh>()
            .init_asset::<benilla_assets::M2Model>()
            .init_asset::<benilla_assets::materials::WowModelMaterial>()
            .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
            .init_resource::<SpellFx>()
            .init_resource::<super::super::spell_fx::FxTintAnims>()
            .init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
            .init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
            .init_resource::<benilla_world::rig_palette::RigPalettes>()
            .init_resource::<MapLinks>()
            .insert_resource(EffectListClear::death_persistent_for_tests(SOULSTONE))
            .add_message::<GroundBurst>()
            .add_message::<UnitEffectClear>()
            .add_systems(
                Update,
                (spawn_ground_bursts, attach_ground_fx_models).chain(),
            );
        let caster = app.world_mut().spawn_empty().id();
        for spell_id in [133, SOULSTONE] {
            app.world_mut().write_message(GroundBurst {
                path: "Spells\\Base.m2".to_string(),
                pos: Vec3::ZERO,
                attach: None,
                scale: 1.0,
                turn: Quat::IDENTITY,
                owner: Some((caster, spell_id)),
                spell_id: 0,
                kit_id: 0,
                looping: true,
                ride: None,
                voice: None,
            });
        }
        app.update();
        let held = |app: &mut App| -> Vec<u32> {
            let mut q = app.world_mut().query::<&GroundFx>();
            let mut v: Vec<u32> = q
                .iter(app.world())
                .filter_map(|g| g.owner.map(|(_, s)| s))
                .collect();
            v.sort();
            v
        };
        assert_eq!(held(&mut app), vec![133, SOULSTONE]);
        for (mode, left) in [
            (EffectListClear::Death, vec![SOULSTONE]),
            (EffectListClear::Release, vec![]),
        ] {
            app.world_mut().write_message(UnitEffectClear {
                entity: caster,
                mode,
            });
            app.update();
            assert_eq!(held(&mut app), left, "{mode:?}");
        }
    }

    /// A unit that dies and goes in one frame leaves its point models' particles to drain, as the
    /// death took the models off its list first (`0x6f87c9`); a death-persistent spell's stay on it
    /// and are freed (`0x744b54`, `0x744bae`).
    #[test]
    fn a_release_does_not_reach_a_point_model_that_the_death_ended() {
        use crate::units::creature_anim::UnitEffectClear;
        const SOULSTONE: u32 = 20707;
        // `None`: the unit's entity is gone in the frame of its death.
        let mut cases: Vec<(Vec<Vec<Option<EffectListClear>>>, bool)> =
            EffectListClear::death_and_release_for_tests()
                .into_iter()
                .map(|(frames, drains)| {
                    let frames = frames.into_iter();
                    let frames = frames.map(|f| f.into_iter().map(Some).collect());
                    (frames.collect(), drains)
                })
                .collect();
        cases.push((vec![vec![Some(EffectListClear::Death), None]], true));
        cases.push((vec![vec![None]], false));
        for (frames, drains) in cases {
            for (spell_id, drains) in [(133, drains), (SOULSTONE, false)] {
                let mut app = App::new();
                app.add_plugins((MinimalPlugins, AssetPlugin::default()))
                    .init_asset::<Image>()
                    .init_asset::<Mesh>()
                    .init_asset::<benilla_assets::M2Model>()
                    .init_asset::<benilla_assets::materials::WowModelMaterial>()
                    .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
                    .init_resource::<SpellFx>()
                    .init_resource::<super::super::spell_fx::FxTintAnims>()
                    .init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
                    .init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
                    .init_resource::<benilla_world::rig_palette::RigPalettes>()
                    .init_resource::<MapLinks>()
                    .insert_resource(EffectListClear::death_persistent_for_tests(SOULSTONE))
                    .add_message::<UnitEffectClear>()
                    .add_systems(Update, attach_ground_fx_models);
                let unit = app.world_mut().spawn_empty().id();
                let mut ground = GroundFx::new("Spells\\Base.m2".to_string(), true);
                ground.owner = Some((unit, spell_id));
                let root = app.world_mut().spawn(ground).id();
                let emitter = super::super::spell_fx::emitter_for_tests(
                    app.world_mut(),
                    root,
                    benilla_world::particles::OwnerLoss::Drain,
                );
                for frame in &frames {
                    for clear in frame {
                        match *clear {
                            Some(mode) => {
                                app.world_mut()
                                    .write_message(UnitEffectClear { entity: unit, mode });
                            }
                            None => {
                                app.world_mut().despawn(unit);
                            }
                        }
                    }
                    app.update();
                }
                let case = format!("{frames:?}, spell {spell_id}");
                assert!(app.world().get_entity(root).is_err(), "it ends: {case}");
                let emitter = app
                    .world()
                    .get::<benilla_world::particles::ParticleEmitter>(emitter)
                    .expect("no simulation runs");
                assert_eq!(emitter.drains_on_owner_loss(), drains, "{case}");
            }
        }
    }

    /// The quarter seconds a targeting kit's model lasts from its spell's clear, a second clear coming `again` steps on.
    fn cleared_after(clips: Option<&[benilla_assets::AnimClip]>, again: Option<u32>) -> u32 {
        use crate::units::creature_anim::{FxClass, SpellKitFx, UnitEffectClear};
        const PATH: &str = "Spells\\Base.m2";
        const SPELL: u32 = 133;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                std::time::Duration::from_millis(250),
            ))
            .init_asset::<Image>()
            .init_asset::<Mesh>()
            .init_asset::<benilla_assets::M2Model>()
            .init_asset::<benilla_assets::materials::WowModelMaterial>()
            .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
            .init_resource::<SpellFx>()
            .init_resource::<super::super::spell_fx::FxTintAnims>()
            .init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
            .init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
            .init_resource::<benilla_world::rig_palette::RigPalettes>()
            .init_resource::<MapLinks>()
            .add_message::<SpellKitFx>()
            .add_message::<KitEffectClear>()
            .add_message::<UnitEffectClear>()
            .add_systems(
                Update,
                (
                    super::super::spell_fx::resolve_spell_fx,
                    attach_ground_fx_models,
                )
                    .chain(),
            );
        if let Some(clips) = clips {
            app.world_mut().resource_mut::<SpellFx>().models.insert(
                PATH.to_string(),
                super::super::display::DisplayModel {
                    first_seq_span: Some(1.0),
                    animations: Some(super::super::spell_fx::lifecycle_tests::test_anims(clips)),
                    ..super::super::display::empty_display()
                },
            );
        }
        let caster = app.world_mut().spawn_empty().id();
        let hold = PointHold {
            owner: (caster, SPELL),
            kit_id: 9,
            fade: 0,
            voice: None,
        };
        let commands = &mut app.world_mut().commands();
        let root = spawn_held_point_fx(commands, PATH, Vec3::ZERO, None, None, 1.0, hold);
        app.update();
        app.world_mut()
            .entity_mut(root)
            .insert(benilla_world::rig_anim::AnimPlayer::default());
        let clear = |app: &mut App, spell_id| {
            app.world_mut().write_message(SpellKitFx::Reap {
                entity: caster,
                spell_id,
                class: FxClass::AuraState,
            });
        };
        clear(&mut app, 5);
        for _ in 0..12 {
            app.update();
        }
        assert!(
            app.world().get_entity(root).is_ok(),
            "another spell's clear"
        );
        for step in 0..40 {
            if step == 0 || again == Some(step) {
                clear(&mut app, SPELL);
            }
            app.update();
            let Some(fx) = app.world().get::<GroundFx>(root) else {
                return step;
            };
            assert!(fx.decaying());
        }
        panic!("it never ends");
    }

    /// A clear plays a targeting model's `Decay` out, from the start at a second one, and ends it at once without one (`0x743250`).
    #[test]
    fn a_spells_clear_ends_its_point_models_through_their_decay() {
        use super::super::spell_fx::lifecycle_tests::clip;
        let decays = [clip(0, 0, true), clip(159, 1, false)];
        assert_eq!(cleared_after(Some(&decays), None), 4);
        assert_eq!(cleared_after(Some(&decays), Some(2)), 6);
        assert_eq!(cleared_after(Some(&decays[..1]), None), 0);
        assert_eq!(cleared_after(None, None), 0);
    }

    /// The steps of 1/4 s that a burst lasts whose model has `clips` and a one-second pass, its unit
    /// gone (`None`) or its list cleared after some of them; and whether its `Decay` played.
    fn pass_of(
        clips: &[benilla_assets::AnimClip],
        ends: Option<(u32, Option<EffectListClear>)>,
    ) -> (u32, bool) {
        use crate::units::creature_anim::UnitEffectClear;
        use bevy::time::TimeUpdateStrategy;
        const PATH: &str = "Spells\\Base.m2";
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .insert_resource(TimeUpdateStrategy::ManualDuration(
                std::time::Duration::from_millis(250),
            ))
            .init_asset::<Image>()
            .init_asset::<Mesh>()
            .init_asset::<benilla_assets::M2Model>()
            .init_asset::<benilla_assets::materials::WowModelMaterial>()
            .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
            .init_resource::<SpellFx>()
            .init_resource::<super::super::spell_fx::FxTintAnims>()
            .init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
            .init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
            .init_resource::<benilla_world::rig_palette::RigPalettes>()
            .init_resource::<MapLinks>()
            .add_message::<GroundBurst>()
            .add_message::<UnitEffectClear>()
            .add_systems(
                Update,
                (spawn_ground_bursts, attach_ground_fx_models).chain(),
            );
        app.world_mut().resource_mut::<SpellFx>().models.insert(
            PATH.to_string(),
            super::super::display::DisplayModel {
                first_seq_span: Some(1.0),
                animations: Some(super::super::spell_fx::lifecycle_tests::test_anims(clips)),
                ..super::super::display::empty_display()
            },
        );
        let unit = app.world_mut().spawn_empty().id();
        app.world_mut().write_message(GroundBurst {
            path: PATH.to_string(),
            pos: Vec3::ZERO,
            attach: None,
            scale: 1.0,
            turn: Quat::IDENTITY,
            owner: Some((unit, 0)),
            spell_id: 0,
            kit_id: 0,
            looping: false,
            ride: None,
            voice: None,
        });
        app.update();
        let root = app
            .world_mut()
            .query_filtered::<Entity, With<GroundFx>>()
            .single(app.world())
            .expect("the burst");
        app.world_mut()
            .entity_mut(root)
            .insert(benilla_world::rig_anim::AnimPlayer::default());
        let (mut steps, mut decayed) = (0, false);
        loop {
            match ends {
                Some((at, Some(mode))) if at == steps => {
                    app.world_mut()
                        .write_message(UnitEffectClear { entity: unit, mode });
                }
                Some((at, None)) if at == steps => {
                    app.world_mut().despawn(unit);
                }
                _ => {}
            }
            app.update();
            steps += 1;
            assert!(steps < 40, "it never ends");
            let Ok(e) = app.world().get_entity(root) else {
                return (steps, decayed);
            };
            decayed |= e
                .get::<benilla_world::rig_anim::AnimPlayer>()
                .is_some_and(|p| p.root().is_some_and(|s| s.current.clip.is_some()));
        }
    }

    /// What frees a one-pass effect (`0x744870`): the end of its pass without a `Decay`, else the
    /// end of one pass of `Decay`, whatever its loop flag (`0x743580`; the end of a pass is told
    /// of a looping sequence too, `0x832364`).
    #[test]
    fn a_burst_ends_with_its_pass_or_with_one_decay() {
        use super::super::spell_fx::lifecycle_tests::clip;
        const DECAY: u16 = 159;
        let plain = [clip(0, 0, false)];
        assert_eq!(pass_of(&plain, None), (4, false));
        for looping in [false, true] {
            let with = [clip(0, 0, false), clip(DECAY, 1, looping)];
            assert_eq!(pass_of(&with, None), (8, true), "looping {looping}");
        }
    }

    /// In its `Decay` an effect is still in its unit's list and ends with it (`0x744ac0`).
    #[test]
    fn a_decaying_burst_ends_with_its_unit() {
        use super::super::spell_fx::lifecycle_tests::clip;
        let with = [clip(0, 0, false), clip(159, 1, true)];
        for mode in [
            None,
            Some(EffectListClear::Release),
            Some(EffectListClear::Death),
        ] {
            assert_eq!(pass_of(&with, Some((5, mode))), (6, true), "{mode:?}");
        }
    }

    /// A kit clear ends the kit's models at a point as it does those on the unit: its unit's, of its
    /// spell and fade stamp where it names them (`0x744ca0`-`0x744cd0`). A
    /// step's have no kit, and a play of the same frame comes after it.
    #[test]
    fn a_kit_clear_ends_its_kits_models_at_a_point() {
        const KIT: u32 = 9;
        const SPELL: u32 = 5;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<benilla_assets::M2Model>()
            .init_resource::<SpellFx>()
            .add_message::<GroundBurst>()
            .add_message::<KitEffectClear>()
            .add_message::<crate::units::creature_anim::SpellKitFx>()
            .add_message::<crate::units::creature_anim::UnitEffectClear>()
            .add_systems(
                Update,
                (
                    super::super::spell_fx::resolve_spell_fx,
                    spawn_ground_bursts,
                )
                    .chain(),
            );
        let [unit, other] = [(); 2].map(|()| app.world_mut().spawn_empty().id());
        let burst = |owner, kit_id, looping| GroundBurst {
            path: "Spells\\Base.m2".to_string(),
            pos: Vec3::ZERO,
            attach: None,
            scale: 1.0,
            turn: Quat::IDENTITY,
            owner,
            spell_id: 0,
            kit_id,
            looping,
            ride: None,
            voice: None,
        };
        let clear = KitEffectClear {
            entity: unit,
            kit_id: KIT,
            spell_id: None,
            fade: None,
        };
        let own = Some((unit, SPELL));
        for (play, clear, ends) in [
            (burst(own, KIT, false), clear, true),
            (burst(own, KIT, true), clear, true),
            (burst(own, KIT + 1, false), clear, false),
            (burst(Some((other, SPELL)), KIT, false), clear, false),
            (burst(None, KIT, false), clear, false),
            (burst(Some((unit, 0)), 0, false), clear, false),
            (
                burst(Some((unit, 0)), 0, false),
                KitEffectClear { kit_id: 0, ..clear },
                false,
            ),
            (
                burst(own, KIT, false),
                KitEffectClear {
                    spell_id: Some(SPELL),
                    ..clear
                },
                true,
            ),
            (
                burst(own, KIT, false),
                KitEffectClear {
                    spell_id: Some(SPELL + 1),
                    ..clear
                },
                false,
            ),
            (
                burst(own, KIT, true),
                KitEffectClear {
                    fade: Some(1234),
                    ..clear
                },
                false,
            ),
        ] {
            let count = |app: &mut App| {
                let mut q = app.world_mut().query::<&GroundFx>();
                q.iter(app.world()).count()
            };
            let case = format!("{:?} {} {clear:?}", play.owner, play.kit_id);
            app.world_mut().write_message(play);
            app.world_mut().write_message(clear);
            app.update();
            assert_eq!(count(&mut app), 1, "played after the clear: {case}");
            app.world_mut().write_message(clear);
            app.update();
            assert_eq!(count(&mut app), usize::from(!ends), "{case}");
            let mut left = app.world_mut().query_filtered::<Entity, With<GroundFx>>();
            let left: Vec<_> = left.iter(app.world()).collect();
            for e in left {
                app.world_mut().despawn(e);
            }
        }
    }

    /// A held point model (a ground targeting kit's) on a transport spawns riding it.
    #[test]
    fn a_held_point_model_on_a_transport_spawns_riding_it() {
        let mut world = World::new();
        let (deck, caster) = (world.spawn_empty().id(), world.spawn_empty().id());
        let ride = crate::game_world::transport::DeckRide {
            deck,
            local: Vec3::X,
            source: caster,
        };
        let mut queue = bevy::ecs::world::CommandQueue::default();
        let mut commands = Commands::new(&mut queue, &world);
        let mut spawn = |ride| {
            let hold = PointHold {
                owner: (caster, 5),
                kit_id: 9,
                fade: 0,
                voice: None,
            };
            spawn_held_point_fx(&mut commands, "a.m2", Vec3::ONE, ride, None, 1.0, hold)
        };
        let riding = spawn(Some(ride));
        let plain = spawn(None);
        queue.apply(&mut world);
        let fx = world
            .get::<crate::game_world::transport::DeckEffect>(riding)
            .copied();
        assert_eq!(
            fx,
            Some(crate::game_world::transport::DeckEffect {
                ride,
                shift: Vec3::ZERO
            })
        );
        assert!(world
            .get::<crate::game_world::transport::DeckEffect>(plain)
            .is_none());
    }

    /// A burst on a transport spawns riding it, with its attach row's offset kept beside the
    /// point; one off any transport spawns with no ride.
    #[test]
    fn a_burst_on_a_transport_spawns_riding_it() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<benilla_assets::M2Model>()
            .init_resource::<SpellFx>()
            .add_message::<GroundBurst>()
            .add_message::<crate::units::creature_anim::UnitEffectClear>()
            .add_systems(Update, spawn_ground_bursts);
        let deck = app.world_mut().spawn_empty().id();
        let caster = app.world_mut().spawn_empty().id();
        let ride = crate::game_world::transport::DeckRide {
            deck,
            local: Vec3::new(1.0, 2.0, 3.0),
            source: caster,
        };
        let attach = benilla_formats::ModelAttach {
            offset: [0.0, 0.0, 2.0],
            ..Default::default()
        };
        for ride in [Some(ride), None] {
            app.world_mut().write_message(GroundBurst {
                path: "Spells\\Base.m2".to_string(),
                pos: Vec3::new(24.0, 0.0, 0.0),
                attach: Some(attach),
                scale: 1.0,
                turn: Quat::IDENTITY,
                owner: None,
                spell_id: 0,
                kit_id: 0,
                looping: false,
                ride,
                voice: None,
            });
        }
        app.update();
        let mut q = app
            .world_mut()
            .query::<(&GroundFx, Option<&crate::game_world::transport::DeckEffect>)>();
        let rides: Vec<_> = q.iter(app.world()).map(|(_, d)| d.copied()).collect();
        assert_eq!(rides.len(), 2);
        let (shift, _) = super::super::spell_fx::model_attach_local(&attach);
        assert!(
            rides.contains(&Some(crate::game_world::transport::DeckEffect {
                ride,
                shift
            }))
        );
        assert!(rides.contains(&None));
    }

    use super::super::map_model_tests as rig;
    use benilla_assets::coords::wow_to_bevy;

    fn emitter(anchor: Entity, radius: f32) -> ShardEmitter {
        ShardEmitter {
            anchor,
            path: "shard".into(),
            radius,
            rate: 0.0,
            accum: 0.0,
            rng: 1,
        }
    }

    /// The scene, a dynamic object's anchor and the emitter it made, at a WoW point, ticking.
    fn shard_app(at: [f32; 3]) -> (App, Entity, Entity) {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .add_message::<crate::units::creature_anim::UnitEffectClear>()
            .add_systems(
                Update,
                (tick_shard_emitters, attach_ground_fx_models).chain(),
            );
        rig::add_scene(&mut app);
        let at = wow_to_bevy(at);
        let anchor = app.world_mut().spawn(Transform::from_translation(at)).id();
        let order = app.world_mut().resource_mut::<MapLinks>().head();
        let made = spawn_shard_emitter(
            &mut app.world_mut().commands(),
            emitter(anchor, 2.0),
            at,
            order,
        );
        app.world_mut().flush();
        (app, anchor, made)
    }

    /// Emits `n` shards of a model with `keys`, one a frame, and returns them oldest first.
    fn emit(app: &mut App, emitter: Entity, n: usize, keys: &[[u8; 4]]) -> Vec<Entity> {
        app.world_mut()
            .resource_mut::<SpellFx>()
            .models
            .insert("shard".into(), rig::keyed_model(keys));
        for _ in 0..n {
            app.world_mut()
                .get_mut::<ShardEmitter>(emitter)
                .unwrap()
                .accum = 1.0;
            app.update();
        }
        let shards: Vec<Entity> = app
            .world()
            .get::<Children>(emitter)
            .map(|c| c.iter().collect())
            .unwrap_or_default();
        // Past every start delay, so each shard's model stands.
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(250),
        ));
        for _ in 0..4 {
            app.update();
        }
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::ZERO,
        ));
        app.update();
        let _ = rig::fired(app);
        app.world_mut()
            .resource_mut::<crate::units::scene_keys::KeyWalkState>()
            .reset_shard_keys();
        shards
    }

    /// `0x704963`: an object's disable stops its emitter while its model still fades out.
    #[test]
    fn a_fading_objects_emitter_makes_no_more_shards() {
        for fades in [false, true] {
            let (mut app, anchor, emitter) = shard_app([40.0, 0.0, 0.0]);
            if fades {
                app.world_mut()
                    .entity_mut(anchor)
                    .insert(benilla_world::model_fade::DespawnFade::default());
            }
            app.world_mut()
                .get_mut::<ShardEmitter>(emitter)
                .unwrap()
                .accum = 1.0;
            app.update();
            assert_eq!(app.world().get_entity(emitter).is_err(), fades);
        }
    }

    /// The emitter sets its shards animating in the order it made them (`0x7fb2d0`), so the newest
    /// is walked first, and of all the shards' keys only each fourth plays, if it is a sound
    /// (`0x7f9d80`).
    #[test]
    fn a_shard_emitter_plays_each_fourth_key_newest_shard_first() {
        let (mut app, _, emitter) = shard_app([40.0, 0.0, 0.0]);
        let shards = emit(&mut app, emitter, 5, &[*b"$SND"]);
        assert_eq!(shards.len(), 5);
        let keys = rig::cross_keys(&mut app, &shards);
        assert_eq!(keys, [(shards[1], *b"$SND", 1)], "the fourth of five");
        let keys = rig::cross_keys(&mut app, &shards);
        assert_eq!(
            keys,
            [(shards[2], *b"$SND", 1)],
            "the count runs on, so the eighth of ten"
        );
    }

    /// A shard whose model comes to stand under an emitter already walked fires its clip's first keys
    /// on that very frame: the walk's window is the scene's step, whatever it ran over before
    /// (`0x832288`-`0x83228d`).
    #[test]
    fn a_new_shards_first_keys_fire_on_the_frame_its_model_stands() {
        let (mut app, _, emitter) = shard_app([40.0, 0.0, 0.0]);
        emit(&mut app, emitter, 1, &[]);
        let mut model = rig::keyed_model(&[*b"$DSL", *b"$DSL", *b"$DSL", *b"$SND"]);
        let clip = &mut model.animations.as_mut().unwrap().clips[0];
        let mut keys = clip.events.to_vec();
        keys.iter_mut().for_each(|key| key.time = 0.0);
        clip.events = keys.into();
        let models = &mut app.world_mut().resource_mut::<SpellFx>().models;
        models.insert("shard".into(), model);
        let mut made = app.world_mut().get_mut::<ShardEmitter>(emitter).unwrap();
        made.accum = 1.0;
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(50),
        ));
        app.update();
        let shard = *app
            .world()
            .get::<Children>(emitter)
            .unwrap()
            .last()
            .unwrap();
        let mut waited = 0;
        while app
            .world()
            .get::<benilla_world::rig_anim::AnimPlayer>(shard)
            .is_none()
        {
            assert_eq!(rig::fired(&mut app), [], "no model yet");
            app.update();
            waited += 1;
        }
        assert!(
            waited > 0,
            "the emitter walked while the shard had no model"
        );
        assert_eq!(rig::fired(&mut app), [(shard, *b"$SND", 4)]);
        app.update();
        assert_eq!(rig::fired(&mut app), [], "once");
    }

    /// The count of the shards' keys (`0x7f9d83`) runs in the walk's order over every emitter's,
    /// the later made and so head-linked one's first, whatever order the culls judged them in.
    #[test]
    fn two_emitters_shards_are_counted_in_the_walks_order() {
        let (mut app, _, first) = shard_app([40.0, 0.0, 0.0]);
        let at = wow_to_bevy([40.0, 0.0, 0.0]);
        let anchor = app.world_mut().spawn(Transform::from_translation(at)).id();
        let order = app.world_mut().resource_mut::<MapLinks>().head();
        let second = spawn_shard_emitter(
            &mut app.world_mut().commands(),
            emitter(anchor, 2.0),
            at,
            order,
        );
        app.world_mut().flush();
        let one = emit(&mut app, first, 2, &[*b"$SND"]);
        let two = emit(&mut app, second, 3, &[*b"$SND"]);
        let judged: Vec<Entity> = app
            .world_mut()
            .query_filtered::<Entity, With<ShardEmitter>>()
            .iter(app.world())
            .collect();
        assert_eq!(judged, [first, second], "the walk's order reversed");
        let all = [one.clone(), two.clone()].concat();
        for fourth in [one[1], two[0]] {
            assert_eq!(
                rig::cross_keys(&mut app, &all),
                [(fourth, *b"$SND", 1)],
                "of {two:?} then {one:?}, each newest first"
            );
        }
    }

    /// The shadow gather skips an entity with no model (`0x7bba50`-`0x7bba55`), and a shard's
    /// model is no entity's, so neither casts, the emitter in view or left out within a map's
    /// reach. An effect placed by position is its entity's model and casts.
    #[test]
    fn shards_never_cast_and_a_placed_effect_does() {
        use bevy::light::NotShadowCaster;
        for (x, kept) in [(8.0, true), (-8.0, false)] {
            let (mut app, _, emitter) = shard_app([x, 0.0, 0.0]);
            app.insert_resource(benilla_world::ext_shadow::EntityCasts::new(
                benilla_world::ext_shadow::SHADOW_MODE_MAX,
                Vec3::NEG_Y,
                None,
            ));
            let mut model = rig::keyed_model(&[]);
            model.parts = Some(
                [false, true]
                    .map(super::super::attach::base_model_hide_tests::entity_part)
                    .to_vec(),
            );
            app.world_mut()
                .resource_mut::<SpellFx>()
                .models
                .insert("cast".into(), model);
            app.world_mut()
                .get_mut::<ShardEmitter>(emitter)
                .unwrap()
                .path = "cast".into();
            let shard = emit(&mut app, emitter, 1, &[])[0];
            let place = Transform::from_translation(wow_to_bevy([x, 0.0, 0.0]));
            let placed = app
                .world_mut()
                .spawn((GroundFx::new("cast".into(), true), place))
                .id();
            app.update();
            app.update();
            // The batches of a model: its own and its card, a world root that follows it.
            let mut parts = app.world_mut().query_filtered::<(
                Has<NotShadowCaster>,
                Option<&ChildOf>,
                Option<&benilla_world::billboard::BillboardCard>,
            ), With<benilla_world::model_render::ModelPart>>(
            );
            for (root, muted) in [(shard, true), (placed, false)] {
                let joints = |e: Entity| {
                    e == root
                        || app
                            .world()
                            .get::<ChildOf>(e)
                            .is_some_and(|c| c.parent() == root)
                };
                let of_root: Vec<bool> = parts
                    .iter(app.world())
                    .filter(|(_, parent, card)| {
                        let body = card.and_then(|c| c.follows());
                        body.or(parent.map(ChildOf::parent)).is_some_and(joints)
                    })
                    .map(|(muted, ..)| muted)
                    .collect();
                assert_eq!(of_root, [muted; 2], "at {x}");
            }
            let scene = |e: Entity| {
                let world = app.world();
                let cast = world.get::<benilla_world::scene_list::SceneCast>(e);
                (rig::scene_of(&app, e).1, cast.unwrap().0)
            };
            assert_eq!(scene(emitter), (kept, false), "at {x}");
            assert_eq!(scene(placed), (kept, true), "at {x}");
        }
    }

    /// The dynamic object, its emitter and a GameObject made after them stand in one bucket: the
    /// walk takes the map entity list from its head (`0x7c06c1`), so the later GameObject's key
    /// plays first, then the emitter's shard, then the object's own model.
    #[test]
    fn map_models_play_in_the_walks_order_among_objects() {
        let (mut app, _, _) = shard_app([400.0, 0.0, 0.0]);
        let place = Transform::from_translation(wow_to_bevy([40.0, 0.0, 0.0]));
        let net = |kind| NetEntity {
            kind,
            display_id: None,
            scale: 1.0,
        };
        let object = app
            .world_mut()
            .spawn((net(EntityKind::DynamicObject), place))
            .id();
        let keyed = rig::keyed_anims(&[*b"$SND"]);
        let mut player = benilla_world::rig_anim::AnimPlayer::default();
        player.arm_bone(
            0,
            0,
            &keyed.clips[0],
            benilla_world::rig_anim::ArmParams::default(),
            &benilla_world::rig_anim::AnimClock::at(0),
        );
        let chest = app
            .world_mut()
            .spawn((
                net(EntityKind::GameObject),
                place,
                crate::game_world::go_anim::GoAnim::seen_in(
                    crate::game_world::go_anim::GO_STATE_READY,
                ),
                keyed,
                player,
            ))
            .id();
        app.update();
        let own = *app.world().get::<MapLinkOrder>(object).unwrap();
        let emitter = spawn_shard_emitter(
            &mut app.world_mut().commands(),
            emitter(object, 2.0),
            place.translation,
            super::super::emitter_link(own),
        );
        app.world_mut().flush();
        app.world_mut().entity_mut(object).insert(place);
        let mut models = emit(&mut app, emitter, 4, &[*b"$SND"]);
        let first = models[0];
        let area = app
            .world_mut()
            .spawn((
                GroundFx::new("shard".into(), true),
                AreaModel,
                Transform::default(),
                ChildOf(object),
            ))
            .id();
        app.update();
        app.update();
        models.extend([area, chest]);
        let played: Vec<Entity> = rig::cross_keys(&mut app, &models)
            .into_iter()
            .map(|(entity, ..)| entity)
            .collect();
        assert_eq!(played, [chest, first, object]);
    }

    /// A fourth key that is no sound plays nothing (`0x7f9d94`).
    #[test]
    fn a_shards_fourth_key_plays_only_as_a_sound() {
        let (mut app, _, emitter) = shard_app([40.0, 0.0, 0.0]);
        let shards = emit(
            &mut app,
            emitter,
            1,
            &[*b"$SND", *b"$SND", *b"$SND", *b"$DSL"],
        );
        assert_eq!(rig::cross_keys(&mut app, &shards), []);
    }

    /// The emitter's own step is its shards' (`0x7fb375`): left out of view at any distance they
    /// animate and play their keys undrawn (`0x7934df`), and past the last bucket they stop. A
    /// stopped or despawned one leaves no place in its clip behind.
    #[test]
    fn shards_out_of_view_animate_undrawn_with_their_emitter() {
        for (at, linked, kept, played) in [
            ([40.0, 0.0, 0.0], true, true, 1),
            ([-300.0, 0.0, 0.0], true, false, 1),
            ([2500.0, 0.0, 0.0], false, false, 0),
        ] {
            let (mut app, anchor, emitter) = shard_app(at);
            let shards = emit(&mut app, emitter, 4, &[*b"$SND"]);
            let keys = rig::cross_keys(&mut app, &shards);
            assert_eq!(rig::scene_of(&app, emitter), (linked, kept), "{at:?}");
            let shard = app.world().get::<SceneAnimLinked>(shards[0]).unwrap();
            assert_eq!(shard.0, linked, "{at:?}");
            assert_eq!(keys.len(), played, "{at:?}");
            let kept = |app: &App| {
                let list = app
                    .world()
                    .resource::<crate::units::scene_keys::KeyWalkState>();
                [shards[0], shards[1]].map(|shard| list.remembers(shard))
            };
            assert_eq!(kept(&app), [linked; 2], "{at:?}");
            app.world_mut().despawn(shards[0]);
            app.update();
            assert_eq!(kept(&app), [false, linked], "{at:?}");
            let far = Transform::from_translation(wow_to_bevy([2500.0, 0.0, 0.0]));
            app.world_mut().entity_mut(anchor).insert(far);
            app.update();
            assert_eq!(kept(&app), [false; 2], "{at:?}");
        }
    }

    /// An emitter outlives its object while a shard stands, emitting nothing, and goes with the
    /// last one (`0x7fc563`-`0x7fc581`); it follows its object until then.
    #[test]
    fn a_shard_emitter_runs_out_after_its_object() {
        let (mut app, anchor, emitter) = shard_app([40.0, 0.0, 0.0]);
        let moved = wow_to_bevy([42.0, 0.0, 0.0]);
        app.world_mut()
            .entity_mut(anchor)
            .insert(Transform::from_translation(moved));
        let shards = emit(&mut app, emitter, 1, &[]);
        assert_eq!(
            app.world().get::<Transform>(emitter).unwrap().translation,
            moved
        );
        app.world_mut().despawn(anchor);
        app.world_mut()
            .get_mut::<ShardEmitter>(emitter)
            .unwrap()
            .accum = 1.0;
        app.update();
        let children = app.world().get::<Children>(emitter).unwrap();
        assert_eq!(&children[..], &shards[..], "no new shard");
        app.world_mut().despawn(shards[0]);
        app.update();
        app.update();
        assert!(app.world().get_entity(emitter).is_err());
    }

    /// On a ship the shards keep their places on its deck as it turns (`0x7fc488`-`0x7fc499`), and
    /// the world's axes (`0x7fb405`-`0x7fb46e`).
    #[test]
    fn a_shard_emitter_turns_with_its_objects_deck() {
        let (mut app, anchor, emitter) = shard_app([40.0, 0.0, 0.0]);
        let at = wow_to_bevy([40.0, 0.0, 0.0]);
        let facing = Quat::from_rotation_y(0.4);
        let deck = |turn: f32| {
            let turn = Quat::from_rotation_y(turn);
            Transform::from_translation(at).with_rotation(turn * facing)
        };
        app.world_mut().entity_mut(anchor).insert((
            deck(1.0),
            crate::game_world::transport::DeckPassenger {
                transport_guid: 1,
                local_pos: [0.0; 3],
                local_rotation: facing,
            },
        ));
        let shard = emit(&mut app, emitter, 1, &[])[0];
        let world = |app: &App| {
            let place = |e| *app.world().get::<Transform>(e).unwrap();
            place(emitter).transform_point(place(shard).translation) - at
        };
        let axes = |app: &App| {
            let turn = |e| app.world().get::<Transform>(e).unwrap().rotation;
            (turn(emitter) * turn(shard)).angle_between(Quat::IDENTITY)
        };
        assert!(axes(&app) < 1e-3, "{}", axes(&app));
        let first = world(&app);
        assert!(first.length() > 0.01, "off its centre: {first}");
        app.world_mut().entity_mut(anchor).insert(deck(1.5));
        app.update();
        let turned = Quat::from_rotation_y(0.5) * first;
        assert!(world(&app).distance(turned) < 1e-4, "{}", world(&app));
        assert!(axes(&app) < 1e-3, "{}", axes(&app));
    }

    /// The area model is its object's own map entity: it takes the object's link, is stopped out of
    /// view past 33.3 yd (`0x793510`), losing its place in the clip, and its sounds and camera
    /// shakes play as the object's, no other key (`0x704c5a`-`0x704c68`).
    #[test]
    fn an_area_model_plays_its_sounds_and_shakes_as_its_object() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .add_message::<crate::units::creature_anim::UnitEffectClear>()
            .add_systems(Update, attach_ground_fx_models);
        rig::add_scene(&mut app);
        app.world_mut().resource_mut::<SpellFx>().models.insert(
            "area".into(),
            rig::keyed_model(&[*b"$SND", *b"$DSL", *b"$SHK"]),
        );
        let place = |x: f32| Transform::from_translation(wow_to_bevy([x, 0.0, 0.0]));
        let object = app
            .world_mut()
            .spawn((
                NetEntity {
                    kind: EntityKind::DynamicObject,
                    display_id: None,
                    scale: 1.0,
                },
                place(40.0),
            ))
            .id();
        let model = app
            .world_mut()
            .spawn((
                GroundFx::new("area".into(), true),
                AreaModel,
                Transform::default(),
                ChildOf(object),
            ))
            .id();
        app.update();
        app.update();
        assert_eq!(rig::order(&app, model), rig::order(&app, object));
        let whole = [(object, *b"$SND", 1), (object, *b"$SHK", 3)];
        assert_eq!(rig::cross_keys(&mut app, &[model]), whole);
        assert_eq!(rig::scene_of(&app, model), (true, true));

        // Out of view mid-clip: stopped, and the next frame in view arms anew.
        rig::seek(&mut app, model, 0.2);
        app.update();
        app.world_mut().entity_mut(object).insert(place(-40.0));
        rig::seek(&mut app, model, 0.45);
        app.update();
        assert_eq!(rig::scene_of(&app, model), (false, false));
        app.world_mut().entity_mut(object).insert(place(40.0));
        rig::seek(&mut app, model, 0.7);
        app.update();
        assert_eq!(rig::fired(&mut app), [], "the gap is not scanned");
        assert_eq!(rig::cross_keys(&mut app, &[model]), whole);
    }

    #[test]
    fn the_shard_rate_follows_the_spell_effect_level_record() {
        let near = |a: f32, b: f32| (a - b).abs() < 1e-6;
        assert!(
            near(shard_rate_scale(Some(9)), 1.0),
            "the registered 9 is full rate"
        );
        assert!(near(shard_rate_scale(Some(0)), 0.1));
        assert!(near(shard_rate_scale(Some(3)), 0.4));
        // Unclamped, as the record's integer reaches the multiply.
        assert!(near(shard_rate_scale(Some(18)), 1.9));
        assert_eq!(shard_rate_scale(None), 1.0);
    }

    const AREA_PATH: &str = "Spells\\Area.m2";

    /// The attach and animation systems over a one-bone model of `clips` and sphere radius `sphere`.
    fn area_app(clips: &[benilla_assets::AnimClip], sphere: f32) -> App {
        use bevy::time::TimeUpdateStrategy;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .insert_resource(TimeUpdateStrategy::ManualDuration(
                std::time::Duration::from_millis(250),
            ))
            .init_asset::<Image>()
            .init_asset::<Mesh>()
            .init_asset::<benilla_assets::M2Model>()
            .init_asset::<benilla_assets::materials::WowModelMaterial>()
            .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
            .init_resource::<SpellFx>()
            .init_resource::<super::super::spell_fx::FxTintAnims>()
            .init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
            .init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
            .init_resource::<benilla_world::rig_palette::RigPalettes>()
            .init_resource::<MapLinks>()
            .init_resource::<benilla_assets::AnimRng>()
            .add_message::<crate::units::creature_anim::UnitEffectClear>()
            .add_systems(
                Update,
                (
                    attach_ground_fx_models,
                    super::super::spell_fx::advance_fx_anim,
                )
                    .chain(),
            );
        app.world_mut().resource_mut::<SpellFx>().models.insert(
            AREA_PATH.to_string(),
            super::super::display::DisplayModel {
                animations: Some(super::super::spell_fx::lifecycle_tests::test_anims(clips)),
                skeleton: benilla_assets::ModelSkeleton {
                    joints: vec![benilla_assets::ModelJoint {
                        parent: -1,
                        local_translation: Vec3::ZERO,
                        billboard: None,
                        parent_arm: None,
                    }],
                    spine_bone: None,
                    head_bone: None,
                    wheel_bones: [None; 8],
                },
                sphere_radius_local: sphere,
                ..super::super::display::empty_display()
            },
        );
        app
    }

    /// The sequences a DynamicObject's model plays in 30 steps of 1/4 s, one after the other, whose
    /// sequences last a second each, and the steps in which one was started.
    fn area_plays(clips: &[benilla_assets::AnimClip]) -> (Vec<u16>, Vec<u32>) {
        let mut app = area_app(clips, 0.0);
        let object = app.world_mut().spawn(Transform::default()).id();
        let model = app
            .world_mut()
            .spawn((
                GroundFx::new(AREA_PATH.to_string(), true),
                AreaModel,
                Transform::default(),
                Visibility::default(),
            ))
            .id();
        app.world_mut().entity_mut(object).add_child(model);
        let (mut plays, mut starts) = (Vec::new(), Vec::new());
        let mut last_start: Option<(u16, i64)> = None;
        for step in 0..30 {
            app.update();
            let world = app.world_mut();
            let player = world
                .get::<benilla_world::rig_anim::AnimPlayer>(model)
                .expect("a rig");
            let root = player.root().expect("one sequence playing");
            let clip_idx = root.current.clip.expect("one sequence playing");
            plays.push(clips[usize::from(clip_idx)].anim_id);
            let key = (clip_idx, root.current.start_ms);
            if last_start != Some(key) {
                starts.push(step);
                last_start = Some(key);
            }
        }
        (plays, starts)
    }

    /// `0x704af0`: after its first pass a DynamicObject's model plays `Hold` for ever if it has one,
    /// else `Stand`; a `Birth` goes ahead of both (`0x704ed2`).
    #[test]
    fn an_area_settles_into_its_hold_or_stands_for_ever() {
        use super::super::spell_fx::lifecycle_tests::clip;
        let settled = |clips: &[_]| {
            let (mut plays, starts) = area_plays(clips);
            assert_eq!(plays.len(), 30, "nothing ends it");
            assert!((6..=8).contains(&starts.len()), "one a second: {starts:?}");
            plays.dedup();
            plays
        };
        for looping in [false, true] {
            let stand = clip(0, 0, looping);
            assert_eq!(
                settled(&[stand.clone(), clip(ANIM_HOLD, 1, true)]),
                [0, ANIM_HOLD]
            );
            assert_eq!(settled(&[stand]), [0]);
        }
        assert_eq!(
            settled(&[
                clip(ANIM_BIRTH, 0, false),
                clip(0, 1, true),
                clip(ANIM_HOLD, 2, true)
            ]),
            [ANIM_BIRTH, ANIM_HOLD]
        );
    }

    /// The scale the model of a DynamicObject of `type_byte` and radius 20 stands at once loaded,
    /// its effect row's scale 1.5 and area effect size `row_radius`.
    fn area_scale(type_byte: Option<u32>, row_radius: f32, sphere: f32) -> f32 {
        use benilla_formats::{
            EffectScale, SpellDisplay, SpellVisualCatalog, VisualKit, VisualStages,
        };
        use benilla_protocol::field::{
            FIELD_DYNAMICOBJECT_BYTES, FIELD_DYNAMICOBJECT_RADIUS, FIELD_DYNAMICOBJECT_SPELLID,
        };
        const KIT: u32 = 5;
        const EFFECT: u32 = 9;
        let mut app = area_app(
            &[super::super::spell_fx::lifecycle_tests::clip(0, 0, true)],
            sphere,
        );
        app.init_resource::<SpellsInTransit>()
            .add_message::<SpellKitSound>()
            .add_systems(Update, arm_ground_effects.before(attach_ground_fx_models));
        let stages = VisualStages {
            persistent_area_kit: KIT,
            ..Default::default()
        };
        let kit = VisualKit {
            id: KIT,
            world_effect: Some(EFFECT),
            ..Default::default()
        };
        let row = EffectScale {
            scale: 1.5,
            min: 0.0,
            max: 0.0,
        };
        let visuals = SpellVisualCatalog::from_tables_with_paths(
            [(1, stages)].into(),
            [(KIT, kit)].into(),
            [(EFFECT, AREA_PATH.to_string())].into(),
        )
        .with_effect_scale(EFFECT, row)
        .with_effect_area_size(EFFECT, row_radius);
        app.insert_resource(SpellVisuals(visuals));
        let display = SpellDisplay {
            visual: 1,
            ..Default::default()
        };
        app.insert_resource(crate::windows::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays([(10, display)].into()),
            ..crate::windows::action::Spells::empty_for_tests()
        });
        let mut fields = vec![
            (FIELD_DYNAMICOBJECT_SPELLID, 10),
            (FIELD_DYNAMICOBJECT_RADIUS, 20.0f32.to_bits()),
        ];
        fields.extend(type_byte.map(|b| (FIELD_DYNAMICOBJECT_BYTES, b)));
        let net = NetEntity {
            kind: EntityKind::DynamicObject,
            display_id: None,
            scale: 1.0,
        };
        let store = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&fields));
        let object = app
            .world_mut()
            .spawn((net, Transform::default(), store))
            .id();
        for _ in 0..3 {
            app.update();
        }
        let model = app.world().get::<Children>(object).expect("a model")[0];
        app.world().get::<Transform>(model).expect("placed").scale.x
    }

    /// `0x704e25`-`0x704e9f`: a type other than 1 and 2 fits the radius over the model's sphere,
    /// else over the row's area effect size, else keeps 1; the row's scale multiplies all.
    #[test]
    fn a_portal_objects_model_is_fitted_to_its_radius() {
        for portal in [None, Some(3)] {
            assert_eq!(area_scale(portal, 8.0, 5.0), 6.0, "20 / sphere 5 x 1.5");
            assert_eq!(area_scale(portal, 8.0, 0.0), 3.75, "20 / row 8 x 1.5");
            assert_eq!(area_scale(portal, 0.0, 0.0), 1.5, "no radius to fit by");
        }
        for unfitted in [1, 2] {
            assert_eq!(area_scale(Some(unfitted), 8.0, 5.0), 1.5);
        }
    }

    /// `0x704a9c`-`0x704ae4`: a destroyed object whose model has `Decay` plays it once and goes at
    /// its end; one without it is not held.
    #[test]
    fn a_destroyed_area_plays_its_decay_once_and_then_goes() {
        use super::super::spell_fx::lifecycle_tests::clip;
        for decays in [true, false] {
            let mut clips = vec![clip(0, 0, true), clip(ANIM_HOLD, 1, true)];
            if decays {
                clips.push(clip(159, 2, true));
            }
            let mut app = area_app(&clips, 1.0);
            let object = app.world_mut().spawn(Transform::default()).id();
            let model = app
                .world_mut()
                .spawn((
                    GroundFx::new(AREA_PATH.to_string(), true),
                    AreaModel,
                    Transform::default(),
                    Visibility::default(),
                    ChildOf(object),
                ))
                .id();
            for _ in 0..3 {
                app.update();
            }
            assert_eq!(hold_for_decay(app.world_mut(), object), decays);
            if !decays {
                continue;
            }
            // One pass of 1 s, in frames of 250 ms.
            for frame in 0..4 {
                let world = app.world();
                assert!(
                    world
                        .get::<benilla_world::model_fade::DespawnFade>(object)
                        .is_none(),
                    "{frame}"
                );
                let player = world
                    .get::<benilla_world::rig_anim::AnimPlayer>(model)
                    .expect("a rig");
                let playing = &player.root().expect("playing").current;
                assert_eq!(playing.clip, Some(2), "{frame}");
                assert!(!playing.looping);
                app.update();
            }
            assert!(app
                .world()
                .get::<benilla_world::model_fade::DespawnFade>(object)
                .is_some());
        }
    }
}
