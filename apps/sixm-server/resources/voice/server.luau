-- Server-owned voice policy; distances and the default live in the manifest.
--
-- By proximity (the default), players hear those near them, and choose how
-- far they carry with /voicerange. With `default = "global"` in [voice],
-- everyone in a zone hears everyone at any distance.
--
-- Another resource (a gamemode) may put players on channels instead:
--   emit("voice:route", id, {talk = 1, hears = {1}})   talk on 1, hear 1
--   emit("voice:route", id, {talk = 1, near = {1}})    hear 1 only nearby
--   emit("voice:route", id, {talk = 1, hears = {1, 5}, team = 5})
--                                  the team talk key (U) says to channel 5
--   emit("voice:route", id, {hears = {1, 2}})          listen only
--   emit("voice:route", id, nil)                       back to the default
-- A channel reaches everyone in the talker's zone who hears it: at any
-- distance (`hears`), or within the talker's /voicerange (`near`). When this
-- resource (re)starts every route is dropped and `voice:ready` is emitted,
-- so a gamemode can send its routes again.
--
-- Or join them to a channel, on top of whatever else they hear, with
-- emit("voice:join", id, channel) and take them off with
-- emit("voice:leave", id, channel): members hear each other's talk key at
-- any distance. `on` hears only the server's own scripts, never a player's
-- client.
-- client. A third word says how they are on it: "talk" (the default),
-- "radio" or "listen".
on("voice:join", function(id, channel, how) voice.join(id, channel, how) end)
on("voice:leave", function(id, channel) voice.leave(id, channel) end)
local modes = {whisper = 0, normal = 1, shout = 2}
local labels = {[0] = "whisper", [1] = "normal", [2] = "shout"}
-- The mode each player chose this session; a new session starts in normal.
local chosen: {[number]: number} = {}
-- When each player last asked for their range, for the range map.
local asked: {[number]: number} = {}
local MOST_CHANNELS = 16
-- Players on a route: whether anyone hears them by distance.
local by_distance: { [number]: boolean } = {}

register_command("voicerange", function(src, args)
    if src == 0 then return end
    local label = string.lower(args[1] or "")
    local mode = modes[label]
    if mode == nil then
        notice(src, "Usage: /voicerange whisper | normal | shout")
        return
    end
    local near = by_distance[src]
    if near == false or (near == nil and voice.on_channels(src)) then
        notice(src, "Voice here isn't by distance: whoever can hear you hears you anywhere. Hold your talk key to speak.")
        return
    end
    local metres = voice.set_mode(src, mode)
    if metres ~= nil then
        chosen[src] = mode
        net.emit(src, "voice:range", label, metres)
        notice(src, string.format("Voice range: %s (%g m). Hold your talk key to speak.", label, metres))
    end
end, {help = "voice distance, where voice is by distance: /voicerange whisper | normal | shout", usage = "/voicerange <whisper | normal | shout>",
    details = {"whisper, normal, shout: how far your voice carries"}, complete = {{"whisper", "normal", "shout"}}})

-- The range map asks for its circle: the player's own mode again, which
-- changes nothing, answers with its distance. At most once a second.
net.on("voice:ask", function(src)
    if asked[src] ~= nil and now() - asked[src] < 1 then return end
    asked[src] = now()
    local mode = chosen[src] or modes.normal
    local metres = voice.set_mode(src, mode)
    if metres ~= nil then net.emit(src, "voice:range", labels[mode], metres) end
end)

local function channel(c: any): number?
    if type(c) == "number" and c >= 0 and c < 2 ^ 31 and c % 1 == 0 then
        return c
    end
    return nil
end

on("voice:route", function(id: any, route: any)
    if type(id) ~= "number" or not player(id) then
        return
    end
    if route == nil then
        by_distance[id] = nil
        voice.set_route(id, nil, nil)
        return
    end
    if type(route) ~= "table" or (route.hears ~= nil and type(route.hears) ~= "table") or (route.near ~= nil and type(route.near) ~= "table") then
        return
    end
    local talk, team = nil, nil
    if route.talk ~= nil then
        talk = channel(route.talk)
        if talk == nil then
            return
        end
    end
    if route.team ~= nil then
        team = channel(route.team)
        if team == nil then
            return
        end
    end
    local lists = { {}, {} }
    local count = 0
    for i, from in { route.hears or {}, route.near or {} } do
        for _, c in from do
            local ok = channel(c)
            count += 1
            if ok == nil or count > MOST_CHANNELS then
                return
            end
            table.insert(lists[i], ok)
        end
    end
    if voice.set_route(id, talk, lists[1], lists[2], team) then
        by_distance[id] = talk ~= nil and table.find(lists[2], talk) ~= nil
    end
end)

on("player_left", function(p)
    chosen[p.id], asked[p.id], by_distance[p.id] = nil, nil, nil
end)

on("resource_started", function()
    emit("voice:ready")
end)
