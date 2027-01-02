//! A press, its script calls and what the frame publishes, run as the frame runs them: the real
//! systems, whole client headless, each frame in the order the real `Update` graph declares
//! between them. 12340 handles a press in its input pass (`0x480410`, from the scheduler at
//! `0x47f12d`) before the frame's world idle and the paint, whose layer update (`0x495810` →
//! `0x495320`) runs the `OnUpdate` scripts and the cooldown widgets; the GCD arm (`0x805d70`)
//! signals the cooldown update (`0x805ec3` → `0x53bac0`) in the same call.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use bevy::ecs::schedule::{ExecutorKind, Schedule, SystemKey};
use bevy::input::keyboard::{Key, KeyboardInput, NativeKey};
use bevy::input::ButtonState;
use bevy::prelude::*;
use bevy::window::{PrimaryWindow, WindowResolution};
use crossbeam_channel::Receiver;

use benilla_formats::{SpellCatalog, SpellDisplay};
use benilla_protocol::messages::{
    ActionButton, GroupMemberEntry, PetActionEntry, ACTION_KIND_MACRO, ACTION_KIND_SPELL,
    PET_ACT_ENABLED,
};
use benilla_ui::script::{SpellBookState, SpellSlotView, SpellTabView, UiScript};

use crate::game_plugins::schedule_tests::{census, headless_client, SyncPoints};
use crate::target::Selection;
use benilla_session::net::{
    ClientCommand, Guid, GuidIndex, NetCommands, ObjectStore, SelfGuid, SelfPlayer,
};

const ME: u64 = 0x10;
/// The unit selected when the frame starts.
const OLD: u64 = 0x21;
/// `party1`, the unit a click or a script selects.
const NEW: u64 = 0x22;
const PET: u64 = 0x2A;
/// A spell at the selection with the standard GCD (category 133, 1500 ms), on action slot 1.
const BOLT: u32 = 133;
/// A spell with a 30 s recovery of its own and no GCD, on action slot 2, running when a test
/// starts.
const NOVA: u32 = 122;
/// A pet spell with the pet's GCD, on the pet bar's slot 1.
const CLAW: u32 = 16829;
/// Water in the backpack's first slot when a test puts it there, and its on-use spell, which
/// arms the standard GCD.
const WATER: u32 = 159;
const DRINK: u32 = 430;
const WATER_GUID: u64 = 0x4000_0000_0000_0042;
/// The `GetTime()` the rigs' VM stands at; no frame moves it, as `Time<Real>` never steps here.
const NOW: f64 = 100.0;
/// How long the running recovery has run when a test starts.
const RAN: Duration = Duration::from_secs(10);

/// The real `Update` graph, by system name: who is declared to run before whom.
struct Graph {
    names: Vec<String>,
    succ: Vec<Vec<usize>>,
    /// The movement idle's systems (`0x6f1490`), which the idle step runs from `run_idle`.
    movement: Vec<String>,
}

impl Graph {
    /// The one system whose name ends with `suffix`.
    fn one(&self, suffix: &str) -> usize {
        let hits: Vec<usize> = (0..self.names.len())
            .filter(|&i| self.names[i].ends_with(suffix))
            .collect();
        assert_eq!(hits.len(), 1, "exactly one system named `…{suffix}`");
        hits[0]
    }

    /// Whether a declared path runs `from` before `to`.
    fn reaches(&self, from: usize, to: usize) -> bool {
        let mut seen = vec![false; self.names.len()];
        let mut stack = vec![from];
        while let Some(n) = stack.pop() {
            for &m in &self.succ[n] {
                if m == to {
                    return true;
                }
                if !std::mem::replace(&mut seen[m], true) {
                    stack.push(m);
                }
            }
        }
        false
    }

    /// Whether the one system named `suffix` runs in the movement idle's schedule.
    fn in_movement_idle(&self, suffix: &str) -> bool {
        self.movement.iter().filter(|n| n.ends_with(suffix)).count() == 1
    }

    /// Whether the system named `a` runs before the one named `b`.
    fn before(&self, a: &str, b: &str) -> bool {
        self.reaches(self.one(a), self.one(b))
    }
}

/// The real graph, read once per test binary; `None` in a build without system names.
fn graph() -> Option<&'static Graph> {
    static GRAPH: OnceLock<Option<Graph>> = OnceLock::new();
    GRAPH
        .get_or_init(|| {
            let mut app = headless_client();
            let c = census(&mut app, Update, SyncPoints::Declared);
            if !c.systems.values().any(|s| s.name.contains("benilla_app::")) {
                return None;
            }
            let keys: Vec<SystemKey> = c.systems.keys().copied().collect();
            let index: HashMap<SystemKey, usize> =
                keys.iter().enumerate().map(|(i, k)| (*k, i)).collect();
            let mut succ = vec![Vec::new(); keys.len()];
            for (a, b) in &c.dependencies {
                if let (Some(&a), Some(&b)) = (index.get(a), index.get(b)) {
                    succ[a].push(b);
                }
            }
            let movement = census(
                &mut app,
                crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
                SyncPoints::Declared,
            );
            Some(Graph {
                names: keys.iter().map(|k| c.systems[k].name.clone()).collect(),
                succ,
                movement: movement.systems.values().map(|s| s.name.clone()).collect(),
            })
        })
        .as_ref()
}

/// The real graph, or a skip line for a build that carries no system names.
macro_rules! graph_or_skip {
    () => {
        match graph() {
            Some(g) => g,
            None => {
                eprintln!("skipped: this build carries no system names");
                return;
            }
        }
    };
}

/// One real system a rig's frame runs, named by its path's tail in the real graph.
#[derive(bevy::ecs::schedule::SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Step {
    /// The input pass: each message's UI handlers (a button's `OnClick`), then its binding's body,
    /// the binding table derived as it probes.
    InputPass,
    /// The spellbook's feed: `GetSpellCooldown`.
    /// The pet bar's feed and its cooldown flush: `GetPetActionCooldown`.
    /// The VM's tick: the `OnUpdate` scripts and the cooldown widgets' update.
    Tick,
}

impl Step {
    fn suffix(self) -> &'static str {
        match self {
            Step::InputPass => "::host::bindings::run_input_pass",
            Step::Tick => "::extract::tick_script",
        }
    }

    fn add(self, schedule: &mut Schedule) {
        match self {
            Step::InputPass => {
                schedule.add_systems(crate::host::bindings::run_input_pass.in_set(self))
            }
            Step::Tick => {
                schedule.add_systems(crate::ui_host::script::extract::tick_script.in_set(self))
            }
        };
    }
}

/// `steps` in the real graph's order; every pair must be ordered there, or the frame is not one
/// the client runs.
fn real_order(g: &Graph, steps: &[Step]) -> Vec<Step> {
    let mut order: Vec<Step> = Vec::new();
    for &step in steps {
        let at = order
            .iter()
            .position(|&o| g.before(step.suffix(), o.suffix()))
            .unwrap_or(order.len());
        order.insert(at, step);
    }
    for (i, &a) in order.iter().enumerate() {
        for &b in &order[i + 1..] {
            assert!(
                g.before(a.suffix(), b.suffix()),
                "the real graph does not order {a:?} before {b:?}"
            );
        }
    }
    order
}

/// The stock binding's shape: a body that calls whatever the test put in `PROBE_PRESS`, on `J`;
/// and the stock left button's, on `BUTTON1`.
const PRESS_BINDING: &str = r#"<Bindings>
    <Binding name="PROBEPRESS">PROBE_PRESS()</Binding>
    <Binding name="CAMERAORSELECTORMOVE" runOnUp="true">
        if keystate == "down" then CameraOrSelectOrMoveStart() else CameraOrSelectOrMoveStop() end
    </Binding>
</Bindings>"#;

/// The instrument: every cooldown event and every `OnUpdate`, stamped with the frame, and the two
/// slots' cooldown frames redrawn on `ACTIONBAR_UPDATE_COOLDOWN` the way the stock
/// `ActionButton_UpdateCooldown` does it, through `CooldownFrame_SetTimer` (`Cooldown.lua`). An
/// armed `TICK_CAST` is cast by name from the next `OnUpdate`.
const INSTRUMENT: &str = r#"
    FRAME = 0
    LOG = {}
    local function note(what) LOG[#LOG + 1] = FRAME .. " " .. what end
    for i = 1, 2 do
        local cd = CreateFrame("Cooldown", "ProbeCooldown" .. i)
        cd:SetWidth(36) cd:SetHeight(36)
        cd:SetPoint("BOTTOMLEFT", nil, "BOTTOMLEFT", 100 * i, 100)
        cd:Hide()
    end
    PROBE_START = {}
    local function set_timer(cd, start, duration, enable)
        PROBE_START[cd:GetName()] = start
        if start > 0 and duration > 0 and enable > 0 then
            cd:SetCooldown(start, duration)
        else
            cd:Hide()
        end
    end
    local f = CreateFrame("Frame", "ProbeWatch")
    for _, e in ipairs({ "ACTIONBAR_UPDATE_COOLDOWN", "SPELL_UPDATE_COOLDOWN",
                         "PET_BAR_UPDATE_COOLDOWN" }) do
        f:RegisterEvent(e)
    end
    f:SetScript("OnEvent", function(self, event)
        note(event)
        if event == "ACTIONBAR_UPDATE_COOLDOWN" then
            for i = 1, 2 do set_timer(_G["ProbeCooldown" .. i], GetActionCooldown(i)) end
        end
    end)
    f:SetScript("OnUpdate", function()
        note("OnUpdate action " .. (GetActionCooldown(1) > 0 and "swept" or "cold")
            .. " pet " .. (GetPetActionCooldown(1) > 0 and "swept" or "cold")
            .. " book " .. (GetSpellCooldown(BOLT_NAME) and GetSpellCooldown(BOLT_NAME) > 0
                and "swept" or "cold"))
        if TICK_CAST then
            local name = TICK_CAST
            TICK_CAST = nil
            CastSpellByName(name)
        end
    end)
    BOLT_NAME = "Bolt"
"#;

struct Rig {
    app: App,
    rx: Receiver<ClientCommand>,
    frame: Schedule,
    frames: u32,
}

impl Rig {
    /// The whole client headless: us, `OLD` selected, `NEW` as `party1`, Bolt and Nova on the
    /// first two action slots with Nova's recovery [`RAN`] in, our pet with Claw on its bar, a
    /// 1024×768 window with the pointer on the world frame, and a VM at [`NOW`] carrying the
    /// [`INSTRUMENT`] and the `J` binding. The frame runs `steps` in the real graph's order; `None`
    /// where the build has no system names.
    fn new(steps: &[Step]) -> Option<Rig> {
        let order = real_order(graph()?, steps);
        let mut app = headless_client();
        // The window's posts, which order the input messages in the pass.
        app.add_message::<bevy::window::WindowEvent>();
        let (tx, rx) = crossbeam_channel::unbounded();
        app.insert_resource(NetCommands(tx));
        let world = app.world_mut();
        let unit = |guid: u64, x: f32, pairs: &[(u16, u32)]| {
            let mut fields = vec![
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            ];
            fields.extend_from_slice(pairs);
            (
                Guid(guid),
                Transform::from_xyz(x, 0.0, 0.0),
                GlobalTransform::from_translation(Vec3::new(x, 0.0, 0.0)),
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&fields)),
            )
        };
        // A player (`OBJECT_FIELD_TYPE` 0x19, `UNIT_FLAG_PVP_ATTACKABLE`): with no faction table
        // every plain unit is attackable to it.
        let me = world
            .spawn((
                SelfPlayer,
                unit(
                    ME,
                    0.0,
                    &[
                        (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                        (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8),
                    ],
                ),
            ))
            .id();
        let old = world.spawn(unit(OLD, 5.0, &[])).id();
        let new = world.spawn(unit(NEW, 6.0, &[])).id();
        // Our pet: `SUMMONEDBY` and `CREATEDBY` us.
        let pet = world
            .spawn((
                Guid(PET),
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_UNIT_SUMMONEDBY, ME as u32),
                    (benilla_protocol::field::FIELD_UNIT_SUMMONEDBY + 1, 0),
                    (benilla_protocol::field::FIELD_UNIT_CREATEDBY, ME as u32),
                    (benilla_protocol::field::FIELD_UNIT_CREATEDBY + 1, 0),
                ])),
            ))
            .id();
        let index = &mut world.resource_mut::<GuidIndex>().0;
        index.insert(ME, me);
        index.insert(OLD, old);
        index.insert(NEW, new);
        index.insert(PET, pet);
        world.resource_mut::<SelfGuid>().0 = Some(ME);
        world
            .resource_mut::<crate::windows::party::GroupState>()
            .members
            .push(GroupMemberEntry {
                name: "Bob".into(),
                guid: NEW,
                status: 1,
                flags: 0,
                roles: 0,
            });
        world
            .resource_mut::<crate::windows::party::GroupState>()
            .reseat_party();
        *world.resource_mut::<Selection>() = Selection {
            target: Some(old),
            guid: Some(OLD),
            ..Default::default()
        };
        let gcd = |name: &str| SpellDisplay {
            name: name.into(),
            start_recovery_category: 133,
            start_recovery_ms: 1500,
            ..Default::default()
        };
        world.insert_resource(crate::windows::action::Spells {
            catalog: SpellCatalog::from_displays(
                [
                    (
                        BOLT,
                        SpellDisplay {
                            implicit_target_a1: 6,
                            ..gcd("Bolt")
                        },
                    ),
                    (
                        NOVA,
                        SpellDisplay {
                            name: "Nova".into(),
                            ..Default::default()
                        },
                    ),
                    (CLAW, gcd("Claw")),
                    (DRINK, gcd("Drink")),
                ]
                .into(),
            ),
            ..crate::windows::action::Spells::empty_for_tests()
        });
        {
            let mut bar = world.resource_mut::<crate::windows::action::ActionSlots>();
            for (slot, spell) in [(0, BOLT), (1, NOVA)] {
                bar.buttons.insert(
                    slot,
                    ActionButton {
                        slot,
                        action: spell,
                        kind: ACTION_KIND_SPELL,
                    },
                );
            }
            world
                .resource_mut::<crate::windows::action::PlayerActions>()
                .spells = [BOLT, NOVA].into();
        }
        world
            .resource_mut::<crate::spell::Cooldowns>()
            .start_recovery(NOVA, 30_000, Instant::now() - RAN);
        {
            let mut bar = world.resource_mut::<crate::windows::pet::PetBar>();
            bar.spells.pet_guid = PET;
            bar.spells.bar[0] = PetActionEntry::from(CLAW | (u32::from(PET_ACT_ENABLED) << 24));
        }
        let mut window = Window {
            resolution: WindowResolution::new(1024, 768),
            ..default()
        };
        window.set_cursor_position(Some(Vec2::new(512.0, 384.0)));
        world.spawn((window, PrimaryWindow));
        let mut script = UiScript::new().expect("a VM");
        script.set_now(NOW);
        world.insert_resource(crate::windows::spellbook::SpellBook::of(SpellBookState {
            tabs: vec![SpellTabView {
                name: "General".into(),
                texture: None,
                offset: 0,
                num_spells: 1,
            }],
            slots: vec![SpellSlotView {
                spell_id: BOLT,
                name: "Bolt".into(),
                ..Default::default()
            }],
            ..Default::default()
        }));
        script.set_default_bindings(benilla_ui::script::keybind::parse_bindings_wtf(
            "bind J PROBEPRESS\r\nbind BUTTON1 CAMERAORSELECTORMOVE\r\n",
        ));
        script.load_binding_set(1);
        script.register_bindings(
            &benilla_ui::bindings_xml::parse(PRESS_BINDING).expect("well-formed"),
        );
        script.run(INSTRUMENT).expect("the instrument loads");
        // The world frame covers the screen, as `WorldFrame.xml` has it, under the pointer.
        script.set_screen_size(1024.0, 768.0);
        script
            .run("CreateFrame('WorldFrame', 'WorldFrame'):SetAllPoints()")
            .expect("the world frame loads");
        script.resolve();
        script.mouse_move(512.0, 384.0);
        assert!(script.world_holds_mouse_focus(), "the pointer on the world");
        world.insert_non_send_resource(script);
        world.insert_resource(crate::ui_host::script::UiClock { ui_now: NOW });
        // In the world, where the input pass's world half runs.
        world.insert_resource(State::new(
            benilla_session::char_select::ClientState::InWorld,
        ));
        let mut frame = Schedule::default();
        frame.set_executor_kind(ExecutorKind::SingleThreaded);
        for &step in &order {
            step.add(&mut frame);
        }
        for pair in order.windows(2) {
            frame.configure_sets(pair[0].before(pair[1]));
        }
        Some(Rig {
            app,
            rx,
            frame,
            frames: 0,
        })
    }

    fn vm(&mut self) -> Mut<'_, UiScript> {
        self.app.world_mut().non_send_resource_mut::<UiScript>()
    }

    /// Run `chunk` with the `World` lent, as every call into Lua runs: its calls apply inside it.
    fn lua(&mut self, chunk: &str) {
        crate::ui_host::script::safe_world::lend(self.app.world_mut(), |s| s.run(chunk))
            .expect("the rig's VM")
            .expect("the chunk runs");
    }

    /// Run a fixture's `chunk` on the VM alone: a pickup takes the fixture's container slot, with no item store behind it.
    fn fixture_lua(&mut self, chunk: &str) {
        self.vm().run(chunk).expect("the chunk runs");
    }

    /// One frame: the steps in order, then the input planes' frame edges cleared.
    fn frame(&mut self) {
        self.frames += 1;
        let n = self.frames;
        self.lua(&format!("FRAME = {n}"));
        self.frame.run(self.app.world_mut());
        let world = self.app.world_mut();
        world.resource_mut::<ButtonInput<KeyCode>>().clear();
        world.resource_mut::<ButtonInput<MouseButton>>().clear();
    }

    /// `J`, down or up, as the OS delivers it: the button plane and the message.
    fn key(&mut self, down: bool) {
        let world = self.app.world_mut();
        let mut keys = world.resource_mut::<ButtonInput<KeyCode>>();
        if down {
            keys.press(KeyCode::KeyJ);
        } else {
            keys.release(KeyCode::KeyJ);
        }
        let key = KeyboardInput {
            key_code: KeyCode::KeyJ,
            logical_key: Key::Unidentified(NativeKey::Unidentified),
            state: if down {
                ButtonState::Pressed
            } else {
                ButtonState::Released
            },
            text: None,
            repeat: false,
            window: Entity::PLACEHOLDER,
        };
        world.write_message(key.clone());
        world.write_message(bevy::window::WindowEvent::KeyboardInput(key));
    }

    /// The left button, down or up, as the OS delivers it: the button plane and the message.
    fn left_button(&mut self, down: bool) {
        self.button(MouseButton::Left, down);
    }

    /// `button`, down or up, as the OS delivers it: the button plane, the message and the
    /// window's post of it, which places it among the keys.
    fn button(&mut self, button: MouseButton, down: bool) {
        let world = self.app.world_mut();
        let mut buttons = world.resource_mut::<ButtonInput<MouseButton>>();
        if down {
            buttons.press(button);
        } else {
            buttons.release(button);
        }
        let edge = bevy::input::mouse::MouseButtonInput {
            button,
            state: if down {
                ButtonState::Pressed
            } else {
                ButtonState::Released
            },
            window: Entity::PLACEHOLDER,
        };
        world.write_message(edge);
        world.write_message(bevy::window::WindowEvent::MouseButtonInput(edge));
    }

    /// A full key press: down in one frame, up in the next.
    fn press(&mut self) {
        self.key(true);
        self.frame();
        self.key(false);
        self.frame();
    }

    /// The cast attempt's in-flight id and the GCD cleared, as a server's answer would: the next
    /// press is free to send.
    fn settle(&mut self) {
        let world = self.app.world_mut();
        world.insert_resource(crate::spell::PendingCast::default());
        world.resource_mut::<crate::spell::Cooldowns>().wipe();
    }

    /// A left click on the world at `NEW`, as the OS delivers it: the button's down and up over
    /// the world frame, the press taking the pick under the cursor and the up's Stop settling it.
    fn world_click(&mut self) {
        let world = self.app.world_mut();
        let new = world.resource::<GuidIndex>().0[&NEW];
        world.insert_resource(crate::target::Hovered {
            target: Some(new),
            guid: Some(NEW),
            distance: 6.0,
            ..Default::default()
        });
        self.left_button(true);
        self.left_button(false);
    }

    /// The instrument's lines since the last read.
    fn log(&mut self) -> Vec<String> {
        let vm = self.vm();
        let log = vm.eval::<Vec<String>>("return LOG").expect("the log");
        vm.run("LOG = {}").expect("the log resets");
        log
    }

    /// The `CMSG_CAST_SPELL`s sent since the last read, as `(spell, target)`.
    fn casts(&self) -> Vec<(u32, Option<u64>)> {
        self.sent()
            .into_iter()
            .filter_map(|c| match c {
                ClientCommand::CastSpell {
                    spell_id, target, ..
                } => Some((spell_id, target)),
                _ => None,
            })
            .collect()
    }

    fn sent(&self) -> Vec<ClientCommand> {
        self.rx.try_iter().collect()
    }

    fn selected(&self) -> Option<u64> {
        self.app.world().resource::<Selection>().guid
    }

    /// The water's template, changed by `f`.
    fn retemplate(&mut self, f: impl FnOnce(&mut benilla_protocol::ItemInfo)) {
        let mut items = self.app.world_mut().resource_mut::<crate::items::Items>();
        let mut t = items
            .template_cached(WATER)
            .cloned()
            .expect("the water's template");
        f(&mut t);
        items.insert_template(WATER, Some(t));
    }

    /// Five waters in the backpack's first slot (`PLAYER_FIELD_PACK_SLOT_1`), with
    /// Drink as their on-use spell.
    fn water_in_the_backpack(&mut self) {
        let world = self.app.world_mut();
        let water = world
            .spawn((
                Guid(WATER_GUID),
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_OBJECT_ENTRY, WATER),
                    (benilla_protocol::field::FIELD_UNIT_CREATEDBY, 5),
                ])),
            ))
            .id();
        let me = {
            let mut index = world.resource_mut::<GuidIndex>();
            index.0.insert(WATER_GUID, water);
            index.0[&ME]
        };
        world
            .entity_mut(me)
            .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8),
                (
                    benilla_protocol::field::FIELD_PLAYER_PACK_SLOT_1,
                    WATER_GUID as u32,
                ),
                (
                    benilla_protocol::field::FIELD_PLAYER_PACK_SLOT_1 + 1,
                    (WATER_GUID >> 32) as u32,
                ),
            ])));
        world.resource_mut::<crate::items::Items>().insert_template(
            WATER,
            Some(benilla_protocol::ItemInfo {
                spells: vec![benilla_protocol::messages::ItemSpellEntry {
                    index: 0,
                    spell_id: DRINK,
                    trigger: 0,
                    charges: -1,
                    cooldown_ms: -1,
                    category: 59,
                    category_cooldown_ms: 1000,
                }],
                use_spell: Some(benilla_protocol::messages::ItemUseSpell {
                    spell_id: DRINK,
                    cooldown_ms: -1,
                    category: 59,
                    category_cooldown_ms: 1000,
                }),
                ..crate::items::test_template("Water")
            }),
        );
    }
}

/// The rig, or a skip line for a build that carries no system names.
macro_rules! rig_or_skip {
    ($steps:expr) => {
        match Rig::new($steps) {
            Some(rig) => rig,
            None => {
                eprintln!("skipped: this build carries no system names");
                return;
            }
        }
    };
}

/// The frame's lines that `frame` stamped, without the stamp.
fn in_frame(log: &[String], frame: u32) -> Vec<String> {
    let stamp = format!("{frame} ");
    log.iter()
        .filter_map(|l| l.strip_prefix(&stamp).map(str::to_string))
        .collect()
}

// ── A: what a press already does, which no reorder of the frame may change ──────────────────────

/// What reads a press's work follows the presses, which apply their calls inside them: the target
/// chain.
#[test]
fn what_follows_the_presses_still_follows_them() {
    let g = graph_or_skip!();
    for after in [
        "::target_by_name_requests",
        "::assist_requests",
        "::drive_flash",
        "::update_ring",
    ] {
        assert!(
            g.before(Step::InputPass.suffix(), after),
            "{after} runs after the input pass"
        );
    }
}

/// Feed Pet through `DropItemOnUnit("pet")` clears the cursor inside its press step (`0x80b556`), so the world click's payload leg after it raises no destroy confirm.
#[test]
fn a_fed_items_clear_lands_before_the_world_clicks_payload_leg() {
    use bevy::ecs::system::RunSystemOnce;
    const FEED_PET: u32 = 6991;
    const FOOD: u32 = 2287;
    const FOOD_GUID: u64 = 0x4000_0000_0000_0077;
    let mut rig = rig_or_skip!(&[]);
    let world = rig.app.world_mut();
    let index = world.resource::<GuidIndex>().0.clone();
    world
        .entity_mut(index[&ME])
        .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
            (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8),
            // `"pet"` reads our summon (`0x60ab9a`).
            (benilla_protocol::field::FIELD_UNIT_SUMMON, PET as u32),
            (
                benilla_protocol::field::FIELD_PLAYER_PACK_SLOT_1,
                FOOD_GUID as u32,
            ),
            (
                benilla_protocol::field::FIELD_PLAYER_PACK_SLOT_1 + 1,
                (FOOD_GUID >> 32) as u32,
            ),
        ])));
    world
        .entity_mut(index[&PET])
        .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
            // The validator's pet gate is the pet number (`0x80dd17`), not a creating spell.
            (benilla_protocol::field::FIELD_UNIT_PETNUMBER, 883),
            (benilla_protocol::field::FIELD_UNIT_CREATEDBY, ME as u32),
            (benilla_protocol::field::FIELD_UNIT_CREATEDBY + 1, 0),
        ])));
    world
        .resource_mut::<crate::windows::action::LearnedAbilities>()
        .feed_pet = Some(FEED_PET);
    rig.vm().set_container(
        0,
        Some(benilla_ui::script::ContainerState {
            bag_family: 0,
            name: Some("Backpack".into()),
            num_slots: 16,
            slots: HashMap::from([(
                1,
                benilla_ui::script::ContainerSlot {
                    item_id: FOOD,
                    count: 1,
                    ..Default::default()
                },
            )]),
        }),
    );
    // Held with no feed, the food would prompt: its template is cached.
    rig.vm().set_item_template(
        FOOD,
        benilla_ui::script::ItemTemplateView {
            name: "Food".into(),
            ..Default::default()
        },
    );
    rig.fixture_lua(
        r#"CONFIRMS = 0
           local f = CreateFrame("Frame")
           f:RegisterEvent("DELETE_ITEM_CONFIRM")
           f:SetScript("OnEvent", function() CONFIRMS = CONFIRMS + 1 end)
           PickupContainerItem(0, 1)"#,
    );
    assert!(
        rig.vm().eval::<bool>("return CursorHasItem()").unwrap(),
        "fixture: the food is held"
    );
    // The same press's click, claimed for a payload drop, on open ground.
    rig.app
        .world_mut()
        .write_message(crate::target::WorldDropClick);
    rig.lua(r#"DropItemOnUnit("pet")"#);
    let world = rig.app.world_mut();
    world
        .run_system_once(crate::windows::action::drop_item::drop_item_on_unit)
        .unwrap();
    world
        .run_system_once(crate::windows::action::drop_item::drop_on_world_click)
        .unwrap();
    rig.vm().tick(0.01);
    assert!(
        !rig.vm().eval::<bool>("return CursorHasItem()").unwrap(),
        "Feed Pet cleared the cursor"
    );
    assert_eq!(
        rig.vm().eval::<i64>("return CONFIRMS").unwrap(),
        0,
        "the fed food raises no destroy confirm"
    );
}

/// The pointer arbiter answers at the input pass's head, and player control reads its answer: a
/// press over the UI never also turns the camera or clicks the world.
#[test]
fn the_pointer_arbiter_sits_between_the_ui_input_and_player_control() {
    let g = graph_or_skip!();
    let arbiter = Step::InputPass.suffix();
    // Player control runs in the movement idle (`0x6f1490`), which the idle walk runs after the
    // input pass (`0x47eff0`: `0x480410` before `0x47dbc0`).
    assert!(g.before(arbiter, "::run_idle"));
    assert!(g.in_movement_idle("::controller::control"));
}

/// The raw input stamp, which keeps the AFK clock, precedes the dispatch, so a key a box eats
/// still counts.
#[test]
fn raw_input_is_stamped_before_the_ui_input_feed() {
    let g = graph_or_skip!();
    assert!(g.before("::stamp_input", Step::InputPass.suffix()));
}

/// The world clicks resolve inside the input pass: a button-up's default action runs whole in
/// its Stop (`0x5fa68d` -> `0x4f7880`), every leg of it reading the pick its press took
/// (`0x4fa570` at `0x5fc6ef`), before the next message and before the paint's `OnUpdate` walk
/// (`0x480410`, `0x495320`); none is a system of its own. The hover pick follows player control,
/// and Click to Move's arrival and a crate's interaction follow both.
#[test]
fn the_world_clicks_resolve_against_this_frames_pick() {
    let g = graph_or_skip!();
    for leg in [
        "::latch_press_pick",
        "::select_on_click",
        "::act_on_right_click",
        "::commit_ground_cast_on_click",
        "::commit_object_cast_on_click",
        "::drop_item_on_unit",
        "::drop_on_world_click",
    ] {
        assert!(
            !g.names.iter().any(|n| n.ends_with(leg)),
            "{leg} runs inside the input pass, not as a system"
        );
    }
    assert!(g.before(Step::InputPass.suffix(), Step::Tick.suffix()));
    // The hover pick runs in the tick's walk, the world frame's slot (`0x4fa13a`).
    assert!(g.in_movement_idle("::controller::control"));
    assert!(g.before("::run_idle", Step::Tick.suffix()));
    for pick in [Step::InputPass.suffix(), Step::Tick.suffix()] {
        for leg in ["::act_on_arrival", "::act_on_interact"] {
            assert!(g.before(pick, leg), "{leg} follows {pick}");
        }
    }
}

/// A bound key sends its cast once per press: never twice for the held key or the release, and a
/// second press after the first one settled sends again.
#[test]
fn a_bound_key_sends_one_cast_per_press() {
    let mut rig = rig_or_skip!(&[Step::InputPass, Step::Tick,]);
    rig.lua("function PROBE_PRESS() UseAction(1) end");
    rig.frame();
    rig.press();
    rig.frame();
    assert_eq!(rig.casts(), [(BOLT, Some(OLD))], "one cast for one press");
    rig.settle();
    rig.press();
    rig.frame();
    assert_eq!(rig.casts(), [(BOLT, Some(OLD))], "and one for the next");
}

/// A button's click sends its cast once: the `OnClick` the release fires, through the UI's own
/// pointer feed.
#[test]
fn a_button_click_sends_one_cast_per_press() {
    let mut rig = rig_or_skip!(&[Step::InputPass, Step::Tick]);
    rig.lua(
        r#"local b = CreateFrame("Button", "ProbeButton")
        b:SetWidth(40) b:SetHeight(40)
        b:SetPoint("BOTTOMLEFT", nil, "BOTTOMLEFT", 500, 300)
        b:SetScript("OnClick", function() UseAction(1) end)
        b:Show()"#,
    );
    // The button's centre at (520, 320) in the root, 768 high like the window: y flips.
    {
        let world = rig.app.world_mut();
        let mut windows = world.query_filtered::<&mut Window, With<PrimaryWindow>>();
        windows
            .single_mut(world)
            .expect("the window")
            .set_cursor_position(Some(Vec2::new(520.0, 768.0 - 320.0)));
    }
    rig.frame();
    rig.frame();
    rig.left_button(true);
    rig.frame();
    rig.left_button(false);
    rig.frame();
    rig.frame();
    assert_eq!(rig.casts(), [(BOLT, Some(OLD))], "one cast for one click");
}

/// Us on a taxi (`UNIT_FIELD_FLAGS` bit 20) and the test verb `CharzLiveTaxi` installed, which
/// reads that bit through the view lent to the call that runs it.
fn ride_and_install_live_taxi(rig: &mut Rig) {
    let world = rig.app.world_mut();
    let me = world.resource::<GuidIndex>().0[&ME];
    world
        .entity_mut(me)
        .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8 | 1 << 20),
        ])));
    crate::ui_host::script::live_tests::install_live_taxi(&rig.vm());
    rig.lua("LIVE = {}");
}

/// The lines the probes in [`ride_and_install_live_taxi`]'s tests left.
fn live_lines(rig: &mut Rig) -> Vec<String> {
    rig.vm().eval("return LIVE").expect("the probe lines")
}

/// A button's mouse handlers run inside the input pass with the `World` lent: a verb they call
/// reads the client's state, as 12340's verbs read the live object when called (`0x60f396`).
#[test]
fn a_click_handler_reads_the_world_through_the_input_pass() {
    let mut rig = rig_or_skip!(&[Step::InputPass, Step::Tick]);
    ride_and_install_live_taxi(&mut rig);
    rig.lua(
        r#"local b = CreateFrame("Button", "ProbeLiveButton")
        b:SetWidth(40) b:SetHeight(40)
        b:SetPoint("BOTTOMLEFT", nil, "BOTTOMLEFT", 500, 300)
        b:SetScript("OnMouseDown", function() LIVE[#LIVE + 1] = "down " .. CharzLiveTaxi(0x10) end)
        b:SetScript("OnClick", function() LIVE[#LIVE + 1] = "click " .. CharzLiveTaxi(0x10) end)
        b:Show()"#,
    );
    {
        let world = rig.app.world_mut();
        let mut windows = world.query_filtered::<&mut Window, With<PrimaryWindow>>();
        windows
            .single_mut(world)
            .expect("the window")
            .set_cursor_position(Some(Vec2::new(520.0, 768.0 - 320.0)));
    }
    rig.frame();
    rig.frame();
    rig.left_button(true);
    rig.frame();
    rig.left_button(false);
    rig.frame();
    assert_eq!(
        live_lines(&mut rig),
        ["down 1", "click 1"],
        "each handler read the lent `World`"
    );
}

/// A `runOnUp` binding's body runs on the press and on the release with the `World` lent: a verb
/// it calls reads the client's state both times.
#[test]
fn a_binding_reads_the_world_on_its_press_and_its_release() {
    let mut rig = rig_or_skip!(&[Step::InputPass]);
    ride_and_install_live_taxi(&mut rig);
    rig.vm().register_addon_bindings(
        "ProbeAddon",
        &benilla_ui::bindings_xml::parse(
            r#"<Bindings><Binding name="PROBELIVE" runOnUp="true">
                LIVE[#LIVE + 1] = keystate .. " " .. CharzLiveTaxi(0x10)
            </Binding></Bindings>"#,
        )
        .expect("well-formed"),
    );
    rig.lua(r#"SetBinding("J", "PROBELIVE")"#);
    rig.frame();
    rig.press();
    assert_eq!(
        live_lines(&mut rig),
        ["down 1", "up 1"],
        "the press and the release each read the lent `World`"
    );
}

/// A world click and a cast the script makes after it in the same frame (an `OnUpdate`'s): the
/// cast goes to the unit the click selected, once, as 12340's input pass selects before the
/// paint runs the `OnUpdate` scripts (`0x480410`, `0x495320`).
#[test]
fn a_world_click_selects_before_a_cast_a_script_makes_after_it() {
    let mut rig = rig_or_skip!(&[Step::InputPass, Step::Tick]);
    rig.frame();
    rig.world_click();
    rig.lua(r#"TICK_CAST = "Bolt""#);
    rig.frame();
    rig.frame();
    assert_eq!(rig.selected(), Some(NEW), "the click selects");
    assert_eq!(rig.casts(), [(BOLT, Some(NEW))], "and the cast follows it");
}

/// A bound key pressed the frame after a world click casts at the unit the click selected.
#[test]
fn a_key_pressed_after_a_world_click_casts_at_the_clicked_unit() {
    let mut rig = rig_or_skip!(&[Step::InputPass]);
    rig.lua("function PROBE_PRESS() UseAction(1) end");
    rig.frame();
    rig.world_click();
    rig.frame();
    rig.press();
    rig.frame();
    assert_eq!(rig.selected(), Some(NEW));
    assert_eq!(rig.casts(), [(BOLT, Some(NEW))]);
}

/// `/target` then `/cast` in one macro, pressed through a binding: the cast goes to the macro's new
/// target, once.
#[test]
fn a_macros_target_then_cast_casts_at_the_new_target() {
    let mut rig = rig_or_skip!(&[Step::InputPass]);
    // `ChatFrame1`'s `EXECUTE_CHAT_LINE` handler (`ChatFrame.lua:1343`) sends each line through the
    // edit box; this one runs it as Lua, which is all the order needs.
    rig.lua(
        r#"local f = CreateFrame("Frame")
        f:RegisterEvent("EXECUTE_CHAT_LINE")
        f:SetScript("OnEvent", function(self, event, arg1) RunScript(arg1) end)
        MACRO_INDEX = CreateMacro("probe", 1, 'TargetUnit("party1")\nCastSpellByName("Bolt")')
        function PROBE_PRESS() UseAction(3) end"#,
    );
    let index: u32 = rig.vm().eval("return MACRO_INDEX").expect("an index");
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::action::ActionSlots>()
        .buttons
        .insert(
            2,
            ActionButton {
                slot: 2,
                action: index,
                kind: ACTION_KIND_MACRO,
            },
        );
    rig.frame();
    rig.press();
    rig.frame();
    assert_eq!(rig.selected(), Some(NEW));
    assert_eq!(rig.casts(), [(BOLT, Some(NEW))]);
}

/// A pet bar press reaches the pet: one `CMSG_PET_ACTION`, the pet's GCD on its list, and the bar
/// sweeping it by the frame after the press's at the latest.
#[test]
fn a_pet_bar_press_reaches_the_pet_and_its_bar() {
    let mut rig = rig_or_skip!(&[Step::InputPass, Step::Tick,]);
    rig.lua("function PROBE_PRESS() CastPetAction(1) end");
    rig.frame();
    rig.key(true);
    rig.frame();
    rig.key(false);
    rig.frame();
    let pet_actions = rig
        .sent()
        .into_iter()
        .filter(|c| matches!(c, ClientCommand::PetAction { .. }))
        .count();
    assert_eq!(pet_actions, 1, "one send for one press");
    assert!(
        rig.app
            .world()
            .resource::<crate::windows::pet::PetBar>()
            .cooldowns
            .record_count()
            > 0,
        "the pet's GCD is on its list"
    );
    let log = rig.log();
    assert!(
        in_frame(&log, 3).contains(&"OnUpdate action cold pet swept book cold".to_string()),
        "the bar sweeps by the frame after the press: {log:?}"
    );
}

/// A bag item used through a binding goes out once per press, and the GCD its on-use spell arms
/// reaches the action bar by the frame after the press at the latest.
#[test]
fn a_bag_item_use_is_sent_once_and_its_gcd_reaches_the_bar() {
    let mut rig = rig_or_skip!(&[Step::InputPass, Step::Tick,]);
    rig.water_in_the_backpack();
    rig.lua("function PROBE_PRESS() UseContainerItem(0, 1) end");
    rig.frame();
    rig.press();
    rig.frame();
    let uses: Vec<u32> = rig
        .sent()
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::UseItem {
                spell_id,
                item_guid,
                ..
            } if item_guid == WATER_GUID => Some(spell_id),
            _ => None,
        })
        .collect();
    assert_eq!(uses, [DRINK], "one use for one press");
    let log = rig.log();
    assert!(
        in_frame(&log, 3).contains(&"OnUpdate action swept pet cold book swept".to_string()),
        "the GCD reaches the bar by the frame after the press: {log:?}"
    );
}

// ── B: #1215, the press before the frame's cooldown publication and its tick ───────────────────

/// No feed publishes cooldowns: the bar, the pet bar, the spellbook, the forms, the companions
/// and the bags read them at the call and the presses fire their signals inside the press; the
/// runes' regen tick runs in the UI idle's power regen (`0x52b21a` -> `0x5196f0` -> `0x728aa6`),
/// so the idle step runs it before the paint's tick.
#[test]
fn the_rune_regen_runs_before_the_tick() {
    let g = graph_or_skip!();
    assert!(g.before("::game_loop::run_idle", Step::Tick.suffix()));
}

/// The presses outside the key and pointer feeds run in the press pass before the feed and tick (`0x480410` before `0x495320`), their GCD signals at their step (`0x805d70` -> `0x805ec3`): each shows its sweep in its press's frame. The trade-skill recast, off the last pass's cast edges (its poll `0x47f149`), runs ahead of this pass's input (`0x47f12d`).
#[test]
fn the_presses_outside_the_feeds_cast_before_the_feed_and_tick() {
    let g = graph_or_skip!();
    let recast = "::windows::tradeskill::drain_trade_skill";
    assert!(
        g.before(recast, Step::InputPass.suffix()),
        "the recast precedes the frame's keys"
    );
    assert!(g.before(recast, Step::Tick.suffix()));
}

/// A cast pressed in a frame shows its GCD in that frame: `ACTIONBAR_UPDATE_COOLDOWN` and
/// `SPELL_UPDATE_COOLDOWN` fire before the frame's `OnUpdate`, which reads the sweep from
/// `GetActionCooldown`.
#[test]
fn a_pressed_cast_shows_its_gcd_in_the_frame_of_the_press() {
    let mut rig = rig_or_skip!(&[Step::InputPass, Step::Tick,]);
    rig.lua("function PROBE_PRESS() UseAction(1) end");
    rig.frame();
    rig.log();
    rig.key(true);
    rig.frame();
    assert_eq!(rig.casts(), [(BOLT, Some(OLD))], "the press casts");
    let log = rig.log();
    assert_eq!(
        in_frame(&log, 2),
        [
            "ACTIONBAR_UPDATE_COOLDOWN",
            "SPELL_UPDATE_COOLDOWN",
            "OnUpdate action swept pet cold book swept",
        ],
        "{log:?}"
    );
}

/// The spellbook's sweep of the same press, in the same frame: `GetSpellCooldown` reads the GCD
/// from the history at the call in the frame's `OnUpdate` (`0x809000`).
#[test]
fn a_pressed_cast_shows_its_gcd_on_the_spellbook_in_the_frame_of_the_press() {
    let mut rig = rig_or_skip!(&[Step::InputPass, Step::Tick,]);
    rig.lua("function PROBE_PRESS() UseAction(1) end");
    rig.frame();
    rig.log();
    rig.key(true);
    rig.frame();
    let log = rig.log();
    assert_eq!(
        in_frame(&log, 2),
        [
            "ACTIONBAR_UPDATE_COOLDOWN",
            "SPELL_UPDATE_COOLDOWN",
            "OnUpdate action swept pet cold book swept"
        ],
        "{log:?}"
    );
}

/// A pet bar press shows the pet's GCD in that frame: the flush fires before the frame's
/// `OnUpdate`, which reads the sweep from `GetPetActionCooldown`.
#[test]
fn a_pet_bar_press_shows_the_pets_gcd_in_the_frame_of_the_press() {
    let mut rig = rig_or_skip!(&[Step::InputPass, Step::Tick,]);
    rig.lua("function PROBE_PRESS() CastPetAction(1) end");
    rig.frame();
    rig.log();
    rig.key(true);
    rig.frame();
    let log = rig.log();
    assert_eq!(
        in_frame(&log, 2),
        [
            "ACTIONBAR_UPDATE_COOLDOWN",
            "SPELL_UPDATE_COOLDOWN",
            "PET_BAR_UPDATE_COOLDOWN",
            "OnUpdate action cold pet swept book cold",
        ],
        "{log:?}"
    );
}

/// A running cooldown that the press frame's handler sets again (`SetCooldown`, `0x5ecd70`, zeroes
/// its elapsed time) is updated (`0x5ec8f0`) before the frame draws, so it draws at its real
/// elapsed time and never fully dark.
#[test]
fn a_running_cooldown_set_again_in_the_press_frame_draws_at_its_elapsed_time() {
    let mut rig = rig_or_skip!(&[Step::InputPass, Step::Tick,]);
    rig.lua("function PROBE_PRESS() UseAction(1) end");
    rig.frame();
    rig.log();
    rig.key(true);
    rig.frame();
    let log = rig.log();
    assert!(
        in_frame(&log, 2).contains(&"ACTIONBAR_UPDATE_COOLDOWN".to_string()),
        "the press frame's handler sets the running cooldown again: {log:?}"
    );
    // The start the frame was handed: a later `GetActionCooldown` reads the recovery off the wall
    // clock against the rig's pinned UI clock, so it drifts by however long the frame took.
    let (start, duration): (f64, f64) =
        crate::ui_host::script::live::with_live_world(rig.app.world_mut(), |s| {
            s.eval("local _, d = GetActionCooldown(2) return PROBE_START.ProbeCooldown2, d")
                .expect("Nova's triple")
        })
        .expect("the VM");
    assert!(duration == 30.0, "Nova is running: {start} {duration}");
    let elapsed_ms = (NOW * 1000.0) as u32 - (start * 1000.0) as u32;
    let expected = benilla_ui::widget::CooldownState {
        start_ms: (start * 1000.0) as u32,
        duration_ms: 30_000,
        elapsed_ms,
        armed: true,
        ..Default::default()
    }
    .paint(1.0)
    .expect("an armed sweep paints");
    let vm = rig.vm();
    let drawn = vm
        .extract()
        .into_iter()
        .find_map(|q| match q.content {
            benilla_ui::script::QuadContent::Cooldown(paint)
                if vm.target_owner_name(q.target).as_deref() == Some("ProbeCooldown2") =>
            {
                Some(paint)
            }
            _ => None,
        })
        .expect("Nova's cooldown draws");
    assert!(
        elapsed_ms >= 9_000,
        "the elapsed time is the recovery's: {elapsed_ms}"
    );
    assert_eq!(drawn, expected, "drawn at {elapsed_ms} ms, not at 0");
}

/// A key and a world click landing in one frame are taken in the order the OS queued them
/// (`0x480410`), each whole before the next: the key first casts at the selection the frame began
/// with and the click selects after it; the click first selects, and the key casts at its unit.
#[test]
fn a_key_and_a_world_click_in_one_frame_run_in_their_queued_order() {
    let mut rig = rig_or_skip!(&[Step::InputPass]);
    rig.lua("function PROBE_PRESS() UseAction(1) end");
    rig.frame();
    rig.key(true);
    rig.world_click();
    rig.frame();
    assert_eq!(rig.casts(), [(BOLT, Some(OLD))]);
    assert_eq!(rig.selected(), Some(NEW));

    let mut rig = rig_or_skip!(&[Step::InputPass]);
    rig.lua("function PROBE_PRESS() UseAction(1) end");
    rig.frame();
    rig.world_click();
    rig.key(true);
    rig.frame();
    assert_eq!(rig.selected(), Some(NEW));
    assert_eq!(
        rig.casts(),
        [(BOLT, Some(NEW))],
        "the click selected before the key"
    );
}

/// A left click on the sky reads the cursor live as its leg begins (`0x5278d5`): a key earlier in
/// the same pass that clears a held payload leaves the click free to deselect (`0x5279c9` ->
/// `0x527a04`), though the payload was held when the pass began.
#[test]
fn a_sky_click_after_a_key_that_clears_the_cursor_in_one_pass_deselects() {
    let mut rig = rig_or_skip!(&[Step::InputPass]);
    rig.lua("function PROBE_PRESS() ClearCursor() end");
    rig.vm()
        .set_cursor_for_test(benilla_ui::script::CursorPayload::Money(
            benilla_ui::script::CursorMoney { copper: 5 },
        ));
    rig.frame();
    assert_eq!(rig.selected(), Some(OLD), "fixture: a target");
    rig.key(true);
    rig.app
        .world_mut()
        .insert_resource(crate::target::Hovered::default());
    rig.left_button(true);
    rig.left_button(false);
    rig.frame();
    assert!(rig.vm().cursor_payload().is_none(), "the key cleared it");
    assert_eq!(rig.selected(), None, "the sky click deselects");
}

/// The mouse mode a message is dispatched in is the word's: a key whose `TurnOrActionStop` lets
/// go of the last mouse bit puts the mouse back to normal inside its call (`0x512dc0` at
/// `0x5fa569`, `0xb41828` written at `0x47faf6`), so a left press over a frame later in the same
/// pass reads normal mode (`0x47fe3c`) and goes to the frame, not straight to the world frame
/// (`0x51fac0`), though the look session ends only at the movement idle.
#[test]
fn a_press_after_the_key_that_ends_relative_mode_in_one_pass_goes_to_the_frame() {
    let mut rig = rig_or_skip!(&[Step::InputPass]);
    rig.lua("function PROBE_PRESS() TurnOrActionStart() end");
    let world = rig.app.world_mut();
    world.init_resource::<crate::player::camera::CameraControl>();
    world.spawn((
        Camera::default(),
        crate::player::camera::FlyCam::test_default(),
    ));
    let mut windows = world.query_filtered::<(Entity, &mut Window), With<PrimaryWindow>>();
    let (window, mut w) = windows.single_mut(world).expect("the window");
    // Off where the rig left it: the move is what finds the button, as no step here lays out.
    w.set_cursor_position(Some(Vec2::new(500.0, 384.0)));
    world
        .entity_mut(window)
        .insert(bevy::window::CursorOptions::default());
    rig.lua(
        r#"PRESSES = ""
        local b = CreateFrame("Button", "ProbeModeButton")
        b:SetAllPoints()
        b:SetScript("OnMouseDown", function(_, x) PRESSES = PRESSES .. x end)
        b:Show()"#,
    );
    rig.frame();
    rig.key(true);
    rig.frame();
    rig.key(false);
    rig.frame();
    assert!(
        rig.app
            .world()
            .resource::<crate::player::camera::CameraControl>()
            .is_looking(),
        "fixture: the look engaged in the call"
    );
    // No click is pending: the stop's default action has nothing to run.
    rig.app
        .world_mut()
        .insert_resource(crate::player::camera::WorldClickTests::default());
    rig.lua("function PROBE_PRESS() TurnOrActionStop() end");
    rig.key(true);
    rig.left_button(true);
    rig.frame();
    let presses: String = rig.vm().eval("return PRESSES").expect("read");
    assert_eq!(
        presses, "LeftButton",
        "the frame takes the press in normal mode"
    );
}

/// A right press on the world with a targeting cursor up stops it in the world frame's handler
/// (`0x51fb00` at `0x4f6c34`, `0x809a60` at `0x51fb25`) before the button's binding runs
/// (`0x563150` at `0x4f6c76`): the binding's body already reads no cursor.
#[test]
fn a_right_press_stops_the_targeting_cursor_before_its_binding_runs() {
    let mut rig = rig_or_skip!(&[Step::InputPass]);
    rig.vm().register_addon_bindings(
        "ProbeAddon",
        &benilla_ui::bindings_xml::parse(
            r#"<Bindings><Binding name="PROBERIGHT">
                AT_BIND = SpellIsTargeting() and 1 or 0
            </Binding></Bindings>"#,
        )
        .expect("well-formed"),
    );
    rig.lua(r#"SetBinding("BUTTON2", "PROBERIGHT")"#);
    rig.frame();
    rig.app
        .world_mut()
        .resource_mut::<crate::spell::SpellTargeting>()
        .enter(BOLT, crate::spell::CastCommit::Spell, 0x40);
    rig.lua("BEFORE = SpellIsTargeting() and 1 or 0");
    let before: i64 = rig.vm().eval("return BEFORE").expect("read");
    assert_eq!(before, 1, "fixture: the cursor is up");
    // The world frame under the pointer, at the window's centre.
    let world = rig.app.world_mut();
    world.init_resource::<crate::player::camera::CameraControl>();
    world.spawn((
        Camera::default(),
        crate::player::camera::FlyCam::test_default(),
    ));
    let mut windows = world.query_filtered::<&mut Window, With<PrimaryWindow>>();
    windows
        .single_mut(world)
        .expect("the window")
        .set_cursor_position(Some(Vec2::new(512.0, 384.0)));
    rig.button(MouseButton::Right, true);
    rig.frame();
    let at_bind: i64 = rig.vm().eval("return AT_BIND").expect("the binding ran");
    assert_eq!(at_bind, 0, "the cursor was down before the binding");
}

// ── C: a script call applies inside the Lua call that made it ──────────────────────────────────

/// An `OnUpdate` that runs `TICK_DO` once, the next frame after it is set.
const TICK_DO: &str = r#"
    local f = CreateFrame("Frame")
    f:SetScript("OnUpdate", function()
        if TICK_DO then
            local run = TICK_DO
            TICK_DO = nil
            run()
        end
    end)
"#;

/// `UseAction` then `GetActionCooldown` in one `OnUpdate`: the cast goes out and its GCD is armed
/// inside the call (`0x80b583` → `0x805d70`), so the read after it sees the sweep.
#[test]
fn use_action_then_get_action_cooldown_reads_the_gcd_in_one_chunk() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.lua(TICK_DO);
    rig.lua("TICK_DO = function() UseAction(1) READ = GetActionCooldown(1) end");
    rig.frame();
    assert_eq!(
        rig.casts(),
        [(BOLT, Some(OLD))],
        "the cast went out in the call"
    );
    let start: f64 = rig.vm().eval("return READ").expect("a start");
    assert!(start > 0.0, "the read after the call sees the GCD: {start}");
}

/// `TargetUnit` then the getters in one `OnUpdate`, with no token's snapshot naming the new target:
/// the getters look the target global's object up (`0x524f38`), so they read it in the call.
#[test]
fn target_unit_then_unit_exists_reads_a_unit_no_snapshot_held() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.lua(TICK_DO);
    rig.lua(
        r#"TICK_DO = function()
            TargetUnit("party1")
            READ = { UnitExists("target") and true or false, UnitGUID("target") }
        end"#,
    );
    rig.frame();
    assert_eq!(rig.selected(), Some(NEW));
    let (exists, guid): (bool, String) =
        rig.vm().eval("return READ[1], READ[2]").expect("the reads");
    assert!(exists, "the new target exists in the call");
    assert_eq!(guid, format!("0x{NEW:016X}"));
}

/// The new target `party1` as a named player at 42 health, so its snapshot reads apart from `OLD`'s.
fn bob_at_42(rig: &mut Rig) {
    let world = rig.app.world_mut();
    let entity = world.resource::<GuidIndex>().0[&NEW];
    world
        .entity_mut(entity)
        .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 42),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
        ])));
    world
        .resource_mut::<crate::units::names::NameCache>()
        .insert_player(NEW, "Bob".into(), None);
}

/// `TargetUnit` then the snapshot getters in one `OnUpdate`: the setter's tail writes the new
/// target's snapshot before it returns (`0x524f38`), so `UnitName` and `UnitHealth` read it in the
/// call.
#[test]
fn target_unit_then_unit_name_reads_the_new_target_in_one_chunk() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    bob_at_42(&mut rig);
    rig.lua(TICK_DO);
    rig.lua(
        r#"TICK_DO = function()
            TargetUnit("party1")
            READ = { UnitName("target"), UnitHealth("target") }
        end"#,
    );
    rig.frame();
    assert_eq!(rig.selected(), Some(NEW));
    let (name, health): (String, i64) =
        rig.vm().eval("return READ[1], READ[2]").expect("the reads");
    assert_eq!(
        (name.as_str(), health),
        ("Bob", 42),
        "the new target's snapshot in the call"
    );
}

/// `"target"` is read at the call (`0x60c1c0`): the selection moved back by a path that is not a
/// script's reads the old target, whatever the setter's tail wrote before.
#[test]
fn a_target_the_tail_wrote_is_replaced_when_the_selection_moves_back() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    bob_at_42(&mut rig);
    rig.lua(TICK_DO);
    rig.lua(r#"TICK_DO = function() TargetUnit("party1") end"#);
    rig.frame();
    let health: i64 = crate::ui_host::script::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval(r#"return UnitHealth("target")"#).expect("a read")
    })
    .expect("a VM");
    assert_eq!(health, 42, "the tail wrote the new target's snapshot");
    rig.lua("TICK_DO = nil");
    let old = rig.app.world().resource::<GuidIndex>().0[&OLD];
    *rig.app.world_mut().resource_mut::<Selection>() = Selection {
        target: Some(old),
        guid: Some(OLD),
        ..Default::default()
    };
    rig.frame();
    let health: i64 = crate::ui_host::script::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval(r#"return UnitHealth("target")"#).expect("a read")
    })
    .expect("a VM");
    assert_eq!(health, 100, "the old target, read at the call");
}

/// The setter fires `PLAYER_TARGET_CHANGED` before it returns (`0x524f54`), after the usable
/// update (`0x524f48`): a listener runs inside the `TargetUnit` call, once.
#[test]
fn target_unit_fires_player_target_changed_inside_the_call() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.lua(TICK_DO);
    rig.lua(
        r#"ORDER = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("PLAYER_TARGET_CHANGED")
        f:SetScript("OnEvent", function(self, event)
            ORDER[#ORDER + 1] = event .. " " .. (UnitGUID("target") or "nil")
        end)
        TICK_DO = function()
            TargetUnit("party1")
            ORDER[#ORDER + 1] = "returned"
        end"#,
    );
    rig.frame();
    rig.frame();
    let order: Vec<String> = rig.vm().eval("return ORDER").expect("the order");
    assert_eq!(
        order,
        [
            format!("PLAYER_TARGET_CHANGED 0x{NEW:016X}"),
            "returned".into()
        ]
    );
}

/// A script call a listener makes while a press's raise runs applies inside that listener, nested,
/// as 12340's verbs re-enter from a `UNIT_SPELLCAST_SENT` listener (`0x80b556`): the select is
/// read back before the listener returns, and the outer press's cast kept its old target.
#[test]
fn a_select_from_a_sent_listener_applies_inside_it() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.lua(TICK_DO);
    rig.lua(
        r#"local f = CreateFrame("Frame")
        f:RegisterEvent("UNIT_SPELLCAST_SENT")
        f:SetScript("OnEvent", function()
            TargetUnit("party1")
            SEEN = UnitGUID("target")
        end)
        TICK_DO = function() UseAction(1) TICK_DO = nil end"#,
    );
    rig.frame();
    let seen: String = rig.vm().eval("return SEEN").expect("the listener ran");
    assert_eq!(
        seen,
        format!("0x{NEW:016X}"),
        "the listener's select applied in it"
    );
    assert_eq!(rig.selected(), Some(NEW));
    assert_eq!(rig.casts(), [(BOLT, Some(OLD))]);
}

/// A cast a `UNIT_SPELLCAST_SENT` listener makes applies inside it (`0x80b556` re-enters `0x80cce0`): the bail passes as the GCD arms after `SENT` (`0x80d36d`, `0x80b583`), so the nested press sends first.
#[test]
fn a_cast_from_a_sent_listener_applies_inside_it() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.lua(TICK_DO);
    rig.lua(
        r#"SENTS = 0
        local f = CreateFrame("Frame")
        f:RegisterEvent("UNIT_SPELLCAST_SENT")
        f:SetScript("OnEvent", function()
            SENTS = SENTS + 1
            if SENTS == 1 then
                UseAction(1)
                AFTER_NESTED = SENTS
            end
        end)
        TICK_DO = function() UseAction(1) TICK_DO = nil end"#,
    );
    rig.frame();
    let after: i64 = rig
        .vm()
        .eval("return AFTER_NESTED")
        .expect("the listener ran");
    assert_eq!(after, 2, "the nested SENT fired inside the listener");
    assert_eq!(rig.casts(), [(BOLT, Some(OLD)), (BOLT, Some(OLD))]);
}

/// `RetrieveCorpse` sends inside the call (`0x51b873`): the frame runs only the tick, so no press pass could have sent it. `RepopMe`, alive, sends nothing (`0x6d2961`).
#[test]
fn a_death_verb_sends_inside_its_call() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.lua(TICK_DO);
    rig.lua("TICK_DO = function() RepopMe() RetrieveCorpse() end");
    rig.frame();
    let sent = rig.sent();
    assert!(
        sent.iter()
            .any(|c| matches!(c, ClientCommand::ReclaimCorpse { .. })),
        "the reclaim went out inside the call"
    );
    assert!(
        !sent
            .iter()
            .any(|c| matches!(c, ClientCommand::RepopRequest { .. })),
        "alive: no release request"
    );
}

/// `DropItemOnUnit` feeds the pet inside the call (`0x51bf26` -> `0x80dcf0`) whatever token names it, the unit's guid against the pet's (`0x51be44`, `0x51bf19`, `0x51bf1d`): the caller's next line reads the cursor the feed cleared, and the cast is out.
#[test]
fn a_drop_on_the_pet_feeds_inside_its_call() {
    const FEED_PET: u32 = 6991;
    const FOOD: u32 = 2287;
    const FOOD_GUID: u64 = 0x4000_0000_0000_0077;
    let mut rig = rig_or_skip!(&[Step::Tick]);
    let world = rig.app.world_mut();
    let index = world.resource::<GuidIndex>().0.clone();
    world
        .entity_mut(index[&ME])
        .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8),
            (
                benilla_protocol::field::FIELD_PLAYER_PACK_SLOT_1,
                FOOD_GUID as u32,
            ),
            (
                benilla_protocol::field::FIELD_PLAYER_PACK_SLOT_1 + 1,
                (FOOD_GUID >> 32) as u32,
            ),
        ])));
    world
        .entity_mut(index[&PET])
        .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
            // The validator's pet gate is the pet number (`0x80dd17`), not a creating spell.
            (benilla_protocol::field::FIELD_UNIT_PETNUMBER, 883),
            (benilla_protocol::field::FIELD_UNIT_CREATEDBY, ME as u32),
            (benilla_protocol::field::FIELD_UNIT_CREATEDBY + 1, 0),
        ])));
    world
        .resource_mut::<crate::windows::action::LearnedAbilities>()
        .feed_pet = Some(FEED_PET);
    rig.vm().set_container(
        0,
        Some(benilla_ui::script::ContainerState {
            bag_family: 0,
            name: Some("Backpack".into()),
            num_slots: 16,
            slots: HashMap::from([(
                1,
                benilla_ui::script::ContainerSlot {
                    item_id: FOOD,
                    count: 1,
                    ..Default::default()
                },
            )]),
        }),
    );
    // The pet is the target, and the verb names it by that token.
    let world = rig.app.world_mut();
    *world.resource_mut::<crate::target::Selection>() = crate::target::Selection {
        target: Some(index[&PET]),
        guid: Some(PET),
        last: None,
    };
    rig.lua(TICK_DO);
    rig.fixture_lua(
        r#"PickupContainerItem(0, 1)
           TICK_DO = function() DropItemOnUnit("target") HELD = CursorHasItem() end"#,
    );
    rig.frame();
    assert!(
        !rig.vm().eval::<bool>("return HELD").unwrap(),
        "the next line reads the cursor the feed cleared"
    );
    assert!(
        rig.sent().iter().any(|c| matches!(
            c,
            ClientCommand::CastSpellItem {
                spell_id: FEED_PET,
                item_guid: FOOD_GUID,
                ..
            }
        )),
        "Feed Pet went out at the food"
    );
}

/// `SpellTargetItem` casts the cursor's spell at the item inside the call (`0x8008a5` -> `0x5210d0`): the caller's next line reads the cursor down and the GCD the press armed.
#[test]
fn an_item_pick_casts_inside_its_call() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.water_in_the_backpack();
    rig.app
        .world_mut()
        .resource_mut::<crate::spell::SpellTargeting>()
        .enter(BOLT, crate::spell::CastCommit::Spell, 0x10);
    rig.vm().set_container(
        0,
        Some(benilla_ui::script::ContainerState {
            bag_family: 0,
            name: Some("Backpack".into()),
            num_slots: 16,
            slots: HashMap::from([(
                1,
                benilla_ui::script::ContainerSlot {
                    item_id: WATER,
                    count: 5,
                    ..Default::default()
                },
            )]),
        }),
    );
    rig.lua(TICK_DO);
    rig.lua(&format!(
        "TICK_DO = function() SpellTargetItem({WATER}) UP = SpellIsTargeting() \
         GCD = select(2, GetActionCooldown(1)) end"
    ));
    rig.frame();
    assert!(
        rig.sent().iter().any(|c| matches!(
            c,
            ClientCommand::CastSpellItem {
                spell_id: BOLT,
                item_guid: WATER_GUID,
                ..
            }
        )),
        "the cursor's spell went out at the water"
    );
    assert!(
        !rig.vm().eval::<bool>("return UP == 1").unwrap(),
        "the cursor was down by the next line"
    );
    let gcd: f64 = rig.vm().eval("return GCD").unwrap();
    assert_eq!(gcd, 1.5, "the next line reads the press's GCD");
}

/// `UNIT_SPELLCAST_SENT` fires before the start visuals and the GCD arm (`0x80b556`, `0x80b573`, `0x80b583`): its listener reads no cooldown, the code after the call reads the GCD.
#[test]
fn a_sent_listener_reads_no_gcd_yet() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.lua(TICK_DO);
    rig.lua(
        r#"local f = CreateFrame("Frame")
        f:RegisterEvent("UNIT_SPELLCAST_SENT")
        f:SetScript("OnEvent", function() AT_SENT = GetActionCooldown(1) end)
        TICK_DO = function() UseAction(1) AFTER = GetActionCooldown(1) TICK_DO = nil end"#,
    );
    rig.frame();
    assert_eq!(rig.casts(), [(BOLT, Some(OLD))]);
    let at_sent: f64 = rig.vm().eval("return AT_SENT").expect("the listener ran");
    let after: f64 = rig.vm().eval("return AFTER").expect("the call returned");
    assert_eq!(at_sent, 0.0, "no GCD at SENT");
    assert!(after > 0.0, "the press armed the GCD after SENT: {after}");
}

/// A press that stops the targeting cursor runs its rungs below after the stop's selection update (`0x80d3ce`, `0x8054f0`): that listener reads the press neither filed nor sent.
#[test]
fn a_stopped_cursors_selection_listener_reads_the_press_unsent() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.app
        .world_mut()
        .resource_mut::<crate::spell::SpellTargeting>()
        .enter(NOVA, crate::spell::CastCommit::Spell, 0x40);
    rig.lua(TICK_DO);
    rig.lua(
        r#"ORDER = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("CURRENT_SPELL_CAST_CHANGED")
        f:RegisterEvent("UNIT_SPELLCAST_SENT")
        f:SetScript("OnEvent", function(_, e)
            if e == "CURRENT_SPELL_CAST_CHANGED" and #ORDER == 0 then
                AT_STOP = IsCurrentAction(1) and 1 or 0
            end
            ORDER[#ORDER + 1] = e
        end)
        TICK_DO = function() UseAction(1) TICK_DO = nil end"#,
    );
    rig.frame();
    assert_eq!(rig.casts(), [(BOLT, Some(OLD))]);
    let at_stop: i64 = rig.vm().eval("return AT_STOP").expect("the listener ran");
    assert_eq!(at_stop, 0, "the press is not filed at the stop's update");
    let order: Vec<String> = rig.vm().eval("return ORDER").expect("the order");
    let sent = order.iter().position(|e| e == "UNIT_SPELLCAST_SENT");
    assert_eq!(
        order.first().map(String::as_str),
        Some("CURRENT_SPELL_CAST_CHANGED")
    );
    assert!(
        sent.is_some_and(|at| at > 0),
        "SENT after the stop's update: {order:?}"
    );
}

/// What a targeting stop fires with `spell`'s cursor up at count 5 and a craft repeat waiting: the stop's events, in order, through the first `UNIT_SPELLCAST_SENT`, each with `SpellIsTargeting()` as it ran. `call` runs inside an `OnUpdate`; `None` runs the right press instead.
fn cursor_stop_order(spell: u32, call: Option<&str>) -> Option<Vec<String>> {
    cursor_stop_with(spell, crate::spell::CastCommit::Spell, call, |_| {})
}

/// [`cursor_stop_order`] for a cursor cast by `commit`, the world first set up by `setup`.
fn cursor_stop_with(
    spell: u32,
    commit: crate::spell::CastCommit,
    call: Option<&str>,
    setup: impl FnOnce(&mut World),
) -> Option<Vec<String>> {
    let act = |rig: &mut Rig| match call {
        Some(call) => {
            rig.lua(&format!("TICK_DO = function() {call} TICK_DO = nil end"));
            rig.frame();
        }
        None => {
            let world = rig.app.world_mut();
            crate::player::camera::world_right_press(world);
            world.flush();
        }
    };
    let (order, up, _) = cursor_run(spell, commit, setup, act)?;
    assert!(!up, "the stop clears the word");
    let sent = order
        .iter()
        .position(|e| e.starts_with("UNIT_SPELLCAST_SENT"))
        .map_or(order.len(), |at| at + 1);
    Some(order[..sent].to_vec())
}

/// A cursor cast by `commit` raised, the world set up by `setup`, then `act`: the events in order
/// with `SpellIsTargeting()` at each, whether the cursor is still up, and the sends.
fn cursor_run(
    spell: u32,
    commit: crate::spell::CastCommit,
    setup: impl FnOnce(&mut World),
    act: impl FnOnce(&mut Rig),
) -> Option<(Vec<String>, bool, Vec<ClientCommand>)> {
    let mut rig = Rig::new(&[Step::Tick])?;
    let world = rig.app.world_mut();
    setup(world);
    let mut targeting = world.resource_mut::<crate::spell::SpellTargeting>();
    targeting.enter(spell, commit, 0x40);
    targeting.count_at_commit(5);
    world
        .resource_mut::<crate::windows::tradeskill::TradeSkillOpen>()
        .list
        .set_recast(3275, 2);
    rig.lua(TICK_DO);
    rig.lua(
        r#"ORDER = {}
        local f = CreateFrame("Frame")
        for _, e in ipairs({ "UNIT_SPELLCAST_FAILED_QUIET", "ACTIONBAR_UPDATE_STATE",
                             "CURRENT_SPELL_CAST_CHANGED", "UPDATE_TRADESKILL_RECAST",
                             "UNIT_SPELLCAST_SENT" }) do
            f:RegisterEvent(e)
        end
        f:SetScript("OnEvent", function(_, e, unit, _, _, count)
            if e == "UNIT_SPELLCAST_FAILED_QUIET" then e = e .. ":" .. unit .. ":" .. count end
            ORDER[#ORDER + 1] = e .. "@" .. tostring(SpellIsTargeting())
        end)"#,
    );
    rig.sent();
    act(&mut rig);
    let up = rig
        .app
        .world()
        .resource::<crate::spell::SpellTargeting>()
        .active();
    if !up {
        let after: Option<i64> = rig.vm().eval("return SpellIsTargeting()").expect("a read");
        assert_eq!(after, None, "the VM reads the word cleared after the stop");
    }
    let order: Vec<String> = rig.vm().eval("return ORDER").expect("the order");
    Some((order, up, rig.sent()))
}

/// Every targeting stop is the cursor's cancel (`0x809a60` -> `0x806200`, reason `0x1b`): the end's `UNIT_SPELLCAST_FAILED_QUIET` to "player" with the record's count, the word still up (`0x806358` -> `0x7fee2c`), the word cleared (`0x7fee85`) ahead of the finish's selection update (`0x806366` -> `0x8055b5`), then the repeat stop (`0x806375` -> `0x5d9ff0`). The ESC verb (`0x809e5b`), the bar's re-press (`0x80db83`), the right press (`0x51fb25`) and another spell's press, whose rungs below run after (`0x80d3ce`).
#[test]
fn every_targeting_stop_ends_the_cursors_cast_quietly_then_stops_the_repeat() {
    let stop = [
        "UNIT_SPELLCAST_FAILED_QUIET:player:5@1",
        "ACTIONBAR_UPDATE_STATE@nil",
        "CURRENT_SPELL_CAST_CHANGED@nil",
        "UPDATE_TRADESKILL_RECAST@nil",
    ];
    let Some(esc) = cursor_stop_order(NOVA, Some("SpellStopTargeting()")) else {
        eprintln!("skipped: this build carries no system names");
        return;
    };
    assert_eq!(esc, stop, "SpellStopTargeting");
    assert_eq!(
        cursor_stop_order(BOLT, Some("UseAction(1)")).expect("a rig"),
        stop,
        "the bar's re-press"
    );
    assert_eq!(
        cursor_stop_order(NOVA, None).expect("a rig"),
        stop,
        "the right press"
    );
    let press = cursor_stop_order(NOVA, Some("UseAction(1)")).expect("a rig");
    assert_eq!(press[..4], stop, "another spell's press: {press:?}");
    assert_eq!(
        press.last().map(String::as_str),
        Some("UNIT_SPELLCAST_SENT@nil")
    );
}

/// A pet cursor's stop runs the finish's selection update only for our pet (`0x805504`, `0x7fe8d0`: our `UNIT_FIELD_CHARM`, else `UNIT_FIELD_SUMMON`); another held caster still has its end signalled (`0x806358`). A caster gone skips both (`0x806345` -> `0x80636e`), the word cleared all the same (a 12340 bug fixed, docs/DEVIATIONS.md), and the repeat stop still runs (`0x806375`).
#[test]
fn a_pet_cursors_stop_updates_the_selection_for_our_pet_alone() {
    let pet = crate::spell::CastCommit::Pet { caster: PET };
    let ours = |world: &mut World| {
        let summon = benilla_protocol::field::FIELD_UNIT_SUMMON;
        let mut q = world.query_filtered::<&mut ObjectStore, With<SelfPlayer>>();
        q.single_mut(world).expect("our player").0.merge(
            benilla_protocol::ObjectFields::from_pairs(&[(summon, PET as u32), (summon + 1, 0)]),
        );
    };
    let Some(our_pet) = cursor_stop_with(NOVA, pet, Some("SpellStopTargeting()"), ours) else {
        eprintln!("skipped: this build carries no system names");
        return;
    };
    assert_eq!(
        our_pet,
        [
            "UNIT_SPELLCAST_FAILED_QUIET:pet:5@1",
            "ACTIONBAR_UPDATE_STATE@nil",
            "CURRENT_SPELL_CAST_CHANGED@nil",
            "UPDATE_TRADESKILL_RECAST@nil",
        ],
        "our pet"
    );
    let other = crate::spell::CastCommit::Pet { caster: NEW };
    assert_eq!(
        cursor_stop_with(NOVA, other, Some("SpellStopTargeting()"), |_| {}).expect("a rig"),
        [
            "UNIT_SPELLCAST_FAILED_QUIET:party1:5@1",
            "UPDATE_TRADESKILL_RECAST@nil",
        ],
        "a held caster not our pet"
    );
    let gone = |world: &mut World| {
        world.resource_mut::<GuidIndex>().0.remove(&PET);
    };
    assert_eq!(
        cursor_stop_with(NOVA, pet, Some("SpellStopTargeting()"), gone).expect("a rig"),
        ["UPDATE_TRADESKILL_RECAST@nil"],
        "a caster gone"
    );
}

/// The stop every caller of the targeting stop pins: the end's `UNIT_SPELLCAST_FAILED_QUIET` with
/// the word up, then the selection update with it down (`0x806358`, `0x7fee85`, `0x8055b5`).
const STOPPED: [&str; 4] = [
    "UNIT_SPELLCAST_FAILED_QUIET:player:5@1",
    "ACTIONBAR_UPDATE_STATE@nil",
    "CURRENT_SPELL_CAST_CHANGED@nil",
    "UPDATE_TRADESKILL_RECAST@nil",
];

/// Our player's `PLAYER_FARSIGHT` set to `guid`, and the far-sight bit as `engaged`.
fn far_sight_on(world: &mut World, guid: u64, engaged: bool) {
    let farsight = benilla_protocol::field::FIELD_PLAYER_FARSIGHT;
    let mut q = world.query_filtered::<&mut ObjectStore, With<SelfPlayer>>();
    q.single_mut(world)
        .expect("our player")
        .0
        .merge(benilla_protocol::ObjectFields::from_pairs(&[
            (farsight, guid as u32),
            (farsight + 1, (guid >> 32) as u32),
        ]));
    world
        .get_resource_or_init::<crate::spell::auto_combat::CombatModeFlags>()
        .0 = u32::from(engaged) * crate::spell::auto_combat::MODE_FAR_SIGHT;
}

fn far_sight_bit(world: &World) -> bool {
    crate::player::far_sight::engaged(world)
}

fn far_sight_votes(sent: &[ClientCommand]) -> Vec<bool> {
    sent.iter()
        .filter_map(|c| match c {
            ClientCommand::FarSight { engage } => Some(*engage),
            _ => None,
        })
        .collect()
}

/// The far sight's release legs stop the cursor from each caller of the toggle (`0x6e2880`): the
/// `PLAYER_FARSIGHT` watch's gate (`0x6e503b` -> `0x6e2b00`), `SMSG_CLEAR_FAR_SIGHT_IMMEDIATE`
/// (`0x6e38e3`), the world update on a camera subject gone (`0x4fa76c`) and the aura cancel's
/// toggle with 0 (`0x803274`): the bit cleared and `CMSG_FAR_SIGHT` 0 sent (`0x6e2a65`,
/// `0x6e2a92`), then the stop (`0x6e2aab`). The first two take the camera's vehicle camera anew
/// (`0x6e2b1e`).
#[test]
fn every_far_sight_release_stops_the_cursor_and_clears_the_bit() {
    let spell = crate::spell::CastCommit::Spell;
    let watch = |rig: &mut Rig| crate::player::far_sight::release_if_engaged(rig.app.world_mut());
    let packet = |rig: &mut Rig| {
        crate::net::handlers::dispatch(
            rig.app.world_mut(),
            vec![benilla_protocol::SessionEvent::ClearFarSight],
        );
    };
    let gone = |rig: &mut Rig| {
        let world = rig.app.world_mut();
        world.insert_resource(crate::player::far_sight::FarSightCamera(Some(0x99)));
        crate::player::far_sight::world_update_leg(world);
    };
    let cancel = |rig: &mut Rig| {
        assert!(crate::player::far_sight::switch_view(
            rig.app.world_mut(),
            false
        ));
    };
    for (what, act, ends) in [
        ("the watch", &watch as &dyn Fn(&mut Rig), 1),
        ("the packet", &packet, 1),
        ("the world update", &gone, 0),
        ("the aura cancel", &cancel, 0),
    ] {
        let mut bit = None;
        let mut releases = None;
        let Some((order, up, sent)) = cursor_run(
            NOVA,
            spell,
            |w| far_sight_on(w, NEW, true),
            |rig| {
                act(rig);
                let world = rig.app.world();
                bit = Some(far_sight_bit(world));
                let count = world.get_resource::<crate::player::far_sight::Releases>();
                releases = Some(count.map_or(0, |r| r.0));
            },
        ) else {
            eprintln!("skipped: this build carries no system names");
            return;
        };
        assert_eq!(order, STOPPED, "{what}");
        assert!(!up, "{what}: the cursor is down");
        assert_eq!(bit, Some(false), "{what}: the bit is cleared");
        assert_eq!(releases, Some(ends), "{what}: the camera told anew");
        assert_eq!(far_sight_votes(&sent), [false], "{what}: the vote of 0");
    }
}

/// The watch's gate returns on a view never engaged (`0x6e2b03`-`0x6e2b0a`): no stop, no vote. The
/// unheld leg (`0x6e28e6`-`0x6e290a`) stops the cursor and keeps the bit, with no vote.
#[test]
fn a_view_never_engaged_keeps_the_cursor_and_the_unheld_leg_keeps_the_bit() {
    let spell = crate::spell::CastCommit::Spell;
    let Some((order, up, sent)) = cursor_run(
        NOVA,
        spell,
        |w| far_sight_on(w, NEW, false),
        |rig| crate::player::far_sight::release_if_engaged(rig.app.world_mut()),
    ) else {
        eprintln!("skipped: this build carries no system names");
        return;
    };
    assert!(order.is_empty() && up, "a view never engaged: {order:?}");
    assert!(far_sight_votes(&sent).is_empty());
    let mut bit = None;
    let (order, up, sent) = cursor_run(
        NOVA,
        spell,
        |w| far_sight_on(w, 0x99, true),
        |rig| {
            assert!(!crate::player::far_sight::switch_view(
                rig.app.world_mut(),
                true
            ));
            bit = Some(far_sight_bit(rig.app.world()));
        },
    )
    .expect("a rig");
    assert_eq!(order, STOPPED, "the unheld leg");
    assert!(!up);
    assert_eq!(bit, Some(true), "the unheld leg keeps the bit");
    assert!(far_sight_votes(&sent).is_empty());
}

/// The watch's engage on a held subject (`0x6e502f`): the vote of 1 and the bit (`0x6e298e`-
/// `0x6e29b5`), the cursor left up; a second engage votes nothing.
#[test]
fn the_engage_votes_once_and_leaves_the_cursor() {
    let spell = crate::spell::CastCommit::Spell;
    let Some((order, up, sent)) = cursor_run(
        NOVA,
        spell,
        |w| far_sight_on(w, NEW, false),
        |rig| {
            let world = rig.app.world_mut();
            assert!(crate::player::far_sight::switch_view(world, true));
            assert!(crate::player::far_sight::switch_view(world, true));
            assert!(far_sight_bit(world));
        },
    ) else {
        eprintln!("skipped: this build carries no system names");
        return;
    };
    assert!(order.is_empty() && up, "{order:?}");
    assert_eq!(far_sight_votes(&sent), [true]);
}

/// `TargetUnit` on a held unit under a targeting cursor is the cursor's click on that unit
/// (`0x524cdd`-`0x524ce9` -> `0x80bc80`): no `CMSG_SET_SELECTION`, the target kept, and the bind's
/// cast sent at the unit.
#[test]
fn a_selection_under_a_cursor_is_the_cursors_click() {
    let spell = crate::spell::CastCommit::Spell;
    let mut selected = None;
    let Some((order, up, sent)) = cursor_run(
        BOLT,
        spell,
        |_| {},
        |rig| {
            // A unit cursor (the word's `0x2`), whose click binds the unit.
            let world = rig.app.world_mut();
            let mut targeting = world.resource_mut::<crate::spell::SpellTargeting>();
            targeting.enter(BOLT, spell, 0x2);
            targeting.count_at_commit(5);
            rig.lua("TICK_DO = function() TargetUnit(\"party1\") TICK_DO = nil end");
            rig.frame();
            selected = Some(rig.selected());
        },
    ) else {
        eprintln!("skipped: this build carries no system names");
        return;
    };
    assert_eq!(selected, Some(Some(OLD)), "the target is kept");
    assert!(
        !sent
            .iter()
            .any(|c| matches!(c, ClientCommand::SetSelection { .. })),
        "{sent:?}"
    );
    assert!(
        sent.iter()
            .any(|c| matches!(c, ClientCommand::CastSpell { spell_id: BOLT, .. })),
        "the cursor's cast at the unit: {sent:?} {order:?}"
    );
    assert!(!up, "the click's send takes the cursor down");
}

/// The active player's init (`0x6e80ef`-`0x6e8181`): a held charm carrying `UNIT_FLAG_POSSESSED`
/// that our `PLAYER_FARSIGHT` names takes the toggle with it, the engage's vote; a charm without
/// the flag takes nothing.
#[test]
fn the_active_players_init_engages_a_possessed_charm() {
    for (flags, votes) in [
        (crate::target::UNIT_FLAG_POSSESSED, vec![true]),
        (0, vec![]),
    ] {
        let charmed = move |world: &mut World| {
            far_sight_on(world, NEW, false);
            let charm = benilla_protocol::field::FIELD_UNIT_CHARM;
            let mut q = world.query_filtered::<&mut ObjectStore, With<SelfPlayer>>();
            q.single_mut(world).expect("our player").0.merge(
                benilla_protocol::ObjectFields::from_pairs(&[(charm, NEW as u32), (charm + 1, 0)]),
            );
            let new = world.resource::<GuidIndex>().0[&NEW];
            world.get_mut::<ObjectStore>(new).expect("NEW").0.merge(
                benilla_protocol::ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
                    (benilla_protocol::field::FIELD_UNIT_FLAGS, flags),
                ]),
            );
        };
        let Some((order, up, sent)) =
            cursor_run(NOVA, crate::spell::CastCommit::Spell, charmed, |rig| {
                crate::player::far_sight::at_active_player_init(rig.app.world_mut())
            })
        else {
            eprintln!("skipped: this build carries no system names");
            return;
        };
        assert!(order.is_empty() && up, "{order:?}");
        assert_eq!(far_sight_votes(&sent), votes, "flags {flags:#x}");
    }
}

/// A worn item in the head slot (inventory id 1).
fn worn_head(world: &mut World) {
    let head = benilla_protocol::field::FIELD_PLAYER_INV_SLOT_HEAD;
    let mut q = world.query_filtered::<&mut ObjectStore, With<SelfPlayer>>();
    q.single_mut(world)
        .expect("our player")
        .0
        .merge(benilla_protocol::ObjectFields::from_pairs(&[
            (head, WATER_GUID as u32),
            (head + 1, (WATER_GUID >> 32) as u32),
        ]));
}

/// `UseInventoryItem` on a worn item stops a cursor that takes no item, inside the call
/// (`0x5e8ab2`-`0x5e8ac4`); an empty slot returns first (`0x5e8aac`), and `UseItemByName` reaches
/// the use with no stop (`0x51cd9d` -> `0x708c20`).
#[test]
fn a_worn_items_use_stops_a_spell_cursor() {
    let spell = crate::spell::CastCommit::Spell;
    let call = |lua: &'static str| {
        move |rig: &mut Rig| {
            rig.lua(&format!("TICK_DO = function() {lua} TICK_DO = nil end"));
            rig.frame();
        }
    };
    let Some((order, up, _)) = cursor_run(NOVA, spell, worn_head, call("UseInventoryItem(1)"))
    else {
        eprintln!("skipped: this build carries no system names");
        return;
    };
    assert_eq!(order[..4], STOPPED, "a worn item: {order:?}");
    assert!(!up);
    let (order, up, _) =
        cursor_run(NOVA, spell, |_| {}, call("UseInventoryItem(1)")).expect("a rig");
    assert!(order.is_empty() && up, "an empty slot: {order:?}");
    let (order, up, _) =
        cursor_run(NOVA, spell, worn_head, call("UseItemByName(\"Water\")")).expect("a rig");
    assert!(
        order
            .iter()
            .all(|e| !e.starts_with("UNIT_SPELLCAST_FAILED_QUIET")),
        "UseItemByName: {order:?}"
    );
    assert!(up, "UseItemByName keeps the cursor");
}

/// A cursor at `word` raised, the world set up by `setup`, then the cursor stopped by
/// `SpellStopTargeting()` with a `UNIT_SPELLCAST_FAILED_QUIET` listener that runs `verb` (its
/// first three signals): the events in order, as [`cursor_run`] records them and `verb` appends,
/// whether the cursor is still up, and the sends.
fn verb_in_the_end(
    word: u32,
    setup: impl FnOnce(&mut World),
    verb: &str,
) -> Option<(Vec<String>, bool, Vec<ClientCommand>)> {
    cursor_run(BOLT, crate::spell::CastCommit::Spell, setup, |rig| {
        let world = rig.app.world_mut();
        let mut targeting = world.resource_mut::<crate::spell::SpellTargeting>();
        targeting.enter(BOLT, crate::spell::CastCommit::Spell, word);
        targeting.count_at_commit(5);
        rig.lua(&format!(
            r#"local quiet = 0
            local g = CreateFrame("Frame")
            g:RegisterEvent("UNIT_SPELLCAST_FAILED_QUIET")
            g:SetScript("OnEvent", function()
                quiet = quiet + 1
                if quiet > 3 then return end
                {verb}
            end)
            TICK_DO = function() SpellStopTargeting() TICK_DO = nil end"#
        ));
        rig.frame();
    })
}

/// How many times the cursor's end signalled.
fn quiet_count(order: &[String]) -> usize {
    order
        .iter()
        .filter(|e| e.starts_with("UNIT_SPELLCAST_FAILED_QUIET"))
        .count()
}

/// A worn item whose template names no on-use spell is used through its use enchant's
/// (`0x708ca4`, `0x709104`); with no enchant nothing is sent (`0x70910b`).
#[test]
fn a_worn_items_use_casts_its_use_enchants_spell() {
    use benilla_formats::{EnchantCatalog, EnchantEffect, GemPropertiesCatalog};
    use benilla_protocol::field::{FIELD_ITEM_ENCHANTMENT_1_1, FIELD_OBJECT_ENTRY};
    const GLOVES: u32 = 2119;
    const ENCHANT: u32 = 3603;
    let worn = |enchant: u32| {
        move |world: &mut World| {
            worn_head(world);
            world
                .resource_mut::<crate::items::Items>()
                .insert_template(GLOVES, Some(crate::items::test_template("Gloves")));
            let mut effects = [EnchantEffect::default(); 3];
            effects[0] = EnchantEffect {
                kind: 7,
                arg: DRINK,
                ..Default::default()
            };
            let rows = EnchantCatalog::from_rows(HashMap::new(), HashMap::new(), HashMap::new());
            world.insert_resource(crate::items::Enchants(
                rows.with_row(ENCHANT, 0, effects),
                GemPropertiesCatalog::default(),
            ));
            let fields = benilla_protocol::ObjectFields::from_pairs(&[
                (FIELD_OBJECT_ENTRY, GLOVES),
                (FIELD_ITEM_ENCHANTMENT_1_1, enchant),
            ]);
            crate::items::test_spawn_item(world, WATER_GUID, fields, false);
        }
    };
    for (enchant, want) in [(ENCHANT, vec![DRINK]), (0, Vec::new())] {
        let press = |rig: &mut Rig| {
            rig.lua("TICK_DO = function() UseInventoryItem(1) TICK_DO = nil end");
            rig.frame();
        };
        let spell = crate::spell::CastCommit::Spell;
        let Some((order, _, sent)) = cursor_run(NOVA, spell, worn(enchant), press) else {
            eprintln!("skipped: this build carries no system names");
            return;
        };
        let used: Vec<u32> = sent
            .iter()
            .filter_map(|c| match c {
                ClientCommand::UseItem {
                    spell_id,
                    item_guid: WATER_GUID,
                    ..
                } => Some(*spell_id),
                _ => None,
            })
            .collect();
        assert_eq!(used, want, "enchant {enchant}: {sent:?} {order:?}");
    }
}

/// The guard on a stop inside a stopped cursor's end: 12340's stop finds the same record still
/// set (`0x809e41`) and cancels it again (`0x809e5b` -> `0x806200`), whose end signals again
/// (`0x7fee2c`) and recurses without bound; benilla runs that nested stop unsignalled
/// (docs/DEVIATIONS.md). The end signals once, the nested call still answers 1 (`0x809e7c`), the
/// nested stop clears the word (`0x7fee85`) and runs its finish and repeat stop
/// (`0x806366`, `0x806375`).
#[test]
fn a_stop_inside_a_stops_end_is_not_signalled_again() {
    let verb = r#"local r = SpellStopTargeting()
        ORDER[#ORDER + 1] = "stop=" .. tostring(r) .. "@" .. tostring(SpellIsTargeting())"#;
    let Some((order, up, _)) = verb_in_the_end(0x40, |_| {}, verb) else {
        eprintln!("skipped: this build carries no system names");
        return;
    };
    assert_eq!(quiet_count(&order), 1, "{order:?}");
    assert_eq!(
        order[..4],
        STOPPED,
        "the nested stop's finish and repeat stop, inside the call"
    );
    assert_eq!(
        order[4..],
        [
            "stop=1@nil",
            "ACTIONBAR_UPDATE_STATE@nil",
            "CURRENT_SPELL_CAST_CHANGED@nil",
        ],
        "then the outer finish, its repeat stop finding none: {order:?}"
    );
    assert!(!up, "the cursor is down");
}

/// `UseInventoryItem` on a worn item inside a stopped cursor's end with a cursor that takes no
/// item stops the record still set (`0x5e8ab2`-`0x5e8ac4` -> `0x809a60`): the same guard, one
/// signal, the word cleared before the item's use (`0x5e8ac9`).
#[test]
fn a_worn_items_use_inside_a_stops_end_is_not_signalled_again() {
    let verb = r#"UseInventoryItem(1)
        ORDER[#ORDER + 1] = "use@" .. tostring(SpellIsTargeting())"#;
    let Some((order, up, _)) = verb_in_the_end(0x40, worn_head, verb) else {
        eprintln!("skipped: this build carries no system names");
        return;
    };
    assert_eq!(quiet_count(&order), 1, "{order:?}");
    assert_eq!(
        order[..4],
        STOPPED,
        "the nested stop's finish and repeat stop, inside the call"
    );
    assert_eq!(
        order[4..],
        [
            "use@nil",
            "ACTIONBAR_UPDATE_STATE@nil",
            "CURRENT_SPELL_CAST_CHANGED@nil",
        ],
        "then the outer finish, its repeat stop finding none: {order:?}"
    );
    assert!(!up);
}

/// `SpellTargetUnit` inside a stopped cursor's end acts on the record still set (`0x80dc43`): the
/// unit binds and the cast goes out at it (`0x80dc84` -> `0x80bc80`), its `UNIT_SPELLCAST_SENT`
/// inside the listener; the end then finds the record gone and leaves the word alone (`0x7fee74`).
#[test]
fn a_unit_pick_inside_a_stops_end_casts_the_held_record() {
    let Some((order, up, sent)) = verb_in_the_end(0x2, |_| {}, r#"SpellTargetUnit("party1")"#)
    else {
        eprintln!("skipped: this build carries no system names");
        return;
    };
    assert_eq!(quiet_count(&order), 1, "{order:?}");
    assert!(
        sent.iter()
            .any(|c| matches!(c, ClientCommand::CastSpell { spell_id: BOLT, .. })),
        "the held record's cast went out: {sent:?} {order:?}"
    );
    assert!(
        order.iter().any(|e| e.starts_with("UNIT_SPELLCAST_SENT")),
        "{order:?}"
    );
    assert!(!up);
}

/// `SpellTargetItem` inside a stopped cursor's end acts on the record still set (`0x8007f5`): the
/// item is bound and the cast goes out at it (`0x8008a5` -> `0x5210d0`).
#[test]
fn an_item_pick_inside_a_stops_end_casts_the_held_record() {
    let verb = format!("SpellTargetItem({WATER})");
    let Some((order, up, sent)) = cursor_run(
        BOLT,
        crate::spell::CastCommit::Spell,
        |_| {},
        |rig| {
            rig.water_in_the_backpack();
            rig.vm().set_container(
                0,
                Some(benilla_ui::script::ContainerState {
                    bag_family: 0,
                    name: Some("Backpack".into()),
                    num_slots: 16,
                    slots: HashMap::from([(
                        1,
                        benilla_ui::script::ContainerSlot {
                            item_id: WATER,
                            count: 5,
                            ..Default::default()
                        },
                    )]),
                }),
            );
            let world = rig.app.world_mut();
            let mut targeting = world.resource_mut::<crate::spell::SpellTargeting>();
            targeting.enter(BOLT, crate::spell::CastCommit::Spell, 0x10);
            targeting.count_at_commit(5);
            rig.lua(&format!(
                r#"local g = CreateFrame("Frame")
            g:RegisterEvent("UNIT_SPELLCAST_FAILED_QUIET")
            g:SetScript("OnEvent", function() {verb} end)
            TICK_DO = function() SpellStopTargeting() TICK_DO = nil end"#
            ));
            rig.frame();
        },
    ) else {
        eprintln!("skipped: this build carries no system names");
        return;
    };
    assert_eq!(quiet_count(&order), 1, "{order:?}");
    assert!(
        sent.iter().any(|c| matches!(
            c,
            ClientCommand::CastSpellItem {
                spell_id: BOLT,
                item_guid: WATER_GUID,
                ..
            }
        )),
        "the held record's cast went out at the water: {sent:?} {order:?}"
    );
    assert!(!up);
}

/// `UseContainerItem` on a bag item with an item-taking cursor casts at that item inside the call
/// (`0x5d8728`-`0x5d875c` -> `0x5210d0`), equips and uses nothing, and the next Lua line reads the
/// cursor down.
#[test]
fn a_bag_items_use_with_an_item_cursor_casts_at_it_and_clears_the_cursor() {
    let Some((order, up, sent)) = cursor_run(
        BOLT,
        crate::spell::CastCommit::Spell,
        |_| {},
        |rig| {
            rig.water_in_the_backpack();
            rig.retemplate(|t| t.inventory_type = 5);
            rig.vm().set_container(
                0,
                Some(benilla_ui::script::ContainerState {
                    bag_family: 0,
                    name: Some("Backpack".into()),
                    num_slots: 16,
                    slots: HashMap::from([(
                        1,
                        benilla_ui::script::ContainerSlot {
                            item_id: WATER,
                            count: 5,
                            equip: benilla_ui::script::EquipFacts::inventory(5),
                            ..Default::default()
                        },
                    )]),
                }),
            );
            let world = rig.app.world_mut();
            let mut targeting = world.resource_mut::<crate::spell::SpellTargeting>();
            targeting.enter(BOLT, crate::spell::CastCommit::Spell, 0x10);
            targeting.count_at_commit(5);
            rig.lua(
                "TICK_DO = function() UseContainerItem(0, 1) \
                 ORDER[#ORDER + 1] = 'next@' .. tostring(SpellIsTargeting()) TICK_DO = nil end",
            );
            rig.frame();
        },
    ) else {
        eprintln!("skipped: this build carries no system names");
        return;
    };
    assert!(
        sent.iter().any(|c| matches!(
            c,
            ClientCommand::CastSpellItem {
                spell_id: BOLT,
                item_guid: WATER_GUID,
                ..
            }
        )),
        "the cast went out at the bag item: {sent:?} {order:?}"
    );
    assert!(
        !sent.iter().any(|c| matches!(
            c,
            ClientCommand::UseItem { .. } | ClientCommand::AutoEquipItem { .. }
        )),
        "nothing equipped or used: {sent:?}"
    );
    assert!(
        order.iter().any(|e| e == "next@nil"),
        "the next Lua line reads the cursor down: {order:?}"
    );
    assert!(!up);
}

/// A bag item with a cursor that takes no item stops it (`0x5d8731` -> `0x5d873a`) and the click
/// goes on to the use.
#[test]
fn a_bag_items_use_stops_a_cursor_that_takes_no_item_and_goes_on() {
    let Some((order, up, sent)) = cursor_run(
        BOLT,
        crate::spell::CastCommit::Spell,
        |_| {},
        |rig| {
            rig.water_in_the_backpack();
            rig.vm().set_container(
                0,
                Some(benilla_ui::script::ContainerState {
                    bag_family: 0,
                    name: Some("Backpack".into()),
                    num_slots: 16,
                    slots: HashMap::from([(
                        1,
                        benilla_ui::script::ContainerSlot {
                            item_id: WATER,
                            count: 5,
                            ..Default::default()
                        },
                    )]),
                }),
            );
            rig.lua(
                "TICK_DO = function() UseContainerItem(0, 1) \
                 ORDER[#ORDER + 1] = 'next@' .. tostring(SpellIsTargeting()) TICK_DO = nil end",
            );
            rig.frame();
        },
    ) else {
        eprintln!("skipped: this build carries no system names");
        return;
    };
    assert_eq!(order[..4], STOPPED, "the cursor stopped: {order:?}");
    assert!(
        order.iter().any(|e| e == "next@nil"),
        "the cursor is down on the next line: {order:?}"
    );
    assert!(
        sent.iter()
            .any(|c| matches!(c, ClientCommand::UseItem { spell_id, .. } if *spell_id == DRINK)),
        "the click went on to use the item: {sent:?} {order:?}"
    );
    assert!(
        !sent
            .iter()
            .any(|c| matches!(c, ClientCommand::CastSpellItem { .. })),
        "nothing cast at the item: {sent:?}"
    );
    assert!(!up);
}

/// A locked bag item returns before the cursor legs (`0x5d870c`-`0x5d8713`): the cursor stays up
/// and nothing is cast, equipped or used.
#[test]
fn a_locked_bag_item_returns_before_the_item_cursor() {
    let Some((order, up, sent)) = cursor_run(
        BOLT,
        crate::spell::CastCommit::Spell,
        |_| {},
        |rig| {
            rig.water_in_the_backpack();
            rig.vm().set_container(
                0,
                Some(benilla_ui::script::ContainerState {
                    bag_family: 0,
                    name: Some("Backpack".into()),
                    num_slots: 16,
                    slots: HashMap::from([(
                        1,
                        benilla_ui::script::ContainerSlot {
                            item_id: WATER,
                            count: 5,
                            ..Default::default()
                        },
                    )]),
                }),
            );
            rig.app
                .world_mut()
                .resource_mut::<crate::items::pending_item_ops::PendingItemOps>()
                .lock(WATER_GUID);
            let world = rig.app.world_mut();
            let mut targeting = world.resource_mut::<crate::spell::SpellTargeting>();
            targeting.enter(BOLT, crate::spell::CastCommit::Spell, 0x10);
            targeting.count_at_commit(5);
            rig.lua(
                "TICK_DO = function() UseContainerItem(0, 1) \
                 ORDER[#ORDER + 1] = 'next@' .. tostring(SpellIsTargeting()) TICK_DO = nil end",
            );
            rig.frame();
        },
    ) else {
        eprintln!("skipped: this build carries no system names");
        return;
    };
    assert!(
        order.iter().any(|e| e == "next@1"),
        "the cursor stays up: {order:?}"
    );
    assert!(
        sent.iter().all(|c| !matches!(
            c,
            ClientCommand::CastSpellItem { .. }
                | ClientCommand::UseItem { .. }
                | ClientCommand::AutoEquipItem { .. }
        )),
        "nothing cast, equipped or used: {sent:?}"
    );
    assert!(up);
}

/// `/cast Attack` (effect 0x4e) presses the attack icon at the target inside the attempt
/// (`0x80d1f4`-`0x80d263`): the swing starts, no cast packet goes out and `UNIT_SPELLCAST_SUCCEEDED`
/// fires once (result 0xbb, `0x80d222` -> `0x8055c0`); `/cast Attack` and `CastSpellByID` share
/// the attempt.
#[test]
fn cast_attack_presses_the_attack_icon_without_a_cast_packet() {
    const ATTACK: u32 = 6603;
    for call in [
        r#"CastSpellByID(6603)"#,
        r#"CastSpellByName("Attack")"#,
        r#"CastSpell(1, BOOKTYPE_SPELL)"#,
        "UseAction(1)",
    ] {
        let mut rig = rig_or_skip!(&[Step::Tick]);
        {
            let world = rig.app.world_mut();
            let mut spells = world.resource_mut::<crate::windows::action::Spells>();
            spells.catalog = SpellCatalog::from_displays(HashMap::from([(
                ATTACK,
                SpellDisplay {
                    name: "Attack".into(),
                    effects: [78, 0, 0],
                    attributes: 0x10,
                    ..Default::default()
                },
            )]));
            world
                .resource_mut::<crate::windows::action::PlayerActions>()
                .spells = [ATTACK].into();
            world
                .resource_mut::<crate::windows::action::ActionSlots>()
                .buttons
                .insert(
                    0,
                    ActionButton {
                        slot: 0,
                        action: ATTACK,
                        kind: benilla_protocol::messages::ACTION_KIND_SPELL,
                    },
                );
            world.insert_resource(crate::windows::spellbook::SpellBook::of(SpellBookState {
                tabs: vec![SpellTabView {
                    name: "General".into(),
                    texture: None,
                    offset: 0,
                    num_spells: 1,
                }],
                slots: vec![SpellSlotView {
                    spell_id: ATTACK,
                    name: "Attack".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }));
        }
        rig.lua(TICK_DO);
        rig.lua(&format!(
            r#"SUCC = 0
        local f = CreateFrame("Frame")
        f:RegisterEvent("UNIT_SPELLCAST_SUCCEEDED")
        f:SetScript("OnEvent", function() SUCC = SUCC + 1 end)
        TICK_DO = function() {call} TICK_DO = nil end"#
        ));
        rig.sent();
        rig.frame();
        let sent = rig.sent();
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::AttackSwing { .. })),
            "{call}: the attack started: {sent:?}"
        );
        assert!(
            !sent.iter().any(|c| matches!(
                c,
                ClientCommand::CastSpell { .. }
                    | ClientCommand::CastSpellItem { .. }
                    | ClientCommand::CastSpellGameObject { .. }
                    | ClientCommand::CastSpellCorpse { .. }
            )),
            "{call}: no cast packet: {sent:?}"
        );
        assert_eq!(rig.vm().eval::<i64>("return SUCC").unwrap(), 1, "{call}");
    }
}

/// An Attack-effect spell with no valid target: the icon's validator fails, nothing is sent and
/// `UNIT_SPELLCAST_SUCCEEDED` does not fire (`0x80d241`, `0x80d24b`).
#[test]
fn cast_attack_with_no_valid_target_sends_nothing_and_fires_no_event() {
    const ATTACK: u32 = 6603;
    for call in [
        r#"CastSpellByID(6603)"#,
        r#"CastSpellByName("Attack")"#,
        r#"CastSpell(1, BOOKTYPE_SPELL)"#,
        "UseAction(1)",
    ] {
        let mut rig = rig_or_skip!(&[Step::Tick]);
        {
            let world = rig.app.world_mut();
            let mut spells = world.resource_mut::<crate::windows::action::Spells>();
            spells.catalog = SpellCatalog::from_displays(HashMap::from([(
                ATTACK,
                SpellDisplay {
                    name: "Attack".into(),
                    effects: [78, 0, 0],
                    attributes: 0x10,
                    ..Default::default()
                },
            )]));
            world
                .resource_mut::<crate::windows::action::PlayerActions>()
                .spells = [ATTACK].into();
            world
                .resource_mut::<crate::windows::action::ActionSlots>()
                .buttons
                .insert(
                    0,
                    ActionButton {
                        slot: 0,
                        action: ATTACK,
                        kind: benilla_protocol::messages::ACTION_KIND_SPELL,
                    },
                );
            world.insert_resource(crate::windows::spellbook::SpellBook::of(SpellBookState {
                tabs: vec![SpellTabView {
                    name: "General".into(),
                    texture: None,
                    offset: 0,
                    num_spells: 1,
                }],
                slots: vec![SpellSlotView {
                    spell_id: ATTACK,
                    name: "Attack".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }));
        }
        {
            let world = rig.app.world_mut();
            let gone: Vec<Entity> = [OLD, NEW, PET]
                .into_iter()
                .filter_map(|guid| world.resource_mut::<GuidIndex>().0.remove(&guid))
                .collect();
            for entity in gone {
                world.despawn(entity);
            }
            *world.resource_mut::<Selection>() = Selection::default();
        }
        rig.lua(TICK_DO);
        rig.lua(&format!(
            r#"SUCC = 0
        local f = CreateFrame("Frame")
        f:RegisterEvent("UNIT_SPELLCAST_SUCCEEDED")
        f:SetScript("OnEvent", function() SUCC = SUCC + 1 end)
        TICK_DO = function() {call} TICK_DO = nil end"#
        ));
        rig.sent();
        rig.frame();
        let sent = rig.sent();
        assert!(
            !sent.iter().any(|c| matches!(
                c,
                ClientCommand::AttackSwing { .. }
                    | ClientCommand::CastSpell { .. }
                    | ClientCommand::CastSpellItem { .. }
            )),
            "{call}: nothing sent: {sent:?}"
        );
        assert_eq!(rig.vm().eval::<i64>("return SUCC").unwrap(), 0, "{call}");
    }
}

/// `UseInventoryItem` on a worn item inside a stopped cursor's end, the cursor taking an item,
/// binds the worn item to the record still set (`0x5e8ac9` -> `0x5e8ade` -> `0x5210d0`).
#[test]
fn a_worn_items_use_inside_a_stops_end_casts_the_held_record_at_it() {
    // The worn item's object, which the send's level test looks up (`0x7ffb9f`).
    let worn = |world: &mut World| {
        worn_head(world);
        let entry = (benilla_protocol::field::FIELD_OBJECT_ENTRY, WATER);
        let fields = benilla_protocol::ObjectFields::from_pairs(&[entry]);
        crate::items::test_spawn_item(world, WATER_GUID, fields, false);
    };
    let Some((order, up, sent)) = verb_in_the_end(0x10, worn, "UseInventoryItem(1)") else {
        eprintln!("skipped: this build carries no system names");
        return;
    };
    assert_eq!(quiet_count(&order), 1, "{order:?}");
    assert!(
        sent.iter().any(|c| matches!(
            c,
            ClientCommand::CastSpellItem {
                spell_id: BOLT,
                item_guid: WATER_GUID,
                ..
            }
        )),
        "the held record's cast went out at the worn item: {sent:?} {order:?}"
    );
    assert!(!up);
}

/// A cursor's stop runs the finish's `modalNextSpell` chain for the caster its gate takes (`0x806366` -> `0x80551e`-`0x80559a`): the chained cast's `UNIT_SPELLCAST_SENT` after the stop's `UNIT_SPELLCAST_FAILED_QUIET` and ahead of the selection update (`0x8055b5`); a spell with no next spell chains nothing.
#[test]
fn a_cursors_stop_chains_its_next_spell_before_the_selection_update() {
    let chained = |world: &mut World| {
        let mut spells = world.resource_mut::<crate::windows::action::Spells>();
        spells.catalog = SpellCatalog::from_displays(HashMap::from([
            (
                BOLT,
                SpellDisplay {
                    name: "Bolt".into(),
                    implicit_target_a1: 6,
                    start_recovery_category: 133,
                    start_recovery_ms: 1500,
                    ..Default::default()
                },
            ),
            (
                NOVA,
                SpellDisplay {
                    name: "Nova".into(),
                    modal_next_spell: BOLT,
                    ..Default::default()
                },
            ),
        ]));
    };
    let commit = crate::spell::CastCommit::Spell;
    let Some(order) = cursor_stop_with(NOVA, commit, Some("SpellStopTargeting()"), chained) else {
        eprintln!("skipped: this build carries no system names");
        return;
    };
    assert_eq!(
        order,
        [
            "UNIT_SPELLCAST_FAILED_QUIET:player:5@1",
            "UNIT_SPELLCAST_SENT@nil",
        ],
        "the chain's send between the end and the selection update"
    );
    assert!(
        cursor_stop_order(NOVA, Some("SpellStopTargeting()"))
            .expect("a rig")
            .iter()
            .all(|e| !e.starts_with("UNIT_SPELLCAST_SENT")),
        "no next spell, no chain"
    );
}

/// A pet cursor's stop hands the finish the record's resolved caster (`0x806327`-`0x806340`,
/// `0x80635d`, `0x806366`): the `modalNextSpell` chain goes out from the pet (`0x80558d`,
/// `0x805599` -> `0x80cce0`), ahead of the selection update.
#[test]
fn a_pet_cursors_stop_chains_its_next_spell_as_the_pet() {
    let setup = |world: &mut World| {
        let summon = benilla_protocol::field::FIELD_UNIT_SUMMON;
        let mut q = world.query_filtered::<&mut ObjectStore, With<SelfPlayer>>();
        q.single_mut(world).expect("our player").0.merge(
            benilla_protocol::ObjectFields::from_pairs(&[(summon, PET as u32), (summon + 1, 0)]),
        );
        let pet = world.resource::<GuidIndex>().0[&PET];
        world.get_mut::<ObjectStore>(pet).expect("our pet").0.merge(
            benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            ]),
        );
        let mut spells = world.resource_mut::<crate::windows::action::Spells>();
        spells.catalog = SpellCatalog::from_displays(HashMap::from([
            (
                BOLT,
                SpellDisplay {
                    name: "Bolt".into(),
                    implicit_target_a1: 6,
                    start_recovery_category: 133,
                    start_recovery_ms: 1500,
                    ..Default::default()
                },
            ),
            (
                NOVA,
                SpellDisplay {
                    name: "Nova".into(),
                    modal_next_spell: BOLT,
                    ..Default::default()
                },
            ),
        ]));
    };
    let commit = crate::spell::CastCommit::Pet { caster: PET };
    let Some((order, up, sent)) = cursor_run(NOVA, commit, setup, |rig| {
        rig.lua("TICK_DO = function() SpellStopTargeting() TICK_DO = nil end");
        rig.frame();
    }) else {
        eprintln!("skipped: this build carries no system names");
        return;
    };
    assert!(!up, "the stop clears the word");
    assert_eq!(
        order,
        [
            "UNIT_SPELLCAST_FAILED_QUIET:pet:5@1",
            "ACTIONBAR_UPDATE_STATE@nil",
            "CURRENT_SPELL_CAST_CHANGED@nil",
            "ACTIONBAR_UPDATE_STATE@nil",
            "CURRENT_SPELL_CAST_CHANGED@nil",
            "UPDATE_TRADESKILL_RECAST@nil",
        ],
        "the pet's chain's selection update ahead of the finish's"
    );
    assert!(
        sent.iter().any(|c| matches!(
            c,
            ClientCommand::PetCastSpell {
                pet_guid, spell_id, target, ..
            } if *pet_guid == PET
                && *spell_id == BOLT
                && *target == benilla_protocol::messages::UseItemTarget::Unit(OLD)
        )),
        "the pet casts the chain at the selection: {sent:?}"
    );
    assert!(
        !sent
            .iter()
            .any(|c| matches!(c, ClientCommand::CastSpell { .. })),
        "the player never casts it: {sent:?}"
    );
}

/// A listener on `event`, raised by the call `call` makes inside an `OnUpdate`, that targets
/// `party1` and reads the target back inside the listener: what it read, and the selection after.
fn listener_selects(rig: &mut Rig, event: &str, call: &str) -> (Option<String>, Option<u64>) {
    rig.lua(TICK_DO);
    rig.lua(&format!(
        r#"local f = CreateFrame("Frame")
        f:RegisterEvent("{event}")
        f:SetScript("OnEvent", function()
            if SEEN then return end
            TargetUnit("party1")
            SEEN = UnitGUID("target")
        end)
        TICK_DO = function() {call} end"#
    ));
    rig.frame();
    let seen = rig
        .vm()
        .eval::<Option<String>>("return SEEN")
        .ok()
        .flatten();
    (seen, rig.selected())
}

/// The selection's refusal line (`0x525f87` -> `0x5216f0`) raises as `AssistUnit` returns, with no
/// applier borrow held: its listener's `TargetUnit` applies inside it.
#[test]
fn a_select_from_a_refusal_line_listener_applies_inside_it() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.lua(r#"ERR_UNIT_NOT_FOUND = "Unknown unit.""#);
    let (seen, selected) =
        listener_selects(&mut rig, "UI_ERROR_MESSAGE", r#"AssistUnit("nobody")"#);
    assert_eq!(seen, Some(format!("0x{NEW:016X}")));
    assert_eq!(selected, Some(NEW));
}

/// The item-use fork's `USE_GLYPH` (`0x5d8ad3`) raises as `UseContainerItem` returns: its
/// listener's `TargetUnit` applies inside it.
#[test]
fn a_select_from_a_use_glyph_listener_applies_inside_it() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.water_in_the_backpack();
    rig.retemplate(|t| t.class = 16);
    let (seen, selected) = listener_selects(&mut rig, "USE_GLYPH", "UseContainerItem(0, 1)");
    assert_eq!(seen, Some(format!("0x{NEW:016X}")));
    assert_eq!(selected, Some(NEW));
}

/// The `(item, wire slot)` uses sent for a glyph whose `USE_GLYPH` listener puts another copy in its
/// slot, the glyph itself `moved` to the second one or gone.
fn glyph_uses_after_listener(rig: &mut Rig, moved: bool) -> Vec<(u64, u8)> {
    use benilla_protocol::{field::FIELD_PLAYER_PACK_SLOT_1 as PACK, ObjectFields};
    rig.water_in_the_backpack();
    rig.retemplate(|t| t.class = 16);
    let world = rig.app.world_mut();
    let other = WATER_GUID + 1;
    crate::items::test_spawn_item(
        world,
        other,
        ObjectFields::from_pairs(&[(benilla_protocol::field::FIELD_OBJECT_ENTRY, WATER)]),
        false,
    );
    let me = world.resource::<GuidIndex>().0[&ME];
    let lua = world.non_send_resource::<UiScript>().lua();
    let replace = lua
        .create_function(move |_, ()| {
            crate::ui_host::script::safe_world::with_world(|world| {
                let second = if moved { WATER_GUID } else { 0 };
                world
                    .get_mut::<ObjectStore>(me)
                    .unwrap()
                    .0
                    .merge(ObjectFields::from_pairs(&[
                        (PACK, other as u32),
                        (PACK + 1, (other >> 32) as u32),
                        (PACK + 2, second as u32),
                        (PACK + 3, (second >> 32) as u32),
                    ]));
            })
            .expect("the listener has the world");
            Ok(())
        })
        .unwrap();
    lua.globals().set("ReplaceGlyph", replace).unwrap();
    rig.lent(
        r#"local f = CreateFrame("Frame")
        f:RegisterEvent("USE_GLYPH")
        f:SetScript("OnEvent", function() ReplaceGlyph() end)
        UseContainerItem(0, 1)"#,
    );
    rig.sent()
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::UseItem {
                item_guid, slot, ..
            } => Some((item_guid, slot)),
            _ => None,
        })
        .collect()
}

/// The use keeps the item across the listener (`0x5d8ae1`), even when another copy takes its slot.
#[test]
fn a_use_glyph_listener_moves_the_glyph_to_the_second_slot() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    assert_eq!(
        glyph_uses_after_listener(&mut rig, true),
        [(WATER_GUID, 24)]
    );
}

/// A glyph no longer ours is not used, nor is the copy now in its slot.
#[test]
fn a_use_glyph_listener_removes_the_glyph_from_our_bags() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    assert_eq!(glyph_uses_after_listener(&mut rig, false), []);
}

/// A listener that picks the glyph up locks it (`0x5d822f`), and a locked item is not used
/// (`0x708c3e`); picked up and put back, it is unlocked and used.
#[test]
fn a_glyph_its_use_glyph_listener_picked_up_is_not_used() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.app
        .init_resource::<crate::items::pending_item_ops::PendingItemOps>();
    rig.water_in_the_backpack();
    rig.retemplate(|t| t.class = 16);
    rig.lent(
        r#"local f = CreateFrame("Frame")
        f:RegisterEvent("USE_GLYPH")
        f:SetScript("OnEvent", function()
            PickupContainerItem(0, 1)
            if PUT_BACK then ClearCursor() end
            HELD = CursorHasItem()
            LOCKED = select(3, GetContainerItemInfo(0, 1))
        end)"#,
    );
    let mut used = |put_back: bool| {
        rig.lent(&format!(
            "PUT_BACK = {put_back} HELD = nil LOCKED = nil UseContainerItem(0, 1)"
        ));
        let state = rig
            .vm()
            .eval::<(bool, bool)>("return not not HELD, not not LOCKED")
            .unwrap();
        let uses = rig
            .sent()
            .into_iter()
            .filter(|c| matches!(c, ClientCommand::UseItem { .. }))
            .count();
        (state, uses)
    };
    assert_eq!(used(false), ((true, true), 0), "held and locked: no use");
    assert_eq!(used(true), ((false, false), 1), "put back: used");
}

/// The direct use runs after `USE_GLYPH`'s listeners (`0x5d8ad3` before `0x5d8ae3` -> `0x708c20`): the listener's cast goes out first and the use meets its GCD.
#[test]
fn a_use_glyph_listeners_cast_sends_before_the_glyphs_use() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.water_in_the_backpack();
    rig.retemplate(|t| t.class = 16);
    rig.lua(TICK_DO);
    rig.lua(
        r#"local f = CreateFrame("Frame")
        f:RegisterEvent("USE_GLYPH")
        f:SetScript("OnEvent", function() UseAction(1) end)
        TICK_DO = function() UseContainerItem(0, 1) TICK_DO = nil end"#,
    );
    rig.frame();
    let sends: Vec<&str> = rig
        .sent()
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::CastSpell { .. } => Some("cast"),
            ClientCommand::UseItem { .. } => Some("use"),
            _ => None,
        })
        .collect();
    assert_eq!(sends, ["cast"]);
}

/// Our aura cancel drops the form ahead of the server (`0x80324d` -> `0x721cf0`, `0x721d89`): the listener and the chunk after `CancelShapeshiftForm` read no form, and the cancel goes out.
#[test]
fn a_form_cancel_drops_the_form_before_the_server_answers() {
    const BEAR: u32 = 5487;
    const FORM: u32 = 5;
    let mut rig = rig_or_skip!(&[Step::Tick]);
    {
        let world = rig.app.world_mut();
        let me = world.resource::<GuidIndex>().0[&ME];
        world.entity_mut(me).insert((
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8),
                (benilla_protocol::field::FIELD_UNIT_BYTES_2, FORM << 24),
            ])),
            crate::units::unit_auras::UnitAuras::of(
                ME,
                &[(
                    0,
                    BEAR,
                    benilla_protocol::messages::AURA_UPDATE_FLAG_CANCELABLE | 1,
                )],
            ),
        ));
        let mut spells = world.resource_mut::<crate::windows::action::Spells>();
        let bear = SpellDisplay {
            name: "Bear Form".into(),
            shapeshift_form: Some(FORM),
            ..Default::default()
        };
        spells.catalog = SpellCatalog::from_displays(HashMap::from([(BEAR, bear)]));
        spells
            .forms
            .insert(FORM, benilla_formats::ShapeshiftForm::default());
    }
    rig.lua(TICK_DO);
    rig.lua(
        r#"local f = CreateFrame("Frame")
        f:RegisterEvent("UPDATE_SHAPESHIFT_FORM")
        f:SetScript("OnEvent", function() IN_EVENT = GetShapeshiftForm() end)
        TICK_DO = function()
            BEFORE = GetShapeshiftForm()
            CancelShapeshiftForm()
            AFTER = GetShapeshiftForm()
            TICK_DO = nil
        end"#,
    );
    rig.frame();
    let read: (i64, Option<i64>, i64) = rig
        .vm()
        .eval("return BEFORE, IN_EVENT, AFTER")
        .expect("the chunk ran");
    assert_eq!(read, (1, Some(0), 0), "(before, in the signal, after)");
    let cancels: Vec<u32> = rig
        .sent()
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::CancelAura { spell_id } => Some(spell_id),
            _ => None,
        })
        .collect();
    assert_eq!(cancels, [BEAR]);
}

/// A cast's form drop raises before its send (`0x80af88` -> `0x80324d`, then `0x803458`, `0x80b4ee`): the listener reads the cast not current and its select goes out first.
#[test]
fn a_casts_form_drop_listener_runs_before_the_send() {
    const BEAR: u32 = 5487;
    const FORM: u32 = 5;
    let mut rig = rig_or_skip!(&[Step::Tick]);
    {
        let world = rig.app.world_mut();
        let me = world.resource::<GuidIndex>().0[&ME];
        world.entity_mut(me).insert((
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8),
                (benilla_protocol::field::FIELD_UNIT_BYTES_2, FORM << 24),
            ])),
            crate::units::unit_auras::UnitAuras::of(
                ME,
                &[(
                    0,
                    BEAR,
                    benilla_protocol::messages::AURA_UPDATE_FLAG_CANCELABLE | 1,
                )],
            ),
        ));
        let mut spells = world.resource_mut::<crate::windows::action::Spells>();
        // Bolt, `Attributes & 0x10000`: not while shapeshifted, so the send leaves the form.
        let bolt = SpellDisplay {
            name: "Bolt".into(),
            attributes: 0x0001_0000,
            implicit_target_a1: 6,
            start_recovery_category: 133,
            start_recovery_ms: 1500,
            ..Default::default()
        };
        let bear = SpellDisplay {
            name: "Bear Form".into(),
            shapeshift_form: Some(FORM),
            ..Default::default()
        };
        spells.catalog = SpellCatalog::from_displays(HashMap::from([(BOLT, bolt), (BEAR, bear)]));
        spells
            .forms
            .insert(FORM, benilla_formats::ShapeshiftForm::default());
    }
    rig.lua(TICK_DO);
    rig.lua(
        r#"local f = CreateFrame("Frame")
        f:RegisterEvent("UPDATE_SHAPESHIFT_FORM")
        f:SetScript("OnEvent", function()
            if AT_DROP then return end
            AT_DROP = IsCurrentAction(1) and 1 or 0
            TargetUnit("party1")
        end)
        TICK_DO = function() UseAction(1) TICK_DO = nil end"#,
    );
    rig.frame();
    let at_drop: i64 = rig.vm().eval("return AT_DROP").expect("the listener ran");
    assert_eq!(at_drop, 0, "the cast is not current at its form drop");
    let wire: Vec<&str> = rig
        .sent()
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::SetSelection { guid: NEW } => Some("select"),
            ClientCommand::CancelAura { spell_id: BEAR } => Some("cancel"),
            // The attempt bound its unit before the drop.
            ClientCommand::CastSpell {
                spell_id: BOLT,
                target: Some(OLD),
                ..
            } => Some("cast"),
            _ => None,
        })
        .collect();
    assert_eq!(wire, ["select", "cancel", "cast"]);
}

/// Shoot, a wand's auto-repeat spell.
const SHOOT: u32 = 5019;

/// Shoot on the first action slot and repeating, beside Nova.
fn shoot_repeating(rig: &mut Rig) {
    let world = rig.app.world_mut();
    let mut spells = world.resource_mut::<crate::windows::action::Spells>();
    spells.catalog = SpellCatalog::from_displays(HashMap::from([
        (
            NOVA,
            SpellDisplay {
                name: "Nova".into(),
                ..Default::default()
            },
        ),
        (
            SHOOT,
            SpellDisplay {
                name: "Shoot".into(),
                attributes_ex2: 0x20,
                attributes_ex3: 0x0040_0000,
                ..Default::default()
            },
        ),
    ]));
    world
        .resource_mut::<crate::windows::action::ActionSlots>()
        .buttons
        .insert(
            0,
            ActionButton {
                slot: 0,
                action: SHOOT,
                kind: ACTION_KIND_SPELL,
            },
        );
    world
        .resource_mut::<crate::windows::action::PlayerActions>()
        .spells = [SHOOT, NOVA].into();
    world.resource_mut::<crate::spell::AutoRepeatActive>().0 = Some(SHOOT);
}

/// With `stopAutoAttackOnTargetChange` on, `TargetUnit`'s setter cancels auto-repeat after its
/// `PLAYER_TARGET_CHANGED` (`0x524f54`, then `0x524f76`): a listener reads the repeat still on and
/// its packet goes out ahead of the cancel's, whose `STOP_AUTOREPEAT_SPELL` fires before the call
/// returns.
#[test]
fn target_unit_cancels_the_repeat_after_its_target_changed_listeners() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    shoot_repeating(&mut rig);
    rig.app
        .world_mut()
        .insert_resource(crate::target::StopAttackOnTargetChange(true));
    rig.lua(TICK_DO);
    rig.lua(
        r#"SEEN = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("PLAYER_TARGET_CHANGED")
        f:RegisterEvent("STOP_AUTOREPEAT_SPELL")
        f:SetScript("OnEvent", function(_, e)
            SEEN[#SEEN + 1] = e .. " repeat=" .. (IsAutoRepeatAction(1) and 1 or 0)
            if e == "PLAYER_TARGET_CHANGED" then SendAddonMessage("p", "x", "WHISPER", "Bob") end
        end)
        TICK_DO = function()
            TargetUnit("party1")
            SEEN[#SEEN + 1] = "returned"
            TICK_DO = nil
        end"#,
    );
    rig.sent();
    rig.frame();
    let seen: String = rig
        .vm()
        .eval("return table.concat(SEEN, ' ')")
        .expect("the chunk ran");
    assert_eq!(
        seen,
        "PLAYER_TARGET_CHANGED repeat=1 STOP_AUTOREPEAT_SPELL repeat=0 returned"
    );
    let wire: Vec<&str> = rig
        .sent()
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::SetSelection { guid: NEW } => Some("select"),
            ClientCommand::AddonMessage { .. } => Some("addon"),
            ClientCommand::CancelAutoRepeat => Some("cancel"),
            _ => None,
        })
        .collect();
    assert_eq!(wire, ["select", "addon", "cancel"]);
}

/// In melee with `stopAutoAttackOnTargetChange` off, `TargetUnit("party1")` whose `PLAYER_TARGET_CHANGED` listener runs `listener`: the swings sent, and the selection after.
fn melee_select_with_listener(listener: &str) -> Option<(Vec<u64>, Option<u64>)> {
    let Some(mut rig) = Rig::new(&[Step::Tick]) else {
        eprintln!("skipped: this build carries no system names");
        return None;
    };
    let world = rig.app.world_mut();
    let me = world.resource::<GuidIndex>().0[&ME];
    world
        .entity_mut(me)
        .insert(crate::units::creature_anim::Engaged(OLD));
    rig.lua(TICK_DO);
    rig.lua(&format!(
        r#"local f = CreateFrame("Frame")
        f:RegisterEvent("PLAYER_TARGET_CHANGED")
        f:SetScript("OnEvent", function()
            if DONE then return end
            DONE = true
            {listener}
        end)
        TICK_DO = function() TargetUnit("party1") end"#
    ));
    rig.sent();
    rig.frame();
    let swings = rig
        .sent()
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::AttackSwing { guid } => Some(guid),
            _ => None,
        })
        .collect();
    Some((swings, rig.selected()))
}

/// The setter's rest swings at the selection it finds after its listeners (`0x524f91`): a listener's re-select ends the swing on its target, none follows at the one the call selected.
#[test]
fn a_target_changed_listeners_reselect_keeps_the_swing_on_its_target() {
    let Some((swings, selected)) = melee_select_with_listener("TargetLastTarget()") else {
        return;
    };
    assert_eq!(selected, Some(OLD));
    // Both setters swing at `OLD`, as in 12340: the clear's stop leaves the swing bit set (`[+0xa2c]`).
    assert!(!swings.is_empty(), "the swing moved");
    assert!(
        swings.iter().all(|&g| g == OLD),
        "no swing at party1: {swings:x?}"
    );
}

/// A listener's `ClearTarget()` leaves the setter's combat enter no object at the selection (`0x6e4982`): no swing.
#[test]
fn a_target_changed_listeners_clear_leaves_no_swing() {
    let Some((swings, selected)) = melee_select_with_listener("ClearTarget()") else {
        return;
    };
    assert_eq!(selected, None);
    assert_eq!(swings, Vec::<u64>::new());
}

/// The not-ready refusal over a wand repeat cancels it (`0x8082cc`, `0x8082d3`) before its line (`0x808200`): a `UI_ERROR_MESSAGE` listener reads the repeat over, ahead of the code after the call.
#[test]
fn a_ui_error_listener_mid_press_reads_the_state_at_its_step() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    shoot_repeating(&mut rig);
    rig.lua(TICK_DO);
    rig.lua(
        r#"SEEN = {} ERR_SPELL_COOLDOWN = "Spell is not ready yet."
        local f = CreateFrame("Frame")
        f:RegisterEvent("UI_ERROR_MESSAGE")
        f:SetScript("OnEvent", function()
            SEEN[#SEEN + 1] = "line repeat=" .. (IsAutoRepeatAction(1) and 1 or 0)
        end)
        TICK_DO = function()
            SEEN[#SEEN + 1] = "before repeat=" .. (IsAutoRepeatAction(1) and 1 or 0)
            UseAction(2)
            SEEN[#SEEN + 1] = "after"
            TICK_DO = nil
        end"#,
    );
    rig.frame();
    let seen: String = rig
        .vm()
        .eval("return table.concat(SEEN, ' ')")
        .expect("the chunk ran");
    assert_eq!(seen, "before repeat=1 line repeat=0 after");
    let cancels: Vec<(u32, u8)> = rig
        .sent()
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::CancelCast { spell_id, count } => Some((spell_id, count)),
            _ => None,
        })
        .collect();
    assert_eq!(
        cancels,
        [(SHOOT, 0)],
        "the refusal's cancel, count 0 (`0x8082ad`)"
    );
}

/// Bear Form's spell, holding form 5 on us with its aura up and cancelable.
const BEAR: u32 = 5487;

/// Us in Bear Form (form 5, its aura up and cancelable), Bear on the first action slot, and an `UPDATE_SHAPESHIFT_FORM` listener that selects `party1` once.
fn in_bear_form(rig: &mut Rig) {
    const FORM: u32 = 5;
    let world = rig.app.world_mut();
    let me = world.resource::<GuidIndex>().0[&ME];
    world.entity_mut(me).insert((
        ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8),
            (benilla_protocol::field::FIELD_UNIT_BYTES_2, FORM << 24),
        ])),
        crate::units::unit_auras::UnitAuras::of(
            ME,
            &[(
                0,
                BEAR,
                benilla_protocol::messages::AURA_UPDATE_FLAG_CANCELABLE | 1,
            )],
        ),
    ));
    let mut spells = world.resource_mut::<crate::windows::action::Spells>();
    let bear = SpellDisplay {
        name: "Bear Form".into(),
        active_icon_id: 7,
        shapeshift_form: Some(FORM),
        effects: [6, 0, 0],
        effect_apply_aura: [36, 0, 0],
        effect_misc_value: [5, 0, 0],
        ..Default::default()
    };
    spells.catalog = SpellCatalog::from_displays(HashMap::from([(BEAR, bear)]));
    spells
        .forms
        .insert(FORM, benilla_formats::ShapeshiftForm::default());
    world
        .resource_mut::<crate::windows::action::ActionSlots>()
        .buttons
        .insert(
            0,
            ActionButton {
                slot: 0,
                action: BEAR,
                kind: ACTION_KIND_SPELL,
            },
        );
    world
        .resource_mut::<crate::windows::action::PlayerActions>()
        .spells = [BEAR].into();
    world.insert_resource(crate::windows::spellbook::SpellBook::of(SpellBookState {
        tabs: vec![SpellTabView {
            name: "General".into(),
            texture: None,
            offset: 0,
            num_spells: 1,
        }],
        slots: vec![SpellSlotView {
            spell_id: BEAR,
            name: "Bear Form".into(),
            ..Default::default()
        }],
        ..Default::default()
    }));
    rig.lua(
        r#"local f = CreateFrame("Frame")
        f:RegisterEvent("UPDATE_SHAPESHIFT_FORM")
        f:SetScript("OnEvent", function()
            if AT_DROP then return end
            AT_DROP = 1
            TargetUnit("party1")
        end)"#,
    );
}

/// The selects, our Bear cancels and gameobject uses sent since, in order.
fn form_leave_wire(rig: &Rig) -> Vec<&'static str> {
    rig.sent()
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::SetSelection { guid: NEW } => Some("select"),
            ClientCommand::CancelAura { spell_id: BEAR } => Some("cancel"),
            ClientCommand::GameObjUse { .. } => Some("use"),
            _ => None,
        })
        .collect()
}

/// The form watch's sound (`0x6da377`) comes ahead of its usable update (`0x6da384`).
#[test]
fn a_left_druid_forms_sound_comes_ahead_of_the_usable_update() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    in_bear_form(&mut rig);
    // The kind a create gives our store, which the field watches ask.
    let world = rig.app.world_mut();
    let me = world.resource::<GuidIndex>().0[&ME];
    let mut store = world.get_mut::<ObjectStore>(me).expect("our store");
    store.0 =
        std::mem::take(&mut store.0).into_created(benilla_protocol::messages::ObjectType::Player);
    rig.lua(
        r#"local f = CreateFrame("Frame")
        f:RegisterEvent("ACTIONBAR_UPDATE_USABLE")
        f:SetScript("OnEvent", function() PlaySound("USABLE") end)"#,
    );
    crate::sound::ui::played::take();
    let fields = benilla_protocol::ObjectFields::from_pairs(&[(
        benilla_protocol::field::FIELD_UNIT_BYTES_2,
        0,
    )]);
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![benilla_protocol::SessionEvent::ObjectValues { guid: ME, fields }],
    );
    let played = crate::sound::ui::played::take();
    assert_eq!(
        played[..2],
        ["FormLeft(5)", "KitName(\"USABLE\")"],
        "{played:?}"
    );
}

/// `CancelShapeshiftForm` (`0x726ce0` -> `0x802f80`): the drop's listeners run before `CMSG_CANCEL_AURA` (`0x80324d` before `0x803458`), so a select a listener makes goes out first.
#[test]
fn a_form_cancels_drop_listener_sends_before_the_cancel() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    in_bear_form(&mut rig);
    rig.lua(TICK_DO);
    rig.lua(r#"TICK_DO = function() CancelShapeshiftForm() TICK_DO = nil end"#);
    rig.frame();
    assert_eq!(form_leave_wire(&rig), ["select", "cancel"]);
}

/// The spellbook's press of the active form cancels it (`0x802f80`): the drop's listeners run before the cancel's send (`0x80324d` before `0x803458`).
#[test]
fn a_book_forms_drop_listener_sends_before_the_cancel() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    in_bear_form(&mut rig);
    rig.lua(TICK_DO);
    rig.lua(r#"TICK_DO = function() CastSpellByName("Bear Form") TICK_DO = nil end"#);
    rig.frame();
    assert_eq!(form_leave_wire(&rig), ["select", "cancel"]);
}

/// While our early form cancel stands (`[unit+0x9f4]`), the form's own aura no longer reads active (`0x802e16`, `0x802e22`): the action slot's icon leaves the active one (`0x5a995c`, `0x5a9968`) inside the cancelling chunk, and a press of the slot casts the form instead of cancelling again (`0x80dae0`).
#[test]
fn a_cancelled_form_reads_not_active_before_the_server_answers() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    in_bear_form(&mut rig);
    {
        let mut spells = rig
            .app
            .world_mut()
            .resource_mut::<crate::windows::action::Spells>();
        let bear = SpellDisplay {
            name: "Bear Form".into(),
            icon: Some("BearIcon".into()),
            active_icon_id: 7,
            active_icon: Some("BearActiveIcon".into()),
            shapeshift_form: Some(5),
            effects: [6, 0, 0],
            effect_apply_aura: [36, 0, 0],
            effect_misc_value: [5, 0, 0],
            ..Default::default()
        };
        spells.catalog = SpellCatalog::from_displays(HashMap::from([(BEAR, bear)]));
    }
    rig.lua(TICK_DO);
    rig.lua(
        r#"TICK_DO = function()
            BEFORE = GetActionTexture(1)
            CancelShapeshiftForm()
            AFTER = GetActionTexture(1)
            UseAction(1)
            TICK_DO = nil
        end"#,
    );
    rig.frame();
    let read: (String, String) = rig
        .vm()
        .eval("return BEFORE, AFTER")
        .expect("the chunk ran");
    assert_eq!(read, ("BearActiveIcon".to_string(), "BearIcon".to_string()));
    let wire: Vec<&str> = rig
        .sent()
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::CancelAura { spell_id: BEAR } => Some("cancel"),
            ClientCommand::CastSpell { spell_id: BEAR, .. } => Some("cast"),
            _ => None,
        })
        .collect();
    assert_eq!(wire, ["cancel", "cast"]);
}

/// A macro of `icon` bound to Bear Form, on the first action slot with us in the form: the action's
/// texture and `GetMacroInfo`'s, with the form's aura up and then gone. `bear` is the form's record,
/// none for a spell outside the catalog.
fn bear_macro_icons(
    rig: &mut Rig,
    icon: &str,
    bear: Option<SpellDisplay>,
) -> [(String, String); 2] {
    in_bear_form(rig);
    let world = rig.app.world_mut();
    world
        .resource_mut::<crate::windows::action::Spells>()
        .catalog = SpellCatalog::from_displays(bear.into_iter().map(|d| (BEAR, d)).collect());
    rig.lua(TICK_DO);
    rig.lua(&format!(
        r#"TICK_DO = function()
            MACRO_INDEX = CreateMacro("bear", "Interface\\Icons\\{icon}", "")
            TICK_DO = nil
        end"#
    ));
    rig.frame();
    let index: u32 = rig.vm().eval("return MACRO_INDEX").expect("an index");
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::macros::MacroBoundSpells>()
        .0
        .insert(
            index,
            benilla_ui::frames::macros::run::BoundSpell::Spell(BEAR),
        );
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::action::ActionSlots>()
        .buttons
        .insert(
            0,
            ActionButton {
                slot: 0,
                action: index,
                kind: ACTION_KIND_MACRO,
            },
        );
    [true, false].map(|up| {
        if !up {
            let world = rig.app.world_mut();
            let me = world.resource::<GuidIndex>().0[&ME];
            world
                .entity_mut(me)
                .insert(crate::units::unit_auras::UnitAuras::of(ME, &[]));
        }
        rig.lua(
            r#"TICK_DO = function()
                ACTION = GetActionTexture(1)
                INFO = select(2, GetMacroInfo(MACRO_INDEX))
                TICK_DO = nil
            end"#,
        );
        rig.frame();
        rig.vm().eval("return ACTION, INFO").expect("the chunk ran")
    })
}

/// Bear Form with its own icon and `ActiveIconID` 7, the rows' textures as given.
fn bear_with_icons(icon: Option<&str>, active_icon: Option<&str>) -> SpellDisplay {
    SpellDisplay {
        name: "Bear Form".into(),
        icon: icon.map(str::to_string),
        active_icon_id: 7,
        active_icon: active_icon.map(str::to_string),
        shapeshift_form: Some(5),
        effects: [6, 0, 0],
        effect_apply_aura: [36, 0, 0],
        effect_misc_value: [5, 0, 0],
        ..Default::default()
    }
}

fn both(texture: &str) -> (String, String) {
    (texture.to_string(), texture.to_string())
}

const QUESTION_MARK: &str = "Interface\\Icons\\INV_Misc_QuestionMark";

/// A question-mark macro whose active spell's `ActiveIconID` has no row keeps the question mark
/// (`0x566c66` -> `0x566c93`), not the spell's own icon, which it draws while not active.
#[test]
fn a_macros_active_icon_with_no_row_draws_the_question_mark() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    let bear = Some(bear_with_icons(Some("BearIcon"), None));
    assert_eq!(
        bear_macro_icons(&mut rig, "INV_Misc_QuestionMark", bear),
        [both(QUESTION_MARK), both("BearIcon")]
    );
}

/// A question-mark macro draws its spell's `ActiveIconID` row while active (`0x566c8b`), else the
/// spell's own (`0x566c53`), and the question mark where that one has no row.
#[test]
fn a_macro_draws_its_spells_icons_by_the_aura() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    let bear = Some(bear_with_icons(Some("BearIcon"), Some("BearActiveIcon")));
    assert_eq!(
        bear_macro_icons(&mut rig, "INV_Misc_QuestionMark", bear),
        [both("BearActiveIcon"), both("BearIcon")]
    );
    let mut rig = rig_or_skip!(&[Step::Tick]);
    let bear = Some(bear_with_icons(None, Some("BearActiveIcon")));
    assert_eq!(
        bear_macro_icons(&mut rig, "INV_Misc_QuestionMark", bear),
        [both("BearActiveIcon"), both(QUESTION_MARK)]
    );
    let mut rig = rig_or_skip!(&[Step::Tick]);
    assert_eq!(
        bear_macro_icons(&mut rig, "INV_Misc_QuestionMark", None),
        [both(QUESTION_MARK), both(QUESTION_MARK)],
        "no record (`0x566bcf`)"
    );
}

/// A macro with an icon of its own never walks its spell's (`0x566b1a` -> `0x566ca4`).
#[test]
fn a_macros_own_icon_stands_while_its_spell_is_active() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    let bear = Some(bear_with_icons(Some("BearIcon"), Some("BearActiveIcon")));
    let own = "Interface\\Icons\\Ability_Ambush";
    assert_eq!(
        bear_macro_icons(&mut rig, "Ability_Ambush", bear),
        [both(own), both(own)]
    );
}

/// A macro bound to a pet's spell asks the pet's auras for its `ActiveIconID`, not ours
/// (`0x566be5` -> `0x566bf5`).
#[test]
fn a_macro_on_a_pets_spell_draws_its_active_icon_by_the_pets_aura() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    let bear = Some(bear_with_icons(Some("BearIcon"), Some("BearActiveIcon")));
    bear_macro_icons(&mut rig, "INV_Misc_QuestionMark", bear);
    let world = rig.app.world_mut();
    for bound in world
        .resource_mut::<crate::windows::macros::MacroBoundSpells>()
        .0
        .values_mut()
    {
        *bound = benilla_ui::frames::macros::run::BoundSpell::PetSpell(BEAR);
    }
    let me = world.resource::<GuidIndex>().0[&ME];
    let pet = world.spawn_empty().id();
    world.resource_mut::<GuidIndex>().0.insert(PET, pet);
    let flags = benilla_protocol::messages::AURA_UPDATE_FLAG_CANCELABLE | 1;
    for (on_us, on_pet, texture) in [
        (true, false, "BearIcon"),
        (false, true, "BearActiveIcon"),
        (false, false, "BearIcon"),
    ] {
        for (guid, unit, up) in [(ME, me, on_us), (PET, pet, on_pet)] {
            let auras: &[_] = if up { &[(0, BEAR, flags)] } else { &[] };
            let world = rig.app.world_mut();
            world
                .entity_mut(unit)
                .insert(crate::units::unit_auras::UnitAuras::of(guid, auras));
        }
        rig.lua("TICK_DO = function() ACTION = GetActionTexture(1) TICK_DO = nil end");
        rig.frame();
        let drawn: String = rig.vm().eval("return ACTION").expect("the chunk ran");
        assert_eq!(drawn, texture, "on us {on_us}, on the pet {on_pet}");
    }
}

/// `CancelUnitBuff` on our form's aura (`0x804306` -> `0x802f80`): the cancel inside the call sends after the drop's listeners (`0x80324d` before `0x803458`).
#[test]
fn a_buff_cancels_drop_listener_sends_before_the_cancel() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    in_bear_form(&mut rig);
    rig.vm()
        .set_player_auras(vec![benilla_ui::script::AuraState {
            spell_id: BEAR,
            name: Some("Bear Form".into()),
            count: 1,
            helpful: true,
            cancelable: true,
            ..Default::default()
        }]);
    rig.lua(TICK_DO);
    rig.lua(r#"TICK_DO = function() CancelUnitBuff("player", 1) TICK_DO = nil end"#);
    rig.frame();
    assert_eq!(form_leave_wire(&rig), ["select", "cancel"]);
}

/// The world click's and the meeting stone's use leave the form first: each aura cancel's drop and its listeners, its send, then the use (`0x80324d`, `0x803458`, then `CMSG_GAMEOBJ_USE`).
#[test]
fn a_form_leave_then_use_sends_after_the_drops_listeners() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    in_bear_form(&mut rig);
    let world = rig.app.world_mut();
    crate::windows::shapeshift::cancel_aura_step(world, BEAR);
    crate::windows::shapeshift::send_after_raises(world, ClientCommand::GameObjUse { guid: 0xf1 });
    assert!(
        rig.sent().is_empty(),
        "nothing goes out before the listeners"
    );
    crate::ui_host::script::live::fire_handler_events(rig.app.world_mut());
    assert_eq!(form_leave_wire(&rig), ["select", "cancel", "use"]);
}

/// The selects, our Bear cancels, item uses and vendor lists sent since, in order.
fn form_leave_press_wire(rig: &Rig) -> Vec<&'static str> {
    rig.sent()
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::SetSelection { guid: NEW } => Some("select"),
            ClientCommand::CancelAura { spell_id: BEAR } => Some("cancel"),
            ClientCommand::UseItem { .. } => Some("use"),
            ClientCommand::ListInventory { .. } => Some("list"),
            _ => None,
        })
        .collect()
}

/// The item use leaves the form (`0x709338` -> `0x726ce0` -> `0x802f80`) before its cast (`0x70933d`): the drop's listener sends ahead of the cancel (`0x80324d` before `0x803458`) and of `CMSG_USE_ITEM`.
#[test]
fn an_item_uses_form_drop_listener_sends_before_the_cancel_and_the_use() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.water_in_the_backpack();
    in_bear_form(&mut rig);
    let world = rig.app.world_mut();
    let me = world.resource::<GuidIndex>().0[&ME];
    world
        .entity_mut(me)
        .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8),
            (benilla_protocol::field::FIELD_UNIT_BYTES_2, 5 << 24),
            (
                benilla_protocol::field::FIELD_PLAYER_PACK_SLOT_1,
                WATER_GUID as u32,
            ),
            (
                benilla_protocol::field::FIELD_PLAYER_PACK_SLOT_1 + 1,
                (WATER_GUID >> 32) as u32,
            ),
        ])));
    let mut spells = world.resource_mut::<crate::windows::action::Spells>();
    let bear = SpellDisplay {
        name: "Bear Form".into(),
        shapeshift_form: Some(5),
        effects: [6, 0, 0],
        effect_apply_aura: [36, 0, 0],
        effect_misc_value: [5, 0, 0],
        ..Default::default()
    };
    let drink = SpellDisplay {
        name: "Drink".into(),
        ..Default::default()
    };
    spells.catalog = SpellCatalog::from_displays(HashMap::from([(BEAR, bear), (DRINK, drink)]));
    rig.lua(TICK_DO);
    rig.lua(r#"TICK_DO = function() UseContainerItem(0, 1) TICK_DO = nil end"#);
    rig.frame();
    assert_eq!(form_leave_press_wire(&rig), ["select", "cancel", "use"]);
}

/// The NPC-service ladder leaves the form (`0x6ddc01` -> `0x726ce0` -> `0x802f80`) before the service (`0x6ddc06`): the drop's listener sends ahead of the cancel (`0x80324d` before `0x803458`) and of the vendor's list.
#[test]
fn an_npc_talks_form_drop_listener_sends_before_the_cancel_and_the_service() {
    const VENDOR: u64 = 0xF130_0000_0000_0077;
    let mut rig = rig_or_skip!(&[Step::Tick]);
    in_bear_form(&mut rig);
    let world = rig.app.world_mut();
    let vendor = world
        .spawn((
            Guid(VENDOR),
            Transform::from_xyz(1.0, 0.0, 0.0),
            GlobalTransform::from_translation(Vec3::new(1.0, 0.0, 0.0)),
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_NPC_FLAGS, 0x80),
            ])),
            benilla_session::net::NetEntity {
                kind: benilla_protocol::EntityKind::Unit,
                display_id: None,
                scale: 1.0,
            },
        ))
        .id();
    world.resource_mut::<GuidIndex>().0.insert(VENDOR, vendor);
    world.init_resource::<crate::player::Player>();
    crate::target::click::interact_in_call(world, vendor);
    assert_eq!(form_leave_press_wire(&rig), ["select", "cancel", "list"]);
}

/// A lootable item's lock edge (`0x6dcded` -> `0x706feb`) raises as `UseContainerItem` returns:
/// its listener's `TargetUnit` applies inside it.
#[test]
fn a_select_from_an_item_lock_listener_applies_inside_it() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.water_in_the_backpack();
    rig.retemplate(|t| t.flags |= benilla_protocol::messages::ITEM_FLAG_LOOTABLE);
    let (seen, selected) =
        listener_selects(&mut rig, "ITEM_LOCK_CHANGED", "UseContainerItem(0, 1)");
    assert_eq!(seen, Some(format!("0x{NEW:016X}")));
    assert_eq!(selected, Some(NEW));
}

/// `call` in an `OnUpdate`, with an `ITEM_LOCKED` listener that casts Bolt: the sends since, as
/// `"cast"`, `"equip"` or `"open"`, the others left out.
fn sends_around_the_lock(rig: &mut Rig, call: &str) -> Vec<&'static str> {
    rig.lua(TICK_DO);
    rig.lua(&format!(
        r#"local f = CreateFrame("Frame")
        f:RegisterEvent("ITEM_LOCKED")
        f:SetScript("OnEvent", function() UseAction(1) end)
        TICK_DO = function() {call} end"#
    ));
    rig.frame();
    rig.sent()
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::CastSpell { .. } => Some("cast"),
            ClientCommand::AutoEquipItemSlot { .. } => Some("equip"),
            ClientCommand::OpenItem { .. } => Some("open"),
            _ => None,
        })
        .collect()
}

/// The slotted equip locks and signals before it sends (`0x6e0136` before `0x6e016e`): a send the
/// lock's listener makes reaches the wire ahead of `CMSG_AUTOEQUIP_ITEM_SLOT`.
#[test]
fn a_slotted_equips_lock_listener_sends_before_the_equip() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.water_in_the_backpack();
    // `EquipItemByName` does nothing without the player (`0x51cdb0`).
    rig.vm().set_unit_guids(&benilla_ui::script::UnitGuids {
        player: ME,
        ..Default::default()
    });
    let sends = sends_around_the_lock(&mut rig, "EquipItemByName(159, 16)");
    assert_eq!(sends, ["cast", "equip"]);
}

/// The item open locks and signals before it sends (`0x6dcded` before `0x6dce3b`): a send the
/// lock's listener makes reaches the wire ahead of `CMSG_OPEN_ITEM`.
#[test]
fn an_item_opens_lock_listener_sends_before_the_open() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.water_in_the_backpack();
    rig.retemplate(|t| t.flags |= benilla_protocol::messages::ITEM_FLAG_LOOTABLE);
    let sends = sends_around_the_lock(&mut rig, "UseContainerItem(0, 1)");
    assert_eq!(sends, ["cast", "open"]);
}

/// The bind dialog's accept re-runs the slotted equip (`0x6e01a0`), which locks and signals before
/// it sends (`0x6e0136` before `0x6e016e`): the lock's listener's send goes out first.
#[test]
fn an_accepted_slotted_equips_lock_listener_sends_before_the_equip() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.water_in_the_backpack();
    let index = rig
        .app
        .world_mut()
        .resource_mut::<crate::windows::bind_confirm::PendingEquips>()
        .add(crate::windows::bind_confirm::PendingEquip::Slot {
            bag: 0,
            slot: 1,
            dst: 15,
        });
    rig.lua(&format!(
        r#"local f = CreateFrame("Frame")
        f:RegisterEvent("ITEM_LOCKED")
        f:SetScript("OnEvent", function() UseAction(1) end)
        EquipPendingItem({index})"#
    ));
    let sends: Vec<&str> = rig
        .sent()
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::CastSpell { .. } => Some("cast"),
            ClientCommand::AutoEquipItemSlot { .. } => Some("equip"),
            _ => None,
        })
        .collect();
    assert_eq!(sends, ["cast", "equip"]);
}

/// A macro's lines each apply their call as the line runs (`0x564e5d`), so a line after `/target`
/// reads the new target.
#[test]
fn a_macro_lines_cast_reads_back_in_the_next_line() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.lua(TICK_DO);
    rig.lua(
        r#"local f = CreateFrame("Frame")
        f:RegisterEvent("EXECUTE_CHAT_LINE")
        f:SetScript("OnEvent", function(self, event, arg1) RunScript(arg1) end)
        MACRO_INDEX = CreateMacro("probe", 1,
            'TargetUnit("party1")\nREAD = UnitGUID("target")\nUseAction(1)\nCD = GetActionCooldown(1)')"#,
    );
    let index: u32 = rig.vm().eval("return MACRO_INDEX").expect("an index");
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::action::ActionSlots>()
        .buttons
        .insert(
            2,
            ActionButton {
                slot: 2,
                action: index,
                kind: ACTION_KIND_MACRO,
            },
        );
    rig.lua("TICK_DO = function() UseAction(3) end");
    rig.frame();
    let read: String = rig.vm().eval("return READ").expect("a guid");
    assert_eq!(
        read,
        format!("0x{NEW:016X}"),
        "the line after /target reads it"
    );
    let cd: f64 = rig.vm().eval("return CD").expect("a start");
    assert!(cd > 0.0, "the line after the cast reads its GCD: {cd}");
    assert_eq!(rig.casts(), [(BOLT, Some(NEW))]);
}

/// The self-pressing macro below run once, on a thread with `stack` bytes of stack: the depth it
/// reached, the depth one frame later, and the error the error handler saw.
fn self_pressing_macro(stack: usize) -> Option<(u32, u32, String)> {
    std::thread::Builder::new()
        .stack_size(stack)
        .spawn(|| {
            let mut rig = Rig::new(&[Step::Tick])?;
            rig.lua(TICK_DO);
            rig.lua(
                r#"local f = CreateFrame("Frame")
                f:RegisterEvent("EXECUTE_CHAT_LINE")
                f:SetScript("OnEvent", function(self, event, arg1) assert(loadstring(arg1))() end)
                seterrorhandler(function(msg) ERR = ERR or tostring(msg) end)
                DEPTH = 0
                MACRO_INDEX = CreateMacro("probe", 1, 'DEPTH = DEPTH + 1\nUseAction(3)')"#,
            );
            let index: u32 = rig.vm().eval("return MACRO_INDEX").expect("an index");
            rig.app
                .world_mut()
                .resource_mut::<crate::windows::action::ActionSlots>()
                .buttons
                .insert(
                    2,
                    ActionButton {
                        slot: 2,
                        action: index,
                        kind: ACTION_KIND_MACRO,
                    },
                );
            rig.lua("TICK_DO = function() UseAction(3) end");
            rig.frame();
            let depth: u32 = rig.vm().eval("return DEPTH").expect("a depth");
            rig.frame();
            let again: u32 = rig.vm().eval("return DEPTH").expect("a depth");
            let err: String = rig.vm().eval("return ERR or ''").expect("an error");
            Some((depth, again, err))
        })
        .expect("a thread")
        .join()
        .expect("no panic")
}

/// A macro that presses itself recurses as 12340's runner does, which keeps no depth of its own
/// (`0x564db0` saves and restores the running macro, nothing more): Lua's C-call limit ends it
/// with its stack error inside the call, on a stack the size of the client's main thread, and the
/// frame goes on. The handler compiles each line itself, so the recursion stays secure: a
/// `RunScript` line runs under the macro taint, whose nested run is refused (kind 3).
#[test]
fn a_self_pressing_macro_ends_in_the_lua_stack_error() {
    let Some((depth, again, err)) = self_pressing_macro(crate::MAIN_THREAD_STACK) else {
        eprintln!("skipped: this build carries no system names");
        return;
    };
    // Lua 5.1 counts C calls in `nCcalls` (`0x856760`); hitting `LUAI_MAXCCALLS` raises either
    // `"C stack overflow"` on a call or `"chunk has too many syntax levels"` inside the parser.
    assert!(
        err.ends_with("C stack overflow") || err.ends_with("chunk has too many syntax levels"),
        "Lua's C-call limit: {err:?}"
    );
    assert!(depth > 8, "past the old cap: {depth}");
    assert_eq!(again, depth, "nothing waits for the next frame");
}

/// The binary links the main thread's stack the self-pressing macro above runs on.
#[test]
fn the_binary_links_the_main_thread_stack() {
    let build = include_str!("../../../../benilla/build.rs");
    let linked = build
        .lines()
        .find_map(|l| l.strip_prefix("const MAIN_THREAD_STACK: usize = "))
        .and_then(|v| {
            v.trim_end_matches(';')
                .replace('_', "")
                .parse::<usize>()
                .ok()
        });
    assert_eq!(linked, Some(crate::MAIN_THREAD_STACK));
}

/// `PetAttack` then `IsPetAttackActive` in one `OnUpdate`: the order raises the attacking global
/// inside the call (`0x5d4509`).
#[test]
fn pet_attack_then_is_pet_attack_active_in_one_chunk() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.lua(TICK_DO);
    rig.lua("TICK_DO = function() PetAttack() READ = IsPetAttackActive() end");
    rig.frame();
    let read: bool = rig.vm().eval("return READ == true").expect("a flag");
    assert!(read, "the attacking global is up before the verb returns");
}

/// `CastPetAction` then `GetPetActionCooldown` in one `OnUpdate`: the pet's cooldown starts and is
/// flushed inside the press (`0x5d4427` → `0x805d70`, `0x805eda`).
#[test]
fn cast_pet_action_then_get_pet_action_cooldown_in_one_chunk() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.lua(TICK_DO);
    rig.lua("TICK_DO = function() CastPetAction(1) READ = GetPetActionCooldown(1) end");
    rig.frame();
    let start: f64 = rig.vm().eval("return READ").expect("a start");
    assert!(start > 0.0, "the pet's GCD reads in the same call: {start}");
}

/// `SMSG_SPELL_FAILURE` for our sent cast: the end's listeners read the cast still pending, and the finish releases it after them (`0x809db3` -> `0x7fecc0`, then `0x809dc1` -> `0x8054f0`, `0x8055a2`).
#[test]
fn a_spell_failures_end_listener_reads_the_cast_still_pending() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.lua(TICK_DO);
    rig.lua(
        r#"SEEN = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("UNIT_SPELLCAST_FAILED")
        f:SetScript("OnEvent", function(_, e, unit)
            SEEN[#SEEN + 1] = e .. " " .. unit .. " current=" .. (IsCurrentAction(1) and 1 or 0)
        end)
        TICK_DO = function() UseAction(1) TICK_DO = nil end"#,
    );
    rig.frame();
    let count = rig
        .sent()
        .into_iter()
        .find_map(|c| match c {
            ClientCommand::CastSpell {
                spell_id: BOLT,
                count,
                ..
            } => Some(count),
            _ => None,
        })
        .expect("the press sent the cast");
    let before: String = crate::ui_host::script::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval("return tostring(IsCurrentAction(1) and 1 or 0)")
    })
    .unwrap()
    .unwrap();
    assert_eq!(before, "1", "the sent cast is pending");
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![benilla_protocol::SessionEvent::SpellFailed {
            other: false,
            caster: ME,
            cast_count: count,
            spell_id: BOLT,
            reason: 0x28,
            wire_reason: 0x28,
        }],
    );
    let seen: String = crate::ui_host::script::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval("return table.concat(SEEN, ',') .. ' after=' .. (IsCurrentAction(1) and 1 or 0)")
    })
    .unwrap()
    .unwrap();
    assert_eq!(seen, "UNIT_SPELLCAST_FAILED player current=1 after=0");
}

/// Bolt chained to Nova (column 38), Nova ready, Bolt sent from action slot 1; returns the cast's count.
fn chained_bolt_rig(rig: &mut Rig) -> u8 {
    {
        let world = rig.app.world_mut();
        let mut spells = world.resource_mut::<crate::windows::action::Spells>();
        spells.catalog = SpellCatalog::from_displays(HashMap::from([
            (
                BOLT,
                SpellDisplay {
                    name: "Bolt".into(),
                    implicit_target_a1: 6,
                    start_recovery_category: 133,
                    start_recovery_ms: 1500,
                    modal_next_spell: NOVA,
                    ..Default::default()
                },
            ),
            (
                NOVA,
                SpellDisplay {
                    name: "Nova".into(),
                    ..Default::default()
                },
            ),
        ]));
        world.resource_mut::<crate::spell::Cooldowns>().wipe();
    }
    rig.lua(TICK_DO);
    rig.lua(
        r#"SEEN = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("UNIT_SPELLCAST_SENT")
        f:RegisterEvent("CURRENT_SPELL_CAST_CHANGED")
        f:SetScript("OnEvent", function(_, e, unit, spell)
            if not ARMED then return end
            SEEN[#SEEN + 1] = e .. " " .. (spell or "") .. " bolt=" .. (IsCurrentAction(1) and 1 or 0)
        end)
        TICK_DO = function() UseAction(1) TICK_DO = nil end"#,
    );
    rig.frame();
    rig.lua("ARMED = true");
    rig.sent()
        .into_iter()
        .find_map(|c| match c {
            ClientCommand::CastSpell {
                spell_id: BOLT,
                count,
                ..
            } => Some(count),
            _ => None,
        })
        .expect("the press sent the cast")
}

/// The finish's order on our `SMSG_SPELL_GO` (`0x80fe9d` -> `0x8054f0`): the chained cast's `UNIT_SPELLCAST_SENT` listener reads the record still held (`0x80559a`), the selection update's after the release (`0x8055a2`, `0x8055b5`).
#[test]
fn a_go_chains_before_it_releases_then_updates_the_selection() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    let count = chained_bolt_rig(&mut rig);
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![benilla_protocol::SessionEvent::SpellGo {
            caster: ME,
            cast_count: count,
            spell_id: BOLT,
            cast_flags: 0,
            server_time: 0,
            hits: vec![],
            misses: vec![],
            reflects: vec![],
            target: None,
            go_target: None,
            target_mask: 0,
            src: None,
            dest: None,
            power: None,
            ammo: None,
            item_caster: None,
            trajectory: None,
            dest_counter: 0,
            points: vec![],
        }],
    );
    let seen: String = crate::ui_host::script::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval("return table.concat(SEEN, ',')")
    })
    .unwrap()
    .unwrap();
    assert_eq!(
        seen,
        "UNIT_SPELLCAST_SENT Nova bolt=1,CURRENT_SPELL_CAST_CHANGED  bolt=1,CURRENT_SPELL_CAST_CHANGED  bolt=0"
    );
    assert!(
        rig.sent()
            .iter()
            .any(|c| matches!(c, ClientCommand::CastSpell { spell_id: NOVA, .. })),
        "the chain went out"
    );
}

/// The same finish on `SMSG_CAST_FAILED` (`0x808b7f` -> `0x8054f0`): chain, release, then the selection update.
#[test]
fn a_cast_failure_chains_before_it_releases_then_updates_the_selection() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    let count = chained_bolt_rig(&mut rig);
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![benilla_protocol::SessionEvent::CastResult {
            cast_count: count,
            spell_id: BOLT,
            success: false,
            reason: Some(0x28),
            arg: None,
            arg2: None,
            wire_reason: Some(0x28),
        }],
    );
    let seen: String = crate::ui_host::script::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval("return table.concat(SEEN, ',')")
    })
    .unwrap()
    .unwrap();
    assert_eq!(
        seen,
        "UNIT_SPELLCAST_SENT Nova bolt=1,CURRENT_SPELL_CAST_CHANGED  bolt=1,CURRENT_SPELL_CAST_CHANGED  bolt=0"
    );
}

/// `SMSG_CAST_FAILED` for our sent cast: the line's listener reads the cast still pending; the finish releases it after the line and the end (`0x808b00`, `0x808b75`, then `0x808b7f` -> `0x8054f0`, `0x8055a2`).
#[test]
fn a_cast_failures_line_listener_reads_the_cast_still_pending() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.lua(TICK_DO);
    rig.lua(
        r#"SEEN = {} ERR_ITEM_COOLDOWN = "Item is not ready yet."
        local f = CreateFrame("Frame")
        f:RegisterEvent("UI_ERROR_MESSAGE")
        f:SetScript("OnEvent", function(_, e)
            SEEN[#SEEN + 1] = e .. " current=" .. (IsCurrentAction(1) and 1 or 0)
        end)
        TICK_DO = function() UseAction(1) TICK_DO = nil end"#,
    );
    rig.frame();
    let count = rig
        .sent()
        .into_iter()
        .find_map(|c| match c {
            ClientCommand::CastSpell {
                spell_id: BOLT,
                count,
                ..
            } => Some(count),
            _ => None,
        })
        .expect("the press sent the cast");
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![benilla_protocol::SessionEvent::CastResult {
            cast_count: count,
            spell_id: BOLT,
            success: false,
            reason: Some(0x28),
            arg: None,
            arg2: None,
            wire_reason: Some(0x28),
        }],
    );
    let seen: String = crate::ui_host::script::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval("return table.concat(SEEN, ',') .. ' after=' .. (IsCurrentAction(1) and 1 or 0)")
    })
    .unwrap()
    .unwrap();
    assert_eq!(seen, "UI_ERROR_MESSAGE current=1 after=0");
}

// ── #1572: the bag verbs send inside their calls ────────────────────────────────────────────────

/// A plain helm, a wrapping paper, a bind-on-equip helm, a bind-on-use flask, an equipped bag and
/// a worn helm, beside the water: what the bag verbs act on.
const HELM: u32 = 3892;
const HELM_GUID: u64 = 0x4000_0000_0000_0043;
const PAPER: u32 = 5042;
const PAPER_GUID: u64 = 0x4000_0000_0000_0044;
const BOE: u32 = 871;
const BOE_GUID: u64 = 0x4000_0000_0000_0045;
const FLASK: u32 = 13510;
const FLASK_GUID: u64 = 0x4000_0000_0000_0046;
const BAG: u32 = 4496;
const BAG_GUID: u64 = 0x4000_0000_0000_0047;
const WORN: u32 = 3893;
const WORN_GUID: u64 = 0x4000_0000_0000_0048;
const PEBBLE: u32 = 4371;
const PEBBLE_GUID: u64 = 0x4000_0000_0000_0049;
/// A vendor who repairs (`UNIT_NPC_FLAG_REPAIR`).
const VENDOR: u64 = 0xF130_0000_0000_0099;

impl Rig {
    /// Five waters in backpack slot 1, the helm in 2, the paper in 3, the bind-on-equip helm in
    /// 4, the bind-on-use flask in 6, a four-slot bag in the first bag slot (live id 20) holding a
    /// pebble in its first slot, and the worn helm on the head (live id 1); slots 5 and 7 stay
    /// empty. A repairing vendor stands by, its window closed.
    fn bags(&mut self) {
        use benilla_protocol::field::{
            FIELD_CONTAINER_NUM_SLOTS, FIELD_CONTAINER_SLOT_1, FIELD_ITEM_STACK_COUNT,
            FIELD_OBJECT_ENTRY, FIELD_OBJECT_TYPE, FIELD_PLAYER_INV_SLOT_HEAD,
            FIELD_PLAYER_PACK_SLOT_1, FIELD_UNIT_FLAGS, FIELD_UNIT_HEALTH, FIELD_UNIT_MAXHEALTH,
            FIELD_UNIT_NPC_FLAGS,
        };
        use benilla_protocol::ItemInfo;
        let world = self.app.world_mut();
        let template = |name: &str| crate::items::test_template(name);
        let items: [(u64, u32, u32, bool, ItemInfo); 8] = [
            (WATER_GUID, WATER, 5, false, {
                let mut t = template("Water");
                t.stackable = 20;
                t.use_spell = Some(benilla_protocol::messages::ItemUseSpell {
                    spell_id: DRINK,
                    cooldown_ms: -1,
                    category: 59,
                    category_cooldown_ms: 1000,
                });
                t
            }),
            (
                HELM_GUID,
                HELM,
                1,
                false,
                ItemInfo {
                    inventory_type: 1,
                    class: 4,
                    ..template("Helm")
                },
            ),
            (
                PAPER_GUID,
                PAPER,
                1,
                false,
                ItemInfo {
                    flags: benilla_protocol::messages::ITEM_FLAG_WRAPPER,
                    ..template("Wrapping Paper")
                },
            ),
            (
                BOE_GUID,
                BOE,
                1,
                false,
                ItemInfo {
                    inventory_type: 1,
                    class: 4,
                    bonding: crate::windows::bind_confirm::BIND_WHEN_EQUIPPED,
                    ..template("Bound Helm")
                },
            ),
            (
                FLASK_GUID,
                FLASK,
                1,
                false,
                ItemInfo {
                    bonding: 3,
                    use_spell: Some(benilla_protocol::messages::ItemUseSpell {
                        spell_id: DRINK,
                        cooldown_ms: -1,
                        category: 0,
                        category_cooldown_ms: -1,
                    }),
                    ..template("Flask")
                },
            ),
            (
                BAG_GUID,
                BAG,
                1,
                true,
                ItemInfo {
                    inventory_type: 18,
                    class: 1,
                    ..template("Bag")
                },
            ),
            (
                WORN_GUID,
                WORN,
                1,
                false,
                ItemInfo {
                    inventory_type: 1,
                    class: 4,
                    ..template("Worn Helm")
                },
            ),
            (PEBBLE_GUID, PEBBLE, 1, false, template("Pebble")),
        ];
        // The slot check reads each item's `Item.dbc` row beside its record (`0x7082e4`, `0x7082ec`).
        if !world.contains_resource::<crate::units::entities::ItemDisplays>() {
            world.insert_resource(crate::units::entities::ItemDisplays::icons_for_tests(
                benilla_formats::ItemDisplayCatalog::from_displays(Default::default()),
            ));
        }
        let mut displays = world.resource_mut::<crate::units::entities::ItemDisplays>();
        for (_, entry, _, _, t) in &items {
            let row = benilla_formats::ItemDbcRow {
                class: t.class as u8,
                subclass: t.subclass as u8,
                inventory_type: t.inventory_type as u8,
                ..Default::default()
            };
            displays.item_dbc.insert(*entry, row);
        }
        for (guid, entry, count, container, t) in items {
            let mut pairs = vec![(FIELD_OBJECT_ENTRY, entry), (FIELD_ITEM_STACK_COUNT, count)];
            if container {
                pairs.push((FIELD_CONTAINER_NUM_SLOTS, 4));
                pairs.push((FIELD_CONTAINER_SLOT_1, PEBBLE_GUID as u32));
                pairs.push((FIELD_CONTAINER_SLOT_1 + 1, (PEBBLE_GUID >> 32) as u32));
            }
            crate::items::test_spawn_item(
                world,
                guid,
                benilla_protocol::ObjectFields::from_pairs(&pairs),
                container,
            );
            world
                .resource_mut::<crate::items::Items>()
                .insert_template(entry, Some(t));
        }
        let guid_pair = |at: u16, guid: u64| [(at, guid as u32), (at + 1, (guid >> 32) as u32)];
        let mut pairs = vec![
            (FIELD_OBJECT_TYPE, 0x19),
            (FIELD_UNIT_HEALTH, 100),
            (FIELD_UNIT_MAXHEALTH, 100),
            (FIELD_UNIT_FLAGS, 0x8),
        ];
        for (slot, guid) in [
            (0, WATER_GUID),
            (1, HELM_GUID),
            (2, PAPER_GUID),
            (3, BOE_GUID),
            (5, FLASK_GUID),
        ] {
            pairs.extend(guid_pair(FIELD_PLAYER_PACK_SLOT_1 + 2 * slot, guid));
        }
        pairs.extend(guid_pair(FIELD_PLAYER_INV_SLOT_HEAD, WORN_GUID));
        pairs.extend(guid_pair(FIELD_PLAYER_INV_SLOT_HEAD + 2 * 19, BAG_GUID));
        let me = world.resource::<GuidIndex>().0[&ME];
        world
            .entity_mut(me)
            .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(
                &pairs,
            )));
        let vendor = world
            .spawn((
                Guid(VENDOR),
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                    FIELD_UNIT_NPC_FLAGS,
                    0x1000,
                )])),
            ))
            .id();
        world.resource_mut::<GuidIndex>().0.insert(VENDOR, vendor);
        // The UI watches the worn bag (`0xc23540`).
        world
            .resource_mut::<crate::windows::items::watch::WatchedBags>()
            .0[0] = BAG_GUID;
        // `Sent()`: how many commands are on the wire, read from inside a chunk.
        let rx = self.rx.clone();
        let vm = self.app.world().non_send_resource::<UiScript>();
        let sent = vm
            .lua()
            .create_function(move |_, ()| Ok(rx.len()))
            .expect("a function");
        vm.lua().globals().set("Sent", sent).expect("the global");
    }

    /// Run `chunk` as a frame's call into Lua runs it: with the `World` lent, so each verb's call
    /// applies inside it through the real applier, which holds the `World` while it runs.
    fn lent(&mut self, chunk: &str) {
        crate::ui_host::script::safe_world::lend(self.app.world_mut(), |s| {
            s.run(chunk).expect("the chunk runs")
        })
        .expect("a VM");
    }

    /// The commands sent since the last read, compared by their debug text.
    fn sent_text(&self) -> SentText {
        SentText(format!("{:?}", self.sent()))
    }

    /// The commands sent since the last read but the name queries an item use's targeting makes
    /// for the selection.
    fn sent_but_names(&self) -> Vec<ClientCommand> {
        self.sent()
            .into_iter()
            .filter(|c| !matches!(c, ClientCommand::NameQuery { .. }))
            .collect()
    }

    /// A global the chunk set, as a string.
    fn global(&mut self, name: &str) -> String {
        self.vm()
            .eval::<String>(&format!("return tostring({name})"))
            .expect("the global")
    }
}

/// Sent commands as their debug text: `ClientCommand` has no `PartialEq`.
#[derive(Debug)]
struct SentText(String);

impl<const N: usize> PartialEq<[ClientCommand; N]> for SentText {
    fn eq(&self, other: &[ClientCommand; N]) -> bool {
        self.0 == format!("{other:?}")
    }
}

/// The rig with the bag verbs' items, or a skip line.
macro_rules! bag_rig {
    () => {{
        let mut rig = rig_or_skip!(&[Step::Tick]);
        rig.bags();
        rig
    }};
}

/// A swap is on the wire, and its slot locked, when `PickupContainerItem` returns (`0x5d82af`,
/// `0x6dfb74`): the line after it reads both.
#[test]
fn a_bag_swap_is_sent_and_locked_inside_its_call() {
    let mut rig = bag_rig!();
    rig.lent(
        "PickupContainerItem(0, 1) PickupContainerItem(0, 5) \
         N = Sent() L = select(3, GetContainerItemInfo(0, 1)) C = CursorHasItem()",
    );
    assert_eq!(
        rig.sent_text(),
        [ClientCommand::SwapInvItem {
            src_slot: 23,
            dst_slot: 27
        }]
    );
    assert_eq!(rig.global("N"), "1", "sent before the call returned");
    assert_eq!(
        rig.global("L"),
        "1",
        "the item stays locked until the answer"
    );
    assert_eq!(
        rig.global("C"),
        "nil",
        "the send clears the cursor (`0x6dfc0d`)"
    );
}

/// A split is on the wire when the placing click returns (`0x6dba3b`), then the cursor clears
/// with the item still locked (`0x5d8281`).
#[test]
fn a_split_is_sent_inside_the_placing_call() {
    let mut rig = bag_rig!();
    rig.lent(
        "SplitContainerItem(0, 1, 2) PickupContainerItem(0, 5) \
         N = Sent() L = select(3, GetContainerItemInfo(0, 1))",
    );
    assert_eq!(
        rig.sent_text(),
        [ClientCommand::SplitItem {
            src_bag: 255,
            src_slot: 23,
            dst_bag: 255,
            dst_slot: 27,
            count: 2
        }]
    );
    assert_eq!((rig.global("N"), rig.global("L")), ("1".into(), "1".into()));
}

/// `DeleteCursorItem` sends before its clear and its lock (`0x5223cb`, `0x522429`, `0x52244a`),
/// the count a `u32`.
#[test]
fn a_destroy_is_sent_inside_its_call_then_the_item_locks() {
    let mut rig = bag_rig!();
    rig.lent(
        "SplitContainerItem(0, 1, 3) DeleteCursorItem() \
         N = Sent() L = select(3, GetContainerItemInfo(0, 1)) C = CursorHasItem()",
    );
    assert_eq!(
        rig.sent_text(),
        [ClientCommand::DestroyItem {
            bag_index: 255,
            slot: 23,
            count: 3
        }]
    );
    assert_eq!(
        (rig.global("N"), rig.global("L"), rig.global("C")),
        ("1".into(), "1".into(), "nil".into())
    );
}

/// `AutoEquipCursorItem` locks and sends inside the call (`0x6dfe81`, `0x6dfe89`), then clears the
/// cursor with the item still locked (`0x6dfebd`).
#[test]
fn an_auto_equip_is_locked_and_sent_inside_its_call() {
    let mut rig = bag_rig!();
    rig.lent(
        "PickupContainerItem(0, 2) AutoEquipCursorItem() \
         N = Sent() L = select(3, GetContainerItemInfo(0, 2)) C = CursorHasItem()",
    );
    assert_eq!(
        rig.sent_text(),
        [ClientCommand::AutoEquipItem {
            bag_index: 255,
            slot: 24
        }]
    );
    assert_eq!(
        (rig.global("N"), rig.global("L"), rig.global("C")),
        ("1".into(), "1".into(), "nil".into())
    );
}

/// A right-click's auto-equip holds the item with the setter's sound flag 0 (`0x6dff63`, skipped at
/// `0x520858`), so the clear after the send plays the item's put-down alone (`0x6dfebd` -> `0x5192f9`).
#[test]
fn a_right_click_auto_equip_plays_the_put_down_alone() {
    let mut rig = bag_rig!();
    crate::sound::ui::played::take();
    rig.lent("UseContainerItem(0, 2)");
    assert!(
        matches!(
            rig.sent_but_names()[..],
            [ClientCommand::AutoEquipItem {
                bag_index: 255,
                slot: 24
            }]
        ),
        "the auto-equip went out"
    );
    assert_eq!(
        crate::sound::ui::played::take(),
        [format!("ItemPutDown({HELM})")]
    );
    rig.frame();
    assert_eq!(
        crate::sound::ui::played::take(),
        Vec::<String>::new(),
        "no pair follows on the frame"
    );
}

/// `EquipCursorItem` on a slot the item does not fit falls to the auto-equip with the bind
/// question off (`0x51a51a`), sent inside the call.
#[test]
fn equip_cursor_item_on_a_misfit_auto_equips_inside_its_call() {
    let mut rig = bag_rig!();
    rig.lent("PickupContainerItem(0, 4) EquipCursorItem(256) N = Sent()");
    assert_eq!(
        rig.sent_text(),
        [ClientCommand::AutoEquipItem {
            bag_index: 255,
            slot: 26
        }],
        "no `AUTOEQUIP_BIND_CONFIRM`: the question is off"
    );
    assert_eq!(rig.global("N"), "1");
}

/// `PutItemInBag` on an equipped bag stores into it inside the call (`0x6dbb59`), the cursor
/// clearing with the item still locked (`0x5e8f69`).
#[test]
fn put_item_in_bag_stores_inside_its_call() {
    let mut rig = bag_rig!();
    rig.lent(
        "PickupContainerItem(0, 2) R = PutItemInBag(20) \
         N = Sent() L = select(3, GetContainerItemInfo(0, 2))",
    );
    assert_eq!(
        rig.sent_text(),
        [ClientCommand::AutoStoreBagItem {
            src_bag: 255,
            src_slot: 24,
            dst_bag: 19
        }]
    );
    assert_eq!(
        (rig.global("R"), rig.global("N"), rig.global("L")),
        ("1".into(), "1".into(), "1".into())
    );
}

/// `PutItemInBackpack` stores a bag's item into the backpack inside the call, the server picking
/// the slot (`0x6dbb59`).
#[test]
fn put_item_in_backpack_stores_inside_its_call() {
    let mut rig = bag_rig!();
    rig.lent(
        "PickupContainerItem(1, 1) R = PutItemInBackpack() \
         N = Sent() L = select(3, GetContainerItemInfo(1, 1))",
    );
    assert_eq!(
        rig.sent_text(),
        [ClientCommand::AutoStoreBagItem {
            src_bag: 19,
            src_slot: 0,
            dst_bag: 255
        }]
    );
    assert_eq!(
        (rig.global("R"), rig.global("N"), rig.global("L")),
        ("1".into(), "1".into(), "1".into())
    );
}

/// A repair-mode click repairs inside the call (`0x5d8184`, `0x5d87c0`), and a worn one through
/// the doll's clicks (`0x5e88cc`, `0x5e8b4a`).
#[test]
fn a_repair_click_is_sent_inside_its_call() {
    let mut rig = bag_rig!();
    rig.app
        .world_mut()
        .resource_mut::<crate::windows::merchant::MerchantOpen>()
        .open(VENDOR, Vec::new());
    for (call, item_guid) in [
        ("PickupContainerItem(0, 2)", HELM_GUID),
        ("UseContainerItem(0, 2)", HELM_GUID),
        ("PickupInventoryItem(1)", WORN_GUID),
        ("UseInventoryItem(1)", WORN_GUID),
    ] {
        rig.lent(&format!("ShowRepairCursor() {call} N = Sent()"));
        assert_eq!(
            rig.sent_text(),
            [ClientCommand::RepairItem {
                vendor: VENDOR,
                item_guid,
                guild_bank: false
            }],
            "{call}"
        );
        assert_eq!(rig.global("N"), "1", "{call}");
    }
}

/// The gift wrap's second click sends inside the call (`0x6dcfc7`), paper first, and the paper
/// unlocks after the send (`0x6dd028`).
#[test]
fn a_gift_wrap_is_sent_inside_its_second_click() {
    let mut rig = bag_rig!();
    rig.lent("UseContainerItem(0, 3)");
    let armed = rig.sent_but_names();
    assert!(armed.is_empty(), "arming sends nothing: {armed:?}");
    rig.lent("PickupContainerItem(0, 2) N = Sent() P = select(3, GetContainerItemInfo(0, 3))");
    assert_eq!(
        rig.sent_text(),
        [ClientCommand::WrapItem {
            gift_bag: 255,
            gift_slot: 25,
            item_bag: 255,
            item_slot: 24
        }]
    );
    assert_eq!(
        (rig.global("N"), rig.global("P")),
        ("1".into(), "nil".into())
    );
}

/// A bind-on-equip auto-equip asks, and the dialog's accept re-runs it inside the accept's call
/// (`0x6e01a0`).
#[test]
fn an_equip_bind_accept_sends_inside_its_call() {
    let mut rig = bag_rig!();
    rig.lent(
        r#"local f = CreateFrame("Frame") f:RegisterEvent("AUTOEQUIP_BIND_CONFIRM")
        f:SetScript("OnEvent", function(_, _, index) ASKED = index end)
        PickupContainerItem(0, 4) AutoEquipCursorItem()"#,
    );
    assert!(rig.sent().is_empty(), "asked, not sent");
    assert_ne!(rig.global("ASKED"), "nil", "asked inside the call");
    rig.lent("EquipPendingItem(ASKED) N = Sent()");
    assert_eq!(
        rig.sent_text(),
        [ClientCommand::AutoEquipItem {
            bag_index: 255,
            slot: 26
        }]
    );
    assert_eq!(rig.global("N"), "1");
}

/// A bind-on-equip swap asks, and the dialog's accept re-runs the swap and clears the cursor
/// inside the accept's call (`0x6e01a0` -> `0x6dfb74`, `0x6dfc0d`), leaving the item locked.
#[test]
fn a_swap_bind_accept_sends_and_clears_cursor_inside_its_call() {
    let mut rig = bag_rig!();
    rig.lent(
        r#"local f = CreateFrame("Frame") f:RegisterEvent("EQUIP_BIND_CONFIRM")
        f:SetScript("OnEvent", function(_, _, index) ASKED = index end)
        PickupContainerItem(0, 4) PickupInventoryItem(1)"#,
    );
    assert!(rig.sent().is_empty(), "asked, not sent");
    assert_ne!(rig.global("ASKED"), "nil", "asked inside the call");
    rig.lent(
        "EquipPendingItem(ASKED) \
         N = Sent() C = CursorHasItem() L = select(3, GetContainerItemInfo(0, 4))",
    );
    assert_eq!(
        rig.sent_text(),
        [ClientCommand::SwapInvItem {
            src_slot: 26,
            dst_slot: 0
        }]
    );
    assert_eq!(
        (rig.global("N"), rig.global("C"), rig.global("L")),
        ("1".into(), "nil".into(), "1".into())
    );
}

/// A bind-on-use item asks, and `ConfirmBindOnUse` re-issues the use inside its call (`0x7093f0`).
#[test]
fn a_use_bind_accept_uses_inside_its_call() {
    let mut rig = bag_rig!();
    rig.lent(
        r#"local f = CreateFrame("Frame") f:RegisterEvent("USE_BIND_CONFIRM")
        f:SetScript("OnEvent", function() ASKED = 1 end)
        UseContainerItem(0, 6)"#,
    );
    let sent = rig.sent_but_names();
    assert_eq!(rig.global("ASKED"), "1", "asked inside the call: {sent:?}");
    assert!(sent.is_empty(), "asked, not used");
    rig.lent("ConfirmBindOnUse() N = Sent()");
    assert!(
        rig.sent().iter().any(|c| matches!(
            c,
            ClientCommand::UseItem { item_guid, .. } if *item_guid == FLASK_GUID
        )),
        "the use went out"
    );
    assert_ne!(rig.global("N"), "0", "inside the call");
}

/// The refund-ending confirm's Yes, `EndRefund(1)` (`0x523370`), re-runs the parked item's enchant
/// inside its call (`0x5233a9` -> `0x5210d0`): the cast goes out in the frame and the caller's next
/// line reads the cursor down.
#[test]
fn an_end_refund_yes_against_its_next_line() {
    let mut rig = rig_or_skip!(&[Step::Tick]);
    rig.water_in_the_backpack();
    rig.app
        .world_mut()
        .resource_mut::<crate::spell::SpellTargeting>()
        .enter(BOLT, crate::spell::CastCommit::Spell, 0x10);
    rig.app
        .world_mut()
        .insert_resource(crate::spell::targeting::EnchantConfirmItem::parked(
            WATER_GUID,
        ));
    rig.lua(TICK_DO);
    rig.lua("TICK_DO = function() EndRefund(1) UP = SpellIsTargeting() end");
    rig.frame();
    let cast = |sent: &[ClientCommand]| {
        sent.iter().any(|c| {
            matches!(
                c,
                ClientCommand::CastSpellItem {
                    spell_id: BOLT,
                    item_guid: WATER_GUID,
                    ..
                }
            )
        })
    };
    let in_frame = cast(&rig.sent());
    let up = rig.vm().eval::<bool>("return UP == 1").unwrap();
    assert_eq!((in_frame, up), (true, false));
}

/// A weapon imbue on a main hand still in its trade window releases the cast (`0x80cb0f`) and
/// signals `END_BOUND_TRADEABLE("spellenchant")` inside the cast (`0x80cb23`): the caller's next
/// line reads the signal, the cast stays unsent and parked for the confirm's Yes. A stunned press is
/// refused above it (`0x80d6d1`) and asks nothing.
#[test]
fn an_imbue_on_a_tradeable_weapon_against_its_next_line() {
    imbue_asks(0x8, 0x101, 0, true);
    imbue_asks(0x4_0008, 0x101, 0, false);
}

/// A binding enchant does not end the window the imbue asks about (`0x80caac` calls `0x708b40`),
/// and it binds an item that has no bound flag (`0x708520`).
#[test]
fn an_imbue_on_a_weapon_bound_by_an_enchant_in_its_window_asks() {
    imbue_asks(0x8, 0x101, BINDING, true);
    imbue_asks(0x8, 0x100, BINDING, true);
    imbue_asks(0x8, 0x100, 0, false);
}

/// A synthetic `SpellItemEnchantment` row that binds.
const BINDING: u32 = 11;

fn imbue_asks(unit_flags: u32, item_flags: u32, enchant: u32, asks: bool) {
    const WEAPON_GUID: u64 = 0x4000_0000_0000_0099;
    let mut rig = rig_or_skip!(&[Step::Tick]);
    let world = rig.app.world_mut();
    let weapon = world
        .spawn((
            Guid(WEAPON_GUID),
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_ENTRY, WATER),
                // Bound (`0x1`), still tradeable (`0x100`), ours, made now.
                (benilla_protocol::field::FIELD_ITEM_FLAGS, item_flags),
                (benilla_protocol::field::FIELD_ITEM_ENCHANTMENT_1_1, enchant),
                (benilla_protocol::field::FIELD_ITEM_OWNER, ME as u32),
                (benilla_protocol::field::FIELD_ITEM_OWNER + 1, 0),
            ])),
        ))
        .id();
    let me = {
        let mut index = world.resource_mut::<GuidIndex>();
        index.0.insert(WEAPON_GUID, weapon);
        index.0[&ME]
    };
    let main_hand = benilla_protocol::field::player_inv_slot_field(15);
    world
        .entity_mut(me)
        .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_FLAGS, unit_flags),
            (main_hand, WEAPON_GUID as u32),
            (main_hand + 1, (WEAPON_GUID >> 32) as u32),
        ])));
    world.insert_resource(crate::items::Enchants(
        benilla_formats::EnchantCatalog::from_rows(
            HashMap::new(),
            HashMap::new(),
            HashMap::from([(BINDING, 0x1)]),
        ),
        Default::default(),
    ));
    // Bolt as Rockbiter's shape: the item word and the main-hand attribute (`Attributes & 0x200`).
    world.insert_resource(crate::windows::action::Spells {
        catalog: SpellCatalog::from_displays(
            [(
                BOLT,
                SpellDisplay {
                    name: "Bolt".into(),
                    targets: 0x10,
                    attributes: 0x0005_0200,
                    effects: [benilla_formats::SPELL_EFFECT_ENCHANT_ITEM_TEMPORARY, 0, 0],
                    ..Default::default()
                },
            )]
            .into(),
        ),
        ..crate::windows::action::Spells::empty_for_tests()
    });
    rig.lua(TICK_DO);
    rig.lua(
        r#"local f = CreateFrame("Frame")
           f:RegisterEvent("END_BOUND_TRADEABLE")
           f:SetScript("OnEvent", function(_, _, reason) ASKED = reason end)
           TICK_DO = function() CastSpellByName("Bolt") READ = ASKED end"#,
    );
    rig.frame();
    let read = rig.vm().eval::<Option<String>>("return READ").unwrap();
    let parked = rig
        .app
        .world()
        .resource::<crate::windows::socket::SpellEnchantConfirm>()
        .parked;
    let sent = rig.sent().iter().any(|c| {
        matches!(
            c,
            ClientCommand::CastSpell { .. } | ClientCommand::CastSpellItem { .. }
        )
    });
    assert_eq!(
        (read, parked, sent),
        (
            asks.then(|| "spellenchant".into()),
            asks.then_some((BOLT, WEAPON_GUID)),
            // Unasked and not stunned, the cast goes out.
            !asks && unit_flags == 0x8
        )
    );
}

/// `Stuck()` (`0x510410`) and `SummonFriend(unit)` (`0x523260`) cast through the cast entry
/// (`0x80da40`) inside their calls with the spell book's stuck (`[0xbe7d8c]`) and summon-friend
/// (`[0xbe7d88]`) spells: `UNIT_SPELLCAST_SENT` and cast-path refusal lines fire inside the call,
/// and `SummonFriend` brackets its cast with `CMSG_SET_SELECTION` when the locked target differs.
#[test]
fn stuck_and_summon_friend_cast_through_the_cast_entry_inside_their_calls() {
    const STUCK_SPELL: u32 = 97355;
    const SUMMON_SPELL: u32 = 45927;
    let mut rig = rig_or_skip!(&[Step::Tick]);
    {
        let world = rig.app.world_mut();
        // Register custom book spells with `SPELL_EFFECT_STUCK` (84) and
        // `SPELL_EFFECT_SUMMON_RAF_FRIEND` (152) to prove neither verb hardcodes a spell id.
        let mut spells = world.resource_mut::<crate::windows::action::Spells>();
        let stuck = SpellDisplay {
            name: "Auto-Unstuck".into(),
            effects: [crate::windows::gm_ticket::SPELL_EFFECT_STUCK, 0, 0],
            ..Default::default()
        };
        let summon = SpellDisplay {
            name: "Summon Friend".into(),
            effects: [152, 0, 0],
            implicit_target_a1: 21, // TARGET_UNIT_TARGET_ALLY
            ..Default::default()
        };
        spells.catalog = SpellCatalog::from_displays(HashMap::from([
            (STUCK_SPELL, stuck),
            (SUMMON_SPELL, summon),
        ]));
        let mut actions = world.resource_mut::<crate::windows::action::PlayerActions>();
        actions.spells.insert(STUCK_SPELL);
        actions.spells.insert(SUMMON_SPELL);
        // Mark `party1` (`NEW`) as a linked Refer-a-Friend player on the same faction, alive.
        world.insert_resource(crate::target::Factions::from_catalog(
            benilla_formats::FactionCatalog::from_rows(
                HashMap::from([(
                    1,
                    benilla_formats::FactionTemplate {
                        faction: 1,
                        group_mask: 2,
                        friend_group_mask: 2,
                        enemy_group_mask: 4,
                        enemies: [0; 4],
                        friends: [0; 4],
                    },
                )]),
                HashMap::new(),
            ),
        ));
        let friend = world.resource::<GuidIndex>().0[&NEW];
        world
            .entity_mut(friend)
            .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_LEVEL, 30),
                (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 1),
                (benilla_protocol::field::FIELD_UNIT_DYNAMIC_FLAGS, 0x40),
            ])));
        let me = world.resource::<GuidIndex>().0[&ME];
        world
            .entity_mut(me)
            .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_LEVEL, 30),
                (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 1),
            ])));
    }
    rig.lua(TICK_DO);
    rig.lua(
        r#"CAST_LOG = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("UNIT_SPELLCAST_SENT")
        f:RegisterEvent("UI_ERROR_MESSAGE")
        f:SetScript("OnEvent", function(_, e, a, b)
            CAST_LOG[#CAST_LOG + 1] = e .. ":" .. tostring(a) .. ":" .. tostring(b)
        end)
        TICK_DO = function()
            Stuck()
            CAST_LOG[#CAST_LOG + 1] = "after-stuck"
            SummonFriend("party1")
            CAST_LOG[#CAST_LOG + 1] = "after-summon"
            TICK_DO = nil
        end"#,
    );
    rig.frame();
    let log: Vec<String> = rig.vm().eval("return CAST_LOG").unwrap();
    assert_eq!(
        log,
        [
            "UNIT_SPELLCAST_SENT:player:Auto-Unstuck",
            "after-stuck",
            "UNIT_SPELLCAST_SENT:player:Summon Friend",
            "after-summon",
        ],
        "both verbs raise UNIT_SPELLCAST_SENT inside their calls: {log:?}"
    );
    let wire: Vec<String> = rig
        .sent()
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::CastSpell {
                spell_id: STUCK_SPELL,
                target: None,
                ..
            } => Some("stuck".into()),
            ClientCommand::SetSelection { guid: NEW } => Some("sel:friend".into()),
            ClientCommand::CastSpell {
                spell_id: SUMMON_SPELL,
                target: Some(NEW),
                ..
            } => Some("summon".into()),
            ClientCommand::SetSelection { guid: OLD } => Some("sel:restore".into()),
            _ => None,
        })
        .collect();
    assert_eq!(
        wire,
        ["stuck", "sel:friend", "summon", "sel:restore"],
        "SummonFriend brackets its cast with selection swap/restore: {wire:?}"
    );

    // While dead, both verbs refuse through the cast path inside their calls with no cast sent.
    {
        let world = rig.app.world_mut();
        let me = world.resource::<GuidIndex>().0[&ME];
        world
            .entity_mut(me)
            .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 0),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_LEVEL, 30),
                (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 1),
            ])));
    }
    rig.lua(
        r#"SPELL_FAILED_CASTER_DEAD = "You are dead"
        CAST_LOG = {}
        TICK_DO = function()
            Stuck()
            CAST_LOG[#CAST_LOG + 1] = "after-stuck-dead"
            SummonFriend("party1")
            CAST_LOG[#CAST_LOG + 1] = "after-summon-dead"
            TICK_DO = nil
        end"#,
    );
    rig.frame();
    let log: Vec<String> = rig.vm().eval("return CAST_LOG").unwrap();
    assert_eq!(
        log,
        [
            "UI_ERROR_MESSAGE:You are dead:nil",
            "after-stuck-dead",
            "UI_ERROR_MESSAGE:You are dead:nil",
            "after-summon-dead",
        ],
        "dead player refuses both through the cast path inside each call: {log:?}"
    );
    let casts: Vec<_> = rig
        .sent()
        .into_iter()
        .filter(|c| matches!(c, ClientCommand::CastSpell { .. }))
        .collect();
    assert!(casts.is_empty(), "refused casts send nothing: {casts:?}");
}
