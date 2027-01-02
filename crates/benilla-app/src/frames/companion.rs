//! The companion lists behind `GetNumCompanions` (`0x53c2a0`), `GetCompanionInfo` (`0x53e2c0`), `GetCompanionCooldown` (`0x53e490`), `CallCompanion` (`0x53e5e0`), `DismissCompanion` (`0x53e6b0`) and `SummonRandomCritter` (`0x53e7e0`), filled by the spell handlers' known-spell add (`0x5426a5`) with spell ids the verbs resolve when called and sorted by creature name once no record is pending (`0x53cec0`); each event fires from the handler that causes it, and the active flag is the click paths' own test (`0x802cb0`).

use bevy::prelude::*;

use benilla_formats::{CompanionKind, SpellCatalog, SummonPropertiesCatalog, SPELL_AURA_MOUNTED};
use benilla_ui::script::{CompanionType, CompanionView, ScriptValue, UiScript};

use crate::frames::action::Spells;
use crate::spell::SummonSlots;
use crate::ui_host::script::live::UiEvents;
use crate::units::names::{NameCache, NameKey};
use crate::units::unit_auras::UnitAuras;
use benilla_session::net::{ClientCommand, NetCommands, ObjectStore, SelfPlayer};
use benilla_ui::frames::action::errors::UiError;

/// `SkillLine.dbc` "Companion Pets": `SummonRandomCritter`'s pool (`0x6e7bc4`).
pub(crate) const SKILL_LINE_COMPANIONS: u32 = 778;

pub(crate) struct UiCompanionPlugin;

impl Plugin for UiCompanionPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CompanionLists>()
            .init_resource::<KnownSpellBuffer>()
            // The model frame's render (`0x960240`), in the UI render after every `OnUpdate`.
            .add_systems(
                PostUpdate,
                sync_companion_booth
                    .in_set(crate::ui_host::portrait::PaneFeed)
                    .in_set(crate::game_loop::RenderStep::UiRender)
                    .run_if(crate::ui_host::script::ingame_ui_up),
            );
        net::register(app);
    }
}

/// The companion lists (`0xbe8df4`), their pending records and the random pool (`0x6e7bc4`).
#[derive(Resource, Default)]
pub(crate) struct CompanionLists {
    /// Critters, then mounts: spell ids in add order until sorted.
    lists: [Vec<u32>; 2],
    /// One `(creature, notify)` per add whose record was asked: the callback's count and argument (`0x53ebc0`).
    pending: Vec<(u32, bool)>,
    /// The known spells of skill line 778, in add order.
    random_pool: Vec<u32>,
}

/// A list's slot in [`CompanionLists`], the type parse's order (`0x53b600`).
fn slot_of(kind: CompanionKind) -> usize {
    match kind {
        CompanionKind::Critter => 0,
        CompanionKind::Mount => 1,
    }
}

fn type_slot(ty: CompanionType) -> usize {
    match ty {
        CompanionType::Critter => 0,
        CompanionType::Mount => 1,
    }
}

impl CompanionLists {
    /// List `ty`'s spells in order.
    pub(crate) fn list(&self, ty: CompanionType) -> &[u32] {
        &self.lists[type_slot(ty)]
    }

    /// The random-critter pool.
    pub(crate) fn random_pool(&self) -> &[u32] {
        &self.random_pool
    }

    /// The pool's add for a known spell of skill line 778 (`0x6e7bc4`).
    fn pool(&mut self, spell_id: u32, line: Option<u32>) {
        if line == Some(SKILL_LINE_COMPANIONS) && !self.random_pool.contains(&spell_id) {
            self.random_pool.push(spell_id);
        }
    }

    /// The companion list update (`0x53cec0`): with no record pending each non-empty list sorts by its creature's name (`0x53c7c0`); whether one sorted, which fires `COMPANION_UPDATE`.
    fn update(&mut self, name_of: &dyn Fn(u32) -> String) -> bool {
        if !self.pending.is_empty() {
            return false;
        }
        let mut sorted = false;
        for list in &mut self.lists {
            if list.is_empty() {
                continue;
            }
            list.sort_by_cached_key(|&spell_id| (name_of(spell_id).to_lowercase(), spell_id));
            sorted = true;
        }
        sorted
    }
}

/// What one add, unlearn or answer reads: the catalogs, the creature cache and the queue the calling handler fires into.
pub(crate) struct CompanionCx<'a> {
    pub(crate) catalog: &'a SpellCatalog,
    pub(crate) summons: &'a SummonPropertiesCatalog,
    pub(crate) names: &'a NameCache,
    pub(crate) name_waits: Option<&'a mut crate::units::names::NameWaits>,
    pub(crate) commands: &'a NetCommands,
    pub(crate) ui: &'a mut UiEvents,
}

impl CompanionCx<'_> {
    /// A listed spell's creature name for the sort, `answered` standing in for the record the calling handler carries.
    fn sort_name(&self, spell_id: u32, answered: Option<(u32, &str)>) -> String {
        let creature = self
            .catalog
            .get(spell_id)
            .map_or(0, |d| d.companion_creature());
        match answered {
            Some((entry, name)) if entry == creature => name.to_string(),
            _ => self
                .names
                .creature_record(creature)
                .map(|r| r.name.clone())
                .unwrap_or_default(),
        }
    }

    /// The update and its `COMPANION_UPDATE`.
    fn update(&mut self, lists: &mut CompanionLists, answered: Option<(u32, &str)>) {
        let sorted = {
            let names = |spell_id| self.sort_name(spell_id, answered);
            lists.update(&names)
        };
        if sorted {
            self.ui.fire("COMPANION_UPDATE", Vec::new());
        }
    }

    /// The learn line, shown in turn (`0x5427be`).
    fn learn_line(&mut self, name: &str) {
        crate::frames::action::show_in_turn(
            self.ui,
            "ui_companion",
            UiError::s("ERR_LEARN_COMPANION_S", name.to_string()),
        );
    }
}

/// The known-spell add's companion arm (`0x5426a5`): the spell joins its list and its creature's record is asked; a live learn (`notify`) with the record cached shows the learn line, updates and fires `COMPANION_LEARNED` (`0x5427be`), and a miss waits on the answer.
pub(crate) fn add_known(
    lists: &mut CompanionLists,
    spell_id: u32,
    notify: bool,
    line: Option<u32>,
    cx: &mut CompanionCx,
) -> Option<u32> {
    lists.pool(spell_id, line);
    let d = cx.catalog.get(spell_id).filter(|d| d.in_name_cache())?;
    let kind = d.companion_kind(cx.summons)?;
    lists.lists[slot_of(kind)].push(spell_id);
    let creature = d.companion_creature();
    match cx.names.answer(NameKey::Creature(creature), 0, cx.commands) {
        None => {
            lists.pending.push((creature, notify));
            if let Some(waits) = cx.name_waits.as_deref_mut() {
                waits.wait_once(
                    NameKey::Creature(creature),
                    crate::units::names::NameWait::Companion,
                );
            }
        }
        Some(name) if notify => {
            let name = name.unwrap_or_default().to_string();
            cx.learn_line(&name);
            cx.update(lists, None);
            cx.ui.fire("COMPANION_LEARNED", Vec::new());
        }
        Some(_) => {}
    }
    Some(tutorial_of(kind))
}

/// The tutorial an add to `kind`'s list triggers, before its record is asked (`0x542751`, `0x54275a`).
fn tutorial_of(kind: CompanionKind) -> u32 {
    match kind {
        CompanionKind::Critter => crate::frames::tutorial::id::COMPANION_CRITTER,
        CompanionKind::Mount => crate::frames::tutorial::id::COMPANION_MOUNT,
    }
}

/// The known-spell buffer the active player's init replays (`0xc9eb3c`): `SMSG_INITIAL_SPELLS` sets it (`0x6df0c0`), a learn, removal or supersede before our object exists edits it (`0x6e7de0`, `0x6e7888`, `0x6e7ed1` rename, `0x6e7f36` append), and leaving the world empties it (`0x4065c3`).
#[derive(Resource, Default)]
pub(crate) struct KnownSpellBuffer(pub(crate) Vec<u32>);

/// No summon rows, before the catalog loads.
pub(crate) static EMPTY_SUMMONS: std::sync::LazyLock<benilla_formats::SummonPropertiesCatalog> =
    std::sync::LazyLock::new(Default::default);

/// What the active player's init reads to replay the buffer into the lists.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct CompanionInit<'w> {
    buffer: Res<'w, KnownSpellBuffer>,
    lists: ResMut<'w, CompanionLists>,
    spells: Option<Res<'w, Spells>>,
    summons: Option<Res<'w, SummonSlots>>,
    names: Option<Res<'w, NameCache>>,
    name_waits: Option<ResMut<'w, crate::units::names::NameWaits>>,
    commands: Option<Res<'w, NetCommands>>,
    skill_lines: Option<Res<'w, crate::frames::spellbook::SkillLines>>,
    ui: ResMut<'w, UiEvents>,
    /// The book its update rebuilds between the adds and the companion update (`0x6e7fdb`).
    book: ResMut<'w, crate::frames::spellbook::SpellBook>,
    schools: ResMut<'w, crate::frames::cast::InterruptSchools>,
    actions: Res<'w, crate::frames::action::PlayerActions>,
}

/// The active player's init (`0x6e7f50`), run as our object is created with its race, class and form byte: the lists cleared (`0x6e7f9d`), then each buffered spell's add at its own step (`0x6e7fb0`-`0x6e7fd3` -> `0x6e7fc5`), then the tail.
pub(crate) fn active_player_init(In((race, class, form)): In<(u8, u8, u8)>, init: CompanionInit) {
    let CompanionInit {
        buffer,
        mut lists,
        mut ui,
        mut book,
        ..
    } = init;
    book.set_race_class(race, class);
    book.clear_registered();
    {
        use crate::frames::action::usable_cache::{edit_step, ListEdit};
        ui.world(edit_step(ListEdit::Rebuild));
    }
    *lists = CompanionLists::default();
    ui.world(crate::frames::tradeskill::clear_recipes);
    for &spell_id in &buffer.0 {
        ui.world(move |world: &mut World| init_add(world, spell_id, race, class));
    }
    ui.world(move |world: &mut World| {
        if let Err(e) = world.run_system_cached_with(active_player_init_tail, form) {
            warn!("companions: the active player's init tail did not run: {e}");
        }
    });
}

/// One buffered spell's add without a line (`0x6e7fc5` -> `0x6e7b00`): the registrar's language case, its companion arm, then a recipe's line and whole rebuild, whose update fires before the next add.
fn init_add(world: &mut World, spell_id: u32, race: u8, class: u8) {
    world.resource_scope(|world, mut ui: Mut<UiEvents>| {
        let spells = world.get_resource::<crate::frames::action::Spells>();
        crate::frames::unit::player::language_learned(&mut *ui, spells, spell_id);
    });
    if let Err(e) = world.run_system_cached_with(init_add_companion, (spell_id, race, class)) {
        warn!("companions: the init's add of {spell_id} did not run: {e}");
    }
    crate::frames::tradeskill::recipe_learned(world, spell_id);
}

/// The add's companion arm for one buffered spell, its tutorial triggered (`0x542751`).
fn init_add_companion(In((spell_id, race, class)): In<(u32, u8, u8)>, init: CompanionInit) {
    let CompanionInit {
        mut lists,
        spells,
        summons,
        names,
        mut name_waits,
        commands,
        skill_lines,
        mut ui,
        ..
    } = init;
    let (Some(spells), Some(summons), Some(names), Some(commands)) = (
        spells.as_deref(),
        summons.as_deref(),
        names.as_deref(),
        commands.as_deref(),
    ) else {
        return;
    };
    let line = skill_lines
        .as_deref()
        .and_then(|s| s.catalog.spell_to_line(spell_id, race, class));
    let mut cx = CompanionCx {
        catalog: &spells.catalog,
        summons: &summons.0,
        names,
        name_waits: name_waits.as_deref_mut(),
        commands,
        ui: &mut ui,
    };
    let tutorial = add_known(&mut lists, spell_id, false, line, &mut cx);
    // The add's tutorial at its step (`0x542751`, `0x54275a`).
    if let Some(id) = tutorial {
        crate::frames::tutorial::queue_trigger(&mut ui, id);
    }
}

/// The init after its adds: the book update with its re-sort and masks (`0x6e7fdb`), then one companion update (`0x6e7fe3`); shapeshifted, the usable update (`0x6e8059`), the selection update (`0x6e805e`), the form's preset bar and the bonus update (`0x6e8063`, `0x6e8068`), then `UPDATE_SHAPESHIFT_FORM` (`0x6e8074`).
fn active_player_init_tail(In(form): In<u8>, init: CompanionInit) {
    let CompanionInit {
        mut lists,
        spells,
        summons,
        names,
        commands,
        skill_lines,
        mut ui,
        mut book,
        mut schools,
        actions,
        ..
    } = init;
    {
        let inputs = crate::frames::spellbook::BookInputs {
            known: &actions.spells,
            spells: spells.as_deref(),
            summons: summons.as_deref().map_or(&EMPTY_SUMMONS, |s| &s.0),
            skill_lines: skill_lines.as_deref().map(|s| &*s.catalog),
        };
        // Our object's init passes its first argument set (`0x6e7fd5`).
        book.update(&inputs, &mut schools, &mut ui, true);
    }
    if let (Some(spells), Some(summons), Some(names), Some(commands)) = (
        spells.as_deref(),
        summons.as_deref(),
        names.as_deref(),
        commands.as_deref(),
    ) {
        CompanionCx {
            catalog: &spells.catalog,
            summons: &summons.0,
            names,
            name_waits: None,
            commands,
            ui: &mut ui,
        }
        .update(&mut lists, None);
    }
    // The stored action table goes on the bar (`0x6e8000`-`0x6e8046`), then the shapeshifted tail.
    ui.world(crate::spell::net::put_action_table);
    // Shapeshifted only (`0x6e8050`-`0x6e8057`): a form row that is no stance; a form the table
    // lacks is none.
    let shifted = spells
        .as_deref()
        .and_then(|s| s.forms.get(&u32::from(form)))
        .is_some_and(|row| crate::spell::validator::is_shapeshifted(form, row.flags));
    if shifted {
        ui.world(crate::frames::action::usable_cache::step(
            crate::frames::action::usable_cache::Pass::Full,
        ));
        crate::frames::action::signals::selection(&mut ui);
        // The form's preset bar and the bonus update (`0x6e8063`, `0x6e8068`).
        ui.world(crate::frames::action::bonus::form_changed);
        ui.fire("UPDATE_SHAPESHIFT_FORM", Vec::new());
    }
}

/// The known-spell removal's companion arm (`0x53fad0`): a listed spell leaves its list, then the update and `COMPANION_UNLEARNED`.
pub(crate) fn remove_known(lists: &mut CompanionLists, spell_id: u32, cx: &mut CompanionCx) {
    lists.random_pool.retain(|&s| s != spell_id);
    let Some(kind) = cx
        .catalog
        .get(spell_id)
        .and_then(|d| d.companion_kind(cx.summons))
    else {
        return;
    };
    let list = &mut lists.lists[slot_of(kind)];
    let Some(at) = list.iter().position(|&s| s == spell_id) else {
        return;
    };
    list.remove(at);
    cx.update(lists, None);
    cx.ui.fire("COMPANION_UNLEARNED", Vec::new());
}

/// The creature-record callback (`0x53ebc0`), once per add that waited on `entry`: a live learn's answered record shows the learn line, updates and fires `COMPANION_LEARNED`; otherwise the last answer updates.
pub(crate) fn record_answered(
    lists: &mut CompanionLists,
    entry: u32,
    name: Option<&str>,
    cx: &mut CompanionCx,
) {
    while let Some(at) = lists.pending.iter().position(|&(c, _)| c == entry) {
        let (_, notify) = lists.pending.remove(at);
        let answered = name.map(|n| (entry, n));
        match name {
            Some(name) if notify => {
                cx.learn_line(name);
                // The update, `COMPANION_LEARNED` and the later callbacks after the line's listeners (`0x5427be`).
                let name = name.to_string();
                cx.ui
                    .world(move |world| learned_after_line(world, entry, name));
                return;
            }
            _ if lists.pending.is_empty() => cx.update(lists, answered),
            _ => {}
        }
    }
}

/// A learn line's tail in the creature-record callback (`0x53ebc0`): the update and `COMPANION_LEARNED`, then the callbacks still filed on `entry` as a step after its listeners (`0x53ec20` returns before the next callback).
fn learned_after_line(world: &mut World, entry: u32, name: String) {
    with_cx(
        world,
        entry,
        name,
        "a companion learn's tail",
        |lists, entry, name, cx| {
            cx.update(lists, Some((entry, name)));
            cx.ui.fire("COMPANION_LEARNED", Vec::new());
            let name = name.to_string();
            cx.ui
                .world(move |world| later_callbacks(world, entry, name));
        },
    );
}

/// The callbacks still filed on `entry` once a learn's signal has run (`0x53ebc0`).
fn later_callbacks(world: &mut World, entry: u32, name: String) {
    with_cx(
        world,
        entry,
        name,
        "a companion record's later callbacks",
        |lists, entry, name, cx| {
            record_answered(lists, entry, Some(name), cx);
        },
    );
}

/// A step over the lists and a [`CompanionCx`], with the answered entry and name.
type CxStep = fn(&mut CompanionLists, u32, &str, &mut CompanionCx);

/// `f` over the lists and a [`CompanionCx`] built from the `World`; nothing without the spells.
fn with_cx(world: &mut World, entry: u32, name: String, what: &'static str, f: CxStep) {
    let ran = world.run_system_cached_with(
        |In((entry, name, f)): In<(u32, String, CxStep)>,
         mut lists: ResMut<CompanionLists>,
         spells: Option<Res<crate::frames::action::Spells>>,
         summons: Res<crate::spell::SummonSlots>,
         names: Res<NameCache>,
         commands: Res<NetCommands>,
         mut ui: ResMut<UiEvents>| {
            let Some(spells) = spells.as_deref() else {
                return;
            };
            let mut cx = CompanionCx {
                catalog: &spells.catalog,
                summons: &summons.0,
                names: &names,
                name_waits: None,
                commands: &commands,
                ui: &mut ui,
            };
            f(&mut lists, entry, &name, &mut cx);
        },
        (entry, name, f),
    );
    crate::frames::cast::step_ran(ran, what);
}

/// One `COMPANION_UPDATE "MOUNT"` per `MOUNTED` effect of `spell_id` as an aura of it comes on any unit (`0x724a6b`) or goes on us (`0x71e9b2`).
pub(crate) fn mount_updates(spell_id: u32, catalog: &SpellCatalog, ui: &mut UiEvents) {
    let effects = catalog.get(spell_id).map_or(0, |d| {
        d.effect_apply_aura
            .iter()
            .filter(|&&a| a == SPELL_AURA_MOUNTED)
            .count()
    });
    for _ in 0..effects {
        ui.fire("COMPANION_UPDATE", vec![ScriptValue::Str("MOUNT".into())]);
    }
}

/// `COMPANION_UPDATE "CRITTER"`, from our `UNIT_FIELD_CRITTER` watch (`0x6cf722`).
pub(crate) fn critter_update(ui: &mut UiEvents) {
    ui.fire("COMPANION_UPDATE", vec![ScriptValue::Str("CRITTER".into())]);
}

/// A critter guid's entry bits, as `0x802dd8` takes them: bits 24..51, whatever the high word.
pub(crate) fn critter_entry(guid: u64) -> u32 {
    ((guid >> 24) & 0x0fff_ffff) as u32
}

/// One companion as `GetCompanionInfo` reads it when called: the creature's cached name, the active icon while active (`0x53e3d3`), and the active test against our own fields and auras.
pub(crate) fn companion_view(
    spell_id: u32,
    catalog: &SpellCatalog,
    summons: &SummonPropertiesCatalog,
    name_of: &dyn Fn(u32) -> Option<String>,
    me: Option<crate::frames::action::toggle::ActiveUnit>,
) -> Option<CompanionView> {
    let d = catalog.get(spell_id)?;
    d.companion_kind(summons)?;
    let creature_id = d.companion_creature();
    // The click paths' own test on the active player (`0x53e3d3`); with no player it answers false (`0x802cbf`).
    let active = me.is_some_and(|me| {
        crate::frames::action::toggle::is_active_spell(spell_id, d, me, catalog, summons)
    });
    let icon = crate::frames::action::toggle::shown_icon(d, active);
    Some(CompanionView {
        creature_id,
        name: name_of(creature_id),
        spell_id,
        icon,
        active,
    })
}

/// What the companion verbs read at call time, part of the VM's live view.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct CompanionLive<'w, 's> {
    lists: Option<Res<'w, CompanionLists>>,
    spells: Option<Res<'w, Spells>>,
    summons: Option<Res<'w, SummonSlots>>,
    names: Option<Res<'w, NameCache>>,
    commands: Option<Res<'w, NetCommands>>,
    me: Query<'w, 's, (&'static ObjectStore, Option<&'static UnitAuras>), With<SelfPlayer>>,
    seat: Query<'w, 's, &'static crate::units::vehicle::Passenger, With<SelfPlayer>>,
    /// The vehicle our seat names, the active test's own-vehicle arm (`0x802cf3`).
    index: Option<Res<'w, benilla_session::net::GuidIndex>>,
    stores: Query<'w, 's, &'static ObjectStore>,
}

impl CompanionLive<'_, '_> {
    pub(crate) fn spells(&self, ty: CompanionType) -> Vec<u32> {
        self.lists
            .as_ref()
            .map_or_else(Vec::new, |l| l.list(ty).to_vec())
    }

    pub(crate) fn random_pool(&self) -> Vec<u32> {
        self.lists
            .as_ref()
            .map_or_else(Vec::new, |l| l.random_pool().to_vec())
    }

    /// List `ty`'s companion at `index`, its name asked on a miss (`0x53e2c0`).
    pub(crate) fn info(&self, ty: CompanionType, index: usize) -> Option<CompanionView> {
        let spell_id = *self.lists.as_ref()?.list(ty).get(index)?;
        let (spells, summons) = (self.spells.as_deref()?, self.summons.as_deref()?);
        let name_of = |entry: u32| {
            let (names, commands) = (self.names.as_deref()?, self.commands.as_deref()?);
            names
                .answer(NameKey::Creature(entry), 0, commands)
                .flatten()
                .map(str::to_string)
        };
        companion_view(
            spell_id,
            &spells.catalog,
            &summons.0,
            &name_of,
            self.active_unit(),
        )
    }

    /// The active player as the active test reads it (`0x802cb0`), `None` with no player object (`0x802cbf`).
    pub(crate) fn active_unit(&self) -> Option<crate::frames::action::toggle::ActiveUnit<'_>> {
        let (store, auras) = self.me.iter().next()?;
        let own_vehicle = self.seat.iter().next().and_then(|seat| {
            let vehicle = self.index.as_ref()?.0.get(&seat.vehicle)?;
            let vehicle = self.stores.get(*vehicle).ok().map(|v| &v.0);
            crate::frames::action::toggle::own_vehicle(vehicle, store.0.object_guid())
        });
        Some(crate::frames::action::toggle::ActiveUnit::player(
            &store.0,
            auras,
            own_vehicle,
        ))
    }

    /// The active test of spell `d` on the active player (`0x802cb0`).
    pub(crate) fn is_active_spell(&self, spell_id: u32, d: &benilla_formats::SpellDisplay) -> bool {
        let (Some(unit), Some(spells)) = (self.active_unit(), self.spells.as_deref()) else {
            return false;
        };
        let summons = self.summons.as_deref().map_or(&*EMPTY_SUMMONS, |s| &s.0);
        crate::frames::action::toggle::is_active_spell(spell_id, d, unit, &spells.catalog, summons)
    }
}

/// The companion handlers: the creature answers the lists wait on.
pub(crate) mod net {
    use benilla_protocol::{SessionEvent, SessionEventKind};
    use bevy::prelude::*;

    use crate::net::NetHandlerApp;

    pub(super) fn register(app: &mut App) {
        app.net_handler(SessionEventKind::LoggedOut, on_game_end)
            .net_handler(SessionEventKind::Disconnected, on_game_end);
    }

    /// Leaving the world empties the known-spell buffer (`0x4065c3` -> `0x6e47d1`).
    fn on_game_end(
        In(ev): In<SessionEvent>,
        mut buffer: ResMut<super::KnownSpellBuffer>,
        mut name_waits: Option<ResMut<crate::units::names::NameWaits>>,
    ) {
        if matches!(
            ev,
            SessionEvent::LoggedOut | SessionEvent::Disconnected { .. }
        ) {
            buffer.0.clear();
            if let Some(waits) = name_waits.as_deref_mut() {
                waits.cancel(|w| w == crate::units::names::NameWait::Companion);
            }
        }
    }
}

/// The creature-record callback at its turn on `entry`'s record (`0x53ebc0`).
pub(crate) fn creature_callback(world: &mut World, entry: u32, found: bool) {
    let ran = world.run_system_cached_with(
        |In((entry, found)): In<(u32, bool)>,
         mut lists: ResMut<CompanionLists>,
         spells: Option<Res<crate::frames::action::Spells>>,
         summons: Res<crate::spell::SummonSlots>,
         names: Res<NameCache>,
         commands: Res<NetCommands>,
         mut ui: ResMut<UiEvents>| {
            let Some(spells) = spells.as_deref() else {
                return;
            };
            if !lists.pending.iter().any(|&(c, _)| c == entry) {
                return;
            }
            let name = found
                .then(|| names.creature_record(entry).map(|r| r.name.clone()))
                .flatten();
            let mut cx = CompanionCx {
                catalog: &spells.catalog,
                summons: &summons.0,
                names: &names,
                name_waits: None,
                commands: &commands,
                ui: &mut ui,
            };
            record_answered(&mut lists, entry, name.as_deref(), &mut cx);
        },
        (entry, found),
    );
    crate::frames::cast::step_ran(ran, "a companion creature callback");
}

/// The aura cancel (`0x802f80`) on our own player for one companion: nothing while charmed;
/// each of the three effects that is a slot-5 summon of the critter out sends `CMSG_DISMISS_CRITTER`
/// with its guid (`0x802fe0`, `0x80303d`); an aura spell cancels its aura, a mount ridden through another spell of the same
/// creature that one (`0x8030bc`).
pub(crate) fn dismiss(
    spell_id: u32,
    catalog: &SpellCatalog,
    summons: &SummonPropertiesCatalog,
    store: &ObjectStore,
    auras: Option<&UnitAuras>,
) -> Vec<ClientCommand> {
    let Some(d) = catalog.get(spell_id) else {
        return Vec::new();
    };
    if store.0.unit_charmed_by().is_some() {
        return Vec::new();
    }
    let mut sends = Vec::new();
    // One send per `SUMMON` effect whose creature is the critter out (`0x803031`, `0x80306b`).
    let guid = store.0.unit_critter().unwrap_or(0);
    for creature in d.dismissed_critters(summons) {
        if i64::from(critter_entry(guid)) == i64::from(creature) {
            sends.push(ClientCommand::DismissCritter { guid });
        }
    }
    // No effect id that puts an aura on a unit ends the cancel here (`0x80308f`, `0x803099`).
    if !d.has_unit_aura_effect() {
        return sends;
    }
    let ridden = (store.0.unit_mount_display_id() > 0
        && d.effect_apply_aura.contains(&SPELL_AURA_MOUNTED))
    .then(|| {
        auras?.iter().find_map(|a| {
            let m = catalog.get(a.spell_id)?;
            (m.effect_apply_aura[0] == SPELL_AURA_MOUNTED
                && m.effect_misc_value[0] == d.effect_misc_value[0]
                && a.spell_id != spell_id)
                .then_some(a.spell_id)
        })
    })
    .flatten();
    sends.push(ClientCommand::CancelAura {
        spell_id: ridden.unwrap_or(spell_id),
    });
    sends
}

/// The booth `CompanionModelFrame` draws, read each frame as the model frame renders (`0x960240`): its facing, which the rotate buttons write (`0x9606e0`), and the first display of the cached record `SetCreature` gave it (`0x5979f0`).
pub(crate) fn sync_companion_booth(
    script: Option<NonSend<UiScript>>,
    names: Res<NameCache>,
    mut booth: ResMut<crate::ui_host::portrait::CompanionBooth>,
) {
    let Some(script) = script else {
        return;
    };
    let pane = script.model_pane("CompanionModelFrame");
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
        script.model_pane_kind("CompanionModelFrame"),
    );
    if booth.dress != dress {
        booth.dress = dress;
    }
}

#[cfg(test)]
#[path = "companion_tests.rs"]
mod tests;
