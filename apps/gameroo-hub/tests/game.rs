//! The game servers' routes end to end: a hub on this machine, asked as
//! `sixm-server` asks it (`larp_net::game_api`), with accounts made and keys
//! linked as the launcher does.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gameroo_channel::account::link_message;
use gameroo_hub::{Config, serve};
use larp_net::Identity;
use larp_net::game_api::{self, call, headers, nonce};
use serde_json::{Value, json};

struct Hub {
    url: String,
    dir: PathBuf,
    /// An official server's key (in `extra_server_keys`).
    server: Identity,
}

fn start(name: &str) -> Hub {
    let dir = std::env::temp_dir().join(format!("gameroo-game-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let server = Identity::generate().unwrap();
    let config = Config {
        bind: "127.0.0.1:0".into(),
        data_dir: dir.join("data"),
        name: "GameRoo Test".into(),
        release_key: Identity::generate().unwrap().public_hex(),
        admin_token_sha256: gameroo_channel::sha256_hex(b"x"),
        trusted_proxy: Some("127.0.0.1".into()),
        extra_server_keys: vec![server.public_hex()],
        max_file_mib: 1,
        accounts: true,
        registration_open: true,
        source: None,
        community_webhook: None,
        supporter: None,
        email: None,
        addons: None,
    };
    let at = serve::spawn(config).unwrap();
    Hub { url: format!("http://{at}"), dir, server }
}

fn new_ip() -> String {
    static N: AtomicU32 = AtomicU32::new(1);
    format!("2001:db8:1:{:x}::1", N.fetch_add(1, Ordering::Relaxed))
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().http_status_as_error(false).build().into()
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

/// A player's request, as the launcher makes it: status and answer.
fn player(hub: &Hub, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> (u16, Value) {
    let url = format!("{}{path}", hub.url);
    let a = agent();
    let ip = new_ip();
    let auth = token.map(|t| format!("Bearer {t}"));
    let mut r = match method {
        "GET" | "DELETE" => {
            let mut req = if method == "GET" { a.get(&url) } else { a.delete(&url) };
            req = req.header("X-Forwarded-For", &ip);
            if let Some(t) = &auth {
                req = req.header("Authorization", t);
            }
            req.call().unwrap()
        }
        _ => {
            let mut req = a.post(&url).header("X-Forwarded-For", &ip).header("Content-Type", "application/json");
            if let Some(t) = &auth {
                req = req.header("Authorization", t);
            }
            req.send(body.unwrap_or(Value::Null).to_string().as_bytes()).unwrap()
        }
    };
    let text = r.body_mut().read_to_string().unwrap_or_default();
    (r.status().as_u16(), serde_json::from_str(&text).unwrap_or(Value::Null))
}

/// A new account with `key` linked: its token and id.
fn account(hub: &Hub, name: &str, key: &Identity) -> (String, String) {
    let (s, v) = player(hub, "POST", "/v1/auth/register", None, Some(json!({ "display_name": name, "email": format!("{}@example.com", name.to_lowercase()), "password": "correct horse battery" })));
    assert_eq!(s, 201, "{v}");
    let token = v["token"].as_str().unwrap().to_owned();
    let id = v["user"]["id"].as_i64().unwrap();
    let (_, c) = player(hub, "GET", "/v1/me/key-challenge", Some(&token), None);
    let challenge = c["challenge"].as_str().unwrap();
    let sig = key.sign_hex(&link_message(id, challenge));
    let (s, v) = player(hub, "POST", "/v1/me/keys", Some(&token), Some(json!({ "key": key.public_hex(), "challenge": challenge, "sig": sig })));
    assert_eq!(s, 200, "{v}");
    (token, id.to_string())
}

/// A game server's request, signed by `who`: status and answer.
fn game(hub: &Hub, who: &Identity, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let body = body.map(|b| b.to_string());
    let a = call(&hub.url, who, method, path, body.as_deref().map(str::as_bytes), Duration::from_secs(10)).unwrap();
    (a.status, serde_json::from_str(&a.body).unwrap_or(Value::Null))
}

/// A request with headers made by hand (old times, replays, forgeries).
fn raw(hub: &Hub, method: &str, path: &str, signed: &[(&str, String)], body: &[u8]) -> u16 {
    let url = format!("{}{path}", hub.url);
    let a = agent();
    let r = if method == "GET" {
        let mut req = a.get(&url);
        for (k, v) in signed {
            req = req.header(*k, v);
        }
        req.call()
    } else {
        let mut req = if method == "PUT" { a.put(&url) } else { a.post(&url) };
        for (k, v) in signed {
            req = req.header(*k, v);
        }
        req.send(body)
    };
    r.unwrap().status().as_u16()
}

#[test]
fn a_server_looks_players_up() {
    let hub = start("lookup");
    let alice = Identity::generate().unwrap();
    let nobody = Identity::generate().unwrap();
    let (_, id) = account(&hub, "Alice", &alice);
    let (s, v) = game(&hub, &hub.server, "POST", "/v1/game/lookup", Some(json!({ "keys": [alice.public_hex().to_uppercase(), nobody.public_hex()] })));
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["players"][alice.public_hex()], json!({ "account": id, "display_name": "Alice", "admin": false, "tier_bonus": 0 }));
    assert_eq!(v["players"][nobody.public_hex()], Value::Null);
    assert!(!v.to_string().contains("example.com"), "never the email");

    // Bad bodies.
    assert_eq!(game(&hub, &hub.server, "POST", "/v1/game/lookup", Some(json!({ "keys": ["nope"] }))).0, 400);
    let many: Vec<String> = (0..65).map(|i| format!("{i:064x}")).collect();
    assert_eq!(game(&hub, &hub.server, "POST", "/v1/game/lookup", Some(json!({ "keys": many }))).0, 400);
    assert_eq!(game(&hub, &hub.server, "POST", "/v1/game/lookup", Some(json!({ "players": [] }))).0, 400);
}

#[test]
fn only_official_servers_signing_on_time_and_once() {
    let hub = start("auth");
    let body = json!({ "keys": [] }).to_string();
    let path = "/v1/game/lookup";
    // Unsigned.
    assert_eq!(raw(&hub, "POST", path, &[], body.as_bytes()), 401);
    // A key that is not on the list.
    let stranger = Identity::generate().unwrap();
    assert_eq!(game(&hub, &stranger, "POST", path, Some(json!({ "keys": [] }))).0, 403);
    // Signed for another body, path or method: refused.
    let n = nonce().unwrap();
    let h = headers(&hub.server, now(), &n, "POST", path, b"{\"keys\":[\"x\"]}");
    assert_eq!(raw(&hub, "POST", path, &h, body.as_bytes()), 401);
    let h = headers(&hub.server, now(), &nonce().unwrap(), "POST", "/v1/game/other", body.as_bytes());
    assert_eq!(raw(&hub, "POST", path, &h, body.as_bytes()), 401);
    // Another key's signature under this key's name.
    let mut h = headers(&stranger, now(), &nonce().unwrap(), "POST", path, body.as_bytes());
    h[0].1 = hub.server.public_hex();
    assert_eq!(raw(&hub, "POST", path, &h, body.as_bytes()), 401);
    // The clock: 5 minutes either way.
    let h = headers(&hub.server, now() - 400, &nonce().unwrap(), "POST", path, body.as_bytes());
    assert_eq!(raw(&hub, "POST", path, &h, body.as_bytes()), 400);
    let h = headers(&hub.server, now() + 400, &nonce().unwrap(), "POST", path, body.as_bytes());
    assert_eq!(raw(&hub, "POST", path, &h, body.as_bytes()), 400);
    let h = headers(&hub.server, now() - 200, &nonce().unwrap(), "POST", path, body.as_bytes());
    assert_eq!(raw(&hub, "POST", path, &h, body.as_bytes()), 200);
    // A request played again: once only.
    let h = headers(&hub.server, now(), &nonce().unwrap(), "POST", path, body.as_bytes());
    assert_eq!(raw(&hub, "POST", path, &h, body.as_bytes()), 200);
    assert_eq!(raw(&hub, "POST", path, &h, body.as_bytes()), 401);
    // The signed headers' names are the ones larp_net sends.
    assert_eq!(h.iter().map(|(k, _)| *k).collect::<Vec<_>>(), [game_api::KEY, game_api::TIME, game_api::NONCE, game_api::SIG]);
}

#[test]
fn profiles_are_written_in_turn() {
    let hub = start("profile");
    let bob = Identity::generate().unwrap();
    let (_, id) = account(&hub, "Bob", &bob);
    let path = format!("/v1/game/profile/{id}");
    // Nothing yet.
    assert_eq!(game(&hub, &hub.server, "GET", &path, None), (200, json!({ "data": {}, "version": 0 })));
    let (s, v) = game(&hub, &hub.server, "PUT", &path, Some(json!({ "data": { "level": 3, "credits": 120 }, "version": 0 })));
    assert_eq!((s, v), (200, json!({ "version": 1 })));
    assert_eq!(game(&hub, &hub.server, "GET", &path, None).1, json!({ "data": { "level": 3, "credits": 120 }, "version": 1 }));

    // Another server (EU) writes from version 1; this one, still at 1, is refused with what is there.
    let eu = Identity::generate().unwrap();
    assert_eq!(game(&hub, &eu, "GET", &path, None).0, 403, "not an official server yet");
    assert_eq!(game(&hub, &hub.server, "PUT", &path, Some(json!({ "data": { "level": 4 }, "version": 1 }))).1, json!({ "version": 2 }));
    let (s, v) = game(&hub, &hub.server, "PUT", &path, Some(json!({ "data": { "level": 9 }, "version": 1 })));
    assert_eq!(s, 409);
    assert_eq!((&v["data"], &v["version"]), (&json!({ "level": 4 }), &json!(2)));

    // Only an object, at most 64 KiB.
    assert_eq!(game(&hub, &hub.server, "PUT", &path, Some(json!({ "data": [1, 2], "version": 2 }))).0, 400);
    assert_eq!(game(&hub, &hub.server, "PUT", &path, Some(json!({ "data": { "x": 1 } }))).0, 400, "no version");
    let big = "x".repeat(64 * 1024);
    assert_eq!(game(&hub, &hub.server, "PUT", &path, Some(json!({ "data": { "x": big }, "version": 2 }))).0, 413);
    let huge = "x".repeat(200 * 1024);
    assert_eq!(game(&hub, &hub.server, "PUT", &path, Some(json!({ "data": { "x": huge }, "version": 2 }))).0, 413, "the body limit");
    assert_eq!(game(&hub, &hub.server, "GET", &path, None).1["version"], 2, "nothing written");

    // No such account.
    assert_eq!(game(&hub, &hub.server, "GET", "/v1/game/profile/999999", None).0, 404);
    assert_eq!(game(&hub, &hub.server, "GET", "/v1/game/profile/abc", None).0, 404);
    assert_eq!(game(&hub, &hub.server, "PUT", "/v1/game/profile/999999", Some(json!({ "data": {}, "version": 0 }))).0, 404);
}

#[test]
fn disabled_accounts_unlinked_keys_and_the_admin() {
    let hub = start("admin");
    let carol = Identity::generate().unwrap();
    let (_, id) = account(&hub, "Carol", &carol);
    let path = format!("/v1/game/profile/{id}");
    assert_eq!(game(&hub, &hub.server, "PUT", &path, Some(json!({ "data": { "level": 7, "credits": 50 }, "version": 0 }))).0, 200);

    let toml = hub.dir.join("hub.toml");
    std::fs::write(&toml, format!("data_dir = \"data\"\nrelease_key = \"{}\"\nadmin_token_sha256 = \"{}\"\n", "a".repeat(64), "b".repeat(64))).unwrap();
    let cli = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_gameroo-hub")).arg("user").arg("--config").arg(&toml).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };
    let shown = cli(&["show", "carol"]);
    assert!(shown.contains("profile   version 1") && shown.contains("level 7, credits 50"), "{shown}");

    // Disabled: no account for its key, no profile.
    cli(&["disable", "carol"]);
    let lookup = || game(&hub, &hub.server, "POST", "/v1/game/lookup", Some(json!({ "keys": [carol.public_hex()] }))).1["players"][carol.public_hex()].clone();
    assert_eq!(lookup(), Value::Null);
    assert_eq!(game(&hub, &hub.server, "GET", &path, None).0, 404);
    assert_eq!(game(&hub, &hub.server, "PUT", &path, Some(json!({ "data": {}, "version": 1 }))).0, 404);
    cli(&["enable", "carol"]);
    assert_eq!(lookup()["account"], id.as_str());
    // Disabling ended the sessions: signed in again.
    let (s, v) = player(&hub, "POST", "/v1/auth/login", None, Some(json!({ "login": "carol", "password": "correct horse battery" })));
    assert_eq!(s, 200, "{v}");
    let token = v["token"].as_str().unwrap().to_owned();

    // A reset empties it; a server holding version 1 can't write it back.
    assert!(cli(&["reset-profile", "carol"]).contains("emptied"));
    assert_eq!(game(&hub, &hub.server, "GET", &path, None).1, json!({ "data": {}, "version": 2 }));
    assert_eq!(game(&hub, &hub.server, "PUT", &path, Some(json!({ "data": { "level": 7 }, "version": 1 }))).0, 409);

    // The launcher unlinks its PC's key on sign-out: the player is a guest there.
    let key = carol.public_hex();
    assert_eq!(player(&hub, "DELETE", &format!("/v1/me/keys/{key}"), None, None).0, 401);
    assert_eq!(player(&hub, "DELETE", "/v1/me/keys/nope", Some(&token), None).0, 400);
    let (s, me) = player(&hub, "DELETE", &format!("/v1/me/keys/{}", key.to_uppercase()), Some(&token), None);
    assert_eq!((s, &me["linked_keys"]), (200, &json!([])));
    assert_eq!(player(&hub, "DELETE", &format!("/v1/me/keys/{key}"), Some(&token), None).0, 404, "not linked now");
    assert_eq!(lookup(), Value::Null);
    assert_eq!(player(&hub, "GET", &format!("/v1/players/{key}"), None, None).0, 404);
    // The progress stays with the account.
    assert_eq!(game(&hub, &hub.server, "GET", &path, None).1["version"], 2);
}

/// A player's queue request with its ticket: status and answer.
fn place(hub: &Hub, method: &str, ticket: &str) -> (u16, Value) {
    let url = format!("{}/v1/queue/place", hub.url);
    let a = agent();
    let req = if method == "GET" { a.get(&url) } else { a.delete(&url) };
    let mut r = req.header("X-Forwarded-For", &new_ip()).header("x-gameroo-ticket", ticket).call().unwrap();
    let text = r.body_mut().read_to_string().unwrap_or_default();
    (r.status().as_u16(), serde_json::from_str(&text).unwrap_or(Value::Null))
}

/// `who` asks for a place in `server`'s queue, as the launcher does.
fn queue(hub: &Hub, server: &str, who: &Identity) -> (u16, Value) {
    let (key, time) = (who.public_hex(), now());
    let sig = who.sign_hex(&gameroo_channel::account::queue_message(server, &key, time));
    player(hub, "POST", &format!("/v1/queue/{server}"), None, Some(json!({ "key": key, "time": time, "sig": sig })))
}

#[test]
fn players_queue_by_tier_and_the_server_lets_them_in() {
    let hub = start("queue");
    let server = hub.server.public_hex();
    let (guest, low, high) = (Identity::generate().unwrap(), Identity::generate().unwrap(), Identity::generate().unwrap());
    account(&hub, "Lowe", &low);
    let (_, high_id) = account(&hub, "Hyatt", &high);
    let wrote = game(&hub, &hub.server, "PUT", &format!("/v1/game/profile/{high_id}"), Some(json!({ "data": { "level": 42 }, "version": 0 })));
    assert_eq!(wrote.0, 200, "{}", wrote.1);

    // Not while the server is offline, nor for a key that isn't a server's.
    assert_eq!(queue(&hub, &server, &guest).0, 409);
    assert_eq!(queue(&hub, &"c".repeat(64), &guest).0, 404);
    let listing = larp_net::list::Listing { name: "Test".into(), port: 30120, max_players: 2, fingerprint: "b".repeat(64), version: 6, ..Default::default() };
    let beat = larp_net::list::beat_body(&hub.server, &listing, now()).unwrap();
    let r = agent().post(&format!("{}/api/heartbeat", hub.url)).header("Content-Type", "application/json").send(beat.as_bytes()).unwrap();
    assert_eq!(r.status().as_u16(), 200);

    // The key signs for this server and this time.
    let (key, time) = (guest.public_hex(), now());
    let join = |sig: String, time: u64| player(&hub, "POST", &format!("/v1/queue/{server}"), None, Some(json!({ "key": key, "time": time, "sig": sig }))).0;
    assert_eq!(join(low.sign_hex(&gameroo_channel::account::queue_message(&server, &key, time)), time), 401, "another key's signature");
    assert_eq!(join(guest.sign_hex(&gameroo_channel::account::queue_message(&"c".repeat(64), &key, time)), time), 401, "signed for another server");
    assert_eq!(join(guest.sign_hex(&gameroo_channel::account::queue_message(&server, &key, time - 900)), time - 900), 400, "an old time");

    // A guest, a new account, then a level 42 one: the order is the other way round.
    let tickets: Vec<String> = [&guest, &low, &high]
        .iter()
        .map(|who| {
            let (s, v) = queue(&hub, &server, who);
            assert_eq!(s, 200, "{v}");
            v["ticket"].as_str().unwrap().to_owned()
        })
        .collect();
    let at = |i: usize| place(&hub, "GET", &tickets[i]).1;
    let (g, l, h) = (at(0), at(1), at(2));
    assert_eq!((&h["position"], &h["tier"], &h["guest"], &h["state"]), (&json!(1), &json!(4), &json!(false), &json!("waiting")));
    assert_eq!((&l["position"], &l["tier"], &l["of"]), (&json!(2), &json!(0), &json!(3)));
    assert_eq!((&g["position"], &g["guest"]), (&json!(3), &json!(true)));
    let (_, list) = player(&hub, "GET", "/v1/servers", None, None);
    assert_eq!((&list["servers"][0]["queued"], &list["servers"][0]["free"]), (&json!(3), &Value::Null));

    // Only an official server may ask; a full one lets nobody in.
    let ask = |free: u32, players: Vec<String>| game(&hub, &hub.server, "POST", "/v1/game/queue", Some(json!({ "free": free, "players": players })));
    assert_eq!(game(&hub, &Identity::generate().unwrap(), "POST", "/v1/game/queue", Some(json!({ "free": 1 }))).0, 403);
    let (s, v) = ask(0, vec![]);
    assert_eq!((s, &v["admit"], &v["queued"]), (200, &json!([]), &json!(3)));
    // A slot frees: the highest tier gets it, and keeps it until they join.
    let (_, v) = ask(1, vec![]);
    assert_eq!((&v["admit"][0]["key"], &v["admit"][0]["left"], &v["queued"], &v["hold"]), (&json!(high.public_hex()), &json!(180), &json!(2), &json!(180)));
    assert_eq!(at(2)["state"], json!("ready"));
    assert_eq!(ask(1, vec![]).1["admit"].as_array().unwrap().len(), 1, "the same slot, not a second one");
    let (_, list) = player(&hub, "GET", "/v1/servers", None, None);
    assert_eq!((&list["servers"][0]["queued"], &list["servers"][0]["free"]), (&json!(2), &json!(1)));
    // They joined: the place is gone and the next waits for a slot.
    let (_, v) = ask(0, vec![high.public_hex()]);
    assert_eq!((&v["admit"], &v["queued"]), (&json!([]), &json!(2)));
    assert_eq!(place(&hub, "GET", &tickets[2]).0, 404);
    assert_eq!(at(1)["position"], json!(1));
    // Leaving the queue.
    assert_eq!(place(&hub, "DELETE", &tickets[1]).1["left"], json!(true));
    assert_eq!(place(&hub, "GET", &tickets[1]).0, 404);
    assert_eq!(at(0)["position"], json!(1));
    assert_eq!(place(&hub, "GET", "not-a-ticket").0, 404);
    let _ = std::fs::remove_dir_all(&hub.dir);
}

#[test]
fn a_super_admin_orders_a_restart_and_the_server_gets_it_once() {
    let hub = start("orders");
    let server = hub.server.public_hex();
    let order = |token: Option<&str>, key: &str, word: &str| player(&hub, "POST", &format!("/v1/staff/servers/{key}/order"), token, Some(json!({ "order": word })));
    let ask = || game(&hub, &hub.server, "POST", "/v1/game/queue", Some(json!({ "free": 1, "players": [] }))).1;
    let (boss, boss_id) = account(&hub, "Boss", &Identity::generate().unwrap());
    let (pat, _) = account(&hub, "Pat", &Identity::generate().unwrap());

    // Nobody but a super admin, and only for a server that is online.
    assert_eq!(order(None, &server, "restart").0, 401);
    assert_eq!(order(Some(&boss), &server, "restart").0, 403);
    let db = gameroo_hub::accounts::Db::open(&gameroo_hub::accounts::db_path(&hub.dir.join("data"))).unwrap();
    db.set_super_admin(boss_id.parse().unwrap(), true, gameroo_hub::accounts::now()).unwrap();
    assert_eq!(order(Some(&pat), &server, "restart").0, 403, "another account");
    assert_eq!(order(Some(&boss), &server, "restart").0, 409, "the server is offline");
    let listing = larp_net::list::Listing { name: "Test".into(), port: 30120, max_players: 2, fingerprint: "b".repeat(64), version: 6, ..Default::default() };
    let beat = larp_net::list::beat_body(&hub.server, &listing, now()).unwrap();
    let r = agent().post(&format!("{}/api/heartbeat", hub.url)).header("Content-Type", "application/json").send(beat.as_bytes()).unwrap();
    assert_eq!(r.status().as_u16(), 200);
    assert_eq!(ask()["orders"], json!([]), "nothing ordered yet");
    assert_eq!(order(Some(&boss), &"c".repeat(64), "restart").0, 409, "no such server");
    assert_eq!(order(Some(&boss), &server, "stop gameroo").0, 400, "only the listed words");
    assert_eq!(player(&hub, "POST", &format!("/v1/staff/servers/{server}/order"), Some(&boss), Some(json!({ "do": "restart" }))).0, 400);

    // The order rides the server's next signed question, once.
    let (s, v) = order(Some(&boss), &server.to_uppercase(), "restart");
    assert_eq!((s, &v["ok"]), (200, &json!(true)), "{v}");
    assert_eq!(order(Some(&boss), &server, "restart_gameroo").0, 200);
    // Another server's key, were it official, would get none of it: a stranger gets 403.
    assert_eq!(game(&hub, &Identity::generate().unwrap(), "POST", "/v1/game/queue", Some(json!({ "free": 1 }))).0, 403);
    assert_eq!(ask()["orders"], json!(["restart", "restart_gameroo"]));
    assert_eq!(ask()["orders"], json!([]));
}

#[test]
fn only_an_admin_is_told_of_the_servers_outside_the_channel() {
    let hub = start("staff-servers");
    let (boss, boss_id) = account(&hub, "Boss", &Identity::generate().unwrap());
    let (pat, _) = account(&hub, "Pat", &Identity::generate().unwrap());
    let told = |token: &str| player(&hub, "GET", "/v1/me", Some(token), None).1["staff_servers"].clone();
    assert_eq!((told(&boss), told(&pat)), (json!([]), json!([])), "players are told of none");
    let db = gameroo_hub::accounts::Db::open(&gameroo_hub::accounts::db_path(&hub.dir.join("data"))).unwrap();
    let id: i64 = boss_id.parse().unwrap();
    db.set_role(id, gameroo_hub::accounts::Role::Mapper, now()).unwrap();
    assert_eq!(told(&boss), json!([]), "nor a map maker");
    db.set_role(id, gameroo_hub::accounts::Role::Admin, now()).unwrap();
    assert_eq!(told(&boss), json!([hub.server.public_hex()]), "an admin is");
    db.set_role(id, gameroo_hub::accounts::Role::SuperAdmin, now()).unwrap();
    assert_eq!(told(&boss), json!([hub.server.public_hex()]), "and a super admin");
    assert_eq!(told(&pat), json!([]));
}

#[test]
fn a_super_admin_sees_what_each_server_says_of_itself() {
    let hub = start("abouts");
    let server = hub.server.public_hex();
    let (boss, boss_id) = account(&hub, "Boss", &Identity::generate().unwrap());
    let seen = |token: Option<&str>| player(&hub, "GET", "/v1/staff/servers", token, None);
    assert_eq!(seen(None).0, 401);
    assert_eq!(seen(Some(&boss)).0, 403);
    let db = gameroo_hub::accounts::Db::open(&gameroo_hub::accounts::db_path(&hub.dir.join("data"))).unwrap();
    db.set_super_admin(boss_id.parse().unwrap(), true, gameroo_hub::accounts::now()).unwrap();
    // An older server says nothing of itself: no entry.
    assert_eq!(game(&hub, &hub.server, "POST", "/v1/game/queue", Some(json!({ "free": 1, "players": [] }))).0, 200);
    assert_eq!(seen(Some(&boss)), (200, json!({ "servers": {}, "keepers": {} })));
    let about = json!({ "build": 193, "commit": "unknown", "orders": true, "resources": { "gameroo": "0.35" }, "more": "ignored" });
    assert_eq!(game(&hub, &hub.server, "POST", "/v1/game/queue", Some(json!({ "free": 1, "players": [], "about": about }))).0, 200);
    let (s, v) = seen(Some(&boss));
    assert_eq!((s, &v["servers"][&server]), (200, &json!({ "build": 193, "commit": "unknown", "orders": true, "resources": { "gameroo": "0.35" } })), "{v}");
}

#[test]
fn a_keeper_gets_start_stop_and_rollback_once_and_only_while_it_answers() {
    let hub = start("keeper");
    let server = hub.server.public_hex();
    let order = |token: &str, word: &str| player(&hub, "POST", &format!("/v1/staff/servers/{server}/order"), Some(token), Some(json!({ "order": word })));
    let says = |previous: Value, running: bool| game(&hub, &hub.server, "POST", "/v1/game/keeper", Some(json!({ "name": "au1", "running": running, "gameroo": { "current": "0.35", "previous": previous }, "more": "<b>" })));
    let (boss, boss_id) = account(&hub, "Boss", &Identity::generate().unwrap());
    let db = gameroo_hub::accounts::Db::open(&gameroo_hub::accounts::db_path(&hub.dir.join("data"))).unwrap();
    db.set_super_admin(boss_id.parse().unwrap(), true, gameroo_hub::accounts::now()).unwrap();

    // No keeper has asked: nothing for one can be ordered, and a stopped server can't be restarted.
    assert_eq!(order(&boss, "start").0, 409);
    assert_eq!(order(&boss, "restart").0, 409, "the server is offline");
    // Only a server's key speaks as its keeper.
    assert_eq!(game(&hub, &Identity::generate().unwrap(), "POST", "/v1/game/keeper", Some(json!({ "running": true }))).0, 403);
    assert_eq!(says(Value::Null, false), (200, json!({ "orders": [] })));
    let (s, v) = player(&hub, "GET", "/v1/staff/servers", Some(&boss), None);
    assert_eq!((s, &v["keepers"][&server]), (200, &json!({ "name": "au1", "title": null, "running": false, "gameroo": { "current": "0.35", "previous": null }, "with": [] })), "{v}");

    // Start and stop go to the keeper, once, and never to the server itself.
    assert_eq!(order(&boss, "start").0, 200);
    assert_eq!(order(&boss, "stop").0, 200);
    assert_eq!(game(&hub, &hub.server, "POST", "/v1/game/queue", Some(json!({ "free": 1, "players": [] }))).1["orders"], json!([]));
    assert_eq!(says(Value::Null, false).1, json!({ "orders": ["start", "stop"] }));
    assert_eq!(says(Value::Null, true).1, json!({ "orders": [] }));
    // A rollback needs a version to go back to.
    let (s, v) = order(&boss, "rollback_gameroo");
    assert_eq!(s, 409, "{v}");
    assert_eq!(says(json!("0.32"), true).1, json!({ "orders": [] }));
    assert_eq!(order(&boss, "rollback_gameroo"), (200, json!({ "ok": true, "servers": 1 })));
    assert_eq!(says(json!("0.32"), true).1, json!({ "orders": ["rollback_gameroo"] }));
    assert_eq!(order(&boss, "format c:").0, 400);
}
