//! Accounts end to end: a hub on this machine, spoken to as the launcher
//! does. Each test client comes from an address of its own (through
//! `X-Forwarded-For`, believed from 127.0.0.1) unless the test is about the
//! per-address limits.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use gameroo_channel::account::link_message;
use gameroo_hub::{Config, accounts, serve};
use larp_net::Identity;
use serde_json::{Value, json};

struct Hub {
    url: String,
    data: PathBuf,
    dir: PathBuf,
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gameroo-accounts-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn config(data: PathBuf, accounts: bool, registration_open: bool) -> Config {
    Config {
        bind: "127.0.0.1:0".into(),
        data_dir: data,
        name: "GameRoo Test".into(),
        release_key: Identity::generate().unwrap().public_hex(),
        admin_token_sha256: gameroo_channel::sha256_hex(b"test-token"),
        trusted_proxy: Some("127.0.0.1".into()),
        extra_server_keys: Vec::new(),
        max_file_mib: 1,
        accounts,
        registration_open,
        source: None,
        community_webhook: None,
        supporter: None,
        email: None,
        addons: None,
    }
}

fn start_with(name: &str, accounts: bool, registration_open: bool) -> Hub {
    let dir = folder(name);
    let data = dir.join("data");
    let at = serve::spawn(config(data.clone(), accounts, registration_open)).unwrap();
    Hub { url: format!("http://{at}"), data, dir }
}

fn start(name: &str) -> Hub {
    start_with(name, true, true)
}

/// A new client address, from the documentation range (2001:db8::/32).
fn new_ip() -> String {
    static N: AtomicU32 = AtomicU32::new(1);
    // Each in its own /64: that is what the hub counts as one client.
    format!("2001:db8:{:x}::1", N.fetch_add(1, Ordering::Relaxed))
}

/// Status, `Retry-After`, and the JSON answer (Null if none).
fn call(method: &str, url: &str, ip: &str, token: Option<&str>, body: Option<&Value>) -> (u16, Option<String>, Value) {
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    let with = |mut req: ureq::RequestBuilder<ureq::typestate::WithBody>| {
        req = req.header("X-Forwarded-For", ip).header("Content-Type", "application/json");
        if let Some(t) = token {
            req = req.header("Authorization", &format!("Bearer {t}"));
        }
        req
    };
    let without = |mut req: ureq::RequestBuilder<ureq::typestate::WithoutBody>| {
        req = req.header("X-Forwarded-For", ip);
        if let Some(t) = token {
            req = req.header("Authorization", &format!("Bearer {t}"));
        }
        req
    };
    let res = match method {
        "POST" => with(agent.post(url)).send(body.map(Value::to_string).unwrap_or_default().as_bytes()),
        "PUT" => with(agent.put(url)).send(body.map(Value::to_string).unwrap_or_default().as_bytes()),
        "DELETE" => without(agent.delete(url)).call(),
        _ => without(agent.get(url)).call(),
    };
    let mut res = res.unwrap();
    let retry = res.headers().get("retry-after").map(|v| v.to_str().unwrap().to_owned());
    let text = res.body_mut().read_to_string().unwrap_or_default();
    (res.status().as_u16(), retry, serde_json::from_str(&text).unwrap_or(Value::Null))
}

impl Hub {
    fn post(&self, path: &str, token: Option<&str>, body: Value) -> (u16, Value) {
        let (s, _, v) = call("POST", &format!("{}{path}", self.url), &new_ip(), token, Some(&body));
        (s, v)
    }
    fn get(&self, path: &str, token: Option<&str>) -> (u16, Value) {
        let (s, _, v) = call("GET", &format!("{}{path}", self.url), &new_ip(), token, None);
        (s, v)
    }
    /// A new account: its token and id.
    fn register(&self, name: &str, email: &str, password: &str) -> (String, i64) {
        let (s, v) = self.post("/v1/auth/register", None, json!({ "display_name": name, "email": email, "password": password, "label": "test" }));
        assert_eq!(s, 201, "{v}");
        (v["token"].as_str().unwrap().to_owned(), v["user"]["id"].as_i64().unwrap())
    }
    fn login(&self, login: &str, password: &str) -> (u16, Value) {
        self.post("/v1/auth/login", None, json!({ "login": login, "password": password }))
    }
    fn token(&self, login: &str, password: &str) -> String {
        let (s, v) = self.login(login, password);
        assert_eq!(s, 200, "{v}");
        v["token"].as_str().unwrap().to_owned()
    }
    fn db(&self) -> accounts::Db {
        accounts::Db::open(&accounts::db_path(&self.data)).unwrap()
    }
}

const PW: &str = "correct horse battery";

#[test]
fn register_sign_in_and_out() {
    let hub = start("basics");
    let (token, id) = hub.register("  Roo Racer ", "Roo@Example.com", PW);
    assert_eq!(token.len(), 43, "32 bytes, base64url");
    let (s, me) = hub.get("/v1/me", Some(&token));
    assert_eq!(s, 200);
    assert_eq!(me["id"], id);
    assert_eq!(me["display_name"], "Roo Racer");
    assert_eq!(me["email"], "roo@example.com");
    assert_eq!(me["linked_keys"], json!([]));
    assert!(me["created"].as_u64().unwrap() > 0);

    // By email or by name, in any case.
    let by_email = hub.token("ROO@example.COM", PW);
    let by_name = hub.token("roo racer", PW);
    assert!(by_email != token && by_name != token);

    // The generic answer, whether or not the account exists.
    let (s, wrong) = hub.login("Roo Racer", "not the password");
    assert_eq!((s, wrong["error"].as_str()), (401, Some("Wrong email/name or password.")));
    let (s, nobody) = hub.login("nobody@example.com", PW);
    assert_eq!((s, &nobody["error"]), (401, &wrong["error"]));

    // Signing out ends that session only.
    assert_eq!(hub.post("/v1/auth/logout", Some(&token), json!({})).0, 200);
    assert_eq!(hub.get("/v1/me", Some(&token)).0, 401);
    assert_eq!(hub.get("/v1/me", Some(&by_name)).0, 200);
    assert_eq!(hub.get("/v1/me", None).0, 401);
    assert_eq!(hub.get("/v1/me", Some("made-up")).0, 401);

    // Tokens are kept only as hashes.
    drop(hub.db());
    let mut stored = std::fs::read(accounts::db_path(&hub.data)).unwrap();
    stored.extend(std::fs::read(hub.data.join("accounts.db-wal")).unwrap_or_default());
    assert!(!stored.windows(by_name.len()).any(|w| w == by_name.as_bytes()), "a token in the store");
    assert!(!stored.windows(PW.len()).any(|w| w == PW.as_bytes()), "a password in the store");

    // Bad bodies.
    assert_eq!(hub.post("/v1/auth/login", None, json!({ "login": 5 })).0, 400);
    let big = json!({ "login": "x".repeat(5000), "password": PW });
    assert_eq!(hub.post("/v1/auth/login", None, big).0, 413);
}

#[test]
fn names_and_emails_are_unique_and_checked() {
    let hub = start("unique");
    hub.register("Kanga", "kanga@example.com", PW);
    let try_register = |name: &str, email: &str, pw: &str| {
        let (s, v) = hub.post("/v1/auth/register", None, json!({ "display_name": name, "email": email, "password": pw }));
        (s, v["field"].as_str().unwrap_or_default().to_owned())
    };
    assert_eq!(try_register("KANGA", "other@example.com", PW), (409, "display_name".into()));
    assert_eq!(try_register("Kanga2", "Kanga@EXAMPLE.com", PW), (409, "email".into()));
    assert_eq!(try_register("ab", "a@example.com", PW), (400, "display_name".into()));
    assert_eq!(try_register("Admin", "a@example.com", PW), (400, "display_name".into()));
    assert_eq!(try_register("two  spaces", "a@example.com", PW), (400, "display_name".into()));
    assert_eq!(try_register("Joey", "not-an-email", PW), (400, "email".into()));
    assert_eq!(try_register("Joey", "joey@example.com", "short"), (400, "password".into()));
    assert_eq!(try_register("Joey", "joey@example.com", "Password123"), (400, "password".into()));
    assert_eq!(try_register("Joey12345678", "joey@example.com", "joey12345678"), (400, "password".into()));
    assert_eq!(try_register("Joey", "joey@example.com", &"x1".repeat(65)), (400, "password".into()));
    assert_eq!(try_register("Joey", "joey@example.com", PW).0, 201);
}

#[test]
fn rename_and_password_change() {
    let hub = start("change");
    let (token, _) = hub.register("Wallaby", "wallaby@example.com", PW);
    let other = hub.token("wallaby", PW);
    hub.register("Taken Name", "taken@example.com", PW);

    let (s, v) = hub.post("/v1/me/display-name", Some(&token), json!({ "display_name": "taken name" }));
    assert_eq!((s, v["field"].as_str()), (409, Some("display_name")));
    assert_eq!(hub.post("/v1/me/display-name", Some(&token), json!({ "display_name": "x" })).0, 400);
    let (s, v) = hub.post("/v1/me/display-name", Some(&token), json!({ "display_name": "Wally" }));
    assert_eq!((s, v["display_name"].as_str()), (200, Some("Wally")));
    // The same name in another case is fine for its owner.
    assert_eq!(hub.post("/v1/me/display-name", Some(&token), json!({ "display_name": "WALLY" })).0, 200);
    assert_eq!(hub.login("wallaby", PW).0, 401, "the old name is gone");
    hub.token("wally", PW);
    assert_eq!(hub.post("/v1/me/display-name", None, json!({ "display_name": "Nope" })).0, 401);

    // A password change needs the current one, and ends the other sessions.
    let new = "a much better passphrase";
    let (s, v) = hub.post("/v1/me/password", Some(&token), json!({ "current": "wrong wrong wrong", "new": new }));
    assert_eq!((s, v["field"].as_str()), (403, Some("current")));
    let (s, v) = hub.post("/v1/me/password", Some(&token), json!({ "current": PW, "new": "1234567890" }));
    assert_eq!((s, v["field"].as_str()), (400, Some("new")));
    let (s, v) = hub.post("/v1/me/password", Some(&token), json!({ "current": PW, "new": new }));
    assert_eq!(s, 200, "{v}");
    assert!(v["sessions_ended"].as_u64().unwrap() >= 2);
    assert_eq!(hub.get("/v1/me", Some(&token)).0, 200, "this session stays");
    assert_eq!(hub.get("/v1/me", Some(&other)).0, 401, "the others end");
    assert_eq!(hub.login("wally", PW).0, 401);
    hub.token("wally", new);
}

#[test]
fn failed_sign_ins_slow_down() {
    let hub = start("throttle");
    hub.register("Dingo", "dingo@example.com", PW);
    // From many addresses: the account itself is throttled.
    for _ in 0..5 {
        assert_eq!(hub.login("dingo", "not it at all").0, 401);
    }
    let (s, retry, _) = call("POST", &format!("{}/v1/auth/login", hub.url), &new_ip(), None, Some(&json!({ "login": "DINGO", "password": PW })));
    assert_eq!(s, 429, "even the right password waits");
    assert!(retry.unwrap().parse::<u64>().unwrap() >= 1);
    // Another account is not held up; nor by email, a separate login.
    hub.register("Emu", "emu@example.com", PW);
    hub.token("emu", PW);
    // An account that doesn't exist is throttled the same way.
    for _ in 0..5 {
        assert_eq!(hub.login("ghost", PW).0, 401);
    }
    assert_eq!(hub.login("ghost", PW).0, 429);
    // The wait runs out (1 s after five failures).
    std::thread::sleep(std::time::Duration::from_millis(2100));
    hub.token("dingo", PW);

    // One address making many accounts is stopped after a few.
    let ip = new_ip();
    let mut codes = Vec::new();
    for i in 0..7 {
        let body = json!({ "display_name": format!("Bulk {i}"), "email": format!("bulk{i}@example.com"), "password": PW });
        codes.push(call("POST", &format!("{}/v1/auth/register", hub.url), &ip, None, Some(&body)).0);
    }
    assert_eq!(&codes[..5], &[201; 5]);
    assert_eq!(codes[6], 429);
}

/// Links `id`'s key to the account behind `token`: the status and answer.
#[test]
fn sign_ins_sent_together_get_no_extra_guesses() {
    let hub = start("throttle-together");
    hub.register("Quokka", "quokka@example.com", PW);
    // Twelve wrong guesses at once, each from its own address: one login is
    // checked at a time, so they can't all slip in ahead of the wait.
    let url = format!("{}/v1/auth/login", hub.url);
    let codes: Vec<u16> = std::thread::scope(|s| {
        let tries: Vec<_> = (0..12)
            .map(|i| {
                let url = &url;
                s.spawn(move || call("POST", url, &new_ip(), None, Some(&json!({ "login": "quokka", "password": format!("guess number {i}") }))).0)
            })
            .collect();
        tries.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let wrong = codes.iter().filter(|&&c| c == 401).count();
    assert!(codes.iter().all(|c| [401, 429].contains(c)), "{codes:?}");
    assert!((1..=5).contains(&wrong), "at most the free failures were checked: {codes:?}");
    // The checks under way are let go of: the right password gets in after the wait.
    std::thread::sleep(std::time::Duration::from_millis(2100));
    hub.token("quokka", PW);
}

#[test]
fn an_ipv6_network_is_one_client() {
    let hub = start("throttle-address");
    hub.register("Numbat", "numbat@example.com", PW);
    let login = |ip: &str, name: &str, pw: &str| call("POST", &format!("{}/v1/auth/login", hub.url), ip, None, Some(&json!({ "login": name, "password": pw }))).0;
    // Forty addresses in one /64 share one bucket: the burst, then a wait.
    let codes: Vec<u16> = (0..40).map(|i| login(&format!("2001:db8:ffff:1::{:x}", i + 1), &format!("nobody{i}"), "not it at all")).collect();
    assert_eq!(codes.iter().filter(|&&c| c == 401).count(), 20, "{codes:?}");
    assert_eq!(codes.iter().filter(|&&c| c == 429).count(), 20, "{codes:?}");
    // The /64 beside it is someone else.
    assert_eq!(login("2001:db8:ffff:2::1", "numbat", PW), 200);
}

#[test]
fn a_map_body_is_not_read_from_a_stranger() {
    let hub = start("body-after-auth");
    // 401 for both, whatever the body: it is checked first.
    for path in ["/v1/community/m-abc-1234", "/v1/maps/m-abc-1234"] {
        let (s, _, v) = call("PUT", &format!("{}{path}", hub.url), &new_ip(), None, Some(&json!({ "map": "x".repeat(200_000) })));
        assert_eq!(s, 401, "{path}: {v}");
    }
}

fn link(hub: &Hub, token: &str, user: i64, id: &Identity) -> (u16, Value) {
    let (s, c) = hub.get("/v1/me/key-challenge", Some(token));
    assert_eq!(s, 200, "{c}");
    let challenge = c["challenge"].as_str().unwrap();
    assert!(c["expires"].as_u64().unwrap() > 0);
    let sig = id.sign_hex(&link_message(user, challenge));
    hub.post("/v1/me/keys", Some(token), json!({ "key": id.public_hex(), "challenge": challenge, "sig": sig }))
}

#[test]
fn sixm_keys_are_linked_by_signing_a_challenge() {
    let hub = start("keys");
    let (token, user) = hub.register("Koala", "koala@example.com", PW);
    let id = Identity::generate().unwrap();
    let key = id.public_hex();
    assert_eq!(hub.get(&format!("/v1/players/{key}"), None).0, 404);

    let (s, me) = link(&hub, &token, user, &id);
    assert_eq!(s, 200, "{me}");
    assert_eq!(me["linked_keys"][0]["key"], key.as_str());
    let (s, p) = hub.get(&format!("/v1/players/{}", key.to_uppercase()), None);
    assert_eq!(s, 200);
    assert_eq!(p, json!({ "display_name": "Koala" }), "the name only, never the email");
    assert_eq!(hub.get("/v1/players/not-a-key", None).0, 404);
    // Again: no change.
    assert_eq!(link(&hub, &token, user, &id).0, 200);
    assert_eq!(hub.get("/v1/me", Some(&token)).1["linked_keys"].as_array().unwrap().len(), 1);

    // A challenge is used once; a signature must be the key's, for this account.
    let (_, c) = hub.get("/v1/me/key-challenge", Some(&token));
    let challenge = c["challenge"].as_str().unwrap();
    let other = Identity::generate().unwrap();
    let forged = other.sign_hex(&link_message(user, challenge));
    let (s, v) = hub.post("/v1/me/keys", Some(&token), json!({ "key": key, "challenge": challenge, "sig": forged }));
    assert_eq!((s, v["field"].as_str()), (403, Some("sig")));
    let good = id.sign_hex(&link_message(user, challenge));
    assert_eq!(hub.post("/v1/me/keys", Some(&token), json!({ "key": key, "challenge": challenge, "sig": good })).0, 409, "used up");
    let (_, c) = hub.get("/v1/me/key-challenge", Some(&token));
    let challenge = c["challenge"].as_str().unwrap();
    let for_another = id.sign_hex(&link_message(user + 1, challenge));
    assert_eq!(hub.post("/v1/me/keys", Some(&token), json!({ "key": key, "challenge": challenge, "sig": for_another })).0, 403);
    assert_eq!(hub.post("/v1/me/keys", None, json!({ "key": key, "challenge": challenge, "sig": good })).0, 401);

    // Proven again from another account, the key moves there.
    let (token2, user2) = hub.register("Platypus", "platypus@example.com", PW);
    assert_eq!(link(&hub, &token2, user2, &id).0, 200);
    assert_eq!(hub.get(&format!("/v1/players/{key}"), None).1["display_name"], "Platypus");
    assert_eq!(hub.get("/v1/me", Some(&token)).1["linked_keys"], json!([]));
}

#[test]
fn a_disabled_account_and_the_admin_commands() {
    let hub = start("admin");
    let (token, user) = hub.register("Quokka", "quokka@example.com", PW);
    let id = Identity::generate().unwrap();
    assert_eq!(link(&hub, &token, user, &id).0, 200);
    let toml = hub.dir.join("hub.toml");
    std::fs::write(
        &toml,
        format!(
            "data_dir = \"data\"\nrelease_key = \"{}\"\nadmin_token_sha256 = \"{}\"\n",
            Identity::generate().unwrap().public_hex(),
            gameroo_channel::sha256_hex(b"x")
        ),
    )
    .unwrap();
    let cli = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_gameroo-hub")).arg("user").arg("--config").arg(&toml).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };
    assert!(cli(&["list"]).contains("quokka@example.com"));
    let shown = cli(&["show", "QUOKKA"]);
    assert!(shown.contains(&id.public_hex()) && shown.contains("test"), "{shown}");

    // Disabled: no sign-in, no sessions, no name for its key.
    cli(&["disable", "quokka@example.com"]);
    assert_eq!(hub.get("/v1/me", Some(&token)).0, 401);
    let (s, v) = hub.login("quokka", PW);
    assert_eq!((s, v["error"].as_str()), (403, Some("This account is disabled.")));
    assert_eq!(hub.login("quokka", "wrong password!").0, 401, "and nothing said without the password");
    assert_eq!(hub.get(&format!("/v1/players/{}", id.public_hex()), None).0, 404);
    cli(&["enable", "quokka"]);
    let token = hub.token("quokka", PW);

    // A reset: a temporary password, every session ended.
    let said = cli(&["reset-password", "quokka"]);
    let temporary = said.split("temporary password ").nth(1).unwrap().lines().next().unwrap().trim().to_owned();
    assert_eq!(temporary.len(), 16);
    assert_eq!(hub.get("/v1/me", Some(&token)).0, 401);
    assert_eq!(hub.login("quokka", PW).0, 401);
    let token = hub.token("quokka", &temporary);

    cli(&["rename", "quokka", "Numbat"]);
    assert_eq!(hub.get("/v1/me", Some(&token)).1["display_name"], "Numbat");
    cli(&["delete", "numbat"]);
    assert_eq!(hub.get("/v1/me", Some(&token)).0, 401);
    assert_eq!(hub.get(&format!("/v1/players/{}", id.public_hex()), None).0, 404);
    assert!(cli(&["list"]).contains("0 account(s)"));
    // An unknown account is an error.
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_gameroo-hub")).args(["user", "--config"]).arg(&toml).args(["show", "nobody"]).output().unwrap();
    assert!(!out.status.success());
}

#[test]
fn registration_closed_and_accounts_off() {
    let closed = start_with("closed", true, false);
    let (s, _) = closed.post("/v1/auth/register", None, json!({ "display_name": "Bilby", "email": "bilby@example.com", "password": PW }));
    assert_eq!(s, 403);
    // Accounts made before still sign in.
    let db = closed.db();
    let hash = accounts::hash_password(PW).unwrap();
    db.create_user("Bilby", "bilby@example.com", &hash, accounts::now()).unwrap();
    closed.token("bilby", PW);

    let off = start_with("off", false, true);
    assert_eq!(off.post("/v1/auth/register", None, json!({ "display_name": "Bilby", "email": "bilby@example.com", "password": PW })).0, 404);
    assert_eq!(off.get("/v1/me", None).0, 404);
    assert_eq!(off.get(&format!("/v1/players/{}", "a".repeat(64)), None).0, 404);
    assert!(!accounts::db_path(&off.data).exists(), "no store made");
    assert_eq!(off.get("/v1/health", None).0, 200);
}

#[test]
fn super_admins_see_every_account() {
    let hub = start("staff");
    let (boss, boss_id) = hub.register("Boss Roo", "boss@example.com", PW);
    let (joey, joey_id) = hub.register("Joey", "joey@example.com", PW);
    // Not a super admin yet: refused, and nobody signed out is answered.
    assert_eq!(hub.get("/v1/staff/users", Some(&boss)).0, 403);
    assert_eq!(hub.get("/v1/staff/users", None).0, 401);
    assert_eq!(hub.get("/v1/me", Some(&boss)).1["super_admin"], json!(false));
    hub.db().set_super_admin(boss_id, true, accounts::now()).unwrap();
    assert_eq!(hub.get("/v1/me", Some(&boss)).1["super_admin"], json!(true));
    let (s, v) = hub.get("/v1/staff/users", Some(&boss));
    assert_eq!(s, 200, "{v}");
    let users = v["users"].as_array().unwrap();
    assert_eq!(users.len(), 2);
    assert_eq!(users[1]["email"], json!("joey@example.com"));
    assert_eq!(users[0]["super_admin"], json!(true));
    assert!(users[1]["last_seen"].as_u64().unwrap() > 0);
    // Another account is disabled and enabled; a super admin's isn't.
    let path = |id: i64| format!("/v1/staff/users/{id}/disabled");
    assert_eq!(hub.post(&path(joey_id), Some(&joey), json!({ "disabled": true })).0, 403, "not by a player");
    assert_eq!(hub.post(&path(boss_id), Some(&boss), json!({ "disabled": true })).0, 403, "not one's own");
    assert_eq!(hub.post(&path(joey_id), Some(&boss), json!({ "disabled": true })).0, 200);
    assert_eq!(hub.get("/v1/me", Some(&joey)).0, 401, "signed out");
    assert_eq!(hub.login("joey", PW).0, 403);
    assert_eq!(hub.post(&path(joey_id), Some(&boss), json!({ "disabled": false })).0, 200);
    hub.token("joey", PW);
    assert_eq!(hub.post(&path(9999), Some(&boss), json!({ "disabled": true })).0, 404);
    // Tiers: one every 10 levels, and what a super admin gives on top.
    let joey = hub.token("joey", PW);
    let me = hub.get("/v1/me", Some(&joey)).1;
    assert_eq!((&me["level"], &me["tier"], &me["tier_bonus"], &me["next_tier_level"]), (&json!(1), &json!(0), &json!(0), &json!(10)));
    hub.db().write_profile(joey_id, r#"{"level":34}"#, 0, "k", 1).unwrap();
    let bonus = |id: i64| format!("/v1/staff/users/{id}/tier-bonus");
    assert_eq!(hub.post(&bonus(joey_id), Some(&joey), json!({ "bonus": 5 })).0, 403, "not by a player");
    let (s, v) = hub.post(&bonus(joey_id), Some(&boss), json!({ "bonus": 2 }));
    assert_eq!((s, &v["tier"]), (200, &json!(5)), "{v}");
    assert_eq!(hub.post(&bonus(joey_id), Some(&boss), json!({ "bonus": 999 })).0, 400);
    assert_eq!(hub.post(&bonus(joey_id), Some(&boss), json!({ "bonus": -1 })).0, 400);
    assert_eq!(hub.post(&bonus(9999), Some(&boss), json!({ "bonus": 1 })).0, 404);
    let me = hub.get("/v1/me", Some(&joey)).1;
    assert_eq!((&me["level"], &me["tier"], &me["tier_bonus"], &me["next_tier_level"]), (&json!(34), &json!(5), &json!(2), &json!(40)));
    let listed = hub.get("/v1/staff/users", Some(&boss)).1;
    assert_eq!((&listed["users"][1]["tier"], &listed["users"][1]["tier_bonus"]), (&json!(5), &json!(2)));
    // The page and its script are served, with no inline script allowed.
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    let mut page = agent.get(&format!("{}/admin", hub.url)).header("X-Forwarded-For", &new_ip()).call().unwrap();
    assert_eq!(page.status().as_u16(), 200);
    assert!(page.headers().get("content-security-policy").unwrap().to_str().unwrap().contains("script-src 'self'"));
    assert!(page.body_mut().read_to_string().unwrap().contains("/admin.js"));
    let js = agent.get(&format!("{}/admin.js", hub.url)).header("X-Forwarded-For", &new_ip()).call().unwrap();
    assert!(js.headers().get("content-type").unwrap().to_str().unwrap().starts_with("text/javascript"));
    // A player's lookup says who is a super admin (tests/game.rs asks it signed).
    let db = hub.db();
    db.link_key(boss_id, &"b".repeat(64), 1).unwrap();
    assert!(db.linked(&"b".repeat(64)).unwrap().unwrap().admin);
    let _ = std::fs::remove_dir_all(&hub.dir);
}

#[test]
fn super_admins_publish_maps_into_pools_and_servers_pull_them() {
    let hub = start("maps");
    let (boss, boss_id) = hub.register("Boss Roo", "boss@example.com", PW);
    let (joey, _) = hub.register("Joey", "joey@example.com", PW);
    let map = |name: &str| json!({ "format": "gameroo-forge-map", "version": 1, "id": "m-docks-0001", "name": name, "objects": [], "markers": [] });
    let put = |token: Option<&str>, body: Value| {
        let (s, _, v) = call("PUT", &format!("{}/v1/maps/m-docks-0001", hub.url), &new_ip(), token, Some(&body));
        (s, v)
    };
    let body = json!({ "modes": ["tdm", "gg"], "map": map("Docks") });
    assert_eq!(put(None, body.clone()).0, 401, "signed out");
    assert_eq!(put(Some(&joey), body.clone()).0, 403, "a player");
    hub.db().set_super_admin(boss_id, true, accounts::now()).unwrap();
    let (s, v) = put(Some(&boss), body);
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["map"]["modes"], json!(["tdm", "gg"]));
    assert_eq!(v["map"]["by"], json!("Boss Roo"));
    assert_eq!(put(Some(&boss), json!({ "modes": [], "map": map("Docks") })).0, 400, "no pool");
    // Anyone may read the list and a map.
    let (s, v) = hub.get("/v1/maps", None);
    assert_eq!(s, 200);
    assert_eq!(v["maps"][0]["name"], json!("Docks"));
    let (s, v) = hub.get("/v1/maps/m-docks-0001", None);
    assert_eq!(s, 200);
    assert_eq!(v["map"]["format"], json!("gameroo-forge-map"));
    // A game server pulls them; again, nothing changes; republished, it changes.
    let to = hub.dir.join("published");
    let said = gameroo_hub::client::pull_maps(&hub.url, &to).unwrap();
    assert!(said.contains("1 fetched"), "{said}");
    assert!(gameroo_hub::client::pull_maps(&hub.url, &to).unwrap().contains("0 fetched"));
    let pulled: Value = serde_json::from_slice(&std::fs::read(to.join("m-docks-0001.json")).unwrap()).unwrap();
    assert_eq!(pulled["modes"], json!(["tdm", "gg"]));
    assert_eq!(put(Some(&boss), json!({ "modes": ["ttt"], "map": map("Docks II") })).0, 200);
    assert!(gameroo_hub::client::pull_maps(&hub.url, &to).unwrap().contains("1 fetched"));
    let pulled: Value = serde_json::from_slice(&std::fs::read(to.join("m-docks-0001.json")).unwrap()).unwrap();
    assert_eq!(pulled["name"], json!("Docks II"));
    // Unpublished: gone from the hub, and from the server at its next pull.
    assert_eq!(call("DELETE", &format!("{}/v1/maps/m-docks-0001", hub.url), &new_ip(), Some(&joey), None).0, 403);
    assert_eq!(call("DELETE", &format!("{}/v1/maps/m-docks-0001", hub.url), &new_ip(), Some(&boss), None).0, 200);
    assert!(gameroo_hub::client::pull_maps(&hub.url, &to).unwrap().contains("1 removed"));
    assert!(!to.join("m-docks-0001.json").exists());
    assert!(to.join("index.json").exists());
}

#[test]
fn players_submit_community_maps_and_vote_on_them() {
    let hub = start("community");
    let (maker, maker_id) = hub.register("Maker", "maker@example.com", PW);
    let (voter, _) = hub.register("Voter", "voter@example.com", PW);
    let (boss, boss_id) = hub.register("Boss Roo", "boss2@example.com", PW);
    let map = |id: &str, name: &str| json!({ "format": "gameroo-forge-map", "version": 1, "id": id, "name": name, "objects": [], "markers": [] });
    let at = |p: &str| format!("{}/v1/community/{p}", hub.url);
    let body = json!({ "map": map("m-yard", "Yard"), "description": "Close quarters", "modes": ["tdm"] });
    assert_eq!(call("PUT", &at("m-yard"), &new_ip(), None, Some(&body)).0, 401, "signed out");
    let (s, _, v) = call("PUT", &at("m-yard"), &new_ip(), Some(&maker), Some(&body));
    assert_eq!(s, 200, "{v}");
    assert_eq!(call("PUT", &at("m-other"), &new_ip(), Some(&maker), Some(&body)).0, 400, "the id must match the map's");
    assert_eq!(call("PUT", &at("m-yard"), &new_ip(), Some(&voter), Some(&body)).0, 403, "someone else's");
    // Anyone reads the list and the map.
    let (s, v) = hub.get("/v1/community", None);
    assert_eq!(s, 200);
    assert_eq!(v["maps"][0]["name"], json!("Yard"));
    assert_eq!(v["maps"][0]["by"], json!("Maker"));
    assert_eq!(v["maps"][0]["by_id"], json!(maker_id));
    let (s, v) = hub.get("/v1/community/m-yard", None);
    assert_eq!(s, 200);
    assert_eq!(v["map"]["name"], json!("Yard"));
    assert_eq!(v["description"], json!("Close quarters"));
    // Votes: not your own, and they show as yours.
    let vote = |token: &str, n: i64| call("POST", &at("m-yard/vote"), &new_ip(), Some(token), Some(&json!({ "vote": n }))).0;
    assert_eq!(vote(&maker, 1), 403);
    assert_eq!(vote(&voter, 2), 400);
    assert_eq!(vote(&voter, -1), 200);
    assert_eq!(vote(&boss, 1), 200);
    assert_eq!(vote(&voter, 1), 200);
    let (_, v) = hub.get("/v1/community", Some(&voter));
    assert_eq!((v["maps"][0]["up"].clone(), v["maps"][0]["down"].clone(), v["maps"][0]["mine"].clone()), (json!(2), json!(0), json!(1)));
    assert_eq!(v["published"], json!({}));
    // A better-voted map sorts first.
    let (s, _, _) = call("PUT", &at("m-dock"), &new_ip(), Some(&voter), Some(&json!({ "map": map("m-dock", "Dock") })));
    assert_eq!(s, 200);
    let (_, v) = hub.get("/v1/community", None);
    assert_eq!(v["maps"][0]["name"], json!("Yard"));
    assert_eq!(v["maps"][1]["name"], json!("Dock"));
    // Published into pools from it, the list says so.
    hub.db().set_super_admin(boss_id, true, accounts::now()).unwrap();
    let (_, v) = hub.get("/v1/community/m-yard", None);
    let (s, _, _) = call("PUT", &format!("{}/v1/maps/m-yard", hub.url), &new_ip(), Some(&boss), Some(&json!({ "modes": ["tdm"], "map": v["map"] })));
    assert_eq!(s, 200);
    let (_, v) = hub.get("/v1/community", None);
    assert_eq!(v["published"]["m-yard"], json!(["tdm"]));
    // Withdrawn: by the maker, or a super admin; not someone else.
    assert_eq!(call("DELETE", &at("m-yard"), &new_ip(), Some(&voter), None).0, 403);
    assert_eq!(call("DELETE", &at("m-yard"), &new_ip(), Some(&maker), None).0, 200);
    assert_eq!(call("DELETE", &at("m-dock"), &new_ip(), Some(&boss), None).0, 200);
    assert_eq!(hub.get("/v1/community", None).1["maps"], json!([]));
    assert_eq!(hub.get("/v1/community/m-yard", None).0, 404);
}

/// A stand-in for the webhook: answers 204 and passes on each request's body.
fn webhook() -> (String, std::sync::mpsc::Receiver<Value>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/hook", listener.local_addr().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            let body = loop {
                let Ok(n) = stream.read(&mut buf) else { break None };
                if n == 0 {
                    break None;
                }
                got.extend_from_slice(&buf[..n]);
                let Some(end) = got.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
                let head = String::from_utf8_lossy(&got[..end]).to_ascii_lowercase();
                let len: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
                if got.len() >= end + 4 + len {
                    break Some(got[end + 4..end + 4 + len].to_vec());
                }
            };
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            if let Some(body) = body {
                let _ = tx.send(serde_json::from_slice(&body).unwrap_or(Value::Null));
            }
        }
    });
    (url, rx)
}

#[test]
fn a_new_community_map_is_told_to_the_webhook_once() {
    let (url, told) = webhook();
    let dir = folder("community-webhook");
    let data = dir.join("data");
    let mut config = config(data.clone(), true, true);
    config.community_webhook = Some(url);
    let at = serve::spawn(config).unwrap();
    let hub = Hub { url: format!("http://{at}"), data, dir };
    let (maker, _) = hub.register("Maker", "maker@example.com", PW);
    let map = json!({ "format": "gameroo-forge-map", "version": 1, "id": "m-yard", "name": "Yard", "objects": [], "markers": [] });
    let put = |description: &str| {
        let body = json!({ "map": map, "description": description, "modes": ["tdm", "gg"] });
        call("PUT", &format!("{}/v1/community/m-yard", hub.url), &new_ip(), Some(&maker), Some(&body)).0
    };
    assert_eq!(put("Close quarters @everyone"), 200);
    let v = told.recv_timeout(std::time::Duration::from_secs(10)).expect("the webhook is told of a new map");
    assert_eq!(v["allowed_mentions"], json!({ "parse": [] }), "nothing in it pings");
    let embed = &v["embeds"][0];
    assert_eq!(embed["title"], json!("New community map: Yard"));
    assert_eq!(embed["description"], json!("Close quarters @everyone"));
    assert_eq!(embed["fields"][0]["value"], json!("Maker"));
    assert_eq!(embed["fields"][1]["value"], json!("tdm, gg"));
    // An update is not news.
    assert_eq!(put("Closer quarters"), 200);
    assert!(told.recv_timeout(std::time::Duration::from_millis(800)).is_err(), "an update is not announced again");
}
