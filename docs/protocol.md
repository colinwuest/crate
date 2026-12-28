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
| `Hello` | Protocol version, name, server password. Must come first |
| `Join` | Channel and its password |
| `Status` | Microphone muted, sound muted, in game |
| `Plugin` | A message for the ACRE2 engines of everyone else in the channel |
| `Country`\* | ISO 3166 code, or none |
| `Quality`\* | Ping and packet loss as the client measures them |

| Server to client | |
| --- | --- |
| `Refused` | Reason in words; the connection then closes |
| `Welcome` | Own id, server name, channels, users |
| `Joined`, `Left`, `Moved`, `Status` | Changes to other users |
| `Plugin` | With the sender's id, filled in by the server |
| `Notice` | Text to show |
| `People`\* | Country and quality of one or more users, collected for up to 250 ms |
| `Bitrate`\*\* | Bits per second to spend on a voice |
| `VoiceActivation`\*\* | Whether it is allowed; if not, only push to talk |

`Plugin` messages must start with `ext_` and be about the sender's own id, or they are
dropped.

### Voice

One datagram per 20 ms packet, little-endian:

| Field | Bytes | |
| --- | --- | --- |
| Sender | 2 | Only from server to client |
| Sequence number | 2 | |
| Flags | 1 | Bit 0: last packet before a pause |
| Opus data | up to 1000 | Mono, 48 kHz |

### Adding to the protocol

Old and new versions have to keep working together:

- New messages go at the **end** of the enums. Existing ones never change.
- `Hello` and `Welcome` are followed by one extra byte, `EXTRAS`, which says what the
  sender understands beyond version 1. Versions from before it ignore it. Messages marked
  \* are only sent to a side whose byte is at least 1, \*\* at least 2. For further
  additions, raise it.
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
