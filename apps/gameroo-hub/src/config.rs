//! `hub.toml`: where the hub listens and keeps its files, the release key,
//! the admin token's hash, whose `X-Forwarded-For` is believed, and whether
//! player accounts are on.

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use gameroo_channel::is_hex64;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "default_bind")]
    pub bind: String,
    /// Relative to the config file's folder.
    #[serde(default = "default_data")]
    pub data_dir: PathBuf,
    #[serde(default = "default_name")]
    pub name: String,
    /// The release key's public half (hex): what every manifest is signed with.
    pub release_key: String,
    /// SHA-256 (hex) of the admin token (`gameroo-hub token`).
    pub admin_token_sha256: String,
    /// Proxies whose `X-Forwarded-For` is believed: IPs or CIDRs, comma
    /// separated, or `loopback`. None: the peer's address is the client's.
    #[serde(default)]
    pub trusted_proxy: Option<String>,
    /// Server keys allowed to heartbeat besides the channels' servers.
    #[serde(default)]
    pub extra_server_keys: Vec<String>,
    /// The biggest file an admin may upload.
    #[serde(default = "default_max_file")]
    pub max_file_mib: u64,
    /// Player accounts (`data_dir/accounts.db`). Off: the account routes answer 404.
    #[serde(default = "yes")]
    pub accounts: bool,
    /// Whether new accounts may be made (sign-in still works when closed).
    #[serde(default = "yes")]
    pub registration_open: bool,
    /// Where this hub's and its launcher's source code is (an `https://`
    /// address): linked beside the download. None: no link.
    #[serde(default)]
    pub source: Option<String>,
    /// A Discord webhook (an `https://` address) told of each new community
    /// map. None: nobody is told.
    #[serde(default)]
    pub community_webhook: Option<String>,
    /// Supporter payments (`crate::supporter`). None: none are taken.
    #[serde(default)]
    pub supporter: Option<Supporter>,
    /// Email through Postmark (`crate::mail`). None: none is sent.
    #[serde(default)]
    pub email: Option<Email>,
    /// The addons marketplace (`crate::addons`). None: there is none.
    #[serde(default)]
    pub addons: Option<Addons>,
}

/// `[addons]`: the addons marketplace. Needs `accounts`; taking money
/// (`paid`) also needs `[supporter]`, whose Stripe account and webhook it uses.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Addons {
    /// The marketplace's own address (`https://...`): requests to it get the
    /// site at `/`, and Stripe sends people back to it.
    pub public_url: String,
    /// What the hub keeps of each payment released to a creator.
    #[serde(default = "default_fee")]
    pub fee_percent: u32,
    /// Whether addons and jobs may cost money.
    #[serde(default)]
    pub paid: bool,
    /// The biggest addon or delivery a creator may send, in MiB. Staff's own
    /// files have no limit.
    #[serde(default = "default_addon_mib")]
    pub max_file_mib: u64,
    /// GiB of the data disk always left free. An upload that would cut into
    /// it first removes the files of versions staff haven't approved yet,
    /// and is refused if that isn't enough.
    #[serde(default = "default_reserve_gib")]
    pub reserve_gib: u64,
    /// A VirusTotal API key: every uploaded version is looked up there (and
    /// sent there when VirusTotal hasn't seen it), and staff see the result.
    #[serde(default)]
    pub virustotal_key: Option<String>,
    /// VirusTotal's API (the tests put a stand-in here).
    #[serde(default = "default_virustotal")]
    pub virustotal_api: String,
    /// Rough rates for showing prices in other currencies (`AUD = 1.5`: one
    /// US dollar is 1.5 of them). Payments are always in US dollars.
    #[serde(default)]
    pub rates: std::collections::BTreeMap<String, f64>,
    /// The signing secret of the Stripe webhook for connected accounts
    /// (`/v1/stripe/connect`). With it, a creator's addons are paid for on
    /// their own Stripe account and the hub takes its fee from each payment.
    /// Without it, every payment goes to the hub's account first.
    #[serde(default)]
    pub stripe_connect_secret: Option<String>,
    /// The key of an OxaPay merchant service: with it (and `paid`), addons
    /// can be paid for in crypto. It also checks OxaPay's payment callbacks.
    #[serde(default)]
    pub oxapay_merchant_key: Option<String>,
    /// The key of an OxaPay payout service: with it, the hub sends each
    /// creator's crypto part to their address. Without it, it is only kept
    /// on the books. Limit it in OxaPay to the hub's address.
    #[serde(default)]
    pub oxapay_payout_key: Option<String>,
    /// OxaPay's API (the tests put a stand-in here).
    #[serde(default = "default_oxapay")]
    pub oxapay_api: String,
    /// US dollars owed to a creator in crypto before they are sent.
    #[serde(default = "default_crypto_payout")]
    pub crypto_payout_usd: u64,
    /// Where people write for help: shown on the site's contact page.
    #[serde(default)]
    pub support_email: Option<String>,
    /// Whether everyone sees the terms, privacy and seller agreement pages.
    /// Until then only staff do, to read the drafts.
    #[serde(default)]
    pub legal: bool,
}

fn default_fee() -> u32 {
    20
}

fn default_reserve_gib() -> u64 {
    50
}

fn default_oxapay() -> String {
    "https://api.oxapay.com".into()
}

fn default_crypto_payout() -> u64 {
    20
}

fn default_virustotal() -> String {
    "https://www.virustotal.com/api/v3".into()
}

fn default_addon_mib() -> u64 {
    50
}

/// `[email]`: the hub's own mail (password reset links, supporter
/// receipts), sent through Postmark. Needs `accounts`.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Email {
    /// The Postmark server's API token.
    pub postmark_token: String,
    /// Who the mail is from: an address of a sender Postmark has checked
    /// (`noreply@example.com`, or `Name <noreply@example.com>`).
    pub from: String,
    /// This hub's public address (`https://...`): where a reset link leads.
    pub public_url: String,
    /// The Postmark message stream.
    #[serde(default = "default_stream")]
    pub stream: String,
    /// Postmark's API (the tests put a stand-in here).
    #[serde(default = "default_postmark")]
    pub postmark_api: String,
}

/// The token is never printed.
impl std::fmt::Debug for Email {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Email").field("from", &self.from).field("public_url", &self.public_url).field("stream", &self.stream).finish_non_exhaustive()
    }
}

fn default_stream() -> String {
    "outbound".into()
}
fn default_postmark() -> String {
    "https://api.postmarkapp.com".into()
}

/// `[supporter]`: payments through Stripe Checkout, each giving the paying
/// account bought tiers and credits. Needs `accounts`.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Supporter {
    /// The Stripe secret (or restricted) key: `sk_...` or `rk_...`.
    pub stripe_secret_key: String,
    /// The signing secret of the Stripe webhook that points at
    /// `/v1/stripe/webhook`: `whsec_...`.
    pub stripe_webhook_secret: String,
    /// This hub's public address (`https://...`): where Stripe sends the
    /// payer back to.
    pub public_url: String,
    /// What one costs, in the currency's smallest unit (500: $5.00).
    #[serde(default = "default_price")]
    pub price_cents: u64,
    #[serde(default = "default_currency")]
    pub currency: String,
    /// The tiers one gives.
    #[serde(default = "one")]
    pub tiers: u32,
    /// The credits one gives on top (none unless set).
    #[serde(default = "default_credits")]
    pub credits: u64,
    /// Stripe's API (the tests put a stand-in here).
    #[serde(default = "default_stripe")]
    pub stripe_api: String,
}

/// The key is never printed.
impl std::fmt::Debug for Addons {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Addons")
            .field("public_url", &self.public_url)
            .field("fee_percent", &self.fee_percent)
            .field("paid", &self.paid)
            .field("max_file_mib", &self.max_file_mib)
            .field("reserve_gib", &self.reserve_gib)
            .field("scans", &self.virustotal_key.is_some())
            .finish_non_exhaustive()
    }
}

/// The keys are never printed.
impl std::fmt::Debug for Supporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Supporter")
            .field("public_url", &self.public_url)
            .field("price_cents", &self.price_cents)
            .field("currency", &self.currency)
            .field("tiers", &self.tiers)
            .field("credits", &self.credits)
            .finish_non_exhaustive()
    }
}

fn default_price() -> u64 {
    500
}
fn default_currency() -> String {
    "usd".into()
}
fn one() -> u32 {
    1
}
fn default_credits() -> u64 {
    0
}
fn default_stripe() -> String {
    "https://api.stripe.com".into()
}

fn yes() -> bool {
    true
}

fn default_bind() -> String {
    "127.0.0.1:8080".into()
}
fn default_data() -> PathBuf {
    "data".into()
}
fn default_name() -> String {
    "GameRoo".into()
}
fn default_max_file() -> u64 {
    128
}

impl Config {
    /// The config in `path`, checked, with `data_dir` made absolute.
    pub fn load(path: &Path) -> Result<Config, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut config: Config = toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        if config.data_dir.is_relative() {
            let base = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
            config.data_dir = base.join(&config.data_dir);
        }
        config.check()?;
        Ok(config)
    }

    /// Everything in it makes sense.
    pub fn check(&mut self) -> Result<(), String> {
        self.release_key = self.release_key.trim().to_ascii_lowercase();
        self.admin_token_sha256 = self.admin_token_sha256.trim().to_ascii_lowercase();
        if !is_hex64(&self.release_key) {
            return Err("release_key: 64 hex digits (the release key's public half)".into());
        }
        if !is_hex64(&self.admin_token_sha256) {
            return Err("admin_token_sha256: 64 hex digits (`gameroo-hub token` prints it)".into());
        }
        for k in &mut self.extra_server_keys {
            *k = k.trim().to_ascii_lowercase();
            if !is_hex64(k) {
                return Err(format!("extra_server_keys: `{k}` is not 64 hex digits"));
            }
        }
        if self.max_file_mib == 0 || self.max_file_mib > 1024 {
            return Err("max_file_mib: 1-1024".into());
        }
        if self.name.trim().is_empty() || self.name.chars().count() > 64 {
            return Err("name: 1-64 characters".into());
        }
        self.community_webhook = self.community_webhook.take().map(|w| w.trim().to_owned()).filter(|w| !w.is_empty());
        if self.community_webhook.as_deref().is_some_and(|w| !w.starts_with("https://")) {
            return Err("community_webhook: an https:// address".into());
        }
        if let Some(s) = &mut self.supporter {
            if !self.accounts {
                return Err("supporter: needs accounts = true".into());
            }
            for v in [&mut s.stripe_secret_key, &mut s.stripe_webhook_secret, &mut s.public_url, &mut s.currency, &mut s.stripe_api] {
                *v = v.trim().trim_end_matches('/').to_owned();
            }
            s.currency = s.currency.to_ascii_lowercase();
            if !(s.stripe_secret_key.starts_with("sk_") || s.stripe_secret_key.starts_with("rk_")) {
                return Err("supporter.stripe_secret_key: a Stripe key (sk_... or rk_...)".into());
            }
            if !s.stripe_webhook_secret.starts_with("whsec_") {
                return Err("supporter.stripe_webhook_secret: the webhook's signing secret (whsec_...)".into());
            }
            if !s.public_url.starts_with("https://") {
                return Err("supporter.public_url: this hub's https:// address".into());
            }
            // The key goes there: https, or this machine (the tests).
            if !(s.stripe_api.starts_with("https://") || s.stripe_api.starts_with("http://127.0.0.1:")) {
                return Err("supporter.stripe_api: an https:// address".into());
            }
            if s.currency.len() != 3 || !s.currency.bytes().all(|b| b.is_ascii_lowercase()) {
                return Err("supporter.currency: three letters, like usd".into());
            }
            if !(50..=100_000).contains(&s.price_cents) || !(1..=100).contains(&s.tiers) || s.credits > 1_000_000 {
                return Err("supporter: price_cents 50-100000, tiers 1-100, credits at most 1000000".into());
            }
        }
        if let Some(a) = &mut self.addons {
            if !self.accounts {
                return Err("addons: needs accounts = true".into());
            }
            a.public_url = a.public_url.trim().trim_end_matches('/').to_owned();
            if !(a.public_url.starts_with("https://") || a.public_url.starts_with("http://127.0.0.1:")) || a.public_url.len() < 12 {
                return Err("addons.public_url: the marketplace's https:// address".into());
            }
            if a.fee_percent > 50 || !(1..=102_400).contains(&a.max_file_mib) || a.reserve_gib > 10_000 {
                return Err("addons: fee_percent 0-50, max_file_mib 1-102400, reserve_gib 0-10000".into());
            }
            a.virustotal_key = a.virustotal_key.take().map(|k| k.trim().to_owned()).filter(|k| !k.is_empty());
            a.virustotal_api = a.virustotal_api.trim().trim_end_matches('/').to_owned();
            if a.virustotal_key.as_ref().is_some_and(|k| !k.bytes().all(|b| b.is_ascii_alphanumeric())) {
                return Err("addons.virustotal_key: not a VirusTotal API key".into());
            }
            a.support_email = a.support_email.take().map(|e| e.trim().to_owned()).filter(|e| !e.is_empty());
            if a.support_email.as_ref().is_some_and(|e| gameroo_channel::account::check_email(e).is_err()) {
                return Err("addons.support_email: an email address".into());
            }
            if a.paid && self.supporter.is_none() {
                return Err("addons.paid: needs the [supporter] table (its Stripe keys and webhook)".into());
            }
            if a.rates.len() > 20 || a.rates.iter().any(|(k, v)| k.len() != 3 || !k.bytes().all(|b| b.is_ascii_uppercase()) || !(*v > 0.0 && *v < 1_000_000.0)) {
                return Err("addons.rates: at most 20, like AUD = 1.5".into());
            }
        }
        if let Some(e) = &mut self.email {
            if !self.accounts {
                return Err("email: needs accounts = true".into());
            }
            for v in [&mut e.postmark_token, &mut e.from, &mut e.public_url, &mut e.stream, &mut e.postmark_api] {
                *v = v.trim().trim_end_matches('/').to_owned();
            }
            if e.postmark_token.is_empty() || e.postmark_token.len() > 128 || !e.postmark_token.bytes().all(|b| b.is_ascii_graphic()) {
                return Err("email.postmark_token: the Postmark server's API token".into());
            }
            if !e.from.contains('@') || e.from.len() > 320 || e.from.chars().any(char::is_control) {
                return Err("email.from: an address, like noreply@example.com".into());
            }
            if !e.public_url.starts_with("https://") {
                return Err("email.public_url: this hub's https:// address".into());
            }
            if e.stream.is_empty() || !e.stream.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
                return Err("email.stream: a Postmark message stream, like outbound".into());
            }
            // The token goes there: https, or this machine (the tests).
            if !(e.postmark_api.starts_with("https://") || e.postmark_api.starts_with("http://127.0.0.1:")) {
                return Err("email.postmark_api: an https:// address".into());
            }
        }
        self.proxies()?;
        Ok(())
    }

    /// `trusted_proxy`, read.
    pub fn proxies(&self) -> Result<Vec<Net>, String> {
        let Some(s) = self.trusted_proxy.as_deref().map(str::trim).filter(|s| !s.is_empty()) else { return Ok(Vec::new()) };
        if s.eq_ignore_ascii_case("loopback") {
            return Ok(vec![Net::parse("127.0.0.0/8").unwrap_or_default(), Net::parse("::1").unwrap_or_default()]);
        }
        s.split(',').map(str::trim).filter(|p| !p.is_empty()).map(|p| Net::parse(p).ok_or(format!("trusted_proxy: `{p}` is not an IP or CIDR"))).collect()
    }
}

/// An IP network (`192.0.2.0/24`, `::1`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Net {
    addr: IpAddr,
    prefix: u8,
}

impl Default for Net {
    fn default() -> Net {
        Net { addr: IpAddr::from([127, 0, 0, 1]), prefix: 32 }
    }
}

impl Net {
    pub fn parse(s: &str) -> Option<Net> {
        let (ip, prefix) = match s.split_once('/') {
            Some((ip, p)) => (ip, Some(p.parse::<u8>().ok()?)),
            None => (s, None),
        };
        let addr = canonical(ip.trim().parse().ok()?);
        let most = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = prefix.unwrap_or(most);
        (prefix <= most).then_some(Net { addr, prefix })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.addr, canonical(ip)) {
            (IpAddr::V4(n), IpAddr::V4(a)) => {
                let mask = if self.prefix == 0 { 0 } else { u32::MAX << (32 - self.prefix) };
                u32::from(n) & mask == u32::from(a) & mask
            }
            (IpAddr::V6(n), IpAddr::V6(a)) => {
                let mask = if self.prefix == 0 { 0 } else { u128::MAX << (128 - self.prefix) };
                u128::from(n) & mask == u128::from(a) & mask
            }
            _ => false,
        }
    }
}

/// `::ffff:a.b.c.d` as plain IPv4.
pub fn canonical(ip: IpAddr) -> IpAddr {
    ip.to_canonical()
}

/// The client behind `peer`: the peer itself, unless it is a trusted proxy;
/// then `X-Forwarded-For` read from the right, skipping trusted hops.
pub fn client_ip(peer: IpAddr, forwarded: Option<&str>, proxies: &[Net]) -> IpAddr {
    let peer = canonical(peer);
    if !proxies.iter().any(|n| n.contains(peer)) {
        return peer;
    }
    let Some(hops) = forwarded else { return peer };
    let mut last = peer;
    for hop in hops.rsplit(',').map(str::trim).filter(|h| !h.is_empty()) {
        let Ok(ip) = hop.parse::<IpAddr>() else { return last };
        let ip = canonical(ip);
        if !proxies.iter().any(|n| n.contains(ip)) {
            return ip;
        }
        last = ip;
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwarded_for_is_read_only_from_a_trusted_proxy() {
        let proxies = vec![Net::parse("127.0.0.1").unwrap(), Net::parse("192.0.2.0/24").unwrap()];
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert_eq!(client_ip(ip("198.51.100.7"), Some("203.0.113.1"), &proxies), ip("198.51.100.7"));
        assert_eq!(client_ip(ip("127.0.0.1"), Some("203.0.113.1, 198.51.100.2"), &proxies), ip("198.51.100.2"));
        assert_eq!(client_ip(ip("127.0.0.1"), Some("203.0.113.1, 192.0.2.3"), &proxies), ip("203.0.113.1"));
        assert_eq!(client_ip(ip("127.0.0.1"), None, &proxies), ip("127.0.0.1"));
        assert_eq!(client_ip(ip("127.0.0.1"), Some("junk"), &proxies), ip("127.0.0.1"));
        assert_eq!(client_ip(ip("::ffff:127.0.0.1"), Some("2001:db8::1"), &proxies), ip("2001:db8::1"));
        assert_eq!(client_ip(ip("127.0.0.1"), Some("203.0.113.1"), &[]), ip("127.0.0.1"));
    }

    #[test]
    fn a_config_is_checked() {
        let good = format!("release_key = \"{}\"\nadmin_token_sha256 = \"{}\"\ntrusted_proxy = \"127.0.0.1\"\n", "a".repeat(64), "B".repeat(64));
        let mut c: Config = toml::from_str(&good).unwrap();
        c.check().unwrap();
        assert_eq!(c.admin_token_sha256, "b".repeat(64));
        assert_eq!(c.bind, "127.0.0.1:8080");
        assert!(c.accounts && c.registration_open, "accounts are on unless turned off");
        assert!(toml::from_str::<Config>(&format!("{good}typo = 1\n")).is_err());
        let mut bad: Config = toml::from_str(&good.replace("127.0.0.1", "not an ip")).unwrap();
        assert!(bad.check().is_err());
        let mut hook: Config = toml::from_str(&format!("{good}community_webhook = \" https://example.com/hook \"\n")).unwrap();
        hook.check().unwrap();
        assert_eq!(hook.community_webhook.as_deref(), Some("https://example.com/hook"));
        let mut plain: Config = toml::from_str(&format!("{good}community_webhook = \"http://example.com/hook\"\n")).unwrap();
        assert!(plain.check().is_err(), "the webhook's address is a secret: https only");
        let pay = "[supporter]\nstripe_secret_key = \"sk_test_x\"\nstripe_webhook_secret = \"whsec_x\"\npublic_url = \"https://hub.example/\"\n";
        let mut paid: Config = toml::from_str(&format!("{good}{pay}")).unwrap();
        paid.check().unwrap();
        let s = paid.supporter.clone().unwrap();
        assert_eq!((s.price_cents, s.currency.as_str(), s.tiers, s.credits, s.public_url.as_str()), (500, "usd", 1, 0, "https://hub.example"));
        assert!(!format!("{paid:?}").contains("sk_test_x") && !format!("{paid:?}").contains("whsec_x"), "the keys are never printed");
        let mut wrong: Config = toml::from_str(&format!("{good}{}", pay.replace("whsec_x", "sk_test_x"))).unwrap();
        assert!(wrong.check().is_err());
        let mut off: Config = toml::from_str(&format!("accounts = false\n{good}{pay}")).unwrap();
        assert!(off.check().is_err(), "payments need accounts");
        let mail = "[email]\npostmark_token = \"pm-token-1\"\nfrom = \"Roo <noreply@hub.example>\"\npublic_url = \"https://hub.example/\"\n";
        let mut mailed: Config = toml::from_str(&format!("{good}{mail}")).unwrap();
        mailed.check().unwrap();
        let e = mailed.email.clone().unwrap();
        assert_eq!((e.public_url.as_str(), e.stream.as_str(), e.postmark_api.as_str()), ("https://hub.example", "outbound", "https://api.postmarkapp.com"));
        assert!(!format!("{mailed:?}").contains("pm-token-1"), "the token is never printed");
        for bad in [mail.replace("noreply@hub.example", "nobody"), mail.replace("https://hub.example/", "http://hub.example"), mail.replace("pm-token-1", " ")] {
            let mut c: Config = toml::from_str(&format!("{good}{bad}")).unwrap();
            assert!(c.check().is_err(), "{bad}");
        }
        let mut off: Config = toml::from_str(&format!("accounts = false\n{good}{mail}")).unwrap();
        assert!(off.check().is_err(), "email needs accounts");
    }
}
