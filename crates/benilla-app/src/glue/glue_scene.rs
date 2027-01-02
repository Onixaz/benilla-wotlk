//! The stock glue screens' 3-D scenes: the glue VM's shown `ModelFFX` pane drives the glue booth
//! ([`crate::ui_host::portrait::GluePreview`]), which renders the scene, its light and fog, the
//! selected character on attachment 0 and its pet on attachment 1; the pane then draws the booth's
//! image at its own bucket (the extract's `ModelPane` arm), so every GlueXML region paints over it.
//!
//! The scene is the pane's file: `AccountLogin.lua`'s `UI_MainMenu_Northrend`, or the stage
//! `SetCharSelectBackground` gives the select screen's pane; its fog is the pane's own, which
//! `SetLighting` sets from the race's row after each stage. The character is the select record
//! the last `SelectCharacter` built and attached, turned by the facing cell
//! (`SetCharacterSelectFacing`).
//!
//! The scene fills the pane at the pane's own aspect, as the reference frames it, and starts over
//! with each `SetModel` instance; the pane's showing resets the glue glow.

#[cfg(test)]
use benilla_ui::script::UiScript;
use bevy::prelude::*;

use benilla_ui::script::{GlueScenePane, VmKind};

use super::glue_mgr::GlueMgr;
use crate::ui_host::portrait::{
    CreateLook, GlueLook, GluePreview, GlueScene, PaneLights, SceneFog, SelectLook,
};

/// What the booth stands while the stock glue screens are up: `pane` is the shown `ModelFFX`'s
/// scene, `standing` the character on its attachment 0, `facing` the select facing cell in
/// radians, `building` the create screen's character. Any file stands, as `SetModel` loads
/// whatever file it is given (`0x960530`).
fn stock_preview(
    pane: Option<&GlueScenePane>,
    standing: Option<&benilla_protocol::Character>,
    facing: f32,
    building: Option<benilla_ui::script::GlueCreateLook>,
) -> StockPreview {
    let Some(pane) = pane else {
        return StockPreview::default();
    };
    let scene = GlueScene::from_model_path(&pane.path);
    // The character and the facing are the select frame's scene's and the create frame's
    // (its customize frame, the character attached at `0x4e0040`) alone.
    let (look, yaw) = if pane.select {
        (
            standing.map(|c| GlueLook::Select(SelectLook::from(c))),
            facing,
        )
    } else if pane.create {
        match building {
            Some(b) => (
                Some(GlueLook::Create(CreateLook {
                    race: b.character.race,
                    sex: b.character.sex,
                    class: b.class,
                    skin: b.character.dials[0],
                    face: b.character.dials[1],
                    hair_style: b.character.dials[2],
                    hair_color: b.character.dials[3],
                    facial_hair: b.character.dials[4],
                })),
                b.facing,
            ),
            None => (None, 0.0),
        }
    } else {
        (None, 0.0)
    };
    let fog = pane.fog.map(|f| SceneFog {
        rgb: f.rgb(),
        near: f.near,
        far: f.far,
    });
    StockPreview {
        scene,
        look,
        yaw,
        fog,
        lights: pane.lights.clone(),
    }
}

/// What [`stock_preview`] stands: the scene, the look on it, its yaw, the pane's fog and lights.
#[derive(Default)]
struct StockPreview {
    scene: Option<GlueScene>,
    look: Option<GlueLook>,
    yaw: f32,
    fog: Option<SceneFog>,
    lights: PaneLights,
}

/// What the feeder remembers about the glue VM between frames: the pane shown last and the
/// instance it held, numbered into [`GluePreview::stage`].
#[derive(Default)]
pub(crate) struct StockFeed {
    shown: Option<benilla_ui::widget::FrameHandle>,
    instance: Option<(benilla_ui::widget::FrameHandle, u64)>,
}

/// Feed the glue booth from the glue VM while the stock glue screens are up, and stand it down
/// once they are not (the world entered, the VM gone).
pub(crate) fn feed_stock_glue_preview(
    script: Option<NonSend<benilla_ui::script::UiScript>>,
    mgr: Res<GlueMgr>,
    state: Option<Res<State<benilla_session::char_select::ClientState>>>,
    mut preview: ResMut<GluePreview>,
    mut feed: Local<crate::ui_host::script::VmMemo<StockFeed>>,
) {
    let in_world =
        state.is_some_and(|s| *s.get() == benilla_session::char_select::ClientState::InWorld);
    let script = script
        .as_deref()
        .filter(|s| s.vm_kind() == VmKind::Glue && !in_world);
    let pane = script.and_then(|s| s.glue_scene());
    let StockPreview {
        scene,
        look,
        yaw,
        fog,
        lights,
    } = match script {
        Some(s) => {
            let standing = s.glue_standing_guid().and_then(|g| mgr.roster_character(g));
            stock_preview(
                pane.as_ref(),
                standing,
                s.glue_select_cells().facing,
                s.glue_create_look(),
            )
        }
        None => StockPreview::default(),
    };
    // A new VM's panes are new frames: the memo starts over with it.
    let feed = feed.get_for(script);
    // A pane that was not the one shown last frame has just shown: its OnShow.
    let shown = pane.as_ref().map(|p| p.handle);
    if shown.is_some() && shown != feed.shown {
        preview.shown = preview.shown.wrapping_add(1);
    }
    feed.shown = shown;
    // A free of every record frees their models with them.
    if let Some(freed) = script.map(|s| s.glue_roster_freed()) {
        if preview.roster != freed {
            preview.roster = freed;
        }
    }
    // A new instance, or another pane's, is another scene.
    let instance = pane.as_ref().map(|p| (p.handle, p.instance));
    if instance.is_some() && instance != feed.instance {
        feed.instance = instance;
        preview.stage = preview.stage.wrapping_add(1);
    }
    let rect = pane.as_ref().and_then(|p| p.rect);
    if preview.pane != rect {
        preview.pane = rect;
    }
    if preview.scene != scene {
        preview.scene = scene;
    }
    if preview.look != look {
        preview.look = look;
    }
    if preview.yaw != yaw {
        preview.yaw = yaw;
    }
    if preview.fog != fog {
        preview.fog = fog;
    }
    if preview.lights != lights {
        preview.lights = lights;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shown pane's scene as a glue VM reads it, then given `path`, `select` and `fog`.
    fn pane(path: &str, select: bool, fog: Option<benilla_ui::widget::ModelFog>) -> GlueScenePane {
        let s = UiScript::new_glue().unwrap();
        s.run("CreateFrame('ModelFFX', 'Pane'):SetModel('x.mdx')")
            .unwrap();
        GlueScenePane {
            path: path.into(),
            fog,
            select,
            ..s.glue_scene().unwrap()
        }
    }

    /// The login's pane: `UI_MainMenu` under `AccountLogin.xml`'s fog, nobody on it.
    #[test]
    fn the_main_menu_pane_stands_its_scene_under_its_own_fog() {
        let fog = benilla_ui::widget::ModelFog {
            color: 0xff40_0f04,
            near: 0.0,
            far: 1200.0,
        };
        let c = crate::glue::char_select::test_character(7, "Seven");
        let StockPreview {
            scene,
            look,
            yaw,
            fog: got,
            ..
        } = stock_preview(
            Some(&pane(
                "Interface\\Glues\\Models\\UI_MainMenu\\UI_MainMenu.mdx",
                false,
                Some(fog),
            )),
            Some(&c),
            1.0,
            None,
        );
        assert_eq!(scene, Some(GlueScene::MainMenu));
        assert!(
            look.is_none() && yaw == 0.0,
            "only the select frame's scene holds a character"
        );
        let got = got.expect("fogged");
        assert_eq!((got.near, got.far), (0.0, 1200.0));
        assert_eq!(got.rgb, fog.rgb());
    }

    /// The stock login's pane is `GlueParent`'s rect, which fills the screen up to 16:9 and is a
    /// centred 16:9 box past it (`GlueParent.lua:175-183`): the rect the scene is framed in.
    #[test]
    fn the_stock_pane_is_glue_parents_rect_at_every_aspect() {
        let _ = benilla_formats::wow_data_or_skip!();
        for aspect in [4.0 / 3.0, 16.0 / 10.0, 16.0 / 9.0, 21.0 / 9.0] {
            let mut s = UiScript::new_glue().unwrap();
            s.set_screen_size(768.0 * aspect, 768.0);
            let _ = crate::ui_host::script::glue::load_glue(&mut s);
            crate::ui_host::script::glue::set_glue_screen(
                &mut s,
                crate::ui_host::script::glue::GlueScreen::Login,
            );
            s.resolve();
            let pane = s.glue_scene().expect("AccountLogin is shown");
            assert!(
                pane.path.ends_with("UI_MainMenu_Northrend.m2"),
                "{}",
                pane.path
            );
            let bar = ((aspect - 16.0 / 9.0) / (2.0 * aspect)).max(0.0);
            let rect = pane.rect.expect("laid out");
            for (got, want) in rect.iter().zip([bar, 1.0 - bar, 0.0, 1.0]) {
                assert!((got - want).abs() < 1e-4, "{aspect}: {rect:?}");
            }
        }
    }

    #[test]
    fn no_shown_pane_stands_nothing_and_any_file_stands_its_scene() {
        assert_eq!(stock_preview(None, None, 0.0, None).scene, None);
        let odd = "Interface\\Glues\\Models\\UI_Alliance\\UI_Alliance.m2";
        assert_eq!(
            stock_preview(Some(&pane(odd, false, None)), None, 0.0, None).scene,
            Some(GlueScene::Other(odd))
        );
    }
}
