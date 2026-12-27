//! Chat bubbles: the speech bubble a chat line spawns over the speaker, a 2-D overlay like the
//! V-plate ([`crate::vplates`]).
//!
//! - Spawn (from the `SMSG_MESSAGECHAT` display path): the sender resolves to a live unit, its CVar
//!   is on, the text is non-empty, the unit carries no V-plate (a live bubble in turn hides the
//!   overhead name, [`BubblesActive`]), and the local player is within 25 yd (3-D). Self is not
//!   excluded. A new line replaces the old bubble, never queues.
//! - Removal: the plate's bind (`0x725739`) and the unit's disable (`0x7350ee`) drop the bubble.
//! - Anchor: unit z + height + 0.7, bottom-seated, growing upward. The height is the posed overhead
//!   attachment's over the model. The world step takes the point (`0x56c6f5`-`0x56c775`) and every
//!   render projects it as it stands (`0x56c3b5`).
//! - Shown while the interface is, else hidden with its time and fade running on (`0x56c559`).
//! - Fade: in while the last render drew the speaker (`0x56c5ca`) and it is within 25 yd
//!   (`0x56c5e9`), else out.
//! - Stacking: the live list sits in show-time order, oldest at the head (`0x56cde0`), and takes
//!   frame levels 2, 3, 4… from the head (`0x56d215`), so the newest speaker's card stacks on top.
//!
//! Only say, party, yell, monster say/yell and the party leader's line bubble: the reference's
//! bubble filter (`0x720010`) admits types 1, 2, 6, 12, 14 and 51.
//!
//! Deviation: sizes ride the plates' damped diagonal basis ([`plate_basis`]), not the unbounded
//! reference law, so bubble text and plate text keep one em at every window size.

use std::collections::HashMap;

use bevy::ecs::entity::EntityHashSet;
use bevy::prelude::*;

use benilla_ui::layout::Rect as GxRect;
use benilla_ui::script::{inset_atlas_bleed, pieces, Backdrop, Insets};
use benilla_ui::script::{JustifyH, JustifyV, Outline};

use crate::entities::mount::MountChild;
use crate::entities::{AttachPoints, VisualAttached, ATTACH_OVERHEAD, ATTACH_OVERHEAD_MOUNTED};
use crate::net::{Guid, NetEntity, SelfGuid, SelfPlayer};
use crate::ui_chat::{default_color, ChatEventKind};
use crate::ui_pass::{overlay_z, UiQuad, UiQuadAppend, UiQuads, UvRect};
use crate::ui_text::{layout_text_quads, measure_text, FontSpec, Justify, TextSeat, UiFontAtlas};
use crate::vehicle::{Passenger, UnitPlaces};
use crate::vplates::{device_snap, gx_px, plate_basis, text_px, VPlates};
use benilla_assets::{AssetSet, WorldAssets};
use benilla_world::view::WorldCamera;

/// The two bubble CVars (`0x51e16a`, `0x51e192`), booting at the reference's defaults, both on.
#[derive(Resource)]
pub(crate) struct BubbleConfig {
    /// `ChatBubbles`: say, yell and their monster variants.
    pub(crate) all: bool,
    /// `ChatBubblesParty`: party lines, which the reference gates separately.
    pub(crate) party: bool,
}

impl Default for BubbleConfig {
    fn default() -> Self {
        Self {
            all: true,
            party: true,
        }
    }
}

/// The bubble art.
const BG_TEXTURE: &str = "Interface\\Tooltips\\ChatBubble-Background";
const EDGE_TEXTURE: &str = "Interface\\Tooltips\\ChatBubble-Backdrop";
const TAIL_TEXTURE: &str = "Interface\\Tooltips\\ChatBubble-Tail";

/// The 0.7 yd lift over the anchor height (`0x56c769`).
const LIFT: f32 = 0.7;
/// The spawn and per-frame range gate, 25 yd squared (`[0xa104b0]`, read at `0x7200ce` and in the
/// per-frame update at `0x56c5e9`).
const MAX_DIST_SQ: f32 = 625.0;
/// The 250 ms linear fade, in and out.
const FADE_SECS: f32 = 0.25;
/// `NAMEPLATE_FONT` at 0.01 gx, the plate name's em.
const TEXT_H: f32 = 0.01;
/// The body margin around the text layout, all four sides (`0x3c23d70a`).
const MARGIN: f32 = 0.01;
/// The text wrap hard cap, gx (0.2).
const WRAP_W: f32 = 0.2;
/// The border unit (edge size, insets, tail side): 16/1024 of the screen width.
const BORDER_FRAC: f32 = 16.0 / 1024.0;

/// Paint order inside one bubble's level: the tail covers the bottom edge piece and the text draws
/// last, as the reference's batch drains textures before font strings.
const Z_BG: u64 = 0;
const Z_EDGE: u64 = 1;
const Z_TAIL: u64 = 2;
const Z_TEXT: u64 = 3;

/// The z base for the bubble at `rank` from the head, oldest first: the reference's per-frame
/// `SetFrameLevel(2 + i)` walk (`0x56d1ef`-`0x56d224` -> `0x56d215`), one level per bubble, under
/// the V-plates' 10 while there are at most eight.
fn level_z(rank: usize) -> u64 {
    let level = (rank as u64).min(overlay_z::BUBBLE_MAX_LEVEL);
    overlay_z::BUBBLE + level * overlay_z::BUBBLE_STRIDE
}

/// The CVar gating this kind's bubble (the bubble filter `0x720010`: types 2 and 51 read
/// `chatBubblesParty`, 1, 6, 12 and 14 `chatBubbles`); `None` for a kind that does not bubble.
fn bubble_cvar(kind: ChatEventKind, cfg: &BubbleConfig) -> Option<bool> {
    use ChatEventKind as K;
    match kind {
        K::Party | K::PartyLeader => Some(cfg.party),
        K::Say | K::Yell | K::MonsterSay | K::MonsterYell => Some(cfg.all),
        _ => None,
    }
}

/// The word count: maximal runs of characters other than space and tab.
fn word_count(text: &str) -> u32 {
    let mut words = 0u32;
    let mut in_word = false;
    for b in text.bytes() {
        let sep = b == b' ' || b == b'\t';
        if !sep && !in_word {
            words += 1;
        }
        in_word = !sep;
    }
    words
}

/// The lifetime: `base + perWord·(words−1)` ms, 2750/750 for others and 1500/500 for the local
/// player.
fn duration_secs(words: u32, is_self: bool) -> f32 {
    if words == 0 {
        return 0.0;
    }
    let (base, per) = if is_self { (1500, 500) } else { (2750, 750) };
    (base + per * (words - 1)) as f32 / 1000.0
}

/// Bubble text is plain, coloured only by chat type: colour escapes and hyperlink wrappers strip
/// (their display text stays), and `||` stays escaped for the glyph layout's markup parser.
fn sanitize(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'|' {
            // Copy the whole non-escape run at once (UTF-8 safe: '|' is single-byte).
            let start = i;
            while i < b.len() && b[i] != b'|' {
                i += 1;
            }
            out.push_str(&text[start..i]);
            continue;
        }
        match b.get(i + 1) {
            Some(b'|') => {
                out.push_str("||");
                i += 2;
            }
            Some(b'c') | Some(b'C') if i + 10 <= b.len() => i += 10,
            Some(b'r') | Some(b'R') => i += 2,
            Some(b'H') => {
                // Skip the opener through its `|h`; the closing `|h` drops in the arm below.
                i += 2;
                while i < b.len() && !(b[i] == b'|' && b.get(i + 1) == Some(&b'h')) {
                    i += 1;
                }
                i += 2;
            }
            Some(b'h') => i += 2,
            // A dangling or unknown escape renders as a literal pipe.
            _ => {
                out.push_str("||");
                i += 1;
            }
        }
    }
    out
}

/// The bleed inset for one border piece; zero texels (no patch chain) leaves the UVs alone.
fn pieces_inset(uvs: [[f32; 2]; 4], texels: Vec2) -> [[f32; 2]; 4] {
    if texels.x <= 0.0 || texels.y <= 0.0 {
        return uvs;
    }
    inset_atlas_bleed(uvs, texels.x, texels.y)
}

/// The frame's bottom-left origin, bottom-center on the seat. Deviation: snapped onto the device
/// pixel grid ([`device_snap`]) so the border art blits 1:1; the reference seats it fractionally.
fn seat_origin(seat: Vec2, w: f32, scale: f32) -> Vec2 {
    Vec2::new(
        device_snap(seat.x - w * 0.5, scale),
        device_snap(seat.y, scale),
    )
}

/// The border unit in logical px: 16/1024 of the screen width, in the damped size basis.
fn border_px(viewport: Vec2, basis: f32) -> f32 {
    let width_gx = viewport.x / viewport.length();
    gx_px(width_gx * BORDER_FRAC, basis).max(1.0)
}

/// The bubble spawn (`0x720010`), inside the chat line's handling at the poll (`0x50a970`): the
/// kind and its CVar, the sender, the words, a live unit, no plate on it (`[unit+0xc38]`, tested at
/// `0x720019`), the local player within 25 yd; a fresh bubble replaces the old one, never queues.
/// The plate test reads the plates as the last render's walk left them, so a line on the frame a
/// plate releases (`0x72b38c`, later in the render) gets none.
pub(crate) fn spawn_bubble(world: &mut World, sender_guid: u64, kind: ChatEventKind, raw: &str) {
    let refuse = |why: &str| {
        if benilla_assets::trace::enabled_for("bub") {
            benilla_assets::trace::line("bub", &format!("refuse guid={sender_guid:#x} {why}"));
        }
    };
    let Some(cfg) = world.get_resource::<BubbleConfig>() else {
        return;
    };
    match (sender_guid, bubble_cvar(kind, cfg)) {
        (0, _) => return refuse("push:senderless"),
        (_, None) => return refuse(&format!("push:{kind:?}-never-bubbles")),
        (_, Some(false)) => return refuse(&format!("push:{kind:?}-cvar-off")),
        _ => {}
    }
    // The language pass, then the link strip (`0x56c801`).
    let text = sanitize(&benilla_ui::language::process(raw));
    let words = word_count(&text);
    if words == 0 {
        return refuse("empty-text"); // no words, no lifetime, no bubble
    }
    let mut units = world.query_filtered::<(Entity, &Guid, &Transform), (
        With<NetEntity>,
        crate::portrait::NotBooth,
    )>();
    let Some((entity, tf)) = units
        .iter(world)
        .find(|(_, g, _)| g.0 == sender_guid)
        .map(|(e, _, tf)| (e, *tf))
    else {
        return refuse("sender-not-a-live-unit");
    };
    // An active V-plate blocks the bubble: a plated hostile's yell shows none.
    if world
        .get_resource::<VPlates>()
        .is_some_and(|v| v.0.contains(&entity))
    {
        return refuse("v-plate-on-speaker");
    }
    let mut me =
        world.query_filtered::<&Transform, (With<SelfPlayer>, crate::portrait::NotBooth)>();
    let Ok(self_tf) = me.single(world).copied() else {
        return refuse("no-local-player");
    };
    let d2 = (tf.translation - self_tf.translation).length_squared();
    if d2 > MAX_DIST_SQ {
        return refuse(&format!("out-of-range dist={:.1}yd", d2.sqrt()));
    }
    let is_self = world
        .get_resource::<SelfGuid>()
        .is_some_and(|s| s.0 == Some(sender_guid));
    let c = default_color(kind);
    let now = world.get_resource::<Time>().map_or(0.0, Time::elapsed_secs);
    let Some(mut bubbles) = world.get_resource_mut::<Bubbles>() else {
        return;
    };
    // Replace, never queue: the old bubble leaves the list and the fresh one is linked at the tail
    // (`0x56ced5`), its relink flag ordering it at the next world step.
    bubbles.order.retain(|&g| g != sender_guid);
    bubbles.order.push(sender_guid);
    bubbles.live.insert(
        sender_guid,
        Bubble {
            text,
            color: [
                f32::from(c[0]) / 255.0,
                f32::from(c[1]) / 255.0,
                f32::from(c[2]) / 255.0,
            ],
            born: now,
            duration: duration_secs(words, is_self),
            point: None,
            shown: true,
            drawn: None,
            alpha: 0.0,
            relink: true,
            seat: None,
        },
    );
}

/// One live bubble: the bubble frame and the unit's handle to it (`+0xc3c`, set at `0x7200fb`).
struct Bubble {
    /// The [`sanitize`]d display text.
    text: String,
    /// The chat-type colour (the 94-entry table), sRGB 0..1.
    color: [f32; 3],
    /// `Time::elapsed_secs` at spawn.
    born: f32,
    /// The steady window after the fade-in ([`duration_secs`]).
    duration: f32,
    /// Its world point as the last world step stored it (`0x56c74a`, `0x56c75c`, `0x56c775`);
    /// `None` until one finds the model loaded, and no render seats the bubble before (`[+0x2dc]`).
    point: Option<Vec3>,
    /// Whether the last world step showed its frame (`0x56c564`) or hid it (`0x56c56b`).
    shown: bool,
    /// Whether the last render that drew a world drew the speaker; `None` before the first read.
    drawn: Option<bool>,
    /// Fade alpha 0..1, ramped toward the eligibility verdict.
    alpha: f32,
    /// The creation's relink flag (`0x56c981`, bit `0x8`): the world step re-inserts it in sorted
    /// order once (`0x56d199`-`0x56d1b1`).
    relink: bool,
    /// Where the last render put it, from the world frame's bottom left corner, y up, in window
    /// diagonals, as its anchor holds it (`0x56c4bb`); `None` until one has.
    seat: Option<Vec2>,
}

/// The live bubbles by speaker guid, at most one per unit, and the world step's frame-level order.
#[derive(Resource, Default)]
struct Bubbles {
    live: HashMap<u64, Bubble>,
    /// The live guids in the reference's list order, oldest show time at the head as `0x56cde0`
    /// leaves it; the frame-level walk takes it from there (`0x56d215`).
    order: Vec<u64>,
    /// The camera position the last world step compared against (`0xbeafc0`-`0xbeafc8`), and
    /// whether one has been stored (`0xbeafbc`).
    seen_camera: bool,
    last_camera: Option<Vec3>,
}

/// Units with a live bubble this frame, whose overhead name is suppressed (`+0xc3c` ≠ 0,
/// `0x729d00`).
#[derive(Resource, Default)]
pub(crate) struct BubblesActive(pub(crate) EntityHashSet);

/// The bubble art, loaded at boot. The edge strip tiles UVs past 1 (repeat); bg and tail clamp.
#[derive(Resource)]
struct BubbleArt {
    bg: Handle<Image>,
    edge: Handle<Image>,
    tail: Handle<Image>,
    /// The edge atlas's size in texels, for the half-texel bleed inset.
    edge_texels: Vec2,
}

fn load_bubble_art(
    mut commands: Commands,
    assets: Option<ResMut<WorldAssets>>,
    mut images: ResMut<Assets<Image>>,
) {
    let Some(mut assets) = assets else {
        return; // no game data (a bare test app); `draw_bubbles` tolerates the missing art
    };
    let bg = assets.sprite_texture(BG_TEXTURE, &mut images);
    let edge = assets.sprite_texture_tiled(EDGE_TEXTURE, &mut images);
    let tail = assets.sprite_texture(TAIL_TEXTURE, &mut images);
    let (Some(bg), Some(edge), Some(tail)) = (bg, edge, tail) else {
        warn!("chat_bubble: bubble art missing from the patch chain — bubbles will not draw");
        return;
    };
    let edge_texels = images.get(&edge).map_or(Vec2::ZERO, |i| {
        let s = i.texture_descriptor.size;
        Vec2::new(s.width as f32, s.height as f32)
    });
    commands.insert_resource(BubbleArt {
        bg,
        edge,
        tail,
        edge_texels,
    });
}

/// A speaker at the world step: its body's frame, whether its model is loaded, whether it is mounted
/// and whether it rides a vehicle.
type Speaker = (
    Entity,
    &'static Guid,
    &'static GlobalTransform,
    Has<VisualAttached>,
    Has<MountChild>,
    Has<Passenger>,
);

/// The chat bubbles' world step (`0x4fa057` -> `0x56d050`), in the world frame's work after its
/// `OnUpdate`: show or hide each bubble with the interface, ramp its fade against its lifetime, the
/// speaker's last draw and the 25 yd re-test, take its point, drop the dead ones, publish
/// [`BubblesActive`], and re-insert the relinked bubbles when the camera moved or one is new
/// (`0x56d071`-`0x56d1b1`).
#[allow(clippy::too_many_arguments, clippy::type_complexity)] // one Bevy system's full input set
fn update_bubbles(
    mut bubbles: ResMut<Bubbles>,
    mut active: ResMut<BubblesActive>,
    vplates: Res<VPlates>,
    units: Query<Speaker, (With<NetEntity>, crate::portrait::NotBooth)>,
    self_q: Query<Entity, (With<SelfPlayer>, crate::portrait::NotBooth)>,
    camera: Query<(&Transform, Option<&Camera>), With<WorldCamera>>,
    attach: AttachPoints,
    places: UnitPlaces,
    scene: benilla_world::scene_draw::SceneShown,
    world_ui: Res<crate::ui_script::WorldUiShown>,
    time: Res<Time>,
) {
    // `0x56d06b`-`0x56d0dd`: the camera's position against the stored one, exact; the first
    // world step counts as a move (the stored flag starts clear).
    let camera = camera.single().ok();
    let cam_pos = camera.map(|(t, _)| t.translation);
    // Whether the last render drew a world: one that did not (`0x4f8f0d`, `0x4f8f1e`) ran no cull,
    // and each speaker's verdict stands.
    let culled = camera.is_none_or(|(_, c)| c.is_none_or(|c| c.is_active));
    let cam_moved = match cam_pos {
        Some(p) => {
            let moved = !bubbles.seen_camera || bubbles.last_camera != Some(p);
            bubbles.seen_camera = true;
            bubbles.last_camera = Some(p);
            moved
        }
        None => {
            let moved = !bubbles.seen_camera;
            bubbles.seen_camera = true;
            moved
        }
    };
    active.0.clear();
    let now = time.elapsed_secs();
    let step = time.delta_secs() / FADE_SECS;
    let me = self_q.single().ok().and_then(|e| places.position(e));
    // `[0xac80a8]`, on until a script turns it off.
    let ui_shown = world_ui.0;
    // The typed sender lookup, a linear scan of the small streamed set.
    let find = |guid: u64| units.iter().find(|u| u.1 .0 == guid);
    if bubbles.live.is_empty() {
        bubbles.order.clear();
        return;
    }
    let mut dead = Vec::new();
    for (guid, b) in bubbles.live.iter_mut() {
        let Some((entity, _, body, loaded, mounted, riding)) = find(*guid) else {
            dead.push(*guid); // the speaker despawned, and its bubble with it
            continue;
        };
        // With no player of ours the bubble goes (`0x56c506`).
        let Some(me) = me else {
            dead.push(*guid);
            continue;
        };
        // The plate's bind removes the unit's bubble (`0x72572e`-`0x725742`); a plated speaker is
        // refused a new one above, so a bubble under a live plate is one the bind found.
        if vplates.0.contains(&entity) {
            dead.push(*guid);
            continue;
        }
        // A model still loading holds the bubble as it is, its point and its time (`0x56c546`).
        if !loaded {
            active.0.insert(entity);
            continue;
        }
        b.shown = ui_shown;
        // The speaker's position (`0x56c59a`), a passenger's through its enter and exit (`0x56c588`).
        let Some(at) = places.shown(entity) else {
            continue;
        };
        // The speaker's place in the last scene cull (`0x56c5ca` -> `0x77f0b0`): set on every body
        // (`0x792ecc`, `0x7930ee`, `0x7932db`) and cleared on a kept one (`0x79314a`, `0x793362`),
        // by the frustum the world's rect fits.
        if culled || b.drawn.is_none() {
            b.drawn = Some(scene.kept(entity));
        }
        if now >= b.born + b.duration + FADE_SECS {
            // The permanent fade-out; at 0 the frame recycles (`0x56c6b3`-`0x56c6b5`).
            b.alpha -= step;
            if b.alpha <= 0.0 {
                dead.push(*guid);
                continue;
            }
        } else {
            // Undrawn (`0x56c5d4`) or not within 25 yd (`0x56c5f4`) fades out, both back fade in.
            let near = (at - me).length_squared() < MAX_DIST_SQ;
            let eligible = b.drawn == Some(true) && near;
            b.alpha = if eligible {
                (b.alpha + step).min(1.0)
            } else {
                (b.alpha - step).max(0.0)
            };
        }
        // The posed attachment 18, 29 on a mount, over the model's own height, for a passenger its
        // place on the seat (`0x56c6fa`-`0x56c744`).
        let point = if mounted {
            ATTACH_OVERHEAD_MOUNTED
        } else {
            ATTACH_OVERHEAD
        };
        let on_seat = (riding && !mounted).then(|| attach.root(entity));
        let feet = on_seat.flatten().unwrap_or(body.translation());
        let height = attach.point(entity, point, feet).y - feet.y;
        b.point = Some(at + Vec3::Y * (height + LIFT));
        // The name stays suppressed while the bubble exists, faded or not (`+0xc3c` ≠ 0).
        active.0.insert(entity);
    }
    for g in dead {
        bubbles.live.remove(&g);
    }
    let Bubbles { live, order, .. } = &mut *bubbles;
    order_step(live, order, cam_moved);
}

/// The world step's ordering (`0x56d130`-`0x56d1e9`): every live bubble flagged for a relink
/// (`0x56d199`) or every bubble when the camera moved (`0x56d1a2`) leaves the list into the
/// temporary one in its walk order, and the sorted insert (`0x56cde0`) puts each back ahead of the
/// first live bubble shown no earlier than it (`0x56ce10`-`0x56ce12`), so a tie turns over on
/// each camera move.
fn order_step(live: &mut HashMap<u64, Bubble>, order: &mut Vec<u64>, cam_moved: bool) {
    let old = std::mem::take(order);
    let mut kept = Vec::with_capacity(old.len());
    let mut temp = Vec::new();
    for guid in old {
        let Some(b) = live.get_mut(&guid) else {
            continue;
        };
        let relink = std::mem::take(&mut b.relink);
        if cam_moved || relink {
            temp.push(guid);
        } else {
            kept.push(guid);
        }
    }
    for guid in temp {
        insert_sorted(&mut kept, live, guid);
    }
    *order = kept;
}

/// `0x56cde0`: `guid` goes ahead of the first bubble whose show time is not earlier than its own
/// (`0x56ce10` computes that bubble's time less the new one's, `0x56ce12` takes a non-negative
/// one); appended when none is.
fn insert_sorted(order: &mut Vec<u64>, live: &HashMap<u64, Bubble>, guid: u64) {
    let born = live[&guid].born;
    let at = order
        .iter()
        .position(|&g| live[&g].born >= born)
        .unwrap_or(order.len());
    order.insert(at, guid);
}

/// The bubbles' render step (`0x56c340` at the paint's render): project each live bubble's stored
/// point (`0x56c3b5`) through this frame's camera in its frame-level order and append its quads.
/// With no world to draw the render returns ahead of the walk that seats them (`0x4f8f0d`,
/// `0x4f8f1e`; `0x4f9248`), and one that projects behind the camera is not seated anew
/// (`0x56c3c7`): each, a frame of the interface, draws where the last render put it.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
fn draw_bubbles(
    mut bubbles: ResMut<Bubbles>,
    units: Query<(Entity, &Guid, &Transform), (With<NetEntity>, crate::portrait::NotBooth)>,
    camera: Query<(&Camera, &Transform), (With<WorldCamera>, crate::portrait::NotBooth)>,
    view: Res<benilla_world::camera_step::WorldViewRect>,
    mut atlas: Option<ResMut<UiFontAtlas>>,
    mut quads: ResMut<UiQuads>,
    art: Option<Res<BubbleArt>>,
    // The device scale, for the seat's pixel snap.
    window: Query<&Window, With<bevy::window::PrimaryWindow>>,
) {
    if bubbles.live.is_empty() {
        return;
    }
    // The typed sender lookup, a linear scan of the small streamed set.
    let find = |guid: u64| units.iter().find(|(_, g, _)| g.0 == guid);
    // Every draw refusal is traced under the `bub` tag.
    let refuse = |why: &str, guid: u64| {
        if benilla_assets::trace::enabled_for("bub") {
            benilla_assets::trace::line("bub", &format!("refuse guid={guid:#x} {why}"));
        }
    };
    let (Some((cam, cam_pose)), Some(atlas), Some(art)) =
        (camera.single().ok(), atlas.as_deref_mut(), art.as_deref())
    else {
        return; // no camera, atlas or art: nothing draws
    };
    let cam_tf = GlobalTransform::from(*cam_pose);
    let scale = window.single().map_or(1.0, Window::scale_factor);
    static BUBBLE_TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let trace =
        *BUBBLE_TRACE.get_or_init(|| std::env::var("WOW_BUBBLE_TRACE").as_deref() == Ok("1"));
    let Some(rect) = view.on(cam) else {
        return; // no window: nothing draws
    };
    let (window, corner) = (rect.window(), rect.corner());
    let Bubbles { live, order, .. } = &mut *bubbles;
    for (rank, &guid) in order.iter().enumerate() {
        let Some(b) = live.get_mut(&guid) else {
            continue; // dropped since the world step
        };
        let Some((entity, _, tf)) = find(guid) else {
            continue; // the speaker despawned since the world step
        };
        let Some(point) = b.point else {
            continue; // no model yet, and no place (`0x56c37a`)
        };
        // Off the world frame's rect it is seated all the same: `0x56c3c3` tests the projection's
        // four side flags as one word, and no point is past all four sides. Behind the camera the
        // projection leaves that word unwritten (`0x4f6db8`), a bug: here it is no new seat.
        let at = rect.project(cam, &cam_tf, point);
        if let Some(at) = at {
            b.seat = Some((Vec2::new(at.x, window.y - at.y) - corner) / window.length());
        }
        // A hidden one is seated all the same (`0x56c37a` tests its place alone).
        if b.alpha <= 0.0 || !b.shown {
            continue;
        }
        let last = |seat: Vec2| {
            let at = seat * window.length() + corner;
            Vec2::new(at.x, window.y - at.y)
        };
        let Some(seat) = at.or(b.seat.map(last)) else {
            refuse("never seated", guid);
            continue;
        };
        draw_bubble(
            atlas,
            &mut quads,
            art,
            b,
            seat,
            window,
            scale,
            trace,
            entity,
            point,
            tf.translation,
            cam_pose,
            level_z(rank),
        );
    }
}

/// Append one bubble's draw list: the backdrop pieces, the tail and the wrapped, centered text.
fn draw_bubble(
    atlas: &mut UiFontAtlas,
    quads: &mut UiQuads,
    art: &BubbleArt,
    b: &Bubble,
    seat: Vec2,
    viewport: Vec2,
    scale: f32,
    trace: bool,
    // The `bub` trace's inputs.
    entity: Entity,
    anchor: Vec3,
    unit_pos: Vec3,
    cam_pose: &Transform,
    // This bubble's frame level as a z base.
    z: u64,
) {
    let basis = plate_basis(viewport);
    let border = border_px(viewport, basis);
    let margin = gx_px(MARGIN, basis);

    // Shaped at the exact window-derived em, so the glyphs are never a rescaled bitmap.
    let px = text_px(TEXT_H, basis);
    if px <= 0.0 {
        return;
    }
    let mut e = atlas.lock();
    let spec = FontSpec {
        path: None, // `NAMEPLATE_FONT`: Friz Quadrata, the engine's default face
        height: Some(px),
        outline: Outline::None,
        alpha_gradient: None,
        spacing: 0.0,
        wrap: benilla_ui::script::TextWrap::default(),
    };
    // The wrap law: wider than 0.2 gx wraps at the cap, else max(width, 2 borders).
    let cap = gx_px(WRAP_W, basis);
    let floor = 2.0 * border;
    let (line_w, _) = measure_text(&mut e, &b.text, None, spec);
    let box_w = if line_w > cap { cap } else { line_w.max(floor) };
    let (_, box_h) = measure_text(&mut e, &b.text, Some(box_w), spec);
    let (text_w, text_h) = (box_w.ceil(), box_h.ceil());

    // The frame hugs the text layout plus the margin, bottom-center on the seat, growing upward.
    let w = text_w + 2.0 * margin;
    let h = text_h + 2.0 * margin;
    let origin = seat_origin(seat, w, scale);
    let (left, bottom) = (origin.x, origin.y);
    let frame = Rect::new(left, bottom - h, left + w, bottom);
    let alpha = b.alpha;

    // The backdrop: one value feeds the four insets and both edge-size fields. `pieces` is y-up, so
    // y negates across the seam.
    let bd = Backdrop {
        bg_file: Some(BG_TEXTURE.to_string()),
        edge_file: Some(EDGE_TEXTURE.to_string()),
        tile: false,
        tile_size: 0.0,
        edge_size: border,
        insets: Insets {
            left: border,
            right: border,
            top: border,
            bottom: border,
        },
        bg_color: [1.0; 4],
        border_color: [1.0; 4],
        ..Default::default()
    };
    let up = GxRect::new(-frame.max.y, frame.min.x, -frame.min.y, frame.max.x);
    for p in pieces(up, &bd, 1.0) {
        // Equal insets keep every piece axis-aligned: a y-down rect from its TL and BR corners.
        let rect = Rect::new(
            p.corners[0][0],
            -p.corners[0][1],
            p.corners[2][0],
            -p.corners[2][1],
        );
        // The border pieces share one 256×32 atlas: without the half-texel inset, bilinear blends
        // in the neighbour's column, white at alpha 0 beside the top slice, a pale line.
        let uvs = if p.is_bg {
            p.uvs
        } else {
            pieces_inset(p.uvs, art.edge_texels)
        };
        quads.overlays.push(UiQuad {
            rect,
            z_key: z + if p.is_bg { Z_BG } else { Z_EDGE },
            texture: Some(if p.is_bg {
                art.bg.clone()
            } else {
                art.edge.clone()
            }),
            uv: UvRect::from_corners(uvs),
            color: [1.0, 1.0, 1.0, alpha],
            ..default()
        });
    }
    // The tail: a border-unit square, TOPRIGHT on the bottom lifted border/4.
    let tail_top = frame.max.y - border * 0.25;
    let cx = (frame.min.x + frame.max.x) * 0.5;
    quads.overlays.push(UiQuad {
        rect: Rect::new(cx - border, tail_top, cx, tail_top + border),
        z_key: z + Z_TAIL,
        texture: Some(art.tail.clone()),
        uv: UvRect::FULL,
        color: [1.0, 1.0, 1.0, alpha],
        ..default()
    });
    // The text, centered in the margin box and wrapped at the cap.
    let center = Vec2::new(cx, (frame.min.y + frame.max.y) * 0.5);
    let mut text_quads = layout_text_quads(
        &mut e,
        &b.text,
        Rect::from_center_size(center, Vec2::new(box_w, box_h)),
        [b.color[0], b.color[1], b.color[2], alpha],
        Justify {
            h: JustifyH::Center,
            v: JustifyV::Middle,
        },
        z + Z_TEXT,
        spec,
        // Exact, so the text stays rigid against the device-snapped frame.
        TextSeat::Exact,
    );
    drop(e);
    if trace {
        eprintln!(
            "bubble-trace: viewport={viewport:?} frame=({:.1},{:.1})..({:.1},{:.1}) border={border:.1} alpha={alpha:.2} text={:?}",
            frame.min.x, frame.min.y, frame.max.x, frame.max.y, b.text
        );
    }
    // The jitter decomposition (`WOW_MOVE_TRACE` tag `bub`): `anchor=` and `pos=` differ by the
    // step's height, on Y only for a loaded model off a vehicle, so a wobble across is a defect.
    // Not the eprintln above, whose unbuffered writes would distort frame pacing.
    if benilla_assets::trace::enabled_for("bub") {
        let (cp, cf) = (cam_pose.translation, cam_pose.forward());
        benilla_assets::trace::line(
            "bub",
            &format!(
                "e={} vp=({:.0},{:.0}) anchor=[{:.4},{:.4},{:.4}] cam=[{:.4},{:.4},{:.4}] \
                 fwd=[{:.4},{:.4},{:.4}] pos=[{:.4},{:.4},{:.4}] scr=({:.3},{:.3}) \
                 frame=({:.2},{:.2}) scale={scale:.2}",
                entity.index(),
                viewport.x,
                viewport.y,
                anchor.x,
                anchor.y,
                anchor.z,
                cp.x,
                cp.y,
                cp.z,
                cf.x,
                cf.y,
                cf.z,
                unit_pos.x,
                unit_pos.y,
                unit_pos.z,
                seat.x,
                seat.y,
                frame.min.x,
                frame.max.y,
            ),
        );
    }
    quads.overlays.append(&mut text_quads);
}

/// The unit's disable removes its bubble (`0x7350e3`-`0x7350f6`), at once, so a same-tick revive
/// under the same guid starts without one.
pub(crate) fn unit_disabled(world: &mut World, guid: u64) {
    if let Some(mut bubbles) = world.get_resource_mut::<Bubbles>() {
        bubbles.live.remove(&guid);
        bubbles.order.retain(|&g| g != guid);
    }
}

/// The bubble stage; [`crate::nameplates`] orders after it to read [`BubblesActive`].
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct BubbleSet;

pub(crate) struct ChatBubblePlugin;

/// The two bubble CVars' change callback.
pub(crate) fn on_cvar(ev: On<crate::cvars::CvarChanged>, mut bubbles: ResMut<BubbleConfig>) {
    match ev.key().as_str() {
        "chatbubbles" => bubbles.all = ev.flag(),
        "chatbubblesparty" => bubbles.party = ev.flag(),
        _ => {}
    }
}

impl Plugin for ChatBubblePlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(on_cvar);
        app.init_resource::<BubbleConfig>()
            .init_resource::<Bubbles>()
            .init_resource::<BubblesActive>()
            .add_systems(Startup, load_bubble_art.after(AssetSet::Open))
            // The world step (`0x4fa057` -> `0x56d050`), in the world frame's work after its
            // `OnUpdate` (`0x4fa052`) and ahead of the focus pick and hit test (`0x4fa0c8`-`0x4fa13a`).
            .add_systems(
                crate::game_loop::WorldFrameWork,
                update_bubbles.before(crate::spell::targeting::publish_unit_pick),
            )
            // The render (`0x56c340`), in the UI render after the append lane's clear.
            .add_systems(
                PostUpdate,
                draw_bubbles.in_set(UiQuadAppend).in_set(BubbleSet),
            );
    }
}

#[cfg(test)]
mod world_step_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// Space and tab runs only, not Unicode whitespace.
    #[test]
    fn word_count_is_the_space_tab_run_law() {
        assert_eq!(word_count(""), 0);
        assert_eq!(word_count("   \t "), 0);
        assert_eq!(word_count("hi"), 1);
        assert_eq!(word_count("  hi   there\tfriend  "), 3);
        assert_eq!(word_count("a\u{a0}b"), 1, "NBSP is not a separator");
    }

    #[test]
    fn duration_matches_the_byte_law() {
        assert_eq!(duration_secs(0, false), 0.0);
        assert_eq!(duration_secs(1, false), 2.75);
        assert_eq!(duration_secs(4, false), 5.0);
        assert_eq!(duration_secs(1, true), 1.5);
        assert_eq!(duration_secs(3, true), 2.5);
    }

    #[test]
    fn sanitize_strips_escapes_keeps_display_text() {
        assert_eq!(sanitize("hello"), "hello");
        assert_eq!(sanitize("a||b"), "a||b");
        assert_eq!(sanitize("|cffff0000red|r plain"), "red plain");
        assert_eq!(
            sanitize("look |Hitem:19019|h[Thunderfury]|h!"),
            "look [Thunderfury]!"
        );
        assert_eq!(sanitize("dangling |"), "dangling ||");
        assert_eq!(sanitize("|x odd"), "||x odd");
    }

    /// Both switches on, since a kind whose switch is off cannot show whether the gate admits it.
    #[test]
    fn the_kind_set_is_the_uncontested_v1() {
        use ChatEventKind as K;
        let on = BubbleConfig {
            all: true,
            party: true,
        };
        for k in [K::Say, K::Yell, K::MonsterSay, K::MonsterYell] {
            assert_eq!(bubble_cvar(k, &on), Some(true));
        }
        assert_eq!(
            bubble_cvar(K::Party, &on),
            Some(true),
            "party on its own CVar"
        );
        for k in [
            K::Guild,
            K::Officer,
            K::Whisper,
            K::Emote,
            K::TextEmote,
            K::System,
            K::Channel,
            K::MonsterEmote,
        ] {
            assert_eq!(bubble_cvar(k, &on), None, "{k:?} must not bubble in v1");
        }

        // Both on is the boot state (`0x51e16a`, `0x51e192`); party off leaves say alone.
        let shipped = BubbleConfig::default();
        assert!(shipped.all && shipped.party, "the shipped pair");
        assert_eq!(
            bubble_cvar(K::Party, &shipped),
            Some(true),
            "/p bubbles out of the box"
        );
        let no_party = BubbleConfig {
            all: true,
            party: false,
        };
        assert_eq!(bubble_cvar(K::Party, &no_party), Some(false));
        assert_eq!(
            bubble_cvar(K::PartyLeader, &no_party),
            Some(false),
            "the leader's party line rides the party switch (type 51)"
        );
        assert_eq!(
            bubble_cvar(K::Say, &no_party),
            Some(true),
            "say is untouched"
        );
        let no_say = BubbleConfig {
            all: false,
            party: true,
        };
        assert_eq!(bubble_cvar(K::Say, &no_say), Some(false));
        assert_eq!(
            bubble_cvar(K::Party, &no_say),
            Some(true),
            "party has its own switch"
        );
    }

    /// A logical `round()` would step two physical pixels per axis at 2×.
    #[test]
    fn the_bubble_seat_snaps_on_the_device_grid() {
        // 2×: the grid is every half logical pixel, and every snapped edge is a whole physical px.
        for (seat_y, want) in [(10.0, 10.0), (10.2, 10.0), (10.3, 10.5), (10.6, 10.5)] {
            let o = seat_origin(Vec2::new(100.0, seat_y), 40.0, 2.0);
            assert_eq!(o.y, want, "seat y {seat_y} at 2×");
            assert_eq!(
                (o.y * 2.0).fract(),
                0.0,
                "{} is a whole physical pixel",
                o.y
            );
        }
        // The x half snaps the centered left edge (seat − w/2), where the border blit starts.
        let o = seat_origin(Vec2::new(100.4, 0.0), 41.0, 2.0);
        assert_eq!(o.x, 80.0);
        assert_eq!(((100.4_f32 - 20.5) * 2.0).round() / 2.0, o.x);
        // 1×: identical to a logical round().
        assert_eq!(seat_origin(Vec2::new(0.0, 10.4), 0.0, 1.0).y, 10.0);
        assert_eq!(seat_origin(Vec2::new(0.0, 10.6), 0.0, 1.0).y, 11.0);
        // 1.5×, where a logical round() is never texel-aligned.
        for v in [10.4, 10.9, 11.2] {
            let o = seat_origin(Vec2::new(0.0, v), 0.0, 1.5);
            assert_eq!(
                (o.y * 1.5).fract(),
                0.0,
                "{v} at 1.5× is a whole physical px"
            );
        }
    }

    /// Over a continuous glide the snap displaces any one frame by at most half a device pixel.
    #[test]
    fn the_snap_adds_at_most_half_a_device_pixel_of_step() {
        let scale = 2.0;
        let mut worst: f32 = 0.0;
        // A continuous glide across ~40 px at a fractional per-frame speed, like a run.
        for i in 0..400 {
            let seat = 137.317 + 0.1013 * i as f32;
            let snapped = seat_origin(Vec2::new(0.0, seat), 0.0, scale).y;
            worst = worst.max((snapped - seat).abs());
        }
        assert!(
            worst <= 0.5 / scale + f32::EPSILON,
            "snap displacement {worst} exceeds half a device pixel"
        );
    }

    /// One contiguous band per bubble, ascending with rank, so no two bubbles interleave.
    #[test]
    fn each_bubble_gets_its_own_level_band() {
        // The four pieces of one bubble, in paint order, all inside one level.
        const { assert!(Z_BG < Z_EDGE && Z_EDGE < Z_TAIL && Z_TAIL < Z_TEXT) };
        const { assert!(Z_TEXT < overlay_z::BUBBLE_STRIDE) };
        for rank in 0..8usize {
            // ...and every piece strictly below the next bubble's background.
            assert!(level_z(rank) + Z_TEXT < level_z(rank + 1) + Z_BG);
        }
        assert!(level_z(1) > level_z(0), "later rank draws later");
    }

    /// However many bubbles are live, none reaches the V-plates above or the combat text below.
    #[test]
    fn the_bubble_band_stays_between_its_neighbours() {
        for rank in [0, 1, 1_000, usize::MAX] {
            let z = level_z(rank);
            assert!(z >= overlay_z::BUBBLE, "over the floating numbers");
            assert!(z + Z_TEXT < overlay_z::VPLATE, "under the V-plates");
        }
    }

    fn bubble_at(born: f32, relink: bool) -> Bubble {
        Bubble {
            text: String::new(),
            color: [0.0; 3],
            born,
            duration: 1.0,
            point: Some(Vec3::ZERO),
            shown: true,
            drawn: Some(true),
            alpha: 1.0,
            relink,
            seat: None,
        }
    }

    /// Show time oldest first, a tie with the later insertion ahead of its equal
    /// (`0x56ce10`-`0x56ce12`): the head gets frame level 2 and each later one the next
    /// (`0x56d215`), so the newest speaker draws last, on top.
    #[test]
    fn the_order_is_oldest_first_with_the_newer_equal_line_ahead() {
        let live: HashMap<u64, Bubble> = [(7, 2.0), (3, 4.0), (9, 1.0), (2, 4.0)]
            .into_iter()
            .map(|(guid, born)| (guid, bubble_at(born, false)))
            .collect();
        let mut order = Vec::new();
        for guid in [7, 3, 9, 2] {
            insert_sorted(&mut order, &live, guid);
        }
        assert_eq!(
            order,
            vec![9, 7, 2, 3],
            "oldest at the head; the same-time pair puts the later insertion ahead"
        );
        // The rank the draw uses is the frame level: the newest speaker draws last, on top.
        assert!(level_z(0) < level_z(order.len() - 1));
    }

    /// A camera move re-inserts every bubble in its list walk order (`0x56d199`-`0x56d1a2`):
    /// the sorted insert puts each ahead of its equal, so two tied bubbles turn over on each move.
    #[test]
    fn a_camera_move_reinserts_and_flips_tied_bubbles() {
        let mut live: HashMap<u64, Bubble> = [(8, 1.0), (7, 1.0)]
            .into_iter()
            .map(|(guid, born)| (guid, bubble_at(born, false)))
            .collect();
        // The later spawn (7) went ahead of its equal (8).
        let mut order = vec![7, 8];
        order_step(&mut live, &mut order, false);
        assert_eq!(order, vec![7, 8], "no camera move, no camera relink");
        order_step(&mut live, &mut order, true);
        assert_eq!(
            order,
            vec![8, 7],
            "re-inserting 7 then 8 ahead of its equal flips the tie"
        );
        order_step(&mut live, &mut order, true);
        assert_eq!(order, vec![7, 8], "and the next move flips it back");
    }

    /// A fresh bubble is linked at the tail (`0x56ced5`) with its relink flag set (`0x56c981`):
    /// the next world step moves it into show-time order.
    #[test]
    fn a_fresh_bubble_relinks_from_the_tail_into_show_time_order() {
        let mut live: HashMap<u64, Bubble> = [(8, 2.0), (7, 1.0)]
            .into_iter()
            .map(|(guid, born)| (guid, bubble_at(born, false)))
            .collect();
        // 7 was inserted after 8 as a fresh bubble would be linked, its relink flag still set.
        live.get_mut(&7).unwrap().relink = true;
        let mut order = vec![8, 7];
        order_step(&mut live, &mut order, false);
        assert_eq!(order, vec![7, 8], "the flagged bubble moves ahead of 8");
        assert!(!live[&7].relink, "its relink flag clears as it goes");
    }

    /// Two speakers' lines a moment apart: the world step leaves the bubbles in show-time order,
    /// oldest at the head (`0x56cde0` inserts ahead of the first node shown no earlier,
    /// `0x56ce10`-`0x56ce12`), and the walk gives the head the lowest level (`0x56d215`), so the
    /// newer line's card stacks on top.
    #[test]
    fn the_newer_lines_bubble_stacks_on_top() {
        let (mut app, _) = bubble_app();
        app.world_mut().spawn((
            NetEntity {
                kind: benilla_protocol::EntityKind::Unit,
                display_id: None,
                scale: 1.0,
            },
            Guid(8),
            Transform::from_xyz(0.0, 0.0, 5.0),
            VisualAttached,
        ));
        say(&mut app, 8);
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(500));
        say(&mut app, 7);
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(500));
        app.update();
        let order = app.world().resource::<Bubbles>().order.clone();
        let rank = |g: u64| order.iter().position(|&o| o == g).expect("live");
        assert!(
            level_z(rank(8)) < level_z(rank(7)),
            "the older line (8) under the newer (7): {order:?}"
        );
    }

    /// 16 px at 1024-wide 4:3 (width/64), damped past the plate knee.
    #[test]
    fn border_unit_is_a_64th_of_the_width() {
        let vp = Vec2::new(1024.0, 768.0);
        assert_eq!(border_px(vp, plate_basis(vp)), 16.0);
        let wide = Vec2::new(2560.0, 1440.0);
        let b = border_px(wide, plate_basis(wide));
        assert!(
            b > 16.0 && b < 40.0,
            "damped growth between the native pin and the faithful 40 px, got {b}"
        );
    }

    /// A bare app running the drive, with the local player and one speaker 5 yd apart.
    fn bubble_app() -> (App, Entity) {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<BubbleConfig>()
            .init_resource::<Bubbles>()
            .init_resource::<BubblesActive>()
            .init_resource::<VPlates>()
            .init_resource::<crate::ui_script::WorldUiShown>()
            .init_resource::<UiQuads>()
            .init_resource::<crate::net::GuidIndex>()
            .init_resource::<crate::vehicle::VehicleTables>()
            .init_resource::<Time<Real>>()
            .insert_resource(SelfGuid(Some(1)))
            .add_systems(Update, update_bubbles);
        app.world_mut().spawn((SelfPlayer, Transform::default()));
        let speaker = app
            .world_mut()
            .spawn((
                NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                Guid(7),
                Transform::from_xyz(5.0, 0.0, 0.0),
                VisualAttached,
            ))
            .id();
        (app, speaker)
    }

    fn say(app: &mut App, guid: u64) {
        spawn_bubble(app.world_mut(), guid, ChatEventKind::Say, "hello there");
        app.update();
    }

    /// The plate's bind removes a bubble already up (`0x72572e`-`0x725742`), and the plated
    /// speaker's next line gets none.
    #[test]
    fn a_plate_bind_drops_the_live_bubble() {
        let (mut app, speaker) = bubble_app();
        say(&mut app, 7);
        assert!(app.world().resource::<Bubbles>().live.contains_key(&7));
        assert!(app.world().resource::<BubblesActive>().0.contains(&speaker));

        app.world_mut().resource_mut::<VPlates>().0.insert(speaker);
        app.update();
        assert!(
            !app.world().resource::<Bubbles>().live.contains_key(&7),
            "the bind removed the bubble"
        );
        assert!(
            !app.world().resource::<BubblesActive>().0.contains(&speaker),
            "and with it the name suppression"
        );

        say(&mut app, 7);
        assert!(
            !app.world().resource::<Bubbles>().live.contains_key(&7),
            "a plated speaker gets no bubble"
        );
    }

    /// A line handled while the speaker's plate is up gets no bubble even when the plate releases
    /// later in that frame (`0x720019` reads `[unit+0xc38]` at the line; the release is `0x72b38c`).
    #[test]
    fn a_line_under_a_plate_that_releases_that_frame_gets_no_bubble() {
        let (mut app, speaker) = bubble_app();
        app.world_mut().resource_mut::<VPlates>().0.insert(speaker);
        spawn_bubble(app.world_mut(), 7, ChatEventKind::Say, "hello there");
        app.world_mut().resource_mut::<VPlates>().0.remove(&speaker);
        app.update();
        assert!(
            !app.world().resource::<Bubbles>().live.contains_key(&7),
            "the plate test runs at the line, not at the draw"
        );
    }

    /// The unit's disable removes its bubble at once (`0x7350e3`-`0x7350f6`).
    #[test]
    fn the_unit_disable_drops_the_bubble() {
        let (mut app, _) = bubble_app();
        say(&mut app, 7);
        assert!(app.world().resource::<Bubbles>().live.contains_key(&7));
        unit_disabled(app.world_mut(), 7);
        assert!(!app.world().resource::<Bubbles>().live.contains_key(&7));
    }
}
