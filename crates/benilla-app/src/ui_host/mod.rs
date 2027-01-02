//! The machinery under the windows: the script host, text, the draw passes, model panes, the cursor
//! and text input.

pub(crate) mod banned_addons;
pub(crate) mod cursor;
pub(crate) mod gamma;
pub(crate) mod layout;
pub(crate) mod model_frame;
pub(crate) mod models;
pub(crate) mod npc_text;
pub(crate) mod opaque2d;
pub(crate) mod pass;
pub(crate) mod pass_render;
pub(crate) mod portrait;
pub(crate) mod saved;
pub(crate) mod screen_fade;
pub(crate) mod screen_layer;
pub(crate) mod script;
pub(crate) mod script_calls;
pub(crate) mod shaders;
pub(crate) mod smart_rect;
pub(crate) mod text;
pub(crate) mod text_filter;
pub(crate) mod textinput;
pub(crate) mod warden;
pub(crate) mod world_backdrop;
