<p align="center">
  <img src="crates/client/ui/logo.svg" width="128" alt="The logo: a crate under a parachute that is also radio waves">
</p>

# Combat Radio Audio Transport Engine

[![CI](https://github.com/colinwuest/crate/actions/workflows/ci.yml/badge.svg)](https://github.com/colinwuest/crate/actions/workflows/ci.yml)
[![Matches the ACRE2 plugin](https://img.shields.io/github/actions/workflow/status/colinwuest/crate/compare.yml?branch=main&label=matches%20ACRE2%20plugin)](https://github.com/colinwuest/crate/actions/workflows/compare.yml)
[![Latest version](https://img.shields.io/github/v/release/colinwuest/crate?label=version)](https://github.com/colinwuest/crate/releases/latest)
[![Test coverage](https://img.shields.io/endpoint?url=https%3A%2F%2Fraw.githubusercontent.com%2Fcolinwuest%2Fcrate%2Fbadges%2Fcoverage.json)](docs/development.md)
[![Licence: GPL v3](https://img.shields.io/badge/licence-GPLv3-blue.svg)](LICENSE)

Voice chat for Arma 3 groups that use
[ACRE2](https://github.com/IDI-Systems/acre2), without TeamSpeak. CRATE replaces both
TeamSpeak and ACRE2's TeamSpeak plugin with a small client and server of its own,
written in Rust. The Arma mod stays exactly as it is.

<p>
  <img src="docs/images/in-game.png" width="400" alt="The client during a mission: channels, players with flags and signal bars, and a green gamepad because Arma is connected">
  <img src="docs/images/in-game-dark.png" width="400" alt="The same window with dark colours">
</p>

## What it does

- **Everything the ACRE2 plugin does:** voices from where people stand, radios with
  distortion and static, loudspeakers, intercom, foreign languages, Zeus and spectators.
- **Works with the unmodified mod.** It recognises which supported version of ACRE2 the
  game is running; there is nothing to select.
- **Moves you to the mission's channel** when Arma connects, and back afterwards.
- **Even volume.** Everyone's microphone is brought to the same loudness, and background
  noise is removed; so is echo, for those with speakers instead of a headset.
- **Shows how the connection is doing:** ping and packet loss, and signal bars next to
  every name.
- **Text chat** for each channel and between two people, with files, pictures and reactions.
- **Reconnects by itself** and returns you to your channel.
- **For those who run a server:** roles with colours and rights of their own, kick and ban,
  channels inside channels, and limits on sound quality, files and voice activation.
- **Installs in one click and keeps itself up to date**, without administrator rights.
- **Can be tried alone.** A helper gives an AI soldier in your own mission a voice.

## Supported versions of ACRE2

| ACRE2 | |
| --- | --- |
| 2.15.0.1066 | Supported, compared with the original plugin |
| 2.14.0.1064 | Supported, compared with the original plugin |
| 2.10 to 2.13 | Should work, but untested. ACRE shows its "mismatched versions" warning |
| 2.9.0.1042 | Supported, compared with the original plugin |

## Before you switch

- **The whole group has to switch together.** People on TeamSpeak and people on CRATE
  cannot hear each other.
- Someone has to run the server. It is one small program; see the
  [server guide](docs/server.md). There is a Docker image for Linux.
- The client needs 64-bit Windows 10 or 11, with Microsoft's WebView2, which nearly all have.
- A client is for one server at a time. It remembers that one; there is no list of servers.

## Security

| | How it works now |
| --- | --- |
| **On the way** | Everything between a client and the server, voices included, is encrypted with TLS 1.3 over QUIC. This cannot be turned off |
| **At the server** | **There is no end-to-end encryption.** The server decrypts voices to pass them on, so whoever runs it could listen in. CRATE's server does not record or store them. The same goes for messages and files, private ones too |
| **What is stored** | On the server, as plain text: the last 1000 messages of each channel, and all files. Private messages only on the two PCs, as plain text, but files sent with them are on the server |
| **Links to pictures** | The server fetches these pictures, so the page they are on does not learn who looks at them. It refuses addresses in its own network |
| **Is it the right server?** | The client remembers the server's certificate from the first connection and refuses any other, as SSH does. The first connection itself is taken on trust |
| **Who gets in** | Whoever has the server's password; channels can have their own. There are no accounts, so a name proves nothing. Without a password the server is open to all |
| **Roles** | They come with a password, or from somebody who may give them, and stay with the PC. Whoever can use that PC has them. Bans go by digests of two ids of the PC, different for each server. A modified client can get around them |
| **Attacks on the server** | Limits on password guesses, connections and messages for each address or person. Attacks that fill the server's line are up to its hosting provider |
| **Speaking as someone else** | The server puts the sender on everything it passes on |
| **Updates** | Only files signed with the author's Ed25519 key are installed, and never older versions |
| **Stored passwords** | As plain text: in the client's settings in the Windows user's profile, and in the server's `server.toml` |

Details are in the [server guide](docs/server.md#security-and-privacy). Please report
problems [privately](SECURITY.md).

## Getting started

1. One person sets up a server: [server guide](docs/server.md).
2. Everyone downloads **[CRATE-Setup.exe](https://github.com/colinwuest/crate/releases/latest/download/CRATE-Setup.exe)** and
   starts it. The rest is in the [player guide](docs/player.md).
3. To check your setup alone, use the [test voice](docs/test-voice.md).

## Documentation

| | |
| --- | --- |
| [Player guide](docs/player.md) | Installing, settings, and what to do if something does not work |
| [Server guide](docs/server.md) | Running a server, channels, bandwidth, security |
| [Test voice](docs/test-voice.md) | Trying positions and radios without other people |
| [How it works](docs/architecture.md) | The parts, the audio path, and differences from the original |
| [Protocol](docs/protocol.md) | What client, server and game say to each other |
| [Development](docs/development.md) | Building, tests, CI, and comparing with the original plugin |
| [Security](SECURITY.md) | Reporting problems |
| [Changes](CHANGELOG.md) | |

## Credits and licence

CRATE exists because of [ACRE2](https://github.com/IDI-Systems/acre2) by
[International Development & Integration Systems](https://github.com/IDI-Systems) and its
contributors. Its messages to the game follow ACRE2's plugin, and its radio and language
effects are derived from ACRE2's source code. ACRE2 is licensed under the GPLv3, and so is
CRATE: see [LICENSE](LICENSE).

The flags are from [flag-icons](https://github.com/lipis/flag-icons), under the
[MIT licence](crates/client/assets/flags-LICENSE.txt).

CRATE is an independent project. It is not affiliated with or endorsed by the ACRE2 team,
Bohemia Interactive or TeamSpeak. Please report problems with CRATE here, not to them.
