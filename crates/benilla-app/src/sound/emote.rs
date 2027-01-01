//! Emote sounds: `SMSG_TEXT_EMOTE` plays the performer's race/sex voice kit (`EmotesTextSound`)
//! for the active player and the party only. Our own `/wave` goes out as `CMSG_TEXT_EMOTE` with the
//! voice file it picked and plays through the server echo, which every hearer reads the same file
//! from. The catalog also serves `crate::windows::chat` and `crate::units::creature_anim`.

use bevy::prelude::*;

use benilla_formats::EmoteSoundCatalog;
use benilla_protocol::messages::ObjectType;

use crate::spell::group_relation::GroupRoster;
use crate::units::entities::{AttachPoints, Creatures};
use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_session::net::{ActiveMover, ObjectStore, SelfGuid, SelfPlayer};
use benilla_world::schedule::WorldStage;

use super::kit::{
    play_kit_ext, Follow, KitRef, Latch, PlayExtras, Priority, SoundCategory, SoundKits,
};
use super::{AudioListener, SoundConfig, SoundOutput};

/// The race and sex a unit's voice kit is picked by: the descriptor's while the display is native,
/// else the display's override (`0x6ddb3a`-`0x6ddb61`).
fn voice_race_sex(store: &ObjectStore, creatures: Option<&Creatures>) -> Option<(u8, u8)> {
    let native = store.0.unit_displayid() == store.0.unit_native_displayid();
    store
        .0
        .unit_displayid()
        .filter(|_| !native)
        .and_then(|d| u32::try_from(d).ok())
        .and_then(|d| creatures?.display_race_sex(d))
        .or_else(|| Some((store.0.unit_race()?, store.0.unit_gender()?)))
}

/// A text emote's voice, written by its chat line's step after the event and the log (`0x503952`-
/// `0x50397b`), so it waits and is dropped with the line (`0x503660`).
#[derive(Message, Clone, Copy)]
pub(crate) struct TextEmoteSound {
    /// The performer's wire guid.
    pub(crate) guid: u64,
    /// The performer's unit, when in view as the line is shown (`0x503965`-`0x50396f`).
    pub(crate) source: Option<Entity>,
    /// Its `EmotesText.dbc` id.
    pub(crate) text_id: u32,
    /// The voice file the sender picked, `-1` the normal pick.
    pub(crate) file_index: i32,
}

/// The emote-audio catalog (also the chat sender's `/name` → text-id resolver).
#[derive(Resource)]
pub(crate) struct EmoteSounds(pub(crate) EmoteSoundCatalog);

impl EmoteSounds {
    /// Resolve a `/command` name (case-insensitive) to its EmotesText id.
    pub(crate) fn text_id(&self, name: &str) -> Option<u32> {
        self.0.text_id(name)
    }

    /// The file index `CMSG_TEXT_EMOTE` carries (`0x6ddb6a`): one of the kit of our race and sex,
    /// `-1` for a kit with no files.
    pub(crate) fn pick_file_index(
        &self,
        text_id: u32,
        store: &ObjectStore,
        creatures: Option<&Creatures>,
        kits: Option<&mut SoundKits>,
    ) -> i32 {
        let kit = voice_race_sex(store, creatures)
            .and_then(|(race, sex)| self.0.voice(text_id, u32::from(race), u32::from(sex)))
            .filter(|&k| k != 0);
        match (kit, kits) {
            (Some(kit), Some(kits)) => kits.pick_file_index(kit),
            _ => -1,
        }
    }

    /// An `Emotes.dbc` id's `AnimID`.
    pub(crate) fn anim(&self, emote_id: u32) -> Option<u32> {
        self.0.anim(emote_id)
    }

    /// An `Emotes.dbc` row's raw `AnimID` for the `UNIT_NPC_EMOTESTATE` resolver, `0` included.
    pub(crate) fn state_anim(&self, emote_id: u32) -> Option<u32> {
        self.0.state_anim(emote_id)
    }

    /// A text emote's `Emotes.dbc` id (`EmotesText.dbc` `EmoteID`); 0 is chat-only (`/thank`).
    pub(crate) fn text_emote(&self, text_id: u32) -> Option<u32> {
        self.0.text_emote(text_id)
    }

    /// The `Emotes.dbc` id in one of the five hard-coded gesture slots.
    pub(crate) fn gesture(&self, slot: usize) -> Option<u32> {
        self.0.gesture(slot)
    }

    /// An `Emotes.dbc` id's raw `EmoteFlags`, read by the posture-eligibility gate.
    pub(crate) fn emote_flags(&self, emote_id: u32) -> Option<u32> {
        self.0.emote_flags(emote_id)
    }

    /// The stand state a posture emote (`EmoteSpecProc == 1`) sets, as in `DoEmote`'s state branch.
    pub(crate) fn posture_state(&self, emote_id: u32) -> Option<u32> {
        self.0.posture_state(emote_id)
    }

    /// The `$ESD` anim event's kit for a looping state emote (`0x746ad0`): `EventSoundID` only when
    /// `EmoteSpecProc == 2` (`row[+0x10] == 2` in the handler), so a one-shot emote id in the state
    /// field stays silent.
    pub(crate) fn state_event_sound(&self, emote_id: u32) -> Option<u32> {
        (self.0.spec_proc(emote_id) == Some(2))
            .then(|| self.0.event_sound(emote_id))
            .flatten()
    }
}

fn load_emote_sounds(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_emote_sound_catalog(&mut chain)
    };
    match loaded {
        Ok(cat) => {
            info!("sound: {} emote commands", cat.len());
            commands.insert_resource(EmoteSounds(cat));
        }
        Err(e) => warn!("sound: emote catalog failed to load: {e:#}"),
    }
}

/// The attachment the emote voice plays.
pub(super) const VOICE_ATTACH: u16 = 17;

/// Who hears a text emote's voice: the composer's tail plays it for relation class 0, the active
/// player, or 2, a player in one of the four party slots. A raid-only member is class 4, a hostile
/// player 6, a creature 1/3/5/7/8 and an unstreamed performer 9, none of which play. The ignore list
/// is the packet handler's alone (`0x5040cc`), not asked here (`0x747000`).
fn voice_audible(
    performer: u64,
    me: Option<u64>,
    performer_is_player: bool,
    roster: &GroupRoster,
) -> bool {
    Some(performer) == me || performer_is_player && roster.in_party(me, performer)
}

/// The units whose voice is your own: the active player or the active mover.
pub(super) type VoiceOwners<'w, 's> = Query<'w, 's, (), Or<(With<SelfPlayer>, With<ActiveMover>)>>;

/// One play of `0x746d60`.
pub(super) struct EmoteVoice {
    pub(super) kit: u32,
    pub(super) unit: Entity,
    /// The unit's attachment `0x11`.
    pub(super) at: Vec3,
    /// The kit properties' file (`0x746f3b`): a non-negative index plays that file, `-1` the normal
    /// pick, which the `$CSD` event asks for (`0x732be0`).
    pub(super) file_index: i32,
    /// The two CVar tests, which the `$CSD` event asks for (`0x732be2`) and the text voice does not.
    pub(super) check_cvars: bool,
    /// The active player or the active mover.
    pub(super) own: bool,
    /// The unit object the voice is attached to (`0x746fe1`).
    pub(super) follows: Option<Entity>,
}

/// A player at health below 1 plays nothing, on both paths (`0x746d80`).
fn dead_player(store: Option<&ObjectStore>) -> bool {
    store.is_some_and(|s| {
        s.0.object_type() == Some(ObjectType::Player) && s.0.unit_health() == Some(0)
    })
}

/// How a voice plays: a positioned one follows its unit (`0x746fe1`), your own flat one nothing
/// (`0x746fd0`).
fn voice_extras(voice: &EmoteVoice) -> PlayExtras {
    PlayExtras {
        variant: usize::try_from(voice.file_index).ok(),
        source: Some(voice.unit),
        latch: Latch::EmoteVoice,
        own: voice.own,
        priority: Priority::of_own(voice.own), // `0x746f54`
        follow: voice.follows.map_or_else(Follow::default, Follow::Object),
        ..PlayExtras::default()
    }
}

/// Play a voice over the unit's previous emote voice (`[unit+0x934]`). Shared by the text-emote voice and the `$CSD` anim event. A Death
/// Knight's takes its voice chain, except kit 6576 (`0x746f6f`).
pub(super) fn play_emote_voice(
    kits: &mut SoundKits,
    assets: &WorldAssets,
    out: &mut SoundOutput,
    config: &SoundConfig,
    listener: Vec3,
    voice: EmoteVoice,
    store: Option<&ObjectStore>,
) -> anyhow::Result<bool> {
    /// The one emote kit `0x746d60` leaves unfiltered.
    const UNFILTERED_EMOTE_KIT: u32 = 6576;
    let EmoteVoice {
        kit,
        at,
        check_cvars,
        ..
    } = voice;
    if dead_player(store) {
        return Ok(false);
    }
    let pet = store.is_some_and(|s| s.0.unit_pet_number() != 0);
    if check_cvars && (!config.emote_sounds || (!config.pet_sounds && pet)) {
        return Ok(false);
    }
    let extras = PlayExtras {
        voice_filter: (kit != UNFILTERED_EMOTE_KIT)
            .then(|| super::kit::voice_filter(out, store))
            .flatten(),
        ..voice_extras(&voice)
    };
    play_kit_ext(
        kits,
        assets,
        out,
        config,
        listener,
        KitRef::Id(kit),
        Some(at),
        SoundCategory::Sfx,
        extras,
    )
}

/// The text voice's form gate (`0x7470a3`): a shapeshift, a form row that is no stance (`0x721ca0`),
/// whose `SpellShapeshiftForm` flags carry `0x1000` plays no voice.
fn form_mutes_voice(form_flags: Option<u32>) -> bool {
    form_flags.is_some_and(|f| f & 1 == 0 && f & 0x1000 != 0)
}

/// Route a shown text emote to the performer's race/sex voice, in the frame of its line: the chat
/// add runs in `Update`, this in `PostUpdate`. A performer whose race/sex has not arrived
/// yet stays silent. `SMSG_EMOTE` plays no sound: the one-shot path never reads `EventSoundID`,
/// which only the state emote's `$ESD` does.
fn emote_sounds(
    mut msgs: MessageReader<TextEmoteSound>,
    units: Query<(&ObjectStore, &Transform)>,
    owners: VoiceOwners,
    spells: Option<Res<crate::windows::action::Spells>>,
    emotes: Option<Res<EmoteSounds>>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    creatures: Option<Res<Creatures>>,
    roster: Option<Res<GroupRoster>>,
    self_guid: Res<SelfGuid>,
    attach: AttachPoints,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
) {
    if msgs.is_empty() {
        return;
    }
    let (Some(emotes), Some(mut kits), Some(assets)) = (emotes, kits, assets) else {
        return;
    };
    let listener = listener.pos;
    let no_roster = GroupRoster::default();
    for m in msgs.read() {
        // The `Sound_EnableEmoteSounds` CVar gates the text-emote voice, read at play time; a zero never
        // fetches the kit.
        if !config.emote_sounds {
            continue;
        }
        let Some((unit, (store, transform))) =
            m.source.and_then(|e| units.get(e).ok().map(|row| (e, row)))
        else {
            continue;
        };
        let is_player = store.0.object_type() == Some(ObjectType::Player);
        if !voice_audible(
            m.guid,
            self_guid.0,
            is_player,
            roster.as_deref().unwrap_or(&no_roster),
        ) {
            continue;
        }
        let form = u32::from(store.0.unit_shapeshift_form());
        let form_flags = spells
            .as_deref()
            .and_then(|s| s.forms.get(&form))
            .map(|f| f.flags);
        if form_mutes_voice(form_flags) {
            continue;
        }
        let Some((race, sex)) = voice_race_sex(store, creatures.as_deref()) else {
            continue;
        };
        let Some(kit) = emotes
            .0
            .voice(m.text_id, race as u32, sex as u32)
            .filter(|&k| k != 0)
        else {
            continue; // most emotes are voiceless (/wave)
        };
        let voice = EmoteVoice {
            kit,
            unit,
            at: attach.point(unit, VOICE_ATTACH, transform.translation),
            file_index: m.file_index,
            check_cvars: false,
            own: owners.contains(unit),
            follows: Some(unit),
        };
        if let Err(e) = play_emote_voice(
            &mut kits,
            &assets,
            &mut out,
            &config,
            listener,
            voice,
            Some(store),
        ) {
            warn!("emote sound (kit {kit}): {e:#}");
        }
    }
}

/// Registration hook for [`super::SoundPlugin`].
pub(super) fn plugin(app: &mut App) {
    app.add_message::<TextEmoteSound>()
        .add_systems(Startup, load_emote_sounds.after(AssetSet::Open))
        .add_systems(
            PostUpdate,
            emote_sounds
                .in_set(super::SoundPlays)
                .in_set(WorldStage::Present),
        );
}

#[cfg(test)]
mod tests {
    use super::super::kit::occupies_emote_slot;
    use super::*;

    const ME: u64 = 1;
    const MATE: u64 = 2;
    const RAIDER: u64 = 3;
    const STRANGER: u64 = 4;

    fn roster() -> GroupRoster {
        GroupRoster {
            party: vec![MATE],
            raid: vec![ME, MATE, RAIDER],
        }
    }

    /// Class 0 and class 2 play, every other class is silent.
    #[test]
    fn only_you_and_the_party_are_heard() {
        let r = roster();
        let heard = |who, player| voice_audible(who, Some(ME), player, &r);
        assert!(heard(ME, true), "class 0, you");
        assert!(heard(MATE, true), "class 2, a party member");
        assert!(
            !heard(RAIDER, true),
            "class 4: the raid is not the party slots"
        );
        assert!(!heard(STRANGER, true), "class 4 or 6, any other player");
        assert!(!heard(MATE, false), "a creature never classes as a player");
        assert!(!voice_audible(MATE, None, true, &GroupRoster::default()));
    }

    /// A player below 1 health plays nothing; a creature, or a player with no health field yet, is
    /// not this gate's.
    #[test]
    fn a_dead_player_plays_no_voice() {
        use benilla_protocol::field::FIELD_UNIT_HEALTH;
        use benilla_protocol::ObjectFields;
        let store = |type_mask, health| {
            ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, type_mask),
                (FIELD_UNIT_HEALTH, health),
            ]))
        };
        assert!(dead_player(Some(&store(0x19, 0))), "a dead player");
        assert!(!dead_player(Some(&store(0x19, 1))), "alive");
        assert!(!dead_player(Some(&store(0x9, 0))), "a dead creature");
        assert!(!dead_player(None));
    }

    /// Bit `0x1000` silences a shapeshift; a stance is no shapeshift, and no form row is no gate.
    #[test]
    fn a_flagged_form_mutes_the_text_voice() {
        assert!(form_mutes_voice(Some(0x1000)));
        assert!(!form_mutes_voice(Some(0x1001)), "a stance");
        assert!(!form_mutes_voice(Some(0)));
        assert!(!form_mutes_voice(None));
    }

    /// The sender's pick reads the kit of its race and sex; a kit-less emote sends `-1`.
    #[test]
    fn a_kit_with_no_voice_sends_minus_one() {
        let sounds = EmoteSounds(EmoteSoundCatalog::default());
        let store = ObjectStore::default();
        assert_eq!(sounds.pick_file_index(101, &store, None, None), -1);
    }

    /// The slot holder is the unit's own emote voice, never its bark or another unit's.
    #[test]
    fn the_emote_slot_is_the_units_own() {
        let mut world = World::new();
        let (a, b) = (world.spawn_empty().id(), world.spawn_empty().id());
        assert!(occupies_emote_slot(Some(a), Latch::EmoteVoice, a));
        assert!(!occupies_emote_slot(Some(b), Latch::EmoteVoice, a));
        assert!(!occupies_emote_slot(Some(a), Latch::Voice(0), a));
        assert!(!occupies_emote_slot(None, Latch::EmoteVoice, a));
    }

    /// A text or `$CSD` voice follows its unit (`0x746fe1`); your own, flat, follows nothing
    /// (`0x746fd0`), and positioned (the CVar at 0) follows as any other.
    #[test]
    fn an_emote_voice_follows_its_unit_unless_flat() {
        use super::super::kit::placement;
        let unit = World::new().spawn_empty().id();
        let attached = |own, listener_at_character| {
            let voice = EmoteVoice {
                kit: 1,
                unit,
                at: Vec3::Y,
                file_index: -1,
                check_cvars: false,
                own,
                follows: Some(unit),
            };
            let extras = voice_extras(&voice);
            let (pos, _) = placement(extras.own, listener_at_character, Some(voice.at));
            extras.follow.attach(pos, extras.source, false, None)
        };
        assert_eq!(attached(false, true), Some(unit));
        assert_eq!(attached(true, true), None);
        assert_eq!(attached(true, false), Some(unit));
    }

    /// The voice hands its owner on to the play: your own has no position (`0x746fa2`).
    #[test]
    fn your_own_emote_voice_has_no_position() {
        use bevy::ecs::system::RunSystemOnce;
        const LAUGH: u32 = 6923;
        let data = benilla_formats::wow_data_or_skip!();
        for (own, at_character, heard) in [
            (true, true, true),
            (true, false, false),
            (false, true, false),
        ] {
            let mut world = World::new();
            let chain = benilla_formats::open_chain(&data).expect("open chain");
            super::super::deviceless_rig(&mut world, chain);
            let unit = world.spawn_empty().id();
            super::super::stand_off(&mut world, unit, [false, false, at_character]);
            let speak = move |mut kits: ResMut<SoundKits>,
                              assets: Res<WorldAssets>,
                              mut out: NonSendMut<SoundOutput>,
                              config: Res<SoundConfig>,
                              listener: Res<AudioListener>| {
                let voice = EmoteVoice {
                    kit: LAUGH,
                    unit,
                    at: Vec3::ZERO,
                    file_index: -1,
                    check_cvars: false,
                    own,
                    follows: Some(unit),
                };
                play_emote_voice(
                    &mut kits,
                    &assets,
                    &mut out,
                    &config,
                    listener.pos,
                    voice,
                    None,
                )
                .expect("the kit plays");
            };
            world.run_system_once(speak).unwrap();
            let got = world.resource::<SoundKits>().opened(LAUGH);
            assert_eq!(got, heard, "own {own}, at the character {at_character}");
        }
    }

    /// The performer of the [`Heard`] scenes, in your party.
    const ANN: u64 = 0x11;

    /// A human male party member in view, the real packet handler, chat add and voice system over
    /// the install's tables, with no device.
    struct Heard {
        world: World,
        voice: Schedule,
        cheer: u32,
        kit: u32,
        _sent: crossbeam_channel::Receiver<benilla_session::net::ClientCommand>,
    }

    impl Heard {
        /// `sentence` is whether `/cheer` has one; `named` whether Ann's name is cached.
        fn new(data: &std::path::Path, sentence: bool, named: bool) -> Self {
            use benilla_protocol::field::{FIELD_OBJECT_TYPE, FIELD_UNIT_BYTES_0};
            use bevy::ecs::system::RunSystemOnce;
            let mut world = World::new();
            let chain = benilla_formats::open_chain(data).expect("open chain");
            super::super::deviceless_rig(&mut world, chain);
            world.run_system_once(load_emote_sounds).unwrap();
            let (cheer, kit) = {
                let sounds = world.resource::<EmoteSounds>();
                let cheer = sounds.text_id("CHEER").expect("/cheer");
                (cheer, sounds.0.voice(cheer, 1, 0).expect("a voiced emote"))
            };
            let sent = crate::windows::chat::insert_add_resources(&mut world);
            let sentences: &[(usize, &str)] = if sentence { &[(4, "%s cheers.")] } else { &[] };
            world.insert_resource(crate::windows::chat::feed::EmoteTexts(
                benilla_formats::EmoteTextCatalog::from_rows(cheer, sentences),
            ));
            let script = benilla_ui::script::UiScript::new().unwrap();
            script
                .run(
                    r#"
                    Lines = 0
                    local f = CreateFrame("Frame")
                    f:RegisterEvent("CHAT_MSG_TEXT_EMOTE")
                    f:SetScript("OnEvent", function() Lines = Lines + 1 end)
                "#,
                )
                .unwrap();
            world.insert_non_send_resource(script);
            world.init_resource::<Messages<benilla_session::net::EmoteMessage>>();
            world.init_resource::<crate::units::creature_anim::PlaySeq>();
            world.init_resource::<crate::windows::social::SocialState>();
            let me = world.spawn(ObjectStore::default()).id();
            let ann = world
                .spawn((
                    ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                        (FIELD_OBJECT_TYPE, 0x19),
                        (FIELD_UNIT_BYTES_0, 0x0101),
                    ])),
                    Transform::default(),
                ))
                .id();
            let mut index = world.resource_mut::<benilla_session::net::GuidIndex>();
            index.0.insert(ME, me);
            index.0.insert(ANN, ann);
            world.resource_mut::<SelfGuid>().0 = Some(ME);
            world.insert_resource(GroupRoster {
                party: vec![ANN],
                raid: Vec::new(),
            });
            if named {
                world
                    .resource_mut::<crate::units::names::NameCache>()
                    .insert_player(ANN, "Ann".into(), None);
            }
            let mut voice = Schedule::default();
            voice.add_systems(emote_sounds);
            Heard {
                world,
                voice,
                cheer,
                kit,
                _sent: sent,
            }
        }

        /// Ann's `SMSG_TEXT_EMOTE` through its handler and what it queued, then a frame.
        fn packet(&mut self) {
            use bevy::ecs::system::RunSystemOnce;
            let ev = benilla_protocol::SessionEvent::TextEmote {
                guid: ANN,
                text_emote: self.cheer,
                file_index: -1,
                target_name: String::new(),
            };
            self.world
                .run_system_once_with(crate::units::creature_anim::net::on_text_emote, ev)
                .unwrap();
            crate::ui_host::script::live::fire_handler_events(&mut self.world);
        }

        /// Ann's name answer.
        fn name_lands(&mut self) {
            self.world
                .resource_mut::<crate::units::names::NameCache>()
                .insert_player(ANN, "Ann".into(), None);
            crate::windows::chat::feed::land_cached(&mut self.world);
        }

        /// Run the voice system's frame: whether it opened the voice since the last.
        fn heard(&mut self) -> bool {
            self.voice.run(&mut self.world);
            self.world.resource_mut::<SoundKits>().take_opened(self.kit)
        }

        fn lines(&self) -> u32 {
            self.world
                .non_send_resource::<benilla_ui::script::UiScript>()
                .eval("return Lines")
                .unwrap()
        }
    }

    #[test]
    fn a_named_emote_is_heard_once_with_its_line() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut scene = Heard::new(&data, true, true);
        scene.packet();
        assert_eq!(scene.lines(), 1);
        assert!(scene.heard(), "in the line's frame");
        assert!(!scene.heard(), "once");
    }

    /// A held emote waits for the performer's name with its line (`0x504107`, `0x50403f`).
    #[test]
    fn a_held_emote_is_silent_until_its_name_lands() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut scene = Heard::new(&data, true, false);
        scene.packet();
        assert!(!scene.heard(), "held");
        assert_eq!(scene.lines(), 0);
        scene.name_lands();
        assert_eq!(scene.lines(), 1);
        assert!(scene.heard(), "with its line");
        assert!(!scene.heard(), "once");
    }

    /// Outside the world an emote, named or still held, is queued marked and never composed
    /// (`0x50368c`, `0x504026`).
    #[test]
    fn an_emote_outside_the_world_is_never_heard() {
        let data = benilla_formats::wow_data_or_skip!();
        for named in [true, false] {
            let mut scene = Heard::new(&data, true, named);
            scene
                .world
                .resource_mut::<crate::windows::chat::ChatLog>()
                .leave_world();
            scene.packet();
            assert!(!scene.heard(), "named {named}: outside");
            scene.name_lands();
            crate::windows::chat::feed::enter_world(&mut scene.world);
            assert!(!scene.heard(), "named {named}: after the entry");
            assert_eq!(scene.lines(), 0, "named {named}");
        }
    }

    /// A blank sentence skips the event and the log, not the voice (`0x5037fb` -> `0x50394f`).
    #[test]
    fn an_emote_with_no_sentence_is_still_heard() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut scene = Heard::new(&data, false, true);
        scene.packet();
        assert_eq!(scene.lines(), 0);
        assert!(scene.heard());
    }

    /// The handler drops an ignored performer before the name is asked (`0x5040cc`).
    #[test]
    fn an_ignored_performers_emote_is_never_heard() {
        let data = benilla_formats::wow_data_or_skip!();
        for named in [true, false] {
            let mut scene = Heard::new(&data, true, named);
            scene
                .world
                .resource_mut::<crate::windows::social::SocialState>()
                .set_ignores_for_test(vec![ANN]);
            scene.packet();
            assert!(!scene.heard());
            scene.name_lands();
            assert!(!scene.heard());
            assert_eq!(scene.lines(), 0);
        }
    }

    /// Only the packet handler asks the ignore list (`0x5040cc`), not the name's callback
    /// (`0x50403f`) or the voice (`0x747000`): an emote held as its performer is ignored still shows
    /// and sounds.
    #[test]
    fn an_emote_held_before_its_performer_is_ignored_is_still_heard() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut scene = Heard::new(&data, true, false);
        scene.packet();
        scene
            .world
            .resource_mut::<crate::windows::social::SocialState>()
            .set_ignores_for_test(vec![ANN]);
        scene.name_lands();
        assert_eq!(scene.lines(), 1);
        assert!(scene.heard());
    }
}
