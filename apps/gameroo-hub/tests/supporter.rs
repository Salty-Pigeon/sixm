//! Supporter payments end to end: a hub on this machine, a stand-in for
//! Stripe's API beside it, and webhooks signed as Stripe signs them.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use gameroo_hub::config::Supporter;
use gameroo_hub::{Config, accounts, serve};
use larp_net::Identity;
use serde_json::{Value, json};

const SECRET: &str = "whsec_test_secret";
const PW: &str = "correct horse battery";

/// A stand-in for Stripe: answers every request with a checkout page, and
/// keeps what it was sent (headers and body).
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
            keep.lock().unwrap().push(String::from_utf8_lossy(&got).to_string());
            let body = json!({ "id": "cs_test_1", "url": "https://checkout.stripe.example/c/pay/cs_test_1" }).to_string();
            let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
        }
    });
    (at, seen)
}

struct Hub {
    url: String,
    data: PathBuf,
}

fn start(name: &str, stripe: Option<&str>) -> Hub {
    let dir = std::env::temp_dir().join(format!("gameroo-supporter-test-{name}-{}", std::process::id()));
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
        supporter: stripe.map(|api| Supporter {
            stripe_secret_key: "sk_test_key".into(),
            stripe_webhook_secret: SECRET.into(),
            public_url: "https://hub.example".into(),
            price_cents: 500,
            currency: "usd".into(),
            tiers: 1,
            credits: 5000,
            stripe_api: api.into(),
        }),
        email: None,
        addons: None,
    };
    Hub { url: format!("http://{}", serve::spawn(config).unwrap()), data }
}

impl Hub {
    fn call(&self, method: &str, path: &str, token: Option<&str>, headers: &[(&str, String)], body: &str) -> (u16, Value) {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
        let url = format!("{}{path}", self.url);
        let res = if method == "POST" {
            let mut req = agent.post(&url).header("Content-Type", "application/json");
            if let Some(t) = token {
                req = req.header("Authorization", &format!("Bearer {t}"));
            }
            for (k, v) in headers {
                req = req.header(*k, v);
            }
            req.send(body.as_bytes())
        } else {
            let mut req = agent.get(&url);
            if let Some(t) = token {
                req = req.header("Authorization", &format!("Bearer {t}"));
            }
            req.call()
        };
        let mut res = res.unwrap();
        let text = res.body_mut().read_to_string().unwrap_or_default();
        (res.status().as_u16(), serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    fn register(&self, name: &str) -> (String, i64) {
        let body = json!({ "display_name": name, "email": format!("{name}@example.com"), "password": PW });
        let (s, v) = self.call("POST", "/v1/auth/register", None, &[], &body.to_string());
        assert_eq!(s, 201, "{v}");
        (v["token"].as_str().unwrap().to_owned(), v["user"]["id"].as_i64().unwrap())
    }

    /// An event, signed as Stripe signs it (with `secret`).
    fn event(&self, secret: &str, event: &Value) -> u16 {
        let body = event.to_string();
        let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret.as_bytes());
        let sig: String = ring::hmac::sign(&key, format!("{t}.{body}").as_bytes()).as_ref().iter().map(|b| format!("{b:02x}")).collect();
        self.call("POST", "/v1/stripe/webhook", None, &[("Stripe-Signature", format!("t={t},v1={sig}"))], &body).0
    }

    fn credits(&self, id: i64) -> i64 {
        let db = accounts::Db::open(&accounts::db_path(&self.data)).unwrap();
        db.profile(id).unwrap().map_or(0, |p| serde_json::from_str::<Value>(&p.data).unwrap()["credits"].as_i64().unwrap_or(0))
    }
}

/// A paid checkout of `quantity`, as Stripe tells of it.
fn completed(checkout: &str, payment: &str, user: i64, quantity: i64) -> Value {
    json!({ "type": "checkout.session.completed", "data": { "object": {
        "id": checkout, "payment_intent": payment, "payment_status": "paid", "amount_total": 500 * quantity, "currency": "usd",
        "client_reference_id": user.to_string(),
        "metadata": { "kind": "gameroo-supporter", "user": user.to_string(), "tiers": quantity.to_string(), "credits": (5000 * quantity).to_string(), "amount": (500 * quantity).to_string() },
    } } })
}

#[test]
fn a_payment_gives_tiers_and_credits_and_a_refund_takes_them_back() {
    let (stripe, seen) = fake_stripe();
    let hub = start("pay", Some(&stripe));
    let (token, id) = hub.register("Roo");
    let (_, me) = hub.call("GET", "/v1/me", Some(&token), &[], "");
    assert_eq!((&me["tier"], &me["supporter_tiers"]), (&json!(0), &json!(0)));
    assert_eq!(me["supporter"], json!({ "price_cents": 500, "currency": "usd", "tiers": 1, "credits": 5000, "max_quantity": 100 }));

    // The checkout: signed in only, a sane quantity, and Stripe asked with the key.
    assert_eq!(hub.call("POST", "/v1/me/supporter/checkout", None, &[], "{}").0, 401);
    assert_eq!(hub.call("POST", "/v1/me/supporter/checkout", Some(&token), &[], r#"{"quantity":0}"#).0, 400);
    assert_eq!(hub.call("POST", "/v1/me/supporter/checkout", Some(&token), &[], r#"{"quantity":101}"#).0, 400);
    let (s, v) = hub.call("POST", "/v1/me/supporter/checkout", Some(&token), &[], r#"{"quantity":2}"#);
    assert_eq!((s, v["url"].as_str()), (200, Some("https://checkout.stripe.example/c/pay/cs_test_1")), "{v}");
    let asked = seen.lock().unwrap().pop().unwrap();
    assert!(asked.starts_with("POST /v1/checkout/sessions "), "{asked}");
    assert!(asked.to_ascii_lowercase().contains("authorization: bearer sk_test_key"), "{asked}");
    assert!(asked.contains(&format!("metadata%5Buser%5D={id}")) && asked.contains("line_items%5B0%5D%5Bquantity%5D=2"), "{asked}");
    assert!(!asked.contains("example.com"), "the email stays on the hub");

    // Nothing is given until Stripe says the money came, in a signed event.
    assert_eq!(hub.credits(id), 0);
    let paid = completed("cs_test_1", "pi_1", id, 2);
    assert_eq!(hub.event("whsec_wrong", &paid), 400);
    assert_eq!(hub.call("POST", "/v1/stripe/webhook", None, &[], &paid.to_string()).0, 400, "unsigned");
    assert_eq!(hub.credits(id), 0);
    assert_eq!(hub.event(SECRET, &paid), 200);
    let (_, me) = hub.call("GET", "/v1/me", Some(&token), &[], "");
    assert_eq!((&me["tier"], &me["supporter_tiers"], &me["tier_bonus"], hub.credits(id)), (&json!(2), &json!(2), &json!(0), 10_000));
    // Stripe tells again: given once.
    assert_eq!(hub.event(SECRET, &paid), 200);
    assert_eq!(hub.credits(id), 10_000);

    // Not ours, not paid yet, or paid less than the price: nothing given.
    let mut other = completed("cs_other", "pi_2", id, 1);
    other["data"]["object"]["metadata"]["kind"] = json!("something-else");
    let mut waiting = completed("cs_wait", "pi_3", id, 1);
    waiting["data"]["object"]["payment_status"] = json!("unpaid");
    let mut cheap = completed("cs_cheap", "pi_4", id, 5);
    cheap["data"]["object"]["amount_total"] = json!(500);
    for e in [&other, &waiting, &cheap, &json!({ "type": "customer.created", "data": { "object": {} } })] {
        assert_eq!(hub.event(SECRET, e), 200);
    }
    assert_eq!(hub.credits(id), 10_000);
    // The payment that was waiting comes through.
    waiting["type"] = json!("checkout.session.async_payment_succeeded");
    waiting["data"]["object"]["payment_status"] = json!("paid");
    assert_eq!(hub.event(SECRET, &waiting), 200);
    assert_eq!(hub.credits(id), 15_000);

    // A part refund changes nothing; a full one, or a dispute, takes it back once.
    let refund = |payment: &str, full: bool| json!({ "type": "charge.refunded", "data": { "object": { "id": "ch_1", "payment_intent": payment, "refunded": full } } });
    assert_eq!(hub.event(SECRET, &refund("pi_1", false)), 200);
    assert_eq!(hub.credits(id), 15_000);
    assert_eq!(hub.event(SECRET, &refund("pi_1", true)), 200);
    assert_eq!(hub.event(SECRET, &refund("pi_1", true)), 200);
    let (_, me) = hub.call("GET", "/v1/me", Some(&token), &[], "");
    assert_eq!((&me["tier"], &me["supporter_tiers"], hub.credits(id)), (&json!(1), &json!(1), 5000));
    assert_eq!(hub.event(SECRET, &json!({ "type": "charge.dispute.created", "data": { "object": { "id": "dp_1", "payment_intent": "pi_3" } } })), 200);
    let (_, me) = hub.call("GET", "/v1/me", Some(&token), &[], "");
    assert_eq!((&me["tier"], &me["supporter_tiers"], hub.credits(id)), (&json!(0), &json!(0), 0));

    assert_eq!(ureq::get(&format!("{}/supporter/thanks", hub.url)).call().unwrap().status().as_u16(), 200);
}

#[test]
fn a_hub_without_payments_takes_none() {
    let hub = start("off", None);
    let (token, id) = hub.register("Wombat");
    let (_, me) = hub.call("GET", "/v1/me", Some(&token), &[], "");
    assert_eq!(me["supporter"], Value::Null);
    assert_eq!(hub.call("POST", "/v1/me/supporter/checkout", Some(&token), &[], "{}").0, 404);
    assert_eq!(hub.event(SECRET, &completed("cs_1", "pi_1", id, 1)), 404);
    assert_eq!(hub.credits(id), 0);
}
