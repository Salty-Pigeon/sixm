//! The addons marketplace end to end: a hub on this machine, a stand-in for
//! Stripe's API beside it, and webhooks signed as Stripe signs them.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use gameroo_hub::config::{Addons, Supporter};
use gameroo_hub::{Config, accounts, serve};
use larp_net::Identity;
use serde_json::{Value, json};

const SECRET: &str = "whsec_test_secret";
const PW: &str = "correct horse battery";

/// A stand-in for Stripe: answers each call as Stripe would, and keeps what
/// it was sent (headers and body).
fn fake_stripe() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let keep = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got).to_string();
                let Some((head, body)) = text.split_once("\r\n\r\n") else {
                    if n == 0 {
                        break;
                    }
                    continue;
                };
                let length = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0);
                if body.len() >= length || n == 0 {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&got).to_string();
            let line = text.lines().next().unwrap_or_default().to_owned();
            let body = if line.starts_with("POST /v1/checkout/sessions") {
                json!({ "id": "cs_test_1", "url": "https://checkout.stripe.example/c/pay/cs_test_1" })
            } else if line.starts_with("POST /v1/account_links") {
                json!({ "url": "https://connect.stripe.example/setup/acct_maker" })
            } else if line.starts_with("POST /v1/accounts") {
                json!({ "id": "acct_maker" })
            } else if line.starts_with("GET /v1/accounts/acct_maker") {
                json!({ "id": "acct_maker", "payouts_enabled": true, "charges_enabled": true, "details_submitted": true, "capabilities": { "transfers": "active", "card_payments": "active" } })
            } else if line.starts_with("GET /v1/payment_intents/") {
                json!({ "id": "pi", "latest_charge": "ch_test_1" })
            } else if line.starts_with("POST /v1/transfers") {
                json!({ "id": "tr_test_1" })
            } else if line.starts_with("POST /v1/refunds") {
                json!({ "id": "re_test_1" })
            } else {
                json!({ "error": { "message": "the stand-in knows no such call" } })
            };
            keep.lock().unwrap().push(text);
            let status = if body["error"].is_null() { "200 OK" } else { "404 Not Found" };
            let body = body.to_string();
            let _ = stream.write_all(format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
        }
    });
    (at, seen)
}

/// A stand-in for VirusTotal: it knows a file once it was sent it, and
/// keeps the head of every upload it got.
fn fake_virustotal() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let (keep, base) = (seen.clone(), at.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (mut got, mut buf) = (Vec::new(), vec![0u8; 1 << 16]);
            let mut want = None;
            loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                got.extend_from_slice(&buf[..n]);
                if want.is_none()
                    && let Some(end) = got.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    let head = String::from_utf8_lossy(&got[..end]).to_ascii_lowercase();
                    want = Some(end + 4 + head.lines().find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0));
                }
                if n == 0 || want.is_some_and(|w| got.len() >= w) {
                    break;
                }
            }
            let whole = want == Some(got.len());
            let text = String::from_utf8_lossy(&got[..got.len().min(600)]).to_string();
            let line = text.lines().next().unwrap_or_default().to_owned();
            let keyed = text.to_ascii_lowercase().contains("x-apikey: vtkey");
            let sent = |sha: &str| keep.lock().unwrap().iter().any(|t| t.contains(&format!("filename=\"{sha}.zip\"")));
            let (status, body) = if !keyed {
                ("401 Unauthorized", json!({ "error": { "code": "WrongCredentialsError" } }))
            } else if line.starts_with("GET /files/upload_url") {
                ("200 OK", json!({ "data": format!("{base}/big") }))
            } else if let Some(sha) = line.strip_prefix("GET /files/").and_then(|l| l.split(' ').next()) {
                if sent(sha) {
                    ("200 OK", json!({ "data": { "attributes": { "last_analysis_stats": { "malicious": 2, "suspicious": 1, "harmless": 0, "undetected": 60, "timeout": 3 } } } }))
                } else {
                    ("404 Not Found", json!({ "error": { "code": "NotFoundError" } }))
                }
            } else if (line.starts_with("POST /files ") || line.starts_with("POST /big ")) && whole {
                keep.lock().unwrap().push(text.clone());
                ("200 OK", json!({ "data": { "type": "analysis", "id": "an-1" } }))
            } else {
                ("400 Bad Request", json!({ "error": { "code": "BadRequestError" } }))
            };
            let body = body.to_string();
            let _ = stream.write_all(format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
        }
    });
    (at, seen)
}

struct Hub {
    url: String,
    data: PathBuf,
}

fn start(name: &str, stripe: &str, paid: bool) -> Hub {
    start_with(name, stripe, paid, None, None)
}

fn start_with(name: &str, stripe: &str, paid: bool, virustotal: Option<&str>, connect: Option<&str>) -> Hub {
    start_full(name, stripe, paid, virustotal, connect, None)
}

/// What the stand-in for OxaPay says of each invoice (track id: its order
/// and status), and whether its next payout fails without an answer.
#[derive(Default)]
struct Oxa {
    invoices: Vec<(String, String, String)>,
    payout_breaks: bool,
}

/// A stand-in for OxaPay's API, and what it was sent.
fn fake_oxapay() -> (String, Arc<Mutex<Oxa>>, Arc<Mutex<Vec<String>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    let (state, seen) = (Arc::new(Mutex::new(Oxa::default())), Arc::new(Mutex::new(Vec::new())));
    let (st, keep) = (state.clone(), seen.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got).to_string();
                let Some((head, body)) = text.split_once("\r\n\r\n") else {
                    if n == 0 {
                        break;
                    }
                    continue;
                };
                let length = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0);
                if body.len() >= length || n == 0 {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&got).to_string();
            let line = text.lines().next().unwrap_or_default().to_owned();
            let sent: Value = text.split_once("\r\n\r\n").and_then(|(_, b)| serde_json::from_str(b).ok()).unwrap_or(Value::Null);
            let mut s = st.lock().unwrap();
            let (status, body) = if line.starts_with("POST /v1/payment/invoice") {
                let track = format!("T{}", s.invoices.len() + 1);
                s.invoices.push((track.clone(), sent["order_id"].as_str().unwrap_or_default().to_owned(), "waiting".to_owned()));
                (200, json!({ "data": { "track_id": track, "payment_url": format!("https://pay.oxapay.example/{track}") }, "status": 200 }))
            } else if let Some(track) = line.strip_prefix("GET /v1/payment/").and_then(|r| r.split(' ').next()) {
                match s.invoices.iter().find(|i| i.0 == track) {
                    Some((t, order, status)) => (200, json!({ "data": { "track_id": t, "status": status, "order_id": order, "amount": 10, "currency": "USD" }, "status": 200 })),
                    None => (404, json!({ "error": { "message": "no such payment" }, "status": 404 })),
                }
            } else if line.starts_with("GET /v1/common/currencies") {
                (200, json!({ "data": { "USDT": { "networks": { "Tron": { "withdraw_fee": 1, "withdraw_min": 0.01 } } } }, "status": 200 }))
            } else if line.starts_with("POST /v1/payout") {
                if std::mem::take(&mut s.payout_breaks) {
                    (502, json!({ "message": "bad gateway" }))
                } else {
                    (200, json!({ "data": { "track_id": "P1", "status": "processing" }, "status": 200 }))
                }
            } else {
                (404, json!({ "error": { "message": "the stand-in knows no such call" } }))
            };
            drop(s);
            keep.lock().unwrap().push(text);
            let body = body.to_string();
            let _ = stream.write_all(format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
        }
    });
    (at, state, seen)
}

/// `virustotal`: a stand-in for it, when versions are to be scanned.
/// `connect`: the secret of the webhook for creators' own Stripe accounts.
/// `oxapay`: a stand-in for OxaPay, for crypto payments.
fn start_full(name: &str, stripe: &str, paid: bool, virustotal: Option<&str>, connect: Option<&str>, oxapay: Option<&str>) -> Hub {
    let dir = std::env::temp_dir().join(format!("gameroo-addons-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("data");
    let config = Config {
        bind: "127.0.0.1:0".into(),
        data_dir: data.clone(),
        name: "GameRoo Test".into(),
        release_key: Identity::generate().unwrap().public_hex(),
        admin_token_sha256: gameroo_channel::sha256_hex(b"test-token"),
        trusted_proxy: None,
        extra_server_keys: Vec::new(),
        max_file_mib: 1,
        accounts: true,
        registration_open: true,
        source: None,
        community_webhook: None,
        supporter: Some(Supporter {
            stripe_secret_key: "sk_test_key".into(),
            stripe_webhook_secret: SECRET.into(),
            public_url: "https://hub.example".into(),
            price_cents: 500,
            currency: "usd".into(),
            tiers: 1,
            credits: 0,
            stripe_api: stripe.into(),
        }),
        email: None,
        addons: Some(Addons {
            public_url: "https://addons.example".into(),
            fee_percent: 10,
            paid,
            max_file_mib: 1,
            reserve_gib: 0,
            virustotal_key: virustotal.map(|_| "vtkey".to_owned()),
            virustotal_api: virustotal.unwrap_or("http://127.0.0.1:9").to_owned(),
            rates: [("AUD".to_owned(), 1.5)].into_iter().collect(),
            support_email: Some("help@addons.example".to_owned()),
            legal: false,
            stripe_connect_secret: connect.map(str::to_owned),
            oxapay_merchant_key: oxapay.map(|_| "merchant-key".to_owned()),
            oxapay_payout_key: oxapay.map(|_| "payout-key".to_owned()),
            oxapay_api: oxapay.unwrap_or("http://127.0.0.1:9").to_owned(),
            crypto_payout_usd: 5,
        }),
    };
    Hub { url: format!("http://{}", serve::spawn(config).unwrap()), data }
}

impl Hub {
    fn send(&self, method: &str, path: &str, token: Option<&str>, headers: &[(&str, String)], body: &[u8]) -> (u16, Vec<u8>) {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
        let url = format!("{}{path}", self.url);
        let auth = token.map(|t| format!("Bearer {t}"));
        let res = if method == "GET" {
            let mut req = agent.get(&url);
            if let Some(a) = &auth {
                req = req.header("Authorization", a);
            }
            for (k, v) in headers {
                req = req.header(*k, v);
            }
            req.call()
        } else {
            let mut req = if method == "PUT" { agent.put(&url) } else { agent.post(&url) };
            if let Some(a) = &auth {
                req = req.header("Authorization", a);
            }
            for (k, v) in headers {
                req = req.header(*k, v);
            }
            req.send(body)
        };
        // A refused upload may be cut off before the client has sent it all.
        let Ok(mut res) = res else { return (0, Vec::new()) };
        let bytes = res.body_mut().read_to_vec().unwrap_or_default();
        (res.status().as_u16(), bytes)
    }

    fn get(&self, path: &str, token: Option<&str>) -> (u16, Value) {
        let (s, b) = self.send("GET", path, token, &[], b"");
        (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }

    fn act(&self, action: &str, token: &str, body: Value) -> (u16, Value) {
        let (s, b) = self.send("POST", &format!("/v1/market/{action}"), Some(token), &[("Content-Type", "application/json".to_owned())], body.to_string().as_bytes());
        (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }

    fn put(&self, path: &str, token: &str, body: &[u8]) -> (u16, Value) {
        let (s, b) = self.send("PUT", path, Some(token), &[], body);
        (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }

    /// Sends a zip as the site does, here in one piece: `begin` says what it
    /// is (`kind`, `id`, `name` and what goes with it).
    fn zip(&self, token: &str, mut begin: Value, bytes: &[u8]) -> (u16, Value) {
        begin["size"] = bytes.len().into();
        let (s, v) = self.act("upload.begin", token, begin);
        if s != 200 {
            return (s, v);
        }
        self.put(&format!("/v1/market/chunk/{}?at=0", v["upload"]), token, bytes)
    }

    fn register(&self, name: &str) -> (String, i64) {
        let body = json!({ "display_name": name, "email": format!("{name}@example.com"), "password": PW });
        let (s, b) = self.send("POST", "/v1/auth/register", None, &[("Content-Type", "application/json".to_owned())], body.to_string().as_bytes());
        let v: Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(s, 201, "{v}");
        let id = v["user"]["id"].as_i64().unwrap();
        rusqlite::Connection::open(accounts::db_path(&self.data)).unwrap()
            .execute("INSERT INTO mk_discord VALUES (?1, ?2, '', 0, 0, 1)", rusqlite::params![id, id.to_string()]).unwrap();
        (v["token"].as_str().unwrap().to_owned(), id)
    }

    /// A paid checkout, told as Stripe tells it.
    #[allow(clippy::too_many_arguments)]
    fn paid(&self, kind: &str, checkout: &str, payment: &str, user: i64, id: i64, amount: i64, total: i64) -> u16 {
        let event = json!({ "type": "checkout.session.completed", "data": { "object": {
            "id": checkout, "payment_intent": payment, "payment_status": "paid", "amount_total": total, "currency": "usd",
            "metadata": { "kind": kind, "user": user.to_string(), "ref": id.to_string(), "amount": amount.to_string() },
        } } });
        let body = event.to_string();
        let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, SECRET.as_bytes());
        let sig: String = ring::hmac::sign(&key, format!("{t}.{body}").as_bytes()).as_ref().iter().map(|b| format!("{b:02x}")).collect();
        self.send("POST", "/v1/stripe/webhook", None, &[("Stripe-Signature", format!("t={t},v1={sig}")), ("Content-Type", "application/json".to_owned())], body.as_bytes()).0
    }

    /// A callback from OxaPay, signed with `key`: status and body.
    fn oxapay(&self, key: &str, event: Value) -> (u16, String) {
        let body = event.to_string();
        let sig: String = ring::hmac::sign(&ring::hmac::Key::new(ring::hmac::HMAC_SHA512, key.as_bytes()), body.as_bytes()).as_ref().iter().map(|b| format!("{b:02x}")).collect();
        let (s, b) = self.send("POST", "/v1/crypto/oxapay", None, &[("HMAC", sig), ("Content-Type", "application/json".to_owned())], body.as_bytes());
        (s, String::from_utf8_lossy(&b).into_owned())
    }

    /// An event from a creator's own Stripe account, signed with `secret`.
    fn connect(&self, secret: &str, account: &str, kind: &str, object: Value) -> u16 {
        let body = json!({ "type": kind, "account": account, "data": { "object": object } }).to_string();
        let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret.as_bytes());
        let sig: String = ring::hmac::sign(&key, format!("{t}.{body}").as_bytes()).as_ref().iter().map(|b| format!("{b:02x}")).collect();
        self.send("POST", "/v1/stripe/connect", None, &[("Stripe-Signature", format!("t={t},v1={sig}")), ("Content-Type", "application/json".to_owned())], body.as_bytes()).0
    }

    fn make_admin(&self, id: i64) {
        let db = accounts::Db::open(&accounts::db_path(&self.data)).unwrap();
        db.set_role(id, accounts::Role::Admin, 1).unwrap();
    }
}

fn zip(fill: u8) -> Vec<u8> {
    let mut z = b"PK\x03\x04".to_vec();
    z.extend(std::iter::repeat_n(fill, 200));
    z
}

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3, 4];

/// The calls the stand-in got whose first line starts with `line`.
fn calls(seen: &Arc<Mutex<Vec<String>>>, line: &str) -> Vec<String> {
    seen.lock().unwrap().iter().filter(|c| c.starts_with(line)).cloned().collect()
}

/// A paid session for `addon`, as Stripe tells it.
fn session(checkout: &str, payment: &str, user: i64, addon: i64, amount: i64) -> Value {
    json!({ "id": checkout, "payment_intent": payment, "payment_status": "paid", "amount_total": amount, "currency": "usd",
        "metadata": { "kind": "gameroo-addon", "user": user.to_string(), "ref": addon.to_string(), "amount": amount.to_string() } })
}

#[test]
fn an_addon_is_paid_in_crypto_and_its_creator_is_paid_out() {
    let (stripe, _) = fake_stripe();
    let (oxa, state, seen) = fake_oxapay();
    let hub = start_full("crypto", &stripe, true, None, None, Some(&oxa));
    let (maker, maker_id) = hub.register("Maker");
    let (buyer, buyer_id) = hub.register("Buyer");
    let (warden, warden_id) = hub.register("Warden");
    hub.make_admin(warden_id);
    let config = hub.get("/v1/market/config", None).1;
    assert_eq!((config["crypto"].as_bool(), config["networks"][0][0].as_str()), (Some(true), Some("Tron")));

    // A crypto address is enough to charge, and only a real-looking one is taken.
    let draft = json!({ "title": "Drift pack", "summary": "Ten tuned drift cars.", "description": "", "category": "vehicle", "price": 1000 });
    assert_eq!(hub.act("addon.save", &maker, draft.clone()).1["field"], "price");
    assert_eq!(hub.act("wallet.save", &maker, json!({ "network": "Tron", "address": "0x52908400098527886E0F7030069857D2E4169EE7" })).0, 400);
    assert_eq!(hub.act("wallet.save", &maker, json!({ "network": "Tron", "address": "TJRabPrwbZy45sbavfcjinPJC18kjpRTv8" })).0, 200);
    let (s, made) = hub.act("addon.save", &maker, draft);
    assert_eq!(s, 200, "{made}");
    let addon = made["id"].as_i64().unwrap();
    let (s, v) = hub.zip(&maker, json!({ "kind": "version", "id": addon, "version": "1.0.0", "name": "pack.zip", "notes": "First" }), &zip(1));
    assert_eq!(s, 200, "{v}");
    assert_eq!(hub.act("staff.version", &warden, json!({ "id": v["version"], "approve": true })).0, 200);

    // Paying: OxaPay's page, then OxaPay's word, checked with OxaPay.
    let (s, pay) = hub.act("addon.crypto", &buyer, json!({ "id": addon }));
    assert_eq!((s, pay["url"].as_str()), (200, Some("https://pay.oxapay.example/T1")), "{pay}");
    let asked = calls(&seen, "POST /v1/payment/invoice").pop().unwrap();
    for part in ["merchant_api_key: merchant-key", "\"amount\":10.0", "\"currency\":\"USD\"", "\"order_id\":\"mk-c-1\"", "\"to_currency\":\"USDT\"", "/v1/crypto/oxapay"] {
        assert!(asked.to_ascii_lowercase().contains(&part.to_ascii_lowercase()), "{part} in {asked}");
    }
    let file = format!("/v1/market/file/addon/{addon}");
    let told = json!({ "track_id": "T1", "status": "Paid", "type": "invoice", "order_id": "mk-c-1" });
    assert_eq!(hub.oxapay("payout-key", told.clone()).0, 400, "signed with the wrong key");
    assert_eq!(hub.oxapay("merchant-key", told.clone()), (200, "ok".to_owned()));
    assert_eq!(hub.send("GET", &file, Some(&buyer), &[], b"").0, 403, "OxaPay itself says it isn't paid yet");
    state.lock().unwrap().invoices[0].2 = "paid".into();
    assert_eq!(hub.oxapay("merchant-key", told.clone()).0, 200);
    assert_eq!(hub.oxapay("merchant-key", told).0, 200, "told twice");
    assert_eq!(hub.send("GET", &file, Some(&buyer), &[], b"").0, 200);
    let me = hub.get("/v1/market/me", Some(&buyer)).1;
    assert_eq!(me["purchases"].as_array().unwrap().len(), 1);
    assert_eq!(hub.get("/v1/market/me", Some(&maker)).1["creator"]["crypto_owed"], 900);

    // The payout: the network fee comes off it, and it is sent once.
    assert_eq!(hub.act("staff.tick", &warden, json!({})).0, 200);
    let paid = calls(&seen, "POST /v1/payout");
    assert_eq!(paid.len(), 1);
    for part in ["payout_api_key: payout-key", "\"amount\":8.0", "\"network\":\"Tron\"", "\"currency\":\"USDT\"", "TJRabPrwbZy45sbavfcjinPJC18kjpRTv8"] {
        assert!(paid[0].to_ascii_lowercase().contains(&part.to_ascii_lowercase()), "{part} in {}", paid[0]);
    }
    let c = hub.get("/v1/market/me", Some(&maker)).1;
    assert_eq!((c["creator"]["crypto_owed"].as_i64(), c["creator"]["crypto_sent"].as_i64(), c["crypto_payouts"][0]["state"].as_str()), (Some(0), Some(900), Some("sent")));
    assert_eq!(hub.oxapay("merchant-key", json!({ "track_id": "P1", "status": "Confirmed", "type": "payout" })).0, 400, "a payout's word is signed with the payout key");
    assert_eq!(hub.oxapay("payout-key", json!({ "track_id": "P1", "status": "Confirmed", "type": "payout" })).0, 200);
    assert_eq!(hub.get("/v1/market/me", Some(&maker)).1["crypto_payouts"][0]["state"], "confirmed");
    hub.act("staff.tick", &warden, json!({}));
    assert_eq!(calls(&seen, "POST /v1/payout").len(), 1, "nothing more is owed");

    // A payout OxaPay never answered is not sent again until staff checked.
    let (other, _) = hub.register("Other");
    state.lock().unwrap().payout_breaks = true;
    assert_eq!(hub.act("addon.crypto", &other, json!({ "id": addon })).1["url"], "https://pay.oxapay.example/T2");
    state.lock().unwrap().invoices[1].2 = "paid".into();
    assert_eq!(hub.oxapay("merchant-key", json!({ "track_id": "T2", "status": "Paid", "type": "invoice" })).0, 200);
    hub.act("staff.tick", &warden, json!({}));
    hub.act("staff.tick", &warden, json!({}));
    assert_eq!(calls(&seen, "POST /v1/payout").len(), 2, "asked once, never again by itself");
    let waiting = hub.get("/v1/market/staff", Some(&warden)).1["payouts"].clone();
    assert_eq!((waiting.as_array().unwrap().len(), waiting[0]["state"].as_str()), (1, Some("unknown")));
    assert_eq!(hub.get("/v1/market/me", Some(&maker)).1["creator"]["crypto_owed"], 0, "it may have gone");
    assert_eq!(hub.act("staff.payout", &maker, json!({ "id": waiting[0]["id"], "outcome": "failed" })).0, 404, "staff only");
    assert_eq!(hub.act("staff.payout", &warden, json!({ "id": waiting[0]["id"], "outcome": "failed" })).0, 200);
    hub.act("staff.tick", &warden, json!({}));
    assert_eq!(calls(&seen, "POST /v1/payout").len(), 3, "owed again once staff said it never went");

    // A refund in OxaPay takes the addon back.
    assert_eq!(hub.oxapay("merchant-key", json!({ "track_id": "T1", "status": "Refunded", "type": "invoice" })).0, 200);
    assert_eq!(hub.send("GET", &file, Some(&buyer), &[], b"").0, 403);
    let _ = (maker_id, buyer_id);
}

#[test]
fn a_creator_sells_an_addon_on_their_own_stripe_account() {
    const CONNECT: &str = "whsec_connect_secret";
    let (stripe, seen) = fake_stripe();
    let hub = start_with("direct", &stripe, true, None, Some(CONNECT));
    let (maker, _) = hub.register("Maker");
    let (buyer, buyer_id) = hub.register("Buyer");
    let (other, other_id) = hub.register("Other");
    let (warden, warden_id) = hub.register("Warden");
    hub.make_admin(warden_id);
    assert_eq!(hub.get("/v1/market/config", None).1["direct"], true);
    let list = |who: &str, title: &str| {
        let (s, made) = hub.act("addon.save", who, json!({ "title": title, "summary": "Ten tuned drift cars.", "description": "", "category": "vehicle", "price": 500 }));
        assert_eq!(s, 200, "{made}");
        let addon = made["id"].as_i64().unwrap();
        let (s, v) = hub.zip(who, json!({ "kind": "version", "id": addon, "version": "1.0.0", "name": "pack.zip", "notes": "First" }), &zip(1));
        assert_eq!(s, 200, "{v}");
        assert_eq!(hub.act("staff.version", &warden, json!({ "id": v["version"], "approve": true })).0, 200);
        addon
    };

    // The creator's account takes the payments itself.
    assert_eq!(hub.act("addon.save", &maker, json!({ "title": "Drift pack", "summary": "Ten tuned drift cars.", "description": "", "category": "vehicle", "price": 500 })).1["field"], "price");
    assert_eq!(hub.act("payouts.connect", &maker, json!({})).0, 200);
    let status = hub.act("payouts.refresh", &maker, json!({})).1;
    assert_eq!((status["sells"].as_bool(), status["ready"].as_bool()), (Some(true), Some(true)));
    let addon = list(&maker, "Drift pack");

    // The checkout is made on the creator's account, with the hub's fee in it.
    let (s, pay) = hub.act("addon.get", &buyer, json!({ "id": addon }));
    assert_eq!(s, 200, "{pay}");
    let asked = calls(&seen, "POST /v1/checkout/sessions").pop().unwrap();
    assert!(asked.to_ascii_lowercase().contains("stripe-account: acct_maker"), "{asked}");
    assert!(asked.contains("payment_intent_data%5Bapplication_fee_amount%5D=50") && !asked.contains("transfer_group"), "{asked}");

    // Only Stripe's word counts, and only from the creator's own account.
    let file = format!("/v1/market/file/addon/{addon}");
    assert_eq!(hub.connect("whsec_wrong", "acct_maker", "checkout.session.completed", session("cs_x", "pi_x", buyer_id, addon, 500)), 400);
    assert_eq!(hub.connect(CONNECT, "acct_thief", "checkout.session.completed", session("cs_t", "pi_t", buyer_id, addon, 500)), 200);
    assert_eq!(hub.send("GET", &file, Some(&buyer), &[], b"").0, 403, "paid to someone else's account: nothing is given");
    assert_eq!(hub.connect(CONNECT, "acct_maker", "checkout.session.completed", session("cs_d", "pi_d", buyer_id, addon, 500)), 200);
    assert_eq!(hub.connect(CONNECT, "acct_maker", "checkout.session.completed", session("cs_d", "pi_d", buyer_id, addon, 500)), 200, "told twice");
    assert_eq!(hub.send("GET", &file, Some(&buyer), &[], b"").0, 200);
    let me = hub.get("/v1/market/me", Some(&buyer)).1;
    assert_eq!((me["purchases"].as_array().unwrap().len(), me["purchases"][0]["state"].as_str()), (1, Some("released")));
    let seller = hub.get("/v1/market/me", Some(&maker)).1;
    assert_eq!((seller["creator"]["pending"].as_i64(), seller["creator"]["paid_out"].as_i64()), (Some(0), Some(450)));
    assert!(calls(&seen, "POST /v1/transfers").is_empty(), "the hub never held it");

    // The creator refunds it from their Stripe account: the buyer loses the addon, and the hub gives its fee back.
    let charge = json!({ "id": "ch_d", "payment_intent": "pi_d", "refunded": true, "application_fee": "fee_d" });
    assert_eq!(hub.connect(CONNECT, "acct_thief", "charge.refunded", charge.clone()), 200);
    assert_eq!(hub.send("GET", &file, Some(&buyer), &[], b"").0, 200, "another account's refund changes nothing");
    assert_eq!(hub.connect(CONNECT, "acct_maker", "charge.refunded", charge.clone()), 200);
    assert_eq!(hub.connect(CONNECT, "acct_maker", "charge.refunded", charge), 200);
    assert_eq!(hub.send("GET", &file, Some(&buyer), &[], b"").0, 403);
    assert_eq!(hub.get("/v1/market/me", Some(&buyer)).1["purchases"][0]["state"], "refunded");
    assert_eq!(calls(&seen, "POST /v1/application_fees/fee_d/refunds").len(), 1);
    assert_eq!(hub.get("/v1/market/me", Some(&maker)).1["creator"]["paid_out"], 0);

    // A chargeback takes it back too.
    assert_eq!(hub.connect(CONNECT, "acct_maker", "checkout.session.completed", session("cs_e", "pi_e", other_id, addon, 500)), 200);
    assert_eq!(hub.send("GET", &file, Some(&other), &[], b"").0, 200);
    assert_eq!(hub.connect(CONNECT, "acct_maker", "charge.dispute.created", json!({ "id": "dp_e", "payment_intent": "pi_e" })), 200);
    assert_eq!(hub.send("GET", &file, Some(&other), &[], b"").0, 403);
    assert_eq!(hub.get("/v1/market/me", Some(&other)).1["purchases"][0]["state"], "chargeback");

    // Stripe says the account can't take payments any more: nobody is sent to pay.
    assert_eq!(hub.connect(CONNECT, "acct_maker", "account.updated", json!({ "id": "acct_maker", "charges_enabled": false, "payouts_enabled": true, "capabilities": { "transfers": "active", "card_payments": "inactive" } })), 200);
    assert_eq!(hub.act("addon.get", &buyer, json!({ "id": addon })).0, 409);

    // A staff listing is still paid to the hub's own account.
    let ours = list(&warden, "Hub pack");
    let before = calls(&seen, "POST /v1/checkout/sessions").len();
    assert_eq!(hub.act("addon.get", &buyer, json!({ "id": ours })).0, 200);
    let asked = calls(&seen, "POST /v1/checkout/sessions");
    assert_eq!(asked.len(), before + 1);
    assert!(!asked[before].to_ascii_lowercase().contains("stripe-account") && !asked[before].contains("application_fee_amount"));
    assert_eq!(hub.paid("gameroo-addon", "cs_o", "pi_o", buyer_id, ours, 500, 500), 200);
    assert_eq!(hub.send("GET", &format!("/v1/market/file/addon/{ours}"), Some(&buyer), &[], b"").0, 200);
}

#[test]
fn an_addon_is_sold_and_paid_out_and_a_job_is_paid_out() {
    let (stripe, seen) = fake_stripe();
    let hub = start("flow", &stripe, true);
    let (maker, maker_id) = hub.register("Maker");
    let (buyer, buyer_id) = hub.register("Buyer");
    let (warden, warden_id) = hub.register("Warden");
    hub.make_admin(warden_id);

    // The site: on its own address at `/`, and at `/addons` anywhere.
    let (s, page) = hub.send("GET", "/", None, &[("Host", "addons.example".to_owned())], b"");
    assert!(s == 200 && String::from_utf8_lossy(&page).contains("/addons.js"), "the marketplace's address shows the marketplace");
    let home = String::from_utf8(hub.send("GET", "/", None, &[], b"").1).unwrap();
    assert!(home.contains("href=\"https://addons.example/\"") && home.contains("Browse addons"));
    assert!(!home.contains("/addons.js"));
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .build()
        .into();
    let visit = agent
        .get(format!("{}/addons?from=launcher", hub.url))
        .call()
        .unwrap();
    assert_eq!(visit.status(), 303);
    assert_eq!(visit.headers()["location"], "https://addons.example/");
    assert_eq!(hub.send("GET", "/addons.js", None, &[], b"").0, 200);
    // The site's own typefaces and help pages.
    let (s, font) = hub.send("GET", "/addons-font/sora.woff2", None, &[], b"");
    assert!(s == 200 && font.starts_with(b"wOF2"));
    assert_eq!(hub.send("GET", "/addons-font/other.woff2", None, &[], b"").0, 404);
    let (s, faq) = hub.get("/addons-doc/faq", None);
    assert!(s == 200 && faq["topics"].is_array());
    assert_eq!(hub.send("GET", "/addons-doc/nothing", None, &[], b"").0, 404);
    let (s, config) = hub.get("/v1/market/config", None);
    assert_eq!((s, config["paid"].as_bool(), config["fee_percent"].as_i64(), config["rates"]["AUD"].as_f64()), (200, Some(true), Some(10), Some(1.5)));

    // A paid addon needs payouts first.
    let draft = json!({ "title": "Drift pack", "summary": "Ten tuned drift cars.", "description": "Drop it in resources.", "category": "vehicle", "price": 500 });
    assert_eq!(hub.act("addon.save", &maker, draft.clone()).1["field"], "price");
    assert_eq!(hub.act("payouts.connect", &maker, json!({})).1["url"], "https://connect.stripe.example/setup/acct_maker");
    assert_eq!(hub.act("payouts.refresh", &maker, json!({})).1["ready"], true);
    assert!(calls(&seen, "POST /v1/accounts ")[0].contains("controller%5Bstripe_dashboard%5D%5Btype%5D=full"));
    let (s, made) = hub.act("addon.save", &maker, draft);
    assert_eq!(s, 200, "{made}");
    let addon = made["id"].as_i64().unwrap();

    // Its file and picture: only real ones, only the owner's, and nothing is public before staff say so.
    let up = json!({ "kind": "version", "id": addon, "version": "1.0.0", "name": "Drift pack.zip", "notes": "First" });
    assert_eq!(hub.zip(&maker, up.clone(), b"not a zip at all, just some text").0, 400);
    assert_eq!(hub.zip(&buyer, up.clone(), &zip(1)).0, 403);
    assert_eq!(hub.zip(&maker, up.clone(), &vec![b'P'; (1 << 20) + 1]).0, 413, "too big");
    assert_eq!(hub.put(&format!("/v1/market/upload/version?id={addon}"), &maker, &zip(1)).0, 404, "zips come in pieces");
    let (s, v) = hub.zip(&maker, up, &zip(1));
    assert_eq!(s, 200, "{v}");
    let version = v["version"].as_i64().unwrap();
    assert_eq!(hub.put(&format!("/v1/market/upload/cover?id={addon}"), &maker, b"<svg onload=alert(1)>").0, 400);
    let (s, cover) = hub.put(&format!("/v1/market/upload/cover?id={addon}"), &maker, PNG);
    assert_eq!(s, 200, "{cover}");
    let (s, img) = hub.send("GET", &format!("/v1/market/img/{}", cover["sha"].as_str().unwrap()), None, &[], b"");
    assert_eq!((s, img.as_slice()), (200, PNG));
    assert_eq!(hub.get("/v1/market/addons", None).1["addons"].as_array().unwrap().len(), 0);
    assert_eq!(hub.get(&format!("/v1/market/addon?id={addon}"), Some(&buyer)).0, 404);
    assert_eq!(hub.act("staff.version", &buyer, json!({ "id": version, "approve": true })).0, 404);
    assert_eq!(hub.send("GET", &format!("/v1/market/file/version/{version}"), Some(&warden), &[], b"").1, zip(1), "staff read it first");
    assert_eq!(hub.act("staff.version", &warden, json!({ "id": version, "approve": true })).0, 200);
    let listed = hub.get("/v1/market/addons?q=drift&price=paid", None).1;
    assert_eq!((listed["addons"][0]["title"].as_str(), listed["addons"][0]["price"].as_i64()), (Some("Drift pack"), Some(500)));
    assert_eq!(hub.get("/v1/market/addons?q=100%25", None).1["addons"].as_array().unwrap().len(), 0);

    // Buying: Stripe's page, then Stripe's word. Nothing before that.
    assert_eq!(hub.send("GET", &format!("/v1/market/file/addon/{addon}"), None, &[], b"").0, 401);
    assert_eq!(hub.send("GET", &format!("/v1/market/file/addon/{addon}"), Some(&buyer), &[], b"").0, 403);
    let (s, pay) = hub.act("addon.get", &buyer, json!({ "id": addon }));
    assert_eq!((s, pay["url"].as_str()), (200, Some("https://checkout.stripe.example/c/pay/cs_test_1")));
    let asked = calls(&seen, "POST /v1/checkout/sessions").pop().unwrap();
    for part in ["metadata%5Bkind%5D=gameroo-addon", "line_items%5B0%5D%5Bprice_data%5D%5Bunit_amount%5D=500", "line_items%5B0%5D%5Bprice_data%5D%5Bcurrency%5D=usd", "success_url=https%3A%2F%2Faddons.example%2F%23%2Faddon%2F"] {
        assert!(asked.contains(part), "{part} in {asked}");
    }
    assert_eq!(hub.send("GET", &format!("/v1/market/file/addon/{addon}"), Some(&buyer), &[], b"").0, 403);
    assert_eq!(hub.paid("gameroo-addon", "cs_u", "pi_u", buyer_id, addon, 500, 400), 200, "less than the price: taken as nothing");
    assert_eq!(hub.send("GET", &format!("/v1/market/file/addon/{addon}"), Some(&buyer), &[], b"").0, 403);
    assert_eq!(hub.paid("gameroo-addon", "cs_a", "pi_a", buyer_id, addon, 500, 500), 200);
    assert_eq!(hub.paid("gameroo-addon", "cs_a", "pi_a", buyer_id, addon, 500, 500), 200, "told twice");
    let (s, file) = hub.send("GET", &format!("/v1/market/file/addon/{addon}"), Some(&buyer), &[], b"");
    assert_eq!((s, file), (200, zip(1)));
    let me = hub.get("/v1/market/me", Some(&buyer)).1;
    // The creator is paid at once: nothing is held, and there is no refund to ask for.
    assert_eq!((me["purchases"].as_array().unwrap().len(), me["purchases"][0]["state"].as_str()), (1, Some("released")));
    let sale = calls(&seen, "POST /v1/transfers");
    assert_eq!(sale.len(), 1, "paid out once, though Stripe told us twice");
    for part in ["amount=450", "destination=acct_maker", "source_transaction=ch_test_1"] {
        assert!(sale[0].contains(part), "{part} in {}", sale[0]);
    }
    assert!(sale[0].to_ascii_lowercase().contains("idempotency-key: mk-purchase-1-pay"));
    let seller = hub.get("/v1/market/me", Some(&maker)).1;
    assert_eq!((seller["creator"]["pending"].as_i64(), seller["creator"]["paid_out"].as_i64()), (Some(0), Some(450)));
    assert_eq!(hub.act("addon.review", &buyer, json!({ "id": addon, "rating": 4, "body": "Slides well." })).0, 200);
    assert_eq!(hub.act("addon.refund", &buyer, json!({ "id": addon, "reason": "It crashes my server on start." })).0, 409);
    assert!(calls(&seen, "POST /v1/refunds").is_empty());

    // A request, an application, a paid job, a delivery, and the release that pays the creator.
    let (s, r) = hub.act("request.save", &buyer, json!({ "title": "A taxi job", "body": "Drive passengers around the city for fares.", "category": "script", "budget": 5000 }));
    assert_eq!(s, 200, "{r}");
    let request = r["id"].as_i64().unwrap();
    assert_eq!(hub.act("apply", &maker, json!({ "request": request, "price": 4000, "days": 7, "message": "I have built two of these before." })).0, 200);
    assert_eq!(hub.get(&format!("/v1/market/request?id={request}"), Some(&warden)).1["applications"].as_array().unwrap().len(), 1);
    let app = hub.get(&format!("/v1/market/request?id={request}"), Some(&buyer)).1["applications"][0]["id"].as_i64().unwrap();
    let (s, j) = hub.act("application.accept", &buyer, json!({ "id": app }));
    assert_eq!((s, j["url"].is_string()), (200, true), "{j}");
    let job = j["job"].as_i64().unwrap();
    let deliver = json!({ "kind": "delivery", "id": job, "name": "taxi.zip", "note": "Here it is" });
    assert_eq!(hub.zip(&maker, deliver.clone(), &zip(2)).0, 409, "not before it is paid");
    assert_eq!(hub.paid("gameroo-job", "cs_w", "pi_w", buyer_id, job, 100, 100), 200, "not the job's price: taken as nothing");
    assert_eq!(hub.get(&format!("/v1/market/job?id={job}"), Some(&maker)).1["job"]["state"], "unpaid");
    assert_eq!(hub.paid("gameroo-job", "cs_j", "pi_j", buyer_id, job, 4000, 4000), 200);
    assert_eq!(hub.get(&format!("/v1/market/job?id={job}"), Some(&maker)).1["job"]["state"], "working");
    assert_eq!(hub.get(&format!("/v1/market/job?id={job}"), Some(&warden)).0, 200);
    assert_eq!(hub.act("job.release", &buyer, json!({ "id": job })).0, 409);
    assert_eq!(hub.zip(&buyer, deliver.clone(), &zip(2)).0, 403);
    assert_eq!(hub.zip(&maker, deliver, &zip(2)).0, 200);
    assert_eq!(hub.send("GET", &format!("/v1/market/file/delivery/{job}"), Some(&buyer), &[], b"").1, zip(2));
    assert_eq!(hub.act("job.release", &maker, json!({ "id": job })).0, 403, "the client releases");
    let (s, done) = hub.act("job.release", &buyer, json!({ "id": job }));
    assert_eq!((s, done["settling"].is_null()), (200, true), "{done}");
    let transfers = calls(&seen, "POST /v1/transfers").split_off(1);
    assert_eq!(transfers.len(), 1);
    for part in ["amount=3600", "destination=acct_maker", "source_transaction=ch_test_1", "currency=usd"] {
        assert!(transfers[0].contains(part), "{part} in {}", transfers[0]);
    }
    assert!(transfers[0].to_ascii_lowercase().contains("idempotency-key: mk-job-1-pay"));
    assert_eq!(hub.get(&format!("/v1/market/job?id={job}"), Some(&buyer)).1["job"]["state"], "released");
    assert_eq!(hub.act("job.release", &buyer, json!({ "id": job })).0, 409, "once");
    assert_eq!(calls(&seen, "POST /v1/transfers").len(), 2);
    assert_eq!(hub.get("/v1/market/me", Some(&maker)).1["creator"]["paid_out"], 450 + 3600);
    assert_eq!(hub.act("job.review", &buyer, json!({ "id": job, "rating": 5, "body": "Fast and tidy." })).0, 200);
    assert_eq!(hub.get(&format!("/v1/market/creator?id={maker_id}"), None).1["job_reviews"][0]["rating"], 5);
    assert_eq!(hub.get("/v1/market/staff", Some(&buyer)).0, 403);
    assert!(hub.get("/v1/market/staff", Some(&warden)).1["stuck"].as_array().unwrap().is_empty());
    for call in seen.lock().unwrap().iter() {
        assert!(call.to_ascii_lowercase().contains("authorization: bearer sk_test_key"), "the key goes in a header");
        assert!(!call.contains("example.com"), "no email address goes to Stripe");
    }
}

#[test]
fn nothing_can_be_charged_while_payments_are_off_and_free_addons_still_work() {
    let (stripe, seen) = fake_stripe();
    let hub = start("free", &stripe, false);
    let (maker, _) = hub.register("Maker");
    let (buyer, _) = hub.register("Buyer");
    let (warden, warden_id) = hub.register("Warden");
    hub.make_admin(warden_id);
    assert_eq!(hub.get("/v1/market/config", None).1["paid"], false);
    assert_eq!(hub.act("payouts.connect", &maker, json!({})).0, 409);
    let mut draft = json!({ "title": "Drift pack", "summary": "Ten tuned drift cars.", "description": "", "category": "vehicle", "price": 500 });
    assert_eq!(hub.act("addon.save", &maker, draft.clone()).1["field"], "price");
    draft["price"] = 0.into();
    let addon = hub.act("addon.save", &maker, draft).1["id"].as_i64().unwrap();
    let version = hub.zip(&maker, json!({ "kind": "version", "id": addon, "version": "1.0", "name": "drift.zip" }), &zip(3)).1["version"].as_i64().unwrap();
    assert_eq!(hub.act("staff.version", &warden, json!({ "id": version, "approve": false, "note": "It has an exe in it." })).0, 200);
    assert_eq!(hub.get("/v1/market/addons", None).1["addons"].as_array().unwrap().len(), 0);
    let version = hub.zip(&maker, json!({ "kind": "version", "id": addon, "version": "1.1", "name": "drift.zip" }), &zip(4)).1["version"].as_i64().unwrap();
    assert_eq!(hub.act("staff.version", &warden, json!({ "id": version, "approve": true })).0, 200);
    assert_eq!(hub.act("addon.get", &buyer, json!({ "id": addon })).1["owned"], true);
    assert_eq!(hub.send("GET", &format!("/v1/market/file/addon/{addon}"), Some(&buyer), &[], b"").1, zip(4));
    // A free addon's file has a public address that a cache in front may keep: only while it is the live version of a live addon.
    let url = hub.act("file.ticket", &buyer, json!({ "kind": "addon", "id": addon })).1["url"].as_str().unwrap().to_owned();
    assert!(url.starts_with("/v1/market/dl/") && url.ends_with("/drift.zip"), "{url}");
    assert_eq!(hub.send("GET", &url, None, &[], b""), (200, zip(4)));
    assert_eq!(hub.send("GET", &url.replace("drift.zip", "other.zip"), None, &[], b"").0, 404);
    assert!(hub.act("file.ticket", &warden, json!({ "kind": "version", "id": version })).1["ticket"].is_string(), "one version is still by link");
    assert_eq!(hub.act("addon.state", &maker, json!({ "id": addon, "hidden": true })).0, 200);
    assert_eq!(hub.send("GET", &url, None, &[], b"").0, 404, "hidden: no longer public");
    // Whoever has it still sees its page; nobody else does.
    assert_eq!(hub.get(&format!("/v1/market/addon?id={addon}"), Some(&buyer)).1["addon"]["state"], "hidden");
    assert_eq!(hub.get(&format!("/v1/market/addon?id={addon}"), None).0, 404);
    assert_eq!(hub.act("addon.state", &maker, json!({ "id": addon, "hidden": false })).0, 200);
    assert_eq!(hub.act("addon.report", &buyer, json!({ "id": addon, "reason": "It steals admin rights." })).0, 200);
    assert_eq!(hub.get("/v1/market/staff", Some(&warden)).1["reports"].as_array().unwrap().len(), 1);
    assert_eq!(hub.get("/v1/market/me", Some("no-such-session")).0, 401);
    assert_eq!(hub.act("no.such", &buyer, json!({})).0, 404);
    assert!(seen.lock().unwrap().is_empty(), "Stripe is never called while payments are off");
}

#[test]
fn zips_come_in_pieces_staff_send_any_size_and_see_the_scan() {
    let (stripe, _) = fake_stripe();
    let (vt, sent) = fake_virustotal();
    let hub = start_with("pieces", &stripe, false, Some(&vt), None);
    let ((maker, _), (other, _), (warden, warden_id)) = (hub.register("Maker"), hub.register("Other"), hub.register("Warden"));
    hub.make_admin(warden_id);
    assert_eq!(hub.get("/v1/market/config", None).1["scans"], true);
    let draft = |title: &str| json!({ "title": title, "summary": "Ten tuned drift cars.", "description": "", "category": "vehicle", "price": 0 });
    let addon = hub.act("addon.save", &maker, draft("Drift pack")).1["id"].as_i64().unwrap();

    // A creator's file in two pieces. A piece out of turn is refused, and the site can ask where it got to.
    let file = zip(5);
    let begin = json!({ "kind": "version", "id": addon, "version": "1.0", "name": "drift.zip", "notes": "First", "size": file.len() });
    let mut over = begin.clone();
    over["size"] = ((1 << 20) + 1).into();
    assert_eq!(hub.act("upload.begin", &maker, over).0, 413, "a creator's limit");
    let (s, up) = hub.act("upload.begin", &maker, begin);
    assert_eq!(s, 200, "{up}");
    let piece = |at: usize| format!("/v1/market/chunk/{}?at={at}", up["upload"]);
    assert_eq!(hub.put(&piece(0), &other, &file[..100]).0, 404, "someone else's upload");
    assert_eq!(hub.put(&piece(0), &maker, &file[..100]), (200, json!({ "received": 100 })));
    assert_eq!(hub.put(&piece(0), &maker, &file[..100]).0, 416);
    assert_eq!(hub.put(&piece(100), &maker, &[&file[100..], b"more than was said"].concat()).0, 416);
    assert_eq!(hub.act("upload.state", &maker, json!({ "id": up["upload"] })).1["received"], 100);
    let (s, done) = hub.put(&piece(100), &maker, &file[100..]);
    assert_eq!((s, &done["done"]), (200, &json!(true)), "{done}");
    let version = done["version"].as_i64().unwrap();
    assert_eq!(hub.put(&piece(100), &maker, &file[100..]).0, 404, "it is finished");

    // Staff see it waiting with its scan: first sent to be scanned, then the result.
    let waiting = || hub.get("/v1/market/staff", Some(&warden)).1["versions"][0].clone();
    assert_eq!((waiting()["id"].as_i64(), waiting()["scan"].is_null()), (Some(version), true));
    assert_eq!(hub.act("staff.tick", &warden, json!({})).0, 200);
    assert_eq!(waiting()["scan"], "sent");
    let head = sent.lock().unwrap()[0].clone();
    let sha = waiting()["sha256"].as_str().unwrap().to_owned();
    assert!(head.starts_with("POST /files ") && head.contains(&format!("filename=\"{sha}.zip\"")) && !head.contains("drift.zip"), "{head}");
    assert_eq!(hub.act("staff.tick", &warden, json!({})).0, 200);
    let w = waiting();
    assert_eq!((&w["scan"], &w["malicious"], &w["suspicious"], &w["undetected"]), (&json!("done"), &json!(2), &json!(1), &json!(60)), "{w}");
    assert_eq!(sent.lock().unwrap().len(), 1, "sent once");
    assert_eq!(hub.act("staff.rescan", &maker, json!({ "id": version })).0, 404, "staff only");
    assert_eq!(hub.act("staff.rescan", &warden, json!({ "id": version })).0, 200);
    assert!(waiting()["scan"].is_null());

    // A download link works for its one file, without being signed in.
    assert_eq!(hub.act("file.ticket", &other, json!({ "kind": "version", "id": version })).0, 403, "not theirs to have");
    let ticket = hub.act("file.ticket", &warden, json!({ "kind": "version", "id": version })).1["ticket"].as_str().unwrap().to_owned();
    assert_eq!(hub.send("GET", &format!("/v1/market/file/version/{version}?t={ticket}"), None, &[], b""), (200, file.clone()));
    assert_eq!(hub.send("GET", &format!("/v1/market/file/version/{}?t={ticket}", version + 1), None, &[], b"").0, 403);
    assert_eq!(hub.send("GET", &format!("/v1/market/file/version/{version}?t=nope"), None, &[], b"").0, 403);

    // Staff's own file can be any size (here 33 MiB against a 1 MiB limit), and still waits for approval.
    let own = hub.act("addon.save", &warden, draft("Staff pack")).1["id"].as_i64().unwrap();
    let mut big = b"PK\x03\x04".to_vec();
    big.resize((33 << 20) + 5, 7);
    let (s, up) = hub.act("upload.begin", &warden, json!({ "kind": "version", "id": own, "version": "2.0", "name": "big.zip", "size": big.len() }));
    assert_eq!(s, 200, "{up}");
    let step = up["chunk"].as_u64().unwrap() as usize;
    let mut last = Value::Null;
    for (i, part) in big.chunks(step).enumerate() {
        let (s, v) = hub.put(&format!("/v1/market/chunk/{}?at={}", up["upload"], i * step), &warden, part);
        assert_eq!(s, 200, "{v}");
        last = v;
    }
    assert_eq!((&last["done"], &last["received"]), (&json!(true), &json!(big.len())));
    assert_eq!(hub.get("/v1/market/addons", None).1["addons"].as_array().unwrap().len(), 0, "not public before it is approved");
    let listed = hub.get("/v1/market/staff", Some(&warden)).1;
    assert_eq!((listed["versions"].as_array().unwrap().len(), listed["usage"]["pending"].as_u64()), (2, Some((file.len() + big.len()) as u64)));
    // A big file goes to the address VirusTotal gives out for it.
    assert_eq!(hub.act("staff.tick", &warden, json!({})).0, 200);
    let heads = sent.lock().unwrap().clone();
    assert!(heads.len() == 2 && heads[1].starts_with("POST /big "), "{heads:?}");
    assert_eq!(hub.act("staff.version", &warden, json!({ "id": last["version"], "approve": true })).0, 200);
    assert_eq!(hub.get("/v1/market/addons", None).1["addons"].as_array().unwrap().len(), 1);
    // What nothing names any more is removed from the disk: the rejected file goes, the approved one stays.
    assert_eq!(hub.act("staff.version", &warden, json!({ "id": version, "approve": false, "note": "It has an exe in it." })).0, 200);
    assert_eq!(hub.act("staff.tick", &warden, json!({})).0, 200);
    let kept: Vec<u64> = std::fs::read_dir(hub.data.join("market").join("zip")).unwrap().map(|e| e.unwrap().metadata().unwrap().len()).collect();
    assert_eq!(kept, vec![big.len() as u64]);
    assert_eq!(std::fs::read_dir(hub.data.join("market").join("part")).unwrap().count(), 0);
}
