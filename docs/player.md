# Player guide

## Installing

1. Close TeamSpeak, or disable the ACRE2 plugin in it. Only one program can hold the
   connection to Arma.
2. Download **[CRATE-Setup.exe](https://github.com/colinwuest/crate/releases/latest/download/CRATE-Setup.exe)** and start it.
   It asks nothing, needs no administrator rights, and opens CRATE when it is done.

   <img src="images/setup.png" width="200" alt="A small window with the CRATE logo that says Installing">

   Windows may say "Windows protected your PC", because CRATE has no paid certificate.
   Choose *More info*, then *Run anyway*. PCs with Smart App Control turned on refuse
   programs without a certificate altogether.
3. Enter a name, the server's address and its password, and press **Connect**.

   <img src="images/connect.png" width="360" alt="Fields for name, server and password, with a Connect button">

4. Open **Settings**. Pick your microphone, speakers and a push-to-talk key, or choose
   voice activation.
5. Add `-skipAcrePluginCopy` to Arma's launch parameters. Otherwise the mod tries to copy
   its plugin into TeamSpeak at every start, and complains if TeamSpeak is not installed.
6. Start Arma with ACRE2 as usual and join a **multiplayer** mission. The gamepad next to
   the microphone button then turns green; point at it to see the version of ACRE2.

The push-to-talk key in CRATE is for direct speech. Radio keys stay where they are, in
Arma's controls.

## Updates and removal

CRATE asks GitHub for a new version when it starts and every four hours, and downloads it
in the background. "CRATE ... is ready" then appears at the top. Press **Restart now**, or
do nothing: it is installed the next time you start CRATE. It never restarts by itself,
and not at all while Arma is connected. Only versions signed by CRATE's author are
accepted.

To stop this, turn off *Install updates automatically* in Settings. CRATE then does not contact
GitHub at all.

To remove CRATE, use *Installed apps* in Windows' settings. Your own settings are kept in
`%APPDATA%\crate-voice`; delete that folder too if you do not want them.

## The window

<img src="images/in-game.png" width="400" alt="The main window during a mission">

- At the top: time connected, ping, and packet loss of what you send and hear. Point at it
  for details. The button next to it disconnects. The server's name is in the window's title.
- **Channels:** double-click one to join it, or press the arrow that appears when the pointer is on it.
  The number is how many people are there. Lines lead to the channels inside another.
- **People:** the line turns green while someone talks. Right-click a name to change how
  loud that person is for you.
- **Chat:** the speech bubble at the bottom opens it, with a number if there is something new. The
  window gets wider for it, and smaller again when you hide it with the same button or the arrows
  at its top right. If you drag the window to another width, that is how wide it gets the next
  time. The first tab is the channel you are in. To write to one person, double-click the name, or right-click it and choose
  *Message*. Enter sends, Shift+Enter starts a new line.
  Some servers have no chat.
  - **Point at a message** to react to it, or, if it is yours, to edit or delete it. The up arrow
    edits your last one. Clicking a reaction adds or takes back yours; pointing at it shows
    whose they are.
  - **Files:** click the paper clip, drop them on the window, or paste a picture. They go with the
    next message. What you save goes to *Downloads*.
  - **Pictures** are shown, those behind links too. Click one to see it larger.
- **Icons:** a gamepad for people in the game, a crossed-out microphone or speaker for those
  who muted themselves, a yellow speaker for those you silenced, a shield for those who can kick or ban. Point at
  any icon to see what it means.
- **At the bottom:** your flag and name. While you talk the flag has a green ring, and below the
  name it says whether you do so directly, on a radio or on the intercom. The gamepad is green
  while Arma is connected.
- **Colours of names:** the role that person has on this server. Point at the name to see it.
- **Flag:** the country set in that person's Windows. It is not worked out from the
  internet address. Choose another, or none, in Settings.
- **Signal bars:** that person's own packet loss over the last half minute, or up to five
  minutes for people who say little. Point at them for the numbers.
- **Ping:** next to the bars, how long that person's voice takes to the server and back.

  | Bars | Lost of what they hear (in) | Lost of what they send (out) |
  | --- | --- | --- |
  | Green | below 1% | and below 0.1% |
  | Yellow | below 5% | and below 0.5% |
  | Red | 5% or more | or 0.5% or more |

<img src="images/chat.png" width="780" alt="A wide window with the channels on the left and the chat on the right">

The window is light or dark as chosen in Windows' settings, under *Personalisation*,
*Colours*.

## Settings

<img src="images/settings.png" width="400" alt="The settings, in front of the channels">

They open in front of everything else. *Close settings*, Esc or a click beside them closes them.
They are in tabs: *Audio*, *Talking*, *General*, and *Role* if the server has any.

| Setting | |
| --- | --- |
| Microphone, Speakers | "Windows default" follows Windows when you change devices |
| Voice volume | How loud everything is for you |
| Automatic volume | Brings your voice to the same loudness as everyone else's before it is sent. It takes about a second of speech to settle. Without it you get a slider, *Mic volume* |
| Remove background noise | Such as fans and keyboards |
| Remove echo | For speakers instead of a headset: others no longer hear themselves through your microphone. It removes what CRATE plays, not the game's own sound. Leave it off with a headset, as it delays your voice by 10 ms |
| Talking | Push to talk, or voice activation with adjustable sensitivity. Some servers allow only push to talk |
| Mute mic key, Mute sound key | Work while Arma is in front. Letters and digits do nothing while you write in CRATE |
| Flag | What others see next to your name |
| Install updates automatically | Look for new versions and install them, see above |
| Move to the ACRE channel when Arma connects | And back when it ends |

ACRE2's own options in Arma for global and premix volume apply too. Its option for
switching channels has no effect; the setting here decides.

*Role* shows the one you have on this server, and has a field for the password of another. What it
lets you do is up to whoever runs the server; the [server guide](server.md#roles) has the
details. The server remembers your role by your PC. CRATE does not save this password.

<img src="images/ban.png" width="400" alt="A dialogue asking whether to ban somebody, with a field for the reason">

Settings are kept in `%APPDATA%\crate-voice\config.toml`. **The server password is stored
there as plain text.**

## If something does not work

**The gamepad at the bottom stays grey ("Waiting for Arma 3").**
ACRE2 only contacts a voice program in multiplayer. In singleplayer and in the editor's
normal preview there is no connection, and there are no radio clicks. To test alone, use
*Play in Multiplayer* in the editor.

**"Another program already holds the connection to Arma."**
TeamSpeak with the ACRE2 plugin is running. Close it.

**The push-to-talk key does nothing while Arma is in front.**
Arma is probably running as administrator. Run CRATE as administrator too.

**ACRE shows "Mismatched TeamSpeak plugin or mod versions".**
Either your mod differs from the game server's, which was always a problem, or you use a
version of ACRE2 that CRATE does not [support](../README.md#supported-versions-of-acre2).

**I hear people in the lobby but not in the mission.**
They must be in the same channel, have their Arma 3 connected (a gamepad is shown next to their name),
and be within earshot or on your radio channel.

**"Your CRATE is too old for this server", or the other way round.**
Restart CRATE, which installs the new version if there is one. If it is the server that is too
old, tell whoever runs it.

**"You are banned from this server."**
Only those who can ban people there can lift that.

**"This server's identity is not the one remembered from before."**
Ask whoever runs the server whether it was reinstalled. If so, press *Trust the new
identity*. If not, somebody may be impersonating it.

## What a server learns about you

Your name, channel, flag, ping and packet loss, which everyone there sees; your internet
address; and two digests that identify your PC, so that people can be banned, and keep their role and
their messages. The digests are different for each server and do not reveal anything about the PC.

The server keeps what you write in channels, and all files you send. Whoever runs it could read
these, and also listen in and read private messages, although CRATE's server does not store those.

**Your PC keeps your private messages**, as plain text in `%APPDATA%\crate-voice\messages`. To
delete a conversation there, choose *Delete…* at any of its messages. The other person keeps
theirs. Deleting a single message of yours deletes it on both sides, if the other person is there.
