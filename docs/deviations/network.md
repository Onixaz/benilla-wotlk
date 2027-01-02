# Network

Login, and what is sent to and read from the server.

## Login

| What | 12340 | benilla |
|---|---|---|
| The proof of the client's own files (`crates/benilla-protocol/src/auth.rs`) | is worked out from its programs | is the known answer to the one question these servers ask |
| The key exchange (`crates/benilla-srp/src/lib.rs`) | takes any random number | draws again when a value has a zero at its end, as such a login fails about once in 45 on some servers |
| A wait in the login queue (`crates/benilla-protocol/src/world/session.rs`) | has no end | ends when the server has been silent too long |
| A lost link to the login server (`crates/benilla-session/src/net/io.rs`) | is taken up again only from the realm list, by a shorter exchange | is taken up by either question, by a full login |
| The server's alert page (`crates/benilla-app/src/ui_host/script/server_alert.rs`) | is read through the system's proxy | is read directly |
| An unknown Warden module (`crates/benilla-warden/src/lib.rs`) | is run | ends the session, as benilla runs no code a server sends |

## In the world

| What | 12340 | benilla |
|---|---|---|
| The delay sent with a ping (`crates/benilla-session/src/net/io.rs`) | is 0 in one ping of sixteen | is 0 only before the first answer |
| Text in guild, roster and message packets (`crates/benilla-protocol/src/messages/guild.rs`) | has a limit, and a longer one empties the rest of the packet | has none |
| The message of the day (`crates/benilla-protocol/src/messages/notices.rs`) | is cut at 100 bytes a line (`0x551660`) | is not cut |
| A GM ticket (`crates/benilla-protocol/src/messages/gm_ticket.rs`) | carries the last 60 chat lines | carries none |
| Packets for the developer's console (`crates/benilla-protocol/src/messages/parse.rs`) | are printed there | are read and dropped |
| An item or name the server does not know (`crates/benilla-app/src/items/mod.rs`) | is asked for again each time (`0x67cbd0`, `0x67a2d0`) | is remembered as unknown |
| Loot with an unknown item in it (`crates/benilla-app/src/frames/loot/mod.rs`) | never opens | opens |
| The vendor's answer (`crates/benilla-app/src/frames/merchant/net.rs`) | is matched by slot | is matched by item, which is what the server sends |
| "Reset all instances" (`crates/benilla-app/src/frames/instance.rs`) | waits for the server to say there is one | is also offered after walking out of one, as AzerothCore never says it |
| An answer to a summon that is over (`crates/benilla-app/src/frames/summon.rs`) | is sent, with the last one's caster | is not sent |
| Leaving a dungeon by the finder (`crates/benilla-ui/src/script/lfg/api.rs`) | is refused here while falling, on a transport or tired (`0x556bc0`) | is left to the server to refuse |
| A root in a move the server makes (`crates/benilla-app/src/player/state.rs`) | is merged into ours | is not, as walking while rooted can be taken for a cheat |
