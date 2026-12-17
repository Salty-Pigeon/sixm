//! The hub's own email (GAMEROO-HUB.md, Email): a password reset link, a
//! note that a password changed, and a supporter's receipt. Sent through
//! Postmark, as plain text, only to the account's own address.
//!
//! Mail goes out on a thread of its own, so an answer never waits for
//! Postmark and takes as long whether or not there was anything to send.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use crate::accounts::{RESET_SECS, User};
use crate::config::Email;

/// Messages on their way at once. Past that, new ones are dropped.
const SENDING_AT_ONCE: usize = 16;
static SENDING: AtomicUsize = AtomicUsize::new(0);

pub struct Message {
    pub to: String,
    pub subject: String,
    pub text: String,
    /// What the log calls it: never the address.
    pub what: String,
}

/// What Postmark is sent for `m`.
fn body(e: &Email, m: &Message) -> Value {
    json!({ "From": e.from, "To": m.to, "Subject": m.subject, "TextBody": m.text, "MessageStream": e.stream })
}

/// Sends `m` now. The token is a secret and the address is the player's, so
/// errors say only what Postmark answered.
pub fn send(e: &Email, m: &Message) -> Result<(), String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).http_status_as_error(false).build().into();
    let res = agent
        .post(&format!("{}/email", e.postmark_api))
        .header("Accept", "application/json")
        .header("Content-Type", "application/json")
        .header("X-Postmark-Server-Token", &e.postmark_token)
        .send(body(e, m).to_string().as_bytes());
    let mut res = match res {
        Ok(r) => r,
        Err(ureq::Error::Timeout(_)) => return Err("timed out".into()),
        Err(_) => return Err("could not be reached".into()),
    };
    let status = res.status();
    let bytes = res.body_mut().with_config().limit(64 * 1024).read_to_vec().unwrap_or_default();
    let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let code = v["ErrorCode"].as_i64().unwrap_or(-1);
    if status.is_success() && code == 0 {
        return Ok(());
    }
    // Postmark's words, unless they name an address.
    let why = v["Message"].as_str().filter(|w| !w.contains('@')).unwrap_or_default();
    Err(format!("answered {status}, error {code}: {why}"))
}

/// Sends `m` on a thread of its own. A failure is logged, nothing more: the
/// player asks again, or the payment stands without its receipt.
pub fn send_later(e: &Email, m: Message) {
    if SENDING.fetch_add(1, Ordering::Relaxed) >= SENDING_AT_ONCE {
        SENDING.fetch_sub(1, Ordering::Relaxed);
        eprintln!("email: too many on their way: {} not sent", m.what);
        return;
    }
    let e = e.clone();
    std::thread::spawn(move || {
        if let Err(why) = send(&e, &m) {
            eprintln!("email: {} not sent: Postmark {why}", m.what);
        }
        SENDING.fetch_sub(1, Ordering::Relaxed);
    });
}

/// The link that resets `u`'s password. The token is after the `#`, so it
/// is never sent to a web server or kept in its logs.
pub fn reset(e: &Email, hub: &str, u: &User, token: &str) -> Message {
    let text = format!(
        "Hi {name},\n\n\
Someone asked to reset the password of your {hub} account. To choose a new one, open this link within {mins} minutes:\n\n\
{url}/reset#{token}\n\n\
If that wasn't you, ignore this email: your password stays as it is.\n",
        name = u.display_name,
        mins = RESET_SECS / 60,
        url = e.public_url,
    );
    Message { to: u.email.clone(), subject: format!("Reset your {hub} password"), text, what: format!("account {}'s reset link", u.id) }
}

/// Told to the account whose password a reset link just changed.
pub fn changed(e: &Email, hub: &str, u: &User) -> Message {
    let text = format!(
        "Hi {name},\n\n\
The password of your {hub} account was just changed with a reset link, and every device was signed out.\n\n\
If that wasn't you, reset it again at {url} and use a password you use nowhere else.\n",
        name = u.display_name,
        url = e.public_url,
    );
    Message { to: u.email.clone(), subject: format!("Your {hub} password was changed"), text, what: format!("account {}'s password notice", u.id) }
}

/// `amount` of `currency`'s smallest unit, as people write it (`5.00 USD`).
/// The few currencies without cents are written whole.
pub fn money(amount: i64, currency: &str) -> String {
    let code = currency.to_ascii_uppercase();
    if matches!(code.as_str(), "JPY" | "KRW" | "VND" | "CLP" | "ISK" | "HUF" | "TWD" | "UGX" | "XAF" | "XOF" | "XPF") {
        format!("{amount} {code}")
    } else {
        format!("{}.{:02} {code}", amount / 100, amount % 100)
    }
}

/// A supporter's receipt: what was paid, what it gave, and the payment's
/// reference.
pub fn receipt(hub: &str, u: &User, amount: i64, currency: &str, tiers: u32, credits: i64, reference: &str) -> Message {
    let mut gave = format!("{tiers} queue tier{}", if tiers == 1 { "" } else { "s" });
    if credits > 0 {
        gave.push_str(&format!(" and {credits} credits"));
    }
    let text = format!(
        "Hi {name},\n\n\
Thank you for supporting {hub}. Your payment went through.\n\n\
Paid: {paid}\n\
For: {gave}\n\
Reference: {reference}\n\n\
It is on your account now, and it goes toward more servers, more gamemodes and new features.\n",
        name = u.display_name,
        paid = money(amount, currency),
    );
    Message { to: u.email.clone(), subject: format!("Your {hub} supporter receipt"), text, what: format!("account {}'s receipt", u.id) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_is_written_as_people_write_it() {
        assert_eq!(money(500, "usd"), "5.00 USD");
        assert_eq!(money(1505, "aud"), "15.05 AUD");
        assert_eq!(money(500, "jpy"), "500 JPY");
    }

    #[test]
    fn the_reset_link_keeps_its_token_out_of_the_request() {
        let e: Email = toml::from_str("postmark_token = \"t\"\nfrom = \"a@hub.example\"\npublic_url = \"https://hub.example\"\n").unwrap();
        let u = User { id: 7, display_name: "Roo".into(), email: "roo@example.com".into(), created: 0, updated: 0, disabled: false, super_admin: false, role: crate::accounts::Role::Player, tier_bonus: 0, supporter_tiers: 0 };
        let m = reset(&e, "GameRoo", &u, "TOKEN");
        assert!(m.text.contains("https://hub.example/reset#TOKEN") && m.text.contains("60 minutes"), "{}", m.text);
        assert!(!m.what.contains("roo@") && m.to == "roo@example.com");
        let sent = body(&e, &m);
        assert_eq!((sent["From"].as_str(), sent["MessageStream"].as_str()), (Some("a@hub.example"), Some("outbound")));
        let r = receipt("GameRoo", &u, 1000, "usd", 2, 0, "pi_1");
        assert!(r.text.contains("Paid: 10.00 USD") && r.text.contains("For: 2 queue tiers") && r.text.contains("Reference: pi_1"), "{}", r.text);
    }
}
