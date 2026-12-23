//! WMO prop lighting: a placed prop's resolved light and the interior and particle folds.

use std::sync::Arc;

use benilla_assets::M2Model;
use bevy::prelude::*;

/// One WMO doodad prop at its world transform, spawned once its M2 loads.
pub(crate) struct WmoDoodadInst {
    pub(crate) handle: Handle<M2Model>,
    pub(crate) transform: Transform,
    /// The groups whose MODR names this prop, its portal-cull key: drawn while any is visible.
    /// Empty for a MODD no group names: never instantiated by the reference, drawn here with no
    /// room gate.
    pub(crate) groups: Arc<[u16]>,
    /// Each group's index of this prop in its MODR list (`0x7bf740`), parallel to `groups`.
    pub(crate) modr: Arc<[u16]>,
    pub(crate) light: PropLight,
    pub(crate) spawned: bool,
    /// The prop's wake record when it can sleep ([`super::Sleeper`]).
    pub(crate) sleeper: Option<super::Sleeper>,
}

/// A WMO prop's lighting. Its lamps are not part of it: the shaders choose them from the scene's.
pub(crate) enum PropLight {
    Exterior,
    Interior {
        /// The ambient word, `cap96(MODD.colour)` (0–1 RGB).
        ambient: [f32; 3],
        /// The diffuse word, `floor112(MODD.colour)`, committed on the fixed interior axis.
        diffuse: [f32; 3],
    },
}

impl PropLight {
    /// The lighting lane for the mouseover inspector: `sky-lit`, or the interior words it commits.
    pub(crate) fn inspector_label(&self) -> String {
        let hex = |c: &[f32; 3]| hex_word(*c);
        match self {
            PropLight::Exterior => "sky-lit".into(),
            PropLight::Interior { ambient, diffuse } => {
                format!("interior amb {} dif {}", hex(ambient), hex(diffuse))
            }
        }
    }
}

/// A committed light word (0–1 RGB) as `#rrggbb`, the one form every prop inspector prints.
pub fn hex_word(c: [f32; 3]) -> String {
    let b = c.map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8);
    format!("#{:02x}{:02x}{:02x}", b[0], b[1], b[2])
}

/// One MOLR light as a room's lit particles read it: world position and colour × intensity.
pub struct RoomLamp {
    pub pos: Vec3,
    pub color_i: [f32; 3],
    pub atten_end: f32,
}

/// Toward the light a room's direct word rides, in Bevy space: the fixed axis travels
/// `(−0.30822, −0.30822, −0.9)` in WoW space (`0xaeedf0`).
pub(crate) const INTERIOR_TO_LIGHT: Vec3 = Vec3::new(-0.30822, 0.9, -0.30822);

/// The fixed-function light at world up that every lit particle of a model in a WMO room takes. A
/// particle batch (TYPE 4) goes through a draw path that binds no vertex program, so it takes the
/// device-light commit: the models' own `max(N·L, 0)` over the room's committed words. Slot 0 is the committed diffuse (the commit rebuilds
/// `1.25·P − 0.25·DC`, and one directional has `P == DC`), with `N·L` 0.9 on the fixed axis; slots
/// 1..4 are the four nearest MOLT points ([`nearest_lights`]), diffuse only, under
/// `1/(0.7d + 0.03d²)`. Unclamped: GL clamps the lit colour, the product, which the particle sim
/// does.
pub fn interior_light_up(
    ambient: [f32; 3],
    diffuse: [f32; 3],
    to_light: Vec3,
    ref_point: Vec3,
    lights: &[RoomLamp],
) -> [f32; 3] {
    let mut lit = Vec3::from_array(ambient) + Vec3::from_array(diffuse) * to_light.y.max(0.0);
    for (dist, l) in nearest_lights(ref_point, lights) {
        let up_dot = (l.pos.y - ref_point.y) / dist.max(1e-4);
        if up_dot <= 0.0 {
            continue;
        }
        let atten = 0.7 * dist + 0.03 * dist * dist;
        if atten > 0.0 {
            lit += Vec3::from_array(l.color_i) * (up_dot / atten);
        }
    }
    lit.to_array()
}

/// How many point lights a model's gather keeps (`0x834fa9`).
const MODEL_LIGHT_SLOTS: usize = 4;

/// The lights a model at `ref_point` takes, nearest first with their distances: the reference keeps
/// the four nearest by squared distance (`0x834f60`). Membership is the light's disk window.
fn nearest_lights(ref_point: Vec3, lights: &[RoomLamp]) -> Vec<(f32, &RoomLamp)> {
    let mut near: Vec<(f32, &RoomLamp)> = lights
        .iter()
        .map(|l| ((l.pos - ref_point).length(), l))
        .filter(|(d, l)| *d < l.atten_end)
        .collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    near.truncate(MODEL_LIGHT_SLOTS);
    near
}

/// An interior prop's light as its probe: the two words, the diffuse on the fixed axis.
pub fn fold_interior_probe(
    ambient: [f32; 3],
    diffuse: [f32; 3],
) -> [bevy::math::Vec4; crate::lighting::PROBE_ROWS] {
    crate::lighting::prop_probe_rows(ambient, diffuse, INTERIOR_TO_LIGHT)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reference's interior leg on a (70, 60, 50) floor sample: `sample/255 · (2.4·0.9 + 1.0)`
    /// per channel.
    #[test]
    fn the_committed_interior_light_at_world_up_is_the_reference_worked_case() {
        let sample = [70.0f32, 60.0, 50.0].map(|c| c / 255.0);
        let ambient = sample; // cap96 does not fire at max 70
        let diffuse = sample.map(|c| c * 2.4); // floor168 boosts 70 -> 168 uniformly
        let got = interior_light_up(ambient, diffuse, INTERIOR_TO_LIGHT, Vec3::ZERO, &[]);
        for (k, s) in sample.into_iter().enumerate() {
            let want = s * 3.16;
            assert!(
                (got[k] - want).abs() < 1e-5,
                "ch{k}: got {} want {want}",
                got[k]
            );
        }
    }

    /// Of five lamps in a row the model takes the nearest four, whatever order they are listed in.
    #[test]
    fn a_model_takes_the_nearest_four_of_five_lamps() {
        let lamp = |x: f32| RoomLamp {
            pos: Vec3::new(x, 0.0, 0.0),
            color_i: [1.0; 3],
            atten_end: 100.0,
        };
        let row = [lamp(5.0), lamp(2.0), lamp(4.0), lamp(1.0), lamp(3.0)];
        let taken: Vec<f32> = nearest_lights(Vec3::ZERO, &row)
            .into_iter()
            .map(|(d, _)| d)
            .collect();
        assert_eq!(taken, [1.0, 2.0, 3.0, 4.0]);
    }

    /// With N world up, `max(N·L, 0)` has no wrap-around.
    #[test]
    fn a_room_light_below_the_emitter_contributes_nothing() {
        let lamp = |y: f32| RoomLamp {
            pos: Vec3::new(0.0, y, 0.0),
            color_i: [1.0, 1.0, 1.0],
            atten_end: 100.0,
        };
        let dark = [0.0; 3];
        let below = interior_light_up(dark, dark, INTERIOR_TO_LIGHT, Vec3::ZERO, &[lamp(-5.0)]);
        assert_eq!(below, [0.0; 3], "a light under the floor lights nothing");
        let above = interior_light_up(dark, dark, INTERIOR_TO_LIGHT, Vec3::ZERO, &[lamp(5.0)]);
        // N·L = 1 straight overhead; GL attenuation 1/(0.7·5 + 0.03·25) = 1/4.25.
        for ch in above {
            assert!((ch - 1.0 / 4.25).abs() < 1e-5, "got {ch}");
        }
    }
}
