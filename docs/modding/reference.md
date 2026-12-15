# Resource script reference

Writing a new script? Start with the [eight recipes](recipes.md). For an existing Lua resource see [porting](fivem.md) and [compatibility functions](#compatibility-functions). This describes SixM's additions to sandboxed Luau, not the language library or the [native mod API](native-mods.md).

Each resource has a separate VM per side. Client: 64 MiB and 100 ms per guarded call. Server: 256 MiB and 500 ms. Nested work shares the deadline. No general filesystem, process or web API. Use short handlers, not blocking loops. A result of **void** means no return values; `?` marks optional arguments. Examples are fragments: `id` is a current player number, `fn` a function, `obj` an object number. Never trust client arguments; use the sender ID supplied by the server.

## Manifest

Make a folder with 1–48 ASCII letters, digits, hyphens or underscores. Its `resource.toml` takes only the keys below. Use relative paths inside that folder, no parent steps. Lists default to empty; scripts load in list order. Only package public data: every joining client can receive it. Client bundles are cached by hash. The [bundle size](../../crates/larp-net/src/proto.rs) counts file paths and stored contents, including encoded assets and metadata: 6 MiB maximum, not 6 MiB per file.

| Key | Type and effect | Example |
|---|---|---|
| `description` | String shown by the server; default empty. | `description = "Counter"` |
| `version` | Display string; default empty. | `version = "1.0"` |
| `server_scripts` | Server-only UTF-8 script paths. | `server_scripts = ["server.luau"]` |
| `client_scripts` | UTF-8 scripts delivered to clients. | `client_scripts = ["client.luau"]` |
| `files` | Extra client text paths without a page; with a page these become browser assets instead. Files alone do not start a client VM. | `files = ["ui/main.css"]` |
| `ui_page` | Optional local HTML entry, packed automatically. See [NUI](../../NUI.md). | `ui_page = "ui/index.html"` |
| `autostart` | Boolean, true by default. If false, use the server console to start. | `autostart = false` |
| `voice` | Required table only for the folder named `voice`, which also needs a client script. All three distances required, nondecreasing, 1–120 metres. | `[voice]` |
| `voice.whisper_m` | First distance, under that table. | `whisper_m = 3.0` |
| `voice.normal_m` | Middle distance. | `normal_m = 12.0` |
| `voice.shout_m` | Last distance. | `shout_m = 30.0` |

Use at most 512 distinct browser assets including the entry. Paths up to 240 bytes, slash-separated ASCII letters, digits, dots, underscores or hyphens, no leading/trailing dots per segment, no device names or case collisions. Check [allowed extensions and message validation](../../crates/sixm-script/src/nui.rs). Reserve `.sixm-nui-v1` and `.sixm-fivem-v1` for the loader.

## Shared

| Global | Meaning | Example |
|---|---|---|
| `resource` | Folder name string. | `print(resource)` |
| `SERVER` | True on server, otherwise unset. | `if SERVER then print("host") end` |
| `CLIENT` | True on client, otherwise unset. | `if CLIENT then print("game") end` |

| Function | Arguments | Result and limits | Example |
|---|---|---|---|
| `print` | `...` | Void. Logs one line prefixed with the resource name. | `print("ready", resource)` |
| `now` | none | Seconds since this VM started, not wall time. | `now()` |
| `on` | `name, fn` | Void. Adds local handler `fn(...)`, not a network listener. | `on("ready", print)` |
| `emit` | `name, ...` | Void. Client calls this VM's listeners immediately; server queues JSON arguments for all resources, including itself. | `emit("ready", 1)` |
| `net.on` | `name, fn` | Void. Server callback `fn(sender, ...)`, client `fn(...)`. Only registered events dispatch. | `net.on("demo:count", print)` |
| `register_command` | `name, fn, options?` | Void. One word, leading slashes removed, lowercased. Replaces same VM registration. Options `help` (empty), `restricted` (false; enforced server-side only). | `register_command("count", fn, {help="Show count"})` |
| `set_timeout` | `ms, fn` | Timer ID. Calls `fn()` once on a due timer pass. Negative delays become zero. | `set_timeout(500, fn)` |
| `set_interval` | `ms, fn` | Timer ID. Repeats `fn()` at most once per pass; repeat minimum 1 ms. | `set_interval(1000, fn)` |
| `clear_timer` | `timerId` | Void. A call already collected for this pass may still run. | `clear_timer(timerId)` |
| `json.encode` | `value` | JSON string; unsupported values can raise errors. | `json.encode({count=2})` |
| `json.decode` | `text` | Luau value; null becomes nil. Invalid JSON raises an error in native resources. | `json.decode("[1,2]")` |

Commands call `fn(source, args, raw)`. Console source is 0; client uses its own ID or 0 if absent. `args` is a one-based list of whitespace-separated strings after the command; `raw` includes the command without slash, trimmed. First matching resource wins. A normal network message including its event name and envelope must fit the 1 MiB body limit. Send small JSON values: strings, finite numbers, booleans, lists or string-keyed tables. Null holes can disappear. Client events and commands share a default burst of 60, replenishing one every 50 ms; excess is dropped. Prefix custom events with your resource name.

## Server

A server player has `id`, `name`, `key`, `zone` and, when known, `pos={x,y,z}`. Keep the key private. IDs and zone numbers are unsigned 32-bit integers. Use the server's own checks for permissions and zone policy, not client UI.

| Function | Arguments | Result and limits | Example |
|---|---|---|---|
| `players` | none | List of server player records, not just one zone. | `players()` |
| `player` | `id` | Player record or nil. | `player(id)` |
| `net.emit` | `target, name, ...` | Void. One player, or all for negative targets (use -1). No delivery receipt. | `net.emit(id, "demo:count", 2)` |
| `notice` | `id, text` | Void. Server notice to one player. | `notice(id, "Saved")` |
| `moderate` | `src, action, id, reason, ticket?` | Only in moderation. Session-checked kick, list, confirm, ban, bans, unban or whitelist (id 0, arguments in reason). Returns reply text. | `moderate(src, "kick", id, "Session ended")` |
| `kick` | `id, reason?` | Boolean success. Default reason `kicked`. | `kick(id, "Session ended")` |
| `is_admin` | `id` | Boolean: console or current player's key in the admin set. | `is_admin(id)` |
| `commands` | none | List of resource command records `{name, help, restricted, resource}`. | `commands()` |
| `execute` | `line` | Void. Queues a resource console line as source 0. Never forward untrusted text. | `execute("resources")` |
| `store.get` | `key` | Stored JSON value or nil. String key local to this resource. | `store.get("count")` |
| `store.set` | `key, value` | Void. Rewrites `store.json`; nil removes. Serialized map over 4 MiB or write error raises; memory may already have changed. | `store.set("count", 2)` |
| `accounts.enabled` | none | Boolean: this server keeps progress on a hub (it was started with `--list <hub>` for a hub other than the public list). When false, use `store`. | `accounts.enabled()` |
| `accounts.of` | `id` | `{account, name}` for a player signed in with the launcher, `"pending"` while the hub is asked, nil for a guest, an unknown player or accounts off. `account` is a string of digits; keep it rather than the name. | `accounts.of(id)` |
| `accounts.load` | `account, fn` | `true`, or `false` and a reason. Later `fn(data, version)` with the account's progress table (`{}` and 0 if none yet), or `fn(nil, why)` if the hub couldn't be reached after some tries. Shared by every resource on the server. A bad account string raises. | `accounts.load(a, function(d, v) end)` |
| `accounts.save` | `account, table` | `true`, or `false` and a reason (accounts off, or not loaded yet). Written behind: the latest table goes to the hub within about 5 s, and when the player leaves, the resource stops or the server shuts down. Keys strings or whole numbers, finite numbers, depth at most 32, 20000 values, 64 KiB as JSON; a list at the top or anything else raises. | `accounts.save(a, {level = 2})` |
| `data.read` | `path` | GameRoo fork. The file's text (bytes as a string) or nil if there is none. Files live in the resource's `data/` folder. Paths: relative, `/` between, at most 4 parts of `[A-Za-z0-9._-]{1,64}`, not `.`/`..`, no Windows device names or trailing dot. A bad path or a read error raises. | `data.read("maps/a.json")` |
| `data.write` | `path, text` | GameRoo fork. `true`. Atomic: written to a temporary file beside it, then renamed over it; folders are made. At most 8 MiB a file and 512 MiB the whole store. Any failure raises. Synchronous: keep files small. | `data.write("index.json", json)` |
| `data.list` | `dir?` | GameRoo fork. List of `{name, size, modified, dir}` (modified in unix ms), by name; `""` or nil is the root. A folder that isn't there lists nothing. Links and temporary files are left out. | `data.list("maps")` |
| `data.remove` | `path` | GameRoo fork. Boolean: removed a file or an empty folder; false if absent or not empty. | `data.remove("autosave/a.json")` |
| `data.rename` | `from, to` | GameRoo fork. Boolean: moved, replacing a file at `to` (never a folder); folders for `to` are made. False if `from` is absent. | `data.rename("maps/a.json", "trash/a.json")` |
| `data.exists` | `path` | GameRoo fork. Boolean. `""` is the root. | `data.exists("settings.json")` |
| `give_weapon` | `id, name` | Void. Queue a server-only request for the optional weapons resource. Same recipient permissions, rate and matching as /weapon. No delivery receipt. | `give_weapon(id, "pistol")` |
| `spawn_car` | `id, model` | Shared object ID or nil. Hex string up to 64 bits without prefix. Needs player position; requests a car 5 m ahead. Server cap 16 non-ambient objects per owner. | `spawn_car(id, "3d45e1e69ec09232")` |
| `spawn_car` (opt in) | `id, model, {handoff=true}` | Same return. Replaces this resource's empty cars for the holder only on success. Leave, reconnect or zone change transfers to a connected exact rider in the old zone (accepted state <=2 s, driver then seat then ID); otherwise deletes. Seat reports are not independent proof. Stop/reload clears even inherited cars. Do not also delete on leave. | |
| `remove_held_car` | `id` | Boolean. Deletes one opt-in car held in this resource instance, seated car first then newest ID, even if occupied. No effect on ordinary spawns. | |
| `remove_object` | `obj` | Boolean success; takes an object ID, not a model. | `remove_object(obj)` |
| `set_zone` | `id, zone` | Boolean success, including unchanged; false for absent or unannounced player. Not the chat command's range check. | `set_zone(id, 0)` |
| `voice.set_mode` | `id, mode` | Only `voice`. Returns metres or nil for missing player, policy or mode. Byte 0 whisper, 1 normal, 2 shout. | `voice.set_mode(id, 1)` |

## Client

| Function | Arguments | Result and limits | Example |
|---|---|---|---|
| `me` | none | Local `{id,name}` or nil. | `me()` |
| `players` | none | List of `{id,name}` only: self when available plus players in view. | `players()` |
| `player` | `id` | Record or nil. Adds `pos={x,y,z}` when known. | `player(id)` |
| `roster_session` | none | Table: `mode` (story/free at VM setup), optional `latency` (round trip ms, capped at 99999). | `roster_session()` |
| `net.emit` | `name, ...` | Void. Queues an event to server listeners; sender supplied automatically. | `net.emit("demo:count", 2)` |
| `execute` | `line` | Void. Queues `settings`, `rebinds` or `tp` locally, then for other names tries client commands before server. Not a general F9 console. | `execute("settings")` |
| `files.read` | `path` | Exact bundle text key to string or nil; not decoded browser assets. | `files.read("data.json")` |
| `weapon_step` | `key?` | Weapons resource only. Verified server selection or nil to poll. Returns waiting or a final status. | `weapon_step(nil)` |
| `skin.set` | `hex` | Void. Request a ped by 64-bit hex string; optional `0x`. Invalid hex raises. | `skin.set(pedHex)` |
| `skin.reset` | none | Void. Request return to original appearance. | `skin.reset()` |
| `skin.current` | none | 16-digit hex model string or nil. | `skin.current()` |
| `waypoint` | none | Three numbers x, y, z or nil if unavailable. Read only; map z is not ground. | `local x,y,z = waypoint()` |
| `teleport.to` | `x, y, z, ground?` | Void. Request a move. Optional true ignores map height and requires a ground reading from above before landing. Finite numbers with magnitude below 100000 each, otherwise error. | `teleport.to(pos.x, pos.y, pos.z)` |
| `teleport.busy` | none | Boolean: move pending. | `teleport.busy()` |
| `ped.health` | none | GameRoo fork. Local player's health, or nil without a ped. | `ped.health()` |
| `ped.max_health` | none | GameRoo fork. Local player's most health, or nil. | `ped.max_health()` |
| `ped.set_health` | `n` | GameRoo fork. Void. Clamped to 0 (dead) through the most. Not a finite number, or no ped: error. | `ped.set_health(100)` |
| `ped.kill` | none | GameRoo fork. Void. A death like any other: the server is told and the player comes back as usual. Lets go of invincibility first. | `ped.kill()` |
| `ped.freeze` | `on` | GameRoo fork. Void. Held per resource; released when it stops. Not applied during a teleport. | `ped.freeze(true)` |
| `ped.respawn_at` | `x, y, z, heading?` or none | GameRoo fork (18808). Void. The next revive after a death is here (z: the ground's height, as a spawn marker has it) instead of where the player died, once only; while dead its area streams in (`SET_FOCUS_POS_AND_VEL`, `REQUEST_COLLISION_AT_COORD`) and the revive waits up to 4 s more for its ground. No arguments clears it. EXPERIMENTAL (the focus native is unverified). | `ped.respawn_at(10, 20, 31.5, 90)` |
| `ped.invincible` | `on` | GameRoo fork. Void. Held per resource; released when it stops. | `ped.invincible(true)` |
| `ped.noclip` | `on` | GameRoo fork. Void. Fly through walls with the camera: W A S D, Space or E up, Ctrl or Q down, Shift faster; unhurt meanwhile. Held per resource; released when it stops. Optional `opts`: `{ keys = false }` reads no keys and the resource steers with `ped.fly` instead; `speed` is metres a second (1..200, default 12). | `ped.noclip(true)`, `ped.noclip(true, { keys = false, speed = 20 })` |
| `ped.fly` | `forward, right, up, fast?` | GameRoo fork. Void. This tick's steer for a `keys = false` noclip: each -1..1 along the camera (a half-pushed stick flies at half speed), `fast` a multiplier 0.1..10. Held about 150 ms, so call it every tick; the flight stops by itself when the calls stop. | `ped.fly(1, 0, 0, 4)` |
| `ped.vehicle` | none | GameRoo fork. Server object id of the vehicle the player is in, false for one that is not a server object, nil on foot. | `ped.vehicle()` |
| `ped.leave_vehicle` | none | GameRoo fork. Boolean: was in a vehicle and is now beside it. Error during a teleport. | `ped.leave_vehicle()` |
| `ped.enter_vehicle` | `id, seat?` | GameRoo fork. Boolean: sits in server object `id` (from `spawn_car`), driver by default, passengers from 0. False until the car is here and the player can be seated: call again. | `ped.enter_vehicle(car)` |
| `ped.weapon` | none | GameRoo fork. The weapon in hand as 8 hex digits (unarmed `5595784f`), nil without a ped. | `ped.weapon()` |
| `ped.unequip` | `key` | GameRoo fork. Takes a weapon (8 hex digits, as `ped.equip`) away; true when it's gone (checked after), then how it went in words. | `local gone, how = ped.unequip("362c337e")` |
| `ped.weapon_model` | none | GameRoo fork. The model of the weapon object in hand as 16 hex digits (for `props.create`), nil when there is none. | `ped.weapon_model()` |
| `ped.equip` | `key` | GameRoo fork. Boolean: puts a weapon from the `weapons` resource's verified list in hand, giving it first if needed. False until it is in hand, and while dead, in a vehicle or teleporting: call again. Unknown key: error. | `ped.equip("362c337e")` |
| `world.camera` | none | GameRoo fork. `x, y, z, heading, pitch` of the rendered camera (radians, as GET_FINAL_RENDERED_CAM_ROT gives them; heading 0 is north and turns west, forward is `(-sin h, cos h)`), nil without one. | `local x, y, z, h = world.camera()` |
| `world.project` | `flat` | GameRoo fork. World places `{x, y, z, x, y, z, ...}` (at most 256) as screen places `{x, y, ...}`, 0 to 1 from the top left; `-1, -1` for one behind the camera or off screen. | `world.project({0, 0, 30})` |
| `world.lights` | `list?` | GameRoo fork. Void. Replaces this resource's glows: `{x, y, z, r?, g?, b?, range?, intensity?}` each, at most 64, drawn every frame within 250 m of the camera. Nil or empty ends them; they end when the resource stops. | `world.lights({{x=0, y=0, z=30, r=255, g=200, b=0}})` |
| `props.create` | `spec` | GameRoo fork. The new prop's id (whole numbers, this resource's own), or nil and a reason. `spec = {model = hex, kind = "object"|"vehicle"|nil, x, y, z, rx?, ry?, rz?, alpha? = 255, collision? = true, frozen? = true}`; rotations in degrees (rz is the heading); nil kind is a vehicle if `IS_THIS_MODEL_A_CAR/HELI/PLANE/BOAT/JETSKI` says so (give `"vehicle"` for bikes). Local to this game, never networked; at most 2000 a resource; all removed when the resource stops. Spawned asynchronously, a few a tick, nearest the camera first. | `props.create({model="a71a14de62abc578", x=0, y=0, z=30})` |
| `props.update` | `id, partial` | GameRoo fork. Boolean: false for an unknown id. Any of `x y z rx ry rz alpha collision frozen`; applied at once when made, else kept for when it is. A value that isn't a finite number below 100000 raises. | `props.update(id, {rz=90})` |
| `props.remove` | `id` | GameRoo fork. Boolean. | `props.remove(id)` |
| `props.clear` | none | GameRoo fork. Void. All of this resource's props. | `props.clear()` |
| `props.state` | `id` | GameRoo fork. `"pending"`, `"ready"`, `"streamed"` (out of range, no entity) or `"failed"` and a reason; nil for an unknown id. A model that failed is not tried again this session. | `local s, why = props.state(id)` |
| `props.stats` | none | GameRoo fork. `{total, ready, pending, streamed, failed}`. | `props.stats().ready` |
| `props.stream` | `metres` | GameRoo fork. Void. Spawn radius around the camera, 50 to 1500, default 400; props are deleted past 1.15 times it and come back when the camera nears. | `props.stream(600)` |
| `props.model_valid` | `hex` | GameRoo fork. `IS_MODEL_VALID`: boolean, or nil if the check didn't run. Bad hex raises. | `props.model_valid(hex)` |
| `props.aim` | `max?` | GameRoo fork, EXPERIMENTAL (unverified shape test natives): what the camera looks at within `max` m (1 to 1000, default 100): `{x, y, z, nx, ny, nz, model = hex or nil, id = this resource's prop id or nil}`, or nil. May be nil on this build: cope with it. | `local hit = props.aim(50)` |
| `props.dimensions` | `hex` | GameRoo fork, EXPERIMENTAL. `minx, miny, minz, maxx, maxy, maxz` of the model from its middle, or nil. | `local x0, y0, z0, x1, y1, z1 = props.dimensions(hex)` |
| `props.water` | `x, y, z` | GameRoo fork, EXPERIMENTAL (`GET_WATER_HEIGHT_NO_WAVES`, else `GET_WATER_HEIGHT`; unverified). The water surface's height there (sea, lakes, rivers, pools), or nil on land. Water above `props.ground` means the place is under water. | `local w = props.water(x, y, 50)` |
| `props.ground` | `x, y, z` | GameRoo fork, EXPERIMENTAL (`GET_GROUND_Z_AND_NORMAL_FOR_3D_COORD`, unverified). The ground's height under the place, or nil. | `props.ground(x, y, 100)` |
| `props.probe` | `hex` | GameRoo fork. Diagnostics text: tries making the model 8 m in front of the camera the way a prop is made (`CREATE_OBJECT` is unverified) and reports each step. It takes some seconds: call again for the rest. Also `mod sixm prop <hex>`. | `print(props.probe(hex))` |
| `car_tool` | `action` | Only in car-tools. `fix` or `flip` for the car you drive; the result is shown as a notice. | `car_tool("fix")` |
| `IsTitleOverlayOpen` | none | Boolean: title map/overlay state. | `IsTitleOverlayOpen()` |
| `ui.page` | `page?` | Client boolean. [F3 page](menu-pages.md) for this VM; nil removes. Reserved for the menu directory in peds. | `ui.page(nil)` |
| `ui.show` | `surface, columns, rows` | Boolean success. HUD unavailable while console open. Invalid surface raises. | `ui.show("left", 20, {{spans={{0,"Hi"}}}})` |
| `ui.hide` | `surface` | Void. Only clears a panel still owned by this resource. | `ui.hide("left")` |
| `ui.notify` | `text, ms?` | Void. First 300 characters, 500–15000 ms, default 4000. | `ui.notify("Ready", 2000)` |

The `ped` functions exist only on the GameRoo fork's client, which also sets the globals `FORK` (`"gameroo"`) and `FORK_BUILD`; check `type(ped) == "table"` before using them. See [GAMEROO.md](../../GAMEROO.md).

Surfaces: `left`/`menu` or `hud`/`right`. Width clamped to 4–120 columns. Up to 40 rows like `{band="title", spans={{0,"Score","good"}}}`. Bands: plain (default), title, selected, rule, head. First 32 spans per row: column 0–200, text up to 200 characters, optional colour (text, heading, dim, value, good, warn, accent, red or `{r,g,b}` with channels 0–255). Prefer ASCII for the fallback renderer.

### Input

Key and action presses are hidden by the console, menu, a capturing page or another resource taking text. Release claims when closing. For rebindable controls use action IDs, not literal keys.

| Function | Arguments | Result and limits | Example |
|---|---|---|---|
| `input.capture` | `on` | Void. Claim/release game input blocking for this resource. | `input.capture(true)` |
| `input.text` | `on` | Void. Claim/release typed text. | `input.text(false)` |
| `input.typed` | none | Consumes buffered text once; empty string without a claim or during page capture. Enter `\r`, Backspace byte 8, Escape byte 27. | `input.typed()` |
| `input.has_key` | `key` | Boolean: recognised key name, not whether held. | `input.has_key("enter")` |
| `input.pressed` | `key` | Boolean press edge; unknown key raises. Page keys also follow wheel during text entry. | `input.pressed("escape")` |
| `input.down` | `key` | Boolean held; unknown key raises. | `input.down("shift")` |
| `input.pad` | none | GameRoo fork. The controller, or nil while the input is held elsewhere (as for keys), the game is not in front, or there is no pad: `{connected, a, b, x, y, lb, rb, ls, rs, up, down, left, right, menu, view}` booleans, `lx, ly, rx, ry` (-1 to 1, up positive), `lt, rt` (0 to 1). | `local p = input.pad()` |
| `input.wheel` | none | GameRoo fork. Mouse-wheel notches since the last tick, up positive; 0 while the input is held elsewhere. | `input.wheel()` |
| `input.pad_pressed` | `name` | Boolean foreground controller press; unknown returns false. | `input.pad_pressed("a")` |
| `input.action_pressed` | `id` | Boolean keyboard or controller edge; unknown actions false. Page actions also follow wheel during text entry. | `input.action_pressed("accept")` |
| `input.action_pad_pressed` | `id` | Boolean controller edge only; unknown false. | `input.action_pad_pressed("back")` |
| `input.action_key` | `id` | DOM-style key string or nil for unknown action. | `input.action_key("chat")` |
| `input.action_types_nothing` | `id`, `pad?` | Boolean: the action's key types nothing (F1-F12), or with `pad` true its controller shortcut is held with LB or RB, so it reaches other resources while a box takes the typing; unknown false. | `input.action_types_nothing("spawn", true)` |
| `input.overlay_busy` | none | Boolean: input held, console/menu open or browser capturing. | `input.overlay_busy()` |

Actions: menu, console, ride, spawn, chat, command_chat, roster, talk, up, down, left, right, accept, back, secondary, tertiary, page_up, page_down.
Pad: a, b, x, y, up, down, left, right, lb, rb, lb+left, lb+right, rb+up, rb+down.
Keys (case-insensitive): ASCII letters and digits, f1–f12, enter/return, escape/esc, tab, space, backspace, up/down/left/right, pageup, pagedown, home, end, shift, ctrl, insert, delete, capital/capslock, lalt/alt, rshift, rcontrol, minus, equals, lbracket, rbracket, backslash, semicolon, apostrophe, comma, period, slash or /, grave/backquote or the backtick, numpad0–numpad9 and numpad followed by multiply, add, subtract, decimal or divide; on the GameRoo fork also mouse1–mouse5 (left, right, middle, back, forward), read only while the game is in front.

### Resource-specific bindings

The first five functions below are limited to the named resources. The rest require a declared page. A Windows client needs the browser helper and WebView2 to display it. Page requests expire after 15 seconds. Use JSON up to 32 KiB, depth at most 32 and up to 8192 nodes. Invalid messages may raise before sending.

| Function | Arguments | Result and limits | Example |
|---|---|---|---|
| `voice.wideband` | none | Void. Windows `voice` only; flags wideband support. | `voice.wideband()` |
| `voice.settings` | none | Void. Windows `voice` only; opens settings. | `voice.settings()` |
| `voice.mutes` | none | Windows `roster` only. Sorted muted ID list, nil without voice. | `voice.mutes()` |
| `voice.mute` | `id, muted` | Windows `roster` only. Boolean success; requires voice and a player in view. Session only. | `voice.mute(id, true)` |
| `playerblips.enable` | `on` | Only `playerblips`. Boolean success; false if unsupported. Nearby players as a group, not custom coordinates. | `playerblips.enable(true)` |
| `IsNuiReady` | none | Boolean: own page ready. | `IsNuiReady()` |
| `IsNuiFocused` | none | Boolean: own page holds focus. | `IsNuiFocused()` |
| `SendNUIMessage` | `value` | Success and nil, or false and error. Up to 16 messages queued pending readiness. | `SendNUIMessage({open=true})` |
| `SetNuiFocus` | `keyboard, cursor` | Success and nil, or false and error. Release with both false. | `SetNuiFocus(true, true)` |
| `SetNuiFocusKeepInput` | `keep` | Success and nil, or false and error. True removes explicit blocking, not keyboard duplication. | `SetNuiFocusKeepInput(false)` |
| `RegisterNUICallback` | `name, fn` | Void. Up to 128 distinct names; re-register replaces. Use 1–96 ASCII letters, digits, dots, underscores or hyphens, except `.` and `..`. Reply once with `cb(value)`. | `RegisterNUICallback("ok", function(data,cb) cb({ok=true}) end)` |

## Events

Register host events with `on`. Handler results are ignored except for `impact`. These are notifications, not a replay of current state.

| Event | Arguments | Result and limits | Example |
|---|---|---|---|
| `resource_started` | `name` | Both, only the starting VM after loading. Also on restart. | `on("resource_started", print)` |
| `resource_stopping` | none | Both, own VM before removal. Clean up here. | `on("resource_stopping", fn)` |
| `player_joined` | `p` | Server player without position; client `{id,name}` entering view. | `on("player_joined", function(p) print(p.id) end)` |
| `player_left` | `p` | Similar departure record, not a final position. Client visibility changes need not be disconnects. | `on("player_left", function(p) print(p.id) end)` |
| `player_account` | `id, linked` | Server, accounts on: the hub answered for a player who joined. `linked` is `{account, name}`, or nil for a guest (also when the hub has no accounts). | `on("player_account", function(id, a) end)` |
| `account_reloaded` | `account, data` | Server: a save was refused because the account changed elsewhere (another server); `data` is the hub's copy, which wins. Use it in place of what you had. | `on("account_reloaded", function(a, d) end)` |
| `tick` | none | Client frames, not a fixed rate. Use timers on the server. | `on("tick", fn)` |
| `server_notice` | `text` | Client receives a server notice line. | `on("server_notice", print)` |
| `impact` | `from, hit` | Server before forwarding an impact on another owner's entity. Return false to veto promptly; do not delay. | `on("impact", function(from, hit) if hit.kind=="push" then return false end end)` |

`hit.target` is `{player=id}` or `{object=obj}`. Fields: `kind`, `damage`, `weapon` (numeric hash or 0, may lose precision), `bone` (unknown −1), `at` and `impulse` (three-number arrays), `ragdoll`. Server range checks by kind: melee/push 12 m, vehicle 40 m, explosion 60 m, bullet/other 300 m. See [protocol](../../crates/larp-net/src/proto.rs) and [server](../../crates/larp-net/src/server.rs).

### Bundled resource events

These are conventions, not extra VM functions. They depend on the [shipped resources](../../apps/sixm-server/resources). Arguments shown at the listener; `src` is supplied automatically on the server. No handler return. For reserved traffic use passive handlers only, not synthetic reports or acknowledgements.

| Event | Arguments | Result and limits | Example |
|---|---|---|---|
| `chat:add` | `line` | Client. `{kind,text}` plus optional author, author_id, color, to, to_name. Kinds say, near, me, whisper, server, system. Server send shown; local `emit` reaches only the same client VM. | `net.emit(id,"chat:add",{kind="system",text="Hi"})` |
| `chat:suggestions` | `list` | Client. Array of `{name,help}` for unrestricted commands, refreshed on join or chat start. | `net.on("chat:suggestions", fn)` |
| `chat:message` | `src, text` | Server. Cleans UTF-8, caps at 200 characters, five-line burst then one per 1.5 s. | `net.on("chat:message", fn)` |
| `peds:open` | `src, ticket` | Server. Positive connected source; one decimal ticket string (1-9 digits); one response per 0.5 seconds per player. |
| `menu_select` | `id` | Client local, only to the page owner. Visibility never authorises gameplay. | `on("menu_select", print)` |
| `peds:pages` | `ticket, flags` | Client. One matching receipt within 3.5 seconds per open. Boolean true exposes a known local shortcut; `no_characters` takes Characters out. Ignore late or duplicate replies. Never use this as shared authority. |
| `peds:visibility` | `key, role` | Server, local `emit`. Sets who sees a stock F3 row (`characters`, `looks`, `players`, `cars`, `settings`, `controls`, `scale`) to `all`, `admin` or `hidden`. The peds resource emits `peds:started` when it loads, so say it again then. |
| `save:hello` | `src` | Server. Requests free-roam restore, zone 0 only. | `net.on("save:hello", fn)` |
| `save:restore` | `saved` | Client. `{x,y,z,ped}` (ped optional) or false. | `net.on("save:restore", fn)` |
| `save:ped` | `src, ped` | Server. Marks ready; up to 16 hex digits or clears saved model. | `net.on("save:ped", fn)` |
| `sixm:mode` | `src, story` | Server. Story boolean for chat zones and handshake for traffic. | `net.on("sixm:mode", fn)` |
| `sixm:scene` | `src, alone` | Server. Story scene isolation boolean. | `net.on("sixm:scene", fn)` |
| `sixm:traffic` | `enabled` | Client. Traffic resource replies true. | `net.on("sixm:traffic", fn)` |
| `sixm:stats` | `src, line` | Server. Filtered stats string under 400 bytes. | `net.on("sixm:stats", fn)` |
| `sixm:flightreq` | `report` | Client. Bug report number as text, recorder request. | `net.on("sixm:flightreq", fn)` |
| `sixm:flight` | `src, id, why, n, text` | Server. Filtered strings up to 16/40/3/400 bytes; first 2500 accepted lines per sender per run. | `net.on("sixm:flight", fn)` |
| `sixm:crash2` | `src, id, code` | Server. Exactly two report fields, validated by `crash`. | `net.on("sixm:crash2", fn)` |
| `sixm:crashack2` | `id, code` | Client. Receipt for new or duplicate report. | `net.on("sixm:crashack2", fn)` |
| `sixm:fatal1` | `src, id, ts, basis, code, mod, off, client, host` | Server. Exactly eight fields, validated by `crash`. | `net.on("sixm:fatal1", fn)` |
| `sixm:fatalack1` | `id, code` | Client. Receipt for new or duplicate fatal report. | `net.on("sixm:fatalack1", fn)` |

`sixm:voice:wideband` with no arguments is handled by the network server directly, not a script event. See `voice.wideband()`.

## Compatibility manifest

Without `resource.toml`, the loader looks for `fxmanifest.lua` then `__resource.lua`. Starts automatically. The [reader](../../crates/sixm-script/src/fivem/manifest.luau) accepts arbitrary metadata, removes one trailing s, flattens lists and stringifies values. Only these keys have loader effects. Singular examples also accept plural lists (e.g. `client_scripts {"a.lua","b.lua"}`). Patterns use `*` within names and `**` across folders. Up to 4096 files scanned, descending 12 levels, skipping dot names, symlinks and node_modules. Only .lua scripts run. No cross-resource file loads, streaming packs or remote pages.

| Key | Effect | Example |
|---|---|---|
| `description` | First value for display. | `description "Counter"` |
| `version` | First value for display. | `version "1"` |
| `shared_script` | Load before side scripts on both sides. | `shared_script "common.lua"` |
| `server_script` | Server only. | `server_script "server/*.lua"` |
| `client_script` | Client only. | `client_script "client.lua"` |
| `file` | Browser asset if supported with page, otherwise client text if readable. | `files {"ui/*.css"}` |
| `ui_page` | First entry, local HTML only. | `ui_page "ui/index.html"` |
| `export` | Client global callable within this resource. | `export "count"` |
| `server_export` | Server counterpart, same restriction. | `server_export "count"` |
| `dependency` | Diagnostic only. Plural `dependencies` is read as `dependencie`. | `dependency "other"` |

## Compatibility events

Use `AddEventHandler`. No return expected. Start events fire in the order below, not as permission checks. The normal local event bridge also listens for SixM event names; use a native server handler for an impact veto.

| Event | Arguments | Result and limits | Example |
|---|---|---|---|
| `onResourceStart` | `name` | Both, own start. | `AddEventHandler("onResourceStart", print)` |
| `onResourceStarting` | `name` | Both, after start notification. | `AddEventHandler("onResourceStarting", print)` |
| `onServerResourceStart` | `name` | Server only. | `AddEventHandler("onServerResourceStart", print)` |
| `onClientResourceStart` | `name` | Client only. | `AddEventHandler("onClientResourceStart", print)` |
| `playerSpawned` | `data` | Client start, empty table, not an actual respawn detector. | `AddEventHandler("playerSpawned", fn)` |
| `onResourceStop` | `name` | Both, own stop. | `AddEventHandler("onResourceStop", print)` |
| `onServerResourceStop` | `name` | Server stop. | `AddEventHandler("onServerResourceStop", print)` |
| `onClientResourceStop` | `name` | Client stop. | `AddEventHandler("onClientResourceStop", print)` |
| `playerJoining` | `idText` | Server, numeric `source` and ID as text. | `AddEventHandler("playerJoining", fn)` |
| `playerDropped` | `reason` | Server, numeric `source` and fixed string `left`. | `AddEventHandler("playerDropped", fn)` |
| `chat:addMessage` | `message` | Client local or server-to-client. Converts args or template to a system line. | `TriggerEvent("chat:addMessage",{args={"Hi"}})` |
| `chatMessage` | `author, color, text` | Legacy system line; colour ignored. | `TriggerEvent("chatMessage","",{},"Hi")` |
| `__cfx_nui:<name>` | `data, cb` | Client callback-type bridge. Reply once. | `AddEventHandler("__cfx_nui:ok",fn)` |

## Compatibility functions

[The compatibility layer](../../crates/sixm-script/src/fivem/prelude.luau) replaces `on`, `emit`, `net`, `register_command` and player accessors with Lua-style entry points. Shared unless marked. Globals: `source` is the current caller (network sender on server, 65535 for server events on client; ordinary thread defaults 0 or empty string respectively), `_G` the resource environment and `json.null` the encoder sentinel. Examples use `res = GetCurrentResourceName()`. No databases, cross-resource exports or general game calls by hash.

### Threads and events

| Function | Arguments | Result and limits | Example |
|---|---|---|---|
| `Citizen.Wait` | `ms?` | Void. Yield a managed coroutine until a timer pass, default 0. | `Citizen.Wait(0)` |
| `Wait` | `ms?` | Void. Yield a managed coroutine until a timer pass, default 0. | `Wait(0)` |
| `Citizen.CreateThread` | `fn` | Void. Schedules coroutine via zero timer. | `Citizen.CreateThread(fn)` |
| `CreateThread` | `fn` | Void. Schedules coroutine via zero timer. | `CreateThread(fn)` |
| `Citizen.CreateThreadNow` | `fn` | Void. Starts now with current source. | `Citizen.CreateThreadNow(fn)` |
| `Citizen.SetTimeout` | `ms, fn` | Timer ID. Starts a coroutine when due. | `Citizen.SetTimeout(500,fn)` |
| `SetTimeout` | `ms, fn` | Timer ID. Starts a coroutine when due. | `SetTimeout(500,fn)` |
| `Citizen.ClearTimeout` | `id` | Void. Cancel timer. | `Citizen.ClearTimeout(timerId)` |
| `ClearTimeout` | `id` | Void. Cancel timer. | `ClearTimeout(timerId)` |
| `Citizen.Trace` | `text` | Void. Print without final newline. | `Citizen.Trace("ready")` |
| `Citizen.InvokeNative` | `...` | Always raises. No native hash dispatch. | `pcall(Citizen.InvokeNative)` |
| `promise.new` | `fn?` | Pending promise. Optional executor gets resolve and reject functions. | `promise.new()` |
| `promise:resolve` | `value` | Void. First settlement wins. | `p:resolve(1)` |
| `promise:reject` | `reason` | Void. First settlement wins. | `p:reject("closed")` |
| `promise:next` | `good?, bad?` | New promise settled from chosen callback or passed through. | `p:next(print,print)` |
| `Citizen.Await` | `p` | Yield until settled, return value or raise rejection. | `Citizen.Await(p)` |
| `AddEventHandler` | `name, fn` | Handler record for removal; local only unless network registered. | `AddEventHandler("ready",fn)` |
| `RemoveEventHandler` | `handler` | Void. Remove matching callback. | `RemoveEventHandler(handler)` |
| `RegisterNetEvent` | `name, fn?` | Enables incoming name; handler record with callback, nil without. Both aliases on either side. | `RegisterNetEvent("demo:ready",fn)` |
| `RegisterServerEvent` | `name, fn?` | Enables incoming name; handler record with callback, nil without. Both aliases on either side. | `RegisterServerEvent("demo:ready",fn)` |
| `TriggerEvent` | `name, ...` | Boolean, false if cancelled. Also forwards to other resources; cancellation does not retract that send. | `TriggerEvent("ready",1)` |
| `CancelEvent` | none | Void. Sets this VM's cancellation flag. | `CancelEvent()` |
| `WasEventCanceled` | none | Boolean cancellation flag since last local trigger. | `WasEventCanceled()` |
| `TriggerClientEvent` | `name, target, ...` | Server, void. Player ID or -1 for all. | `TriggerClientEvent("demo:ready",id,1)` |
| `TriggerLatentClientEvent` | `name, target, rate, ...` | Server, void. Rate ignored; ordinary send. | `TriggerLatentClientEvent("demo:ready",id,1000,1)` |
| `TriggerServerEvent` | `name, ...` | Client, void. Ordinary network send. | `TriggerServerEvent("demo:ready",1)` |
| `TriggerLatentServerEvent` | `name, rate, ...` | Client, void. Rate ignored. | `TriggerLatentServerEvent("demo:ready",1000,1)` |
| `RegisterCommand` | `name, fn, restricted?` | Void. Same args as native command callback, client source argument 0. Only literal true restricts on server. | `RegisterCommand("count",fn,false)` |
| `ExecuteCommand` | `line` | Void. Same side-specific routing as `execute`. | `ExecuteCommand("count")` |
| `RegisterKeyMapping` | `command, label, mapper, key` | Client, void. Keyboard only, label ignored. Plus commands pair with minus on release. | `RegisterKeyMapping("count","Count","keyboard","K")` |

### Data and metadata

KVP is separate from `store`. Keep the serialized map within 1 MiB. NoSync names are aliases, not distinct write modes.

| Function | Arguments | Result and limits | Example |
|---|---|---|---|
| `GetCurrentResourceName` | none | Own resource name, even for invoking resource. | `GetCurrentResourceName()` |
| `GetInvokingResource` | none | Own resource name, even for invoking resource. | `GetInvokingResource()` |
| `GetResourceMetadata` | `res, key, i?` | String or nil, own resource only; index starts at 0, default 0. | `GetResourceMetadata(res,"version",0)` |
| `GetNumResourceMetadata` | `res, key` | Count, zero if absent or not self. | `GetNumResourceMetadata(res,"version")` |
| `GetResourceState` | `res` | String started for self, missing otherwise. | `GetResourceState(res)` |
| `GetResourcePath` | `res` | Returns argument, not filesystem path. | `GetResourcePath(res)` |
| `exports` | `name, fn` | Void. Register locally; call with `exports[res]:count()`. | `exports("count",fn)` |
| `LoadResourceFile` | `res, path` | String or nil. Own resource only. Client bundle text; server regular non-hidden file up to 4 MiB. | `LoadResourceFile(res,"data.txt")` |
| `SaveResourceFile` | `res, path, data` | Boolean. Only own server data file up to 4 MiB, existing directory; json/txt/log/csv/md/cfg/ini/xml/yml/yaml. | `SaveResourceFile(res,"data.txt","ok")` |
| `GetResourceKvpString` | `key` | String or nil. | `GetResourceKvpString("label")` |
| `GetResourceKvpInt` | `key` | Floored number or 0. | `GetResourceKvpInt("n")` |
| `GetResourceKvpFloat` | `key` | Number or 0. | `GetResourceKvpFloat("n")` |
| `SetResourceKvp` | `key, value` | Void. Converts to string. | `SetResourceKvp("label","ok")` |
| `SetResourceKvpNoSync` | `key, value` | Void. Converts to string. | `SetResourceKvpNoSync("label","ok")` |
| `SetResourceKvpInt` | `key, value` | Void. Floors number; fallback 0. | `SetResourceKvpInt("n",2)` |
| `SetResourceKvpIntNoSync` | `key, value` | Void. Floors number; fallback 0. | `SetResourceKvpIntNoSync("n",2)` |
| `SetResourceKvpFloat` | `key, value` | Void. Numeric; fallback 0. | `SetResourceKvpFloat("n",1.5)` |
| `SetResourceKvpFloatNoSync` | `key, value` | Void. Numeric; fallback 0. | `SetResourceKvpFloatNoSync("n",1.5)` |
| `DeleteResourceKvp` | `key` | Void. Removes one key. | `DeleteResourceKvp("n")` |
| `DeleteResourceKvpNoSync` | `key` | Void. Removes one key. | `DeleteResourceKvpNoSync("n")` |
| `StartFindKvp` | `prefix` | Search handle over a snapshot of matching keys. | `StartFindKvp("ui:")` |
| `FindKvp` | `h` | Next key or nil. | `FindKvp(h)` |
| `EndFindKvp` | `h` | Void. Clears remaining matches. | `EndFindKvp(h)` |
| `GetConvar` | `name, default` | Returns supplied default unchanged. No configuration lookup. | `GetConvar("demo",0)` |
| `GetConvarInt` | `name, default` | Returns supplied default unchanged. No configuration lookup. | `GetConvarInt("demo",0)` |
| `GetConvarFloat` | `name, default` | Returns supplied default unchanged. No configuration lookup. | `GetConvarFloat("demo",0)` |
| `GetConvarBool` | `name, default` | Returns supplied default unchanged. No configuration lookup. | `GetConvarBool("demo",0)` |
| `SetConvar` | `...` | Void. Ignored. | `SetConvar("demo","1")` |
| `SetConvarReplicated` | `...` | Void. Ignored. | `SetConvarReplicated("demo","1")` |
| `GetGameTimer` | none | Integer elapsed resource milliseconds. | `GetGameTimer()` |
| `IsDuplicityVersion` | none | Boolean, true on server. | `IsDuplicityVersion()` |
| `GetGameName` | none | Fixed string `sixm`. | `GetGameName()` |
| `PerformHttpRequest` | `url, cb?` | Void. No network; schedules `cb(0,nil,{})`. | `PerformHttpRequest("example.com",fn)` |
| `joaat` | `text` | Signed 32-bit case-folded hash, not a SixM model ID. | `joaat("demo")` |
| `GetHashKey` | `value` | Number unchanged, otherwise joaat of string form. | `GetHashKey("demo")` |
| `json.encode` | `value` | JSON string, compatibility cleanup to 32 table levels. Nonfinite numbers become null. | `json.encode({n=1})` |
| `json.decode` | `text` | Value or nil on failure; pure coordinate tables can become vectors. | `json.decode("[1]")` |
| `math.tointeger` | `value` | Integral number or nil. | `math.tointeger("2")` |
| `math.type` | `value` | String integer or float, nil for nonnumber. | `math.type(2)` |
| `debug.traceback` | `message?` | Just message string or empty string. | `debug.traceback("here")` |
| `debug.getinfo` | `...` | Synthetic source table for this resource; line 0. | `debug.getinfo(1)` |
| `collectgarbage` | `mode` | 0 for count, otherwise nil. No collection control. | `collectgarbage("count")` |
| `vector2` | `x, y` | 2-vector. One scalar fills all components. | `vector2(1,2)` |
| `vec2` | `x, y` | 2-vector. One scalar fills all components. | `vec2(1,2)` |
| `vector3` | `x, y, z` | 3-vector. Accepts coordinates or vector parts. | `vector3(1,2,3)` |
| `vec3` | `x, y, z` | 3-vector. Accepts coordinates or vector parts. | `vec3(1,2,3)` |
| `vector4` | `x, y, z, w` | 4-vector. Missing parts default to zero after multiple arguments. | `vector4(1,2,3,4)` |
| `vec4` | `x, y, z, w` | 4-vector. Missing parts default to zero after multiple arguments. | `vec4(1,2,3,4)` |
| `vec` | `...` | Vector dimension from argument count clamped to 2–4. | `vec(1,2)` |
| `type` | `value` | Type string, including vector2, vector3 or vector4. | `type(vec2(1,2))` |
| `dot` | `a, b` | Scalar dot product (missing z,w treated as zero). | `dot(a,b)` |
| `norm` | `v` | Unit vector or unchanged zero vector. | `norm(v)` |
| `cross` | `a, b` | 3-vector cross product; needs x,y,z. | `cross(a,b)` |

### Server players

| Function | Arguments | Result and limits | Example |
|---|---|---|---|
| `GetPlayers` | none | List of player IDs as strings. | `GetPlayers()` |
| `GetNumPlayerIndices` | none | Player count. | `GetNumPlayerIndices()` |
| `GetPlayerFromIndex` | `i` | String ID or nil, zero-based. | `GetPlayerFromIndex(0)` |
| `GetPlayerName` | `id` | Name or nil. | `GetPlayerName(id)` |
| `GetPlayerIdentifiers` | `id` | Array with license-prefixed key or empty. Keep private. | `GetPlayerIdentifiers(id)` |
| `GetNumPlayerIdentifiers` | `id` | Zero or one. | `GetNumPlayerIdentifiers(id)` |
| `GetPlayerIdentifier` | `id, i?` | Identifier or nil, index defaults to 0. | `GetPlayerIdentifier(id,0)` |
| `GetPlayerIdentifierByType` | `id, kind` | Identifier or nil; only license available. | `GetPlayerIdentifierByType(id,"license")` |
| `GetPlayerEndpoint` | `id` | Always empty string. | `GetPlayerEndpoint(id)` |
| `GetPlayerPing` | `id` | Always zero. | `GetPlayerPing(id)` |
| `DropPlayer` | `id, why?` | Boolean kick result. | `DropPlayer(id,"Session ended")` |
| `IsPlayerAceAllowed` | `id, permission?` | Admin boolean only, permission ignored. Use numeric player IDs. | `IsPlayerAceAllowed(id,"count")` |
| `IsPrincipalAceAllowed` | `...` | Always false. | `IsPrincipalAceAllowed("group","count")` |
| `GetPlayerPed` | `id` | Synthetic player handle or zero. | `GetPlayerPed(id)` |
| `DoesEntityExist` | `e` | Boolean for synthetic player handles only. | `DoesEntityExist(e)` |
| `GetEntityCoords` | `e` | Position vector3, zero vector if unknown. | `GetEntityCoords(e)` |

### Client players and local marks

| Function | Arguments | Result and limits | Example |
|---|---|---|---|
| `PlayerId` | none | Local ID or 0. | `PlayerId()` |
| `GetPlayerServerId` | `i` | Nonnegative index unchanged, else 0. | `GetPlayerServerId(i)` |
| `GetPlayerFromServerId` | `id` | Visible ID or −1 for a missing player. Pass valid unsigned IDs. | `GetPlayerFromServerId(id)` |
| `GetActivePlayers` | none | Visible numeric ID list including self when present. | `GetActivePlayers()` |
| `NetworkIsPlayerActive` | `i` | Boolean, player record exists. | `NetworkIsPlayerActive(i)` |
| `GetPlayerName` | `i` | Name or literal `**Invalid**`. | `GetPlayerName(i)` |
| `NetworkIsSessionStarted` | none | Boolean, local record exists. | `NetworkIsSessionStarted()` |
| `DecorRegister` | `name, kind` | Void. Stores local registration, no replication. | `DecorRegister("active",2)` |
| `DecorIsRegisteredAsType` | `name, kind` | Boolean equality with registered kind. | `DecorIsRegisteredAsType("active",2)` |
| `DecorExistOn` | `e, name` | Boolean local mark present. | `DecorExistOn(e,"active")` |
| `DecorRemove` | `e, name` | Always true. Deletes local mark if present. | `DecorRemove(e,"active")` |
| `DecorSetBool` | `e, name, value` | Boolean success for registered name and nonzero entity. No type enforcement. | `DecorSetBool(e,"active",true)` |
| `DecorSetInt` | `e, name, value` | Boolean success, same local restrictions. | `DecorSetInt(e,"n",1)` |
| `DecorSetFloat` | `e, name, value` | Boolean success, same local restrictions. | `DecorSetFloat(e,"n",1)` |
| `DecorGetBool` | `e, name` | Stored value, default false. | `DecorGetBool(e,"active")` |
| `DecorGetInt` | `e, name` | Stored value, default 0. | `DecorGetInt(e,"n")` |
| `DecorGetFloat` | `e, name` | Stored value, default 0. | `DecorGetFloat(e,"n")` |

### Client pages and notices

With a page, native NUI limits and focus calls apply. Without one, message sends return false, callback registration and focus changes do nothing, `IsNuiFocused` returns false. Don't assume `IsNuiReady` or the uppercase callback-type alias exists without a page.

| Function | Arguments | Result and limits | Example |
|---|---|---|---|
| `SendNUIMessage` | `value` | Cleaned value to native page send; boolean and optional error. | `SendNUIMessage({open=true})` |
| `SendNuiMessage` | `text` | Decode JSON then send; boolean and optional error. | `SendNuiMessage('{"open":true}')` |
| `RegisterNUICallback` | `name, fn` | Void. Callback coroutine receives data and reply function; nil reply becomes empty table. | `RegisterNUICallback("ok",fn)` |
| `RegisterNuiCallback` | `name, fn` | Void. Callback coroutine receives data and reply function; nil reply becomes empty table. | `RegisterNuiCallback("ok",fn)` |
| `RegisterNuiCallbackType` | `name` | Void. Route to `__cfx_nui:` plus name. | `RegisterNuiCallbackType("ok")` |
| `RegisterNUICallbackType` | `name` | Void. Route to `__cfx_nui:` plus name. | `RegisterNUICallbackType("ok")` |
| `SetNotificationTextEntry` | `...` | Void. Reset notice buffer; arguments ignored. | `SetNotificationTextEntry("STRING")` |
| `BeginTextCommandThefeedPost` | `...` | Void. Reset notice buffer; arguments ignored. | `BeginTextCommandThefeedPost("STRING")` |
| `BeginTextCommandDisplayHelp` | `...` | Void. Reset notice buffer; arguments ignored. | `BeginTextCommandDisplayHelp("STRING")` |
| `SetTextComponentFormat` | `...` | Void. Reset notice buffer; arguments ignored. | `SetTextComponentFormat("STRING")` |
| `BeginTextCommandPrint` | `...` | Void. Reset notice buffer; arguments ignored. | `BeginTextCommandPrint("STRING")` |
| `AddTextComponentSubstringPlayerName` | `text` | Void. Append string form; no label lookup. | `AddTextComponentSubstringPlayerName("Ready")` |
| `AddTextComponentString` | `text` | Void. Append string form; no label lookup. | `AddTextComponentString("Ready")` |
| `AddTextComponentSubstringTextLabel` | `text` | Void. Append string form; no label lookup. | `AddTextComponentSubstringTextLabel("Ready")` |
| `AddTextComponentInteger` | `n` | Void. Append string form. | `AddTextComponentInteger(3)` |
| `DrawNotification` | `...` | Void. Flush plain notice, 5 seconds. Repeats within 3 seconds suppressed. | `DrawNotification()` |
| `EndTextCommandThefeedPostTicker` | `...` | Void. Flush plain notice, 5 seconds. Repeats within 3 seconds suppressed. | `EndTextCommandThefeedPostTicker()` |
| `EndTextCommandThefeedPostMessagetext` | `...` | Void. Flush plain notice, 5 seconds. Repeats within 3 seconds suppressed. | `EndTextCommandThefeedPostMessagetext()` |
| `EndTextCommandDisplayHelp` | `...` | Void. Same but 4 seconds. | `EndTextCommandDisplayHelp()` |
| `DisplayHelpTextFromStringLabel` | `...` | Void. Same but 4 seconds. | `DisplayHelpTextFromStringLabel()` |
| `EndTextCommandPrint` | `ms` | Void. Flush with `ui.notify` duration limits. | `EndTextCommandPrint(2000)` |
| `SetTextEntry` | `...` | Void. Clears buffer without drawing. | `SetTextEntry()` |
| `BeginTextCommandDisplayText` | `...` | Void. Clears buffer without drawing. | `BeginTextCommandDisplayText()` |
| `DrawText` | `...` | Void. Clears buffer without drawing. | `DrawText()` |
| `EndTextCommandDisplayText` | `...` | Void. Clears buffer without drawing. | `EndTextCommandDisplayText()` |
| `SetTextFont` | `...` | Void. Formatting stub; all arguments ignored. | `SetTextFont()` |
| `SetTextProportional` | `...` | Void. Formatting stub; all arguments ignored. | `SetTextProportional()` |
| `SetTextScale` | `...` | Void. Formatting stub; all arguments ignored. | `SetTextScale()` |
| `SetTextColour` | `...` | Void. Formatting stub; all arguments ignored. | `SetTextColour()` |
| `SetTextDropShadow` | `...` | Void. Formatting stub; all arguments ignored. | `SetTextDropShadow()` |
| `SetTextEdge` | `...` | Void. Formatting stub; all arguments ignored. | `SetTextEdge()` |
| `SetTextCentre` | `...` | Void. Formatting stub; all arguments ignored. | `SetTextCentre()` |
| `SetTextOutline` | `...` | Void. Formatting stub; all arguments ignored. | `SetTextOutline()` |
| `SetTextDropshadow` | `...` | Void. Formatting stub; all arguments ignored. | `SetTextDropshadow()` |
| `SetTextWrap` | `...` | Void. Formatting stub; all arguments ignored. | `SetTextWrap()` |
| `SetTextRightJustify` | `...` | Void. Formatting stub; all arguments ignored. | `SetTextRightJustify()` |
| `SetTextJustification` | `...` | Void. Formatting stub; all arguments ignored. | `SetTextJustification()` |

### Client game queries

Only with the [client game bindings](../../mods/sixm/src/fivem.rs). Use returned local handles, not server object IDs. `e` is an entity, `p` a ped, `v` a vehicle, `m` a model token. No more than 4096 entity handles at once. Missing handles generally yield zero, false or zero vectors. Check existence before interpreting a result.

| Function | Arguments | Result and limits | Example |
|---|---|---|---|
| `PlayerPedId` | none | Own ped handle or 0. | `PlayerPedId()` |
| `GetPlayerPed` | `id` | Ped handle or 0; negative ID means self. | `GetPlayerPed(id)` |
| `IsPedAPlayer` | `p` | Boolean, recognised player ped. | `IsPedAPlayer(p)` |
| `NetworkGetPlayerIndexFromPed` | `p` | Player ID or −1. | `NetworkGetPlayerIndexFromPed(p)` |
| `DoesEntityExist` | `e` | Boolean local handle valid. | `DoesEntityExist(e)` |
| `IsEntityAVehicle` | `e` | Boolean test for named entity type. | `IsEntityAVehicle(e)` |
| `IsEntityAPed` | `e` | Boolean test for named entity type. | `IsEntityAPed(e)` |
| `IsEntityAnObject` | `e` | Boolean test for named entity type. | `IsEntityAnObject(e)` |
| `GetEntityType` | `e` | Type number: 0 missing, 1 ped, 2 vehicle, 3 other. | `GetEntityType(e)` |
| `GetEntityCoords` | `e, ignored?` | World position vector3. | `GetEntityCoords(e,false)` |
| `GetEntityHeading` | `e` | Heading degrees in [0,360). | `GetEntityHeading(e)` |
| `GetEntityRotation` | `e, ignored?` | Degree vector3, fixed rotation order 2. | `GetEntityRotation(e,2)` |
| `GetEntityPitch` | `e` | Rotation x in degrees. | `GetEntityPitch(e)` |
| `GetEntityRoll` | `e` | Rotation y in degrees. | `GetEntityRoll(e)` |
| `GetEntitySpeed` | `e` | Scalar game speed. | `GetEntitySpeed(e)` |
| `GetEntityVelocity` | `e` | Velocity vector3. | `GetEntityVelocity(e)` |
| `GetEntityForwardVector` | `e` | Forward vector3. | `GetEntityForwardVector(e)` |
| `GetEntityHealth` | `e` | Integer health. | `GetEntityHealth(e)` |
| `IsEntityDead` | `e, ignored?` | Boolean dead flag. | `IsEntityDead(e,false)` |
| `GetEntityModel` | `e` | Numeric low-53-bit token, not full model hash. | `GetEntityModel(e)` |
| `GetOffsetFromEntityInWorldCoords` | `e, x, y, z` | World vector3 from local offset; each component finite and below 100000 in magnitude. | `GetOffsetFromEntityInWorldCoords(e,0,1,0)` |
| `HasEntityClearLosToEntity` | `a, b, flags?` | Boolean visibility, flags default 17. | `HasEntityClearLosToEntity(a,b,17)` |
| `GetModelDimensions` | `m` | Two vector3 bounds. Use a token returned by this VM. | `GetModelDimensions(m)` |
| `IsThisModelABoat` | `m` | Boolean model test. Unknown tokens return false. | `IsThisModelABoat(m)` |
| `IsThisModelACar` | `m` | Boolean model test. Unknown tokens return false. | `IsThisModelACar(m)` |
| `IsThisModelAHeli` | `m` | Boolean model test. Unknown tokens return false. | `IsThisModelAHeli(m)` |
| `IsThisModelAPlane` | `m` | Boolean model test. Unknown tokens return false. | `IsThisModelAPlane(m)` |
| `IsThisModelAJetski` | `m` | Boolean model test. Unknown tokens return false. | `IsThisModelAJetski(m)` |
| `IsModelAVehicle` | `m` | Boolean model test. Unknown tokens return false. | `IsModelAVehicle(m)` |
| `IsPedInAnyVehicle` | `p, ignored?` | Boolean, currently riding. | `IsPedInAnyVehicle(p,false)` |
| `GetVehiclePedIsIn` | `p, ignored?` | Current vehicle handle or 0, no last vehicle lookup. | `GetVehiclePedIsIn(p,false)` |
| `GetVehiclePedIsUsing` | `p` | Vehicle in use or 0. | `GetVehiclePedIsUsing(p)` |
| `GetVehiclePedIsEntering` | `p` | Vehicle being entered or 0. | `GetVehiclePedIsEntering(p)` |
| `IsPedGettingIntoAVehicle` | `p` | Boolean entry in progress. | `IsPedGettingIntoAVehicle(p)` |
| `GetPedInVehicleSeat` | `v, seat` | Ped handle or 0. Driver −1; passengers from 0. | `GetPedInVehicleSeat(v,-1)` |
| `IsVehicleSeatFree` | `v, seat` | Boolean; invalid seats false. | `IsVehicleSeatFree(v,0)` |
| `GetVehicleMaxNumberOfPassengers` | `v` | Passenger capacity clamped 0–15. | `GetVehicleMaxNumberOfPassengers(v)` |
| `GetVehicleClass` | `v` | List estimate, unknown model 1, no model 0. | `GetVehicleClass(v)` |
| `GetVehicleNumberPlateText` | `v` | Fixed empty string. | `GetVehicleNumberPlateText(v)` |
| `GetVehicleNumberPlateTextIndex` | `v` | Fixed 0. | `GetVehicleNumberPlateTextIndex(v)` |
| `IsVehiclePreviouslyOwnedByPlayer` | `v` | Fixed false. | `IsVehiclePreviouslyOwnedByPlayer(v)` |
| `IsPauseMenuActive` | none | Boolean title overlay state. | `IsPauseMenuActive()` |
| `GetGamePool` | `name` | Handle list within 424 m for CVehicle or CPed. CObject and unknown pools empty. | `GetGamePool("CPed")` |
| `FindFirstVehicle` | none | Snapshot cursor and first handle or 0. Object pool empty. | `FindFirstVehicle()` |
| `FindFirstPed` | none | Snapshot cursor and first handle or 0. Object pool empty. | `FindFirstPed()` |
| `FindFirstObject` | none | Snapshot cursor and first handle or 0. Object pool empty. | `FindFirstObject()` |
| `FindNextVehicle` | `h` | Boolean and next handle, false and 0 when exhausted. | `FindNextVehicle(h)` |
| `FindNextPed` | `h` | Boolean and next handle, false and 0 when exhausted. | `FindNextPed(h)` |
| `FindNextObject` | `h` | Boolean and next handle, false and 0 when exhausted. | `FindNextObject(h)` |
| `EndFindVehicle` | `h` | Void. Discard cursor. | `EndFindVehicle(h)` |
| `EndFindPed` | `h` | Void. Discard cursor. | `EndFindPed(h)` |
| `EndFindObject` | `h` | Void. Discard cursor. | `EndFindObject(h)` |

All five shape calls use the same approximate search, **including the radius slot**. Maximum segment length 1000; radius clamped 0–50 plus 1 unit tolerance. Mask bit 2 selects vehicles, 4 or 8 peds, −1 both. Optional requesting entity is excluded and adds a visibility check. Only the first eight candidates along the segment are considered. Not terrain collision. Read results promptly: adding a test when 64 are pending clears them.

| Function | Arguments | Result and limits | Example |
|---|---|---|---|
| `StartShapeTestCapsule` | `x1,y1,z1,x2,y2,z2,radius,mask,e?` | Single-use numeric result ID; extra arguments ignored. | `StartShapeTestCapsule(0,0,0,0,10,0,1,2,e)` |
| `StartShapeTestSweptSphere` | `x1,y1,z1,x2,y2,z2,radius,mask,e?` | Single-use numeric result ID; extra arguments ignored. | `StartShapeTestSweptSphere(0,0,0,0,10,0,1,2,e)` |
| `StartExpensiveSynchronousShapeTestLosProbe` | `x1,y1,z1,x2,y2,z2,radius,mask,e?` | Single-use numeric result ID; extra arguments ignored. | `StartExpensiveSynchronousShapeTestLosProbe(0,0,0,0,10,0,1,2,e)` |
| `StartShapeTestRay` | `x1,y1,z1,x2,y2,z2,radius,mask,e?` | Single-use numeric result ID; extra arguments ignored. | `StartShapeTestRay(0,0,0,0,10,0,1,2,e)` |
| `StartShapeTestLosProbe` | `x1,y1,z1,x2,y2,z2,radius,mask,e?` | Single-use numeric result ID; extra arguments ignored. | `StartShapeTestLosProbe(0,0,0,0,10,0,1,2,e)` |
| `GetShapeTestResult` | `ray` | Consumes ID. State (2 complete, 0 missing), hit integer 0/1, position vector3, fixed up vector, entity or 0. | `GetShapeTestResult(ray)` |
