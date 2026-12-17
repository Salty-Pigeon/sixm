//! The hub's email end to end: a hub on this machine with a stand-in for
//! Postmark's API beside it. A forgotten password is reset through the link
//! in the mail, and a supporter payment sends a receipt.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gameroo_hub::config::{Email, Supporter};
use gameroo_hub::{Config, serve};
use larp_net::Identity;
use serde_json::{Value, json};

const PW: &str = "correct horse battery";
const NEW_PW: &str = "a much better password";
const SECRET: &str = "whsec_test_secret";

/// A stand-in for Postmark: takes every message, and hands on what it was
/// sent (the request's head, and its JSON body).
fn fake_postmark() -> (String, Receiver<(String, Value)>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            let (head, body) = loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got).to_string();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let length = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0);
                    if body.len() >= length || n == 0 {
                        break (head.to_owned(), body.to_owned());
                    }
                } else if n == 0 {
                    break (text, String::new());
                }
            };
            let answer = json!({ "ErrorCode": 0, "Message": "OK" }).to_string();
            let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len()).as_bytes());
            let _ = tx.send((head, serde_json::from_str(&body).unwrap_or(Value::Null)));
        }
    });
    (at, rx)
}

struct Hub {
    url: String,
}

fn start(name: &str, postmark: Option<&str>, payments: bool) -> Hub {
    let dir: PathBuf = std::env::temp_dir().join(format!("gameroo-email-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let config = Config {
        bind: "127.0.0.1:0".into(),
        data_dir: dir.join("data"),
        name: "GameRoo Test".into(),
        release_key: Identity::generate().unwrap().public_hex(),
        admin_token_sha256: gameroo_channel::sha256_hex(b"test-token"),
        trusted_proxy: Some("127.0.0.1".into()),
        extra_server_keys: Vec::new(),
        max_file_mib: 1,
        accounts: true,
        registration_open: true,
        source: None,
        community_webhook: None,
        supporter: payments.then(|| Supporter {
            stripe_secret_key: "sk_test_key".into(),
            stripe_webhook_secret: SECRET.into(),
            public_url: "https://hub.example".into(),
            price_cents: 500,
            currency: "usd".into(),
            tiers: 1,
            credits: 0,
            stripe_api: "http://127.0.0.1:9".into(),
        }),
        email: postmark.map(|api| Email {
            postmark_token: "pm-test-token".into(),
            from: "GameRoo <noreply@hub.example>".into(),
            public_url: "https://hub.example".into(),
            stream: "outbound".into(),
            postmark_api: api.into(),
        }),
        addons: None,
    };
    Hub { url: format!("http://{}", serve::spawn(config).unwrap()) }
}

/// A new client address each call, so the per-address limits don't meet.
fn new_ip() -> String {
    static N: AtomicU32 = AtomicU32::new(1);
    format!("2001:db8:{:x}::1", N.fetch_add(1, Ordering::Relaxed))
}

impl Hub {
    fn send(&self, path: &str, ip: &str, headers: &[(&str, String)], body: &str) -> (u16, Value) {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
        let mut req = agent.post(&format!("{}{path}", self.url)).header("Content-Type", "application/json").header("X-Forwarded-For", ip);
        for (k, v) in headers {
            req = req.header(*k, v);
        }
        let mut res = req.send(body.as_bytes()).unwrap();
        let text = res.body_mut().read_to_string().unwrap_or_default();
        (res.status().as_u16(), serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.send(path, &new_ip(), &[], &body.to_string())
    }

    fn get(&self, path: &str) -> u16 {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
        agent.get(&format!("{}{path}", self.url)).call().unwrap().status().as_u16()
    }

    fn register(&self, name: &str, email: &str) -> (String, i64) {
        let (s, v) = self.post("/v1/auth/register", json!({ "display_name": name, "email": email, "password": PW }));
        assert_eq!(s, 201, "{v}");
        (v["token"].as_str().unwrap().to_owned(), v["user"]["id"].as_i64().unwrap())
    }

    fn login(&self, login: &str, password: &str) -> u16 {
        self.post("/v1/auth/login", json!({ "login": login, "password": password })).0
    }
}

fn next(mail: &Receiver<(String, Value)>) -> (String, Value) {
    mail.recv_timeout(Duration::from_secs(10)).expect("an email")
}

fn none(mail: &Receiver<(String, Value)>) {
    assert!(mail.recv_timeout(Duration::from_millis(400)).is_err(), "no email");
}

/// The token in a reset mail's link.
fn link_token(text: &str) -> String {
    let at = text.find("https://hub.example/reset#").expect("a reset link") + "https://hub.example/reset#".len();
    text[at..].split_whitespace().next().unwrap().to_owned()
}

#[test]
fn a_forgotten_password_is_reset_through_the_emailed_link() {
    let (postmark, mail) = fake_postmark();
    let hub = start("reset", Some(&postmark), false);
    let (old_session, _) = hub.register("Roo", "roo@example.com");
    assert_eq!(hub.get("/reset"), 200);
    assert_eq!(hub.get("/reset.js"), 200);

    // No such account, or not an email: the same answer, and nothing is sent.
    assert_eq!(hub.post("/v1/auth/forgot", json!({ "email": "nobody@example.com" })), (200, json!({ "ok": true })));
    assert_eq!(hub.post("/v1/auth/forgot", json!({ "email": "not an email" })).0, 400);
    none(&mail);

    // The account's own address gets the link, sent with the token and from the hub's address.
    assert_eq!(hub.post("/v1/auth/forgot", json!({ "email": " Roo@Example.com " })), (200, json!({ "ok": true })));
    let (head, sent) = next(&mail);
    assert!(head.starts_with("POST /email "), "{head}");
    assert!(head.to_ascii_lowercase().contains("x-postmark-server-token: pm-test-token"), "{head}");
    assert_eq!((sent["To"].as_str(), sent["From"].as_str(), sent["MessageStream"].as_str()), (Some("roo@example.com"), Some("GameRoo <noreply@hub.example>"), Some("outbound")));
    assert_eq!(sent["Subject"], json!("Reset your GameRoo Test password"));
    let text = sent["TextBody"].as_str().unwrap();
    assert!(text.starts_with("Hi Roo,") && !text.contains(PW), "{text}");
    let token = link_token(text);

    // Asked again straight away: the same answer, and no second mail.
    assert_eq!(hub.post("/v1/auth/forgot", json!({ "email": "roo@example.com" })).0, 200);
    none(&mail);

    // A wrong token, or a password the hub wouldn't take, changes nothing.
    let (s, v) = hub.post("/v1/auth/reset", json!({ "token": "not-the-token", "new": NEW_PW }));
    assert_eq!((s, v["field"].as_str()), (400, Some("token")), "{v}");
    let (s, v) = hub.post("/v1/auth/reset", json!({ "token": token, "new": "short" }));
    assert_eq!((s, v["field"].as_str()), (400, Some("new")), "{v}");
    assert_eq!(hub.login("roo@example.com", PW), 200);

    // The link sets the password, ends every session and tells the account.
    assert_eq!(hub.post("/v1/auth/reset", json!({ "token": token, "new": NEW_PW })), (200, json!({ "ok": true })));
    let (_, told) = next(&mail);
    assert_eq!((told["To"].as_str(), told["Subject"].as_str()), (Some("roo@example.com"), Some("Your GameRoo Test password was changed")));
    assert_eq!(hub.login("roo@example.com", PW), 401);
    assert_eq!(hub.login("Roo", NEW_PW), 200);
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    let me = agent.get(&format!("{}/v1/me", hub.url)).header("Authorization", &format!("Bearer {old_session}")).call().unwrap();
    assert_eq!(me.status().as_u16(), 401, "the old session ended");

    // It works once.
    assert_eq!(hub.post("/v1/auth/reset", json!({ "token": token, "new": "yet another password" })).0, 400);
    assert_eq!(hub.login("Roo", NEW_PW), 200);
}

#[test]
fn one_address_asks_for_few_links() {
    let (postmark, _mail) = fake_postmark();
    let hub = start("limit", Some(&postmark), false);
    let ip = new_ip();
    let asked: Vec<u16> = (0..7).map(|_| hub.send("/v1/auth/forgot", &ip, &[], r#"{"email":"nobody@example.com"}"#).0).collect();
    assert_eq!(asked, [200, 200, 200, 200, 200, 429, 429]);
}

#[test]
fn a_hub_without_email_sends_none() {
    let hub = start("off", None, false);
    hub.register("Wombat", "wombat@example.com");
    assert_eq!(hub.post("/v1/auth/forgot", json!({ "email": "wombat@example.com" })).0, 404);
    assert_eq!(hub.post("/v1/auth/reset", json!({ "token": "x", "new": NEW_PW })).0, 404);
    assert_eq!(hub.get("/reset"), 404);
}

#[test]
fn a_supporter_payment_sends_a_receipt_once() {
    let (postmark, mail) = fake_postmark();
    let hub = start("receipt", Some(&postmark), true);
    let (_, id) = hub.register("Roo", "roo@example.com");
    let paid = json!({ "type": "checkout.session.completed", "data": { "object": {
        "id": "cs_test_1", "payment_intent": "pi_1", "payment_status": "paid", "amount_total": 1000, "currency": "usd",
        "metadata": { "kind": "gameroo-supporter", "user": id.to_string(), "tiers": "2", "credits": "0", "amount": "1000" },
    } } })
    .to_string();
    let event = || {
        let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, SECRET.as_bytes());
        let sig: String = ring::hmac::sign(&key, format!("{t}.{paid}").as_bytes()).as_ref().iter().map(|b| format!("{b:02x}")).collect();
        hub.send("/v1/stripe/webhook", &new_ip(), &[("Stripe-Signature", format!("t={t},v1={sig}"))], &paid).0
    };
    assert_eq!(event(), 200);
    let (_, sent) = next(&mail);
    assert_eq!((sent["To"].as_str(), sent["Subject"].as_str()), (Some("roo@example.com"), Some("Your GameRoo Test supporter receipt")));
    let text = sent["TextBody"].as_str().unwrap();
    assert!(text.contains("Paid: 10.00 USD") && text.contains("For: 2 queue tiers") && text.contains("Reference: pi_1"), "{text}");
    // Stripe tells again: nothing more is given, and no second receipt.
    assert_eq!(event(), 200);
    none(&mail);
}
