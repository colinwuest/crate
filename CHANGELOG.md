# Changes

## Unreleased

- **Text chat.** Each channel has one, and *Message* in the menu of a name writes to that person
  alone. A button next to the ones for muting opens it; in a wide window it is
  beside the channels, until you hide it with the arrows above it.
  - Reactions: point at a message and click the smiley, or click a reaction to join in.
  - Edit and delete what you wrote. Others see *(edited)*, or that a message was deleted.
  - Files: with the paper clip, by dropping them on the window, or from the clipboard. Up to
    100 MB each, unless the server says otherwise. Voices go first on your line.
  - Pictures are shown, those behind links too.
  - The server keeps the last 1000 messages of each channel. Private ones are kept only on the
    two PCs.
  - `chat = false` in `server.toml` turns it off, `files = false` only the files. Clients and
    servers from before still work with new ones, without the chat.
- **Roles.** Whoever runs a server can [set up](https://github.com/colinwuest/crate/blob/main/docs/server.md#roles)
  roles with a colour, and choose for each: voice activation, size of files, pictures, reactions,
  kicking, banning, deleting messages of others, and giving roles.
  - People keep their role when they come back. **That now goes for administrators, too.**
  - The tab *Admin* in Settings is now called *Role*.
- Your own name and flag at the bottom of the window, with the buttons. The flag has a green ring
  while you talk.
- A gamepad next to the microphone button is green while Arma is connected. Point at it for
  ACRE2's version.
- Lines show which channels are inside which.
- Settings open in front of the rest, and are in tabs.
- Letters chosen as keys for talking or muting do nothing while you write in CRATE.
- The window opens where it was, as large as it was. Starting CRATE a second time brings back
  the one that is running.
- A new window, made with [Tauri](https://v2.tauri.app). Everything is where it was, in a calmer look.
  - Lists of flags show the flags.
  - Choosing a key with the keyboard no longer takes the Enter that opened the choice.
  - It needs Microsoft's WebView2, which is part of Windows 11 and comes to Windows 10 with its
    updates. Should it be missing, CRATE says so and offers the page to download it from.

## 0.2.2

- Voices arrive 10 ms sooner: they travel in packets of 10 ms instead of 20. Older
  versions still work with this one, but their listeners can hear short gaps on a bad line.
- Voices have 96 kbit/s instead of 64, unless `server.toml` says otherwise. **Servers set up
  before this version have `voice_kbps = 64` in that file**; change it there.
- Both take more upload: a voice is now about 140 kbit/s in all, or 105 if it stays at 64. It
  was 85. See [bandwidth](https://github.com/colinwuest/crate/blob/main/docs/server.md#bandwidth).
- A [Docker image](https://github.com/colinwuest/crate/blob/main/docs/server.md#with-docker) of the server for Linux.
- The README tells [how CRATE is secured](https://github.com/colinwuest/crate#security), and what it does not protect.
- Settings, *Remove echo*: for those who use speakers instead of a headset. It is off at first,
  as it delays the voice by 10 ms.

## 0.2.1

- ACRE2 2.15.0.1066. Messages and sound are the same as with 2.14, which still works: CRATE
  finds out from Arma's log which of the two is installed.

## 0.2.0

**Clients and servers have to be updated together.** 0.2 does not work with 0.1, and says so.
Both update themselves: clients when they are next started, servers when nobody is in a
mission, or at once with `crate-server --update` and a restart.

- Administrators: with an `admin_password` in `server.toml`, whoever enters it in Settings can
  kick and ban people by right-clicking their names, with a reason if they like. Bans apply to
  the PC, not the name, and can be lifted in Settings. The
  [server guide](docs/server.md#administrators) tells how a PC is recognised, and what the
  server learns.
- Channels can be inside others, with `inside = "Training"`.
- Channels can have symbols, with `symbol = "🚁"`.
- Security, after a round of attacks and fuzzing: many silent connections can no longer keep
  others from getting in, one address can take only half the seats, and long names no longer
  fill the server's output.
- After changing the microphone, some people could stay inaudible to others for minutes.
- The menu of a name no longer passes to somebody else when the list moves while it is open.
- While reconnecting, the Cancel button stays where it is.

## 0.1.3

- A new logo: a crate under a parachute that is also radio waves.
- After a mission, everybody hears everybody again while choosing slots for the next one, and
  is back in the channel they came from. Until now that only happened when Arma was closed.
- If nobody answers at an address, it says so.

## 0.1.2

- The server's name is now in the window's title, and the connection details are at the very
  top, next to the button to disconnect.

## 0.1.1

- A new look, light or dark as in Windows' settings: channels as cards, everybody's state in
  one column, settings in groups. Everybody's ping is next to their name. An arrow to join appears on
  channels under the pointer (double-clicking still works), and Enter connects.
- Icons instead of words for who is in the game or muted, and for the buttons. Pointing at
  one tells what it means.
- Clearer voices: Opus now runs in its full-band mode at 64 kbit/s. Servers can choose the
  rate with `voice_kbps`.
- Servers can allow only push to talk, with `voice_activation = false`.
- Servers update themselves when nobody is in a mission. `automatic_updates = false` turns
  that off, and `crate-server --update` does it by hand. **Servers running 0.1.0 have to be
  replaced by hand once.**
- Security: passwords can no longer be guessed quickly, one address cannot block the
  server's door, flooding cuts off only the one who does it, and names cannot contain
  invisible characters. The client ignores voices of people it was not told about, limits
  what missions can store, and loads system libraries only from Windows' folder.
- Made for 120 players: the server needs up to seven times less processor time, everybody
  gets back in at once after a restart, and voices no longer get delayed or dropped for
  people with a bad connection when many talk.
- Installing again after an interrupted attempt creates the shortcut on the desktop, too.
- The server says goodbye to everyone when a service manager stops it, too.
- For developers: tests now run 96 % of the code, up from 66 %.

## 0.1.0

First public version.

- Client and server that replace TeamSpeak and its ACRE2 plugin.
- ACRE2 2.9.0.1042 and 2.14.0.1064, recognised automatically.
- Automatic microphone volume, noise suppression, voice activation.
- Country flags and connection quality next to every name.
- Automatic reconnecting and switching to the mission's channel.
- One-click installer, and signed automatic updates.
- Test voice for trying things out alone.
