# Changes

## 0.1.1

- Clearer voices: Opus now runs in its full-band mode at 64 kbit/s. Servers can choose the
  rate with `voice_kbps`.
- Security: passwords can no longer be guessed quickly, one address cannot block the
  server's door, flooding cuts off only the one who does it, and names cannot contain
  invisible characters. The client ignores voices of people it was not told about, limits
  what missions can store, and loads system libraries only from Windows' folder.

## 0.1.0

First public version.

- Client and server that replace TeamSpeak and its ACRE2 plugin.
- ACRE2 2.9.0.1042 and 2.14.0.1064, recognised automatically.
- Automatic microphone volume, noise suppression, voice activation.
- Country flags and connection quality next to every name.
- Automatic reconnecting and switching to the mission's channel.
- One-click installer, and signed automatic updates.
- Test voice for trying things out alone.
