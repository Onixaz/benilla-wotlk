//! The ground selection ring under the current target: the reference's `UnitSelectTexture.blp`
//! projected onto the terrain and WMO faces in its box, a GameObject's WMO too, never doodads (flags
//! `0x200122`), additive, steady and at full brightness from the instant of selection, its bright
//! arc toward the camera. The vertical fade on wall and ledge pieces is matched to captures: the
//! reference's edge-fade ramp is untraced.

use benilla_formats::{load_faction_catalog, reputation_rank, FactionCatalog, Reaction};
use benilla_protocol::EntityKind;
use bevy::prelude::*;

use crate::windows::party::GroupState;
use benilla_assets::{LockRecover, WorldAssets};
use benilla_session::net::{Guid, NetEntity, ObjectStore, Reputations, SelfPlayer};
use benilla_world::decal::{DecalFrame, ReceiverStamp, WorldDecal};
use benilla_world::particles::buffer::EffectVertex;

use super::click::clear;
use super::{CombatFlash, Selection};
use crate::units::creature_anim::Engaged;
use benilla_world::view::WorldCamera;

/// The ring record: `verts` is rebuilt when the [`RingKey`] changes, `color` every frame.
#[derive(Resource, Default)]
pub(super) struct RingState {
    verts: Vec<EffectVertex>,
    key: RingKey,
    /// This frame's tint: the selector's colour or the combat flash's.
    color: Color,
    shown: bool,
}

/// The projection's inputs; while they hold still, the cached projection is reused.
#[derive(Default, PartialEq, Clone, Copy)]
struct RingKey {
    feet: Vec3,
    radius: f32,
    fade_angle: f32,
    /// A deck can pass under a target that stands still.
    receivers: ReceiverStamp,
}

/// The destination ring of a ground or melee walk: its projection, rebuilt each frame it pulses.
#[derive(Resource, Default)]
pub(super) struct MoveRingState {
    verts: Vec<EffectVertex>,
    center: Vec3,
    shown: bool,
}

/// The ring under our pet's target for a second after the pet's target moves (`0x725bf0`):
/// its projection, rebuilt each frame of that second, and the alpha of its diffuse.
#[derive(Resource, Default)]
pub(super) struct PetRingState {
    verts: Vec<EffectVertex>,
    feet: Vec3,
    alpha: f32,
    shown: bool,
}

/// When a unit's `UNIT_FIELD_TARGET` last moved, by the frame clock in milliseconds
/// (`[unit+0x9e4]`, stamped by the field's mirror handler `0x716900`). A unit without it never
/// moved its target since it came into view: its constructor starts the stamp a full window back
/// (`0x73fbba`), so it opens none.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
#[component(storage = "SparseSet")]
pub(crate) struct TargetMovedAt(pub(crate) u128);

/// The ring under the pet's target lasts while `0 <= now - stamp < 1000` ms (`0x725c57`,
/// `0x725c65`).
const PET_RING_MS: u128 = 1000;
/// Its diffuse, `0x6060FF` with the alpha of [`pet_ring_shape`] (`0x725c92`-`0x725cad`).
const PET_RING_COLOR: [f32; 3] = [0.376, 0.376, 1.0];

/// The ring texture; the draw waits until it loads.
#[derive(Resource)]
pub(super) struct RingAssets {
    texture: Handle<Image>,
}

/// The reference's selection-circle texture, loaded: a white ring, tinted per vertex.
const RING_TEXTURE: &str = "mpq://textures/unitselecttexture.blp";
/// The destination ring's pulse period (ms) and radius bounds (yd) (`0xadac14`, `0xadac0c`).
const MOVE_RING_PERIOD_MS: u128 = 500;
const MOVE_RING_MIN: f32 = 0.5;
const MOVE_RING_MAX: f32 = 0.75;
/// The destination ring's diffuse, `0xFFFFFF7F` (`0x727724`-`0x72773e`).
const MOVE_RING_COLOR: [f32; 3] = [1.0, 1.0, 0.498];
/// The highlight resolver's palette (`0x521bf0` with its third argument 1), not the nameplate's,
/// written as each decal vertex's diffuse: the reaction entries (`0xbd0c94`) red, orange
/// `0xFFFF8000`, yellow and green, dead grey `0xFF7F7F7F`, the soft blue `0xFF6060FF`
/// (`0xbd0c8c[1]`), party pale blue `0xFFAAAAFF` (`0xbd0c88`) or pale green `0xFFAAFFAA`
/// (`0xbd0c84`), and the friend colour `0xFF53C8FF` (`0xbd0c80`).
// `linear_rgb` passes the authored bytes raw: the framebuffer is gamma-encoded.
const RING_HOSTILE: Color = Color::linear_rgb(1.0, 0.0, 0.0);
const RING_UNFRIENDLY: Color = Color::linear_rgb(1.0, 0.502, 0.0);
const RING_NEUTRAL: Color = Color::linear_rgb(1.0, 1.0, 0.0);
const RING_FRIENDLY: Color = Color::linear_rgb(0.0, 1.0, 0.0);
const RING_PLAYER: Color = Color::linear_rgb(0.376, 0.376, 1.0);
const RING_DEAD: Color = Color::linear_rgb(0.498, 0.498, 0.498);
const RING_PARTY: Color = Color::linear_rgb(0.667, 0.667, 1.0); // 0xFFAAAAFF
const RING_PARTY_PVP: Color = Color::linear_rgb(0.667, 1.0, 0.667); // 0xFFAAFFAA
const RING_FRIEND: Color = Color::linear_rgb(0.325, 0.784, 1.0); // 0xFF53C8FF

/// The FactionTemplate.dbc catalog; absent if it failed to load, and the faction legs then read
/// neutral.
#[derive(Resource)]
pub(crate) struct Factions(FactionCatalog);

impl Factions {
    pub(crate) fn catalog(&self) -> &FactionCatalog {
        &self.0
    }

    /// Wrap a catalog, for tests; a running client builds the resource once, from the DBC.
    #[cfg(test)]
    pub(crate) fn from_catalog(catalog: FactionCatalog) -> Self {
        Self(catalog)
    }
}

/// The colour class [`super::highlight_variant`] resolves, shared by the ground ring and the
/// overhead name, which both read the unit's highlight colour (`0x718ac0`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum RingVariant {
    Hostile,
    Unfriendly,
    Neutral,
    Friendly,
    Player,
    Dead,
    Party,
    PartyPvp,
    /// A player on our friend list (`0xbd0c80`).
    Friend,
}

impl RingVariant {
    pub(crate) const ALL: [Self; 9] = [
        Self::Hostile,
        Self::Unfriendly,
        Self::Neutral,
        Self::Friendly,
        Self::Player,
        Self::Dead,
        Self::Party,
        Self::PartyPvp,
        Self::Friend,
    ];

    pub(crate) fn color(self) -> Color {
        match self {
            Self::Hostile => RING_HOSTILE,
            Self::Unfriendly => RING_UNFRIENDLY,
            Self::Neutral => RING_NEUTRAL,
            Self::Friendly => RING_FRIENDLY,
            Self::Player => RING_PLAYER,
            Self::Dead => RING_DEAD,
            Self::Party => RING_PARTY,
            Self::PartyPvp => RING_PARTY_PVP,
            Self::Friend => RING_FRIEND,
        }
    }
}

/// Load the ring texture and seed the ring record.
pub(super) fn setup_ring(mut commands: Commands, asset_server: Res<AssetServer>) {
    let texture = asset_server.load::<Image>(RING_TEXTURE);
    commands.insert_resource(RingAssets { texture });
    commands.init_resource::<RingState>();
    commands.init_resource::<MoveRingState>();
    commands.init_resource::<PetRingState>();
}

/// Load FactionTemplate.dbc once the MPQ chain is open; on failure the resource stays absent.
pub(super) fn load_factions(mut commands: Commands, world_assets: Option<Res<WorldAssets>>) {
    let Some(world_assets) = world_assets else {
        return;
    };
    let mut chain = world_assets.chain.lock_recover();
    match load_faction_catalog(&mut chain) {
        Ok(catalog) => {
            info!("faction catalog: {} template rows", catalog.len());
            commands.insert_resource(Factions(catalog));
        }
        Err(e) => warn!("faction catalog unavailable, ring stays neutral: {e:#}"),
    }
}

/// Place, size and colour the ring under the current target, or hide it: radius by
/// [`unit_ring_radius`], colour resolved every frame as faction can change live. Its clears are
/// setter steps.
pub(crate) fn update_ring(world: &mut World) {
    super::setter_step(world, |world| {
        crate::ui_host::script_calls::step_ran(world.run_system_cached(ring_step));
    });
}

/// [`update_ring`]'s pass.
#[allow(clippy::type_complexity)]
fn ring_step(
    mut selection: ResMut<Selection>,
    factions: Option<Res<Factions>>,
    reputations: Res<Reputations>,
    flash: Res<CombatFlash>,
    mut state: ResMut<RingState>,
    camera: Query<&GlobalTransform, With<WorldCamera>>,
    decals: WorldDecal,
    // Kept so a straight-down camera holds the last fade angle.
    mut fade_angle: Local<f32>,
    mut logged_guid: Local<Option<u64>>,
    // The clears' seam, and the queue their raises join, fired as the step's one-shot returns.
    (mut seam, mut signals): (
        crate::units::creature_anim::AttackSeam,
        crate::windows::action::signals::QueuedSignals,
    ),
    // Net entities are roots, so `Transform` is this frame's world position. `.0` filters on
    // `Guid`, which a torn-down unit sheds at the teardown while its model fades on. `.1` gives a
    // mounted target the mount's scale.
    targets: (
        Query<
            (
                &Transform,
                Option<&ObjectStore>,
                Option<&NetEntity>,
                Option<&crate::units::entities::mount::MountChild>,
            ),
            With<Guid>,
        >,
        Query<&NetEntity, With<crate::units::entities::mount::MountBody>>,
        // The group roster: the reaction's party rung and the highlight's party colour.
        Res<crate::windows::party::GroupState>,
        // The friend list: the highlight's friend colour.
        Res<crate::windows::social::SocialState>,
        // The active battlefield's arena test, which drops the highlight's PvP flag.
        crate::windows::arena::ArenaInstance,
        // The highlight's viewer: the possessed unit or the flagged seat's vehicle (`0x521ded`).
        crate::player::far_sight::Viewer,
        Option<Res<crate::units::entities::Creatures>>,
    ),
    self_store: Query<&ObjectStore, With<SelfPlayer>>,
    // Our auto-attack; both clear paths end it, as the reference's death and teardown edges do.
    engaged: Query<(), (With<Engaged>, With<SelfPlayer>)>,
    // The walk's destination ring, the same projector on its own record.
    walk: (
        Option<Res<crate::player::Approach>>,
        Res<Time>,
        ResMut<MoveRingState>,
    ),
    roster: super::roster::RosterTarget,
) {
    let (approach, time, mut move_ring) = walk;
    // A group member out of view keeps the selection by guid, ahead of the teardown clear below.
    if roster.follow(&mut selection, Some(&*targets.2), |e| targets.0.contains(e)) {
        clear(&mut selection, &mut seam, !engaged.is_empty(), &mut signals);
        signals.flush(&mut seam.ecs);
    }
    update_move_ring(
        approach.as_deref(),
        &time,
        &camera,
        &decals,
        &mut move_ring,
        &mut fade_angle,
    );
    let state = &mut *state;
    let hide = match selection.target {
        None => {
            *logged_guid = None;
            true
        }
        Some(target) => match targets.0.get(target) {
            Ok((unit, store, net, mount_child)) => {
                let mount_scale = mount_child
                    .and_then(|mc| targets.1.get(mc.0).ok())
                    .map_or(1.0, |mount| mount.scale);
                let radius = unit_ring_radius(
                    targets.6.as_deref(),
                    net.and_then(|n| n.display_id),
                    store,
                    unit.scale.x * mount_scale,
                );
                *fade_angle = ring_fade_angle(&camera).unwrap_or(*fade_angle);
                let key = RingKey {
                    feet: unit.translation,
                    radius,
                    fade_angle: *fade_angle,
                    receivers: decals.receivers().stamp(&ring_frame(
                        unit.translation,
                        radius,
                        *fade_angle,
                    )),
                };
                let projected = if state.shown && key == state.key {
                    !state.verts.is_empty()
                } else {
                    state.verts.clear();
                    state.key = key;
                    project_ring(&mut state.verts, &decals, unit.translation, radius, {
                        *fade_angle
                    })
                };
                // The unit's highlight colour (`0x718ac0`); a unit whose fields have not streamed
                // reads neutral, as the reaction does.
                let variant = store.map_or(RingVariant::Neutral, |s| {
                    super::highlight_variant(
                        s,
                        factions.as_deref(),
                        &reputations,
                        &targets.2,
                        targets.5.colour_store(),
                        targets.4.active(),
                        targets.5.player_store(),
                        |g| targets.3.is_friend(g),
                        |g| roster.held(g),
                    )
                });
                let is_player = net.is_some_and(|n| n.kind == EntityKind::Player);
                let is_dead = store.is_some_and(|s| s.0.unit_is_dead());
                if selection.guid != *logged_guid {
                    *logged_guid = selection.guid;
                    info!(
                        "target: guid {:?} ftpl {:?} (self ftpl {:?}) → {variant:?}{}{}",
                        selection.guid,
                        store.and_then(|s| s.0.unit_faction_template()),
                        self_store
                            .single()
                            .ok()
                            .and_then(|s| s.0.unit_faction_template()),
                        if is_player { " [player]" } else { "" },
                        if is_dead { " [dead→gray]" } else { "" },
                    );
                }
                // The combat flash, `0x718ac0`'s first branch, outranks the resolver.
                state.color = if flash.unit == Some(target) {
                    flash.color
                } else {
                    variant.color()
                };
                // No ground in the box hides the ring: the reference skips the draw.
                !projected
            }
            // No longer an object: clear and tell the server, as the reference's deactivate does on
            // both removal paths. This also drops a selected corpse at respawn, which the server
            // destroys before the fresh create.
            Err(_) => {
                clear(&mut selection, &mut seam, !engaged.is_empty(), &mut signals);
                signals.flush(&mut seam.ecs);
                *logged_guid = None;
                true
            }
        },
    };
    state.shown = !hide;
    if hide {
        state.verts.clear();
    }
}

/// The ring's radius under a unit (`0x720330`): by the box of its display, joined with its mount's
/// by `UNIT_FIELD_MOUNTDISPLAYID` (`0x71eddc`), and by its true scale, which carries the mount's
/// (`0x71c0e0`).
fn unit_ring_radius(
    creatures: Option<&crate::units::entities::Creatures>,
    display: Option<u32>,
    store: Option<&ObjectStore>,
    scale: f32,
) -> f32 {
    let mount = store.map(|s| s.0.unit_mount_display_id());
    let unit_box = creatures.map_or([[0.0; 3]; 2], |c| c.unit_box(display, mount));
    benilla_formats::ring_radius(unit_box, scale.max(0.01))
}

/// The destination ring's radius at a clock in milliseconds (`0x7275c0`).
fn move_ring_radius(ms: u128) -> f32 {
    let phase = (ms % MOVE_RING_PERIOD_MS) as f32 / MOVE_RING_PERIOD_MS as f32;
    let wave = ((std::f32::consts::TAU * phase).sin() + 1.0) * 0.5;
    wave * (MOVE_RING_MAX - MOVE_RING_MIN) + MOVE_RING_MIN
}

/// The ring at a ground or melee walk's goal (`0x7275c0`), at the pulse's radius.
fn update_move_ring(
    approach: Option<&crate::player::Approach>,
    time: &Time,
    camera: &Query<&GlobalTransform, With<WorldCamera>>,
    decals: &WorldDecal<'_, '_>,
    state: &mut MoveRingState,
    fade_angle: &mut f32,
) {
    let Some(center) = approach.and_then(crate::player::Approach::marker) else {
        if state.shown {
            state.shown = false;
            state.verts.clear();
        }
        return;
    };
    *fade_angle = ring_fade_angle(camera).unwrap_or(*fade_angle);
    state.verts.clear();
    state.center = center;
    let radius = move_ring_radius(time.elapsed().as_millis());
    state.shown = project_ring(&mut state.verts, decals, center, radius, *fade_angle);
    if benilla_assets::trace::enabled_for("ring") {
        let line = format!("r={radius:.3} verts={}", state.verts.len());
        benilla_assets::trace::line("ring", &line);
    }
}

/// The fade's camera-relative angle θ, turning the texture's faded side away from the camera as
/// the reference's camera-fed projector does. The texture is bright toward ring-local +Z and clear
/// toward −Z, and [`project_ring`] rotates the UVs by −θ, so `θ = −π/2 − atan2(f.z, f.x)` for the
/// camera's ground-projected forward `f`. `None` looking straight down.
fn ring_fade_angle(camera: &Query<&GlobalTransform, With<WorldCamera>>) -> Option<f32> {
    let cam = camera.single().ok()?;
    let f = cam.forward();
    let flat = Vec3::new(f.x, 0.0, f.z);
    if flat.length_squared() < 1e-6 {
        return None;
    }
    Some(-std::f32::consts::FRAC_PI_2 - flat.z.atan2(flat.x))
}

/// The ring's box: the texture square, yawed by the fade angle, reaching two radii up and down.
fn ring_frame(feet: Vec3, radius: f32, fade_angle: f32) -> DecalFrame {
    let (sin, cos) = fade_angle.sin_cos();
    let vert = 2.0 * radius;
    DecalFrame {
        center: feet,
        sin,
        cos,
        min_x: -radius,
        max_x: radius,
        min_z: -radius,
        max_z: radius,
        min_y: -vert,
        max_y: vert,
        // Mode 1 for the selection and the click-to-move ring (`0x725a6d`, `0x727716`).
        down_faces: false,
        // And bit 0: the lifts in a building take it too.
        lifts: true,
    }
}

/// Project the ring's box ([`ring_frame`]) through the reference's decal projector. Vertex alpha is
/// full within half a radius of the feet and falls to 0 at the box's top and bottom. False when
/// nothing is gathered.
fn project_ring(
    out: &mut Vec<EffectVertex>,
    decals: &WorldDecal<'_, '_>,
    feet: Vec3,
    radius: f32,
    fade_angle: f32,
) -> bool {
    project_ring_frame(out, decals, &ring_frame(feet, radius, fade_angle), radius)
}

/// [`project_ring`] through a given box of the ring's `radius`, the same alpha law over its own
/// height.
fn project_ring_frame(
    out: &mut Vec<EffectVertex>,
    decals: &WorldDecal<'_, '_>,
    frame: &DecalFrame,
    radius: f32,
) -> bool {
    let vert = frame.max_y;
    decals.project(
        out,
        frame,
        |p| ((vert - p.y.abs()) / (1.5 * radius)).clamp(0.0, 1.0),
        |x, z| frame.rect_uv(x, z),
    )
}

/// Draw the cached projections tinted, an additive draw each on the ring rung above the shadows.
pub(super) fn push_ring(
    assets: Option<Res<RingAssets>>,
    state: Option<Res<RingState>>,
    move_ring: Option<Res<MoveRingState>>,
    pet_ring: Option<Res<PetRingState>>,
    world_ui: Res<crate::ui_host::script::WorldUiShown>,
    (circle, selection, me): (
        Res<super::SelectionCircle>,
        Res<Selection>,
        Res<benilla_session::net::SelfGuid>,
    ),
    mover: Query<Entity, With<benilla_session::net::ActiveMover>>,
    scene: benilla_world::scene_draw::SceneShown,
    cam: Query<Entity, With<WorldCamera>>,
    mut draw: benilla_world::particles::buffer::WorldEffectDraw,
) {
    let (Some(assets), Some(state)) = (assets, state) else {
        return;
    };
    let Ok(cam) = cam.single() else { return };
    let mut push = |verts: &[EffectVertex], anchor: Vec3, tint: [f32; 3], alpha: f32| {
        let mut batch = draw
            .batch(cam, assets.texture.id())
            .additive()
            .anchored(anchor)
            .rung(
                benilla_world::sky_order::Rung::RING,
                benilla_world::sky_order::Rung::DECAL_RASTER,
            );
        batch.extend(verts.iter().map(|v| EffectVertex {
            pos: v.pos,
            uv: v.uv,
            // The tint as each vertex's diffuse, as in the reference; alpha is the fade, times the
            // diffuse's own alpha.
            color: [tint[0], tint[1], tint[2], v.color[3] * alpha],
        }));
        batch.tris();
    };
    // The unit's ring goes with the hidden UI (`0x725989`) and with `ObjectSelectionCircle` at 0
    // (`0x743ef9`), and our own character as the target wears none (`0x743edf`). The walk's reads
    // none of the three.
    let target_ring = world_ui.0 && circle.0 && selection.guid != me.0;
    if target_ring && state.shown && !state.verts.is_empty() {
        let tint = state.color.to_linear();
        push(
            &state.verts,
            state.key.feet,
            [tint.red, tint.green, tint.blue],
            1.0,
        );
    }
    // The pet's target's ring follows the target's in the same pass (`0x4f6fda`), reading neither
    // the hidden UI nor `ObjectSelectionCircle` (`0x725bf0` has no such test, and `0x743f17`
    // collects it apart from `0x743ef9`).
    if let Some(ring) = pet_ring.filter(|r| r.shown && !r.verts.is_empty()) {
        push(&ring.verts, ring.feet, PET_RING_COLOR, ring.alpha);
    }
    // The walk's ring is a step of drawing the body it moves (`0x793ac5`), so it goes with a body
    // the culls leave out.
    let walker_kept = mover.iter().any(|e| scene.kept(e));
    if let Some(ring) = move_ring.filter(|r| walker_kept && r.shown && !r.verts.is_empty()) {
        push(&ring.verts, ring.center, MOVE_RING_COLOR, 1.0);
    }
}

/// Stamps [`TargetMovedAt`] on each unit whose `UNIT_FIELD_TARGET` moved this frame, either dword
/// (`0x716900`, registered for the field's 8 bytes at `0x741fb1`).
pub(super) fn stamp_target_moves(
    mut commands: Commands,
    mut edges: MessageReader<benilla_session::net::FieldChanged>,
    time: Res<Time>,
) {
    use benilla_protocol::field::FIELD_UNIT_TARGET;
    let now = time.elapsed().as_millis();
    for e in edges.read() {
        if e.unit_field(FIELD_UNIT_TARGET) || e.unit_field(FIELD_UNIT_TARGET + 1) {
            if let Ok(mut unit) = commands.get_entity(e.entity) {
                unit.try_insert(TargetMovedAt(now));
            }
        }
    }
}

/// How far into the pet ring's window `now` is, from the stamp of the unit `0x725bf0` reads: the
/// pet off our descriptor, `UNIT_FIELD_CHARM` else `UNIT_FIELD_SUMMON` (`0x725c11`-`0x725c22`).
/// `None` outside `0..1000` ms, or with no stamp.
fn pet_ring_elapsed(now: u128, stamp: Option<TargetMovedAt>) -> Option<u128> {
    let elapsed = now.checked_sub(stamp?.0)?;
    (elapsed < PET_RING_MS).then_some(elapsed)
}

/// The pet ring's radius and diffuse alpha at `elapsed` ms into its second, for the unit's ring
/// radius `base` (`[unit+0xb0c]`, the selection ring's): with `t = elapsed / 1000`, it closes from
/// `1.5 * base + 2.3` to `base` as `base + (0.5 * base + 2.3) * (1 - t)^3`; its alpha byte rises as
/// `255 * (4t)^2` over the first quarter, holds 255, and falls as `255 * (1 - (4 (t - 0.75))^2)`
/// over the last, truncated (`0x725c76`-`0x725d46`).
fn pet_ring_shape(base: f32, elapsed: u128) -> (f32, f32) {
    let t = elapsed as f32 * 0.001;
    let rest = 1.0 - t;
    let radius = base + (base * 1.5 + 2.3 - base) * (rest * rest * rest);
    let byte = if t > 0.75 {
        let q = (t - 0.75) * 4.0;
        ((1.0 - q * q) * 255.0) as u8
    } else if t < 0.25 {
        let q = t * 4.0;
        (q * q * 255.0) as u8
    } else {
        255
    };
    (radius, byte as f32 / 255.0)
}

/// The pet ring's box: the selection ring's square for its radius, reaching two radii up and down,
/// as the reference's half-heights are `(r, r, 2r)` around the feet (`0x725d4b`-`0x725d62`, the
/// box by `0x6fc150`).
fn pet_ring_frame(feet: Vec3, radius: f32, fade_angle: f32) -> DecalFrame {
    let vert = 2.0 * radius;
    DecalFrame {
        min_y: -vert,
        max_y: vert,
        ..ring_frame(feet, radius, fade_angle)
    }
}

/// The ring under our pet's target (`0x725bf0`, the unit's vtable `+0x70`, called from the render
/// at `0x4f700a`): the unit whose guid is the target of the head of our pet list, unless it is our
/// own character (`0x743f17`-`0x743f42`), for a second after our pet's target moved.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(super) fn update_pet_ring(
    pets: Res<crate::windows::pet::PetList>,
    (index, me): (
        Res<benilla_session::net::GuidIndex>,
        Res<benilla_session::net::SelfGuid>,
    ),
    time: Res<Time>,
    units: Query<
        (
            &Transform,
            Option<&ObjectStore>,
            Option<&NetEntity>,
            Option<&crate::units::entities::mount::MountChild>,
            Option<&TargetMovedAt>,
        ),
        With<Guid>,
    >,
    mounts: Query<&NetEntity, With<crate::units::entities::mount::MountBody>>,
    creatures: Option<Res<crate::units::entities::Creatures>>,
    self_store: Query<&ObjectStore, With<SelfPlayer>>,
    camera: Query<&GlobalTransform, With<WorldCamera>>,
    decals: WorldDecal,
    mut fade_angle: Local<f32>,
    mut state: ResMut<PetRingState>,
) {
    let unit = |guid: u64| index.0.get(&guid).and_then(|&e| units.get(e).ok());
    // The window, off the stamp of the pet on our descriptor.
    let elapsed = self_store
        .single()
        .ok()
        .and_then(|s| s.0.unit_pet_guid())
        .and_then(unit)
        .and_then(|(.., stamp)| pet_ring_elapsed(time.elapsed().as_millis(), stamp.copied()));
    // The pet list's head's target (`0x5d33c0`), never ourselves.
    let target = pets
        .head()
        .and_then(unit)
        .and_then(|(_, store, ..)| store?.0.unit_target())
        .filter(|&g| me.0 != Some(g));
    state.verts.clear();
    state.shown = false;
    let (Some(elapsed), Some((tf, store, net, mount_child, _))) = (elapsed, target.and_then(unit))
    else {
        return;
    };
    let mount_scale = mount_child
        .and_then(|mc| mounts.get(mc.0).ok())
        .map_or(1.0, |mount| mount.scale);
    let base = unit_ring_radius(
        creatures.as_deref(),
        net.and_then(|n| n.display_id),
        store,
        tf.scale.x * mount_scale,
    );
    let (radius, alpha) = pet_ring_shape(base, elapsed);
    *fade_angle = ring_fade_angle(&camera).unwrap_or(*fade_angle);
    let frame = pet_ring_frame(tf.translation, radius, *fade_angle);
    state.feet = tf.translation;
    state.alpha = alpha;
    state.shown = project_ring_frame(&mut state.verts, &decals, &frame, radius);
}

/// The target's reaction toward our player as a rank `0..=7`, Hated to Exalted, the direction
/// every NPC colour uses (ask `UnitReaction` with the unit as `this`). The player-vs-player rungs
/// ([`pvp_rungs`]) decide first: the unit itself is friendly, then, when both carry
/// `UNIT_FIELD_FLAGS` bit 3, a duel, one controller, the party and mutual FFA. Then: a reaction the
/// server forces on the target's faction answers first (`0x71f822`, the forced-reaction lookup at
/// `0x5d06a0`); then a faction with a reputation slot answers with our reputation rank, even in GM
/// mode; any other goes to the template comparator. Neutral when anything is missing.
///
/// The only cap is the generic tail's (`0x7254cb`-`0x7254d0`, `cmp eax,7` / `jl` / `mov eax,7`),
/// above Exalted, so a standing rank is never cut and only a forced reaction above 7 is. The
/// party rung lands on the same generic leg, `0x71f770` with the unit as `this` and the player as
/// the actor ([`generic_reaction`]), but returns its answer as it stands (`0x725333`), uncapped.
/// Not applied: the summon tail.
pub(crate) fn ring_reaction(
    factions: Option<&Factions>,
    reputations: &Reputations,
    party: &dyn GroupMembers,
    target_store: Option<&ObjectStore>,
    self_store: Option<&ObjectStore>,
) -> u8 {
    let generic = || {
        target_store
            .and_then(|t| t.0.unit_faction_template())
            .map_or(Reaction::Neutral as u8, |id| {
                generic_reaction(factions, reputations, id, self_store)
            })
    };
    if let (Some(target), Some(own)) = (target_store, self_store) {
        match pvp_rungs(&target.0, &own.0, party) {
            PvpRung::Rank(rank) => return rank,
            PvpRung::Party => return generic(),
            PvpRung::None => {}
        }
    }
    generic().min(GENERIC_TAIL_CAP)
}

/// `UNIT_FIELD_FLAGS_2` bit `0x4`: the viewer's reputation is not asked (`0x71f845`).
const UNIT_FLAG2_IGNORE_REPUTATION: u32 = 0x4;
/// `PLAYER_FLAGS` `0x100`, contested PvP, hostile to a template carrying bit `0x1000` (`0x71f809`).
const PLAYER_FLAGS_CONTESTED_PVP: u32 = 0x100;
/// The `FactionTemplate.dbc` flag that turns a contested player hostile (`0x71f7f7`).
const TEMPLATE_FLAG_CONTESTED_GUARD: u32 = 0x1000;

/// The generic reaction of faction template `template` toward our player (`0x71f770`): neutral
/// when either template is missing (`0x71f87a`); for a player-controlled viewer, hostile when
/// contested against a guard template (`0x71f7f7`), then a forced reaction (`0x71f822`), then our
/// standing when the faction has reputation and the viewer does not ignore it (`0x71f845`,
/// `0x71f85e`); else the template comparator (`0x71f86d`).
pub(crate) fn generic_reaction(
    factions: Option<&Factions>,
    reputations: &Reputations,
    template: u32,
    self_store: Option<&ObjectStore>,
) -> u8 {
    (|| {
        let catalog = &factions?.0;
        let own = &self_store?.0;
        let tpl = catalog.template(template)?;
        let self_tpl = catalog.template(own.unit_faction_template()?)?;
        if own.unit_flags() & UNIT_FLAG_PVP_ATTACKABLE != 0 {
            if catalog.template_flags(template) & TEMPLATE_FLAG_CONTESTED_GUARD != 0
                && own.player_flags() & PLAYER_FLAGS_CONTESTED_PVP != 0
            {
                return Some(Reaction::Hostile as u8);
            }
            if let Some(forced) = reputations.forced_reaction(tpl.faction) {
                return Some(u8::try_from(forced).unwrap_or(u8::MAX));
            }
            if own.unit_flags2() & UNIT_FLAG2_IGNORE_REPUTATION == 0 {
                if let Some(info) = catalog.reputation_faction(tpl.faction) {
                    return Some(reputation_rank(reputations.standing(info.rep_index)));
                }
            }
        }
        Some(tpl.reaction_toward(self_tpl) as u8)
    })()
    .unwrap_or(Reaction::Neutral as u8)
}

/// A GameObject's reaction toward our player (`0x70edd0`): its creator's, when the creator is a
/// unit in view (`0x70edff` -> `0x7251c0`); else its `GAMEOBJECT_FACTION` template's generic
/// reaction (`0x70ee16`); else neutral (`0x70ee23`).
pub(crate) fn gameobject_reaction(
    factions: Option<&Factions>,
    reputations: &Reputations,
    party: &dyn GroupMembers,
    creator: Option<&ObjectStore>,
    go_faction: u32,
    self_store: Option<&ObjectStore>,
) -> u8 {
    if let Some(creator) = creator.filter(|c| c.0.is_unit()) {
        return ring_reaction(factions, reputations, party, Some(creator), self_store);
    }
    if go_faction != 0 {
        return generic_reaction(factions, reputations, go_faction, self_store);
    }
    Reaction::Neutral as u8
}

/// Whether our player may interact with a GameObject (`0x71f8b0`): never as a ghost (`0x71f8c1`),
/// else at a reaction of neutral or better (`0x71f8e3`).
pub(crate) fn can_interact_with_gameobject(self_store: Option<&ObjectStore>, reaction: u8) -> bool {
    const PLAYER_FLAGS_GHOST: u32 = 0x10;
    let ghost = self_store.is_some_and(|s| {
        s.0.object_type() == Some(benilla_protocol::messages::ObjectType::Player)
            && s.0.player_flags() & PLAYER_FLAGS_GHOST != 0
    });
    !ghost && reaction >= Reaction::Neutral as u8
}

/// Exalted, the cap of `UnitReaction`'s generic tail (`0x7254cb`): the highest standing rank
/// (`0x5d0647`, 42000 and up), so it only ever cuts a forced reaction.
const GENERIC_TAIL_CAP: u8 = 7;

/// `UNIT_FIELD_FLAGS` bit 3, player-controlled in behaviour: players and their pets carry it, wild
/// creatures do not. `UnitReaction` needs it on both sides before any player-vs-player rung, and
/// the attack check picks its reaction arm by it.
const UNIT_FLAG_PVP_ATTACKABLE: u32 = 1 << 3;

/// The duel rung of `UnitReaction`: hostile (1) between opposing teams, friendly (4) on one team,
/// `None` when no duel relates the two. It needs team and arbiter both: `PLAYER_DUEL_ARBITER` is
/// set at the challenge, `PLAYER_DUEL_TEAM` only when the countdown ends
/// (`Player::UpdateDuelFlag`), so the arbiter alone would turn the opponent red during the count.
fn duel_reaction(
    target: &benilla_protocol::ObjectFields,
    own: &benilla_protocol::ObjectFields,
) -> Option<u8> {
    match duel_rung(target, own) {
        DuelRung::Engaged { rank, .. } => Some(rank),
        _ => None,
    }
}

/// The group `UnitReaction`'s party rung asks about (`0x5129f0`, `0x512a00`): whether a guid other
/// than the active player's sits in our party slots or raid roster.
pub(crate) trait GroupMembers {
    fn is_member(&self, guid: u64) -> bool;

    /// Whether `guid` (other than the active player) sits in `party1..party4` (`0x5129f0` /
    /// `0x52c680`). Defaults to [`Self::is_member`].
    fn is_party_slot(&self, guid: u64) -> bool {
        self.is_member(guid)
    }
}

impl GroupMembers for GroupState {
    fn is_member(&self, guid: u64) -> bool {
        GroupState::is_member(self, guid)
    }

    fn is_party_slot(&self, guid: u64) -> bool {
        self.party_slots().any(|m| m.guid == guid)
    }
}

/// No group, for a system whose world may run without the party plugin.
pub(crate) struct NoGroup;

impl GroupMembers for NoGroup {
    fn is_member(&self, _guid: u64) -> bool {
        false
    }

    fn is_party_slot(&self, _guid: u64) -> bool {
        false
    }
}

/// The group a system holds, or [`NoGroup`] when its world runs without the party plugin.
pub(crate) fn party_of(group: Option<&GroupState>) -> &dyn GroupMembers {
    match group {
        Some(g) => g,
        None => &NoGroup,
    }
}

/// What `UnitReaction 0x7251c0`'s rungs ahead of its generic legs decide.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PvpRung {
    /// A rung answered with this rank.
    Rank(u8),
    /// The party rung: the generic leg answers, skipping the FFA rung.
    Party,
    /// No rung matched: the generic legs answer.
    None,
}

/// `UnitReaction 0x7251c0`'s rungs ahead of its generic legs, in its order:
/// 1. the same unit is friendly (`0x7251c0` compares the objects first);
/// 2. with `UNIT_FIELD_FLAGS` bit 3 on both, a duel between the two decides;
/// 3. one controlling player for both, such as ours and our pet, is friendly;
/// 4. a controller in our party or raid sends the question to the generic leg (`0x71f770`),
///    which keeps a grouped player out of the FFA rung;
/// 5. both free-for-all is hostile.
///
/// The party rung asks of the pair whether one controller is the active player and the other a
/// group member (`0x5129f0`, `0x512a00`). Every caller passes the active player, or a unit he
/// controls, as one of the two, and the roster never lists him, so a controller in the roster is
/// the other side.
fn pvp_rungs(
    target: &benilla_protocol::ObjectFields,
    own: &benilla_protocol::ObjectFields,
    party: &dyn GroupMembers,
) -> PvpRung {
    if same_unit(target, own) {
        return PvpRung::Rank(Reaction::Friendly as u8);
    }
    let player_controlled =
        |u: &benilla_protocol::ObjectFields| u.unit_flags() & UNIT_FLAG_PVP_ATTACKABLE != 0;
    if !(player_controlled(target) && player_controlled(own)) {
        return PvpRung::None;
    }
    if let Some(rank) = duel_reaction(target, own) {
        return PvpRung::Rank(rank);
    }
    if let (Some(a), Some(b)) = (controller(target), controller(own)) {
        if a == b {
            return PvpRung::Rank(Reaction::Friendly as u8);
        }
        if party.is_member(a) || party.is_member(b) {
            return PvpRung::Party;
        }
    }
    if ffa_reaction(target, own) {
        return PvpRung::Rank(Reaction::Hostile as u8);
    }
    PvpRung::None
}

/// The same object: two stores carrying one `OBJECT_FIELD_GUID`, or one store passed twice.
fn same_unit(a: &benilla_protocol::ObjectFields, b: &benilla_protocol::ObjectFields) -> bool {
    std::ptr::eq(a, b) || a.object_guid().is_some_and(|g| b.object_guid() == Some(g))
}

/// The controlling player's guid (`0x718b70`): the charmer, else the creator, else the unit itself
/// when it is a player. The reference resolves a creator that is not a player one hop further;
/// without the object at hand that hop is not taken, and its guid stands.
fn controller(u: &benilla_protocol::ObjectFields) -> Option<u64> {
    u.unit_owner(benilla_protocol::messages::OwnerFallback::CreatedBy)
        .or_else(|| {
            (u.object_type() == Some(benilla_protocol::messages::ObjectType::Player))
                .then(|| u.object_guid())
                .flatten()
        })
}

/// The both-FFA rung of `UnitReaction` (`0x7253af`, `0x7253c1`): two player-controlled units both
/// carrying the free-for-all bit of `UNIT_FIELD_BYTES_2` byte 1 are hostile whatever their factions.
/// A plain PvP flag has no such rung: a same-faction player flagged for PvP stays friendly.
fn ffa_reaction(
    target: &benilla_protocol::ObjectFields,
    own: &benilla_protocol::ObjectFields,
) -> bool {
    let player_controlled =
        |u: &benilla_protocol::ObjectFields| u.unit_flags() & UNIT_FLAG_PVP_ATTACKABLE != 0;
    player_controlled(target)
        && player_controlled(own)
        && target.unit_byte2_flags() & BYTE2_FFA_PVP != 0
        && own.unit_byte2_flags() & BYTE2_FFA_PVP != 0
}

/// Target `UNIT_FIELD_FLAGS` bits, any one of which makes the attack check refuse; their vanilla
/// names are unconfirmed, so none is used.
const CANNOT_BE_ATTACKED: u32 = 0x2 | 0x80 | 0x1_0000 | 0x10_0000 | 0x200_0000;
/// The cross-flag immunity bits the attack check reads on both sides, each against the other unit's
/// bit 3.
const IMMUNE_TO_PLAYER_CONTROLLED: u32 = 0x100;
const IMMUNE_TO_UNCONTROLLED: u32 = 0x200;
/// `UNIT_FIELD_BYTES_2` byte 1 (`[unit+0xd0]+0x1d1`), the PvP state the attack check (`0x729740`)
/// reads: flagged, the bit a contested zone sets, free-for-all and sanctuary (AzerothCore's
/// `UNIT_BYTE2_FLAG_*`).
const BYTE2_PVP: u8 = 0x1;
const BYTE2_CONTESTED: u8 = 0x2;
const BYTE2_FFA_PVP: u8 = 0x4;
const BYTE2_SANCTUARY: u8 = 0x8;
/// `PLAYER_FLAGS` `0x80000`, which refuses every attack by its holder (`0x72975d`).
const PLAYER_FLAGS_NO_ATTACK: u32 = 0x8_0000;

/// The local player's reaction toward a unit, with the player as `this`. This direction reaches leg
/// 3, which answers a reputation faction by the at-war bit alone, never the standing, so a
/// not-at-war neutral NPC is friendly here and neutral to [`ring_reaction`]: a friendly-category
/// plate with a yellow bar. A reaction the server forces on the target's faction answers ahead of
/// it (`0x725439`). Not applied, only ever making a unit friendlier: the charmed-player case.
pub(crate) fn reaction_from_player(
    factions: Option<&Factions>,
    reputations: &Reputations,
    party: &dyn GroupMembers,
    target_store: Option<&ObjectStore>,
    self_store: Option<&ObjectStore>,
) -> u8 {
    // The player-vs-player rungs run first in both directions.
    if let (Some(target), Some(own)) = (target_store, self_store) {
        match pvp_rungs(&target.0, &own.0, party) {
            PvpRung::Rank(rank) => return rank,
            // `0x71f770` with the player as `this`: the target's controller is not the active
            // player, so its forced, at-war and standing legs never run, only the template
            // comparator, player toward unit.
            PvpRung::Party => {
                let reaction = (|| {
                    let catalog = &factions?.0;
                    let target_tpl = catalog.template(target.0.unit_faction_template()?)?;
                    let self_tpl = catalog.template(own.0.unit_faction_template()?)?;
                    Some(self_tpl.reaction_toward(target_tpl) as u8)
                })();
                return reaction.unwrap_or(Reaction::Neutral as u8);
            }
            PvpRung::None => {}
        }
    }
    let resolved = (|| {
        let catalog = &factions?.0;
        let target_tpl = catalog.template(target_store?.0.unit_faction_template()?)?;
        // A forced reaction, for a player-controlled viewer, returned as it stands (`0x725439`-
        // `0x72544e`): this leg never reaches the generic tail's cap.
        if self_store?.0.unit_flags() & UNIT_FLAG_PVP_ATTACKABLE != 0 {
            if let Some(forced) = reputations.forced_reaction(target_tpl.faction) {
                return Some(u8::try_from(forced).unwrap_or(u8::MAX));
            }
        }
        // Leg 3: a reputation faction answers by the at-war bit alone.
        if let Some(at_war) = at_war_with(catalog, reputations, target_tpl.faction) {
            return Some(if at_war {
                Reaction::Hostile as u8
            } else {
                Reaction::Friendly as u8
            });
        }
        // Leg 4: the template comparator, player toward unit.
        let self_tpl = catalog.template(self_store?.0.unit_faction_template()?)?;
        Some(self_tpl.reaction_toward(target_tpl) as u8)
    })();
    resolved.unwrap_or(Reaction::Neutral as u8)
}

/// Leg 3: whether we are at war with the `Faction.dbc` faction a unit's template names; `None` when
/// it has no reputation slot. The bit is the one the reputation pane's war checkbox writes, so
/// declaring war moves the plate, the cursor and attackability at once. `/reaction` prints it.
pub(crate) fn at_war_with(
    catalog: &benilla_formats::FactionCatalog,
    reputations: &Reputations,
    faction_id: u32,
) -> Option<bool> {
    let info = catalog.reputation_faction(faction_id)?;
    Some(
        usize::try_from(info.rep_index)
            .ok()
            .and_then(|i| reputations.0.get(i))
            .is_some_and(|&(flags, _)| flags & benilla_formats::faction_flags::AT_WAR != 0),
    )
}

/// The interact check from the local player, the world cursor's service gate: bit 25 of
/// `UNIT_FIELD_FLAGS` clear, some `UNIT_NPC_FLAGS`, and both reactions at least neutral,
/// [`ring_reaction`] and [`reaction_from_player`]. Not applied, each only ever making a unit less
/// interactable: the interact check's timed wrapper's gates (charm, alive) and the ghost leg.
pub(crate) fn can_interact_from_player(
    factions: Option<&Factions>,
    reputations: &Reputations,
    party: &dyn GroupMembers,
    target_store: Option<&ObjectStore>,
    self_store: Option<&ObjectStore>,
) -> bool {
    let Some(target) = target_store else {
        return false; // fields not streamed yet
    };
    const UNIT_FLAG_NOT_SELECTABLE: u32 = 1 << 25;
    if target.0.unit_flags() & UNIT_FLAG_NOT_SELECTABLE != 0 || target.0.unit_npc_flags() == 0 {
        return false;
    }
    const NEUTRAL: u8 = Reaction::Neutral as u8;
    ring_reaction(factions, reputations, party, target_store, self_store) >= NEUTRAL
        && reaction_from_player(factions, reputations, party, target_store, self_store) >= NEUTRAL
}

/// The attack check from the local player: [`attack_check`] with us as the attacker.
pub(crate) fn can_attack_from_player(
    factions: Option<&Factions>,
    reputations: &Reputations,
    party: &dyn GroupMembers,
    target_store: Option<&ObjectStore>,
    self_store: Option<&ObjectStore>,
    target_is_player: bool,
) -> bool {
    let (Some(target), Some(own)) = (target_store, self_store) else {
        return false; // fields not streamed yet; the reference's null path refuses too
    };
    attack_check(
        own,
        target,
        target_is_player,
        0,
        || reaction_from_player(factions, reputations, party, target_store, self_store),
        || ring_reaction(factions, reputations, party, target_store, self_store),
    )
}

/// The attack check (`0x729740`), `attacker` upon `target`, every leg in the reference's order.
/// `toward` is the attacker's reaction to the target, `back` the reverse. Not a reaction
/// threshold: an unflagged opposite-faction player on a PvE realm is hostile yet not attackable, a
/// same-faction duel opponent friendly yet attackable. Not applied: the vehicle leg
/// (`0x7298a9`-`0x7298db`) and the controller resolve (`0x729976`), which takes the
/// controller-less arm for a charmed unit.
pub(crate) fn attack_check(
    attacker: &ObjectStore,
    target: &ObjectStore,
    target_is_player: bool,
    attacker_type_flags: u32,
    toward: impl Fn() -> u8,
    back: impl Fn() -> u8,
) -> bool {
    // The actor's own refusal (`0x72975d`).
    if attacker.0.player_flags() & PLAYER_FLAGS_NO_ATTACK != 0 {
        return false;
    }
    let (tflags, oflags) = (target.0.unit_flags(), attacker.0.unit_flags());
    // (a) The ghost gate (`0x729789`): only a creature whose type flags carry `0x2` may attack a
    // ghost player.
    const PLAYER_FLAGS_GHOST: u32 = 0x10;
    if target_is_player
        && target.0.player_flags() & PLAYER_FLAGS_GHOST != 0
        && attacker_type_flags & 0x2 == 0
    {
        return false;
    }
    // (b) Five target-flag disqualifiers.
    if tflags & CANNOT_BE_ATTACKED != 0 {
        return false;
    }
    // (c) The four cross-flag immunity legs.
    let (t_controlled, o_controlled) = (
        tflags & UNIT_FLAG_PVP_ATTACKABLE != 0,
        oflags & UNIT_FLAG_PVP_ATTACKABLE != 0,
    );
    if o_controlled && tflags & IMMUNE_TO_PLAYER_CONTROLLED != 0
        || !o_controlled && tflags & IMMUNE_TO_UNCONTROLLED != 0
        || oflags & IMMUNE_TO_PLAYER_CONTROLLED != 0 && t_controlled
        || oflags & IMMUNE_TO_UNCONTROLLED != 0 && !t_controlled
    {
        return false;
    }
    // (d) The three terminal arms, selected by the two bit-3 flags.
    // "Friendly" to the check (`0x514050`): the reaction, or a raid-unit creature attacking.
    let friendly = || {
        toward() >= Reaction::Friendly as u8
            || attacker_type_flags & super::relations::TYPE_FLAG_TREAT_AS_RAID_UNIT != 0
    };
    let (tbyte, obyte) = (target.0.unit_byte2_flags(), attacker.0.unit_byte2_flags());
    let no_sanctuary = obyte & BYTE2_SANCTUARY == 0 && tbyte & BYTE2_SANCTUARY == 0;
    match (o_controlled, t_controlled) {
        // Neither player-controlled: hostile in either direction suffices.
        (false, false) => toward() <= Reaction::Hostile as u8 || back() <= Reaction::Hostile as u8,
        // Both (`0x72994e`): a friendly reaction refuses; else a live duel; else the target's PvP
        // bit; else both free-for-all; else either side's contested bit. Sanctuary on either
        // side refuses the flag arms (`0x7299b5`–`0x729a0b`).
        (true, true) => {
            if friendly() {
                return false;
            }
            if matches!(duel_rung(&target.0, &attacker.0), DuelRung::Engaged { .. }) {
                return true;
            }
            if tbyte & BYTE2_PVP != 0 {
                no_sanctuary
            } else if obyte & BYTE2_FFA_PVP != 0 && tbyte & BYTE2_FFA_PVP != 0 {
                true
            } else {
                (obyte | tbyte) & BYTE2_CONTESTED != 0 && no_sanctuary
            }
        }
        // Mixed (`0x729a21`): refused when the uncontrolled side is in a sanctuary (`0x729a2d`,
        // `0x729a48`), else attackable when not friendly.
        _ => {
            !(o_controlled && tbyte & BYTE2_SANCTUARY != 0)
                && !(t_controlled && obyte & BYTE2_SANCTUARY != 0)
                && !friendly()
        }
    }
}

/// `0x7251c0`, `a`'s reaction toward `b`, for any two held units; `me` is the active player's
/// guid. The forced, at-war and standing legs run only on a side we control (`0x7253ca`,
/// `0x71f7ee`), and the party rung only for a pair with one of ours (`0x72528e`).
pub(crate) fn reaction_between(
    factions: Option<&Factions>,
    reputations: &Reputations,
    party: &dyn GroupMembers,
    a: &ObjectStore,
    b: &ObjectStore,
    me: Option<u64>,
) -> u8 {
    let ours =
        |u: &ObjectStore| me.is_some() && (u.0.object_guid() == me || controller(&u.0) == me);
    if ours(a) {
        return reaction_from_player(factions, reputations, party, Some(b), Some(a));
    }
    if ours(b) {
        return ring_reaction(factions, reputations, party, Some(a), Some(b));
    }
    if let PvpRung::Rank(rank) = pvp_rungs(&b.0, &a.0, &NoGroup) {
        return rank;
    }
    let comparator = (|| {
        let catalog = &factions?.0;
        let from = catalog.template(a.0.unit_faction_template()?)?;
        let to = catalog.template(b.0.unit_faction_template()?)?;
        Some(from.reaction_toward(to) as u8)
    })();
    comparator.unwrap_or(Reaction::Neutral as u8)
}

/// A unit's `FactionTemplate` faction-group mask (`row + 0xc`), the one number the cooperation
/// check compares: 3 on every Alliance race row, 5 on every Horde one. `/reaction` prints it.
pub(crate) fn faction_group_mask(
    factions: Option<&Factions>,
    store: Option<&ObjectStore>,
) -> Option<u32> {
    let catalog = &factions?.0;
    Some(
        catalog
            .template(store?.0.unit_faction_template()?)?
            .group_mask,
    )
}

/// The whole cooperation test from the local player (`0x729b30`): never with itself (`0x729b36`), never with either side charmed (`0x729b4a`, `0x729b58`), never across faction-group masks when both template rows are held (`0x729b9f`-`0x729baf`), and then only a unit the attack test refuses (`0x729bb5`).
pub(crate) fn cooperates_with_player(
    factions: Option<&Factions>,
    reputations: &Reputations,
    party: &dyn GroupMembers,
    target_store: Option<&ObjectStore>,
    self_store: Option<&ObjectStore>,
    target_is_player: bool,
) -> bool {
    let (Some(target), Some(own)) = (target_store, self_store) else {
        return false;
    };
    if std::ptr::eq(target, own) {
        return false;
    }
    if target.0.unit_charmed_by().is_some_and(|g| g != 0)
        || own.0.unit_charmed_by().is_some_and(|g| g != 0)
    {
        return false;
    }
    let mask = |store| faction_group_mask(factions, Some(store));
    if let (Some(theirs), Some(ours)) = (mask(target), mask(own)) {
        if theirs != ours {
            return false;
        }
    }
    !can_attack_from_player(
        factions,
        reputations,
        party,
        target_store,
        self_store,
        target_is_player,
    )
}

/// The V-plate category: `true` is the friendly bucket (Shift-V, bit `0x8`), `false` the enemy one
/// (V, bit `0x1`). A unit is friendly when the attack check refuses it, and a player only when the
/// cooperation check (`0x729b30`) also passes; no reaction rank takes part.
pub(crate) fn plate_is_friendly(
    factions: Option<&Factions>,
    reputations: &Reputations,
    party: &dyn GroupMembers,
    target_store: Option<&ObjectStore>,
    self_store: Option<&ObjectStore>,
    target_is_player: bool,
) -> bool {
    if target_is_player {
        cooperates_with_player(factions, reputations, party, target_store, self_store, true)
    } else {
        !can_attack_from_player(
            factions,
            reputations,
            party,
            target_store,
            self_store,
            false,
        )
    }
}

/// Why [`duel_reaction`]'s rung did or did not fire, with the values it judged; `/reaction` prints
/// it from this same walk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DuelRung {
    /// A side lacks `UNIT_FIELD_FLAGS` bit 3, so no player-vs-player rung runs.
    NotPlayerControlled { own: bool, target: bool },
    /// `PLAYER_DUEL_TEAM` is 0 on a side: no duel, or its countdown has not ended.
    NoTeam { own: u32, target: u32 },
    /// Both have a team but are not duelling each other, or the arbiter has not streamed.
    ArbiterMismatch { own: u64, target: u64 },
    /// The rung fires: 1 (hostile) on opposing teams, 4 (friendly) on one team.
    Engaged {
        rank: u8,
        own_team: u32,
        target_team: u32,
    },
}

/// The duel rung's walk, reporting the gate that decided.
pub(crate) fn duel_rung(
    target: &benilla_protocol::ObjectFields,
    own: &benilla_protocol::ObjectFields,
) -> DuelRung {
    let own_pc = own.unit_flags() & UNIT_FLAG_PVP_ATTACKABLE != 0;
    let target_pc = target.unit_flags() & UNIT_FLAG_PVP_ATTACKABLE != 0;
    if !own_pc || !target_pc {
        return DuelRung::NotPlayerControlled {
            own: own_pc,
            target: target_pc,
        };
    }
    let own_team = own.player_duel_team();
    let target_team = target.player_duel_team();
    if own_team == 0 || target_team == 0 {
        return DuelRung::NoTeam {
            own: own_team,
            target: target_team,
        };
    }
    let arbiter = own.player_duel_arbiter();
    let target_arbiter = target.player_duel_arbiter();
    if arbiter == 0 || arbiter != target_arbiter {
        return DuelRung::ArbiterMismatch {
            own: arbiter,
            target: target_arbiter,
        };
    }
    DuelRung::Engaged {
        rank: if own_team == target_team {
            Reaction::Friendly as u8
        } else {
            Reaction::Hostile as u8
        },
        own_team,
        target_team,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        can_attack_from_player, cooperates_with_player, plate_is_friendly, ring_reaction, Factions,
        NoGroup, UNIT_FLAG_PVP_ATTACKABLE,
    };

    /// The pet ring lasts from the stamp to 999 ms after it (`0x725c57`, `0x725c65`), and needs a
    /// stamp: a unit's constructor starts it a full window back (`0x73fbba`).
    #[test]
    fn the_pet_ring_lasts_one_second_from_the_stamp() {
        use super::{pet_ring_elapsed, TargetMovedAt};
        let at = Some(TargetMovedAt(5_000));
        assert_eq!(pet_ring_elapsed(4_999, at), None, "before the stamp");
        assert_eq!(pet_ring_elapsed(5_000, at), Some(0));
        assert_eq!(pet_ring_elapsed(5_999, at), Some(999));
        assert_eq!(pet_ring_elapsed(6_000, at), None, "a second on");
        assert_eq!(pet_ring_elapsed(5_500, None), None, "no stamp");
    }

    /// The pet ring closes from `1.5 R + 2.3` to `R` as the cube of the time left, and its alpha
    /// byte rises as `255 (4t)^2`, holds 255 from a quarter in to three quarters in, and falls as
    /// `255 (1 - (4 (t - 0.75))^2)`, truncated (`0x725c76`-`0x725d46`).
    #[test]
    fn the_pet_ring_closes_in_and_fades_in_and_out() {
        use super::pet_ring_shape;
        let close = |a: f32, b: f32| (a - b).abs() < 1e-4;
        let (r, a) = pet_ring_shape(2.0, 0);
        assert!(close(r, 5.3), "1.5 * 2 + 2.3: {r}");
        assert_eq!(a, 0.0);
        let (r, _) = pet_ring_shape(2.0, 500);
        assert!(close(r, 2.0 + 3.3 * 0.125), "{r}");
        let (r, _) = pet_ring_shape(0.0, 900);
        assert!(close(r, 2.3 * 0.001), "{r}");
        let byte = |ms| (pet_ring_shape(1.0, ms).1 * 255.0).round() as u32;
        assert_eq!(byte(100), 40, "255 * 0.16 = 40.8, truncated");
        assert_eq!(byte(249), 252);
        assert_eq!(byte(250), 255);
        assert_eq!(byte(750), 255);
        assert_eq!(byte(800), 244, "255 * (1 - 0.2^2) = 244.8, truncated");
        assert_eq!(byte(999), 2, "255 * (1 - 0.996^2) = 2.03");
    }

    /// The pet ring's box reaches two radii up and down from the feet and one across, the
    /// reference's half-heights `(r, r, 2r)` (`0x725d4b`-`0x725d62`), with the selection ring's
    /// square, turn and mode.
    #[test]
    fn the_pet_rings_box_reaches_two_radii_up_and_down() {
        let feet = bevy::prelude::Vec3::new(1.0, 2.0, 3.0);
        let ring = super::ring_frame(feet, 1.5, 0.3);
        let pet = super::pet_ring_frame(feet, 1.5, 0.3);
        assert_eq!((pet.min_y, pet.max_y), (-3.0, 3.0));
        assert_eq!(
            (pet.min_x, pet.max_x, pet.min_z, pet.max_z),
            (-1.5, 1.5, -1.5, 1.5)
        );
        assert_eq!(
            (pet.center, pet.sin, pet.cos),
            (ring.center, ring.sin, ring.cos)
        );
        assert!(pet.lifts && !pet.down_faces, "mode 1 too (`0x725db1`)");
    }

    /// Either dword of `UNIT_FIELD_TARGET` moving stamps its unit with the frame clock
    /// (`0x716900`); another field, or another class's same index, stamps nothing.
    #[test]
    fn a_moved_target_field_stamps_its_unit() {
        use benilla_protocol::field::{FIELD_UNIT_HEALTH, FIELD_UNIT_TARGET};
        use benilla_protocol::messages::ObjectType;
        use bevy::prelude::*;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_message::<benilla_session::net::FieldChanged>()
            .add_systems(Update, super::stamp_target_moves);
        let mut edge = |index: u16, kind: ObjectType| {
            let entity = app.world_mut().spawn_empty().id();
            app.world_mut()
                .write_message(benilla_session::net::FieldChanged {
                    entity,
                    guid: 1,
                    kind,
                    index,
                    old: 0,
                    new: 9,
                });
            app.update();
            app.world().get::<super::TargetMovedAt>(entity).is_some()
        };
        assert!(edge(FIELD_UNIT_TARGET, ObjectType::Unit), "low dword");
        assert!(
            edge(FIELD_UNIT_TARGET + 1, ObjectType::Player),
            "high dword, a player"
        );
        assert!(!edge(FIELD_UNIT_HEALTH, ObjectType::Unit), "another field");
        assert!(
            !edge(FIELD_UNIT_TARGET, ObjectType::GameObject),
            "not a unit block"
        );
    }

    /// One `update_pet_ring` pass at 5300 ms over flat ground. Our character's descriptor holds
    /// `charm` and `summon`, the units in `stamped` moved their target at 5000 ms, and the pet
    /// list's head targets `target`; we and the summoned pet target [`OTHER`] all along. Where the
    /// ring lies, when it is shown.
    fn pet_ring_at(
        charm: u64,
        summon: u64,
        stamped: &[u64],
        target: u64,
    ) -> Option<bevy::prelude::Vec3> {
        use benilla_protocol::field::{
            FIELD_OBJECT_TYPE, FIELD_UNIT_CHARM, FIELD_UNIT_SUMMON, FIELD_UNIT_TARGET,
        };
        use benilla_protocol::messages::ObjectType;
        use benilla_protocol::ObjectFields;
        use benilla_session::net::{Guid, GuidIndex, ObjectStore, SelfGuid, SelfPlayer};
        use bevy::ecs::system::RunSystemOnce;
        use bevy::prelude::*;

        let mut world = World::new();
        let mut map = benilla_world::terrain_stream::FacetMap::default();
        map.add_floor(Vec3::ZERO, 50.0);
        world.insert_resource(map);
        let mut time = Time::<()>::default();
        time.advance_by(std::time::Duration::from_millis(5_300));
        world.insert_resource(time);
        world.init_resource::<super::PetRingState>();
        let mut index = GuidIndex::default();
        let units = [
            (
                ME,
                0.0,
                0x19,
                vec![
                    (FIELD_UNIT_CHARM, charm as u32),
                    (FIELD_UNIT_SUMMON, summon as u32),
                    (FIELD_UNIT_TARGET, OTHER as u32),
                ],
            ),
            (HEAD, 2.0, 0x9, vec![(FIELD_UNIT_TARGET, target as u32)]),
            (CHARMED, 4.0, 0x9, vec![]),
            (SUMMONED, 6.0, 0x9, vec![(FIELD_UNIT_TARGET, OTHER as u32)]),
            (MOB, 8.0, 0x9, vec![]),
            (OTHER, 10.0, 0x9, vec![]),
        ];
        for (guid, x, kind, mut fields) in units {
            fields.push((FIELD_OBJECT_TYPE, kind));
            let class = if guid == ME {
                ObjectType::Player
            } else {
                ObjectType::Unit
            };
            let mut unit = world.spawn((
                Guid(guid),
                Transform::from_xyz(x, 0.0, 0.0),
                ObjectStore(ObjectFields::from_pairs(&fields).into_created(class)),
            ));
            if guid == ME {
                unit.insert(SelfPlayer);
            }
            if stamped.contains(&guid) {
                unit.insert(super::TargetMovedAt(5_000));
            }
            let entity = unit.id();
            index.0.insert(guid, entity);
        }
        world.insert_resource(index);
        world.insert_resource(SelfGuid(Some(ME)));
        world.insert_resource(crate::windows::pet::PetList(vec![HEAD]));
        world.run_system_once(super::update_pet_ring).unwrap();
        let ring = world.resource::<super::PetRingState>();
        ring.shown.then_some(ring.feet)
    }

    const ME: u64 = 1;
    const HEAD: u64 = 2;
    const CHARMED: u64 = 3;
    const SUMMONED: u64 = 4;
    const MOB: u64 = 5;
    const OTHER: u64 = 6;
    /// A guid that no object answers to.
    const MISSING: u64 = 99;

    /// The ring lies under the target of the head of our pet list (`0x5d33c0`), not ours nor the
    /// summoned pet's, and never under our own character (`0x743f24`-`0x743f37`).
    #[test]
    fn the_pet_ring_lies_under_the_pet_list_heads_target_never_ours() {
        let at = |target| pet_ring_at(0, SUMMONED, &[SUMMONED], target).map(|p| p.x);
        assert_eq!(at(MOB), Some(8.0), "the head's target");
        assert_eq!(at(CHARMED), Some(4.0), "another of the head's targets");
        assert_eq!(at(ME), None, "our own character");
        assert_eq!(at(0), None, "no target");
    }

    /// The window is the stamp of the pet on our descriptor, `UNIT_FIELD_CHARM` before
    /// `UNIT_FIELD_SUMMON` (`0x725c11`-`0x725c22`).
    #[test]
    fn the_pet_rings_window_is_the_charms_stamp_before_the_summons() {
        let shown =
            |charm, summon, stamped: &[u64]| pet_ring_at(charm, summon, stamped, MOB).is_some();
        assert!(shown(0, SUMMONED, &[SUMMONED]), "the summon, with no charm");
        assert!(
            !shown(0, SUMMONED, &[CHARMED]),
            "a stamp on a unit we do not hold"
        );
        assert!(shown(CHARMED, SUMMONED, &[CHARMED]), "the charm");
        assert!(
            !shown(CHARMED, SUMMONED, &[SUMMONED]),
            "the charm comes first"
        );
        assert!(!shown(0, 0, &[CHARMED, SUMMONED]), "no pet");
        assert!(
            !shown(MISSING, SUMMONED, &[SUMMONED]),
            "a charm with no object draws none, and does not fall back to the summon"
        );
    }

    /// `push_ring` draws the pet ring with the UI hidden and `ObjectSelectionCircle` at 0
    /// (`0x725bf0` reads neither; `0x743ef9` gates only the target's ring).
    #[test]
    fn the_pet_ring_draws_with_the_ui_hidden_and_the_circle_off() {
        use benilla_world::particles::buffer::EffectVertex;
        let corner = EffectVertex {
            pos: [0.0; 3],
            uv: [0.0; 2],
            color: [1.0; 4],
        };
        let drawn = |ui: bool, circle: bool, shown: bool| {
            rings_drawn(false, false, |world| {
                world.insert_resource(crate::ui_host::script::WorldUiShown(ui));
                world.insert_resource(super::super::SelectionCircle(circle));
                world.insert_resource(super::PetRingState {
                    verts: vec![corner; 3],
                    alpha: 1.0,
                    shown,
                    ..Default::default()
                });
            })
        };
        for (ui, circle) in [(true, true), (false, true), (true, false), (false, false)] {
            assert_eq!(
                drawn(ui, circle, true),
                3,
                "UI {ui}, ObjectSelectionCircle {circle}"
            );
        }
        assert_eq!(drawn(true, true, false), 0, "not shown");
    }

    /// The selection ring and the click-to-move ring have mode 1 (`0x725a6d`, `0x727716`): bit 0,
    /// so they land on the lifts in a building (`0x7e35f6`), and not on faces that point down.
    #[test]
    fn the_rings_land_on_lifts() {
        let frame = super::ring_frame(bevy::prelude::Vec3::ZERO, 1.0, 0.3);
        assert!(frame.lifts);
        assert!(!frame.down_faces);
    }

    /// A reaction forced on the target's faction answers both directions ahead of every other leg
    /// for a player-controlled viewer, and not for one without the flag (`0x71f822`, `0x725439`).
    /// The pulse: 0.625 yd at the period's start, 0.75 a quarter in, 0.5 three quarters in.
    #[test]
    fn the_destination_ring_pulses_between_half_and_three_quarters_of_a_yard() {
        assert!((super::move_ring_radius(0) - 0.625).abs() < 1e-5);
        assert!((super::move_ring_radius(125) - 0.75).abs() < 1e-5);
        assert!((super::move_ring_radius(250) - 0.625).abs() < 1e-5);
        assert!((super::move_ring_radius(375) - 0.5).abs() < 1e-5);
        assert!((super::move_ring_radius(500) - 0.625).abs() < 1e-5);
    }

    /// The rings pass mode 1 (`0x725a6d`, `0x727716`), without the bit that keeps the faces that
    /// point down: a ceiling in the box takes none.
    #[test]
    fn a_ring_leaves_out_a_face_that_points_down() {
        use bevy::ecs::system::RunSystemOnce;
        use bevy::prelude::*;
        let landed = |face: [usize; 3]| {
            let corners = [
                Vec3::new(-9.0, 0.5, -9.0),
                Vec3::new(9.0, 0.5, -9.0),
                Vec3::new(0.0, 0.5, 9.0),
            ];
            let mut map = benilla_world::terrain_stream::FacetMap::default();
            map.add_faces(&[face.map(|i| corners[i])], 0x20);
            let mut world = World::new();
            world.insert_resource(map);
            world
                .run_system_once(|decals: super::WorldDecal| {
                    super::project_ring(&mut Vec::new(), &decals, Vec3::ZERO, 1.0, 0.0)
                })
                .unwrap()
        };
        assert!(landed([0, 2, 1]), "a floor");
        assert!(!landed([0, 1, 2]), "a ceiling");
    }

    /// Both rings turn with the camera (`0x744150`), wherever it looks: their texture's top lies away
    /// from the viewer, and its left edge at the viewer's right (`0x7e2eb0`).
    #[test]
    fn a_rings_texture_lies_mirrored_before_the_viewer() {
        use bevy::ecs::system::RunSystemOnce;
        use bevy::prelude::*;

        let (mut app, mob, _rx) = teardown::client_with_selected_mob();
        let world = app.world_mut();
        let feet = world.get::<Transform>(mob).unwrap().translation;
        world.init_resource::<crate::player::Player>();
        world.resource_mut::<crate::player::Approach>().enabled = true;
        assert!(world
            .run_system_once(
                move |mut auto: crate::player::AutoMove| auto.walk_to_ground(feet + Vec3::X)
            )
            .unwrap());
        world
            .get_resource_or_init::<benilla_world::terrain_stream::FacetMap>()
            .add_floor(feet, 20.0);
        let camera = world
            .spawn((super::WorldCamera, GlobalTransform::default()))
            .id();
        // The way the camera looks, and the viewer's left: north, west, south, east, between.
        let d = std::f32::consts::FRAC_1_SQRT_2;
        for (ahead, left) in [
            (Vec3::NEG_Z, Vec3::NEG_X),
            (Vec3::NEG_X, Vec3::Z),
            (Vec3::Z, Vec3::X),
            (Vec3::X, Vec3::NEG_Z),
            (Vec3::new(-d, 0.0, -d), Vec3::new(-d, 0.0, d)),
        ] {
            let eye = Transform::default().looking_to(ahead - Vec3::Y * 0.5, Vec3::Y);
            *world.get_mut::<GlobalTransform>(camera).unwrap() = eye.into();
            super::update_ring(world);
            let rings = [
                &world.resource::<super::RingState>().verts,
                &world.resource::<super::MoveRingState>().verts,
            ];
            for (ring, verts) in ["selection", "destination"].into_iter().zip(rings) {
                // The corner of the ring that lies furthest one way.
                let uv = |way: Vec3| {
                    let reach = |v: &&super::EffectVertex| Vec3::from(v.pos).dot(way);
                    let furthest = verts
                        .iter()
                        .max_by(|a, b| reach(a).total_cmp(&reach(b)))
                        .expect(ring);
                    furthest.uv.map(f32::round)
                };
                let case = format!("{ring} ring, looking to {ahead}");
                assert_eq!(uv(ahead + left), [1.0, 0.0], "far left: {case}");
                assert_eq!(uv(ahead - left), [0.0, 0.0], "far right: {case}");
                assert_eq!(uv(left - ahead), [1.0, 1.0], "near left: {case}");
                assert_eq!(uv(-left - ahead), [0.0, 1.0], "near right: {case}");
            }
        }
    }

    /// Both rings land on a GameObject's world model (`0x7a6997`), not on a hidden one
    /// (`0x7a6a11`), and are gathered again at every draw (`0x7e35f0`): under a target that stands
    /// still the selection ring follows a deck that arrives, moves, hides, shows and leaves, and a
    /// ship that sails elsewhere leaves its projection as it is.
    #[test]
    fn the_rings_follow_a_deck_under_a_still_target() {
        use benilla_world::terrain_stream::FacetMap;
        use bevy::ecs::system::RunSystemOnce;
        use bevy::prelude::*;

        let (mut app, mob, _rx) = teardown::client_with_selected_mob();
        let world = app.world_mut();
        let feet = world.get::<Transform>(mob).unwrap().translation;
        world.init_resource::<crate::player::Player>();
        world.resource_mut::<crate::player::Approach>().enabled = true;
        assert!(world
            .run_system_once(
                move |mut auto: crate::player::AutoMove| auto.walk_to_ground(feet + Vec3::X)
            )
            .unwrap());
        // The heights above the feet that the selection and the destination ring lie at.
        let heights = |world: &mut World| {
            super::update_ring(world);
            let at = |verts: &[super::EffectVertex]| {
                let mut at: Vec<i32> = verts
                    .iter()
                    .map(|v| ((v.pos[1] - feet.y) * 100.0).round() as i32)
                    .collect();
                at.dedup();
                at
            };
            let (ring, walk) = (
                world.resource::<super::RingState>(),
                world.resource::<super::MoveRingState>(),
            );
            assert_eq!(ring.shown, !ring.verts.is_empty());
            [at(&ring.verts), at(&walk.verts)]
        };
        let none: [Vec<i32>; 2] = Default::default();
        let both = |y: i32| [vec![y], vec![y]];
        assert_eq!(heights(world), none, "no ground");
        // The ship that comes under the target, and one that sails elsewhere.
        const SHIP: u64 = 1;
        const OTHER: u64 = 2;
        let put = |world: &mut World, guid: u64, x: f32, y: f32, shown: bool| {
            let pose = Transform::from_translation(feet + Vec3::new(x, y, 0.0));
            let mut map = world.get_resource_or_init::<FacetMap>();
            map.put_deck(guid, 20.0, pose, shown);
        };
        put(world, SHIP, 0.0, 0.5, true);
        assert_eq!(heights(world), both(50), "arrived");
        put(world, SHIP, 0.0, 0.25, true);
        assert_eq!(heights(world), both(25), "moved");
        put(world, SHIP, 0.0, 0.25, false);
        assert_eq!(heights(world), none, "hidden");
        put(world, SHIP, 0.0, 0.25, true);
        assert_eq!(heights(world), both(25), "shown again");

        // A mark in the cached triangles, which a new projection takes away.
        put(world, OTHER, 300.0, 0.0, true);
        world.resource_mut::<super::RingState>().verts[0].uv = [9.0; 2];
        let marked = |world: &mut World| {
            super::update_ring(world);
            world.resource::<super::RingState>().verts[0].uv == [9.0; 2]
        };
        for x in [280.0, 100.0] {
            put(world, OTHER, x, 0.0, true);
            assert!(marked(world), "a ship {x} yards off");
        }
        put(world, OTHER, 15.0, 0.0, true);
        assert!(!marked(world), "the ship under the target");
        for guid in [OTHER, SHIP] {
            world.resource_mut::<FacetMap>().take_object(guid);
        }
        assert_eq!(heights(world), none, "left");
    }

    /// A rider's ring is by its box and its mount's together (`0x71eddc`), and a unit's with no
    /// rows by the empty box.
    #[test]
    fn a_mounted_units_ring_is_by_both_boxes() {
        use benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
        const RIDER: u32 = 7;
        const MOUNT: u32 = 9;
        let creatures = crate::units::entities::Creatures::from_catalog(
            benilla_formats::CreatureCatalog::from_geo_boxes([
                (RIDER, 0.0, [[-0.4, -2.0, 0.0], [0.4, 2.0, 2.0]]),
                (MOUNT, 1.5, [[-2.0, -0.5, 0.0], [1.0, 0.5, 1.8]]),
            ]),
        );
        let store = |mount: u32| {
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                FIELD_UNIT_MOUNTDISPLAYID,
                mount,
            )]))
        };
        let ring = |mount: u32| {
            super::unit_ring_radius(Some(&creatures), Some(RIDER), Some(&store(mount)), 1.5)
        };
        // Joined: 3 by 4.
        assert!((ring(MOUNT) - 3.75_f32.sqrt()).abs() < 1e-4);
        assert!((ring(0) - (0.75 * 0.8_f32.hypot(4.0)).sqrt()).abs() < 1e-4);
        assert_eq!(super::unit_ring_radius(None, Some(RIDER), None, 1.5), 1.2);
    }

    #[test]
    fn a_forced_reaction_answers_ahead_of_the_comparator() {
        use benilla_protocol::ObjectFields;
        use benilla_session::net::{ObjectStore, Reputations};

        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let factions = Factions(benilla_formats::load_faction_catalog(&mut chain).expect("dbc"));
        // A Chicken, template 31: neutral by the comparator.
        let chicken = ObjectStore(ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE,
            31,
        )]));
        let me = ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 1),
            (
                benilla_protocol::field::FIELD_UNIT_FLAGS,
                UNIT_FLAG_PVP_ATTACKABLE,
            ),
        ]));
        let faction = factions.0.template(31).expect("template 31").faction;
        let forced = Reputations(
            Vec::new(),
            vec![(faction + 1, 4), (faction, 1)],
            Default::default(),
        );
        let both = |reps: &Reputations, me: &ObjectStore| {
            (
                ring_reaction(Some(&factions), reps, &NoGroup, Some(&chicken), Some(me)),
                super::reaction_from_player(
                    Some(&factions),
                    reps,
                    &NoGroup,
                    Some(&chicken),
                    Some(me),
                ),
            )
        };
        assert_eq!(both(&Reputations::default(), &me), (3, 3));
        assert_eq!(both(&forced, &me), (1, 1), "hostile by force");
        let uncontrolled = ObjectStore(ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE,
            1,
        )]));
        assert_eq!(
            both(&forced, &uncontrolled),
            (3, 3),
            "no flag 0x8, no forced leg"
        );
    }

    /// `0x7251c0` caps only its generic tail, at Exalted (`0x7254cb`). A reaction forced above
    /// Exalted reads 7 there, but the party rung's leg (`0x725333`) and the player-as-`this`
    /// forced leg (`0x725445`) return it as it stands, and `UnitReaction` adds one to it.
    #[test]
    fn only_the_generic_tail_caps_a_forced_reaction_at_exalted() {
        use super::GroupMembers;
        use benilla_protocol::field::{
            FIELD_OBJECT_GUID, FIELD_OBJECT_TYPE, FIELD_UNIT_FACTIONTEMPLATE, FIELD_UNIT_FLAGS,
        };
        use benilla_protocol::ObjectFields;
        use benilla_session::net::{ObjectStore, Reputations};

        struct Mate(u64);
        impl GroupMembers for Mate {
            fn is_member(&self, guid: u64) -> bool {
                guid == self.0
            }
        }

        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let factions = Factions(benilla_formats::load_faction_catalog(&mut chain).expect("dbc"));
        let player = |guid: u32, template: u32| {
            ObjectStore(ObjectFields::from_pairs(&[
                (FIELD_OBJECT_GUID, guid),
                (FIELD_OBJECT_TYPE, 0x19),
                (FIELD_UNIT_FACTIONTEMPLATE, template),
                (FIELD_UNIT_FLAGS, UNIT_FLAG_PVP_ATTACKABLE),
            ]))
        };
        let me = player(7, 1);
        // A grouped player of the Chicken's template 31, whose faction the server forces to 9.
        let mate = player(8, 31);
        let chicken = ObjectStore(ObjectFields::from_pairs(&[(
            FIELD_UNIT_FACTIONTEMPLATE,
            31,
        )]));
        let faction = factions.0.template(31).expect("template 31").faction;
        let forced = Reputations(Vec::new(), vec![(faction, 9)], Default::default());
        let ring = |who: &ObjectStore, party: &dyn GroupMembers| {
            ring_reaction(Some(&factions), &forced, party, Some(who), Some(&me))
        };
        assert_eq!(ring(&mate, &Mate(8)), 9, "the party leg");
        assert_eq!(ring(&mate, &NoGroup), 7, "ungrouped: the tail");
        assert_eq!(ring(&chicken, &NoGroup), 7, "an NPC: the tail");
        let from_player = super::reaction_from_player(
            Some(&factions),
            &forced,
            &NoGroup,
            Some(&chicken),
            Some(&me),
        );
        assert_eq!(from_player, 9, "the player as the asker");
        assert_eq!(
            crate::windows::unit::unit_reaction(
                Some(&factions),
                &forced,
                &Mate(8),
                &mate,
                Some(&me)
            ),
            10,
            "UnitReaction adds one with no clamp"
        );
    }

    /// The emissary's rank stays neutral, which paints its bar yellow, while its plate category is
    /// friendly: the two run the reaction in opposite directions.
    #[test]
    fn the_plate_category_reproduces_the_reference_on_the_real_dbc() {
        use benilla_protocol::ObjectFields;
        use benilla_session::net::{ObjectStore, Reputations};

        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let factions = Factions(benilla_formats::load_faction_catalog(&mut chain).expect("dbc"));
        // Field indices: 35 = UNIT_FIELD_FACTIONTEMPLATE, 46 = UNIT_FIELD_FLAGS.
        let unit = |tpl: u32| {
            ObjectStore(ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE,
                tpl,
            )]))
        };
        // Us: a player-controlled Human, faction template 1.
        let me = ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 1),
            (
                benilla_protocol::field::FIELD_UNIT_FLAGS,
                UNIT_FLAG_PVP_ATTACKABLE,
            ),
        ]));
        let quiet = Reputations::default(); // nothing at war
        let category = |unit: &ObjectStore, reps: &Reputations| {
            plate_is_friendly(
                Some(&factions),
                reps,
                &NoGroup,
                Some(unit),
                Some(&me),
                false,
            )
        };
        let rank = |unit: &ObjectStore, reps: &Reputations| {
            ring_reaction(Some(&factions), reps, &NoGroup, Some(unit), Some(&me))
        };

        // A Chicken, template 31 with no reputation slot: neutral, attackable, the enemy bucket.
        let chicken = unit(31);
        assert!(!category(&chicken, &quiet), "a critter is enemy-category");
        assert_eq!(rank(&chicken, &quiet), 3, "and its bar is neutral yellow");

        // A League of Arathor Emissary, template 1577, reputation slot 53, not at war.
        let emissary = unit(1577);
        assert!(category(&emissary, &quiet), "friendly-category at neutral");
        assert_eq!(
            rank(&emissary, &quiet),
            3,
            "…while the BAR stays yellow: the two halves run the reaction in opposite \
             directions, and this disagreement is the reference's own"
        );

        // Booty Bay, template 120: the comparator says 3, so only the at-war leg makes it friendly.
        let goblin = unit(120);
        assert!(category(&goblin, &quiet), "Booty Bay: friendly, not at war");
        let mut slots = vec![(0u8, 0i32); 64];
        slots[1] = (benilla_formats::faction_flags::AT_WAR, 0); // Booty Bay = slot 1
        let at_war = Reputations(slots, Vec::new(), Default::default());
        assert!(!category(&goblin, &at_war), "at war → enemy category");
        assert!(
            category(&emissary, &at_war),
            "…and only that faction's own bit moves"
        );

        // A Stormwind guard, template 12, faction 72, slot 19: friendly by both routes once the
        // world entry has stored the slot's base.
        let mut entered = Reputations::default();
        entered.2 .0[19] = (72, 4000);
        assert!(category(&unit(12), &entered));
        assert_eq!(rank(&unit(12), &entered), 4);
    }

    /// The reputation leg walks the whole ladder: a Stormwind unit reads 6 to a Revered human and 7
    /// to an Exalted one (`0x5d0647`), as the generic tail's cap (`0x7254cb`) is Exalted itself.
    #[test]
    fn the_reputation_rank_reaches_exalted() {
        use crate::target::stormwind_fixture;
        use benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE;
        use benilla_protocol::ObjectFields;
        use benilla_session::net::ObjectStore;

        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let me = ObjectStore(ObjectFields::from_pairs(
            &crate::target::human_warrior_fields(),
        ));
        // Both sides of the Honored, Revered and Exalted thresholds, and the wire's own ceiling.
        for (total, want) in [
            (8_999, 4),
            (9_000, 5),
            (20_999, 5),
            (21_000, 6),
            (41_999, 6),
            (42_000, 7),
            (42_999, 7),
        ] {
            let (factions, template, reps) = stormwind_fixture(&mut chain, total);
            let unit = ObjectStore(ObjectFields::from_pairs(&[(
                FIELD_UNIT_FACTIONTEMPLATE,
                template,
            )]));
            assert_eq!(
                ring_reaction(Some(&factions), &reps, &NoGroup, Some(&unit), Some(&me)),
                want,
                "standing {total}"
            );
        }
    }

    /// Cenarion Circle, faction 609 with reputation slot 36: not at war, its NPCs are neither
    /// attackable nor, without a service bit, interactable, while the rank stays neutral.
    #[test]
    fn a_not_at_war_cenarion_circle_npc_takes_no_cursor_at_neutral() {
        use benilla_protocol::ObjectFields;
        use benilla_session::net::{ObjectStore, Reputations};

        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let factions = Factions(benilla_formats::load_faction_catalog(&mut chain).expect("dbc"));
        // 35 = UNIT_FIELD_FACTIONTEMPLATE, 46 = UNIT_FIELD_FLAGS, 147 = UNIT_NPC_FLAGS.
        let npc = |tpl: u32, npc_flags: u32| {
            ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, tpl),
                (benilla_protocol::field::FIELD_UNIT_NPC_FLAGS, npc_flags),
            ]))
        };
        let me = ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 1), // Human
            (
                benilla_protocol::field::FIELD_UNIT_FLAGS,
                UNIT_FLAG_PVP_ATTACKABLE,
            ),
        ]));
        let quiet = Reputations::default(); // nothing at war
        let mut slots = vec![(0u8, 0i32); 64];
        slots[36] = (benilla_formats::faction_flags::AT_WAR, 0); // Cenarion Circle = slot 36
        let at_war = Reputations(slots, Vec::new(), Default::default());

        let attackable = |u: &ObjectStore, r: &Reputations| {
            can_attack_from_player(Some(&factions), r, &NoGroup, Some(u), Some(&me), false)
        };
        let interactable = |u: &ObjectStore, r: &Reputations| {
            crate::target::ring::can_interact_from_player(
                Some(&factions),
                r,
                &NoGroup,
                Some(u),
                Some(&me),
            )
        };

        // Template 996, faction 609, with no service bit.
        let silent = npc(996, 0);
        assert_eq!(
            ring_reaction(Some(&factions), &quiet, &NoGroup, Some(&silent), Some(&me)),
            3,
            "neutral standing — the ring and the bar are RIGHT and must not move"
        );
        assert!(
            !attackable(&silent, &quiet),
            "not at war → the attack check says no: the sword was the bug"
        );
        assert!(
            !interactable(&silent, &quiet),
            "and with no service bit it is not interactable either → the cursor CLEARS to Point"
        );

        // One that gossips keeps its speech bubble.
        let gossip = npc(996, crate::target::cursor_mode::npc_flags::GOSSIP);
        assert!(interactable(&gossip, &quiet), "gossip NPC still talks");
        assert!(!attackable(&gossip, &quiet));

        // At war: the gossiper leaves the ladder, the silent one takes the sword.
        assert!(
            attackable(&silent, &at_war),
            "at war → the sword is correct"
        );
        assert!(attackable(&gossip, &at_war));
        assert!(
            !interactable(&gossip, &at_war),
            "at war → no more gossip cursor; the reference leaves the ladder entirely"
        );
        assert_eq!(
            ring_reaction(Some(&factions), &at_war, &NoGroup, Some(&silent), Some(&me)),
            3,
            "the STANDING is still neutral — at-war does not touch the bar"
        );

        // A Chicken, template 31 with no reputation slot, still takes the sword.
        let chicken = npc(31, 0);
        assert!(
            attackable(&chicken, &quiet),
            "a neutral critter still takes the sword — the comparator, not at-war"
        );
        assert!(!interactable(&chicken, &quiet));
    }

    /// A player is friendly only if the cooperation check, faction-group-mask equality, also
    /// passes. Template 35, which vmangos's `.gm on` sets (`Player.cpp:2661`), is faction 31 with
    /// mask 0, so a GM-mode character leaves every player's friendly bucket while NPCs keep theirs.
    #[test]
    fn the_player_subject_category_on_the_real_dbc() {
        use benilla_protocol::ObjectFields;
        use benilla_session::net::{ObjectStore, Reputations};

        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let factions = Factions(benilla_formats::load_faction_catalog(&mut chain).expect("dbc"));
        let reps = Reputations::default();
        let player = |tpl: u32| {
            ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, tpl),
                (
                    benilla_protocol::field::FIELD_UNIT_FLAGS,
                    UNIT_FLAG_PVP_ATTACKABLE,
                ),
            ]))
        };
        let category = |subject: &ObjectStore, me: &ObjectStore| {
            plate_is_friendly(
                Some(&factions),
                &reps,
                &NoGroup,
                Some(subject),
                Some(me),
                true,
            )
        };

        // Us: a Human, template 1, mask 3.
        let me = player(1);
        // A Gnome, template 115: another row with the same mask.
        assert!(
            category(&player(115), &me),
            "an Alliance player is friendly"
        );
        assert!(category(&player(1), &me), "…same race, same answer");
        // An Orc, template 2, mask 5: the enemy bucket, flagged or not.
        assert!(!category(&player(2), &me), "a Horde player is enemy");
        // A GM-mode player, template 35, mask 0, matches no one: enemy, though not attackable.
        assert!(!category(&player(35), &me), "a GM-mode player is enemy");
        assert!(
            !can_attack_from_player(
                Some(&factions),
                &reps,
                &NoGroup,
                Some(&player(35)),
                Some(&me),
                true
            ),
            "…and not because we can attack them",
        );

        // A GM-mode observer loses the friendly bucket for every player…
        let gm = player(35);
        for tpl in [1u32, 3, 4, 115, 2, 5, 6, 116] {
            assert!(
                !category(&player(tpl), &gm),
                "FT {tpl} is enemy-category to a GM-mode observer",
            );
        }
        // …while NPCs keep theirs: the cooperation check is never asked for an NPC.
        let npc = |tpl: u32| {
            ObjectStore(ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE,
                tpl,
            )]))
        };
        let npc_category = |subject: &ObjectStore, me: &ObjectStore| {
            plate_is_friendly(
                Some(&factions),
                &reps,
                &NoGroup,
                Some(subject),
                Some(me),
                false,
            )
        };
        assert!(npc_category(&npc(12), &gm), "the guard keeps his bucket");
        assert!(!npc_category(&npc(14), &gm), "and the mob keeps his");

        // Nobody cooperates with themselves (`0x729b36`).
        assert!(!cooperates_with_player(
            Some(&factions),
            &reps,
            &NoGroup,
            Some(&me),
            Some(&me),
            true,
        ));

        // `#1745` (`0x729b30`): a same-faction FFA player is attackable and does not cooperate;
        // a unit with a missing faction template row still cooperates when not attackable.
        let ffa_me = ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
            (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 1),
            (
                benilla_protocol::field::FIELD_UNIT_FLAGS,
                UNIT_FLAG_PVP_ATTACKABLE,
            ),
            (benilla_protocol::field::FIELD_UNIT_BYTES_2, 0x0000_0400),
        ]));
        let ffa_other = ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
            (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 1),
            (
                benilla_protocol::field::FIELD_UNIT_FLAGS,
                UNIT_FLAG_PVP_ATTACKABLE,
            ),
            (benilla_protocol::field::FIELD_UNIT_BYTES_2, 0x0000_0400),
        ]));
        assert!(
            !cooperates_with_player(
                Some(&factions),
                &reps,
                &NoGroup,
                Some(&ffa_other),
                Some(&ffa_me),
                true,
            ),
            "FFA same-faction player fails the attack leg of 0x729b30"
        );
        let no_row = ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 999_999),
            (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x2),
        ]));
        assert!(
            cooperates_with_player(
                Some(&factions),
                &reps,
                &NoGroup,
                Some(&no_row),
                Some(&me),
                false,
            ),
            "missing faction template row passes when not attackable"
        );
    }

    /// The attack check's flag refusals beat a hostile reaction.
    #[test]
    fn an_unattackable_flag_beats_a_hostile_reaction() {
        use benilla_protocol::ObjectFields;
        use benilla_session::net::{ObjectStore, Reputations};

        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let factions = Factions(benilla_formats::load_faction_catalog(&mut chain).expect("dbc"));
        let me = ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 1),
            (
                benilla_protocol::field::FIELD_UNIT_FLAGS,
                UNIT_FLAG_PVP_ATTACKABLE,
            ),
        ]));
        let reps = Reputations::default();
        let mob = |flags: u32| {
            ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 14),
                (benilla_protocol::field::FIELD_UNIT_FLAGS, flags),
            ]))
        };

        // Template 14, Monster: hostile by the comparator.
        assert_eq!(
            ring_reaction(Some(&factions), &reps, &NoGroup, Some(&mob(0)), Some(&me)),
            1
        );
        assert!(
            !plate_is_friendly(
                Some(&factions),
                &reps,
                &NoGroup,
                Some(&mob(0)),
                Some(&me),
                false
            ),
            "a plain hostile mob is enemy-category"
        );
        // Each of these refusal bits alone flips the category.
        for bit in [0x2u32, 0x80, 0x1_0000, 0x10_0000] {
            assert!(
                plate_is_friendly(
                    Some(&factions),
                    &reps,
                    &NoGroup,
                    Some(&mob(bit)),
                    Some(&me),
                    false
                ),
                "flag {bit:#x} refuses the attack → friendly category"
            );
        }
        // Bit 8 (`0x100`) refuses because we are player-controlled: the cross-flag leg.
        assert!(plate_is_friendly(
            Some(&factions),
            &reps,
            &NoGroup,
            Some(&mob(0x100)),
            Some(&me),
            false
        ));
    }

    /// A torn-down object stops being an object at the teardown, not when its model has faded: both
    /// of the reference's routes (`SMSG_DESTROY_OBJECT`, the out-of-range block) reach one
    /// teardown, which clears a matching selection and sends `CMSG_SET_SELECTION 0` at once, while
    /// only the detached model fades on.
    mod teardown {
        use benilla_protocol::field::{
            FIELD_UNIT_FLAGS, FIELD_UNIT_HEALTH, FIELD_UNIT_LEVEL, FIELD_UNIT_MAXHEALTH,
        };
        use benilla_protocol::messages::ObjectType;
        use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};
        use bevy::ecs::system::RunSystemOnce;
        use bevy::prelude::*;
        use crossbeam_channel::Receiver;

        use crate::target::{AttackPick, Selection};
        use benilla_session::net::{
            ClientCommand, Guid, GuidIndex, NetCommands, ObjectStore, SelfPlayer,
        };
        use benilla_world::model_fade::DespawnFade;

        const ME: u64 = 0x0000_0000_0000_0007;
        const MOB: u64 = 0xF130_0000_1234_0001;

        fn create(guid: u64) -> SessionEvent {
            SessionEvent::ObjectCreate {
                guid,
                kind: EntityKind::Unit,
                display_id: None,
                position: [3.0, 0.0, 0.0],
                orientation: 0.0,
                scale: 1.0,
                speeds: None,
                mover: None,
                transport_progress: None,
                transport: None,
                spline: None,
                vehicle: None,
                attack_target: None,
                spawned: false,
                // `OBJECT_FIELD_TYPE` (2) 0x9, object and unit, as a creature's create carries it:
                // the selection set's selectable test refuses any other type.
                fields: ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
                    (FIELD_UNIT_HEALTH, 100),
                    (FIELD_UNIT_MAXHEALTH, 100),
                    (FIELD_UNIT_LEVEL, 9),
                ])
                .into_created(ObjectType::Unit),
            }
        }

        /// The built client with our avatar and one selected live mob, the write channel captured.
        pub(super) fn client_with_selected_mob() -> (App, Entity, Receiver<ClientCommand>) {
            let mut app = crate::game_plugins::schedule_tests::headless_client();
            let (tx, rx) = crossbeam_channel::unbounded();
            app.insert_resource(NetCommands(tx));
            let world = app.world_mut();
            // Inserted by a Startup system on a real boot; no schedule runs here.
            world.init_resource::<super::super::RingState>();
            world.init_resource::<super::super::MoveRingState>();
            let me = world
                .spawn((
                    SelfPlayer,
                    Guid(ME),
                    Transform::default(),
                    ObjectStore(
                        // Player-controlled: a neutral mob is attackable with no faction catalog.
                        ObjectFields::from_pairs(&[
                            (FIELD_UNIT_HEALTH, 100),
                            (FIELD_UNIT_MAXHEALTH, 100),
                            (FIELD_UNIT_FLAGS, 0x8),
                        ])
                        .into_created(ObjectType::Player),
                    ),
                ))
                .id();
            world.resource_mut::<GuidIndex>().0.insert(ME, me);
            crate::net::handlers::dispatch(world, vec![create(MOB)]);
            let mob = world.resource::<GuidIndex>().0[&MOB];
            *world.resource_mut::<Selection>() = Selection {
                target: Some(mob),
                guid: Some(MOB),
                ..Default::default()
            };
            // Control: a live target keeps its selection through a ring pass.
            super::super::update_ring(world);
            assert_eq!(world.resource::<Selection>().guid, Some(MOB));
            // The create's name query is on the channel too; only a selection send matters.
            assert!(
                !rx.try_iter()
                    .any(|c| matches!(c, ClientCommand::SetSelection { .. })),
                "a live target is not deselected"
            );
            (app, mob, rx)
        }

        fn selection_cleared_at(teardown: SessionEvent) {
            let (mut app, mob, rx) = client_with_selected_mob();
            let world = app.world_mut();
            crate::net::handlers::dispatch(world, vec![teardown]);
            assert!(
                world.get_entity(mob).is_ok(),
                "the model outlives the object"
            );
            assert!(world.get::<DespawnFade>(mob).is_some(), "…and fades");
            super::super::update_ring(world);
            let sel = world.resource::<Selection>();
            assert_eq!(
                (sel.target, sel.guid),
                (None, None),
                "the selection ends with the object, not 2 s later with its model"
            );
            let sent: Vec<_> = rx.try_iter().collect();
            assert!(
                sent.iter()
                    .any(|c| matches!(c, ClientCommand::SetSelection { guid: 0 })),
                "the server is told at the teardown: {sent:?}"
            );
        }

        /// A target a packet clears calls the possessed unit off inside the handler (`0x5242c4`),
        /// ahead of the selection's send.
        #[test]
        fn a_packets_clear_calls_the_possessed_unit_off_in_its_handler() {
            let (mut app, mob, rx) = client_with_selected_mob();
            let world = app.world_mut();
            world.resource_mut::<benilla_session::net::SelfGuid>().0 = Some(ME);
            {
                let mut bar = world.resource_mut::<crate::windows::pet::PetBar>();
                bar.spells.pet_guid = MOB;
                bar.attacking = true;
            }
            const CHARMEDBY: u16 = benilla_protocol::field::FIELD_UNIT_CHARMEDBY;
            let possessed = ObjectFields::from_pairs(&[
                (CHARMEDBY, ME as u32),
                (CHARMEDBY + 1, 0),
                (
                    FIELD_UNIT_FLAGS,
                    crate::target::relations::UNIT_FLAG_POSSESSED,
                ),
            ]);
            world.entity_mut(mob).insert((
                ObjectStore(possessed.into_created(ObjectType::Unit)),
                benilla_session::net::ActiveMover,
            ));
            rx.try_iter().count();
            crate::net::handlers::dispatch(world, vec![SessionEvent::ClearTarget { guid: MOB }]);
            let sent: Vec<_> = rx.try_iter().collect();
            assert!(
                matches!(
                    sent.as_slice(),
                    [
                        ClientCommand::PetStopAttack { pet_guid: MOB },
                        ClientCommand::SetSelection { guid: 0 }
                    ]
                ),
                "{sent:?}"
            );
            assert!(!world.resource::<crate::windows::pet::PetBar>().attacking);
        }

        #[test]
        fn a_destroyed_target_clears_the_selection_at_the_destroy() {
            selection_cleared_at(SessionEvent::ObjectDestroyed(MOB));
        }

        #[test]
        fn a_streamed_out_target_clears_the_selection_at_the_stream_out() {
            selection_cleared_at(SessionEvent::ObjectsRemoved(vec![MOB]));
        }

        /// The nearest-enemy scan never picks a fading model.
        #[test]
        fn the_nearest_enemy_scan_never_picks_a_torn_down_object() {
            let (mut app, _mob, _rx) = client_with_selected_mob();
            let world = app.world_mut();
            let acquire = |world: &mut World| {
                *world.resource_mut::<Selection>() = Selection::default();
                world
                    .run_system_once(
                        |mut pick: AttackPick,
                         mut sel: ResMut<Selection>,
                         mut seam: crate::units::creature_anim::AttackSeam| {
                            pick.target(None, &mut sel, &mut seam, false, true, &mut Vec::new())
                        },
                    )
                    .expect("the scan runs on the built client")
            };
            assert_eq!(
                acquire(world),
                Some(MOB),
                "control: the live mob is acquired"
            );
            crate::net::handlers::dispatch(world, vec![SessionEvent::ObjectsRemoved(vec![MOB])]);
            assert_eq!(acquire(world), None, "the fading model is not a candidate");
        }

        /// The unit the pick is passed becomes the selection and the target (`0x72c183`), for the pet's Attack as for a cast (`0x80d661`).
        #[test]
        fn a_foe_passed_to_the_attack_pick_becomes_the_selection() {
            let (mut app, _mob, rx) = client_with_selected_mob();
            let world = app.world_mut();
            *world.resource_mut::<Selection>() = Selection::default();
            let picked = world
                .run_system_once(
                    |mut pick: AttackPick,
                     mut sel: ResMut<Selection>,
                     mut seam: crate::units::creature_anim::AttackSeam| {
                        pick.target(Some(MOB), &mut sel, &mut seam, false, true, &mut Vec::new())
                    },
                )
                .expect("the pick runs on the built client");
            assert_eq!(picked, Some(MOB));
            assert_eq!(world.resource::<Selection>().guid, Some(MOB));
            assert!(rx
                .try_iter()
                .any(|c| matches!(c, ClientCommand::SetSelection { guid: MOB })));
        }

        /// A respawn destroys and re-creates the guid in one tick: the create is a new object, and
        /// the fading model does not answer to the guid.
        #[test]
        fn a_same_tick_recreate_is_a_fresh_object_and_the_old_model_is_nobody() {
            let (mut app, old, _rx) = client_with_selected_mob();
            let world = app.world_mut();
            crate::net::handlers::dispatch(
                world,
                vec![SessionEvent::ObjectDestroyed(MOB), create(MOB)],
            );
            let fresh = world.resource::<GuidIndex>().0[&MOB];
            assert_ne!(fresh, old, "a fresh entity for the fresh object");
            assert!(world.get::<DespawnFade>(fresh).is_none());
            let answering: Vec<Entity> = world
                .query::<(Entity, &Guid)>()
                .iter(world)
                .filter(|(_, g)| g.0 == MOB)
                .map(|(e, _)| e)
                .collect();
            assert_eq!(answering, [fresh], "one object answers to the guid");
        }
    }

    /// What `push_ring` draws of a target's ring and a walk's, as `set` leaves the world.
    fn rings_drawn(target: bool, walk: bool, set: impl FnOnce(&mut bevy::prelude::World)) -> usize {
        use super::{MoveRingState, RingAssets, RingState};
        use benilla_world::particles::buffer::{EffectQuads, EffectVertex};
        use bevy::prelude::*;

        let corner = EffectVertex {
            pos: [0.0; 3],
            uv: [0.0; 2],
            color: [1.0; 4],
        };
        let mut app = App::new();
        app.init_resource::<EffectQuads>()
            .init_resource::<crate::ui_host::script::WorldUiShown>()
            .init_resource::<super::super::SelectionCircle>()
            .insert_resource(benilla_session::net::SelfGuid(Some(1)))
            .insert_resource(super::Selection {
                guid: Some(2),
                ..default()
            })
            .insert_resource(RingAssets {
                texture: Handle::default(),
            })
            .insert_resource(RingState {
                verts: vec![corner; 3],
                shown: target,
                ..default()
            })
            .insert_resource(MoveRingState {
                verts: vec![corner; 3],
                shown: walk,
                ..default()
            })
            .add_systems(Update, super::push_ring);
        app.world_mut().spawn(benilla_world::view::WorldCamera);
        set(app.world_mut());
        app.update();
        app.world().resource::<EffectQuads>().verts.len()
    }

    /// The mover's body in the frame's kept set, which a walk's ring needs.
    fn kept_mover(world: &mut bevy::prelude::World) {
        world.spawn((
            benilla_session::net::ActiveMover,
            benilla_world::scene_list::SceneKept(true),
        ));
    }

    /// The target's ring goes with the hidden UI (`0x725989`); the walk's ring reads no flag
    /// (`0x7275c0`).
    #[test]
    fn a_hidden_ui_takes_the_targets_ring_and_leaves_the_walks() {
        let drawn = |shown: bool, target: bool, walk: bool| {
            rings_drawn(target, walk, |world| {
                kept_mover(world);
                world.insert_resource(crate::ui_host::script::WorldUiShown(shown));
            })
        };
        assert_eq!(drawn(true, true, false), 3);
        assert_eq!(drawn(false, true, false), 0);
        assert_eq!(drawn(false, false, true), 3);
    }

    /// Any one of the three gates takes the target's ring, and all of them together leave the walk's.
    #[test]
    fn the_targets_ring_passes_every_gate_and_the_walks_none() {
        for gates in 0..8_u8 {
            let [ui, circle, other] = [1, 2, 4].map(|bit| gates & bit != 0);
            let drawn = |target: bool, walk: bool| {
                rings_drawn(target, walk, |world| {
                    kept_mover(world);
                    world.insert_resource(crate::ui_host::script::WorldUiShown(ui));
                    world.insert_resource(super::super::SelectionCircle(circle));
                    let guid = if other { 2 } else { 1 };
                    world.resource_mut::<super::Selection>().guid = Some(guid);
                })
            };
            let case = format!("UI {ui}, ObjectSelectionCircle {circle}, another unit {other}");
            let ring = if ui && circle && other { 3 } else { 0 };
            assert_eq!(drawn(true, false), ring, "{case}");
            assert_eq!(drawn(false, true), 3, "the walk's: {case}");
        }
    }

    /// Our own character as the target wears no ring (`0x743edf`).
    #[test]
    fn our_own_character_wears_no_ring() {
        assert_eq!(rings_drawn(true, false, |_| {}), 3, "another unit");
        let own = rings_drawn(true, false, |world| {
            world.resource_mut::<super::Selection>().guid = Some(1);
        });
        assert_eq!(own, 0);
    }

    /// `ObjectSelectionCircle` at 0 draws no target ring (`0x743ef9`).
    #[test]
    fn object_selection_circle_turns_the_targets_ring_off() {
        let off = rings_drawn(true, false, |world| {
            world.resource_mut::<super::super::SelectionCircle>().0 = false;
        });
        assert_eq!(off, 0);
    }

    /// The walk's ring goes with the body it moves (`0x793ac5`): a kept one draws it hidden too, as
    /// ours is in first person, and no other unit's does.
    #[test]
    fn the_walks_ring_goes_with_a_culled_mover() {
        use benilla_world::scene_list::SceneKept;
        use bevy::prelude::Visibility;
        let walk = |kept: bool, body: Visibility| {
            rings_drawn(false, true, |world| {
                world.spawn((benilla_session::net::ActiveMover, body, SceneKept(kept)));
                world.spawn((Visibility::Inherited, SceneKept(true)));
            })
        };
        assert_eq!(walk(true, Visibility::Inherited), 3);
        assert_eq!(walk(true, Visibility::Hidden), 3, "hidden, not culled");
        assert_eq!(walk(false, Visibility::Inherited), 0);
    }
}
