//! Accounts against a real hub on this machine (`gameroo-hub`), with its
//! accounts made and keys linked straight in its store.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use gameroo_hub::accounts::{Db, Written, db_path};
use gameroo_hub::{Config, serve};

use super::*;

pub(crate) struct Hub {
    pub url: String,
    data: PathBuf,
}

pub(crate) fn hub(name: &str, servers: Vec<String>) -> Hub {
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!("sixm-accounts-{name}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    let config = Config {
        bind: "127.0.0.1:0".into(),
        data_dir: data.clone(),
        name: "test".into(),
        release_key: Identity::generate().unwrap().public_hex(),
        admin_token_sha256: "a".repeat(64),
        trusted_proxy: None,
        extra_server_keys: servers,
        max_file_mib: 1,
        accounts: true,
        registration_open: true,
        community_webhook: None,
        supporter: None,
        email: None,
        addons: None,
        source: None,
    };
    let at = serve::spawn(config).unwrap();
    // Answering (its store made) before a test opens the store too.
    for _ in 0..100 {
        use std::io::{Read, Write};
        let asked = std::net::TcpStream::connect(at).and_then(|mut c| {
            c.write_all(b"GET /v1/health HTTP/1.0\r\n\r\n")?;
            let mut said = String::new();
            c.read_to_string(&mut said)?;
            Ok(said)
        });
        if asked.is_ok_and(|s| s.contains("200 OK")) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Hub { url: format!("http://{at}"), data }
}

impl Hub {
    fn db(&self) -> Db {
        // The hub may still be making its store as it starts.
        for _ in 0..50 {
            if let Ok(db) = Db::open(&db_path(&self.data)) {
                return db;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Db::open(&db_path(&self.data)).unwrap()
    }
    /// An account named `name` with `key` linked: its id.
    pub fn account(&self, name: &str, key: &str) -> String {
        let db = self.db();
        let u = db.create_user(name, &format!("{}@example.com", name.to_lowercase()), "h", 1).unwrap();
        db.link_key(u.id, key, 1).unwrap();
        u.id.to_string()
    }
    pub fn profile(&self, account: &str) -> Option<(Json, u64)> {
        self.db().profile(account.parse().unwrap()).unwrap().map(|p| (serde_json::from_str(&p.data).unwrap(), p.version))
    }
}

fn key() -> String {
    Identity::generate().unwrap().public_hex()
}

/// What the accounts say within `ms`, until `enough` of it.
fn news(a: &Accounts, ms: u64, enough: usize) -> Vec<Outcome> {
    let until = Instant::now() + Duration::from_millis(ms);
    let mut out = Vec::new();
    while Instant::now() < until && out.len() < enough {
        out.extend(a.take());
        std::thread::sleep(Duration::from_millis(10));
    }
    out
}

/// Waits (at most `ms`) for `what` to hold.
pub(crate) fn until(ms: u64, what: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        if what() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    what()
}

#[test]
fn players_are_looked_up_and_progress_is_written_behind() {
    let server = Identity::generate().unwrap();
    let h = hub("flow", vec![server.public_hex()]);
    let (alice, guest) = (key(), key());
    let account = h.account("Alice", &alice);
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let l = log.clone();
    let a = Accounts::start(&h.url, server, move |line| l.lock().unwrap().push(line));

    a.joined(1, &alice);
    a.joined(2, &guest);
    assert_eq!(a.status(1), Some(Status::Pending));
    assert_eq!(a.status(3), None);
    let mut got = news(&a, 5000, 2);
    got.sort_by_key(|o| match o {
        Outcome::Resolved { id, .. } => *id,
        _ => 0,
    });
    let alice_is = Status::Account(Linked { account: account.clone(), name: "Alice".into(), admin: false, tier_bonus: 0 });
    assert_eq!(got, vec![Outcome::Resolved { id: 1, status: alice_is.clone() }, Outcome::Resolved { id: 2, status: Status::Guest }]);
    assert_eq!((a.status(1), a.status(2)), (Some(alice_is), Some(Status::Guest)));
    assert!(!a.super_admin(1) && !a.super_admin(2));

    // A hub super admin is an admin here, once looked up.
    let boss = key();
    let boss_account = h.account("Boss", &boss);
    h.db().set_super_admin(boss_account.parse().unwrap(), true, 2).unwrap();
    a.joined(9, &boss);
    assert!(!a.super_admin(9), "not before the hub says so");
    let said = news(&a, 5000, 1);
    assert!(matches!(&said[..], [Outcome::Resolved { id: 9, status: Status::Account(Linked { admin: true, .. }) }]), "{said:?}");
    assert!(a.super_admin(9));
    a.left(9);
    assert!(!a.super_admin(9));

    // A save before a load has no version to build on.
    assert!(a.save(&account, json!({ "level": 1 })).is_err());
    let req = a.load("gameroo", &account);
    assert_eq!(news(&a, 5000, 1), vec![Outcome::Loaded { req, resource: "gameroo".into(), result: Ok((json!({}), 0)) }]);

    // The first save goes at once; the next waits out the gap, unless flushed.
    a.save(&account, json!({ "level": 2, "credits": 10 })).unwrap();
    assert!(until(3000, || h.profile(&account) == Some((json!({ "level": 2, "credits": 10 }), 1))));
    a.save(&account, json!({ "level": 3 })).unwrap();
    a.save(&account, json!({ "level": 4 })).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(h.profile(&account).unwrap().1, 1, "held for the gap");
    a.flush_soon();
    assert!(until(3000, || h.profile(&account) == Some((json!({ "level": 4 }), 2))), "only the newest is sent");

    // Another server wrote since: this save is dropped and the hub's copy comes back.
    assert_eq!(h.db().write_profile(account.parse().unwrap(), r#"{"level":50}"#, 2, "eu", 5).unwrap(), Written::Done(3));
    a.save(&account, json!({ "level": 5 })).unwrap();
    a.flush_soon();
    assert_eq!(news(&a, 5000, 1), vec![Outcome::Reloaded { account: account.clone(), data: json!({ "level": 50 }) }]);
    assert_eq!(h.profile(&account), Some((json!({ "level": 50 }), 3)));
    assert!(log.lock().unwrap().iter().any(|l| l.contains("changed elsewhere")), "{:?}", log.lock().unwrap());
    // Built on the hub's version now.
    a.save(&account, json!({ "level": 51 })).unwrap();
    a.left(1);
    assert!(until(3000, || h.profile(&account) == Some((json!({ "level": 51 }), 4))), "a leave sends it at once");
    assert!(a.flush(Duration::from_secs(2)));
    // Gone with the player: a save needs a load again.
    assert!(until(1000, || a.save(&account, json!({})).is_err()));
    a.left(2);
    assert_eq!(a.status(2), None);
}

#[test]
fn a_hub_that_answers_no_or_not_at_all() {
    // Not reached: the player stays pending, and is asked about again.
    let a = Accounts::start("http://127.0.0.1:9", Identity::generate().unwrap(), |_| {});
    a.joined(1, &key());
    assert!(news(&a, 700, 1).is_empty());
    assert_eq!(a.status(1), Some(Status::Pending));

    // A server the hub doesn't list: refused, still pending, and said why.
    let h = hub("stranger", Vec::new());
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let l = log.clone();
    let b = Accounts::start(&h.url, Identity::generate().unwrap(), move |line| l.lock().unwrap().push(line));
    let player = key();
    h.account("Bob", &player);
    b.joined(7, &player);
    assert!(news(&b, 1500, 1).is_empty());
    assert_eq!(b.status(7), Some(Status::Pending));
    assert!(log.lock().unwrap().iter().any(|l| l.contains("refused this server")), "{:?}", log.lock().unwrap());

    // A load of an account that isn't there fails at once.
    let server = Identity::generate().unwrap();
    let h = hub("missing", vec![server.public_hex()]);
    let c = Accounts::start(&h.url, server, |_| {});
    let req = c.load("r", "424242");
    match &news(&c, 5000, 1)[..] {
        [Outcome::Loaded { req: r, result: Err(why), .. }] => assert!(*r == req && why.contains("no such account"), "{why}"),
        other => panic!("{other:?}"),
    }
}

/// A resource using `accounts.*`, run for real: a server, players joining
/// with their keys, and the hub keeping the progress.
#[test]
fn scripts_get_accounts_and_keep_progress() {
    use larp_net::Client;
    use larp_net::server::{ServerOptions, start};

    let server_key = Identity::generate().unwrap();
    let h = hub("scripts", vec![server_key.public_hex()]);
    let alice = Identity::generate().unwrap();
    let alice_key = alice.pkcs8().to_vec();
    let account = h.account("Alice", &alice.public_hex());

    let dir = std::env::temp_dir().join(format!("sixm-accounts-res-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("acct")).unwrap();
    std::fs::write(dir.join("acct/resource.toml"), "server_scripts = [\"server.luau\"]\n").unwrap();
    std::fs::write(
        dir.join("acct/server.luau"),
        r#"
print("ENABLED", accounts.enabled())
on("player_joined", function(p) print("JOINED", p.name, accounts.of(p.id)) end)
on("player_account", function(id, acct)
    local of = accounts.of(id)
    print("ACCOUNT", id, acct and acct.name or "guest", of and of.account or "nil")
    if acct then
        print("EARLY", accounts.save(acct.account, { level = 1 }))
        accounts.load(acct.account, function(data, version)
            print("LOADED", version, data.level or "none")
            data.level = (data.level or 0) + 1
            data.owned = { titles = { party = true } }
            print("SAVED", accounts.save(acct.account, data))
        end)
    end
end)
on("account_reloaded", function(account, data) print("RELOADED", account, data.level) end)
print("BAD", pcall(accounts.save, "1", { 1, 2 }))
"#,
    )
    .unwrap();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let options = ServerOptions { bind: "127.0.0.1:0".parse().unwrap(), max_players: 8, ..Default::default() };
    let server = rt.block_on(start(options, |_| {})).unwrap();
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let l = log.clone();
    let accounts = Accounts::start(&h.url, server_key, move |line| l.lock().unwrap().push(line));
    let l = log.clone();
    let _res = crate::resources::Resources::configured(
        crate::database::Engine::new(dir.join("../data"), Default::default()),
        &server, dir.clone(), Default::default(), Default::default(), false, Some(accounts.clone()), move |line| l.lock().unwrap().push(line));
    let addr = server.addr.to_string();
    let said = |what: &str| log.lock().unwrap().iter().any(|l| l.contains(what));

    let a = Client::connect(&addr, "alice", alice).unwrap();
    let g = Client::connect(&addr, "guest", Identity::generate().unwrap()).unwrap();
    assert!(until(5000, || said("SAVED true")), "{:#?}", log.lock().unwrap());
    let lines = log.lock().unwrap().clone();
    assert!(said("ENABLED true") && said("JOINED alice pending") && said("JOINED guest pending"), "{lines:#?}");
    assert!(said(&format!("ACCOUNT 1 Alice {account}")) || said(&format!("ACCOUNT 2 Alice {account}")), "{lines:#?}");
    assert!(lines.iter().any(|l| l.contains("ACCOUNT") && l.contains("guest nil")), "{lines:#?}");
    assert!(said("EARLY false") && said("LOADED 0 none") && said("BAD false"), "{lines:#?}");
    assert!(until(3000, || h.profile(&account) == Some((json!({ "level": 1, "owned": { "titles": { "party": true } } }), 1))));

    // Leaving and joining again: the progress is there.
    drop(a);
    assert!(until(3000, || accounts.state().players.len() == 1));
    log.lock().unwrap().clear();
    let again = Client::connect(&addr, "alice", Identity::from_pkcs8(&alice_key).unwrap()).unwrap();
    assert!(until(5000, || said("SAVED true")), "{:#?}", log.lock().unwrap());
    assert!(said("LOADED 1 1"), "{:#?}", log.lock().unwrap());
    drop(again);
    assert!(until(3000, || h.profile(&account).is_some_and(|(d, v)| v == 2 && d["level"] == 2)), "sent when they left");
    drop(g);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn script_tables_become_profiles_within_limits() {
    let lua = Lua::new();
    let eval = |src: &str| -> Value { lua.load(src).eval().unwrap() };
    let j = profile_json(&eval("return { level = 3, xp = 12.5, name = 'Roo', owned = { titles = { party = true } }, daily = { challenges = { { id = 'a', progress = 2 }, { id = 'b' } } }, empty = {} }")).unwrap();
    assert_eq!(
        j,
        json!({ "level": 3, "xp": 12.5, "name": "Roo", "owned": { "titles": { "party": true } }, "daily": { "challenges": [{ "id": "a", "progress": 2 }, { "id": "b" }] }, "empty": {} })
    );
    assert_eq!(profile_json(&eval("return {}")).unwrap(), json!({}));
    assert_eq!(profile_json(&eval("return { [5] = 'x', a = 1 }")).unwrap(), json!({ "5": "x", "a": 1 }), "whole-number keys become strings");
    for bad in [
        "return { 1, 2, 3 }",
        "return 5",
        "return { x = 0/0 }",
        "return { x = math.huge }",
        "return { f = print }",
        "return { [true] = 1 }",
        "local t = {} local c = t for i = 1, 40 do c.x = {} c = c.x end return t",
        "return { big = string.rep('x', 70000) }",
        "local t = {} for i = 1, 30000 do t['k' .. i] = i end return t",
    ] {
        assert!(profile_json(&eval(bad)).is_err(), "{bad}");
    }
    assert!(valid_account("17") && !valid_account("") && !valid_account("1a") && !valid_account(&"1".repeat(19)));
}
