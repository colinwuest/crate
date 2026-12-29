# How it works

```mermaid
flowchart LR
    subgraph PC["Each player's PC"]
        Arma["Arma 3 with the<br>unmodified ACRE2 mod"]
        subgraph Client["crate-voice"]
            Engine["Engine<br>(acre-core)"]
            Audio["Microphone, mixing,<br>speakers"]
        end
        Arma <-->|"two named pipes"| Engine
        Engine <--> Audio
    end
    Client <-->|"QUIC over UDP:<br>control and voice"| Server["crate-server"]
    Server <--> Others["Other players"]
```

In the original setup, ACRE2's game extension talks over two named pipes to a plugin
inside TeamSpeak. The plugin decides what everybody hears, and TeamSpeak carries the
voices. CRATE opens the same pipes and gives the same answers, so the mod cannot tell the
difference.

## The parts

| Folder | |
| --- | --- |
| `crates/core` | The engine: everything ACRE2's plugin did, independent of network and sound devices. Takes game messages and voices, gives mixed audio and things to do |
| `crates/proto` | The messages between client and server |
| `crates/server` | `crate-server`: channels, who is where, passing on voices |
| `crates/client` | `crate-voice`: the client with its window, its installer, and the [test voice](test-voice.md) |
| `crates/update` | Finding, checking and downloading new versions |
| `crates/oracle` | A development tool that compares the engine with the original plugin |

The internal names begin with `acre-` because the program had a different name at first.

## The window

It is a page, shown by [Tauri](https://v2.tauri.app) with the WebView2 of Windows. The page is
in `crates/client/ui`, inside the program and as it is: nothing has to be built for it.

- `src/window.rs` decides what there is to see, down to the texts, and what a click does.
- `src/gui.rs` is between the two. The page can ask for three things only: `look`, which answers
  as soon as something has changed, `act`, and the list of `countries`.
- `ui/app.js` draws what it gets, and `ui/draw.js` changes only what is different from before.

The page loads nothing from anywhere else and cannot go anywhere else. Names, reasons and
whatever else comes from other people are only ever put in as text.

## From one microphone to another ear

1. **Capture.** The device's sound is converted to 48 kHz mono.
2. **Removing echo**, if switched on. What the speakers play is taken out of the microphone's
   sound with [sonora](https://github.com/dignifiedquire/sonora), a Rust port of WebRTC's echo
   canceller. It learns the way from speakers to microphone by itself, and delays the voice by
   10 ms.
3. **Cleaning.** Background noise is removed
   ([nnnoiseless](https://github.com/jneem/nnnoiseless), a Rust port of RNNoise). The same
   step estimates whether someone is speaking, for voice activation.
4. **Levelling.** Speech is brought to -18 dB. It adapts only during speech and slowly, so
   a raised voice still sounds raised. This happens before sending, so that ACRE2's
   distances and radio effects work on voices of equal loudness.
5. **Encoding.** [Opus](https://opus-codec.org) in its full-band mode, 96 kbit/s unless the
   server says otherwise, in packets of 10 ms.
6. **Network.** Unreliable QUIC datagrams through the server.
7. **Jitter buffer.** Collects 50 ms before playing, puts packets in order, and conceals
   gaps.
8. **Effects.** Radio distortion, static, loudspeaker sound or the scrambling of foreign
   languages, according to what the game says about that speaker.
9. **Position.** Distance and direction are computed with X3DAudio, the Windows library
   the original uses as well, in 10 ms blocks.
10. **Playback** on the chosen device. Changed or unplugged devices are reopened.

Outside a mission, everyone in a channel simply hears each other.

## Which version of ACRE2 is running

The mod asks for the plugin's version and complains about any but its own, without saying
which it has. Mods since 2.10 follow up at once with questions about the voice server,
which 2.9 does not have. The engine therefore holds its answer back until the next message
arrives, and tells mods that ask no such questions 2.9.0.1042.

2.14 and 2.15 say exactly the same. Arma's log, in `%LOCALAPPDATA%\Arma 3`, names the version
of each extension it loads, so the client looks there when the game connects. Without a log
from the last hour, or with a version CRATE does not know, the answer is 2.15.0.1066.

What differs in sound: since 2.9.1 loudspeakers have less bass, and later versions have an
option to turn radio static off.

## Installing and updating

`CRATE-Setup.exe` is `crate-voice.exe` under another name. If the name contains "setup", the
program copies itself to `%LOCALAPPDATA%\Programs\CRATE`, creates shortcuts and an entry
in Windows' list of apps, and starts the copy.

Each release has an `update.toml` with its version and the size and SHA-256 of its files,
and an Ed25519 signature of that file. The client contains the public key. It checks the
signature, that the version is higher than its own, and then the downloaded file. A changed
file, or an older version offered as new, is refused.

The download waits next to the program as `crate-update-<version>.exe`. Windows does not
allow replacing a running program but does allow renaming it, so the update is: rename the
running one, move the new one into its place, start it, and end.

## Differences from the original

These are deliberate:

- Players' messages are tied to their sender by the server, so nobody can speak or act in
  somebody else's name.
- Sounds uploaded by the mod are kept on disk, so restarting the client in mid-mission
  does not lose radio clicks.
- Someone who joins while others are talking learns about them within moments.
- Channel switching is decided by CRATE's setting, not the game's.
