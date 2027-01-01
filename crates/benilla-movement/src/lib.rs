//! 3.3.5a's movement and collision layer: the per-mover state, the fall and gravity math, and the
//! swept resolution of the unit's collision body against the world, each function a transcription
//! of one 12340 function, cited by address.
//!
//! The crate depends on nothing, so every float operation is the one written here, in the
//! client's order. The numeric rules are in [`x87`].

pub mod apply;
pub mod blend;
pub mod block;
pub mod body;
pub mod camera;
pub mod contact;
pub mod doodad;
pub mod facet;
pub mod fall;
pub mod falling;
pub mod flags;
pub mod floor;
pub mod frame;
pub mod gather;
pub mod ground;
pub mod link;
pub mod liquid;
pub mod lists;
pub mod map;
pub mod math;
pub mod matrix;
pub mod monster;
pub mod object;
pub mod plot;
pub mod portal;
pub mod push;
pub mod query;
pub mod ray;
pub mod resolve;
pub mod spline;
pub mod sse;
pub mod step;
pub mod sweep;
pub mod terrain;
pub mod trace;
pub mod verbs;
pub mod visited;
pub mod walkable;
pub mod wmo;
pub mod world;
pub mod x87;
