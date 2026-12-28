# Test voice

The test voice gives an AI soldier in your own mission a voice, so that you can try
direction, distance, walls and radios without other people.

1. Connect CRATE to your server. Host a mission with *Play in Multiplayer* in the editor.
   Carry a radio if you want to test radios.
2. Start **CRATE test voice** from the Start menu. It joins the same server as "Test voice" and puts a script on
   the clipboard, replacing what was there.
3. In Arma press Esc, paste the script into the debug console and press **LOCAL EXEC**. A
   soldier appears in front of you with a copy of your current radio.
4. Use the "Soldier:" entries in the scroll-wheel menu:

   | Entry | |
   | --- | --- |
   | talk | A Windows voice speaks in a loop |
   | repeat what I say | He plays back your own voice once you stop talking |
   | talk on the radio, repeat ... on the radio | The same, over the radio |
   | copy my radio again | After you change your radio or its channel |
   | go 300 m further away | To hear the signal get worse |
   | come back, be quiet | |

5. Close the helper's window to end.

Things to know:

- Each menu choice reaches the helper through the clipboard. It only reads lines that
  begin with `crate-test:`.
- **Do not use it during a real session.** Everyone in the channel hears the soldier.
- It cannot follow you into a channel with a password.
- Without an installed Windows voice only the "repeat" entries work.
