<p align="center">
  <img src="crates/client/assets/logo.svg" width="128" alt="The logo: a crate under a parachute that is also radio waves">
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
  <img src="docs/images/in-game.png" width="400" alt="The client during a mission: channels, players with flags and signal bars, and a line saying Arma is connected with ACRE2 2.15.0.1066">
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
- **Reconnects by itself** and returns you to your channel.
- **For those who run a server:** kick and ban, channels inside channels with symbols of
  their own, and limits on sound quality and voice activation.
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
  [server guide](docs/server.md).
- The client needs 64-bit Windows 10 or 11.
- There is no text chat.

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
