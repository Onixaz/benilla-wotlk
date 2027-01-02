//! The stable window's app side: the list handler's globals (`0x5a11a0`), the view the verbs read and send through, and the window's events; a row's family comes from its creature record, whose answer fires `PET_STABLE_UPDATE` (`0x5a0e80`).

use benilla_protocol::messages::StabledPet;
use bevy::prelude::*;

use benilla_ui::script::{
    StableCallback, StableFamily, StableIntent, StableList, StableRow, UiScript,
};

use crate::frames::pet_stats::PetFamilyTables;
use crate::ui_host::script::live::UiEvents;
use crate::units::names::NameCache;
use benilla_session::net::{ClientCommand, NetCommands, SelfPlayer};

use crate::frames::session::NpcSession;
use crate::units::unit_auras::UnitAuras;

mod net;
pub(crate) use net::creature_callback;

/// `SPELL_AURA_OPEN_STABLE`: while one is up, a stable verb goes out with no master held.
pub(crate) const SPELL_AURA_OPEN_STABLE: u32 = 292;

pub(crate) struct UiStablePlugin;

impl Plugin for UiStablePlugin {
    fn build(&self, app: &mut App) {
        net::register(app);
        app.init_resource::<StableOpen>().add_systems(
            PostUpdate,
            // The model frame's render (`0x960240`), in the UI render after every `OnUpdate`.
            sync_stable_booth
                .in_set(crate::ui_host::portrait::PaneFeed)
                .in_set(crate::game_loop::RenderStep::UiRender)
                .run_if(crate::ui_host::script::ingame_ui_up)
                // Gated: the read looks the pane up by name; one more run after the close empties it.
                .run_if(
                    |open: Res<StableOpen>, booth: Res<crate::ui_host::portrait::StableBooth>| {
                        open.npc().is_some() || booth.display_id.is_some()
                    },
                ),
        );
    }
}

/// The stable globals: the master `[0xc0f6c0]`, cleared inside `ClosePetStables`, the bought slots and the list's rows as the wire gave them, which outlive a close until the next world entry (`0x5a0ec0`).
#[derive(Resource, Default)]
pub(crate) struct StableOpen {
    master: u64,
    /// Slots bought (0..=4), not slots occupied.
    pub(crate) num_stable_slots: u8,
    /// The wire rows in wire order.
    pub(crate) pets: Vec<StabledPet>,
}

impl StableOpen {
    /// The list handler's writes (`0x5a11a0`).
    pub(crate) fn open(&mut self, npc: u64, num_stable_slots: u8, pets: Vec<StabledPet>) {
        self.master = npc;
        self.num_stable_slots = num_stable_slots;
        self.pets = pets;
    }

    /// The close (`0x5a0f10`, the verb's `0x5a1996`): the master cleared; whether one was held.
    pub(crate) fn close(&mut self) -> bool {
        std::mem::take(&mut self.master) != 0
    }

    /// The world entry's reset (`0x5a0ec0`).
    pub(crate) fn clear(&mut self) {
        self.master = 0;
        self.num_stable_slots = 0;
        self.pets.clear();
    }

    /// The current pet's record: each current row is copied into it, so the last one stands
    /// (`0x5a12c6`).
    pub(crate) fn current(&self) -> Option<&StabledPet> {
        self.pets.iter().rfind(|p| p.is_current())
    }

    /// The stabled rows, in wire order: Lua indices `1..`.
    pub(crate) fn stabled(&self) -> impl Iterator<Item = &StabledPet> {
        self.pets.iter().filter(|p| !p.is_current())
    }

    /// The globals as the verbs read them.
    fn list(&self) -> StableList {
        let row = |p: &StabledPet| StableRow {
            pet_number: p.pet_number,
            entry: p.creature_entry,
            level: p.level,
            name: p.name.clone(),
        };
        StableList {
            master: self.master,
            num_slots: u32::from(self.num_stable_slots),
            current: self.current().map(row).unwrap_or_default(),
            stabled: self.stabled().map(row).collect(),
        }
    }
}

/// The portrait and the interaction close find the stable by its master.
impl NpcSession for StableOpen {
    fn npc(&self) -> Option<u64> {
        Some(self.master).filter(|&m| m != 0)
    }

    fn close(&mut self) {
        StableOpen::close(self);
    }
}

/// The stable window's close (`0x5a0f10`): with a master held, or `forced`, the interact target cleared on the master (`0x5a0f2c`), whose interaction close re-enters this through the stable leg while the master held it (`0x513065`), then the master zeroed and `PET_STABLE_CLOSED` fired (`0x5a0f4c`).
pub(crate) fn close_stables(world: &mut World, forced: bool) {
    let master = world.get_resource::<StableOpen>().and_then(|o| o.npc());
    if master.is_none() && !forced {
        return;
    }
    if let Some(master) = master {
        crate::frames::session::clear_interact_target(world, master);
    }
    if let Some(mut open) = world.get_resource_mut::<StableOpen>() {
        open.close();
    }
    if let Some(mut ui) = world.get_resource_mut::<UiEvents>() {
        ui.fire("PET_STABLE_CLOSED", vec![]);
    }
}

/// The interaction close's stable leg (`0x513065`), its target already zeroed: the close with a master held.
pub(crate) fn close_by_interaction(world: &mut World) {
    close_stables(world, false);
}

/// The forced close an open-stable aura's removal runs (`0x71ea25`): `PET_STABLE_CLOSED` fired held or not, twice with a master held.
pub(crate) fn close_forced(world: &mut World) {
    close_stables(world, true);
}

/// The world leave's stable part (`0x528d5a`, `0x5a1160`): a held master closes, firing `PET_STABLE_CLOSED` twice.
pub(crate) fn leave_world(world: &mut World) {
    close_stables(world, false);
}

/// `MSG_LIST_STABLED_PETS`' master (`0x5a11b9`-`0x5a11ed`): another master than the held one takes the interact target, whose interaction close takes the window bound to the old one, then is stored.
pub(crate) fn set_master(world: &mut World, npc: u64) {
    if world.get_resource::<StableOpen>().and_then(|o| o.npc()) == Some(npc) {
        return;
    }
    crate::frames::session::set_interact_target(world, npc);
    crate::ui_host::script::live::in_turn(world, move |w| {
        if let Some(mut open) = w.get_resource_mut::<StableOpen>() {
            open.master = npc;
        }
    });
}

/// The UI world entry's stable reset (`0x528244`): the globals and the selection zeroed.
pub(crate) fn enter_world(world: &mut World) {
    if let Some(mut open) = world.get_resource_mut::<StableOpen>() {
        open.clear();
    }
    if let Some(mut ui) = world.get_resource_mut::<UiEvents>() {
        ui.write(UiScript::reset_stable_selection);
    }
}

/// What the stable verbs read and send through when called, part of the VM's live view.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct StableView<'w, 's> {
    /// Written inside `ClosePetStables` and by a miss's ask, through the lent view.
    open: Option<ResMut<'w, StableOpen>>,
    names: Option<Res<'w, NameCache>>,
    commands: Option<Res<'w, NetCommands>>,
    families: Option<Res<'w, PetFamilyTables>>,
    talents: Option<Res<'w, crate::frames::talent::Talents>>,
    prices: Option<Res<'w, StableSlotPrices>>,
    spells: Option<Res<'w, crate::frames::action::Spells>>,
    self_auras: Query<'w, 's, &'static UnitAuras, With<SelfPlayer>>,
}

impl StableView<'_, '_> {
    /// The stable globals, read by a system between its calls into Lua.
    pub(crate) fn open(&self) -> Option<&StableOpen> {
        self.open.as_deref()
    }

    pub(crate) fn list(&self) -> StableList {
        self.open.as_ref().map(|o| o.list()).unwrap_or_default()
    }

    /// Creature `entry`'s family parts; a miss asks with our guid as the requester and queues `callback` (`0x5a13c1`).
    pub(crate) fn family(
        &mut self,
        entry: u32,
        callback: Option<StableCallback>,
        me: u64,
        name_waits: Option<&mut crate::units::names::NameWaits>,
    ) -> Option<StableFamily> {
        let names = self.names.as_deref()?;
        let Some(record) = names.creature_record(entry) else {
            // With no callback the cache asks nothing (`0x67b6d0`).
            let callback = callback?;
            if let Some(commands) = self.commands.as_deref() {
                let _ = names.resolve_creature(entry, me, commands);
            }
            if let Some(waits) = name_waits {
                waits.wait(
                    crate::units::names::NameKey::Creature(entry),
                    crate::units::names::NameWait::Stable(callback),
                );
            }
            return None;
        };
        let tables = self.families.as_deref()?;
        let row = tables.families.get(record.pet_family)?;
        Some(StableFamily {
            icon: tables
                .families
                .icon(record.pet_family)
                .unwrap_or_default()
                .to_string(),
            name: row.name.clone(),
            // The first `TalentTab.dbc` row admitting the family's talent type, in file order.
            talent_tree: self.talents.as_deref().and_then(|t| {
                Some(
                    t.catalog
                        .tabs_for_pet(row.pet_talent_type)
                        .first()?
                        .name
                        .clone(),
                )
            }),
            diet: tables
                .foods
                .for_mask(row.pet_food_mask)
                .into_iter()
                .map(str::to_string)
                .collect(),
        })
    }

    /// Creature `entry`'s record is cached.
    pub(crate) fn has_record(&self, entry: u32) -> bool {
        self.names
            .as_deref()
            .is_some_and(|n| n.creature_record(entry).is_some())
    }

    /// `StableSlotPrices.dbc` row `slot`'s price.
    pub(crate) fn slot_price(&self, slot: u32) -> Option<u32> {
        let purchased = u8::try_from(slot.checked_sub(1)?).ok()?;
        self.prices.as_deref()?.0.next_slot_price(purchased)
    }

    /// Send `verb` to the held master, guid 0 with none, as the verbs put it (`0x5a19c0`).
    pub(crate) fn send(&self, verb: StableIntent) {
        let Some(commands) = self.commands.as_deref() else {
            return;
        };
        let npc = self.list().master;
        debug!("ui_stable: {verb:?} (stable master {npc:#x})");
        let command = match verb {
            StableIntent::Stable => ClientCommand::StablePet { npc },
            StableIntent::Unstable(pet_number) => ClientCommand::UnstablePet { npc, pet_number },
            StableIntent::Swap(pet_number) => ClientCommand::StableSwapPet { npc, pet_number },
            StableIntent::BuySlot => ClientCommand::BuyStableSlot { npc },
        };
        let _ = commands.0.send(command);
    }

    /// Our auras with an open-stable effect, `cancelable` keeping only those (`0x726e8c`).
    fn open_stable_auras(&self, cancelable: bool) -> Vec<u32> {
        let (Ok(auras), Some(spells)) = (self.self_auras.single(), self.spells.as_deref()) else {
            return Vec::new();
        };
        auras
            .iter()
            .filter(|a| {
                !cancelable
                    || a.flags & benilla_protocol::messages::AURA_UPDATE_FLAG_CANCELABLE != 0
            })
            .filter(|a| {
                spells
                    .catalog
                    .get(a.spell_id)
                    .is_some_and(|rec| rec.effect_apply_aura.contains(&SPELL_AURA_OPEN_STABLE))
            })
            .map(|a| a.spell_id)
            .collect()
    }

    /// An open-stable aura is on us, `StablePet`'s second gate (`0x5a19c0`).
    pub(crate) fn open_stable_aura(&self) -> bool {
        !self.open_stable_auras(false).is_empty()
    }

    /// `ClosePetStables`' writes (`0x5a1971`, `0x5a1996`): our open-stable auras cancelled, then the master cleared; whether one was held.
    pub(crate) fn close(&mut self) -> bool {
        if let Some(commands) = self.commands.as_deref() {
            for spell_id in self.open_stable_auras(true) {
                let _ = commands.0.send(ClientCommand::CancelAura { spell_id });
            }
        }
        self.open.as_deref_mut().is_some_and(StableOpen::close)
    }
}

/// The stable pane as its model frame renders (`0x960240`): its facing, and the creature record
/// `SetPetStablePaperdoll` set on it inside its call (`0x597840` at `0x5a1679`), drawn by the
/// record's display.
pub(crate) fn sync_stable_booth(
    script: Option<NonSend<UiScript>>,
    open: Res<StableOpen>,
    names: Res<NameCache>,
    mut booth: ResMut<crate::ui_host::portrait::StableBooth>,
) {
    let Some(script) = script else {
        return;
    };
    // A closed stable hides the pane, which draws nothing.
    let pane = open.npc().and_then(|_| script.model_pane("PetStableModel"));
    let yaw = pane.as_ref().map_or(0.61, |m| m.facing);
    let call = pane.as_ref().map_or(0, |m| m.creature_set);
    let display = pane
        .and_then(|m| m.creature)
        .and_then(|entry| names.creature_record(entry))
        .map(|r| r.display_id)
        .filter(|&d| d != 0);
    if booth.yaw != yaw {
        booth.yaw = yaw;
    }
    if booth.display_id != display {
        booth.display_id = display;
    }
    if booth.call != call {
        booth.call = call;
    }
    let dress = crate::units::entities::frame_scene::CreatureDress::of_pane(
        script.model_pane_kind("PetStableModel"),
    );
    if booth.dress != dress {
        booth.dress = dress;
    }
}

/// `StableSlotPrices.dbc`, the purchase row's prices; absent, the row quotes 0.
#[derive(Resource)]
pub(crate) struct StableSlotPrices(pub(crate) benilla_formats::StableSlotPrices);

#[cfg(test)]
mod tests {
    use super::*;

    /// A wire row: `current` clears flags bit `0x2`, as for the current pet.
    fn row(n: u32, entry: u32, current: bool) -> StabledPet {
        StabledPet {
            pet_number: n + 100,
            creature_entry: entry,
            level: 30,
            name: format!("pet{n}"),
            flags: if current { 1 } else { 3 },
        }
    }

    fn open_with(pets: Vec<StabledPet>) -> StableOpen {
        let mut open = StableOpen::default();
        open.open(0x42, 4, pets);
        open
    }

    /// The close clears the master and keeps the list; the world entry zeroes both.
    #[test]
    fn the_close_keeps_the_list_and_the_world_entry_zeroes_it() {
        let mut open = open_with(vec![row(1, 2, false), row(0, 1, true)]);
        assert!(open.close());
        assert!(!open.close(), "a second close finds no master");
        let list = open.list();
        assert_eq!((list.master, list.stabled.len()), (0, 1));
        assert_eq!(list.current.pet_number, 100);
        open.clear();
        assert_eq!(open.list(), StableList::default());
    }
}
