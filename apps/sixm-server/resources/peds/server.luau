-- What the F3 menu shows besides cars, characters and pages; NOT gameplay
-- authority. looks and cars: "Find by name" and pins in those two lists.
-- Values: "all", "admin"; missing or anything else means hidden.
local visibility = {
    characters = "all", looks = "all",
    players = "all",
    cars = "all",
    settings = "all", controls = "all", scale = "all",
}

-- Another resource may set a row's role, such as a gamemode that sells
-- characters: emit("peds:visibility", "characters", "admin"). It hears
-- "peds:started" to say it again if it started first.
on("peds:visibility", function(key, role)
    if type(key) ~= "string" or visibility[key] == nil then return end
    if role ~= "all" and role ~= "admin" and role ~= "hidden" then return end
    visibility[key] = role
end)
emit("peds:started")

local last = {}
net.on("peds:open", function(src, ticket, ...)
    if not src or src <= 0 or not player(src) then return end
    if type(ticket) ~= "string" or not ticket:match("^%d+$") or #ticket > 9 or select("#", ...) ~= 0 then return end
    local stamp = now()
    if last[src] and stamp - last[src] < 0.5 then return end
    last[src] = stamp
    local admin = is_admin(src)
    local allow = {admin = admin == true}
    for key, role in visibility do
        if role == "all" or (role == "admin" and admin) then allow[key] = true end
    end
    -- Characters is stock, so the answer names it only to take it away.
    if not allow.characters then allow.no_characters = true end
    allow.characters = nil
    net.emit(src, "peds:pages", ticket, allow)
end)
on("player_left", function(p) last[p.id] = nil end)
