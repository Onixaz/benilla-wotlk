//! The booths' light rigs: two fixed light buffers, the per-light material-twin cache, and the
//! reference values behind each. A booth draws with the world's own materials, cloned with only
//! the light storage swapped ([`material_variant`]), so it never inherits the time of day.

use benilla_world::lighting::LightBlob;
use std::collections::HashMap;

use bevy::prelude::*;

use benilla_assets::materials::WowModelMaterial;

/// One booth light: its own copy of the shared-light storage buffer, written once at startup so a
/// booth reads the same at noon, midnight or in fog. `variants` caches each world material's twin,
/// an exact clone with only `light_buf` swapped.
#[derive(Default)]
pub(super) struct BoothRig {
    pub(super) buffer: Option<bevy::render::render_resource::Buffer>,
    variants: HashMap<AssetId<WowModelMaterial>, Handle<WowModelMaterial>>,
    /// Set by [`Self::variant`] when the source material was not resident yet.
    unready: bool,
}

impl BoothRig {
    /// The booth twin of a world-built material, cached per source. When the source is not
    /// resident this returns the world material itself, on the world light buffer: a caller about
    /// to commit a bake must check [`Self::take_unready`] first, since a sleeping booth would keep
    /// that wrongly lit pane until something forces a re-bake.
    pub(super) fn variant(
        &mut self,
        world: &Handle<WowModelMaterial>,
        materials: &mut Assets<WowModelMaterial>,
    ) -> Handle<WowModelMaterial> {
        let Some(buffer) = self.buffer.clone() else {
            // No booth buffer (headless tests): nothing to wait for, so a plain fallback.
            if super::booth_log() {
                eprintln!("[booth] variant NO-BUFFER -> world lane (unlit in a booth)");
            }
            return world.clone();
        };
        match material_variant(
            &mut self.variants,
            &buffer,
            world,
            materials,
            VariantLane::World,
        ) {
            Some(twin) => twin,
            None => {
                self.unready = true;
                world.clone()
            }
        }
    }

    /// Relights a batch's fade twins onto this booth's buffer, as [`Self::variant`] relights its
    /// steady material.
    pub(super) fn relight(
        &mut self,
        twins: &super::BoothTwins,
        materials: &mut Assets<WowModelMaterial>,
    ) -> super::BoothTwins {
        let blend = twins.blend.as_ref().map(|m| self.variant(m, materials));
        let zfill = twins.zfill.as_ref().map(|m| self.variant(m, materials));
        super::BoothTwins { blend, zfill }
    }

    /// Take the "a twin could not be built" flag since the last call. When set, the bake site
    /// abandons this frame's bake without touching `Booth::baked`, so it retries once the
    /// material lands.
    pub(super) fn take_unready(&mut self) -> bool {
        std::mem::take(&mut self.unready)
    }
}

/// The booths' two lights, each with its own variant cache since a twin points at one buffer:
///
/// - [`Self::studio`] lights the round unit-frame portraits with the one light their bake sets
///   ([`studio_light`]).
/// - [`Self::pane`] lights the body panes, transcriptions of `<PlayerModel>`, with the one light
///   the reference widget's constructor sets ([`model_pane_light`]).
#[derive(Resource, Default)]
pub(super) struct BoothLight {
    pub(super) studio: BoothRig,
    pub(super) pane: BoothRig,
}

/// Reap the booth twins whose world source died (`AssetEvent::Removed`, e.g. a map teardown); a
/// twin is pinned only by this cache, so it would otherwise outlive the teardown.
pub(super) fn reap_dead_variants(
    mut events: MessageReader<AssetEvent<WowModelMaterial>>,
    mut booths: ResMut<BoothLight>,
) {
    for ev in events.read() {
        if let AssetEvent::Removed { id } = ev {
            booths.studio.variants.remove(id);
            booths.pane.variants.remove(id);
        }
    }
}

/// Which shade lane and fog policy a [`material_variant`] twin draws with.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum VariantLane {
    /// The world's shade lane and fog policy, under a frozen light: the portrait booths.
    World,
    /// The M2 light rig ([`benilla_world::model_render::ShadeSel::Rig`]) with fog forced off: the
    /// glue character model takes no fog, nor does a `<Model>` pane that never armed any.
    RigUnfogged,
    /// The rig lane with the authored fog policy: a `<Model>` pane whose Lua armed fog, and the
    /// glue background scene. Unfogged materials (bit `0x02`) still draw unfogged.
    RigFogged,
}

/// The twin of a world-built material against `buffer`, cached in `variants`: only the light
/// storage swapped, plus what `lane` asks for. `None` means the source is not resident yet; the
/// world material is no substitute (wrong light buffer), so callers retry.
pub(crate) fn material_variant(
    variants: &mut HashMap<AssetId<WowModelMaterial>, Handle<WowModelMaterial>>,
    buffer: &bevy::render::render_resource::Buffer,
    world: &Handle<WowModelMaterial>,
    materials: &mut Assets<WowModelMaterial>,
    lane: VariantLane,
) -> Option<Handle<WowModelMaterial>> {
    if let Some(twin) = variants.get(&world.id()) {
        return Some(twin.clone());
    }
    // A blend/zfill twin can be cloned before the world binds it: realize the parked value first.
    benilla_world::model_render::lazy::realize(materials, world.id());
    let mat = materials.get(world)?;
    let mut twin = mat.clone();
    twin.extension.light_buf = buffer.clone();
    if lane != VariantLane::World {
        twin.extension.sun_scale.x = benilla_world::model_render::ShadeSel::Rig.selector();
    }
    if lane == VariantLane::RigUnfogged {
        // Fog off, keeping every pipeline marker `specialize` keys on (bits 0-3 and the multiply
        // markers, bits 7-8); the mask belongs to `model_render`, next to the packer.
        twin.extension.clutter_fade.z = benilla_world::model_render::replace_fog_policy(
            twin.extension.clutter_fade.z,
            benilla_formats::FogPolicy::Off,
        );
    }
    let handle = materials.add(twin);
    variants.insert(world.id(), handle.clone());
    Some(handle)
}

/// The `<PlayerModel>` panes' light, the widget default (no FrameXML sets one):
///
/// - `"PlayerModel"` registers a factory, which allocates the character model base (`0x3f8` bytes)
///   and runs its constructor; `DressUpModel` and `TabardModel` subclass the same base.
/// - The constructor sets the embedded light at `+0x324`: directional, propagation direction
///   `(0, 1, 0)` (written at `+0x24` and negated by the vertex programs; it overwrites a dead
///   `(0, -0.7071, -0.7071)`), diffuse `(0.8, 0.8, 0.64)` (`+0x3c`), ambient `(0.7, 0.7, 0.7)`
///   (`+0x30`), enabled.
/// - It is the widget's only light: the fill callback (set at `[model+0x3bc]`) stages just this
///   one, and the widget's light setter is reached only from Lua `Model:SetLight`, which no 1.12
///   FrameXML calls.
/// - No ×2.5 exterior node on this path: intensity 1.0.
///
/// The light travels toward the model's own left (Bevy `(-1, 0, 0)` under [`wow_to_bevy`]),
/// square across the body rig's view axis ([`framing::body_frame`]), so what the pane shows is
/// lit by ambient alone and the diffuse only grazes the figure's screen-left side.
pub(super) fn model_pane_light() -> LightBlob {
    // The builder takes the propagation direction, which is what the ctor's `(0,1,0)` is.
    let sun_dir = benilla_assets::coords::wow_to_bevy([0.0, 1.0, 0.0]);
    LightBlob::model(
        [0.7, 0.7, 0.7],  // the model base's constructor, light +0x30
        [0.8, 0.8, 0.64], // the model base's constructor, light +0x3c
        sun_dir,
    )
    .dial(0.4) // row 19.w, which no shader reads
}

/// The round portraits' light, from the bake's own light callback (`0x616bc0`, installed at
/// `0x619d1a`), which nothing else uses: ambient 0.45 grey (`0xa24020`) and one white light
/// travelling along the model's `(-1, 0, -1)` (`0x616be4`-`0x616bfc`), from above and in front.
///
/// That direction is not a unit vector, and the merge into the one sun a model's shader takes
/// (`0x835280`) measures the colour along the unit one: `proj` is √2, so the ambient gains
/// `0.25·(1 − √2)`, and the diffuse `1.25·√2 − 0.25` is capped at 1 on upload (`0x873ca0`).
/// No fog and no point light.
pub(super) fn studio_light() -> LightBlob {
    let proj = std::f32::consts::SQRT_2;
    LightBlob::model(
        [0.45 + 0.25 * (1.0 - proj); 3],
        [(1.25 * proj - 0.25).min(1.0); 3],
        benilla_assets::coords::wow_to_bevy([-1.0, 0.0, -1.0]).normalize(),
    )
    .dial(0.4) // row 19.w, which no shader reads
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The character model base constructor's values, and the consequence: the light runs square
    /// across the view axis, so the pane's visible face is ambient-lit only.
    #[test]
    fn model_pane_light_is_the_reference_widget_light_across_the_view_axis() {
        let blob = model_pane_light();
        let rows = blob.header_rows();
        assert_eq!(rows[0][..3], [0.7, 0.7, 0.7], "ambient (light +0x30)");
        assert_eq!(rows[1][..3], [0.8, 0.8, 0.64], "diffuse (light +0x3c)");

        // Row 2 is the propagation direction; the to-light is its negation.
        let sun = Vec3::from_slice(&rows[2][..3]);
        assert!(
            sun.abs_diff_eq(benilla_assets::coords::wow_to_bevy([0.0, 1.0, 0.0]), 1e-6),
            "propagation = wow_to_bevy(0,1,0): {sun:?}"
        );
        let to_light = -sun;
        assert!(
            to_light.abs_diff_eq(Vec3::new(1.0, 0.0, 0.0), 1e-6),
            "to-light = -wow_to_bevy(0,1,0): {to_light:?}"
        );
        // The eye is on -Z looking at +Z, so a face toward the camera gets no diffuse.
        let facing_camera = Vec3::NEG_Z;
        assert!(
            facing_camera.dot(to_light).abs() < 1e-6,
            "the reference light grazes the pane's visible face, it does not key it"
        );
        // +X, the figure's screen-left and its own right, catches it.
        assert!(Vec3::X.dot(to_light) > 0.99, "lit from the viewer's left");
    }

    /// The bake callback's light after the merge: a face turned halfway between the model's front
    /// and straight up is lit in full, a back or an underside by the ambient alone.
    #[test]
    fn studio_light_is_the_reference_bakes_from_above_in_front() {
        let blob = studio_light();
        let rows = blob.header_rows();
        assert!((rows[0][0] - 0.346447).abs() < 1e-5, "{:?}", rows[0]);
        assert_eq!(rows[0][..3], [rows[0][0]; 3], "grey");
        assert_eq!(rows[1][..3], [1.0; 3], "white, capped");
        let to_light = -Vec3::from_slice(&rows[2][..3]);
        let face = |v| benilla_assets::coords::wow_to_bevy(v).dot(to_light);
        let half = std::f32::consts::FRAC_1_SQRT_2;
        assert!((face([half, 0.0, half]) - 1.0).abs() < 1e-6, "{to_light:?}");
        assert!(face([-1.0, 0.0, 0.0]) < 0.0 && face([0.0, 0.0, -1.0]) < 0.0);
        assert!(face([0.0, 1.0, 0.0]).abs() < 1e-6, "from neither side");
    }
}
