//! The hub end to end: a hub on this machine with its own key and token,
//! published to with `client::publish`, read back with `gameroo-channel`,
//! and heartbeats as `larp_net::list` sends them.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use gameroo_channel::live::LiveList;
use gameroo_channel::{Channel, FileRef, Release, Server, resource, sign, verify_channel, verify_live};
use gameroo_hub::client::{Changes, Publish, publish, show};
use gameroo_hub::{Config, serve};
use larp_net::Identity;
use larp_net::list::{Listing, beat_body};

struct Hub {
    url: String,
    key: Identity,
    token: String,
    data: PathBuf,
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gameroo-hub-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn start(name: &str, extra_server_keys: Vec<String>, max_file_mib: u64) -> Hub {
    let key = Identity::generate().unwrap();
    let token = "test-token-0123456789".to_owned();
    let data = folder(name).join("data");
    let config = Config {
        bind: "127.0.0.1:0".into(),
        data_dir: data.clone(),
        name: "GameRoo <Test>".into(),
        release_key: key.public_hex(),
        admin_token_sha256: gameroo_channel::sha256_hex(token.as_bytes()),
        trusted_proxy: None,
        extra_server_keys,
        max_file_mib,
        accounts: true,
        registration_open: true,
        source: None,
        community_webhook: None,
        supporter: None,
        email: None,
        addons: None,
    };
    let at = serve::spawn(config).unwrap();
    Hub { url: format!("http://{at}"), key, token, data }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().http_status_as_error(false).build().into()
}

/// Status, headers we look at, and body.
fn get(url: &str, if_none_match: Option<&str>) -> (u16, ureq::http::HeaderMap, Vec<u8>) {
    let mut req = agent().get(url);
    if let Some(tag) = if_none_match {
        req = req.header("If-None-Match", tag);
    }
    let mut r = req.call().unwrap();
    let headers = r.headers().clone();
    (r.status().as_u16(), headers, r.body_mut().with_config().limit(64 << 20).read_to_vec().unwrap())
}

fn put(url: &str, token: Option<&str>, body: &[u8]) -> u16 {
    let mut req = agent().put(url);
    if let Some(t) = token {
        req = req.header("Authorization", &format!("Bearer {t}"));
    }
    req.send(body).unwrap().status().as_u16()
}

fn post(url: &str, body: &str) -> (u16, String) {
    let mut r = agent().post(url).header("Content-Type", "application/json").send(body.as_bytes()).unwrap();
    (r.status().as_u16(), r.body_mut().read_to_string().unwrap_or_default())
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

impl Hub {
    fn publisher(&self, new: bool, changes: Changes) -> Publish {
        Publish { hub: self.url.clone(), token: Some(self.token.clone()), key: Identity::from_pkcs8(self.key.pkcs8()).unwrap(), channel: "stable".into(), new, dry_run: false, changes }
    }

    fn publish(&self, new: bool, changes: Changes) -> Result<Channel, String> {
        let mut said = Vec::new();
        publish(&self.publisher(new, changes), &mut said)
    }

    fn live(&self) -> Channel {
        let (_, _, bytes) = get(&format!("{}/v1/channel/stable/manifest.json", self.url), None);
        let (_, _, sig) = get(&format!("{}/v1/channel/stable/manifest.sig", self.url), None);
        verify_channel(&bytes, &String::from_utf8(sig).unwrap(), &self.key.public_hex(), "stable", 0).unwrap()
    }

    /// PUT a channel body as the hub's admin (or with `token`).
    fn put_manifest(&self, channel: &str, m: &Channel, signer: &Identity, token: &str) -> u16 {
        let bytes = m.to_bytes();
        let body = serde_json::json!({ "manifest": String::from_utf8(bytes.clone()).unwrap(), "sig": sign(signer, &bytes) }).to_string();
        put(&format!("{}/v1/admin/channel/{channel}", self.url), Some(token), body.as_bytes())
    }
}

fn put_file(dir: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, bytes).unwrap();
    p
}

fn server_entry(key: &str, name: &str) -> Server {
    Server { key: key.into(), name: name.into(), region: Some("EU".into()), join: "play.example.com:30120".into(), fingerprint: "c".repeat(64) }
}

#[test]
fn publishes_and_serves_a_verifiable_channel() {
    let hub = start("publish", Vec::new(), 128);
    let files = folder("publish-files");
    let launcher = put_file(&files, "sixm-launcher.exe", b"launcher v1");
    let dll = put_file(&files, "sixm.dll", b"the client");
    let forge = files.join("forge");
    put_file(&forge, "fxmanifest.lua", b"fx_version 'cerulean'");
    put_file(&forge, "client/main.lua", b"print('forge')");
    put_file(&forge, "data/maps/mine.json", b"a player's map");
    let server = Identity::generate().unwrap();

    let first = hub
        .publish(true, Changes {
            launcher: Some((launcher, 3)),
            client: Some((dll, 18801)),
            resources: vec![("forge".into(), forge.clone(), Some("2026.12.14-1".into()))],
            add_servers: vec![server_entry(&server.public_hex(), "Roo <EU> & Co")],
            notes: Some("first".into()),
            ..Changes::default()
        })
        .unwrap();
    assert_eq!(first.seq, 1);

    // The manifest, as a launcher reads it.
    let url = format!("{}/v1/channel/stable/manifest.json", hub.url);
    let (status, headers, bytes) = get(&url, None);
    assert_eq!(status, 200);
    assert_eq!(headers.get("cache-control").unwrap(), "no-cache");
    let etag = headers.get("etag").unwrap().to_str().unwrap().to_owned();
    assert_eq!(get(&url, Some(&etag)).0, 304);
    let (_, _, sig) = get(&format!("{}/v1/channel/stable/manifest.sig", hub.url), None);
    let m = verify_channel(&bytes, &String::from_utf8(sig).unwrap(), &hub.key.public_hex(), "stable", 1).unwrap();
    assert_eq!(m, first);
    assert_eq!(m.client.as_ref().unwrap().release, 18801);

    // Every file it names, checked against it.
    for (what, f) in m.files() {
        let (status, headers, body) = get(&format!("{}/v1/files/{}", hub.url, f.sha256), None);
        assert_eq!(status, 200, "{what}");
        assert!(headers.get("cache-control").unwrap().to_str().unwrap().contains("immutable"));
        f.check_bytes(&body).unwrap();
        if what == "resource forge" {
            let out = folder("publish-unpacked").join("forge");
            resource::unpack(&body, &out).unwrap();
            assert_eq!(std::fs::read(out.join("client/main.lua")).unwrap(), b"print('forge')");
            assert!(!out.join("data").exists(), "data/ is never shipped");
        }
    }
    assert_eq!(get(&format!("{}/v1/files/{}", hub.url, "0".repeat(64)), None).0, 404);
    assert!(hub.data.join("channels/stable/history/1.json").is_file());
    assert!(hub.data.join("channels/stable/history/1.sig").is_file());

    // The front page, escaped; no download yet.
    let (status, headers, page) = get(&format!("{}/", hub.url), None);
    let page = String::from_utf8(page).unwrap();
    assert_eq!(status, 200);
    assert!(headers.get("content-security-policy").unwrap().to_str().unwrap().contains("script-src 'self'"), "no inline script");
    let csp = headers.get("content-security-policy").unwrap().to_str().unwrap();
    assert!(csp.contains("connect-src 'self' https://play.example.com;"), "the servers' pings are allowed: {csp}");
    assert!(page.contains("data-ping=\"https://play.example.com/ping\""));
    assert!(page.contains("<script src=\"/page.js\">") && page.contains("id=\"signin\""), "accounts are on");
    let (status, headers, js) = get(&format!("{}/page.js", hub.url), None);
    assert_eq!(status, 200);
    assert!(headers.get("content-type").unwrap().to_str().unwrap().starts_with("text/javascript"));
    assert!(String::from_utf8(js).unwrap().contains("/v1/auth/login"));
    assert!(page.contains("Roo &lt;EU&gt; &amp; Co") && page.contains("GameRoo &lt;Test&gt;") && page.contains("Offline"));
    assert!(!page.contains("<EU>"));
    assert_eq!(get(&format!("{}/download", hub.url), None).0, 404);

    // A second release: only the package is new; the rest stays.
    let package = put_file(&files, "GameRoo-Launcher.zip", b"PK the package");
    let second = hub.publish(false, Changes { package: Some(package), ..Changes::default() }).unwrap();
    assert_eq!(second.seq, 2);
    assert_eq!(second.launcher, first.launcher);
    assert_eq!(second.notes, "first");
    let (status, headers, body) = get(&format!("{}/download", hub.url), None);
    assert_eq!((status, body.as_slice()), (200, &b"PK the package"[..]));
    assert_eq!(headers.get("content-disposition").unwrap(), "attachment; filename=\"GameRoo-Launcher.zip\"");
    assert!(show(&hub.url, "stable", &hub.key.public_hex()).unwrap().contains("seq 2"));
    assert!(show(&hub.url, "stable", &Identity::generate().unwrap().public_hex()).is_err(), "another key");

    // A dry run publishes nothing.
    let mut dry = hub.publisher(false, Changes { notes: Some("dry".into()), ..Changes::default() });
    dry.dry_run = true;
    dry.token = None;
    let mut said = Vec::new();
    assert_eq!(publish(&dry, &mut said).unwrap().seq, 3);
    assert!(String::from_utf8(said).unwrap().contains("\"notes\": \"dry\""));
    assert_eq!(hub.live().seq, 2);

    // Not starting over by mistake.
    assert!(hub.publish(false, Changes::default()).is_ok());
    let fresh = start("publish-fresh", Vec::new(), 128);
    assert!(fresh.publish(false, Changes::default()).unwrap_err().contains("--new"));
}

#[test]
fn refuses_what_does_not_check_out() {
    let hub = start("refuse", Vec::new(), 1);
    hub.publish(true, Changes { notes: Some("one".into()), ..Changes::default() }).unwrap();
    let t = hub.token.clone();
    let mut next = Channel::new("stable", 2, now());

    // Rolled back, or the same seq again.
    assert_eq!(hub.put_manifest("stable", &Channel::new("stable", 1, now()), &hub.key, &t), 409);
    // Signed with another key.
    assert_eq!(hub.put_manifest("stable", &next, &Identity::generate().unwrap(), &t), 403);
    // Not signed at all.
    let body = serde_json::json!({ "manifest": String::from_utf8(next.to_bytes()).unwrap(), "sig": "" }).to_string();
    assert_eq!(put(&format!("{}/v1/admin/channel/stable", hub.url), Some(&t), body.as_bytes()), 403);
    // For another channel than the URL's.
    assert_eq!(hub.put_manifest("beta", &next, &hub.key, &t), 400);
    assert_eq!(hub.put_manifest("Bad_Name", &next, &hub.key, &t), 400);
    // Naming a file the hub doesn't have.
    next.client = Some(Release { release: 1, file: FileRef::of("sixm.dll", b"never uploaded") });
    assert_eq!(hub.put_manifest("stable", &next, &hub.key, &t), 409);
    // The wrong token, or none.
    next.client = None;
    assert_eq!(hub.put_manifest("stable", &next, &hub.key, "nope"), 401);
    let sha = gameroo_channel::sha256_hex(b"a file");
    assert_eq!(put(&format!("{}/v1/admin/files/{sha}", hub.url), Some("nope"), b"a file"), 401);
    assert_eq!(put(&format!("{}/v1/admin/files/{sha}", hub.url), None, b"a file"), 401);
    // A body that isn't what its name says, or too big.
    assert_eq!(put(&format!("{}/v1/admin/files/{sha}", hub.url), Some(&t), b"another file"), 400);
    assert_eq!(get(&format!("{}/v1/files/{sha}", hub.url), None).0, 404);
    let big = vec![7u8; (1 << 20) + 1];
    // Refused from its Content-Length, before the body is read: the client
    // may see the answer, or the connection closed while still sending.
    let too_big = agent()
        .put(&format!("{}/v1/admin/files/{}", hub.url, gameroo_channel::sha256_hex(&big)))
        .header("Authorization", &format!("Bearer {t}"))
        .send(&big[..]);
    assert!(too_big.as_ref().map_or(true, |r| r.status().as_u16() == 413), "{:?}", too_big.map(|r| r.status()));
    assert!(!hub.data.join("files").join(gameroo_channel::sha256_hex(&big)).exists());
    assert_eq!(put(&format!("{}/v1/admin/files/{sha}", hub.url), Some(&t), b"a file"), 201);
    assert_eq!(put(&format!("{}/v1/admin/files/{sha}", hub.url), Some(&t), b"a file"), 200);
    let leftovers = std::fs::read_dir(hub.data.join("files")).unwrap().count();
    assert_eq!(leftovers, 1, "no partial uploads left");

    // Nothing above went live; a good one still does.
    assert_eq!(hub.live().seq, 1);
    assert_eq!(hub.put_manifest("stable", &next, &hub.key, &t), 200);
    assert_eq!(hub.live().seq, 2);
}

fn listing() -> Listing {
    Listing { name: "GameRoo EU".into(), tags: vec!["rp".into()], port: 30120, max_players: 32, fingerprint: "c".repeat(64), version: 6, ..Listing::default() }
}

fn gone(id: &Identity, time: u64) -> String {
    let payload = serde_json::json!({ "key": id.public_hex(), "time": time, "gone": true }).to_string();
    serde_json::json!({ "sig": id.sign_hex(payload.as_bytes()), "payload": payload }).to_string()
}

#[test]
fn lists_only_allowed_servers() {
    let extra = Identity::generate().unwrap();
    let hub = start("beats", vec![extra.public_hex()], 128);
    let official = Identity::generate().unwrap();
    let stranger = Identity::generate().unwrap();
    hub.publish(true, Changes { add_servers: vec![server_entry(&official.public_hex(), "GameRoo EU")], ..Changes::default() }).unwrap();
    let beat_url = format!("{}/api/heartbeat", hub.url);
    let t = now();

    let body = beat_body(&official, &listing(), t).unwrap();
    let (status, said) = post(&beat_url, &body);
    assert_eq!(status, 200, "{said}");
    assert!(said.contains("\"join\":\"127.0.0.1:30120\""), "{said}");
    assert_eq!(post(&beat_url, &body).0, 409, "played again");
    assert_eq!(post(&beat_url, &beat_body(&official, &listing(), t + 1).unwrap()).0, 429, "too soon");
    assert_eq!(post(&beat_url, &beat_body(&stranger, &listing(), t).unwrap()).0, 403, "not allowed");
    assert_eq!(post(&beat_url, &beat_body(&official, &listing(), t - 1000).unwrap()).0, 400, "clock off");
    let forged = body.replace("GameRoo EU", "Evil");
    assert_eq!(post(&beat_url, &forged).0, 401, "not signed");
    assert_eq!(post(&beat_url, "not json").0, 400);
    // As sixm-server sends it.
    larp_net::list::heartbeat(&hub.url, &extra, &listing()).unwrap();

    // Both listed, with what they signed; only the manifest's counts for a launcher.
    let (status, _, bytes) = get(&format!("{}/v1/servers", hub.url), None);
    assert_eq!(status, 200);
    let list: LiveList = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(list.servers.len(), 2);
    let manifest = hub.live();
    let mine = list.servers.iter().find(|e| e.key == official.public_hex()).unwrap();
    let checked = verify_live(mine, &manifest).unwrap();
    assert_eq!((checked.time, checked.live.join.as_str()), (t, "127.0.0.1:30120"));
    let theirs = list.servers.iter().find(|e| e.key == extra.public_hex()).unwrap();
    assert!(verify_live(theirs, &manifest).is_err(), "an extra key is not an official server");
    // The list site's shape.
    let fetched = larp_net::list::fetch(&hub.url).unwrap();
    assert_eq!(fetched.len(), 2);
    assert!(fetched.iter().all(|l| l.join == "127.0.0.1:30120" && l.listing.name == "GameRoo EU"));
    let (_, _, page) = get(&format!("{}/", hub.url), None);
    assert!(String::from_utf8(page).unwrap().contains("Online · 0/32"));

    // Going: off the list at once, and an older heartbeat isn't taken after.
    assert_eq!(post(&beat_url, &gone(&official, t + 2)).0, 200);
    assert_eq!(post(&beat_url, &body).0, 409);
    let fetched = larp_net::list::fetch(&hub.url).unwrap();
    assert_eq!(fetched.iter().map(|l| l.key.as_str()).collect::<Vec<_>>(), vec![extra.public_hex()]);

    // Off the manifest: no longer allowed.
    hub.publish(false, Changes { remove_servers: vec![official.public_hex()], ..Changes::default() }).unwrap();
    assert_eq!(post(&beat_url, &beat_body(&official, &listing(), t + 3).unwrap()).0, 403);
    assert_eq!(get(&format!("{}/v1/health", hub.url), None).2, br#"{"ok":true}"#);
}

#[test]
fn a_restarted_hub_keeps_its_channels() {
    let hub = start("restart", Vec::new(), 128);
    hub.publish(true, Changes { notes: Some("kept".into()), ..Changes::default() }).unwrap();
    hub.publish(false, Changes { notes: Some("kept 2".into()), ..Changes::default() }).unwrap();
    // A publish cut short: the history has seq 3, the live files still 2.
    let m3 = Channel { seq: 3, notes: "from history".into(), ..Channel::new("stable", 3, now()) };
    let bytes = m3.to_bytes();
    std::fs::write(hub.data.join("channels/stable/history/3.json"), &bytes).unwrap();
    std::fs::write(hub.data.join("channels/stable/history/3.sig"), sign(&hub.key, &bytes)).unwrap();
    let config = Config {
        bind: "127.0.0.1:0".into(),
        data_dir: hub.data.clone(),
        name: "again".into(),
        release_key: hub.key.public_hex(),
        admin_token_sha256: gameroo_channel::sha256_hex(hub.token.as_bytes()),
        trusted_proxy: None,
        extra_server_keys: Vec::new(),
        max_file_mib: 128,
        accounts: true,
        registration_open: true,
        source: None,
        community_webhook: None,
        supporter: None,
        email: None,
        addons: None,
    };
    let again = Hub { url: format!("http://{}", serve::spawn(config).unwrap()), key: Identity::from_pkcs8(hub.key.pkcs8()).unwrap(), token: hub.token.clone(), data: hub.data.clone() };
    assert_eq!(again.live().seq, 3);
    assert_eq!(again.live().notes, "from history");
}
