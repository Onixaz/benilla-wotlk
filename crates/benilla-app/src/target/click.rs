//! The click router: a clean left-click selects, a clean right-click takes the context action,
//! and a loot close's deselect clears the same [`super::Selection`].

use super::lock::GoLockInputs;
use super::use_range;
use super::*;
use crate::units::vehicle::UnitGate;

/// A clean right click, whole inside the Stop that settles it (`0x5fa68d` -> `0x4f7880`), so its
/// select, its interact's packets and its `CURSOR_UPDATE` land before the frame's `OnUpdate`. The
/// pick kind picks the leg (the table at `0x4f7a3c`): an object clears only a virtual item
/// (`0x527870`, `0x527873` -> `0x527880`), then selects and interacts (`0x4f79a7` -> `0x5277b0`);
/// terrain clears any payload (`0x527830`, `0x52784a`), then walks there; the sky walks along the
/// ray with an empty cursor (`0x5278c0`, the walk at `0x527951`), else clears (`0x527990`). A
/// charmed player's click takes the sky's leg with no ray (`0x4f78ac`-`0x4f78b8`).
pub(crate) fn act_on_right_click(world: &mut World) {
    let clicked = world
        .run_system_cached(|mut clicks: MessageReader<WorldRightClick>| {
            clicks.read().last().is_some()
        })
        .unwrap_or(false);
    if !clicked {
        return;
    }
    // The press pick: every leg classifies the same pick.
    let Some(press) = world.get_resource::<PressPick>() else {
        return;
    };
    let (over_object, on_terrain) = (press.over_object(), press.occlusion.point.is_some());
    if self_charmed(world) {
        crate::ui_host::script::safe_world::lend(world, |script| script.clear_cursor_payload());
    } else if let Some(entity) = focused_plate_entity(world) {
        // The default action reads the plate focus ahead of the press pick (`0x4f78be` ->
        // `0x4f78ea` -> `0x5277b0`), running the unit's right click on the plate's own guid.
        plate_click(world, entity, true);
    } else if over_object {
        crate::ui_host::script::safe_world::lend(world, |script| {
            script.clear_virtual_item_cursor()
        });
        super::setter_system(world, right_click_step);
    } else if on_terrain {
        crate::ui_host::script::safe_world::lend(world, |script| script.clear_cursor_payload());
        super::setter_system(world, walk_to_ground_step);
    } else {
        // The walk only with an empty cursor (`0x5278d5`, `0x52791b`), read live at the click.
        let held = crate::ui_host::script::safe_world::lend(world, |script| {
            script.cursor_payload().is_some()
        })
        .unwrap_or(false);
        // The sky arm (`0x72f040`): past its gates, the pitch set along the ray, then the arm.
        let gate = if held {
            None
        } else {
            crate::ui_host::script_calls::step_ran(world.run_system_cached(sky_arm_gate_step))
                .flatten()
        };
        if let Some(Some(pitch)) = gate {
            crate::ui_host::script_calls::in_call_step(world, |w| {
                crate::player::sky_arm_pitch(w, pitch)
            });
        }
        if gate.is_none() || !super::setter_system(world, walk_toward_sky_step) {
            crate::ui_host::script::safe_world::lend(world, |script| script.clear_cursor_payload());
        }
    }
}

/// The left click's virtual-item clear, ahead of its drop, its select and a pending cast's bind:
/// an object's leg clears it (`0x527873` -> `0x527880`), terrain's under a location cast
/// (`0x52783d` -> `0x52784a`, the bind at `0x52737a`) and the sky's (`0x527990`), which plain ground
/// takes too, a held payload leaving terrain out of the pick (`0x4f76ae`, `0x4f9d83`). A focused
/// plate's click runs the unit's straight (`0x4f78db` -> `0x5274f0`) and keeps it, but for a charmed
/// player's, the sky's (`0x4f78b8`).
pub(crate) fn clear_virtual_item_on_left_click(world: &mut World) {
    if !self_charmed(world) && focused_plate_entity(world).is_some() {
        return;
    }
    crate::ui_host::script::safe_world::lend(world, |script| script.clear_virtual_item_cursor());
}

/// The focused plate's unit entity (`[0xca1204]`, read at `0x4f78be`), `None` with no plate
/// focused or no held unit for its guid.
fn focused_plate_entity(world: &mut World) -> Option<Entity> {
    let guid =
        crate::ui_host::script::safe_world::lend(world, |s| s.nameplate_focus()).flatten()?;
    world
        .get_resource::<benilla_session::net::GuidIndex>()
        .and_then(|index| index.0.get(&guid).copied())
}

/// A plate click is a click on its unit, run whole inside the world frame's button-up default
/// action (`0x5fa68d` -> `0x4f7880`): with a plate under the pointer (`0x4f78be`) the left button
/// runs the unit's left click (`0x4f78db` -> `0x5274f0`) and the right its right one (`0x4f78ea`
/// -> `0x5277b0`), each on the plate's own guid (`0x4f78cb`, `0x4f78d1`): the press pick, which
/// the switch past the plate reads (`0x4f78f9`), is never consulted, so the unit is classified at
/// the click. The select is its own setter step.
pub(crate) fn plate_click(world: &mut World, entity: Entity, right: bool) {
    if !right && self_charmed(world) {
        charmed_plate_left_click(world);
        return;
    }
    // The ground cursor owns the click.
    if world
        .get_resource::<crate::spell::SpellTargeting>()
        .is_some_and(|ground| ground.active())
    {
        return;
    }
    if right {
        let charmed = super::setter_step(world, |world| {
            crate::ui_host::script_calls::step_ran(
                world.run_system_cached_with(plate_right_click_step, entity),
            )
            .unwrap_or(false)
        });
        if charmed {
            crate::ui_host::script::safe_world::lend(world, |script| script.clear_cursor_payload());
        }
    } else {
        super::setter_step(world, |world| {
            let attack = crate::ui_host::script_calls::step_ran(
                world.run_system_cached_with(plate_attack_step, entity),
            )
            .unwrap_or(false);
            crate::ui_host::script_calls::step_ran(
                world.run_system_cached_with(plate_click_step, (entity, attack)),
            );
        });
    }
}

/// The plate's own unit as the click's object (`0x4f78cb`), classified as a press over it would be.
fn plate_pick(inputs: &cursor_mode::CursorInputs, entity: Entity, guid: u64) -> PressPick {
    let mut pick = PressPick::default();
    (pick.hovered.target, pick.hovered.guid) = (Some(entity), Some(guid));
    pick.hovered.distance = 0.0;
    (pick.cursor, pick.attack_fork) = cursor_mode::classify(inputs, &pick.hovered, &pick.object);
    pick
}

/// Whether the plate's unit reads the Attack cursor at the click, the select's new-target validation.
fn plate_attack_step(
    In(entity): In<Entity>,
    guids: Query<&Guid>,
    inputs: cursor_mode::CursorInputs,
) -> bool {
    guids
        .get(entity)
        .is_ok_and(|guid| plate_pick(&inputs, entity, guid.0).attack())
}

/// A charmed player's click is the sky's with no ray, which only clears (`0x4f78ac`-`0x4f78b8` ->
/// `0x4f7a0e`).
fn self_charmed(world: &mut World) -> bool {
    world
        .query_filtered::<&ObjectStore, With<SelfPlayer>>()
        .iter(world)
        .any(|store| store.0.unit_charmed_by().is_some())
}

/// A charmed player's left plate click takes the sky leg with no ray ahead of the plate focus
/// (`0x4f78b8` -> `0x4f7a0e`, before `0x4f78be`), so it never selects: the sky's left button
/// (`0x5278c0`) clears the cursor (`0x527990`) or asks to destroy a held bag item (`0x5279b9`), and
/// deselects only from an empty cursor with `deselectOnClick` on (`0x5279c9`-`0x527a04`). No press
/// pick is read on the way.
fn charmed_plate_left_click(world: &mut World) {
    // The cursor as the sky leg finds it (`0x5278d5`), read before its clear.
    let held = crate::ui_host::script::safe_world::lend(world, |s| s.cursor_payload().is_some())
        .unwrap_or(false);
    crate::ui_host::script::safe_world::lend(world, |s| {
        s.world_drop_click(benilla_ui::script::WorldPick::Nothing);
    });
    if !held {
        super::setter_system(world, sky_deselect_step);
    }
}

/// The sky leg's deselect, with `deselectOnClick` on (`0x5279cf`, `0x527a04`).
fn sky_deselect_step(
    click_cfg: Res<ClickConfig>,
    mut selection: ResMut<Selection>,
    mut seam: crate::units::creature_anim::AttackSeam,
    self_q: Query<Has<Engaged>, With<SelfPlayer>>,
    mut signals: crate::frames::action::signals::QueuedSignals,
) -> bool {
    if !click_cfg.deselect_on_click {
        return false;
    }
    let engaged = self_q.single().unwrap_or(false);
    deselect(&mut selection, &mut seam, engaged, &mut signals);
    signals.flush(&mut seam.ecs);
    true
}

/// A left plate click's select of `entity` (`0x52779c` -> `0x524bf0`), `attack` its unit's
/// classification at the click.
fn plate_click_step(
    In((entity, attack)): In<(Entity, bool)>,
    mut selection: ResMut<Selection>,
    mut seam: crate::units::creature_anim::AttackSeam,
    self_q: Query<(&Guid, Has<Engaged>), With<SelfPlayer>>,
    mut greeting: MessageWriter<crate::sound::NpcGreetingRequest>,
    units: Query<(&Guid, Option<&ObjectStore>)>,
    setter: scan::SetterInputs,
    mut signals: crate::frames::action::signals::QueuedSignals,
) {
    let (self_guid, engaged) = self_q
        .single()
        .map(|(g, e)| (Some(g.0), e))
        .unwrap_or((None, false));
    let Ok((guid, store)) = units.get(entity) else {
        return;
    };
    // The greeting fires on the select, plate or body, before the target is set.
    greeting.write(crate::sound::NpcGreetingRequest { npc: entity });
    scan::commit(
        &mut selection,
        &mut seam,
        entity,
        guid.0,
        store,
        engaged,
        setter.head(self_guid, store),
        attack,
        &mut signals,
    );
    signals.flush(&mut seam.ecs);
}

/// A right plate click on `entity`: with a plate focused the right button runs the right sprite
/// click straight (`0x4f78be`, `0x4f78ea` -> `0x5277b0`), past the object leg's virtual-item clear
/// (`0x527873`). The charm test comes first (`0x4f78b8`): `true` for a charmed player's, which
/// only clears. The click's object is the plate's own guid (`0x4f78cb`), never the press pick.
fn plate_right_click_step(
    In(entity): In<Entity>,
    guids: Query<&Guid>,
    mut set: ParamSet<(cursor_mode::CursorInputs, Dispatch)>,
    me: Query<&ObjectStore, With<SelfPlayer>>,
) -> bool {
    if me.iter().any(|store| store.0.unit_charmed_by().is_some()) {
        return true;
    }
    let Ok(guid) = guids.get(entity) else {
        return false;
    };
    let pick = plate_pick(&set.p0(), entity, guid.0);
    interact(&mut set.p1(), &pick, Select::First);
    false
}

/// On a [`WorldClick`], act on the focused nameplate (`0x4f78be` -> `0x4f78db` -> `0x5274f0`), else
/// select the press pick's unit or deselect on empty world, except on nothing (the sky) with a
/// payload held; the terrain leg deselects regardless. The press pick, since the hover is empty
/// through a camera drag, as in the reference's freelook. A setter step.
pub(crate) fn select_on_click(world: &mut World) {
    let clicked = world
        .run_system_cached(|mut clicks: MessageReader<WorldClick>| clicks.read().last().is_some())
        .unwrap_or(false);
    if !clicked {
        return;
    }
    if world
        .get_resource::<InspectMode>()
        .is_some_and(|i| i.enabled)
    {
        return;
    }
    // The ground cursor owns the click; its commit system runs after this one.
    if world
        .get_resource::<crate::spell::SpellTargeting>()
        .is_some_and(|g| g.active())
    {
        return;
    }
    if let Some(entity) = focused_plate_entity(world) {
        plate_click(world, entity, false);
        return;
    }
    // The cursor as the sky leg finds it on entry (`0x5278d5`), read live at the click.
    let held = crate::ui_host::script::safe_world::lend(world, |s| s.cursor_payload().is_some())
        .unwrap_or(false);
    super::setter_step(world, |world| {
        crate::ui_host::script_calls::step_ran(world.run_system_cached_with(world_click_step, held))
            .unwrap_or(false)
    });
}

/// [`select_on_click`]'s write for a click with no plate focused, `held` whether the cursor
/// carried a payload as the click began.
fn world_click_step(
    In(held): In<bool>,
    press: Res<PressPick>,
    mut selection: ResMut<Selection>,
    mut seam: crate::units::creature_anim::AttackSeam,
    self_q: Query<(&Guid, Has<Engaged>), With<SelfPlayer>>,
    mut greeting: MessageWriter<crate::sound::NpcGreetingRequest>,
    click_cfg: Res<ClickConfig>,
    // Read at the commit, where the reference resolves it for its selectable gate.
    stores: Query<&ObjectStore>,
    setter: scan::SetterInputs,
    mut signals: crate::frames::action::signals::QueuedSignals,
) -> bool {
    let (hovered, occlusion) = (press.hovered, press.occlusion);
    let (self_guid, engaged) = self_q
        .single()
        .map(|(g, e)| (Some(g.0), e))
        .unwrap_or((None, false));
    match (hovered.target, hovered.guid) {
        (Some(entity), Some(guid)) => {
            // The greeter runs before the target is set, so on the left-click select only; every
            // click fires it, so a re-click steps the variation.
            greeting.write(crate::sound::NpcGreetingRequest { npc: entity });
            // The cursor's Attack classification is the reference's new-target validation.
            let target_store = stores.get(entity).ok();
            scan::commit(
                &mut selection,
                &mut seam,
                entity,
                guid,
                target_store,
                engaged,
                setter.head(self_guid, target_store),
                press.attack(),
                &mut signals,
            );
            signals.flush(&mut seam.ecs);
        }
        // Deselect, except on the sky with a payload held (reachable only over a GameObject, as a
        // payload's empty-world press is the drop's); `deselectOnClick` 0 keeps the target.
        _ => {
            // A corpse is an object hit, which never deselects.
            if hovered.corpse.is_some() {
                return false;
            }
            if click_cfg.deselect_on_click && (!held || occlusion.distance.is_finite()) {
                deselect(&mut selection, &mut seam, engaged, &mut signals);
                signals.flush(&mut seam.ecs);
            }
        }
    }
    true
}

/// The service arms that are not a bare packet, bundled for the 16-param ceiling.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ServiceArms<'w, 's> {
    /// The last `SMSG_QUESTGIVER_STATUS` per guid (`[unit+0xcb8]`), read by bit 1's.
    pub(crate) quest: Res<'w, crate::frames::quest::QuestStatuses>,
    /// Bit 5's talk runs as a command, its `CONFIRM_XP_LOSS` fired in turn (`0x6db010`).
    pub(crate) talk: Commands<'w, 's>,
    /// The cursor, for the vendor arm's sell fork; `None` when no VM is mounted.
    pub(crate) script: Option<NonSendMut<'w, benilla_ui::script::UiScript>>,
    /// The guild bank, whose talk the vault and the banker send (`0x6d23c0`).
    pub(crate) guild_bank: Option<NonSendMut<'w, crate::frames::guild_bank::GuildBankState>>,
    /// The interact target (`0xbd07a8`), the re-click gate's.
    pub(crate) interact: Option<Res<'w, crate::frames::session::InteractTarget>>,
    /// `autoLootDefault`, which a loot interact arms the auto-loot flag from.
    pub(crate) loot_cfg: Res<'w, crate::frames::loot::LootConfig>,
    /// The trainer arm's ask, which its list must answer.
    pub(crate) trainer_asked: ResMut<'w, crate::frames::trainer::TrainerAsked>,
    /// The ride arm under the ladder's last rungs (`0x723050`).
    pub(crate) player_vehicles: crate::units::vehicle::PlayerVehicles<'w, 's>,
    /// A flight master's answer on its node (`[unit+0x94]`).
    pub(crate) taxi: Query<'w, 's, &'static crate::frames::taxi::FlightMasterStatus>,
}

/// The re-click gate, before the ladder: a right-click on the interact target does nothing, no
/// packet, no error, no gesture; only a window's open sets it (`0x51fce0`), never the click.
fn interaction_already_open_on(target: u64, interact: Option<u64>) -> bool {
    interact == Some(target)
}

/// The refusals and openers the dispatchers raise.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct Feedback<'w, 's> {
    /// A cast refusal's or a refusal's line, shown in the click's turn (`0x808200`, `0x5216f0`).
    ui: ResMut<'w, crate::ui_host::script::live::UiEvents>,
    /// The read call's queue, which runs it with the world once the click returns.
    queue: Commands<'w, 's>,
    /// The unit click's last leg (`0x7315eb`).
    greeting: MessageWriter<'w, crate::sound::NpcGreetingRequest>,
}

impl Feedback<'_, '_> {
    /// Show `line` at the display (`0x5216f0`) in the click's turn, once its commands apply.
    fn line(&mut self, line: benilla_ui::frames::action::errors::UiError) {
        crate::frames::action::show_in_turn(&mut self.ui, "click", line);
        self.fire_raised();
    }

    /// Our base takes the armed loot's kneel, in the click's turn.
    fn loot_repicks(&mut self) {
        crate::frames::action::signals::SignalSink::loot_repicks(&mut *self.ui);
        self.fire_raised();
    }

    /// Fire what the click raised as its one-shot returns, inside the click's exclusive step.
    fn fire_raised(&mut self) {
        if !self.ui.is_empty() {
            self.queue
                .queue(crate::ui_host::script::live::fire_handler_events);
        }
    }

    /// Whether a walk started; the leash's refusal says `ERR_AUTOFOLLOW_TOO_FAR`.
    fn walked(&mut self, started: Result<(), crate::player::Refused>) -> bool {
        match started {
            Ok(()) => true,
            Err(crate::player::Refused::TooFar) => {
                self.line(benilla_ui::frames::action::errors::UiError::key(
                    "ERR_AUTOFOLLOW_TOO_FAR",
                ));
                false
            }
            Err(crate::player::Refused::Silent) => false,
        }
    }
}

enum MeleeApproach {
    Face(Vec3),
    Walk { at: Vec3, stop: f32 },
}

/// The skin cast at `guid` (`0x6d6feb` -> `0x80da40`): the shared cast attempt, its line, end, finish and tail in the click's step.
fn skin_cast_step(
    In((spell_id, guid)): In<(u32, u64)>,
    targeting: crate::spell::cast_target::CastTargeting,
    mut ladder: crate::spell::CastLadder,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    let aim = crate::spell::cast_target::Aim::Unit(Some(guid));
    ladder.send_spell(spell_id, &targeting.context_at(aim), aim.passed());
    ladder.press.defer(&mut ui);
}

/// `0x6d6ff9`-`0x6d701d`: a skin's tail sets the auto-loot flag from the auto-loot test and sweeps a latched target.
fn skin_arm_loot_step(
    mut loot: ResMut<crate::frames::loot::LootState>,
    mut latch: ResMut<crate::frames::loot::LootLatch>,
    net: Res<benilla_session::net::NetCommands>,
    cfg: Res<crate::frames::loot::LootConfig>,
    script: Option<NonSend<benilla_ui::script::UiScript>>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    let on = crate::frames::loot::is_auto_looting(&cfg, script.as_deref());
    let closed = loot.set_auto_loot(on, &mut latch, &net, &mut *ui);
    crate::frames::loot::deselect_dead_in_turn(&mut ui, closed);
}

/// The dispatchers, which take the object: a right-click reaches them through
/// [`act_on_right_click`] and a crate's [`Interact`] through [`act_on_interact`], both with Click
/// to Move's walk, an approach's arrival through [`act_on_arrival`] without it.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct Dispatch<'w, 's> {
    selection: ResMut<'w, Selection>,
    seam: crate::units::creature_anim::AttackSeam<'w, 's>,
    self_player: Query<'w, 's, (Entity, &'static Guid, Has<Engaged>), With<SelfPlayer>>,
    // Through `creature_anim::gesture`, the chat path's entry, as the reference's dispatcher does.
    gestures: ResMut<'w, crate::units::creature_anim::GestureQueue>,
    go_inputs: GoLockInputs<'w, 's>,
    go_range: use_range::GoUseRange<'w, 's>,
    player_actions: Res<'w, crate::frames::action::PlayerActions>,
    skin: SkinInputs<'w, 's>,
    // The GameObject leg also reads the object's anim state (the Action gate).
    stores: Query<
        'w,
        's,
        (
            &'static ObjectStore,
            Option<&'static crate::game_world::go_anim::GoAnim>,
        ),
    >,
    places: Query<'w, 's, &'static Transform>,
    service: ServiceArms<'w, 's>,
    feedback: Feedback<'w, 's>,
    auto: crate::player::AutoMove<'w, 's>,
    player: Res<'w, crate::player::Player>,
    // The auto-dismount CVars (`0x71b0c0`) for the mounted attack gate.
    auto_dismount: Option<Res<'w, crate::spell::cast_target::AutoDismount>>,
    // The auto-stand and auto-unshift checks (`0x71b090`, `0x71b130`), and the form's auras.
    checks: crate::spell::AutoChecks<'w>,
    self_auras: Query<'w, 's, &'static crate::units::unit_auras::UnitAuras, With<SelfPlayer>>,
    ritual: cursor_mode::RitualCheck<'w, 's>,
    // `SpellShapeshiftForm.dbc`'s flags, the barber chair's shapeshift test.
    sheet: Option<Res<'w, crate::frames::char::SheetTables>>,
    setter: scan::SetterInputs<'w, 's>,
    /// What our seat and view leave of a unit's click (`0x731260`).
    interaction: crate::units::vehicle::UnitInteraction<'w, 's>,
}

/// What the skin legs read: the learned slots, the assist check's inputs and the range lookup.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct SkinInputs<'w, 's> {
    learned: Res<'w, crate::frames::action::LearnedAbilities>,
    spells: Option<Res<'w, crate::frames::action::Spells>>,
    spell_mods: Option<Res<'w, crate::spell::SpellModifiers>>,
    range_units: crate::spell::RangeUnits<'w, 's>,
    factions: Option<Res<'w, super::ring::Factions>>,
    reputations: Res<'w, benilla_session::net::Reputations>,
    /// The group, for the reaction's party rung; none without the party plugin.
    group: Option<Res<'w, crate::frames::party::GroupState>>,
    names: Option<Res<'w, crate::units::names::NameCache>>,
    /// `SkillLineAbility`/`SkillLine`, for the skinning spell's skill value.
    skill_lines: Option<Res<'w, crate::frames::spellbook::SkillLines>>,
    /// The worn weapons' templates, for the rank's weapon-skill swap (`0x6d4920`).
    items: Option<Res<'w, crate::items::Items>>,
}

impl SkinInputs<'_, '_> {
    /// [`cursor_mode::unit_skin_spell`] for a dead unit.
    fn unit_spell(&self, store: &ObjectStore, self_store: Option<&ObjectStore>) -> Option<u32> {
        cursor_mode::unit_skin_spell(
            &self.learned,
            store,
            self_store,
            self.factions.as_deref(),
            &self.reputations,
            super::party_of(self.group.as_deref()),
            self.names.as_deref(),
        )
    }

    /// The dead creature's skinning skill refusal (`0x7313eb`-`0x7314a8`): the skinning spell's
    /// name and the skill the body's level requires when its effect `0x5f` points fall short; a
    /// missing spell row reads 0 points (`0x731408`, `0x731431`) and refuses the same way.
    fn skin_skill_refusal(
        &self,
        store: &ObjectStore,
        spell_id: u32,
        me: Option<&ObjectStore>,
    ) -> Option<(String, i32)> {
        let spells = self.spells.as_deref()?;
        let d = spells.catalog.get(spell_id);
        let min = d.map_or(0, |d| {
            d.effects
                .iter()
                .position(|&e| e == benilla_formats::SPELL_EFFECT_SKINNING)
                .map_or(0, |slot| {
                    let mods = self
                        .spell_mods
                        .as_deref()
                        .map(|m| m as &dyn benilla_formats::SpellMods);
                    let level = crate::spell::player_spell_level(
                        d,
                        spell_id,
                        me,
                        self.skill_lines.as_ref().map(|s| &*s.catalog),
                        Some(&spells.catalog),
                        self.items.as_deref(),
                    );
                    benilla_formats::effect_points_int(d, slot, level, mods).0
                })
        });
        let level = store.0.unit_level().unwrap_or(0) as i32;
        let required = if level <= 10 {
            1
        } else if level < 20 {
            (level * 5 - 50) * 2
        } else {
            level * 5
        };
        (min < required).then(|| (d.map(|d| d.name.clone()).unwrap_or_default(), required))
    }
}

/// The Loot and melee stop off a unit's melee reach (`0x71b47f`); a corpse's is 5 yd (`0x71b49b`).
fn melee_stop(reach: f32) -> f32 {
    reach - cursor_mode::MELEE_OFFSET
}

/// The terms of the loot test (`0x6d5a60`), any one of which refuses.
struct LootTest {
    in_reach: bool,
    form_refuses: bool,
    looting: bool,
    dead_or_ghost: bool,
    falling: bool,
    stunned: bool,
    not_in_control: bool,
}

impl LootTest {
    fn passes(&self) -> bool {
        self.in_reach
            && !self.form_refuses
            && !self.looting
            && !self.dead_or_ghost
            && !self.falling
            && !self.stunned
            && !self.not_in_control
    }
}

impl Dispatch<'_, '_> {
    /// The auto-loot flag, set from the auto-loot test at a loot interact (`0x731260`, `0x706010`,
    /// `0x711140`).
    fn arm_auto_loot(&mut self) {
        let on = crate::frames::loot::is_auto_looting(
            &self.service.loot_cfg,
            self.service.script.as_deref(),
        );
        let closed = self.seam.loot.set_auto_loot(
            on,
            &mut self.seam.loot_latch,
            &self.seam.net,
            &mut *self.feedback.ui,
        );
        self.deselect_dead(closed);
        self.feedback.fire_raised();
    }

    /// `CloseLoot(1, 0, 0)` ahead of a loot send (`0x6daec5`, `0x6dacf4`, `0x71115b`), its raises
    /// in the click's step.
    fn close_open_loot(&mut self) {
        let closed = crate::frames::loot::close_interaction(
            &mut self.seam.loot,
            &mut self.seam.loot_latch,
            &self.seam.net,
            true,
            &mut *self.feedback.ui,
        );
        self.deselect_dead(closed);
        self.feedback.fire_raised();
    }

    /// The select and the swing of a melee walk's combat enter (`0x71b234`), ahead of the setter's
    /// tail.
    fn attack_on_arrival(&mut self, entity: Entity, guid: u64) {
        let me = self.me();
        let swinging = me.is_some_and(|(_, _, engaged)| engaged);
        let target = self.stores.get(entity).ok().map(|(s, _)| s);
        let head = self.setter.head(me.map(|(_, g, _)| g), target);
        let sink = &mut *self.feedback.ui;
        let outcome = scan::commit(
            &mut self.selection,
            &mut self.seam,
            entity,
            guid,
            target,
            swinging,
            head,
            true,
            sink,
        );
        self.seam.start(guid, swinging || outcome.swung, sink);
        self.feedback.fire_raised();
    }

    /// The close's dead-unit deselect inside it (`0x5237ae` -> `0x5241b0`), ahead of what the click
    /// sends; its tail runs as the click's setter step returns.
    fn deselect_dead(&mut self, closed: Option<u64>) {
        let selected = self.selection.guid;
        let Some(_) = closed.filter(|&g| {
            selected == Some(g) && crate::frames::loot::dead_unit_source(&self.go_inputs.objects, g)
        }) else {
            return;
        };
        let engaged = self.me().is_some_and(|(_, _, engaged)| engaged);
        clear(
            &mut self.selection,
            &mut self.seam,
            engaged,
            &mut *self.feedback.ui,
        );
    }

    fn me(&self) -> Option<(Entity, u64, bool)> {
        self.self_player
            .single()
            .ok()
            .map(|(e, g, engaged)| (e, g.0, engaged))
    }

    fn self_store(&self) -> Option<&ObjectStore> {
        let (me, ..) = self.me()?;
        self.stores.get(me).ok().map(|(s, _)| s)
    }

    /// The click's silent gate on us (`0x729a70`): dead or ghost, then mounted only when the
    /// auto-dismount check (`0x71b0c0`) refuses.
    fn attack_gate_refuses(&self) -> bool {
        self.self_store()
            .is_some_and(|s| s.0.is_dead_or_ghost() || self.mounted_gate().refuses(s))
    }

    /// The attack validator's actor ladder (`0x72bdb0`), as the key of its `ERR_ATTACK_*` line. The
    /// click shows it (`0x73151c`, message switch 1); the walk's end says nothing, its combat enter
    /// (`0x71b1e0`) never reaching the validator.
    fn actor_refusal(&self) -> Option<&'static str> {
        crate::frames::action::attack_actor_blocked(
            self.self_store(),
            self.me().map(|(_, g, _)| g),
            self.mounted_gate(),
        )
    }

    /// The max range of `spell` toward `target` (`0x802c30`), if the spell tables are loaded.
    fn spell_max_range(&self, spell: u32, target: Entity) -> Option<f32> {
        cursor_mode::spell_range(
            self.skin.spells.as_deref(),
            self.skin.spell_mods.as_deref(),
            &self.skin.range_units,
            spell,
            self.skin.range_units.unit(target),
        )
        .map(|(_, max)| max)
    }

    /// The combat enter's mounted leg (`0x6e4950`), whether the enter goes on: past the modal
    /// auto-ranged spell's max range (`0x6e49e3`) when active, else melee reach, it stops (saying
    /// so unless `silent`); inside it the dismount leads the swing.
    fn enter_mounted(&mut self, target: Entity, silent: bool) -> bool {
        let reach = self
            .seam
            .modal
            .get()
            .and_then(|spell| self.spell_max_range(spell, target))
            .unwrap_or_else(|| self.melee_reach(target));
        let Some(d2) = self.dist_sq(target) else {
            return true;
        };
        let Some(own) = self
            .self_store()
            .filter(|s| s.0.unit_mount_display_id() > 0)
        else {
            return true;
        };
        if reach * reach < d2 {
            if !silent {
                self.feedback
                    .line(benilla_ui::frames::action::errors::UiError::key(
                        "ERR_OUT_OF_RANGE",
                    ));
            }
            return false;
        }
        if crate::units::creature_anim::dismount_first(own, &self.seam.net) {
            crate::units::entities::queue_drop_own_mount(&mut self.seam.ecs);
        }
        true
    }

    /// `0x6d5a60`, the head of both loot senders; `reach` is the melee reach, or a corpse's 5 yd.
    fn can_loot(&self, entity: Entity, reach: f32) -> bool {
        let Some(me) = self.self_store() else {
            return false;
        };
        let form = me.0.unit_shapeshift_form();
        LootTest {
            in_reach: self.auto.can_auto_interact()
                || self.dist_sq(entity).is_some_and(|d2| d2 <= reach * reach),
            form_refuses: form != 0
                && self
                    .sheet
                    .as_deref()
                    .and_then(|t| t.form_flags.get(&u32::from(form)).copied())
                    .is_some_and(|flags| flags & 0x100 != 0),
            looting: self.seam.loot_latch.0.is_some(),
            dead_or_ghost: me.0.is_dead_or_ghost(),
            falling: self
                .player
                .move_flags()
                .intersects(crate::units::creature_anim::move_flags::FALLING),
            stunned: me.0.unit_flags() & crate::player::UNIT_FLAG_STUNNED != 0,
            not_in_control: self.player.control_lost,
        }
        .passes()
    }

    /// Any `0xc010ff` bit in our last streamed movement word: a direction, turn, pitch or fall.
    fn moving(&self) -> bool {
        self.player
            .move_flags()
            .intersects(crate::units::creature_anim::move_flags::INTEGRATED)
    }

    /// The player's form byte and its `SpellShapeshiftForm.dbc` flags.
    fn form_state(&self) -> (u8, u32) {
        let form = self.self_store().map_or(0, |s| s.0.unit_shapeshift_form());
        let flags = self
            .sheet
            .as_deref()
            .and_then(|t| t.form_flags.get(&u32::from(form)).copied())
            .unwrap_or(0);
        (form, flags)
    }

    fn can_auto_unshift(&self) -> bool {
        let flags = self.form_state().1;
        self.self_store()
            .is_some_and(|s| self.checks.unshift(s, flags))
    }

    /// The cancelable auras holding our form, which the auto-unshift cancels.
    fn form_cancels(&self) -> Vec<u32> {
        let form = self.form_state().0;
        match (
            self.go_inputs.spells.as_deref(),
            self.self_auras.iter().next(),
        ) {
            (Some(spells), Some(auras)) => {
                crate::frames::shapeshift::form_auras(form, auras, &spells.catalog)
            }
            _ => Vec::new(),
        }
    }

    /// Leaves the form: each aura cancel's drop and its listeners, its send, then `then` (`0x80324d`, `0x803458`).
    fn cancel_shapeshift_then(&mut self, then: Option<ClientCommand>) {
        let cancels = self.form_cancels();
        if cancels.is_empty() {
            if let Some(then) = then {
                let _ = self.seam.net.0.send(then);
            }
            return;
        }
        debug!("leaves the form first ({cancels:?})");
        self.feedback.queue.queue(move |w: &mut World| {
            for spell_id in cancels {
                crate::frames::shapeshift::cancel_aura_step(w, spell_id);
            }
            if let Some(then) = then {
                crate::frames::shapeshift::send_after_raises(w, then);
            }
            crate::ui_host::script::live::fire_handler_events(w);
        });
    }

    /// The stand leg of a loot click (`0x731260`, `0x706010`): refused when the auto-stand check
    /// says no, else the stand, whose packet leads the loot's ([`Self::send_loot`]).
    fn stand_to_loot(&mut self) -> bool {
        if self
            .self_store()
            .is_none_or(|s| self.player.committed_stand_state(s.0.unit_stand_state()) == 0)
        {
            return true;
        }
        if !self.checks.stand() {
            debug!("right-click loot: refused, not standing");
            self.feedback
                .line(benilla_ui::frames::action::errors::UiError::key(
                    "ERR_LOOT_NOTSTANDING",
                ));
            return false;
        }
        self.seam.ecs.queue(crate::player::stand_up); // `0x70609d`, `0x731353`
        true
    }

    /// `CMSG_LOOT` (`0x6daf0d`), behind the stand and the dismount queued ahead of it.
    fn send_loot(&mut self, guid: u64) {
        self.seam.ecs.queue(move |world: &mut World| {
            if let Some(net) = world.get_resource::<NetCommands>() {
                let _ = net.0.send(ClientCommand::Loot { guid });
            }
        });
    }

    /// The form leg of an NPC click (`0x6ddbb0`): `None` refused, else the form's auras the leave cancels (`0x6ddc01` -> `0x726ce0`), ahead of any walk.
    fn unshift_to_talk(&mut self) -> Option<Vec<u32>> {
        let (form, flags) = self.form_state();
        if !crate::spell::validator::form_blocks_interact(form, flags) {
            return Some(Vec::new());
        }
        if !self.can_auto_unshift() {
            debug!("right-click interact: refused, shapeshifted");
            self.feedback
                .line(benilla_ui::frames::action::errors::UiError::key(
                    "ERR_CANT_INTERACT_SHAPESHIFTED",
                ));
            return None;
        }
        Some(self.form_cancels())
    }

    /// The mounted leg of the unit loot (`0x6dae89`): refused when the auto-dismount check says
    /// no, else the dismount leads the send.
    fn dismount_to_loot(&mut self) -> bool {
        let Some(own) = self.self_store() else {
            return true;
        };
        if self.mounted_gate().refuses(own) {
            debug!("loot: refused, mounted");
            self.feedback
                .line(benilla_ui::frames::action::errors::UiError::key(
                    "ERR_NOT_WHILE_MOUNTED",
                ));
            return false;
        }
        if crate::units::creature_anim::dismount_first(own, &self.seam.net) {
            crate::units::entities::queue_drop_own_mount(&mut self.seam.ecs);
        }
        true
    }

    fn mounted_gate(&self) -> crate::spell::validator::MountedGate {
        crate::spell::validator::MountedGate::player(
            self.player.move_flags(),
            self.auto_dismount.as_deref(),
        )
    }

    /// The reference's one mounted predicate, the player's `UNIT_FIELD_MOUNTDISPLAYID`.
    fn mounted(&self) -> bool {
        self.self_store()
            .is_some_and(|s| s.0.unit_mount_display_id() != 0)
    }

    /// Centre to centre, as the cursor measures.
    fn dist_sq(&self, target: Entity) -> Option<f32> {
        let (me, ..) = self.me()?;
        let a = self.places.get(me).ok()?.translation;
        Some(a.distance_squared(self.places.get(target).ok()?.translation))
    }

    /// The GameObject's range check ([`use_range::GoUseRange::within`]) from where we stand.
    fn go_in_use_range(&self, target: Entity, guid: u64) -> bool {
        let Some((me, ..)) = self.me() else {
            return false;
        };
        let (Ok((store, _)), Ok(at), Ok(from)) = (
            self.stores.get(target),
            self.places.get(target),
            self.places.get(me),
        ) else {
            return false;
        };
        self.go_range.within(
            target,
            Some(guid),
            store,
            at,
            self.self_store(),
            from.translation,
        )
    }

    fn melee_reach(&self, target: Entity) -> f32 {
        match (self.stores.get(target).ok(), self.self_store()) {
            (Some((it, _)), Some(me)) => cursor_mode::melee_reach(it, me),
            _ => cursor_mode::MELEE_FLOOR,
        }
    }

    fn approach(
        &mut self,
        verb: crate::player::ApproachVerb,
        target: Entity,
        guid: u64,
        subject: crate::player::Subject,
        stop: f32,
    ) -> bool {
        let Ok(at) = self.places.get(target).map(|t| t.translation) else {
            return false;
        };
        let started = self.auto.start(verb, guid, subject, at, stop);
        self.feedback.walked(started)
    }

    /// The reference's two arms for an attack (`0x72ee20`): inside the melee reach
    /// `max(rA + rB + 1.3333, 5)` a turn to face the enemy; beyond it a walk (`0x72f02b`), in
    /// click-to-move mode 11 with the modal auto-ranged spell active (`0x72eff8`), which stops at
    /// `0.9 * maxRange` (`0x71b4ac`-`0x71b527`, `learned.auto_ranged` `[0xbe5d84]`), else mode 10
    /// to that reach less its offset.
    fn melee_approach(&self, target: Entity) -> Option<MeleeApproach> {
        let d2 = self.dist_sq(target)?;
        let at = self.places.get(target).ok()?.translation;
        let reach = self.melee_reach(target);
        if d2 < reach * reach {
            return Some(MeleeApproach::Face(at));
        }
        if self.seam.modal.get().is_some() {
            if let Some(max_range) = self
                .skin
                .learned
                .auto_ranged
                .and_then(|spell| self.spell_max_range(spell, target))
            {
                let stop = crate::player::RANGE_STOP_FRACTION * max_range;
                // Mode 11 already inside its stop arrives at once: a turn to face.
                if d2 < stop * stop {
                    return Some(MeleeApproach::Face(at));
                }
                return Some(MeleeApproach::Walk { at, stop });
            }
        }
        Some(MeleeApproach::Walk {
            at,
            stop: melee_stop(reach),
        })
    }

    /// A GameObject out of its use range (error `0xe1`): the approach when `walk` and the object is
    /// no fishing bobber, which stops short of this object's range. A walk that does not start, the
    /// leash's `ERR_AUTOFOLLOW_TOO_FAR` first, leaves `ERR_USE_TOO_FAR`. Deviation: the reference's
    /// arm reads the last object's stop (stores this one's), so its first walk has no stop.
    fn walk_to_object(&mut self, entity: Entity, guid: u64, go_type: i32, walk: bool) -> bool {
        let walked = walk
            && go_type != cursor_mode::GO_TYPE_FISHINGNODE
            && self.approach(
                crate::player::ApproachVerb::Use,
                entity,
                guid,
                crate::player::Subject::GameObject,
                crate::player::RANGE_STOP_FRACTION * use_range::go_interact_distance(go_type),
            );
        if !walked {
            self.feedback
                .line(benilla_ui::frames::action::errors::UiError::key(
                    "ERR_USE_TOO_FAR",
                ));
        }
        walked
    }

    /// [`cursor_mode::go_object_highlightable`] at the click.
    fn go_is_highlightable(&self, entity: Entity, guid: u64) -> bool {
        let Ok((store, _)) = self.stores.get(entity) else {
            return false;
        };
        cursor_mode::go_object_highlightable(
            store,
            Some(guid),
            (self.self_store(), self.me().map(|(_, guid, _)| guid)),
            self.skin.factions.as_deref(),
            &self.skin.reputations,
            self.skin.group.as_deref(),
            &self.go_inputs,
        )
    }

    /// The GameObject's use past its highlightable gate: the GameObject's own mounted gate, its
    /// type's use handler, then its lock. A usable object out of `in_reach` goes to
    /// [`Self::walk_to_object`].
    fn use_gameobject(&mut self, entity: Entity, guid: u64, in_reach: bool, walk: bool) {
        let self_store = self
            .me()
            .and_then(|(e, ..)| self.stores.get(e).ok())
            .map(|(s, _)| s);
        let go = self
            .stores
            .get(entity)
            .ok()
            .map(|(s, anim)| (s, crate::game_world::go_anim::go_state(anim, s)));
        // The GameObject's own mounted gate (`0x711470`) returns before the opener: no packet, no
        // cast. It applies only without a Lock.dbc row (a pointer test, so an all-empty row counts,
        // unlike `LockCatalog::is_locked`); a locked object is refused by its opener cast.
        let template = self.go_inputs.templates.get(guid);
        let (lock_id, allow_mounted) =
            template.map_or((0, false), |t| (t.lock_id, t.allow_mounted));
        let has_lock_row = lock_id != 0
            && self
                .go_inputs
                .locks
                .as_deref()
                .is_some_and(|l| l.0.slots(lock_id).is_some());
        let go_type = go.map_or(-1, |(s, _)| s.0.gameobject_type_id());
        // The ritual's own check comes ahead of the shared one and names no error (`0x71219b`), so
        // the use ends there with nothing sent (`0x70f6aa`).
        let party = super::party_of(self.skin.group.as_deref());
        let names = self.skin.names.as_deref();
        if let (Some((s, _)), Some(me)) = (go, self_store) {
            if self
                .ritual
                .refuses(s, template, me, &self.go_inputs, names, party)
            {
                debug!("right-click gameobject {guid:#x}: refused by the ritual's own check");
                return;
            }
        }
        let usable_mounted = go_usable_mounted(go_type, allow_mounted);
        let (form, form_flags) = self.form_state();
        let leaves_form = crate::spell::validator::form_blocks_interact(form, form_flags);
        if !has_lock_row
            && !usable_mounted
            && self_store.is_some_and(|s| self.mounted_gate().refuses(s))
        {
            debug!("right-click gameobject {guid:#x}: refused, mounted (type {go_type})");
            self.feedback
                .line(benilla_ui::frames::action::errors::UiError::key(
                    "ERR_NOT_WHILE_MOUNTED",
                ));
            return;
        }
        // The same gate's form leg (`0x711470`).
        if !has_lock_row && leaves_form && !self.can_auto_unshift() {
            debug!("right-click gameobject {guid:#x}: refused, shapeshifted");
            self.feedback
                .line(benilla_ui::frames::action::errors::UiError::key(
                    "ERR_NOT_WHILE_SHAPESHIFTED",
                ));
            return;
        }
        // MAILBOX (type 19) opens locally: its use (`0x70c9d0`) is the mailbox opener, which sends
        // no `CMSG_GAMEOBJ_USE`, and `MAIL_SHOW` → `CheckInbox` asks for the list.
        if go_type == cursor_mode::GO_TYPE_MAILBOX {
            if in_reach {
                debug!("right-click mailbox: open mail window {guid:#x}");
                self.feedback.queue.queue(move |w: &mut World| {
                    crate::frames::mail::talk_to_mailbox(w, guid);
                    crate::ui_host::script::live::fire_handler_events(w);
                });
            } else {
                self.walk_to_object(entity, guid, go_type, walk);
            }
            return;
        }
        // GUILD_BANK (type 34): its use (`0x70ecb0`) is the guild bank opener (`0x6d23c0`), which
        // sends `CMSG_GUILD_BANKER_ACTIVATE`, never `CMSG_GAMEOBJ_USE`.
        if go_type == cursor_mode::GO_TYPE_GUILD_BANK {
            if in_reach {
                debug!("right-click guild vault: {guid:#x}");
                let net = &self.seam.net;
                if let Some(bank) = self.service.guild_bank.as_deref_mut() {
                    bank.talk(guid, net);
                }
            } else {
                self.walk_to_object(entity, guid, go_type, walk);
            }
            return;
        }
        // TEXT (type 9) runs the read call with flag 0 locally, so a re-click closes it (`0x70c850`).
        if go_type == cursor_mode::GO_TYPE_TEXT {
            if !in_reach {
                self.walk_to_object(entity, guid, go_type, walk);
            } else {
                debug!("right-click text gameobject: read {guid:#x}");
                crate::frames::item_text::read_from_click(&mut self.feedback.queue, guid);
            }
            return;
        }
        // MEETINGSTONE (type 23) replaces the use slot alone (`0x712270`): its refusals read the
        // roster and the target, so `super::stone` runs the rest.
        if go_type == cursor_mode::GO_TYPE_MEETINGSTONE {
            if in_reach {
                debug!("right-click meeting stone: {guid:#x}");
                self.feedback
                    .queue
                    .queue(move |w: &mut World| super::stone::use_stone(w, guid));
            } else {
                self.walk_to_object(entity, guid, go_type, walk);
            }
            return;
        }
        // BARBER_CHAIR (type 32) adds to the chair's use check (`0x711eb0`): our own display, and
        // no form but one flagged `0x1` in `SpellShapeshiftForm.dbc` (`0x721ca0`).
        if go_type == cursor_mode::GO_TYPE_BARBER_CHAIR && in_reach {
            let refused = self_store.is_some_and(|s| {
                let f = &s.0;
                let form = f.unit_shapeshift_form();
                let flags = self
                    .sheet
                    .as_deref()
                    .and_then(|t| t.form_flags.get(&u32::from(form)).copied())
                    .unwrap_or(0);
                f.unit_displayid() != f.unit_native_displayid() || (form != 0 && flags & 0x1 == 0)
            });
            if refused {
                debug!("right-click barber chair {guid:#x}: refused, shapeshifted");
                self.feedback
                    .line(benilla_ui::frames::action::errors::UiError::key(
                        "ERR_NOT_WHILE_SHAPESHIFTED",
                    ));
                return;
            }
        }
        // By lock: used, opened by its opener cast, or refused locally.
        let action = resolve_go_action(
            guid,
            &mut self.go_inputs,
            &self.player_actions.spells,
            go,
            self_store,
            &self.seam.net,
        );
        match action {
            GoAction::Use | GoAction::OpenLock(_) | GoAction::OpenByKey(_) if !in_reach => {
                self.walk_to_object(entity, guid, go_type, walk);
            }
            GoAction::Use => {
                debug!("right-click gameobject use: {guid:#x}");
                if benilla_assets::trace::enabled_for("use") {
                    benilla_assets::trace::line(
                        "use",
                        &format!("SEND CMSG_GAMEOBJ_USE guid={guid:#x}"),
                    );
                }
                // The use's dismount (`0x71190c`) leads the send.
                if self_store.filter(|_| !usable_mounted).is_some_and(|own| {
                    crate::units::creature_anim::dismount_first(own, &self.seam.net)
                }) {
                    crate::units::entities::queue_drop_own_mount(&mut self.seam.ecs);
                }
                let use_go = ClientCommand::GameObjUse { guid };
                if leaves_form {
                    self.cancel_shapeshift_then(Some(use_go));
                } else {
                    let _ = self.seam.net.0.send(use_go);
                }
            }
            // Both opener arms cast in the click's turn, through the one cast path: the button-up's
            // default action (`0x4f7880` at `0x5fa68d`, in the input pass) reaches the object's right
            // click (`0x5277b0` at `0x4f78ea`, then `0x711140`), whose use casts (`0x7118c8`).
            GoAction::OpenLock(spell_id) => {
                debug!("right-click gameobject open-lock: cast {spell_id} at {guid:#x}");
                let opener = crate::frames::action::GoOpener::Spell {
                    spell_id,
                    go_guid: guid,
                };
                self.feedback
                    .queue
                    .queue(move |w: &mut World| crate::frames::action::cast_go_opener(w, opener));
            }
            GoAction::OpenByKey(it) => {
                debug!(
                    "right-click gameobject open-by-key: use item ({},{}) at {guid:#x}",
                    it.bag_index, it.slot
                );
                let opener = crate::frames::action::GoOpener::Key(it);
                self.feedback
                    .queue
                    .queue(move |w: &mut World| crate::frames::action::cast_go_opener(w, opener));
            }
            GoAction::Refuse(err) => {
                debug!("right-click gameobject {guid:#x}: locked, refused ({err:?})");
                if let Some(err) = err {
                    self.feedback.line(err);
                }
            }
        }
    }

    /// `CMSG_LOOT` at a corpse (`0x6dac40`): the loot test, the moving test, the walk, the send.
    fn loot_corpse(&mut self, entity: Entity, guid: u64, walk: bool) {
        self.arm_auto_loot();
        if !self.can_loot(entity, cursor_mode::MELEE_FLOOR) || self.moving() {
            return;
        }
        if walk
            && self
                .dist_sq(entity)
                .is_some_and(|d2| d2 > cursor_mode::CORPSE_INTERACT_RANGE_SQ)
            && self.approach(
                crate::player::ApproachVerb::Loot,
                entity,
                guid,
                crate::player::Subject::Corpse,
                cursor_mode::MELEE_FLOOR,
            )
        {
            return;
        }
        debug!("right-click corpse loot: {guid:#x}");
        self.send_loot(guid);
        // Armed and knelt at the send (`0x6dad49`, `0x6dad5d`).
        self.seam.loot_latch.0 = Some(guid);
        self.feedback.loot_repicks();
    }

    /// `CMSG_LOOT` at a dead unit (`0x6dad90`): the loot test, the walk, the moving test, the send.
    fn loot_unit(&mut self, entity: Entity, guid: u64, walk: bool) {
        self.arm_auto_loot();
        let reach = self.melee_reach(entity);
        if !self.can_loot(entity, reach) {
            return;
        }
        if walk
            && self.dist_sq(entity).is_some_and(|d2| d2 > reach * reach)
            && self.approach(
                crate::player::ApproachVerb::Loot,
                entity,
                guid,
                crate::player::Subject::Unit { dead: true },
                melee_stop(reach),
            )
        {
            return;
        }
        if self.moving() || !self.dismount_to_loot() {
            return;
        }
        debug!("right-click loot: {guid:#x}");
        self.send_loot(guid);
        // Armed and knelt at the send, before any reply (`0x6daf1a`, `0x6daf2e`).
        self.seam.loot_latch.0 = Some(guid);
        self.feedback.loot_repicks();
    }

    /// The skin cast at a body; out of reach with `walk` the walk, to 0.9 of the spell's range
    /// (`0x71b4ee`), else the cast attempt at the body itself (`0x6d6fd3`); `arm_loot` runs its tail
    /// (`0x6d6ff9`).
    fn skin(
        &mut self,
        entity: Entity,
        guid: u64,
        spell_id: u32,
        subject: crate::player::Subject,
        in_reach: bool,
        walk: bool,
        arm_loot: bool,
    ) {
        // A dead creature's skinning skill check (`0x7313eb`-`0x7314a8`): a player's body skips it (its assist gate is in cursor_mode::unit_skin_spell, `0x7313c5`), a creature's effect `0x5f` points must cover its level's skill.
        let creature = !matches!(subject, crate::player::Subject::Corpse)
            && self.stores.get(entity).ok().is_some_and(|(store, _)| {
                matches!(
                    crate::frames::action::SkinSubject::of(store, self.skin.names.as_deref()),
                    crate::frames::action::SkinSubject::Creature { .. }
                )
            });
        if creature {
            let refusal = {
                let store = self.stores.get(entity).ok().map(|(s, _)| s);
                let me = self.self_store();
                store.and_then(|s| self.skin.skin_skill_refusal(s, spell_id, me))
            };
            if let Some((name, required)) = refusal {
                self.feedback
                    .line(benilla_ui::frames::action::errors::UiError::args(
                        "ERR_USE_LOCKED_WITH_SPELL_KNOWN_SI",
                        vec![
                            benilla_ui::frames::action::errors::FillArg::S(name),
                            benilla_ui::frames::action::errors::FillArg::D(i64::from(required)),
                        ],
                    ));
                return;
            }
        }
        // A corpse pads the range by the caster's reach twice (`0x6d6f62`, `0x7ff5fa`-`0x7ff61f`); the cursor's own lookup does not (`0x4f810a`).
        let helpful = self
            .skin
            .spells
            .as_deref()
            .and_then(|s| s.catalog.get(spell_id))
            .is_some_and(|d| d.is_helpful());
        let corpse_range = matches!(subject, crate::player::Subject::Corpse).then(|| {
            let target = crate::spell::corpse_range(
                crate::spell::cast_target::RangeInputs {
                    self_pos: None,
                    target_pos: None,
                    caster: self.skin.range_units.caster(),
                    target: None,
                },
                helpful,
            )
            .target;
            cursor_mode::spell_max_range(
                self.skin.spells.as_deref(),
                self.skin.spell_mods.as_deref(),
                &self.skin.range_units,
                spell_id,
                target,
            )
        });
        // `0x6d6fa2`-`0x6d6fae`: strictly inside the squared max, so the boundary and NaN are out.
        let in_reach = corpse_range.map_or(in_reach, |range| {
            self.dist_sq(entity).is_none_or(|d2| d2 < range * range)
        });
        if !in_reach && walk {
            let range = corpse_range.unwrap_or_else(|| {
                cursor_mode::spell_max_range(
                    self.skin.spells.as_deref(),
                    self.skin.spell_mods.as_deref(),
                    &self.skin.range_units,
                    spell_id,
                    self.skin.range_units.unit(entity),
                )
            });
            let stop = crate::player::RANGE_STOP_FRACTION * range;
            self.approach(
                crate::player::ApproachVerb::Skin,
                entity,
                guid,
                subject,
                stop,
            );
            if arm_loot {
                self.feedback.queue.queue(|w: &mut World| {
                    crate::ui_host::script_calls::raising_step(w, skin_arm_loot_step);
                });
            }
            return;
        }
        debug!("right-click skin: {guid:#x} (spell {spell_id})");
        // The skin is an ordinary cast attempt at the body (`0x6d6feb` -> `0x80da40` -> `0x80cce0`), through the shared ladder.
        self.feedback.queue.queue(move |w: &mut World| {
            crate::ui_host::script_calls::press_step(w, skin_cast_step, (spell_id, guid));
        });
        if arm_loot {
            // `0x6d6ff9`-`0x6d701d`: after the cast step, the auto-loot arm and its sweep.
            self.feedback.queue.queue(|w: &mut World| {
                crate::ui_host::script_calls::raising_step(w, skin_arm_loot_step);
            });
        }
    }

    /// `0x6ddbb0`: the NPC-service ladder. Out of the unit's interact reach it returns before the
    /// ladder and the gesture: walking there when `walk`, else with `ERR_TOO_FAR_TO_INTERACT`.
    fn talk(&mut self, entity: Entity, guid: u64, walk: bool) {
        let Some(cancels) = self.unshift_to_talk() else {
            return;
        };
        if cancels.is_empty() {
            self.talk_past_the_form(entity, guid, walk);
            return;
        }
        debug!("leaves the form first ({cancels:?})");
        // Each aura cancel drops the form and sends after the drop's listeners (`0x726dca` -> `0x802f80`); the ladder goes on after them.
        self.feedback.queue.queue(move |w: &mut World| {
            for spell_id in cancels {
                crate::frames::shapeshift::cancel_aura_step(w, spell_id);
            }
            crate::ui_host::script::live::in_turn(w, move |w: &mut World| {
                let ran = w.run_system_cached_with(talk_step, (entity, guid, walk));
                crate::frames::cast::step_ran(ran, "an NPC talk past its form leave");
            });
            crate::ui_host::script::live::fire_handler_events(w);
        });
    }

    /// The NPC-service ladder past its form leg (`0x6ddc06`): the range test, the service and the
    /// gesture.
    fn talk_past_the_form(&mut self, entity: Entity, guid: u64, walk: bool) {
        // Measured here (`0x6ddc94`-`0x6ddcaf`), not read off the cursor, which grays only a unit
        // it has a service cursor for.
        let out_of_reach = self.stores.get(entity).is_ok_and(|(s, _)| {
            let reach_sq = cursor_mode::unit_interact_reach_sq(s);
            self.dist_sq(entity).is_some_and(|d2| d2 > reach_sq)
        });
        if out_of_reach {
            if walk {
                // A walk that does not start shows no range line either (`0x6ddcb1`).
                let reach = self
                    .stores
                    .get(entity)
                    .map_or(0.0, |(s, _)| s.0.unit_combat_reach());
                self.approach(
                    crate::player::ApproachVerb::Talk,
                    entity,
                    guid,
                    crate::player::Subject::Unit { dead: false },
                    crate::player::talk_stop(reach),
                );
            } else {
                self.feedback
                    .line(benilla_ui::frames::action::errors::UiError::key(
                        "ERR_TOO_FAR_TO_INTERACT",
                    ));
            }
            return;
        }
        // The reference's own `UNIT_NPC_FLAGS` ladder, not the cursor kind, which the cursor
        // classifier projects lossily; the re-click gate comes first.
        let interact = self.service.interact.as_ref().and_then(|t| t.0);
        if interaction_already_open_on(guid, interact) {
            debug!("right-click interact: {guid:#x} — its window is already open, nothing sent");
            return;
        }
        let (npc_flags, flags2) = self
            .stores
            .get(entity)
            .map(|(s, _)| (s.0.unit_npc_flags(), s.0.unit_flags2()))
            .unwrap_or((0, 0));
        let in_group = self
            .skin
            .group
            .as_deref()
            .is_some_and(|g| g.is_member(guid));
        let npc_flags = spell_clickable(npc_flags, flags2, in_group);
        let me = self.me();
        let self_store = self.self_store();
        // Peeked, not taken: the cursor clears only once a sale goes out. The reference sends the
        // cursor's stored guid; we resolve the held `(bag, slot)`, which a pickup locks, and a slot
        // with no guid opens the list instead.
        let cursor_sale = self
            .service
            .script
            .as_deref()
            .and_then(|s| s.cursor_item())
            .and_then(|item| {
                let slot0 = u8::try_from(item.slot.saturating_sub(1)).unwrap_or(0);
                self_store.and_then(|s| {
                    crate::frames::items::slot_guid(&s.0, item.bag, slot0, &self.go_inputs.objects)
                })
            });
        let ghost = self_store.is_some_and(|s| s.0.player_is_ghost());
        let quest = self.service.quest.status(guid);
        // A flight master whose node we lack teaches it first, and only one with a quest of its own
        // talks on (`0x6ddd12`-`0x6ddd3e`).
        if self.service.taxi.get(entity).is_ok_and(|t| !t.known) {
            debug!("right-click interact: {guid:#x} (a new flight path)");
            let _ = self.seam.net.0.send(ClientCommand::EnableTaxi { guid });
            if service_arm(npc_flags & cursor_mode::npc_flags::QUESTGIVER, quest).is_none() {
                return;
            }
        }
        let Some(arm) = service_arm(npc_flags, quest) else {
            let player = benilla_protocol::guid::is_player(guid);
            if player
                && self
                    .service
                    .player_vehicles
                    .takes_us(entity, guid, in_group)
            {
                debug!("right-click interact: {guid:#x} (a player vehicle with a free seat)");
                let _ = self.seam.net.0.send(ClientCommand::Vehicle(
                    benilla_session::net::VehicleCommand::ByGuid {
                        opcode: benilla_protocol::messages::opcode::CMSG_PLAYER_VEHICLE_ENTER,
                        guid,
                    },
                ));
                return;
            }
            // No consulted bit does nothing, gesture included.
            debug!("right-click interact: {guid:#x} matches no service bit — nothing sent");
            return;
        };
        match service_action(arm, guid, ghost, cursor_sale) {
            ServiceAction::Send(cmd) => {
                debug!("right-click interact: {guid:#x} ({arm:?})");
                // The trainer ask (`0x6d1f20`): the asked guid stored (`0x6d1f2f`), then the open
                // trainer closed through the setter's zero leg (`0x6d1f48`), then the ask.
                if let ClientCommand::TrainerList { trainer } = cmd {
                    self.service.trainer_asked.0 = Some(trainer);
                    self.feedback.queue.queue(|world: &mut World| {
                        crate::frames::trainer::set_none(world);
                        crate::ui_host::script::live::fire_handler_events(world);
                    });
                }
                let _ = self.seam.net.0.send(cmd);
            }
            ServiceAction::SellFromCursor(cmd) => {
                debug!("right-click interact: {guid:#x} (vendor — selling the held item)");
                let _ = self.seam.net.0.send(cmd);
                // The sell clear: the slot stays greyed until the server's update.
                if let Some(script) = self.service.script.as_deref_mut() {
                    script.take_cursor_item_for_sale();
                }
            }
            ServiceAction::AskBinder => {
                debug!("right-click interact: {guid:#x} (innkeeper — CONFIRM_BINDER, no packet)");
                crate::frames::binder::queue_binder_talk(&mut self.service.talk, guid);
            }
            ServiceAction::AskSpiritHealer => {
                debug!(
                    "right-click interact: {guid:#x} (spirit healer — CONFIRM_XP_LOSS, no packet)"
                );
                crate::player::death::queue_spirit_healer_talk(&mut self.service.talk, guid);
            }
            ServiceAction::AcquireSpiritGuide => {
                debug!("right-click interact: {guid:#x} (spirit guide — adopting, 0x2E2)");
                // A step with the `World`: each set's cancel fires its event with the deadline
                // still set (`0x523eea`).
                self.feedback.queue.queue(move |w: &mut World| {
                    crate::frames::dialog_verbs::click_guide(w, guid);
                });
            }
            ServiceAction::OpenMailbox => {
                debug!("right-click interact: {guid:#x} (mailbox NPC — mail window, no packet)");
                self.feedback.queue.queue(move |w: &mut World| {
                    crate::frames::mail::talk_to_mailbox(w, guid);
                    crate::ui_host::script::live::fire_handler_events(w);
                });
            }
            ServiceAction::TalkToGuildBanker => {
                debug!("right-click interact: {guid:#x} (guild banker)");
                let net = &self.seam.net;
                if let Some(bank) = self.service.guild_bank.as_deref_mut() {
                    bank.talk(guid, net);
                }
            }
            ServiceAction::Silent(why) => {
                debug!("right-click interact: {guid:#x} ({arm:?}) — silent: {why}");
            }
        }
        // Talk on a taken arm that talks, silent ones too; the anim's WeaponFlags `0x10` stows a
        // drawn weapon for good.
        if let Some((_, my_guid, _)) = me.filter(|_| arm.talks()) {
            self.gestures
                .push(my_guid, crate::units::creature_anim::Gesture::Talk);
        }
    }
}

/// The NPC talk past its form leave, at its step after the drop's listeners.
fn talk_step(In((entity, guid, walk)): In<(Entity, u64, bool)>, mut dispatch: Dispatch) {
    dispatch.talk_past_the_form(entity, guid, walk);
}

/// [`act_on_right_click`]'s object leg, on the press pick: select it, then [`interact`]
/// (`0x5277b0`).
fn right_click_step(
    // The press pick: the reference picks once, on the down edge.
    press: Res<PressPick>,
    mut dispatch: Dispatch,
) -> bool {
    interact(&mut dispatch, &press, Select::First);
    true
}

/// [`act_on_right_click`]'s terrain leg: the walk to the hit (`0x527360`).
fn walk_to_ground_step(press: Res<PressPick>, mut dispatch: Dispatch) -> bool {
    press
        .occlusion
        .point
        .is_some_and(|at| dispatch.auto.walk_to_ground(at))
}

/// The sky arm's gates and its pitch along the press's ray ([`crate::player::AutoMove::sky_arm_gate`]).
fn sky_arm_gate_step(press: Res<PressPick>, dispatch: Dispatch) -> Option<Option<f32>> {
    press
        .occlusion
        .ray
        .and_then(|ray| dispatch.auto.sky_arm_gate(*ray))
}

/// [`act_on_right_click`]'s sky leg: the walk along a non-zero ray when the player can
/// auto-interact (`0x527929`-`0x527943`, `0x527951`); `true` when it walks.
fn walk_toward_sky_step(press: Res<PressPick>, mut dispatch: Dispatch) -> bool {
    press
        .occlusion
        .ray
        .is_some_and(|ray| dispatch.auto.walk_toward_sky(*ray))
}

/// Where [`interact`] selects its unit, if it does: the world click's entry selects first, whatever
/// leg follows; a crate's [`Interact`] runs the dispatcher alone, and only its attack leg selects,
/// through StartAttack's selection set.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Select {
    First,
    OnAttack,
}

/// Act on a pick by the cursor's classification of it: a GameObject, a corpse, an attack, loot,
/// skin, or the `UNIT_NPC_FLAGS` ladder ([`service_arm`]); only the click selects first, and the
/// attack leg of an [`Interact`] selects through StartAttack. The range gray (`unable`) suppresses
/// every send but attack, which the server holds until in reach, and skin, whose cast attempt refuses it itself (`0x6d6fb4`); with Click to Move on, each
/// dispatcher walks there instead (the auto-interact test is their approach flag). The NPC talk
/// measures its own range.
fn interact(dispatch: &mut Dispatch, press: &PressPick, select: Select) {
    let (hovered, hovered_object, cursor) = (&press.hovered, &press.object, &press.cursor);
    let walk = dispatch.auto.can_auto_interact();
    let self_mounted = dispatch.mounted();
    // A GameObject is used, never falling through to units: the use gates on highlightable
    // (`0x71114e`, silent), whatever cursor it shows, then usable, whose lock arm toasts first, even out of range.
    if go_is_nearest(hovered, hovered_object) {
        // Traced (tag `use`): an object not highlightable refuses silently; the range gray raises
        // `ERR_USE_TOO_FAR`.
        if benilla_assets::trace::enabled_for("use") {
            let ty = hovered_object
                .target
                .and_then(|e| dispatch.stores.get(e).ok())
                .map_or(-1, |(s, _)| s.0.gameobject_type_id());
            benilla_assets::trace::line(
                "use",
                &format!(
                    "right-click go guid={:?} type={ty} mounted={self_mounted} cursor={:?} unable={}",
                    hovered_object.guid.map(|g| format!("{g:#x}")),
                    cursor.kind,
                    cursor.unable
                ),
            );
        }
        if let (Some(entity), Some(guid)) = (hovered_object.target, hovered_object.guid) {
            if dispatch.go_is_highlightable(entity, guid) {
                // Walking, the range arm is the object's own: the PickLock cursor never grays, and
                // the gray folds the lock in.
                let in_reach = if walk {
                    dispatch.go_in_use_range(entity, guid)
                } else {
                    !cursor.unable
                };
                // `0x711140`: the loot close and the auto-loot flag ahead of the use.
                dispatch.close_open_loot();
                dispatch.arm_auto_loot();
                dispatch.use_gameobject(entity, guid, in_reach, walk);
            }
        }
        return;
    }
    // ── The corpse leg, the corpse object's interact slot ── Leg 1: not mounted and lootable
    // (`CORPSE_FIELD_DYNAMIC_FLAGS` bit 0) → a stand-state check, the auto-loot flag and
    // `CMSG_LOOT`. Leg 2: `CORPSE_FIELD_FLAGS` bit 5, the latch (never set in 1.12.1) and an
    // unfriendly corpse → the skin cast. Your own corpse takes neither: the resurrect prompt comes
    // from the 40 yd `CORPSE_IN_RANGE` poll, never a click.
    if let (Some(entity), Some(guid)) = (hovered.corpse, hovered.corpse_guid) {
        let store = dispatch.stores.get(entity).ok().map(|(s, _)| s);
        if benilla_assets::trace::enabled_for("use") {
            benilla_assets::trace::line(
                "use",
                &format!(
                    "right-click corpse guid={guid:#x} bones={} lootable={} insignia={} mounted={self_mounted} cursor={:?} unable={}",
                    store.is_some_and(|s| s.0.corpse_is_bones()),
                    store.is_some_and(|s| s.0.corpse_lootable()),
                    store.is_some_and(|s| s.0.corpse_pvp_insignia()),
                    cursor.kind,
                    cursor.unable
                ),
            );
        }
        let (lootable, insignia) = (
            store.is_some_and(|s| s.0.corpse_lootable()),
            store.is_some_and(|s| s.0.corpse_pvp_insignia()),
        );
        // A rider fails leg 1 with no error and falls to leg 2, silently.
        if !self_mounted && lootable {
            if !dispatch.stand_to_loot() {
                return;
            }
            dispatch.loot_corpse(entity, guid, walk);
        } else if insignia {
            // Leg 2 (`0x7060e4`): a corpse reads the Remove Insignia slot `[0xbe5d7c]`, and one the
            // player can assist skips the skin (`0x7060f3`-`0x7060fa`).
            if let Some(spell_id) = dispatch.skin.learned.skin_player_corpse {
                let friendly = store.is_some_and(|s| {
                    crate::target::corpse_friendly(
                        s,
                        dispatch.skin.factions.as_deref(),
                        dispatch.self_store(),
                    )
                });
                if !friendly {
                    dispatch.skin(
                        entity,
                        guid,
                        spell_id,
                        crate::player::Subject::Corpse,
                        !cursor.unable,
                        walk,
                        true,
                    );
                }
            }
        }
        return;
    }
    let (Some(entity), Some(guid)) = (hovered.target, hovered.guid) else {
        return;
    };
    // The dispatcher's attack arm, not the sword: a ghost or mounted player still takes it
    // and is refused inside, never reaching a service.
    let attack = press.attack_fork.0;
    let target = dispatch.stores.get(entity).ok().map(|(s, _)| s);
    // ── The dead-target fork of the unit dispatcher ── Loot routes by classification (dead and
    // `UNIT_DYNFLAG_LOOTABLE`), not the cursor kind, whose Pickup(8) a live vendor shares. Step 0
    // of [`DeadUnitLeg`] is hoisted for the trace.
    let dead_fork = target.is_some_and(|s| s.0.unit_is_dead() && !s.0.unit_dynflag_dead());
    let skin_spell = target.and_then(|s| dispatch.skin.unit_spell(s, dispatch.self_store()));
    let leg = dead_unit_leg(
        dead_fork,
        target.is_some_and(|s| s.0.unit_lootable()),
        target.is_some_and(|s| s.0.unit_flags() & cursor_mode::UNIT_FLAG_SKINNABLE != 0),
        skin_spell.is_some(),
    );
    if benilla_assets::trace::enabled_for("use") {
        benilla_assets::trace::line(
            "use",
            &format!(
                "right-click unit guid={guid:#x} dead={} lootable={} skinnable={} mounted={self_mounted} leg={} cursor={:?} unable={}",
                target.is_some_and(|s| s.0.unit_is_dead()),
                target.is_some_and(|s| s.0.unit_lootable()),
                target.is_some_and(|s| s.0.unit_flags() & cursor_mode::UNIT_FLAG_SKINNABLE != 0),
                if attack {
                    "attack"
                } else if dead_fork {
                    leg.tag()
                } else {
                    // The alive branch, not mounted-gated: a rider talks to a flight master.
                    "service"
                },
                cursor.kind,
                cursor.unable
            ),
        );
    }
    let me = dispatch.me();
    let head = dispatch.setter.head(me.map(|(_, g, _)| g), target);
    // A mid-combat click on a vendor or corpse switches and stops, never swings; the sword, not the
    // fork, as the re-swing also needs the player's own legs. Deref'd only where it commits: a leg
    // that does not select leaves the change tick alone.
    // A seam write's signal fires into the VM this system holds, in turn.
    let mut unheld: Vec<&'static str> = Vec::new();
    let commit = |seam: &mut crate::units::creature_anim::AttackSeam,
                  selection: &mut ResMut<Selection>,
                  sink: &mut dyn crate::frames::action::signals::SignalSink| {
        scan::commit(
            selection.as_mut(),
            seam,
            entity,
            guid,
            target,
            me.is_some_and(|(_, _, e)| e),
            head,
            press.attack(),
            sink,
        )
    };
    let mut outcome = match select {
        Select::First => {
            let sink: &mut dyn crate::frames::action::signals::SignalSink =
                match dispatch.service.script.as_deref_mut() {
                    Some(script) => script,
                    None => &mut unheld,
                };
            commit(&mut dispatch.seam, &mut dispatch.selection, sink)
        }
        Select::OnAttack => scan::CommitOutcome::default(),
    };
    // A dead player acts on nothing, but through a possessed unit (`0x731298`, `0x7312a0`).
    if dispatch
        .self_store()
        .is_some_and(|s| s.0.unit_health() == Some(0))
        && dispatch.player.foreign_mover.is_none()
    {
        debug!("right-click unit {guid:#x}: dead, nothing sent");
        return;
    }
    let (factions, party) = (
        dispatch.skin.factions.as_deref(),
        super::party_of(dispatch.skin.group.as_deref()),
    );
    let reputations = &dispatch.skin.reputations;
    // The interact check without the form's bar (`0x7314d0`), so a unit the cursor would attack in
    // such a form is talked to.
    let interacts =
        crate::target::can_interact(target, factions, reputations, party, dispatch.self_store());
    // Read ahead of the legs, which change neither unit.
    let possessed_attacks = target.is_some_and(|t| {
        dispatch
            .interaction
            .possessed_can_attack(t, factions, reputations, party)
    });
    // The possessed unit's order, past our own attack or in its place (`0x73159d` -> `0x5d4620`).
    let order_possessed = |dispatch: &mut Dispatch| {
        if possessed_attacks {
            debug!("right-click unit {guid:#x}: the possessed unit attacks");
            // Behind our own enter's sends: the seam's commands run ahead of the feedback's.
            dispatch.feedback.queue.queue(move |world: &mut World| {
                crate::frames::lua_api::calls::order_pet_attack(world, guid);
            });
        }
    };
    let gate = dispatch.interaction.gate();
    let branch = match gate {
        UnitGate::Open => unit_branch(attack && !interacts, dead_fork, leg),
        // The attack leg alone, its own test deciding (`0x7314f0`), and a refused test says
        // nothing (`0x7315e3`).
        UnitGate::Seat
            if !dead_fork
                && crate::target::can_attack(
                    target,
                    dispatch.skin.factions.as_deref(),
                    &dispatch.skin.reputations,
                    super::party_of(dispatch.skin.group.as_deref()),
                    dispatch.self_store(),
                ) =>
        {
            UnitBranch::Attack
        }
        UnitGate::Seat => {
            debug!("right-click unit {guid:#x}: refused by the seat");
            return;
        }
        UnitGate::ViewElsewhere => {
            order_possessed(dispatch);
            return;
        }
    };
    match branch {
        UnitBranch::Attack => {
            // The two gates ahead of the combat enter (`0x731501`, `0x73151c`): a refusal neither
            // walks nor swings.
            let mut refused = dispatch.attack_gate_refuses();
            if !refused {
                if let Some(key) = dispatch.actor_refusal() {
                    dispatch
                        .feedback
                        .line(benilla_ui::frames::action::errors::UiError::key(key));
                    refused = true;
                }
            }
            match dispatch.melee_approach(entity).filter(|_| !refused) {
                Some(MeleeApproach::Face(at)) => {
                    dispatch.auto.face(at);
                }
                Some(MeleeApproach::Walk { at, stop }) => {
                    let started = dispatch.auto.walk_into_melee(guid, at, stop);
                    dispatch.feedback.walked(started);
                }
                None => {}
            }
            if refused {
                // The selection stands with no swing; only an open gate greets (`0x7315e3`).
                if gate == UnitGate::Open {
                    dispatch
                        .feedback
                        .greeting
                        .write(crate::sound::NpcGreetingRequest { npc: entity });
                }
            } else {
                // StartAttack's own select, past its gates and before the swing: the click's
                // commit, with its stop and re-swing mid-combat.
                if select == Select::OnAttack {
                    let sink: &mut dyn crate::frames::action::signals::SignalSink =
                        match dispatch.service.script.as_deref_mut() {
                            Some(script) => script,
                            None => &mut unheld,
                        };
                    outcome = commit(&mut dispatch.seam, &mut dispatch.selection, sink);
                }
                debug!("right-click attack: {guid:#x}");
                // The combat enter (`0x73154a`), silent when the click can walk in.
                let silent = dispatch.auto.can_auto_interact();
                if dispatch.enter_mounted(entity, silent) {
                    // The reference's body through the seam; `swung` means the commit's re-swing
                    // already went out, which the reference keeps from sending twice.
                    let engaged = me.is_some_and(|(_, _, e)| e);
                    let sink: &mut dyn crate::frames::action::signals::SignalSink =
                        match dispatch.service.script.as_deref_mut() {
                            Some(script) => script,
                            None => &mut unheld,
                        };
                    dispatch.seam.start(guid, engaged || outcome.swung, sink);
                }
                order_possessed(dispatch);
            }
        }
        UnitBranch::Dead(DeadUnitLeg::Loot) => {
            if dispatch.stand_to_loot() {
                dispatch.loot_unit(entity, guid, walk);
            }
        }
        UnitBranch::Dead(DeadUnitLeg::Skin) => {
            // The skin leg (`0x7313a3`): the corpse's own learned slot at a corpse the loot leg
            // declined, lootable ones included while mounted.
            if let Some(spell_id) = skin_spell {
                dispatch.skin(
                    entity,
                    guid,
                    spell_id,
                    crate::player::Subject::Unit { dead: true },
                    !cursor.unable,
                    walk,
                    true,
                );
            }
        }
        // Terminal: a dead unit that took no leg does nothing; only the alive branch reaches the
        // service dispatch.
        UnitBranch::Dead(DeadUnitLeg::Nothing) => {
            debug!("right-click unit {guid:#x}: dead fork took no leg — nothing sent");
        }
        UnitBranch::Service if interacts => dispatch.talk(entity, guid, walk),
        // Neither talked to nor attacked: its greeting (`0x7315e3` -> `0x72a680`).
        UnitBranch::Service => {
            dispatch
                .feedback
                .greeting
                .write(crate::sound::NpcGreetingRequest { npc: entity });
        }
    }
}

/// Interact with an object by running its own virtual dispatcher (slot `+0x60`): the reference for
/// a unit or player, for a corpse, for a GameObject. It skips the world click's select-first entry;
/// the attack leg selects through StartAttack, and the service, loot, skin, corpse and GameObject
/// legs select nothing.
#[derive(Message, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Interact(pub Entity);

/// Each [`Interact`] a crate on top or a probe wrote, each its own setter step.
pub(crate) fn act_on_interact(world: &mut World) {
    if super::nothing_asked::<Interact>(world) {
        return;
    }
    let asked = world.run_system_cached(|mut asks: MessageReader<Interact>| {
        asks.read().map(|&Interact(e)| e).collect::<Vec<_>>()
    });
    for entity in crate::ui_host::script_calls::step_ran(asked).unwrap_or_default() {
        interact_in_call(world, entity);
    }
}

/// The object's own right-click dispatcher, run at the caller's step: a GameObject's from
/// `DeclineQuest` (`0x58ceb2` -> `0x711140`), or an [`Interact`]'s.
pub(crate) fn interact_in_call(world: &mut World, entity: Entity) {
    super::setter_step(world, |world| {
        crate::ui_host::script_calls::step_ran(world.run_system_cached_with(interact_step, entity));
    });
}

/// `entity` classified as a press over it would be, and its dispatcher run.
fn interact_step(
    In(entity): In<Entity>,
    kinds: Query<(&Guid, &benilla_session::net::NetEntity)>,
    mut set: ParamSet<(cursor_mode::CursorInputs, Dispatch)>,
) {
    use benilla_protocol::EntityKind;
    let Ok((guid, net)) = kinds.get(entity) else {
        return;
    };
    let mut pick = PressPick::default();
    match net.kind {
        EntityKind::Unit | EntityKind::Player => {
            (pick.hovered.target, pick.hovered.guid) = (Some(entity), Some(guid.0));
        }
        EntityKind::Corpse => {
            (pick.hovered.corpse, pick.hovered.corpse_guid) = (Some(entity), Some(guid.0));
        }
        EntityKind::GameObject => {
            (pick.object.target, pick.object.guid) = (Some(entity), Some(guid.0));
        }
        EntityKind::DynamicObject | EntityKind::Other => return,
    }
    (pick.cursor, pick.attack_fork) = cursor_mode::classify(&set.p0(), &pick.hovered, &pick.object);
    interact(&mut set.p1(), &pick, Select::OnAttack);
}

/// `InteractUnit`'s right-click (`0x5277b0`): selects the object first (`0x524bf0`, units/players)
/// and then runs its right-click dispatcher (`Select::First`), inside the caller's setter step.
pub(crate) fn right_click_entity_in_call(world: &mut World, entity: Entity) {
    // The setter offers a GameObject or corpse to a targeting cursor first (`0x524ce9`, `0x52780c`).
    let takes = world.run_system_cached(setter_takes_step);
    if crate::ui_host::script_calls::step_ran(takes).unwrap_or(false) {
        crate::spell::targeting::click_object_in_world(world, entity);
    }
    crate::ui_host::script_calls::step_ran(
        world.run_system_cached_with(right_click_entity_step, entity),
    );
}

/// A targeting cursor up, past the setter's reload and charmed returns (`0x524c62`, `0x524cbb`).
fn setter_takes_step(setter: scan::SetterInputs) -> bool {
    let head = setter.head(None, None);
    head.targeting && !head.reloading && !head.charmed
}

fn right_click_entity_step(
    In(entity): In<Entity>,
    kinds: Query<(&Guid, &benilla_session::net::NetEntity)>,
    mut set: ParamSet<(cursor_mode::CursorInputs, Dispatch)>,
) {
    use benilla_protocol::EntityKind;
    let Ok((guid, net)) = kinds.get(entity) else {
        return;
    };
    let mut pick = PressPick::default();
    match net.kind {
        EntityKind::Unit | EntityKind::Player => {
            (pick.hovered.target, pick.hovered.guid) = (Some(entity), Some(guid.0));
        }
        EntityKind::Corpse => {
            (pick.hovered.corpse, pick.hovered.corpse_guid) = (Some(entity), Some(guid.0));
        }
        EntityKind::GameObject => {
            (pick.object.target, pick.object.guid) = (Some(entity), Some(guid.0));
        }
        EntityKind::DynamicObject | EntityKind::Other => return,
    }
    (pick.cursor, pick.attack_fork) = cursor_mode::classify(&set.p0(), &pick.hovered, &pick.object);
    interact(&mut set.p1(), &pick, Select::First);
}

/// The verb an approach owed, once it arrived (run at the stop): the dispatcher alone, with no
/// select, no cursor and no walk but Use's. Each looks its object up by type, and the loot's asks
/// for a unit, so a corpse object walked to is not looted.
pub(super) fn act_on_arrival(world: &mut World) {
    let owed = |a: &crate::player::Approach| a.arrived.is_some();
    if !world
        .get_resource::<crate::player::Approach>()
        .is_some_and(owed)
    {
        return;
    }
    super::setter_step(world, |world| {
        crate::ui_host::script_calls::raising_step(world, act_on_arrival_body);
    });
}

/// [`act_on_arrival`]'s body: what it raises fires as the step returns.
fn act_on_arrival_body(
    mut dispatch: Dispatch,
    index: Res<benilla_session::net::GuidIndex>,
    kinds: Query<&benilla_session::net::NetEntity>,
) {
    use crate::player::{ApproachVerb, Subject};
    use benilla_protocol::EntityKind;
    // Owed while any `0x20ff` bit is set: the reference drains it from the movement emitter only at
    // a stop, strafe stop, root or unroot ack that leaves none, never at a landing. Deviation: it
    // runs on the first frame with none, so an arrival that sends no stop (mid-air, rooted, under a
    // held turn key) acts at once or on landing or release, where the reference waits for the next
    // ground stop and can act long after, wherever the player then is.
    if dispatch.moving() {
        return;
    }
    let Some((verb, guid)) = dispatch.auto.approach.arrived.take() else {
        return;
    };
    let Some(&entity) = index.0.get(&guid) else {
        return;
    };
    let kind = kinds.get(entity).ok().map(|k| k.kind);
    let unit = matches!(kind, Some(EntityKind::Unit | EntityKind::Player));
    let d2 = dispatch.dist_sq(entity).unwrap_or(f32::INFINITY);
    debug!(
        "approach: arrived for {verb:?} at {guid:#x}, {:.2} yd",
        d2.sqrt()
    );
    match verb {
        ApproachVerb::Talk if unit => dispatch.talk(entity, guid, false),
        // The reference's own lootable test, which the click's dead fork made earlier.
        ApproachVerb::Loot if unit => {
            if dispatch
                .stores
                .get(entity)
                .is_ok_and(|(s, _)| s.0.unit_lootable())
            {
                dispatch.loot_unit(entity, guid, false);
            }
        }
        ApproachVerb::Use if kind == Some(EntityKind::GameObject) => {
            // Still out of range, the reference's range arm walks again.
            let walk = dispatch.auto.can_auto_interact();
            let in_reach = dispatch.go_in_use_range(entity, guid);
            dispatch.use_gameobject(entity, guid, in_reach, walk);
        }
        // The combat enter, no auto flag (`0x71b1e0`), through the click's select and start.
        ApproachVerb::Attack if unit => {
            if dispatch.actor_refusal().is_none() && dispatch.enter_mounted(entity, false) {
                dispatch.attack_on_arrival(entity, guid);
            }
        }
        // The spell by the target, re-read at arrival (`0x6d6f40` → `0x53bce0`): a corpse or a
        // player's body takes `[0xbe5d7c]`, a creature its kind's slot.
        ApproachVerb::Skin => {
            let spell = if matches!(kind, Some(EntityKind::Corpse | EntityKind::Player)) {
                dispatch.skin.learned.skin_player_corpse
            } else {
                dispatch.stores.get(entity).ok().and_then(|(s, _)| {
                    let names = dispatch.skin.names.as_deref();
                    let subject = crate::frames::action::SkinSubject::of(s, names);
                    dispatch.skin.learned.skinning_spell(subject)
                })
            };
            if let Some(spell_id) = spell {
                let subject = if kind == Some(EntityKind::Corpse) {
                    Subject::Corpse
                } else {
                    Subject::Unit { dead: true }
                };
                dispatch.skin(entity, guid, spell_id, subject, true, false, false);
            }
        }
        _ => {}
    }
}

/// The right-click action for a hovered GameObject, chosen by its lock ([`super::lock`]).
pub(crate) enum GoAction {
    /// No lock, or no lock data: `CMSG_GAMEOBJ_USE`.
    Use,
    /// A lock a known skill spell opens (`OPEN_LOCK`): cast it at the object.
    OpenLock(u32),
    /// A satisfied key slot: use the key at the object, `CMSG_USE_ITEM` targeting it (the cast
    /// sender takes its item arm), since the server honours a key slot only with the cast item set
    /// (`Spell.cpp:7892`). `on_object` is the lock's guid.
    OpenByKey(benilla_ui::frames::items::ItemUse),
    /// An unopenable lock: the client-local refusal, `None` where the reference is silent too.
    Refuse(Option<benilla_ui::frames::action::errors::UiError>),
}

/// A key-item slot's key, when routing a refusal ([`route_lock_refusal`]).
enum KeyFact {
    /// Not held, and the template names it ("Requires Shadowforge Key").
    Named(String),
    /// Not held and uncached: silent, like the reference's record miss.
    Unknown,
}

/// A hovered GameObject's action from its lock, the reference's use sender over the resolver
/// [`super::lock::resolve_lock`] the cursor's `usable` also asks. An uncached template or no
/// `Lock.dbc` counts as lockless.
pub(crate) fn resolve_go_action(
    guid: u64,
    inputs: &mut GoLockInputs,
    known: &std::collections::BTreeSet<u32>,
    go: Option<(&ObjectStore, u32)>,
    me_store: Option<&ObjectStore>,
    net: &NetCommands,
) -> GoAction {
    let Some(tmpl) = inputs.templates.get(guid) else {
        return GoAction::Use;
    };
    let Some(locks) = inputs.locks.as_deref() else {
        return GoAction::Use;
    };
    // A lockId with no row is no lock.
    let Some(slots) = locks.0.slots(tmpl.lock_id).filter(|_| tmpl.lock_id != 0) else {
        return GoAction::Use;
    };
    let facts = super::lock::go_facts(go);
    let mut matched = None;
    let outcome = super::lock::resolve_lock(
        slots,
        known,
        inputs.spells.as_deref(),
        inputs.skill_lines.as_ref().map(|s| &*s.catalog),
        me_store,
        &inputs.objects,
        facts,
        &mut matched,
    );
    let key_entry = match outcome {
        super::lock::LockOutcome::Unlocked => return GoAction::Use,
        super::lock::LockOutcome::OpenBySpell(spell_id) => {
            debug!("target: lock {} → open by spell {spell_id}", tmpl.lock_id);
            return GoAction::OpenLock(spell_id);
        }
        super::lock::LockOutcome::OpenByKey(entry) => entry,
        super::lock::LockOutcome::Unmet => {
            // The toast routing keys off Lock.dbc slot 0, whichever slot the resolver walked.
            let slot0 = slots[0];
            let key = if slot0.key_type == benilla_formats::LOCK_KEY_ITEM {
                match inputs.items.template(slot0.index, 0, net) {
                    Some(info) => KeyFact::Named(info.name.clone()),
                    None => KeyFact::Unknown,
                }
            } else {
                KeyFact::Unknown
            };
            let slot0_name = if slot0.key_type == benilla_formats::LOCK_KEY_SPELL {
                inputs
                    .spells
                    .as_deref()
                    .and_then(|s| s.catalog.get(slot0.index))
                    .map(|s| s.name.as_str())
            } else {
                inputs
                    .lock_types
                    .as_deref()
                    .and_then(|lt| lt.0.name(slot0.index))
            };
            return GoAction::Refuse(route_lock_refusal(
                &slot0,
                matched.is_some(),
                facts.flag_locked,
                go.map_or(-1, |(s, _)| s.0.gameobject_type_id()),
                facts.level,
                slot0_name,
                key,
            ));
        }
    };
    // A key we carry is used at the object: the cast sender's item arm (`0x80b28b push 0xab`),
    // `CMSG_USE_ITEM`, names the key by position and guid.
    let Some(store) = me_store else {
        return GoAction::Refuse(None);
    };
    let Some((bag_index, slot, key_guid)) = crate::frames::items::find_item(
        &store.0,
        &inputs.objects,
        key_entry,
        benilla_ui::frames::items::ItemSearch::default(),
    ) else {
        // Held when the resolver ran, gone now: nothing to send.
        return GoAction::Refuse(None);
    };
    // An uncached template queries and does nothing this click; a key without an on-use spell
    // has nothing to cast.
    let Some(tmpl) = inputs.items.template(key_entry, 0, net) else {
        return GoAction::Refuse(None);
    };
    let Some(use_spell) = tmpl.use_spell.as_ref().map(|u| u.spell_id) else {
        return GoAction::Refuse(None);
    };
    GoAction::OpenByKey(benilla_ui::frames::items::ItemUse {
        guid: Some(key_guid),
        start_quest: tmpl.start_quest,
        bag_index,
        slot,
        entry: key_entry,
        use_spell: Some(use_spell),
        on_object: Some(guid),
        is_charter: tmpl.flags & benilla_protocol::messages::ITEM_FLAG_CHARTER != 0,
    })
}

/// The client-local toast for an unopenable lock: `GO_FLAG_LOCKED` takes the strategy default
/// first; otherwise Lock.dbc slot 0 picks `0xde` (key item), `0xdf` (skill unknown, or a spell
/// slot by its spell's name, `0x7116c0`), `0xe0` (under rank: `Skill[0]`, else GO level × 5) or
/// `0xda`. `slot0_name` is the slot's LockType name, or its spell's for a spell slot; `"UNKNOWN"`
/// is the reference's missing-LockType fallback, and a spell with no record shows nothing. The chest-in-use check (`0xd9`) is not built; `GO_FLAG_IN_USE` already fails the
/// highlightable gate.
fn route_lock_refusal(
    slot0: &benilla_formats::LockSlot,
    opener_known: bool,
    flag_locked: bool,
    go_type: i32,
    go_level: u32,
    slot0_name: Option<&str>,
    key: KeyFact,
) -> Option<benilla_ui::frames::action::errors::UiError> {
    use benilla_ui::frames::action::errors::{FillArg, UiError};
    if flag_locked {
        return Some(UiError::key(match go_type {
            0 => "ERR_DOOR_LOCKED",
            1 => "ERR_BUTTON_LOCKED",
            _ => "ERR_USE_LOCKED",
        }));
    }
    match slot0.key_type {
        benilla_formats::LOCK_KEY_ITEM => match key {
            KeyFact::Unknown => None,
            KeyFact::Named(name) => Some(UiError::s("ERR_USE_LOCKED_WITH_ITEM_S", name)),
        },
        benilla_formats::LOCK_KEY_SKILL => {
            let name = slot0_name.unwrap_or("UNKNOWN").to_string();
            if opener_known {
                let required = super::lock::required_skill(slot0, go_level).max(0) as u32;
                // String-then-Integer, the template's own order.
                Some(UiError::args(
                    "ERR_USE_LOCKED_WITH_SPELL_KNOWN_SI",
                    vec![FillArg::S(name), FillArg::D(i64::from(required))],
                ))
            } else {
                Some(UiError::s("ERR_USE_LOCKED_WITH_SPELL_S", name))
            }
        }
        benilla_formats::LOCK_KEY_SPELL => {
            slot0_name.map(|name| UiError::s("ERR_USE_LOCKED_WITH_SPELL_S", name.to_string()))
        }
        _ => Some(UiError::key("ERR_USE_CANT_OPEN")),
    }
}

/// The dead-target fork of the unit dispatcher, in the reference's order:
///
/// 0. a corpse: `HEALTH <= 0` and the feign-death bit `UNIT_DYNFLAG_DEAD` clear, else alive;
/// 1. the player mounted: straight to the skin leg, silently;
/// 2. lootable: [`DeadUnitLeg::Loot`];
/// 3. skinnable (`UNIT_FIELD_FLAGS` bit 26) with a spell for it ([`cursor_mode::unit_skin_spell`]):
///    the skin leg;
/// 4. otherwise nothing.
///
/// Step 1 never reads the rider: the loot send decides a mounted click (`0x6dae89`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum DeadUnitLeg {
    /// `CMSG_LOOT`.
    Loot,
    /// The skin cast.
    Skin,
    /// The dispatcher returns: no packet, no message, no state write.
    Nothing,
}

impl DeadUnitLeg {
    /// The one-word tag the `use` trace prints.
    fn tag(self) -> &'static str {
        match self {
            Self::Loot => "loot",
            Self::Skin => "skin",
            Self::Nothing => "none",
        }
    }
}

fn dead_unit_leg(dead: bool, lootable: bool, skinnable: bool, know_skinning: bool) -> DeadUnitLeg {
    if !dead {
        return DeadUnitLeg::Nothing;
    }
    if lootable {
        return DeadUnitLeg::Loot;
    }
    if skinnable && know_skinning {
        return DeadUnitLeg::Skin;
    }
    DeadUnitLeg::Nothing
}

/// Whether a rider keeps the mount at this object (`0x710390`): a mailbox always, a barber chair
/// never, any other by its template's column.
fn go_usable_mounted(go_type: i32, allow_mounted: bool) -> bool {
    go_type == cursor_mode::GO_TYPE_MAILBOX
        || (go_type != cursor_mode::GO_TYPE_BARBER_CHAIR && allow_mounted)
}

/// The branch of the reference a unit right-click takes: the reference splits on death first and
/// never rejoins, so only the alive side reaches the service send.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum UnitBranch {
    /// The Attack cursor's leg: select, then swing.
    Attack,
    /// The dead fork and its chosen leg; terminal in every variant.
    Dead(DeadUnitLeg),
    /// The alive branch: the interact check, then the NPC-service packet.
    Service,
}

/// [`UnitBranch`] from its two facts; `attack` first, which only a live hostile classifies.
fn unit_branch(attack: bool, dead_fork: bool, leg: DeadUnitLeg) -> UnitBranch {
    if attack {
        UnitBranch::Attack
    } else if dead_fork {
        UnitBranch::Dead(leg)
    } else {
        UnitBranch::Service
    }
}

/// The reference's NPC-service ladder, the player's right-click handler's (`0x6ddbb0`)
/// first-match-wins walk over `UNIT_NPC_FLAGS`. The cursor classifier `0x4f7a50` walks the bits in
/// another order and projects them lossily, so the send keys on the bit.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ServiceArm {
    /// `0x1`: `CMSG_GOSSIP_HELLO`.
    Gossip,
    /// The gossip test (`0x6d1de0`): the questgiver bit and a cached status of 2 or above.
    Questgiver,
    /// `0x2000`: the taxi node query (`0x6d6320`).
    FlightMaster,
    /// `0x80`: the merchant open (`0x6daf60`).
    Vendor,
    /// `0x10`: the trainer talk (`0x6d1f20`).
    Trainer,
    /// `0x4000`: the spirit healer talk (`0x6db010`). Ghost-gated, and sends nothing.
    SpiritHealer,
    /// `0x8000`: the spirit guide talk (`0x6db180`). Ghost-gated.
    SpiritGuide,
    /// `0x10000`: the binder talk (`0x6d2120`). Sends nothing.
    Innkeeper,
    /// `0x20000`.
    Banker,
    /// `0x40000`, or the guild master test (`0x4f5f80`) ahead of it.
    Petitioner,
    /// `0x80000`.
    TabardDesigner,
    /// `0x100000`.
    Battlemaster,
    /// `0x200000`.
    Auctioneer,
    /// `0x400000`.
    StableMaster,
    /// `0x800000`: the guild bank opener, `CMSG_GUILD_BANKER_ACTIVATE`.
    GuildBanker,
    /// `0x1000000` with `UNIT_FIELD_FLAGS_2` allowing it (`0x71c570`): `CMSG_SPELLCLICK`
    /// (`0x6d2740`).
    SpellClick,
    /// `0x4000000`.
    Mailbox,
}

impl ServiceArm {
    /// Whether the arm plays our talk gesture (`0x6ddbb0`): every NPC-flag arm does, the spellclick
    /// (`0x6d2740`) and the mailbox do not. A vehicle boards by the spellclick, so a talk there
    /// would hold the body through the seat's jump.
    pub(crate) fn talks(self) -> bool {
        !matches!(self, ServiceArm::SpellClick | ServiceArm::Mailbox)
    }
}

/// `npc_flags` less the spellclick bit where `0x71c570` refuses it: `UNIT_FIELD_FLAGS_2` `0x2000`
/// bars it, and `0x1000` keeps it to a unit in our group.
pub(crate) fn spell_clickable(npc_flags: u32, flags2: u32, in_group: bool) -> u32 {
    if flags2 & 0x2000 != 0 || (flags2 & 0x1000 != 0 && !in_group) {
        npc_flags & !cursor_mode::npc_flags::SPELLCLICK
    } else {
        npc_flags
    }
}

/// The ladder; `None` when no consulted bit is set. The repairer and the vendor kinds have no arm.
/// The player-vehicle arm (`0x723050`) never takes an NPC. The spellclick bit is gated first
/// ([`spell_clickable`]).
pub(crate) fn service_arm(npc_flags: u32, quest_status: Option<u32>) -> Option<ServiceArm> {
    use cursor_mode::npc_flags as f;
    let bit = |m: u32| npc_flags & m != 0;
    Some(if bit(f::GOSSIP) {
        ServiceArm::Gossip
    } else if bit(f::QUESTGIVER) && cursor_mode::questgiver_has_quest(quest_status) {
        ServiceArm::Questgiver
    } else if bit(f::FLIGHTMASTER) {
        ServiceArm::FlightMaster
    } else if bit(f::VENDOR) {
        ServiceArm::Vendor
    } else if bit(f::TRAINER) {
        ServiceArm::Trainer
    } else if bit(f::SPIRITHEALER) {
        ServiceArm::SpiritHealer
    } else if bit(f::SPIRITGUIDE) {
        ServiceArm::SpiritGuide
    } else if bit(f::INNKEEPER) {
        ServiceArm::Innkeeper
    } else if bit(f::BANKER) {
        ServiceArm::Banker
    } else if bit(f::PETITIONER) || f::is_guild_master(npc_flags) {
        ServiceArm::Petitioner
    } else if bit(f::TABARDDESIGNER) {
        ServiceArm::TabardDesigner
    } else if bit(f::BATTLEMASTER) {
        ServiceArm::Battlemaster
    } else if bit(f::AUCTIONEER) {
        ServiceArm::Auctioneer
    } else if bit(f::STABLEMASTER) {
        ServiceArm::StableMaster
    } else if bit(f::GUILD_BANKER) {
        ServiceArm::GuildBanker
    } else if bit(f::SPELLCLICK) {
        ServiceArm::SpellClick
    } else if bit(f::MAILBOX) {
        ServiceArm::Mailbox
    } else {
        return None;
    })
}

/// What a taken [`ServiceArm`] does.
pub(crate) enum ServiceAction {
    /// The arm's own opcode.
    Send(ClientCommand),
    /// The vendor arm's cursor fork: sell the held item, then clear the cursor.
    SellFromCursor(ClientCommand),
    /// Raise `CONFIRM_BINDER` locally and send nothing.
    AskBinder,
    /// Raise `CONFIRM_XP_LOSS` locally and send nothing.
    AskSpiritHealer,
    /// Adopt this guide as the area's spirit healer; the reference sends the query.
    AcquireSpiritGuide,
    /// The mailbox opener (`0x56da60`): the mail window opens locally on this NPC.
    OpenMailbox,
    /// The guild bank opener (`0x6d23c0`): `CMSG_GUILD_BANKER_ACTIVATE`, unless this banker is
    /// open.
    TalkToGuildBanker,
    /// Nothing goes out; the payload says why, for the debug line.
    Silent(&'static str),
}

/// A taken arm → what benilla does. `cursor_sale` is the guid of a mode-1 item on the cursor, as
/// the reference's cursor-item read. The spirit arms are ghost-gated (`PLAYER_FLAGS` bit 4), silent
/// for the living. The tabard arm's shapeshift refusal (`ERR_EMBLEMERROR_NOTABARDGEOSET`) and
/// same-vendor no-op are not built.
pub(crate) fn service_action(
    arm: ServiceArm,
    guid: u64,
    ghost: bool,
    cursor_sale: Option<u64>,
) -> ServiceAction {
    match arm {
        ServiceArm::Gossip => ServiceAction::Send(ClientCommand::GossipHello { guid }),
        ServiceArm::Questgiver => ServiceAction::Send(ClientCommand::QuestgiverHello { npc: guid }),
        // A held item sells (`CMSG_SELL_ITEM 0x1a0`) instead of listing, with no merchant-window
        // test; the re-click gate stops it while this vendor's window is open.
        ServiceArm::Vendor => match cursor_sale {
            Some(item_guid) => ServiceAction::SellFromCursor(ClientCommand::SellItem {
                vendor: guid,
                item_guid,
                // Always 0 (`0x6daf6e`): the whole stack.
                count: 0,
            }),
            None => ServiceAction::Send(ClientCommand::ListInventory { guid }),
        },
        ServiceArm::FlightMaster => ServiceAction::Send(ClientCommand::TaxiQueryNodes { guid }),
        ServiceArm::Trainer => ServiceAction::Send(ClientCommand::TrainerList { trainer: guid }),
        ServiceArm::SpiritHealer if ghost => ServiceAction::AskSpiritHealer,
        ServiceArm::SpiritHealer => ServiceAction::Silent("spirit healer, and we are alive"),
        // The query goes through the proximity poll's routine after a `(0,0)` cache bust, so a
        // click beside the current guide still re-asks for the wave.
        ServiceArm::SpiritGuide if ghost => ServiceAction::AcquireSpiritGuide,
        ServiceArm::SpiritGuide => ServiceAction::Silent("spirit guide, and we are alive"),
        ServiceArm::Innkeeper => ServiceAction::AskBinder,
        ServiceArm::Banker => ServiceAction::Send(ClientCommand::BankerActivate { guid }),
        ServiceArm::Petitioner => {
            ServiceAction::Send(ClientCommand::PetitionShowList { npc: guid })
        }
        ServiceArm::TabardDesigner => {
            ServiceAction::Send(ClientCommand::TabardVendorActivate { npc: guid })
        }
        ServiceArm::Battlemaster => {
            ServiceAction::Send(ClientCommand::BattlemasterHello { npc: guid })
        }
        ServiceArm::Auctioneer => {
            ServiceAction::Send(ClientCommand::AuctionHello { auctioneer: guid })
        }
        ServiceArm::StableMaster => {
            ServiceAction::Send(ClientCommand::ListStabledPets { npc: guid })
        }
        ServiceArm::GuildBanker => ServiceAction::TalkToGuildBanker,
        ServiceArm::SpellClick => ServiceAction::Send(ClientCommand::SpellClick { guid }),
        ServiceArm::Mailbox => ServiceAction::OpenMailbox,
    }
}

/// The UI's targeted clear (`0x5241b0`, argument 1) at its caller's step: the selection drops
/// while it is `guid`, or whatever it is for 0 (`0x5241e6`), then its tail, the usable update and
/// `PLAYER_TARGET_CHANGED` (`0x524316`, `0x524321`). Nothing is cleared where the selection is not
/// set up.
pub(crate) fn deselect_guid_now(world: &mut World, guid: u64) {
    if !world.contains_resource::<Selection>() {
        return;
    }
    super::setter_step(world, |world| {
        crate::ui_host::script_calls::step_ran(world.run_system_cached_with(
            |In(guid): In<u64>,
             mut selection: ResMut<Selection>,
             mut seam: crate::units::creature_anim::AttackSeam,
             engaged: Query<(), (With<Engaged>, With<SelfPlayer>)>,
             mut signals: crate::frames::action::signals::QueuedSignals| {
                if guid == 0 || selection.guid == Some(guid) {
                    clear(&mut selection, &mut seam, !engaged.is_empty(), &mut signals);
                    signals.flush(&mut seam.ecs);
                }
            },
            guid,
        ));
    });
}

/// Registers the `SMSG_CLEAR_TARGET` handler.
pub(super) fn register_clear_target(app: &mut App) {
    use crate::net::NetHandlerApp;
    app.net_handler(
        benilla_protocol::SessionEventKind::ClearTarget,
        on_clear_target,
    );
}

/// `SMSG_CLEAR_TARGET` (`0x756800`'s `0x3bf` arm): the targeted clear with its tail inside the handler (`0x5241b0`, argument 1).
fn on_clear_target(In(ev): In<benilla_protocol::SessionEvent>, world: &mut World) {
    if let benilla_protocol::SessionEvent::ClearTarget { guid } = ev {
        debug!("net: clear target {guid:#x}");
        deselect_guid_now(world, guid);
    }
}

/// The selection set to nothing: the deselect of Esc, a click off and a target's death, which
/// stamps the outgoing target into the last-target pair before [`clear`]. A no-op with nothing
/// selected, the setter's dedup.
pub(super) fn deselect(
    selection: &mut Selection,
    seam: &mut crate::units::creature_anim::AttackSeam,
    engaged: bool,
    sink: &mut dyn crate::frames::action::signals::SignalSink,
) {
    if selection.guid.is_some() {
        selection.last = selection.guid;
    }
    clear(selection, seam, engaged, sink);
}

/// Drop the target (`0x5241b0`, argument 1; a no-op with none): its teardown, then the send of
/// `CMSG_SET_SELECTION` 0, which a despawn and a dead unit's loot close reach without
/// the selection set, so the last-target pair is left. When `engaged`, melee stops too. Weapons
/// stay drawn.
pub(super) fn clear(
    selection: &mut Selection,
    seam: &mut crate::units::creature_anim::AttackSeam,
    engaged: bool,
    sink: &mut dyn crate::frames::action::signals::SignalSink,
) {
    // Keyed on the guid: a group member's selection may hold no entity (`0x5241b0`).
    selection.target = None;
    if let Some(old) = selection.guid.take() {
        // The teardown closes the old target's loot first, its raises into `sink`.
        seam.close_loot_on(old, sink);
        seam.clear_old_target(engaged, sink);
        let _ = seam.net.0.send(ClientCommand::SetSelection { guid: 0 });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::creature_anim::move_flags::MoveFlags;

    /// The toast routing on real data: Peacebloom (lock 29: skill slot, LockType 2, Skill 0), a
    /// rank-155 vein (lock 42: LockType 3), a keyed door, a padlocked chest.
    #[test]
    fn lock_refusals_route_like_the_reference() {
        use benilla_formats::{LockSlot, LOCK_KEY_ITEM, LOCK_KEY_SKILL};
        let skill_slot = |index, skill| LockSlot {
            key_type: LOCK_KEY_SKILL,
            index,
            skill,
            action: 0,
        };
        // Herb, Herbalism unknown → 0xdf "Requires %s" filled with the LockType name.
        let e = route_lock_refusal(
            &skill_slot(2, 0),
            false,
            false,
            3,
            0,
            Some("Herbalism"),
            KeyFact::Unknown,
        )
        .unwrap();
        assert_eq!(
            (e.key, e.arg_s(), e.arg_d()),
            ("ERR_USE_LOCKED_WITH_SPELL_S", Some("Herbalism"), None)
        );
        // Vein, Mining known but rank < 155 → 0xe0 "Requires %s %d" with the slot's Skill[0].
        let e = route_lock_refusal(
            &skill_slot(3, 155),
            true,
            false,
            3,
            0,
            Some("Mining"),
            KeyFact::Unknown,
        )
        .unwrap();
        assert_eq!(
            (e.key, e.arg_s(), e.arg_d()),
            (
                "ERR_USE_LOCKED_WITH_SPELL_KNOWN_SI",
                Some("Mining"),
                Some(155)
            )
        );
        // Skill[0] == 0 → the required rank falls back to GO-level × 5.
        let e = route_lock_refusal(
            &skill_slot(3, 0),
            true,
            false,
            3,
            20,
            Some("Mining"),
            KeyFact::Unknown,
        )
        .unwrap();
        assert_eq!(e.arg_d(), Some(100));
        // A missing LockType row fills the reference's literal fallback.
        let e = route_lock_refusal(
            &skill_slot(9999, 0),
            false,
            false,
            3,
            0,
            None,
            KeyFact::Unknown,
        )
        .unwrap();
        assert_eq!(e.arg_s(), Some("UNKNOWN"));
        // Key lock, key absent: 0xde "Requires %s" when named, silent when uncached.
        let key_slot = LockSlot {
            key_type: LOCK_KEY_ITEM,
            index: 11000,
            skill: 0,
            action: 1,
        };
        let e = route_lock_refusal(
            &key_slot,
            false,
            false,
            0,
            0,
            None,
            KeyFact::Named("Shadowforge Key".into()),
        )
        .unwrap();
        assert_eq!(
            (e.key, e.arg_s()),
            ("ERR_USE_LOCKED_WITH_ITEM_S", Some("Shadowforge Key"))
        );
        assert!(
            route_lock_refusal(&key_slot, false, false, 0, 0, None, KeyFact::Unknown).is_none()
        );
        // A spell slot names its spell (`0x7116c0`); one with no record is silent.
        let spell_slot = LockSlot {
            key_type: benilla_formats::LOCK_KEY_SPELL,
            index: 1843,
            skill: 0,
            action: 0,
        };
        let e = route_lock_refusal(
            &spell_slot,
            false,
            false,
            6,
            0,
            Some("Disarm"),
            KeyFact::Unknown,
        )
        .unwrap();
        assert_eq!(
            (e.key, e.arg_s()),
            ("ERR_USE_LOCKED_WITH_SPELL_S", Some("Disarm"))
        );
        assert!(
            route_lock_refusal(&spell_slot, false, false, 6, 0, None, KeyFact::Unknown).is_none()
        );
        // GO_FLAG_LOCKED: the strategy default, even on a skill lock: door 0xdc, button 0xdd, else
        // 0xdb.
        for (go_type, key) in [
            (0, "ERR_DOOR_LOCKED"),
            (1, "ERR_BUTTON_LOCKED"),
            (3, "ERR_USE_LOCKED"),
        ] {
            let e = route_lock_refusal(
                &skill_slot(1, 0),
                false,
                true,
                go_type,
                0,
                Some("Pick Lock"),
                KeyFact::Unknown,
            )
            .unwrap();
            assert_eq!(e.key, key);
            assert_eq!(e.arg_s(), None);
        }
        // Slot-0 type neither key nor skill → 0xda "You can't open that."
        let odd = LockSlot {
            key_type: 7,
            index: 0,
            skill: 0,
            action: 0,
        };
        let e = route_lock_refusal(&odd, false, false, 3, 0, None, KeyFact::Unknown).unwrap();
        assert_eq!(e.key, "ERR_USE_CANT_OPEN");
    }

    /// The right-click has no mounted gate on the loot leg (`0x731260`): the loot send decides.
    #[test]
    fn a_lootable_corpse_takes_the_loot_leg() {
        assert_eq!(dead_unit_leg(true, true, false, false), DeadUnitLeg::Loot);
        assert_eq!(dead_unit_leg(true, true, true, true), DeadUnitLeg::Loot);
    }

    #[test]
    fn the_dead_fork_keeps_its_other_three_gates() {
        // A live unit takes the alive branch.
        assert_eq!(dead_unit_leg(false, true, true, true), DeadUnitLeg::Nothing);
        // Dead, unlootable, skinnable, and we know the trade → Skin.
        assert_eq!(dead_unit_leg(true, false, true, true), DeadUnitLeg::Skin);
        // Without the learn-time latch the same corpse gives nothing.
        assert_eq!(
            dead_unit_leg(true, false, true, false),
            DeadUnitLeg::Nothing
        );
        // A plain looted corpse: nothing.
        assert_eq!(
            dead_unit_leg(true, false, false, true),
            DeadUnitLeg::Nothing
        );
    }
    /// No combination of the dead fork's four inputs reaches [`UnitBranch::Service`].
    #[test]
    fn the_dead_fork_never_reaches_the_service_dispatch() {
        for lootable in [false, true] {
            for skinnable in [false, true] {
                for know_skinning in [false, true] {
                    let leg = dead_unit_leg(true, lootable, skinnable, know_skinning);
                    assert_eq!(
                        unit_branch(false, true, leg),
                        UnitBranch::Dead(leg),
                        "a dead target escaped the fork (lootable={lootable} \
                         skinnable={skinnable} know={know_skinning})"
                    );
                }
            }
        }
        // A live unit still reaches the service dispatch.
        assert_eq!(
            unit_branch(false, false, DeadUnitLeg::Nothing),
            UnitBranch::Service
        );
    }

    /// Every arm of `0x6ddbb0`'s walk over `UNIT_NPC_FLAGS`, in the reference's order.
    #[test]
    fn the_service_ladder_walks_the_reference_bit_order() {
        use cursor_mode::npc_flags as f;
        let has = Some(benilla_protocol::messages::dialog_status::AVAILABLE);
        for (flags, arm) in [
            (f::GOSSIP, ServiceArm::Gossip),
            (f::FLIGHTMASTER, ServiceArm::FlightMaster),
            (f::VENDOR, ServiceArm::Vendor),
            (f::TRAINER, ServiceArm::Trainer),
            (f::SPIRITHEALER, ServiceArm::SpiritHealer),
            (f::SPIRITGUIDE, ServiceArm::SpiritGuide),
            (f::INNKEEPER, ServiceArm::Innkeeper),
            (f::BANKER, ServiceArm::Banker),
            (f::PETITIONER, ServiceArm::Petitioner),
            (f::TABARDDESIGNER, ServiceArm::TabardDesigner),
            (f::BATTLEMASTER, ServiceArm::Battlemaster),
            (f::AUCTIONEER, ServiceArm::Auctioneer),
            (f::STABLEMASTER, ServiceArm::StableMaster),
            (f::GUILD_BANKER, ServiceArm::GuildBanker),
            (f::SPELLCLICK, ServiceArm::SpellClick),
            (f::MAILBOX, ServiceArm::Mailbox),
        ] {
            assert_eq!(service_arm(flags, None), Some(arm), "flags {flags:#x}");
        }
        // The questgiver arm's second conjunct is the target's cached status (`0x6d1de0`).
        assert_eq!(
            service_arm(f::QUESTGIVER, has),
            Some(ServiceArm::Questgiver)
        );
        assert_eq!(service_arm(f::QUESTGIVER, None), None);
        // The repairer and the vendor kinds have no arm, and an empty field matches nothing.
        assert_eq!(service_arm(f::REPAIR, None), None);
        assert_eq!(service_arm(0x100 | 0x200 | 0x400 | 0x800, None), None);
        assert_eq!(service_arm(0, None), None);
    }

    #[test]
    fn the_service_ladder_is_first_match_wins() {
        use cursor_mode::npc_flags as f;
        // Anything gossip-flagged keeps its menu.
        for other in [
            f::VENDOR,
            f::TRAINER,
            f::INNKEEPER,
            f::STABLEMASTER,
            f::BANKER,
        ] {
            assert_eq!(
                service_arm(f::GOSSIP | other, None),
                Some(ServiceArm::Gossip)
            );
        }
        // Flight master before vendor, the reverse of the bit order.
        assert_eq!(
            service_arm(f::VENDOR | f::FLIGHTMASTER, None),
            Some(ServiceArm::FlightMaster)
        );
        // A vendor that also repairs lists its goods.
        assert_eq!(
            service_arm(f::VENDOR | f::REPAIR, None),
            Some(ServiceArm::Vendor)
        );
        // The questgiver with a quest before the trainer it also is.
        let has = Some(benilla_protocol::messages::dialog_status::AVAILABLE);
        assert_eq!(
            service_arm(f::QUESTGIVER | f::TRAINER, has),
            Some(ServiceArm::Questgiver)
        );
        assert_eq!(
            service_arm(f::BANKER | f::AUCTIONEER, None),
            Some(ServiceArm::Banker)
        );
    }

    /// `UNIT_FIELD_FLAGS_2` `0x2000` bars a spellclick, and `0x1000` keeps it to the group.
    #[test]
    fn the_spellclick_bit_obeys_the_second_flags() {
        use cursor_mode::npc_flags as f;
        let flags = f::SPELLCLICK | f::MAILBOX;
        assert_eq!(spell_clickable(flags, 0, false), flags);
        assert_eq!(spell_clickable(flags, 0x2000, true), f::MAILBOX);
        assert_eq!(spell_clickable(flags, 0x1000, false), f::MAILBOX);
        assert_eq!(spell_clickable(flags, 0x1000, true), flags);
    }

    /// The spellclick and the mailbox take no talk; the NPC-flag arms do (`0x6ddbb0`).
    #[test]
    fn a_spellclick_plays_no_talk() {
        assert!(!ServiceArm::SpellClick.talks());
        assert!(!ServiceArm::Mailbox.talks());
        assert!(ServiceArm::Gossip.talks());
        assert!(ServiceArm::Vendor.talks());
        assert!(ServiceArm::GuildBanker.talks());
    }

    #[test]
    fn the_service_arms_send_what_the_reference_sends() {
        let sent = |arm, ghost| match service_action(arm, 0x42, ghost, None) {
            ServiceAction::Send(cmd) => format!("{cmd:?}"),
            ServiceAction::SellFromCursor(cmd) => format!("sell {cmd:?}"),
            ServiceAction::AskBinder => "ask-binder".to_string(),
            ServiceAction::AskSpiritHealer => "ask-spirit-healer".to_string(),
            ServiceAction::AcquireSpiritGuide => "acquire-spirit-guide".to_string(),
            ServiceAction::OpenMailbox => "open-mailbox".to_string(),
            ServiceAction::TalkToGuildBanker => "talk-guild-banker".to_string(),
            ServiceAction::Silent(_) => "silent".to_string(),
        };
        assert!(matches!(
            service_action(ServiceArm::Questgiver, 0x42, false, None),
            ServiceAction::Send(ClientCommand::QuestgiverHello { npc: 0x42 })
        ));
        assert!(matches!(
            service_action(ServiceArm::Trainer, 0x42, false, None),
            ServiceAction::Send(ClientCommand::TrainerList { trainer: 0x42 })
        ));
        assert!(matches!(
            service_action(ServiceArm::Petitioner, 0x42, false, None),
            ServiceAction::Send(ClientCommand::PetitionShowList { npc: 0x42 })
        ));
        assert!(matches!(
            service_action(ServiceArm::Vendor, 0x42, false, None),
            ServiceAction::Send(ClientCommand::ListInventory { guid: 0x42 })
        ));
        assert!(matches!(
            service_action(ServiceArm::FlightMaster, 0x42, false, None),
            ServiceAction::Send(ClientCommand::TaxiQueryNodes { guid: 0x42 })
        ));
        assert!(matches!(
            service_action(ServiceArm::Banker, 0x42, false, None),
            ServiceAction::Send(ClientCommand::BankerActivate { guid: 0x42 })
        ));
        assert!(matches!(
            service_action(ServiceArm::Auctioneer, 0x42, false, None),
            ServiceAction::Send(ClientCommand::AuctionHello { auctioneer: 0x42 })
        ));
        assert!(matches!(
            service_action(ServiceArm::StableMaster, 0x42, false, None),
            ServiceAction::Send(ClientCommand::ListStabledPets { npc: 0x42 })
        ));
        // The innkeeper asks and sends nothing.
        assert_eq!(sent(ServiceArm::Innkeeper, false), "ask-binder");
        // The two ghost-gated arms give a living player nothing, as in the reference.
        assert_eq!(sent(ServiceArm::SpiritHealer, false), "silent");
        assert_eq!(sent(ServiceArm::SpiritGuide, false), "silent");
        assert_eq!(sent(ServiceArm::SpiritHealer, true), "ask-spirit-healer");
        // A mailbox NPC opens the mail window locally (`0x6de11f`).
        assert_eq!(sent(ServiceArm::Mailbox, false), "open-mailbox");
        // A guild banker activates the bank (`0x6ddbb0` calls `0x6d23c0`).
        assert_eq!(sent(ServiceArm::GuildBanker, false), "talk-guild-banker");
        // The spellclick arm sends the unit's guid (`0x6d2740`).
        assert!(matches!(
            service_action(ServiceArm::SpellClick, 0x42, false, None),
            ServiceAction::Send(ClientCommand::SpellClick { guid: 0x42 })
        ));
        assert!(matches!(
            service_action(ServiceArm::TabardDesigner, 0x42, false, None),
            ServiceAction::Send(ClientCommand::TabardVendorActivate { npc: 0x42 })
        ));
        assert!(matches!(
            service_action(ServiceArm::Battlemaster, 0x42, false, None),
            ServiceAction::Send(ClientCommand::BattlemasterHello { npc: 0x42 })
        ));
    }

    /// The sell fork lives in the vendor handler alone, so no other arm may change with the cursor.
    #[test]
    fn only_the_vendor_arm_reads_the_cursor() {
        const VENDOR: u64 = 0xF130_0000_0000_0042;
        const ITEM: u64 = 0x4000_0000_0000_0099;

        // Empty cursor: the list opens.
        assert!(matches!(
            service_action(ServiceArm::Vendor, VENDOR, false, None),
            ServiceAction::Send(ClientCommand::ListInventory { guid: VENDOR })
        ));
        // An item held: the sale to the clicked NPC, count 0 (the whole stack).
        assert!(matches!(
            service_action(ServiceArm::Vendor, VENDOR, false, Some(ITEM)),
            ServiceAction::SellFromCursor(ClientCommand::SellItem {
                vendor: VENDOR,
                item_guid: ITEM,
                count: 0,
            })
        ));
        // Every other arm answers the same, held or not.
        for arm in [
            ServiceArm::Gossip,
            ServiceArm::Questgiver,
            ServiceArm::FlightMaster,
            ServiceArm::Trainer,
            ServiceArm::SpiritHealer,
            ServiceArm::SpiritGuide,
            ServiceArm::Innkeeper,
            ServiceArm::Banker,
            ServiceArm::Petitioner,
            ServiceArm::TabardDesigner,
            ServiceArm::Battlemaster,
            ServiceArm::Auctioneer,
            ServiceArm::StableMaster,
        ] {
            for ghost in [false, true] {
                let describe = |a: ServiceAction| match a {
                    ServiceAction::Send(cmd) => format!("{cmd:?}"),
                    ServiceAction::SellFromCursor(cmd) => format!("SELL {cmd:?}"),
                    ServiceAction::AskBinder => "ask-binder".into(),
                    ServiceAction::AskSpiritHealer => "ask-xp-loss".into(),
                    ServiceAction::AcquireSpiritGuide => "acquire-spirit-guide".into(),
                    ServiceAction::OpenMailbox => "open-mailbox".into(),
                    ServiceAction::TalkToGuildBanker => "talk-guild-banker".into(),
                    ServiceAction::Silent(w) => format!("silent {w}"),
                };
                let empty = describe(service_action(arm, VENDOR, ghost, None));
                let held = describe(service_action(arm, VENDOR, ghost, Some(ITEM)));
                assert_eq!(
                    empty, held,
                    "{arm:?} (ghost={ghost}) changed its answer because an item was on the cursor"
                );
                assert!(
                    !held.starts_with("SELL"),
                    "{arm:?} (ghost={ghost}) reached the vendor arm's sale"
                );
            }
        }
    }

    /// The re-click gate through the real interact target: nothing arms it before a window's open
    /// sets it (`0x51fce0`), the set arms its own NPC, and the clear disarms it (`0x518d50`).
    #[test]
    fn the_reclick_gate_fires_only_while_that_npc_s_window_is_open() {
        use crate::frames::session::InteractTarget;

        const NPC: u64 = 0xF130_0000_0000_0042;
        const OTHER: u64 = 0xF130_0000_0000_0043;

        let mut world = World::new();
        world.init_resource::<InteractTarget>();
        world.init_resource::<crate::frames::session::InteractRange>();

        // Nothing open: a first click on any NPC reaches the ladder.
        assert!(!interaction_already_open_on(
            NPC,
            world.resource::<InteractTarget>().0
        ));
        assert!(!interaction_already_open_on(
            OTHER,
            world.resource::<InteractTarget>().0
        ));

        // A window's open arms its own NPC: a re-click on it is eaten, one on another is not.
        crate::frames::session::set_interact_target(&mut world, NPC);
        assert!(interaction_already_open_on(
            NPC,
            world.resource::<InteractTarget>().0
        ));
        assert!(!interaction_already_open_on(
            OTHER,
            world.resource::<InteractTarget>().0
        ));

        // The close's clear disarms it.
        crate::frames::session::clear_interact_target(&mut world, NPC);
        assert!(!interaction_already_open_on(
            NPC,
            world.resource::<InteractTarget>().0
        ));
    }

    /// A corpse reaches `select_on_click`'s `_` arm with no `target`, but is an object hit, and
    /// only the terrain and nothing legs deselect, and those only with `deselectOnClick` on
    /// (`0x5278c0`).
    #[test]
    fn an_object_hit_never_deselects_but_empty_world_does() {
        use benilla_session::net::NetCommands;
        use bevy::ecs::system::RunSystemOnce;

        const HELD: u64 = 0xF00D;

        // One click of the left button over `pick`, returning the selection it left behind.
        let click_with = |pick: Hovered, deselect_on_click: bool| {
            let (tx, _rx) = crossbeam_channel::unbounded();
            let mut world = World::new();
            world.insert_resource(NetCommands(tx));
            world.init_resource::<InspectMode>();
            world.init_resource::<crate::spell::QueuedMeleeSpell>();
            world.init_resource::<crate::spell::AutoRepeatActive>();
            world.init_resource::<crate::frames::loot::LootState>();
            world.init_resource::<crate::frames::loot::LootLatch>();
            world.init_resource::<crate::spell::SpellTargeting>();
            world.insert_resource(ClickConfig { deselect_on_click });
            world.init_resource::<Messages<crate::sound::NpcGreetingRequest>>();
            world.init_resource::<Messages<WorldClick>>();
            world.insert_resource(Selection {
                target: Some(Entity::PLACEHOLDER),
                guid: Some(HELD),
                ..Default::default()
            });
            world.insert_resource(PressPick {
                hovered: pick,
                ..PressPick::default()
            });
            world.spawn(SelfPlayer);
            world
                .resource_mut::<Messages<WorldClick>>()
                .write(WorldClick);
            world
                .run_system_once(select_on_click)
                .expect("select_on_click runs as a one-shot system");
            world.resource::<Selection>().guid
        };
        let click = |pick: Hovered| click_with(pick, true);

        assert_eq!(
            click(Hovered::default()),
            None,
            "clicking the sky deselects"
        );
        assert_eq!(
            click_with(Hovered::default(), false),
            Some(HELD),
            "Sticky Targeting keeps the target"
        );
        assert_eq!(
            click(Hovered {
                corpse: Some(Entity::PLACEHOLDER),
                corpse_guid: Some(0xB0DE),
                distance: 5.0,
                ..Hovered::default()
            }),
            Some(HELD),
            "a body is an object hit — the target must survive it"
        );
    }

    use benilla_session::net::{ClientCommand, NetCommands, ObjectStore};
    use bevy::ecs::system::RunSystemOnce;

    const F_HEALTH: u16 = benilla_protocol::field::FIELD_UNIT_HEALTH;
    const F_MAXHEALTH: u16 = benilla_protocol::field::FIELD_UNIT_MAXHEALTH;
    /// `GAMEOBJECT_BYTES_1`, whose byte 1 is the type the GameObject arms fork on.
    const GO_TYPE_FIELD: u16 = benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1;
    const BOAR: u64 = 0xB0A2;
    const ME: u64 = 0x5E1F;

    fn store(pairs: &[(u16, u32)]) -> ObjectStore {
        ObjectStore(benilla_protocol::ObjectFields::from_pairs(pairs))
    }

    /// Everything [`act_on_right_click`] and the commit under it reach for.
    fn right_click_world() -> (World, Entity) {
        let (tx, _rx) = crossbeam_channel::unbounded::<ClientCommand>();
        let mut world = World::new();
        world.insert_resource(NetCommands(tx));
        world.init_resource::<Messages<WorldRightClick>>();
        world.init_resource::<Messages<crate::sound::NpcGreetingRequest>>();
        world.init_resource::<PressPick>();
        world.init_resource::<Selection>();
        world.init_resource::<crate::spell::QueuedMeleeSpell>();
        world.init_resource::<crate::spell::AutoRepeatActive>();
        world.init_resource::<crate::units::creature_anim::GestureQueue>();
        world.init_resource::<crate::game_world::go_templates::GameObjectTemplates>();
        world.init_resource::<crate::items::Items>();
        world.init_resource::<benilla_session::net::GuidIndex>();
        world.init_resource::<crate::frames::action::PlayerActions>();
        world.init_resource::<crate::frames::action::LearnedAbilities>();
        world.init_non_send_resource::<crate::frames::quest::QuestGiver>();
        world.init_resource::<crate::frames::quest::QuestStatuses>();
        world.init_resource::<crate::frames::binder::BinderState>();
        world.init_resource::<crate::player::death::DeathNet>();
        world.init_non_send_resource::<crate::frames::dialog_verbs::AreaSpiritHealer>();
        world.init_resource::<crate::frames::session::InteractTarget>();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        world.init_resource::<crate::frames::loot::LootState>();
        world.init_resource::<crate::frames::loot::LootLatch>();
        world.init_resource::<crate::frames::mail::MailOpen>();
        world.init_non_send_resource::<crate::frames::guild_bank::GuildBankState>();
        world.init_resource::<crate::frames::item_text::ItemText>();
        world.init_resource::<crate::player::Approach>();
        world.init_resource::<crate::player::FollowState>();
        world.init_resource::<Time>();
        world.init_resource::<crate::player::Player>();
        world.init_resource::<Messages<Interact>>();
        world.init_resource::<benilla_session::net::Reputations>();
        world.init_resource::<crate::frames::loot::LootConfig>();
        world.init_resource::<crate::frames::trainer::TrainerAsked>();
        world.init_resource::<crate::units::creature_anim::SwingFlags>();
        world.init_resource::<ButtonInput<KeyCode>>();
        world.spawn((SelfPlayer, Guid(ME)));
        let boar = world
            .spawn((Guid(BOAR), store(&[(F_HEALTH, 100), (F_MAXHEALTH, 100)])))
            .id();
        (world, boar)
    }

    /// `0x6ddd12`-`0x6ddd3e`: a flight master whose node we lack is asked to teach it, and the
    /// ladder follows only for one with a quest; a known one, and one not answered yet, take the
    /// ladder alone.
    #[test]
    fn a_new_flight_master_teaches_its_node_before_it_talks() {
        use cursor_mode::npc_flags::{FLIGHTMASTER, GOSSIP, QUESTGIVER};
        const FM: u64 = 0xF130_0000_0000_0042;
        for (flags, known, quest, want) in [
            (FLIGHTMASTER, Some(false), false, &["EnableTaxi"][..]),
            (
                FLIGHTMASTER | GOSSIP | QUESTGIVER,
                Some(false),
                false,
                &["EnableTaxi"],
            ),
            (
                FLIGHTMASTER | GOSSIP | QUESTGIVER,
                Some(false),
                true,
                &["EnableTaxi", "GossipHello"],
            ),
            (
                FLIGHTMASTER | QUESTGIVER,
                Some(false),
                true,
                &["EnableTaxi", "QuestgiverHello"],
            ),
            (FLIGHTMASTER, Some(true), false, &["TaxiQueryNodes"]),
            (FLIGHTMASTER | GOSSIP, None, false, &["GossipHello"]),
        ] {
            let (mut world, _) = right_click_world();
            let (tx, rx) = crossbeam_channel::unbounded::<ClientCommand>();
            world.insert_resource(NetCommands(tx));
            let fm = world
                .spawn((
                    Guid(FM),
                    store(&[
                        (F_HEALTH, 100),
                        (F_MAXHEALTH, 100),
                        (benilla_protocol::field::FIELD_UNIT_NPC_FLAGS, flags),
                    ]),
                ))
                .id();
            if let Some(known) = known {
                world
                    .entity_mut(fm)
                    .insert(crate::frames::taxi::FlightMasterStatus { known });
            }
            if quest {
                world
                    .resource_mut::<crate::frames::quest::QuestStatuses>()
                    .set_status(FM, benilla_protocol::messages::dialog_status::AVAILABLE);
            }
            world
                .run_system_once_with(talk_step, (fm, FM, false))
                .unwrap();
            let sent: Vec<String> = rx
                .try_iter()
                .map(|c| format!("{c:?}").split(' ').next().unwrap().to_owned())
                .collect();
            assert_eq!(sent, want, "flags {flags:#x} known {known:?} quest {quest}");
        }
    }

    /// A right-click begun on a plate acts on the plate's unit: [`act_on_right_click`] reads the
    /// [`PressPick`], and a plate leaves no body under the cursor for a live hover to find.
    #[test]
    fn a_right_click_begun_on_a_plate_acts_on_the_plates_unit() {
        let (mut world, boar) = right_click_world();
        // The press latch as `latch_press_pick` writes it: the plate's unit, distance 0.0
        // (topmost UI), classified Attack.
        *world.resource_mut::<PressPick>() = PressPick {
            hovered: Hovered {
                target: Some(boar),
                guid: Some(BOAR),
                distance: 0.0,
                ..Hovered::default()
            },
            cursor: WorldCursor {
                kind: cursor_mode::CursorKind::Attack,
                unable: false,
            },
            ..PressPick::default()
        };
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.run_system_once(act_on_right_click).unwrap();
        assert_eq!(
            world.resource::<Selection>().guid,
            Some(BOAR),
            "the release must act on the unit whose plate the press was over"
        );
    }

    const VEHICLE: u64 = 0xF150_0000_6E00_0001;
    /// A ship's guid, no vehicle transport (`0x74b8b0`).
    const SHIP: u64 = 0x1FC0_0000_0000_0001;
    const SEAT_OPEN: u32 = crate::units::vehicle::SEAT_FLAG_CAN_INTERACT;

    /// What the unit under test offers.
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Target {
        Vendor,
        Corpse,
        Hostile,
    }

    /// What we stand or sit on.
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Ride {
        Foot,
        Ship,
        /// Seat 0 of a held vehicle whose seat row has these flags.
        Seat(u32),
        /// A vehicle transport the object manager does not hold.
        Unheld,
        /// A held transport unit with no vehicle.
        NoVehicle,
        /// A seat the vehicle has no record for.
        NoRecord,
    }

    /// The vendor's world, the vendor turned into `target`, our body riding as `ride`.
    fn seat_world(
        target: Target,
        ride: Ride,
    ) -> (World, Entity, crossbeam_channel::Receiver<ClientCommand>) {
        use benilla_protocol::field::{
            FIELD_OBJECT_TYPE, FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_FLAGS,
        };
        let (mut world, unit, rx) = walking_world(Vec3::new(2.5, 0.0, 0.0), false);
        let me = me_of(&mut world);
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(ME, me);
        match target {
            Target::Vendor => {}
            Target::Corpse => {
                world.entity_mut(unit).insert(store(&[
                    (F_HEALTH, 0),
                    (F_MAXHEALTH, 100),
                    (FIELD_UNIT_DYNAMIC_FLAGS, 0x1),
                ]));
            }
            Target::Hostile => {
                world.entity_mut(me).insert(store(&[
                    (F_HEALTH, 100),
                    (F_MAXHEALTH, 100),
                    (FIELD_UNIT_FLAGS, 0x8),
                ]));
                world
                    .entity_mut(unit)
                    .insert(store(&[(F_HEALTH, 100), (F_MAXHEALTH, 100)]));
            }
        }
        let (transport_guid, seat) = match ride {
            Ride::Foot => return (world, unit, rx),
            Ride::Ship => (SHIP, -1),
            Ride::NoRecord => (VEHICLE, 1),
            _ => (VEHICLE, 0),
        };
        world
            .entity_mut(me)
            .insert(crate::game_world::transport::TransportRider {
                transport_guid,
                local_pos: [0.0; 3],
                local_orientation: 0.0,
                seat,
            });
        let flags = match ride {
            Ride::Seat(flags) => flags,
            _ => 0,
        };
        let mut catalog = benilla_formats::VehicleCatalog::default();
        catalog.vehicles.insert(
            7,
            benilla_formats::VehicleRec {
                seat_ids: [11, 0, 0, 0, 0, 0, 0, 0],
                ..Default::default()
            },
        );
        catalog.seats.insert(
            11,
            benilla_formats::VehicleSeatRec {
                id: 11,
                flags,
                ..Default::default()
            },
        );
        world.insert_resource(crate::units::vehicle::VehicleTables::of_catalog(catalog));
        if ride != Ride::Unheld && ride != Ride::Ship {
            let vehicle = world
                .spawn((Guid(VEHICLE), store(&[(FIELD_OBJECT_TYPE, 0x9)])))
                .id();
            if ride != Ride::NoVehicle {
                world
                    .entity_mut(vehicle)
                    .insert(crate::units::vehicle::Vehicle {
                        id: 7,
                        raw_facing: 0.0,
                    });
            }
            world
                .resource_mut::<benilla_session::net::GuidIndex>()
                .0
                .insert(VEHICLE, vehicle);
        }
        (world, unit, rx)
    }

    fn me_of(world: &mut World) -> Entity {
        world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(world)
            .unwrap()
    }

    /// The press pick over `unit`, classified as the hover would be.
    fn press_over(world: &mut World, unit: Entity) -> PressPick {
        world.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        let guid = world.get::<Guid>(unit).unwrap().0;
        world
            .run_system_once(move |inputs: cursor_mode::CursorInputs| {
                plate_pick(&inputs, unit, guid)
            })
            .unwrap()
    }

    /// Right-click `unit` and return the legs that ran, and whether the press was an attack's.
    fn right_click_over(
        world: &mut World,
        unit: Entity,
        rx: &crossbeam_channel::Receiver<ClientCommand>,
    ) -> (PressPick, Vec<&'static str>) {
        let pick = press_over(world, unit);
        *world.resource_mut::<PressPick>() = pick;
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.run_system_once(act_on_right_click).unwrap();
        let legs = rx
            .try_iter()
            .filter_map(|c| match c {
                ClientCommand::ListInventory { .. } => Some("vendor"),
                ClientCommand::Loot { .. } => Some("loot"),
                ClientCommand::AttackSwing { .. } => Some("attack"),
                ClientCommand::PetAction {
                    packed: 0x0700_0002,
                    target_guid: VENDOR,
                    ..
                } => Some("order"),
                _ => None,
            })
            .collect();
        (pick, legs)
    }

    /// The GameObject cursor's use check (`0x7112a0`) takes the creator's reaction (`0x70edd0`):
    /// a chest of our faction a hostile creature made leaves the pointer plain.
    #[test]
    fn the_cursor_takes_a_gameobjects_creators_reaction() {
        use benilla_protocol::field::{
            FIELD_GAMEOBJECT_BYTES_1, FIELD_GAMEOBJECT_CREATED_BY, FIELD_GAMEOBJECT_FACTION,
            FIELD_OBJECT_TYPE, FIELD_UNIT_FACTIONTEMPLATE,
        };
        const CHEST: u64 = 0xF110_0000_0000_0001;
        const CREATOR: u64 = 30;
        for (creator_template, plain) in [(Some(2), true), (Some(1), false), (None, false)] {
            let (mut world, _, _rx) = seat_world(Target::Vendor, Ride::Foot);
            world.insert_resource(crate::spell::targeting::corpse_fixture::factions());
            let me = me_of(&mut world);
            world
                .entity_mut(me)
                .insert(store(&[(FIELD_UNIT_FACTIONTEMPLATE, 1), (F_HEALTH, 100)]));
            let chest = world
                .spawn((
                    Guid(CHEST),
                    Transform::default(),
                    store(&[
                        (FIELD_GAMEOBJECT_BYTES_1, 3 << 8),
                        (FIELD_GAMEOBJECT_FACTION, 1),
                        (FIELD_GAMEOBJECT_CREATED_BY, CREATOR as u32),
                    ]),
                ))
                .id();
            if let Some(template) = creator_template {
                let fields = [
                    (FIELD_OBJECT_TYPE, 0x9),
                    (FIELD_UNIT_FACTIONTEMPLATE, template),
                ];
                let creator = world.spawn(store(&fields)).id();
                let mut index = world.resource_mut::<benilla_session::net::GuidIndex>();
                index.0.insert(CREATOR, creator);
            }
            world.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
            let cursor = world
                .run_system_once(move |inputs: cursor_mode::CursorInputs| {
                    let object = HoveredObject {
                        target: Some(chest),
                        guid: Some(CHEST),
                        distance: 1.0,
                    };
                    cursor_mode::classify(&inputs, &Hovered::default(), &object).0
                })
                .unwrap();
            assert_eq!(
                cursor.kind == cursor_mode::CursorKind::Point,
                plain,
                "{creator_template:?}: {:?}",
                cursor.kind
            );
        }
    }

    /// `0x6d7aa0` in the unit cursor (`0x4f7a50`) and right click (`0x731260`): a seat without
    /// `0x80000000` keeps the pointer plain and runs the attack leg alone; every other answer of
    /// the test, off a vehicle transport or not, leaves both as on foot.
    #[test]
    fn only_a_flagged_seat_interacts_with_units() {
        use cursor_mode::CursorKind::{Attack, Pickup, Point};
        for (ride, open) in [
            (Ride::Foot, true),
            (Ride::Ship, true),
            (Ride::Unheld, true),
            (Ride::Seat(SEAT_OPEN), true),
            (Ride::Seat(!SEAT_OPEN), false),
            (Ride::NoVehicle, false),
            (Ride::NoRecord, false),
        ] {
            for (target, cursor, leg) in [
                (Target::Vendor, Pickup, "vendor"),
                (Target::Corpse, Pickup, "loot"),
                (Target::Hostile, Attack, "attack"),
            ] {
                let (mut world, unit, rx) = seat_world(target, ride);
                let (pick, legs) = right_click_over(&mut world, unit, &rx);
                assert_eq!(
                    pick.cursor.kind,
                    if open { cursor } else { Point },
                    "{ride:?} {target:?}"
                );
                let ran = open || target == Target::Hostile;
                assert_eq!(
                    legs,
                    if ran { vec![leg] } else { vec![] },
                    "{ride:?} {target:?}"
                );
                // The setter's attack check is the player's, whatever the cursor shows.
                assert_eq!(
                    pick.attack(),
                    target == Target::Hostile,
                    "{ride:?} {target:?}"
                );
            }
        }
    }

    /// Far sight's bit with `PLAYER_FARSIGHT` on `viewed`, `VEHICLE` carrying `flags` and ours by
    /// `UNIT_FIELD_CHARMEDBY`; `pvp` is `UNIT_FLAG_PVP_ATTACKABLE` on us and on it, which the wolf
    /// needs to be attackable.
    fn engage_view(world: &mut World, viewed: u64, flags: u32, pvp: bool) {
        let pvp = if pvp { 0x8 } else { 0 };
        use benilla_protocol::field::{
            FIELD_OBJECT_TYPE, FIELD_PLAYER_FARSIGHT, FIELD_UNIT_CHARMEDBY, FIELD_UNIT_FLAGS,
        };
        let me = me_of(world);
        world.entity_mut(me).insert(store(&[
            (F_HEALTH, 100),
            (F_MAXHEALTH, 100),
            (FIELD_UNIT_FLAGS, pvp),
            (FIELD_PLAYER_FARSIGHT, viewed as u32),
            (FIELD_PLAYER_FARSIGHT + 1, (viewed >> 32) as u32),
        ]));
        let unit = store(&[
            (FIELD_OBJECT_TYPE, 0x9),
            (F_HEALTH, 100),
            (F_MAXHEALTH, 100),
            (FIELD_UNIT_FLAGS, flags | pvp),
            (FIELD_UNIT_CHARMEDBY, ME as u32),
        ]);
        let existing = world
            .resource::<benilla_session::net::GuidIndex>()
            .0
            .get(&viewed)
            .copied();
        match existing {
            Some(e) => {
                world.entity_mut(e).insert(unit);
            }
            None => {
                let e = world.spawn((Guid(viewed), unit)).id();
                world
                    .resource_mut::<benilla_session::net::GuidIndex>()
                    .0
                    .insert(viewed, e);
            }
        }
        world.insert_resource(crate::spell::auto_combat::CombatModeFlags(
            crate::spell::auto_combat::MODE_FAR_SIGHT,
        ));
        world.init_resource::<crate::frames::pet::PetBar>();
        world.init_resource::<crate::spell::SpellModifiers>();
        world.init_resource::<benilla_world::camera_step::WorldViewRect>();
        world.init_resource::<crate::units::names::NameCache>();
        world.init_resource::<scan::TabHistory>();
        world
            .resource_mut::<crate::frames::pet::PetBar>()
            .spells
            .pet_guid = viewed;
    }

    fn greetings(world: &World) -> usize {
        world
            .resource::<Messages<crate::sound::NpcGreetingRequest>>()
            .len()
    }

    /// The driver views its own transport, so its seat decides; a possessed vehicle that can
    /// attack lends a refused cursor its sword, never grayed (`0x4f7ab1`-`0x4f7aeb`), and is
    /// ordered on past our own swing (`0x73159d`-`0x7315d4`).
    #[test]
    fn a_refused_cursor_takes_the_possessed_units_sword() {
        for (flags, sword) in [(crate::target::UNIT_FLAG_POSSESSED, true), (0, false)] {
            for target in [Target::Vendor, Target::Corpse, Target::Hostile] {
                let (mut world, unit, rx) = seat_world(target, Ride::Seat(0));
                engage_view(&mut world, VEHICLE, flags, target == Target::Hostile);
                let (pick, legs) = right_click_over(&mut world, unit, &rx);
                let attacks = target == Target::Hostile;
                let expected: &[&str] = match (attacks, sword) {
                    (true, true) => &["attack", "order"],
                    (true, false) => &["attack"],
                    _ => &[],
                };
                assert_eq!(
                    pick.cursor,
                    WorldCursor {
                        kind: if sword && attacks {
                            cursor_mode::CursorKind::Attack
                        } else {
                            cursor_mode::CursorKind::Point
                        },
                        unable: false,
                    },
                    "{flags:#x} {target:?}"
                );
                assert_eq!(legs, expected, "{flags:#x} {target:?}");
            }
        }
    }

    /// With the bit set and `PLAYER_FARSIGHT` off our transport, even on foot, the click runs no
    /// leg of our own (`0x7312d7` -> `0x73159d`), only the possessed unit's order.
    #[test]
    fn a_view_elsewhere_runs_no_leg_of_our_own() {
        const EYE: u64 = 0xF130_0000_0000_0E7E;
        for ride in [Ride::Foot, Ride::Seat(SEAT_OPEN)] {
            for target in [Target::Vendor, Target::Corpse, Target::Hostile] {
                for flags in [0, crate::target::UNIT_FLAG_POSSESSED] {
                    let (mut world, unit, rx) = seat_world(target, ride);
                    engage_view(&mut world, EYE, flags, target == Target::Hostile);
                    let (pick, legs) = right_click_over(&mut world, unit, &rx);
                    let orders = flags != 0 && target == Target::Hostile;
                    let kind = if orders {
                        cursor_mode::CursorKind::Attack
                    } else {
                        cursor_mode::CursorKind::Point
                    };
                    let what = format!("{ride:?} {target:?} {flags:#x}");
                    assert_eq!(pick.cursor.kind, kind, "{what}");
                    assert_eq!(legs, vec!["order"; usize::from(orders)], "{what}");
                    assert_eq!(greetings(&world), 0, "{what}");
                }
            }
        }
    }

    /// A unit neither talked to nor attacked gives its greeting (`0x7315eb`), not from a seat that
    /// refuses (`0x7315e3`), and leaves our form alone.
    #[test]
    fn a_unit_with_no_leg_greets() {
        for (ride, npc_flags, greets) in [
            (Ride::Foot, 0, 1),
            (Ride::Seat(SEAT_OPEN), 0, 1),
            (Ride::Seat(0), 0, 0),
            (Ride::Foot, 0x80, 0),
        ] {
            let (mut world, unit, rx) = seat_world(Target::Vendor, ride);
            world.entity_mut(unit).insert(store(&[
                (F_HEALTH, 100),
                (F_MAXHEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_NPC_FLAGS, npc_flags),
            ]));
            let (_, legs) = right_click_over(&mut world, unit, &rx);
            assert_eq!(greetings(&world), greets, "{ride:?} {npc_flags:#x}");
            assert_eq!(legs.is_empty(), npc_flags == 0, "{ride:?} {legs:?}");
        }
    }

    /// The click's interact check leaves the form out (`0x7314d0`, the cursor's is `0x4f7b14`): a
    /// unit under the sword only for our form is talked to.
    #[test]
    fn a_unit_we_can_interact_with_is_talked_to_under_the_sword() {
        let (mut world, unit, rx) = seat_world(Target::Vendor, Ride::Foot);
        let mut pick = press_over(&mut world, unit);
        pick.attack_fork = cursor_mode::AttackFork(true, None);
        *world.resource_mut::<PressPick>() = pick;
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.run_system_once(act_on_right_click).unwrap();
        let sent: Vec<_> = rx.try_iter().collect();
        assert!(sent
            .iter()
            .any(|c| matches!(c, ClientCommand::ListInventory { .. })));
        assert!(!sent
            .iter()
            .any(|c| matches!(c, ClientCommand::AttackSwing { .. })));
    }

    /// Templates 1 and 2, each the other's enemy.
    fn hostile_factions() -> crate::target::Factions {
        use benilla_formats::{FactionCatalog, FactionTemplate};
        let template = |faction, group_mask, enemy_group_mask| FactionTemplate {
            faction,
            group_mask,
            friend_group_mask: group_mask,
            enemy_group_mask,
            enemies: [0; 4],
            friends: [0; 4],
        };
        crate::target::Factions::from_catalog(FactionCatalog::from_rows(
            [(1, template(1, 2, 4)), (2, template(2, 4, 2))].into(),
            Default::default(),
        ))
    }

    /// The dispatcher's attack arm is taken on the fork, not the sword: a ghost over a hostile NPC
    /// sees the pointer, and its right-click is refused silently inside the arm, with no swing and
    /// no service packet; a live player on the same fork swings.
    #[test]
    fn a_ghost_takes_the_attack_arm_and_is_refused_silently() {
        const F_PLAYER_FLAGS: u16 = benilla_protocol::field::FIELD_PLAYER_FLAGS;
        const F_NPC_FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_NPC_FLAGS;
        const F_FACTION: u16 = benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE;
        for (label, own, swings) in [
            (
                "ghost",
                &[
                    (F_HEALTH, 1),
                    (F_MAXHEALTH, 100),
                    (F_PLAYER_FLAGS, 0x10),
                    (F_FACTION, 1),
                ][..],
                false,
            ),
            (
                "live",
                &[(F_HEALTH, 100), (F_MAXHEALTH, 100), (F_FACTION, 1)][..],
                true,
            ),
        ] {
            let (tx, rx) = crossbeam_channel::unbounded::<ClientCommand>();
            let (mut world, _boar) = right_click_world();
            world.insert_resource(NetCommands(tx));
            let me = world
                .query_filtered::<Entity, With<SelfPlayer>>()
                .single(&world)
                .unwrap();
            world.entity_mut(me).insert(store(own));
            world.insert_resource(hostile_factions());
            // A hostile gossip NPC: its service bit must never be read on the attack arm.
            let npc = world
                .spawn((
                    Guid(BOAR + 1),
                    store(&[
                        (F_HEALTH, 100),
                        (F_MAXHEALTH, 100),
                        (F_NPC_FLAGS, 0x1),
                        (F_FACTION, 2),
                    ]),
                ))
                .id();
            *world.resource_mut::<PressPick>() = PressPick {
                hovered: Hovered {
                    target: Some(npc),
                    guid: Some(BOAR + 1),
                    distance: 3.0,
                    ..Hovered::default()
                },
                attack_fork: cursor_mode::AttackFork(true, None),
                ..PressPick::default()
            };
            world
                .resource_mut::<Messages<WorldRightClick>>()
                .write(WorldRightClick);
            world.run_system_once(act_on_right_click).unwrap();
            let sent: Vec<_> = rx.try_iter().collect();
            assert!(
                matches!(sent.first(), Some(ClientCommand::SetSelection { guid }) if *guid == BOAR + 1),
                "{label}: the select stands: {sent:?}"
            );
            assert!(
                !sent
                    .iter()
                    .any(|c| matches!(c, ClientCommand::GossipHello { .. })),
                "{label}: the attack arm never reaches the service leg: {sent:?}"
            );
            assert_eq!(
                sent.iter()
                    .any(|c| matches!(c, ClientCommand::AttackSwing { .. })),
                swings,
                "{label}: {sent:?}"
            );
            assert!(
                crate::frames::action::take_lines_in_turn().is_empty(),
                "{label}: the arm says nothing"
            );
        }
    }

    /// The click's attack leg on a wolf out of melee, by us with `own`, airborne when `flying`: the
    /// lines raised, whether the swing went out and the walk started, and the greetings.
    fn refused_click(own: &[(u16, u32)], flying: bool) -> (Vec<&'static str>, bool, bool, usize) {
        let (mut world, _vendor, rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), true);
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .unwrap();
        world.entity_mut(me).insert(store(own));
        if flying {
            mount_me(&mut world, crate::units::creature_anim::move_flags::FLYING);
        }
        let wolf = world
            .spawn((
                Guid(WOLF),
                store(&[(F_HEALTH, 100), (F_MAXHEALTH, 100)]),
                Transform::from_xyz(0.0, 0.0, -12.0),
            ))
            .id();
        *world.resource_mut::<PressPick>() = PressPick {
            hovered: Hovered {
                target: Some(wolf),
                guid: Some(WOLF),
                distance: 12.0,
                ..Hovered::default()
            },
            attack_fork: cursor_mode::AttackFork(true, None),
            ..PressPick::default()
        };
        crate::frames::action::take_lines_in_turn();
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.run_system_once(act_on_right_click).unwrap();
        let lines = crate::frames::action::take_lines_in_turn();
        (
            lines.iter().map(|e| e.key).collect(),
            rx.try_iter()
                .any(|c| matches!(c, ClientCommand::AttackSwing { .. })),
            world.resource::<crate::player::Approach>().active(),
            greetings(&world),
        )
    }

    /// The validator's actor refusals speak on the click (`0x73151c`), with no swing and no walk,
    /// and the unit still greets (`0x7315e3`).
    #[test]
    fn a_right_click_attack_the_validator_refuses_says_why() {
        use benilla_protocol::field::FIELD_UNIT_FLAGS;
        let alive = [(F_HEALTH, 100), (F_MAXHEALTH, 100)];
        assert_eq!(refused_click(&alive, false), (vec![], true, true, 0));
        for (flag, key) in [
            (0x0004_0000, "ERR_ATTACK_STUNNED"),
            (0x0002_0000, "ERR_ATTACK_PACIFIED"),
            (0x0080_0000, "ERR_ATTACK_FLEEING"),
            (0x0040_0000, "ERR_ATTACK_CONFUSED"),
        ] {
            let own = [alive[0], alive[1], (FIELD_UNIT_FLAGS, flag)];
            assert_eq!(
                refused_click(&own, false),
                (vec![key], false, false, 1),
                "{key}"
            );
        }
    }

    /// A charmed player's world click is the sky's (`0x4f78b8`), so the charm line comes from the
    /// unit's dispatcher run alone.
    #[test]
    fn an_interaction_attack_while_charmed_says_why() {
        use benilla_protocol::field::{FIELD_UNIT_CHARMEDBY, FIELD_UNIT_FLAGS};
        let (mut world, wolf, rx) = wolf_world();
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .unwrap();
        world.entity_mut(me).insert(store(&[
            (F_HEALTH, 100),
            (F_MAXHEALTH, 100),
            (FIELD_UNIT_FLAGS, 0x8),
            (FIELD_UNIT_CHARMEDBY, 0x77),
        ]));
        crate::frames::action::take_lines_in_turn();
        interact_with(&mut world, wolf);
        let lines = crate::frames::action::take_lines_in_turn();
        let keys: Vec<_> = lines.iter().map(|e| e.key).collect();
        assert_eq!(keys, ["ERR_ATTACK_CHARMED"]);
        let sent: Vec<ClientCommand> = rx.try_iter().collect();
        assert!(sent.is_empty(), "{sent:?}");
        assert!(!world.resource::<crate::player::Approach>().active());
        assert_eq!(greetings(&world), 1);
    }

    /// The gate ahead of the validator says nothing (`0x731501`), stunned on top of it too; a dead
    /// player never reaches the leg (`0x7312a0`), so no greeting either.
    #[test]
    fn a_right_click_attack_refused_for_death_or_a_mount_is_silent() {
        use benilla_protocol::field::{
            FIELD_PLAYER_FLAGS, FIELD_UNIT_FLAGS, FIELD_UNIT_MOUNTDISPLAYID,
        };
        const STUNNED: (u16, u32) = (FIELD_UNIT_FLAGS, 0x0004_0000);
        const GHOST: (u16, u32) = (FIELD_PLAYER_FLAGS, 0x10);
        const MOUNT: (u16, u32) = (FIELD_UNIT_MOUNTDISPLAYID, 14_337);
        for (what, health, extra, flying, greets) in [
            ("dead", 0, &[STUNNED][..], false, 0),
            ("ghost", 1, &[GHOST][..], false, 1),
            ("stunned ghost", 1, &[GHOST, STUNNED][..], false, 1),
            ("mounted", 100, &[MOUNT][..], true, 1),
            ("stunned rider", 100, &[MOUNT, STUNNED][..], true, 1),
        ] {
            let mut own = vec![(F_HEALTH, health), (F_MAXHEALTH, 100)];
            own.extend_from_slice(extra);
            assert_eq!(
                refused_click(&own, flying),
                (vec![], false, false, greets),
                "{what}"
            );
        }
    }

    /// A meeting stone's use runs inside the click (`0x712270`): its refusal shows and sends
    /// nothing, and a pass sends the shared use.
    #[test]
    fn a_right_click_on_a_meeting_stone_runs_its_use_in_the_click() {
        use benilla_protocol::field::FIELD_UNIT_LEVEL;
        const STONE: u64 = 0xF110_0000_2700_5701;
        const MATE: u64 = 0xa11e;
        for grouped in [false, true] {
            let (tx, rx) = crossbeam_channel::unbounded::<ClientCommand>();
            let (mut world, boar) = right_click_world();
            world.insert_resource(NetCommands(tx));
            let me = world
                .query_filtered::<Entity, With<SelfPlayer>>()
                .single(&world)
                .unwrap();
            world.entity_mut(me).insert(store(&[
                (F_HEALTH, 100),
                (F_MAXHEALTH, 100),
                (FIELD_UNIT_LEVEL, 40),
            ]));
            world
                .entity_mut(boar)
                .insert((Guid(MATE), store(&[(FIELD_UNIT_LEVEL, 40)])));
            *world.resource_mut::<Selection>() = Selection {
                target: Some(boar),
                guid: Some(MATE),
                ..Selection::default()
            };
            let entry = benilla_protocol::guid::entry(STONE).unwrap();
            let mut data = [0; 24];
            (data[0], data[1]) = (15, 60);
            world
                .resource_mut::<crate::game_world::go_templates::GameObjectTemplates>()
                .insert(entry, 23, 0, "Meeting Stone".into(), &data);
            if grouped {
                world.insert_resource(crate::frames::party::GroupState {
                    in_group: true,
                    members: vec![benilla_protocol::messages::GroupMemberEntry {
                        name: "Mate".into(),
                        guid: MATE,
                        status: 1,
                        flags: 0,
                        roles: 0,
                    }],
                    ..Default::default()
                });
            }
            let stone = world
                .spawn((Guid(STONE), store(&[(GO_TYPE_FIELD, 23 << 8)])))
                .id();
            *world.resource_mut::<PressPick>() = PressPick {
                object: HoveredObject {
                    target: Some(stone),
                    guid: Some(STONE),
                    distance: 5.0,
                },
                cursor: WorldCursor {
                    kind: cursor_mode::CursorKind::Interact,
                    unable: false,
                },
                ..PressPick::default()
            };
            world
                .resource_mut::<Messages<WorldRightClick>>()
                .write(WorldRightClick);
            world.run_system_once(act_on_right_click).unwrap();

            let lines: Vec<&str> = crate::frames::action::take_lines_in_turn()
                .iter()
                .map(|e| e.key)
                .collect();
            let used = rx
                .try_iter()
                .any(|c| matches!(c, ClientCommand::GameObjUse { guid } if guid == STONE));
            assert_eq!(used, grouped, "{lines:?}");
            let refusal: &[&str] = if grouped {
                &[]
            } else {
                &["ERR_MEETING_STONE_NEED_PARTY"]
            };
            assert_eq!(lines, refusal);
        }
    }

    /// An arrival's refusal shows inside the arrival's step, before any later system.
    #[test]
    fn an_arrivals_refusal_shows_inside_its_step() {
        let mut rig = crate::frames::lua_api::calls::raise_step_tests::RaiseRig::new(
            &["UI_ERROR_MESSAGE"],
            "(...)",
        );
        rig.lua("ERR_USE_TOO_FAR = 'too far'");
        let world = rig.world();
        spawn_chest(world, Vec3::new(0.0, 0.0, -50.0));
        let mut approach = world.resource_mut::<crate::player::Approach>();
        approach.enabled = false;
        approach.arrived = Some((crate::player::ApproachVerb::Use, CHEST));
        assert_eq!(rig.frame(act_on_arrival), ["UI_ERROR_MESSAGE too far 1"]);
    }

    #[test]
    fn a_right_click_on_a_gameobject_leaves_the_selection_untouched() {
        const STONE: u64 = 0x5703;
        let (mut world, _boar) = right_click_world();
        let stone = world
            .spawn((Guid(STONE), store(&[(GO_TYPE_FIELD, 23 << 8)])))
            .id();
        *world.resource_mut::<PressPick>() = PressPick {
            object: HoveredObject {
                target: Some(stone),
                guid: Some(STONE),
                distance: 5.0,
            },
            cursor: WorldCursor {
                kind: cursor_mode::CursorKind::Interact,
                unable: false,
            },
            ..PressPick::default()
        };
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.clear_trackers();
        world.run_system_once(act_on_right_click).unwrap();
        assert!(!world.is_resource_changed::<Selection>());
    }

    const VENDOR: u64 = 0x7E0D;

    /// Our body alive at the origin, Click to Move set as `walk`, and a vendor at `at`.
    fn walking_world(
        at: Vec3,
        walk: bool,
    ) -> (World, Entity, crossbeam_channel::Receiver<ClientCommand>) {
        const F_NPC_FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_NPC_FLAGS;
        let (tx, rx) = crossbeam_channel::unbounded::<ClientCommand>();
        let (mut world, _boar) = right_click_world();
        world.insert_resource(NetCommands(tx));
        world.resource_mut::<crate::player::Approach>().enabled = walk;
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .unwrap();
        world.entity_mut(me).insert((
            store(&[(F_HEALTH, 100), (F_MAXHEALTH, 100)]),
            Transform::default(),
        ));
        let vendor = world
            .spawn((
                Guid(VENDOR),
                store(&[(F_HEALTH, 100), (F_MAXHEALTH, 100), (F_NPC_FLAGS, 0x80)]),
                Transform::from_translation(at),
                benilla_session::net::NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
            ))
            .id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(VENDOR, vendor);
        (world, vendor, rx)
    }

    fn click_vendor(world: &mut World, vendor: Entity) {
        *world.resource_mut::<PressPick>() = PressPick {
            hovered: Hovered {
                target: Some(vendor),
                guid: Some(VENDOR),
                distance: 14.0,
                ..Hovered::default()
            },
            cursor: WorldCursor {
                kind: cursor_mode::CursorKind::Buy,
                unable: true,
            },
            ..PressPick::default()
        };
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.run_system_once(act_on_right_click).unwrap();
    }

    /// A vendor click in reach, the cursor lit.
    fn click_vendor_in_reach(world: &mut World, vendor: Entity) {
        *world.resource_mut::<PressPick>() = PressPick {
            hovered: Hovered {
                target: Some(vendor),
                guid: Some(VENDOR),
                distance: 2.0,
                ..Hovered::default()
            },
            cursor: WorldCursor {
                kind: cursor_mode::CursorKind::Buy,
                unable: false,
            },
            ..PressPick::default()
        };
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.run_system_once(act_on_right_click).unwrap();
    }

    fn lines() -> Vec<&'static str> {
        crate::frames::action::take_lines_in_turn()
            .iter()
            .map(|e| e.key)
            .collect()
    }

    /// Out of reach, the auto-interact test walks with no line; with the option off the click
    /// shows the range line. Neither asks for the list.
    #[test]
    fn a_far_vendor_click_walks_or_says_it_is_too_far() {
        for walk in [true, false] {
            let (mut world, vendor, rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), walk);
            click_vendor(&mut world, vendor);
            assert_eq!(
                world.resource::<crate::player::Approach>().active(),
                walk,
                "AutoInteract {walk}"
            );
            let expected: &[&str] = if walk {
                &[]
            } else {
                &["ERR_TOO_FAR_TO_INTERACT"]
            };
            assert_eq!(lines(), expected, "AutoInteract {walk}");
            let sent: Vec<ClientCommand> = rx.try_iter().collect();
            assert!(
                !sent
                    .iter()
                    .any(|c| matches!(c, ClientCommand::ListInventory { .. })),
                "no list before the walk ends: {sent:?}"
            );
        }
    }

    /// The range test reads the distance, not the cursor: a quest giver with nothing for us has
    /// no service cursor to gray, and is walked to or refused all the same.
    #[test]
    fn a_far_quest_giver_with_no_cursor_is_still_out_of_reach() {
        for walk in [true, false] {
            let (mut world, vendor, rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), walk);
            world.entity_mut(vendor).insert(store(&[
                (F_HEALTH, 100),
                (F_MAXHEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_NPC_FLAGS, 0x2),
            ]));
            interact_with(&mut world, vendor);
            assert_eq!(
                world.resource::<crate::player::Approach>().active(),
                walk,
                "AutoInteract {walk}"
            );
            assert_eq!(lines().len(), usize::from(!walk), "AutoInteract {walk}");
            assert_eq!(rx.try_iter().count(), 0);
        }
    }

    /// A walk the leash refuses says its own line, with no range line beside it (`0x6ddcb1`).
    #[test]
    fn a_refused_walk_to_a_vendor_shows_no_range_line() {
        let (mut world, vendor, _rx) = walking_world(Vec3::new(5000.0, 0.0, 0.0), true);
        interact_with(&mut world, vendor);
        assert!(!world.resource::<crate::player::Approach>().active());
        assert_eq!(lines(), ["ERR_AUTOFOLLOW_TOO_FAR"]);
    }

    /// The walk's end runs the dispatcher with no walk (`0x71b387`): still out of reach, it shows
    /// the line and sends nothing.
    #[test]
    fn an_arrival_still_out_of_reach_says_it_is_too_far() {
        let (mut world, _vendor, rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), true);
        world.resource_mut::<crate::player::Approach>().arrived =
            Some((crate::player::ApproachVerb::Talk, VENDOR));
        world.run_system_once(act_on_arrival).unwrap();
        assert_eq!(lines(), ["ERR_TOO_FAR_TO_INTERACT"]);
        assert_eq!(rx.try_iter().count(), 0);
        assert!(!world.resource::<crate::player::Approach>().active());
    }

    /// The reference on arrival: the ladder alone, with no select and no walk of its own.
    #[test]
    fn an_arrival_opens_the_vendor_it_walked_to() {
        let (mut world, _vendor, rx) = walking_world(Vec3::new(2.5, 0.0, 0.0), true);
        world.resource_mut::<crate::player::Approach>().arrived =
            Some((crate::player::ApproachVerb::Talk, VENDOR));
        world.run_system_once(act_on_arrival).unwrap();
        let sent: Vec<ClientCommand> = rx.try_iter().collect();
        assert!(
            matches!(
                sent.as_slice(),
                [ClientCommand::ListInventory { guid: VENDOR }]
            ),
            "{sent:?}"
        );
        assert!(lines().is_empty());
        assert!(world
            .resource::<crate::player::Approach>()
            .arrived
            .is_none());
    }

    const CHEST: u64 = 0xC4E5;

    fn spawn_object(world: &mut World, go_type: u32, at: Vec3) -> Entity {
        let object = world
            .spawn((
                Guid(CHEST),
                store(&[(GO_TYPE_FIELD, go_type << 8)]),
                Transform::from_translation(at),
                benilla_session::net::NetEntity {
                    kind: benilla_protocol::EntityKind::GameObject,
                    display_id: None,
                    scale: 1.0,
                },
            ))
            .id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(CHEST, object);
        object
    }

    fn spawn_chest(world: &mut World, at: Vec3) -> Entity {
        spawn_object(world, 3, at)
    }

    /// The ritual's use check (`0x712080`) grays its gear: an outsider's creator, or a spell barred
    /// from combat once our swing is sent. The same object of another type stays lit.
    #[test]
    fn a_rituals_gear_is_grayed_through_the_classifier() {
        const F_CREATED_BY: u16 = benilla_protocol::field::FIELD_GAMEOBJECT_CREATED_BY;
        const OUTSIDER: u64 = 0x77;
        const ENTRY: u32 = 36727;
        const SPELL: u32 = 700;
        for (go_type, creator, swung, unable) in [
            (18, OUTSIDER, false, true),
            (10, OUTSIDER, false, false),
            (18, 0, true, true),
            (18, 0, false, false),
            (10, 0, true, false),
        ] {
            let (mut world, _vendor, _rx) = walking_world(Vec3::ZERO, false);
            let mut spells = crate::frames::action::Spells::empty_for_tests();
            let barred = benilla_formats::SpellDisplay {
                attributes: benilla_formats::ATTR_NOT_IN_COMBAT,
                ..Default::default()
            };
            spells.catalog = benilla_formats::SpellCatalog::from_displays([(SPELL, barred)].into());
            world.insert_resource(spells);
            let mut data = [0i32; 24];
            data[1] = SPELL as i32;
            world
                .resource_mut::<crate::game_world::go_templates::GameObjectTemplates>()
                .insert(ENTRY, go_type, 0, "Portal".into(), &data);
            if swung {
                let me = world
                    .query_filtered::<Entity, With<SelfPlayer>>()
                    .single(&world)
                    .unwrap();
                world
                    .entity_mut(me)
                    .insert(crate::units::creature_anim::AttackSent);
            }
            // A guid whose entry names the template.
            let guid = 0xF110_0000_0000_0077 | u64::from(ENTRY) << 24;
            let object = world
                .spawn((
                    Guid(guid),
                    store(&[
                        (GO_TYPE_FIELD, go_type << 8),
                        (F_CREATED_BY, creator as u32),
                    ]),
                    Transform::from_xyz(2.0, 0.0, 0.0),
                ))
                .id();
            let hover = HoveredObject {
                target: Some(object),
                guid: Some(guid),
                distance: 2.0,
            };
            let cursor = world
                .run_system_once(move |inputs: cursor_mode::CursorInputs| {
                    cursor_mode::classify(&inputs, &Hovered::default(), &hover).0
                })
                .unwrap();
            assert_eq!(
                (cursor.kind, cursor.unable),
                (cursor_mode::CursorKind::Interact, unable),
                "type {go_type}, creator {creator:#x}, swung {swung}"
            );
        }
    }

    /// An object of `go_type` whose template names `cursor_name`, `distance` yards off, holding
    /// `status`.
    fn spawn_named_object(
        world: &mut World,
        go_type: u32,
        cursor_name: &str,
        status: Option<u32>,
        distance: f32,
    ) -> Entity {
        const ENTRY: u32 = 36727;
        const GUID: u64 = 0xF110_0000_0000_0077 | (ENTRY as u64) << 24;
        world
            .resource_mut::<crate::game_world::go_templates::GameObjectTemplates>()
            .insert_with_texts(
                ENTRY,
                go_type,
                0,
                "Object".into(),
                cursor_name.into(),
                String::new(),
                String::new(),
                &[0; 24],
                1.0,
                [0; 6],
            );
        if let Some(status) = status {
            world
                .resource_mut::<crate::frames::quest::QuestStatuses>()
                .set_status(GUID, status);
        }
        let object = spawn_object(world, go_type, Vec3::new(0.0, 0.0, -distance));
        world.entity_mut(object).insert(Guid(GUID));
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(GUID, object);
        object
    }

    /// The classifier reads the template's cursor name and the object's quest status.
    #[test]
    fn an_objects_name_and_quest_reach_the_classifier() {
        for (go_type, name, status, distance, stem) in [
            (10, "PVP", None, 2.0, "PVP"),
            (10, "Inspect", None, 60.0, "UnableInspect"),
            (2, "", Some(8), 2.0, "Quest"),
            (2, "", Some(8), 60.0, "UnableQuest"),
            (2, "", None, 2.0, "Interact"),
        ] {
            let (mut world, _vendor, _rx) = walking_world(Vec3::ZERO, false);
            let object = spawn_named_object(&mut world, go_type, name, status, distance);
            let hover = HoveredObject {
                target: Some(object),
                guid: world.get::<Guid>(object).map(|g| g.0),
                distance,
            };
            let cursor = world
                .run_system_once(move |inputs: cursor_mode::CursorInputs| {
                    cursor_mode::classify(&inputs, &Hovered::default(), &hover).0
                })
                .unwrap();
            assert_eq!(cursor.stem(), stem, "type {go_type} {name:?} {status:?}");
        }
    }

    /// The click asks the highlight check (`0x71114e`), not the cursor: an object named Point is
    /// used, and one that fails the check is not.
    #[test]
    fn an_object_with_the_point_cursor_is_still_used() {
        for (flags, used) in [(0, true), (0x10, false)] {
            let (mut world, _vendor, rx) = walking_world(Vec3::ZERO, false);
            let object = spawn_named_object(&mut world, 10, "Point", None, 2.0);
            world.entity_mut(object).insert(store(&[
                (GO_TYPE_FIELD, 10 << 8),
                (benilla_protocol::field::FIELD_GAMEOBJECT_FLAGS, flags),
            ]));
            interact_with(&mut world, object);
            let sent: Vec<ClientCommand> = rx.try_iter().collect();
            assert_eq!(
                sent.iter()
                    .any(|c| matches!(c, ClientCommand::GameObjUse { .. })),
                used,
                "flags {flags:#x}: {sent:?}"
            );
        }
    }

    /// The use runs the ritual's check as well (`0x70f69f`): an outsider's ritual sends nothing and
    /// says nothing, near or far; one no player made is used.
    #[test]
    fn an_outsiders_ritual_is_not_used() {
        const F_CREATED_BY: u16 = benilla_protocol::field::FIELD_GAMEOBJECT_CREATED_BY;
        for (creator, distance, used) in [(0x77, 2.0, false), (0x77, 60.0, false), (0, 2.0, true)] {
            let (mut world, _vendor, rx) = walking_world(Vec3::ZERO, true);
            let object = spawn_object(&mut world, 18, Vec3::new(0.0, 0.0, -distance));
            world
                .entity_mut(object)
                .insert(store(&[(GO_TYPE_FIELD, 18 << 8), (F_CREATED_BY, creator)]));
            let errors = click_far_object(&mut world, object, distance);
            let sent: Vec<ClientCommand> = rx.try_iter().collect();
            let what = format!("creator {creator:#x} at {distance}: {sent:?}");
            let is_use = |c: &ClientCommand| matches!(c, ClientCommand::GameObjUse { guid: CHEST });
            assert_eq!(sent.iter().any(is_use), used, "{what}");
            assert!(
                used || (sent.is_empty() && errors.is_empty()),
                "{what}, {errors:?}"
            );
            assert!(!world.resource::<crate::player::Approach>().active());
        }
    }

    /// Right-click the object out of reach (the cursor grayed, as for a far object), and the red
    /// error keys the click raised.
    fn click_far_object(world: &mut World, object: Entity, distance: f32) -> Vec<&'static str> {
        *world.resource_mut::<PressPick>() = PressPick {
            object: HoveredObject {
                target: Some(object),
                guid: Some(CHEST),
                distance,
            },
            cursor: WorldCursor {
                kind: cursor_mode::CursorKind::Interact,
                unable: true,
            },
            ..PressPick::default()
        };
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.run_system_once(act_on_right_click).unwrap();
        crate::frames::action::take_lines_in_turn()
            .iter()
            .map(|e| e.key)
            .collect()
    }

    /// A crate's [`Interact`] on `entity`, asked once, the selection's change tick cleared first.
    fn interact_with(world: &mut World, entity: Entity) {
        world.clear_trackers();
        world
            .resource_mut::<Messages<Interact>>()
            .write(Interact(entity));
        world.run_system_once(act_on_interact).unwrap();
    }

    /// The vendor leg runs the dispatcher alone: no select.
    #[test]
    fn an_interaction_opens_a_vendor_in_reach_and_leaves_the_selection() {
        let (mut world, vendor, rx) = walking_world(Vec3::new(2.5, 0.0, 0.0), false);
        interact_with(&mut world, vendor);
        let sent: Vec<ClientCommand> = rx.try_iter().collect();
        assert!(
            matches!(
                sent.as_slice(),
                [ClientCommand::ListInventory { guid: VENDOR }]
            ),
            "{sent:?}"
        );
        assert_eq!(world.resource::<Selection>().guid, None);
        assert!(!world.is_resource_changed::<Selection>());
        assert!(lines().is_empty());
    }

    #[test]
    fn a_far_vendor_interaction_walks_or_says_it_is_too_far() {
        for walk in [true, false] {
            let (mut world, vendor, rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), walk);
            interact_with(&mut world, vendor);
            assert_eq!(
                world.resource::<crate::player::Approach>().active(),
                walk,
                "AutoInteract {walk}"
            );
            assert_eq!(lines().len(), usize::from(!walk), "AutoInteract {walk}");
            let sent: Vec<ClientCommand> = rx.try_iter().collect();
            assert!(sent.is_empty(), "{sent:?}");
        }
    }

    /// In reach the object is used; out of reach, with no walk, the range arm raises
    /// `ERR_USE_TOO_FAR` and sends nothing. Neither selects.
    #[test]
    fn an_interaction_uses_a_gameobject_in_reach_and_refuses_one_out_of_it() {
        for (x, used) in [(2.0, true), (30.0, false)] {
            let (mut world, _vendor, rx) = walking_world(Vec3::ZERO, false);
            let chest = spawn_chest(&mut world, Vec3::new(x, 0.0, 0.0));
            interact_with(&mut world, chest);
            let sent: Vec<ClientCommand> = rx.try_iter().collect();
            assert_eq!(
                matches!(sent.as_slice(), [ClientCommand::GameObjUse { guid: CHEST }]),
                used,
                "{x} yd: {sent:?}"
            );
            let keys: Vec<&str> = crate::frames::action::take_lines_in_turn()
                .iter()
                .map(|e| e.key)
                .collect();
            assert_eq!(
                keys,
                if used {
                    vec![]
                } else {
                    vec!["ERR_USE_TOO_FAR"]
                },
                "{x} yd"
            );
            assert!(!world.is_resource_changed::<Selection>(), "{x} yd");
        }
    }

    const WOLF: u64 = 0xF130_0000_0000_0299;

    /// Our body hostile to nobody in particular and a wolf three yards off, the attack cursor on
    /// it.
    fn wolf_world() -> (World, Entity, crossbeam_channel::Receiver<ClientCommand>) {
        const F_UNIT_FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_FLAGS;
        let (mut world, _vendor, rx) = walking_world(Vec3::ZERO, false);
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .unwrap();
        world.entity_mut(me).insert(store(&[
            (F_HEALTH, 100),
            (F_MAXHEALTH, 100),
            (F_UNIT_FLAGS, 0x8),
        ]));
        let wolf = world
            .spawn((
                Guid(WOLF),
                store(&[(F_HEALTH, 100), (F_MAXHEALTH, 100)]),
                Transform::from_xyz(3.0, 0.0, 0.0),
                benilla_session::net::NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
            ))
            .id();
        (world, wolf, rx)
    }

    /// The attack leg calls StartAttack, which selects the target before the swing, as the
    /// right-click does.
    #[test]
    fn an_interaction_attacks_an_attackable_unit_and_selects_it() {
        let (mut world, wolf, rx) = wolf_world();
        interact_with(&mut world, wolf);
        let sent: Vec<ClientCommand> = rx.try_iter().collect();
        let at = |want: fn(&ClientCommand) -> bool| sent.iter().position(want);
        let select = at(|c| matches!(c, ClientCommand::SetSelection { guid: WOLF }));
        let swing = at(|c| matches!(c, ClientCommand::AttackSwing { guid: WOLF }));
        assert!(
            select.is_some() && swing.is_some() && select < swing,
            "{sent:?}"
        );
        assert_eq!(world.resource::<Selection>().guid, Some(WOLF));
    }

    /// Mid-combat on another target the select is the click's: stop, select, then two swings, as
    /// the clear's stop flag stands through the setter rest's enter (`0x524f98`) and the click's own
    /// (`0x6e2780` returning to `0x6e27b5`).
    #[test]
    fn an_interaction_switching_targets_mid_combat_stops_selects_and_swings() {
        const OLD: u64 = 0xF130_0000_0000_0111;
        let (mut world, wolf, rx) = wolf_world();
        let old = world.spawn((Guid(OLD), store(&[(F_HEALTH, 100)]))).id();
        {
            let mut selection = world.resource_mut::<Selection>();
            selection.guid = Some(OLD);
            selection.target = Some(old);
        }
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .unwrap();
        world.entity_mut(me).insert(Engaged(OLD));
        interact_with(&mut world, wolf);
        let sent: Vec<&str> = rx
            .try_iter()
            .map(|c| match c {
                ClientCommand::AttackStop => "stop",
                ClientCommand::SetSelection { guid: WOLF } => "select",
                ClientCommand::AttackSwing { guid: WOLF } => "swing",
                _ => "other",
            })
            .collect();
        assert_eq!(sent, ["stop", "select", "swing", "swing"]);
        assert_eq!(world.resource::<Selection>().guid, Some(WOLF));
    }

    /// Beyond melee reach the walk comes first and nothing is looted yet.
    #[test]
    fn a_far_body_to_loot_is_walked_to_before_the_loot() {
        let (mut world, body, corpse, rx) = loot_world(12.0, MoveFlags::empty(), true);
        right_click_loot(&mut world, loot_hover(false, body, corpse, 12.0));
        assert!(world.resource::<crate::player::Approach>().active());
        assert!(!rx
            .try_iter()
            .any(|c| matches!(c, ClientCommand::Loot { .. })));
    }

    /// A Loot walk stops at 3.67 yd at the floor, and 5 yd for a corpse (`0x71b47f`, `0x71b49b`).
    #[test]
    fn a_loot_walk_stops_at_the_melee_reach_less_its_offset() {
        const F_DYNAMIC_FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_DYNAMIC_FLAGS;
        const F_COMBAT_REACH: u16 = benilla_protocol::field::FIELD_UNIT_COMBATREACH;
        // A unit of reach 4 against our default 1.5: 4 + 1.5 + 1.3333 = 6.8333.
        let (mut world, _vendor, _rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), true);
        let body = world
            .spawn((
                Guid(BODY),
                store(&[
                    (F_HEALTH, 0),
                    (F_MAXHEALTH, 100),
                    (F_DYNAMIC_FLAGS, 0x1),
                    (F_COMBAT_REACH, 4.0_f32.to_bits()),
                ]),
                Transform::from_xyz(0.0, 0.0, -12.0),
            ))
            .id();
        right_click_loot(
            &mut world,
            Hovered {
                target: Some(body),
                guid: Some(BODY),
                distance: 12.0,
                ..Hovered::default()
            },
        );
        let stop = world
            .resource::<crate::player::Approach>()
            .stop_distance()
            .expect("the unit walk starts");
        assert!((stop - 5.5).abs() < 1e-3, "{stop}");
        // The floor: a wolf's body of reach 1 stops at 5 less the offset.
        let (mut world, body, corpse, _rx) = loot_world(12.0, MoveFlags::empty(), true);
        right_click_loot(&mut world, loot_hover(false, body, corpse, 12.0));
        let stop = world
            .resource::<crate::player::Approach>()
            .stop_distance()
            .expect("the unit walk starts");
        assert!((stop - 3.666_67).abs() < 1e-3, "{stop}");
        // A corpse object has no unit to look up: 5.0.
        let (mut world, _vendor, _rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), true);
        let corpse = world
            .spawn((
                Guid(CORPSE),
                store(&[(benilla_protocol::field::FIELD_CORPSE_DYNAMIC_FLAGS, 0x1)]),
                Transform::from_xyz(0.0, 0.0, -12.0),
            ))
            .id();
        right_click_loot(
            &mut world,
            Hovered {
                corpse: Some(corpse),
                corpse_guid: Some(CORPSE),
                distance: 12.0,
                ..Hovered::default()
            },
        );
        let stop = world
            .resource::<crate::player::Approach>()
            .stop_distance()
            .expect("the corpse walk starts");
        assert_eq!(stop, 5.0);
    }

    /// Talk's walk stops off the NPC's own combat reach (`0x71b40a`).
    #[test]
    fn a_vendor_walk_stops_off_its_combat_reach() {
        const F_COMBAT_REACH: u16 = benilla_protocol::field::FIELD_UNIT_COMBATREACH;
        let (mut world, vendor, _rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), true);
        world.entity_mut(vendor).insert(store(&[
            (F_HEALTH, 100),
            (F_MAXHEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_NPC_FLAGS, 0x80),
            (F_COMBAT_REACH, 6.0_f32.to_bits()),
        ]));
        click_vendor(&mut world, vendor);
        let stop = world.resource::<crate::player::Approach>().stop_distance();
        assert_eq!(stop, Some(5.0));
    }

    /// A far object's use walks first, its range read off the object.
    #[test]
    fn a_far_object_is_walked_to_before_its_use() {
        let (mut world, _vendor, rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), true);
        let chest = spawn_chest(&mut world, Vec3::new(0.0, 0.0, -20.0));
        *world.resource_mut::<PressPick>() = PressPick {
            object: HoveredObject {
                target: Some(chest),
                guid: Some(CHEST),
                distance: 20.0,
            },
            cursor: WorldCursor {
                kind: cursor_mode::CursorKind::Interact,
                unable: true,
            },
            ..PressPick::default()
        };
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.run_system_once(act_on_right_click).unwrap();
        assert!(world.resource::<crate::player::Approach>().active());
        assert!(!rx
            .try_iter()
            .any(|c| matches!(c, ClientCommand::GameObjUse { .. })));
    }

    /// An arrival short of the object's range walks again, as the reference's range arm does.
    #[test]
    fn an_object_still_out_of_range_on_arrival_is_walked_to_again() {
        let (mut world, _vendor, rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), true);
        spawn_chest(&mut world, Vec3::new(0.0, 0.0, -20.0));
        world.resource_mut::<crate::player::Approach>().arrived =
            Some((crate::player::ApproachVerb::Use, CHEST));
        world.run_system_once(act_on_arrival).unwrap();
        assert!(world.resource::<crate::player::Approach>().active());
        assert!(!rx
            .try_iter()
            .any(|c| matches!(c, ClientCommand::GameObjUse { .. })));
    }

    /// The arm's leash: at 80 yd "Target is too far away." and no walk.
    #[test]
    fn a_vendor_80_yards_off_is_too_far_to_walk_to() {
        let (mut world, vendor, _rx) = walking_world(Vec3::new(80.0, 0.0, 0.0), true);
        click_vendor(&mut world, vendor);
        assert!(!world.resource::<crate::player::Approach>().active());
        let keys: Vec<&str> = crate::frames::action::take_lines_in_turn()
            .iter()
            .map(|e| e.key)
            .collect();
        assert_eq!(keys, vec!["ERR_AUTOFOLLOW_TOO_FAR"]);
    }

    /// Out of interact range the click sends nothing and raises `ERR_USE_TOO_FAR`, the stone's own
    /// use slot never running.
    #[test]
    fn an_out_of_range_meeting_stone_click_sends_nothing() {
        const STONE: u64 = 0x5702;
        let (tx, rx) = crossbeam_channel::unbounded::<ClientCommand>();
        let (mut world, _boar) = right_click_world();
        world.insert_resource(NetCommands(tx));
        let stone = world
            .spawn((Guid(STONE), store(&[(GO_TYPE_FIELD, 23 << 8)])))
            .id();
        *world.resource_mut::<PressPick>() = PressPick {
            object: HoveredObject {
                target: Some(stone),
                guid: Some(STONE),
                distance: 50.0,
            },
            cursor: WorldCursor {
                kind: cursor_mode::CursorKind::Interact,
                unable: true,
            },
            ..PressPick::default()
        };
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.run_system_once(act_on_right_click).unwrap();
        assert!(rx.try_iter().next().is_none());
        let keys: Vec<&str> = crate::frames::action::take_lines_in_turn()
            .iter()
            .map(|e| e.key)
            .collect();
        assert_eq!(keys, vec!["ERR_USE_TOO_FAR"]);
    }

    /// The usable test refuses out of range with `0xe1`, and with the option off the auto-walk is
    /// false, so the reference raises `ERR_USE_TOO_FAR`: for the shared arms and the mailbox, text
    /// and stone, whose slot `+0x18` is the same test.
    #[test]
    fn a_far_object_click_is_too_far_with_click_to_move_off() {
        for go_type in [3, 9, 19, 23] {
            let (mut world, _vendor, rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), false);
            let object = spawn_object(&mut world, go_type, Vec3::new(0.0, 0.0, -20.0));
            let keys = click_far_object(&mut world, object, 20.0);
            assert_eq!(keys, vec!["ERR_USE_TOO_FAR"], "type {go_type}");
            assert!(!world.resource::<crate::player::Approach>().active());
            assert!(rx.try_iter().next().is_none(), "type {go_type}");
        }
    }

    /// The arm's leash refuses the walk with `0x126`, and the reference returns false, so `0xe1`
    /// follows.
    #[test]
    fn a_leashed_far_object_click_raises_both_errors_in_order() {
        let (mut world, _vendor, _rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), true);
        let chest = spawn_chest(&mut world, Vec3::new(0.0, 0.0, -90.0));
        let keys = click_far_object(&mut world, chest, 90.0);
        assert_eq!(keys, vec!["ERR_AUTOFOLLOW_TOO_FAR", "ERR_USE_TOO_FAR"]);
        assert!(!world.resource::<crate::player::Approach>().active());
    }

    /// A walk that starts raises nothing.
    #[test]
    fn a_walkable_far_object_click_raises_no_error() {
        let (mut world, _vendor, _rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), true);
        let chest = spawn_chest(&mut world, Vec3::new(0.0, 0.0, -20.0));
        let keys = click_far_object(&mut world, chest, 20.0);
        assert!(keys.is_empty(), "{keys:?}");
        assert!(world.resource::<crate::player::Approach>().active());
    }

    /// A fishing node, out of its 100 yd, never takes the walk and goes straight.
    #[test]
    fn a_far_fishing_node_is_too_far_even_with_click_to_move_on() {
        let (mut world, _vendor, _rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), true);
        let node = spawn_object(
            &mut world,
            cursor_mode::GO_TYPE_FISHINGNODE as u32,
            Vec3::new(0.0, 0.0, -120.0),
        );
        // Our own bobber: another's is not highlightable, so no click reaches it.
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .unwrap();
        let channel = benilla_protocol::field::FIELD_UNIT_CHANNEL_OBJECT;
        world.entity_mut(me).insert(store(&[
            (F_HEALTH, 100),
            (F_MAXHEALTH, 100),
            (channel, CHEST as u32),
        ]));
        let keys = click_far_object(&mut world, node, 120.0);
        assert_eq!(keys, vec!["ERR_USE_TOO_FAR"]);
        assert!(!world.resource::<crate::player::Approach>().active());
    }

    fn right_click_world_at(world: &mut World, occlusion: PickOcclusion) {
        *world.resource_mut::<PressPick>() = PressPick {
            occlusion,
            ..PressPick::default()
        };
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.run_system_once(act_on_right_click).unwrap();
    }

    /// A right-click on the ground walks there through the auto-interact test, sending nothing and
    /// keeping the selection; a held payload is dropped and the walk still starts.
    #[test]
    fn a_ground_right_click_walks_there_only_with_click_to_move_on() {
        for (walk, held) in [(true, false), (true, true), (false, false)] {
            let (mut world, vendor, rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), walk);
            hold_cursor(&mut world, held.then(spell_payload));
            // The reference returns without deselecting: the vendor stays the target.
            let vendor_guid = world.get::<Guid>(vendor).unwrap().0;
            let mut selection = world.resource_mut::<Selection>();
            selection.target = Some(vendor);
            selection.guid = Some(vendor_guid);
            right_click_world_at(
                &mut world,
                PickOcclusion {
                    distance: 10.0,
                    point: Some(Vec3::new(0.0, 0.0, -10.0)),
                    ..PickOcclusion::default()
                },
            );
            let approach = world.resource::<crate::player::Approach>();
            assert_eq!(approach.active(), walk, "AutoInteract {walk}, held {held}");
            if walk {
                assert!((approach.stop_distance().unwrap() - 0.5).abs() < 1e-6);
            }
            assert!(rx.try_iter().next().is_none());
            assert_eq!(world.resource::<Selection>().guid, Some(vendor_guid));
            assert!(
                cursor_of(&world).is_none(),
                "the terrain clear (`0x52784a`)"
            );
        }
    }

    /// A VM on `world` holding `payload` on its cursor.
    fn hold_cursor(world: &mut World, payload: Option<benilla_ui::script::CursorPayload>) {
        let mut script = benilla_ui::script::UiScript::new().unwrap();
        if let Some(payload) = payload {
            script.set_cursor_for_test(payload);
        }
        world.insert_non_send_resource(script);
    }

    fn cursor_of(world: &World) -> Option<benilla_ui::script::CursorPayload> {
        world
            .non_send_resource::<benilla_ui::script::UiScript>()
            .cursor_payload()
    }

    fn spell_payload() -> benilla_ui::script::CursorPayload {
        benilla_ui::script::CursorPayload::Spell(benilla_ui::script::CursorSpell {
            book_slot: 1,
            book_type: "spell".into(),
            spell_id: 133,
            texture: None,
            passive: false,
        })
    }

    fn merchant_payload() -> benilla_ui::script::CursorPayload {
        benilla_ui::script::CursorPayload::Merchant(benilla_ui::script::CursorMerchantItem {
            item_id: 159,
            row: 0,
            texture: None,
        })
    }

    fn attack_wolf_at(at: Vec3, reach: f32) -> (World, crossbeam_channel::Receiver<ClientCommand>) {
        const F_COMBAT_REACH: u16 = benilla_protocol::field::FIELD_UNIT_COMBATREACH;
        let (mut world, _vendor, rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), true);
        let wolf = world
            .spawn((
                Guid(WOLF),
                store(&[
                    (F_HEALTH, 100),
                    (F_MAXHEALTH, 100),
                    (F_COMBAT_REACH, reach.to_bits()),
                ]),
                Transform::from_translation(at),
            ))
            .id();
        *world.resource_mut::<PressPick>() = PressPick {
            hovered: Hovered {
                target: Some(wolf),
                guid: Some(WOLF),
                distance: at.length(),
                ..Hovered::default()
            },
            cursor: WorldCursor {
                kind: cursor_mode::CursorKind::Attack,
                unable: false,
            },
            attack_fork: cursor_mode::AttackFork(true, None),
            ..PressPick::default()
        };
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.run_system_once(act_on_right_click).unwrap();
        (world, rx)
    }

    /// Out of melee the walk arms before the swing, stopping at the enemy's reach less its offset.
    #[test]
    fn an_enemy_out_of_melee_is_walked_into_before_the_swing() {
        for (reach, want) in [(1.0, 3.666_67), (4.0, 5.5)] {
            let (world, rx) = attack_wolf_at(Vec3::new(0.0, 0.0, -12.0), reach);
            let stop = world
                .resource::<crate::player::Approach>()
                .stop_distance()
                .expect("the melee walk starts");
            assert!((stop - want).abs() < 1e-3, "{stop}");
            assert!(rx
                .try_iter()
                .any(|c| matches!(c, ClientCommand::AttackSwing { guid: WOLF })));
        }
    }

    /// The arrival's combat enter: a swing the server stopped in the walk, its echo clearing the
    /// attack-sent guid (`0x75677c`), goes out again (`0x71b1e0`).
    #[test]
    fn a_melee_arrival_swings_again_unless_a_swing_is_on() {
        use crate::player::ApproachVerb;
        for engaged in [false, true] {
            let (mut world, rx) = attack_wolf_at(Vec3::new(0.0, 0.0, -12.0), 1.0);
            let me = world
                .query_filtered::<Entity, With<SelfPlayer>>()
                .single(&world)
                .unwrap();
            let wolf = world
                .query::<(Entity, &Guid)>()
                .iter(&world)
                .find(|(_, g)| g.0 == WOLF)
                .unwrap()
                .0;
            world
                .resource_mut::<benilla_session::net::GuidIndex>()
                .0
                .insert(WOLF, wolf);
            world
                .entity_mut(wolf)
                .insert(benilla_session::net::NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                });
            if engaged {
                world.entity_mut(me).insert(Engaged(WOLF));
            } else {
                world
                    .entity_mut(me)
                    .remove::<(Engaged, crate::units::creature_anim::AttackSent)>();
                *world.resource_mut::<crate::units::creature_anim::SwingFlags>() =
                    Default::default();
            }
            rx.try_iter().count();
            world.resource_mut::<crate::player::Approach>().arrived =
                Some((ApproachVerb::Attack, WOLF));
            world.run_system_once(act_on_arrival).unwrap();
            world.flush();
            assert_eq!(
                rx.try_iter()
                    .any(|c| matches!(c, ClientCommand::AttackSwing { guid: WOLF })),
                !engaged,
                "engaged {engaged}"
            );
        }
    }

    /// Inside `max(rA + rB + 1.3333, 5)` the attack turns to face the enemy where it stands and
    /// swings.
    #[test]
    fn an_enemy_in_melee_is_faced_without_a_walk() {
        let (world, rx) = attack_wolf_at(Vec3::new(0.0, 0.0, -6.0), 4.0);
        assert!(world.resource::<crate::player::Approach>().facing());
        assert!(rx
            .try_iter()
            .any(|c| matches!(c, ClientCommand::AttackSwing { guid: WOLF })));
    }

    /// An airborne flyer the auto-dismount CVars refuse skips the walk and the swing alike.
    #[test]
    fn a_mounted_attack_does_not_walk() {
        const F_MOUNT: u16 = benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
        let (mut world, _vendor, rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), true);
        *world.resource_mut::<crate::player::Player>() =
            crate::player::Player::with_move_flags(crate::units::creature_anim::move_flags::FLYING);
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .unwrap();
        world.entity_mut(me).insert(store(&[
            (F_HEALTH, 100),
            (F_MAXHEALTH, 100),
            (F_MOUNT, 14_337),
        ]));
        let wolf = world
            .spawn((
                Guid(WOLF),
                store(&[(F_HEALTH, 100), (F_MAXHEALTH, 100)]),
                Transform::from_xyz(0.0, 0.0, -12.0),
            ))
            .id();
        *world.resource_mut::<PressPick>() = PressPick {
            hovered: Hovered {
                target: Some(wolf),
                guid: Some(WOLF),
                distance: 12.0,
                ..Hovered::default()
            },
            attack_fork: cursor_mode::AttackFork(true, None),
            ..PressPick::default()
        };
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.run_system_once(act_on_right_click).unwrap();
        assert!(!world.resource::<crate::player::Approach>().active());
        assert!(
            !rx.try_iter()
                .any(|c| matches!(c, ClientCommand::AttackSwing { .. })),
            "airborne, autoDismountFlying off, skips StartAttack"
        );
    }

    /// A grounded mount right-clicks a wolf `z` yd off, returning the world and what was sent.
    fn mounted_click(z: f32, walk: bool) -> (World, Vec<ClientCommand>, Entity) {
        const F_MOUNT: u16 = benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
        let (mut world, _vendor, rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), walk);
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .unwrap();
        world.entity_mut(me).insert(store(&[
            (F_HEALTH, 100),
            (F_MAXHEALTH, 100),
            (F_MOUNT, 14_337),
        ]));
        let wolf = world
            .spawn((
                Guid(WOLF),
                store(&[(F_HEALTH, 100), (F_MAXHEALTH, 100)]),
                Transform::from_xyz(0.0, 0.0, -z),
                benilla_session::net::NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
            ))
            .id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(WOLF, wolf);
        *world.resource_mut::<PressPick>() = PressPick {
            hovered: Hovered {
                target: Some(wolf),
                guid: Some(WOLF),
                distance: z,
                ..Hovered::default()
            },
            attack_fork: cursor_mode::AttackFork(true, None),
            ..PressPick::default()
        };
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.run_system_once(act_on_right_click).unwrap();
        let sent = rx.try_iter().collect();
        (world, sent, wolf)
    }

    fn dismounts_or_swings(sent: &[ClientCommand]) -> Vec<&ClientCommand> {
        sent.iter()
            .filter(|c| {
                matches!(
                    c,
                    ClientCommand::CancelMountAura | ClientCommand::AttackSwing { .. }
                )
            })
            .collect()
    }

    /// In melee reach the combat enter's dismount (`0x7412e0`) leads the swing, wire order and all.
    #[test]
    fn a_grounded_mount_in_melee_dismounts_ahead_of_the_swing() {
        let (_, sent, _) = mounted_click(3.0, true);
        assert!(matches!(
            dismounts_or_swings(&sent).as_slice(),
            [
                ClientCommand::CancelMountAura,
                ClientCommand::AttackSwing { guid: WOLF }
            ]
        ));
    }

    /// Out of reach the combat enter stops, silent because the click walks in (`0x73153e`).
    #[test]
    fn a_grounded_mount_out_of_melee_walks_without_a_swing() {
        let (world, sent, _) = mounted_click(12.0, true);
        assert!(dismounts_or_swings(&sent).is_empty());
        assert!(world.resource::<crate::player::Approach>().active());
        assert!(crate::frames::action::take_lines_in_turn().is_empty());
    }

    /// With no walk to come, the combat enter says why it stopped (`0x6e4950`).
    #[test]
    fn a_grounded_mount_out_of_melee_with_no_walk_is_out_of_range() {
        let (_world, sent, _) = mounted_click(12.0, false);
        assert!(dismounts_or_swings(&sent).is_empty());
        let errors = &crate::frames::action::take_lines_in_turn();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].key, "ERR_OUT_OF_RANGE");
    }

    /// The walk's arrival is a combat enter too (`0x71b234`): the dismount, then the swing.
    #[test]
    fn a_mounted_arrival_dismounts_and_swings() {
        const F_MOUNT: u16 = benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
        let (mut world, _, _) = mounted_click(3.0, true);
        let (tx, rx) = crossbeam_channel::unbounded::<ClientCommand>();
        world.insert_resource(NetCommands(tx));
        // The click's dismount dropped the copy (`0x741398`); one still mounted at the walk's end.
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .unwrap();
        world.entity_mut(me).insert(store(&[
            (F_HEALTH, 100),
            (F_MAXHEALTH, 100),
            (F_MOUNT, 14_337),
        ]));
        world
            .entity_mut(me)
            .remove::<(Engaged, crate::units::creature_anim::AttackSent)>();
        *world.resource_mut::<crate::units::creature_anim::SwingFlags>() = Default::default();
        world.resource_mut::<crate::player::Approach>().arrived =
            Some((crate::player::ApproachVerb::Attack, WOLF));
        world.run_system_once(act_on_arrival).unwrap();
        let sent: Vec<_> = rx.try_iter().collect();
        assert!(
            matches!(
                dismounts_or_swings(&sent)[..],
                [
                    ClientCommand::CancelMountAura,
                    ClientCommand::AttackSwing { guid: WOLF }
                ]
            ),
            "{sent:?}"
        );
    }

    /// The melee row's 80 yd leash refuses with `ERR_AUTOFOLLOW_TOO_FAR`; the swing still goes out.
    #[test]
    fn an_enemy_80_yards_off_is_too_far_to_walk_into() {
        let (world, rx) = attack_wolf_at(Vec3::new(0.0, 0.0, -85.0), 1.5);
        assert!(!world.resource::<crate::player::Approach>().active());
        assert_eq!(
            crate::frames::action::take_lines_in_turn(),
            vec![benilla_ui::frames::action::errors::UiError::key(
                "ERR_AUTOFOLLOW_TOO_FAR"
            )]
        );
        assert!(rx
            .try_iter()
            .any(|c| matches!(c, ClientCommand::AttackSwing { guid: WOLF })));
    }

    /// A right-click on the sky (`0x5278c0`) walks along the ray with an empty cursor and Click to
    /// Move on (`0x527951`) and returns past the clear; a held payload (`0x5278d5`, `0x52791b`),
    /// Click to Move off or no ray take the clear (`0x527990`) and no walk.
    #[test]
    fn a_sky_right_click_walks_along_the_ray_only_with_an_empty_cursor() {
        let ray = Dir3::new(Vec3::new(0.0, 0.3, -1.0)).ok();
        for (walk, held, ray, walks) in [
            (true, false, ray, true),
            (true, true, ray, false),
            (false, true, ray, false),
            (false, false, ray, false),
            (true, false, None, false),
        ] {
            let label = format!("Click to Move {walk}, held {held}, ray {}", ray.is_some());
            let (mut world, _vendor, _rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), walk);
            hold_cursor(&mut world, held.then(spell_payload));
            right_click_world_at(
                &mut world,
                PickOcclusion {
                    ray,
                    ..PickOcclusion::default()
                },
            );
            assert_eq!(
                world.resource::<crate::player::Approach>().active(),
                walks,
                "{label}"
            );
            assert!(cursor_of(&world).is_none(), "{label}");
        }
    }

    /// The object leg clears only a virtual item (`0x527873` -> `0x527880`); a plate's right click
    /// runs the right sprite click straight (`0x4f78ea` -> `0x5277b0`) and keeps it. The plate's
    /// click acts on the plate's own guid (`0x4f78cb`): the press pick, here the sky's, is not read.
    #[test]
    fn a_plate_right_click_keeps_a_virtual_item_the_object_leg_clears() {
        for plate in [false, true] {
            let (mut world, boar) = right_click_world();
            hold_cursor(&mut world, Some(merchant_payload()));
            *world.resource_mut::<PressPick>() = PressPick {
                hovered: Hovered {
                    target: (!plate).then_some(boar),
                    guid: (!plate).then_some(BOAR),
                    distance: 0.0,
                    ..Hovered::default()
                },
                ..PressPick::default()
            };
            if plate {
                world.init_resource::<crate::spell::SpellTargeting>();
                world.init_resource::<Messages<crate::sound::NpcGreetingRequest>>();
                plate_click(&mut world, boar, true);
            } else {
                world
                    .resource_mut::<Messages<WorldRightClick>>()
                    .write(WorldRightClick);
                world.run_system_once(act_on_right_click).unwrap();
            }
            assert_eq!(
                world.resource::<Selection>().guid,
                Some(BOAR),
                "plate {plate}"
            );
            assert_eq!(cursor_of(&world).is_some(), plate, "plate {plate}");
        }
    }

    /// A charmed player's right click is the sky's with no ray (`0x4f78b8` -> `0x4f7a0e`): the
    /// clear (`0x527990`), no select and no walk, on a unit, on its plate and on the ground.
    #[test]
    fn a_charmed_players_right_click_only_clears() {
        const F_CHARMEDBY: u16 = benilla_protocol::field::FIELD_UNIT_CHARMEDBY;
        for leg in ["unit", "plate", "ground"] {
            let (mut world, vendor, rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), true);
            let me = world
                .query_filtered::<Entity, With<SelfPlayer>>()
                .single(&world)
                .unwrap();
            world.entity_mut(me).insert(store(&[
                (F_HEALTH, 100),
                (F_MAXHEALTH, 100),
                (F_CHARMEDBY, 0x77),
            ]));
            hold_cursor(&mut world, Some(spell_payload()));
            *world.resource_mut::<PressPick>() = match leg {
                "ground" => PressPick {
                    occlusion: PickOcclusion {
                        distance: 10.0,
                        point: Some(Vec3::new(0.0, 0.0, -10.0)),
                        ..PickOcclusion::default()
                    },
                    ..PressPick::default()
                },
                _ => PressPick {
                    hovered: Hovered {
                        target: Some(vendor),
                        guid: Some(VENDOR),
                        distance: 3.0,
                        ..Hovered::default()
                    },
                    ..PressPick::default()
                },
            };
            if leg == "plate" {
                world.init_resource::<crate::spell::SpellTargeting>();
                world.init_resource::<Messages<crate::sound::NpcGreetingRequest>>();
                plate_click(&mut world, vendor, true);
            } else {
                world
                    .resource_mut::<Messages<WorldRightClick>>()
                    .write(WorldRightClick);
                world.run_system_once(act_on_right_click).unwrap();
            }
            assert!(cursor_of(&world).is_none(), "{leg}");
            assert_eq!(world.resource::<Selection>().guid, None, "{leg}");
            assert!(
                !world.resource::<crate::player::Approach>().active(),
                "{leg}"
            );
            assert!(rx.try_iter().next().is_none(), "{leg}");
        }
    }

    /// A charmed player's left plate click is the sky's with no ray, ahead of the plate focus
    /// (`0x4f78b8` -> `0x4f7a0e`, before `0x4f78be`), so it never selects the plate's unit: from an
    /// empty cursor it deselects (`0x5279c9`-`0x527a04`), a held spell is cleared (`0x527990`) and
    /// the target kept; no press pick is read on the way (`0x4f78be` reads the plate focus), so a
    /// press pick that names nothing changes neither leg. The control: an uncharmed player's click
    /// selects the plate's unit.
    #[test]
    fn a_charmed_players_left_plate_click_never_selects() {
        const F_CHARMEDBY: u16 = benilla_protocol::field::FIELD_UNIT_CHARMEDBY;
        const OTHER: u64 = 0x0E7;
        for (case, charm, held, pressed) in [
            ("uncharmed", 0, false, true),
            ("empty", 0x77, false, true),
            ("spell", 0x77, true, true),
            ("uncharmed, stale press", 0, false, false),
            ("empty, stale press", 0x77, false, false),
        ] {
            let (mut world, vendor, rx) = walking_world(Vec3::new(2.0, 0.0, 0.0), true);
            let me = world
                .query_filtered::<Entity, With<SelfPlayer>>()
                .single(&world)
                .unwrap();
            world.entity_mut(me).insert(store(&[
                (F_HEALTH, 100),
                (F_MAXHEALTH, 100),
                (F_CHARMEDBY, charm),
            ]));
            hold_cursor(&mut world, held.then(spell_payload));
            world.init_resource::<ClickConfig>();
            world.init_resource::<crate::spell::SpellTargeting>();
            world.init_resource::<Messages<crate::sound::NpcGreetingRequest>>();
            world.resource_mut::<Selection>().guid = Some(OTHER);
            *world.resource_mut::<PressPick>() = PressPick {
                hovered: Hovered {
                    target: pressed.then_some(vendor),
                    guid: pressed.then_some(VENDOR),
                    distance: 3.0,
                    ..Hovered::default()
                },
                ..PressPick::default()
            };
            plate_click(&mut world, vendor, false);
            let deselected = rx
                .try_iter()
                .any(|c| matches!(c, ClientCommand::SetSelection { guid: 0 }));
            let guid = world.resource::<Selection>().guid;
            match case {
                "uncharmed" | "uncharmed, stale press" => {
                    assert_eq!(guid, Some(VENDOR), "{case}");
                }
                "empty" | "empty, stale press" => {
                    assert!(guid.is_none() && deselected, "{case}");
                }
                _ => assert!(guid == Some(OTHER) && !deselected, "{case}"),
            }
            assert!(cursor_of(&world).is_none(), "{case}");
        }
    }

    /// A world-frame click with a plate focused acts on the plate's unit (`0x4f78be` -> `0x4f78db`
    /// left, `0x4f78ea` right), with the charm leg ahead of it (`0x4f78b8`): a charmed player's
    /// left click takes the sky leg and deselects, and a right click clears without acting.
    #[test]
    fn plate_click_runs_left_right_and_charm_legs() {
        const F_CHARMEDBY: u16 = benilla_protocol::field::FIELD_UNIT_CHARMEDBY;
        const OTHER: u64 = 0x0E7;
        for (case, charm, right, want) in [
            ("left", 0, false, Some(VENDOR)),
            ("right", 0, true, Some(VENDOR)),
            ("left, charmed", 0x77, false, None),
            ("right, charmed", 0x77, true, Some(OTHER)),
        ] {
            let (mut world, vendor, rx) = walking_world(Vec3::new(2.0, 0.0, 0.0), true);
            let me = world
                .query_filtered::<Entity, With<SelfPlayer>>()
                .single(&world)
                .unwrap();
            world.entity_mut(me).insert(store(&[
                (F_HEALTH, 100),
                (F_MAXHEALTH, 100),
                (F_CHARMEDBY, charm),
            ]));
            hold_cursor(&mut world, None);
            world.init_resource::<ClickConfig>();
            world.init_resource::<crate::spell::SpellTargeting>();
            world.init_resource::<Messages<crate::sound::NpcGreetingRequest>>();
            world.resource_mut::<Selection>().guid = Some(OTHER);
            plate_click(&mut world, vendor, right);
            assert_eq!(world.resource::<Selection>().guid, want, "{case}");
            if charm != 0 && right {
                assert!(rx.try_iter().next().is_none(), "{case}: nothing sent");
            }
        }
    }

    const BODY: u64 = 0xB0D7;
    const CORPSE: u64 = 0xC0D5;

    /// A dead lootable unit and a lootable corpse `at` yd off and the vendor in reach, with our last
    /// streamed movement word `flags` and Click to Move set as `walk`.
    fn loot_world(
        at: f32,
        flags: MoveFlags,
        walk: bool,
    ) -> (
        World,
        Entity,
        Entity,
        crossbeam_channel::Receiver<ClientCommand>,
    ) {
        const F_DYNAMIC_FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_DYNAMIC_FLAGS;
        let (mut world, _vendor, rx) = walking_world(Vec3::new(2.5, 0.0, 0.0), walk);
        world.insert_resource(crate::player::Player::with_move_flags(flags));
        let body = world
            .spawn((
                Guid(BODY),
                store(&[(F_HEALTH, 0), (F_MAXHEALTH, 100), (F_DYNAMIC_FLAGS, 0x1)]),
                Transform::from_xyz(0.0, 0.0, -at),
                benilla_session::net::NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
            ))
            .id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(BODY, body);
        let corpse = world
            .spawn((
                Guid(CORPSE),
                store(&[(benilla_protocol::field::FIELD_CORPSE_DYNAMIC_FLAGS, 0x1)]),
                Transform::from_xyz(0.0, 0.0, at),
            ))
            .id();
        (world, body, corpse, rx)
    }

    fn right_click_loot(world: &mut World, hovered: Hovered) {
        *world.resource_mut::<PressPick>() = PressPick {
            hovered,
            cursor: WorldCursor {
                kind: cursor_mode::CursorKind::Pickup,
                unable: false,
            },
            ..PressPick::default()
        };
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.run_system_once(act_on_right_click).unwrap();
    }

    /// The press over the corpse when `on_corpse`, else over the dead unit.
    fn loot_hover(on_corpse: bool, body: Entity, corpse: Entity, at: f32) -> Hovered {
        let (unit, object) = if on_corpse {
            (None, Some(corpse))
        } else {
            (Some(body), None)
        };
        Hovered {
            target: unit,
            guid: unit.map(|_| BODY),
            corpse: object,
            corpse_guid: object.map(|_| CORPSE),
            distance: at,
        }
    }

    /// Both loot senders return silently on any `0xc010ff` bit, a direction, turn, pitch or fall;
    /// swimming and walk mode are outside the mask.
    #[test]
    fn a_loot_click_while_moving_sends_nothing() {
        use crate::units::creature_anim::move_flags as f;
        for (flags, loots) in [
            (MoveFlags::empty(), true),
            (f::FORWARD, false),
            (f::BACKWARD, false),
            (f::STRAFE_LEFT, false),
            (f::RIGHT, false),
            (f::FALLING, false),
            (f::FORWARD | f::FALLING, false),
            (f::SWIMMING, true),
            (f::WALKING, true),
        ] {
            for on_corpse in [false, true] {
                let (mut world, body, corpse, rx) = loot_world(2.0, flags, false);
                right_click_loot(&mut world, loot_hover(on_corpse, body, corpse, 2.0));
                let looted = rx
                    .try_iter()
                    .any(|c| matches!(c, ClientCommand::Loot { .. }));
                let latched = world
                    .resource::<crate::frames::loot::LootLatch>()
                    .0
                    .is_some();
                // The arm kneels our base in the click's turn (`0x6dad5d`, `0x6daf2e`).
                let told = world
                    .query_filtered::<(), (
                        With<SelfPlayer>,
                        With<crate::units::creature_anim::RepickCue>,
                    )>()
                    .iter(&world)
                    .count()
                    == 1;
                assert_eq!(
                    (looted, latched, told),
                    (loots, loots, loots),
                    "flags {flags:#x}, corpse {on_corpse}"
                );
            }
        }
    }

    /// A window open refuses the loot: the flag arms, nothing goes out (`0x6d5a60`).
    #[test]
    fn a_loot_click_with_a_window_open_arms_auto_loot_and_sends_nothing() {
        const CHEST: u64 = 0xF110_0000_0000_0077;
        for (on_corpse, auto) in [(false, false), (false, true), (true, true)] {
            let (mut world, body, corpse, rx) = loot_world(2.0, MoveFlags::empty(), false);
            world
                .resource_mut::<crate::frames::loot::LootConfig>()
                .auto_loot = auto;
            // A window still waiting on a row's record, so the arm's sweep (`0x6cde75`) has
            // nothing to take yet (`0x588f99`).
            let row = benilla_protocol::messages::LootItem {
                slot: 0,
                item_id: 117,
                count: 1,
                display_info_id: 1117,
                random_property_id: 0,
                random_suffix: 0,
                slot_type: 0,
            };
            world
                .resource_mut::<crate::frames::loot::LootState>()
                .open_for_test(CHEST, 3, 0, vec![row]);
            world.resource_mut::<crate::frames::loot::LootLatch>().0 = Some(CHEST);
            right_click_loot(&mut world, loot_hover(on_corpse, body, corpse, 2.0));
            assert!(
                !rx.try_iter().any(|c| matches!(
                    c,
                    ClientCommand::LootRelease { .. } | ClientCommand::Loot { .. }
                )),
                "corpse {on_corpse}"
            );
            let loot = world.resource::<crate::frames::loot::LootState>();
            assert_eq!(loot.source(), Some(CHEST), "the window stays");
            assert_eq!(loot.auto_loot_armed(), auto, "corpse {on_corpse}");
            assert_eq!(
                world.resource::<crate::frames::loot::LootLatch>().0,
                Some(CHEST)
            );
        }
    }

    /// The unit sender walks before its moving test (`0x6dae46`), the corpse sender after it.
    #[test]
    fn a_far_loot_click_while_moving_walks_to_a_body_but_not_a_corpse() {
        use crate::units::creature_anim::move_flags as f;
        for (flags, on_corpse, walks) in [
            (MoveFlags::empty(), false, true),
            (MoveFlags::empty(), true, true),
            (f::FORWARD, false, true),
            (f::FORWARD, true, false),
            (f::FALLING, false, false),
            (f::FALLING, true, false),
        ] {
            let (mut world, body, corpse, rx) = loot_world(12.0, flags, true);
            right_click_loot(&mut world, loot_hover(on_corpse, body, corpse, 12.0));
            assert_eq!(
                world.resource::<crate::player::Approach>().active(),
                walks,
                "flags {flags:#x}, corpse {on_corpse}"
            );
            assert!(!rx
                .try_iter()
                .any(|c| matches!(c, ClientCommand::Loot { .. })));
        }
    }

    /// A body in reach under a moving word starts no walk and sends nothing, with the option on.
    #[test]
    fn a_body_in_reach_while_moving_sends_nothing() {
        use crate::units::creature_anim::move_flags as f;
        let (mut world, body, corpse, rx) = loot_world(2.0, f::FORWARD, true);
        right_click_loot(&mut world, loot_hover(false, body, corpse, 2.0));
        assert!(!world.resource::<crate::player::Approach>().active());
        assert!(!rx
            .try_iter()
            .any(|c| matches!(c, ClientCommand::Loot { .. })));
    }

    /// The loot test's terms, each a refusal on its own (`0x6d5a60`).
    #[test]
    fn the_loot_test_refuses_on_any_one_term() {
        let pass = || LootTest {
            in_reach: true,
            form_refuses: false,
            looting: false,
            dead_or_ghost: false,
            falling: false,
            stunned: false,
            not_in_control: false,
        };
        assert!(pass().passes());
        for refused in [
            LootTest {
                in_reach: false,
                ..pass()
            },
            LootTest {
                form_refuses: true,
                ..pass()
            },
            LootTest {
                looting: true,
                ..pass()
            },
            LootTest {
                dead_or_ghost: true,
                ..pass()
            },
            LootTest {
                falling: true,
                ..pass()
            },
            LootTest {
                stunned: true,
                ..pass()
            },
            LootTest {
                not_in_control: true,
                ..pass()
            },
        ] {
            assert!(!refused.passes());
        }
    }

    /// A ghost's right-click on a lootable body or corpse sends nothing (`0x6d5b76`).
    #[test]
    fn a_ghost_loots_nothing() {
        const F_PLAYER_FLAGS: u16 = benilla_protocol::field::FIELD_PLAYER_FLAGS;
        for on_corpse in [false, true] {
            let (mut world, body, corpse, rx) = loot_world(2.0, MoveFlags::empty(), false);
            let me = world
                .query_filtered::<Entity, With<SelfPlayer>>()
                .single(&world)
                .unwrap();
            world.entity_mut(me).insert(store(&[
                (F_HEALTH, 1),
                (F_MAXHEALTH, 100),
                (F_PLAYER_FLAGS, 0x10),
            ]));
            right_click_loot(&mut world, loot_hover(on_corpse, body, corpse, 2.0));
            assert!(!rx
                .try_iter()
                .any(|c| matches!(c, ClientCommand::Loot { .. })));
            assert!(world
                .resource::<crate::frames::loot::LootLatch>()
                .0
                .is_none());
        }
    }

    /// A dead player's right-click selects and stops, unless it possesses a unit (`0x731298`).
    #[test]
    fn a_dead_players_right_click_selects_and_acts_on_nothing() {
        const DEAD: &[(u16, u32)] = &[(F_HEALTH, 0), (F_MAXHEALTH, 100)];
        // A vendor in reach.
        let (mut world, vendor, rx) = walking_world(Vec3::new(2.0, 0.0, 0.0), false);
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .unwrap();
        world.entity_mut(me).insert(store(DEAD));
        click_vendor_in_reach(&mut world, vendor);
        let sent: Vec<_> = rx.try_iter().collect();
        assert!(
            matches!(
                sent.as_slice(),
                [ClientCommand::SetSelection { guid: VENDOR }]
            ),
            "the select alone: {sent:?}"
        );
        // A body in reach.
        let (mut world, body, corpse, rx) = loot_world(2.0, MoveFlags::empty(), false);
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .unwrap();
        world.entity_mut(me).insert(store(DEAD));
        right_click_loot(&mut world, loot_hover(false, body, corpse, 2.0));
        assert!(!rx
            .try_iter()
            .any(|c| matches!(c, ClientCommand::Loot { .. })));
        assert!(world
            .resource::<crate::frames::loot::LootLatch>()
            .0
            .is_none());
        // Possessing a unit, the same vendor click runs the service ladder.
        let (mut world, vendor, rx) = walking_world(Vec3::new(2.0, 0.0, 0.0), false);
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .unwrap();
        world.entity_mut(me).insert(store(DEAD));
        world.resource_mut::<crate::player::Player>().foreign_mover = Some(0xEEE);
        click_vendor_in_reach(&mut world, vendor);
        assert!(rx
            .try_iter()
            .any(|c| matches!(c, ClientCommand::ListInventory { guid: VENDOR })));
    }

    /// The loot closes and the flag arms ahead of every type's use (`0x711140`).
    #[test]
    fn a_gameobject_click_closes_the_loot_ahead_of_every_use() {
        const LOOTED: u64 = 0xF110_0000_0000_0077;
        for (go_type, distance) in [
            (3, 20.0),
            (cursor_mode::GO_TYPE_MAILBOX as u32, 2.0),
            (cursor_mode::GO_TYPE_GUILD_BANK as u32, 2.0),
            (cursor_mode::GO_TYPE_TEXT as u32, 2.0),
            (cursor_mode::GO_TYPE_MEETINGSTONE as u32, 2.0),
            (3, 2.0),
        ] {
            let (mut world, _vendor, rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), false);
            world
                .resource_mut::<crate::frames::loot::LootConfig>()
                .auto_loot = true;
            world
                .resource_mut::<crate::frames::loot::LootState>()
                .open_for_test(LOOTED, 3, 0, Vec::new());
            world.resource_mut::<crate::frames::loot::LootLatch>().0 = Some(LOOTED);
            let object = spawn_object(&mut world, go_type, Vec3::new(0.0, 0.0, -distance));
            *world.resource_mut::<PressPick>() = PressPick {
                object: HoveredObject {
                    target: Some(object),
                    guid: Some(CHEST),
                    distance,
                },
                cursor: WorldCursor {
                    kind: cursor_mode::CursorKind::Interact,
                    unable: distance > 5.0,
                },
                ..PressPick::default()
            };
            world
                .resource_mut::<Messages<WorldRightClick>>()
                .write(WorldRightClick);
            world.run_system_once(act_on_right_click).unwrap();
            let loot = world.resource::<crate::frames::loot::LootState>();
            assert_eq!(loot.source(), None, "type {go_type}: the window closed");
            assert!(loot.auto_loot_armed(), "type {go_type}");
            assert!(
                rx.try_iter()
                    .any(|c| matches!(c, ClientCommand::LootRelease { guid: LOOTED })),
                "type {go_type}"
            );
        }
    }

    /// A use's loot close deselects the dead body it closed on inside itself (`0x5237ae` ->
    /// `0x5241b0`): the release, the clear, then the use on the wire; a live body stays selected.
    #[test]
    fn a_use_deselects_the_dead_body_its_close_was_on_ahead_of_its_send() {
        const BODY: u64 = 0xF130_0000_0000_0066;
        for health in [0, 100] {
            let (mut world, _vendor, rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), false);
            let body = world
                .spawn((
                    Guid(BODY),
                    store(&[
                        (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
                        (F_HEALTH, health),
                        (F_MAXHEALTH, 100),
                    ]),
                    Transform::from_xyz(1.0, 0.0, 0.0),
                    benilla_session::net::NetEntity {
                        kind: benilla_protocol::EntityKind::Unit,
                        display_id: None,
                        scale: 1.0,
                    },
                ))
                .id();
            world
                .resource_mut::<benilla_session::net::GuidIndex>()
                .0
                .insert(BODY, body);
            {
                let mut selection = world.resource_mut::<Selection>();
                selection.guid = Some(BODY);
                selection.target = Some(body);
            }
            world
                .resource_mut::<crate::frames::loot::LootState>()
                .open_for_test(BODY, 1, 0, Vec::new());
            world.resource_mut::<crate::frames::loot::LootLatch>().0 = Some(BODY);
            let chest = spawn_chest(&mut world, Vec3::new(2.0, 0.0, 0.0));
            interact_in_call(&mut world, chest);
            let sent: Vec<_> = rx
                .try_iter()
                .map(|c| match c {
                    ClientCommand::LootRelease { guid: BODY } => "release",
                    ClientCommand::SetSelection { guid: 0 } => "clear",
                    ClientCommand::GameObjUse { guid: CHEST } => "use",
                    _ => "other",
                })
                .collect();
            let (want, selected): (&[_], _) = if health == 0 {
                (&["release", "clear", "use"], None)
            } else {
                (&["release", "use"], Some(BODY))
            };
            assert_eq!(sent, want, "health {health}");
            assert_eq!(world.resource::<Selection>().guid, selected);
        }
    }

    const F_BYTES_1: u16 = benilla_protocol::field::FIELD_UNIT_BYTES_1;
    const F_BYTES_2: u16 = benilla_protocol::field::FIELD_UNIT_BYTES_2;
    /// A form with none of the stance, interact or item flags: creature Cat Form.
    const NO_INTERACT_FORM: u32 = 15 << 24;

    fn set_me(world: &mut World, extra: (u16, u32)) {
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(world)
            .unwrap();
        world.entity_mut(me).insert((
            store(&[(F_HEALTH, 100), (F_MAXHEALTH, 100), extra]),
            crate::player::LocalControl,
        ));
    }

    fn posture(stand: bool, unshift: bool) -> crate::spell::AutoPosture {
        crate::spell::AutoPosture { stand, unshift }
    }

    /// A seated loot click (`0x731260`): autoStand stands first, off it says why not.
    #[test]
    fn a_seated_loot_stands_first_or_says_why_not() {
        for stand in [true, false] {
            let (mut world, body, _corpse, rx) = loot_world(2.0, MoveFlags::empty(), true);
            set_me(&mut world, (F_BYTES_1, 1));
            world.insert_resource(posture(stand, true));
            let hovered = Hovered {
                target: Some(body),
                guid: Some(BODY),
                distance: 2.0,
                ..Hovered::default()
            };
            right_click_loot(&mut world, hovered);
            let sent: Vec<&str> = rx
                .try_iter()
                .filter_map(|c| match c {
                    ClientCommand::StandStateChange { state: 0 } => Some("stand"),
                    ClientCommand::Loot { guid: BODY } => Some("loot"),
                    _ => None,
                })
                .collect();
            let want: &[&str] = if stand { &["stand", "loot"] } else { &[] };
            assert_eq!(sent, want);
            if !stand {
                assert_eq!(error_keys(&world), ["ERR_LOOT_NOTSTANDING"]);
            }
        }
    }

    /// An NPC click in a form without the interact flag (`0x6ddbb0`): autoUnshift off refuses.
    #[test]
    fn a_shapeshifted_npc_click_needs_auto_unshift() {
        for unshift in [true, false] {
            let (mut world, vendor, rx) = walking_world(Vec3::new(0.0, 0.0, -2.0), false);
            set_me(&mut world, (F_BYTES_2, NO_INTERACT_FORM));
            world.insert_resource(posture(true, unshift));
            click_vendor_in_reach(&mut world, vendor);
            let listed = rx
                .try_iter()
                .any(|c| matches!(c, ClientCommand::ListInventory { guid: VENDOR }));
            assert_eq!(listed, unshift);
            if !unshift {
                assert_eq!(error_keys(&world), ["ERR_CANT_INTERACT_SHAPESHIFTED"]);
            }
        }
    }

    /// A lock-less object in a form without the interact flag (`0x711470`).
    #[test]
    fn a_shapeshifted_object_use_needs_auto_unshift() {
        for unshift in [true, false] {
            let (mut world, _vendor, rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), false);
            set_me(&mut world, (F_BYTES_2, NO_INTERACT_FORM));
            world.insert_resource(posture(true, unshift));
            let object = spawn_chest(&mut world, Vec3::new(0.0, 0.0, -2.0));
            *world.resource_mut::<PressPick>() = PressPick {
                object: HoveredObject {
                    target: Some(object),
                    guid: Some(CHEST),
                    distance: 2.0,
                },
                cursor: WorldCursor {
                    kind: cursor_mode::CursorKind::Interact,
                    unable: false,
                },
                ..PressPick::default()
            };
            world
                .resource_mut::<Messages<WorldRightClick>>()
                .write(WorldRightClick);
            world.run_system_once(act_on_right_click).unwrap();
            let used = rx
                .try_iter()
                .any(|c| matches!(c, ClientCommand::GameObjUse { guid: CHEST }));
            assert_eq!(used, unshift);
            if !unshift {
                assert_eq!(error_keys(&world), ["ERR_NOT_WHILE_SHAPESHIFTED"]);
            }
        }
    }

    /// Puts the player on a mount, `move_flags` its movement word.
    fn mount_me(world: &mut World, move_flags: MoveFlags) {
        const F_MOUNT: u16 = benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
        world.insert_resource(crate::player::Player::with_move_flags(move_flags));
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(world)
            .unwrap();
        world.entity_mut(me).insert(store(&[
            (F_HEALTH, 100),
            (F_MAXHEALTH, 100),
            (F_MOUNT, 14_337),
        ]));
    }

    fn error_keys(_: &World) -> Vec<&'static str> {
        let errors = &crate::frames::action::take_lines_in_turn();
        errors.iter().map(|e| e.key).collect()
    }

    /// A rider's loot send (`0x6dae89`): grounded the dismount leads it, airborne it is refused.
    #[test]
    fn a_mounted_loot_dismounts_or_says_why_not() {
        use crate::units::creature_anim::move_flags::FLYING;
        for flags in [MoveFlags::empty(), FLYING] {
            let (mut world, body, _corpse, rx) = loot_world(2.0, flags, true);
            mount_me(&mut world, flags);
            let hovered = Hovered {
                target: Some(body),
                guid: Some(BODY),
                distance: 2.0,
                ..Hovered::default()
            };
            right_click_loot(&mut world, hovered);
            // The click's select goes out first; only the mounted leg's order matters here.
            let sent: Vec<ClientCommand> = rx
                .try_iter()
                .filter(|c| {
                    matches!(
                        c,
                        ClientCommand::CancelMountAura | ClientCommand::Loot { .. }
                    )
                })
                .collect();
            if flags.is_empty() {
                assert!(matches!(
                    sent.as_slice(),
                    [
                        ClientCommand::CancelMountAura,
                        ClientCommand::Loot { guid: BODY }
                    ]
                ));
            } else {
                assert!(sent.is_empty());
                assert_eq!(error_keys(&world), ["ERR_NOT_WHILE_MOUNTED"]);
            }
        }
    }

    /// A rider's use of a lock-less object (`0x711470`, `0x71190c`), grounded and airborne.
    #[test]
    fn a_mounted_object_use_dismounts_or_says_why_not() {
        use crate::units::creature_anim::move_flags::FLYING;
        for flags in [MoveFlags::empty(), FLYING] {
            let (mut world, _vendor, rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), false);
            mount_me(&mut world, flags);
            let object = spawn_chest(&mut world, Vec3::new(0.0, 0.0, -2.0));
            *world.resource_mut::<PressPick>() = PressPick {
                object: HoveredObject {
                    target: Some(object),
                    guid: Some(CHEST),
                    distance: 2.0,
                },
                cursor: WorldCursor {
                    kind: cursor_mode::CursorKind::Interact,
                    unable: false,
                },
                ..PressPick::default()
            };
            world
                .resource_mut::<Messages<WorldRightClick>>()
                .write(WorldRightClick);
            world.run_system_once(act_on_right_click).unwrap();
            let sent: Vec<ClientCommand> = rx.try_iter().collect();
            if flags.is_empty() {
                assert!(matches!(
                    sent.as_slice(),
                    [
                        ClientCommand::CancelMountAura,
                        ClientCommand::GameObjUse { guid: CHEST }
                    ]
                ));
            } else {
                assert!(sent.is_empty());
                assert_eq!(error_keys(&world), ["ERR_NOT_WHILE_MOUNTED"]);
            }
        }
    }

    /// A mounted skin click refuses `0x39` through `0x808200` (`0x80af31`): the line, the record's end (`0x7fecc0`) and the finish (`0x8054f0`) releasing it.
    #[test]
    fn a_mounted_skin_click_refuses_through_the_cast_failure_path() {
        use crate::units::creature_anim::move_flags::FLYING;
        use benilla_protocol::field::FIELD_OBJECT_TYPE;
        use benilla_session::net::NetEntity;
        use benilla_ui::script::UiScript;
        const SKIN: u32 = 8613;
        const DEAD: u64 = 0xF130_0000_0000_00AA;
        let (mut world, _boar) = right_click_world();
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .unwrap();
        mount_me(&mut world, FLYING);
        world.entity_mut(me).insert((
            Transform::default(),
            store(&[
                (FIELD_OBJECT_TYPE, 0x19),
                (F_HEALTH, 100),
                (F_MAXHEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID, 14_337),
            ]),
        ));
        let (tx, rx) = crossbeam_channel::unbounded::<ClientCommand>();
        world.insert_resource(NetCommands(tx));
        world.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        world.init_resource::<crate::units::names::NameCache>();
        world.init_resource::<crate::ui_host::script::UiClock>();
        world.init_resource::<crate::frames::cast::UnitCasts>();
        world.init_resource::<crate::spell::PendingCast>();
        world.init_resource::<crate::spell::Cooldowns>();
        world.init_resource::<crate::spell::SpellModifiers>();
        world.init_resource::<crate::spell::SpellTargeting>();
        world.init_resource::<crate::spell::HeldForPick>();
        world.init_resource::<crate::frames::cast::PressEdges>();
        world.init_resource::<crate::spell::cast_target::AutoSelfCast>();
        world.init_resource::<crate::frames::action::RefusalsSeen>();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(ME, me);
        world
            .resource_mut::<crate::frames::action::LearnedAbilities>()
            .skinning[0] = Some(SKIN);
        let key = benilla_ui::frames::action::cast_fail::CAST_FAIL_KEYS[0x39];
        let vm = UiScript::new().unwrap();
        vm.run(&format!(
            r#"{key} = 'Cant do that while mounted'
               SEEN = {{}}
               local l = CreateFrame('Frame')
               for _, e in ipairs({{'UI_ERROR_MESSAGE', 'UNIT_SPELLCAST_FAILED', 'UNIT_SPELLCAST_STOP',
                                    'ACTIONBAR_UPDATE_STATE'}}) do l:RegisterEvent(e) end
               l:SetScript('OnEvent', function(_, e, ...)
                   if e == 'UI_ERROR_MESSAGE' then
                       table.insert(SEEN, e .. ':' .. tostring((...)))
                   elseif e == 'UNIT_SPELLCAST_FAILED' then
                       local unit, name, rank, n = ...
                       table.insert(SEEN, e .. ':' .. tostring(unit) .. ':' .. tostring(name) .. ':' .. tostring(n))
                   else
                       table.insert(SEEN, e)
                   end
               end)"#
        ))
        .unwrap();
        world.insert_non_send_resource(vm);
        let dead = world
            .spawn((
                Guid(DEAD),
                Transform::from_xyz(2.0, 0.0, 0.0),
                NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                store(&[
                    (FIELD_OBJECT_TYPE, 0x09),
                    (F_HEALTH, 0),
                    (F_MAXHEALTH, 100),
                    (
                        benilla_protocol::field::FIELD_UNIT_FLAGS,
                        cursor_mode::UNIT_FLAG_SKINNABLE,
                    ),
                ]),
            ))
            .id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(DEAD, dead);
        *world.resource_mut::<PressPick>() = PressPick {
            hovered: Hovered {
                target: Some(dead),
                guid: Some(DEAD),
                distance: 2.0,
                ..Hovered::default()
            },
            cursor: WorldCursor {
                kind: cursor_mode::CursorKind::Skin,
                unable: false,
            },
            ..PressPick::default()
        };
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.run_system_once(act_on_right_click).unwrap();
        world.flush();
        let sent: Vec<ClientCommand> = rx.try_iter().collect();
        assert!(
            !sent
                .iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { .. })),
            "no packet: {sent:?}"
        );
        let seen: String = world
            .non_send_resource::<UiScript>()
            .eval("return table.concat(SEEN, ',')")
            .unwrap();
        assert_eq!(
            seen,
            "UI_ERROR_MESSAGE:Cant do that while mounted,UNIT_SPELLCAST_FAILED:player::1,\
             ACTIONBAR_UPDATE_STATE",
            "the line, the cast's end for the player with its count, then the selection update"
        );
        assert!(
            world
                .resource::<crate::spell::PendingCast>()
                .records()
                .is_empty(),
            "the finish releases the refused record"
        );
    }

    /// A skin-cast world: the right-click world with the cast resources, the dead skinnable unit
    /// selected by the press and `SKIN` learned; `own_flags` go on our `UNIT_FIELD_FLAGS`.
    fn skin_click_world(
        own_flags: u32,
        skin: u32,
    ) -> (
        World,
        crossbeam_channel::Receiver<ClientCommand>,
        Entity,
        Entity,
    ) {
        skin_click_world_at(own_flags, skin, Vec3::new(2.0, 0.0, 0.0), None)
    }

    /// [`skin_click_world`] with the dead unit at `at` and, for `Some(max)`, a range row 4 of
    /// `0..=max` yards on the skin spell.
    fn skin_click_world_at(
        own_flags: u32,
        skin: u32,
        at: Vec3,
        range_max: Option<f32>,
    ) -> (
        World,
        crossbeam_channel::Receiver<ClientCommand>,
        Entity,
        Entity,
    ) {
        use benilla_formats::SpellDisplay;
        use benilla_protocol::field::FIELD_OBJECT_TYPE;
        use benilla_session::net::NetEntity;
        use benilla_ui::script::UiScript;
        use std::collections::HashMap;
        const DEAD: u64 = 0xF130_0000_0000_00AA;
        let (mut world, _boar) = right_click_world();
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .unwrap();
        world.entity_mut(me).insert((
            Transform::default(),
            store(&[
                (FIELD_OBJECT_TYPE, 0x19),
                (F_HEALTH, 100),
                (F_MAXHEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_FLAGS, own_flags),
            ]),
        ));
        let (tx, rx) = crossbeam_channel::unbounded::<ClientCommand>();
        world.insert_resource(NetCommands(tx));
        world.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        world.init_resource::<crate::units::names::NameCache>();
        world.init_resource::<crate::ui_host::script::UiClock>();
        world.init_resource::<crate::frames::cast::UnitCasts>();
        world.init_resource::<crate::spell::PendingCast>();
        world.init_resource::<crate::spell::Cooldowns>();
        world.init_resource::<crate::spell::SpellModifiers>();
        world.init_resource::<crate::spell::SpellTargeting>();
        world.init_resource::<crate::spell::HeldForPick>();
        world.init_resource::<crate::frames::cast::PressEdges>();
        world.init_resource::<crate::spell::cast_target::AutoSelfCast>();
        world.init_resource::<crate::spell::cast_target::AutoDismount>();
        world.init_resource::<crate::frames::action::RefusalsSeen>();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(ME, me);
        world
            .resource_mut::<crate::frames::action::LearnedAbilities>()
            .skinning[0] = Some(skin);
        let mut spells = crate::frames::action::Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(HashMap::from([(
            skin,
            SpellDisplay {
                name: "Skinning".into(),
                targets: 0x402,
                range_index: u32::from(range_max.is_some()) * 4,
                attributes_ex2: 1,
                start_recovery_category: 133,
                start_recovery_ms: 1500,
                effects: [benilla_formats::SPELL_EFFECT_SKINNING, 0, 0],
                ..Default::default()
            },
        )]));
        if let Some(max) = range_max {
            spells.ranges = benilla_formats::SpellRangeCatalog::from_rows(HashMap::from([(
                4,
                benilla_formats::SpellRange {
                    min: 0.0,
                    max,
                    friendly_min: 0.0,
                    friendly_max: max,
                    flags: 0,
                },
            )]));
        }
        world.insert_resource(spells);
        let dead = world
            .spawn((
                Guid(DEAD),
                Transform::from_translation(at),
                NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                store(&[
                    (FIELD_OBJECT_TYPE, 0x09),
                    (F_HEALTH, 0),
                    (F_MAXHEALTH, 100),
                    (
                        benilla_protocol::field::FIELD_UNIT_FLAGS,
                        cursor_mode::UNIT_FLAG_SKINNABLE,
                    ),
                ]),
            ))
            .id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(DEAD, dead);
        *world.resource_mut::<PressPick>() = PressPick {
            hovered: Hovered {
                target: Some(dead),
                guid: Some(DEAD),
                distance: 2.0,
                ..Hovered::default()
            },
            cursor: WorldCursor {
                kind: cursor_mode::CursorKind::Skin,
                unable: false,
            },
            ..PressPick::default()
        };
        let vm = UiScript::new().unwrap();
        world.insert_non_send_resource(vm);
        (world, rx, me, dead)
    }

    /// The sent skin is an ordinary cast attempt at the body: its packet, `UNIT_SPELLCAST_SENT`,
    /// record, start visuals and selection update all run through the shared cast path.
    #[test]
    fn a_sent_skin_click_casts_through_the_shared_path() {
        use benilla_ui::script::UiScript;
        const SKIN: u32 = 8613;
        let (mut world, rx, me, _dead) = skin_click_world(0x8, SKIN);
        world
            .non_send_resource::<UiScript>()
            .run(
                r#"SEEN = {}
                   local l = CreateFrame('Frame')
                   l:RegisterEvent('UNIT_SPELLCAST_SENT')
                   l:RegisterEvent('ACTIONBAR_UPDATE_STATE')
                   l:SetScript('OnEvent', function(_, e, unit, name)
                       table.insert(SEEN, e .. ':' .. tostring(unit) .. ':' .. tostring(name))
                   end)"#,
            )
            .unwrap();
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.run_system_once(act_on_right_click).unwrap();
        world.flush();
        world.flush();
        let sent: Vec<ClientCommand> = rx.try_iter().collect();
        assert!(
            sent.iter().any(|c| matches!(
                c,
                ClientCommand::CastSpell {
                    spell_id: SKIN,
                    target: Some(guid),
                    ..
                } if *guid == 0xF130_0000_0000_00AA
            )),
            "the skin packet goes out at the body: {sent:?}"
        );
        let seen: String = world
            .non_send_resource::<UiScript>()
            .eval("return table.concat(SEEN, ',')")
            .unwrap();
        assert!(
            seen.starts_with("UNIT_SPELLCAST_SENT:player:Skinning,ACTIONBAR_UPDATE_STATE"),
            "the sent event, then the selection update: {seen}"
        );
        let records: Vec<_> = world
            .resource::<crate::spell::PendingCast>()
            .records()
            .iter()
            .map(|r| (r.spell_id, r.target))
            .collect();
        assert_eq!(
            records,
            vec![(SKIN, 0xF130_0000_0000_00AA)],
            "the sent skin files its record at the body"
        );
        assert!(
            world
                .get::<crate::units::creature_anim::Casting>(me)
                .is_some(),
            "the start visuals take the hidden cast state"
        );
    }

    /// A fleeing player's skin click is refused by the cast attempt's own rung (`0x80d154`) with
    /// the line and the cast's end, and sends no packet.
    #[test]
    fn a_fleeing_skin_click_refuses_through_the_shared_path() {
        use benilla_ui::script::UiScript;
        const SKIN: u32 = 8613;
        let (mut world, rx, _me, _dead) = skin_click_world(0x0080_0000, SKIN);
        world
            .non_send_resource::<UiScript>()
            .run(
                r#"SEEN = {}
                   local l = CreateFrame('Frame')
                   l:RegisterEvent('UNIT_SPELLCAST_FAILED')
                   l:SetScript('OnEvent', function(_, e, unit, name, _, n)
                       table.insert(SEEN, e .. ':' .. tostring(unit) .. ':' .. tostring(name) .. ':' .. tostring(n))
                   end)"#,
            )
            .unwrap();
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.run_system_once(act_on_right_click).unwrap();
        world.flush();
        world.flush();
        let sent: Vec<ClientCommand> = rx.try_iter().collect();
        assert!(
            !sent
                .iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { .. })),
            "no packet while fleeing: {sent:?}"
        );
        let seen: String = world
            .non_send_resource::<UiScript>()
            .eval("return table.concat(SEEN, ',')")
            .unwrap();
        assert_eq!(seen, "UNIT_SPELLCAST_FAILED:player:Skinning:1");
        assert!(
            world
                .resource::<crate::spell::PendingCast>()
                .records()
                .is_empty(),
            "the finish releases the refused record"
        );
    }

    /// Out of reach with Click to Move off, the skin click still runs the cast attempt at the
    /// body (`0x6d6fb4` -> `0x6d6fd3`): its range gate refuses with the line and one end.
    #[test]
    fn an_out_of_reach_skin_click_refuses_through_the_cast_attempt() {
        use benilla_ui::script::UiScript;
        const SKIN: u32 = 8613;
        let (mut world, rx, _me, _dead) =
            skin_click_world_at(0x8, SKIN, Vec3::new(10.0, 0.0, 0.0), Some(5.0));
        world.resource_mut::<PressPick>().cursor.unable = true;
        world
            .non_send_resource::<UiScript>()
            .run(
                r#"ERR_SPELL_OUT_OF_RANGE = 'Out of range.'
                   SEEN = {}
                   local l = CreateFrame('Frame')
                   for _, e in ipairs({'UI_ERROR_MESSAGE', 'UNIT_SPELLCAST_FAILED', 'ACTIONBAR_UPDATE_STATE'}) do l:RegisterEvent(e) end
                   l:SetScript('OnEvent', function(_, e, ...)
                       if e == 'UI_ERROR_MESSAGE' then
                           table.insert(SEEN, e .. ':' .. tostring((...)))
                       elseif e == 'UNIT_SPELLCAST_FAILED' then
                           local unit, name, _, n = ...
                           table.insert(SEEN, e .. ':' .. tostring(unit) .. ':' .. tostring(name) .. ':' .. tostring(n))
                       else
                           table.insert(SEEN, e)
                       end
                   end)"#,
            )
            .unwrap();
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.run_system_once(act_on_right_click).unwrap();
        world.flush();
        world.flush();
        let sent: Vec<ClientCommand> = rx.try_iter().collect();
        assert!(
            !sent
                .iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { .. })),
            "no packet out of reach: {sent:?}"
        );
        let seen: String = world
            .non_send_resource::<UiScript>()
            .eval("return table.concat(SEEN, ',')")
            .unwrap();
        assert_eq!(
            seen,
            "UI_ERROR_MESSAGE:Out of range.,UNIT_SPELLCAST_FAILED:player:Skinning:1,\
             ACTIONBAR_UPDATE_STATE"
        );
        assert!(
            world
                .resource::<crate::spell::PendingCast>()
                .records()
                .is_empty(),
            "the finish releases the refused record"
        );
    }

    /// `0x6d6ff9`-`0x6d701d`: the skin click's tail arms auto-loot from the auto-loot test after
    /// the cast and after the walk; the arrival's does neither.
    #[test]
    fn a_skin_click_arms_auto_loot_and_an_arrival_does_not() {
        use benilla_ui::bindings_xml::ModifiedClick;
        use benilla_ui::script::UiScript;
        const SKIN: u32 = 8613;
        const DEAD: u64 = 0xF130_0000_0000_00AA;
        let register = |world: &mut World, shift: bool| {
            let mut vm = world.non_send_resource_mut::<UiScript>();
            vm.register_modified_clicks(&[ModifiedClick {
                action: "AUTOLOOTTOGGLE".into(),
                default: "SHIFT".into(),
            }]);
            vm.set_modifiers(shift, false, false);
        };
        for (shift, want) in [(false, false), (true, true)] {
            let (mut world, rx, _me, _dead) = skin_click_world(0x8, SKIN);
            assert!(
                !world
                    .resource::<crate::frames::loot::LootConfig>()
                    .auto_loot
            );
            register(&mut world, shift);
            world
                .resource_mut::<Messages<WorldRightClick>>()
                .write(WorldRightClick);
            world.run_system_once(act_on_right_click).unwrap();
            world.flush();
            world.flush();
            assert!(rx
                .try_iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { .. })));
            assert_eq!(
                world
                    .resource::<crate::frames::loot::LootState>()
                    .auto_loot_armed(),
                want,
                "shift {shift}: the tail sets the flag from the auto-loot test"
            );
        }
        // Out of reach with Click to Move on: the walk starts and the tail still arms.
        let (mut world, rx, _me, _dead) =
            skin_click_world_at(0x8, SKIN, Vec3::new(10.0, 0.0, 0.0), Some(5.0));
        world.resource_mut::<crate::player::Approach>().enabled = true;
        world.resource_mut::<PressPick>().cursor.unable = true;
        register(&mut world, true);
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.run_system_once(act_on_right_click).unwrap();
        world.flush();
        world.flush();
        assert!(
            world.resource::<crate::player::Approach>().active(),
            "the skin walk starts"
        );
        assert!(rx
            .try_iter()
            .all(|c| !matches!(c, ClientCommand::CastSpell { .. })));
        assert!(
            world
                .resource::<crate::frames::loot::LootState>()
                .auto_loot_armed(),
            "the tail after the walk arms"
        );
        // The arrival passes no auto-loot flag (`0x71b330` pushes 0): nothing arms.
        let (mut world, rx, _me, _dead) = skin_click_world(0x8, SKIN);
        register(&mut world, true);
        world.resource_mut::<crate::player::Approach>().arrived =
            Some((crate::player::ApproachVerb::Skin, DEAD));
        world.run_system_once(act_on_arrival).unwrap();
        world.flush();
        world.flush();
        assert!(rx
            .try_iter()
            .any(|c| matches!(c, ClientCommand::CastSpell { .. })));
        assert!(
            !world
                .resource::<crate::frames::loot::LootState>()
                .auto_loot_armed(),
            "the arrival's skin runs no tail"
        );
    }

    /// A skin world with the dead creature at `level` and the skinning spell's first effect points
    /// `base`, at `at` with the optional range row.
    fn skin_level_world_at(
        level: u32,
        base: i32,
        at: Vec3,
        range_max: Option<f32>,
    ) -> (
        World,
        crossbeam_channel::Receiver<ClientCommand>,
        Entity,
        Entity,
    ) {
        use benilla_formats::SpellDisplay;
        use benilla_protocol::field::{FIELD_OBJECT_TYPE, FIELD_UNIT_FLAGS, FIELD_UNIT_LEVEL};
        const SKIN: u32 = 8613;
        let (mut world, rx, me, dead) = skin_click_world_at(0x8, SKIN, at, range_max);
        world.entity_mut(dead).insert(store(&[
            (FIELD_OBJECT_TYPE, 0x09),
            (F_HEALTH, 0),
            (F_MAXHEALTH, 100),
            (FIELD_UNIT_FLAGS, cursor_mode::UNIT_FLAG_SKINNABLE),
            (FIELD_UNIT_LEVEL, level),
        ]));
        world
            .resource_mut::<crate::frames::action::Spells>()
            .catalog = benilla_formats::SpellCatalog::from_displays(
            [(
                SKIN,
                SpellDisplay {
                    name: "Skinning".into(),
                    targets: 0x402,
                    range_index: u32::from(range_max.is_some()) * 4,
                    attributes_ex2: 1,
                    start_recovery_category: 133,
                    start_recovery_ms: 1500,
                    effects: [benilla_formats::SPELL_EFFECT_SKINNING, 0, 0],
                    effect_base_points: [base, 0, 0],
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
        );
        (world, rx, me, dead)
    }

    fn click_skin(world: &mut World) {
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.run_system_once(act_on_right_click).unwrap();
        world.flush();
        world.flush();
    }

    /// A short skinning skill click neither walks to the body nor arms auto-loot: the check
    /// returns before the walk and the skin tail (`0x731482`-`0x7314a8`).
    #[test]
    fn a_short_skinning_skill_click_walks_not_and_arms_no_auto_loot() {
        use benilla_ui::bindings_xml::ModifiedClick;
        use benilla_ui::script::UiScript;
        let (mut world, rx, _me, _dead) =
            skin_level_world_at(15, 48, Vec3::new(10.0, 0.0, 0.0), Some(5.0));
        world.resource_mut::<crate::player::Approach>().enabled = true;
        world.resource_mut::<PressPick>().cursor.unable = true;
        {
            let mut vm = world.non_send_resource_mut::<UiScript>();
            vm.register_modified_clicks(&[ModifiedClick {
                action: "AUTOLOOTTOGGLE".into(),
                default: "SHIFT".into(),
            }]);
            vm.set_modifiers(true, false, false);
        }
        click_skin(&mut world);
        let sent: Vec<_> = rx.try_iter().collect();
        assert!(
            sent.iter()
                .all(|c| !matches!(c, ClientCommand::CastSpell { .. })),
            "no cast: {sent:?}"
        );
        assert!(
            !world.resource::<crate::player::Approach>().active(),
            "no walk to the body"
        );
        assert!(
            !world
                .resource::<crate::frames::loot::LootState>()
                .auto_loot_armed(),
            "no auto-loot arm"
        );
        let lines = crate::frames::action::take_lines_in_turn();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].key, "ERR_USE_LOCKED_WITH_SPELL_KNOWN_SI");
        assert_eq!(lines[0].arg_s(), Some("Skinning"));
        assert_eq!(lines[0].arg_d(), Some(50));
    }

    /// A dead player's body skips the creature skill check (`0x7313be`-`0x7313cc`): even effect
    /// points short of the body's level still cast the insignia spell.
    #[test]
    fn a_dead_players_body_skips_the_skin_skill_check() {
        use benilla_formats::SpellDisplay;
        use benilla_protocol::field::{FIELD_OBJECT_TYPE, FIELD_UNIT_FLAGS, FIELD_UNIT_LEVEL};
        const SKIN: u32 = 8613;
        let (mut world, rx, _me, dead) = skin_click_world(0x8, SKIN);
        world.entity_mut(dead).insert(store(&[
            (FIELD_OBJECT_TYPE, 0x19),
            (F_HEALTH, 0),
            (F_MAXHEALTH, 100),
            (FIELD_UNIT_FLAGS, cursor_mode::UNIT_FLAG_SKINNABLE),
            (FIELD_UNIT_LEVEL, 30),
        ]));
        world
            .resource_mut::<crate::frames::action::LearnedAbilities>()
            .skin_player_corpse = Some(SKIN);
        world
            .resource_mut::<crate::frames::action::Spells>()
            .catalog = benilla_formats::SpellCatalog::from_displays(
            [(
                SKIN,
                SpellDisplay {
                    name: "Remove Insignia".into(),
                    targets: 0x200,
                    attributes_ex2: 1,
                    effects: [benilla_formats::SPELL_EFFECT_SKINNING, 0, 0],
                    effect_base_points: [-1, 0, 0],
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
        );
        click_skin(&mut world);
        let sent: Vec<_> = rx.try_iter().collect();
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { .. })),
            "the player body casts: {sent:?}"
        );
        assert!(
            crate::frames::action::take_lines_in_turn().is_empty(),
            "no skill message for a player body"
        );
    }

    /// A corpse click's world: the right-click world with the cast resources, the factions table,
    /// Remove Insignia learned and a pvp-insignia corpse of `race` carrying a trinket display word
    /// in `CORPSE_FIELD_ITEM + 13`, the slot `UNIT_FIELD_HEALTH` collides with. `player_template`
    /// is our `UNIT_FIELD_FACTIONTEMPLATE`.
    fn corpse_insignia_world(
        race: u8,
        player_template: u32,
        trinket: bool,
    ) -> (World, crossbeam_channel::Receiver<ClientCommand>, u64) {
        corpse_insignia_world_at(
            race,
            player_template,
            trinket,
            Vec3::new(2.0, 0.0, 0.0),
            None,
        )
    }

    /// [`corpse_insignia_world`] with the corpse at `at` and, for `Some(max)`, Remove Insignia's
    /// range row 7 of `0..=max` yd.
    fn corpse_insignia_world_at(
        race: u8,
        player_template: u32,
        trinket: bool,
        at: Vec3,
        range_max: Option<f32>,
    ) -> (World, crossbeam_channel::Receiver<ClientCommand>, u64) {
        use crate::spell::targeting::corpse_fixture as fx;
        use benilla_formats::SpellDisplay;
        use benilla_protocol::field::{
            FIELD_CORPSE_BYTES_1, FIELD_CORPSE_DYNAMIC_FLAGS, FIELD_CORPSE_FLAGS,
            FIELD_CORPSE_ITEM, FIELD_OBJECT_TYPE,
        };
        use benilla_session::net::NetEntity;
        use benilla_ui::script::UiScript;
        use std::collections::HashMap;
        const REMOVE_INSIGNIA: u32 = 22027;
        const CORPSE: u64 = 0xF101_0000_0000_002A;
        let (mut world, _boar) = right_click_world();
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .unwrap();
        world.entity_mut(me).insert((
            Transform::default(),
            store(&[
                (FIELD_OBJECT_TYPE, 0x19),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                (
                    benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE,
                    player_template,
                ),
            ]),
        ));
        let (tx, rx) = crossbeam_channel::unbounded::<ClientCommand>();
        world.insert_resource(NetCommands(tx));
        world.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        world.insert_resource(fx::factions());
        world.init_resource::<crate::units::names::NameCache>();
        world.init_resource::<crate::ui_host::script::UiClock>();
        world.init_resource::<crate::frames::cast::UnitCasts>();
        world.init_resource::<crate::spell::PendingCast>();
        world.init_resource::<crate::spell::Cooldowns>();
        world.init_resource::<crate::spell::SpellModifiers>();
        world.init_resource::<crate::spell::SpellTargeting>();
        world.init_resource::<crate::spell::HeldForPick>();
        world.init_resource::<crate::frames::cast::PressEdges>();
        world.init_resource::<crate::spell::cast_target::AutoSelfCast>();
        world.init_resource::<crate::spell::cast_target::AutoDismount>();
        world.init_resource::<crate::frames::action::RefusalsSeen>();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(ME, me);
        world
            .resource_mut::<crate::frames::action::LearnedAbilities>()
            .skin_player_corpse = Some(REMOVE_INSIGNIA);
        let mut spells = crate::frames::action::Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(HashMap::from([(
            REMOVE_INSIGNIA,
            SpellDisplay {
                name: "Remove Insignia".into(),
                targets: 0x200,
                range_index: u32::from(range_max.is_some()) * 7,
                attributes_ex2: 1,
                ..Default::default()
            },
        )]));
        if let Some(max) = range_max {
            spells.ranges = benilla_formats::SpellRangeCatalog::from_rows(HashMap::from([(
                7,
                benilla_formats::SpellRange {
                    min: 0.0,
                    max,
                    friendly_min: 0.0,
                    friendly_max: max,
                    flags: 0,
                },
            )]));
        }
        world.insert_resource(spells);
        let mut fields = vec![
            (FIELD_OBJECT_TYPE, 0x81),
            (FIELD_CORPSE_BYTES_1, u32::from(race) << 8),
            (FIELD_CORPSE_FLAGS, 0x20),
            (FIELD_CORPSE_DYNAMIC_FLAGS, 0),
        ];
        if trinket {
            fields.push((FIELD_CORPSE_ITEM + 13, 0x1234_5678));
        }
        let corpse = world
            .spawn((
                Guid(CORPSE),
                Transform::from_translation(at),
                NetEntity {
                    kind: benilla_protocol::EntityKind::Corpse,
                    display_id: None,
                    scale: 1.0,
                },
                store(&fields),
            ))
            .id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(CORPSE, corpse);
        *world.resource_mut::<PressPick>() = PressPick {
            hovered: Hovered {
                corpse: Some(corpse),
                corpse_guid: Some(CORPSE),
                distance: at.length(),
                ..Hovered::default()
            },
            cursor: WorldCursor {
                kind: cursor_mode::CursorKind::Skin,
                unable: false,
            },
            ..PressPick::default()
        };
        let vm = UiScript::new().unwrap();
        world.insert_non_send_resource(vm);
        (world, rx, CORPSE)
    }

    /// A pvp-insignia corpse click binds through the target bind's corpse arm (`0x80c1e5`-`0x80c27f`):
    /// `CastSpellCorpse` with the enemy bit and guid, even with `CORPSE_FIELD_ITEM + 13` set.
    #[test]
    fn a_corpse_insignia_click_sends_the_corpse_arm() {
        use crate::spell::targeting::corpse_fixture as fx;
        use benilla_protocol::messages::CorpseTarget;
        for trinket in [false, true] {
            let (mut world, rx, corpse) = corpse_insignia_world(fx::ORC, 1, trinket);
            world
                .resource_mut::<Messages<WorldRightClick>>()
                .write(WorldRightClick);
            world.run_system_once(act_on_right_click).unwrap();
            world.flush();
            world.flush();
            let sent: Vec<ClientCommand> = rx.try_iter().collect();
            assert!(
                sent.iter().any(|c| matches!(
                    c,
                    ClientCommand::CastSpellCorpse {
                        spell_id: 22027,
                        target: CorpseTarget::Enemy,
                        corpse_guid,
                        ..
                    } if *corpse_guid == corpse
                )),
                "the corpse arm's packet goes out: {sent:?}"
            );
            assert!(
                !sent
                    .iter()
                    .any(|c| matches!(c, ClientCommand::CastSpell { .. })),
                "never the unit shape: {sent:?}"
            );
            assert!(
                !world.resource::<crate::spell::SpellTargeting>().active(),
                "no cursor is raised"
            );
            let records: Vec<_> = world
                .resource::<crate::spell::PendingCast>()
                .records()
                .iter()
                .map(|r| (r.spell_id, r.target))
                .collect();
            assert_eq!(
                records,
                vec![(22027, corpse)],
                "the record names the corpse"
            );
        }
    }

    /// The assist refusal ahead of the corpse skin (`0x7060f3`-`0x7060fa`): a corpse the player can
    /// assist takes no skin cast and raises nothing.
    #[test]
    fn a_friendly_corpse_insignia_click_is_refused_before_the_skin() {
        use crate::spell::targeting::corpse_fixture as fx;
        let (mut world, rx, _corpse) = corpse_insignia_world(fx::HUMAN, 1, true);
        world
            .resource_mut::<Messages<WorldRightClick>>()
            .write(WorldRightClick);
        world.run_system_once(act_on_right_click).unwrap();
        world.flush();
        world.flush();
        let sent: Vec<ClientCommand> = rx.try_iter().collect();
        assert!(sent.is_empty(), "no packet: {sent:?}");
        assert!(world
            .resource::<crate::spell::PendingCast>()
            .records()
            .is_empty());
        assert!(!world.resource::<crate::spell::SpellTargeting>().active());
    }

    /// A 10 yd insignia row reaches 13 yd (`0x6d6f62`, `0x7ff5fa`-`0x7ff61f`): the click casts inside that and walks to 0.9 of it from beyond (`0x71b51c`).
    #[test]
    fn a_corpse_skin_reads_its_padded_range_for_reach_and_stop() {
        use crate::spell::targeting::corpse_fixture as fx;
        const PADDED: f32 = 13.0;
        let click = |at: Vec3, walk: bool| {
            let (mut world, rx, _) = corpse_insignia_world_at(fx::ORC, 1, false, at, Some(10.0));
            world.resource_mut::<crate::player::Approach>().enabled = walk;
            // The cursor's own lookup passes no target, so past the raw 10 yd it grays.
            world.resource_mut::<PressPick>().cursor.unable = true;
            world
                .resource_mut::<Messages<WorldRightClick>>()
                .write(WorldRightClick);
            world.run_system_once(act_on_right_click).unwrap();
            world.flush();
            world.flush();
            let sent: Vec<ClientCommand> = rx.try_iter().collect();
            let cast = sent
                .iter()
                .any(|c| matches!(c, ClientCommand::CastSpellCorpse { .. }));
            let stop = world.resource::<crate::player::Approach>().stop_distance();
            (cast, stop)
        };
        // Click to Move on, inside the pad: casts at once, no walk.
        assert_eq!(click(Vec3::new(11.5, 0.0, 0.0), true), (true, None));
        // Past the pad: walks, stopping at 0.9 of the padded range.
        let (cast, stop) = click(Vec3::new(14.0, 0.0, 0.0), true);
        assert!(!cast, "past the pad no packet goes out");
        let stop = stop.expect("the walk starts past the pad");
        assert!(
            (stop - 0.9 * PADDED).abs() < 1e-4,
            "the stop is 0.9 * padded: {stop}"
        );
        // Click to Move off: inside the pad the cast goes out, past the pad the cast attempt refuses.
        assert_eq!(click(Vec3::new(11.5, 0.0, 0.0), false), (true, None));
        assert_eq!(click(Vec3::new(14.0, 0.0, 0.0), false), (false, None));
    }

    #[test]
    fn only_a_mailbox_or_the_column_keeps_a_rider_mounted() {
        assert!(go_usable_mounted(cursor_mode::GO_TYPE_MAILBOX, false));
        assert!(!go_usable_mounted(cursor_mode::GO_TYPE_BARBER_CHAIR, true));
        assert!(go_usable_mounted(10, true));
        assert!(!go_usable_mounted(3, false));
    }

    /// The arrival's use is the use alone: no loot close (`0x71b1e0` calls `0x70f680`).
    #[test]
    fn an_arrival_use_closes_no_loot() {
        const LOOTED: u64 = 0xF110_0000_0000_0077;
        let (mut world, _vendor, rx) = walking_world(Vec3::new(14.0, 0.0, 0.0), true);
        spawn_chest(&mut world, Vec3::new(0.0, 0.0, -2.0));
        world
            .resource_mut::<crate::frames::loot::LootState>()
            .open_for_test(LOOTED, 3, 0, Vec::new());
        world.resource_mut::<crate::frames::loot::LootLatch>().0 = Some(LOOTED);
        world.resource_mut::<crate::player::Approach>().arrived =
            Some((crate::player::ApproachVerb::Use, CHEST));
        world.run_system_once(act_on_arrival).unwrap();
        assert_eq!(
            world.resource::<crate::frames::loot::LootState>().source(),
            Some(LOOTED)
        );
        assert!(rx
            .try_iter()
            .any(|c| matches!(c, ClientCommand::GameObjUse { .. })));
    }

    /// The owed verb runs only once no `0x20ff` bit is left, and the cell stays armed until then.
    #[test]
    fn a_verb_owed_on_arrival_waits_for_a_word_with_no_move_bit() {
        use crate::player::ApproachVerb;
        use crate::units::creature_anim::move_flags as f;
        for (verb, guid) in [(ApproachVerb::Loot, BODY), (ApproachVerb::Talk, VENDOR)] {
            let (mut world, _body, _corpse, rx) = loot_world(2.0, f::FALLING, true);
            world.resource_mut::<crate::player::Approach>().arrived = Some((verb, guid));
            world.run_system_once(act_on_arrival).unwrap();
            assert_eq!(rx.try_iter().count(), 0, "{verb:?} mid-air");
            assert_eq!(
                world.resource::<crate::player::Approach>().arrived,
                Some((verb, guid)),
                "{verb:?} stays owed"
            );
            world.insert_resource(crate::player::Player::with_move_flags(MoveFlags::empty()));
            world.run_system_once(act_on_arrival).unwrap();
            let sent: Vec<ClientCommand> = rx.try_iter().collect();
            assert!(
                match verb {
                    ApproachVerb::Loot =>
                        matches!(sent.as_slice(), [ClientCommand::Loot { guid: BODY }]),
                    _ => matches!(
                        sent.as_slice(),
                        [ClientCommand::ListInventory { guid: VENDOR }]
                    ),
                },
                "{verb:?} landed: {sent:?}"
            );
            assert!(world
                .resource::<crate::player::Approach>()
                .arrived
                .is_none());
        }
    }

    /// `#1035` (`InteractUnit`, `0x527f00` -> `0x520190`, `0x5277b0`): covers token (`"target"`)
    /// and the empty name, name (prefix & exact, including GameObjects, untrimmed), `"mouseover"`
    /// (`MouseoverGuid`), missing object, and tainted caller.
    #[test]
    fn interact_unit_covers_token_name_go_mouseover_missing_and_taint() {
        use benilla_protocol::field::{
            FIELD_CORPSE_DYNAMIC_FLAGS, FIELD_GAMEOBJECT_BYTES_1, FIELD_OBJECT_ENTRY,
            FIELD_OBJECT_TYPE, FIELD_UNIT_NPC_FLAGS,
        };
        use benilla_protocol::EntityKind;
        use benilla_session::net::NetEntity;
        use benilla_ui::script::UiScript;

        const VENDOR_GUID: u64 = 0xF130_0000_0001_0001;
        const GOSSIP_GUID: u64 = 0xF130_0000_0002_0001;
        const CHEST_GUID: u64 = 0xF110_0000_0003_0001;
        const CORPSE_GUID: u64 = 0xF101_0000_0000_0001;

        let (mut world, _me) = right_click_world();
        // Give `SelfPlayer` a transform and live store at origin so range & cursor checks pass.
        let self_e = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .unwrap();
        world.entity_mut(self_e).insert((
            Transform::from_xyz(0.0, 0.0, 0.0),
            store(&[
                (FIELD_OBJECT_TYPE, 0x19),
                (F_HEALTH, 100),
                (F_MAXHEALTH, 100),
            ]),
        ));
        let (tx, rx) = crossbeam_channel::unbounded::<ClientCommand>();
        world.insert_resource(NetCommands(tx));
        world.init_resource::<crate::units::names::NameCache>();
        world.init_resource::<crate::frames::party::GroupState>();
        world.init_resource::<MouseoverGuid>();

        let vm = UiScript::new().unwrap();
        world.insert_non_send_resource(vm);

        // Vendor NPC (UNIT_NPC_FLAG_VENDOR = 0x80) at 2 yd.
        let vendor = world
            .spawn((
                NetEntity {
                    kind: EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                Guid(VENDOR_GUID),
                Transform::from_xyz(2.0, 0.0, 0.0),
                store(&[
                    (FIELD_OBJECT_TYPE, 0x09),
                    (FIELD_OBJECT_ENTRY, 1),
                    (F_HEALTH, 100),
                    (F_MAXHEALTH, 100),
                    (FIELD_UNIT_NPC_FLAGS, 0x80),
                ]),
            ))
            .id();
        // Gossip NPC (UNIT_NPC_FLAG_GOSSIP = 0x1) at 2 yd.
        let gossip = world
            .spawn((
                NetEntity {
                    kind: EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                Guid(GOSSIP_GUID),
                Transform::from_xyz(0.0, 0.0, -2.0),
                store(&[
                    (FIELD_OBJECT_TYPE, 0x09),
                    (FIELD_OBJECT_ENTRY, 2),
                    (F_HEALTH, 100),
                    (F_MAXHEALTH, 100),
                    (FIELD_UNIT_NPC_FLAGS, 0x01),
                ]),
            ))
            .id();
        // Usable chest GameObject (type 3 = CHEST in byte 1 of GAMEOBJECT_BYTES_1) at 2 yd.
        let chest = world
            .spawn((
                NetEntity {
                    kind: EntityKind::GameObject,
                    display_id: None,
                    scale: 1.0,
                },
                Guid(CHEST_GUID),
                Transform::from_xyz(-2.0, 0.0, 0.0),
                store(&[
                    (FIELD_OBJECT_TYPE, 0x21),
                    (FIELD_OBJECT_ENTRY, 3),
                    (FIELD_GAMEOBJECT_BYTES_1, 3 << 8),
                ]),
            ))
            .id();
        // Lootable corpse object at 2 yd.
        let corpse = world
            .spawn((
                NetEntity {
                    kind: EntityKind::Corpse,
                    display_id: None,
                    scale: 1.0,
                },
                Guid(CORPSE_GUID),
                Transform::from_xyz(0.0, 0.0, 2.0),
                store(&[(FIELD_OBJECT_TYPE, 0x81), (FIELD_CORPSE_DYNAMIC_FLAGS, 0x1)]),
            ))
            .id();
        {
            let index = &mut world.resource_mut::<benilla_session::net::GuidIndex>().0;
            index.insert(VENDOR_GUID, vendor);
            index.insert(GOSSIP_GUID, gossip);
            index.insert(CHEST_GUID, chest);
            index.insert(CORPSE_GUID, corpse);
        }
        {
            let mut names = world.resource_mut::<crate::units::names::NameCache>();
            names.insert_creature(
                1,
                Some(crate::units::names::CreatureRecord {
                    name: "Brother Danil".into(),
                    ..Default::default()
                }),
            );
            names.insert_creature(
                2,
                Some(crate::units::names::CreatureRecord {
                    name: "Marshal McBride".into(),
                    ..Default::default()
                }),
            );
        }
        world
            .resource_mut::<crate::game_world::go_templates::GameObjectTemplates>()
            .insert(3, 3, 0, "Battered Chest".into(), &[0; 24]);

        let eval_opt = |world: &mut World, code: &str| -> Option<i64> {
            crate::ui_host::script::safe_world::lend(world, |s| s.eval(code).unwrap()).unwrap()
        };

        // 1. Token `"target"` interacts with the selected vendor and returns 1.
        world.resource_mut::<Selection>().target = Some(vendor);
        world.resource_mut::<Selection>().guid = Some(VENDOR_GUID);
        assert_eq!(
            eval_opt(&mut world, r#"return InteractUnit("target")"#),
            Some(1)
        );
        assert!(
            rx.try_iter()
                .any(|c| matches!(c, ClientCommand::ListInventory { guid } if guid == VENDOR_GUID)),
            "target vendor opens inventory"
        );
        // The empty name is the target too (`0x5201d8`).
        assert_eq!(eval_opt(&mut world, r#"return InteractUnit("")"#), Some(1));
        assert!(
            rx.try_iter()
                .any(|c| matches!(c, ClientCommand::ListInventory { guid } if guid == VENDOR_GUID)),
            "the empty name opens the target's inventory"
        );

        // 2. Name (prefix vs exact) interacts with gossip NPC and returns 1.
        assert_eq!(
            eval_opt(&mut world, r#"return InteractUnit("Marshal", true)"#),
            None,
            "exact flag rejects prefix"
        );
        assert!(rx.try_iter().next().is_none());
        assert_eq!(
            eval_opt(
                &mut world,
                r#"return InteractUnit("Marshal McBride", true)"#
            ),
            Some(1)
        );
        assert!(
            rx.try_iter()
                .any(|c| matches!(c, ClientCommand::GossipHello { guid } if guid == GOSSIP_GUID)),
            "exact name opens gossip"
        );

        // 3. GameObject by name (`0x520190`, typemask 0x1) uses the chest and returns 1.
        assert_eq!(
            eval_opt(&mut world, r#"return InteractUnit("Battered")"#),
            Some(1)
        );
        assert!(
            rx.try_iter()
                .any(|c| matches!(c, ClientCommand::GameObjUse { guid } if guid == CHEST_GUID)),
            "GameObject matched by name is used"
        );

        // 4. `"mouseover"` (`[0xbd07a0]`) interacts with hovered object and returns 1.
        world.resource_mut::<MouseoverGuid>().0 = Some(CHEST_GUID);
        assert_eq!(
            eval_opt(&mut world, r#"return InteractUnit("MouseOver")"#),
            Some(1)
        );
        assert!(rx
            .try_iter()
            .any(|c| matches!(c, ClientCommand::GameObjUse { guid } if guid == CHEST_GUID)));

        // A tracked corpse is looted (`0x5277b0` takes any object type), and nothing is selected.
        world.resource_mut::<MouseoverGuid>().0 = Some(CORPSE_GUID);
        assert_eq!(
            eval_opt(&mut world, r#"return InteractUnit("mouseover")"#),
            Some(1)
        );
        assert!(rx
            .try_iter()
            .any(|c| matches!(c, ClientCommand::Loot { guid } if guid == CORPSE_GUID)));
        assert_eq!(world.resource::<Selection>().guid, Some(GOSSIP_GUID));

        // A dead unit at 3 yd outranks the chest at 110 yd: 10000 on the squared distance
        // (`0x5200dd`).
        world.entity_mut(vendor).insert((
            Transform::from_xyz(3.0, 0.0, 0.0),
            store(&[
                (FIELD_OBJECT_TYPE, 0x09),
                (FIELD_OBJECT_ENTRY, 1),
                (F_HEALTH, 0),
                (F_MAXHEALTH, 100),
            ]),
        ));
        world
            .entity_mut(chest)
            .insert(Transform::from_xyz(-110.0, 0.0, 0.0));
        assert_eq!(eval_opt(&mut world, r#"return InteractUnit("B")"#), Some(1));
        assert!(rx
            .try_iter()
            .any(|c| matches!(c, ClientCommand::SetSelection { guid } if guid == VENDOR_GUID)));

        // 5. Missing object and empty `"target"` return nil and send nothing.
        world.resource_mut::<Selection>().target = None;
        world.resource_mut::<Selection>().guid = None;
        assert_eq!(
            eval_opt(&mut world, r#"return InteractUnit("target")"#),
            None
        );
        assert_eq!(
            eval_opt(&mut world, r#"return InteractUnit("NoSuchNpc")"#),
            None
        );
        // The name is matched as given: a leading space matches nothing (`0x52029d`).
        assert_eq!(
            eval_opt(&mut world, r#"return InteractUnit(" Marshal")"#),
            None
        );
        assert!(rx.try_iter().next().is_none());

        // 6. Tainted caller fires blocked feedback and sends nothing.
        let tainted_count: i64 = crate::ui_host::script::safe_world::lend(&mut world, |s| {
            s.with_addon_owner("EvilAddon", || {
                s.eval(r##"return select("#", InteractUnit("Marshal McBride"))"##)
            })
            .unwrap()
        })
        .unwrap();
        assert_eq!(tainted_count, 0);
        assert!(rx.try_iter().next().is_none());
    }

    /// The setter hands a GameObject or corpse to a targeting cursor (`0x524cdd` -> `0x80bc80`)
    /// ahead of the object's right click (`0x52780c`); a word that cannot take it stays up and the
    /// right click still runs.
    #[test]
    fn an_interact_unit_hands_a_gameobject_or_corpse_to_the_targeting_cursor() {
        use crate::spell::targeting::corpse_fixture as fx;
        use benilla_protocol::field::{
            FIELD_CORPSE_BYTES_1, FIELD_CORPSE_DYNAMIC_FLAGS, FIELD_GAMEOBJECT_BYTES_1,
            FIELD_OBJECT_TYPE,
        };
        use benilla_protocol::EntityKind;
        use benilla_session::net::NetEntity;

        const CHEST: u64 = 0xF110_0000_0003_0001;
        const OPENING: u32 = 3365;

        // (the standing word and spell, whether a corpse is the object, whether it takes it)
        for (word, spell, on_corpse, takes) in [
            (0x4800, OPENING, false, true),
            (0x8000, fx::RESURRECTION, true, true),
            (0x0002, OPENING, false, false),
            (0x4800, OPENING, true, false),
        ] {
            let (mut world, _) = right_click_world();
            let me = world
                .query_filtered::<Entity, With<SelfPlayer>>()
                .single(&world)
                .unwrap();
            let mut caster = fx::caster(1.5);
            caster.0.merge(benilla_protocol::ObjectFields::from_pairs(&[
                (FIELD_OBJECT_TYPE, 0x19),
                (F_HEALTH, 100),
                (F_MAXHEALTH, 100),
            ]));
            world.entity_mut(me).insert((Transform::default(), caster));
            let (tx, rx) = crossbeam_channel::unbounded::<ClientCommand>();
            world.insert_resource(NetCommands(tx));
            world.insert_resource(fx::factions());
            world.insert_resource(fx::spells());
            world.insert_resource(benilla_session::net::Reputations::default());
            world.init_resource::<crate::spell::PendingCast>();
            world.init_resource::<crate::spell::Cooldowns>();
            world.init_resource::<crate::spell::SpellModifiers>();
            world.init_resource::<crate::spell::HeldForPick>();
            world.init_resource::<crate::spell::SpellTargeting>();
            world.init_resource::<crate::frames::action::RefusalsSeen>();
            world.init_resource::<crate::frames::cast::PressEdges>();

            let (kind, guid, fields) = if on_corpse {
                (
                    EntityKind::Corpse,
                    fx::CORPSE,
                    store(&[
                        (FIELD_OBJECT_TYPE, 0x81),
                        (FIELD_CORPSE_BYTES_1, u32::from(fx::HUMAN) << 8),
                        (FIELD_CORPSE_DYNAMIC_FLAGS, 0x1),
                    ]),
                )
            } else {
                (
                    EntityKind::GameObject,
                    CHEST,
                    store(&[
                        (FIELD_OBJECT_TYPE, 0x21),
                        (FIELD_GAMEOBJECT_BYTES_1, 3 << 8),
                    ]),
                )
            };
            let object = world
                .spawn((
                    NetEntity {
                        kind,
                        display_id: None,
                        scale: 1.0,
                    },
                    Guid(guid),
                    Transform::from_xyz(2.0, 0.0, 0.0),
                    fields,
                ))
                .id();
            world
                .resource_mut::<benilla_session::net::GuidIndex>()
                .0
                .insert(guid, object);
            world.resource_mut::<crate::spell::SpellTargeting>().enter(
                spell,
                crate::spell::CastCommit::Spell,
                word,
            );

            right_click_entity_in_call(&mut world, object);

            let sent: Vec<ClientCommand> = rx.try_iter().collect();
            let case = format!("word {word:#x}, corpse {on_corpse}: {sent:?}");
            let used = |c: &ClientCommand| match c {
                ClientCommand::GameObjUse { guid: g } | ClientCommand::Loot { guid: g } => {
                    *g == guid
                }
                _ => false,
            };
            if takes {
                let [cast, then] = sent.as_slice() else {
                    panic!("the cast, then the right click: {case}");
                };
                assert!(
                    match cast {
                        ClientCommand::CastSpellGameObject { go_guid, .. } => *go_guid == guid,
                        ClientCommand::CastSpellCorpse { corpse_guid, .. } => *corpse_guid == guid,
                        _ => false,
                    },
                    "{case}"
                );
                assert!(used(then), "{case}");
            } else {
                assert!(matches!(sent.as_slice(), [only] if used(only)), "{case}");
            }
            assert_eq!(
                world.resource::<crate::spell::SpellTargeting>().active(),
                !takes,
                "{case}"
            );
            assert_eq!(world.resource::<Selection>().guid, None, "{case}");
        }
    }

    /// The level's skill at the bracket edges (`0x731462`, `0x73146e`): 1 through level 10, twice
    /// the points over 50 through 19, five a level from 20; the requirement itself passes
    /// (`0x731480`) and one point under shows it, `base + 1` points from `base`.
    #[test]
    fn a_skin_clicks_required_skill_turns_at_levels_ten_and_twenty() {
        for (level, required) in [
            (5u32, 1i32),
            (10, 1),
            (11, 10),
            (15, 50),
            (19, 90),
            (20, 100),
            (30, 150),
            (80, 400),
        ] {
            for (points, passes) in [
                (required - 1, false),
                (required, true),
                (required + 1, true),
            ] {
                // A lone base point reads as `base + 1` points.
                let (mut world, rx, _me, _dead) =
                    skin_level_world_at(level, points - 1, Vec3::new(2.0, 0.0, 0.0), None);
                click_skin(&mut world);
                let cast = rx
                    .try_iter()
                    .any(|c| matches!(c, ClientCommand::CastSpell { .. }));
                let shown: Vec<_> = crate::frames::action::take_lines_in_turn()
                    .iter()
                    .map(|l| (l.key, l.arg_d()))
                    .collect();
                let expect = if passes {
                    vec![]
                } else {
                    vec![(
                        "ERR_USE_LOCKED_WITH_SPELL_KNOWN_SI",
                        Some(i64::from(required)),
                    )]
                };
                assert_eq!((cast, shown), (passes, expect), "level {level}: {points}");
            }
        }
    }

    /// A skinning spell with no Spell.dbc row reads 0 points (`0x731408`, `0x731431`) and refuses
    /// for the level's skill like any short spell.
    #[test]
    fn a_skin_click_without_a_spell_row_refuses() {
        let (mut world, rx, _me, _dead) =
            skin_level_world_at(30, 200, Vec3::new(2.0, 0.0, 0.0), None);
        world
            .resource_mut::<crate::frames::action::Spells>()
            .catalog =
            benilla_formats::SpellCatalog::from_displays(std::collections::HashMap::new());
        click_skin(&mut world);
        let cast = rx
            .try_iter()
            .any(|c| matches!(c, ClientCommand::CastSpell { .. }));
        let lines = crate::frames::action::take_lines_in_turn();
        assert!(!cast, "no cast without a spell row");
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0].key, "ERR_USE_LOCKED_WITH_SPELL_KNOWN_SI");
        assert_eq!(lines[0].arg_d(), Some(150));
    }

    /// The skinning points come from whichever effect is `0x5f` (`0x731420`-`0x73142f`), and a spell
    /// with none has 0 (`0x7313f1`), short of any level's skill.
    #[test]
    fn a_skin_click_reads_the_points_of_the_skinning_effect() {
        const SKIN: u32 = 8613;
        const SKINNING: u32 = benilla_formats::SPELL_EFFECT_SKINNING;
        for (effects, points, passes) in [
            ([3, SKINNING, 0], [0, 149, 0], true),
            ([3, SKINNING, 0], [149, 0, 0], false),
            ([3, 0, SKINNING], [0, 0, 149], true),
            ([3, 3, 3], [149, 149, 149], false),
        ] {
            let (mut world, rx, _me, _dead) =
                skin_level_world_at(30, 0, Vec3::new(2.0, 0.0, 0.0), None);
            world
                .resource_mut::<crate::frames::action::Spells>()
                .catalog = benilla_formats::SpellCatalog::from_displays(
                [(
                    SKIN,
                    benilla_formats::SpellDisplay {
                        name: "Skinning".into(),
                        targets: 0x402,
                        effects,
                        effect_base_points: points,
                        ..Default::default()
                    },
                )]
                .into_iter()
                .collect(),
            );
            click_skin(&mut world);
            let cast = rx
                .try_iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { .. }));
            let lines = crate::frames::action::take_lines_in_turn().len();
            assert_eq!(
                (cast, lines),
                (passes, usize::from(!passes)),
                "{effects:?} {points:?}"
            );
        }
    }

    /// The real skinning spell's points follow the player's own skill (`0x73144b` -> `0x8016c0`): at
    /// 150 a level 30 beast is skinned, at 145 the line names 150.
    #[test]
    fn a_skin_click_weighs_the_players_skinning_skill() {
        use benilla_protocol::field as p;
        const SKINNING_LINE: u32 = 393;
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let lines = std::sync::Arc::new(
            benilla_formats::load_skill_line_catalog(&mut chain).expect("skill lines"),
        );
        for (skill, passes) in [(150u32, true), (145, false)] {
            let (mut world, rx, me, _dead) =
                skin_level_world_at(30, 0, Vec3::new(2.0, 0.0, 0.0), None);
            world
                .resource_mut::<crate::frames::action::Spells>()
                .catalog = benilla_formats::load_spell_catalog(&mut chain).expect("spells");
            world.insert_resource(crate::frames::spellbook::SkillLines {
                catalog: lines.clone(),
            });
            world.entity_mut(me).insert(store(&[
                (p::FIELD_OBJECT_TYPE, 0x19),
                (F_HEALTH, 100),
                (F_MAXHEALTH, 100),
                (p::FIELD_UNIT_FLAGS, 0x8),
                (p::FIELD_UNIT_LEVEL, 80),
                // A human warrior.
                (p::FIELD_UNIT_BYTES_0, 0x0101),
                (
                    benilla_protocol::messages::FIELD_PLAYER_SKILL_INFO_1_1,
                    SKINNING_LINE,
                ),
                (
                    benilla_protocol::messages::FIELD_PLAYER_SKILL_INFO_1_1 + 1,
                    skill | 450 << 16,
                ),
            ]));
            click_skin(&mut world);
            let _ = rx.try_iter().count();
            let shown: Vec<_> = crate::frames::action::take_lines_in_turn()
                .iter()
                .filter(|l| l.key == "ERR_USE_LOCKED_WITH_SPELL_KNOWN_SI")
                .map(|l| l.arg_d())
                .collect();
            let expect = if passes { vec![] } else { vec![Some(150)] };
            assert_eq!(shown, expect, "skill {skill}");
        }
    }

    /// A corpse click's reach takes the range pair of the spell's own kind (`0x801692`-`0x8016a2`):
    /// 11.5 yd is inside the helpful spell's padded 10 yd row and outside the harmful spell's 5.
    #[test]
    fn a_corpse_click_reaches_by_the_spells_own_kind() {
        use crate::spell::targeting::corpse_fixture as fx;
        use benilla_formats::SpellDisplay;
        const REMOVE_INSIGNIA: u32 = 22027;
        let harmful = || SpellDisplay {
            name: "Remove Insignia".into(),
            targets: 0x200,
            range_index: 7,
            attributes_ex2: 1,
            ..Default::default()
        };
        let helpful = SpellDisplay {
            // A friendly unit's implicit target.
            effect_implicit_target_a: [21, 0, 0],
            ..harmful()
        };
        assert!(helpful.is_helpful());
        assert!(!harmful().is_helpful());
        for (def, walks) in [(helpful, false), (harmful(), true)] {
            let at = Vec3::new(11.5, 0.0, 0.0);
            let (mut world, _rx, _) = corpse_insignia_world_at(fx::ORC, 1, false, at, Some(10.0));
            let mut spells = world.resource_mut::<crate::frames::action::Spells>();
            spells.catalog = benilla_formats::SpellCatalog::from_displays(
                [(REMOVE_INSIGNIA, def)].into_iter().collect(),
            );
            spells.ranges = benilla_formats::SpellRangeCatalog::from_rows(
                [(
                    7,
                    benilla_formats::SpellRange {
                        min: 0.0,
                        max: 5.0,
                        friendly_min: 0.0,
                        friendly_max: 10.0,
                        flags: 0,
                    },
                )]
                .into_iter()
                .collect(),
            );
            world.resource_mut::<crate::player::Approach>().enabled = true;
            world.resource_mut::<PressPick>().cursor.unable = true;
            click_skin(&mut world);
            assert_eq!(
                world.resource::<crate::player::Approach>().active(),
                walks,
                "walks {walks}"
            );
        }
    }
}
