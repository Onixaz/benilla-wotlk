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

/// Toward the light a room's direct word rides, in Bevy space: the fixed axis travels
/// `(−0.30822, −0.30822, −0.9)` in WoW space (`0xaeedf0`).
pub(crate) const INTERIOR_TO_LIGHT: Vec3 = Vec3::new(-0.30822, 0.9, -0.30822);

/// The fixed-function light at world up that every lit particle of a model in a WMO room takes. A
/// particle batch (TYPE 4) goes through a draw path that binds no vertex program, so it takes the
/// device-light commit: the models' own `max(N·L, 0)` over the room's committed words. Slot 0 is the
/// committed diffuse (the commit rebuilds `1.25·P − 0.25·DC`, and one directional has `P == DC`),
/// with `N·L` 0.9 on the fixed axis. Unclamped: GL clamps the lit colour, the product, which the
/// particle sim does. Slots 1..3 hold lamps of the model's gather (`0x8354e2`), which neither this
/// constant nor the outdoor particle light includes.
pub fn interior_light_up(ambient: [f32; 3], diffuse: [f32; 3], to_light: Vec3) -> [f32; 3] {
    (Vec3::from_array(ambient) + Vec3::from_array(diffuse) * to_light.y.max(0.0)).to_array()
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
        let got = interior_light_up(ambient, diffuse, INTERIOR_TO_LIGHT);
        for (k, s) in sample.into_iter().enumerate() {
            let want = s * 3.16;
            assert!(
                (got[k] - want).abs() < 1e-5,
                "ch{k}: got {} want {want}",
                got[k]
            );
        }
    }
}
