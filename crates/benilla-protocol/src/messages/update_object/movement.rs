use crate::messages::movement::TransportPose;
use crate::wire::Vector3d;

/// Object class (the `TypeId` on a create packet).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectType {
    Object,
    Item,
    Container,
    Unit,
    Player,
    GameObject,
    DynamicObject,
    Corpse,
}

impl ObjectType {
    pub(super) fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Item,
            2 => Self::Container,
            3 => Self::Unit,
            4 => Self::Player,
            5 => Self::GameObject,
            6 => Self::DynamicObject,
            7 => Self::Corpse,
            _ => Self::Object,
        }
    }
}

/// The spline a `LIVING` unit is already riding when it streams in (`packet_builder.cpp:152`).
/// vmangos builds every spline as Catmull-Rom (`spline.cpp:52`), so the wire array is
/// `[phantom, p₀, …, pₙ, tail]` and [`Self::path`] is its walkable range `1 ..= len − 2`.
#[derive(Debug, Clone, PartialEq)]
pub struct CreateSpline {
    /// The travel-order polyline in raw WoW coords, start to endpoint.
    pub path: Vec<[f32; 3]>,
    /// The server's spline id (`MoveSpline::GetId`), as on `MonsterMove`.
    pub id: u32,
    /// Ms of the path already ridden (`MoveSpline::timePassed`); start the ride at now minus this.
    pub time_passed_ms: u32,
    /// Duration in ms at one constant speed, time uniform in arc length (`MoveSpline.cpp:125-135`).
    pub duration_ms: u32,
    /// `MoveSplineFlag::Flying`: a 3-D flight path (keep the spline's Z); clear for a ground walk.
    pub flying: bool,
    /// `MoveSplineFlag::Cyclic`: the server loops this path forever.
    pub cyclic: bool,
    /// `MoveSplineFlag::Enter_Cycle`: the first wrap drops the path's entry (`0x98c940`).
    pub enter_cycle: bool,
    /// The running lap's and the next lap's duration modifiers (`spline+0x204`, `+0x208`).
    pub duration_mods: [f32; 2],
    /// The Catmull-Rom control points outside [`Self::path`], the wire array's first and last.
    pub phantoms: [[f32; 3]; 2],
    /// `MoveSplineFlag::Runmode`; its absence forces walk mode on.
    pub run_mode: bool,
    /// `MoveSplineFlag::Parabolic`: the jump arc, as on `MonsterMove`.
    pub arc: Option<crate::messages::SplineArc>,
    /// `MoveSplineFlag::OrientationFixed`: the unit keeps its facing along the path.
    pub facing_fixed: bool,
    /// `MoveSplineFlag::Falling`, as on `MonsterMove`.
    pub falling: bool,
    /// The facing taken when the walk ends (`0x4f4b71`..`0x4f4ba0`), as on `MonsterMove`.
    pub final_facing: crate::messages::MonsterMoveFacing,
    /// Catmull-Rom over the nodes, else straight lines: `flags & 0x42000` (`0x6f15c3`), which
    /// overwrites the wire's mode byte before any evaluation.
    pub catmull_rom: bool,
    /// The spline flags as sent, which the create copies whole (`0x6f1520`).
    pub flags: u32,
    /// The effect start time as sent, a parabolic arc's or an animation tier's.
    pub effect_start_ms: u32,
}

/// A `LIVING` block's live mover state: the `MOVEMENTFLAGS` word and the swim pitch that rides it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MoverState {
    /// The `MOVEMENTFLAGS` word (the movement block's `+0x44`).
    pub flags: crate::messages::MoveFlags,
    /// Swim pitch in radians, +up; on the wire only with `MOVEFLAG_SWIMMING`, else `0.0`.
    pub pitch: f32,
    /// 3.3.5a's extra movement flags, raw (the movement block's `+0x48`).
    pub flags2: u16,
}

/// The decoded fields of a movement block; the rest is read and discarded to stay aligned.
pub struct MovementBlock {
    pub position: Option<(Vector3d, f32)>,
    /// A `LIVING` block's mover state. The reference merges these flags under the relay's
    /// `0x75a07dff` mask and commits the pitch at once, so a unit streaming in mid-swim is pitched
    /// on its first frame.
    pub mover: Option<MoverState>,
    /// A `LIVING` block's nine speeds in wire order: walk, run, run back, swim, swim back, flight,
    /// flight back, turn rate, pitch rate.
    pub speeds: Option<[f32; 9]>,
    /// A ship's or elevator's path progress in ms at create, the anchor its cycle runs from
    /// (`Object.cpp:590-605`); no other object sets `UPDATE_FLAG_TRANSPORT`.
    pub transport_progress: Option<u32>,
    /// The pose local to a transport's frame: a `LIVING` block's rider tail
    /// (`MOVEFLAG_ON_TRANSPORT`), or a `POSITION` block's transport guid, local position and
    /// transport facing (`0x4d38cb`), with seat `-1`.
    pub transport: Option<TransportPose>,
    /// The path this unit is already walking at create (`MOVEFLAG_SPLINE_ENABLED`).
    pub spline: Option<CreateSpline>,
    /// `UPDATEFLAG_VEHICLE`: the unit's `Vehicle.dbc` id and its facing at create, from which
    /// the vehicle's facing limits run (`0x757fa0`).
    pub vehicle: Option<(u32, f32)>,
    /// `UPDATEFLAG_HAS_TARGET`: the unit's attack target (`0x4d39cb`), the state
    /// `SMSG_ATTACKSTART` sets; `None` for none or a zero guid.
    pub attack_target: Option<u64>,
}

impl MovementBlock {}
