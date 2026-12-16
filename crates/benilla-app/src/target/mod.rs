//! Targeting: the selection, the mouseover pick, click-to-select and the ground selection ring
//! ([`ring`]). The pick is the reference's ([`hover::update_hover`]): a nameplate under the pointer
//! first, then the posed-mesh pick, clamped by the world trace; a click acts on what the press was
//! over ([`PressPick`]).

use bevy::prelude::*;

use crate::creature_anim::Engaged;
use crate::net::{ClientCommand, Guid, NetCommands, ObjectStore, SelfPlayer};
use crate::ui_script::InspectMode;
use benilla_assets::AssetSet;
use benilla_world::interact::{WorldClick, WorldRightClick};

mod by_name;
// `pub(crate)` for the chest live probe, which drives the mouse's own `click::resolve_go_action`.
pub(crate) mod click;
// `pub(crate)` for the hover inspector, which runs the cursor's `cursor_mode::go_highlightable`.
pub(crate) mod cursor_mode;
mod flash;
mod highlight;
pub(crate) mod hover;
mod hover_probe;

/// The hover probe's aim for a cursorless window, as this frame's world trace published it.
pub(crate) fn hover_probe_point() -> Option<bevy::math::Vec2> {
    hover_probe::now()
}

/// Whether the headless hover probe is armed.
pub(crate) fn hover_probe_armed() -> bool {
    hover_probe::armed()
}
pub(crate) mod lock;
mod price_discount;
mod relations;
mod reticle;
// `pub(crate)` for the hover inspector too: its faction catalog feeds `go_highlightable`.
pub(crate) mod ring;
mod roster;
mod scan;
mod script;
pub(crate) mod stone;
pub(crate) mod trap;
pub(crate) mod use_range;
#[cfg(test)]
pub(crate) use script::assist_requests;
pub(crate) use script::ScriptSelect;

/// `Faction.dbc`, our reputation table and the group as one [`SystemParam`], since every reaction
/// function takes all three; `factions` is `Option` so a UI-only harness runs without client data,
/// and `group` so one runs without the party plugin.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ReactionInputs<'w> {
    pub(crate) factions: Option<Res<'w, Factions>>,
    pub(crate) reputations: Res<'w, crate::net::Reputations>,
    group: Option<Res<'w, crate::ui_party::GroupState>>,
}

impl ReactionInputs<'_> {
    /// The group the reaction's party rung asks about; none without the party plugin.
    pub(crate) fn party(&self) -> &dyn GroupMembers {
        party_of(self.group.as_deref())
    }
}

pub(crate) use cursor_mode::{
    corpse_mouseover_eligible, CursorKind, WorldCursor, SERVICE_RANGE_SQ,
};
/// `GO_FLAG_LOCKED`, the bit the lock chain and the GameObject tooltip's "Locked" line read.
pub(crate) use lock::GO_FLAG_LOCKED;
pub(crate) use reticle::{store_cell as store_reticle_cell, ReticleCell};
// This frame's combat-flash verdict, for the ring's material and the nameplate colour gate.
pub(crate) use flash::CombatFlash;
// The discount the repair cost and the taxi fare take off their DBC prices.
pub(crate) use price_discount::vendor_price_discount;
#[cfg(test)]
pub(crate) use price_discount::{human_warrior_fields, stormwind_fixture, HUMAN_WARRIOR};
pub(crate) use relations::{
    can_assist, can_assist_dir, can_attack, can_interact, corpse_friendly, highlight_variant,
    is_friendly, is_possessed_by, selection_color, selection_color_unheld, Assist,
    UNIT_FLAG_POSSESSED,
};
// The attack validator's target half, run in the call that asks, for the player's Attack and the
// pet bar's; the melee probe's press with nothing selected.
pub(crate) use scan::{
    select_round_attacker, AttackNearestRequest, AttackPick, DirectionalTarget, LastEnemy,
    LastFriend,
};
// The setter's rest after its tail, held by the steps that run the tail in the call.
pub(crate) use scan::{
    hold_setter_rest, setter_step, setter_system, setter_tail, SetterRest, SetterRestHold,
};
// The chat layer's by-name asks (`/target`, `/assist`).
pub(crate) use by_name::{
    arm_follow, emote_name_match, resolve_interact_unit, AssistRequest, FollowArm, InteractResolve,
    Match as NameMatch, PlayerLookup, TargetByNameRequest, FOLLOW_TOO_FAR,
};
// The one selection-set path, for the loot response's select.
pub(crate) use by_name::SelectCommit;
// The reaction decode and its faction catalog, which also tint the target frame
// (`TargetFrame_CheckFaction`); `duel_rung` is the same walk, for `/reaction`.
#[cfg(test)]
pub(crate) use ring::NoGroup;
pub(crate) use ring::{
    duel_rung, party_of, reaction_from_player, ring_reaction, Factions, GroupMembers, RingVariant,
};

pub use click::Interact;
pub(crate) use click::{deselect_guid_now, right_click_entity_in_call, DeselectGuid};

/// Our target, set the instant we click, as the 1.12 client does without waiting for the server,
/// and cleared on deselect or when it streams out. `CMSG_SET_SELECTION` carries the guid, which the
/// server records in our `UNIT_FIELD_TARGET`.
#[derive(Resource, Default, Clone)]
pub(crate) struct Selection {
    pub(crate) target: Option<Entity>,
    pub(crate) guid: Option<u64>,
    /// The last-target pair that `TargetLastTarget` reads: the selection set stamps the outgoing
    /// selection, none included, on every change it makes, a select or a deselect; a teardown clear
    /// leaves it.
    pub(crate) last: Option<u64>,
}

/// This frame's pick when it is a unit, player or corpse, by [`hover::update_hover`]. At most one
/// slot is set: the reference makes one pick over all objects and switches on type at the end, and
/// a corpse is not a unit, so it never answers as `target`. Empty while [`HoveredObject`] holds
/// the pick.
#[derive(Resource, Default, Clone, Copy)]
pub(crate) struct Hovered {
    /// The hovered unit or player, the selectable slot.
    pub(crate) target: Option<Entity>,
    pub(crate) guid: Option<u64>,
    /// Ray distance to the pick, refused or not; a plate hover is `0.0`, so UI wins any tie.
    pub(crate) distance: f32,
    /// The hovered corpse: the reference's corpse object fills the interact slot `+0x60`, never the
    /// target.
    pub(crate) corpse: Option<Entity>,
    /// The hovered corpse's guid, which `CMSG_LOOT` and `CMSG_RECLAIM_CORPSE` carry.
    pub(crate) corpse_guid: Option<u64>,
    /// The selectable grader refused the winning pick: both slots are empty but [`Self::distance`]
    /// holds the hit, so a chest behind the unit does not inherit the mouseover. To
    /// [`click::select_on_click`] it is an object hit, which clears no selection.
    pub(crate) refused: bool,
}

impl Hovered {
    /// The picked entity, whichever slot holds it.
    pub(crate) fn any(&self) -> Option<Entity> {
        self.target.or(self.corpse)
    }

    /// The unit the track publishes as `"mouseover"` ([`MouseoverGuid`]): the hovered unit, unless a
    /// nearer GameObject won the pick. The publisher writes whatever won, and the token resolver
    /// re-resolves it as a unit, so a GameObject, a corpse or nothing names nobody.
    pub(crate) fn mouseover(&self, go: &HoveredObject) -> Option<(Entity, u64)> {
        self.target
            .zip(self.guid)
            .filter(|_| !go_is_nearest(self, go))
    }
}

/// The world frame's layer update, its frame leg (`0x4fa147`-`0x4fa21d`): the unit the stock
/// lookup named for the mouse focus this update, an object hit with no world pick behind it
/// (`0x4fa21d`). `None` with the focus on the world or on a frame that names no unit, `Some(None)`
/// where the token names nobody.
#[derive(Resource, Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct FocusFrameUnit(pub(crate) Option<Option<u64>>);

/// Whether the world frame holds the mouse focus this layer update (`0x4fa091`, `0x4fa094`), read
/// from the focus cell at the pass; a nameplate under the pointer is the world's (`0x98ffb9`).
/// Only then does the update hit-test the world and reach the terrain track (`0x4fa13a`,
/// `0x4fa283`). A harness with no VM has only the world.
#[derive(Resource, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct WorldFrameFocus(pub(crate) bool);

impl Default for WorldFrameFocus {
    fn default() -> Self {
        Self(true)
    }
}

/// The object the world frame's track last published (`[0xbd07a0]`, written at `0x51f82d`), which
/// `"mouseover"` resolves: the track writes it in the step that sets the plate and fires
/// `UPDATE_MOUSEOVER_UNIT` (`0x51f8bb`, `0x51f8c6`), so a packet's event before that step reads
/// the old unit; the target break drops it (`0x5243d8`).
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MouseoverGuid(pub(crate) Option<u64>);

/// This frame's pick when it is a GameObject, by [`hover::update_hover`]: usable, never selected.
/// Empty while [`Hovered`] holds the pick. A plate hover is not a world pick, so a press latched
/// across frames still asks [`go_is_nearest`].
#[derive(Resource, Default, Clone, Copy)]
pub(crate) struct HoveredObject {
    pub(crate) target: Option<Entity>,
    pub(crate) guid: Option<u64>,
    /// World-space ray distance to the pick.
    pub(crate) distance: f32,
}

/// This frame's world hit along the cursor ray, by [`hover::update_pick_occlusion`]: a unit or
/// GameObject behind a wall is not hoverable.
#[derive(Resource, Clone, Copy)]
pub(crate) struct PickOcclusion {
    pub(crate) distance: f32,
    /// The world hit point, which the ground-targeting cursor rides, as in the reference.
    pub(crate) point: Option<Vec3>,
    /// The cursor ray's direction, which a right-click on the sky walks along.
    pub(crate) ray: Option<Dir3>,
    /// A GameObject hull nearer than `point`, traced only while a location is wanted: the ground
    /// leg's trace takes GameObject meshes and the world leg's does not (`0x4f9b5c`, `0x7a2a5e`).
    pub(crate) object_ground: Option<ObjectGround>,
}

impl Default for PickOcclusion {
    fn default() -> Self {
        Self {
            distance: f32::INFINITY,
            point: None,
            ray: None,
            object_ground: None,
        }
    }
}

impl PickOcclusion {
    /// The location pick's point: a GameObject hull before the world.
    pub(crate) fn ground_point(&self) -> Option<Vec3> {
        self.object_ground.map(|g| g.point).or(self.point)
    }

    /// The location pick as a cast sends it: on a boat or zeppelin its guid and the point in its
    /// frame, else the world point.
    pub(crate) fn ground_target(&self) -> Option<benilla_protocol::messages::TargetPoint> {
        use benilla_assets::coords::bevy_to_wow;
        match self.object_ground {
            Some(ObjectGround {
                deck: Some((transport, local)),
                ..
            }) => Some(benilla_protocol::messages::TargetPoint {
                transport,
                pos: bevy_to_wow(local),
            }),
            _ => self.ground_point().map(|p| bevy_to_wow(p).into()),
        }
    }
}

/// The ground leg's GameObject hit ([`PickOcclusion::object_ground`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ObjectGround {
    pub(crate) point: Vec3,
    /// On a boat or zeppelin (high guid `0x1FC`), its guid and the point in its frame, Bevy
    /// coords. The hit keeps the point in a transport's frame and the click keeps that guid alone
    /// (`0x4f9d19`, `0x4f7939`); on any other transport, which would send that local point with
    /// no guid, benilla sends the world point.
    pub(crate) deck: Option<(u64, Vec3)>,
}

/// A boat or zeppelin, the one transport a ground click names (`0x4f7927`-`0x4f793e`).
pub(crate) fn is_ship_guid(guid: u64) -> bool {
    guid >> 52 == 0x1FC
}

/// A [`WorldClick`] whose press the UI claimed for a payload drop: it drops and never selects.
#[derive(Message, Clone, Copy)]
pub(crate) struct WorldDropClick;

/// The pick latched on the press, which a click acts on (`0x4fa570`: kind `+0x2d8`, guid `+0x2e0`).
#[derive(Resource, Default, Clone, Copy)]
pub(crate) struct PressPick {
    pub(crate) hovered: Hovered,
    pub(crate) object: HoveredObject,
    pub(crate) occlusion: PickOcclusion,
    /// The context cursor as of the press, which the right-click ladder forks on; the reference's
    /// new-target validation also reads the press's pick, not a live one.
    pub(crate) cursor: cursor_mode::WorldCursor,
    /// The unit dispatcher's attack fork as of the press, which the sword alone cannot carry: the
    /// sword also needs the player's own legs, and a refused player still takes the attack arm.
    pub(crate) attack_fork: cursor_mode::AttackFork,
}

impl PressPick {
    /// Whether the press was an Attack-cursor press, for the reference's new-target validation.
    pub(crate) fn attack(&self) -> bool {
        self.cursor.kind == cursor_mode::CursorKind::Attack
    }

    /// The hit kind the click switches on ([`world_pick`]).
    pub(crate) fn world_pick(&self) -> benilla_ui::script::WorldPick {
        world_pick(&self.hovered, &self.object, &self.occlusion)
    }

    /// The sky with no ray, the pick a charmed player's click acts on (`0x4f7a0e` -> `0x5278c0`).
    pub(crate) fn as_sky(&mut self) {
        self.hovered = Hovered::default();
        self.object = HoveredObject::default();
        self.occlusion = PickOcclusion::default();
    }

    /// Whether the press named an object (a unit, a corpse, a refused unit or a GameObject), the
    /// default action's object leg (`0x4f79a7`), not terrain or nothing.
    pub(crate) fn over_object(&self) -> bool {
        self.hovered.any().is_some() || self.hovered.refused || self.object.target.is_some()
    }
}

/// The reference's one pick as the script sees it: a GameObject, an object hit, a ray hit, the sky.
pub(crate) fn world_pick(
    hovered: &Hovered,
    object: &HoveredObject,
    occlusion: &PickOcclusion,
) -> benilla_ui::script::WorldPick {
    use benilla_ui::script::WorldPick;
    if go_is_nearest(hovered, object) {
        WorldPick::GameObject
    } else if hovered.any().is_some() || hovered.refused {
        WorldPick::Object
    } else if occlusion.distance.is_finite() {
        WorldPick::Terrain
    } else {
        WorldPick::Nothing
    }
}

/// Latch the frame's pick as a press begins, in the press pass after the legs of the click the
/// frame settled and before [`hover::update_hover`] re-picks, so what stands here is last frame's
/// pick at the same cursor, the press's.
pub(crate) fn latch_press_pick(
    buttons: Res<ButtonInput<MouseButton>>,
    hovered: Res<Hovered>,
    object: Res<HoveredObject>,
    occlusion: Res<PickOcclusion>,
    cursor: Res<cursor_mode::WorldCursor>,
    attack_fork: Res<cursor_mode::AttackFork>,
    mut press: ResMut<PressPick>,
) {
    // Either button's down edge arms a pick (clickModes 1 and 2); a chord does not re-latch, as the
    // reference refuses to arm while the other button is held.
    let left = buttons.just_pressed(MouseButton::Left) && !buttons.pressed(MouseButton::Right);
    let right = buttons.just_pressed(MouseButton::Right) && !buttons.pressed(MouseButton::Left);
    if !(left || right) {
        return;
    }
    *press = PressPick {
        hovered: *hovered,
        object: *object,
        occlusion: *occlusion,
        cursor: *cursor,
        attack_fork: *attack_fork,
    };
}

/// Whether the pick is a GameObject, so a click acts on it. The reference makes one pick over all
/// objects and so does [`hover::update_hover`], which fills one of the two readings; given both, as
/// a caller's own pair can be, the GameObject acts only when strictly nearer, and a corpse or a
/// refused pick holds the ground as a unit does.
pub(crate) fn go_is_nearest(character: &Hovered, go: &HoveredObject) -> bool {
    match (character.any().is_some() || character.refused, go.target) {
        (true, Some(_)) => go.distance < character.distance,
        (false, Some(_)) => true,
        _ => false,
    }
}

/// A unit's model-local ring radius, `sqrt(0.5 · sqrt(dx² + dy²))` over the Stand sequence box's
/// horizontal extents; the ring scales it by `OBJECT_FIELD_SCALE_X`. Stamped at attach; a
/// model-less unit has none and takes the ring's fallback radius.
#[derive(Component, Clone, Copy)]
#[component(storage = "SparseSet")]
pub(crate) struct SelectionRadius(pub(crate) f32);

/// The set the targeting chain runs in: readers of [`Selection`], [`Hovered`] or [`CombatFlash`]
/// order after it, or they can read last frame's verdict.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct TargetUpdate;

/// The world frame's pick ([`Hovered`], [`HoveredObject`], [`WorldCursor`]), in
/// [`crate::game_loop::WorldFrameWork`], after the world frame's own `OnUpdate`.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct WorldPick;

/// `deselectOnClick`, behind the Controls panel's Sticky Targeting checkbox, which shows it
/// inverted (`self.invert`). On by default, as in the reference: an empty-world click clears the
/// target (`0x5278c0`, `0x527360`).
#[derive(Resource)]
pub(crate) struct ClickConfig {
    pub(crate) deselect_on_click: bool,
}

impl Default for ClickConfig {
    fn default() -> Self {
        Self {
            deselect_on_click: true,
        }
    }
}

/// `assistAttack`, 1.12's "Attack on assist" option. When set, `/assist`'s shared tail also calls
/// `StartAttack` on the new target, which stands you and sends `CMSG_ATTACKSWING`.
#[derive(Resource, Default)]
pub(crate) struct AssistAttack(pub(crate) bool);

/// `stopAutoAttackOnTargetChange` (`[0xbd0924]`, default "0"), read at the UI target change's tail
/// (`0x524f59`): on, a new target cancels auto-repeat; off, a player in melee swings on at it.
#[derive(Resource, Default)]
pub(crate) struct StopAttackOnTargetChange(pub(crate) bool);

/// The targeting rows' change callback: three flags.
pub(crate) fn on_cvar(
    ev: On<crate::cvars::CvarChanged>,
    mut click: ResMut<ClickConfig>,
    mut assist: ResMut<AssistAttack>,
    mut stop: ResMut<StopAttackOnTargetChange>,
) {
    match ev.key().as_str() {
        "deselectonclick" => click.deselect_on_click = ev.flag(),
        "assistattack" => assist.0 = ev.flag(),
        "stopautoattackontargetchange" => stop.0 = ev.flag(),
        _ => {}
    }
}

/// Targeting: click-to-select + the ground selection ring.
pub(crate) struct TargetPlugin;

impl Plugin for TargetPlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(on_cvar);
        click::register_clear_target(app);
        app.init_resource::<Selection>()
            .init_resource::<ClickConfig>()
            .init_resource::<AssistAttack>()
            .init_resource::<StopAttackOnTargetChange>()
            .init_resource::<SetterRestHold>()
            .init_resource::<Hovered>()
            .init_resource::<FocusFrameUnit>()
            .init_resource::<WorldFrameFocus>()
            .init_resource::<ReticleCell>()
            .init_resource::<MouseoverGuid>()
            .init_resource::<HoveredObject>()
            .init_resource::<PickOcclusion>()
            .init_resource::<PressPick>()
            .init_resource::<WorldCursor>()
            .init_resource::<cursor_mode::AttackFork>()
            .init_resource::<CombatFlash>()
            .init_resource::<scan::TabHistory>()
            .init_resource::<scan::LastEnemy>()
            .init_resource::<scan::LastFriend>()
            .init_resource::<scan::DirectionalTarget>()
            .add_message::<WorldDropClick>()
            .add_message::<AttackNearestRequest>()
            .add_message::<TargetByNameRequest>()
            .add_message::<AssistRequest>()
            .add_message::<click::DeselectGuid>()
            .add_message::<click::ArrivalAttack>()
            .add_message::<Interact>()
            .add_message::<stone::MeetingStoneUse>()
            // At the end of the target chain, which writes the stone's use, so it leaves on the
            // click's own frame.
            .add_systems(
                Update,
                stone::drain_meeting_stone_uses
                    .in_set(TargetUpdate)
                    .after(ring::update_ring),
            )
            .add_systems(
                Startup,
                (
                    ring::setup_ring,
                    reticle::setup_reticle,
                    (ring::load_factions, scan::load_creature_types).after(AssetSet::Open),
                ),
            )
            // The world frame's hit test (`0x4fa13a` -> `0x4f9da0`) and the cursor it sets
            // (`0x4fa314`, `0x4fa31e`), after its own `OnUpdate`: the picks, the cursor, the
            // targeting reticle.
            .add_systems(
                crate::game_loop::WorldFrameWork,
                (
                    // The frame leg's lookup (`0x4fa1e5`), ahead of the track it feeds (`0x4fa293`).
                    hover::pick_focus_frame_unit,
                    hover::update_pick_occlusion,
                    hover::update_hover,
                    cursor_mode::classify_cursor,
                    // Overwrites the classifier's verdict while the targeting cursor is up, as the
                    // reference's dispatcher runs this branch before the object classifier.
                    crate::spell::targeting::drive_targeting_cursor,
                    // Reads the cell that drive's terrain leg lowered: the reference's one caller of
                    // its ground-point range check feeds the cursor and the reticle (`0x4f67a4`).
                    reticle::update_reticle,
                )
                    .chain()
                    .in_set(WorldPick),
            )
            // The world frame's right mouse-down, in the input pass (`0x4f6c10` -> `0x51fb00` at
            // `0x4f6c34`): the targeting cancel (`0x809a60` at `0x51fb25`), then the repair-mode
            // reset (`0x616270` at `0x51fb4b`), so the press frame's pick and `OnUpdate`s already
            // read both modes cleared. A down is taken after the release before it acted whole
            // (`0x5fa68d` -> `0x4f7880`), and ahead of its own binding's pick (`0x563150` at
            // `0x4f6c76`, `0x4fa570` at `0x5fc63f`).
            .add_systems(
                Update,
                (
                    crate::spell::targeting::cancel_targeting_on_right_press,
                    crate::ui_merchant::end_repair_mode_on_right_press,
                )
                    .chain()
                    .in_set(crate::ui_script::UiPress)
                    .after(crate::player::camera::send_world_right_press)
                    .after(crate::spell::targeting::commit_object_cast_on_click)
                    .before(latch_press_pick),
            )
            // After the frame's calls: the clicks, the non-mouse selection writers, then the flash
            // and the ring off the frame's final selection, all reading this frame's pick.
            .add_systems(
                Update,
                (
                    // The verb a walk owes runs at its stop, then a crate's interaction.
                    (click::act_on_arrival, click::act_on_interact).chain(),
                    // The loot close's guid-scoped deselect.
                    click::clear_target_requests,
                    // The chat layer's by-name asks: `/target` and `/assist` commit through
                    // `scan::commit`.
                    (script::target_by_name_requests, script::assist_requests).chain(),
                    // The melee probe's press, the player's Attack; the TAB keys and ATTACKTARGET
                    // run their bodies' `TargetNearestEnemy` and `AttackTarget` as script calls.
                    crate::ui_action::attack_nearest_probe,
                    flash::drive_flash,
                    // The last-enemy stamp before the ring's death-clear, so a hostile that dies
                    // selected is still remembered (the reference's `TargetLastEnemy` has no
                    // liveness gate).
                    (
                        scan::remember_last_enemy,
                        scan::remember_last_friend,
                        ring::update_ring,
                    )
                        .chain(),
                )
                    .chain()
                    .in_set(TargetUpdate),
            )
            // The world click's select, in the press pass after the click tests settle and after
            // the frame's keys cast, and before the frame's `OnUpdate` scripts, as 12340's input
            // pass selects (`0x480410`) before the paint's walk runs them (`0x495320`). A plate's
            // click acts inside its button-up ([`click::plate_click`]), ahead of these.
            .add_systems(
                Update,
                (
                    // The right click's default action, whole in the input pass (`0x5fa68d` ->
                    // `0x4f7880`): its payload clear, then the object click or the walk.
                    click::act_on_right_click,
                    click::select_on_click,
                    // After the gated select, which reads the mode a commit clears; each commit its own press, so its GCD reaches the frame's tick (`0x480410` before `0x495320`).
                    crate::spell::targeting::commit_ground_cast_on_click,
                    crate::spell::targeting::commit_object_cast_on_click,
                    // This frame's press latches after every leg of the click it settled, as a
                    // button-up's default action runs whole (`0x5fa68d` -> `0x4f7880`) before the
                    // next button-down is taken; a press never settles in its own frame.
                    latch_press_pick,
                )
                    .chain()
                    .in_set(crate::ui_script::UiPress)
                    .after(crate::player::WorldClickSet)
                    .after(crate::ui_action::drop_item::DropSet),
            )
            // The two item legs, in the press pass after the clicks and keys, so the frame's feed
            // publishes what they arm.
            .add_systems(
                Update,
                (
                    crate::ui_action::drop_item::drop_item_on_unit,
                    crate::ui_action::drop_item::drop_on_world_click,
                )
                    .chain()
                    .in_set(crate::ui_action::drop_item::DropSet)
                    // On the pick the click's settle leaves (`0x4f7880`).
                    .after(crate::player::WorldClickSet)
                    .in_set(crate::ui_script::UiPress)
                    .after(crate::bindings::BindingSet),
            )
            // PostUpdate: the brighten sets MeshTag bit 31 after every writer that overwrites the
            // whole tag, the scene's animate's included (`0x79ac13`): the models' draw reads it
            // (`0x823cb0` at `0x4f911d`).
            .add_systems(
                PostUpdate,
                highlight::apply_highlight.in_set(benilla_world::schedule::SceneStep::Draw),
            )
            // The ring's stream push, after the frame's stream clear.
            .add_systems(
                PostUpdate,
                (ring::push_ring, reticle::push_reticle)
                    // The render's effect stream (`0x4f8ea0`).
                    .in_set(benilla_world::schedule::WorldWork::Render),
            );
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gameobject_wins_the_click_only_when_the_nearer_object() {
        let hov = |t: bool, d: f32| Hovered {
            target: t.then_some(Entity::PLACEHOLDER),
            distance: d,
            ..Hovered::default()
        };
        // The same hover landed on a corpse, the other slot of the one pick.
        let corpse = |t: bool, d: f32| Hovered {
            corpse: t.then_some(Entity::PLACEHOLDER),
            distance: d,
            ..Hovered::default()
        };
        let obj = |t: bool, d: f32| HoveredObject {
            target: t.then_some(Entity::PLACEHOLDER),
            guid: None,
            distance: d,
        };
        // No GameObject hovered: the unit path keeps the click.
        assert!(!go_is_nearest(&hov(true, 5.0), &obj(false, 0.0)));
        assert!(!go_is_nearest(&hov(false, 0.0), &obj(false, 0.0)));
        // A GameObject with no competing unit takes the click.
        assert!(go_is_nearest(&hov(false, 0.0), &obj(true, 42.0)));
        // Both hovered: only a strictly nearer GameObject wins; a tie goes to the unit.
        assert!(go_is_nearest(&hov(true, 10.0), &obj(true, 4.0)));
        assert!(!go_is_nearest(&hov(true, 4.0), &obj(true, 10.0)));
        assert!(!go_is_nearest(&hov(true, 5.0), &obj(true, 5.0)));
        // A corpse competes on the same terms as a unit.
        assert!(!go_is_nearest(&corpse(true, 5.0), &obj(false, 0.0)));
        assert!(!go_is_nearest(&corpse(true, 4.0), &obj(true, 10.0)));
        assert!(!go_is_nearest(&corpse(true, 5.0), &obj(true, 5.0)));
        assert!(go_is_nearest(&corpse(true, 10.0), &obj(true, 4.0)));
        // So does a pick the selectable grader refused, and then nothing is hovered at all.
        let refused = |d: f32| Hovered {
            refused: true,
            distance: d,
            ..Hovered::default()
        };
        assert!(!go_is_nearest(&refused(4.0), &obj(true, 10.0)));
        assert!(!go_is_nearest(&refused(5.0), &obj(true, 5.0)));
        assert!(go_is_nearest(&refused(10.0), &obj(true, 4.0)));
    }

    /// A drag blanks the live hover for its whole length, and a click at its end must still act on
    /// what the press was over.
    #[test]
    fn the_press_latch_outlives_the_hover_a_drag_clears() {
        let mut world = World::new();
        world.init_resource::<Hovered>();
        world.init_resource::<HoveredObject>();
        world.init_resource::<PickOcclusion>();
        world.init_resource::<cursor_mode::WorldCursor>();
        world.init_resource::<cursor_mode::AttackFork>();
        world.init_resource::<PressPick>();
        world.init_resource::<ButtonInput<MouseButton>>();
        let id = world.register_system(latch_press_pick);

        // A boar under the cursor, and the cursor classified as Attack over it.
        const BOAR: u64 = 0xB0A2;
        world.resource_mut::<Hovered>().guid = Some(BOAR);
        world.resource_mut::<cursor_mode::WorldCursor>().kind = cursor_mode::CursorKind::Attack;

        // Press left: the latch takes the pick.
        world
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        world.run_system(id).unwrap();
        assert_eq!(world.resource::<PressPick>().hovered.guid, Some(BOAR));
        assert!(world.resource::<PressPick>().attack(), "Attack rode along");

        // The drag begins: the look session blanks the live hover.
        *world.resource_mut::<Hovered>() = Hovered::default();
        world.resource_mut::<ButtonInput<MouseButton>>().clear();
        world.run_system(id).unwrap();
        assert_eq!(
            world.resource::<PressPick>().hovered.guid,
            Some(BOAR),
            "the release must still know what the press was over"
        );
    }

    /// The reference refuses to arm while another button is down and kills the pending click, so
    /// neither release of a both-button run selects.
    #[test]
    fn a_chord_does_not_relatch_the_pick() {
        let mut world = World::new();
        world.init_resource::<Hovered>();
        world.init_resource::<HoveredObject>();
        world.init_resource::<PickOcclusion>();
        world.init_resource::<cursor_mode::WorldCursor>();
        world.init_resource::<cursor_mode::AttackFork>();
        world.init_resource::<PressPick>();
        world.init_resource::<ButtonInput<MouseButton>>();
        let id = world.register_system(latch_press_pick);

        const FIRST: u64 = 0x1111;
        const SECOND: u64 = 0x2222;
        world.resource_mut::<Hovered>().guid = Some(FIRST);
        world
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        world.run_system(id).unwrap();
        assert_eq!(world.resource::<PressPick>().hovered.guid, Some(FIRST));

        // Right joins while left is still held, over something else entirely.
        world.resource_mut::<Hovered>().guid = Some(SECOND);
        let mut buttons = world.resource_mut::<ButtonInput<MouseButton>>();
        buttons.clear(); // drop last frame's just_pressed, keep `pressed`
        buttons.press(MouseButton::Right);
        world.run_system(id).unwrap();
        assert_eq!(
            world.resource::<PressPick>().hovered.guid,
            Some(FIRST),
            "the chord's second press must not steal the latch"
        );
    }
}
