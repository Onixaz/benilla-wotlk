//! An M2's authored bounds ([`M2Bounds`]): the header sphere and box, and the Stand-sequence box
//! reads that size the chat bubble and the camera pivot.

use anyhow::Result;
use benilla_m2::{M2Model, M2Sequence};

use crate::Chain;

use super::read_model;

/// An M2's authored bounds and the reads sized from them, in model-local yards before the
/// placement scale.
#[derive(Clone, Copy, Debug)]
pub struct M2Bounds {
    /// The authored bounding-sphere radius; times the placement scale it is the reference's doodad
    /// radius `rec+0x68`.
    pub sphere_radius: f32,
    /// The authored box; its centre is the sphere's.
    pub bbox_min: [f32; 3],
    pub bbox_max: [f32; 3],
    /// The header's collision box (`MD20+0xBC`); its centre is a GameObject's room-link anchor.
    pub collision_box_min: [f32; 3],
    pub collision_box_max: [f32; 3],
    /// The largest vertex distance from the model origin.
    pub vert_max_from_origin: f32,
    /// Model-space Z of attachment 17, the reference's follow-camera pivot height
    /// (`feet + (attach17.z + 0.0972)·scale`); without one the camera uses a fraction of the box.
    pub pivot_z: Option<f32>,
    /// The Stand box's Z extent, the chat bubble's anchor above the feet (times the scale, plus 0.7
    /// yd), read by a box query of the MD20 file image with no bone matrix that returns
    /// `out+0x20 − out+0x14`. The overhead name instead uses the live posed attachment, which bobs.
    /// The header box's Z for a model with no sequences.
    pub stand_box_z: f32,
    /// How far the camera pivot drops while swimming: Stand's box `max.z` less Swim's, under zero for
    /// a model that swims higher than it stands (an orc male), and `0.0` without a Swim sequence. The
    /// reference adds the neck height (`attach17.z + 0.0972222`) to three presets,
    /// `[cam+0x14c]`/`+0x150`/`+0x154`, then lowers the swim one by this times the scale
    /// (`0x605146`). `HumanMale.m2` drops `0.3882572` at scale 1.
    pub swim_pivot_drop: f32,
    /// How far the pivot drops in first person by the unit's stand state, 0 to 8, over the box of
    /// that state's animation (`0x604ec6`-`0x60516f`). Low, medium and high chairs are 4 to 6.
    pub stand_state_pivot_drops: [f32; 9],
    /// The same for a rider, over the box of Mount (`0x605177`).
    pub mount_pivot_drop: f32,
    /// Model-space Z of attachment 0, the seat a mount's rider and its camera pivot are raised by
    /// (`0x6051b5`).
    pub seat_z: Option<f32>,
    /// How far a mount's seat drops in a taxi flight, over the box of Fly; `0.0` without that
    /// sequence (`0x6051d6`-`0x605255`).
    pub fly_seat_drop: f32,
}

/// Read an M2's bounds from the chain, by model or doodad (`.mdx`/`.mdl`) path.
pub fn load_m2_bounds(chain: &mut Chain, raw_path: &str) -> Result<M2Bounds> {
    let (_, model) = read_model(chain, raw_path)?;
    Ok(parse_m2_bounds(&model))
}

/// The sequence animation id `anim_id` resolves to through the lookup. An id is not a record
/// number: a chicken's record 0 is a flap and its Stand is index 2. `None` for an absent id
/// (`0xffff`) or one out of range, the presence test folded into the box query.
fn sequence(model: &M2Model, anim_id: u16) -> Option<&M2Sequence> {
    model.sequences.get(model.sequence_slot(anim_id)?)
}

/// The Stand sequence: animation id 0 through the lookup, else record 0; `None` only when the
/// model has no sequences.
fn stand(model: &M2Model) -> Option<&M2Sequence> {
    sequence(model, 0).or(model.sequences.first())
}

/// The Stand box's Z extent, which the chat bubble anchors on; `None` without sequences.
fn stand_box_z(model: &M2Model) -> Option<f32> {
    let s = stand(model)?;
    Some(s.bounds_max[2] - s.bounds_min[2])
}

/// `AnimationData` id 42, Swim: the second box queries.
const SWIM_ANIM_ID: u16 = 42;

/// The camera's swim pivot drop ([`M2Bounds::swim_pivot_drop`]). The reference requires ids 0 and
/// `0x2a` both present; here Stand resolves through [`stand`], the box the chat bubble reads.
fn swim_pivot_drop(model: &M2Model) -> f32 {
    let (Some(stand), Some(swim)) = (stand(model), sequence(model, SWIM_ANIM_ID)) else {
        return 0.0;
    };
    stand.bounds_max[2] - swim.bounds_max[2]
}

/// How far the box of `ids`' first authored sequence ends under Stand's; `0.0` with none, where the
/// reference's walk (`0x826350`) ends at Stand. `ids` is an animation and its fallbacks.
fn pose_drop(model: &M2Model, ids: &[u16]) -> f32 {
    let pose = ids.iter().find_map(|&id| sequence(model, id));
    let (Some(stand), Some(pose)) = (stand(model), pose) else {
        return 0.0;
    };
    stand.bounds_max[2] - pose.bounds_max[2]
}

/// The animations of the stand states 0 to 8 (the table at `0x6053ac`), each with its
/// `AnimationData` fallbacks but Stand. States 0 and 2 take Stand itself.
const STAND_STATE_ANIMS: [&[u16]; 9] = [
    &[],
    &[97, 96],
    &[],
    &[100, 99],
    &[102],
    &[103],
    &[104],
    &[6, 1],
    &[115, 114],
];
/// `AnimationData` ids 91, Mount, and 135, Fly.
const MOUNT_ANIM_ID: u16 = 91;
const FLY_ANIM_ID: u16 = 135;

/// A parsed M2's bounds, for the Bevy `AssetLoader`.
pub fn parse_m2_bounds(model: &M2Model) -> M2Bounds {
    let h = &model.header;
    let vert_max_from_origin = model
        .vertices
        .iter()
        .map(|v| {
            let p = v.position;
            (p.x * p.x + p.y * p.y + p.z * p.z).sqrt()
        })
        .fold(0.0_f32, f32::max);
    // The Stand box, or the header box for a model with no sequences (the reference's static path).
    let stand_z = stand_box_z(model).unwrap_or(h.bounding_box_max[2] - h.bounding_box_min[2]);
    M2Bounds {
        sphere_radius: h.bounding_sphere_radius,
        bbox_min: h.bounding_box_min,
        bbox_max: h.bounding_box_max,
        collision_box_min: h.collision_box_min,
        collision_box_max: h.collision_box_max,
        vert_max_from_origin,
        pivot_z: model.pivot_attach_z,
        stand_box_z: stand_z.max(0.0),
        swim_pivot_drop: swim_pivot_drop(model),
        stand_state_pivot_drops: STAND_STATE_ANIMS.map(|ids| pose_drop(model, ids)),
        mount_pivot_drop: pose_drop(model, &[MOUNT_ANIM_ID]),
        seat_z: model.attachment(0).map(|a| a.position[2]),
        fly_seat_drop: pose_drop(model, &[FLY_ANIM_ID]),
    }
}
