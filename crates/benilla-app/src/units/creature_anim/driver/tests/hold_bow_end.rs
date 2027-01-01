//! HoldBow's end (`0x73b7be`-`0x73b836`): the arrow stays on the string only while the unit has a
//! channel or `[+0xa38] & 0x600`.

use super::*;
use crate::units::creature_anim::{AutoRepeatArmed, NockLatch, NockedAmmo, RangedHold};
use benilla_session::net::{ObjectStore, SelfPlayer};

const BOW: Option<(u8, u8)> = Some((2, 0x2));

/// A drawn, auto-repeating archer with the arrow latched, sitting in HoldBow.
fn holding(app: &mut App) -> Entity {
    let unit = app
        .world_mut()
        .spawn((
            archer_model(),
            AnimPlayer::default(),
            AnimDriver::default(),
            SelfPlayer,
            Wielded {
                ranged: BOW,
                ..Default::default()
            },
            AutoRepeatArmed,
            NockedAmmo { display_id: 5996 },
            NockLatch,
        ))
        .id();
    app.world_mut().write_message(SheathRequest {
        entity: unit,
        state: 2,
    });
    app.update();
    app.update();
    // The clips advance after the driver, which reads a completion a frame late.
    advance(app, 1000);
    app.update();
    assert_eq!(gait(app, unit), Some(109), "the Load's end arms the Hold");
    unit
}

fn gait(app: &App, unit: Entity) -> Option<u16> {
    app.world().entity(unit).get::<AnimDriver>().unwrap().gait
}

fn latched(app: &App, unit: Entity) -> bool {
    app.world().entity(unit).contains::<NockLatch>()
}

/// Runs the Hold's pass out.
fn end_hold(app: &mut App) {
    advance(app, 1000);
    app.update();
}

#[test]
fn the_holds_end_takes_the_arrow_off_and_re_picks() {
    let mut app = app();
    let unit = holding(&mut app);
    app.world_mut().entity_mut(unit).remove::<AutoRepeatArmed>();
    app.update();
    assert!(latched(&app, unit), "nothing until the Hold ends");

    end_hold(&mut app);
    assert!(!latched(&app, unit), "the arrow leaves the string");
    assert!(
        app.world().entity(unit).contains::<NockedAmmo>(),
        "the ammo display stays cached for the next `$BWP`"
    );
    assert_eq!(gait(&app, unit), Some(0), "the base re-picks");
}

#[test]
fn an_armed_auto_repeat_plays_the_hold_again() {
    let mut app = app();
    let unit = holding(&mut app);
    for _ in 0..3 {
        end_hold(&mut app);
        assert_eq!(gait(&app, unit), Some(109), "no second pull between shots");
        assert!(latched(&app, unit));
    }
}

#[test]
fn the_weapon_visual_hold_plays_the_hold_again() {
    let mut app = app();
    let unit = holding(&mut app);
    app.world_mut()
        .entity_mut(unit)
        .remove::<AutoRepeatArmed>()
        .insert(RangedHold);
    for _ in 0..2 {
        end_hold(&mut app);
        assert_eq!(gait(&app, unit), Some(109));
        assert!(latched(&app, unit));
    }
}

#[test]
fn a_channel_plays_the_hold_again() {
    let mut app = app();
    let unit = holding(&mut app);
    app.world_mut()
        .entity_mut(unit)
        .remove::<AutoRepeatArmed>()
        .insert(ObjectStore(ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_UNIT_CHANNEL_SPELL,
            1515,
        )])));
    for _ in 0..2 {
        end_hold(&mut app);
        assert_eq!(gait(&app, unit), Some(109));
        assert!(latched(&app, unit));
    }
}

/// With no ammo attached the end is the default arm, a bare re-pick.
#[test]
fn with_no_arrow_on_the_string_the_end_only_re_picks() {
    let mut app = app();
    let unit = holding(&mut app);
    app.world_mut()
        .entity_mut(unit)
        .remove::<(AutoRepeatArmed, NockLatch)>();

    end_hold(&mut app);
    assert_eq!(gait(&app, unit), Some(0));
    assert!(app.world().entity(unit).contains::<NockedAmmo>());
}

/// With no ranged weapon model the end is the default arm, ahead of the channel and `0x600` tests.
#[test]
fn with_no_ranged_weapon_the_end_leaves_the_latch() {
    let mut app = app();
    let unit = app
        .world_mut()
        .spawn((
            archer_model(),
            AnimPlayer::default(),
            AnimDriver::default(),
            SelfPlayer,
            Wielded::default(),
            CastHold {
                anim_id: 109,
                spell_id: 1,
                ranged: false,
                start_anim: None,
                seq: 0,
                play: Default::default(),
            },
            NockLatch,
        ))
        .id();
    app.update();
    app.update();
    assert_eq!(gait(&app, unit), Some(109), "a kit holds it");
    end_hold(&mut app);
    end_hold(&mut app);
    assert!(latched(&app, unit));
}
