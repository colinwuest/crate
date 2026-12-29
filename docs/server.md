# Server guide

The server passes voices and messages between players. It does not process audio, so any
machine will do. It does not have to be the machine the Arma server runs on.

## Setting up

1. Download the server for [Windows](https://github.com/colinwuest/crate/releases/latest/download/crate-server-windows.zip)
   or [Linux](https://github.com/colinwuest/crate/releases/latest/download/crate-server-linux.tar.gz) (64-bit, Ubuntu 22.04 or
   of similar age). Unpack it into a folder of its own and start it once. It writes three
   files:

   | File | |
   | --- | --- |
   | `server.toml` | The configuration |
   | `server-cert.der`, `server-key.der` | The server's identity. **Back these up and keep the key secret.** If they are lost, every player gets a warning about a changed identity |

2. Stop it with Ctrl+C, edit `server.toml`, and start it again.
3. Let **UDP port 9990** through the firewall. Behind a router, forward that port.

By default the files are in the current folder. Another can be given:

    crate-server /srv/crate

### With Docker

There is an [image for 64-bit Linux](https://hub.docker.com/r/cwuest/crate-server) on x86.
It keeps the files above in `/data`, and does not run as root but as user 65532, who needs to
own that folder:

    sudo install -d -o 65532 -g 65532 /srv/crate
    docker run -d --name crate --restart unless-stopped -p 9990:9990/udp -v /srv/crate:/data cwuest/crate-server

Then edit `/srv/crate/server.toml` and run `docker restart crate`. The server's output is in
`docker logs crate`. It [updates itself](#updating) inside the container. A container made
anew has the version of its image at first, so get the latest one before:
`docker pull cwuest/crate-server`.

With Docker Desktop or rootless Docker, everybody may seem to come from one address, and would
share the limits [below](#security-and-privacy). `docker logs` shows the addresses.

## Configuration

```toml
name = "Example Group"       # shown to players
listen = "0.0.0.0:9990"      # use "[::]:9990" for IPv6
password = "choose one"
admin_password = ""          # for kicking and banning; see "Administrators"
max_users = 128
check_for_updates = true     # look for new versions; see "Updating"
automatic_updates = true     # and install them when nobody is in a mission
voice_kbps = 96              # quality of voices, 24 to 160; see "Bandwidth"
voice_activation = true      # false: everyone has to use push to talk
chat = true                  # false: nobody can write messages

[[channels]]                 # people arrive in the first channel
name = "Lobby"
symbol = "🏠"                 # optional; one character, shown before the name

[[channels]]                 # missions are matched to a channel with ACRE in its name
name = "ACRE"

[[channels]]
name = "Training"

[[channels]]
name = "Pilots"
inside = "Training"          # optional; a channel further up in this list

[[channels]]
name = "Staff"
password = "another one"     # optional
```

Without a password, anyone who finds the server can join. Changes take effect when the
server is started again.

Clients set themselves to `voice_kbps` and `voice_activation` when they connect; nobody can
choose otherwise in Settings. The server cannot tell what opened a microphone, so a
modified client could get around the latter.

### Channels

Channels can be inside others, as deep as you like. This only arranges the list: people
hear those in the same channel, not those in the channels around or inside it.

Most emoji work as symbols, as do letters and signs such as ★ or ✚.
Flags do not, as they consist of two characters.

## Administrators

Whoever enters the `admin_password` in CRATE's Settings, under *Admin*, is an
administrator until they disconnect. A shield next to the name shows it to everyone. Use a
different password from the one for joining, and keep it to a few people: administrators can
also kick and ban each other. Without an `admin_password` there are none.

Administrators right-click a name to

- **kick** someone, who can come back at once, or
- **ban** them, which disconnects them and refuses their PC from then on, whatever name they
  use. Someone who has just left can still be banned from a dialogue that is already open.

Both can have a reason, which the person gets to read. Settings lists the bans, with a button
to lift each.

Bans are kept in `bans.toml`, next to `server.toml`. Stop the server before you edit it.

### How a banned PC is recognised

The client identifies the PC by two things: the id in its mainboard, and the id Windows got
when it was installed. One of them is enough, so neither a new installation nor a new
mainboard alone gets around a ban. The server receives only digests of them, which are
different for each server. They do not tell it what is in the PC, and two servers cannot find
out whether they know the same person.

This stops people who install CRATE again or change their name. It does not stop someone who
modifies the client to send other ids. If that happens, change the server's password. Rarely,
PCs share an id because they were set up as copies of each other.

## Which channel a mission uses

This works as in ACRE2's plugin. A channel qualifies if its name contains `ACRE`, or is
exactly the channel name set in the mission. Among those, the closest match to the
mission's channel name wins, or to the game server's name if the mission sets none. To
keep the behaviour of an existing TeamSpeak server, copy its channel names.

With one channel called `ACRE`, everything goes there.

## Updating

The server keeps itself up to date. It looks for a new version when it starts and every
four hours, downloads it, and tries out whether it runs and understands `server.toml`. It
then waits until, for five minutes, **nobody was in a channel with ACRE in its name and
nobody was connected to Arma**, replaces its own program and starts again. People in other
channels are told, and their clients reconnect by themselves. Only versions signed by
CRATE's author are installed, and never older ones.

People who stay in the ACRE channel after a mission hold the update up. To update at a
moment of your choice:

    crate-server --update

This installs the latest version at once, but the server has to be restarted to use it.

- With `automatic_updates = false` the server only says that there is a new version.
- With `check_for_updates = false` it does not contact GitHub at all.
- The server needs permission to write to the folder its program is in. If it cannot
  update, it says why in its output, and goes on.
- Its process stays the same, so systemd and other service managers notice nothing. On
  Windows this is because the first program stays and starts the new one, so after an
  update there are two called `crate-server`. A file ending in `.old` may remain until the
  next start.
- Ready-made servers exist for 64-bit Windows and Linux on x86. Elsewhere, build the new
  version yourself.

**From 0.1 to 0.2, clients and servers have to change together.** Neither works with the
other's older version, and says so. Clients update when they are next started, and the server
when nobody is in a mission; `crate-server --update` and a restart avoid the wait. 0.1.0
cannot update itself: stop it, replace the program, and start it again. Keep `server.toml` and
the two `.der` files.

## Bandwidth

One voice takes about 140 kbit/s: 96 for the sound and the rest for packaging. It goes to
everyone else in the channel, so the server's upload is what counts:

| In the channel | Talking at once | Upload |
| --- | --- | --- |
| 30 | 3 | 12 Mbit/s |
| 60 | 5 | 41 Mbit/s |
| 120 | 8 | 135 Mbit/s |

If that is too much, lower `voice_kbps`. At 64, a voice takes about 105 kbit/s in all, and at
32 about 70, which still sounds good. Above 96 there is little left to gain.

The processor hardly matters. With 120 players on a desktop computer from the last few
years, the server took 2 % of one core while nobody talked, 80 % with 5 talking and two and
a half cores with 20 talking, and used 22 MB of memory. It spreads over several cores. To measure
yours, run [`load`](../crates/dummy/examples/load.rs) on the same computer.

## Security and privacy

- Traffic between each player and the server is encrypted with TLS 1.3 (QUIC). It is
  **not** end-to-end encrypted: whoever runs the server could listen in and read messages,
  private ones too.
- Clients remember the server's identity at the first connection and refuse a different
  one, as SSH does.
- `server.toml` holds the passwords as plain text. Protect the folder.
- `bans.toml` holds the names of banned people, the reasons, and the digests of their PCs.
  Of everyone else the server keeps nothing.
- The last 50 messages of each channel stay in memory until the server is restarted, and whoever
  enters the channel gets to read them. Those of people who are kicked or banned are
  removed. Private messages are only passed on. None of them are written to a file or
  to the server's output.
- Everyone on the server sees each other's name, channel, chosen flag, ping and packet
  loss. Addresses are shown only in the server's own output.
- **Guessing passwords:** after five wrong ones, an address has to wait, about 20 seconds
  for each further try. The administrator password has its own five; channel passwords allow
  20 at first. People behind the same router
  share an address.
- **Flooding:** an address can have ten connections waiting to get in, and half of the
  `max_users` seats (if everybody comes through one address, such as a relay, double
  `max_users`). With a crowd at the door, those who have waited longest have to leave. Whoever is in and
  sends far too much is disconnected, and excess voice is dropped. A person can write eight
  messages at once, then one every two seconds, and
  react ten times at once, then once a second.
- **Pretending to be someone else:** the server says who sent what, so nobody can speak or
  act as another. Invisible characters are removed from names. Names are not accounts,
  though: anyone with the password can call themselves anything that is not taken.
- **Not covered:** a ban can be evaded with a modified client, as described above. Attacks that fill the server's line have to be
  stopped by its hosting provider.
