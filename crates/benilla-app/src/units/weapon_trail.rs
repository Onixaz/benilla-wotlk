//! The weapon swing trail: `SpellVisualKit` CharProc type 8, the ribbon a melee ability smears
//! behind its blade, and the whole visual of 16 of the 27 trail kits a live spell reaches.
//!
//! The proc writes two words on the unit and its own kit play fires them, whatever the kit's anim:
//!
//! ```text
//! the type-8 dispatcher arm        unit+0xb34 = ftol(ParamZero) | (ftol(ParamThree) << 24)
//!   (0x72661d-0x72667e)            unit+0xb38 = ftol(ParamTwo)          -- ms
//! the kit play right behind it     if (unit+0xb38 != 0) fan_out(&colour, duration)
//!   (0x73b43b-0x73b459)            unit+0xb38 = 0
//! fan out to unit+0xb50[0..1]      one WTOBJECT per weapon hand, melee weapons drawn (0x715ba3)
//! arm a SWING on that object       re-arming a live one resets its ring, never stacks
//! the weapon model's per-frame cb  sample $WTB/$WTT
//! append / fade / draw / die       the arithmetic transcribed in [`Swing::step`]
//! ```
//!
//! The callback's step sets its render states (`0x7e4df2`-`0x7e4e79`): two-sided, unfogged, unlit,
//! blend mode 2, depth tested and not written. With lighting off (state `0xb`, `0x7e4e04`) and no
//! shader bound (`0x823089`-`0x8230ab`), a vertex of format 7 (position and colour) shows the
//! authored colour whatever the ambient.
//!
//! The reference has no transport ride frame for a trail (its sampler stores world positions, so a
//! swing on a moving deck smears) and no handedness test; creatures trail too.

use bevy::prelude::*;

use benilla_formats::TrailProc;
use benilla_world::particles::buffer::{EffectVertex, WorldEffectDraw};
use benilla_world::view::WorldCamera;

use crate::units::entities::HeldAttached;

/// The ring's slot count (write mask `and eax,0x7f`): two samples a frame, so 64 frames of blade.
const RING_SLOTS: u32 = 0x80;

/// `0x3b5a740e`, the nearest f32 to 1/300, the per-millisecond fade coefficient.
const FADE_PER_MS: f32 = 0.0033333334;

/// The type-8 dispatcher arming a unit (`0x72665a`, `0x72667e`), at every stage of every kit play
/// carrying the proc.
#[derive(Message, Clone, Copy)]
pub(crate) struct TrailArm {
    /// The unit the kit played on: the wielder, never the target.
    pub(crate) entity: Entity,
    pub(crate) trail: TrailProc,
}

/// A weapon prop whose model authors both `$WTB` and `$WTT`: the reference's `WTOBJECT`, one per
/// hand. A model missing either marker gets none.
#[derive(Component)]
pub(crate) struct WeaponTrail {
    /// `$WTT`, the blade tip, as (bone, model-space point).
    top: (u16, Vec3),
    /// `$WTB`, the blade base.
    bottom: (u16, Vec3),
    /// The live `SWING`, boxed so an idle weapon costs a pointer, not the ring.
    swing: Option<Box<Swing>>,
}

impl WeaponTrail {
    /// The component a spawned weapon prop takes, given its model's baked anchors.
    pub(crate) fn new(top: (u16, Vec3), bottom: (u16, Vec3)) -> Self {
        Self {
            top,
            bottom,
            swing: None,
        }
    }

    /// Arm this hand: a live swing resets its ring in place, so a second proc restarts the trail
    /// rather than stacking one.
    pub(crate) fn arm(&mut self, trail: TrailProc, now_ms: u32) {
        let [r, g, b] = trail.rgb();
        let swing = self.swing.get_or_insert_with(|| {
            Box::new(Swing {
                ring: [Vec3::ZERO; RING_SLOTS as usize],
                head: 0,
                tail: 0,
                rgb: [f32::from(r), f32::from(g), f32::from(b)],
                alpha: 0,
                duration_ms: 0,
                start_ms: 0,
                last_ms: 0,
            })
        });
        swing.head = 0;
        swing.tail = 0;
        swing.rgb = [
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
        ];
        swing.alpha = trail.alpha();
        swing.duration_ms = trail.duration_ms;
        swing.start_ms = now_ms;
        swing.last_ms = now_ms;
    }
}

/// The reference's `SWING` record: the ring of blade samples, the packed colour at `+0x608` (byte 3
/// the live alpha) and the clocks that fade it.
struct Swing {
    /// `+0x08`: written and read at `counter & 0x7f`.
    ring: [Vec3; RING_SLOTS as usize],
    /// `+0x00`: the monotonic write cursor, never masked itself.
    head: u32,
    /// `+0x04`: the oldest sample still retained.
    tail: u32,
    /// The colour, `0..=1` per channel; only the alpha ramps.
    rgb: [f32; 3],
    /// The live alpha byte (`+0x60b`), which also sets the fade rate, the retained segment count
    /// and the end test.
    alpha: u8,
    /// `+0x60c`: how long the ring appends; the fade outlasts it.
    duration_ms: u32,
    /// `+0x610`.
    start_ms: u32,
    /// `+0x614`: the previous evaluation's time; the step takes the delta against it, not the
    /// elapsed time.
    last_ms: u32,
}

/// One evaluated frame of a swing: the strip to draw, or the verdict that it is over.
enum Step {
    /// The reference's step returned 0: the caller frees the SWING.
    Ended,
    /// The retained samples, oldest first, as `(bottom, top, alpha 0..=1)`; the oldest pair is the
    /// most opaque.
    Strip(Vec<(Vec3, Vec3, f32)>),
}

impl Swing {
    /// Store at `head & 0x7f`, advance the head, keep the floor within capacity.
    fn push(&mut self, p: Vec3) {
        self.ring[(self.head & (RING_SLOTS - 1)) as usize] = p;
        self.head += 1;
        // `if (tail < head - 0x80) tail = head - 0x80`; below capacity the floor stays put.
        self.tail = self.tail.max(self.head.saturating_sub(RING_SLOTS));
    }

    /// Raise the floor so at most `n` samples remain, and report how many do.
    fn trim(&mut self, n: u32) -> u32 {
        self.tail = self.tail.max(self.head.saturating_sub(n));
        self.head - self.tail
    }

    /// Read counter `i` through the writer's own mask (`0x7e4b81`).
    fn read(&self, i: u32) -> Vec3 {
        self.ring[(i & (RING_SLOTS - 1)) as usize]
    }

    /// One frame: append while the duration holds, compute the fade step, end or trim, build the
    /// strip, then decay the alpha; the strip takes the pre-decay alpha.
    fn step(&mut self, now_ms: u32, bottom: Vec3, top: Vec3) -> Step {
        // An unsigned test, so appending stops the moment the duration is reached.
        let elapsed = now_ms.wrapping_sub(self.start_ms);
        if elapsed < self.duration_ms {
            self.push(bottom); // `$WTB` first …
            self.push(top); // … then `$WTT`
        }
        let dt = now_ms.wrapping_sub(self.last_ms);
        self.last_ms = now_ms;
        let step = fade_step(dt, self.alpha);
        // One segment or fewer and the trail is over.
        let segments = u32::from(self.alpha / step);
        if segments <= 1 {
            return Step::Ended;
        }
        let live = self.trim(2 * segments);
        if live == 0 {
            // An empty ring ends the trail.
            return Step::Ended;
        }
        // Tail to head: the alpha drops once per pair before that pair's colour is stored, so the
        // oldest pair is the opaque end and the weapon's ≈ 0. Do not invert it.
        let mut alpha = i32::from(self.alpha);
        let mut strip = Vec::with_capacity((live as usize).div_ceil(2));
        let mut i = self.tail;
        while i + 1 < self.head {
            alpha -= i32::from(step);
            strip.push((
                self.read(i),
                self.read(i + 1),
                (alpha.max(0) as f32) / 255.0,
            ));
            i += 2;
        }
        // Full strength for the first half of the duration, then the decay.
        if elapsed > self.duration_ms / 2 {
            self.alpha = self.alpha.saturating_sub(step);
        }
        Step::Strip(strip)
    }
}

/// `fadeStep = max(1, ftol(dt_ms · (1/300) · alpha) & 0xff)`: one byte is stored and divided by
/// (`0x7e4d97`-`0x7e4da5`), so 256, a ≈ 768 ms hitch at alpha 100, takes 1 and 258 takes 2.
fn fade_step(dt_ms: u32, alpha: u8) -> u8 {
    // `fild`, `fmul`, `fimul`, `_ftol` at PC_53: f64 with an f32 constant, which
    // `dt · alpha / 300.0` is not.
    let raw = (f64::from(dt_ms) * f64::from(FADE_PER_MS) * f64::from(alpha)).trunc() as i64 as u32;
    (raw as u8).max(1)
}

/// Fire each kit play's trail on its unit's weapon hands, behind the kit's anim, whose own play may
/// draw the weapons first (`0x73b389`, `0x73b43b`-`0x73b459`). A kit with no anim (Charge's 44) fires
/// with it. Only with the melee weapons drawn (`0x715ba3`); an arm that finds them stowed is spent.
pub(crate) fn fire_weapon_trails(
    time: Res<Time>,
    mut arms: MessageReader<TrailArm>,
    units: Query<(&crate::units::creature_anim::AnimDriver, &HeldAttached)>,
    mut trails: Query<&mut WeaponTrail>,
) {
    let now_ms = time.elapsed().as_millis() as u32;
    // `TrailProc` decodes only for a nonzero duration (`0x73b446`).
    for &TrailArm { entity, trail } in arms.read() {
        let Some((_, held)) = units
            .get(entity)
            .ok()
            .filter(|(drv, _)| drv.sheath_state() == Some(1))
        else {
            continue;
        };
        // The reference's fan-out walks two slots, skipping a null one: ours are the main- and
        // off-hand props.
        for root in held.spawned_slots().iter().take(2).flatten() {
            if let Ok(mut t) = trails.get_mut(*root) {
                t.arm(trail, now_ms);
            }
        }
    }
}

/// Step every live swing and write its strip into the shared effect stream, after the animate so
/// the prop's `GlobalTransform` is this frame's blade pose.
fn draw_weapon_trails(
    time: Res<Time>,
    mut draw: WorldEffectDraw,
    white: Res<TrailWhite>,
    world_cam: Query<Entity, With<WorldCamera>>,
    mut trails: Query<(
        Entity,
        &mut WeaponTrail,
        &GlobalTransform,
        Option<&benilla_world::rig_anim::RigPose>,
    )>,
    shown: benilla_world::scene_draw::SceneShown,
) {
    let Ok(cam) = world_cam.single() else {
        return;
    };
    let now_ms = time.elapsed().as_millis() as u32;
    for (entity, mut trail, prop, pose) in &mut trails {
        // Checked through `&` first, so an idle weapon is not marked changed.
        if trail.swing.is_none() {
            continue;
        }
        // Each marker at its live bone, as the callback reads it (`0x8317e0`).
        let marker = |(bone, point): (u16, Vec3)| {
            pose.and_then(|p| p.posed_point(prop, bone, point - p.bind_pivot(bone)?))
                .unwrap_or_else(|| prop.transform_point(point))
        };
        let (bottom, top) = (marker(trail.bottom), marker(trail.top));
        let Some(swing) = trail.swing.as_mut() else {
            continue;
        };
        let (rgb, strip) = (swing.rgb, swing.step(now_ms, bottom, top));
        let Step::Strip(strip) = strip else {
            trail.swing = None;
            continue;
        };
        // The visibility gate is benilla's, not the reference's: a hidden prop has no blade on
        // screen. The swing keeps ageing so it does not resume mid-arc when shown.
        if !shown.drawn(entity) || strip.len() < 2 {
            continue;
        }
        let anchor = {
            let (b, t, _) = strip[strip.len() - 1];
            (b + t) * 0.5
        };
        // Blend mode 2, `SRC_ALPHA / INV_SRC_ALPHA`, not additive; depth tested (state `0xd` = 1,
        // `0x7e4e67`) and not written (state `0xf`, `0x7e4e5e`). Mode 2's alpha test
        // (`GEQUAL 1/255`) drops only what blending already makes invisible.
        let mut batch = draw
            .batch(cam, white.0.id())
            .alpha()
            .anchored(anchor)
            .owner(entity);
        let verts = batch.verts_mut();
        for w in strip.windows(2) {
            let ((b0, t0, a0), (b1, t1, a1)) = (w[0], w[1]);
            // The lane indexes a quad `[0,1,2, 0,2,3]`, so `[b0, b1, t1, t0]` reproduces the
            // reference's strip (`primType 4`).
            for (pos, a) in [(b0, a0), (b1, a1), (t1, a1), (t0, a0)] {
                verts.push(EffectVertex {
                    pos: pos.to_array(),
                    uv: [0.0, 0.0],
                    color: [rgb[0], rgb[1], rgb[2], a],
                });
            }
        }
        batch.quads();
    }
}

/// The 1×1 white texel the trail samples: the reference's 16-byte trail vertex has no texcoord, so
/// the ribbon is pure vertex colour.
#[derive(Resource)]
struct TrailWhite(Handle<Image>);

fn init_trail_white(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    commands.insert_resource(TrailWhite(images.add(Image::default())));
}

/// Registers the trail lane.
pub(crate) struct WeaponTrailPlugin;

impl Plugin for WeaponTrailPlugin {
    fn build(&self, app: &mut App) {
        // `fire_weapon_trails` runs in `creature_anim`'s chain, behind the driver.
        app.add_message::<TrailArm>()
            .add_systems(Startup, init_trail_white)
            .add_systems(
                PostUpdate,
                draw_weapon_trails
                    .in_set(benilla_world::schedule::SceneStep::Draw)
                    // A lane that writes before the frame's clear loses everything it pushed.
                    .after(benilla_world::particles::buffer::begin_effect_frame),
            );
    }
}

#[cfg(test)]
mod tests;
