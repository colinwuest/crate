# Protocol

This describes what travels between client and server, and between client and game. The
code is the reference: [`proto`](../crates/proto/src/lib.rs) and
[`engine`](../crates/core/src/engine.rs).

## Client and server

QUIC over UDP, port 9990 by default, with TLS 1.3. The ALPN and the name in the server's
certificate are both `acre-voice`. The certificate is self-signed; clients remember it at
the first connection and accept no other afterwards.

### Control messages

The client opens one bidirectional stream. Each message is a 32-bit little-endian length
followed by a [postcard](https://postcard.jamesmunns.com/wire-format)-encoded enum of at
most 4 KiB to the server and 256 KiB to the client.

| Client to server | |
| --- | --- |
| `Hello` | Protocol version, name, server password, digests that identify the PC. Must come first |
| `Join` | Channel and its password |
| `Status` | Microphone muted, sound muted, in game |
| `Plugin` | A message for the ACRE2 engines of everyone else in the channel |
| `Country` | ISO 3166 code, or none |
| `Quality` | Ping and packet loss as the client measures them |
| `Admin` | The password of a role |
| `Order` | Kick, ban, lift a ban |
| `Modern` | That one knows everything below. Only to servers that offer it |
| `Say` | A text of up to 500 characters and 20 lines, for the channel or one person, with the ids of files |
| `React` | An emoji of one character, added to the message with a number or taken back |
| `Change` | A new text for the message with a number, or none to delete it |
| `DeleteAll` | Everything in the channel, or all by one author |
| `Earlier` | Asks for the 50 messages before the one with a number |
| `GiveRole` | To somebody who is there |

| Server to client | |
| --- | --- |
| `Refused` | Reason in words; the connection then closes |
| `Welcome` | Own id, server name, rules for voices, channels, users. Since 0.2.2 followed by a byte, 1, if voices may come in packets of 10 ms, and later by another, 1, if `Modern` is understood |
| `Joined`, `Left`, `Moved`, `Status` | Changes to other users |
| `Plugin` | With the sender's id, filled in by the server |
| `Notice` | Text to show |
| `People` | Country and quality of one or more users, collected for up to 250 ms |
| `Admin` | Somebody can now kick or ban |
| `Bans` | All of them, only for those who may ban |
| `Dismissed` | Why one has to leave |
| `House` | Whether there is a chat, the roles and what they may do, and one's own number as an author. This and everything below only after `Modern` |
| `Members` | Number as an author, and role, of one or more users |
| `Said` | Who wrote what, when and to whom, with files and reactions, and whether it is from before one came |
| `Reacted` | Who has added or taken back which reaction |
| `Changed` | A message has a new text, was deleted, or has a picture for a link in it |
| `DeletedAll` | Everything in the channel, or all by one author |
| `Earlier` | Follows a page of messages, and says whether there are more |

An author has the same number each time, as the server recognises the PC. In private, only the two
clients know the messages, so each checks that changes come from whoever wrote it.

`Plugin` messages must start with `ext_` and be about the sender's own id, or they are
dropped.

### Files

Each is on a bidirectional stream of its own that the client opens, up to three at a time. It
begins with a message like those above:

| | |
| --- | --- |
| `Put` | Name and size. The server answers `Go`, the client sends the content, and the server answers `Done` with the id |
| `Get` | An id. The server answers `Go` with the size and then the content |

Instead of either answer there can be a `No`, with a reason in words. Whoever sends limits how much is
under way at once by how much later things arrive meanwhile, so that voices are not held up by more
than about 30 ms.

### Voice

One datagram per packet of 10 ms, little-endian. Clients before 0.2.2 send packets of
20 ms, and so does everyone on a server from then, which would drop more than 75 packets a
second. The Opus data says which it is.


| Field | Bytes | |
| --- | --- | --- |
| Sender | 2 | Only from server to client |
| Sequence number | 2 | |
| Flags | 1 | Bit 0: last packet before a pause |
| Opus data | up to 1000 | Mono, 48 kHz |

### Adding to the protocol

Old and new versions have to keep working together:

- New messages go at the **end** of the enums. Existing ones never change.
- Messages can be followed by more bytes, which older versions ignore. That is how `Welcome`
  tells of packets of 10 ms and of what came with the chat.
- `VERSION` changes only if working together is impossible. Then the two sides refuse each
  other.

## Client and game

ACRE2's extension connects to two message-mode named pipes that the client creates:

| Pipe | Direction |
| --- | --- |
| `\\.\pipe\acre_comm_pipe_toTS` | Game to client |
| `\\.\pipe\acre_comm_pipe_fromTS` | Client to game |

Messages are text: `name:parameter,parameter,`. The main ones from the game:

| Message | |
| --- | --- |
| `getClientID`, `getPluginVersion` | Answered as `handleGetClientID`, `handleGetPluginVersion` |
| `getVOIPServerName`, `getVOIPChannelName`, ... | Since 2.10: where the user is on the voice server |
| `updateSelf` | The listener's position and direction |
| `updateSpeakingData` | How to play one speaker: direct, radio, intercom, spectator and so on |
| `startRadioSpeaking`, `stopRadioSpeaking`, ... | Keys held in the game |
| `setMuted`, `localMute`, `setSetting` | Muting and options |
| `loadSound`, `playLoadedSound` | Radio clicks and other effects, uploaded as WAV |

To the game go `remoteStartSpeaking` and `remoteStopSpeaking`, `localStartSpeaking` and
`localStopSpeaking`, and the answers above. Between players, the engines exchange
`ext_remoteStartSpeaking`, `ext_remoteStopSpeaking`, `ext_handleGetClientID` and
`ext_reset`, as the original plugins do through TeamSpeak.
