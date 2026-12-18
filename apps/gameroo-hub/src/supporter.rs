//! Supporter payments (GAMEROO-HUB.md, Supporters): a signed-in player pays
//! through Stripe Checkout, and each one bought gives the account tiers
//! (`users.supporter_tiers`) and, if the hub is set to give any, credits.
//!
//! The hub never sees a card. It asks Stripe for a checkout page, sends the
//! player's browser there, and gives the tiers and credits only when Stripe
//! tells it, in a signed webhook, that the money came. A refund or a
//! dispute takes them back. Nothing about the account but its id goes to
//! Stripe. When the hub sends email (`crate::mail`), the payer gets a receipt.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::accounts::{Fail, now};
use crate::auth::{blocking, signed_in};
use crate::config::Supporter;
use crate::page;
use crate::serve::{Class, Hub, error, reply};

/// The biggest webhook event read (Stripe's are a few KiB).
pub const MAX_EVENT: usize = 256 * 1024;
/// The most bought in one payment.
pub const MAX_QUANTITY: u32 = 100;
/// How old a webhook's signature may be (Stripe's own default).
const SIGNATURE_SECS: u64 = 300;
/// What marks a checkout as one of ours, in its metadata.
const KIND: &str = "gameroo-supporter";

/// What one costs and gives, for `/v1/me`.
pub fn offer(s: &Supporter) -> Value {
    json!({ "price_cents": s.price_cents, "currency": s.currency, "tiers": s.tiers, "credits": s.credits, "max_quantity": MAX_QUANTITY })
}

fn supporter(hub: &Hub) -> Result<&Supporter, Response> {
    hub.config.supporter.as_ref().ok_or_else(|| error(StatusCode::NOT_FOUND, "this hub takes no supporter payments"))
}

/// `s` as a form value (`application/x-www-form-urlencoded`).
pub(crate) fn form_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// What Stripe is asked for: one payment of `quantity` for account `user`.
fn checkout_form(s: &Supporter, name: &str, user: i64, quantity: u32) -> String {
    let tiers = s.tiers as u64 * quantity as u64;
    let credits = s.credits * quantity as u64;
    let mut product = format!("{name} supporter: {} queue tier{}", s.tiers, if s.tiers == 1 { "" } else { "s" });
    if s.credits > 0 {
        product.push_str(&format!(" and {} credits", s.credits));
    }
    let fields: [(&str, String); 14] = [
        ("mode", "payment".into()),
        ("success_url", format!("{}/supporter/thanks", s.public_url)),
        ("cancel_url", format!("{}/supporter/cancelled", s.public_url)),
        ("client_reference_id", user.to_string()),
        ("line_items[0][quantity]", quantity.to_string()),
        ("line_items[0][price_data][currency]", s.currency.clone()),
        ("line_items[0][price_data][unit_amount]", s.price_cents.to_string()),
        ("line_items[0][price_data][product_data][name]", product),
        ("metadata[kind]", KIND.into()),
        ("metadata[user]", user.to_string()),
        ("metadata[tiers]", tiers.to_string()),
        ("metadata[credits]", credits.to_string()),
        ("metadata[amount]", (s.price_cents * quantity as u64).to_string()),
        ("payment_intent_data[metadata][kind]", KIND.into()),
    ];
    fields.iter().map(|(k, v)| format!("{}={}", form_escape(k), form_escape(v))).collect::<Vec<_>>().join("&")
}

/// Asks Stripe for a checkout page: its address. The key is a secret, so
/// errors say only what Stripe answered.
fn create_checkout(s: &Supporter, form: &str) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).http_status_as_error(false).build().into();
    let res = agent
        .post(&format!("{}/v1/checkout/sessions", s.stripe_api))
        .header("Authorization", &format!("Bearer {}", s.stripe_secret_key))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send(form.as_bytes());
    let mut res = match res {
        Ok(r) => r,
        Err(ureq::Error::Timeout(_)) => return Err("timed out".into()),
        Err(_) => return Err("could not be reached".into()),
    };
    let status = res.status();
    let bytes = res.body_mut().with_config().limit(MAX_EVENT as u64).read_to_vec().unwrap_or_default();
    let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if !status.is_success() {
        let why = v["error"]["message"].as_str().unwrap_or_default();
        return Err(format!("answered {status}: {why}"));
    }
    match v["url"].as_str() {
        Some(url) if url.starts_with("https://") && url.len() <= 4096 => Ok(url.to_owned()),
        _ => Err("gave no checkout page".into()),
    }
}

#[derive(Deserialize)]
struct Checkout {
    #[serde(default = "one")]
    quantity: u32,
}

fn one() -> u32 {
    1
}

/// `POST /v1/me/supporter/checkout {quantity}` → `{url}`: the Stripe page
/// where the signed-in account pays for `quantity`.
pub async fn checkout(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Auth) {
        return r;
    }
    let s = match supporter(&hub) {
        Ok(s) => s.clone(),
        Err(r) => return r,
    };
    let (me, _) = match signed_in(&hub, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(want) = serde_json::from_slice::<Checkout>(if body.is_empty() { b"{}" } else { &body }) else {
        return error(StatusCode::BAD_REQUEST, "the body is {\"quantity\": n}");
    };
    if !(1..=MAX_QUANTITY).contains(&want.quantity) {
        return error(StatusCode::BAD_REQUEST, format!("buy 1 to {MAX_QUANTITY} at a time"));
    }
    let form = checkout_form(&s, &hub.config.name, me.id, want.quantity);
    match tokio::task::spawn_blocking(move || create_checkout(&s, &form)).await {
        Ok(Ok(url)) => reply(StatusCode::OK, json!({ "url": url })),
        Ok(Err(e)) => {
            eprintln!("supporter: Stripe {e}");
            error(StatusCode::BAD_GATEWAY, "The payment page can't be opened right now: try again in a minute.")
        }
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "the request failed"),
    }
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || s.len() > 128 {
        return None;
    }
    (0..s.len() / 2).map(|i| u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()).collect()
}

/// Whether `header` (Stripe's `Stripe-Signature`: `t=<unix>,v1=<hex>,...`)
/// signs `body` with `secret`, at a time within [`SIGNATURE_SECS`] of `at`.
pub fn signed(secret: &str, header: &str, body: &[u8], at: u64) -> bool {
    let mut time = None;
    let mut sigs = Vec::new();
    for part in header.split(',') {
        match part.trim().split_once('=') {
            Some(("t", t)) => time = t.parse::<u64>().ok(),
            Some(("v1", s)) => sigs.push(s),
            _ => {}
        }
    }
    let Some(time) = time else { return false };
    if time.abs_diff(at) > SIGNATURE_SECS {
        return false;
    }
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret.as_bytes());
    let mut signed = format!("{time}.").into_bytes();
    signed.extend_from_slice(body);
    sigs.iter().filter_map(|s| unhex(s)).any(|sig| ring::hmac::verify(&key, &signed, &sig).is_ok())
}

/// A checkout that was paid: the account's tiers and credits.
fn paid(hub: &Hub, s: &Supporter, session: &Value) -> Result<(), Fail> {
    let text = |k: &str| session[k].as_str().unwrap_or_default();
    let meta = |k: &str| session["metadata"][k].as_str().unwrap_or_default();
    // Another product sold from the same Stripe account, or a payment still on its way.
    if meta("kind") != KIND || text("payment_status") != "paid" {
        return Ok(());
    }
    let (checkout, payment) = (text("id"), text("payment_intent"));
    let amount = session["amount_total"].as_i64().unwrap_or(0);
    let read = (meta("user").parse::<i64>(), meta("tiers").parse::<u32>(), meta("credits").parse::<i64>(), meta("amount").parse::<i64>());
    let (Ok(user), Ok(tiers), Ok(credits), Ok(price)) = read else {
        eprintln!("supporter: checkout {checkout} paid, but its metadata can't be read: nothing given");
        return Ok(());
    };
    // What was promised when the checkout was made, if that much was paid.
    if checkout.is_empty() || tiers == 0 || text("currency") != s.currency || amount < price || price <= 0 {
        eprintln!("supporter: checkout {checkout} paid {amount} {} for {tiers} tiers, which isn't the price: nothing given", text("currency"));
        return Ok(());
    }
    let a = hub.accounts.as_ref().ok_or_else(|| Fail::new(404, None, "accounts are off on this hub"))?;
    match a.with_db(|db| db.grant_purchase(checkout, payment, user, tiers, credits.clamp(0, 100_000_000), amount, text("currency"), now())) {
        Ok(true) => {
            println!("supporter: account {user} paid {amount} {}: +{tiers} tiers, +{credits} credits (checkout {checkout})", text("currency"));
            // The receipt, when the hub sends email. The payment stands without it.
            if let (Some(mail), Ok(Some(u))) = (&hub.config.email, a.with_db(|db| db.user(user))) {
                let reference = if payment.is_empty() { checkout } else { payment };
                crate::mail::send_later(mail, crate::mail::receipt(&hub.config.name, &u, amount, text("currency"), tiers, credits, reference));
            }
        }
        Ok(false) => {}
        // A deleted account: there is nobody to give it to, and asking again won't help.
        Err(e) if e.status == 404 => eprintln!("supporter: checkout {checkout} paid for account {user}, which is gone: refund it by hand"),
        Err(e) => return Err(e),
    }
    Ok(())
}

/// A payment refunded in full, or disputed: what it gave is taken back.
fn taken_back(hub: &Hub, payment: &str, why: &str) -> Result<(), Fail> {
    let a = hub.accounts.as_ref().ok_or_else(|| Fail::new(404, None, "accounts are off on this hub"))?;
    if let Some(back) = a.with_db(|db| db.refund_purchase(payment, now()))? {
        println!("supporter: account {} {why}: -{} tiers, -{} credits", back.user, back.tiers, back.credits);
    }
    Ok(())
}

/// `POST /v1/stripe/webhook`: Stripe's events, signed with the webhook's
/// secret. Anything but 2xx makes Stripe send the event again later.
pub async fn webhook(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Webhook) {
        return r;
    }
    let s = match supporter(&hub) {
        Ok(s) => s.clone(),
        Err(r) => return r,
    };
    let signature = headers.get("stripe-signature").and_then(|v| v.to_str().ok()).unwrap_or_default();
    if !signed(&s.stripe_webhook_secret, signature, &body, now()) {
        return error(StatusCode::BAD_REQUEST, "the signature is wrong");
    }
    let Ok(event) = serde_json::from_slice::<Value>(&body) else { return error(StatusCode::BAD_REQUEST, "the event isn't JSON") };
    let hub2 = hub.clone();
    let done = blocking(&hub, move |_| {
        let object = &event["data"]["object"];
        match event["type"].as_str().unwrap_or_default() {
            // The marketplace's payments come through the same webhook (`crate::addons`).
            "checkout.session.completed" | "checkout.session.async_payment_succeeded" => paid(&hub2, &s, object).and_then(|()| crate::addons::paid(&hub2, object, None)),
            "charge.refunded" if object["refunded"].as_bool() == Some(true) => {
                let payment = object["payment_intent"].as_str().unwrap_or_default();
                taken_back(&hub2, payment, "was refunded").and_then(|()| crate::addons::taken_back(&hub2, payment, None, false).map(drop))
            }
            "charge.dispute.created" => {
                let payment = object["payment_intent"].as_str().unwrap_or_default();
                taken_back(&hub2, payment, "disputed the payment").and_then(|()| crate::addons::taken_back(&hub2, payment, None, true).map(drop))
            }
            _ => Ok(()),
        }
    })
    .await;
    match done {
        Ok(()) => reply(StatusCode::OK, json!({ "ok": true })),
        Err(r) => r,
    }
}

fn note(hub: &Hub, title: &str, text: &str) -> Response {
    let name = page::escape(&hub.config.name);
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta name=\"robots\" content=\"noindex\"><title>{title} · {name}</title>\
<style>body{{margin:0;background:#0b0b0c;color:#e8e8e8;font-family:Bahnschrift,'DIN Alternate','Arial Narrow',sans-serif}}main{{max-width:520px;margin:18vh auto 0;padding:0 24px}}h1{{font-size:34px;margin:0 0 12px}}p{{color:#a8a8a8;font-size:17px;line-height:1.5}}a{{color:#f5c518}}</style>\
</head><body><main><h1>{title}</h1><p>{text}</p><p><a href=\"/#account\">Back to {name}</a></p></main></body></html>"
    );
    page::secured(Html(html).into_response(), &[])
}

/// Where Stripe sends a player who paid.
pub async fn thanks(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Read) {
        return r;
    }
    note(&hub, "Thank you", "Your payment went through, and it goes toward more servers, more gamemodes and new features. Your queue tiers are added to your account within a minute. Go back to the launcher, or to the site below.")
}

/// Where Stripe sends a player who backed out.
pub async fn cancelled(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Read) {
        return r;
    }
    note(&hub, "Nothing was paid", "The payment was cancelled and nothing was charged.")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn a_webhook_is_believed_only_when_signed_and_fresh() {
        let (secret, body) = ("whsec_test", br#"{"type":"x"}"#);
        let sign = |secret: &str, t: u64| {
            let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret.as_bytes());
            let mut m = format!("{t}.").into_bytes();
            m.extend_from_slice(body);
            hex(ring::hmac::sign(&key, &m).as_ref())
        };
        let good = sign(secret, 1000);
        assert!(signed(secret, &format!("t=1000,v1={good}"), body, 1000));
        assert!(signed(secret, &format!("t=1000,v1={},v1={good},v0=zz", "0".repeat(64)), body, 1200), "any v1 may match");
        assert!(!signed(secret, &format!("t=1000,v1={good}"), body, 1000 + SIGNATURE_SECS + 1), "too old");
        assert!(!signed(secret, &format!("t=1001,v1={good}"), body, 1001), "the time is signed too");
        assert!(!signed(secret, &format!("t=1000,v1={}", sign("whsec_other", 1000)), body, 1000));
        assert!(!signed(secret, &format!("t=1000,v1={good}"), b"{}", 1000));
        for junk in ["", "v1=", "t=,v1=", "t=1000", "t=1000,v1=zz"] {
            assert!(!signed(secret, junk, body, 1000), "{junk}");
        }
    }

    #[test]
    fn stripe_is_asked_for_the_right_payment() {
        let s: Supporter = toml::from_str("stripe_secret_key = \"sk_test_x\"\nstripe_webhook_secret = \"whsec_x\"\npublic_url = \"https://hub.example\"\n").unwrap();
        let form = checkout_form(&s, "GameRoo", 42, 3);
        for part in [
            "mode=payment",
            "success_url=https%3A%2F%2Fhub.example%2Fsupporter%2Fthanks",
            "client_reference_id=42",
            "line_items%5B0%5D%5Bquantity%5D=3",
            "line_items%5B0%5D%5Bprice_data%5D%5Bcurrency%5D=usd",
            "line_items%5B0%5D%5Bprice_data%5D%5Bunit_amount%5D=500",
            "metadata%5Buser%5D=42",
            "metadata%5Btiers%5D=3",
            "metadata%5Bcredits%5D=0",
            "line_items%5B0%5D%5Bprice_data%5D%5Bproduct_data%5D%5Bname%5D=GameRoo%20supporter%3A%201%20queue%20tier",
            "metadata%5Bamount%5D=1500",
        ] {
            assert!(form.split('&').any(|f| f == part), "{part} in {form}");
        }
        assert!(!form.contains("sk_test"), "the key goes in a header");
    }
}
