//! Where the script calls that touch the selection, the player's cast or the targeting cursor
//! take effect. In the reference each such call is done when it returns (the macro runner fires
//! every line in one pass; `TargetByName` and `TargetUnit` commit through the selection setter
//! `0x524bf0`; `CastSpellByName` casts at the selection as it stands then), so `/target Bob` then
//! `/cast Flash Heal` heals Bob, and `/cast` then `/target` casts at the old target. A system that
//! runs Lua with the `World` lent ([`crate::ui_host::script::safe_world`]) has each call applied
//! inside the Lua call that made it ([`apply_in_call`]), each through its owner's applier. Nothing
//! holds a call past the verb that made it.

use bevy::prelude::*;

use benilla_ui::script::{ScriptCall, UiScript};

/// What applying one call left to do once its appliers' borrows ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Applied {
    /// The call is done.
    Done,
    /// `UseAction` on a macro slot: the 1-based macro, whose lines run inside the call (`0x5abdbc`).
    Macro(u32),
}

/// Apply `call` inside the Lua call that made it, with the lent `World`; `false` in a world
/// without the appliers' state, where nothing applies it. The applier raises nothing while it holds
/// the `World`: its signals, lines and the press's edges queue, and fire as the call returns with
/// the `World` lent again, so a listener's own call applies nested inside the raise.
pub(crate) fn apply_in_call(lua: &mlua::Lua, call: ScriptCall) -> bool {
    let applied = apply_call_in_call(lua, call);
    // The CVar writes the step made fire and reach the mirror before the call goes on (`0x7668c0`).
    if applied {
        crate::ui_host::script::safe_world::with_world(|world| {
            crate::host::cvars::after_host_step(world, lua);
        });
    }
    applied
}

/// The machine facts `CMSG_BUG`'s environment text opens with (`0x6b22a0`), read at the send.
struct BugReportMachine {
    user: Option<String>,
    computer: Option<String>,
    processors: usize,
    /// The CPUID vendor string, `None` off x86.
    vendor: Option<String>,
    /// Clocks per second: 12340 prints its async timer's rate, the TSC's on the common path
    /// (`0x86ae70`), so the CPU clock stands for it; 0 when unknown.
    clocks: u64,
    memory_bytes: u64,
}

impl BugReportMachine {
    fn read() -> Self {
        use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};
        let sys = System::new_with_specifics(
            RefreshKind::nothing()
                .with_cpu(CpuRefreshKind::nothing().with_frequency())
                .with_memory(MemoryRefreshKind::nothing().with_ram()),
        );
        let cpu = sys.cpus().first();
        let user = ["USER", "USERNAME", "LOGNAME"]
            .iter()
            .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()));
        Self {
            user,
            computer: System::host_name(),
            processors: std::thread::available_parallelism().map_or(sys.cpus().len(), |n| n.get()),
            vendor: cpu.map(|c| c.vendor_id().to_string()),
            clocks: apple_silicon_clock()
                .unwrap_or_else(|| cpu.map_or(0, |c| c.frequency() * 1_000_000)),
            memory_bytes: sys.total_memory(),
        }
    }

    /// The lines as 12340 prints them: the vendor through its table (`0xad93c0`), the clock in MHz
    /// below 990 million clocks a second and in GHz from it (`0xad93b8`), the memory in MB, and the
    /// OS as its version table names it (`0xb1d2b0`): `MacOSX`, `Linux`, and `WinNT_Other` for every
    /// Windows NT past Vista (`0x86b2d0`'s classifier).
    fn lines(&self) -> String {
        use std::fmt::Write as _;
        let mut s = String::new();
        if let Some(user) = &self.user {
            let _ = writeln!(s, "Username:\t{user}");
        }
        if let Some(computer) = &self.computer {
            let _ = writeln!(s, "Computer:\t{computer}");
        }
        let _ = writeln!(s, "Processors:\t{}", self.processors);
        let vendor = match self.vendor.as_deref() {
            Some("GenuineIntel") => "intel",
            Some("AuthenticAMD") => "AMD",
            _ => "Unknown",
        };
        let _ = writeln!(s, "Processor vendor:\t{vendor}");
        let (speed, unit) = if self.clocks < 990_000_000 {
            (self.clocks / 1000, 'M')
        } else {
            (self.clocks / 1_000_000, 'G')
        };
        let _ = writeln!(s, "Processor speed:\t{:6.2}{unit}Hz", speed as f64 * 0.001);
        let _ = writeln!(s, "Memory:\t{}MB", self.memory_bytes >> 20);
        let os = if cfg!(target_os = "macos") {
            "MacOSX"
        } else if cfg!(target_os = "linux") {
            "Linux"
        } else if cfg!(windows) {
            "WinNT_Other"
        } else {
            "Unknown"
        };
        let _ = writeln!(s, "OS:\t\t{os}");
        s
    }
}

/// Deviates: Apple silicon, which 3.3.5a predates, has no TSC for `0x86ae70` and no clock in
/// `hw.cpufrequency`, and sysinfo's reader of it is compiled out by bevy's sandbox feature. Its
/// top performance state, the last `(clock, voltage)` pair of the power manager's
/// `voltage-states5-sram` table, stands for the clock: Hz through M3, kHz after, told apart by size.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn apple_silicon_clock() -> Option<u64> {
    use std::ffi::{c_char, c_void};
    type CfRef = *const c_void;
    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOServiceMatching(name: *const c_char) -> CfRef;
        fn IOServiceGetMatchingServices(main: u32, matching: CfRef, iter: *mut u32) -> i32;
        fn IOIteratorNext(iter: u32) -> u32;
        fn IORegistryEntryGetName(entry: u32, name: *mut c_char) -> i32;
        fn IORegistryEntryCreateCFProperty(
            entry: u32,
            key: CfRef,
            alloc: CfRef,
            opts: u32,
        ) -> CfRef;
        fn IOObjectRelease(object: u32) -> i32;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithCString(alloc: CfRef, s: *const c_char, encoding: u32) -> CfRef;
        fn CFGetTypeID(cf: CfRef) -> usize;
        fn CFDataGetTypeID() -> usize;
        fn CFDataGetLength(data: CfRef) -> isize;
        fn CFDataGetBytePtr(data: CfRef) -> *const u8;
        fn CFRelease(cf: CfRef);
    }
    const UTF8: u32 = 0x0800_0100;
    // SAFETY: every IOKit object taken is released once and every CF object created is released
    // once; the data bytes are read within the length CF reports, before the release.
    unsafe {
        let matching = IOServiceMatching(c"AppleARMIODevice".as_ptr());
        if matching.is_null() {
            return None;
        }
        let mut iter = 0;
        // The call consumes `matching`.
        if IOServiceGetMatchingServices(0, matching, &mut iter) != 0 || iter == 0 {
            return None;
        }
        let mut pmgr = 0;
        loop {
            let entry = IOIteratorNext(iter);
            if entry == 0 {
                break;
            }
            let mut name = [0 as c_char; 128];
            if IORegistryEntryGetName(entry, name.as_mut_ptr()) == 0
                && std::ffi::CStr::from_ptr(name.as_ptr()).to_bytes() == b"pmgr"
            {
                pmgr = entry;
                break;
            }
            IOObjectRelease(entry);
        }
        IOObjectRelease(iter);
        if pmgr == 0 {
            return None;
        }
        let key =
            CFStringCreateWithCString(std::ptr::null(), c"voltage-states5-sram".as_ptr(), UTF8);
        let data = if key.is_null() {
            std::ptr::null()
        } else {
            let data = IORegistryEntryCreateCFProperty(pmgr, key, std::ptr::null(), 0);
            CFRelease(key);
            data
        };
        IOObjectRelease(pmgr);
        if data.is_null() {
            return None;
        }
        let mut top = None;
        if CFGetTypeID(data) == CFDataGetTypeID() {
            let len = CFDataGetLength(data);
            if len >= 8 {
                let at = CFDataGetBytePtr(data).add(len as usize - 8);
                let raw = u64::from(u32::from_le_bytes([
                    *at,
                    *at.add(1),
                    *at.add(2),
                    *at.add(3),
                ]));
                top = Some(if raw >= 100_000_000 { raw } else { raw * 1000 });
            }
        }
        CFRelease(data);
        top.filter(|&hz| hz > 0)
    }
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn apple_silicon_clock() -> Option<u64> {
    None
}

/// `CMSG_BUG`'s environment text (`0x6b22a0`): the machine lines, the version, then with an
/// account the realm and the account, then with an active player its character, map, zone,
/// position, target and auras, each line as 12340 prints it. It goes to the world server alone,
/// which files it (AzerothCore: the `bugreport` table).
fn bug_report_text(
    machine: &str,
    ui: &benilla_ui::script::BugReportUi,
    account: Option<&str>,
    map: Option<(u32, Option<String>)>,
    place: Option<([f32; 3], f32)>,
) -> String {
    use std::fmt::Write as _;
    let mut s = String::from(machine);
    s.push_str("Version:\tWoW [Release] Build 12340 (Jun 24 2010 23:54:57)\n");
    let Some(account) = account else {
        return s;
    };
    let _ = write!(s, "Realm:\t{}\nAccount:\t{account}\n", ui.realm);
    let Some(character) = &ui.character else {
        return s;
    };
    let _ = writeln!(s, "Character:\t{character}");
    let (map, directory) = map.unwrap_or((0, None));
    let _ = match directory {
        Some(d) => writeln!(s, "Map:\t\t{map} ({d})"),
        None => writeln!(s, "Map:\t\t{map}"),
    };
    if !ui.zone.is_empty() {
        let _ = write!(s, "Zone:\t\t{}", ui.zone);
        if !ui.subzone.is_empty() {
            let _ = write!(s, " - {}", ui.subzone);
        }
        s.push('\n');
    }
    let ([x, y, z], facing) = place.unwrap_or_default();
    let _ = writeln!(s, "Position:\t{x:.6} {y:.6} {z:.6}, {facing:.6}");
    if let Some(target) = &ui.target {
        let _ = writeln!(s, "Target:\t{target}");
    }
    s.push_str("Auras:\n");
    for (name, id) in &ui.auras {
        let _ = writeln!(s, "\t{}({id})", name.as_deref().unwrap_or("UNKNOWN"));
    }
    s
}

/// [`apply_in_call`]'s step, each call through its owner's applier.
fn apply_call_in_call(lua: &mlua::Lua, call: ScriptCall) -> bool {
    use crate::ui_host::script::safe_world::with_world;
    // A CVar write, a registration and `RestartGx` act on the table inside the call (`0x514cd2` -> `0x7668c0`, `0x50ff39`, `0x4dd407`).
    if let ScriptCall::CvarSet { name, value } = call {
        return with_world(|world| crate::host::cvars::set_in_call(world, lua, &name, &value))
            .is_some();
    }
    if let ScriptCall::CvarRegister { name, default } = call {
        return with_world(|world| crate::host::cvars::register_in_call(world, &name, &default))
            .is_some();
    }
    if let ScriptCall::RestartGx = call {
        return with_world(|world| in_call_step(world, crate::host::video::restart_gx_now))
            .is_some();
    }
    // A bag verb's send, its lock and its raises inside the call (`0x6df890`, `0x6dfc40`, `0x5e8d30`, `0x5223cb`).
    if let ScriptCall::Bag(request) = call {
        return with_world(|world| crate::windows::items::run_bag_request(world, request))
            .is_some();
    }
    // A loot verb acts and raises inside the call (`0x589140`, `0x589300`, `0x5893a0`, `0x523640`).
    if let ScriptCall::Loot(verb) = call {
        return with_world(|world| {
            in_call_step(world, |w| crate::windows::loot::run_verb(w, verb))
        })
        .is_some();
    }
    // A party verb's request: its send, store or line inside the call (`0x51ab20`, `0x51a6e0`, `0x573e10`, `0x50dc10`).
    if let ScriptCall::Party(request) = call {
        return with_world(|world| {
            in_call_step(world, |w| crate::windows::party::run_request(w, request))
        })
        .is_some();
    }
    // A social verb's send, store or line inside the call (`0x6b44f0`, `0x6b5400`, `0x6b5630`, `0x50dfd0`).
    if let ScriptCall::Social(request) = call {
        return with_world(|world| {
            in_call_step(world, |w| {
                crate::windows::social::request::run_request(w, request)
            })
        })
        .is_some();
    }
    // A dungeon finder verb's send inside the call (`0x5572d0`, `0x554450`, `0x558ed0`).
    if let ScriptCall::Lfg(request) = call {
        return with_world(|world| in_call_step(world, |w| crate::windows::lfg::send(w, request)))
            .is_some();
    }
    // A guild verb's send inside the call (`0x5cb810`, `0x522a20`, `0x5cb170`, `0x5cc470`).
    if let ScriptCall::Guild(request) = call {
        return with_world(|world| {
            in_call_step(world, |w| {
                crate::windows::guild::request::run_request(w, request)
            })
        })
        .is_some();
    }
    // A duel verb inside the call: the answers' sends (`0x5cfbd0`, `0x5cfc50`), `StartDuel`'s
    // cast through the cast entry at its match (`0x5cf9a1` -> `0x80da40`), then the match stored
    // as the challenger (`0x5cf9a9`).
    if let ScriptCall::Duel(request) = call {
        let Some(challenge) = with_world(|world| {
            in_call_step(world, |w| crate::windows::duel::run_request(w, request))
        }) else {
            return false;
        };
        if let Some(challenge) = challenge {
            if let Some(spell_id) = challenge.spell_id {
                apply_call_in_call(
                    lua,
                    ScriptCall::CastSpell {
                        spell_id,
                        at: benilla_ui::script::CastAt::Guid(challenge.guid),
                        via_book: false,
                    },
                );
            }
            with_world(|world| crate::windows::duel::store_challenge(world, challenge.guid));
        }
        return true;
    }
    // A battlefield verb's send or battlemaster drop inside the call (`0x54cc70`, `0x54dc27`,
    // `0x54c2af`, `0x54c7d7`, `0x54ce30`, `0x549b40`).
    if let ScriptCall::Battlefield(request) = call {
        return with_world(|world| {
            in_call_step(world, |w| {
                crate::windows::battlefield::run_request(w, request)
            })
        })
        .is_some();
    }
    // An arena team verb's send inside the call (`0x5a3600`, `0x515d9d`, `0x515e7a`, `0x6d4840`).
    if let ScriptCall::ArenaTeam(request) = call {
        return with_world(|world| {
            in_call_step(world, |w| {
                crate::windows::arena_team::run_request(w, request)
            })
        })
        .is_some();
    }
    // A quest verb's send inside the call (`0x5e0d19`, `0x5e4f97`, `0x58c955`, `0x5b1be7`), or the tracking load's marker state (`0x57e0e0`).
    if let ScriptCall::Quest(request) = call {
        return with_world(|world| crate::windows::quest_log::run_request(world, request))
            .is_some();
    }
    // `FollowUnit`'s arm, its lines and its events inside the call (`0x5224c0`).
    if let ScriptCall::Follow(request) = call {
        return with_world(|world| {
            own_turn(world, |w| {
                crate::windows::follow::follow_unit(w, request.name, request.exact)
            })
        })
        .is_some();
    }
    // A vehicle verb's send, pitch or key inside the call (`0x5fb660`, `0x6139b0`, `0x5fb3a0`); a
    // pitch key's bit change syncs the mover there (`0x5fa170` at `0x5fc904`).
    if let ScriptCall::Vehicle(request) = call {
        let key = matches!(request, benilla_ui::script::VehicleRequest::PitchKey { .. });
        return with_world(|world| {
            in_call_step(world, |w| {
                crate::units::vehicle::run_request(w, request);
                if key {
                    crate::player::mover_sync::resync_mover(w);
                }
            })
        })
        .is_some();
    }
    // A session verb's send, set or close inside the call (`0x6b1930`, `0x6b18c0`, `0x510a00`, `0x5222e0`).
    if let ScriptCall::Session(request) = call {
        return with_world(|world| {
            in_call_step(world, |w| crate::windows::logout::run_request(w, request))
        })
        .is_some();
    }
    // `GameMovieFinished`'s stop inside the call (`0x51d590` -> `0x518870`).
    if let ScriptCall::GameMovieFinished = call {
        return with_world(|world| in_call_step(world, crate::windows::movie::stop_movie))
            .is_some();
    }
    // `Screenshot`'s request stored inside the call (`0x5150e0` -> `0x4a8550`).
    if let ScriptCall::Screenshot = call {
        return with_world(|world| {
            in_call_step(world, |w| {
                crate::host::screenshot::request_capture(w, crate::host::screenshot::Asker::Game)
            })
        })
        .is_some();
    }
    // A calendar send inside the call: the wire command, the mailbox re-query, a name ask or a complaint (`0x5bcb41`).
    if let ScriptCall::Calendar(request) = call {
        return with_world(|world| {
            in_call_step(world, |w| crate::windows::calendar::run_request(w, request))
        })
        .is_some();
    }
    // The item seam's pick or a confirm's answer, its press inside the call (`0x5210d0`, `0x522f7f`, `0x5167c8`, `0x80c5f0`).
    if let ScriptCall::ItemPick(pick) = call {
        return with_world(|world| {
            crate::spell::targeting::on_held_record(world, |w| {
                crate::spell::targeting::commit_item_pick(w, pick);
            });
        })
        .is_some();
    }
    // A binding function's bit, set or cleared inside its call (`0x5fa170`, `0x5fa450`), and each
    // one-shot's engine half there: the stand toggle's setter (`0x51b223`, `0x51b22f`), the jump,
    // the run and autorun toggles, the sheath toggle (`0x6e23a0`) and the zoom's motion
    // (`0x5ff950`).
    if let ScriptCall::Binding(input) = call {
        use crate::player::mover_sync;
        use benilla_ui::script::{BindingInput, FiredInput};
        return with_world(|world| match input {
            BindingInput::Start(held) => mover_sync::start(world, held),
            BindingInput::Stop(..) => mover_sync::stop(world, input),
            BindingInput::Fire(FiredInput::SitOrStand) => {
                in_call_step(world, crate::player::sit_or_stand);
            }
            BindingInput::Fire(FiredInput::Jump) => in_call_step(world, mover_sync::jump),
            BindingInput::Fire(FiredInput::ToggleRun) => mover_sync::toggle_run(world),
            BindingInput::Fire(FiredInput::ToggleAutoRun { on }) => {
                mover_sync::toggle_autorun(world, on);
            }
            BindingInput::Fire(FiredInput::ToggleSheath) => {
                in_call_step(world, crate::player::toggle_sheath);
            }
            BindingInput::Fire(FiredInput::CameraZoomIn(yards)) => {
                crate::player::camera_zoom::zoom_in_call(world, yards);
            }
            BindingInput::Fire(FiredInput::CameraZoomOut(yards)) => {
                crate::player::camera_zoom::zoom_in_call(world, -yards);
            }
            BindingInput::Fire(FiredInput::MoveViewStart(motion, factor)) => {
                crate::player::camera_view::motion::start_in_call(world, motion, factor);
            }
            BindingInput::Fire(FiredInput::MoveViewStop(motion)) => {
                crate::player::camera_view::motion::stop_in_call(world, motion);
            }
        })
        .is_some();
    }
    // The verb's mover sync inside its call (`0x5fbbc0`).
    if let ScriptCall::MoverResync = call {
        return with_world(|world| in_call_step(world, crate::player::mover_sync::resync_mover))
            .is_some();
    }
    // `MouselookStart` and `MouselookStop` disarm the pending click and move the channel inside the call (`0x5fcc10`, `0x5fc890`).
    if let ScriptCall::Mouselook(on) = call {
        return with_world(|world| crate::player::mover_sync::mouselook(world, on)).is_some();
    }
    // A UI sound and a music verb play inside the call (`0x9858da`, `0x98591b`, `0x9859ef`, `0x98598f`, `0x985a10`).
    if let ScriptCall::Sound(sound) = call {
        return with_world(|world| crate::sound::ui::play_request(world, sound)).is_some();
    }
    if let ScriptCall::Music(music) = call {
        return with_world(|world| crate::sound::zone::run_music(world, music)).is_some();
    }
    // The sound system's shutdown and init inside the call (`0x985d32`, `0x985d43`).
    if let ScriptCall::RestartSound = call {
        return with_world(|world| in_call_step(world, crate::sound::engine::restart_now))
            .is_some();
    }
    // A view verb moves the camera inside the call (`0x603a05`).
    if let ScriptCall::CameraView(request) = call {
        return with_world(|world| {
            in_call_step(world, |w| {
                crate::player::camera_view::run_request(w, request);
            })
        })
        .is_some();
    }
    // Our aura's cancel inside the call (`0x802f80`): the critter's dismiss, the form drop and its listeners, then `CMSG_CANCEL_AURA` (`0x80306b`, `0x80324d`, `0x803458`).
    if let ScriptCall::CancelAura(spell_id) = call {
        return with_world(|world| {
            in_call_step(world, |w| {
                crate::windows::aura::cancel_own_aura(w, spell_id)
            })
        })
        .is_some();
    }
    // `CMSG_CANCEL_TEMP_ENCHANTMENT` inside the call (`0x80224a` -> `0x6d7120`).
    if let ScriptCall::CancelTempEnchant(slot) = call {
        return with_world(|world| crate::windows::aura::cancel_temp_enchant(world, slot))
            .is_some();
    }
    // An equipment manager send inside the call (`0x5adfe1`, `0x5ae31e`, `0x5addd0`), the bar's copy following the manager's list.
    if let ScriptCall::EquipmentSet(request) = call {
        let held = UiScript::in_call(lua).equipment_sets();
        return with_world(|world| {
            crate::windows::action::equipment_sets::run_request(world, request, held)
        })
        .is_some();
    }
    // A pet menu verb through the lent view, then what its outcome raises (`0x5d4900`, `0x5d46f0`, `0x5d5670`).
    if let ScriptCall::PetMenu(verb) = call {
        if with_world(|_| ()).is_none() {
            return false;
        }
        if !benilla_ui::script::run_pet_menu(lua, &verb) {
            warn!("a pet menu verb found no view to take it");
        }
        return true;
    }
    // `DoEmote`'s gates, play and send (`0x500980`, sent `0x500ab4`), `ConsoleExec`'s line
    // (`0x6082a9`) and a submitted line, each run inside its call as its own turn.
    if let ScriptCall::Emote(request) = call {
        return with_world(|world| {
            own_turn(world, |w| {
                crate::windows::chat::input::run_emote(w, request)
            })
        })
        .is_some();
    }
    if let ScriptCall::Console(line) = call {
        return with_world(|world| {
            own_turn(world, |w| {
                crate::windows::chat::input::run_console_line(w, line)
            })
        })
        .is_some();
    }
    if let ScriptCall::ChatLine(line) = call {
        return with_world(|world| {
            own_turn(world, |w| {
                crate::windows::chat::input::run_chat_line(w, &line)
            })
        })
        .is_some();
    }
    // A glue verb's act on the glue manager, its events fired before the verb returns (`0x4d8a30`, `0x4d98d0`, `0x4d9bd0`).
    if let ScriptCall::Glue(request) = call {
        let vm = UiScript::in_call(lua);
        return with_world(|world| {
            own_turn(world, |w| {
                crate::ui_host::script::glue_mgr::run_request(w, &vm, request);
            })
        })
        .is_some();
    }
    // A trade verb's gates and send inside the call (`0x522638`, `0x703cf0`, `0x703f50`, `0x7043c0`, `0x7040b0`, `0x704040`).
    if let ScriptCall::Trade(request) = call {
        return with_world(|world| {
            in_call_step(world, |w| crate::windows::trade::run_request(w, request))
        })
        .is_some();
    }
    // A guild bank verb's gates and send inside the call (`0x5a5886`, `0x5a5910`, `0x5a5b66`); a swap no host answered settles off its verdict (`0x5a53d3`, `0x5a5688`).
    if let ScriptCall::GuildBank(request) = call {
        let Some(verdict) = with_world(|world| {
            world
                .run_system_cached_with(crate::windows::guild_bank::decide, request)
                .ok()
        }) else {
            return false;
        };
        // With no bank state the gates leave nothing, and the verb still settles.
        let verdict = verdict.unwrap_or(benilla_ui::script::GuildBankVerdict::Nothing);
        UiScript::in_call(lua).settle_guild_bank(verdict);
        return true;
    }
    // `CMSG_SOCKET_GEMS` inside `AcceptSockets` (`0x5c50ab`).
    if let ScriptCall::SocketGems { item, gems } = call {
        return with_world(|world| crate::windows::socket::send_socket_gems(world, item, gems))
            .is_some();
    }
    // `CMSG_ITEM_REFUND` inside `ContainerRefundItemPurchase` (`0x5d92b3`).
    if let ScriptCall::ItemRefund(item) = call {
        return with_world(|world| crate::windows::socket::send_refund(world, item)).is_some();
    }
    // `CMSG_SUMMON_RESPONSE` inside `ConfirmSummon` (`0x51b0f1`) or `CancelSummon` (`0x51b17a`).
    if let ScriptCall::SummonAnswer(agree) = call {
        return with_world(|world| crate::windows::summon::answer(world, agree)).is_some();
    }
    // `UploadSettings()` (`0x511f90` -> `0x6b9c60`) and `DownloadSettings()` (`0x511fa0` -> `0x6b9ca0`).
    if let ScriptCall::UploadSettings = call {
        return with_world(crate::host::account_data::upload_settings).is_some();
    }
    if let ScriptCall::DownloadSettings = call {
        return with_world(crate::host::account_data::download_settings).is_some();
    }
    // `ReportBug` (`0x510930`) and `ReportSuggestion` (`0x510980`) -> `CMSG_BUG` (`0x6b22a0`).
    if let ScriptCall::ReportBug {
        suggestion,
        description,
        report,
    } = call
    {
        return with_world(|world| {
            let account = crate::host::local_state::account().filter(|a| !a.is_empty());
            let map = world
                .get_resource::<benilla_world::world_map::CurrentMap>()
                .map(|m| m.0);
            let directory = map.and_then(|m| {
                world
                    .get_resource::<benilla_assets::MapCatalogRes>()
                    .and_then(|c| c.0.directory(m).map(str::to_string))
            });
            let place = world
                .get_resource::<crate::player::Player>()
                .map(|p| (benilla_assets::coords::bevy_to_wow(p.pos), p.facing()));
            let content = bug_report_text(
                &BugReportMachine::read().lines(),
                &report,
                account.as_deref(),
                map.map(|m| (m, directory)),
                place,
            );
            if let Some(net) = world.get_resource::<benilla_session::net::NetCommands>() {
                let _ = net.0.send(benilla_session::net::ClientCommand::ReportBug {
                    suggestion,
                    content,
                    description,
                });
            }
        })
        .is_some();
    }
    // `ChangePlayerDifficulty(difficulty)` (`0x52e420` -> `0x52d8d0`).
    if let ScriptCall::ChangePlayerDifficulty(difficulty) = call {
        let mut vm = UiScript::in_call(lua);
        return with_world(|world| {
            crate::windows::transfer::change_player_difficulty(world, &mut vm, difficulty)
        })
        .is_some();
    }
    // A death verb sends, answers or uses its item inside the call (`0x51aab3`, `0x51b873`, `0x6d1d30`, `0x51ae30`, `0x51ae6d`).
    if let ScriptCall::Death(action) = call {
        return with_world(|world| crate::player::death::run_verb(world, action)).is_some();
    }
    // `UseInventoryItem`'s cursor legs inside the call (`0x5e8ab2`-`0x5e8ade`); a bind ends it.
    if let ScriptCall::UseInventoryItem(id) = call {
        let bound = with_world(|world| {
            crate::spell::targeting::on_held_record(world, |w| {
                crate::windows::items::worn_item_cursor(w, id)
            })
        });
        if bound == Some(true) {
            return true;
        }
    }
    // `DropItemOnUnit` inside the call (`0x51bdd0`: player equip/trade and pet feed).
    if let ScriptCall::DropItemOnUnit(token) = call {
        return with_world(|world| crate::windows::action::drop_item::drop_on_unit(world, token))
            .is_some();
    }
    // `SetHyperlink` on `trade:` (`0x62ddf3` -> `0x5de300`): opens the linked recipe book inside
    // the call.
    if let ScriptCall::SetTradeSkillLink(raw) = call {
        return with_world(|world| {
            in_call_step(world, |w| crate::windows::tradeskill::set_link(w, &raw))
        })
        .is_some();
    }
    // `Dismount()`'s send and the copy's drop or hold inside the call (`0x51d170` -> `0x7412e0`).
    if let ScriptCall::Dismount = call {
        return with_world(crate::windows::shapeshift::dismount).is_some();
    }
    // `SummonFriend(unit)` (`0x523260`): send selection to the friend when different (`0x5232cd`),
    // cast the book's summon-friend spell through `0x80da40` (`0x5232e1`), then restore selection
    // (`0x5232fb`).
    if let ScriptCall::SummonFriend {
        guid,
        spell,
        restore,
    } = call
    {
        return with_world(|world| {
            if restore.is_some() {
                if let Some(net) = world.get_resource::<benilla_session::net::NetCommands>() {
                    let _ = net
                        .0
                        .send(benilla_session::net::ClientCommand::SetSelection { guid });
                }
            }
            if spell != 0 {
                apply_generic(
                    world,
                    ScriptCall::CastSpell {
                        spell_id: spell,
                        at: benilla_ui::script::CastAt::Guid(guid),
                        via_book: false,
                    },
                );
            }
            if let Some(prev) = restore {
                if let Some(net) = world.get_resource::<benilla_session::net::NetCommands>() {
                    let _ = net
                        .0
                        .send(benilla_session::net::ClientCommand::SetSelection { guid: prev });
                }
            }
        })
        .is_some();
    }
    // The verbs that press off a queued intent: their drain, each press at its own step.
    if let ScriptCall::Press(verb) = call {
        return with_world(|world| press_verb(world, verb)).is_some();
    }
    let on_record = matches!(call, ScriptCall::SpellTargetUnit(_));
    let applied = with_world(|world| {
        if on_record {
            crate::spell::targeting::on_held_record(world, |w| apply_generic(w, call))
        } else {
            apply_generic(world, call)
        }
    })
    .flatten();
    match applied {
        None => false,
        Some(Applied::Done) => true,
        // The macro's lines run through the chat input, as if typed, each line's call applying
        // as the line runs (`0x564db0`, `0x564e5d`).
        Some(Applied::Macro(index)) => {
            if !crate::windows::macros::run_macro(&mut UiScript::in_call(lua), index) {
                debug!("ui_action: macro {index} is empty");
            }
            true
        }
    }
}

/// A call through [`apply_one`], with the selection setter's tail and rest around it.
fn apply_generic(world: &mut World, call: ScriptCall) -> Option<Applied> {
    // The setter's tail at the selection write (`0x524f38`-`0x524f54`), then its rest
    // (`0x524f59`-`0x524f98`), ahead of what the call raises after it: the cast's attack pick
    // selects before the send (`0x80d661`, `0x80b556`).
    step_then_fire(
        world,
        |world| {
            crate::target::hold_setter_rest(world, |world| {
                match world.run_system_cached_with(apply_one, call) {
                    Ok(applied) => Some(applied),
                    // The client's world (its loop and the selection) holds every applier's
                    // state: a call that cannot apply there fails a debug build rather than
                    // vanish; a test rig lending part of a world leaves it to the fixture's record.
                    Err(e)
                        if world.contains_resource::<crate::game_loop::IdleList>()
                            && world.contains_resource::<crate::target::Selection>() =>
                    {
                        step_ran::<Applied, _>(Err(e))
                    }
                    Err(_) => None,
                }
            })
        },
        |world, &(_, rest)| crate::target::setter_tail(world, rest),
    )
    .0
}

/// Run `step`, a host step that holds the lent `World`, inside the Lua call that reached it: it
/// raises nothing on the VM while it holds the `World` (a debug build fails one that does); its
/// signals, lines and a press's edges queue on the handler queue, and fire as it returns with the
/// `World` lent again, so a listener's own call applies nested.
pub(crate) fn in_call_step<R>(world: &mut World, step: impl FnOnce(&mut World) -> R) -> R {
    step_then_fire(world, step, |_, _| ())
}

/// Run `step`, which lends the `World` on for the Lua it runs, as its own turn inside the call that reached it: what it queues fires as it returns, an enclosing turn's queue set aside.
fn own_turn<R>(world: &mut World, step: impl FnOnce(&mut World) -> R) -> R {
    use crate::ui_host::script::live::UiEvents;
    let earlier = world.get_resource_or_init::<UiEvents>().set_aside();
    let out = step(world);
    crate::ui_host::script::live::fire_handler_events(world);
    world.resource_mut::<UiEvents>().put_back(earlier);
    out
}

/// [`in_call_step`], with `tail` run on the step's result after its borrows end and ahead of its
/// raises.
pub(crate) fn step_then_fire<R>(
    world: &mut World,
    step: impl FnOnce(&mut World) -> R,
    tail: impl FnOnce(&mut World, &R),
) -> R {
    use crate::ui_host::script::live::UiEvents;
    if world.get_non_send_resource::<UiScript>().is_none() {
        let out = step(world);
        tail(world, &out);
        return out;
    }
    // What an enclosing turn queued stays its own, fired by it.
    let earlier = world.get_resource_or_init::<UiEvents>().set_aside();
    let out = benilla_ui::script::world_loan::hold(|| step(world));
    tail(world, &out);
    // The step's raises with the `World` lent again, each last on its path or followed by its rest as a step (`0x5d8ad3`, `0x706feb`, `0x5216f0`, `0x80b556`, `0x806200`).
    crate::ui_host::script::live::fire_handler_events(world);
    world.resource_mut::<UiEvents>().put_back(earlier);
    out
}

/// A verb's press inside its call: the drain of the intents it queued, each press at its own step ([`press_step`]), so the line after the call reads what it armed.
fn press_verb(world: &mut World, verb: benilla_ui::script::VerbPress) {
    use benilla_ui::script::VerbPress;
    match verb {
        VerbPress::TradeSkill => crate::windows::tradeskill::press_trade_skill_casts(world),
    }
}

/// One press of an exclusive holder at its own step: its raises and edges fire with the `World` lent before the holder's next press, which reads what it armed (`0x80b556`, `0x80b583`); earlier queues stay set aside.
pub(crate) fn press_step<I, O, M, S>(world: &mut World, system: S, input: I::Inner<'_>) -> Option<O>
where
    I: bevy::ecs::system::SystemInput + 'static,
    O: 'static,
    S: IntoSystem<I, O, M> + 'static,
{
    use crate::ui_host::script::live::UiEvents;
    let earlier = world.get_resource_or_init::<UiEvents>().set_aside();
    let out = benilla_ui::script::world_loan::hold(|| {
        step_ran(world.run_system_cached_with(system, input))
    });
    crate::ui_host::script::live::fire_handler_events(world);
    world.resource_mut::<UiEvents>().put_back(earlier);
    out
}

/// A scheduled step that raises: `system` runs holding the `World`, and what it queued on the handler queue fires with the `World` lent as it returns, before any other system runs, as the event raise runs its listeners inside the raising code (`0x81b530`). A step whose parameters are absent (no window after a quit) is skipped silently, as the scheduler skips it.
pub(crate) fn raising_step<M, S>(world: &mut World, system: S)
where
    S: IntoSystem<(), (), M> + 'static,
{
    raising_step_out(world, system);
}

/// [`raising_step`], with the step's output once its raises fired; `None` where it was skipped.
pub(crate) fn raising_step_out<O, M, S>(world: &mut World, system: S) -> Option<O>
where
    O: 'static,
    S: IntoSystem<(), O, M> + 'static,
{
    let out = match world.run_system_cached(system) {
        Err(bevy::ecs::system::RegisteredSystemError::Skipped(_)) => return None,
        ran => step_ran(ran),
    };
    crate::ui_host::script::live::fire_handler_events(world);
    out
}

/// [`raising_step_out`] with an input the step takes.
pub(crate) fn raising_step_out_with<I, O, M, S>(
    world: &mut World,
    system: S,
    input: I::Inner<'_>,
) -> Option<O>
where
    I: bevy::ecs::system::SystemInput + 'static,
    O: 'static,
    S: IntoSystem<I, O, M> + 'static,
{
    let out = match world.run_system_cached_with(system, input) {
        Err(bevy::ecs::system::RegisteredSystemError::Skipped(_)) => return None,
        ran => step_ran(ran),
    };
    crate::ui_host::script::live::fire_handler_events(world);
    out
}

/// Answer a verb's ask inside the Lua call that made it, over the lent `World`; `None` in a world without the state it reads (a test's partial world), where the verb acts on nothing. A gate or a filing raises nothing here, and the verb signals what the answer leaves; the bind dialogs' answers run step by step, each raise fired at its own (`0x6e0273`, `0x6e02cd`).
pub(crate) fn answer_in_call(
    lua: &mlua::Lua,
    ask: &benilla_ui::script::HostAsk,
) -> Option<benilla_ui::script::HostAnswer> {
    let answer = answer_step(lua, ask);
    // The CVar writes the step made fire and reach the mirror before the call goes on (`0x7668c0`).
    if answer.is_some() {
        crate::ui_host::script::safe_world::with_world(|world| {
            crate::host::cvars::after_host_step(world, lua);
        });
    }
    answer
}

/// [`answer_in_call`]'s step.
fn answer_step(
    lua: &mlua::Lua,
    ask: &benilla_ui::script::HostAsk,
) -> Option<benilla_ui::script::HostAnswer> {
    use benilla_ui::script::{HostAnswer, HostAsk};
    // A text through the masker, which self-gates on its CVar.
    if let HostAsk::MaskProfanity(text) = ask {
        let mut text = text.clone();
        crate::ui_host::script::safe_world::with_world(|world| {
            crate::ui_host::text_filter::mask_in_world(world, &mut text);
        });
        return Some(HostAnswer::Masked(text));
    }
    // The mouse walk's Minimap track update, whose tooltip handlers run with no borrow held.
    if let HostAsk::MinimapTrack(track) = ask {
        crate::windows::minimap::blips::track_update(lua, *track);
        return Some(HostAnswer::Done);
    }
    // The world frame's exit, whose plate fade runs with no borrow held.
    if matches!(ask, HostAsk::WorldFrameExit) {
        crate::windows::tooltip::world_frame_exit(lua);
        return Some(HostAnswer::Done);
    }
    crate::ui_host::script::safe_world::with_world(|world| {
        match ask.clone() {
            HostAsk::GuildBank(request) => world
                .run_system_cached_with(crate::windows::guild_bank::decide, request)
                .ok()
                .map(HostAnswer::GuildBank),
            HostAsk::BindSwap(mv) => world
                .run_system_cached_with(crate::windows::bind_confirm::file_swap, mv)
                .ok()
                .map(HostAnswer::BindIndex),
            HostAsk::BindAutoEquip { bag, slot } => world
                .run_system_cached_with(crate::windows::bind_confirm::file_auto_equip, (bag, slot))
                .ok()
                .flatten()
                .map(HostAnswer::BindIndex),
            // The display's chat arm runs the chat add inside the call (`0x52183c` -> `0x509dd0`);
            // what an enclosing turn queued stays its own.
            HostAsk::ChatLine { chat_type, text } => {
                let earlier = world
                    .get_resource_or_init::<crate::ui_host::script::live::UiEvents>()
                    .set_aside();
                crate::windows::chat::add_chat_line_in_call(world, chat_type, text);
                crate::ui_host::script::live::fire_handler_events(world);
                world
                    .resource_mut::<crate::ui_host::script::live::UiEvents>()
                    .put_back(earlier);
                Some(HostAnswer::Done)
            }
            // The word's autorun bit, read at the call (`0x5fc198`), as this pass's syncs left it.
            HostAsk::Autorun => Some(
                if world
                    .get_resource::<crate::player::Player>()
                    .is_some_and(|p| p.autorun)
                {
                    HostAnswer::Done
                } else {
                    HostAnswer::Declined
                },
            ),
            // The active player's object, read at the call (`0x4d3790` -> `0x4d4db0`).
            HostAsk::ActivePlayer => Some(
                if world
                    .query_filtered::<(), (
                        With<benilla_session::net::ObjectStore>,
                        With<benilla_session::net::SelfPlayer>,
                    )>()
                    .iter(world)
                    .next()
                    .is_some()
                {
                    HostAnswer::Done
                } else {
                    HostAnswer::Declined
                },
            ),
            // `SendChatMessage` past its argument reads, every line it adds added in the call
            // (`0x50d170`).
            // What an enclosing turn queued stays its own.
            HostAsk::ChatSend(send) => {
                let earlier = world
                    .get_resource_or_init::<crate::ui_host::script::live::UiEvents>()
                    .set_aside();
                let refused = crate::windows::chat::input::send_chat_message(
                    world,
                    &UiScript::in_call(lua),
                    send,
                );
                crate::ui_host::script::live::fire_handler_events(world);
                world
                    .resource_mut::<crate::ui_host::script::live::UiEvents>()
                    .put_back(earlier);
                Some(refused.map_or(HostAnswer::Done, HostAnswer::LuaError))
            }
            // A channel verb's send inside its call.
            HostAsk::Channel(cmd) => {
                let earlier = world
                    .get_resource_or_init::<crate::ui_host::script::live::UiEvents>()
                    .set_aside();
                // The calling VM's handle: the world-entry load runs its addons with the VM out of the
                // `World`, and their joins claim and send as any other's (`0x507c47`, `0x507cc1`).
                let went_on = crate::windows::chat::input::run_channel_command(
                    world,
                    UiScript::in_call(lua),
                    cmd,
                );
                crate::ui_host::script::live::fire_handler_events(world);
                world
                    .resource_mut::<crate::ui_host::script::live::UiEvents>()
                    .put_back(earlier);
                Some(if went_on {
                    HostAnswer::Done
                } else {
                    HostAnswer::Declined
                })
            }
            // The join's profanity test on its typed name, its line shown in the call (`0x50d9c7`,
            // `0x50d9d8`).
            HostAsk::ProfaneChannelName(name) => Some(
                if crate::windows::chat::input::refuse_profane_channel_name(
                    world,
                    &UiScript::in_call(lua),
                    &name,
                ) {
                    HostAnswer::Declined
                } else {
                    HostAnswer::Done
                },
            ),
            // `guildRecruitmentChannel`'s callback inside its `SetCVar` (`0x51275f` -> `0x508260`).
            HostAsk::GuildRecruitmentMode(mode) => {
                let earlier = world
                    .get_resource_or_init::<crate::ui_host::script::live::UiEvents>()
                    .set_aside();
                crate::windows::chat::set_guild_recruitment_mode(
                    world,
                    &mut UiScript::in_call(lua),
                    mode,
                );
                crate::ui_host::script::live::fire_handler_events(world);
                world
                    .resource_mut::<crate::ui_host::script::live::UiEvents>()
                    .put_back(earlier);
                Some(HostAnswer::Done)
            }
            // `SendAddonMessage`'s packet (`0x50071f`).
            HostAsk::AddonSend(send) => {
                crate::windows::chat::input::send_addon_message(world, send);
                Some(HostAnswer::Done)
            }
            // `InteractUnit(unitToken[, exactMatch])` (`0x527f00` -> `0x5277b0`): resolves the target
            // object and runs the world right-click (select + interact) inside the call.
            HostAsk::InteractUnit { unit, exact } => {
                match crate::target::resolve_interact_unit(
                    world,
                    UiScript::in_call(lua),
                    unit,
                    exact,
                ) {
                    crate::target::InteractResolve::NoActivePlayer => Some(HostAnswer::Done),
                    crate::target::InteractResolve::Target(None) => Some(HostAnswer::Declined),
                    crate::target::InteractResolve::Target(Some(entity)) => {
                        step_then_fire(
                            world,
                            |world| {
                                crate::target::hold_setter_rest(world, |world| {
                                    crate::target::right_click_entity_in_call(world, entity);
                                })
                            },
                            |world, &(_, rest)| crate::target::setter_tail(world, rest),
                        );
                        Some(HostAnswer::Done)
                    }
                }
            }
            // Answered above, outside the borrow.
            HostAsk::MinimapTrack(_) | HostAsk::WorldFrameExit | HostAsk::MaskProfanity(_) => None,
        }
    })
    .flatten()
}

/// A verb or host step the client's VM ran with nothing lent, which 12340 runs inside its call on
/// its one Lua state (loaded at `0x81acc9`): lost, a hard failure in a debug build.
pub(crate) fn lost_verb(what: &str) {
    step_ran::<(), _>(Err(format!("a verb ran with no World lent: {what}")));
}

/// A press that did not run drops its whole press silently: a hard failure in a debug build.
pub(crate) fn step_ran<O, E: std::fmt::Display>(ran: Result<O, E>) -> Option<O> {
    match ran {
        Ok(out) => Some(out),
        Err(e) if cfg!(debug_assertions) => panic!("a press or handler step did not run: {e}"),
        Err(e) => {
            warn!("a press or handler step did not run: {e}");
            None
        }
    }
}

/// Apply one call in its owner's applier; its raises and edges queue on `ui` for the caller to fire once its borrows end.
#[allow(clippy::type_complexity)] // the appliers, one per owner of the state a call touches
fn apply_one(
    In(call): In<ScriptCall>,
    (mut script, merchant, mut ui, player): (
        NonSendMut<UiScript>,
        Option<Res<crate::windows::merchant::MerchantOpen>>,
        ResMut<crate::ui_host::script::live::UiEvents>,
        Option<Res<crate::player::Player>>,
    ),
    mut appliers: ParamSet<(
        crate::target::ScriptSelect,
        crate::spell::ScriptCursor,
        crate::spell::SelfCancel,
        crate::spell::ScriptCast,
        crate::windows::action::ActionPress,
        crate::windows::items::ScriptItemUse,
        crate::windows::pet::PetPress,
        crate::windows::action::AttackPress,
    )>,
) -> Applied {
    let script = &mut *script;
    let ui = &mut StepSink(&mut ui);
    let mut applied = Applied::Done;
    {
        match call {
            ScriptCall::Select(request) => appliers.p0().select(request, script, ui.0),
            ScriptCall::TargetByName { name, exact } => {
                appliers.p0().target_by_name(&name, exact, ui.0);
            }
            ScriptCall::TargetNearest { mode, reverse } => {
                appliers.p0().target_nearest(mode, reverse, ui.0);
            }
            ScriptCall::TargetDirection {
                facing,
                cone,
                enemy,
            } => {
                appliers.p0().target_direction(facing, cone, enemy, ui.0);
            }
            ScriptCall::TargetDirectionFinished => {
                appliers.p0().target_direction_finished();
            }
            ScriptCall::TargetTotem(slot) => {
                appliers.p0().target_totem(slot, ui.0);
            }
            ScriptCall::TargetLastTarget => appliers.p0().target_last_target(ui.0),
            ScriptCall::ClearTarget => appliers.p0().clear_target(ui.0),
            ScriptCall::AttackTarget => appliers.p7().attack_target(ui),
            ScriptCall::StartAttack { unit: None, .. } => appliers.p7().start_attack(ui),
            ScriptCall::StartAttack {
                unit: Some(unit),
                exact,
            } => {
                let named = appliers.p0().attack_unit(&unit, exact, script);
                if appliers.p7().may_start(ui) {
                    match named {
                        Some((entity, guid)) => {
                            appliers.p0().select_for_attack(entity, guid, ui.0);
                            appliers.p7().swing_at_selection(ui);
                        }
                        None => crate::windows::action::AttackPress::no_attack_target(ui),
                    }
                }
            }
            ScriptCall::StopAttack => appliers.p7().stop_attack(ui),
            ScriptCall::CancelShapeshiftForm => {
                crate::windows::shapeshift::cancel_form(&mut appliers.p3());
            }
            ScriptCall::SpellTargetUnit(token) => {
                appliers.p1().spell_target_unit(&token, script);
            }
            ScriptCall::SpellStopTargeting => appliers.p1().stop_targeting(),
            ScriptCall::PlaceGlyph { socket, verdict } => {
                appliers.p1().place_glyph(socket, verdict);
            }
            ScriptCall::SpellStopCasting => appliers.p2().stop_casting(),
            // Only the active player steering itself (`0x5faa70`-`0x5faa81`); a jump's abort is
            // skipped while swimming or flying (`0x5fbfed`).
            ScriptCall::CancelByMovement { unless_afloat } => {
                if player.as_ref().is_some_and(|p| {
                    p.foreign_mover.is_none() && !(unless_afloat && (p.swimming || p.flying))
                }) {
                    appliers.p2().cancel_by_movement();
                }
            }
            ScriptCall::CastSpell {
                spell_id,
                at,
                via_book,
            } => {
                if crate::windows::spellbook::cast_spell(
                    &mut appliers.p3(),
                    spell_id,
                    at,
                    via_book,
                    script,
                ) {
                    appliers.p7().attack_target(ui);
                }
            }
            ScriptCall::CastShapeshiftForm(spell_id) => {
                crate::windows::shapeshift::cast_form(&mut appliers.p3(), spell_id);
            }
            ScriptCall::Stuck => {
                let mut cast = appliers.p3();
                let spell_id = cast
                    .ladder
                    .spells
                    .as_deref()
                    .zip(cast.ladder.actions.as_deref())
                    .and_then(|(s, a)| {
                        s.learned_with_effect(
                            &a.spells,
                            crate::windows::gm_ticket::SPELL_EFFECT_STUCK,
                        )
                    })
                    .unwrap_or(0);
                if spell_id != 0 {
                    crate::windows::spellbook::cast_spell(
                        &mut cast,
                        spell_id,
                        benilla_ui::script::CastAt::Selection,
                        false,
                        script,
                    );
                }
            }
            ScriptCall::UseAction(press) => {
                match crate::windows::action::use_action(&mut appliers.p4(), script, ui.0, press) {
                    crate::windows::action::UseOutcome::Done => {}
                    crate::windows::action::UseOutcome::Macro(index) => {
                        applied = Applied::Macro(index)
                    }
                    crate::windows::action::UseOutcome::Attack => appliers.p7().attack_target(ui),
                    // A pet-action slot sends the pet bar's action, at no unit (`0x5ac000` →
                    // `0x5d4210`).
                    crate::windows::action::UseOutcome::PetAction(index) => {
                        // The pet arm sends a word that holds anything, then runs the bar's
                        // selection signal (`0x5abe32`).
                        let held = appliers
                            .p6()
                            .bar()
                            .spells
                            .bar
                            .get(index as usize)
                            .is_some_and(|w| !w.is_empty());
                        let out = pet_press(&mut appliers.p6(), ui, |p, s| {
                            p.press_slot(index + 1, None, s)
                        });
                        cast_as_pet(&mut appliers.p3(), out);
                        if held {
                            appliers.p3().ladder.press.defer(ui.0);
                            // The click after the send (`0x5abe25`), ahead of the selection signal.
                            crate::windows::action::signals::SignalSink::sound(ui, PET_PRESS_KIT);
                            appliers.p3().ladder.ecs.queue(|world: &mut World| {
                                world
                                    .get_resource_or_init::<crate::ui_host::script::live::UiEvents>(
                                    )
                                    .fire("ACTIONBAR_UPDATE_STATE", Vec::new());
                            });
                        }
                    }
                }
            }
            // Applied by the caller, which holds no borrow for its view write.
            ScriptCall::Press(_)
            | ScriptCall::Dismount
            | ScriptCall::SummonFriend { .. }
            | ScriptCall::Death(_)
            | ScriptCall::DropItemOnUnit(_)
            | ScriptCall::SetTradeSkillLink(_)
            | ScriptCall::ItemPick(_)
            | ScriptCall::Binding(_)
            | ScriptCall::MoverResync
            | ScriptCall::Mouselook(_)
            | ScriptCall::Loot(_)
            | ScriptCall::Bag(_)
            | ScriptCall::Party(_)
            | ScriptCall::Social(_)
            | ScriptCall::Lfg(_)
            | ScriptCall::Guild(_)
            | ScriptCall::Duel(_)
            | ScriptCall::Battlefield(_)
            | ScriptCall::ArenaTeam(_)
            | ScriptCall::Quest(_)
            | ScriptCall::Follow(_)
            | ScriptCall::Vehicle(_)
            | ScriptCall::Session(_)
            | ScriptCall::GameMovieFinished
            | ScriptCall::Screenshot
            | ScriptCall::Calendar(_)
            | ScriptCall::Sound(_)
            | ScriptCall::Music(_)
            | ScriptCall::RestartSound
            | ScriptCall::CameraView(_)
            | ScriptCall::CvarSet { .. }
            | ScriptCall::CvarRegister { .. }
            | ScriptCall::RestartGx
            | ScriptCall::CancelAura(_)
            | ScriptCall::CancelTempEnchant(_)
            | ScriptCall::EquipmentSet(_)
            | ScriptCall::PetMenu(_)
            | ScriptCall::Emote(_)
            | ScriptCall::Console(_)
            | ScriptCall::ChatLine(_)
            | ScriptCall::Glue(_)
            | ScriptCall::Trade(_)
            | ScriptCall::GuildBank(_)
            | ScriptCall::SocketGems { .. }
            | ScriptCall::ItemRefund(_)
            | ScriptCall::SummonAnswer(_)
            | ScriptCall::UploadSettings
            | ScriptCall::DownloadSettings
            | ScriptCall::ReportBug { .. }
            | ScriptCall::ChangePlayerDifficulty(_) => {}
            ScriptCall::UseItem { bag, slot } => appliers.p5().use_item(ui.0, bag, slot),
            ScriptCall::InteractObject(guid) => appliers.p0().interact_object(guid, ui.0),
            ScriptCall::UseContainerItem { bag, slot } => {
                // The vendor the bag click sells to (`0xbfa3e8`).
                let vendor = merchant.as_ref().and_then(|m| m.vendor);
                appliers.p5().use_container_item(ui.0, bag, slot, vendor);
            }
            ScriptCall::UseInventoryItem(id) => appliers.p5().use_inventory_item(ui.0, id),
            ScriptCall::UseItemAt { bag, slot, at } => {
                let cast = appliers.p3();
                // A refused token uses nothing (`0x51cd91`).
                if let Some(aim) =
                    cast.targeting
                        .aim(&cast.tokens, &at, crate::windows::unit::VmUnits::of(script))
                {
                    appliers.p5().use_item_at(ui.0, bag, slot, aim);
                }
            }
            ScriptCall::EquipItem { bag, slot, dst } => {
                appliers.p5().equip_item(ui.0, bag, slot, dst);
            }
            ScriptCall::CastPetSpell {
                spell_id,
                at,
                via_book,
            } => {
                let aim = {
                    let cast = appliers.p3();
                    cast.targeting
                        .aim(&cast.tokens, &at, crate::windows::unit::VmUnits::of(script))
                };
                // A refused token casts nothing (`0x540383`, `0x53e0d3`).
                if let Some(aim) = aim {
                    let out = pet_press(&mut appliers.p6(), ui, |p, s| {
                        crate::windows::pet_book::cast_pet_spell(p, spell_id, aim, via_book, s)
                    });
                    cast_as_pet(&mut appliers.p3(), out);
                }
            }
            ScriptCall::PetAction { slot, unit } => {
                let at = unit.map(|u| appliers.p0().pet_action_guid(&u, script));
                // A string that is no unit makes no press (`0x5d68d2`).
                if at != Some(None) {
                    let at = at.flatten();
                    // An empty slot queues no action.
                    let (pet, held) = {
                        let press = appliers.p6();
                        let spells = &press.bar().spells;
                        let word = (slot as usize)
                            .checked_sub(1)
                            .and_then(|i| spells.bar.get(i));
                        (spells.pet_guid != 0, word.is_some_and(|w| !w.is_empty()))
                    };
                    if held {
                        let out =
                            pet_press(&mut appliers.p6(), ui, |p, s| p.press_slot(slot, at, s));
                        cast_as_pet(&mut appliers.p3(), out);
                    }
                    if pet {
                        // The click after the send, whatever the slot holds (`0x5d68e8`).
                        appliers.p3().ladder.press.defer(ui.0);
                        crate::windows::action::signals::SignalSink::sound(ui, PET_PRESS_KIT);
                    }
                }
            }
            ScriptCall::PetOrder(packed) => {
                let out = pet_press(&mut appliers.p6(), ui, |p, s| p.order(packed, s));
                cast_as_pet(&mut appliers.p3(), out);
            }
            ScriptCall::PetAttack { unit, exact } => {
                let guid = appliers.p0().pet_attack_guid(&unit, exact, script);
                let out = pet_press(&mut appliers.p6(), ui, |p, s| p.attack_at(guid, s));
                cast_as_pet(&mut appliers.p3(), out);
            }
            // A fixture's record of a verb run with no host lent, which no applier takes.
            #[allow(unreachable_patterns)] // the player build has none of them
            _ => {}
        }
        // A harness without the press's step queue holds the attack pick here; with it, the pick and the rungs below it are steps of their own ([`crate::spell::attack_pick_step`]).
        if let Some(held) = appliers.p3().ladder.take_held() {
            if let Some(unit) = appliers.p7().pick_for_cast(held, ui) {
                let mut cast = appliers.p3();
                let ctx = match held.pet {
                    Some(pet) => cast
                        .targeting
                        .pet_context(pet, Some(unit), held.owner_casts),
                    None => cast
                        .targeting
                        .context_at(crate::spell::cast_target::Aim::Unit(unit)),
                };
                cast.ladder.resume_after_pick(held, &ctx);
            }
        }
        // A press's cast-bar edges, queued in turn for the caller to fire as the call returns
        // (`0x80b556`, `0x806200`); the cancel's share the ladder's queue.
        appliers.p3().ladder.press.defer(ui.0);
    }
    applied
}

/// The click of a pet press on the main bar or through `CastPetAction` (`0xa166a4`).
const PET_PRESS_KIT: &str = "GAMEABILITYACTIVATE";

/// An applier's sink over the handler queue: its signals and lines queue, a line for the VM's own message display
/// (`0x5216f0`), to fire once the applier's borrows end.
pub(crate) struct StepSink<'a>(pub(crate) &'a mut crate::ui_host::script::live::UiEvents);

impl crate::windows::action::signals::SignalSink for StepSink<'_> {
    fn signal(&mut self, event: &'static str) {
        self.0.fire(event, Vec::new());
    }

    fn fire(&mut self, event: &'static str, args: Vec<benilla_ui::script::ScriptValue>) {
        self.0.fire(event, args);
    }

    fn unlock_item(&mut self, guid: u64) {
        crate::windows::action::signals::SignalSink::unlock_item(self.0, guid);
    }

    fn ready_game_object(&mut self, guid: u64) {
        crate::windows::action::signals::SignalSink::ready_game_object(self.0, guid);
    }

    fn loot_repicks(&mut self) {
        crate::windows::action::signals::SignalSink::loot_repicks(self.0);
    }

    fn sound(&mut self, kit: &'static str) {
        crate::windows::action::signals::SignalSink::sound(self.0, kit);
    }

    fn item_pickup(&mut self, display_id: u32) {
        crate::windows::action::signals::SignalSink::item_pickup(self.0, display_id);
    }

    fn line(&mut self, line: benilla_ui::frames::action::errors::UiError) {
        self.0
            .write(move |script| crate::windows::action::signals::SignalSink::line(script, line));
    }

    fn cancel_auto_repeat_records(&mut self, spell_id: u32, except: Option<(u32, u8)>) -> bool {
        crate::windows::action::signals::SignalSink::cancel_auto_repeat_records(
            self.0, spell_id, except,
        )
    }
}

/// A pet press, then the `PET_BAR_UPDATE`s its latch raised (`0x5d4530`) and what its cooldown start made (`0x805d70`): an on-hold start's usable update (`0x805ed1`), then the pet's cooldown flush (`0x805eda`), in turn on `ui` as the press returns; its `CMSG_PET_ACTION` after their listeners (`0x5d4556`).
pub(crate) fn pet_press(
    press: &mut crate::windows::pet::PetPress,
    ui: &mut StepSink,
    f: impl FnOnce(
        &mut crate::windows::pet::PetPress,
        &mut dyn crate::windows::action::signals::SignalSink,
    ) -> crate::windows::pet::PetCast,
) -> crate::windows::pet::PetCast {
    let at = |press: &crate::windows::pet::PetPress| {
        let bar = press.bar();
        (bar.bar_signals, bar.cooldowns.generation)
    };
    let (signals, generation) = at(press);
    let out = f(press, ui);
    let (now_signals, now_generation) = at(press);
    if now_generation != generation {
        press.cooldown_start_in_turn(ui.0);
    }
    crate::windows::pet::bar_signals_in_turn(ui.0, signals, now_signals);
    if let crate::windows::pet::PetCast::Send {
        packed,
        target_guid,
    } = out
    {
        ui.0.world(move |w| {
            if let (Some(bar), Some(c)) = (
                w.get_resource::<crate::windows::pet::PetBar>(),
                w.get_resource::<benilla_session::net::NetCommands>(),
            ) {
                crate::windows::pet::send_pet_action(bar, c, packed, target_guid);
            }
        });
        return crate::windows::pet::PetCast::Done;
    }
    out
}

/// The unit right-click's Attack order for the unit we possess (`0x7315d4` -> `0x5d4620`), `guid`
/// passed as it is.
pub(crate) fn order_pet_attack(world: &mut World, guid: u64) {
    step_ran(world.run_system_cached_with(order_pet_attack_step, guid));
    crate::ui_host::script::live::fire_handler_events(world);
}

fn order_pet_attack_step(
    In(guid): In<u64>,
    mut press: crate::windows::pet::PetPress,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    pet_press(&mut press, &mut StepSink(&mut ui), |p, s| {
        p.attack_at(guid, s)
    });
}

/// A pet press that forked to the cast ladder (`0x5d445a`): run it with the pet as caster.
fn cast_as_pet(cast: &mut crate::spell::ScriptCast, out: crate::windows::pet::PetCast) {
    if let crate::windows::pet::PetCast::CastAsPet {
        pet_guid,
        spell_id,
        target_guid,
    } = out
    {
        let target = (target_guid != 0).then_some(target_guid);
        let owner_casts = crate::spell::owner_casts(
            cast.ladder
                .spells
                .as_ref()
                .and_then(|s| s.catalog.get(spell_id)),
        );
        let ctx = cast.targeting.pet_context(pet_guid, target, owner_casts);
        cast.ladder.send_pet(spell_id, &ctx, pet_guid);
    }
}

/// A test rig's seam: the calls its chunk made with no `World` lent, which the fixture recorded
/// ([`UiScript::take_script_calls`]), each through the in-call applier with the `World` lent, in
/// call order; one this world has no state for stays on the record with those behind it, and one
/// that acts only inside its own lent call (a send, a cursor write, a model file) is dropped. The
/// app has no such step: every call into Lua lends the `World`.
#[cfg(test)]
pub(crate) fn apply_recorded_calls(world: &mut World) {
    crate::ui_host::script::safe_world::lend(world, |script| {
        let lua = script.lua().clone();
        let mut calls = script.take_script_calls().into_iter();
        while let Some(call) = calls.next() {
            if matches!(
                call,
                ScriptCall::ChatSend(..)
                    | ScriptCall::AddonSend(..)
                    | ScriptCall::Send(..)
                    | ScriptCall::Merchant(..)
                    | ScriptCall::Mail(..)
                    | ScriptCall::Auction(..)
                    | ScriptCall::ActionWord { .. }
                    | ScriptCall::Cursor(..)
                    | ScriptCall::ModelFile(..)
                    | ScriptCall::Channel(..)
            ) {
                continue;
            }
            if !apply_in_call(&lua, call.clone()) {
                let mut left = vec![call];
                left.extend(calls);
                script.requeue_script_calls(left);
                break;
            }
        }
    });
}

/// Apply every recorded call front to back through `apply`, the calls one records ahead of the
/// next, as a call applies inside the call that made it.
#[cfg(test)]
pub(crate) fn in_call_order(
    script: &mut UiScript,
    mut apply: impl FnMut(&mut UiScript, ScriptCall),
) {
    let mut queue: std::collections::VecDeque<ScriptCall> = script.take_script_calls().into();
    while let Some(call) = queue.pop_front() {
        apply(script, call);
        for call in script.take_script_calls().into_iter().rev() {
            queue.push_front(call);
        }
    }
}

#[cfg(test)]
mod frame_tests;

#[cfg(test)]
pub(crate) mod raise_step_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spell::CastCommit;
    use crate::target::Selection;
    use benilla_protocol::messages::{
        ActionButton, GroupMemberEntry, ACTION_KIND_MACRO, ACTION_KIND_SPELL,
    };
    use benilla_session::net::{
        ClientCommand, Guid, GuidIndex, NetCommands, ObjectStore, SelfGuid, SelfPlayer,
    };
    use benilla_ui::script::{SpellBookState, SpellSlotView, SpellTabView};
    use crossbeam_channel::Receiver;

    const ME: u64 = 0x10;
    /// The unit selected before the script runs.
    const OLD: u64 = 0x21;
    /// `party1`, the unit the script selects.
    const NEW: u64 = 0x22;
    /// Not in the (absent) spell catalog, so the cast's wire target is the selection as it stands.
    const HEAL: u32 = 2050;
    /// A mob the TAB scan can pick: it alone carries a `NetEntity`.
    const MOB: u64 = 0x31;
    /// `UNIT_FIELD_FACTIONTEMPLATE`, `UNIT_FIELD_HEALTH`, `UNIT_FIELD_FLAGS`.
    const TEMPLATE: u16 = benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE;
    const HEALTH: u16 = benilla_protocol::field::FIELD_UNIT_HEALTH;
    const FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_FLAGS;
    /// The fixture's templates: ours (group 1, friendly toward group 2, enemy of group 4), a
    /// friendly NPC's (group 2) and a hostile mob's (group 4).
    const OURS: u32 = 1;
    const FRIEND: u32 = 2;
    const FOE: u32 = 3;

    /// A press step whose system cannot run loses its whole press (its send, its GCD arm): a debug build fails on it.
    #[test]
    #[should_panic(expected = "a press or handler step did not run")]
    fn a_press_step_that_cannot_run_fails_loudly() {
        #[derive(Resource)]
        struct Absent;
        let mut world = World::new();
        press_step(&mut world, |_: In<()>, _: Res<Absent>| {}, ());
    }

    /// A scheduled step whose `Single` matches nothing (the window gone after a quit) is skipped silently, as the scheduler skips it.
    #[test]
    fn a_raising_step_with_no_window_is_skipped_silently() {
        #[derive(Component)]
        struct Window;
        #[derive(Resource, Default)]
        struct Ran(bool);
        let mut world = World::new();
        world.init_resource::<Ran>();
        raising_step(&mut world, |_: Single<&Window>, mut ran: ResMut<Ran>| {
            ran.0 = true
        });
        assert!(!world.resource::<Ran>().0);
        world.spawn(Window);
        raising_step(&mut world, |_: Single<&Window>, mut ran: ResMut<Ran>| {
            ran.0 = true
        });
        assert!(world.resource::<Ran>().0);
    }

    struct Frame {
        app: App,
        rx: Receiver<ClientCommand>,
    }

    /// The whole client, headless, with us, `OLD` (selected when `selected`) and `NEW` as
    /// `party1`, and a VM whose book holds Heal.
    fn frame(selected: bool) -> Frame {
        let mut app = crate::game_plugins::schedule_tests::headless_client();
        let (tx, rx) = crossbeam_channel::unbounded();
        app.insert_resource(NetCommands(tx));
        let world = app.world_mut();
        // Fields 22 health and 28 max health: every unit is alive.
        let unit = |guid: u64, x: f32| {
            (
                Guid(guid),
                Transform::from_xyz(x, 0.0, 0.0),
                GlobalTransform::from_translation(Vec3::new(x, 0.0, 0.0)),
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                ])),
            )
        };
        // We are a player (`OBJECT_FIELD_TYPE` 0x19, `UNIT_FLAG_PVP_ATTACKABLE`), which selects The
        // attack check's player arm: with no `FactionTemplate.dbc` a plain unit is attackable.
        let me = world.spawn((SelfPlayer, unit(ME, 0.0))).id();
        world
            .entity_mut(me)
            .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8),
            ])));
        let old = world.spawn(unit(OLD, 5.0)).id();
        let new = world.spawn(unit(NEW, 6.0)).id();
        let index = &mut world.resource_mut::<GuidIndex>().0;
        index.insert(ME, me);
        index.insert(OLD, old);
        index.insert(NEW, new);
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
        if selected {
            *world.resource_mut::<Selection>() = Selection {
                target: Some(old),
                guid: Some(OLD),
                ..Default::default()
            };
        }
        let mut script = UiScript::new().expect("a VM");
        world.insert_resource(crate::windows::spellbook::SpellBook::of(SpellBookState {
            tabs: vec![SpellTabView {
                name: "Holy".into(),
                texture: None,
                offset: 0,
                num_spells: 1,
            }],
            slots: vec![SpellSlotView {
                spell_id: HEAL,
                name: "Heal".into(),
                ..Default::default()
            }],
            ..Default::default()
        }));
        if selected {
            // The frame's unit snapshot, as the feed pushed it before the input pass.
            script.set_unit(
                "target",
                Some(benilla_ui::script::UnitState {
                    exists: true,
                    ..Default::default()
                }),
            );
        }
        world.insert_non_send_resource(script);
        Frame { app, rx }
    }

    /// Run `lua` in the VM with the `World` lent: each call applies inside it.
    fn run(f: &mut Frame, lua: &str) {
        crate::ui_host::script::live::with_live_world(f.app.world_mut(), |s| {
            s.run(lua).expect("the script runs")
        })
        .expect("the frame's VM");
    }

    /// The `CMSG_CAST_SPELL`s sent, as `(spell, target)`.
    fn casts(f: &Frame) -> Vec<(u32, Option<u64>)> {
        f.rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::CastSpell {
                    spell_id, target, ..
                } => Some((spell_id, target)),
                _ => None,
            })
            .collect()
    }

    fn selected(f: &Frame) -> Option<u64> {
        f.app.world().resource::<Selection>().guid
    }

    /// `MOB` at 3 yd, alive, with `fields` over its health.
    fn spawn_mob(f: &mut Frame, fields: &[(u16, u32)]) {
        let world = f.app.world_mut();
        let mut pairs = vec![
            (HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
        ];
        pairs.extend_from_slice(fields);
        let mob = world
            .spawn((
                Guid(MOB),
                benilla_session::net::NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                Transform::from_xyz(3.0, 0.0, 0.0),
                GlobalTransform::from_translation(Vec3::new(3.0, 0.0, 0.0)),
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&pairs)),
            ))
            .id();
        world.resource_mut::<GuidIndex>().0.insert(MOB, mob);
    }

    /// Give the world a faction table, us [`OURS`] and `OLD` the `old` template with `fields`
    /// over it.
    fn with_factions(f: &mut Frame, old: u32, fields: &[(u16, u32)]) {
        use benilla_formats::{FactionCatalog, FactionTemplate};
        use std::collections::HashMap;
        let tpl = |faction, group_mask, friend_group_mask, enemy_group_mask| FactionTemplate {
            faction,
            group_mask,
            friend_group_mask,
            enemy_group_mask,
            enemies: [0; 4],
            friends: [0; 4],
        };
        let world = f.app.world_mut();
        world.insert_resource(crate::target::Factions::from_catalog(
            FactionCatalog::from_rows(
                HashMap::from([
                    (OURS, tpl(OURS, 1, 2, 4)),
                    (FRIEND, tpl(FRIEND, 2, 0, 0)),
                    (FOE, tpl(FOE, 4, 0, 0)),
                ]),
                HashMap::new(),
            ),
        ));
        let index = &world.resource::<GuidIndex>().0;
        let (me, old_unit) = (index[&ME], index[&OLD]);
        world
            .entity_mut(me)
            .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                (FLAGS, 0x8),
                (TEMPLATE, OURS),
            ])));
        let mut pairs = vec![
            (HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            (TEMPLATE, old),
        ];
        pairs.extend_from_slice(fields);
        world
            .entity_mut(old_unit)
            .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(
                &pairs,
            )));
    }

    /// The `CMSG_ATTACKSWING`s sent, and whether a `CMSG_ATTACKSTOP` went out.
    fn swings(f: &Frame) -> (Vec<u64>, bool) {
        let mut stopped = false;
        let swings =
            f.rx.try_iter()
                .filter_map(|c| match c {
                    ClientCommand::AttackSwing { guid } => Some(guid),
                    ClientCommand::AttackStop => {
                        stopped = true;
                        None
                    }
                    _ => None,
                })
                .collect();
        (swings, stopped)
    }

    /// The keys of the error lines raised.
    /// The keys of the lines shown, taken.
    fn errors(f: &mut Frame) -> Vec<&'static str> {
        f.app
            .world_mut()
            .non_send_resource_mut::<benilla_ui::script::UiScript>()
            .take_shown_keys()
    }

    /// The text of the last `UI_ERROR_MESSAGE` the log listener heard.
    fn error_text(f: &mut Frame) -> String {
        f.app
            .world()
            .non_send_resource::<UiScript>()
            .eval::<String>("return LAST_ERROR")
            .unwrap()
    }

    /// `CastSpellByName(name, unit)` (`0x540310`) casts at the unit its token names and
    /// `CastSpell(slot, book, onSelf)` (`0x541250`) at the active player under the flag, whoever is
    /// selected, and the selection stays where it was. Without either it goes to the selection; a
    /// token the resolver does not know casts nothing.
    #[test]
    fn a_unit_argument_aims_the_cast_and_leaves_the_selection() {
        for (lua, target, selection) in [
            (r#"CastSpellByName("Heal", "player")"#, Some(ME), OLD),
            (r#"CastSpell(1, "spell", 1)"#, Some(ME), OLD),
            (r#"CastSpellByName("Heal", "party1")"#, Some(NEW), OLD),
            (
                r#"TargetUnit("party1") CastSpellByName("Heal", "player")"#,
                Some(ME),
                NEW,
            ),
            (r#"CastSpellByName("Heal")"#, Some(OLD), OLD),
            (r#"CastSpellByName("Heal", "")"#, Some(OLD), OLD),
            (r#"CastSpellByName("Heal", 1)"#, None, OLD),
            (r#"CastSpell(1, "spell")"#, Some(OLD), OLD),
            (r#"CastSpell(1, "spell", "0")"#, Some(OLD), OLD),
        ] {
            let mut f = frame(true);
            run(&mut f, lua);
            let sent: Vec<_> = target.into_iter().map(|t| (HEAL, Some(t))).collect();
            assert_eq!(casts(&f), sent, "{lua}");
            assert_eq!(selected(&f), Some(selection), "{lua}");
        }
    }

    /// Power Word: Fortitude's word, an assist unit (implicit target 21), in the catalog and
    /// the book.
    const FORTITUDE: u32 = 1243;

    fn with_fortitude(f: &mut Frame) {
        let world = f.app.world_mut();
        let display = benilla_formats::SpellDisplay {
            implicit_target_a1: 21,
            ..Default::default()
        };
        world.insert_resource(crate::windows::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays([(FORTITUDE, display)].into()),
            ..crate::windows::action::Spells::empty_for_tests()
        });
        world.insert_resource(crate::windows::spellbook::SpellBook::of(SpellBookState {
            tabs: vec![SpellTabView {
                name: "Priest".into(),
                texture: None,
                offset: 0,
                num_spells: 1,
            }],
            slots: vec![SpellSlotView {
                spell_id: FORTITUDE,
                name: "Fortitude".into(),
                ..Default::default()
            }],
            ..Default::default()
        }));
    }

    /// The bind runs the ordinary relation chain over the player: with a unit we cannot assist
    /// selected, the plain call binds us behind `autoSelfCast` (12340's default on) and nothing
    /// with it off (the cursor comes up), and `"player"` binds us either way; with a friendly
    /// player selected the plain call binds that player.
    #[test]
    fn the_player_binds_where_the_selection_is_not_assistable() {
        for (selected_template, auto, lua, target) in [
            (FOE, true, r#"CastSpellByName("Fortitude")"#, Some(ME)),
            (FOE, false, r#"CastSpellByName("Fortitude")"#, None),
            (
                FOE,
                false,
                r#"CastSpellByName("Fortitude", "player")"#,
                Some(ME),
            ),
            (FOE, false, r#"CastSpell(1, "spell", 1)"#, Some(ME)),
            (FRIEND, true, r#"CastSpellByName("Fortitude")"#, Some(OLD)),
            (
                FRIEND,
                true,
                r#"CastSpellByName("Fortitude", "player")"#,
                Some(ME),
            ),
        ] {
            let mut f = frame(true);
            f.app
                .world_mut()
                .insert_resource(crate::spell::AutoSelfCast(auto));
            // The assist check passes a friendly player-controlled unit
            // (`UNIT_FLAG_PLAYER_CONTROLLED`).
            with_factions(&mut f, selected_template, &[(FLAGS, 0x8)]);
            with_fortitude(&mut f);
            run(&mut f, lua);
            let sent: Vec<_> = target.into_iter().map(|t| (FORTITUDE, Some(t))).collect();
            assert_eq!(
                casts(&f),
                sent,
                "{lua} at template {selected_template}, autoSelfCast {auto}"
            );
            assert_eq!(selected(&f), Some(OLD), "{lua}");
        }
    }

    /// The pet's guid, and the pet book's Growl (`CMSG_PET_ACTION`'s type-1 word).
    const PET: u64 = 0x50;
    const GROWL: u32 = 2649;

    /// The `CMSG_PET_ACTION`s sent, as `(pet, word, target)`.
    fn pet_actions(f: &Frame) -> Vec<(u64, u32, u64)> {
        f.rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::PetAction {
                    pet_guid,
                    packed,
                    target_guid,
                } => Some((pet_guid, packed, target_guid)),
                _ => None,
            })
            .collect()
    }

    /// The book's pet cast (`0x53bc40`) hands the pet-action send the guid it was given, so
    /// `CastSpell(slot, "pet", 1)` aims the pet's spell at the player, not the selection.
    #[test]
    fn a_pet_book_cast_on_self_aims_at_the_player() {
        for (lua, target) in [
            (r#"CastSpell(1, "pet", 1)"#, ME),
            (r#"CastSpell(1, "pet", "on")"#, ME),
            (r#"CastSpell(1, "pet")"#, OLD),
            (r#"CastSpell(1, "pet", "0")"#, OLD),
        ] {
            let mut f = frame(true);
            {
                let world = f.app.world_mut();
                let mut bar = world.resource_mut::<crate::windows::pet::PetBar>();
                bar.spells.pet_guid = PET;
                // The book's one word, the array the verbs read at the call.
                bar.spells.spells = vec![benilla_protocol::messages::PetActionEntry::from(
                    GROWL | (u32::from(benilla_protocol::messages::PET_ACT_ENABLED) << 24),
                )];
            }
            // Our own pet, `SUMMONEDBY` us, so the usability gate passes (`0x5d4285`).
            let pet = f
                .app
                .world_mut()
                .spawn((
                    Guid(PET),
                    ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                        (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
                        (benilla_protocol::field::FIELD_UNIT_SUMMONEDBY, ME as u32),
                        (benilla_protocol::field::FIELD_UNIT_SUMMONEDBY + 1, 0),
                    ])),
                ))
                .id();
            f.app
                .world_mut()
                .resource_mut::<GuidIndex>()
                .0
                .insert(PET, pet);
            // The spell arm leaves without a `Spell.dbc` record (`0x5d42b4`).
            f.app
                .world_mut()
                .insert_resource(crate::windows::action::Spells {
                    catalog: benilla_formats::SpellCatalog::from_displays(
                        [(GROWL, benilla_formats::SpellDisplay::default())].into(),
                    ),
                    ..crate::windows::action::Spells::empty_for_tests()
                });
            run(&mut f, lua);
            assert_eq!(
                pet_actions(&f),
                vec![(PET, 0x0100_0000 | GROWL, target)],
                "{lua}"
            );
            assert_eq!(selected(&f), Some(OLD), "{lua}");
        }
    }

    /// The pet as a named cast finds it.
    #[derive(Clone, Copy, PartialEq)]
    enum PetIs {
        Ours,
        Possessed,
        Stunned,
        NotOurs,
    }

    /// A spell on the bar alone, as a possessed or vehicle unit's are (type 8), and one whose stun
    /// exemption lets the dispatcher send it for a stunned pet.
    const BAR_ONLY: u32 = 9002;

    /// A pet whose book holds Growl, with Growl and a type-8 `Hurl` on its bar.
    fn named_pet(is: PetIs) -> Frame {
        use benilla_protocol::field;
        use benilla_protocol::messages::{PetActionEntry, PET_ACT_ENABLED};
        let mut f = frame(true);
        let world = f.app.world_mut();
        let owner = if is == PetIs::NotOurs { 0x99 } else { ME };
        let mut pairs = vec![
            (field::FIELD_OBJECT_TYPE, 0x9),
            (field::FIELD_UNIT_HEALTH, 100),
            (field::FIELD_UNIT_MAXHEALTH, 100),
            (field::FIELD_UNIT_SUMMONEDBY, owner as u32),
            (field::FIELD_UNIT_SUMMONEDBY + 1, 0),
        ];
        match is {
            PetIs::Possessed => pairs.extend([
                (field::FIELD_UNIT_FLAGS, crate::target::UNIT_FLAG_POSSESSED),
                (field::FIELD_UNIT_CHARMEDBY, ME as u32),
                (field::FIELD_UNIT_CHARMEDBY + 1, 0),
            ]),
            PetIs::Stunned => pairs.push((field::FIELD_UNIT_FLAGS, 0x0004_0000)),
            _ => {}
        }
        let pet = world
            .spawn((
                Guid(PET),
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&pairs)),
            ))
            .id();
        world.resource_mut::<GuidIndex>().0.insert(PET, pet);
        let display = |name: &str| benilla_formats::SpellDisplay {
            name: name.into(),
            attributes_ex5: 0x8,
            ..Default::default()
        };
        world.insert_resource(crate::windows::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(
                [(GROWL, display("Growl")), (BAR_ONLY, display("Hurl"))]
                    .into_iter()
                    .collect(),
            ),
            ..crate::windows::action::Spells::empty_for_tests()
        });
        let mut bar = world.resource_mut::<crate::windows::pet::PetBar>();
        bar.spells.pet_guid = PET;
        let enabled = GROWL | (u32::from(PET_ACT_ENABLED) << 24);
        bar.spells.spells = vec![PetActionEntry::from(enabled)];
        bar.spells.bar[3] = PetActionEntry::from(enabled);
        bar.spells.bar[4] = PetActionEntry::from(BAR_ONLY | (8 << 24));
        f
    }

    /// The book's word and the bar's, with its autocast bits.
    const GROWL_WORD: u32 = 0x0100_0000 | GROWL;
    const GROWL_ON_BAR: u32 = 0xC100_0000 | GROWL;

    /// `CastSpellByName` on a pet spell (`0x540310`): the pet's word at the unit named, by default the selection; nobody's own guid (`0x60b00c`) is not 0, so it goes out as it is (`0x5d4239`).
    #[test]
    fn a_pet_spell_by_name_goes_to_the_pet_at_the_unit_named() {
        for (lua, word, target) in [
            (r#"CastSpellByName("Growl")"#, GROWL_WORD, OLD),
            (r#"CastSpellByName("growl", "party1")"#, GROWL_WORD, NEW),
            (r#"CastSpellByName("Growl", "player")"#, GROWL_WORD, ME),
            (
                r#"CastSpellByName("Growl", "focus")"#,
                GROWL_WORD,
                crate::spell::cast_target::GUID_NOBODY,
            ),
            // On the bar alone: the bar's own word (`0x540566`).
            (
                r#"CastSpellByName("Hurl", "party1")"#,
                0x0800_0000 | BAR_ONLY,
                NEW,
            ),
        ] {
            let mut f = named_pet(PetIs::Ours);
            run(&mut f, lua);
            assert_eq!(pet_actions(&f), vec![(PET, word, target)], "{lua}");
            assert_eq!(selected(&f), Some(OLD), "{lua}");
        }
    }

    /// `!name` (`0x5403bc`): the bar's word at the guid the unit named (`0x5404cb`), nobody's own included; a possessed pet casts it itself (`0x540520`).
    #[test]
    fn a_marked_pet_spell_sends_the_bars_word_or_casts_as_a_possessed_pet() {
        for (lua, target) in [
            (r#"CastSpellByName("!Growl")"#, OLD),
            (r#"CastSpellByName("!Growl", "party1")"#, NEW),
            (
                r#"CastSpellByName("!Growl", "focus")"#,
                crate::spell::cast_target::GUID_NOBODY,
            ),
        ] {
            let mut f = named_pet(PetIs::Ours);
            run(&mut f, lua);
            assert_eq!(pet_actions(&f), vec![(PET, GROWL_ON_BAR, target)], "{lua}");
        }
        for name in ["Growl", "!Growl"] {
            let mut f = named_pet(PetIs::Possessed);
            run(&mut f, &format!(r#"CastSpellByName("{name}", "party1")"#));
            let sent: Vec<ClientCommand> = f.rx.try_iter().collect();
            assert!(
                sent.iter().any(
                    |c| matches!(c, ClientCommand::PetCastSpell { spell_id, .. } if *spell_id == GROWL)
                ),
                "{name}: {sent:?}"
            );
            assert!(
                !sent
                    .iter()
                    .any(|c| matches!(c, ClientCommand::PetAction { .. })),
                "{name}: {sent:?}"
            );
        }
    }

    /// The `!` leg asks the control test (`0x5403dd`) that the dispatcher's spell arm skips
    /// (`0x5d4283`), and neither casts for a pet that is not ours.
    #[test]
    fn a_pet_we_do_not_control_casts_nothing() {
        for (is, lua, sends) in [
            (PetIs::NotOurs, r#"CastSpellByName("Growl")"#, false),
            (PetIs::NotOurs, r#"CastSpellByName("!Growl")"#, false),
            (PetIs::Stunned, r#"CastSpellByName("Growl")"#, true),
            (PetIs::Stunned, r#"CastSpellByName("!Growl")"#, false),
        ] {
            let mut f = named_pet(is);
            run(&mut f, lua);
            assert_eq!(!pet_actions(&f).is_empty(), sends, "{lua}");
        }
    }

    /// A macro's `/cast [target=…]` reaches the pet with that unit: the stock handler hands
    /// `SecureCmdOptionParse`'s two answers to `CastSpellByName` (`ChatFrame.lua`, `CAST`).
    #[test]
    fn a_macros_target_option_aims_the_pets_spell() {
        for (line, target) in [
            ("[target=party1] Growl", NEW),
            (
                "[target=focus] Growl",
                crate::spell::cast_target::GUID_NOBODY,
            ),
            ("[@player] Growl", ME),
        ] {
            let mut f = named_pet(PetIs::Ours);
            run(
                &mut f,
                &format!(r#"CastSpellByName(SecureCmdOptionParse("{line}"))"#),
            );
            assert_eq!(pet_actions(&f), vec![(PET, GROWL_WORD, target)], "{line}");
        }
    }

    /// A pet-action slot's held spell cast with our player's `UNIT_FIELD_SUMMON` naming the pet or not.
    fn pet_slot_cast(controlled: bool) -> Frame {
        use benilla_protocol::messages::{PetActionEntry, PET_ACT_ENABLED};
        const PET_SPELL: u32 = 9001;
        const SHOOT: u32 = 5019;
        let mut f = frame(true);
        {
            let world = f.app.world_mut();
            let me = world
                .query_filtered::<Entity, With<SelfPlayer>>()
                .single(world)
                .expect("our player");
            let mut pairs = vec![
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8),
            ];
            let summon = if controlled { PET } else { 0x99 };
            pairs.push((benilla_protocol::field::FIELD_UNIT_SUMMON, summon as u32));
            pairs.push((benilla_protocol::field::FIELD_UNIT_SUMMON + 1, 0));
            world
                .entity_mut(me)
                .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(
                    &pairs,
                )));
            let pet = world
                .spawn((
                    Guid(PET),
                    ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                        (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
                        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                        (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                        (benilla_protocol::field::FIELD_UNIT_SUMMONEDBY, ME as u32),
                        (benilla_protocol::field::FIELD_UNIT_SUMMONEDBY + 1, 0),
                    ])),
                ))
                .id();
            world.resource_mut::<GuidIndex>().0.insert(PET, pet);
            world.insert_resource(crate::windows::action::Spells {
                catalog: benilla_formats::SpellCatalog::from_displays(
                    [
                        (
                            PET_SPELL,
                            benilla_formats::SpellDisplay {
                                attributes_ex4: 0x20,
                                start_recovery_category: 133,
                                start_recovery_ms: 1500,
                                ..Default::default()
                            },
                        ),
                        (
                            SHOOT,
                            benilla_formats::SpellDisplay {
                                targets: 0x2,
                                attributes: 0x2,
                                attributes_ex2: 0x20,
                                equipped_item_class: 2,
                                equipped_item_subclass_mask: 1 << 19,
                                ..Default::default()
                            },
                        ),
                    ]
                    .into_iter()
                    .collect(),
                ),
                ..crate::windows::action::Spells::empty_for_tests()
            });
            {
                let mut bar = world.resource_mut::<crate::windows::pet::PetBar>();
                bar.spells.pet_guid = PET;
                bar.spells.bar[0] =
                    PetActionEntry::from(PET_SPELL | (u32::from(PET_ACT_ENABLED) << 24));
            }
            world
                .resource_mut::<crate::windows::action::ActionSlots>()
                .buttons
                .insert(
                    0,
                    ActionButton {
                        slot: 0,
                        action: 0,
                        kind: crate::windows::action::ACTION_KIND_PET,
                    },
                );
            world.resource_mut::<crate::spell::AutoRepeatActive>().0 = Some(SHOOT);
        }
        run(
            &mut f,
            r#"Seen = {}
               local l = CreateFrame("Frame")
               for _, e in ipairs({'ACTIONBAR_UPDATE_STATE', 'CURRENT_SPELL_CAST_CHANGED',
                                   'ACTIONBAR_UPDATE_COOLDOWN', 'SPELL_UPDATE_COOLDOWN',
                                   'PET_BAR_UPDATE_COOLDOWN', 'STOP_AUTOREPEAT_SPELL'}) do
                   l:RegisterEvent(e)
               end
               l:SetScript("OnEvent", function(_, e) table.insert(Seen, e) end)
               UseAction(1)"#,
        );
        f
    }

    /// `0x5abe1d` -> `0x5d4210` -> `0x5d445a` -> `0x80cce0`: a pet-action slot's held spell casts as the pet with `0x805330`'s selection update, its GCD signals and its attempt tail ahead of `0x5abe32`'s bar update.
    #[test]
    fn a_pet_action_slots_cast_signals_and_tail_precede_bar_update_state() {
        let f = pet_slot_cast(true);
        let seen = f
            .app
            .world()
            .non_send_resource::<UiScript>()
            .eval::<String>("return table.concat(Seen, ',')")
            .unwrap();
        assert_eq!(
            seen,
            "ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED,ACTIONBAR_UPDATE_COOLDOWN,\
             SPELL_UPDATE_COOLDOWN,PET_BAR_UPDATE_COOLDOWN,STOP_AUTOREPEAT_SPELL,\
             ACTIONBAR_UPDATE_STATE"
        );
        let sent: Vec<_> = f.rx.try_iter().collect();
        assert!(
            sent.iter().any(
                |c| matches!(c, ClientCommand::PetCastSpell { spell_id, .. } if *spell_id == 9001)
            ),
            "{sent:?}"
        );
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::CancelAutoRepeat)),
            "{sent:?}"
        );
        assert_eq!(
            f.app.world().resource::<crate::spell::AutoRepeatActive>().0,
            None
        );
    }

    /// `0x8054c0`-`0x8054e5`: a pet cast whose caster is not our charm or summon runs no selection update.
    #[test]
    fn a_pet_cast_not_our_charm_or_summon_runs_no_selection_update() {
        let f = pet_slot_cast(false);
        let seen = f
            .app
            .world()
            .non_send_resource::<UiScript>()
            .eval::<String>("return table.concat(Seen, ',')")
            .unwrap();
        assert_eq!(
            seen,
            "ACTIONBAR_UPDATE_COOLDOWN,SPELL_UPDATE_COOLDOWN,PET_BAR_UPDATE_COOLDOWN,\
             STOP_AUTOREPEAT_SPELL,ACTIONBAR_UPDATE_STATE"
        );
    }

    /// A slot press refused at the send's target check (`0x803500`): the events seen, with a wand repeat the attempt tail ends and our `UNIT_FIELD_SUMMON` naming the pet or not.
    fn refused_slot_cast_events(pet: bool, controlled: bool) -> String {
        use benilla_formats::{SpellCatalog, SpellDisplay};
        use benilla_protocol::messages::{PetActionEntry, PET_ACT_ENABLED};
        const REFUSED: u32 = 9002;
        const SHOOT: u32 = 5019;
        const PET_GUID: u64 = 0x51;
        let mut f = frame(true);
        {
            let world = f.app.world_mut();
            if pet {
                let me = world
                    .query_filtered::<Entity, With<SelfPlayer>>()
                    .single(world)
                    .expect("our player");
                let summon = if controlled { PET_GUID } else { 0x99 };
                world.entity_mut(me).insert(ObjectStore(
                    benilla_protocol::ObjectFields::from_pairs(&[
                        (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                        (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                        (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8),
                        (benilla_protocol::field::FIELD_UNIT_SUMMON, summon as u32),
                        (
                            benilla_protocol::field::FIELD_UNIT_SUMMON + 1,
                            (summon >> 32) as u32,
                        ),
                    ]),
                ));
                let pet_e = world
                    .spawn((
                        Guid(PET_GUID),
                        ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                            (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
                            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                            (benilla_protocol::field::FIELD_UNIT_SUMMONEDBY, ME as u32),
                            (benilla_protocol::field::FIELD_UNIT_SUMMONEDBY + 1, 0),
                        ])),
                    ))
                    .id();
                world.resource_mut::<GuidIndex>().0.insert(PET_GUID, pet_e);
                let mut bar = world.resource_mut::<crate::windows::pet::PetBar>();
                bar.spells.pet_guid = PET_GUID;
                bar.spells.bar[0] =
                    PetActionEntry::from(REFUSED | (u32::from(PET_ACT_ENABLED) << 24));
            }
            world.insert_resource(crate::windows::action::Spells {
                catalog: SpellCatalog::from_displays(
                    [
                        (
                            REFUSED,
                            SpellDisplay {
                                targets: 0x2,
                                attributes_ex4: 0x20,
                                target_aura_state: 1,
                                ..Default::default()
                            },
                        ),
                        (
                            SHOOT,
                            SpellDisplay {
                                targets: 0x2,
                                attributes: 0x2,
                                attributes_ex2: 0x20,
                                equipped_item_class: 2,
                                equipped_item_subclass_mask: 1 << 19,
                                ..Default::default()
                            },
                        ),
                    ]
                    .into_iter()
                    .collect(),
                ),
                ..crate::windows::action::Spells::empty_for_tests()
            });
            world
                .resource_mut::<crate::windows::action::ActionSlots>()
                .buttons
                .insert(
                    0,
                    ActionButton {
                        slot: 0,
                        action: if pet { 0 } else { REFUSED },
                        kind: if pet {
                            crate::windows::action::ACTION_KIND_PET
                        } else {
                            ACTION_KIND_SPELL
                        },
                    },
                );
            world.resource_mut::<crate::spell::AutoRepeatActive>().0 = Some(SHOOT);
        }
        run(
            &mut f,
            r#"SPELL_FAILED_TARGET_AURASTATE = "Invalid target"
               Seen = {}
               local l = CreateFrame("Frame")
               for _, e in ipairs({'UI_ERROR_MESSAGE', 'ACTIONBAR_UPDATE_STATE',
                                   'CURRENT_SPELL_CAST_CHANGED', 'ACTIONBAR_UPDATE_COOLDOWN',
                                   'SPELL_UPDATE_COOLDOWN', 'PET_BAR_UPDATE_COOLDOWN',
                                   'STOP_AUTOREPEAT_SPELL'}) do
                   l:RegisterEvent(e)
               end
               l:SetScript("OnEvent", function(_, e) table.insert(Seen, e) end)
               UseAction(1)"#,
        );
        f.app
            .world()
            .non_send_resource::<UiScript>()
            .eval::<String>("return table.concat(Seen, ',')")
            .unwrap()
    }

    /// `0x8054f0`'s end (`0x8055a7`-`0x8055b5`) after a send refused at `0x803500`: the refusal line, the selection update, then the attempt tail's events, ahead of the action slot's bar update.
    #[test]
    fn a_refused_player_press_updates_the_selection_before_its_tail() {
        assert_eq!(
            refused_slot_cast_events(false, false),
            "UI_ERROR_MESSAGE,ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED,\
             STOP_AUTOREPEAT_SPELL"
        );
    }

    /// `0x8054f0`'s end (`0x8055a7`-`0x8055b5`) after a pet's send refused at `0x803500`: the refusal line, the selection update, then the attempt tail's events for our controlled unit; another charm or summon runs no selection update.
    #[test]
    fn a_refused_pet_press_updates_the_selection_before_its_tail() {
        assert_eq!(
            refused_slot_cast_events(true, true),
            "UI_ERROR_MESSAGE,ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED,\
             STOP_AUTOREPEAT_SPELL,ACTIONBAR_UPDATE_STATE"
        );
        assert_eq!(
            refused_slot_cast_events(true, false),
            "UI_ERROR_MESSAGE,STOP_AUTOREPEAT_SPELL,ACTIONBAR_UPDATE_STATE"
        );
    }

    /// The refused spell's display, and its `modalNextSpell`'s, for the chain tests.
    fn chain_spells(
        refused: u32,
        chained: u32,
        refused_display: benilla_formats::SpellDisplay,
        chained_display: benilla_formats::SpellDisplay,
    ) -> crate::windows::action::Spells {
        crate::windows::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(
                [(refused, refused_display), (chained, chained_display)]
                    .into_iter()
                    .collect(),
            ),
            ..crate::windows::action::Spells::empty_for_tests()
        }
    }

    /// The event log script: the refusal line, the chained cast's `SENT` and the selection updates
    /// the tail's repeat signal, in the order heard.
    fn chain_events(f: &mut Frame) -> String {
        f.app
            .world()
            .non_send_resource::<UiScript>()
            .eval::<String>("return table.concat(Seen, ',')")
            .unwrap()
    }

    const CHAIN_REFUSED: u32 = 9101;
    const CHAIN_NEXT: u32 = 9102;
    const CHAIN_LOG: &str = r#"SPELL_FAILED_TARGET_AURASTATE = "Invalid target"
        Seen = {}
        local l = CreateFrame("Frame")
        for _, e in ipairs({'UI_ERROR_MESSAGE', 'UNIT_SPELLCAST_SENT', 'ACTIONBAR_UPDATE_STATE',
                            'CURRENT_SPELL_CAST_CHANGED', 'START_AUTOREPEAT_SPELL'}) do
            l:RegisterEvent(e)
        end
        l:SetScript("OnEvent", function(_, e) table.insert(Seen, e) end)
        UseAction(1)"#;

    /// `0x8054f0` on a send refused at `0x803500`: the refusal line, then the `modalNextSpell`
    /// chain's send (`0x80551e`-`0x80559a`, its `SENT` at `0x80b556` and start visuals' selection
    /// update at `0x80b573`), the record's release (`0x8055a2`), the finish's own selection update
    /// (`0x8055b5`), then the attempt tail (`0x80d8ef`, its auto-repeat arm at `0x80d983`).
    #[test]
    fn a_refused_send_chains_its_next_spell_before_the_selection_and_the_attempt_tail() {
        let mut f = frame(true);
        let count = f
            .app
            .world()
            .resource::<crate::spell::PendingCast>()
            .next_count();
        {
            let world = f.app.world_mut();
            world.insert_resource(chain_spells(
                CHAIN_REFUSED,
                CHAIN_NEXT,
                benilla_formats::SpellDisplay {
                    targets: 0x2,
                    // The auto-repeat bit, so the refused cast's attempt tail signals `0x80d983`.
                    attributes_ex2: 0x20,
                    target_aura_state: 1,
                    modal_next_spell: CHAIN_NEXT,
                    ..Default::default()
                },
                benilla_formats::SpellDisplay {
                    targets: 0x2,
                    ..Default::default()
                },
            ));
            world
                .resource_mut::<crate::windows::action::ActionSlots>()
                .buttons
                .insert(
                    0,
                    ActionButton {
                        slot: 0,
                        action: CHAIN_REFUSED,
                        kind: ACTION_KIND_SPELL,
                    },
                );
        }
        run(&mut f, CHAIN_LOG);
        assert_eq!(
            chain_events(&mut f),
            "UI_ERROR_MESSAGE,UNIT_SPELLCAST_SENT,ACTIONBAR_UPDATE_STATE,\
             CURRENT_SPELL_CAST_CHANGED,ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED,\
             START_AUTOREPEAT_SPELL"
        );
        assert_eq!(casts(&f), vec![(CHAIN_NEXT, Some(OLD))]);
        let pending = f.app.world().resource::<crate::spell::PendingCast>();
        assert!(
            pending.find(CHAIN_REFUSED, count).is_none(),
            "the refused record is released after the chain"
        );
        assert_eq!(
            pending
                .records()
                .iter()
                .map(|r| (r.spell_id, r.count))
                .collect::<Vec<_>>(),
            [(CHAIN_NEXT, count + 1)],
            "the chained cast files its own record with the next count"
        );
    }

    /// `0x80552f`-`0x805585`: a refused send whose next spell equals the modal auto-ranged spell
    /// (`0x6d71e0`) presses the attack icon instead; the finish's selection update (`0x8055b5`)
    /// still follows.
    #[test]
    fn a_refused_send_whose_next_spell_is_modal_presses_the_attack_icon() {
        let mut f = frame(true);
        {
            let world = f.app.world_mut();
            world
                .resource_mut::<crate::windows::action::LearnedAbilities>()
                .auto_ranged = Some(CHAIN_NEXT);
            world.insert_resource(chain_spells(
                CHAIN_REFUSED,
                CHAIN_NEXT,
                benilla_formats::SpellDisplay {
                    targets: 0x2,
                    target_aura_state: 1,
                    modal_next_spell: CHAIN_NEXT,
                    ..Default::default()
                },
                benilla_formats::SpellDisplay {
                    targets: 0x2,
                    ..Default::default()
                },
            ));
            world
                .resource_mut::<crate::windows::action::ActionSlots>()
                .buttons
                .insert(
                    0,
                    ActionButton {
                        slot: 0,
                        action: CHAIN_REFUSED,
                        kind: ACTION_KIND_SPELL,
                    },
                );
        }
        run(&mut f, CHAIN_LOG);
        assert_eq!(
            chain_events(&mut f),
            "UI_ERROR_MESSAGE,ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED"
        );
        let sent: Vec<_> = f.rx.try_iter().collect();
        assert!(
            !sent.iter().any(|c| matches!(
                c,
                ClientCommand::CastSpell { .. } | ClientCommand::PetCastSpell { .. }
            )),
            "the chained spell is not cast: {sent:?}"
        );
        assert_ne!(
            f.app
                .world()
                .get_resource::<crate::spell::auto_combat::CombatModeFlags>()
                .map_or(0, |f| f.0)
                & crate::spell::auto_combat::MODE_AUTO,
            0,
            "the attack icon entered the auto-ranged combat mode at the selection"
        );
        assert!(
            f.app
                .world()
                .resource::<crate::spell::PendingCast>()
                .records()
                .is_empty(),
            "the refused record is released"
        );
    }

    /// `0x80558d`: a pet's send refused at `0x803500` chains its next spell with that pet as
    /// caster (`0x80cce0` with the pet), its selection update still before the attempt tail.
    #[test]
    fn a_refused_pet_press_chains_its_next_spell_as_the_pet() {
        use benilla_protocol::messages::{PetActionEntry, PET_ACT_ENABLED};
        const REFUSED: u32 = 9103;
        const NEXT: u32 = 9104;
        const PET_GUID: u64 = 0x51;
        let mut f = frame(true);
        {
            let world = f.app.world_mut();
            let me = world
                .query_filtered::<Entity, With<SelfPlayer>>()
                .single(world)
                .expect("our player");
            world
                .entity_mut(me)
                .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8),
                    (benilla_protocol::field::FIELD_UNIT_SUMMON, PET_GUID as u32),
                    (
                        benilla_protocol::field::FIELD_UNIT_SUMMON + 1,
                        (PET_GUID >> 32) as u32,
                    ),
                ])));
            let pet_e = world
                .spawn((
                    Guid(PET_GUID),
                    ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                        (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
                        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                        (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                        (benilla_protocol::field::FIELD_UNIT_SUMMONEDBY, ME as u32),
                        (benilla_protocol::field::FIELD_UNIT_SUMMONEDBY + 1, 0),
                    ])),
                ))
                .id();
            world.resource_mut::<GuidIndex>().0.insert(PET_GUID, pet_e);
            let mut bar = world.resource_mut::<crate::windows::pet::PetBar>();
            bar.spells.pet_guid = PET_GUID;
            bar.spells.bar[0] = PetActionEntry::from(REFUSED | (u32::from(PET_ACT_ENABLED) << 24));
            world.insert_resource(chain_spells(
                REFUSED,
                NEXT,
                benilla_formats::SpellDisplay {
                    targets: 0x2,
                    attributes_ex4: 0x20,
                    target_aura_state: 1,
                    modal_next_spell: NEXT,
                    ..Default::default()
                },
                benilla_formats::SpellDisplay {
                    targets: 0x2,
                    ..Default::default()
                },
            ));
            world
                .resource_mut::<crate::windows::action::ActionSlots>()
                .buttons
                .insert(
                    0,
                    ActionButton {
                        slot: 0,
                        action: 0,
                        kind: crate::windows::action::ACTION_KIND_PET,
                    },
                );
        }
        run(
            &mut f,
            r#"SPELL_FAILED_TARGET_AURASTATE = "Invalid target"
               Seen = {}
               local l = CreateFrame("Frame")
               for _, e in ipairs({'UI_ERROR_MESSAGE', 'UNIT_SPELLCAST_SENT', 'ACTIONBAR_UPDATE_STATE',
                                   'CURRENT_SPELL_CAST_CHANGED'}) do
                   l:RegisterEvent(e)
               end
               l:SetScript("OnEvent", function(_, e) table.insert(Seen, e) end)
               UseAction(1)"#,
        );
        let sent: Vec<_> = f.rx.try_iter().collect();
        assert!(
            sent.iter().any(|c| matches!(
                c,
                ClientCommand::PetCastSpell {
                    pet_guid,
                    spell_id,
                    ..
                } if *pet_guid == PET_GUID && *spell_id == NEXT
            )),
            "the pet casts the chained spell: {sent:?}"
        );
        assert!(
            !sent
                .iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { .. })),
            "the player never casts it: {sent:?}"
        );
        assert_eq!(
            chain_events(&mut f),
            "UI_ERROR_MESSAGE,ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED,\
             ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED,ACTIONBAR_UPDATE_STATE"
        );
    }

    /// `0x80cd3e`: an owner-cast pet spell (`AttributesEx6 & 0x40000`) refused at `0x803500`
    /// chains its next spell as the player, the record's caster being the owner (`0x80558d`).
    #[test]
    fn a_refused_owner_cast_pet_press_chains_its_next_spell_as_the_player() {
        use benilla_protocol::messages::{PetActionEntry, PET_ACT_ENABLED};
        const REFUSED: u32 = 9108;
        const NEXT: u32 = 9109;
        const PET_GUID: u64 = 0x51;
        let mut f = frame(true);
        {
            let world = f.app.world_mut();
            let me = world
                .query_filtered::<Entity, With<SelfPlayer>>()
                .single(world)
                .expect("our player");
            world
                .entity_mut(me)
                .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8),
                    (benilla_protocol::field::FIELD_UNIT_SUMMON, PET_GUID as u32),
                    (
                        benilla_protocol::field::FIELD_UNIT_SUMMON + 1,
                        (PET_GUID >> 32) as u32,
                    ),
                ])));
            let pet_e = world
                .spawn((
                    Guid(PET_GUID),
                    ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                        (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
                        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                        (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                        (benilla_protocol::field::FIELD_UNIT_SUMMONEDBY, ME as u32),
                        (benilla_protocol::field::FIELD_UNIT_SUMMONEDBY + 1, 0),
                    ])),
                ))
                .id();
            world.resource_mut::<GuidIndex>().0.insert(PET_GUID, pet_e);
            let mut bar = world.resource_mut::<crate::windows::pet::PetBar>();
            bar.spells.pet_guid = PET_GUID;
            bar.spells.bar[0] = PetActionEntry::from(REFUSED | (u32::from(PET_ACT_ENABLED) << 24));
            world.insert_resource(chain_spells(
                REFUSED,
                NEXT,
                benilla_formats::SpellDisplay {
                    targets: 0x2,
                    attributes_ex4: 0x20,
                    attributes_ex6: 0x4_0000,
                    target_aura_state: 1,
                    modal_next_spell: NEXT,
                    ..Default::default()
                },
                benilla_formats::SpellDisplay {
                    targets: 0x2,
                    ..Default::default()
                },
            ));
            world
                .resource_mut::<crate::windows::action::ActionSlots>()
                .buttons
                .insert(
                    0,
                    ActionButton {
                        slot: 0,
                        action: 0,
                        kind: crate::windows::action::ACTION_KIND_PET,
                    },
                );
        }
        run(
            &mut f,
            r#"SPELL_FAILED_TARGET_AURASTATE = "Invalid target"
               Seen = {}
               local l = CreateFrame("Frame")
               for _, e in ipairs({'UI_ERROR_MESSAGE', 'UNIT_SPELLCAST_SENT', 'ACTIONBAR_UPDATE_STATE',
                                   'CURRENT_SPELL_CAST_CHANGED'}) do
                   l:RegisterEvent(e)
               end
               l:SetScript("OnEvent", function(_, e) table.insert(Seen, e) end)
               UseAction(1)"#,
        );
        let sent: Vec<_> = f.rx.try_iter().collect();
        assert!(
            sent.iter().any(|c| matches!(
                c,
                ClientCommand::CastSpell { spell_id, .. } if *spell_id == NEXT
            )),
            "the player casts the chained spell: {sent:?}"
        );
        assert!(
            !sent
                .iter()
                .any(|c| matches!(c, ClientCommand::PetCastSpell { .. })),
            "the pet casts nothing: {sent:?}"
        );
        assert_eq!(
            chain_events(&mut f),
            "UI_ERROR_MESSAGE,UNIT_SPELLCAST_SENT,ACTIONBAR_UPDATE_STATE,\
             CURRENT_SPELL_CAST_CHANGED,ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED,\
             ACTIONBAR_UPDATE_STATE"
        );
    }

    /// A chained spell that is itself refused at `0x803500` runs its own finish and stops: it
    /// chains nothing further and releases both records.
    #[test]
    fn a_chained_spell_that_is_itself_refused_chains_no_further() {
        const REFUSED: u32 = 9105;
        const NEXT: u32 = 9106;
        let mut f = frame(true);
        {
            let world = f.app.world_mut();
            world.insert_resource(chain_spells(
                REFUSED,
                NEXT,
                benilla_formats::SpellDisplay {
                    targets: 0x2,
                    target_aura_state: 1,
                    modal_next_spell: NEXT,
                    ..Default::default()
                },
                benilla_formats::SpellDisplay {
                    targets: 0x2,
                    target_aura_state: 1,
                    ..Default::default()
                },
            ));
            world
                .resource_mut::<crate::windows::action::ActionSlots>()
                .buttons
                .insert(
                    0,
                    ActionButton {
                        slot: 0,
                        action: REFUSED,
                        kind: ACTION_KIND_SPELL,
                    },
                );
        }
        run(&mut f, CHAIN_LOG);
        assert_eq!(
            chain_events(&mut f),
            "UI_ERROR_MESSAGE,UI_ERROR_MESSAGE,ACTIONBAR_UPDATE_STATE,\
             CURRENT_SPELL_CAST_CHANGED,ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED"
        );
        assert!(casts(&f).is_empty(), "neither refusal sends a packet");
        assert!(
            f.app
                .world()
                .resource::<crate::spell::PendingCast>()
                .records()
                .is_empty(),
            "both records are released"
        );
    }

    /// A refused send whose spell names no next spell (`modalNextSpell` 0, `0x80551e`) chains
    /// nothing: only the refusal line, the finish's selection update and the attempt tail run.
    #[test]
    fn a_refused_send_with_no_next_spell_chains_nothing() {
        const REFUSED: u32 = 9107;
        let mut f = frame(true);
        {
            let world = f.app.world_mut();
            world.insert_resource(chain_spells(
                REFUSED,
                CHAIN_NEXT,
                benilla_formats::SpellDisplay {
                    targets: 0x2,
                    attributes_ex2: 0x20,
                    target_aura_state: 1,
                    modal_next_spell: 0,
                    ..Default::default()
                },
                benilla_formats::SpellDisplay::default(),
            ));
            world
                .resource_mut::<crate::windows::action::ActionSlots>()
                .buttons
                .insert(
                    0,
                    ActionButton {
                        slot: 0,
                        action: REFUSED,
                        kind: ACTION_KIND_SPELL,
                    },
                );
        }
        run(&mut f, CHAIN_LOG);
        assert_eq!(
            chain_events(&mut f),
            "UI_ERROR_MESSAGE,ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED,\
             START_AUTOREPEAT_SPELL"
        );
        assert!(casts(&f).is_empty(), "nothing is sent");
        assert!(
            f.app
                .world()
                .resource::<crate::spell::PendingCast>()
                .records()
                .is_empty(),
            "the refused record is released"
        );
    }

    /// The chain tests' event log script, ending in `call`: the refusal line, the chained cast's
    /// `SENT`, the selection updates and the repeat arm, in the order heard.
    fn chain_log(call: &str) -> String {
        format!(
            r#"SPELL_FAILED_TARGET_AURASTATE = "Invalid target"
            SPELL_FAILED_NOT_STANDING = "You have to be standing"
            Seen = {{}}
            local l = CreateFrame("Frame")
            for _, e in ipairs({{'UI_ERROR_MESSAGE', 'UNIT_SPELLCAST_SENT', 'ACTIONBAR_UPDATE_STATE',
                                'CURRENT_SPELL_CAST_CHANGED', 'START_AUTOREPEAT_SPELL'}}) do
                l:RegisterEvent(e)
            end
            l:SetScript("OnEvent", function(_, e) table.insert(Seen, e) end)
            {call}"#
        )
    }

    /// The Kill Shot/auto-shot chain: a refused spell whose `modalNextSpell` is `CHAIN_NEXT`.
    fn kill_shot(next_display: benilla_formats::SpellDisplay) -> crate::windows::action::Spells {
        chain_spells(
            CHAIN_REFUSED,
            CHAIN_NEXT,
            benilla_formats::SpellDisplay {
                name: "Kill Shot".into(),
                targets: 0x2,
                attributes_ex2: 0x20,
                target_aura_state: 1,
                modal_next_spell: CHAIN_NEXT,
                ..Default::default()
            },
            next_display,
        )
    }

    /// Our controlled pet entity in `frame`'s world, its store in the index and the pet bar's slot
    /// one holding `spell`.
    fn with_controlled_pet(f: &mut Frame, pet_guid: u64, spell: u32) {
        use benilla_protocol::messages::{PetActionEntry, PET_ACT_ENABLED};
        let world = f.app.world_mut();
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(world)
            .expect("our player");
        world
            .entity_mut(me)
            .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8),
                (benilla_protocol::field::FIELD_UNIT_SUMMON, pet_guid as u32),
                (
                    benilla_protocol::field::FIELD_UNIT_SUMMON + 1,
                    (pet_guid >> 32) as u32,
                ),
            ])));
        let pet_e = world
            .spawn((
                Guid(pet_guid),
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_SUMMONEDBY, ME as u32),
                    (benilla_protocol::field::FIELD_UNIT_SUMMONEDBY + 1, 0),
                    (benilla_protocol::field::FIELD_UNIT_CREATEDBY, ME as u32),
                    (benilla_protocol::field::FIELD_UNIT_CREATEDBY + 1, 0),
                ])),
            ))
            .id();
        world.resource_mut::<GuidIndex>().0.insert(pet_guid, pet_e);
        let mut bar = world.resource_mut::<crate::windows::pet::PetBar>();
        bar.spells.pet_guid = pet_guid;
        bar.spells.bar[0] = PetActionEntry::from(spell | (u32::from(PET_ACT_ENABLED) << 24));
    }

    const POSSESSED_PET: u64 = 0x52;

    /// A possessed pet beside `MOB`, with `spell` in its bar's slot one and in the catalog.
    fn with_pet_ability(f: &mut Frame, attributes_ex: u32, attributes_ex6: u32) {
        const CLAW: u32 = 16827;
        with_controlled_pet(f, POSSESSED_PET, CLAW);
        let world = f.app.world_mut();
        let pet = world.resource::<GuidIndex>().0[&POSSESSED_PET];
        world
            .entity_mut(pet)
            .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
                (HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                // Possessed by us, so the press runs the cast attempt (`0x5d4413`).
                (FLAGS, 0x0100_0008),
                (TEMPLATE, OURS),
                (benilla_protocol::field::FIELD_UNIT_CHARMEDBY, ME as u32),
                (benilla_protocol::field::FIELD_UNIT_CHARMEDBY + 1, 0),
            ])));
        let claw = benilla_formats::SpellDisplay {
            attributes_ex,
            attributes_ex6,
            implicit_target_a1: 6,
            ..Default::default()
        };
        world.insert_resource(crate::windows::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays([(CLAW, claw)].into()),
            ..crate::windows::action::Spells::empty_for_tests()
        });
    }

    /// The selections and the pet's casts sent, in wire order.
    fn pet_wire(f: &Frame) -> Vec<(&'static str, u64)> {
        f.rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::SetSelection { guid } => Some(("select", guid)),
                ClientCommand::PetCastSpell {
                    target: benilla_protocol::messages::UseItemTarget::Unit(guid),
                    ..
                } => Some(("pet cast", guid)),
                ClientCommand::CastSpell { .. } | ClientCommand::AttackSwing { .. } => {
                    Some(("player", 0))
                }
                _ => None,
            })
            .collect()
    }

    /// The cast attempt's attack pick on a casting pet (`0x80d623`-`0x80d67c`): with no target or a
    /// friendly one it selects the nearest enemy and casts at it; a hostile selection is kept.
    #[test]
    fn a_pets_attack_ability_picks_its_target() {
        for (case, selected_before, old, wire) in [
            (
                "no target",
                false,
                FRIEND,
                vec![("select", MOB), ("pet cast", MOB)],
            ),
            (
                "friendly target",
                true,
                FRIEND,
                vec![("select", MOB), ("pet cast", MOB)],
            ),
            ("hostile target", true, FOE, vec![("pet cast", OLD)]),
        ] {
            let mut f = frame(selected_before);
            with_factions(&mut f, old, &[]);
            spawn_mob(&mut f, &[(TEMPLATE, FOE)]);
            with_pet_ability(&mut f, 0x200, 0);
            run(&mut f, "CastPetAction(1)");
            assert_eq!(pet_wire(&f), wire, "{case}");
        }
    }

    /// The pick is skipped while the pet attacks (`0x80d648`) and for a spell that is no attack
    /// ability (`0x7fcc70`): the friendly selection stands.
    #[test]
    fn a_pet_attacking_or_with_no_attack_ability_picks_nothing() {
        for (case, attacking, attributes_ex) in
            [("attacking", true, 0x200), ("no attack ability", false, 0)]
        {
            let mut f = frame(true);
            with_factions(&mut f, FRIEND, &[]);
            spawn_mob(&mut f, &[(TEMPLATE, FOE)]);
            with_pet_ability(&mut f, attributes_ex, 0);
            if attacking {
                let world = f.app.world_mut();
                let pet = world.resource::<GuidIndex>().0[&POSSESSED_PET];
                world
                    .entity_mut(pet)
                    .insert(crate::units::creature_anim::Engaged(OLD));
            }
            run(&mut f, "CastPetAction(1)");
            assert!(pet_wire(&f).iter().all(|c| c.0 != "select"), "{case}");
            assert_eq!(selected(&f), Some(OLD), "{case}");
        }
    }

    /// A refused pick ends the pet's attempt (`0x80d66a`-`0x80d67c`) with the validator's line and
    /// no packet: with nothing to attack, and under `AttributesEx6 & 0x10000000`, which leaves the
    /// nearest enemy unsearched (`0x80d636`-`0x80d645`).
    #[test]
    fn a_pets_refused_pick_sends_nothing() {
        for (case, enemy, attributes_ex6) in [
            ("nothing to attack", false, 0),
            ("no search", true, 0x1000_0000),
        ] {
            let mut f = frame(false);
            if enemy {
                spawn_mob(&mut f, &[]);
            }
            with_pet_ability(&mut f, 0x200, attributes_ex6);
            errors(&mut f);
            run(&mut f, "CastPetAction(1)");
            assert_eq!(pet_wire(&f), vec![], "{case}");
            assert_eq!(selected(&f), None, "{case}");
            assert_eq!(errors(&mut f), vec!["ERR_NO_ATTACK_TARGET"], "{case}");
        }
    }

    /// `AttributesEx6 & 0x10000000` turns the search off for the player's pick too (`0x80d645`).
    #[test]
    fn a_no_search_strike_selects_no_enemy() {
        let mut f = frame(false);
        spawn_mob(&mut f, &[]);
        with_strike(&mut f);
        let strike = benilla_formats::SpellDisplay {
            attributes_ex: 0x200,
            attributes_ex6: 0x1000_0000,
            implicit_target_a1: 6,
            ..Default::default()
        };
        f.app
            .world_mut()
            .insert_resource(crate::windows::action::Spells {
                catalog: benilla_formats::SpellCatalog::from_displays(
                    [(SINISTER_STRIKE, strike)].into(),
                ),
                ..crate::windows::action::Spells::empty_for_tests()
            });
        run(&mut f, "UseAction(1)");
        assert_eq!(strike_wire(&f), vec![]);
        assert_eq!(selected(&f), None);
        assert_eq!(errors(&mut f), vec!["ERR_NO_ATTACK_TARGET"]);
    }

    /// 12340's pet-action send runs the attack validator with its messages off (`0x5d44f4`), so an
    /// Attack it refuses shows no line from any route, where the player's own Attack does.
    #[test]
    fn a_refused_pet_attack_order_shows_no_line() {
        use benilla_protocol::messages::{PetActionEntry, PET_ACT_COMMAND, PET_COMMAND_ATTACK};
        const PET_GUID: u64 = 0x51;
        let attack = (u32::from(PET_ACT_COMMAND) << 24) | PET_COMMAND_ATTACK;
        for lua in ["CastPetAction(1)", "PetAttack()", "UseAction(1)"] {
            // Nothing to attack, a target that fails the final check, then a dead pet.
            for (selected_before, dead) in [(false, false), (true, false), (true, true)] {
                let mut f = frame(selected_before);
                with_controlled_pet(&mut f, PET_GUID, 0);
                with_factions(&mut f, FRIEND, &[]);
                let world = f.app.world_mut();
                world
                    .resource_mut::<crate::windows::pet::PetBar>()
                    .spells
                    .bar[0] = PetActionEntry::from(attack);
                world
                    .resource_mut::<crate::windows::action::ActionSlots>()
                    .buttons
                    .insert(
                        0,
                        ActionButton {
                            slot: 0,
                            action: 0,
                            kind: crate::windows::action::ACTION_KIND_PET,
                        },
                    );
                if dead {
                    let pet = world.resource::<GuidIndex>().0[&PET_GUID];
                    use benilla_protocol::field::{
                        FIELD_UNIT_HEALTH, FIELD_UNIT_MAXHEALTH, FIELD_UNIT_SUMMONEDBY,
                    };
                    world.entity_mut(pet).insert(ObjectStore(
                        benilla_protocol::ObjectFields::from_pairs(&[
                            (FIELD_UNIT_SUMMONEDBY, ME as u32),
                            (FIELD_UNIT_SUMMONEDBY + 1, 0),
                            (FIELD_UNIT_HEALTH, 0),
                            (FIELD_UNIT_MAXHEALTH, 100),
                        ]),
                    ));
                }
                errors(&mut f);
                run(&mut f, lua);
                let case = format!("{lua}, selected: {selected_before}, dead: {dead}");
                assert_eq!(errors(&mut f), Vec::<&str>::new(), "{case}");
                let orders =
                    f.rx.try_iter()
                        .filter(|c| matches!(c, ClientCommand::PetAction { .. }))
                        .count();
                assert_eq!(orders, 0, "{case}");
            }
        }
    }

    /// The player casts among `sent`, as `(spell, target)`.
    fn player_casts(sent: &[ClientCommand]) -> Vec<(u32, Option<u64>)> {
        sent.iter()
            .filter_map(|c| match c {
                ClientCommand::CastSpell {
                    spell_id, target, ..
                } => Some((*spell_id, *target)),
                _ => None,
            })
            .collect()
    }

    /// The chain's event order, the commands sent, the selection and the pending records.
    type ChainOutcome = (String, Vec<ClientCommand>, Option<u64>, Vec<(u32, u64)>);

    /// The chain's event order after a refused send, the commands sent, the selection, and the
    /// pending records' `(spell, target)`.
    fn chain_outcome(f: &mut Frame) -> ChainOutcome {
        let events = chain_events(f);
        let sent: Vec<_> = f.rx.try_iter().collect();
        let selection = selected(f);
        let records = f
            .app
            .world()
            .resource::<crate::spell::PendingCast>()
            .records()
            .iter()
            .map(|r| (r.spell_id, r.target))
            .collect();
        (events, sent, selection, records)
    }

    /// `0x805587`-`0x805595`: the refused record's bound target is the chain's target, not the
    /// selection. Kill Shot refused on `party1` while another unit is selected starts Auto Shot
    /// at `party1`.
    #[test]
    fn a_refused_send_chains_its_next_spell_at_the_refused_target() {
        let mut f = frame(true);
        let count = f
            .app
            .world()
            .resource::<crate::spell::PendingCast>()
            .next_count();
        {
            let world = f.app.world_mut();
            world.insert_resource(kill_shot(benilla_formats::SpellDisplay {
                targets: 0x2,
                ..Default::default()
            }));
            world.insert_resource(crate::windows::spellbook::SpellBook::of(SpellBookState {
                tabs: vec![SpellTabView {
                    name: "Marksmanship".into(),
                    texture: None,
                    offset: 0,
                    num_spells: 1,
                }],
                slots: vec![SpellSlotView {
                    spell_id: CHAIN_REFUSED,
                    name: "Kill Shot".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }));
        }
        run(
            &mut f,
            &chain_log(r#"CastSpellByName("Kill Shot", "party1")"#),
        );
        let (events, sent, selection, records) = chain_outcome(&mut f);
        assert_eq!(
            events,
            "UI_ERROR_MESSAGE,UNIT_SPELLCAST_SENT,ACTIONBAR_UPDATE_STATE,\
             CURRENT_SPELL_CAST_CHANGED,ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED,\
             START_AUTOREPEAT_SPELL"
        );
        assert_eq!(
            player_casts(&sent),
            vec![(CHAIN_NEXT, Some(NEW))],
            "the chain is cast at the refused record's target, not the selection"
        );
        assert_eq!(selection, Some(OLD), "the selection stays where it was");
        assert!(
            !records.iter().any(|&(spell, _)| spell == CHAIN_REFUSED),
            "the refused record is released: {records:?}"
        );
        assert_eq!(
            records,
            vec![(CHAIN_NEXT, NEW)],
            "the chained record is filed at the refused target with the next count"
        );
        let pending = f.app.world().resource::<crate::spell::PendingCast>();
        assert!(pending.find(CHAIN_REFUSED, count).is_none());
        assert!(pending.find(CHAIN_NEXT, count + 1).is_some());
    }

    /// `0x805587`-`0x805595`: a pet press aimed at `party1` while another unit is selected chains
    /// its next spell at `party1`.
    #[test]
    fn a_refused_pet_press_chains_its_next_spell_at_the_refused_target() {
        use benilla_protocol::messages::UseItemTarget;
        const REFUSED: u32 = 9113;
        const NEXT: u32 = 9114;
        const PET_GUID: u64 = 0x51;
        let mut f = frame(true);
        let count = f
            .app
            .world()
            .resource::<crate::spell::PendingCast>()
            .next_count();
        with_controlled_pet(&mut f, PET_GUID, REFUSED);
        {
            let world = f.app.world_mut();
            world.insert_resource(chain_spells(
                REFUSED,
                NEXT,
                benilla_formats::SpellDisplay {
                    targets: 0x2,
                    attributes_ex4: 0x20,
                    target_aura_state: 1,
                    modal_next_spell: NEXT,
                    ..Default::default()
                },
                benilla_formats::SpellDisplay {
                    targets: 0x2,
                    ..Default::default()
                },
            ));
        }
        run(&mut f, &chain_log(r#"CastPetAction(1, "party1")"#));
        let (events, selection, records) = {
            let events = chain_events(&mut f);
            let selection = selected(&f);
            let records: Vec<(u32, u64)> = f
                .app
                .world()
                .resource::<crate::spell::PendingCast>()
                .records()
                .iter()
                .map(|r| (r.spell_id, r.target))
                .collect();
            (events, selection, records)
        };
        assert_eq!(
            events,
            "UI_ERROR_MESSAGE,ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED,\
             ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED"
        );
        let sent: Vec<_> = f.rx.try_iter().collect();
        assert!(
            sent.iter().any(|c| matches!(
                c,
                ClientCommand::PetCastSpell {
                    pet_guid,
                    spell_id,
                    target,
                    ..
                } if *pet_guid == PET_GUID
                    && *spell_id == NEXT
                    && *target == UseItemTarget::Unit(NEW)
            )),
            "the pet casts the chain at the refused target: {sent:?}"
        );
        assert!(
            !sent
                .iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { .. })),
            "the player never casts it: {sent:?}"
        );
        assert_eq!(selection, Some(OLD), "the selection stays where it was");
        assert_eq!(
            records,
            vec![(NEXT, NEW)],
            "the refused record is released and the chain's filed at the refused target"
        );
        let pending = f.app.world().resource::<crate::spell::PendingCast>();
        assert!(pending.find(REFUSED, count).is_none());
        assert!(pending.find(NEXT, count + 1).is_some());
    }

    /// `0x8054f0` on a targeting cursor's click refused at `0x803500`: the refusal line, the chain
    /// at the clicked unit, the release, then the selection update, with no attempt tail; a
    /// spell with no next spell chains nothing.
    #[test]
    fn a_refused_cursor_click_chains_its_next_spell_before_the_selection() {
        for (call, next) in [("a refusal", CHAIN_NEXT), ("no next spell", 0)] {
            let mut f = frame(true);
            let count = f
                .app
                .world_mut()
                .resource_mut::<crate::spell::PendingCast>()
                .take_count();
            {
                let world = f.app.world_mut();
                world.insert_resource(chain_spells(
                    CHAIN_REFUSED,
                    CHAIN_NEXT,
                    benilla_formats::SpellDisplay {
                        targets: 0x2,
                        // Would start a swing and an auto-repeat from an attempt tail.
                        attributes: 0x404,
                        attributes_ex2: 0x20,
                        target_aura_state: 1,
                        modal_next_spell: next,
                        ..Default::default()
                    },
                    benilla_formats::SpellDisplay {
                        targets: 0x2,
                        ..Default::default()
                    },
                ));
                let mut targeting = world.resource_mut::<crate::spell::SpellTargeting>();
                targeting.enter(CHAIN_REFUSED, CastCommit::Spell, 0x2);
                targeting.count_at_commit(count);
            }
            run(&mut f, &chain_log(r#"SpellTargetUnit("party1")"#));
            let (events, sent, selection, records) = chain_outcome(&mut f);
            assert!(
                !sent.iter().any(|c| matches!(
                    c,
                    ClientCommand::AttackSwing { .. } | ClientCommand::CancelAutoRepeat
                )),
                "{call}: the click runs no attempt tail: {sent:?}"
            );
            if next != 0 {
                assert_eq!(
                    events,
                    "UI_ERROR_MESSAGE,UNIT_SPELLCAST_SENT,ACTIONBAR_UPDATE_STATE,\
                     CURRENT_SPELL_CAST_CHANGED,ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED",
                    "{call}: the line, the chain, then the selection update, with no attempt tail"
                );
                assert_eq!(
                    player_casts(&sent),
                    vec![(CHAIN_NEXT, Some(NEW))],
                    "{call}: the chain is cast at the clicked unit, not the selection"
                );
                assert_eq!(
                    records,
                    vec![(CHAIN_NEXT, NEW)],
                    "{call}: the refused record is released and the chain's filed at the click"
                );
                let pending = f.app.world().resource::<crate::spell::PendingCast>();
                assert!(pending.find(CHAIN_REFUSED, count).is_none());
                assert!(pending.find(CHAIN_NEXT, count + 1).is_some());
            } else {
                assert_eq!(
                    events, "UI_ERROR_MESSAGE,ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED",
                    "{call}: the line, then the selection update alone"
                );
                assert!(player_casts(&sent).is_empty(), "{call}: nothing is sent");
                assert!(records.is_empty(), "{call}: the refused record is released");
            }
            assert_eq!(
                selection,
                Some(OLD),
                "{call}: the selection stays where it was"
            );
            assert!(
                !f.app
                    .world()
                    .resource::<crate::spell::SpellTargeting>()
                    .active(),
                "{call}: the click ends the cursor"
            );
        }
    }

    /// `0x8054f0` on a pet's targeting cursor click refused at `0x803500`: the refusal line, the
    /// chain cast as the pet at the clicked unit, the release, then the selection update, with no
    /// attempt tail.
    #[test]
    fn a_refused_pet_cursor_click_chains_its_next_spell_as_the_pet() {
        use benilla_protocol::messages::UseItemTarget;
        const PET_GUID: u64 = 0x51;
        const REFUSED: u32 = 9115;
        const NEXT: u32 = 9116;
        const SHOOT: u32 = 5019;
        for (case, next) in [("chain", NEXT), ("no next spell", 0)] {
            let mut f = frame(true);
            let count = f
                .app
                .world_mut()
                .resource_mut::<crate::spell::PendingCast>()
                .take_count();
            with_controlled_pet(&mut f, PET_GUID, REFUSED);
            {
                let world = f.app.world_mut();
                let catalog = benilla_formats::SpellCatalog::from_displays(
                    [
                        (
                            REFUSED,
                            benilla_formats::SpellDisplay {
                                targets: 0x2,
                                attributes_ex4: 0x20,
                                target_aura_state: 1,
                                modal_next_spell: next,
                                ..Default::default()
                            },
                        ),
                        (
                            NEXT,
                            benilla_formats::SpellDisplay {
                                targets: 0x2,
                                ..Default::default()
                            },
                        ),
                        (
                            SHOOT,
                            benilla_formats::SpellDisplay {
                                targets: 0x2,
                                attributes: 0x2,
                                attributes_ex2: 0x20,
                                equipped_item_class: 2,
                                equipped_item_subclass_mask: 1 << 19,
                                ..Default::default()
                            },
                        ),
                    ]
                    .into_iter()
                    .collect(),
                );
                world.insert_resource(crate::windows::action::Spells {
                    catalog,
                    ..crate::windows::action::Spells::empty_for_tests()
                });
                // A running wand repeat the refused click's own attempt tail would cancel
                // (`0x80d9e3`).
                world.resource_mut::<crate::spell::AutoRepeatActive>().0 = Some(SHOOT);
                let mut targeting = world.resource_mut::<crate::spell::SpellTargeting>();
                targeting.enter(REFUSED, CastCommit::Pet { caster: PET_GUID }, 0x2);
                targeting.count_at_commit(count);
            }
            run(&mut f, &chain_log(r#"SpellTargetUnit("party1")"#));
            let (events, sent, selection, records) = chain_outcome(&mut f);
            assert_eq!(selection, Some(OLD), "{case}");
            assert!(
                !sent
                    .iter()
                    .any(|c| matches!(c, ClientCommand::CastSpell { .. })),
                "{case}: the player never casts it: {sent:?}"
            );
            let pending = f.app.world().resource::<crate::spell::PendingCast>();
            assert!(pending.find(REFUSED, count).is_none(), "{case}: released");
            if next != 0 {
                assert_eq!(
                    events,
                    "UI_ERROR_MESSAGE,ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED,\
                     ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED",
                    "{case}: the line, the pet's chain's selection update, the finish's"
                );
                assert!(
                    sent.iter().any(|c| matches!(
                        c,
                        ClientCommand::PetCastSpell {
                            pet_guid,
                            spell_id,
                            target,
                            ..
                        } if *pet_guid == PET_GUID
                            && *spell_id == NEXT
                            && *target == UseItemTarget::Unit(NEW)
                    )),
                    "{case}: the pet casts the chain at the clicked unit: {sent:?}"
                );
                assert_eq!(records, vec![(NEXT, NEW)], "{case}");
                assert!(pending.find(NEXT, count + 1).is_some(), "{case}");
            } else {
                assert_eq!(
                    events, "UI_ERROR_MESSAGE,ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED",
                    "{case}: the line, then the selection update alone"
                );
                assert!(records.is_empty(), "{case}: released and nothing chained");
                assert_eq!(
                    f.app.world().resource::<crate::spell::AutoRepeatActive>().0,
                    Some(SHOOT),
                    "{case}: the click runs no attempt tail to cancel the running repeat"
                );
            }
        }
    }

    /// `0x806366` -> `0x8054f0` on a pet's cursor stop: the record's caster (`[record+0x10]`,
    /// `0x806327`-`0x806340`, the owner for an `0x40000` spell, `0x80cd3e`) is the chained cast's
    /// caster (`0x80558d`), so the pet's cursor chains as the pet, an owner-cast one as the player,
    /// at the selection (`[record+0x30]` is 0) before the finish's selection update.
    #[test]
    fn a_pet_cursors_stop_chains_its_next_spell_as_the_pet() {
        use benilla_protocol::messages::UseItemTarget;
        const PET_GUID: u64 = 0x51;
        const REFUSED: u32 = 9120;
        const NEXT: u32 = 9121;
        for (case, owner_casts, next) in [
            ("pet", 0, NEXT),
            ("owner-cast", 0x4_0000, NEXT),
            ("no next spell", 0, 0),
        ] {
            let mut f = frame(true);
            with_controlled_pet(&mut f, PET_GUID, REFUSED);
            {
                let world = f.app.world_mut();
                world.insert_resource(chain_spells(
                    REFUSED,
                    NEXT,
                    benilla_formats::SpellDisplay {
                        targets: 0x2,
                        attributes_ex6: owner_casts,
                        modal_next_spell: next,
                        ..Default::default()
                    },
                    benilla_formats::SpellDisplay {
                        targets: 0x2,
                        ..Default::default()
                    },
                ));
                let mut targeting = world.resource_mut::<crate::spell::SpellTargeting>();
                targeting.enter(REFUSED, CastCommit::Pet { caster: PET_GUID }, 0x2);
                targeting.count_at_commit(5);
            }
            run(&mut f, &chain_log("SpellStopTargeting()"));
            let (events, sent, selection, records) = chain_outcome(&mut f);
            assert_eq!(selection, Some(OLD), "{case}");
            assert!(
                !f.app
                    .world()
                    .resource::<crate::spell::SpellTargeting>()
                    .active(),
                "{case}: the stop clears the cursor"
            );
            if next == 0 {
                assert!(
                    !sent.iter().any(|c| matches!(
                        c,
                        ClientCommand::CastSpell { .. } | ClientCommand::PetCastSpell { .. }
                    )),
                    "{case}: no chain cast is sent: {sent:?}"
                );
                assert!(records.is_empty(), "{case}: no record filed");
                assert_eq!(
                    events, "ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED",
                    "{case}: the finish's selection update alone"
                );
                continue;
            }
            if owner_casts == 0 {
                assert!(
                    sent.iter().any(|c| matches!(
                        c,
                        ClientCommand::PetCastSpell {
                            pet_guid,
                            spell_id,
                            target,
                            ..
                        } if *pet_guid == PET_GUID
                            && *spell_id == NEXT
                            && *target == UseItemTarget::Unit(OLD)
                    )),
                    "{case}: the pet casts the chain at the selection: {sent:?}"
                );
                assert!(
                    !sent
                        .iter()
                        .any(|c| matches!(c, ClientCommand::CastSpell { .. })),
                    "{case}: the player never casts it: {sent:?}"
                );
            } else {
                assert!(
                    sent.iter().any(|c| matches!(
                        c,
                        ClientCommand::CastSpell {
                            spell_id,
                            target,
                            ..
                        } if *spell_id == NEXT && *target == Some(OLD)
                    )),
                    "{case}: the owner casts the chain at the selection: {sent:?}"
                );
                assert!(
                    !sent
                        .iter()
                        .any(|c| matches!(c, ClientCommand::PetCastSpell { .. })),
                    "{case}: the pet casts nothing: {sent:?}"
                );
            }
            assert_eq!(records, vec![(NEXT, OLD)], "{case}");
        }
    }

    /// `0x80aec7`: a cursor click refused by the send prelude's stand check still runs the whole
    /// finish (`0x8054f0`): the refusal line, the chain at the clicked unit, the release, then the
    /// selection update, with no attempt tail.
    #[test]
    fn a_cursor_click_refused_by_the_prelude_still_chains_its_next_spell() {
        let mut f = frame(true);
        let count = f
            .app
            .world_mut()
            .resource_mut::<crate::spell::PendingCast>()
            .take_count();
        {
            let world = f.app.world_mut();
            world.insert_resource(chain_spells(
                CHAIN_REFUSED,
                CHAIN_NEXT,
                benilla_formats::SpellDisplay {
                    targets: 0x2,
                    // Would start a swing and an auto-repeat from an attempt tail.
                    attributes: 0x404,
                    attributes_ex2: 0x20,
                    modal_next_spell: CHAIN_NEXT,
                    ..Default::default()
                },
                benilla_formats::SpellDisplay {
                    targets: 0x2,
                    // Castable seated, so the chain's own send runs the finish's chain.
                    attributes: 0x0800_0000,
                    ..Default::default()
                },
            ));
            world.insert_resource(crate::spell::cast_target::AutoPosture {
                stand: false,
                unshift: true,
            });
            let me = world
                .query_filtered::<Entity, With<SelfPlayer>>()
                .single(world)
                .expect("our player");
            world
                .entity_mut(me)
                .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8),
                    (benilla_protocol::field::FIELD_UNIT_BYTES_1, 1),
                ])));
            let mut targeting = world.resource_mut::<crate::spell::SpellTargeting>();
            targeting.enter(CHAIN_REFUSED, CastCommit::Spell, 0x2);
            targeting.count_at_commit(count);
        }
        run(&mut f, &chain_log(r#"SpellTargetUnit("party1")"#));
        let (events, sent, selection, records) = chain_outcome(&mut f);
        assert_eq!(
            events,
            "UI_ERROR_MESSAGE,UNIT_SPELLCAST_SENT,ACTIONBAR_UPDATE_STATE,\
             CURRENT_SPELL_CAST_CHANGED,ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED",
            "the seated line, the chain, then the selection update, with no attempt tail"
        );
        assert!(
            !sent.iter().any(|c| matches!(
                c,
                ClientCommand::AttackSwing { .. } | ClientCommand::CancelAutoRepeat
            )),
            "the click runs no attempt tail: {sent:?}"
        );
        assert_eq!(
            player_casts(&sent),
            vec![(CHAIN_NEXT, Some(NEW))],
            "the chain is cast at the clicked unit"
        );
        assert_eq!(selection, Some(OLD));
        assert_eq!(records, vec![(CHAIN_NEXT, NEW)]);
        let pending = f.app.world().resource::<crate::spell::PendingCast>();
        assert!(pending.find(CHAIN_REFUSED, count).is_none());
        assert!(pending.find(CHAIN_NEXT, count + 1).is_some());
    }

    /// `/target` then `/cast`: `TargetUnit` commits through the selection setter before it returns,
    /// and `CastSpellByName` casts at the selection as it stands then.
    #[test]
    fn a_cast_after_a_target_goes_to_the_new_target() {
        let mut f = frame(true);
        run(&mut f, r#"TargetUnit("party1") CastSpellByName("Heal")"#);
        assert_eq!(casts(&f), vec![(HEAL, Some(NEW))]);
        assert_eq!(selected(&f), Some(NEW));
    }

    /// `/cast` then `/target`: the cast is done before the selection moves.
    #[test]
    fn a_cast_before_a_target_goes_to_the_old_target() {
        let mut f = frame(true);
        run(&mut f, r#"CastSpellByName("Heal") TargetUnit("party1")"#);
        assert_eq!(casts(&f), vec![(HEAL, Some(OLD))]);
        assert_eq!(selected(&f), Some(NEW));
    }

    /// `ClearTarget` reads the selection at call time and deselects: after `TargetUnit("player")`
    /// there is one to clear, with or without a target before the script ran.
    #[test]
    fn a_clear_after_a_target_ends_with_nothing_selected() {
        for selected_before in [true, false] {
            let mut f = frame(selected_before);
            run(&mut f, r#"TargetUnit("player") ClearTarget()"#);
            assert_eq!(selected(&f), None, "selected before: {selected_before}");
            let world = f.app.world();
            assert_eq!(world.resource::<Selection>().target, None);
            let sends: Vec<u64> =
                f.rx.try_iter()
                    .filter_map(|c| match c {
                        ClientCommand::SetSelection { guid } => Some(guid),
                        _ => None,
                    })
                    .collect();
            assert_eq!(sends, vec![ME, 0], "selected before: {selected_before}");
        }
    }

    /// A load that holds its VM out of the `World` (the world-entry addon walk and `/reload` lend
    /// the `World` around a VM they own) still selects inside the call, as 12340's one Lua state
    /// does: `TargetUnit` from an `ADDON_LOADED` handler commits and sends before it returns.
    #[test]
    fn a_selection_verb_acts_inside_a_load_that_holds_its_vm() {
        let mut f = frame(false);
        let world = f.app.world_mut();
        let mut vm = world
            .remove_non_send_resource::<UiScript>()
            .expect("the frame's VM");
        crate::ui_host::script::live::lend_world(world, &mut vm, |s| {
            s.run(r#"TargetUnit("player")"#).expect("the script runs")
        });
        assert!(
            !world.contains_non_send::<UiScript>(),
            "the loan ends with the call"
        );
        assert_eq!(world.resource::<Selection>().guid, Some(ME));
        let sends: Vec<u64> =
            f.rx.try_iter()
                .filter_map(|c| match c {
                    ClientCommand::SetSelection { guid } => Some(guid),
                    _ => None,
                })
                .collect();
        assert_eq!(sends, vec![ME]);
    }

    /// `TargetNearestEnemy` commits through the selection setter before it returns, so the cast
    /// after it in the same script goes to the unit the TAB cycle picked.
    #[test]
    fn a_cast_after_target_nearest_enemy_goes_to_the_picked_unit() {
        let mut f = frame(true);
        // OLD and NEW carry no `NetEntity`, so the scan's one candidate is the mob.
        spawn_mob(&mut f, &[]);
        run(&mut f, r#"TargetNearestEnemy() CastSpellByName("Heal")"#);
        assert_eq!(casts(&f), vec![(HEAL, Some(MOB))]);
        assert_eq!(selected(&f), Some(MOB));
    }

    /// `TargetLastTarget` reads the pair the selection setter stamps with the outgoing selection: a
    /// held pair re-selects, which swaps the two; an empty one deselects, which stamps what it
    /// drops.
    #[test]
    fn target_last_target_swaps_and_deselects_on_an_empty_pair() {
        let mut f = frame(false);
        // Selecting from nothing stamps nothing: the pair is empty, so the call deselects.
        run(&mut f, r#"TargetUnit("party1") TargetLastTarget()"#);
        assert_eq!(selected(&f), None);
        // The deselect stamped NEW, so the next call brings it back.
        run(&mut f, "TargetLastTarget()");
        assert_eq!(selected(&f), Some(NEW));
        // A switch stamps the outgoing unit; the call swaps back, and the cast after it in the
        // same script goes to the unit it re-selected.
        run(
            &mut f,
            r#"TargetUnit("player") TargetLastTarget() CastSpellByName("Heal")"#,
        );
        assert_eq!(selected(&f), Some(NEW));
        assert_eq!(casts(&f), vec![(HEAL, Some(NEW))]);
        run(&mut f, "TargetLastTarget()");
        assert_eq!(selected(&f), Some(ME), "and back again");
    }

    /// `AttackTarget` swings at the selection as the calls before it left it; a select after it
    /// finds the swing sent (`0x524efc`), stops it in its clear and swings at the new unit, which
    /// this fixture's missing faction data leaves attackable (`0x524f98`).
    #[test]
    fn attack_target_swings_at_the_selection_in_call_order() {
        let mut f = frame(true);
        run(&mut f, r#"AttackTarget() TargetUnit("party1")"#);
        assert_eq!(swings(&f), (vec![OLD, NEW], true));
        let mut f = frame(true);
        run(&mut f, r#"TargetUnit("party1") AttackTarget()"#);
        assert_eq!(swings(&f), (vec![NEW], false));
    }

    /// A mounted Attack refuses past melee reach ahead of the final gate (`0x72bdb0`), and inside
    /// it the dismount leads the swing (`0x6e4950`).
    #[test]
    fn a_mounted_attack_is_refused_past_melee_and_dismounts_inside_it() {
        use benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
        for x in [20.0, 4.0] {
            let mut f = frame(true);
            with_factions(&mut f, FOE, &[]);
            let world = f.app.world_mut();
            let index = &world.resource::<GuidIndex>().0;
            let (me, old) = (index[&ME], index[&OLD]);
            world.entity_mut(old).insert((
                Transform::from_xyz(x, 0.0, 0.0),
                benilla_session::net::NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
            ));
            world
                .entity_mut(me)
                .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                    (HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                    (FLAGS, 0x8),
                    (TEMPLATE, OURS),
                    (FIELD_UNIT_MOUNTDISPLAYID, 1147),
                ])));
            run(&mut f, "AttackTarget()");
            let sent: Vec<ClientCommand> =
                f.rx.try_iter()
                    .filter(|c| {
                        matches!(
                            c,
                            ClientCommand::CancelMountAura | ClientCommand::AttackSwing { .. }
                        )
                    })
                    .collect();
            if x > 5.0 {
                assert_eq!(errors(&mut f), vec!["ERR_OUT_OF_RANGE"]);
                assert!(sent.is_empty());
            } else {
                assert!(errors(&mut f).is_empty());
                assert!(matches!(
                    sent.as_slice(),
                    [
                        ClientCommand::CancelMountAura,
                        ClientCommand::AttackSwing { guid: OLD }
                    ]
                ));
            }
        }
    }

    /// A unit we are friendly toward is dropped and `TargetNearestEnemy` runs, moving the
    /// selection; the swing goes at what it picked. The Attack button reaches the same through the
    /// cast attempt.
    #[test]
    fn attack_with_a_friend_selected_swings_at_the_nearest_enemy_instead() {
        for lua in ["AttackTarget()", "UseAction(1)"] {
            let mut f = frame(true);
            with_factions(&mut f, FRIEND, &[]);
            spawn_mob(&mut f, &[(TEMPLATE, FOE)]);
            f.app
                .world_mut()
                .resource_mut::<crate::windows::action::ActionSlots>()
                .buttons
                .insert(
                    0,
                    ActionButton {
                        slot: 0,
                        action: crate::windows::action::SPELL_ATTACK,
                        kind: benilla_protocol::messages::ACTION_KIND_SPELL,
                    },
                );
            // Attack's Spell.dbc row: Effect[0] 78, Attributes 0x10.
            f.app
                .world_mut()
                .insert_resource(crate::windows::action::Spells {
                    catalog: benilla_formats::SpellCatalog::from_displays(
                        [(
                            crate::windows::action::SPELL_ATTACK,
                            benilla_formats::SpellDisplay {
                                name: "Attack".into(),
                                effects: [78, 0, 0],
                                attributes: 0x10,
                                ..Default::default()
                            },
                        )]
                        .into_iter()
                        .collect(),
                    ),
                    ..crate::windows::action::Spells::empty_for_tests()
                });
            run(&mut f, lua);
            assert_eq!(selected(&f), Some(MOB), "{lua}");
            assert_eq!(swings(&f), (vec![MOB], false), "{lua}");
            assert_eq!(errors(&mut f), Vec::<&str>::new(), "{lua}");
        }
    }

    /// The retarget commits before `AttackTarget` returns, so a cast after it in the same script
    /// goes to the enemy it picked, from a friend or from nothing selected.
    #[test]
    fn a_cast_after_attack_target_goes_to_the_enemy_it_picked() {
        for selected_before in [true, false] {
            let mut f = frame(selected_before);
            with_factions(&mut f, FRIEND, &[]);
            spawn_mob(&mut f, &[(TEMPLATE, FOE)]);
            run(&mut f, r#"AttackTarget() CastSpellByName("Heal")"#);
            assert_eq!(
                casts(&f),
                vec![(HEAL, Some(MOB))],
                "selected before: {selected_before}"
            );
        }
    }

    /// With no enemy in reach the scan moves nothing, so the selection re-read is the friend, which
    /// the final gate's attack check refuses; only an empty selection is "There is nothing to
    /// attack.". Neither swings.
    #[test]
    fn attack_with_no_enemy_near_refuses_by_what_is_selected() {
        let mut f = frame(true);
        with_factions(&mut f, FRIEND, &[]);
        run(&mut f, "AttackTarget()");
        assert_eq!(selected(&f), Some(OLD));
        assert_eq!(errors(&mut f), vec!["ERR_INVALID_ATTACK_TARGET"]);
        assert_eq!(swings(&f), (vec![], false));

        let mut f = frame(false);
        with_factions(&mut f, FRIEND, &[]);
        run(&mut f, "AttackTarget()");
        assert_eq!(selected(&f), None);
        assert_eq!(errors(&mut f), vec!["ERR_NO_ATTACK_TARGET"]);
        assert_eq!(swings(&f), (vec![], false));
    }

    /// A hostile corpse is kept, so no scan runs past it to the live mob, and the final gate
    /// refuses a unit neither alive nor feigning: "You cannot attack that target.", and no swing,
    /// which vmangos would stop (`CombatHandler.cpp:53-58`).
    #[test]
    fn attack_at_a_corpse_cannot_attack_it() {
        let mut f = frame(true);
        with_factions(&mut f, FOE, &[(HEALTH, 0)]);
        spawn_mob(&mut f, &[(TEMPLATE, FOE)]);
        run(&mut f, "AttackTarget()");
        assert_eq!(selected(&f), Some(OLD));
        assert_eq!(errors(&mut f), vec!["ERR_INVALID_ATTACK_TARGET"]);
        assert_eq!(swings(&f), (vec![], false));
    }

    /// The reference's Attack toggle acts only past the validator: attacking a live foe stops, and
    /// a press the validator refuses neither stops nor swings.
    #[test]
    fn attack_toggles_off_only_past_the_validator() {
        for (health, stopped, refused) in [
            (100, true, None),
            (0, false, Some("ERR_INVALID_ATTACK_TARGET")),
        ] {
            let mut f = frame(true);
            with_factions(&mut f, FOE, &[(HEALTH, health)]);
            let world = f.app.world_mut();
            let me = world.resource::<GuidIndex>().0[&ME];
            world
                .entity_mut(me)
                .insert(crate::units::creature_anim::Engaged(OLD));
            run(&mut f, "AttackTarget()");
            assert_eq!(swings(&f), (vec![], stopped), "health {health}");
            assert_eq!(
                errors(&mut f),
                refused.into_iter().collect::<Vec<_>>(),
                "health {health}"
            );
        }
    }

    const GCD_REFUSED: u32 = 9301;
    const GCD_USABLE: u32 = 9302;
    const OFF_USABLE: u32 = 9303;
    const OFF_REFUSED: u32 = 9304;
    const NO_CATEGORY_REFUSED: u32 = 9305;
    const GCD_PICKING: u32 = 9306;
    const GCD_ATTACK: u32 = 9307;
    const GCD_SECOND: u32 = 9309;
    /// Action slot `n` holds the `n`th of these.
    const GCD_BAR: [u32; 8] = [
        GCD_REFUSED,
        GCD_USABLE,
        OFF_USABLE,
        OFF_REFUSED,
        NO_CATEGORY_REFUSED,
        GCD_PICKING,
        GCD_ATTACK,
        GCD_SECOND,
    ];

    /// A spell with the global cooldown's start recovery category and time.
    fn on_gcd(display: benilla_formats::SpellDisplay) -> benilla_formats::SpellDisplay {
        benilla_formats::SpellDisplay {
            start_recovery_category: 133,
            start_recovery_ms: 1500,
            ..display
        }
    }

    /// [`GCD_BAR`] on the action bar, macro lines run as Lua, and the error lines logged.
    fn gcd_frame(selected: bool) -> Frame {
        let mut f = frame(selected);
        // A finisher with no combo points is refused by the client.
        let finisher = || benilla_formats::SpellDisplay {
            attributes_ex: 0x100000,
            ..Default::default()
        };
        let plain = benilla_formats::SpellDisplay::default;
        let displays = [
            on_gcd(finisher()),
            on_gcd(plain()),
            plain(),
            finisher(),
            benilla_formats::SpellDisplay {
                start_recovery_ms: 1500,
                ..finisher()
            },
            on_gcd(benilla_formats::SpellDisplay {
                attributes_ex: 0x200,
                implicit_target_a1: 6,
                ..Default::default()
            }),
            on_gcd(benilla_formats::SpellDisplay {
                effects: [78, 0, 0],
                ..Default::default()
            }),
            on_gcd(plain()),
        ];
        let world = f.app.world_mut();
        world.insert_resource(crate::windows::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(
                GCD_BAR.into_iter().zip(displays).collect(),
            ),
            ..crate::windows::action::Spells::empty_for_tests()
        });
        for (slot, action) in GCD_BAR.into_iter().enumerate() {
            world
                .resource_mut::<crate::windows::action::ActionSlots>()
                .buttons
                .insert(
                    slot as u8,
                    ActionButton {
                        slot: slot as u8,
                        action,
                        kind: ACTION_KIND_SPELL,
                    },
                );
        }
        run(
            &mut f,
            r#"Errors = 0
               SPELL_FAILED_NO_COMBO_POINTS = "No combo points"
               SPELL_FAILED_SPELL_IN_PROGRESS = "In progress"
               ERR_SPELL_COOLDOWN = "Spell is not ready yet."
               SPELL_FAILED_CASTER_AURASTATE = "Caster state"
               local l = CreateFrame("Frame")
               l:RegisterEvent("UI_ERROR_MESSAGE")
               l:RegisterEvent("EXECUTE_CHAT_LINE")
               l:SetScript("OnEvent", function(_, e, line)
                   if e == "UI_ERROR_MESSAGE" then
                       Errors = Errors + 1
                   else
                       assert(loadstring(line))()
                   end
               end)"#,
        );
        f
    }

    /// The spells sent and the error lines shown by `lua`.
    fn gcd_run(f: &mut Frame, lua: &str) -> (Vec<u32>, u32) {
        run(f, "Errors = 0");
        run(f, lua);
        let errors = f
            .app
            .world()
            .non_send_resource::<UiScript>()
            .eval::<u32>("return Errors")
            .unwrap();
        (
            casts(f).into_iter().map(|(spell, _)| spell).collect(),
            errors,
        )
    }

    /// `0x8085b1` and `0x80d06f`: after a refused global-cooldown cast, the macro's next one is
    /// released with no packet and no line (`0x80d249`).
    #[test]
    fn a_macro_drops_the_global_cooldown_cast_after_a_refused_one() {
        let mut f = gcd_frame(true);
        let seen = gcd_run(&mut f, r#"RunMacroText("UseAction(1)\nUseAction(2)")"#);
        assert_eq!(seen, (vec![], 1), "the refusal's line alone");
        assert!(f
            .app
            .world()
            .resource::<crate::spell::PendingCast>()
            .records()
            .is_empty());
    }

    /// A sent cast leaves the bit alone: the next one meets the cooldown and shows it.
    #[test]
    fn a_macro_refuses_the_cast_after_a_sent_one_with_its_line() {
        let mut f = gcd_frame(true);
        let seen = gcd_run(&mut f, r#"RunMacroText("UseAction(2)\nUseAction(8)")"#);
        assert_eq!(seen, (vec![GCD_USABLE], 1));
    }

    /// `0x80d06f` asks for a start-recovery time alone, and the clear for the category too
    /// (`0x80859f`-`0x8085af`).
    #[test]
    fn a_macros_off_cooldown_casts_neither_drop_nor_close() {
        let mut f = gcd_frame(true);
        let after_gcd = gcd_run(&mut f, r#"RunMacroText("UseAction(1)\nUseAction(3)")"#);
        assert_eq!(after_gcd, (vec![OFF_USABLE], 1), "no start recovery: sent");
        let after_off = gcd_run(&mut f, r#"RunMacroText("UseAction(4)\nUseAction(2)")"#);
        assert_eq!(after_off, (vec![GCD_USABLE], 1), "an off-cooldown refusal");
        let mut f = gcd_frame(true);
        let after_bare = gcd_run(&mut f, r#"RunMacroText("UseAction(5)\nUseAction(2)")"#);
        assert_eq!(after_bare, (vec![GCD_USABLE], 1), "no category");
    }

    /// `0x564ded`: nested runs share the word.
    #[test]
    fn a_nested_macro_run_shares_the_cast_bit() {
        let mut f = gcd_frame(true);
        let inner_refusal = gcd_run(
            &mut f,
            r#"RunMacroText("RunMacroText('UseAction(1)')\nUseAction(2)")"#,
        );
        assert_eq!(inner_refusal, (vec![], 1));
        // A fresh client: a repeated refusal line is held back for 3 s (`0x80842b`).
        let mut f = gcd_frame(true);
        let outer_refusal = gcd_run(
            &mut f,
            r#"RunMacroText("UseAction(1)\nRunMacroText('UseAction(2)')")"#,
        );
        assert_eq!(outer_refusal, (vec![], 1));
    }

    /// A new outermost run opens the bit, and outside a macro the test always passes (`0x50f4d3`).
    #[test]
    fn the_cast_bit_binds_its_own_macro_run_alone() {
        let mut f = gcd_frame(true);
        assert_eq!(
            gcd_run(&mut f, r#"RunMacroText("UseAction(1)")"#),
            (vec![], 1)
        );
        assert_eq!(gcd_run(&mut f, "UseAction(2)"), (vec![GCD_USABLE], 0));
        let mut f = gcd_frame(true);
        gcd_run(&mut f, r#"RunMacroText("UseAction(1)")"#);
        let next = gcd_run(&mut f, r#"RunMacroText("UseAction(2)")"#);
        assert_eq!(next, (vec![GCD_USABLE], 0));
        let mut f = gcd_frame(true);
        let outside = gcd_run(&mut f, "UseAction(1) UseAction(2)");
        assert_eq!(outside, (vec![GCD_USABLE], 1));
    }

    /// `0x80d671`: an attack pick that finds no target closes the bit too.
    #[test]
    fn a_failed_attack_pick_closes_the_macros_cast_bit() {
        let mut f = gcd_frame(false);
        let seen = gcd_run(&mut f, r#"RunMacroText("UseAction(6)\nUseAction(2)")"#);
        assert_eq!(seen.0, Vec::<u32>::new());
    }

    /// `0x80d241`: an attack-icon press that returns 0 closes the bit too.
    #[test]
    fn a_failed_attack_icon_press_closes_the_macros_cast_bit() {
        let mut f = gcd_frame(false);
        let seen = gcd_run(&mut f, r#"RunMacroText("UseAction(7)\nUseAction(2)")"#);
        assert_eq!(seen.0, Vec::<u32>::new());
    }

    /// `0x80d06f` has no caster leg: a pet's client-targeted cast is dropped alike.
    #[test]
    fn a_macro_drops_a_pets_global_cooldown_cast_after_a_refused_one() {
        use benilla_protocol::messages::{PetActionEntry, PET_ACT_ENABLED};
        const PET_GCD: u32 = 9308;
        let pet_sends = |lua: &str| {
            let mut f = gcd_frame(true);
            let world = f.app.world_mut();
            let pet = world
                .spawn((
                    Guid(PET),
                    ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                        (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
                        (HEALTH, 100),
                        (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                        (benilla_protocol::field::FIELD_UNIT_SUMMONEDBY, ME as u32),
                        (benilla_protocol::field::FIELD_UNIT_SUMMONEDBY + 1, 0),
                    ])),
                ))
                .id();
            world.resource_mut::<GuidIndex>().0.insert(PET, pet);
            let mut bar = world.resource_mut::<crate::windows::pet::PetBar>();
            bar.spells.pet_guid = PET;
            bar.spells.bar[0] = PetActionEntry::from(PET_GCD | (u32::from(PET_ACT_ENABLED) << 24));
            world
                .resource_mut::<crate::windows::action::Spells>()
                .catalog = benilla_formats::SpellCatalog::from_displays(
                [
                    (
                        GCD_REFUSED,
                        on_gcd(benilla_formats::SpellDisplay {
                            attributes_ex: 0x100000,
                            ..Default::default()
                        }),
                    ),
                    (
                        PET_GCD,
                        on_gcd(benilla_formats::SpellDisplay {
                            targets: 0x2,
                            attributes_ex4: 0x20,
                            ..Default::default()
                        }),
                    ),
                ]
                .into(),
            );
            run(&mut f, lua);
            f.rx.try_iter()
                .filter(|c| matches!(c, ClientCommand::PetCastSpell { .. }))
                .count()
        };
        assert_eq!(pet_sends(r#"RunMacroText("CastPetAction(1)")"#), 1);
        assert_eq!(
            pet_sends(r#"RunMacroText("UseAction(1)\nCastPetAction(1)")"#),
            0
        );
    }

    /// A macro's lines run inside `UseAction`, so what they call lands before the calls the
    /// pressing script makes after it: the macro's cast goes to the old target, then the script's
    /// `TargetUnit` moves the selection.
    #[test]
    fn a_macros_calls_land_inside_the_use_action_that_ran_it() {
        let mut f = frame(true);
        {
            let world = f.app.world_mut();
            let script = world.non_send_resource::<UiScript>();
            // `ChatFrame1`'s `EXECUTE_CHAT_LINE` handler (`ChatFrame.lua:1343`) sends the line
            // through the edit box; this one runs it as Lua, which is all the order needs.
            script
                .run(
                    r#"local f = CreateFrame("Frame")
                    f:RegisterEvent("EXECUTE_CHAT_LINE")
                    f:SetScript("OnEvent", function(self, event, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) RunScript(arg1) end)
                    MACRO_INDEX = CreateMacro("heal", 1, 'CastSpellByName("Heal")')"#,
                )
                .expect("the macro is made");
            let index: u32 = script.eval("return MACRO_INDEX").expect("an index");
            world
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
        }
        run(&mut f, r#"UseAction(1) TargetUnit("party1")"#);
        assert_eq!(casts(&f), vec![(HEAL, Some(OLD))]);
        assert_eq!(selected(&f), Some(NEW));
    }

    /// Sinister Strike: `AttributesEx & 0x200`, one of the bits a reference cast predicate tests,
    /// and the enemy word (implicit target 6).
    const SINISTER_STRIKE: u32 = 1752;

    /// Sinister Strike in the catalog and on action slot 1.
    fn with_strike(f: &mut Frame) {
        let world = f.app.world_mut();
        let strike = benilla_formats::SpellDisplay {
            attributes_ex: 0x200,
            implicit_target_a1: 6,
            ..Default::default()
        };
        world.insert_resource(crate::windows::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(
                [(SINISTER_STRIKE, strike)].into(),
            ),
            ..crate::windows::action::Spells::empty_for_tests()
        });
        world
            .resource_mut::<crate::windows::action::ActionSlots>()
            .buttons
            .insert(
                0,
                ActionButton {
                    slot: 0,
                    action: SINISTER_STRIKE,
                    kind: ACTION_KIND_SPELL,
                },
            );
    }

    /// The selections, strikes and swings sent, in wire order.
    fn strike_wire(f: &Frame) -> Vec<(&'static str, u64)> {
        f.rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::SetSelection { guid } => Some(("select", guid)),
                ClientCommand::CastSpell {
                    spell_id: SINISTER_STRIKE,
                    target: Some(guid),
                    ..
                } => Some(("cast", guid)),
                ClientCommand::AttackSwing { guid } => Some(("swing", guid)),
                _ => None,
            })
            .collect()
    }

    /// The cast attempt's attack pick: a strike pressed with no target selects the nearest enemy
    /// before its bind, so the selection goes out ahead of the cast and its swing, and the call
    /// after it reads the selection only once the cast is done, its rest moving the sent swing
    /// (`0x524f98`).
    #[test]
    fn a_strike_with_no_target_selects_the_nearest_enemy_and_casts_at_it() {
        let mut f = frame(false);
        spawn_mob(&mut f, &[]);
        with_strike(&mut f);
        run(&mut f, r#"UseAction(1) TargetUnit("party1")"#);
        assert_eq!(
            strike_wire(&f),
            vec![
                ("select", MOB),
                ("cast", MOB),
                ("swing", MOB),
                ("select", NEW),
                ("swing", NEW)
            ]
        );
    }

    /// A typed `/script` line runs with the `World` lent, so its `TargetUnit` is applied inside
    /// the line and the line's next statement reads the new target (`0x524bf0`).
    #[test]
    fn a_script_lines_target_applies_inside_the_line() {
        let mut f = frame(false);
        // The stock `/script` row (`ChatFrame.lua`), which runs the rest of the line.
        f.app
            .world()
            .non_send_resource::<UiScript>()
            .run(
                r#"SlashCmdList = { SCRIPT = function(msg) loadstring(msg)() end }
                   SLASH_SCRIPT1 = "/script""#,
            )
            .expect("the row is declared");
        f.app
            .world_mut()
            .insert_resource(crate::windows::chat::commands::SlashCommands::default());
        f.app
            .world_mut()
            .non_send_resource_mut::<UiScript>()
            .run(r#"Seen = nil"#)
            .expect("the chunk runs");
        crate::windows::chat::input::run_chat_line(
            f.app.world_mut(),
            r#"/script TargetUnit("party1") Seen = UnitExists("target") and 1 or 0"#,
        );
        let seen = f
            .app
            .world()
            .non_send_resource::<UiScript>()
            .eval::<i64>("return Seen")
            .unwrap();
        assert_eq!((seen, selected(&f)), (1, Some(NEW)));
    }

    /// The pick's selection is told before the cast it makes: `PLAYER_TARGET_CHANGED` fires inside
    /// the setter (`0x524f54`) the pick calls (`0x80d661`), ahead of the send's `UNIT_SPELLCAST_SENT`
    /// (`0x80b556`), and the send's listener reads the new target.
    #[test]
    fn a_strikes_pick_tells_the_new_target_before_the_send() {
        let mut f = frame(false);
        spawn_mob(&mut f, &[]);
        with_strike(&mut f);
        run(
            &mut f,
            r#"Seen = {}
               local l = CreateFrame("Frame")
               l:RegisterEvent("PLAYER_TARGET_CHANGED")
               l:RegisterEvent("UNIT_SPELLCAST_SENT")
               l:SetScript("OnEvent", function(_, e)
                   table.insert(Seen, e .. ":" .. tostring(UnitExists("target") and 1 or 0))
               end)
               UseAction(1)"#,
        );
        let seen = f
            .app
            .world()
            .non_send_resource::<UiScript>()
            .eval::<String>("return table.concat(Seen, ',')")
            .unwrap();
        assert_eq!(seen, "PLAYER_TARGET_CHANGED:1,UNIT_SPELLCAST_SENT:1");
    }

    /// A self-cast press passes the caster to the pick, and the reaction to oneself is 4, so the
    /// pick Tabs to the enemy. With no faction table the caster would read neutral and be kept.
    #[test]
    fn a_self_cast_strike_selects_the_nearest_enemy() {
        let mut f = frame(false);
        spawn_mob(&mut f, &[]);
        with_strike(&mut f);
        run(&mut f, r#"UseAction(1, "player")"#);
        assert_eq!(
            strike_wire(&f),
            vec![("select", MOB), ("cast", MOB), ("swing", MOB)]
        );
    }

    /// The pick's keep test drops a friend, so a strike at one retargets the nearest enemy, where
    /// the bind alone would refuse it as an invalid target.
    #[test]
    fn a_strike_at_a_friend_retargets_the_nearest_enemy() {
        let mut f = frame(true);
        with_factions(&mut f, FRIEND, &[]);
        spawn_mob(&mut f, &[(TEMPLATE, FOE)]);
        with_strike(&mut f);
        run(&mut f, "UseAction(1)");
        assert_eq!(
            strike_wire(&f),
            vec![("select", MOB), ("cast", MOB), ("swing", MOB)]
        );
    }

    /// With no enemy to acquire, the strike stops at the pick with "There is nothing to attack.",
    /// not the bind's "You have no target.".
    #[test]
    fn a_strike_with_nothing_to_attack_says_so_and_sends_nothing() {
        let mut f = frame(false);
        with_strike(&mut f);
        run(&mut f, "UseAction(1)");
        assert_eq!(casts(&f), vec![]);
        assert_eq!(selected(&f), None);
        assert_eq!(errors(&mut f), vec!["ERR_NO_ATTACK_TARGET"]);
        assert!(crate::windows::action::take_refusals(f.app.world_mut()).is_empty());
    }

    /// The pick's target setter fires inside the attempt before the rungs below it (`0x80d661` -> `0x72bdb0` -> `0x524bf0`, then `0x80d6ad`): a `PLAYER_TARGET_CHANGED` listener reads the strike not current and its select goes out first.
    #[test]
    fn a_strikes_pick_listener_runs_before_the_rest_of_the_attempt() {
        let mut f = frame(false);
        spawn_mob(&mut f, &[]);
        with_strike(&mut f);
        run(
            &mut f,
            r#"local l = CreateFrame("Frame")
               l:RegisterEvent("PLAYER_TARGET_CHANGED")
               l:SetScript("OnEvent", function()
                   if AT_PICK then return end
                   AT_PICK = IsCurrentAction(1) and 1 or 0
                   TargetUnit("party1")
               end)
               UseAction(1)"#,
        );
        let at_pick = f
            .app
            .world()
            .non_send_resource::<UiScript>()
            .eval::<i64>("return AT_PICK")
            .unwrap();
        assert_eq!(at_pick, 0, "the strike is not current at its pick's signal");
        // The attempt's guid argument stays the unit the pick bound (`0x80d65e`).
        assert_eq!(
            strike_wire(&f),
            vec![
                ("select", MOB),
                ("select", NEW),
                ("cast", MOB),
                ("swing", MOB)
            ]
        );
    }

    /// A strike held at its pick takes one `castCount`, at its attempt's top (`0x80cda8` -> `0x8050dc`); its rest below the pick keeps it.
    #[test]
    fn a_picked_strike_takes_one_count() {
        let mut f = frame(false);
        spawn_mob(&mut f, &[]);
        with_strike(&mut f);
        let next = f
            .app
            .world()
            .resource::<crate::spell::PendingCast>()
            .next_count();
        run(&mut f, "UseAction(1)");
        let counts: Vec<u8> =
            f.rx.try_iter()
                .filter_map(|c| match c {
                    ClientCommand::CastSpell {
                        spell_id: SINISTER_STRIKE,
                        count,
                        ..
                    } => Some(count),
                    _ => None,
                })
                .collect();
        assert_eq!(counts, [next]);
        assert_eq!(
            f.app
                .world()
                .resource::<crate::spell::PendingCast>()
                .next_count(),
            next.wrapping_add(1).max(1),
            "one count taken"
        );
    }

    /// `0x6b22a0`'s lines past the machine block: the version alone without an account, the realm
    /// and account without a player, then the character's lines in 12340's order and formats.
    #[test]
    fn the_bug_report_text_prints_12340_lines() {
        let version = "Version:\tWoW [Release] Build 12340 (Jun 24 2010 23:54:57)\n";
        let mut ui = benilla_ui::script::BugReportUi {
            realm: "AzerothCore".into(),
            ..Default::default()
        };
        assert_eq!(bug_report_text("", &ui, None, None, None), version);
        assert_eq!(
            bug_report_text("", &ui, Some("PROBE"), Some((0, None)), None),
            format!("{version}Realm:\tAzerothCore\nAccount:\tPROBE\n")
        );
        ui.character = Some("Macclaude (level 80 Undead Male Warrior)".into());
        ui.zone = "Durotar".into();
        ui.subzone = "Razor Hill".into();
        ui.target = Some("Training Dummy".into());
        ui.auras = vec![(Some("Battle Shout".into()), 47436), (None, 99999)];
        assert_eq!(
            bug_report_text(
                "",
                &ui,
                Some("PROBE"),
                Some((1, Some("Kalimdor".into()))),
                Some(([1.5, -2.25, 3.0], 0.5)),
            ),
            format!(
                "{version}Realm:\tAzerothCore\nAccount:\tPROBE\n\
                 Character:\tMacclaude (level 80 Undead Male Warrior)\n\
                 Map:\t\t1 (Kalimdor)\n\
                 Zone:\t\tDurotar - Razor Hill\n\
                 Position:\t1.500000 -2.250000 3.000000, 0.500000\n\
                 Target:\tTraining Dummy\n\
                 Auras:\n\tBattle Shout(47436)\n\tUNKNOWN(99999)\n"
            )
        );
        // No zone text leaves the line out; an unknown map prints its id alone.
        ui.zone.clear();
        ui.target = None;
        ui.auras.clear();
        let text = bug_report_text("", &ui, Some("PROBE"), Some((9999, None)), None);
        assert!(
            text.ends_with(
                "Map:\t\t9999\nPosition:\t0.000000 0.000000 0.000000, 0.000000\nAuras:\n"
            ),
            "{text}"
        );
    }

    /// The machine lines' formats (`0x6b22a0`): the vendor table, the clock's MHz/GHz split at 990
    /// million, the memory in MB.
    #[test]
    fn the_bug_report_machine_lines_print_12340_formats() {
        let m = BugReportMachine {
            user: Some("me".into()),
            computer: Some("box".into()),
            processors: 8,
            vendor: Some("GenuineIntel".into()),
            clocks: 3_204_000_000,
            memory_bytes: 16 << 30,
        };
        let os = if cfg!(target_os = "macos") {
            "MacOSX"
        } else if cfg!(target_os = "linux") {
            "Linux"
        } else if cfg!(windows) {
            "WinNT_Other"
        } else {
            "Unknown"
        };
        assert_eq!(
            m.lines(),
            format!(
                "Username:\tme\nComputer:\tbox\nProcessors:\t8\nProcessor vendor:\tintel\n\
                 Processor speed:\t  3.20GHz\nMemory:\t16384MB\nOS:\t\t{os}\n"
            )
        );
        let slow = BugReportMachine {
            user: None,
            computer: None,
            vendor: Some("Apple".into()),
            clocks: 800_000_000,
            ..m
        };
        assert!(slow.lines().starts_with(
            "Processors:\t8\nProcessor vendor:\tUnknown\nProcessor speed:\t800.00MHz\n"
        ));
    }

    /// The event log script: the refusal line, the cast end with its args, the chained cast and the selection updates.
    fn cast_end_log(call: &str) -> String {
        format!(
            r#"SPELL_FAILED_TARGET_AURASTATE = "Invalid target"
            SPELL_FAILED_NOT_READY = "Not yet recovered"
            SPELL_FAILED_NO_POWER = "Not enough mana"
            SPELL_FAILED_OUT_OF_RANGE = "Out of range"
            SPELL_FAILED_ITEM_NOT_READY = "Item is not ready yet."
            Seen = {{}}
            LAST_ERROR = ''
            local l = CreateFrame("Frame")
            for _, e in ipairs({{'UI_ERROR_MESSAGE', 'UNIT_SPELLCAST_FAILED', 'UNIT_SPELLCAST_FAILED_QUIET',
                                'UNIT_SPELLCAST_INTERRUPTED', 'UNIT_SPELLCAST_STOP', 'UNIT_SPELLCAST_SENT',
                                'ACTIONBAR_UPDATE_STATE', 'CURRENT_SPELL_CAST_CHANGED',
                                'START_AUTOREPEAT_SPELL'}}) do
                l:RegisterEvent(e)
            end
            l:SetScript("OnEvent", function(_, e, ...)
                if e == 'UNIT_SPELLCAST_FAILED' or e == 'UNIT_SPELLCAST_FAILED_QUIET' or e == 'UNIT_SPELLCAST_INTERRUPTED' then
                    local unit, name, rank, count = ...
                    table.insert(Seen, e .. ':' .. tostring(unit) .. ':' .. tostring(name) .. ':' .. tostring(rank) .. ':' .. tostring(count))
                elseif e == 'UNIT_SPELLCAST_SENT' then
                    local unit, name = ...
                    table.insert(Seen, e .. ':' .. tostring(unit) .. ':' .. tostring(name))
                else
                    if e == 'UI_ERROR_MESSAGE' then LAST_ERROR = tostring((...)) end
                    table.insert(Seen, e)
                end
            end)
            {call}"#
        )
    }

    /// A refused press fires `UNIT_SPELLCAST_FAILED` once for the player with the spell's name, rank and count, between the line and the finish's selection update.
    #[test]
    fn a_refused_press_ends_its_cast_once_for_the_player() {
        const REFUSED: u32 = 9160;
        let mut f = frame(true);
        let count = f
            .app
            .world()
            .resource::<crate::spell::PendingCast>()
            .next_count();
        {
            let world = f.app.world_mut();
            world.insert_resource(chain_spells(
                REFUSED,
                0,
                benilla_formats::SpellDisplay {
                    name: "Sting".into(),
                    rank: Some("Rank 2".into()),
                    targets: 0x2,
                    target_aura_state: 1,
                    ..Default::default()
                },
                benilla_formats::SpellDisplay::default(),
            ));
            world
                .resource_mut::<crate::windows::action::ActionSlots>()
                .buttons
                .insert(
                    0,
                    ActionButton {
                        slot: 0,
                        action: REFUSED,
                        kind: ACTION_KIND_SPELL,
                    },
                );
        }
        run(&mut f, &cast_end_log("UseAction(1)"));
        assert_eq!(
            chain_events(&mut f),
            format!(
                "UI_ERROR_MESSAGE,UNIT_SPELLCAST_FAILED:player:Sting:Rank 2:{count},\
                 ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED"
            )
        );
        assert!(casts(&f).is_empty(), "no packet");
        assert!(f
            .app
            .world()
            .resource::<crate::spell::PendingCast>()
            .records()
            .is_empty());
    }

    /// A refused press during a running cast sends `FAILED` with the refused count and sends no `STOP`, leaving the running cast and its bar alone (`0x7fed88`, `0x7fee38`): a different spell, a different count of the same spell, and the same count of another spell.
    #[test]
    fn a_refused_press_during_a_cast_leaves_the_running_cast_and_its_bar() {
        const CASTING: u32 = 9180;
        const REFUSED: u32 = 9181;
        // (running spell, running count offset from the refused count)
        for (running, offset, why) in [
            (CASTING, 3i8, "another spell and count"),
            (REFUSED, 3, "the same spell, another count"),
            (CASTING, 0, "another spell, the same count"),
        ] {
            let mut f = frame(true);
            let count = f
                .app
                .world()
                .resource::<crate::spell::PendingCast>()
                .next_count();
            {
                let world = f.app.world_mut();
                world.insert_resource(crate::windows::action::Spells {
                    catalog: benilla_formats::SpellCatalog::from_displays(
                        [
                            (
                                CASTING,
                                benilla_formats::SpellDisplay {
                                    name: "Long Cast".into(),
                                    ..Default::default()
                                },
                            ),
                            (
                                REFUSED,
                                benilla_formats::SpellDisplay {
                                    name: "Sting".into(),
                                    targets: 0x2,
                                    target_aura_state: 1,
                                    ..Default::default()
                                },
                            ),
                        ]
                        .into_iter()
                        .collect(),
                    ),
                    ..crate::windows::action::Spells::empty_for_tests()
                });
                world
                    .resource_mut::<crate::windows::action::ActionSlots>()
                    .buttons
                    .insert(
                        0,
                        ActionButton {
                            slot: 0,
                            action: REFUSED,
                            kind: ACTION_KIND_SPELL,
                        },
                    );
            }
            crate::windows::cast::apply_edge(
                f.app.world_mut(),
                crate::windows::cast::CastBarEdge::Start {
                    caster: ME,
                    spell_id: running,
                    cast_count: count.wrapping_add_signed(offset),
                    cast_time_ms: 1500,
                    target: None,
                    immunities: None,
                    hidden: false,
                },
            );
            run(&mut f, &cast_end_log("UseAction(1)"));
            assert_eq!(
                chain_events(&mut f),
                format!(
                    "UI_ERROR_MESSAGE,UNIT_SPELLCAST_FAILED:player:Sting::{count},\
                     ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED"
                ),
                "{why}: the refused cast's own count, no STOP"
            );
            let casting: String =
                crate::ui_host::script::live::with_live_world(f.app.world_mut(), |s| {
                    s.eval("local n = UnitCastingInfo('player') return n or ''")
                })
                .unwrap()
                .unwrap();
            assert_eq!(
                casting,
                if running == REFUSED {
                    "Sting"
                } else {
                    "Long Cast"
                },
                "{why}: the running cast keeps its bar"
            );
        }
    }

    /// A refused pet press fires `UNIT_SPELLCAST_FAILED` once for the pet token and its own name, rank and count, then the selection update.
    #[test]
    fn a_refused_pet_press_ends_its_cast_once_for_the_pet() {
        use benilla_protocol::messages::{PetActionEntry, PET_ACT_ENABLED};
        const REFUSED: u32 = 9161;
        const PET_GUID: u64 = 0x51;
        let mut f = frame(true);
        let count = f
            .app
            .world()
            .resource::<crate::spell::PendingCast>()
            .next_count();
        with_controlled_pet(&mut f, PET_GUID, REFUSED);
        {
            let world = f.app.world_mut();
            world.insert_resource(chain_spells(
                REFUSED,
                0,
                benilla_formats::SpellDisplay {
                    name: "Bite".into(),
                    targets: 0x2,
                    target_aura_state: 1,
                    attributes_ex4: 0x20,
                    ..Default::default()
                },
                benilla_formats::SpellDisplay::default(),
            ));
            world
                .resource_mut::<crate::windows::action::ActionSlots>()
                .buttons
                .insert(
                    0,
                    ActionButton {
                        slot: 0,
                        action: 0,
                        kind: crate::windows::action::ACTION_KIND_PET,
                    },
                );
            let mut bar = world.resource_mut::<crate::windows::pet::PetBar>();
            bar.spells.bar[0] = PetActionEntry::from(REFUSED | (u32::from(PET_ACT_ENABLED) << 24));
        }
        run(&mut f, &cast_end_log("UseAction(1)"));
        assert_eq!(
            chain_events(&mut f),
            format!(
                "UI_ERROR_MESSAGE,UNIT_SPELLCAST_FAILED:pet:Bite::{count},\
                 ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED,ACTIONBAR_UPDATE_STATE"
            )
        );
        assert!(casts(&f).is_empty(), "no packet");
    }

    /// `SpellStopCasting` cancels a running cast through `0x806200` and its whole finish: `FAILED_QUIET`, `STOP`, the `modalNextSpell` chain at the record's target, then the selection updates (`0x806366` -> `0x8054f0`).
    #[test]
    fn a_stop_casting_cancel_chains_the_next_spell_then_updates_the_selection() {
        const CASTED: u32 = 9182;
        const NEXT: u32 = 9183;
        let mut f = frame(true);
        {
            let world = f.app.world_mut();
            world.insert_resource(chain_spells(
                CASTED,
                NEXT,
                benilla_formats::SpellDisplay {
                    name: "Sting".into(),
                    targets: 0x2,
                    modal_next_spell: NEXT,
                    ..Default::default()
                },
                benilla_formats::SpellDisplay {
                    name: "Auto Shot".into(),
                    targets: 0x2,
                    ..Default::default()
                },
            ));
            world
                .resource_mut::<crate::windows::action::ActionSlots>()
                .buttons
                .insert(
                    0,
                    ActionButton {
                        slot: 0,
                        action: CASTED,
                        kind: ACTION_KIND_SPELL,
                    },
                );
        }
        run(&mut f, &cast_end_log("UseAction(1)"));
        let _ = casts(&f);
        let count = f
            .app
            .world()
            .resource::<crate::spell::PendingCast>()
            .current()
            .map(|r| r.count)
            .expect("the sent record");
        run(&mut f, "Seen = {}");
        crate::windows::cast::apply_edge(
            f.app.world_mut(),
            crate::windows::cast::CastBarEdge::Start {
                caster: ME,
                spell_id: CASTED,
                cast_count: count,
                cast_time_ms: 1500,
                target: Some(OLD),
                immunities: None,
                hidden: false,
            },
        );
        run(&mut f, "SpellStopCasting()");
        assert_eq!(
            chain_events(&mut f),
            format!(
                "UNIT_SPELLCAST_FAILED_QUIET:player:Sting::{count},UNIT_SPELLCAST_STOP,\
                 UNIT_SPELLCAST_SENT:player:Auto Shot,\
                 ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED,\
                 ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED"
            )
        );
        assert_eq!(casts(&f), vec![(NEXT, Some(OLD))]);
    }

    /// A refused cursor click fires `UNIT_SPELLCAST_FAILED` once for the caster with the cursor record's count, then the finish's selection update.
    #[test]
    fn a_refused_cursor_click_ends_its_cast_once() {
        const REFUSED: u32 = 9162;
        const NEXT: u32 = 9163;
        let mut f = frame(true);
        let count = f
            .app
            .world_mut()
            .resource_mut::<crate::spell::PendingCast>()
            .take_count();
        {
            let world = f.app.world_mut();
            world.insert_resource(chain_spells(
                REFUSED,
                NEXT,
                benilla_formats::SpellDisplay {
                    name: "Sting".into(),
                    targets: 0x2,
                    target_aura_state: 1,
                    modal_next_spell: 0,
                    ..Default::default()
                },
                benilla_formats::SpellDisplay::default(),
            ));
            let mut targeting = world.resource_mut::<crate::spell::SpellTargeting>();
            targeting.enter(REFUSED, CastCommit::Spell, 0x2);
            targeting.count_at_commit(count);
        }
        run(&mut f, &cast_end_log(r#"SpellTargetUnit("party1")"#));
        assert_eq!(
            chain_events(&mut f),
            format!(
                "UI_ERROR_MESSAGE,UNIT_SPELLCAST_FAILED:player:Sting::{count},\
                 ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED"
            )
        );
        assert!(casts(&f).is_empty(), "no packet");
        assert!(!f
            .app
            .world()
            .resource::<crate::spell::SpellTargeting>()
            .active());
    }

    /// A cancelled record ends through `0x7fecc0` for its caster, chains its `modalNextSpell` at its target, then releases and updates the selection (`0x806366` -> `0x8054f0`).
    #[test]
    fn a_cancelled_record_ends_then_chains_then_updates_the_selection() {
        const CANCELLED: u32 = 9164;
        const NEXT: u32 = 9165;
        const COUNT: u8 = 7;
        let mut f = frame(true);
        {
            let world = f.app.world_mut();
            world.insert_resource(chain_spells(
                CANCELLED,
                NEXT,
                benilla_formats::SpellDisplay {
                    name: "Sting".into(),
                    targets: 0x2,
                    modal_next_spell: NEXT,
                    ..Default::default()
                },
                benilla_formats::SpellDisplay {
                    name: "Auto Shot".into(),
                    targets: 0x2,
                    ..Default::default()
                },
            ));
            world
                .resource_mut::<crate::spell::PendingCast>()
                .file(crate::spell::PendingRecord {
                    spell_id: CANCELLED,
                    count: COUNT,
                    caster: ME,
                    pet: false,
                    item: None,
                    target: NEW,
                });
        }
        run(&mut f, &cast_end_log(""));
        crate::spell::cancel_casts_at(f.app.world_mut(), NEW);
        crate::ui_host::script::live::fire_handler_events(f.app.world_mut());
        assert_eq!(
            chain_events(&mut f),
            "UNIT_SPELLCAST_FAILED:player:Sting::7,\
             UNIT_SPELLCAST_SENT:player:Auto Shot,\
             ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED,\
             ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED"
        );
        assert_eq!(casts(&f), vec![(NEXT, Some(NEW))]);
        assert!(f
            .app
            .world()
            .resource::<crate::spell::PendingCast>()
            .find(CANCELLED, COUNT)
            .is_none());
    }

    /// A refused sting chains Auto Shot for no power, not ready and out of range, and a running Auto Shot stays running (`0x805587` skips the press's toggle).
    #[test]
    fn a_refused_sting_starts_auto_shot_for_power_cooldown_and_range() {
        use std::collections::HashMap;
        const STING: u32 = 9170;
        const AUTO_SHOT: u32 = 75;
        for case in ["no power", "not ready", "out of range"] {
            let mut f = frame(true);
            let count = f
                .app
                .world()
                .resource::<crate::spell::PendingCast>()
                .next_count();
            {
                let world = f.app.world_mut();
                let sting = benilla_formats::SpellDisplay {
                    name: "Serpent Sting".into(),
                    targets: 0x2,
                    modal_next_spell: AUTO_SHOT,
                    mana_cost: if case == "no power" { 10 } else { 0 },
                    range_index: if case == "out of range" { 1 } else { 0 },
                    ..Default::default()
                };
                let auto = benilla_formats::SpellDisplay {
                    name: "Auto Shot".into(),
                    targets: 0x2,
                    attributes: 0x2,
                    attributes_ex2: 0x20,
                    ..Default::default()
                };
                let mut ranges = HashMap::new();
                ranges.insert(
                    1,
                    benilla_formats::SpellRange {
                        min: 0.0,
                        max: 1.0,
                        friendly_min: 0.0,
                        friendly_max: 1.0,
                        flags: 0,
                    },
                );
                world.insert_resource(crate::windows::action::Spells {
                    catalog: benilla_formats::SpellCatalog::from_displays(
                        [(STING, sting), (AUTO_SHOT, auto)].into_iter().collect(),
                    ),
                    ranges: benilla_formats::SpellRangeCatalog::from_rows(ranges),
                    ..crate::windows::action::Spells::empty_for_tests()
                });
                world
                    .resource_mut::<crate::windows::action::ActionSlots>()
                    .buttons
                    .insert(
                        0,
                        ActionButton {
                            slot: 0,
                            action: STING,
                            kind: ACTION_KIND_SPELL,
                        },
                    );
                if case == "not ready" {
                    world
                        .resource_mut::<crate::spell::Cooldowns>()
                        .start_recovery(STING, 30_000, std::time::Instant::now());
                }
                world
                    .resource_mut::<crate::units::creature_anim::SwingFlags>()
                    .sent = true;
            }
            give_ranged_weapon(&mut f);
            run(&mut f, &cast_end_log("UseAction(1)"));
            let events = chain_events(&mut f);
            assert!(
                events.contains(&format!(
                    "UNIT_SPELLCAST_FAILED:player:Serpent Sting::{count}"
                )),
                "{case}: {events}"
            );
            let sent: Vec<_> = f.rx.try_iter().collect();
            assert!(
                sent.iter().any(|c| matches!(
                    c,
                    ClientCommand::CastSpell { spell_id, .. } if *spell_id == AUTO_SHOT
                )),
                "{case}: the chain sends Auto Shot: {sent:?}"
            );
            assert!(
                events.contains("UNIT_SPELLCAST_SENT:player:Auto Shot"),
                "{case}: {events}"
            );
            assert_eq!(
                sent.iter()
                    .filter(|c| matches!(c, ClientCommand::AttackStop))
                    .count(),
                1,
                "{case}: the starting repeat ends the melee swing: {sent:?}"
            );
            assert_eq!(
                f.app.world().resource::<crate::spell::AutoRepeatActive>().0,
                Some(AUTO_SHOT),
                "{case}: Auto Shot arms"
            );
            let pending = f.app.world().resource::<crate::spell::PendingCast>();
            assert!(pending.find(STING, count).is_none(), "{case}");
            assert!(pending.find(AUTO_SHOT, count + 1).is_some(), "{case}");

            if case == "not ready" {
                let mut f = frame(true);
                {
                    let world = f.app.world_mut();
                    world.insert_resource(chain_spells(
                        STING,
                        AUTO_SHOT,
                        benilla_formats::SpellDisplay {
                            name: "Serpent Sting".into(),
                            targets: 0x2,
                            modal_next_spell: AUTO_SHOT,
                            ..Default::default()
                        },
                        benilla_formats::SpellDisplay {
                            name: "Auto Shot".into(),
                            targets: 0x2,
                            attributes: 0x2,
                            attributes_ex2: 0x20,
                            ..Default::default()
                        },
                    ));
                    world
                        .resource_mut::<crate::windows::action::ActionSlots>()
                        .buttons
                        .insert(
                            0,
                            ActionButton {
                                slot: 0,
                                action: STING,
                                kind: ACTION_KIND_SPELL,
                            },
                        );
                    world
                        .resource_mut::<crate::spell::Cooldowns>()
                        .start_recovery(STING, 30_000, std::time::Instant::now());
                    world.resource_mut::<crate::spell::AutoRepeatActive>().0 = Some(AUTO_SHOT);
                    world
                        .resource_mut::<crate::units::creature_anim::SwingFlags>()
                        .sent = true;
                }
                give_ranged_weapon(&mut f);
                run(&mut f, &cast_end_log("UseAction(1)"));
                let sent: Vec<_> = f.rx.try_iter().collect();
                assert!(
                    !sent
                        .iter()
                        .any(|c| matches!(c, ClientCommand::CancelAutoRepeat)),
                    "the running repeat must not toggle off: {sent:?}"
                );
                assert!(
                    !sent.iter().any(|c| matches!(c, ClientCommand::AttackStop)),
                    "an already running repeat leaves the melee swing: {sent:?}"
                );
                assert_eq!(
                    f.app.world().resource::<crate::spell::AutoRepeatActive>().0,
                    Some(AUTO_SHOT),
                    "Auto Shot stays running"
                );
            }
        }
    }

    /// Re-pressing the running auto-repeat spell with `autoRangedCombat` off cancels it (`0x807560`):
    /// the repeat's pending record ends through `0x806440` -> `0x806200` (reason `0x1b`), the
    /// button stops reading current and the repeat key clears.
    #[test]
    fn toggling_auto_shot_off_with_auto_ranged_off_clears_its_record_and_button() {
        use std::collections::HashMap;
        const AUTO_SHOT: u32 = 75;
        let mut f = frame(true);
        {
            let world = f.app.world_mut();
            world.insert_resource(crate::spell::auto_combat::AutoRangedCombat(false));
            world.insert_resource(crate::windows::action::Spells {
                catalog: benilla_formats::SpellCatalog::from_displays(HashMap::from([(
                    AUTO_SHOT,
                    benilla_formats::SpellDisplay {
                        name: "Auto Shot".into(),
                        targets: 0x2,
                        attributes_ex2: 0x20,
                        ..Default::default()
                    },
                )])),
                ..crate::windows::action::Spells::empty_for_tests()
            });
            world
                .resource_mut::<crate::windows::action::PlayerActions>()
                .spells = [AUTO_SHOT].into();
        }
        slot_one(&mut f, AUTO_SHOT);
        run(&mut f, &pin_log("UseAction(1)"));
        let sent: Vec<_> = f.rx.try_iter().collect();
        assert!(
            sent.iter().any(|c| matches!(
                c,
                ClientCommand::CastSpell { spell_id, .. } if *spell_id == AUTO_SHOT
            )),
            "the first press starts Auto Shot: {sent:?}"
        );
        {
            let pending = f.app.world().resource::<crate::spell::PendingCast>();
            assert!(
                pending.records().iter().any(|r| r.spell_id == AUTO_SHOT),
                "its cast is pending"
            );
        }
        assert_eq!(
            f.app.world().resource::<crate::spell::AutoRepeatActive>().0,
            Some(AUTO_SHOT)
        );
        run(&mut f, "BEFORE = IsCurrentAction(1) and 1 or 0");
        let before: i64 = f
            .app
            .world()
            .non_send_resource::<UiScript>()
            .eval("return BEFORE")
            .unwrap();
        assert_eq!(before, 1, "the running Auto Shot's button reads current");
        run(&mut f, &pin_log("UseAction(1)"));
        let sent: Vec<_> = f.rx.try_iter().collect();
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::CancelAutoRepeat)),
            "the re-press sends the cancel: {sent:?}"
        );
        assert!(
            !f.app
                .world()
                .resource::<crate::spell::PendingCast>()
                .records()
                .iter()
                .any(|r| r.spell_id == AUTO_SHOT),
            "every pending record of the repeat ends"
        );
        assert_eq!(
            f.app.world().resource::<crate::spell::AutoRepeatActive>().0,
            None,
            "the repeat key clears"
        );
        run(&mut f, "AFTER = IsCurrentAction(1) and 1 or 0");
        let after: i64 = f
            .app
            .world()
            .non_send_resource::<UiScript>()
            .eval("return AFTER")
            .unwrap();
        assert_eq!(after, 0, "the button goes dark");
    }

    /// A server cast failure fires its line, end and selection update once, not twice.
    #[test]
    fn a_server_cast_failure_fires_its_events_once() {
        use benilla_protocol::SessionEvent;
        const BOLT: u32 = 9171;
        let mut f = frame(true);
        {
            let world = f.app.world_mut();
            world.insert_resource(chain_spells(
                BOLT,
                0,
                benilla_formats::SpellDisplay {
                    name: "Bolt".into(),
                    rank: Some("Rank 2".into()),
                    targets: 0x2,
                    ..Default::default()
                },
                benilla_formats::SpellDisplay::default(),
            ));
            world
                .resource_mut::<crate::windows::action::ActionSlots>()
                .buttons
                .insert(
                    0,
                    ActionButton {
                        slot: 0,
                        action: BOLT,
                        kind: ACTION_KIND_SPELL,
                    },
                );
        }
        run(&mut f, &cast_end_log("UseAction(1)"));
        let count = f
            .app
            .world()
            .resource::<crate::spell::PendingCast>()
            .records()
            .iter()
            .find(|r| r.spell_id == BOLT)
            .map(|r| r.count)
            .expect("the sent record");
        run(&mut f, "Seen = {}");
        let reason = benilla_protocol::messages::wotlk_cast_fail_shared(0x6f);
        crate::net::handlers::dispatch(
            f.app.world_mut(),
            vec![SessionEvent::CastResult {
                cast_count: count,
                spell_id: BOLT,
                success: false,
                reason: Some(reason),
                arg: None,
                arg2: None,
                wire_reason: Some(0x6f),
            }],
        );
        assert_eq!(
            chain_events(&mut f),
            format!(
                "UI_ERROR_MESSAGE,UNIT_SPELLCAST_FAILED:player:Bolt:Rank 2:{count},\
                 ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED"
            )
        );
    }

    /// A server failure on not-ready or in-progress cancels a running wand repeat once, with `CMSG_CANCEL_CAST` count 0 then `CMSG_CANCEL_AUTO_REPEAT_SPELL` (`0x808234`-`0x808304`).
    #[test]
    fn a_server_not_ready_failure_cancels_a_running_wand_repeat() {
        use benilla_protocol::SessionEvent;
        const BOLT: u32 = 9172;
        const SHOOT: u32 = 5019;
        let mut f = frame(true);
        {
            let world = f.app.world_mut();
            world.insert_resource(chain_spells(
                BOLT,
                SHOOT,
                benilla_formats::SpellDisplay {
                    name: "Bolt".into(),
                    ..Default::default()
                },
                benilla_formats::SpellDisplay {
                    name: "Shoot".into(),
                    targets: 0x2,
                    attributes: 0x2,
                    attributes_ex2: 0x20,
                    attributes_ex3: 0x0040_0000,
                    ..Default::default()
                },
            ));
            world.resource_mut::<crate::spell::AutoRepeatActive>().0 = Some(SHOOT);
        }
        let reason = benilla_protocol::messages::wotlk_cast_fail_shared(0x43);
        crate::net::handlers::dispatch(
            f.app.world_mut(),
            vec![SessionEvent::CastResult {
                cast_count: 1,
                spell_id: BOLT,
                success: false,
                reason: Some(reason),
                arg: None,
                arg2: None,
                wire_reason: Some(0x43),
            }],
        );
        let sent: Vec<_> = f.rx.try_iter().collect();
        assert_eq!(
            sent.iter()
                .filter(
                    |c| matches!(c, ClientCommand::CancelCast { spell_id, count }
                    if *spell_id == SHOOT && *count == 0)
                )
                .count(),
            1,
            "{sent:?}"
        );
        assert_eq!(
            sent.iter()
                .filter(|c| matches!(c, ClientCommand::CancelAutoRepeat))
                .count(),
            1,
            "{sent:?}"
        );
        assert_eq!(
            f.app.world().resource::<crate::spell::AutoRepeatActive>().0,
            None,
            "the repeat key drops"
        );
    }

    /// Puts a usable ranged weapon in slot 17 for a cast of an `Attributes & 0x2` spell
    /// (`0x80d47f`-`0x80d4e1`).
    fn give_ranged_weapon(f: &mut Frame) {
        use benilla_protocol::field::{
            FIELD_ITEM_DURABILITY, FIELD_ITEM_MAXDURABILITY, FIELD_OBJECT_TYPE,
            FIELD_PLAYER_INV_SLOT_HEAD,
        };
        const BOW: u64 = 0x4000_0000_0000_0b0b;
        let world = f.app.world_mut();
        let slot = FIELD_PLAYER_INV_SLOT_HEAD + 2 * 17;
        let me = world.resource::<GuidIndex>().0[&ME];
        {
            let mut store = world.get_mut::<ObjectStore>(me).expect("our fields");
            store.0.merge(benilla_protocol::ObjectFields::from_pairs(&[
                (slot, BOW as u32),
                (slot + 1, (BOW >> 32) as u32),
            ]));
        }
        crate::items::test_spawn_item(
            world,
            BOW,
            benilla_protocol::ObjectFields::from_pairs(&[
                (FIELD_OBJECT_TYPE, 0x2),
                (FIELD_ITEM_DURABILITY, 45),
                (FIELD_ITEM_MAXDURABILITY, 45),
            ]),
            false,
        );
    }

    /// `UseAction(1)` presses `spell`.
    fn slot_one(f: &mut Frame, spell: u32) {
        let button = ActionButton {
            slot: 0,
            action: spell,
            kind: ACTION_KIND_SPELL,
        };
        let world = f.app.world_mut();
        world
            .resource_mut::<crate::windows::action::ActionSlots>()
            .buttons
            .insert(0, button);
    }

    /// The next attempt's cast count.
    fn next_count(f: &Frame) -> u8 {
        let pending = f.app.world().resource::<crate::spell::PendingCast>();
        pending.next_count()
    }

    /// [`cast_end_log`] with the mana and cooldown lines the player's own handler reads.
    fn pin_log(call: &str) -> String {
        format!(
            "ERR_OUT_OF_MANA = 'Not enough mana'\n\
             ERR_SPELL_COOLDOWN = 'Spell is not ready yet.'\n{}",
            cast_end_log(call)
        )
    }

    /// The cast and cancel packets sent since the last call.
    fn cast_packets(f: &Frame) -> Vec<ClientCommand> {
        let sent = f.rx.try_iter();
        sent.filter(|c| {
            matches!(
                c,
                ClientCommand::CastSpell { .. }
                    | ClientCommand::PetCastSpell { .. }
                    | ClientCommand::CancelCast { .. }
                    | ClientCommand::CancelAutoRepeat
            )
        })
        .collect()
    }

    const PINNED: u32 = 9201;
    const PIN_NEXT: u32 = 9202;
    const REPEATER: u32 = 9203;

    /// A spell that costs mana we do not have, so its press is refused ahead of the send.
    fn unpaid(name: &str) -> benilla_formats::SpellDisplay {
        benilla_formats::SpellDisplay {
            name: name.into(),
            targets: 0x2,
            mana_cost: 10,
            ..Default::default()
        }
    }

    /// An auto-repeat spell that asks nothing.
    fn repeater() -> benilla_formats::SpellDisplay {
        benilla_formats::SpellDisplay {
            name: "Repeater".into(),
            targets: 0x2,
            attributes: 0x2,
            attributes_ex2: 0x20,
            ..Default::default()
        }
    }

    /// A press refused again inside 3 s shows no second line but still ends its cast and chains (`0x808af2` -> `0x808b44`).
    #[test]
    fn a_repeated_refusal_without_its_line_still_ends_and_finishes_the_cast() {
        let mut f = frame(true);
        let first = next_count(&f);
        let refused = benilla_formats::SpellDisplay {
            modal_next_spell: PIN_NEXT,
            ..unpaid("Sting")
        };
        let next = benilla_formats::SpellDisplay {
            name: "Next".into(),
            targets: 0x2,
            ..Default::default()
        };
        f.app
            .world_mut()
            .insert_resource(chain_spells(PINNED, PIN_NEXT, refused, next));
        slot_one(&mut f, PINNED);
        run(&mut f, &pin_log("UseAction(1)"));
        assert!(chain_events(&mut f).starts_with("UI_ERROR_MESSAGE,"));
        assert_eq!(casts(&f), [(PIN_NEXT, Some(OLD))]);
        run(&mut f, "Seen = {} UseAction(1)");
        assert_eq!(
            chain_events(&mut f),
            format!(
                "UNIT_SPELLCAST_FAILED:player:Sting::{},UNIT_SPELLCAST_SENT:player:Next,\
                 ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED,\
                 ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED",
                first + 2
            )
        );
        assert_eq!(casts(&f), [(PIN_NEXT, Some(OLD))]);
    }

    /// A line that waits for its item's record ends the cast quietly in its place (`0x8086db` -> `0x808705`).
    #[test]
    fn a_refusal_whose_line_waits_for_an_item_ends_the_cast_quietly() {
        let mut f = frame(true);
        let count = next_count(&f);
        let spell = benilla_formats::SpellDisplay {
            name: "Totem".into(),
            totems: [5175, 0],
            ..Default::default()
        };
        f.app.world_mut().insert_resource(chain_spells(
            PINNED,
            PIN_NEXT,
            spell,
            Default::default(),
        ));
        slot_one(&mut f, PINNED);
        run(&mut f, &pin_log("UseAction(1)"));
        assert_eq!(
            chain_events(&mut f),
            format!(
                "UNIT_SPELLCAST_FAILED_QUIET:player:Totem::{count},\
                 ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED"
            )
        );
    }

    /// A refused press of the very spell being cast ends its own count alone: the running cast has another (`0x7fed8c`, `0x7fee38`).
    #[test]
    fn a_refused_press_of_the_running_spell_leaves_its_running_cast() {
        let mut f = frame(true);
        let count = next_count(&f);
        f.app.world_mut().insert_resource(chain_spells(
            PINNED,
            PIN_NEXT,
            unpaid("Bolt"),
            Default::default(),
        ));
        slot_one(&mut f, PINNED);
        crate::windows::cast::apply_edge(
            f.app.world_mut(),
            crate::windows::cast::CastBarEdge::Start {
                caster: ME,
                spell_id: PINNED,
                cast_count: count + 7,
                cast_time_ms: 1500,
                target: None,
                immunities: None,
                hidden: false,
            },
        );
        run(&mut f, &pin_log("UseAction(1)"));
        assert_eq!(
            chain_events(&mut f),
            format!(
                "UI_ERROR_MESSAGE,UNIT_SPELLCAST_FAILED:player:Bolt::{count},\
                 ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED"
            )
        );
        run(&mut f, "Casting = UnitCastingInfo('player')");
        let script = f.app.world().non_send_resource::<UiScript>();
        assert_eq!(script.eval::<String>("return Casting").unwrap(), "Bolt");
    }

    /// A press refused ahead of the send runs no attempt tail: no repeat is armed (`0x739650`'s false -> `0x80d249`, past `0x80d99b`).
    #[test]
    fn a_repeat_spell_refused_before_its_send_arms_no_repeat() {
        let mut f = frame(true);
        let count = next_count(&f);
        let spell = benilla_formats::SpellDisplay {
            mana_cost: 10,
            ..repeater()
        };
        f.app.world_mut().insert_resource(chain_spells(
            REPEATER,
            PIN_NEXT,
            spell,
            Default::default(),
        ));
        slot_one(&mut f, REPEATER);
        give_ranged_weapon(&mut f);
        run(&mut f, &pin_log("UseAction(1)"));
        assert_eq!(
            chain_events(&mut f),
            format!(
                "UI_ERROR_MESSAGE,UNIT_SPELLCAST_FAILED:player:Repeater::{count},\
                 ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED"
            )
        );
        let repeat = f.app.world().resource::<crate::spell::AutoRepeatActive>();
        assert_eq!(repeat.0, None);
    }

    /// `press` refused for mana or, with `cooling`, not ready, while a repeat spell with `ex3` runs: the events, and whether each cancel was sent.
    fn refused_beside_a_repeat(ex3: u32, cooling: bool) -> (String, Vec<ClientCommand>) {
        let mut f = frame(true);
        let spell = benilla_formats::SpellDisplay {
            mana_cost: if cooling { 0 } else { 10 },
            ..unpaid("Bolt")
        };
        let repeat = benilla_formats::SpellDisplay {
            attributes_ex3: ex3,
            ..repeater()
        };
        let world = f.app.world_mut();
        world.insert_resource(chain_spells(PINNED, REPEATER, spell, repeat));
        world.resource_mut::<crate::spell::AutoRepeatActive>().0 = Some(REPEATER);
        if cooling {
            world
                .resource_mut::<crate::spell::Cooldowns>()
                .start_recovery(PINNED, 30_000, std::time::Instant::now());
        }
        slot_one(&mut f, PINNED);
        let log =
            pin_log("UseAction(1)").replace("'START_AUTOREPEAT_SPELL'", "'STOP_AUTOREPEAT_SPELL'");
        run(&mut f, &log);
        let events = chain_events(&mut f);
        (events, cast_packets(&f))
    }

    /// A press refused not ready cancels a running repeat whose spell has `AttributesEx3` 0x400000, with both packets, ahead of the line (`0x808234`-`0x808304`).
    #[test]
    fn a_press_refused_not_ready_cancels_the_running_wand_before_its_line() {
        let (events, sent) = refused_beside_a_repeat(0x40_0000, true);
        assert!(
            events.starts_with("STOP_AUTOREPEAT_SPELL,UI_ERROR_MESSAGE,UNIT_SPELLCAST_FAILED:"),
            "{events}"
        );
        assert!(
            matches!(
                sent[..],
                [
                    ClientCommand::CancelCast {
                        spell_id: REPEATER,
                        count: 0
                    },
                    ClientCommand::CancelAutoRepeat
                ]
            ),
            "{sent:?}"
        );
        for (ex3, cooling, why) in [
            (!0x40_0000, true, "a repeat without the bit (0x808279)"),
            (0x40_0000, false, "another reason (0x808245)"),
        ] {
            let (events, sent) = refused_beside_a_repeat(ex3, cooling);
            assert!(events.starts_with("UI_ERROR_MESSAGE,"), "{why}: {events}");
            assert!(sent.is_empty(), "{why}: {sent:?}");
        }
    }

    /// The fizzle sounds written since the last call.
    fn fizzles(f: &mut Frame) -> Vec<u32> {
        let mut sounds = f
            .app
            .world_mut()
            .resource_mut::<Messages<benilla_session::net::ServerSoundMessage>>();
        sounds.drain().map(|s| s.sound_id).collect()
    }

    /// Every refusal we are told of fizzles once on us, a press's and the server's; `DONT_REPORT` is silent (`0x808325`-`0x80832f`).
    #[test]
    fn a_refused_cast_fizzles_once_unless_unreported() {
        use benilla_protocol::SessionEvent;
        const FIZZLE: u32 = 1103;
        let mut f = frame(true);
        let spell = benilla_formats::SpellDisplay {
            school_mask: 1,
            ..unpaid("Bolt")
        };
        let mut spells = chain_spells(PINNED, PIN_NEXT, spell, Default::default());
        spells.catalog =
            spells
                .catalog
                .with_fizzle_sounds([Some(FIZZLE), None, None, None, None, None, None]);
        f.app.world_mut().insert_resource(spells);
        slot_one(&mut f, PINNED);
        run(&mut f, "UseAction(1)");
        assert_eq!(fizzles(&mut f), [FIZZLE], "the press");
        for (wire, want) in [(0x6f, vec![FIZZLE]), (0x1b, vec![])] {
            let failed = SessionEvent::CastResult {
                cast_count: 9,
                spell_id: PINNED,
                success: false,
                reason: Some(benilla_protocol::messages::wotlk_cast_fail_shared(wire)),
                arg: None,
                arg2: None,
                wire_reason: Some(wire),
            };
            crate::net::handlers::dispatch(f.app.world_mut(), vec![failed]);
            assert_eq!(fizzles(&mut f), want, "the server's {wire:#x}");
        }
    }

    /// A pet's cast refused ahead of its send ends for the pet and chains with the pet as caster (`0x808b5e`, `0x80558d`).
    #[test]
    fn a_pets_cast_refused_before_its_send_ends_and_chains_as_the_pet() {
        use benilla_protocol::messages::{PetActionEntry, PET_ACT_ENABLED};
        const PET_GUID: u64 = 0x51;
        let mut f = frame(true);
        with_controlled_pet(&mut f, PET_GUID, PINNED);
        let count = next_count(&f);
        let refused = benilla_formats::SpellDisplay {
            attributes_ex4: 0x20,
            modal_next_spell: PIN_NEXT,
            ..unpaid("Bite")
        };
        let next = benilla_formats::SpellDisplay {
            name: "Next".into(),
            targets: 0x2,
            attributes_ex4: 0x20,
            ..Default::default()
        };
        let world = f.app.world_mut();
        world.insert_resource(chain_spells(PINNED, PIN_NEXT, refused, next));
        world
            .resource_mut::<crate::windows::pet::PetBar>()
            .spells
            .bar[0] = PetActionEntry::from(PINNED | (u32::from(PET_ACT_ENABLED) << 24));
        world
            .resource_mut::<crate::windows::action::ActionSlots>()
            .buttons
            .insert(
                0,
                ActionButton {
                    slot: 0,
                    action: 0,
                    kind: crate::windows::action::ACTION_KIND_PET,
                },
            );
        run(&mut f, &pin_log("UseAction(1)"));
        let events = chain_events(&mut f);
        let ends = events.matches("UNIT_SPELLCAST_FAILED").count();
        assert_eq!(ends, 1, "{events}");
        assert!(
            events.starts_with(&format!(
                "UI_ERROR_MESSAGE,UNIT_SPELLCAST_FAILED:pet:Bite::{count},"
            )),
            "{events}"
        );
        let sent = cast_packets(&f);
        assert!(
            matches!(
                sent[..],
                [ClientCommand::PetCastSpell {
                    spell_id: PIN_NEXT,
                    ..
                }]
            ),
            "{sent:?}"
        );
    }

    /// An item use's cursor refusal ends for the player, whose cast it is, not for the item its record names (`0x80cdd9`, `0x808b5e`).
    #[test]
    fn an_item_uses_refused_cursor_click_ends_for_the_player() {
        let mut f = frame(true);
        let spell = benilla_formats::SpellDisplay {
            name: "Bandage".into(),
            targets: 0x2,
            target_aura_state: 1,
            ..Default::default()
        };
        let world = f.app.world_mut();
        world.insert_resource(chain_spells(PINNED, PIN_NEXT, spell, Default::default()));
        let count = world
            .resource_mut::<crate::spell::PendingCast>()
            .take_count();
        let commit = CastCommit::Item {
            bag_index: 0xff,
            slot: 23,
            entry: 1251,
            item_guid: 0x4000_0000_0000_0001,
            on_object: None,
        };
        let mut targeting = world.resource_mut::<crate::spell::SpellTargeting>();
        targeting.enter(PINNED, commit, 0x2);
        targeting.count_at_commit(count);
        run(&mut f, &pin_log(r#"SpellTargetUnit("party1")"#));
        assert_eq!(
            chain_events(&mut f),
            format!(
                "UI_ERROR_MESSAGE,UNIT_SPELLCAST_FAILED:player:Bandage::{count},\
                 ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED"
            )
        );
        let pending = f.app.world().resource::<crate::spell::PendingCast>();
        assert!(pending.records().is_empty(), "the record is released");
    }

    /// The events and casts of a cancelled pet record cast by `caster`, its spell in the table or not, chaining to [`PIN_NEXT`].
    fn cancelled_pet_record(caster: u64, known: bool) -> (String, usize) {
        let mut f = frame(true);
        let cancelled = benilla_formats::SpellDisplay {
            name: "Bite".into(),
            modal_next_spell: PIN_NEXT,
            ..Default::default()
        };
        let id = if known { PINNED } else { PINNED + 90 };
        let world = f.app.world_mut();
        world.insert_resource(chain_spells(id, PIN_NEXT, cancelled, Default::default()));
        // The gone caster is the unit we control, so only its absence stops the finish.
        let me = world.resource::<GuidIndex>().0[&ME];
        let summon = (benilla_protocol::field::FIELD_UNIT_SUMMON, 0x99);
        let mut store = world.get_mut::<ObjectStore>(me).expect("our fields");
        store
            .0
            .merge(benilla_protocol::ObjectFields::from_pairs(&[summon]));
        let new = world.resource::<GuidIndex>().0[&NEW];
        world
            .entity_mut(new)
            .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            ])));
        world
            .resource_mut::<crate::spell::PendingCast>()
            .file(crate::spell::PendingRecord {
                pet: true,
                target: OLD,
                ..crate::spell::PendingRecord::player(PINNED, 7, caster)
            });
        run(&mut f, &pin_log(""));
        crate::spell::cancel_casts_at(f.app.world_mut(), OLD);
        crate::ui_host::script::live::fire_handler_events(f.app.world_mut());
        let casts = cast_packets(&f).len();
        (chain_events(&mut f), casts)
    }

    /// A cancelled record ends for its own caster, which neither chains nor updates the selection when it is not ours (`0x805518`); a gone caster (`0x806345`) and a missing spell row (`0x80622d`) end nothing.
    #[test]
    fn a_cancelled_record_of_another_or_gone_caster_runs_no_finish() {
        assert_eq!(
            cancelled_pet_record(NEW, true),
            ("UNIT_SPELLCAST_FAILED:party1:Bite::7".to_string(), 0)
        );
        assert_eq!(cancelled_pet_record(0x99, true), (String::new(), 0));
        assert_eq!(cancelled_pet_record(NEW, false), (String::new(), 0));
    }

    /// A cancelled cast chains at the unit its record names, not at the selection (`0x805587`-`0x805595`).
    #[test]
    fn a_cancelled_record_chains_at_its_own_target() {
        let mut f = frame(true);
        let cancelled = benilla_formats::SpellDisplay {
            modal_next_spell: PIN_NEXT,
            ..Default::default()
        };
        let next = benilla_formats::SpellDisplay {
            targets: 0x2,
            ..Default::default()
        };
        let world = f.app.world_mut();
        world.insert_resource(chain_spells(PINNED, PIN_NEXT, cancelled, next));
        world
            .resource_mut::<crate::spell::PendingCast>()
            .file(crate::spell::PendingRecord {
                target: NEW,
                ..crate::spell::PendingRecord::player(PINNED, 7, ME)
            });
        crate::spell::cancel_casts_at(world, NEW);
        crate::ui_host::script::live::fire_handler_events(world);
        assert_eq!(casts(&f), [(PIN_NEXT, Some(NEW))]);
    }

    /// A refused shot's chained repeat ends the melee swing only when it starts and the swing gate holds, and leaves it when the repeat already runs (`0x800a0c` ahead of `0x800a5d`).
    #[test]
    fn a_chained_repeat_already_running_leaves_the_melee_swing() {
        for (running, swinging, stops) in [
            (None, false, 0),
            (None, true, 1),
            (Some(REPEATER), false, 0),
            (Some(REPEATER), true, 0),
        ] {
            let mut f = frame(true);
            let shot = benilla_formats::SpellDisplay {
                modal_next_spell: REPEATER,
                ..unpaid("Shot")
            };
            let world = f.app.world_mut();
            world.insert_resource(chain_spells(PINNED, REPEATER, shot, repeater()));
            world.resource_mut::<crate::spell::AutoRepeatActive>().0 = running;
            world
                .resource_mut::<crate::units::creature_anim::SwingFlags>()
                .sent = swinging;
            slot_one(&mut f, PINNED);
            give_ranged_weapon(&mut f);
            run(&mut f, "UseAction(1)");
            let sent: Vec<_> = f.rx.try_iter().collect();
            let count = |of: fn(&ClientCommand) -> bool| sent.iter().filter(|c| of(c)).count();
            assert_eq!(
                count(|c| matches!(
                    c,
                    ClientCommand::CastSpell {
                        spell_id: REPEATER,
                        ..
                    }
                )),
                1,
                "{running:?}/{swinging}: {sent:?}"
            );
            assert_eq!(
                count(|c| matches!(c, ClientCommand::AttackStop)),
                stops,
                "{running:?}/{swinging}: {sent:?}"
            );
            assert_eq!(
                f.app.world().resource::<crate::spell::AutoRepeatActive>().0,
                Some(REPEATER),
                "{running:?}/{swinging}: the repeat stays running"
            );
        }
    }

    /// Our own fields' packet with `field` at `value` over a button whose reagents are never carried: the usable signals, each with what `IsUsableAction` answers.
    fn usable_after(field: u16, value: u32, spell: benilla_formats::SpellDisplay) -> String {
        let mut f = frame(false);
        let world = f.app.world_mut();
        world.insert_resource(chain_spells(PINNED, PIN_NEXT, spell, Default::default()));
        world
            .resource_mut::<crate::spell::SpellModifiers>()
            .set_class_family(7);
        let me = world.resource::<GuidIndex>().0[&ME];
        let mut store = world.get_mut::<ObjectStore>(me).expect("our fields");
        store.0 = std::mem::take(&mut store.0)
            .into_created(benilla_protocol::messages::ObjectType::Player);
        slot_one(&mut f, PINNED);
        run(
            &mut f,
            r#"Seen = {}
            local l = CreateFrame("Frame")
            l:RegisterEvent('ACTIONBAR_UPDATE_USABLE')
            l:SetScript("OnEvent", function() table.insert(Seen, IsUsableAction(1) and 'lit' or 'grey') end)"#,
        );
        let changed = benilla_protocol::SessionEvent::ObjectValues {
            guid: ME,
            fields: benilla_protocol::ObjectFields::from_pairs(&[(field, value)]),
        };
        crate::net::handlers::dispatch(f.app.world_mut(), vec![changed]);
        chain_events(&mut f)
    }

    /// Each no-reagent-cost word's change repaints the bar in its packet (`0x6cde10`), which reads the waiver.
    #[test]
    fn a_no_reagent_cost_word_lights_the_button_in_its_packet() {
        use benilla_protocol::field::FIELD_PLAYER_NO_REAGENT_COST_1;
        let mut reagents = [(0, 0); 8];
        reagents[0] = (17056, 1);
        for word in 0..3u16 {
            let spell = benilla_formats::SpellDisplay {
                spell_family: 7,
                spell_family_flags: 1 << (32 * word),
                reagents,
                ..Default::default()
            };
            let field = FIELD_PLAYER_NO_REAGENT_COST_1 + word;
            assert_eq!(usable_after(field, 1, spell), "lit", "word {word}");
        }
    }

    /// The preparation bit repaints the bar through its aura packet's usable update (`0x72fbfb`), never the own-flags watch (`0x728f96`, `0x728fa3`, `0x73c4ea`).
    #[test]
    fn the_preparation_flag_repaints_through_its_aura_packet() {
        use benilla_protocol::messages::{AuraRecord, AuraUpdate, ObjectType};
        let mut f = frame(false);
        let mut reagents = [(0, 0); 8];
        reagents[0] = (17056, 1);
        let spell = benilla_formats::SpellDisplay {
            attributes_ex5: 0x2,
            reagents,
            ..Default::default()
        };
        let world = f.app.world_mut();
        world.insert_resource(chain_spells(PINNED, PIN_NEXT, spell, Default::default()));
        let me = world.resource::<GuidIndex>().0[&ME];
        let mut store = world.get_mut::<ObjectStore>(me).expect("our fields");
        store.0 = std::mem::take(&mut store.0).into_created(ObjectType::Player);
        slot_one(&mut f, PINNED);
        run(
            &mut f,
            r#"Seen = {}
            local l = CreateFrame("Frame")
            l:RegisterEvent('ACTIONBAR_UPDATE_USABLE')
            l:SetScript("OnEvent", function() table.insert(Seen, IsUsableAction(1) and 'lit' or 'grey') end)"#,
        );
        let changed = benilla_protocol::SessionEvent::ObjectValues {
            guid: ME,
            fields: benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_FLAGS,
                0x20,
            )]),
        };
        crate::net::handlers::dispatch(f.app.world_mut(), vec![changed]);
        assert_eq!(
            chain_events(&mut f),
            "",
            "the flags watch does not repaint for the preparation bit"
        );
        let aura = benilla_protocol::SessionEvent::AuraUpdate(AuraUpdate {
            all: false,
            unit: ME,
            slots: vec![(
                0,
                Some(AuraRecord {
                    spell_id: 9999,
                    flags: 0x01,
                    level: 1,
                    stacks: 1,
                    caster: None,
                    duration_ms: None,
                }),
            )],
        });
        crate::net::handlers::dispatch(f.app.world_mut(), vec![aura]);
        assert_eq!(chain_events(&mut f), "lit");
    }

    /// A cursor's out-of-range click ends once through `0x808200`, clears the cursor (`0x7fee74`-`0x7fee85`) and chains once at the clicked unit (`0x80c2de`, `0x805587`).
    #[test]
    fn a_cursor_click_out_of_range_ends_once_and_chains_at_the_clicked_unit() {
        const STING: u32 = 9301;
        const NEXT: u32 = 9302;
        let mut f = frame(true);
        let world = f.app.world_mut();
        let mut ranges = std::collections::HashMap::new();
        ranges.insert(
            1,
            benilla_formats::SpellRange {
                min: 0.0,
                max: 1.0,
                friendly_min: 0.0,
                friendly_max: 1.0,
                flags: 0,
            },
        );
        let mut spells = chain_spells(
            STING,
            NEXT,
            benilla_formats::SpellDisplay {
                name: "Sting".into(),
                targets: 0x2,
                range_index: 1,
                target_aura_state: 1,
                modal_next_spell: NEXT,
                ..Default::default()
            },
            benilla_formats::SpellDisplay {
                name: "Next".into(),
                targets: 0x2,
                ..Default::default()
            },
        );
        spells.ranges = benilla_formats::SpellRangeCatalog::from_rows(ranges);
        world.insert_resource(spells);
        let count = world
            .resource_mut::<crate::spell::PendingCast>()
            .take_count();
        let mut targeting = world.resource_mut::<crate::spell::SpellTargeting>();
        targeting.enter(STING, CastCommit::Spell, 0x2);
        targeting.count_at_commit(count);
        run(&mut f, &pin_log(r#"SpellTargetUnit("party1")"#));
        let events = chain_events(&mut f);
        assert_eq!(
            events.matches("UNIT_SPELLCAST_FAILED").count(),
            1,
            "one FAILED for the cursor's cast: {events}"
        );
        assert_eq!(
            events.matches("UNIT_SPELLCAST_FAILED_QUIET").count(),
            0,
            "no second end: {events}"
        );
        assert_eq!(
            events.matches("UNIT_SPELLCAST_SENT:player:Next").count(),
            1,
            "one chain send: {events}"
        );
        assert!(
            events.contains(&format!("UNIT_SPELLCAST_FAILED:player:Sting::{count}")),
            "{events}"
        );
        assert_eq!(
            casts(&f),
            [(NEXT, Some(NEW))],
            "chained at the clicked unit"
        );
        assert!(
            !f.app
                .world()
                .resource::<crate::spell::SpellTargeting>()
                .active(),
            "the end clears the cursor"
        );
    }

    /// A refused shot's chained repeat that is itself refused cancels the running repeat once (`0x80836e`, `0x808394`-`0x8083c6`).
    #[test]
    fn a_chained_running_repeat_refused_cancels_the_repeat() {
        let mut f = frame(true);
        let shot = benilla_formats::SpellDisplay {
            modal_next_spell: REPEATER,
            ..unpaid("Shot")
        };
        let repeat = benilla_formats::SpellDisplay {
            mana_cost: 10,
            ..repeater()
        };
        let world = f.app.world_mut();
        world.insert_resource(chain_spells(PINNED, REPEATER, shot, repeat));
        world.resource_mut::<crate::spell::AutoRepeatActive>().0 = Some(REPEATER);
        slot_one(&mut f, PINNED);
        let log = pin_log("UseAction(1)").replace(
            "'START_AUTOREPEAT_SPELL'",
            "'START_AUTOREPEAT_SPELL', 'STOP_AUTOREPEAT_SPELL'",
        );
        run(&mut f, &log);
        let events = chain_events(&mut f);
        assert_eq!(
            events
                .matches("UNIT_SPELLCAST_FAILED:player:Repeater")
                .count(),
            1,
            "{events}"
        );
        assert_eq!(
            events.matches("STOP_AUTOREPEAT_SPELL").count(),
            1,
            "{events}"
        );
        let sent = cast_packets(&f);
        assert_eq!(
            sent.iter()
                .filter(|c| matches!(c, ClientCommand::CancelAutoRepeat))
                .count(),
            1,
            "{sent:?}"
        );
        assert_eq!(
            f.app.world().resource::<crate::spell::AutoRepeatActive>().0,
            None,
            "the repeat key drops"
        );
    }

    /// A server's not-ready failure of the running repeat itself sends `CMSG_CANCEL_CAST` count 0 then `CMSG_CANCEL_AUTO_REPEAT_SPELL` (`0x8082cc`, `0x8082d3`).
    #[test]
    fn a_server_not_ready_failure_of_the_wand_itself_sends_both_cancels() {
        use benilla_protocol::SessionEvent;
        const SHOOT: u32 = 5019;
        let mut f = frame(true);
        {
            let world = f.app.world_mut();
            world.insert_resource(chain_spells(
                SHOOT,
                PIN_NEXT,
                benilla_formats::SpellDisplay {
                    name: "Shoot".into(),
                    targets: 0x2,
                    attributes: 0x2,
                    attributes_ex2: 0x20,
                    attributes_ex3: 0x0040_0000,
                    ..Default::default()
                },
                Default::default(),
            ));
            world.resource_mut::<crate::spell::AutoRepeatActive>().0 = Some(SHOOT);
        }
        let reason = benilla_protocol::messages::wotlk_cast_fail_shared(0x43);
        crate::net::handlers::dispatch(
            f.app.world_mut(),
            vec![SessionEvent::CastResult {
                cast_count: 1,
                spell_id: SHOOT,
                success: false,
                reason: Some(reason),
                arg: None,
                arg2: None,
                wire_reason: Some(0x43),
            }],
        );
        let sent = cast_packets(&f);
        assert!(
            matches!(
                sent[..],
                [
                    ClientCommand::CancelCast {
                        spell_id: SHOOT,
                        count: 0
                    },
                    ClientCommand::CancelAutoRepeat
                ]
            ),
            "{sent:?}"
        );
        assert_eq!(
            f.app.world().resource::<crate::spell::AutoRepeatActive>().0,
            None
        );
    }

    /// Another spell refused for a ranged reason ends the active player's ranged mode (`0x808376`-`0x8083e6`) without cancelling a running repeat.
    #[test]
    fn a_ranged_refusal_of_another_spell_ends_the_ranged_mode() {
        const STING: u32 = 9311;
        const SHOOT: u32 = 5019;
        let mut f = frame(true);
        let me = f.app.world().resource::<GuidIndex>().0[&ME];
        {
            let world = f.app.world_mut();
            let mut ranges = std::collections::HashMap::new();
            ranges.insert(
                1,
                benilla_formats::SpellRange {
                    min: 0.0,
                    max: 1.0,
                    friendly_min: 0.0,
                    friendly_max: 1.0,
                    flags: 0,
                },
            );
            let mut spells = chain_spells(
                STING,
                SHOOT,
                benilla_formats::SpellDisplay {
                    name: "Sting".into(),
                    targets: 0x2,
                    range_index: 1,
                    ..Default::default()
                },
                benilla_formats::SpellDisplay {
                    name: "Shoot".into(),
                    targets: 0x2,
                    attributes: 0x2,
                    attributes_ex2: 0x20,
                    ..Default::default()
                },
            );
            spells.ranges = benilla_formats::SpellRangeCatalog::from_rows(ranges);
            world.insert_resource(spells);
            world.resource_mut::<crate::spell::AutoRepeatActive>().0 = Some(SHOOT);
            world.entity_mut(me).insert((
                crate::units::creature_anim::AutoRepeatArmed,
                crate::units::creature_anim::NockedAmmo { display_id: 1 },
                crate::units::creature_anim::NockLatch,
            ));
            slot_one(&mut f, STING);
        }
        run(&mut f, &pin_log("UseAction(1)"));
        let world = f.app.world();
        assert!(
            world
                .get::<crate::units::creature_anim::AutoRepeatArmed>(me)
                .is_none(),
            "ranged mode ended"
        );
        assert!(world
            .get::<crate::units::creature_anim::NockedAmmo>(me)
            .is_none());
        assert_eq!(
            world.resource::<crate::spell::AutoRepeatActive>().0,
            Some(SHOOT),
            "another spell's failure leaves the repeat running"
        );
        assert!(
            !cast_packets(&f)
                .iter()
                .any(|c| matches!(c, ClientCommand::CancelAutoRepeat)),
            "no repeat cancel"
        );
    }

    /// A finish with count 0 still runs the `modalNextSpell` chain (`0x80551e`) and skips only the selection update (`0x8055ab`).
    #[test]
    fn a_zero_count_finish_chains_but_skips_the_selection_update() {
        const SPELL: u32 = 9312;
        const NEXT: u32 = 9313;
        let mut f = frame(true);
        {
            let world = f.app.world_mut();
            world.insert_resource(chain_spells(
                SPELL,
                NEXT,
                benilla_formats::SpellDisplay {
                    modal_next_spell: NEXT,
                    ..Default::default()
                },
                benilla_formats::SpellDisplay {
                    name: "Next".into(),
                    targets: 0x2,
                    ..Default::default()
                },
            ));
        }
        run(&mut f, &cast_end_log(""));
        crate::windows::cast::apply_edge(
            f.app.world_mut(),
            crate::windows::cast::CastBarEdge::RefusalFinish(crate::spell::RefusalFinish {
                spell_id: SPELL,
                cast_count: 0,
                caster: ME,
                unit: None,
                gate: true,
                target: 0,
            }),
        );
        crate::ui_host::script::live::fire_handler_events(f.app.world_mut());
        assert_eq!(casts(&f), [(NEXT, Some(OLD))], "the chain runs at count 0");
        let events = chain_events(&mut f);
        assert!(
            events.contains("UNIT_SPELLCAST_SENT:player:Next"),
            "{events}"
        );
        assert_eq!(
            events.matches("ACTIONBAR_UPDATE_STATE").count(),
            1,
            "only the chain send's own selection update, none from the finish: {events}"
        );
    }

    /// `0x80d154`: a possessed player refuses a melee or restricted spell, a fleeing one a non-melee spell, both with `CANT_DO_THAT_RIGHT_NOW` (`0xad`).
    #[test]
    fn possessed_and_fleeing_players_refuse_with_cant_do_that_right_now() {
        const MELEE: u32 = 9321;
        const PLAIN: u32 = 9322;
        let log = pin_log("UseAction(1)").replace(
            "SPELL_FAILED_TARGET_AURASTATE = \"Invalid target\"",
            "SPELL_FAILED_TARGET_AURASTATE = \"Invalid target\"\n\
             SPELL_FAILED_CANT_DO_THAT_RIGHT_NOW = \"Can't do that right now\"",
        );
        let log = log.replace(
            "SPELL_FAILED_CANT_DO_THAT_RIGHT_NOW = \"Can't do that right now\"",
            "SPELL_FAILED_CANT_DO_THAT_RIGHT_NOW = \"Can't do that right now\"\n\
             SPELL_FAILED_FLEEING = \"Can't do that while fleeing\"",
        );
        let make = |flag: u32, spell: u32| -> Frame {
            let mut f = frame(true);
            {
                let world = f.app.world_mut();
                world.insert_resource(chain_spells(
                    MELEE,
                    PLAIN,
                    benilla_formats::SpellDisplay {
                        name: "Melee".into(),
                        targets: 0x2,
                        attributes_ex2: 0x20,
                        ..Default::default()
                    },
                    benilla_formats::SpellDisplay {
                        name: "Plain".into(),
                        targets: 0x2,
                        ..Default::default()
                    },
                ));
                let me = world.resource::<GuidIndex>().0[&ME];
                let mut store = world.get_mut::<ObjectStore>(me).expect("our fields");
                store.0.merge(benilla_protocol::ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_UNIT_FLAGS,
                    flag,
                )]));
                slot_one(&mut f, spell);
            }
            f
        };
        let mut f = make(0x0100_0000, MELEE);
        run(&mut f, &log);
        assert_eq!(
            error_text(&mut f),
            "Can't do that right now",
            "possessed melee refused"
        );
        assert!(casts(&f).is_empty());
        let mut f = make(0x0100_0000, PLAIN);
        run(&mut f, &log);
        assert_eq!(
            casts(&f),
            [(PLAIN, Some(OLD))],
            "possessed non-melee passes"
        );
        let mut f = make(0x0080_0000, PLAIN);
        run(&mut f, &log);
        assert_eq!(
            error_text(&mut f),
            "Can't do that right now",
            "fleeing non-melee refused"
        );
        assert!(casts(&f).is_empty());
        let mut f = make(0x0080_0000, MELEE);
        run(&mut f, &log);
        assert_eq!(
            error_text(&mut f),
            "Can't do that while fleeing",
            "fleeing melee passes the restricted arm and meets the cc arm"
        );
        assert!(casts(&f).is_empty());
    }

    /// `0x80d264`, `0x80d2b2`: while a loot target stands, disenchanting fails `NOT_WHILE_LOOTING` and item enchanting `SPELL_IN_PROGRESS`.
    #[test]
    fn loot_target_refuses_disenchant_and_enchanting_casts() {
        const DISENCHANT: u32 = 9331;
        const ENCHANT: u32 = 9332;
        let log = pin_log("UseAction(1)").replace(
            "SPELL_FAILED_TARGET_AURASTATE = \"Invalid target\"",
            "SPELL_FAILED_TARGET_AURASTATE = \"Invalid target\"\n\
             SPELL_FAILED_NOT_WHILE_LOOTING = \"You can't do that while looting\"\n\
             SPELL_FAILED_SPELL_IN_PROGRESS = \"Another action is in progress\"",
        );
        for (spell, reason) in [(DISENCHANT, 0x4a), (ENCHANT, 0x69)] {
            let mut f = frame(true);
            {
                let world = f.app.world_mut();
                world.insert_resource(chain_spells(
                    DISENCHANT,
                    ENCHANT,
                    benilla_formats::SpellDisplay {
                        name: "Disenchant".into(),
                        targets: 0x2,
                        effects: [99, 0, 0],
                        ..Default::default()
                    },
                    benilla_formats::SpellDisplay {
                        name: "Enchant".into(),
                        targets: 0x2,
                        effects: [53, 0, 0],
                        ..Default::default()
                    },
                ));
                world.resource_mut::<crate::windows::loot::LootLatch>().0 = Some(OLD);
                slot_one(&mut f, spell);
            }
            run(&mut f, &log);
            let events = chain_events(&mut f);
            assert!(
                events.starts_with("UI_ERROR_MESSAGE,UNIT_SPELLCAST_FAILED"),
                "{spell:#x}: {events}"
            );
            let text = error_text(&mut f);
            let want = if reason == 0x4a {
                "You can't do that while looting"
            } else {
                "Another action is in progress"
            };
            assert_eq!(text, want, "{spell:#x}");
            assert!(casts(&f).is_empty());
        }
    }

    /// `0x80d3e1`: `AttributesEx7` bit 0x8 needs `UNIT_FIELD_FLAGS_2` bit 0x40000, else `SPELL_UNAVAILABLE`; `0x80cd18`: `Attributes` bit 0x40 ends silently and takes no count.
    #[test]
    fn the_ex7_flag_gate_and_the_passive_silent_exit() {
        const GATED: u32 = 9341;
        const PASSIVE: u32 = 9342;
        let build = |flags2: Option<u32>, spell: u32| -> Frame {
            let mut f = frame(true);
            let world = f.app.world_mut();
            world.insert_resource(chain_spells(
                GATED,
                PASSIVE,
                benilla_formats::SpellDisplay {
                    name: "Gated".into(),
                    targets: 0x2,
                    attributes_ex7: 0x8,
                    ..Default::default()
                },
                benilla_formats::SpellDisplay {
                    name: "Passive".into(),
                    targets: 0x2,
                    attributes: 0x40,
                    ..Default::default()
                },
            ));
            if let Some(flags2) = flags2 {
                let me = world.resource::<GuidIndex>().0[&ME];
                let mut store = world.get_mut::<ObjectStore>(me).expect("our fields");
                store.0.merge(benilla_protocol::ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_UNIT_FLAGS_2,
                    flags2,
                )]));
            }
            slot_one(&mut f, spell);
            f
        };
        let mut f = build(None, PASSIVE);
        let before = next_count(&f);
        run(&mut f, &pin_log("UseAction(1)"));
        assert_eq!(chain_events(&mut f), "", "silent");
        assert!(casts(&f).is_empty());
        assert_eq!(next_count(&f), before, "no count taken");
        let log = pin_log("UseAction(1)").replace(
            "SPELL_FAILED_TARGET_AURASTATE = \"Invalid target\"",
            "SPELL_FAILED_TARGET_AURASTATE = \"Invalid target\"\n\
             SPELL_FAILED_SPELL_UNAVAILABLE = \"Spell unavailable\"",
        );
        let mut f = build(None, GATED);
        run(&mut f, &log);
        let events = chain_events(&mut f);
        assert!(
            events.starts_with("UI_ERROR_MESSAGE,UNIT_SPELLCAST_FAILED:"),
            "{events}"
        );
        assert_eq!(error_text(&mut f), "Spell unavailable", "{events}");
        assert!(casts(&f).is_empty());
        let mut f = build(Some(0x40000), GATED);
        run(&mut f, &log);
        assert_eq!(casts(&f), [(GATED, Some(OLD))], "the flags 2 bit passes");
    }

    /// `0x80d0be` -> `0x8055c0`: a profession opener opens its window, signals `SUCCEEDED` and finishes, sending no cast packet.
    #[test]
    fn a_profession_opener_signals_succeeded_and_sends_nothing() {
        const PROFESSION: u32 = 9351;
        let mut f = frame(true);
        f.app.world_mut().insert_resource(chain_spells(
            PROFESSION,
            PIN_NEXT,
            benilla_formats::SpellDisplay {
                name: "Profession".into(),
                effects: [benilla_formats::SPELL_EFFECT_TRADE_SKILL, 0, 0],
                ..Default::default()
            },
            Default::default(),
        ));
        slot_one(&mut f, PROFESSION);
        run(
            &mut f,
            &cast_end_log("UseAction(1)").replace(
                "'UNIT_SPELLCAST_SENT',",
                "'UNIT_SPELLCAST_SENT', 'UNIT_SPELLCAST_SUCCEEDED',",
            ),
        );
        let events = chain_events(&mut f);
        assert!(events.contains("UNIT_SPELLCAST_SUCCEEDED"), "{events}");
        assert!(!events.contains("UNIT_SPELLCAST_FAILED"), "{events}");
        assert!(casts(&f).is_empty(), "no cast packet");
    }

    /// `0x7fee74` compares the ended record with the cursor's own: another caster's end of the same spell and count leaves the cursor up, while the player's own clears it.
    #[test]
    fn a_foreign_casters_end_leaves_our_cursors_record_alone() {
        const STING: u32 = 9361;
        let mut f = frame(true);
        {
            let world = f.app.world_mut();
            world.insert_resource(chain_spells(
                STING,
                0,
                benilla_formats::SpellDisplay {
                    name: "Sting".into(),
                    targets: 0x2,
                    ..Default::default()
                },
                Default::default(),
            ));
            let mut targeting = world.resource_mut::<crate::spell::SpellTargeting>();
            targeting.enter(STING, CastCommit::Spell, 0x2);
            targeting.count_at_commit(5);
        }
        for edge in [
            crate::windows::cast::CastBarEdge::Failed {
                caster: NEW,
                spell_id: STING,
                cast_count: 5,
                reason: 0x3c,
            },
            crate::windows::cast::CastBarEdge::Go {
                caster: NEW,
                spell_id: STING,
                cast_count: 5,
                cast_flags: 0,
            },
            crate::windows::cast::CastBarEdge::Succeeded {
                caster: NEW,
                spell_id: STING,
                cast_count: 5,
            },
            crate::windows::cast::CastBarEdge::Cancelled {
                caster: NEW,
                spell_id: STING,
                cast_count: 5,
                reason: 0x1b,
            },
        ] {
            crate::windows::cast::apply_edge(f.app.world_mut(), edge);
            crate::ui_host::script::live::fire_handler_events(f.app.world_mut());
            assert!(
                f.app
                    .world()
                    .resource::<crate::spell::SpellTargeting>()
                    .active(),
                "a foreign caster's end leaves our cursor up"
            );
        }
        crate::windows::cast::apply_edge(
            f.app.world_mut(),
            crate::windows::cast::CastBarEdge::Failed {
                caster: ME,
                spell_id: STING,
                cast_count: 5,
                reason: 0x3c,
            },
        );
        crate::ui_host::script::live::fire_handler_events(f.app.world_mut());
        assert!(
            !f.app
                .world()
                .resource::<crate::spell::SpellTargeting>()
                .active(),
            "our own end clears the cursor"
        );
    }

    /// `0x7fee2c` signals before `0x7fee85` clears: a `UNIT_SPELLCAST_FAILED` handler of a refused cursor cast reads `SpellIsTargeting()` true, and it is gone once the press returns.
    #[test]
    fn a_refused_cursor_casts_failed_handler_still_sees_the_word() {
        const STING: u32 = 9362;
        let mut f = frame(true);
        let count = f
            .app
            .world_mut()
            .resource_mut::<crate::spell::PendingCast>()
            .take_count();
        {
            let world = f.app.world_mut();
            world.insert_resource(chain_spells(
                STING,
                0,
                benilla_formats::SpellDisplay {
                    name: "Sting".into(),
                    targets: 0x2,
                    target_aura_state: 1,
                    ..Default::default()
                },
                Default::default(),
            ));
            let mut targeting = world.resource_mut::<crate::spell::SpellTargeting>();
            targeting.enter(STING, CastCommit::Spell, 0x2);
            targeting.count_at_commit(count);
        }
        run(
            &mut f,
            r#"SEEN = ''
               local l = CreateFrame('Frame')
               l:RegisterEvent('UNIT_SPELLCAST_FAILED')
               l:SetScript('OnEvent', function(_, e, unit, name, _, n)
                   SEEN = e .. ':' .. tostring(unit) .. ':' .. tostring(name) .. ':' .. tostring(n)
                       .. ':' .. tostring(SpellIsTargeting())
               end)
               SpellTargetUnit('party1')"#,
        );
        let seen: String = f
            .app
            .world()
            .non_send_resource::<UiScript>()
            .eval("return SEEN")
            .unwrap();
        assert_eq!(
            seen,
            format!("UNIT_SPELLCAST_FAILED:player:Sting:{count}:1")
        );
        let after: Option<i64> = f
            .app
            .world()
            .non_send_resource::<UiScript>()
            .eval("return SpellIsTargeting()")
            .unwrap();
        assert_eq!(after, None, "cleared after its listeners");
        assert!(casts(&f).is_empty(), "no packet");
    }

    /// `0x80b4f6` clears the cursor's record after the packet (`0x80b4ee`): a deferred send's
    /// form-drop listener still reads `SpellIsTargeting()` true, and the `SENT` listener sees it gone.
    #[test]
    fn a_deferred_cursor_send_keeps_the_word_until_the_packet() {
        use benilla_formats::{ShapeshiftForm, SpellDisplay};
        use std::collections::HashMap;
        const CURSOR: u32 = 9201;
        const FORM_AURA: u32 = 9202;
        let mut f = frame(true);
        let count = f
            .app
            .world_mut()
            .resource_mut::<crate::spell::PendingCast>()
            .take_count();
        {
            let world = f.app.world_mut();
            let mut spells = crate::windows::action::Spells::empty_for_tests();
            spells.catalog = benilla_formats::SpellCatalog::from_displays(HashMap::from([
                (
                    CURSOR,
                    SpellDisplay {
                        name: "Heal".into(),
                        targets: 0x2,
                        attributes: 0x0001_0000,
                        ..Default::default()
                    },
                ),
                (
                    FORM_AURA,
                    SpellDisplay {
                        name: "Bear Form".into(),
                        shapeshift_form: Some(1),
                        ..Default::default()
                    },
                ),
            ]));
            spells.forms.insert(1, ShapeshiftForm::default());
            world.insert_resource(spells);
            let me = world
                .query_filtered::<Entity, With<SelfPlayer>>()
                .single(world)
                .expect("our player");
            world.entity_mut(me).insert((
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8),
                    (benilla_protocol::field::FIELD_UNIT_BYTES_2, 1u32 << 24),
                ])),
                crate::units::unit_auras::UnitAuras::of(
                    ME,
                    &[(
                        0,
                        FORM_AURA,
                        benilla_protocol::messages::AURA_UPDATE_FLAG_CANCELABLE,
                    )],
                ),
            ));
            let mut targeting = world.resource_mut::<crate::spell::SpellTargeting>();
            targeting.enter(CURSOR, CastCommit::Spell, 0x2);
            targeting.count_at_commit(count);
        }
        run(
            &mut f,
            r#"SEEN = {}
               local l = CreateFrame('Frame')
               l:RegisterEvent('UPDATE_SHAPESHIFT_FORM')
               l:RegisterEvent('UNIT_SPELLCAST_SENT')
               l:SetScript('OnEvent', function(_, e)
                   table.insert(SEEN, e .. ':' .. tostring(SpellIsTargeting()))
               end)
               SpellTargetUnit('party1')"#,
        );
        let seen: String = f
            .app
            .world()
            .non_send_resource::<UiScript>()
            .eval("return table.concat(SEEN, ',')")
            .unwrap();
        assert_eq!(seen, "UPDATE_SHAPESHIFT_FORM:1,UNIT_SPELLCAST_SENT:nil");
        assert_eq!(casts(&f), vec![(CURSOR, Some(NEW))]);
        let after: Option<i64> = f
            .app
            .world()
            .non_send_resource::<UiScript>()
            .eval("return SpellIsTargeting()")
            .unwrap();
        assert_eq!(after, None, "cleared once the packet goes out");
    }

    /// A cursor cast refused with the ranged out-of-range reason keeps the ranged mode: the record is still the cursor's when `0x808200` runs, so `0x808363` -> `0x80838c` skips `0x72afe0`, and the end clears the cursor.
    #[test]
    fn a_refused_cursor_cast_keeps_the_ranged_mode_and_ends_the_cursor() {
        const STING: u32 = 9363;
        const SHOOT: u32 = 5019;
        let mut f = frame(true);
        let me = f.app.world().resource::<GuidIndex>().0[&ME];
        let count = f
            .app
            .world_mut()
            .resource_mut::<crate::spell::PendingCast>()
            .take_count();
        {
            let world = f.app.world_mut();
            world.insert_resource(chain_spells(
                STING,
                0,
                benilla_formats::SpellDisplay {
                    name: "Sting".into(),
                    targets: 0x2,
                    ..Default::default()
                },
                Default::default(),
            ));
            world.resource_mut::<crate::spell::AutoRepeatActive>().0 = Some(SHOOT);
            world.entity_mut(me).insert((
                crate::units::creature_anim::AutoRepeatArmed,
                crate::units::creature_anim::NockedAmmo { display_id: 1 },
                crate::units::creature_anim::NockLatch,
            ));
            let mut targeting = world.resource_mut::<crate::spell::SpellTargeting>();
            targeting.enter(STING, CastCommit::Spell, 0x2);
            targeting.count_at_commit(count);
        }
        run(&mut f, &pin_log(r#"SpellTargetUnit("party9")"#));
        let world = f.app.world();
        assert!(
            world
                .get::<crate::units::creature_anim::AutoRepeatArmed>(me)
                .is_some(),
            "the ranged mode stays"
        );
        assert!(world
            .get::<crate::units::creature_anim::NockedAmmo>(me)
            .is_some());
        assert!(world
            .get::<crate::units::creature_anim::NockLatch>(me)
            .is_some());
        assert_eq!(
            world.resource::<crate::spell::AutoRepeatActive>().0,
            Some(SHOOT),
            "the repeat runs on"
        );
        assert!(
            !world.resource::<crate::spell::SpellTargeting>().active(),
            "the end clears the cursor"
        );
        assert!(casts(&f).is_empty(), "no packet");
    }

    /// Esc in the latency window, after a cast went out before its start: `0x806200` still ends the sent record (`0x7fecc0`), firing `FAILED_QUIET` with its name and count and no `STOP`, then the finish's selection update.
    #[test]
    fn esc_before_the_start_ends_the_sent_record_quietly() {
        const CASTED: u32 = 9364;
        let mut f = frame(true);
        {
            let world = f.app.world_mut();
            world.insert_resource(chain_spells(
                CASTED,
                0,
                benilla_formats::SpellDisplay {
                    name: "Sting".into(),
                    targets: 0x2,
                    ..Default::default()
                },
                Default::default(),
            ));
        }
        slot_one(&mut f, CASTED);
        run(&mut f, "UseAction(1)");
        let count = f
            .app
            .world()
            .resource::<crate::spell::PendingCast>()
            .current()
            .expect("the sent record")
            .count;
        run(&mut f, &cast_end_log("SpellStopCasting()"));
        assert_eq!(
            chain_events(&mut f),
            format!(
                "UNIT_SPELLCAST_FAILED_QUIET:player:Sting::{count},\
                 ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED"
            ),
            "no STOP: no cast had started"
        );
        assert!(!f
            .app
            .world()
            .resource::<crate::spell::PendingCast>()
            .in_flight());
    }

    /// Auto Shot on slot 1, pressed once with `autoRangedCombat` off, so it repeats with its cast
    /// pending; its packets are drained and a listener logs the quiet end and the stop.
    fn auto_shot_repeating() -> Frame {
        const AUTO_SHOT: u32 = 75;
        let mut f = frame(true);
        {
            let world = f.app.world_mut();
            world.insert_resource(crate::spell::auto_combat::AutoRangedCombat(false));
            world.insert_resource(chain_spells(
                AUTO_SHOT,
                PIN_NEXT,
                benilla_formats::SpellDisplay {
                    name: "Auto Shot".into(),
                    targets: 0x2,
                    attributes: 0x2,
                    attributes_ex2: 0x20,
                    ..Default::default()
                },
                Default::default(),
            ));
            world
                .resource_mut::<crate::windows::action::PlayerActions>()
                .spells = [AUTO_SHOT].into();
        }
        give_ranged_weapon(&mut f);
        slot_one(&mut f, AUTO_SHOT);
        run(&mut f, "UseAction(1)");
        assert_eq!(repeat_state(&f), (Some(AUTO_SHOT), 1), "the shot repeats");
        f.rx.try_iter().count();
        run(
            &mut f,
            r#"Seen = {}
            local l = CreateFrame("Frame")
            l:RegisterEvent('UNIT_SPELLCAST_FAILED_QUIET')
            l:RegisterEvent('STOP_AUTOREPEAT_SPELL')
            l:SetScript("OnEvent", function(_, e)
                table.insert(Seen, e .. (IsAutoRepeatAction(1) and ' on' or ' off'))
            end)"#,
        );
        f
    }

    /// The repeating spell, and how many casts are pending.
    fn repeat_state(f: &Frame) -> (Option<u32>, usize) {
        let world = f.app.world();
        (
            world.resource::<crate::spell::AutoRepeatActive>().0,
            world
                .resource::<crate::spell::PendingCast>()
                .records()
                .len(),
        )
    }

    /// Starting the melee attack over a running Auto Shot cancels the repeat with its pending cast
    /// (`0x8075e2` -> `0x806440`), whose quiet end comes ahead of the stop event (`0x807609`).
    #[test]
    fn an_attack_over_auto_shot_ends_its_pending_cast_before_the_stop() {
        let mut f = auto_shot_repeating();
        run(&mut f, "AttackTarget()");
        assert_eq!(repeat_state(&f), (None, 0));
        let seen = chain_events(&mut f);
        let events: Vec<&str> = seen
            .split(',')
            .filter_map(|e| e.split(' ').next())
            .collect();
        assert_eq!(
            events,
            ["UNIT_SPELLCAST_FAILED_QUIET", "STOP_AUTOREPEAT_SPELL"]
        );
        let (_, rest): (Vec<_>, Vec<_>) = cast_packets(&f)
            .into_iter()
            .partition(|c| matches!(c, ClientCommand::CancelAutoRepeat));
        assert!(
            !rest
                .iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { .. })),
            "{rest:?}"
        );
    }

    /// The repeat is cleared after its records end (`0x8075e2`, then `0x8075fb`): the pending cast's
    /// quiet end still reads Auto Shot repeating, the stop event reads it over.
    #[test]
    fn the_pending_shots_end_still_reads_the_repeat_running() {
        let mut f = auto_shot_repeating();
        run(&mut f, "UseAction(1)");
        assert_eq!(
            chain_events(&mut f),
            "UNIT_SPELLCAST_FAILED_QUIET on,STOP_AUTOREPEAT_SPELL off"
        );
    }

    /// A quiet end that cancels the repeat itself clears the cell before the outer cancel reads it:
    /// the outer cancel returns at `0x8075ea` and fires no second stop.
    #[test]
    fn a_quiet_end_handler_cancelling_the_repeat_skips_the_outer_stop() {
        let mut f = auto_shot_repeating();
        run(
            &mut f,
            r#"local l = CreateFrame("Frame")
            l:RegisterEvent("UNIT_SPELLCAST_FAILED_QUIET")
            l:SetScript("OnEvent", function()
                if not RePressed then RePressed = true; UseAction(1) end
            end)"#,
        );
        run(&mut f, "UseAction(1)");
        assert_eq!(repeat_state(&f), (None, 0));
        let seen = chain_events(&mut f);
        assert_eq!(seen.matches("STOP_AUTOREPEAT_SPELL").count(), 1, "{seen}");
    }

    /// A stop handler that restarts the repeat runs the melee leave (`0x807616` -> `0x6d5f70`) once
    /// its listeners return.
    #[test]
    fn a_stop_handler_restarting_the_repeat_gets_the_melee_leave() {
        let mut f = auto_shot_repeating();
        let me = f.app.world().resource::<GuidIndex>().0[&ME];
        f.app
            .world_mut()
            .entity_mut(me)
            .insert(crate::units::creature_anim::Engaged(OLD));
        f.rx.try_iter().count();
        run(
            &mut f,
            r#"local l = CreateFrame("Frame")
            l:RegisterEvent("STOP_AUTOREPEAT_SPELL")
            l:SetScript("OnEvent", function()
                if not Restarted then Restarted = true; UseAction(1) end
            end)"#,
        );
        run(&mut f, "UseAction(1)");
        assert_eq!(
            repeat_state(&f).0,
            Some(75),
            "the handler restarted Auto Shot"
        );
        let sent: Vec<_> = f.rx.try_iter().collect();
        assert!(
            sent.iter().any(|c| matches!(c, ClientCommand::AttackStop)),
            "{sent:?}"
        );
    }

    /// The server's cancel runs the same body without the send (`0x807573`-`0x807577`): the pending
    /// cast ends and no `CMSG_CANCEL_AUTO_REPEAT_SPELL` answers; with an auto-ranged spell set the
    /// stop event is skipped (`0x8075f4`, `0x807605`).
    #[test]
    fn the_servers_repeat_cancel_ends_the_pending_shot_without_answering() {
        for (ranged, stops) in [(None, 1), (Some(75), 0)] {
            let mut f = auto_shot_repeating();
            f.app
                .world_mut()
                .resource_mut::<crate::spell::AutoRepeatActive>()
                .1 = ranged;
            crate::net::handlers::dispatch(
                f.app.world_mut(),
                vec![benilla_protocol::SessionEvent::CancelAutoRepeat { guid: ME }],
            );
            assert_eq!(repeat_state(&f), (None, 0), "{ranged:?}");
            let seen = chain_events(&mut f);
            assert_eq!(
                seen.matches("STOP_AUTOREPEAT_SPELL").count(),
                stops,
                "{ranged:?}: {seen}"
            );
            assert_eq!(
                seen.matches("UNIT_SPELLCAST_FAILED_QUIET").count(),
                1,
                "{ranged:?}: {seen}"
            );
            assert!(
                !cast_packets(&f)
                    .iter()
                    .any(|c| matches!(c, ClientCommand::CancelAutoRepeat)),
                "{ranged:?}"
            );
        }
    }

    /// Adds the target's change to the log, with whether Auto Shot still repeats.
    fn watch_target_repeat(f: &mut Frame) {
        run(
            f,
            r#"local t = CreateFrame("Frame")
            t:RegisterEvent('PLAYER_TARGET_CHANGED')
            t:SetScript("OnEvent", function(_, e)
                table.insert(Seen, e .. (IsAutoRepeatAction(1) and ' on' or ' off'))
            end)"#,
        );
    }

    /// A break of our selected target ends the repeat's pending record first (`0x524358`-`0x52436e`
    /// -> `0x8075e2` -> `0x806440` -> `0x806200`), the quiet end still reading the repeat on, then
    /// clears and stops it (`0x8075fb`, `0x807609`) ahead of the target's `PLAYER_TARGET_CHANGED`
    /// (`0x52437a`).
    #[test]
    fn a_break_of_our_target_ends_the_pending_shot_before_the_stop_and_target_changed() {
        let mut f = auto_shot_repeating();
        watch_target_repeat(&mut f);
        crate::net::handlers::dispatch(
            f.app.world_mut(),
            vec![benilla_protocol::SessionEvent::BreakTarget { guid: OLD }],
        );
        assert_eq!(repeat_state(&f), (None, 0));
        assert_eq!(
            chain_events(&mut f),
            "UNIT_SPELLCAST_FAILED_QUIET on,STOP_AUTOREPEAT_SPELL off,PLAYER_TARGET_CHANGED off"
        );
        let wire: Vec<&str> =
            f.rx.try_iter()
                .filter_map(|c| match c {
                    ClientCommand::CancelAutoRepeat => Some("cancel"),
                    ClientCommand::SetSelection { guid: 0 } => Some("select"),
                    _ => None,
                })
                .collect();
        assert_eq!(wire, ["cancel", "select"]);
    }

    /// A stand-state death of our selected target ends the repeat's pending record first
    /// (`0x73f127` -> `0x71eecb` -> `0x807560`), the quiet end reading the repeat on, then clears
    /// and stops it (`0x8075fb`, `0x807609`) ahead of the target's `PLAYER_TARGET_CHANGED`.
    #[test]
    fn a_target_standing_dead_ends_the_pending_shot_before_the_stop_and_target_changed() {
        use benilla_protocol::field::{
            FIELD_OBJECT_TYPE, FIELD_UNIT_BYTES_1, FIELD_UNIT_DYNAMIC_FLAGS,
        };
        let mut f = auto_shot_repeating();
        watch_target_repeat(&mut f);
        let old = f.app.world().resource::<GuidIndex>().0[&OLD];
        if let Some(mut store) = f.app.world_mut().get_mut::<ObjectStore>(old) {
            store.0 = benilla_protocol::ObjectFields::from_pairs(&[
                (FIELD_OBJECT_TYPE, 0x9),
                (HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            ])
            .into_created(benilla_protocol::messages::ObjectType::Unit);
        }
        crate::net::handlers::dispatch(
            f.app.world_mut(),
            vec![benilla_protocol::SessionEvent::ObjectValues {
                guid: OLD,
                fields: benilla_protocol::ObjectFields::from_pairs(&[
                    (FIELD_UNIT_BYTES_1, 7),
                    (FIELD_UNIT_DYNAMIC_FLAGS, 0),
                ]),
            }],
        );
        assert_eq!(repeat_state(&f), (None, 0));
        assert_eq!(
            chain_events(&mut f),
            "UNIT_SPELLCAST_FAILED_QUIET on,STOP_AUTOREPEAT_SPELL off,PLAYER_TARGET_CHANGED off"
        );
    }

    /// Attack's own row beside Heal, and a log of every cast event with its unit.
    fn with_attack(f: &mut Frame) {
        f.app.world_mut().insert_resource(chain_spells(
            crate::windows::action::SPELL_ATTACK,
            PIN_NEXT,
            benilla_formats::SpellDisplay {
                name: "Attack".into(),
                effects: [78, 0, 0],
                attributes: 0x10,
                ..Default::default()
            },
            Default::default(),
        ));
        f.app
            .world_mut()
            .resource_mut::<crate::windows::action::PlayerActions>()
            .spells = [crate::windows::action::SPELL_ATTACK].into();
        run(
            f,
            r#"Seen = {}
            local l = CreateFrame("Frame")
            for _, e in ipairs({'SENT', 'SUCCEEDED', 'FAILED', 'FAILED_QUIET', 'INTERRUPTED', 'START',
                                'STOP'}) do
                l:RegisterEvent('UNIT_SPELLCAST_' .. e)
            end
            l:SetScript("OnEvent", function(_, e, unit, name)
                table.insert(Seen, e .. ':' .. unit .. ':' .. name)
            end)"#,
        );
    }

    /// The Attack spell swings at the unit its cast names, not at the selection (`0x80d1ff`-`0x80d209`
    /// passes the attempt's target).
    #[test]
    fn an_attack_cast_at_a_unit_swings_at_that_unit() {
        use benilla_protocol::field::FIELD_UNIT_TARGET;
        let mut f = frame(true);
        with_factions(&mut f, FOE, &[]);
        spawn_mob(&mut f, &[(TEMPLATE, FOE)]);
        with_attack(&mut f);
        // The party member targets the mob.
        let world = f.app.world_mut();
        let member = world.resource::<GuidIndex>().0[&NEW];
        world
            .entity_mut(member)
            .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                (TEMPLATE, OURS),
                (FIELD_UNIT_TARGET, MOB as u32),
                (FIELD_UNIT_TARGET + 1, (MOB >> 32) as u32),
            ])));
        assert_eq!(f.app.world().resource::<Selection>().guid, Some(OLD));
        run(&mut f, r#"CastSpellByID(6603, "party1target")"#);
        assert_eq!(swings(&f).0, vec![MOB]);
        assert_eq!(
            chain_events(&mut f),
            "UNIT_SPELLCAST_SUCCEEDED:player:Attack"
        );
    }

    /// The Attack spell while attacking stops the attack (`0x72c3f3`), which still answers 1
    /// (`0x72c4fd`): the cast ends succeeded, once, with no cast packet.
    #[test]
    fn an_attack_cast_while_attacking_stops_and_succeeds() {
        let mut f = frame(true);
        with_attack(&mut f);
        let me = f.app.world().resource::<GuidIndex>().0[&ME];
        f.app
            .world_mut()
            .entity_mut(me)
            .insert(crate::units::creature_anim::Engaged(OLD));
        run(&mut f, "CastSpellByID(6603)");
        let sent: Vec<_> = f.rx.try_iter().collect();
        assert!(
            sent.iter().any(|c| matches!(c, ClientCommand::AttackStop)),
            "{sent:?}"
        );
        assert!(
            !sent.iter().any(|c| matches!(
                c,
                ClientCommand::AttackSwing { .. } | ClientCommand::CastSpell { .. }
            )),
            "{sent:?}"
        );
        assert_eq!(
            chain_events(&mut f),
            "UNIT_SPELLCAST_SUCCEEDED:player:Attack"
        );
        assert_eq!(repeat_state(&f).1, 0, "no record is left");
    }

    /// A refused attack icon releases the cast with no event of any kind (`0x80d212` -> `0x80d24b`):
    /// only the validator's own line shows, and nothing is sent or pending.
    #[test]
    fn a_refused_attack_cast_ends_with_the_validators_line_alone() {
        let mut f = frame(true);
        with_factions(&mut f, FRIEND, &[]);
        with_attack(&mut f);
        run(&mut f, "CastSpellByID(6603)");
        assert_eq!(chain_events(&mut f), "");
        assert_eq!(errors(&mut f), vec!["ERR_INVALID_ATTACK_TARGET"]);
        let sent: Vec<_> = f.rx.try_iter().collect();
        assert!(
            !sent.iter().any(|c| matches!(
                c,
                ClientCommand::AttackSwing { .. }
                    | ClientCommand::AttackStop
                    | ClientCommand::CastSpell { .. }
            )),
            "{sent:?}"
        );
        assert_eq!(repeat_state(&f).1, 0, "no record is left");
    }

    /// The ammo slot's clicks on the wire (`0x5e8667`-`0x5e87ce`): arrows from the pack load by
    /// entry, a click takes them off with entry 0, and dropping them back loads them again.
    #[test]
    fn the_ammo_slot_clicks_send_set_ammo() {
        use benilla_protocol::field as p;
        use benilla_protocol::SessionEvent;
        const ARROWS: u64 = 0x4000_0000_0000_0a0a;
        const ARROW_ENTRY: u32 = 2512;
        let mut f = frame(false);
        let world = f.app.world_mut();
        let mut arrow = crate::items::test_template("Arrow");
        (arrow.class, arrow.subclass) = (6, 2);
        world
            .resource_mut::<crate::items::Items>()
            .insert_template(ARROW_ENTRY, Some(arrow));
        crate::items::test_spawn_item(
            world,
            ARROWS,
            benilla_protocol::ObjectFields::from_pairs(&[
                (p::FIELD_OBJECT_TYPE, 0x3),
                (p::FIELD_OBJECT_ENTRY, ARROW_ENTRY),
                (p::FIELD_ITEM_OWNER, ME as u32),
                (p::FIELD_ITEM_CONTAINED, ME as u32),
                (p::FIELD_ITEM_STACK_COUNT, 200),
            ])
            .into_created(benilla_protocol::messages::ObjectType::Item),
            false,
        );
        let me = world.resource::<GuidIndex>().0[&ME];
        let mut store = world.get_mut::<ObjectStore>(me).expect("our fields");
        store.0 = std::mem::take(&mut store.0)
            .into_created(benilla_protocol::messages::ObjectType::Player);
        store.0.merge(benilla_protocol::ObjectFields::from_pairs(&[
            (p::FIELD_PLAYER_PACK_SLOT_1, ARROWS as u32),
            (p::FIELD_PLAYER_PACK_SLOT_1 + 1, (ARROWS >> 32) as u32),
        ]));
        f.rx.try_iter().count();
        // The entries sent by one verb, then the server's answer in the ammo field.
        let click = |f: &mut Frame, verb: &str| {
            run(f, verb);
            let sent: Vec<u32> =
                f.rx.try_iter()
                    .filter_map(|c| match c {
                        ClientCommand::SetAmmo { entry } => Some(entry),
                        _ => None,
                    })
                    .collect();
            if let [entry] = sent[..] {
                crate::net::handlers::dispatch(
                    f.app.world_mut(),
                    vec![SessionEvent::ObjectValues {
                        guid: ME,
                        fields: benilla_protocol::ObjectFields::from_pairs(&[(
                            p::FIELD_PLAYER_AMMO_ID,
                            entry,
                        )]),
                    }],
                );
            }
            sent
        };
        let state = |f: &mut Frame| {
            run(
                f,
                r#"State = format("%s %s %s", tostring((GetInventoryItemID("player", 0))),
                    tostring((GetCursorInfo())), tostring(GetInventoryItemCount("player", 0)))"#,
            );
            f.app
                .world()
                .non_send_resource::<UiScript>()
                .eval::<String>("return State")
                .unwrap()
        };

        assert_eq!(
            click(&mut f, "PickupContainerItem(0, 1) PickupInventoryItem(0)"),
            [ARROW_ENTRY]
        );
        assert_eq!(state(&mut f), "2512 nil 200");
        assert_eq!(click(&mut f, "PickupInventoryItem(0)"), [0]);
        assert_eq!(state(&mut f), "nil item 1");
        assert_eq!(click(&mut f, "PickupInventoryItem(0)"), [ARROW_ENTRY]);
        assert_eq!(state(&mut f), "2512 nil 200");
    }

    /// A bow and its arrows on the wire: each packet that moves the ammo field (`0x5e84a2`) or
    /// the arrows' slot (`0x5d7074`) repaints the button in its turn, through the equipped-item check
    /// (`0x80b7db`).
    #[test]
    fn the_shot_button_follows_the_ammo_packets() {
        use benilla_protocol::field as p;
        use benilla_protocol::SessionEvent;
        const ARROWS: u64 = 0x4000_0000_0000_0a0a;
        const BOW: u64 = 0x4000_0000_0000_0b0b;
        const ARROW_ENTRY: u32 = 2512;
        const BOW_ENTRY: u32 = 2504;
        let mut f = frame(false);
        let world = f.app.world_mut();
        world.insert_resource(chain_spells(
            PINNED,
            PIN_NEXT,
            benilla_formats::SpellDisplay {
                attributes: 0x2,
                equipped_item_class: 2,
                equipped_item_subclass_mask: 1 << 2,
                ..Default::default()
            },
            Default::default(),
        ));
        {
            let mut items = world.resource_mut::<crate::items::Items>();
            let mut bow = crate::items::test_template("Bow");
            (bow.class, bow.subclass, bow.ammo_type) = (2, 2, 2);
            items.insert_template(BOW_ENTRY, Some(bow));
            let mut arrow = crate::items::test_template("Arrow");
            (arrow.class, arrow.subclass) = (6, 2);
            items.insert_template(ARROW_ENTRY, Some(arrow));
        }
        let mut displays = crate::units::entities::ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(std::collections::HashMap::new()),
        );
        displays.item_dbc.insert(
            BOW_ENTRY,
            benilla_formats::ItemDbcRow {
                class: 2,
                subclass: 2,
                ..Default::default()
            },
        );
        displays.item_dbc.insert(
            ARROW_ENTRY,
            benilla_formats::ItemDbcRow {
                class: 6,
                subclass: 2,
                ..Default::default()
            },
        );
        world.insert_resource(displays);
        for (guid, entry, durability) in [(BOW, BOW_ENTRY, 45), (ARROWS, ARROW_ENTRY, 0)] {
            crate::items::test_spawn_item(
                world,
                guid,
                benilla_protocol::ObjectFields::from_pairs(&[
                    (p::FIELD_OBJECT_TYPE, 0x3),
                    (p::FIELD_OBJECT_ENTRY, entry),
                    (p::FIELD_ITEM_OWNER, ME as u32),
                    (p::FIELD_ITEM_CONTAINED, ME as u32),
                    (p::FIELD_ITEM_STACK_COUNT, 1),
                    (p::FIELD_ITEM_DURABILITY, durability),
                    (p::FIELD_ITEM_MAXDURABILITY, durability),
                ])
                .into_created(benilla_protocol::messages::ObjectType::Item),
                false,
            );
        }
        let pair = |field: u16, guid: u64| [(field, guid as u32), (field + 1, (guid >> 32) as u32)];
        let me = world.resource::<GuidIndex>().0[&ME];
        let mut store = world.get_mut::<ObjectStore>(me).expect("our fields");
        store.0 = std::mem::take(&mut store.0)
            .into_created(benilla_protocol::messages::ObjectType::Player);
        let mut worn = pair(p::FIELD_PLAYER_INV_SLOT_HEAD + 2 * 17, BOW).to_vec();
        worn.extend(pair(p::FIELD_PLAYER_PACK_SLOT_1, ARROWS));
        store
            .0
            .merge(benilla_protocol::ObjectFields::from_pairs(&worn));
        slot_one(&mut f, PINNED);
        run(
            &mut f,
            r#"Seen = {}
            local l = CreateFrame("Frame")
            l:RegisterEvent('ACTIONBAR_UPDATE_USABLE')
            l:SetScript("OnEvent", function() table.insert(Seen, IsUsableAction(1) and 'lit' or 'grey') end)"#,
        );
        let packet = |f: &mut Frame, guid: u64, fields: &[(u16, u32)]| {
            run(f, "Seen = {}");
            crate::net::handlers::dispatch(
                f.app.world_mut(),
                vec![SessionEvent::ObjectValues {
                    guid,
                    fields: benilla_protocol::ObjectFields::from_pairs(fields),
                }],
            );
            chain_events(f)
                .rsplit(',')
                .next()
                .unwrap_or_default()
                .to_string()
        };
        let ammo = p::FIELD_PLAYER_AMMO_ID;
        assert_eq!(
            packet(&mut f, ME, &[(ammo, ARROW_ENTRY)]),
            "lit",
            "selected"
        );
        assert_eq!(packet(&mut f, ME, &[(ammo, 0)]), "grey", "deselected");
        assert_eq!(
            packet(&mut f, ME, &[(ammo, ARROW_ENTRY)]),
            "lit",
            "selected again"
        );
        assert_eq!(
            packet(&mut f, ME, &pair(p::FIELD_PLAYER_PACK_SLOT_1, 0)),
            "grey",
            "the last arrows spent"
        );
        assert_eq!(
            packet(&mut f, ME, &pair(p::FIELD_PLAYER_PACK_SLOT_1, ARROWS)),
            "lit",
            "arrows again"
        );
        // No ranged item: the slot 17 watch (`0x6dee39` -> `0x51379b`) repaints it grey, and its
        // return. A broken bow's durability watch only refreshes alerts (`0x707c08`): the next ammo
        // packet's repaint reads it grey until a repaired bow is read again.
        let slot17 = p::FIELD_PLAYER_INV_SLOT_HEAD + 2 * 17;
        assert_eq!(
            packet(&mut f, ME, &pair(slot17, 0)),
            "grey",
            "no ranged item"
        );
        assert_eq!(
            packet(&mut f, ME, &pair(slot17, BOW)),
            "lit",
            "the bow back"
        );
        packet(&mut f, BOW, &[(p::FIELD_ITEM_DURABILITY, 0)]);
        assert_eq!(packet(&mut f, ME, &[(ammo, 0)]), "grey", "deselected");
        assert_eq!(shot_button_state(&mut f), "grey", "a broken bow");
        packet(&mut f, ME, &[(ammo, ARROW_ENTRY)]);
        assert_eq!(
            shot_button_state(&mut f),
            "grey",
            "a broken bow, ammo selected"
        );
        packet(&mut f, BOW, &[(p::FIELD_ITEM_DURABILITY, 45)]);
        packet(&mut f, ME, &[(ammo, 0)]);
        assert_eq!(shot_button_state(&mut f), "grey", "deselected");
        assert_eq!(
            packet(&mut f, ME, &[(ammo, ARROW_ENTRY)]),
            "lit",
            "the repaired bow"
        );
    }

    /// The shot slot's cached usable state from the VM (`IsUsableAction(1)`).
    fn shot_button_state(f: &mut Frame) -> String {
        f.app
            .world()
            .non_send_resource::<benilla_ui::script::UiScript>()
            .eval("return IsUsableAction(1) and 'lit' or 'grey'")
            .unwrap()
    }

    use bevy::ecs::system::RunSystemOnce;

    const ABILITY: &str = "KitName(\"GAMEABILITYACTIVATE\")";
    const SPELL: &str = "KitName(\"GAMESPELLACTIVATE\")";
    /// A spell id no fixture has, which the click tests define per case.
    const CLICKED: u32 = 5171;

    /// The catalog holds `CLICKED` alone, known in the book, with action button 1 on it.
    fn with_clicked(f: &mut Frame, display: benilla_formats::SpellDisplay) {
        let world = f.app.world_mut();
        world.insert_resource(crate::windows::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays([(CLICKED, display)].into()),
            ..crate::windows::action::Spells::empty_for_tests()
        });
        world
            .resource_mut::<crate::windows::action::PlayerActions>()
            .spells
            .insert(CLICKED);
    }

    /// Run `lua` with a listener that sounds `sent` at `UNIT_SPELLCAST_SENT`, and answer the
    /// clicks, item kits and that mark, in the order heard.
    fn clicks(f: &mut Frame, lua: &str) -> Vec<String> {
        crate::sound::ui::played::take();
        run(
            f,
            &format!(
                r#"local l = CreateFrame("Frame")
                l:RegisterEvent("UNIT_SPELLCAST_SENT")
                l:SetScript("OnEvent", function() PlaySound("sent") end)
                {lua}"#
            ),
        );
        click_log()
    }

    fn click_log() -> Vec<String> {
        crate::sound::ui::played::take()
            .into_iter()
            .filter(|s| {
                ["ACTIVATE", "\"sent\"", "item ", "Wrapped"]
                    .iter()
                    .any(|k| s.contains(k))
            })
            .collect()
    }

    const SENT: &str = "KitName(\"sent\")";

    /// `0x80d6ef`: a cast clicks by `Attributes & 0x10`, ahead of its send (`0x80d727`), from the
    /// bar and from a script.
    #[test]
    fn a_cast_clicks_ahead_of_its_send_by_the_ability_attribute() {
        for (attributes, kit) in [(0x10, ABILITY), (0, SPELL)] {
            for lua in [
                format!("CastSpellByID({CLICKED})"),
                "CastSpell(1, 'spell')".to_string(),
            ] {
                let mut f = frame(true);
                with_clicked(
                    &mut f,
                    benilla_formats::SpellDisplay {
                        attributes,
                        ..Default::default()
                    },
                );
                if lua.starts_with("CastSpell(") {
                    f.app
                        .world_mut()
                        .insert_resource(crate::windows::spellbook::SpellBook::of(
                            SpellBookState {
                                tabs: vec![SpellTabView {
                                    name: "Holy".into(),
                                    texture: None,
                                    offset: 0,
                                    num_spells: 1,
                                }],
                                slots: vec![SpellSlotView {
                                    spell_id: CLICKED,
                                    name: "Clicked".into(),
                                    ..Default::default()
                                }],
                                ..Default::default()
                            },
                        ));
                    run(&mut f, "");
                }
                assert_eq!(clicks(&mut f, &lua), [kit, SENT], "{lua} {attributes:#x}");
            }
        }
    }

    /// A refusal above the click's step is silent, here crowd control (`0x80d6d1`), the rung just
    /// above it, also for an enemy word with nothing selected, which the resolve below refuses.
    #[test]
    fn a_cast_refused_above_the_step_is_silent() {
        for (selected, word) in [(true, 0), (false, 6)] {
            refused_above_the_step(selected, word);
        }
    }

    fn refused_above_the_step(selected: bool, implicit_target_a1: u32) {
        let mut f = frame(selected);
        with_clicked(
            &mut f,
            benilla_formats::SpellDisplay {
                implicit_target_a1,
                ..Default::default()
            },
        );
        let world = f.app.world_mut();
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(world)
            .expect("our player");
        world
            .entity_mut(me)
            .insert(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                // Stunned.
                (FLAGS, 0x4_0008),
            ])));
        assert_eq!(
            clicks(&mut f, &format!("CastSpellByID({CLICKED})")),
            Vec::<String>::new()
        );
        assert_eq!(casts(&f), vec![]);
    }

    /// A press the target resolve refuses, or that arms the cursor, has already clicked; the
    /// cursor's click sends with no second attempt (`0x80bc80`).
    #[test]
    fn a_cast_refused_or_parked_below_the_step_has_clicked() {
        // An enemy word with nothing selected.
        let mut f = frame(false);
        with_clicked(
            &mut f,
            benilla_formats::SpellDisplay {
                implicit_target_a1: 6,
                ..Default::default()
            },
        );
        assert_eq!(
            clicks(&mut f, &format!("CastSpellByID({CLICKED})")),
            [SPELL]
        );
        assert_eq!(casts(&f), vec![], "refused");

        let mut f = frame(false);
        with_clicked(
            &mut f,
            benilla_formats::SpellDisplay {
                targets: 0x40,
                ..Default::default()
            },
        );
        assert_eq!(
            clicks(&mut f, &format!("CastSpellByID({CLICKED})")),
            [SPELL]
        );
        assert_eq!(casts(&f), vec![], "the cursor waits");
        f.app
            .world_mut()
            .run_system_once(|mut ladder: crate::spell::CastLadder| {
                ladder.commit_targeted(
                    CLICKED,
                    CastCommit::Spell,
                    crate::spell::TargetedBind::Dest(
                        benilla_protocol::messages::TargetPoint::default(),
                    ),
                );
                assert!(
                    !ladder
                        .press
                        .pending()
                        .iter()
                        .any(|e| matches!(e, crate::windows::cast::CastBarEdge::CastSound(_))),
                    "the cursor's click makes no second click"
                );
            })
            .expect("one-shot");
    }

    /// `DeclineQuest` at a questgiver object runs the object's right-click inside the call
    /// (`0x58ceb2` -> `0x711140`): its use is out ahead of the chunk's next packet.
    #[test]
    fn a_decline_uses_its_object_inside_the_call() {
        const CHEST: u64 = 0xF110_0000_0000_0042;
        let mut f = frame(true);
        let world = f.app.world_mut();
        world.init_resource::<crate::player::Player>();
        let chest = world
            .spawn((
                Guid(CHEST),
                benilla_session::net::NetEntity {
                    kind: benilla_protocol::EntityKind::GameObject,
                    display_id: None,
                    scale: 1.0,
                },
                Transform::from_xyz(2.0, 0.0, 0.0),
                GlobalTransform::from_translation(Vec3::new(2.0, 0.0, 0.0)),
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x21),
                    (benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1, 3 << 8),
                ])),
            ))
            .id();
        world.resource_mut::<GuidIndex>().0.insert(CHEST, chest);
        world
            .non_send_resource_mut::<crate::windows::quest::QuestGiver>()
            .open(
                CHEST,
                crate::windows::quest::QuestView::Detail(
                    benilla_protocol::messages::QuestDetails {
                        npc: CHEST,
                        quest_id: 6,
                        ..Default::default()
                    },
                ),
            );
        run(&mut f, "DeclineQuest() ClearTarget()");
        let sent: Vec<_> =
            f.rx.try_iter()
                .filter(|c| !matches!(c, ClientCommand::NameQuery { .. }))
                .collect();
        assert!(
            matches!(
                sent[..],
                [
                    ClientCommand::GameObjUse { guid: CHEST },
                    ClientCommand::SetSelection { guid: 0 },
                ]
            ),
            "{sent:?}"
        );
        assert_eq!(selected(&f), None);
    }

    /// `0x80d6e5` -> `0x4d0020`: an item's click is its own use kit, silent without one, and a
    /// wrapped item's is the gift paper's.
    #[test]
    fn an_item_use_clicks_its_own_kit() {
        const ITEM: u64 = 0x4000_0000_0000_0051;
        const ENTRY: u32 = 777;
        for (case, group, flags, heard) in [
            ("a use kit", 1, 0, vec!["item Use kit 275"]),
            ("a row with no use kit", 7, 0, vec![]),
            ("no row", 0, 0, vec![]),
            (
                "wrapped",
                1,
                0x8,
                vec!["KitName(\"(DONOTRENAME)WrappedItemPickup\")"],
            ),
        ] {
            let mut f = frame(true);
            with_clicked(&mut f, Default::default());
            let world = f.app.world_mut();
            world.insert_resource(crate::units::entities::ItemDisplays::icons_for_tests(
                benilla_formats::ItemDisplayCatalog::from_displays(
                    [(
                        5,
                        benilla_formats::ItemDisplay {
                            group_sounds: group,
                            ..Default::default()
                        },
                    )]
                    .into(),
                ),
            ));
            world.insert_resource(crate::sound::ui::ItemSounds::for_tests(
                benilla_formats::ItemGroupSoundsCatalog::from_rows([
                    (1, [273, 274, 275, 0]),
                    (7, [1185, 1202, 0, 0]),
                ]),
            ));
            let mut template = crate::items::test_template("Potion");
            template.display_info_id = 5;
            world
                .resource_mut::<crate::items::Items>()
                .insert_template(ENTRY, Some(template));
            let item = world
                .spawn((
                    Guid(ITEM),
                    ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                        (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x3),
                        (benilla_protocol::field::FIELD_ITEM_FLAGS, flags),
                    ])),
                ))
                .id();
            world.resource_mut::<GuidIndex>().0.insert(ITEM, item);
            crate::sound::ui::played::take();
            world
                .run_system_once(
                    |targeting: crate::spell::cast_target::CastTargeting,
                     mut ladder: crate::spell::CastLadder,
                     mut ui: ResMut<crate::ui_host::script::live::UiEvents>| {
                        ladder.send(
                            CLICKED,
                            &targeting.context(),
                            CastCommit::Item {
                                bag_index: 255,
                                slot: 23,
                                entry: ENTRY,
                                item_guid: ITEM,
                                on_object: None,
                            },
                        );
                        ladder.press.defer(&mut ui);
                    },
                )
                .expect("one-shot");
            crate::ui_host::script::live::fire_handler_events(world);
            assert_eq!(click_log(), heard, "{case}");
        }
    }

    /// `0x5d68e8`, `0x5abe25`: a pet press on the main bar or through `CastPetAction` clicks after
    /// its send, whatever the slot holds; a unit that is none clicks nothing.
    #[test]
    fn a_pet_press_clicks_after_its_send() {
        const PET: u64 = 0x52;
        // The command word: Follow.
        const FOLLOW: u32 = 0x0700_0001;
        let pet_bar_frame = |word: u32| {
            let mut f = frame(false);
            with_controlled_pet(&mut f, PET, 0);
            let world = f.app.world_mut();
            world
                .resource_mut::<crate::windows::pet::PetBar>()
                .spells
                .bar[0] = benilla_protocol::messages::PetActionEntry::from(word);
            world
                .resource_mut::<crate::windows::action::ActionSlots>()
                .buttons
                .insert(
                    1,
                    ActionButton {
                        slot: 1,
                        action: 0,
                        kind: crate::windows::action::ACTION_KIND_PET,
                    },
                );
            crate::sound::ui::played::watch(&f.rx);
            f
        };
        let sent = |n: usize| vec![format!("{ABILITY} after {n}")];
        for (case, word, lua, heard) in [
            ("a command", FOLLOW, "CastPetAction(1)", sent(1)),
            (
                "a command at a unit",
                FOLLOW,
                "CastPetAction(1, 'player')",
                sent(1),
            ),
            ("an empty slot", 0, "CastPetAction(1)", sent(0)),
            (
                "an empty slot at a unit",
                0,
                "CastPetAction(1, 'player')",
                sent(0),
            ),
            (
                "no unit",
                FOLLOW,
                "pcall(CastPetAction, 1, 'nobody-')",
                vec![],
            ),
            ("the main bar", FOLLOW, "UseAction(2)", sent(1)),
            (
                "an empty pet slot on the main bar",
                0,
                "UseAction(2)",
                vec![],
            ),
            ("the pet orders", FOLLOW, "PetFollow()", vec![]),
        ] {
            let mut f = pet_bar_frame(word);
            assert_eq!(clicks(&mut f, lua), heard, "{case}");
        }
    }

    /// A pet's spell runs the cast attempt (`0x5d445a`), which clicks for the spell, then the
    /// press's own click follows: sent at the enemy selected, or refused by the resolve without one.
    #[test]
    fn a_pet_spell_clicks_for_the_attempt_and_for_the_press() {
        for (case, selected_before, wire) in [
            ("sent", true, vec![("pet cast", OLD)]),
            ("refused by the resolve", false, vec![]),
        ] {
            let mut f = frame(selected_before);
            with_factions(&mut f, FOE, &[]);
            with_pet_ability(&mut f, 0, 0);
            assert_eq!(
                clicks(&mut f, "CastPetAction(1)"),
                [SPELL, ABILITY],
                "{case}"
            );
            assert_eq!(pet_wire(&f), wire, "{case}");
        }
    }
}
