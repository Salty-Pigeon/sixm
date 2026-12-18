-- This resource can open the settings, but cannot read the mic or override
-- the player's persistent preferences. Recorder and push-to-talk are native.
on("resource_started", function()
    if voice ~= nil and voice.wideband ~= nil then voice.wideband() end
end)
register_command("voice", function()
    if voice ~= nil and voice.settings ~= nil then voice.settings() end
end, {help = "open FasterMP voice settings; your talk key is N unless you change it", usage = "/voice",
    details = {"no values: opens the voice settings; /voicerange sets how far you carry"}})

local range: {label: string, metres: number}? = nil
local next_ask = 0
local function supported(): boolean
    return type(SendNUIMessage) == "function" and type(IsNuiReady) == "function"
end

local function talking(id: number?): boolean
    return type(voice) == "table" and type(voice.talking) == "function" and voice.talking(id) == true
end

local function key_hint(): string?
    if type(input.action_key) ~= "function" then return nil end
    local k = input.action_key("voicemap")
    if type(k) ~= "string" or k == "" then return nil end
    return k
end

local distance, dead_chat = true, false
local preview, next_poll, expires = 0, 0, 0
local audience, team, sent = nil, false, nil

net.on("voice:listeners", function(names, is_team)
    if not talking(nil) or type(names) ~= "table" then return end
    audience, team, expires = names, is_team == true, now() + 0.8
end)

local function hud_tick(t)
    if not supported() or not IsNuiReady() then
        sent = nil
        return
    end
    if not me() or (type(IsTitleOverlayOpen) == "function" and IsTitleOverlayOpen()) then
        if sent then SendNUIMessage({type = "voice-hud-hide"}) end
        sent, audience, team = nil, nil, false
        return
    end
    if not dead_chat and type(input.action_pressed) == "function" and input.action_pressed("voicemap") then
        net.emit("voice:cycle")
        preview = t + 2
    end
    if not range and t >= next_ask then
        next_ask = t + 5
        net.emit("voice:ask")
    end
    if not range then
        if sent then SendNUIMessage({type = "voice-hud-hide"}) end
        sent = nil
        return
    end
    local live = talking(nil)
    if not live or t > expires then audience, team = nil, false end
    if live and t >= next_poll then
        next_poll = t + 0.25
        net.emit("voice:audience")
    end
    local key = if dead_chat then "" else key_hint() or ""
    local preset = t < preview
    local stamp = table.concat({range.label, tostring(range.metres), tostring(distance), tostring(dead_chat), key,
        tostring(live), tostring(team), tostring(preset), if audience then table.concat(audience, "\0") else "-"}, "\1")
    if sent == stamp then return end
    if SendNUIMessage({type = "voice-hud", key = key, mode = range.label, metres = range.metres,
        deadChat = dead_chat, distance = distance, live = live, team = team, preset = preset, names = audience}) then
        sent = stamp
    end
end

net.on("voice:range", function(label, metres, near, dead)
    if type(label) ~= "string" or type(metres) ~= "number" then return end
    if dead_chat ~= (dead == true) then
        dead_chat = dead == true
        preview, next_poll, audience, team = 0, 0, nil, false
    end
    distance = near ~= false
    range = {label = label, metres = metres}
end)

on("tick", function()
    hud_tick(now())
end)
