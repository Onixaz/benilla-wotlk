//! Characterization of a displayed line's sound against its event, of the cursor verbs' write and
//! of the death verbs' sends (#1392 batch 9, #1369), through whole frames with the stock UI. The
//! sound's side is read off the UI sound record ([`crate::sound::ui::played`]), the packets off the
//! `login_full` tap.

use benilla_protocol::SessionEvent;
use crossbeam_channel::Receiver;

use super::characterization_tests::{self_values, Rig, OBJECT_TYPE_PLAYER};
use crate::sound::ui::played;
use crate::target::CursorKind;
use crate::windows::action::CastFail;
use benilla_session::net::ClientCommand;
use benilla_ui::frames::action::errors::UiError;

/// A sounding row of the message catalog: an error line with a speech tag.
const VOICED: &str = "ERR_NOT_ENOUGH_MONEY";
/// A spell of the shipped catalog, for a cast refusal.
const FIREBALL: u32 = 133;
/// The cast failure whose line is `ERR_GENERIC_NO_TARGET`, a row with a speech tag.
const NO_TARGET: u8 = 0x09;

/// Run `chunk` with the `World` lent, as a click's script call runs.
fn lua(rig: &mut Rig, chunk: &str) {
    super::live::with_live_world(rig.app.world_mut(), |s| s.run(chunk))
        .expect("a VM")
        .expect("the chunk runs");
}

/// A listener that plays a kit of its own at each red line, so the sound record orders the
/// line's event against the line's sound; the login's sounds are taken.
fn listen(rig: &mut Rig) {
    lua(
        rig,
        r#"local f = CreateFrame("Frame")
           f:RegisterEvent("UI_ERROR_MESSAGE")
           f:SetScript("OnEvent", function() PlaySound("igMainMenuOpen") end)"#,
    );
    rig.run(1);
    played::take();
}

/// The listener's own play, as the record names it.
const LISTENER: &str = r#"KitName("igMainMenuOpen")"#;

/// A short name for each command the death verbs send, in the order sent; the rest are dropped.
fn sent(rx: &Receiver<ClientCommand>) -> Vec<String> {
    rx.try_iter()
        .filter_map(|c| match c {
            ClientCommand::RepopRequest { automatic } => Some(format!("repop {automatic}")),
            ClientCommand::ReclaimCorpse { corpse } => Some(format!("reclaim {corpse:#x}")),
            ClientCommand::ResurrectResponse { caster, accept } => {
                Some(format!("resurrect {caster:#x} {accept}"))
            }
            ClientCommand::SpiritHealerActivate { npc } => Some(format!("healer {npc:#x}")),
            ClientCommand::SelfRes => Some("self res".into()),
            _ => None,
        })
        .collect()
}

/// One frame with the loading cover down, which the headless rig never lifts: under it the cursor
/// is the plain arrow whatever was written.
fn frame(rig: &mut Rig) {
    rig.app
        .world_mut()
        .insert_resource(crate::glue::loading_screen::LoadingScreen::default());
    rig.run(1);
}

/// The displayed cursor's kind and its unable half.
fn cursor(rig: &Rig) -> (CursorKind, bool) {
    let shown = rig
        .app
        .world()
        .resource::<crate::ui_host::cursor::DisplayedCursor>()
        .0;
    (shown.kind, shown.unable)
}

/// A line the VM's display shows (`0x5216f0`): its speech starts in the call (`0x52172d`), ahead
/// of its event's listener (`0x52188a`).
#[test]
fn a_vm_lines_sound_against_its_event() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    listen(&mut rig);
    super::live::with_live_world(rig.app.world_mut(), |s| s.show_line(VOICED)).expect("a VM");
    assert_eq!(
        played::take(),
        [format!("Message({VOICED})"), LISTENER.to_string()],
        "the line's sound starts in the display call, ahead of its event (0x52172d, 0x52188a)"
    );
    rig.run(1);
    assert_eq!(
        played::take(),
        Vec::<String>::new(),
        "the frame plays no more"
    );
}

/// A line an app-side step shows in a handler's turn (`0x5216f0`): its speech (`0x52172d`) ahead
/// of its event's listener (`0x52188a`).
#[test]
fn a_handlers_lines_sound_against_its_event() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    listen(&mut rig);
    let world = rig.app.world_mut();
    super::live::in_turn(world, |world| {
        crate::windows::action::show_line_in_world(world, "pin", UiError::key(VOICED));
    });
    super::live::fire_handler_events(world);
    assert_eq!(
        played::take(),
        [format!("Message({VOICED})"), LISTENER.to_string()],
        "the line's sound starts in the handler's turn, ahead of its event (0x52172d, 0x52188a)"
    );
    rig.run(1);
    assert_eq!(
        played::take(),
        Vec::<String>::new(),
        "the frame plays no more"
    );
}

/// A cast refusal's line (`0x808200` -> `0x5216f0`): its speech (`0x52172d`) ahead of its event's
/// listener (`0x52188a`).
#[test]
fn a_cast_refusals_sound_against_its_event() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    listen(&mut rig);
    let world = rig.app.world_mut();
    super::live::in_turn(world, |world| {
        crate::windows::action::show_refusal(world, CastFail::local(FIREBALL, NO_TARGET));
    });
    super::live::fire_handler_events(world);
    assert_eq!(
        played::take(),
        ["Message(ERR_GENERIC_NO_TARGET)", LISTENER],
        "the line's sound starts in the refusal's turn, ahead of its event (0x52172d, 0x52188a)"
    );
    rig.run(1);
    assert_eq!(
        played::take(),
        Vec::<String>::new(),
        "the frame plays no more"
    );
}

/// The death verbs with nothing pending: what each sends inside its call. `RepopMe` sends only
/// dead or a ghost (`0x6d2961`); `RetrieveCorpse` always sends its reclaim (`0x51b873`).
#[test]
fn the_death_verbs_send_inside_their_call() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    sent(&rx);
    lua(&mut rig, "RepopMe()");
    assert_eq!(
        sent(&rx),
        Vec::<String>::new(),
        "alive: the release request's gate sends nothing (0x6d2961)"
    );
    lua(&mut rig, "RetrieveCorpse()");
    assert_eq!(sent(&rx), ["reclaim 0x0"]);
    // No offer, no healer and no self-res spell or stone: each returns having sent nothing.
    lua(
        &mut rig,
        "AcceptResurrect() DeclineResurrect() AcceptXPLoss() UseSoulstone()",
    );
    assert_eq!(sent(&rx), Vec::<String>::new());
    rig.run(1);
    assert_eq!(sent(&rx), Vec::<String>::new(), "the frame sends no more");
    // Dead, the release goes out inside the call (`0x51aab3` -> `0x6d2950`).
    rig.packets(
        vec![self_values(&[(
            benilla_protocol::field::FIELD_UNIT_HEALTH,
            0,
        )])],
        3,
    );
    sent(&rx);
    lua(&mut rig, "RepopMe()");
    assert_eq!(sent(&rx), ["repop false"]);
}

/// A resurrect offer's answers: the accept inside its call, once; a second answer finds no offer
/// (`0x6d1d41`). `RetrieveCorpse` declines a held offer ahead of its reclaim (`0x51b82b`, `0x51b873`).
#[test]
fn a_resurrect_offers_answer_sends_inside_its_call() {
    const CASTER: u64 = 0x0000_0000_0000_0888;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let offer = || SessionEvent::ResurrectRequest {
        caster: CASTER,
        name: "Healer".into(),
        sickness: false,
        has_timer: false,
    };
    rig.packets(vec![offer()], 2);
    sent(&rx);
    lua(&mut rig, "AcceptResurrect() DeclineResurrect()");
    assert_eq!(sent(&rx), ["resurrect 0x888 true"]);
    // `RetrieveCorpse` over a held offer.
    rig.packets(vec![offer()], 2);
    sent(&rx);
    lua(&mut rig, "RetrieveCorpse()");
    assert_eq!(
        sent(&rx),
        ["resurrect 0x888 false", "reclaim 0x0"],
        "the held offer is declined ahead of the reclaim (0x51b82b, 0x51b873)"
    );
    lua(&mut rig, "DeclineResurrect()");
    assert_eq!(
        sent(&rx),
        Vec::<String>::new(),
        "the reclaim's decline zeroed the offerer (0x6d1da6)"
    );
}

/// `SetCursor` and `ResetCursor` from a script call between frames, the pointer over no frame:
/// the mode cell takes each write inside the call (`0x510901` -> `0x616800`, `0x510920` ->
/// `0x616920`), and the world frame's next update resets it (`0x4fa31e`).
#[test]
fn a_cursor_verbs_write_reaches_the_displayed_cursor() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    frame(&mut rig);
    assert_eq!(cursor(&rig), (CursorKind::Point, false));
    lua(&mut rig, r#"SetCursor("BUY_CURSOR")"#);
    assert_eq!(
        cursor(&rig),
        (CursorKind::Buy, false),
        "the cell takes the write inside the call (0x510901 -> 0x616800)"
    );
    frame(&mut rig);
    assert_eq!(
        cursor(&rig),
        (CursorKind::Point, false),
        "the world frame's update resets it, the pointer on the world (0x4fa31e)"
    );
    lua(&mut rig, r#"SetCursor("BUY_ERROR_CURSOR")"#);
    assert_eq!(cursor(&rig), (CursorKind::Buy, true));
    lua(&mut rig, r#"SetCursor("INSPECT_CURSOR")"#);
    assert_eq!(cursor(&rig), (CursorKind::Inspect, false));
    lua(&mut rig, "ResetCursor()");
    assert_eq!(
        cursor(&rig),
        (CursorKind::Point, false),
        "the reset restores the base inside the call (0x510920 -> 0x616920)"
    );
    lua(&mut rig, r#"SetCursor("BUY_CURSOR") SetCursor(nil)"#);
    assert_eq!(
        cursor(&rig),
        (CursorKind::Point, false),
        "a nil name is the reset (0x51086c)"
    );
}

/// `SetCursor` from an `OnUpdate`, the pointer over no frame: the cursor each frame ends on. The
/// world frame's update writes ahead of the frames above it in the walk (`0x4fa31e`, stratum
/// WORLD first, `0x4953a0`), so the handler's write is the mode each frame ends on (`0x616800`,
/// which rebuilds the device cursor in its call, `0x616818` -> `0x6162c0`).
#[test]
fn an_on_update_cursor_write_stands_at_the_frames_end() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    lua(
        &mut rig,
        r#"CursorPin = CreateFrame("Frame")
           CursorPin:SetScript("OnUpdate", function() SetCursor("BUY_CURSOR") end)"#,
    );
    frame(&mut rig);
    assert_eq!(cursor(&rig), (CursorKind::Buy, false));
    frame(&mut rig);
    assert_eq!(cursor(&rig), (CursorKind::Buy, false));
    lua(&mut rig, r#"CursorPin:SetScript("OnUpdate", nil)"#);
    frame(&mut rig);
    assert_eq!(cursor(&rig), (CursorKind::Point, false));
}

/// `RepopMe` under an aura that prevents resurrection: the self-res check shows its custom line
/// straight through the message display (`0x6d2969` -> `0x727860`, `0x72797e` -> `0x7fef10`,
/// `0x7fef51` -> `0x5216f0`) and nothing goes out; it never enters the cast-failed display
/// (`0x808200`), so the kept last failure stands.
#[test]
fn a_refused_release_shows_its_custom_line_past_the_cast_failed_display() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    // The first spell of the shipped catalog whose aura prevents resurrection (type 314), and
    // the custom line its effect names.
    let found = {
        let spells = rig.app.world().resource::<crate::windows::action::Spells>();
        (1..80_000u32).find_map(|id| {
            let d = spells.catalog.get(id)?;
            let i = (0..3).find(|&i| d.effect_apply_aura[i] == 314)?;
            Some((id, i, d.effect_misc_value[i]))
        })
    };
    let Some((debuff, effect, custom)) = found else {
        panic!("the shipped catalog holds an aura that prevents resurrection");
    };
    lua(
        &mut rig,
        &format!(
            r#"SPELL_FAILED_CUSTOM_ERROR_{custom} = "pinned custom line"
               RED = {{}}
               local f = CreateFrame("Frame")
               f:RegisterEvent("UI_ERROR_MESSAGE")
               f:SetScript("OnEvent", function(_, _, text) RED[#RED + 1] = text end)"#
        ),
    );
    let aura = SessionEvent::AuraUpdate(benilla_protocol::messages::AuraUpdate {
        unit: super::characterization_tests::ME,
        all: false,
        slots: vec![(
            0,
            Some(benilla_protocol::messages::AuraRecord {
                spell_id: debuff,
                flags: 1 << effect,
                level: 80,
                stacks: 1,
                caster: None,
                duration_ms: None,
            }),
        )],
    });
    rig.packets(
        vec![
            self_values(&[(benilla_protocol::field::FIELD_UNIT_HEALTH, 0)]),
            aura,
        ],
        3,
    );
    sent(&rx);
    let kept = rig
        .app
        .world()
        .resource::<crate::windows::action::LastFailure>()
        .kept();
    lua(&mut rig, "RepopMe() RED_IN_CALL = #RED");
    assert_eq!(sent(&rx), Vec::<String>::new(), "refused: nothing goes out");
    let red = super::live::with_live_world(rig.app.world_mut(), |s| {
        (
            s.eval::<i64>("return RED_IN_CALL").unwrap(),
            s.eval::<String>("return RED[#RED] or ''").unwrap(),
        )
    })
    .expect("a VM");
    assert_eq!(
        red,
        (1, "pinned custom line".to_string()),
        "the custom line shows inside the call (0x7fef51)"
    );
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::windows::action::LastFailure>()
            .kept(),
        kept,
        "the cast-failed display's kept failure is not written (0x808200 never runs)"
    );
}

/// The world entry's release of a dead player goes through the same request as `RepopMe`
/// (`0x52841f` -> `0x6d2950` with 1): under an aura that prevents resurrection the self-res check
/// shows its custom line (`0x6d2969` -> `0x727860`, `0x72797e` -> `0x7fef10`) and nothing goes
/// out, whatever the automatic flag, which only reaches the packet (`0x6d299b`). Without the
/// aura the same entry sends the automatic release.
#[test]
fn a_refused_release_at_the_world_entry_shows_its_custom_line() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    // The first spell of the shipped catalog whose aura prevents resurrection (type 314) and
    // whose custom line the stock strings hold.
    let candidates: Vec<(u32, usize, i32)> = {
        let spells = rig.app.world().resource::<crate::windows::action::Spells>();
        (1..80_000u32)
            .filter_map(|id| {
                let d = spells.catalog.get(id)?;
                let i = (0..3).find(|&i| d.effect_apply_aura[i] == 314)?;
                Some((id, i, d.effect_misc_value[i]))
            })
            .collect()
    };
    let found = super::live::with_live_world(rig.app.world_mut(), |s| {
        candidates.iter().find_map(|&(id, i, custom)| {
            let text = s
                .eval::<Option<String>>(&format!("return SPELL_FAILED_CUSTOM_ERROR_{custom}"))
                .ok()
                .flatten()
                .filter(|t| !t.is_empty())?;
            Some((id, i, text))
        })
    })
    .expect("a VM");
    let Some((debuff, effect, text)) = found else {
        panic!("the shipped catalog holds an aura that prevents resurrection");
    };
    let reload = |rig: &mut Rig| {
        lua(rig, "ReloadUI()");
        rig.run(4);
        rig.take()
            .into_iter()
            .filter(|s| s.event == "UI_ERROR_MESSAGE")
            .map(|s| s.args)
            .collect::<Vec<_>>()
    };
    rig.packets(
        vec![self_values(&[(
            benilla_protocol::field::FIELD_UNIT_HEALTH,
            0,
        )])],
        3,
    );
    sent(&rx);
    assert_eq!(reload(&mut rig), Vec::<String>::new());
    assert_eq!(
        sent(&rx),
        ["repop true"],
        "dead at the entry: the automatic release"
    );
    let aura = SessionEvent::AuraUpdate(benilla_protocol::messages::AuraUpdate {
        unit: super::characterization_tests::ME,
        all: false,
        slots: vec![(
            0,
            Some(benilla_protocol::messages::AuraRecord {
                spell_id: debuff,
                flags: 1 << effect,
                level: 80,
                stacks: 1,
                caster: None,
                duration_ms: None,
            }),
        )],
    });
    rig.packets(vec![aura], 3);
    sent(&rx);
    assert_eq!(
        reload(&mut rig),
        [text],
        "the check's line shows at the entry (0x72797e)"
    );
    assert_eq!(sent(&rx), Vec::<String>::new(), "refused: nothing goes out");
}

/// Put the window's pointer on the centre of the global region `at`, a part of the frame `of`.
fn point_at(rig: &mut Rig, at: &str, of: &str) {
    use bevy::prelude::*;
    let (x, y, scale) = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<(f32, f32, f32)>(&format!(
            "local x, y = {at}:GetCenter() return x, y, {of}:GetEffectiveScale()"
        ))
        .unwrap()
    })
    .expect("a VM");
    let world = rig.app.world_mut();
    let mut windows = world.query_filtered::<&mut Window, With<bevy::window::PrimaryWindow>>();
    let mut window = windows.single_mut(world).expect("the rig's window");
    let height = window.height();
    let seam = super::seam_scale(height);
    window.set_cursor_position(Some(Vec2::new(x * scale * seam, height - y * scale * seam)));
}

/// The world frame's layer update with the mouse focus on another frame (`0x4fa147`): an
/// explicitly protected one (`0x4fa151`) is asked for its unit through the stock
/// `SecureButton_GetModifiedUnit` (`0x4fa1e5`), and the token is an object hit (`0x4fa211`,
/// `0x4fa21d`) that goes through the object track (`0x4fa293`): the cursor's reset, the hit
/// having no distance (`0x4f828a`), and the mouseover (`0x4f8299` -> `0x4f5980`), whose
/// `UPDATE_MOUSEOVER_UNIT` fires with no plate built while the world frame does not hold the
/// focus (`0x51f891`, `0x51f8c6`). Over a frame that names no unit the update runs no track and
/// writes no cursor (`0x4fa270`), so both stand.
#[test]
fn a_unit_frame_under_the_pointer_is_the_mouseover() {
    use bevy::prelude::*;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    lua(
        &mut rig,
        r#"MO = {}
           local f = CreateFrame("Frame")
           f:RegisterEvent("UPDATE_MOUSEOVER_UNIT")
           f:SetScript("OnEvent", function() MO[#MO + 1] = tostring(UnitIsUnit("mouseover", "player")) end)
           local p = CreateFrame("Frame", "PlainPin", UIParent)
           p:SetFrameStrata("DIALOG") p:SetPoint("CENTER") p:SetWidth(50) p:SetHeight(50)
           p:EnableMouse(true)"#,
    );
    let read = |rig: &mut Rig| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            (
                s.eval::<String>("local f = GetMouseFocus() return f and f:GetName() or ''")
                    .unwrap(),
                s.eval::<Option<i64>>(r#"return UnitIsUnit("mouseover", "player")"#)
                    .unwrap()
                    .is_some(),
                s.eval::<Vec<String>>("return MO").unwrap(),
                s.world_tooltip_up(),
            )
        })
        .expect("a VM")
    };
    let hit = |rig: &Rig| {
        rig.app
            .world()
            .resource::<crate::target::FocusFrameUnit>()
            .0
    };
    frame(&mut rig);
    let (_, mouseover, events, plate) = read(&mut rig);
    assert_eq!((mouseover, events.len(), plate), (false, 0, false));

    point_at(&mut rig, "PlayerPortrait", "PlayerFrame");
    frame(&mut rig);
    frame(&mut rig);
    assert_eq!(hit(&rig), Some(Some(super::characterization_tests::ME)));
    assert_eq!(
        read(&mut rig),
        (
            "PlayerFrame".to_string(),
            true,
            vec!["1".to_string()],
            false
        ),
        "the frame's unit is the mouseover, its event fired once and no plate built (0x51f891)"
    );
    lua(&mut rig, r#"SetCursor("BUY_CURSOR")"#);
    assert_eq!(cursor(&rig), (CursorKind::Buy, false));
    frame(&mut rig);
    assert_eq!(
        cursor(&rig),
        (CursorKind::Point, false),
        "the object track resets the cursor over the unit's frame (0x4f828a)"
    );

    point_at(&mut rig, "PlainPin", "PlainPin");
    frame(&mut rig);
    frame(&mut rig);
    assert_eq!(hit(&rig), None);
    assert_eq!(
        read(&mut rig),
        ("PlainPin".to_string(), true, vec!["1".to_string()], false),
        "a frame that names no unit runs no track, and the mouseover stands (0x4fa270)"
    );
    lua(&mut rig, r#"SetCursor("BUY_CURSOR")"#);
    frame(&mut rig);
    assert_eq!(
        cursor(&rig),
        (CursorKind::Buy, false),
        "and no cursor write, so the verb's stands (0x4fa270)"
    );

    // Off every frame, the pick finds nothing and the track runs with no object (`0x4fa329`).
    let world = rig.app.world_mut();
    let mut windows = world.query_filtered::<&mut Window, With<bevy::window::PrimaryWindow>>();
    windows
        .single_mut(world)
        .expect("the rig's window")
        .set_cursor_position(None);
    frame(&mut rig);
    frame(&mut rig);
    let (focus, mouseover, events, _) = read(&mut rig);
    assert_ne!(focus, "PlainPin");
    assert_eq!((mouseover, events.len()), (false, 1));

    // A unit that fails its highlight test (`0x4f8274`, `0x71a390`: `UNIT_FLAG_NOT_SELECTABLE`)
    // is looked up and not tracked (`0x4f8278` -> `0x4f8363`): no mouseover and no event.
    rig.packets(
        vec![self_values(&[(
            benilla_protocol::field::FIELD_UNIT_FLAGS,
            0x0200_0000,
        )])],
        2,
    );
    point_at(&mut rig, "PlayerPortrait", "PlayerFrame");
    frame(&mut rig);
    frame(&mut rig);
    assert_eq!(hit(&rig), Some(Some(super::characterization_tests::ME)));
    let (focus, mouseover, events, _) = read(&mut rig);
    assert_eq!(
        (focus.as_str(), mouseover, events.len()),
        ("PlayerFrame", false, 1),
        "the frame names a unit that cannot be highlighted"
    );
}
