use super::{friend_flag, FriendInfo, SocialRequest, SocialState, WhoInfo};
use crate::script::{ScriptCall, UiScript};

/// The social sends among `calls`.
fn social(calls: Vec<ScriptCall>) -> Vec<SocialRequest> {
    calls
        .into_iter()
        .filter_map(|c| match c {
            ScriptCall::Social(r) => Some(r),
            _ => None,
        })
        .collect()
}

/// The social sends `src` makes, each inside its call.
fn sends(s: &mut UiScript, src: &str) -> Vec<SocialRequest> {
    social(s.run_recording(src))
}

fn who(name: &str, level: u32, zone: &str) -> WhoInfo {
    WhoInfo {
        name: name.to_string(),
        level,
        race: "Human".to_string(),
        class: "Warrior".to_string(),
        zone: zone.to_string(),
        class_file: Some("WARRIOR".to_string()),
        ..Default::default()
    }
}

/// Two `/who` hits and a `WHO_LIST_UPDATE` handler that records the order it sees.
fn seated() -> UiScript {
    let mut s = UiScript::new().unwrap();
    s.run(
        r#"
        fired = 0
        order = ""
        local f = CreateFrame("Frame", "WhoWatcher")
        f:RegisterEvent("WHO_LIST_UPDATE")
        f:SetScript("OnEvent", function()
            fired = fired + 1
            order = ""
            for i = 1, GetNumWhoResults() do
                order = order .. GetWhoInfo(i) .. ","
            end
        end)
        "#,
    )
    .unwrap();
    s.set_social(SocialState {
        who: vec![
            who("Galas", 60, "Elwynn Forest"),
            who("Erdrin", 12, "Elwynn Forest"),
        ],
        who_total: 2,
        ..Default::default()
    });
    s
}

fn friend(guid: u64, name: &str, level: u32, connected: bool) -> FriendInfo {
    FriendInfo {
        guid,
        name: Some(name.to_string()),
        level,
        class: Some("Priest".to_string()),
        area: Some("Dalaran".to_string()),
        connected,
        ..Default::default()
    }
}

/// Two friends, one ignore and one mute, with `UNKNOWN` resolvable as the shipped string.
fn contacts() -> UiScript {
    let mut s = UiScript::new().unwrap();
    s.run(r#"UNKNOWN = "Unknown" CHAT_FLAG_AFK = "<AFK>" CHAT_FLAG_DND = "<DND>""#)
        .unwrap();
    s.set_social(SocialState {
        friends: vec![
            FriendInfo {
                flags: friend_flag::AFK | friend_flag::RECRUIT_A_FRIEND,
                note: "healer".into(),
                ..friend(7, "Galas", 80, true)
            },
            FriendInfo {
                class: None,
                area: None,
                ..friend(8, "Erdrin", 0, false)
            },
        ],
        ignores: vec![(9, "Spammer".into())],
        mutes: vec![(10, "Loud".into())],
        ..Default::default()
    });
    s
}

/// Eight values (`0x6b4130`); class and zone with no row read `UNKNOWN`, an empty note nil.
#[test]
fn get_friend_info_answers_eight_values_by_index_or_name() {
    let s = contacts();
    assert_eq!(s.arity("GetFriendInfo(1)").unwrap(), 8);
    assert_eq!(
        s.eval::<(String, i64, String, String, i64, String, String, i64)>(
            "return GetFriendInfo(1)"
        )
        .unwrap(),
        (
            "Galas".into(),
            80,
            "Priest".into(),
            "Dalaran".into(),
            1,
            "<AFK>".into(),
            "healer".into(),
            1
        )
    );
    assert!(s
        .eval::<bool>(
            "local n, l, c, a, on, st, note, raf = GetFriendInfo('erdrin') \
             return n == 'Erdrin' and l == 0 and c == 'Unknown' and a == 'Unknown' \
             and on == nil and st == '' and note == nil and raf == nil"
        )
        .unwrap());
    assert_eq!(
        s.eval::<String>("return (GetFriendInfo('2'))").unwrap(),
        "Erdrin",
        "a numeric string is an index"
    );
    for miss in ["0", "3", "-1", "'Nobody'"] {
        assert!(
            s.eval::<bool>(&format!(
                "local n, l, c, a, on, st, note, raf = GetFriendInfo({miss}) \
                 return select('#', GetFriendInfo({miss})) == 8 and n == nil and l == 0 \
                 and c == 'Unknown' and a == 'Unknown' and on == nil and st == '' \
                 and note == nil and raf == nil"
            ))
            .unwrap(),
            "{miss}"
        );
    }
    let err = s.run("GetFriendInfo()").unwrap_err().to_string();
    assert!(err.contains("Usage: GetFriendInfo(index or name)"), "{err}");
}

/// DND outranks AFK; an offline friend shows neither, but keeps the Recruit-A-Friend bit.
#[test]
fn the_away_tag_is_dnd_first_and_only_online() {
    let mut s = contacts();
    let both = friend_flag::AFK | friend_flag::DND | friend_flag::RECRUIT_A_FRIEND;
    s.set_social(SocialState {
        friends: vec![
            FriendInfo {
                flags: both,
                ..friend(7, "On", 1, true)
            },
            FriendInfo {
                flags: both,
                ..friend(8, "Off", 1, false)
            },
        ],
        ..Default::default()
    });
    assert_eq!(
        s.eval::<(String, i64)>("return select(6, GetFriendInfo(1)), select(8, GetFriendInfo(1))")
            .unwrap(),
        ("<DND>".into(), 1)
    );
    assert_eq!(
        s.eval::<(String, i64)>("return select(6, GetFriendInfo(2)), select(8, GetFriendInfo(2))")
            .unwrap(),
        (String::new(), 1)
    );
}

/// The count stops at the first empty slot (`0x6b34a0`), as a removal's hole leaves it until the
/// next sort.
#[test]
fn get_num_friends_counts_up_to_the_first_empty_slot() {
    let mut s = contacts();
    assert_eq!(
        s.eval::<(i64, i64)>("return GetNumFriends()").unwrap(),
        (2, 1)
    );
    s.set_social(SocialState {
        friends: vec![
            friend(7, "A", 1, true),
            FriendInfo::default(),
            friend(8, "B", 1, true),
        ],
        ..Default::default()
    });
    assert_eq!(
        s.eval::<(i64, i64)>("return GetNumFriends()").unwrap(),
        (1, 1)
    );
    assert!(s
        .eval::<bool>("return GetFriendInfo(2) == nil and GetFriendInfo(3) == 'B'")
        .unwrap());
}

/// `RemoveFriend` (`0x6b7bd0`): a slot or a stored name sends its guid; an unlisted name prints
/// `ERR_FRIEND_NOT_FOUND`; a slot past the list does nothing.
#[test]
fn remove_friend_takes_a_slot_or_a_name() {
    let mut s = contacts();
    assert_eq!(
        sends(
            &mut s,
            "RemoveFriend(2) RemoveFriend('GALAS') RemoveFriend(3) RemoveFriend('Nobody')"
        ),
        vec![SocialRequest::DelFriend(8), SocialRequest::DelFriend(7)]
    );
    assert_eq!(s.take_shown(), vec!["ERR_FRIEND_NOT_FOUND"]);
    let err = s.run("RemoveFriend()").unwrap_err().to_string();
    assert!(
        err.contains(r#"Usage: RemoveFriend(["name"] or [index])"#),
        "{err}"
    );
}

/// `AddFriend` sends even a blank name with its note; `AddOrRemoveFriend` removes a listed one.
#[test]
fn add_friend_carries_the_note_and_add_or_remove_toggles() {
    let mut s = contacts();
    assert_eq!(
        sends(&mut s, "AddFriend('Bruk', 'tank') AddFriend('') AddFriend(nil) AddOrRemoveFriend('galas') AddOrRemoveFriend('Bruk', 'dps')"),
        vec![
            SocialRequest::AddFriend {
                name: "Bruk".into(),
                note: "tank".into()
            },
            SocialRequest::AddFriend {
                name: String::new(),
                note: String::new()
            },
            SocialRequest::DelFriend(7),
            SocialRequest::AddFriend {
                name: "Bruk".into(),
                note: "dps".into()
            },
        ]
    );
}

/// The note write (`0x6b5540`) stores the note and fires `FRIENDLIST_UPDATE` before the send.
#[test]
fn set_friend_notes_stores_announces_then_sends() {
    let mut s = contacts();
    let sent = sends(
        &mut s,
        r#"
        seen = nil
        local f = CreateFrame("Frame")
        f:RegisterEvent("FRIENDLIST_UPDATE")
        f:SetScript("OnEvent", function() seen = select(7, GetFriendInfo(2)) end)
        SetFriendNotes(2, "met in Dalaran")
        "#,
    );
    assert_eq!(s.eval::<String>("return seen").unwrap(), "met in Dalaran");
    assert_eq!(
        sent,
        vec![SocialRequest::SendNotes {
            guid: 8,
            note: "met in Dalaran".into()
        }]
    );
    // An empty note reads nil; an unlisted name prints the not-found line.
    s.run("SetFriendNotes('Galas', '') SetFriendNotes('Nobody', 'x')")
        .unwrap();
    assert!(s
        .eval::<bool>("return select(7, GetFriendInfo(1)) == nil")
        .unwrap());
    assert_eq!(s.take_shown(), vec!["ERR_FRIEND_NOT_FOUND"]);
    let err = s.run("SetFriendNotes(1)").unwrap_err().to_string();
    assert!(err.contains("Usage: SetFriendNotes"), "{err}");
}

/// `GetIgnoreName` answers `UNKNOWN` past the list (`0x6b4620`); `AddIgnore` of someone listed
/// prints `ERR_IGNORE_ALREADY_S` (`0x6b5f70`); `DelIgnore` of someone unlisted prints
/// `ERR_IGNORE_NOT_FOUND`; the mute verbs mirror them.
#[test]
fn the_ignore_and_mute_verbs_check_the_list_first() {
    let mut s = contacts();
    assert_eq!(
        s.eval::<(String, String)>("return GetIgnoreName(1), GetIgnoreName(2)")
            .unwrap(),
        ("Spammer".into(), "Unknown".into())
    );
    assert_eq!(s.eval::<String>("return GetMuteName(1)").unwrap(), "Loud");
    assert_eq!(
        s.eval::<(i64, i64)>("return GetNumIgnores(), GetNumMutes()")
            .unwrap(),
        (1, 1)
    );

    assert_eq!(
        sends(
            &mut s,
            "AddIgnore('spammer') AddIgnore('Bruk') DelIgnore('Bruk') DelIgnore('Spammer') \
             AddOrDelIgnore('SPAMMER') AddOrDelIgnore('Bruk') AddMute('Loud') DelMute('Bruk') \
             AddOrDelMute('loud')",
        ),
        vec![
            SocialRequest::AddIgnore("Bruk".into()),
            SocialRequest::DelIgnore(9),
            SocialRequest::DelIgnore(9),
            SocialRequest::AddIgnore("Bruk".into()),
            SocialRequest::DelMute(10),
        ]
    );
    assert_eq!(
        s.take_shown(),
        vec!["ERR_IGNORE_NOT_FOUND", "ERR_VOICE_IGNORE_NOT_FOUND"]
    );
    assert_eq!(
        s.take_shown_s(),
        vec![
            ("ERR_IGNORE_ALREADY_S", "Spammer".to_string()),
            ("ERR_VOICE_IGNORE_ALREADY_S", "Loud".to_string())
        ]
    );
    let err = s.run("GetIgnoreName()").unwrap_err().to_string();
    assert!(err.contains("Usage: GetIgnoreName(index)"), "{err}");
}

/// The `Is*` trio reads a name record's name or a unit token's guid (`0x4fb580`) and always
/// answers one value.
#[test]
fn is_ignored_and_is_muted_read_a_name_or_a_token() {
    let mut s = contacts();
    s.set_unit_guids(&crate::script::UnitGuids {
        party: [10, 0, 0, 0],
        ..Default::default()
    });
    let ask = |s: &UiScript, call: &str| s.eval::<Option<i64>>(&format!("return {call}")).unwrap();
    assert_eq!(ask(&s, "IsIgnored('spammer')"), Some(1));
    assert_eq!(ask(&s, "IsIgnored('party1')"), None);
    assert_eq!(ask(&s, "IsMuted('party1')"), Some(1));
    assert_eq!(ask(&s, "IsIgnoredOrMuted('party1')"), Some(1));
    assert_eq!(ask(&s, "IsIgnoredOrMuted('Spammer')"), Some(1));
    assert_eq!(ask(&s, "IsIgnoredOrMuted('Galas')"), None);
    assert_eq!(s.arity("IsIgnored()").unwrap(), 1);
}

/// At complaint status 2 a player complained about counts as ignored and muted (`0x6b52e0`,
/// `0x6b5350`).
#[test]
fn a_complained_player_is_ignored_at_status_two() {
    let mut s = contacts();
    s.set_social(SocialState {
        friends: vec![friend(11, "Rude", 1, true)],
        complaint_status: 2,
        complained: vec![11],
        ..Default::default()
    });
    assert_eq!(
        s.eval::<(Option<i64>, Option<i64>)>("return IsIgnored('Rude'), IsMuted('Rude')")
            .unwrap(),
        (Some(1), Some(1))
    );
}

/// The selection is a guid (`0x6b4400`): a slot past the list selects nobody, and the slot read
/// back follows the guid (`0x6b35e0`).
#[test]
fn the_selection_setters_raise_without_a_number_and_select_by_guid() {
    let s = contacts();
    s.run("SetSelectedFriend(2) SetSelectedIgnore(5) SetSelectedMute('1')")
        .unwrap();
    assert_eq!(
        s.eval::<(i64, i64, i64)>(
            "return GetSelectedFriend(), GetSelectedIgnore(), GetSelectedMute()"
        )
        .unwrap(),
        (2, 0, 1)
    );
    for verb in ["SetSelectedFriend", "SetSelectedIgnore", "SetSelectedMute"] {
        let err = s.run(&format!("{verb}()")).unwrap_err().to_string();
        assert!(err.contains(&format!("Usage: {verb}(index)")), "{err}");
    }
}

/// `GetMuteStatus` (`0x4fcdf0`): 1 for an ignored player named directly or through a unit token,
/// nil for anyone else, and no value at all without a string.
#[test]
fn get_mute_status_answers_the_ignore_list_by_name_or_token() {
    let mut s = UiScript::new().unwrap();
    s.set_social(SocialState {
        ignores: vec![(5, "Galas".to_string())],
        ..Default::default()
    });
    s.set_unit_guids(&crate::script::UnitGuids {
        party: [5, 0, 0, 0],
        ..Default::default()
    });
    let muted = |s: &mut UiScript, arg: &str| {
        s.eval::<Option<i64>>(&format!("return GetMuteStatus({arg}, 'raid')"))
            .unwrap()
    };
    assert_eq!(muted(&mut s, "'galas'"), Some(1), "a name, any case");
    assert_eq!(muted(&mut s, "'party1'"), Some(1), "a token's guid");
    assert_eq!(muted(&mut s, "'Erdrin'"), None);
    assert_eq!(
        s.eval::<i64>("return select('#', GetMuteStatus())")
            .unwrap(),
        0
    );
    // `UnitIsTalking` (`0x7df0b0`): nobody speaks with no voice channel joined.
    assert_eq!(
        s.eval::<(i64, i64)>(
            "return select('#', UnitIsTalking('Galas')), select('#', UnitIsTalking())"
        )
        .unwrap(),
        (1, 0)
    );
    assert!(s
        .eval::<bool>("return UnitIsTalking('party1') == nil")
        .unwrap());
}

/// A queued event would leave `order` one click stale.
#[test]
fn sort_who_sorts_in_place_and_fires_the_event_synchronously() {
    let s = seated();
    assert_eq!(s.eval::<i64>("return fired").unwrap(), 0);

    s.run(r#"SortWho("name")"#).unwrap();
    assert_eq!(s.eval::<i64>("return fired").unwrap(), 1);
    assert_eq!(
        s.eval::<String>("return order").unwrap(),
        "Erdrin,Galas,",
        "the handler must already see the sorted list"
    );
    // Returns nothing (`0x6b5020`, `xor eax,eax`).
    assert_eq!(s.arity(r#"SortWho("name")"#).unwrap(), 0);
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

#[test]
fn a_repeated_header_click_reverses_and_the_direction_is_remembered() {
    let s = seated();
    s.run(r#"SortWho("name")"#).unwrap();
    assert_eq!(s.eval::<String>("return order").unwrap(), "Erdrin,Galas,");

    s.run(r#"SortWho("name")"#).unwrap();
    assert_eq!(
        s.eval::<String>("return order").unwrap(),
        "Galas,Erdrin,",
        "the second click on the same key reverses it"
    );

    // Level ascending puts Erdrin (12) first; name is still descending behind it.
    s.run(r#"SortWho("level")"#).unwrap();
    assert_eq!(s.eval::<String>("return order").unwrap(), "Erdrin,Galas,");

    // Back to name, promoted from slot 1: it keeps its descending direction.
    s.run(r#"SortWho("name")"#).unwrap();
    assert_eq!(
        s.eval::<String>("return order").unwrap(),
        "Galas,Erdrin,",
        "a key promoted from behind keeps the direction it was left in"
    );
    assert_eq!(
        s.eval::<i64>("return fired").unwrap(),
        4,
        "one fire per click"
    );
}

/// A number is stringified and falls to the name key; anything else raises with the usage
/// string (`0xa31114`), which 12340 spells right.
#[test]
fn sort_who_takes_the_reference_argument_abi() {
    let s = seated();
    s.run("SortWho(5)").unwrap();
    assert_eq!(
        s.eval::<String>("return order").unwrap(),
        "Erdrin,Galas,",
        "an unrecognised key is the name key"
    );
    let err = s.run("SortWho({})").unwrap_err().to_string();
    assert!(err.contains(r#"Usage: SortWho("type")"#), "{err}");
    assert_eq!(
        s.eval::<i64>("return fired").unwrap(),
        1,
        "a raised call sorts nothing and fires nothing"
    );
}

/// Seven values a row, the class file name last; past the list, nil but a level of 0.
#[test]
fn get_who_info_answers_seven_values() {
    let s = seated();
    assert_eq!(s.arity("GetWhoInfo(1)").unwrap(), 7);
    assert_eq!(
        s.eval::<(String, String, i64, String, String, String, String)>("return GetWhoInfo(1)")
            .unwrap(),
        (
            "Galas".into(),
            String::new(),
            60,
            "Human".into(),
            "Warrior".into(),
            "Elwynn Forest".into(),
            "WARRIOR".into()
        )
    );
    for index in ["0", "3", "-1"] {
        assert!(
            s.eval::<bool>(&format!(
                "local n, g, l, r, c, z, f = GetWhoInfo({index}) \
                 return select('#', GetWhoInfo({index})) == 7 and n == nil and g == nil \
                 and l == 0 and r == nil and c == nil and z == nil and f == nil"
            ))
            .unwrap(),
            "{index}"
        );
    }
    assert_eq!(
        s.eval::<String>("return (GetWhoInfo('2.5'))").unwrap(),
        "Erdrin",
        "a numeric string truncates"
    );
    let err = s.run("GetWhoInfo({})").unwrap_err().to_string();
    assert!(err.contains("Usage: GetWhoInfo(index)"), "{err}");
}

/// The filter goes out with the five tag texts the parse reads (`0x6b5630`).
#[test]
fn send_who_takes_a_string_or_number_and_raises_on_anything_else() {
    let mut s = UiScript::new().unwrap();
    let sent = sends(
        &mut s,
        r#"WHO_TAG_NAME = "n-" WHO_TAG_GUILD = "g-" WHO_TAG_ZONE = "z-"
           WHO_TAG_RACE = "r-" WHO_TAG_CLASS = "c-"
           SendWho('n-Galas') SendWho(80)"#,
    );
    let tags = ["n-", "g-", "z-", "r-", "c-"].map(String::from);
    assert_eq!(
        sent,
        vec![
            SocialRequest::Who {
                filter: "n-Galas".into(),
                tags: tags.clone()
            },
            SocialRequest::Who {
                filter: "80".into(),
                tags
            }
        ]
    );
    let (err, calls) = s.record_calls(|s| s.run("SendWho()").unwrap_err().to_string());
    assert!(err.contains(r#"Usage: SendWho("filter")"#), "{err}");
    assert!(social(calls).is_empty());
}
