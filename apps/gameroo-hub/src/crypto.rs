//! Crypto payments for the addons marketplace, through OxaPay
//! (GAMEROO-HUB.md, Addons). A buyer pays an OxaPay invoice in US dollars,
//! with the coin of their choice; OxaPay turns it into USDT in the hub's
//! OxaPay balance. Each creator's part is kept on the hub's books and sent
//! to the USDT address they set, once enough is owed to be worth the
//! network's fee.
//!
//!   POST /v1/crypto/oxapay    OxaPay's callbacks, signed with the key of
//!                             the service they come from
//!
//! A payout is a row before it is asked for, and only one per creator is
//! in flight: one OxaPay never answered stays `unknown` until staff look.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use crate::accounts::{Fail, now};
use crate::auth::{Accounts, blocking};
use crate::config::Addons;
use crate::market::{Checkout, Sent};
use crate::serve::{Class, Hub, error};

/// How long a buyer has to pay an invoice, in minutes.
const LIFETIME: u64 = 60;

/// One call to OxaPay: its HTTP status and answer. `key` is the header that
/// carries the key and the key; `body` given: a POST.
fn call(site: &Addons, path: &str, key: Option<(&str, &str)>, body: Option<&Value>) -> Result<(u16, Value), String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(25))).http_status_as_error(false).build().into();
    let url = format!("{}{path}", site.oxapay_api);
    let res = match body {
        Some(b) => {
            let mut req = agent.post(&url).header("Content-Type", "application/json");
            if let Some((h, k)) = key {
                req = req.header(h, k);
            }
            req.send(b.to_string().as_bytes())
        }
        None => {
            let mut req = agent.get(&url).header("Content-Type", "application/json");
            if let Some((h, k)) = key {
                req = req.header(h, k);
            }
            req.call()
        }
    };
    let mut res = match res {
        Ok(r) => r,
        Err(ureq::Error::Timeout(_)) => return Err("OxaPay timed out".into()),
        Err(_) => return Err("OxaPay could not be reached".into()),
    };
    let bytes = res.body_mut().with_config().limit(4 << 20).read_to_vec().unwrap_or_default();
    Ok((res.status().as_u16(), serde_json::from_slice(&bytes).unwrap_or(Value::Null)))
}

fn why(v: &Value) -> String {
    let e = &v["error"];
    let text = e["message"].as_str().or(v["message"].as_str()).unwrap_or("no reason given");
    text.chars().take(200).collect()
}

/// The OxaPay page where `c` is paid for (`c.order` is its order).
pub(crate) fn invoice(hub: &Hub, a: &Accounts, c: &Checkout) -> Result<String, Fail> {
    let site = hub.config.addons.as_ref().ok_or_else(|| Fail::new(404, None, "no marketplace"))?;
    let (Some(key), Some(order), Some(s)) = (&site.oxapay_merchant_key, c.order, &hub.config.supporter) else { return Err(Fail::new(409, None, "Crypto payments aren't open.")) };
    let body = json!({
        "amount": c.amount as f64 / 100.0,
        "currency": "USD",
        "lifetime": LIFETIME,
        "fee_paid_by_payer": 0,
        "under_paid_coverage": 1,
        "to_currency": "USDT",
        "mixed_payment": false,
        "callback_url": format!("{}/v1/crypto/oxapay", s.public_url),
        "return_url": format!("{}/#/addon/{}/paid", site.public_url, c.id),
        "order_id": format!("mk-c-{order}"),
        "description": format!("Addon: {}", c.title.chars().take(100).collect::<String>()),
    });
    let gone = |e: String| {
        eprintln!("market: crypto invoice for order {order}: {e}");
        Fail::new(502, None, "The crypto payment service can't be reached right now: try again in a minute.")
    };
    let (status, v) = call(site, "/v1/payment/invoice", Some(("merchant_api_key", key)), Some(&body)).map_err(gone)?;
    let (Some(url), Some(track)) = (v["data"]["payment_url"].as_str(), v["data"]["track_id"].as_str().map(str::to_owned).or_else(|| v["data"]["track_id"].as_i64().map(|t| t.to_string()))) else {
        return Err(gone(format!("OxaPay answered {status}: {}", why(&v))));
    };
    if !url.starts_with("https://") || url.len() > 4096 || track.is_empty() || track.len() > 64 {
        return Err(gone("no page given".into()));
    }
    a.db(|db| db.mk_crypto_tracked(order, &track, now()))?;
    Ok(url.to_owned())
}

/// Whether `body` was signed by OxaPay with `key` (HMAC-SHA512, hex).
pub fn signed(key: &str, header: &str, body: &[u8]) -> bool {
    let header = header.trim();
    if header.len() != 128 {
        return false;
    }
    let Some(sig) = (0..64).map(|i| u8::from_str_radix(&header[2 * i..2 * i + 2], 16).ok()).collect::<Option<Vec<u8>>>() else { return false };
    ring::hmac::verify(&ring::hmac::Key::new(ring::hmac::HMAC_SHA512, key.as_bytes()), body, &sig).is_ok()
}

/// OxaPay's callbacks: an invoice paid or refunded, a payout's progress.
pub async fn webhook(State(hub): State<Arc<Hub>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Webhook) {
        return r;
    }
    let Some(site) = hub.config.addons.clone() else { return error(StatusCode::NOT_FOUND, "not found") };
    let Ok(event) = serde_json::from_slice::<Value>(&body) else { return error(StatusCode::BAD_REQUEST, "not JSON") };
    let payout = event["type"].as_str() == Some("payout");
    let key = if payout { site.oxapay_payout_key.as_deref() } else { site.oxapay_merchant_key.as_deref() };
    let Some(key) = key else { return error(StatusCode::NOT_FOUND, "not found") };
    let signature = headers.get("hmac").and_then(|v| v.to_str().ok()).unwrap_or_default();
    if !signed(key, signature, &body) {
        return error(StatusCode::BAD_REQUEST, "the signature is wrong");
    }
    let hub2 = hub.clone();
    let done = blocking(&hub, move |a| {
        let track = event["track_id"].as_str().map(str::to_owned).or_else(|| event["track_id"].as_i64().map(|t| t.to_string())).unwrap_or_default();
        let status = event["status"].as_str().unwrap_or_default().to_ascii_lowercase();
        if track.is_empty() {
            return Ok(());
        }
        if payout {
            if a.db(|db| db.mk_payout_status(&track, &status, now()))? {
                println!("market: crypto payout {track} is {status}");
            }
            return Ok(());
        }
        match status.as_str() {
            "paid" | "manual_accept" => paid(&hub2, a, &site, &track),
            "refunded" => {
                if a.db(|db| db.mk_crypto_refunded(&track, now()))? {
                    println!("market: crypto payment {track} was refunded");
                }
                Ok(())
            }
            _ => Ok(()),
        }
    })
    .await;
    match done {
        // OxaPay counts a callback as taken only when it reads `ok`.
        Ok(()) => (StatusCode::OK, "ok").into_response(),
        Err(r) => r,
    }
}

/// An invoice OxaPay says was paid: asked of OxaPay again, then the addon
/// is the buyer's.
fn paid(hub: &Hub, a: &Accounts, site: &Addons, track: &str) -> Result<(), Fail> {
    let key = site.oxapay_merchant_key.as_deref().unwrap_or_default();
    let (status, v) = call(site, &format!("/v1/payment/{}", crate::supporter::form_escape(track)), Some(("merchant_api_key", key)), None).map_err(|e| {
        eprintln!("market: crypto payment {track} couldn't be checked: {e}");
        Fail::new(502, None, "OxaPay can't be reached")
    })?;
    let d = &v["data"];
    let state = d["status"].as_str().unwrap_or_default().to_ascii_lowercase();
    let order = d["order_id"].as_str().and_then(|o| o.strip_prefix("mk-c-")).and_then(|o| o.parse::<i64>().ok());
    let (true, Some(order)) = (status == 200 && matches!(state.as_str(), "paid" | "manual_accept"), order) else {
        eprintln!("market: crypto payment {track} isn't paid by OxaPay's account of it ({status}, {state})");
        return Ok(());
    };
    let cents = d["currency"].as_str().filter(|c| c.eq_ignore_ascii_case("usd")).and_then(|_| d["amount"].as_f64()).map(|x| (x * 100.0).round() as i64);
    let rules = crate::addons::rules(hub);
    let notes = a.db(|db| db.mk_tx(|| db.mk_crypto_paid(order, track, cents, &rules, now())))?;
    if !notes.is_empty() {
        println!("market: crypto order {order} paid ({track})");
    }
    crate::addons::send(hub, a, notes);
    Ok(())
}

/// Sends what each creator is owed in crypto, once it is enough. Run with
/// the marketplace's other timed work.
pub(crate) fn payouts(hub: &Hub, a: &Accounts) {
    let Some(site) = &hub.config.addons else { return };
    let Some(key) = site.oxapay_payout_key.as_deref() else { return };
    // One run at a time: the timer and staff can both start one.
    static BUSY: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let Ok(_running) = BUSY.try_lock() else { return };
    let rules = crate::addons::rules(hub);
    let due = match a.db(|db| db.mk_crypto_due(rules.crypto_payout, now())) {
        Ok(d) if !d.is_empty() => d,
        Ok(_) => return,
        Err(e) => return eprintln!("market: crypto payouts: {e}"),
    };
    // Each network's fee and smallest payout, as OxaPay says today.
    let costs = match call(site, "/v1/common/currencies", None, None) {
        Ok((200, v)) => v["data"]["USDT"]["networks"].clone(),
        Ok((s, v)) => return eprintln!("market: crypto payouts wait: OxaPay's fees answered {s}: {}", why(&v)),
        Err(e) => return eprintln!("market: crypto payouts wait: {e}"),
    };
    let Some(s) = &hub.config.supporter else { return };
    for (user, owed, address, network) in due {
        let n = &costs[network.as_str()];
        let (Some(fee), least) = (n["withdraw_fee"].as_f64(), n["withdraw_min"].as_f64().unwrap_or(0.0)) else {
            eprintln!("market: crypto payout to account {user} waits: OxaPay gives no fee for {network}");
            continue;
        };
        let fee = (fee * 100.0).ceil() as i64;
        let send = owed - fee;
        if send < 100 || (send as f64) / 100.0 < least {
            continue;
        }
        let id = match a.db(|db| db.mk_payout_begin(user, owed, fee, &address, &network, now())) {
            Ok(Some(id)) => id,
            Ok(None) => continue,
            Err(e) => return eprintln!("market: crypto payouts: {e}"),
        };
        let body = json!({
            "address": address,
            "currency": "USDT",
            "network": network,
            "amount": send as f64 / 100.0,
            "callback_url": format!("{}/v1/crypto/oxapay", s.public_url),
            "description": format!("{} payout {id}", hub.config.name),
        });
        let sent = match call(site, "/v1/payout", Some(("payout_api_key", key)), Some(&body)) {
            Ok((200, v)) => match v["data"]["track_id"].as_str().map(str::to_owned).or_else(|| v["data"]["track_id"].as_i64().map(|t| t.to_string())) {
                Some(t) => Sent::Taken(t),
                None => Sent::Unknown("OxaPay took it but gave no track id".into()),
            },
            // OxaPay said no: nothing left the balance.
            Ok((status @ 400..=499, v)) => Sent::Refused(format!("OxaPay answered {status}: {}", why(&v))),
            Ok((status, v)) => Sent::Unknown(format!("OxaPay answered {status}: {}", why(&v))),
            Err(e) => Sent::Unknown(e),
        };
        match &sent {
            Sent::Taken(t) => println!("market: crypto payout {id} of {send} cents to account {user} taken ({t})"),
            Sent::Refused(e) => eprintln!("market: crypto payout {id} to account {user} refused: {e}"),
            Sent::Unknown(e) => eprintln!("market: crypto payout {id} to account {user} may or may not have gone: staff must check OxaPay ({e})"),
        }
        match a.db(|db| db.mk_payout_end(id, &sent, now())) {
            Ok(notes) => crate::addons::send(hub, a, notes),
            Err(e) => eprintln!("market: crypto payout {id}: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_callback_is_taken_only_with_the_right_signature() {
        let body = br#"{"track_id":"1","status":"Paid"}"#;
        let sig: String = ring::hmac::sign(&ring::hmac::Key::new(ring::hmac::HMAC_SHA512, b"key"), body).as_ref().iter().map(|b| format!("{b:02x}")).collect();
        assert!(signed("key", &sig, body));
        assert!(!signed("other", &sig, body));
        assert!(!signed("key", &sig, br#"{"track_id":"2","status":"Paid"}"#));
        assert!(!signed("key", "", body));
        assert!(!signed("key", &sig[..120], body));
    }

    #[test]
    fn only_real_looking_addresses_are_taken() {
        use crate::market::wallet_ok;
        assert!(wallet_ok("Tron", "TJRabPrwbZy45sbavfcjinPJC18kjpRTv8"));
        assert!(!wallet_ok("Tron", "TJRabPrwbZy45sbavfcjinPJC18kjpRTv"));
        assert!(!wallet_ok("Tron", "0x52908400098527886E0F7030069857D2E4169EE7"));
        assert!(wallet_ok("BSC", "0x52908400098527886E0F7030069857D2E4169EE7"));
        assert!(!wallet_ok("BSC", "0x52908400098527886E0F7030069857D2E4169EZ7"));
        assert!(wallet_ok("Solana", "7EcDhSYGxXyscszYEp35KHN8vvw3svAuLKTzXwCFLtV"));
        assert!(wallet_ok("The Open Network", "EQDtFpEwcFAEcRe5mLVh2N6C0x-_hJEM7W61_JLnSF74p4q2"));
        assert!(!wallet_ok("Bitcoin", "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq"));
    }
}
