//! What a frame draws, checked at its end over the test harness's full client: every node stands
//! where its parents put it, and every camera holds what its target, lens and pose give.

pub(crate) mod camera_check;
pub(crate) mod frame_check;
mod scene_tests;
