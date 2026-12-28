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
check_for_updates = true     # only says so; see below

[[channels]]                 # people arrive in the first channel
name = "Lobby"

[[channels]]                 # missions are matched to a channel with ACRE in its name
name = "ACRE"

[[channels]]
name = "Staff"
password = "another one"     # optional
```

Without a password, anyone who finds the server can join.

## Which channel a mission uses

This works as in ACRE2's plugin. A channel qualifies if its name contains `ACRE`, or is
exactly the channel name set in the mission. Among those, the closest match to the
mission's channel name wins, or to the game server's name if the mission sets none. To
keep the behaviour of an existing TeamSpeak server, copy its channel names.

With one channel called `ACRE`, everything goes there.

## Updating

The server looks for a new version once a day and says so in its output. It does not
install anything, because restarting it cuts everyone off for a moment. To update, stop it,
replace the program, and start it again. Clients reconnect by themselves. Keep
`server.toml` and the two `.der` files.

Clients and servers of different versions work together, so there is no hurry.

## Bandwidth

One voice is about 40 kbit/s, and it goes to everyone else in the channel. For 60 people
with 5 talking at once, expect about 12 Mbit/s of upload.

## Security and privacy

- Traffic between each player and the server is encrypted with TLS 1.3 (QUIC). It is
  **not** end-to-end encrypted: whoever runs the server could listen in.
- Clients remember the server's identity at the first connection and refuse a different
  one, as SSH does.
- `server.toml` holds the passwords as plain text. Protect the folder.
- Everyone on the server sees each other's name, channel, chosen flag, ping and packet
  loss. Addresses are shown only in the server's own output.
- Mission messages are relayed only if they are ACRE2's own kind and about their sender,
  and senders that flood the server are cut off.
