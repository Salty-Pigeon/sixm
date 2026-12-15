# SixM Voice

A native SixM port of pma-voice's optional-resource model, not a drop-in
FiveM script or a TeamSpeak plugin. No extra client install or voice port.

- On a new server, init installs voice alongside the other default resources.
- On an existing server, upgrade the server executable and copy this folder
  to the server's configured resources directory. Do not overwrite a custom policy.
- In the server console: start voice, stop voice, or restart voice.
- Set autostart = false in resource.toml to leave voice off at boot.
- Players hold N to talk (or the key they choose in Settings), use /voice for settings and
  /voicerange whisper, /voicerange normal, or /voicerange shout.
- The default ranges are 8, 30 and 60 metres. Edit the [voice] table and
  restart the resource to configure them. Each new session starts in normal mode.

## Global voice and channels

Set `default = "global"` in the [voice] table for voice without distance:
everyone in a zone hears everyone (the "talking" list on the right of the
screen shows who). /voicerange then says it doesn't apply.

A gamemode can put players on channels with a server event (players' games
can't send it):

    emit("voice:route", id, {talk = 1, hears = {1}})     -- talk on 1, hear 1
    emit("voice:route", id, {talk = 2, hears = {1, 2}})  -- e.g. the dead
    emit("voice:route", id, {talk = 1, near = {1}})      -- 1 only nearby
    emit("voice:route", id, {talk = 1, hears = {1, 5}, team = 5})
                                    -- the team talk key (U) says to 5
    emit("voice:route", id, {hears = {1}})               -- listen only
    emit("voice:route", id, nil)                         -- the default again

A channel reaches everyone in the talker's zone who hears it: at any
distance (`hears`), or within the talker's /voicerange (`near`); at most 16
channels heard each. Players hold N to talk and U (Settings can change both)
to talk on their team channel; without one, U says nothing. When voice starts or restarts,
every route is dropped and `voice:ready` is emitted: send them again then.

Players mute someone with the microphone next to their name in the player list
(needs the `roster` resource), or with `voice mute <id>` in F9. It is theirs
alone: the one muted is not told, and it ends with the session.

The server owns range, same-zone routing, rate limits, and switching the
relay on and off. SixM's native backend owns capture, playback, and player
preferences; Luau has no raw audio access and no way to re-enable a muted
microphone. Nothing records audio. Clients older than 129 that already
support SixM voice keep normal push-to-talk on upgraded servers. Build 129+
does not open audio on a server that does not advertise this resource.

This first port implements proximity modes; it does not yet implement
pma-voice's radio channels, calls, or FiveM scripting API. Build 130 uses wideband Opus in the same bounded datagram as the legacy
fallback. Only clients that advertise the decoder receive the enhancement;
older players can still use the previous 8 kHz audio.

Reference: https://github.com/AvarianKnight/pma-voice
