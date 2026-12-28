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

## Configuration

```toml
name = "Example Group"       # shown to players
listen = "0.0.0.0:9990"      # use "[::]:9990" for IPv6
password = "choose one"
max_users = 128
check_for_updates = true     # look for new versions; see "Updating"
automatic_updates = true     # and install them when nobody is in a mission
voice_kbps = 64              # quality of voices, 24 to 160; see "Bandwidth"
voice_activation = true      # false: everyone has to use push to talk

[[channels]]                 # people arrive in the first channel
name = "Lobby"

[[channels]]                 # missions are matched to a channel with ACRE in its name
name = "ACRE"

[[channels]]
name = "Staff"
password = "another one"     # optional
```

Without a password, anyone who finds the server can join. Changes take effect when the
server is started again.

Clients set themselves to `voice_kbps` and `voice_activation` when they connect; nobody can
choose otherwise in Settings. CRATE 0.1.0 knows neither: it always sends its own quality,
and is only asked in words not to use voice activation. The server cannot tell what opened
a microphone, so a modified client could get around that too.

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

**CRATE 0.1.0 cannot do any of this yet.** Update it once by hand: stop it, replace the
program, and start it again. Keep `server.toml` and the two `.der` files.

Clients and servers of different versions work together.

## Bandwidth

One voice takes about 85 kbit/s: 64 for the sound and the rest for packaging. It goes to
everyone else in the channel, so the server's upload is what counts:

| In the channel | Talking at once | Upload |
| --- | --- | --- |
| 30 | 3 | 7 Mbit/s |
| 60 | 5 | 25 Mbit/s |
| 120 | 8 | 81 Mbit/s |

If that is too much, lower `voice_kbps`. At 32, a voice takes about 50 kbit/s in all and
still sounds good. Above 96 there is little left to gain.

The processor hardly matters. With 120 players on a desktop computer from the last few
years, the server took 5 % of one core while nobody talked, 40 % with 5 talking and all of
one with 20 talking, and used 22 MB of memory. It spreads over several cores. To measure
yours, run [`load`](../crates/dummy/examples/load.rs) on the same computer.

## Security and privacy

- Traffic between each player and the server is encrypted with TLS 1.3 (QUIC). It is
  **not** end-to-end encrypted: whoever runs the server could listen in.
- Clients remember the server's identity at the first connection and refuse a different
  one, as SSH does.
- `server.toml` holds the passwords as plain text. Protect the folder.
- Everyone on the server sees each other's name, channel, chosen flag, ping and packet
  loss. Addresses are shown only in the server's own output.
- **Guessing passwords:** after five wrong ones, an address has to wait, about 20 seconds
  for each further try. Channel passwords allow 20 at first. People behind the same router
  share an address.
- **Flooding:** an address can have ten connections waiting to get in. Whoever is in and
  sends far too much is disconnected, and excess voice is dropped.
- **Pretending to be someone else:** the server says who sent what, so nobody can speak or
  act as another. Invisible characters are removed from names. Names are not accounts,
  though: anyone with the password can call themselves anything that is not taken.
- **Not covered:** someone who has the password can disturb by talking, and there is no way
  to ban them other than changing it. Attacks that fill the server's line have to be
  stopped by its hosting provider.
