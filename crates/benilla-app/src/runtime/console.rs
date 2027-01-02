//! The console command registry, as the reference's command table. Subsystems register from their
//! plugins; `/console <line>` reaches [`execute`] through the chat drain.
//!
//! Each CVar is also a command under its own name: a bare name prints `CVar "%s" is "%s"`, a name
//! with a value sets it, looked up after the registered commands. The built-ins are the CVar
//! system's four (`set`, `cvar_reset`, `cvar_default`, `cvarlist`), the registry's `help`, and of
//! the console's own fourteen (`0x766240`-`0x766265`) the one that is no screen setting, `repeat`,
//! whose pending line the console's idle runs once a frame ([`console_idle`]).
//!
//! The reference's drop-down console screen is not built: output is a system line in chat, and
//! its thirteen screen commands are not registered (`docs/DEVIATIONS.md`).

use std::collections::BTreeMap;

use bevy::prelude::*;

use crate::runtime::cvars::{Cvars, SetOutcome};

/// A command's body: the world and the trimmed argument tail in, the lines to print out.
pub(crate) type ConsoleHandler = fn(&mut World, &str) -> Vec<String>;

#[derive(Clone, Copy)]
struct ConsoleCommand {
    /// The registered spelling, as `help` prints it.
    name: &'static str,
    help: &'static str,
    run: ConsoleHandler,
}

/// The registry: lowercased name to command, in name order.
#[derive(Resource, Default)]
pub(crate) struct ConsoleCommands {
    by_key: BTreeMap<String, ConsoleCommand>,
}

/// Registers a command from a plugin, as the reference's subsystems register theirs.
pub(crate) trait ConsoleCommandApp {
    fn console_command(
        &mut self,
        name: &'static str,
        help: &'static str,
        run: ConsoleHandler,
    ) -> &mut Self;
}

impl ConsoleCommandApp for App {
    fn console_command(
        &mut self,
        name: &'static str,
        help: &'static str,
        run: ConsoleHandler,
    ) -> &mut Self {
        let mut table = self.world_mut().get_resource_or_init::<ConsoleCommands>();
        let key = name.to_ascii_lowercase();
        // Two registrations of one name is a wiring bug.
        assert!(
            !table.by_key.contains_key(&key),
            "console command {name:?} registered twice"
        );
        table.by_key.insert(key, ConsoleCommand { name, help, run });
        self
    }
}

/// Lines a CVar's change callback prints to the console, such as `spellEffectLevel`'s "Spell effect
/// level set to %d.". A console command's own write collects them into its output; any other write
/// (a Lua `SetCVar`, the boot load) sends them to the log, as the reference's go to a console
/// screen nobody has open.
#[derive(Resource, Default)]
pub(crate) struct ConsoleEcho {
    capture: Option<Vec<String>>,
}

impl ConsoleEcho {
    pub(crate) fn print(&mut self, line: String) {
        match &mut self.capture {
            Some(lines) => lines.push(line),
            None => info!("console: {line}"),
        }
    }
}

/// The built-ins: the reference's four CVar commands, `help` and `repeat`; the console's idle.
pub(crate) struct ConsolePlugin;

impl Plugin for ConsolePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ConsoleCommands>()
            .init_resource::<ConsoleEcho>()
            .init_resource::<ConsoleRepeat>()
            .add_systems(
                crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Console),
                console_idle,
            )
            .console_command(
                "repeat",
                "Run a command once a frame for a count of frames: `repeat <count> <command>`.",
                repeat,
            )
            .console_command("set", "Set the value of a CVar.", set)
            .console_command("cvar_reset", "Reset a CVar to its default.", cvar_default)
            .console_command("cvar_default", "Reset a CVar to its default.", cvar_default)
            .console_command(
                "cvarlist",
                "List the CVars, optionally matching a string.",
                cvarlist,
            )
            .console_command("help", "List the console commands, or describe one.", help);
    }
}

/// Runs one console line, as the reference's console does: a registered command, else a CVar's own
/// command, else unknown, matched case-insensitively. Returns the lines to print.
///
/// A CVar write runs its observers before this returns, as the callback runs inside the CVar set in
/// the reference.
pub(crate) fn execute(world: &mut World, line: &str) -> Vec<String> {
    let line = line.trim();
    let (name, args) = line
        .split_once(char::is_whitespace)
        .map_or((line, ""), |(n, a)| (n, a.trim()));
    if name.is_empty() {
        return vec!["console: no command given (`help` lists the commands)".to_string()];
    }
    let command = world
        .get_resource::<ConsoleCommands>()
        .and_then(|t| t.by_key.get(&name.to_ascii_lowercase()).copied());
    if let Some(command) = command {
        return (command.run)(world, args);
    }
    if world
        .get_resource::<Cvars>()
        .is_some_and(|c| c.row(name).is_some())
    {
        return if args.is_empty() {
            vec![print_cvar(world, name)]
        } else {
            set_cvar(world, name, args)
        };
    }
    vec![format!(
        "console: '{name}' is not a command or a CVar (`help` lists the commands)"
    )]
}

/// `CVar "%s" is "%s"`, the per-CVar command with no argument, plus any staged value.
fn print_cvar(world: &World, name: &str) -> String {
    let cvars = world.resource::<Cvars>();
    let Some(row) = cvars.row(name) else {
        return format!("console: no CVar named '{name}'");
    };
    match &row.pending {
        Some(staged) => format!(
            "CVar \"{}\" is \"{}\" (\"{staged}\" staged until the next RestartGx)",
            row.name, row.value
        ),
        None => format!("CVar \"{}\" is \"{}\"", row.name, row.value),
    }
}

/// A write through the registry with its observers run, and the outcome as a line.
fn set_cvar(world: &mut World, name: &str, value: &str) -> Vec<String> {
    let (outcome, events) = {
        let mut cvars = world.resource_mut::<Cvars>();
        let outcome = cvars.set(name, value);
        (outcome, cvars.take_events())
    };
    // The callbacks' own lines come first, as they print inside the CVar set.
    if let Some(mut echo) = world.get_resource_mut::<ConsoleEcho>() {
        echo.capture = Some(Vec::new());
    }
    crate::runtime::cvars::echo_refusals(world);
    for event in events {
        world.trigger(event);
    }
    let mut lines = world
        .get_resource_mut::<ConsoleEcho>()
        .and_then(|mut echo| echo.capture.take())
        .unwrap_or_default();
    lines.extend(match outcome {
        SetOutcome::Unknown => vec![format!("console: no CVar named '{name}'")],
        SetOutcome::Refused => vec![format!(
            "console: '{value}' is not a number, and {name} takes one"
        )],
        SetOutcome::OutOfRange | SetOutcome::Unchanged | SetOutcome::Changed => Vec::new(),
        SetOutcome::Staged => vec![format!(
            "{name} staged as \"{value}\" — applies at the next RestartGx"
        )],
    });
    lines
}

/// `set <name> <value>`. Deviation: the reference registers an unknown name as a new category-5
/// record; this refuses it, because nothing would read the row and `Config.wtf` keeps an unknown
/// key anyway.
fn set(world: &mut World, args: &str) -> Vec<String> {
    let (name, value) = args
        .split_once(char::is_whitespace)
        .map_or((args, ""), |(n, v)| (n, v.trim()));
    if name.is_empty() || value.is_empty() {
        return vec!["usage: set <cvar> <value>".to_string()];
    }
    set_cvar(world, name, value)
}

/// `cvar_reset` and `cvar_default`: one body, since a row has no reset value apart from its
/// default.
fn cvar_default(world: &mut World, args: &str) -> Vec<String> {
    let name = args.split_whitespace().next().unwrap_or("");
    if name.is_empty() {
        return vec!["usage: cvar_default <cvar>".to_string()];
    }
    let default = world
        .resource::<Cvars>()
        .default_of(name)
        .map(str::to_string);
    let Some(default) = default else {
        return vec![format!("console: no CVar named '{name}'")];
    };
    set_cvar(world, name, &default)
}

/// `cvarlist [match]`, one line per row: value, default when moved, staged value, and whether the
/// session or an addon owns it. The reference's line format is untraced; this one is benilla's.
fn cvarlist(world: &mut World, args: &str) -> Vec<String> {
    let wanted = args.split_whitespace().next().map(str::to_ascii_lowercase);
    let cvars = world.resource::<Cvars>();
    let mut rows: Vec<_> = cvars
        .rows()
        .filter(|r| {
            wanted
                .as_deref()
                .is_none_or(|w| r.name.to_ascii_lowercase().contains(w))
        })
        .collect();
    rows.sort_by_key(|r| r.name.to_ascii_lowercase());
    let mut out: Vec<String> = rows
        .iter()
        .map(|r| {
            let mut line = format!("{} = \"{}\"", r.name, r.value);
            if r.value != r.default {
                line.push_str(&format!(" (default \"{}\")", r.default));
            }
            if let Some(staged) = &r.pending {
                line.push_str(&format!(" [staged \"{staged}\"]"));
            }
            if cvars.is_session_owned(&r.name) {
                line.push_str(" [session]");
            }
            if r.addon {
                line.push_str(" [addon]");
            }
            line
        })
        .collect();
    out.push(format!("{} CVar(s)", rows.len()));
    out
}

/// `repeat`'s pending line and count: the 64-byte line (`0xca1728`) and the count (`0xca186c`) the
/// console's idle runs it by.
#[derive(Resource, Default, Debug, PartialEq, Eq)]
pub(crate) struct ConsoleRepeat {
    count: u32,
    line: String,
}

/// The pending line's buffer, 64 bytes with its terminator (`0x763d26`).
const REPEAT_LINE_BYTES: usize = 0x40;

/// `repeat [count command]` (`0x763cb0`): with no argument the count is zeroed (`0x763d47`); else the
/// first word, split off at a tab or space (`0x763cf1`-`0x763d08`), is read as an unsigned count
/// (`0x763d0c`), and a nonzero count with a non-empty rest stores the rest as the pending line
/// (`0x763d28`) and the count (`0x763d35`). Anything else stores nothing.
fn repeat(world: &mut World, args: &str) -> Vec<String> {
    let mut pending = world.resource_mut::<ConsoleRepeat>();
    if args.is_empty() {
        pending.count = 0;
        return Vec::new();
    }
    let (word, rest) = match args.find(['\t', ' ']) {
        Some(at) => (&args[..at], &args[at + 1..]),
        None => (args, ""),
    };
    let count = leading_unsigned(word);
    if count != 0 && !rest.is_empty() {
        let mut end = rest.len().min(REPEAT_LINE_BYTES - 1);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        pending.line = rest[..end].to_string();
        pending.count = count;
    }
    Vec::new()
}

/// The count's read (`0x76f140`): the leading decimal digits, wrapping as a 32-bit unsigned; 0
/// when the word does not start with one.
fn leading_unsigned(word: &str) -> u32 {
    word.bytes()
        .take_while(u8::is_ascii_digit)
        .fold(0u32, |n, d| {
            n.wrapping_mul(10).wrapping_add(u32::from(d - b'0'))
        })
}

/// The console's idle (`0x7659c0`, registered at 7.0 on the idle event at `0x76601d`): while a
/// count is pending and its line is not empty (`0x7659fd`, `0x765a09`), it runs the line as a
/// console command (`0x7658a0` at `0x765a1d`) and takes one off the count (`0x765a2a`), once a
/// call. The take wraps as 12340's does, so a repeated `repeat` that zeroes the count leaves it at
/// its maximum.
pub(crate) fn console_idle(world: &mut World) {
    let line = match world.get_resource::<ConsoleRepeat>() {
        Some(p) if p.count != 0 && !p.line.is_empty() => p.line.clone(),
        _ => return,
    };
    for text in execute(world, &line) {
        crate::frames::chat::feed::add(
            world,
            benilla_ui::frames::chat::event::ChatEvent::text_only(
                benilla_ui::frames::chat::event::ChatEventKind::System,
                text,
            )
            .into(),
        );
    }
    let mut pending = world.resource_mut::<ConsoleRepeat>();
    pending.count = pending.count.wrapping_sub(1);
}

/// `help [command]`: the registry's listing.
fn help(world: &mut World, args: &str) -> Vec<String> {
    let table = world.resource::<ConsoleCommands>();
    let wanted = args.split_whitespace().next();
    match wanted {
        Some(name) => match table.by_key.get(&name.to_ascii_lowercase()) {
            Some(c) => vec![format!("{} — {}", c.name, c.help)],
            None => vec![format!("console: no command named '{name}'")],
        },
        None => {
            let mut out: Vec<String> = table
                .by_key
                .values()
                .map(|c| format!("{} — {}", c.name, c.help))
                .collect();
            out.push(
                "…and every CVar by name: `<cvar>` prints it, `<cvar> <value>` sets it".into(),
            );
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn console_app() -> App {
        let mut app = App::new();
        app.add_plugins(bevy::MinimalPlugins)
            .init_resource::<Cvars>()
            .add_plugins(ConsolePlugin);
        app
    }

    fn run(app: &mut App, line: &str) -> Vec<String> {
        execute(app.world_mut(), line)
    }

    #[test]
    fn a_line_is_a_command_then_a_cvar_then_unknown() {
        let mut app = console_app();
        assert_eq!(
            run(&mut app, "Sound_MusicVolume"),
            vec!["CVar \"Sound_MusicVolume\" is \"0.4\"".to_string()]
        );
        assert!(
            run(&mut app, "sound_musicvolume 0.7").is_empty(),
            "a set is quiet"
        );
        assert_eq!(
            app.world().resource::<Cvars>().get("Sound_MusicVolume"),
            Some("0.7")
        );
        assert_eq!(
            run(&mut app, "SET Sound_MusicVolume 0.2"),
            Vec::<String>::new(),
            "`set` is a registered command, matched case-insensitively"
        );
        assert_eq!(
            app.world().resource::<Cvars>().get("Sound_MusicVolume"),
            Some("0.2")
        );
        assert_eq!(
            run(&mut app, "cvar_default sound_musicVolume"),
            Vec::<String>::new()
        );
        assert_eq!(
            app.world().resource::<Cvars>().get("Sound_MusicVolume"),
            Some("0.4")
        );
        assert_eq!(
            run(&mut app, "nosuchthing 1"),
            vec![
                "console: 'nosuchthing' is not a command or a CVar (`help` lists the commands)"
                    .to_string()
            ]
        );
        assert_eq!(
            run(&mut app, "set nosuchthing 1"),
            vec!["console: no CVar named 'nosuchthing'".to_string()],
            "the stated divergence: no record conjured at the console"
        );
        assert_eq!(
            run(&mut app, "Sound_MusicVolume wat"),
            vec!["console: 'wat' is not a number, and Sound_MusicVolume takes one".to_string()]
        );
        assert_eq!(
            run(&mut app, "  "),
            vec!["console: no command given (`help` lists the commands)".to_string()]
        );
    }

    /// A write to a latched row says it is staged, prints as staged, and the list shows it.
    #[test]
    fn a_latched_cvar_reports_its_stage() {
        let mut app = console_app();
        assert_eq!(
            run(&mut app, "gxVSync 0"),
            vec!["gxVSync staged as \"0\" — applies at the next RestartGx".to_string()]
        );
        assert_eq!(
            run(&mut app, "gxvsync"),
            vec!["CVar \"gxVSync\" is \"1\" (\"0\" staged until the next RestartGx)".to_string()]
        );
        let list = run(&mut app, "cvarlist gxv");
        assert_eq!(
            list,
            vec![
                "gxVSync = \"1\" [staged \"0\"]".to_string(),
                "1 CVar(s)".to_string()
            ]
        );
    }

    #[test]
    fn cvarlist_says_where_each_row_stands() {
        let mut app = console_app();
        {
            let mut cvars = app.world_mut().resource_mut::<Cvars>();
            cvars.set("farclip", "500");
            cvars.own_for_session("uiScale", Some("1.2"));
            cvars.learn_addon_row("myAddonKnob", "7");
        }
        let list = run(&mut app, "cvarlist");
        assert!(
            list.contains(&"farclip = \"500\" (default \"777\")".to_string()),
            "{list:?}"
        );
        assert!(
            list.contains(&"uiScale = \"1.2\" (default \"1.0\") [session]".to_string()),
            "{list:?}"
        );
        assert!(
            list.contains(&"myAddonKnob = \"7\" [addon]".to_string()),
            "{list:?}"
        );
        assert!(list.last().unwrap().ends_with(" CVar(s)"));
        // A substring match, case-insensitive: `horizonFarclipScale` matches too.
        let some = run(&mut app, "cvarlist FARCLIP");
        assert_eq!(
            some,
            vec![
                "farclip = \"500\" (default \"777\")".to_string(),
                "horizonFarclipScale = \"4.0\"".to_string(),
                "2 CVar(s)".to_string(),
            ],
            "matched case-insensitively"
        );
    }

    #[test]
    fn help_lists_the_registry_and_a_registration_is_one_call() {
        fn shout(_: &mut World, args: &str) -> Vec<String> {
            vec![format!("{}!", args.to_ascii_uppercase())]
        }
        let mut app = console_app();
        app.console_command("shout", "Shout the argument back.", shout);
        assert_eq!(
            run(&mut app, "Shout hello there"),
            vec!["HELLO THERE!".to_string()]
        );
        let listing = run(&mut app, "help");
        assert!(listing.contains(&"shout — Shout the argument back.".to_string()));
        assert!(listing.contains(&"set — Set the value of a CVar.".to_string()));
        assert_eq!(
            run(&mut app, "help cvarlist"),
            vec!["cvarlist — List the CVars, optionally matching a string.".to_string()]
        );
    }

    /// A command that counts its runs, for the console idle's tests.
    #[derive(Resource, Default)]
    struct Ticks(u32);

    fn tick(world: &mut World, _: &str) -> Vec<String> {
        world.get_resource_or_init::<Ticks>().0 += 1;
        Vec::new()
    }

    fn ticks(app: &App) -> u32 {
        app.world().get_resource::<Ticks>().map_or(0, |t| t.0)
    }

    /// `repeat 3 x` runs `x` in three successive idle calls and stops (`0x7659fd`-`0x765a2a`).
    #[test]
    fn repeat_runs_its_line_once_per_idle_call_and_stops() {
        let mut app = console_app();
        app.console_command("tick", "", tick);
        assert!(run(&mut app, "repeat 3 tick").is_empty());
        assert_eq!(
            ticks(&app),
            0,
            "the command stores the line; the idle runs it"
        );
        for want in [1, 2, 3, 3, 3] {
            console_idle(app.world_mut());
            assert_eq!(ticks(&app), want);
        }
        assert_eq!(app.world().resource::<ConsoleRepeat>().count, 0);
    }

    /// `repeat` alone zeroes the count (`0x763d47`); `repeat 0 x` and `repeat 3` store nothing
    /// (`0x763d15`, `0x763d1e`), and a count is the word's leading digits (`0x76f140`).
    #[test]
    fn repeat_parses_as_12340_does() {
        let mut app = console_app();
        app.console_command("tick", "", tick);
        run(&mut app, "repeat 5 tick");
        run(&mut app, "repeat");
        console_idle(app.world_mut());
        assert_eq!(ticks(&app), 0, "a bare repeat clears it");
        run(&mut app, "repeat 0 tick");
        run(&mut app, "repeat 3");
        assert_eq!(
            *app.world().resource::<ConsoleRepeat>(),
            ConsoleRepeat {
                count: 0,
                line: "tick".to_string()
            },
            "neither stores anything; the bare repeat kept the old line"
        );
        run(&mut app, "repeat 2x tick");
        assert_eq!(app.world().resource::<ConsoleRepeat>().count, 2);
        run(&mut app, "repeat x2 tick");
        assert_eq!(
            app.world().resource::<ConsoleRepeat>().count,
            2,
            "no leading digit reads 0, which stores nothing"
        );
        let long = format!("repeat 1 {}", "a".repeat(100));
        run(&mut app, &long);
        assert_eq!(
            app.world().resource::<ConsoleRepeat>().line.len(),
            63,
            "the line fits its 64-byte buffer"
        );
    }

    /// The console's idle sits at 7.0 on the idle list (`0x76601d`), ahead of the movement idle's
    /// 2.0, whatever registered first.
    #[test]
    fn the_console_idle_runs_ahead_of_the_movement_idle() {
        use crate::game_loop::{IdleHandler, IdleList};
        let mut list = IdleList::default();
        list.register(IdleHandler::Glue);
        list.register(IdleHandler::Movement);
        list.register(IdleHandler::Console);
        assert_eq!(
            list.order(),
            [
                IdleHandler::Console,
                IdleHandler::Movement,
                IdleHandler::Glue
            ]
        );
    }

    #[test]
    #[should_panic(expected = "registered twice")]
    fn a_name_registered_twice_is_a_wiring_bug() {
        fn nothing(_: &mut World, _: &str) -> Vec<String> {
            Vec::new()
        }
        let mut app = console_app();
        app.console_command("set", "again", nothing);
    }
}
