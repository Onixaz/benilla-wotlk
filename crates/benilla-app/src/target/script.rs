//! The selection calls of the script call stream ([`crate::ui_host::script_calls`]), each committed
//! through the one SetSelection path when its turn comes, so a later call in the same pass reads
//! it.

use bevy::prelude::*;

use benilla_ui::script::{SelectionRequest, UiScript};

use crate::ui_host::script::live::UiEvents;

use super::by_name::{self, ByNameScan, SelectCommit};
use super::scan;

/// Everything the selection calls read and write.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ScriptSelect<'w, 's> {
    /// The app's unit-token resolver. The VM's own reads the same grammar
    /// ([`benilla_ui::script::parse_unit_token`]), so `TargetUnit("party1target")` and
    /// `CheckInteractDistance("party1target", …)` name the same unit.
    tokens: crate::windows::unit::UnitTokens<'w, 's>,
    /// `TargetDirection*`'s latch (`[0xbd07d8]`), optional for minimal test worlds.
    directional: Option<ResMut<'w, scan::DirectionalTarget>>,
    /// The player's four totem slots (`[0xbd0b00]`), for `TargetTotem` (`0x5262e0`).
    totems: Option<Res<'w, crate::windows::totem::Totems>>,
    /// The SetSelection tail shared with the world click, `/target` and `/assist`, classification
    /// included.
    commit: SelectCommit<'w, 's>,
    by_name: ByNameScan<'w, 's>,
    /// The TAB cycler's inputs, for the `TargetNearest*` calls.
    scan: scan::TargetScan<'w, 's>,
    history: ResMut<'w, scan::TabHistory>,
    time: Res<'w, Time>,
    /// A questgiver GameObject's use from `DeclineQuest`, its right-click (`0x711140`).
    interacts: Option<MessageWriter<'w, super::Interact>>,
    index: Res<'w, benilla_session::net::GuidIndex>,
}

/// `AssistUnit`'s and `FollowUnit`'s line for a unit they cannot use: an empty or `"target"` token
/// (`0x9fc4a0`) shows `ERR_GENERIC_NO_TARGET`, any other `ERR_UNIT_NOT_FOUND`.
pub(super) fn unit_miss_key(token: &str) -> &'static str {
    if token.is_empty() || token.eq_ignore_ascii_case("target") {
        "ERR_GENERIC_NO_TARGET"
    } else {
        "ERR_UNIT_NOT_FOUND"
    }
}

impl ScriptSelect<'_, '_> {
    /// A questgiver GameObject's right-click from `DeclineQuest` (`0x58ceb2` -> `0x711140`), classified as a press over it.
    pub(crate) fn interact_object(&mut self, guid: u64) {
        if let (Some(&entity), Some(out)) = (self.index.0.get(&guid), self.interacts.as_mut()) {
            out.write(super::Interact(entity));
        }
    }

    /// `TargetUnit`, `TargetLastEnemy` and `TargetLastFriend` share the reference's helper
    /// (`0x5259e0`): a held unit, else a group member or pet by its guid alone, is committed;
    /// anything else is a no-op, never a deselect. An unheld pick plays its select sound
    /// (`0x524eef`), in turn on `ui` with the setter's raises.
    pub(crate) fn select(
        &mut self,
        request: SelectionRequest,
        script: &UiScript,
        ui: &mut UiEvents,
    ) {
        match request {
            SelectionRequest::Unit(token) => {
                let guid = self.tokens.guid_of(
                    &token,
                    self.commit.selection.as_ref(),
                    crate::windows::unit::VmUnits::of(script),
                );
                if let Some(guid) = guid {
                    self.target_if_valid(guid, ui);
                }
            }
            // The token resolve, then the shared tail. A basis the object manager does not hold
            // shows `ERR_UNIT_NOT_FOUND` (`0x525f87`), or `ERR_GENERIC_NO_TARGET` for an empty or
            // `"target"` token (`0x525f9c`).
            SelectionRequest::Assist(token) => {
                let basis = self.tokens.resolve(
                    &token,
                    self.commit.selection.as_ref(),
                    crate::windows::unit::VmUnits::of(script),
                );
                match basis {
                    Some((basis, _)) => {
                        if self.commit.assist(basis, "AssistUnit", ui) {
                            ui.write(|s| s.play_sound_kit("igCharacterSelect"));
                        }
                    }
                    None => {
                        info!("assist (AssistUnit): \"{token}\" names no held unit");
                        // The miss line shows inside the call (`0x525f87`, `0x525f9c`).
                        let line =
                            benilla_ui::frames::action::errors::UiError::key(unit_miss_key(&token));
                        ui.write(move |s| {
                            crate::windows::action::signals::SignalSink::line(s, line)
                        });
                    }
                }
            }
            // `/assist <name>`: a player name, prefix-matched by the app's name scan.
            SelectionRequest::AssistByName(name) => {
                if by_name::assist_named(
                    &self.by_name,
                    &mut self.commit,
                    Some(&name),
                    "AssistByName",
                    ui,
                ) {
                    ui.write(|s| s.play_sound_kit("igCharacterSelect"));
                }
            }
            // Through the shared helper. Empty memory is a no-op, unlike `TargetLastTarget`, which
            // deselects.
            SelectionRequest::LastFriend => {
                if let Some(guid) = self.commit.seam.last_friend.as_deref().and_then(|l| l.0) {
                    self.target_if_valid(guid, ui);
                }
            }
            // A stale memory is a no-op, and the memory stays, as the reference never clears it.
            SelectionRequest::LastEnemy => {
                match self.commit.seam.last_enemy.as_deref().and_then(|l| l.0) {
                    Some(guid) => self.target_if_valid(guid, ui),
                    None => info!("TargetLastEnemy: nothing hostile has been targeted yet; no-op"),
                }
            }
        }
    }

    /// The shared helper's commit, with the unheld branch's `igCharacterSelect`.
    fn target_if_valid(&mut self, guid: u64, ui: &mut UiEvents) {
        if self.commit.target_if_valid(guid, ui) {
            ui.write(|s| s.play_sound_kit("igCharacterSelect"));
        }
    }

    /// `TargetUnit(name, exact)`, the stock `/target`, with the unheld branch's sound.
    pub(crate) fn target_by_name(&mut self, name: &str, exact: bool, ui: &mut UiEvents) {
        if by_name::target_named(&self.by_name, &mut self.commit, name, exact, ui) {
            ui.write(|s| s.play_sound_kit("igCharacterSelect"));
        }
    }

    /// `StartAttack`'s named unit (`0x523090`): a token, else the closest attackable name, as a
    /// unit to commit once the actor checks pass.
    pub(crate) fn attack_unit(
        &self,
        unit: &str,
        exact: bool,
        vm: &UiScript,
    ) -> Option<(Entity, u64)> {
        let named = self.tokens.resolve(
            unit,
            self.commit.selection.as_ref(),
            crate::windows::unit::VmUnits::of(vm),
        );
        named.or_else(|| self.by_name.attackable(unit, exact))
    }

    /// `PetAttack`'s unit (`0x5d55e1`-`0x5d561a`): a token's guid, held or not, else the closest attackable name's, else 0.
    pub(crate) fn pet_attack_guid(&self, unit: &str, exact: bool, vm: &UiScript) -> u64 {
        self.pet_action_guid(unit, vm).unwrap_or_else(|| {
            self.by_name
                .attackable(unit, exact)
                .map_or(0, |(_, guid)| guid)
        })
    }

    /// `CastPetAction`'s unit (`0x5d68ca`): the guid of a token or a group member's name, held or not; `None` for any other string, with no search of the units around.
    pub(crate) fn pet_action_guid(&self, unit: &str, vm: &UiScript) -> Option<u64> {
        let token = self.tokens.token_guid_or_unknown(
            unit,
            self.commit.selection.as_ref(),
            crate::windows::unit::VmUnits::of(vm),
        );
        match token {
            Ok(Some(guid)) => Some(guid),
            // A token naming nobody keeps a guid of its own: `none` (`0x60afc9`), any other (`0x60b00c`).
            Ok(None) if unit.eq_ignore_ascii_case("none") => Some(u64::MAX),
            Ok(None) => Some(u64::MAX - 1),
            Err(()) => None,
        }
    }

    /// Commit the unit [`Self::attack_unit`] named.
    pub(crate) fn select_for_attack(&mut self, entity: Entity, guid: u64, ui: &mut UiEvents) {
        self.commit.commit(entity, guid, ui);
    }

    /// `TargetNearest*([reverse])`, one cycle of the cycler the TAB key runs, called with
    /// `(reverse, mode)`.
    pub(crate) fn target_nearest(
        &mut self,
        mode: benilla_ui::script::NearestMode,
        reverse: bool,
        ui: &mut UiEvents,
    ) {
        let engaged = self.commit.engaged();
        scan::cycle(
            scan::ScanSide::of(mode),
            reverse,
            self.time.elapsed_secs_f64(),
            &self.scan,
            &mut self.history,
            self.commit.selection.as_mut(),
            &mut self.commit.seam,
            engaged,
            ui,
        );
    }

    /// `TargetDirectionEnemy` / `TargetDirectionFriend` (`0x5252d0`, callback `0x518f40`).
    pub(crate) fn target_direction(
        &mut self,
        facing: f32,
        cone: f32,
        enemy: bool,
        ui: &mut UiEvents,
    ) {
        let engaged = self.commit.engaged();
        let possessed = self.by_name.viewer.charm_in_view().map(|(e, _)| e);
        scan::target_direction(
            facing,
            cone,
            enemy,
            possessed,
            &self.scan,
            self.directional.as_deref_mut(),
            self.commit.selection.as_mut(),
            &mut self.commit.seam,
            engaged,
            ui,
        );
    }

    /// `TargetDirectionFinished()` (`0x515560`): zeroes `[0xbd07d8]`.
    pub(crate) fn target_direction_finished(&mut self) {
        if let Some(dir) = self.directional.as_deref_mut() {
            dir.0 = None;
        }
    }

    /// `TargetTotem(slot)` (`0x5262e0`): the 0-based slot's guid straight to the setter
    /// (`0x526340`), held or not; an empty slot does nothing (`0x52633c`).
    pub(crate) fn target_totem(&mut self, slot: usize, ui: &mut UiEvents) {
        if let Some(guid) = self.totems.as_deref().and_then(|t| t.guid(slot)) {
            if self.commit.commit_guid(guid, ui) {
                ui.write(|s| s.play_sound_kit("igCharacterSelect"));
            }
        }
    }

    /// `TargetLastTarget()` (`0x525d70`): a last-target pair goes to the shared helper, so a held
    /// unit or a group member is committed (which stamps the outgoing target, swapping the two)
    /// and anything else is a no-op; an empty pair deselects.
    pub(crate) fn target_last_target(&mut self, ui: &mut UiEvents) {
        let last = self.commit.selection.last;
        match last {
            Some(guid) => self.target_if_valid(guid, ui),
            None => self.commit.clear(ui),
        }
    }

    /// `ClearTarget()`: deselect whatever the calls before it left selected.
    pub(crate) fn clear_target(&mut self, ui: &mut UiEvents) {
        self.commit.clear(ui);
    }
}

/// Clear the target through the setter (`0x524bf0(0, 0)`), e.g. on player death (`0x6dc16e`).
pub(crate) fn clear_target_in_world(world: &mut World) {
    if !world.contains_resource::<crate::target::Selection>() {
        return;
    }
    super::setter_step(world, |world| {
        crate::ui_host::script_calls::step_ran(world.run_system_cached(
            |mut commit: SelectCommit, mut ui: ResMut<UiEvents>| {
                commit.clear(&mut *ui);
                true
            },
        ))
    });
}

/// Drain the chat layer's `/target <name>` asks, each a setter step; an unheld pick's sound goes
/// through the VM's sound queue, as the Lua path's does.
pub(crate) fn target_by_name_requests(world: &mut World) {
    if super::nothing_asked::<by_name::TargetByNameRequest>(world) {
        return;
    }
    while by_name_step(world, target_by_name_step) {}
}

/// One `/target <name>` ask: `None` when none is left, else whether an unheld guid was selected.
fn target_by_name_step(
    mut requests: MessageReader<by_name::TargetByNameRequest>,
    scan_params: ByNameScan,
    mut commit: SelectCommit,
    mut signals: crate::windows::action::signals::QueuedSignals,
) -> Option<bool> {
    let request = requests.read().next()?;
    let unheld = by_name::target_named(
        &scan_params,
        &mut commit,
        &request.name,
        false,
        &mut signals,
    );
    signals.flush(&mut commit.seam.ecs);
    Some(unheld)
}

/// Drain the chat layer's `/assist [name]` asks, each a setter step.
pub(crate) fn assist_requests(world: &mut World) {
    if super::nothing_asked::<by_name::AssistRequest>(world) {
        return;
    }
    while by_name_step(world, assist_step) {}
}

/// One `/assist [name]` ask: `None` when none is left, else whether an unheld guid was selected.
fn assist_step(
    mut requests: MessageReader<by_name::AssistRequest>,
    scan_params: ByNameScan,
    mut commit: SelectCommit,
    mut signals: crate::windows::action::signals::QueuedSignals,
) -> Option<bool> {
    let request = requests.read().next()?;
    let unheld = by_name::assist_named(
        &scan_params,
        &mut commit,
        request.name.as_deref(),
        "/assist",
        &mut signals,
    );
    signals.flush(&mut commit.seam.ecs);
    Some(unheld)
}

/// One by-name ask as a setter step, the unheld branch's sound inside it (`0x524eef`); `false`
/// when none is left.
fn by_name_step<M, S>(world: &mut World, step: S) -> bool
where
    S: IntoSystem<(), Option<bool>, M> + 'static,
{
    super::setter_step(world, |world| {
        let unheld =
            crate::ui_host::script_calls::step_ran(world.run_system_cached(step)).flatten();
        if unheld == Some(true) {
            select_sound(world.get_non_send_resource_mut::<UiScript>().as_deref_mut());
        }
        unheld.is_some()
    })
}

/// The target setter's unheld branch sound (`0x524eef`).
fn select_sound(script: Option<&mut UiScript>) {
    if let Some(script) = script {
        script.play_sound_kit("igCharacterSelect");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A world holding what [`ScriptSelect`] reads, with a bare VM and no units.
    fn script_world() -> World {
        use benilla_session::net::NetCommands;
        use benilla_ui::script::UiScript;

        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut world = World::new();
        world.insert_resource(NetCommands(tx));
        world.init_resource::<crate::spell::QueuedMeleeSpell>();
        world.init_resource::<crate::spell::AutoRepeatActive>();
        world.init_resource::<crate::windows::loot::LootState>();
        world.init_resource::<crate::windows::loot::LootLatch>();
        world.init_resource::<Messages<crate::units::creature_anim::SheathRequest>>();
        world.init_resource::<crate::windows::party::GroupState>();
        world.init_resource::<benilla_session::net::GuidIndex>();
        world.init_resource::<benilla_session::net::Reputations>();
        world.init_resource::<super::super::AssistAttack>();
        world.init_resource::<super::super::Selection>();
        world.init_resource::<scan::LastEnemy>();
        world.init_resource::<scan::LastFriend>();
        world.init_resource::<scan::DirectionalTarget>();
        world.init_resource::<crate::windows::totem::Totems>();
        world.init_resource::<crate::units::names::NameCache>();
        world.init_resource::<benilla_world::camera_step::WorldViewRect>();
        world.init_resource::<scan::TabHistory>();
        world.init_resource::<Time>();
        world.init_resource::<UiEvents>();
        world.insert_non_send_resource(UiScript::new().expect("a bare VM"));
        world
    }

    /// `AssistUnit` runs the whole setter, its event and rest, before its attack leg (`0x525f25`,
    /// then `0x525f5d`): inside the held step only the clear's stop and the select go out, the
    /// rest's combat enter and then the assist's follow at the tail, one packet each.
    #[test]
    fn assist_unit_attacks_after_the_setter_rest() {
        use benilla_session::net::{ClientCommand, Guid, ObjectStore, SelfPlayer};
        use bevy::ecs::system::RunSystemOnce;
        const ME: u64 = 1;
        const BASIS: u64 = 0xB0A2;
        const VICTIM: u64 = 0xC0DE;
        let store =
            |pairs: &[(u16, u32)]| ObjectStore(benilla_protocol::ObjectFields::from_pairs(pairs));
        let live = [
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
        ];
        let mut world = script_world();
        let (tx, rx) = crossbeam_channel::unbounded();
        world.insert_resource(benilla_session::net::NetCommands(tx));
        world.insert_resource(super::super::AssistAttack(true));
        world.init_resource::<super::super::SetterRestHold>();
        world.init_resource::<crate::units::creature_anim::SwingFlags>();
        world.spawn((
            SelfPlayer,
            Guid(ME),
            store(&live),
            crate::units::creature_anim::Engaged(BASIS),
        ));
        let basis = world
            .spawn((
                Guid(BASIS),
                store(&[
                    live[0],
                    live[1],
                    (benilla_protocol::field::FIELD_UNIT_TARGET, VICTIM as u32),
                ]),
            ))
            .id();
        let victim = world.spawn((Guid(VICTIM), store(&live))).id();
        let index = &mut world.resource_mut::<benilla_session::net::GuidIndex>().0;
        index.insert(BASIS, basis);
        index.insert(VICTIM, victim);
        {
            let mut sel = world.resource_mut::<super::super::Selection>();
            sel.target = Some(basis);
            sel.guid = Some(BASIS);
        }
        let wire = |rx: &crossbeam_channel::Receiver<ClientCommand>| {
            rx.try_iter()
                .map(|c| match c {
                    ClientCommand::SetSelection { .. } => "select",
                    ClientCommand::AttackStop => "stop",
                    ClientCommand::AttackSwing { .. } => "swing",
                    _ => "other",
                })
                .collect::<Vec<_>>()
        };
        let (_, rest) = super::super::hold_setter_rest(&mut world, |world| {
            world
                .run_system_once(move |mut commit: SelectCommit, mut ui: ResMut<UiEvents>| {
                    commit.assist(basis, "test", &mut *ui);
                })
                .expect("the assist runs as a one-shot system");
        });
        assert_eq!(wire(&rx), ["stop", "select"], "the setter's write alone");
        assert_eq!(
            world.resource::<super::super::SetterRestHold>().assist,
            Some(VICTIM),
            "the attack leg waits for the tail"
        );
        super::super::setter_tail(&mut world, rest);
        let tail = wire(&rx);
        assert_eq!(
            tail.len(),
            2,
            "the rest's enter, then the assist's: {tail:?}"
        );
        assert_eq!(tail[0], tail[1], "both enter at the same unit: {tail:?}");
        assert_eq!(
            world.resource::<super::super::SetterRestHold>().assist,
            None
        );
    }

    /// The UI sounds since the last take: those the host played inside a call, then those waiting on the VM.
    fn heard(world: &mut World) -> Vec<String> {
        let mut heard = crate::sound::ui::played::take();
        let waiting = world.non_send_resource_mut::<UiScript>().take_sounds();
        heard.extend(waiting.iter().map(|s| format!("{s:?}")));
        heard
    }

    /// The selection calls from Lua, through the binding bodies of ASSISTTARGET (`AssistUnit`) and
    /// TARGETLASTHOSTILE (`TargetLastEnemy`): an empty basis, a garbage token and a stale memory
    /// are each a no-op (the reference's bare `ret`), never a deselect or a panic.
    #[test]
    fn the_selection_calls_run_assist_and_last_enemy_without_ever_deselecting() {
        use benilla_session::net::{Guid, ObjectStore, SelfPlayer};
        use benilla_ui::script::UiScript;
        use bevy::ecs::system::RunSystemOnce;

        const ME: u64 = 1;
        const BASIS: u64 = 0xB0A2;
        const VICTIM: u64 = 0xC0DE;
        const GONE: u64 = 0x6017;
        // `UNIT_FIELD_TARGET` is a 2-field guid at index 16; HEALTH/MAXHEALTH keep the units live.
        let store =
            |pairs: &[(u16, u32)]| ObjectStore(benilla_protocol::ObjectFields::from_pairs(pairs));

        let mut world = script_world();

        world.spawn((
            SelfPlayer,
            Guid(ME),
            store(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            ]),
        ));
        // The basis is pointing at the victim; the victim points at nobody.
        let basis = world
            .spawn((
                Guid(BASIS),
                store(&[
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_TARGET, VICTIM as u32),
                ]),
            ))
            .id();
        let victim = world
            .spawn((
                Guid(VICTIM),
                store(&[
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                ]),
            ))
            .id();
        let index = &mut world.resource_mut::<benilla_session::net::GuidIndex>().0;
        index.insert(BASIS, basis);
        index.insert(VICTIM, victim);

        let run = |world: &mut World, lua: &str| {
            world
                .non_send_resource_mut::<UiScript>()
                .eval::<()>(lua)
                .expect("the binding runs");
            world
                .run_system_once(
                    |mut script: NonSendMut<UiScript>,
                     mut select: ScriptSelect,
                     mut ui: ResMut<UiEvents>| {
                        for request in script.take_selection_requests() {
                            select.select(request, &script, &mut ui);
                        }
                    },
                )
                .expect("the applier runs as a one-shot system");
            crate::ui_host::script::live::fire_handler_events(world);
            world.resource::<super::super::Selection>().guid
        };
        let set = |world: &mut World, target: Option<(Entity, u64)>| {
            let mut sel = world.resource_mut::<super::super::Selection>();
            sel.target = target.map(|(e, _)| e);
            sel.guid = target.map(|(_, g)| g);
        };

        // Assist the current target: one hop onto its target.
        set(&mut world, Some((basis, BASIS)));
        assert_eq!(run(&mut world, r#"AssistUnit("target")"#), Some(VICTIM));

        // The victim targets nobody: assisting it is a no-op, not a deselect.
        assert_eq!(run(&mut world, r#"AssistUnit("target")"#), Some(VICTIM));

        assert_eq!(run(&mut world, r#"AssistUnit("nosuchunit")"#), Some(VICTIM));
        assert_eq!(run(&mut world, r#"TargetUnit("nosuchunit")"#), Some(VICTIM));

        // TargetLastEnemy with nothing remembered: also a no-op.
        assert_eq!(run(&mut world, "TargetLastEnemy()"), Some(VICTIM));

        world.resource_mut::<scan::LastEnemy>().0 = Some(VICTIM);
        set(&mut world, None);
        assert_eq!(run(&mut world, "TargetLastEnemy()"), Some(VICTIM));

        // A stale memory (the unit despawned, so its guid is in no index) leaves the target alone.
        world.resource_mut::<scan::LastEnemy>().0 = Some(GONE);
        assert_eq!(run(&mut world, "TargetLastEnemy()"), Some(VICTIM));
        set(&mut world, None);
        assert_eq!(run(&mut world, "TargetLastEnemy()"), None);
    }

    /// `TargetUnit("partypet1")`, the TARGETPARTYPET1 binding and the pet half of
    /// TARGETPARTYMEMBER1, commits the pet the member's descriptor names; a slot with no member, or
    /// one whose pet is not held, is a no-op, never a deselect.
    #[test]
    fn target_unit_selects_a_party_pet() {
        use benilla_protocol::messages::{member_status, GroupMemberEntry};
        use benilla_session::net::{Guid, ObjectStore, SelfPlayer};
        use benilla_ui::script::UiScript;
        use bevy::ecs::system::RunSystemOnce;

        const ME: u64 = 1;
        const MEMBER: u64 = 0x1234;
        const PET: u64 = 0xF140_0000_0000_0077;
        // HEALTH/MAXHEALTH keep the units live; `UNIT_FIELD_SUMMON` is the 2-field guid at 8.
        let store =
            |pairs: &[(u16, u32)]| ObjectStore(benilla_protocol::ObjectFields::from_pairs(pairs));

        let mut world = script_world();
        world.spawn((
            SelfPlayer,
            Guid(ME),
            store(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            ]),
        ));
        let pet = world
            .spawn((
                Guid(PET),
                store(&[
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                ]),
            ))
            .id();
        let member = world
            .spawn((
                Guid(MEMBER),
                store(&[
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_SUMMON, PET as u32),
                    (9, (PET >> 32) as u32),
                ]),
            ))
            .id();
        let index = &mut world.resource_mut::<benilla_session::net::GuidIndex>().0;
        index.insert(PET, pet);
        index.insert(MEMBER, member);
        world
            .resource_mut::<crate::windows::party::GroupState>()
            .apply_list(
                0,
                0,
                vec![GroupMemberEntry {
                    name: "Brisca".into(),
                    guid: MEMBER,
                    status: member_status::ONLINE,
                    flags: 0,
                    roles: 0,
                }],
                ME,
                None,
                Some(ME),
            );

        let run = |world: &mut World, lua: &str| {
            world
                .non_send_resource_mut::<UiScript>()
                .eval::<()>(lua)
                .expect("the binding runs");
            world
                .run_system_once(
                    |mut script: NonSendMut<UiScript>,
                     mut select: ScriptSelect,
                     mut ui: ResMut<UiEvents>| {
                        for request in script.take_selection_requests() {
                            select.select(request, &script, &mut ui);
                        }
                    },
                )
                .expect("the applier runs as a one-shot system");
            crate::ui_host::script::live::fire_handler_events(world);
            world.resource::<super::super::Selection>().guid
        };

        assert_eq!(run(&mut world, r#"TargetUnit("party1")"#), Some(MEMBER));
        assert_eq!(run(&mut world, r#"TargetUnit("partypet1")"#), Some(PET));
        assert_eq!(run(&mut world, r#"TargetUnit("PartyPet1")"#), Some(PET));
        // No second member, and slot 0 and 5 are no slot: each leaves the selection alone.
        for token in ["partypet2", "partypet0", "partypet5"] {
            assert_eq!(
                run(&mut world, &format!(r#"TargetUnit("{token}")"#)),
                Some(PET),
                "{token}"
            );
        }
        // Out of view, the pet is named by its held owner's descriptor: selected by guid alone
        // (`0x5259e0`'s group leg).
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .remove(&PET);
        assert_eq!(run(&mut world, r#"TargetUnit("party1")"#), Some(MEMBER));
        assert_eq!(run(&mut world, r#"TargetUnit("partypet1")"#), Some(PET));
        assert_eq!(world.resource::<super::super::Selection>().target, None);
    }

    /// The stock party frame, off the player's own 3.3.5a chain: `PartyMemberFrame1` is a secure
    /// unit button on `party1` (`PartyMemberFrame.lua`'s `SecureUnitButton_OnLoad`), so a left
    /// click on a member the object manager does not hold queues `TargetUnit("party1")`, which
    /// selects the roster guid.
    #[test]
    fn clicking_an_unstreamed_members_stock_party_frame_selects_them() {
        benilla_formats::wow_data_or_skip!();
        use benilla_protocol::messages::{member_status, GroupMemberEntry};
        use benilla_ui::script::{PartyMemberInfo, PartyState, ScriptValue, UiScript, UnitState};
        use bevy::ecs::system::RunSystemOnce;

        const ME: u64 = 1;
        const MEMBER: u64 = 0x1234;
        let mut world = script_world();
        world
            .resource_mut::<crate::windows::party::GroupState>()
            .apply_list(
                0,
                0,
                vec![GroupMemberEntry {
                    name: "Brisca".into(),
                    guid: MEMBER,
                    status: member_status::ONLINE,
                    flags: 0,
                    roles: 0,
                }],
                ME,
                None,
                Some(ME),
            );
        {
            let mut s = world.non_send_resource_mut::<UiScript>();
            s.set_screen_size(1024.0, 768.0);
            crate::ui_host::script::test_ui::load_stock_ui(&mut s);
            s.set_party(PartyState {
                members: vec![PartyMemberInfo {
                    name: "Brisca".into(),
                    guid: MEMBER,
                    online: true,
                }],
                ..PartyState::default()
            });
            // The feed's unstreamed leg: the roster record, no object.
            s.set_unit(
                "party1",
                Some(UnitState {
                    exists: true,
                    guid: MEMBER,
                    name: Some("Brisca".into()),
                    is_player: true,
                    is_connected: true,
                    health: 50,
                    max_health: 100,
                    level: 80,
                    reaction: 5,
                    ..UnitState::default()
                }),
            );
            s.fire_event("PARTY_MEMBERS_CHANGED", vec![]);
            s.fire_event("UNIT_HEALTH", vec![ScriptValue::Str("party1".into())]);
            s.run(r#"PartyMemberFrame1:Click("LeftButton")"#).unwrap();
        }
        world
            .run_system_once(
                |mut script: NonSendMut<UiScript>,
                 mut select: ScriptSelect,
                 mut ui: ResMut<UiEvents>| {
                    for call in script.take_script_calls() {
                        if let benilla_ui::script::ScriptCall::Select(request) = call {
                            select.select(request, &script, &mut ui);
                        }
                    }
                },
            )
            .expect("the applier runs as a one-shot system");
        crate::ui_host::script::live::fire_handler_events(&mut world);
        let sel = world.resource::<super::super::Selection>();
        assert_eq!((sel.target, sel.guid), (None, Some(MEMBER)));
    }

    /// The issue's case: party1 is in another zone, so the object manager holds no unit, and
    /// `TargetUnit("party1")` selects the roster guid alone, with the unheld branch's sound
    /// (`0x524eef`). A stranger's guid out of view, a garbage token and an empty slot stay no-ops;
    /// `TargetLastTarget` swaps back to the unheld member through the same helper.
    #[test]
    fn target_unit_selects_an_unstreamed_party_member_by_guid() {
        use benilla_protocol::messages::{member_status, GroupMemberEntry};
        use benilla_session::net::{Guid, ObjectStore, SelfPlayer};
        use benilla_ui::script::UiScript;
        use bevy::ecs::system::RunSystemOnce;

        const ME: u64 = 1;
        const MEMBER: u64 = 0x1234;
        const MOB: u64 = 0xF130_0000_0000_0042;
        const STRANGER: u64 = 0x5555;
        let store =
            |pairs: &[(u16, u32)]| ObjectStore(benilla_protocol::ObjectFields::from_pairs(pairs));

        let mut world = script_world();
        world.spawn((
            SelfPlayer,
            Guid(ME),
            store(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            ]),
        ));
        let mob = world
            .spawn((
                Guid(MOB),
                store(&[
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                ]),
            ))
            .id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(MOB, mob);
        world
            .resource_mut::<crate::windows::party::GroupState>()
            .apply_list(
                0,
                0,
                vec![GroupMemberEntry {
                    name: "Brisca".into(),
                    guid: MEMBER,
                    status: member_status::ONLINE,
                    flags: 0,
                    roles: 0,
                }],
                ME,
                None,
                Some(ME),
            );

        let run = |world: &mut World, lua: &str| {
            world
                .non_send_resource_mut::<UiScript>()
                .eval::<()>(lua)
                .expect("the binding runs");
            world
                .run_system_once(
                    |mut script: NonSendMut<UiScript>,
                     mut select: ScriptSelect,
                     mut ui: ResMut<UiEvents>| {
                        for call in script.take_script_calls() {
                            match call {
                                benilla_ui::script::ScriptCall::Select(request) => {
                                    select.select(request, &script, &mut ui);
                                }
                                benilla_ui::script::ScriptCall::TargetLastTarget => {
                                    select.target_last_target(&mut ui);
                                }
                                _ => {}
                            }
                        }
                    },
                )
                .expect("the applier runs as a one-shot system");
            crate::ui_host::script::live::fire_handler_events(world);
            let sel = world.resource::<super::super::Selection>();
            (sel.target, sel.guid)
        };
        let sounds = heard;
        let select_sound = vec![r#"KitName("igCharacterSelect")"#.to_string()];

        assert_eq!(
            run(&mut world, r#"TargetUnit("party1")"#),
            (None, Some(MEMBER))
        );
        assert_eq!(sounds(&mut world), select_sound);
        // The setter's dedup: no second sound.
        assert_eq!(
            run(&mut world, r#"TargetUnit("party1")"#),
            (None, Some(MEMBER))
        );
        assert!(sounds(&mut world).is_empty());

        // A held unit, then back through the last-target pair.
        world.resource_mut::<scan::LastEnemy>().0 = Some(MOB);
        assert_eq!(run(&mut world, "TargetLastEnemy()"), (Some(mob), Some(MOB)));
        assert!(
            sounds(&mut world).is_empty(),
            "the held branch is silent here"
        );
        assert_eq!(run(&mut world, "TargetLastTarget()"), (None, Some(MEMBER)));
        assert_eq!(sounds(&mut world), select_sound);

        // No-ops, never a deselect: an empty slot, an unheld chain, a stranger out of view.
        for lua in [
            r#"TargetUnit("party2")"#,
            r#"TargetUnit("party1target")"#,
            r#"TargetUnit("nosuchunit")"#,
        ] {
            assert_eq!(run(&mut world, lua), (None, Some(MEMBER)), "{lua}");
        }
        world.resource_mut::<scan::LastEnemy>().0 = Some(STRANGER);
        assert_eq!(run(&mut world, "TargetLastEnemy()"), (None, Some(MEMBER)));
        assert!(sounds(&mut world).is_empty());
    }

    /// `AssistUnit` hands the basis's target to the same helper (`0x525f25`): a group member the
    /// object manager does not hold is selected by guid alone, with the unheld sound, and a
    /// stranger out of view is a no-op. A basis it does not hold shows its miss line: the target
    /// token `ERR_GENERIC_NO_TARGET`, any other `ERR_UNIT_NOT_FOUND`.
    #[test]
    fn assist_unit_selects_an_unheld_member_and_names_a_missing_basis() {
        use benilla_protocol::messages::{member_status, GroupMemberEntry};
        use benilla_session::net::{Guid, ObjectStore, SelfPlayer};
        use benilla_ui::script::UiScript;
        use bevy::ecs::system::RunSystemOnce;

        const ME: u64 = 1;
        const BASIS: u64 = 0xF130_0000_0000_0042;
        const MEMBER: u64 = 0x1234;
        const STRANGER: u64 = 0x5555;
        let store =
            |pairs: &[(u16, u32)]| ObjectStore(benilla_protocol::ObjectFields::from_pairs(pairs));

        let mut world = script_world();
        world.spawn((
            SelfPlayer,
            Guid(ME),
            store(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            ]),
        ));
        let basis = world
            .spawn((
                Guid(BASIS),
                store(&[
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_TARGET, MEMBER as u32),
                ]),
            ))
            .id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(BASIS, basis);
        world
            .resource_mut::<crate::windows::party::GroupState>()
            .apply_list(
                0,
                0,
                vec![GroupMemberEntry {
                    name: "Brisca".into(),
                    guid: MEMBER,
                    status: member_status::ONLINE,
                    flags: 0,
                    roles: 0,
                }],
                ME,
                None,
                Some(ME),
            );
        let select = |world: &mut World, target: Option<(Entity, u64)>| {
            let mut sel = world.resource_mut::<super::super::Selection>();
            sel.target = target.map(|(e, _)| e);
            sel.guid = target.map(|(_, g)| g);
        };
        let run = |world: &mut World, lua: &str| {
            world
                .non_send_resource_mut::<UiScript>()
                .eval::<()>(lua)
                .expect("the binding runs");
            world
                .run_system_once(
                    |mut script: NonSendMut<UiScript>,
                     mut select: ScriptSelect,
                     mut ui: ResMut<UiEvents>| {
                        for request in script.take_selection_requests() {
                            select.select(request, &script, &mut ui);
                        }
                    },
                )
                .expect("the applier runs as a one-shot system");
            crate::ui_host::script::live::fire_handler_events(world);
            let sel = world.resource::<super::super::Selection>();
            (sel.target, sel.guid)
        };
        let sounds = heard;
        // The lines shown in the call.
        let errors = |world: &mut World| -> Vec<benilla_ui::frames::action::errors::UiError> {
            world
                .non_send_resource_mut::<UiScript>()
                .take_shown_keys()
                .into_iter()
                .map(benilla_ui::frames::action::errors::UiError::key)
                .collect()
        };

        select(&mut world, Some((basis, BASIS)));
        assert_eq!(
            run(&mut world, r#"AssistUnit("target")"#),
            (None, Some(MEMBER))
        );
        assert_eq!(
            sounds(&mut world),
            vec![r#"KitName("igCharacterSelect")"#.to_string()]
        );
        assert!(errors(&mut world).is_empty());

        // The member is the target now, held by guid alone: the basis is gone.
        assert_eq!(
            run(&mut world, r#"AssistUnit("target")"#),
            (None, Some(MEMBER))
        );
        assert_eq!(
            errors(&mut world),
            vec![benilla_ui::frames::action::errors::UiError::key(
                "ERR_GENERIC_NO_TARGET"
            )]
        );
        for lua in [r#"AssistUnit("party1")"#, r#"AssistUnit("nosuchunit")"#] {
            assert_eq!(run(&mut world, lua), (None, Some(MEMBER)), "{lua}");
            assert_eq!(
                errors(&mut world),
                vec![benilla_ui::frames::action::errors::UiError::key(
                    "ERR_UNIT_NOT_FOUND"
                )],
                "{lua}"
            );
        }
        assert_eq!(run(&mut world, "AssistUnit()"), (None, Some(MEMBER)));
        assert_eq!(
            errors(&mut world),
            vec![benilla_ui::frames::action::errors::UiError::key(
                "ERR_GENERIC_NO_TARGET"
            )]
        );
        // Each line's sound, played in its display (`0x52172d`), by the host inside it.
        assert_eq!(
            sounds(&mut world),
            [
                "ERR_GENERIC_NO_TARGET",
                "ERR_UNIT_NOT_FOUND",
                "ERR_UNIT_NOT_FOUND",
                "ERR_GENERIC_NO_TARGET"
            ]
            .map(|key| format!("Message({key})"))
        );

        // A stranger out of view: a no-op, silent.
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .remove(&BASIS);
        world.despawn(basis);
        let basis = world
            .spawn((
                Guid(BASIS),
                store(&[
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_TARGET, STRANGER as u32),
                ]),
            ))
            .id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(BASIS, basis);
        select(&mut world, Some((basis, BASIS)));
        assert_eq!(
            run(&mut world, r#"AssistUnit("target")"#),
            (Some(basis), Some(BASIS))
        );
        assert!(sounds(&mut world).is_empty());
        assert!(errors(&mut world).is_empty());
    }

    /// `TargetUnit` and `AssistUnit` take the tokens the reference's resolver takes: a base then a
    /// hop off each held unit's target, so `party1target` names the unit party1 targets and
    /// `AssistUnit("party1target")` its target's. A chain that breaks, and text that is not a hop,
    /// is a no-op, never a deselect.
    #[test]
    fn target_and_assist_unit_follow_a_target_chain() {
        use benilla_protocol::messages::{member_status, GroupMemberEntry};
        use benilla_session::net::{Guid, ObjectStore, SelfPlayer};
        use benilla_ui::script::UiScript;
        use bevy::ecs::system::RunSystemOnce;

        const ME: u64 = 1;
        const MEMBER: u64 = 0x1234;
        const PET: u64 = 0xF140_0000_0000_0077;
        const VICTIM: u64 = 0xC0DE;
        const THIRD: u64 = 0xF130_0000_0000_0003;
        // `OBJECT_FIELD_TYPE` 2 (a hop is off a unit, typemask 8), `UNIT_FIELD_SUMMON` 8 and
        // `UNIT_FIELD_TARGET` 16, the latter two each a 2-field guid.
        let unit = |kind: u32, summon: u64, target: u64| {
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, kind),
                (benilla_protocol::field::FIELD_UNIT_SUMMON, summon as u32),
                (
                    benilla_protocol::field::FIELD_UNIT_SUMMON + 1,
                    (summon >> 32) as u32,
                ),
                (benilla_protocol::field::FIELD_UNIT_TARGET, target as u32),
                (
                    benilla_protocol::field::FIELD_UNIT_TARGET + 1,
                    (target >> 32) as u32,
                ),
            ]))
        };
        const PLAYER: u32 = 0x19;
        const CREATURE: u32 = 0x09;

        let mut world = script_world();
        // We target the victim, party1 targets the victim, the victim targets `THIRD`, our pet
        // targets `THIRD`; `THIRD` targets nobody.
        world.spawn((SelfPlayer, Guid(ME), unit(PLAYER, PET, VICTIM)));
        let member = world.spawn((Guid(MEMBER), unit(PLAYER, 0, VICTIM))).id();
        let victim = world.spawn((Guid(VICTIM), unit(CREATURE, 0, THIRD))).id();
        let third = world.spawn((Guid(THIRD), unit(CREATURE, 0, 0))).id();
        let pet = world.spawn((Guid(PET), unit(CREATURE, 0, THIRD))).id();
        let index = &mut world.resource_mut::<benilla_session::net::GuidIndex>().0;
        index.insert(MEMBER, member);
        index.insert(VICTIM, victim);
        index.insert(THIRD, third);
        index.insert(PET, pet);
        world
            .resource_mut::<crate::windows::party::GroupState>()
            .apply_list(
                0,
                0,
                vec![GroupMemberEntry {
                    name: "Brisca".into(),
                    guid: MEMBER,
                    status: member_status::ONLINE,
                    flags: 0,
                    roles: 0,
                }],
                ME,
                None,
                Some(ME),
            );
        let mut bar = crate::windows::pet::PetBar::default();
        bar.spells.pet_guid = PET;
        world.insert_resource(bar);

        let run = |world: &mut World, lua: &str| {
            world
                .non_send_resource_mut::<UiScript>()
                .eval::<()>(lua)
                .expect("the binding runs");
            world
                .run_system_once(
                    |mut script: NonSendMut<UiScript>,
                     mut select: ScriptSelect,
                     mut ui: ResMut<UiEvents>| {
                        for request in script.take_selection_requests() {
                            select.select(request, &script, &mut ui);
                        }
                    },
                )
                .expect("the applier runs as a one-shot system");
            crate::ui_host::script::live::fire_handler_events(world);
            world.resource::<super::super::Selection>().guid
        };
        let reset = |world: &mut World| {
            let mut sel = world.resource_mut::<super::super::Selection>();
            sel.target = None;
            sel.guid = None;
        };

        assert_eq!(run(&mut world, r#"TargetUnit("party1")"#), Some(MEMBER));
        assert_eq!(
            run(&mut world, r#"TargetUnit("party1target")"#),
            Some(VICTIM)
        );
        assert_eq!(
            run(&mut world, r#"TargetUnit("party1targettarget")"#),
            Some(THIRD)
        );
        // `THIRD` targets nobody: the chain ends there, and the selection stays.
        for token in [
            "party1targettargettarget",
            "party1targetfoo",
            "party1foo",
            "party2target",
            "npctarget",
        ] {
            assert_eq!(
                run(&mut world, &format!(r#"TargetUnit("{token}")"#)),
                Some(THIRD),
                "{token}"
            );
        }

        reset(&mut world);
        assert_eq!(
            run(&mut world, r#"TargetUnit("PARTY1TARGET")"#),
            Some(VICTIM)
        );
        // A hop off us reads the target global, not our `UNIT_FIELD_TARGET` (`0x60aae3`): with
        // the selection cleared, nobody.
        reset(&mut world);
        assert_eq!(run(&mut world, r#"TargetUnit("playertarget")"#), None);
        reset(&mut world);
        assert_eq!(run(&mut world, r#"TargetUnit("pettarget")"#), Some(THIRD));
        reset(&mut world);
        assert_eq!(run(&mut world, r#"TargetUnit("partypet1target")"#), None);

        // Assisting a unit selects its target; its target is a chain's end, so one hop further.
        reset(&mut world);
        assert_eq!(run(&mut world, r#"AssistUnit("party1")"#), Some(VICTIM));
        reset(&mut world);
        assert_eq!(
            run(&mut world, r#"AssistUnit("party1target")"#),
            Some(THIRD)
        );
        assert_eq!(
            run(&mut world, r#"AssistUnit("party1targettarget")"#),
            Some(THIRD),
            "THIRD targets nobody: silent, nothing deselected"
        );
    }

    /// `TargetUnit("npc")` and `AssistUnit("npc")` name the interaction NPC, which the reference
    /// reads on a whole-token `npc` compare: the vendor whose window is open, and for an assist the
    /// unit it targets. With no window open, or the NPC no longer held, `npc` names nobody and the
    /// selection stays.
    #[test]
    fn target_and_assist_unit_name_the_interaction_npc() {
        use crate::windows::session::InteractTarget;
        use benilla_session::net::{Guid, ObjectStore, SelfPlayer};
        use benilla_ui::script::UiScript;
        use bevy::ecs::system::RunSystemOnce;

        const ME: u64 = 1;
        const VENDOR: u64 = 0xF130_0000_9800_0001;
        const GUARD: u64 = 0xF130_0000_0000_0002;
        // `OBJECT_FIELD_TYPE` 2 and `UNIT_FIELD_TARGET` 16, a 2-field guid.
        let unit = |target: u64| {
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x09),
                (benilla_protocol::field::FIELD_UNIT_TARGET, target as u32),
                (
                    benilla_protocol::field::FIELD_UNIT_TARGET + 1,
                    (target >> 32) as u32,
                ),
            ]))
        };

        let mut world = script_world();
        world.spawn((SelfPlayer, Guid(ME), unit(0)));
        let vendor = world.spawn((Guid(VENDOR), unit(GUARD))).id();
        let guard = world.spawn((Guid(GUARD), unit(0))).id();
        let index = &mut world.resource_mut::<benilla_session::net::GuidIndex>().0;
        index.insert(VENDOR, vendor);
        index.insert(GUARD, guard);
        world.insert_resource(InteractTarget::holding(VENDOR));

        let run = |world: &mut World, lua: &str| {
            world
                .non_send_resource_mut::<UiScript>()
                .eval::<()>(lua)
                .expect("the binding runs");
            world
                .run_system_once(
                    |mut script: NonSendMut<UiScript>,
                     mut select: ScriptSelect,
                     mut ui: ResMut<UiEvents>| {
                        for request in script.take_selection_requests() {
                            select.select(request, &script, &mut ui);
                        }
                    },
                )
                .expect("the applier runs as a one-shot system");
            crate::ui_host::script::live::fire_handler_events(world);
            world.resource::<super::super::Selection>().guid
        };
        let reset = |world: &mut World| {
            let mut sel = world.resource_mut::<super::super::Selection>();
            sel.target = None;
            sel.guid = None;
        };

        assert_eq!(run(&mut world, r#"TargetUnit("npc")"#), Some(VENDOR));
        reset(&mut world);
        assert_eq!(run(&mut world, r#"TargetUnit("NPC")"#), Some(VENDOR));
        reset(&mut world);
        assert_eq!(run(&mut world, r#"AssistUnit("npc")"#), Some(GUARD));

        // The NPC streamed out with its window still up: the object manager holds no unit.
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .remove(&VENDOR);
        assert_eq!(run(&mut world, r#"TargetUnit("npc")"#), Some(GUARD));

        // The window closed: nobody, and the selection stays.
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(VENDOR, vendor);
        world.insert_resource(InteractTarget::default());
        assert_eq!(run(&mut world, r#"TargetUnit("npc")"#), Some(GUARD));
    }

    /// The path a player takes: `/script TargetUnit("npc")` typed into the stock chat box runs
    /// `SlashCmdList["SCRIPT"]` (`ChatFrame.lua:1074-1075`) and selects the vendor whose window is
    /// open.
    #[test]
    #[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
    fn typing_target_unit_npc_in_the_stock_chat_box_selects_the_vendor() {
        benilla_formats::wow_data_or_skip!();
        use crate::windows::session::InteractTarget;
        use benilla_session::net::{Guid, ObjectStore, SelfPlayer};
        use benilla_ui::script::UiScript;
        use bevy::ecs::system::RunSystemOnce;

        const ME: u64 = 1;
        const VENDOR: u64 = 0xF130_0000_9800_0001;
        let unit = || {
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_OBJECT_TYPE,
                0x09,
            )]))
        };

        let mut world = script_world();
        world.insert_non_send_resource(crate::ui_host::script::chat_tests::chat_frame());
        world.spawn((SelfPlayer, Guid(ME), unit()));
        let vendor = world.spawn((Guid(VENDOR), unit())).id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(VENDOR, vendor);
        world.insert_resource(InteractTarget::holding(VENDOR));

        let mut script = world.non_send_resource_mut::<UiScript>();
        assert!(script.focus_editbox("ChatFrameEditBox"));
        script.char_input(r#"/script TargetUnit("npc")"#);
        assert!(script.key_input("ENTER"), "the box consumes ENTER");
        world
            .run_system_once(
                |mut script: NonSendMut<UiScript>,
                 mut select: ScriptSelect,
                 mut ui: ResMut<UiEvents>| {
                    for request in script.take_selection_requests() {
                        select.select(request, &script, &mut ui);
                    }
                },
            )
            .expect("the applier runs as a one-shot system");
        crate::ui_host::script::live::fire_handler_events(&mut world);
        assert_eq!(
            world.resource::<super::super::Selection>().guid,
            Some(VENDOR)
        );
    }

    /// `TargetUnit("<name>")` and the chat `/target <name>` reach a party member out of view
    /// (`0x5202e1`): by the whole name, by a prefix, behind a visible match and ahead of ourselves,
    /// with the unheld branch's sound; never with the exact flag on a prefix, a member with no name
    /// record, or `StartAttack`'s name.
    #[test]
    fn target_by_name_selects_a_party_member_out_of_view() {
        use benilla_protocol::messages::{member_status, GroupMemberEntry};
        use benilla_session::net::{Guid, ObjectStore, SelfPlayer};
        use benilla_ui::script::UiScript;
        use bevy::ecs::system::RunSystemOnce;

        const ME: u64 = 1;
        const BRISCA: u64 = 0x1234;
        const QUILL: u64 = 0x1235;
        const CLARA: u64 = 0x1236;
        const NEAR: u64 = 0x5555;
        let store =
            |pairs: &[(u16, u32)]| ObjectStore(benilla_protocol::ObjectFields::from_pairs(pairs));
        let live = || {
            store(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            ])
        };

        let mut world = script_world();
        world.init_resource::<Messages<super::super::by_name::TargetByNameRequest>>();
        let me = world
            .spawn((SelfPlayer, Guid(ME), Transform::default(), live()))
            .id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(ME, me);
        let member = |name: &str, guid| GroupMemberEntry {
            name: name.into(),
            guid,
            status: member_status::ONLINE,
            flags: 0,
            roles: 0,
        };
        world
            .resource_mut::<crate::windows::party::GroupState>()
            .apply_list(
                0,
                0,
                vec![
                    member("Brisca", BRISCA),
                    member("Quill", QUILL),
                    member("Clara", CLARA),
                ],
                ME,
                None,
                Some(ME),
            );
        {
            // Quill has no name record.
            let mut names = world.resource_mut::<crate::units::names::NameCache>();
            for (guid, name) in [
                (ME, "Claude"),
                (BRISCA, "Brisca"),
                (CLARA, "Clara"),
                (NEAR, "Brismond"),
            ] {
                names.insert_player(guid, name.into(), None);
            }
        }

        let run = |world: &mut World, lua: &str| {
            world
                .non_send_resource_mut::<UiScript>()
                .eval::<()>(lua)
                .expect("the binding runs");
            world
                .run_system_once(
                    |mut script: NonSendMut<UiScript>,
                     mut select: ScriptSelect,
                     mut ui: ResMut<UiEvents>| {
                        for call in script.take_script_calls() {
                            match call {
                                benilla_ui::script::ScriptCall::TargetByName { name, exact } => {
                                    select.target_by_name(&name, exact, &mut ui);
                                }
                                benilla_ui::script::ScriptCall::ClearTarget => {
                                    select.clear_target(&mut ui);
                                }
                                _ => {}
                            }
                        }
                    },
                )
                .expect("the applier runs as a one-shot system");
            crate::ui_host::script::live::fire_handler_events(world);
            let sel = world.resource::<super::super::Selection>();
            (sel.target, sel.guid)
        };
        let sounds = heard;
        let select_sound = vec![r#"KitName("igCharacterSelect")"#.to_string()];

        assert_eq!(
            run(&mut world, r#"TargetUnit("Brisca")"#),
            (None, Some(BRISCA))
        );
        assert_eq!(sounds(&mut world), select_sound);
        assert_eq!(
            run(&mut world, r#"ClearTarget() TargetUnit("bri")"#),
            (None, Some(BRISCA)),
            "a prefix of the member's name"
        );
        assert_eq!(sounds(&mut world), select_sound);
        assert_eq!(
            run(&mut world, r#"ClearTarget() TargetUnit("bri", 1)"#),
            (None, None),
            "the exact flag compares the whole name"
        );
        assert_eq!(
            run(&mut world, r#"TargetUnit("Quill")"#),
            (None, None),
            "no name record, no match"
        );
        assert_eq!(
            run(&mut world, r#"TargetUnit("Cla")"#),
            (None, Some(CLARA)),
            "we scan at the group's distance, behind the member"
        );
        assert_eq!(sounds(&mut world), select_sound);
        assert_eq!(
            run(&mut world, r#"TargetUnit("Claude")"#),
            (Some(me), Some(ME)),
            "our own whole name"
        );
        assert_eq!(
            run(&mut world, r#"TargetUnit("Clau")"#),
            (Some(me), Some(ME)),
            "ourselves, when no member matches"
        );

        // A visible match outbids the member out of view; the member's whole name still wins.
        let near = world
            .spawn((Guid(NEAR), Transform::from_xyz(10.0, 0.0, 0.0), live()))
            .id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(NEAR, near);
        sounds(&mut world);
        assert_eq!(
            run(&mut world, r#"TargetUnit("Bri")"#),
            (Some(near), Some(NEAR))
        );
        assert!(
            sounds(&mut world).is_empty(),
            "the held branch is silent here"
        );
        assert_eq!(
            run(&mut world, r#"TargetUnit("brisca")"#),
            (None, Some(BRISCA))
        );

        // `StartAttack`'s name (filter mode 1) skips the group scans.
        let attack = world
            .run_system_once(|select: ScriptSelect, script: NonSend<UiScript>| {
                select.attack_unit("Clara", false, &script)
            })
            .expect("the resolve runs as a one-shot system");
        assert_eq!(attack, None);

        // The chat `/target`, with its sound off the VM.
        sounds(&mut world);
        world.write_message(super::super::by_name::TargetByNameRequest {
            name: "clar".into(),
        });
        world
            .run_system_once(super::target_by_name_requests)
            .expect("the chat drain runs as a one-shot system");
        assert_eq!(
            world.resource::<super::super::Selection>().guid,
            Some(CLARA)
        );
        assert_eq!(sounds(&mut world), select_sound);
    }

    /// `#645` & `TargetNearest` (`0x525a90`, `0x525b10`, `0x525b90`): `TargetNearestEnemyPlayer`
    /// and `TargetNearestFriendPlayer` skip closer creatures and pick matching players (with
    /// reverse `1`), while `TargetNearest` picks any unit.
    #[test]
    fn target_nearest_player_modes_skip_creatures_and_target_nearest_picks_any() {
        use benilla_formats::{FactionCatalog, FactionTemplate};
        use benilla_protocol::field::{
            FIELD_OBJECT_TYPE, FIELD_UNIT_FACTIONTEMPLATE, FIELD_UNIT_HEALTH, FIELD_UNIT_MAXHEALTH,
        };
        use benilla_session::net::{Guid, NetEntity, ObjectStore, SelfPlayer};
        use benilla_ui::script::UiScript;
        use bevy::ecs::system::RunSystemOnce;
        use std::collections::HashMap;

        const ME: u64 = 0x10;
        const ALLY_PLAYER: u64 = 0x20;
        const ENEMY_PLAYER: u64 = 0x30;
        const ENEMY_PLAYER_2: u64 = 0x31;
        const ALLY_CREATURE: u64 = 0xF130_0000_0100_0001;
        const ENEMY_CREATURE: u64 = 0xF130_0000_0200_0001;

        let human_tpl = FactionTemplate {
            faction: 1,
            group_mask: 3,
            friend_group_mask: 2,
            enemy_group_mask: 12,
            enemies: [0; 4],
            friends: [0; 4],
        };
        let orc_tpl = FactionTemplate {
            faction: 2,
            group_mask: 5,
            friend_group_mask: 4,
            enemy_group_mask: 10,
            enemies: [0; 4],
            friends: [0; 4],
        };
        let mut world = script_world();
        world.insert_resource(super::super::Factions::from_catalog(
            FactionCatalog::from_rows(
                HashMap::from([(1, human_tpl), (2, orc_tpl)]),
                HashMap::new(),
            ),
        ));
        let unit_store = |obj_type: u32, faction: u32| {
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (FIELD_OBJECT_TYPE, obj_type),
                (FIELD_UNIT_FACTIONTEMPLATE, faction),
                (FIELD_UNIT_HEALTH, 100),
                (FIELD_UNIT_MAXHEALTH, 100),
            ]))
        };
        let me = world
            .spawn((
                SelfPlayer,
                Guid(ME),
                Transform::from_xyz(0.0, 0.0, 0.0),
                unit_store(0x19, 1),
            ))
            .id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(ME, me);

        let mut spawn_unit =
            |guid: u64, kind: benilla_protocol::EntityKind, x: f32, faction: u32| {
                let obj_type = if kind == benilla_protocol::EntityKind::Player {
                    0x19
                } else {
                    0x09
                };
                let e = world
                    .spawn((
                        NetEntity {
                            kind,
                            display_id: None,
                            scale: 1.0,
                        },
                        Guid(guid),
                        Transform::from_xyz(x, 0.0, 0.0),
                        unit_store(obj_type, faction),
                    ))
                    .id();
                world
                    .resource_mut::<benilla_session::net::GuidIndex>()
                    .0
                    .insert(guid, e);
                e
            };
        // Closer creatures at 5 yd, players further at 15 yd / 25 yd.
        spawn_unit(ENEMY_CREATURE, benilla_protocol::EntityKind::Unit, 5.0, 2);
        spawn_unit(ALLY_CREATURE, benilla_protocol::EntityKind::Unit, 6.0, 1);
        spawn_unit(ENEMY_PLAYER, benilla_protocol::EntityKind::Player, 15.0, 2);
        spawn_unit(
            ENEMY_PLAYER_2,
            benilla_protocol::EntityKind::Player,
            25.0,
            2,
        );
        spawn_unit(ALLY_PLAYER, benilla_protocol::EntityKind::Player, 18.0, 1);

        let run_lua = |world: &mut World, lua: &str| -> Option<u64> {
            world
                .non_send_resource_mut::<UiScript>()
                .eval::<()>(lua)
                .unwrap();
            world
                .run_system_once(
                    |mut script: NonSendMut<UiScript>,
                     mut select: ScriptSelect,
                     mut ui: ResMut<UiEvents>| {
                        for call in script.take_script_calls() {
                            if let benilla_ui::script::ScriptCall::TargetNearest { mode, reverse } =
                                call
                            {
                                select.target_nearest(mode, reverse, &mut ui);
                            }
                        }
                    },
                )
                .unwrap();
            world.resource::<super::super::Selection>().guid
        };

        // Enemy player skips closer enemy creature at 5 yd, picks player at 15 yd, then 25 yd,
        // and reverse `1` walks back to 15 yd.
        assert_eq!(
            run_lua(&mut world, "TargetNearestEnemyPlayer()"),
            Some(ENEMY_PLAYER)
        );
        assert_eq!(
            run_lua(&mut world, "TargetNearestEnemyPlayer()"),
            Some(ENEMY_PLAYER_2)
        );
        assert_eq!(
            run_lua(&mut world, "TargetNearestEnemyPlayer(1)"),
            Some(ENEMY_PLAYER)
        );
        // Friend player skips closer friendly creature at 6 yd, picks friendly player at 18 yd.
        assert_eq!(
            run_lua(&mut world, "TargetNearestFriendPlayer()"),
            Some(ALLY_PLAYER)
        );
        // `TargetNearest` (`0x525a90`, mode 0) picks the closest unit regardless of side.
        assert_eq!(run_lua(&mut world, "TargetNearest()"), Some(ENEMY_CREATURE));
    }

    /// `#1811` (`0x525c30`, `0x525cd0`, `0x515560`, `0x5252d0`, `0x518f40`): cone direction pick,
    /// latch on `DirectionalTarget`, `TargetDirectionFinished`, `break_target` (`0x52442b`),
    /// `leave_world` (`0x528e86`), and possessed unit as origin (`0x52532c`).
    #[test]
    fn target_direction_cone_latch_zero_legs_and_possessed_origin() {
        use benilla_formats::{FactionCatalog, FactionTemplate};
        use benilla_protocol::field::{
            FIELD_OBJECT_TYPE, FIELD_PLAYER_FARSIGHT, FIELD_UNIT_CHARMEDBY,
            FIELD_UNIT_FACTIONTEMPLATE, FIELD_UNIT_FLAGS, FIELD_UNIT_HEALTH, FIELD_UNIT_MAXHEALTH,
        };
        use benilla_session::net::{Guid, NetEntity, ObjectStore, SelfGuid, SelfPlayer};
        use benilla_ui::script::UiScript;
        use bevy::ecs::system::RunSystemOnce;
        use std::collections::HashMap;

        const ME: u64 = 0x10;
        const FWD_ENEMY: u64 = 0xF130_0000_0100_0001;
        const RIGHT_ENEMY: u64 = 0xF130_0000_0200_0001;
        const RIGHT_FRIEND: u64 = 0xF130_0000_0300_0001;
        const POSSESSED: u64 = 0xF130_0000_0400_0001;
        const FAR_ENEMY: u64 = 0xF130_0000_0500_0001;

        let human_tpl = FactionTemplate {
            faction: 1,
            group_mask: 3,
            friend_group_mask: 2,
            enemy_group_mask: 12,
            enemies: [0; 4],
            friends: [0; 4],
        };
        let orc_tpl = FactionTemplate {
            faction: 2,
            group_mask: 5,
            friend_group_mask: 4,
            enemy_group_mask: 10,
            enemies: [0; 4],
            friends: [0; 4],
        };
        let mut world = script_world();
        world.insert_resource(SelfGuid(Some(ME)));
        world.insert_resource(super::super::Factions::from_catalog(
            FactionCatalog::from_rows(
                HashMap::from([(1, human_tpl), (2, orc_tpl)]),
                HashMap::new(),
            ),
        ));
        // Camera sits behind origin at (0, 2, 10) looking toward -Z (WoW North = +X).
        world.spawn((
            Camera::default(),
            Transform::from_xyz(0.0, 2.0, 10.0).looking_at(Vec3::new(0.0, 0.0, -20.0), Vec3::Y),
            benilla_world::view::WorldCamera,
        ));
        let unit_store = |faction: u32, extra: &[(u16, u32)]| {
            let mut pairs = vec![
                (FIELD_OBJECT_TYPE, 0x09),
                (FIELD_UNIT_FACTIONTEMPLATE, faction),
                (FIELD_UNIT_HEALTH, 100),
                (FIELD_UNIT_MAXHEALTH, 100),
            ];
            pairs.extend_from_slice(extra);
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&pairs))
        };
        let me = world
            .spawn((
                SelfPlayer,
                Guid(ME),
                Transform::from_xyz(0.0, 0.0, 0.0),
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                    (FIELD_OBJECT_TYPE, 0x19),
                    (FIELD_UNIT_FACTIONTEMPLATE, 1),
                    (FIELD_UNIT_HEALTH, 100),
                    (FIELD_UNIT_MAXHEALTH, 100),
                ])),
            ))
            .id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(ME, me);

        let spawn_mob = |world: &mut World, guid: u64, pos: Vec3, faction: u32| {
            let e = world
                .spawn((
                    NetEntity {
                        kind: benilla_protocol::EntityKind::Unit,
                        display_id: None,
                        scale: 1.0,
                    },
                    Guid(guid),
                    Transform::from_translation(pos),
                    unit_store(faction, &[]),
                ))
                .id();
            world
                .resource_mut::<benilla_session::net::GuidIndex>()
                .0
                .insert(guid, e);
            e
        };
        // Forward is -Z in Bevy (WoW +X); Right is +X in Bevy (WoW -Y).
        spawn_mob(&mut world, FWD_ENEMY, Vec3::new(0.0, 0.0, -15.0), 2);
        spawn_mob(&mut world, RIGHT_ENEMY, Vec3::new(8.0, 0.0, 0.0), 2);
        spawn_mob(&mut world, RIGHT_FRIEND, Vec3::new(7.0, 0.0, 0.0), 1);

        let run_dir = |world: &mut World, lua: &str| -> Option<u64> {
            world
                .non_send_resource_mut::<UiScript>()
                .eval::<()>(lua)
                .unwrap();
            world
                .run_system_once(
                    |mut script: NonSendMut<UiScript>,
                     mut select: ScriptSelect,
                     mut ui: ResMut<UiEvents>| {
                        for call in script.take_script_calls() {
                            match call {
                                benilla_ui::script::ScriptCall::TargetDirection {
                                    facing,
                                    cone,
                                    enemy,
                                } => select.target_direction(facing, cone, enemy, &mut ui),
                                benilla_ui::script::ScriptCall::TargetDirectionFinished => {
                                    select.target_direction_finished();
                                }
                                benilla_ui::script::ScriptCall::ClearTarget => {
                                    select.clear_target(&mut ui);
                                }
                                _ => {}
                            }
                        }
                    },
                )
                .unwrap();
            world.resource::<super::super::Selection>().guid
        };

        // 1. `facing = 0` picks forward enemy and latches `DirectionalTarget`.
        assert_eq!(
            run_dir(&mut world, "TargetDirectionEnemy(0)"),
            Some(FWD_ENEMY)
        );
        assert_eq!(
            world.resource::<scan::DirectionalTarget>().0,
            Some(FWD_ENEMY)
        );
        // 2. While latched, a second call selects nothing even after clearing target.
        assert_eq!(
            run_dir(&mut world, "ClearTarget() TargetDirectionEnemy(1.5708)"),
            None,
            "latch blocks second pick before TargetDirectionFinished"
        );
        // 3. `TargetDirectionFinished` zeroes the latch; now `facing = PI/2` picks right enemy,
        // and `TargetDirectionFriend` picks right friend.
        assert_eq!(
            run_dir(
                &mut world,
                "TargetDirectionFinished() TargetDirectionEnemy(1.5708)"
            ),
            Some(RIGHT_ENEMY)
        );
        assert_eq!(
            run_dir(
                &mut world,
                "ClearTarget() TargetDirectionFinished() TargetDirectionFriend(1.5708)"
            ),
            Some(RIGHT_FRIEND)
        );
        assert_eq!(
            world.resource::<scan::DirectionalTarget>().0,
            Some(RIGHT_FRIEND)
        );

        // 4. `break_target` zeroes the latch only when it names the latched guid (`0x52441b`).
        crate::windows::focus::break_target(&mut world, FWD_ENEMY);
        assert_eq!(
            world.resource::<scan::DirectionalTarget>().0,
            Some(RIGHT_FRIEND)
        );
        crate::windows::focus::break_target(&mut world, RIGHT_FRIEND);
        assert_eq!(world.resource::<scan::DirectionalTarget>().0, None);

        // 5. `leave_world` zeroes the latch unconditionally (`0x528e86`).
        world.resource_mut::<scan::DirectionalTarget>().0 = Some(FWD_ENEMY);
        crate::windows::focus::leave_world(&mut world);
        assert_eq!(world.resource::<scan::DirectionalTarget>().0, None);

        // 6. Possessed unit as origin (`0x52532c` -> `0x6dd060`): enemy 55 yd from player (out of
        // 41 yd range) but 15 yd in front of possessed unit at z = -40 is picked.
        let possessed_e = spawn_mob(&mut world, POSSESSED, Vec3::new(0.0, 0.0, -40.0), 1);
        *world.get_mut::<ObjectStore>(possessed_e).unwrap() = unit_store(
            1,
            &[
                (FIELD_UNIT_FLAGS, super::super::UNIT_FLAG_POSSESSED),
                (FIELD_UNIT_CHARMEDBY, ME as u32),
                (FIELD_UNIT_CHARMEDBY + 1, (ME >> 32) as u32),
            ],
        );
        spawn_mob(&mut world, FAR_ENEMY, Vec3::new(0.0, 0.0, -55.0), 2);
        // Move camera behind possessed unit looking -Z.
        world
            .query_filtered::<&mut Transform, With<benilla_world::view::WorldCamera>>()
            .single_mut(&mut world)
            .unwrap()
            .translation = Vec3::new(0.0, 2.0, -30.0);
        *world.get_mut::<ObjectStore>(me).unwrap() =
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (FIELD_OBJECT_TYPE, 0x19),
                (FIELD_UNIT_FACTIONTEMPLATE, 1),
                (FIELD_UNIT_HEALTH, 100),
                (FIELD_UNIT_MAXHEALTH, 100),
                (FIELD_PLAYER_FARSIGHT, POSSESSED as u32),
                (FIELD_PLAYER_FARSIGHT + 1, (POSSESSED >> 32) as u32),
            ]));
        world.insert_resource(crate::spell::auto_combat::CombatModeFlags(
            crate::spell::auto_combat::MODE_FAR_SIGHT,
        ));
        assert_eq!(
            run_dir(&mut world, "ClearTarget() TargetDirectionEnemy(0)"),
            Some(FAR_ENEMY),
            "possessed unit supplies the 41 yd range and cone origin"
        );
    }

    /// The directional walk passes over a body the last scene cull left out (`0x519019` asks
    /// `0x77f0b0` for the byte `0x7930ee` sets and `0x79314a` clears on a kept one), and takes it
    /// again once a cull keeps it.
    #[test]
    fn target_direction_skips_a_body_the_scene_cull_left_out() {
        use benilla_formats::{FactionCatalog, FactionTemplate};
        use benilla_protocol::field::{
            FIELD_OBJECT_TYPE, FIELD_UNIT_FACTIONTEMPLATE, FIELD_UNIT_HEALTH, FIELD_UNIT_MAXHEALTH,
        };
        use benilla_session::net::{Guid, NetEntity, ObjectStore, SelfGuid, SelfPlayer};
        use benilla_world::scene_list::{SceneAnimLinked, SceneBounds, SceneKept};
        use bevy::ecs::system::RunSystemOnce;

        const ME: u64 = 0x10;
        const MOB: u64 = 0xF130_0000_0100_0001;
        let mut world = script_world();
        world.insert_resource(SelfGuid(Some(ME)));
        crate::units::scene_keys::init_cull(&mut world);
        let camera = Transform::from_xyz(0.0, 2.0, 10.0).looking_to(Vec3::NEG_Z, Vec3::Y);
        world.spawn((
            Camera::default(),
            Projection::default(),
            camera,
            GlobalTransform::from(camera),
            benilla_world::view::WorldCamera,
        ));
        let side = |faction: u32, group: u32| FactionTemplate {
            faction,
            group_mask: 1 | group,
            friend_group_mask: group,
            enemy_group_mask: 14 ^ group,
            enemies: [0; 4],
            friends: [0; 4],
        };
        world.insert_resource(super::super::Factions::from_catalog(
            FactionCatalog::from_rows(
                std::collections::HashMap::from([(1, side(1, 2)), (2, side(2, 4))]),
                std::collections::HashMap::new(),
            ),
        ));
        let store = |kind: u32, faction: u32| {
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (FIELD_OBJECT_TYPE, kind),
                (FIELD_UNIT_FACTIONTEMPLATE, faction),
                (FIELD_UNIT_HEALTH, 100),
                (FIELD_UNIT_MAXHEALTH, 100),
            ]))
        };
        world.spawn((SelfPlayer, Guid(ME), Transform::default(), store(0x19, 1)));
        let at = Transform::from_xyz(0.0, 0.0, -30.0);
        let mob = world
            .spawn((
                NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                Guid(MOB),
                at,
                GlobalTransform::from(at),
                Visibility::default(),
                SceneAnimLinked::default(),
                SceneBounds {
                    bbox: [Vec3::splat(-1.0), Vec3::splat(1.0)],
                    radius: 1.0,
                },
                store(0x09, 2),
            ))
            .id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(MOB, mob);
        let pick = |world: &mut World, farclip: f32| {
            world
                .resource_mut::<benilla_world::view::ViewDistance>()
                .farclip = farclip;
            world
                .run_system_once(crate::units::scene_keys::cull_scene_anim_list)
                .expect("the scene cull runs");
            world
                .run_system_once(|mut select: ScriptSelect, mut ui: ResMut<UiEvents>| {
                    select.target_direction_finished();
                    select.clear_target(&mut ui);
                    select.target_direction(0.0, 0.0, true, &mut ui);
                })
                .expect("the pick runs");
            (
                world.get::<SceneKept>(mob).expect("a scene body").0,
                world.resource::<super::super::Selection>().guid,
            )
        };
        assert_eq!(pick(&mut world, 500.0), (true, Some(MOB)), "in view");
        assert_eq!(pick(&mut world, 20.0), (false, None), "past the far clip");
        assert_eq!(pick(&mut world, 500.0), (true, Some(MOB)), "kept again");
    }

    /// `TargetTotem(slot)` (`0x5262e0`): targets the live totem guid in `slot`, held or out of
    /// view (the setter selects a guid it does not hold), leaving selection untouched when the slot
    /// is empty.
    #[test]
    fn target_totem_selects_held_and_unheld_totems_and_ignores_empty_slot() {
        use benilla_protocol::field::{FIELD_UNIT_HEALTH, FIELD_UNIT_MAXHEALTH};
        use benilla_session::net::{Guid, NetEntity, ObjectStore, SelfPlayer};
        use benilla_ui::script::UiScript;
        use bevy::ecs::system::RunSystemOnce;

        const ME: u64 = 0x10;
        const TOTEM: u64 = 0xF130_0000_0900_0001;

        let mut world = script_world();
        world.insert_resource(crate::ui_host::script::UiClock::default());
        world.spawn((SelfPlayer, Guid(ME)));
        let totem_e = world
            .spawn((
                NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                Guid(TOTEM),
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                    (FIELD_UNIT_HEALTH, 5),
                    (FIELD_UNIT_MAXHEALTH, 5),
                ])),
            ))
            .id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(TOTEM, totem_e);

        // Populate slot 0 (1-based slot 1) via `SMSG_TOTEM_CREATED`.
        let mut totems = crate::windows::totem::Totems::default();
        totems.set_slot_for_test(0, TOTEM);
        world.insert_resource(totems);

        let run_totem = |world: &mut World, lua: &str| -> Option<u64> {
            world
                .non_send_resource_mut::<UiScript>()
                .eval::<()>(lua)
                .unwrap();
            world
                .run_system_once(
                    |mut script: NonSendMut<UiScript>,
                     mut select: ScriptSelect,
                     mut ui: ResMut<UiEvents>| {
                        for call in script.take_script_calls() {
                            if let benilla_ui::script::ScriptCall::TargetTotem(slot) = call {
                                select.target_totem(slot, &mut ui);
                            }
                        }
                    },
                )
                .unwrap();
            world.resource::<super::super::Selection>().guid
        };

        assert_eq!(run_totem(&mut world, "TargetTotem(2)"), None);
        assert_eq!(run_totem(&mut world, "TargetTotem(1)"), Some(TOTEM));

        // A totem out of view still goes to the setter, which selects its guid alone.
        const FAR_TOTEM: u64 = 0xF130_0000_0900_0002;
        world
            .resource_mut::<crate::windows::totem::Totems>()
            .set_slot_for_test(1, FAR_TOTEM);
        assert_eq!(run_totem(&mut world, "TargetTotem(2)"), Some(FAR_TOTEM));
    }
}
