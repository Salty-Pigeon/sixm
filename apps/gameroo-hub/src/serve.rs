//! `gameroo-hub serve`: the HTTP API in GAMEROO-HUB.md.
//!
//! Channels and files are kept under `data_dir`; live listings only in
//! memory (they expire in two minutes anyway).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path as UrlPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use gameroo_channel::live::{BEAT_AT_MOST_EVERY, CLOCK_SLACK, KEEP_FOR, listing_of};
use gameroo_channel::{Channel, LiveEntry, STABLE, is_channel_name, is_hex64};

use crate::admin;
use crate::auth::{self, Accounts};
use crate::game;
use crate::config::{Config, Net, client_ip};
use crate::page;

/// The biggest heartbeat taken (a listing can name 256 players).
const MAX_BEAT: usize = 32 * 1024;
/// The biggest publish body: the manifest, escaped, and its signature.
const MAX_PUBLISH: usize = 1 << 20;
/// How long a checked sender has to send a body read by `read_body`.
const BODY_WAIT: Duration = Duration::from_secs(60);

/// What requests a bucket counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Class {
    Read,
    Heartbeat,
    Admin,
    /// Signing in, and changing an account.
    Auth,
    /// Making an account.
    Register,
    /// Asking for a password reset link: each one may send an email.
    Forgot,
    /// A launcher asking after its place in a queue, every few seconds.
    Queue,
    /// A game server's signed request (also limited per server key).
    Game,
    /// The payment service telling of a payment.
    Webhook,
    /// A picture sent to the marketplace.
    Upload,
    /// One piece of a zip sent to the marketplace.
    Chunk,
}

impl Class {
    /// Tokens a minute, and how many may be spent at once.
    fn rate(self) -> (f64, f64) {
        match self {
            Class::Read => (600.0, 120.0),
            Class::Heartbeat => (120.0, 30.0),
            Class::Admin => (120.0, 60.0),
            Class::Auth => (30.0, 20.0),
            // Twelve an hour, five at once.
            Class::Register => (0.2, 5.0),
            Class::Forgot => (0.2, 5.0),
            Class::Queue => (120.0, 60.0),
            Class::Game => (1800.0, 600.0),
            Class::Webhook => (600.0, 300.0),
            Class::Upload => (6.0, 12.0),
            Class::Chunk => (240.0, 120.0),
        }
    }
}

struct Bucket {
    tokens: f64,
    at: Instant,
}

/// A channel as it is live.
struct Live {
    manifest: Channel,
    bytes: Bytes,
    sig: Bytes,
    etag: String,
    sig_etag: String,
}

/// A key's last heartbeat: its listing until it goes, and its time after
/// (so an old heartbeat can't be played again).
struct Slot {
    time: u64,
    seen: u64,
    entry: Option<LiveEntry>,
}

pub struct Hub {
    pub(crate) config: Config,
    proxies: Vec<Net>,
    admin_hash: [u8; 32],
    channels: RwLock<BTreeMap<String, Live>>,
    allowed: RwLock<HashSet<String>>,
    slots: Mutex<HashMap<String, Slot>>,
    buckets: Mutex<HashMap<(IpAddr, Class), Bucket>>,
    publishing: tokio::sync::Mutex<()>,
    uploads: AtomicU64,
    /// Player accounts, unless `accounts = false`.
    pub(crate) accounts: Option<Accounts>,
    /// The game servers' nonces and buckets (`crate::game`).
    pub(crate) game: crate::game::Game,
    /// Published Forge maps (`crate::maps`): with accounts, whose super
    /// admins publish them.
    pub(crate) maps: Option<crate::maps::Maps>,
    /// Community maps (`crate::community`): players submit and vote, with accounts.
    pub(crate) community: Option<crate::community::Community>,
    /// The addons marketplace's files (`crate::addons`), with `[addons]`.
    pub(crate) market: Option<crate::addons::Market>,
    /// The queues for full servers (`crate::queue`).
    pub(crate) queue: crate::queue::Queue,
    /// What super admins ordered of the game servers (`crate::orders`).
    pub(crate) orders: crate::orders::Orders,
    /// What the game servers last said of themselves (`crate::orders::Abouts`).
    pub(crate) abouts: crate::orders::Abouts,
    /// What the servers' keepers last said, and what is ordered of them.
    pub(crate) keepers: crate::orders::Keepers,
    pub(crate) keeper_orders: crate::orders::Orders,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref());
    out
}

fn unhex32(s: &str) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// Whether `a` and `b` are equal, taking as long whatever they hold.
fn same(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

pub(crate) fn reply(status: StatusCode, body: Value) -> Response {
    let mut r = (status, axum::Json(body)).into_response();
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

pub(crate) fn error(status: StatusCode, why: impl Into<String>) -> Response {
    reply(status, json!({ "error": why.into() }))
}

/// The address a limit is kept for. An IPv6 client holds a whole /64, so
/// the /64 is the client: counting each address would be no limit at all.
pub(crate) fn limit_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6((u128::from(v6) & !u128::from(u64::MAX)).into()),
        },
        v4 => v4,
    }
}

/// A body read only once its sender is known, so that a stranger can't make
/// the hub hold megabytes (the `Bytes` extractor reads it before the handler runs).
pub(crate) async fn read_body(body: Body, most: usize) -> Result<Bytes, Response> {
    match tokio::time::timeout(BODY_WAIT, axum::body::to_bytes(body, most)).await {
        Ok(Ok(bytes)) => Ok(bytes),
        Ok(Err(_)) => Err(error(StatusCode::PAYLOAD_TOO_LARGE, "the body is too big")),
        Err(_) => Err(error(StatusCode::REQUEST_TIMEOUT, "the body took too long")),
    }
}

/// Writes `bytes` to `path` whole or not at all: a file beside it, then renamed over it.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    static N: AtomicU64 = AtomicU64::new(0);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let done = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

impl Live {
    fn new(manifest: Channel, bytes: Vec<u8>, sig: String) -> Live {
        let etag = format!("\"{}\"", &gameroo_channel::sha256_hex(&bytes)[..32]);
        let sig_etag = format!("\"{}\"", &gameroo_channel::sha256_hex(sig.as_bytes())[..32]);
        Live { manifest, bytes: Bytes::from(bytes), sig: Bytes::from(sig), etag, sig_etag }
    }
}

impl Hub {
    pub fn new(config: Config) -> Result<Hub, String> {
        let proxies = config.proxies()?;
        let admin_hash = unhex32(&config.admin_token_sha256).ok_or("admin_token_sha256: 64 hex digits")?;
        let mut accounts = if config.accounts { Some(Accounts::open(&config.data_dir, config.registration_open)?) } else { None };
        if let Some(a) = &mut accounts {
            a.staff_servers = config.extra_server_keys.iter().map(|k| k.to_ascii_lowercase()).collect();
        }
        if let (Some(a), Some(s)) = (&mut accounts, &config.supporter) {
            a.offer = Some(crate::supporter::offer(s));
        }
        let maps = if config.accounts { Some(crate::maps::Maps::open(&config.data_dir)?) } else { None };
        let community = if config.accounts { Some(crate::community::Community::open(&config.data_dir)?) } else { None };
        let market = match &config.addons {
            Some(_) => Some(crate::addons::Market::open(&config.data_dir)?),
            None => None,
        };
        let hub = Hub {
            market,
            queue: crate::queue::Queue::open(&config.data_dir),
            orders: crate::orders::Orders::default(),
            abouts: crate::orders::Abouts::default(),
            keepers: crate::orders::Keepers::default(),
            keeper_orders: crate::orders::Orders::default(),
            accounts,
            maps,
            community,
            game: crate::game::Game::default(),
            proxies,
            admin_hash,
            channels: RwLock::new(BTreeMap::new()),
            allowed: RwLock::new(HashSet::new()),
            slots: Mutex::new(HashMap::new()),
            buckets: Mutex::new(HashMap::new()),
            publishing: tokio::sync::Mutex::new(()),
            uploads: AtomicU64::new(0),
            config,
        };
        for dir in [hub.files_dir(), hub.channels_dir()] {
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        // An upload cut short (a dropped connection, a restart) leaves its part file.
        if let Ok(files) = std::fs::read_dir(hub.files_dir()) {
            for f in files.flatten() {
                if f.file_name().to_str().is_some_and(|n| n.starts_with(".upload-")) {
                    let _ = std::fs::remove_file(f.path());
                }
            }
        }
        hub.load()?;
        Ok(hub)
    }

    fn files_dir(&self) -> PathBuf {
        self.config.data_dir.join("files")
    }
    fn channels_dir(&self) -> PathBuf {
        self.config.data_dir.join("channels")
    }

    /// Every channel on disk: the highest `seq` that verifies, from the live
    /// files or the history (a publish cut short leaves one or the other).
    fn load(&self) -> Result<(), String> {
        let dir = self.channels_dir();
        let mut channels = BTreeMap::new();
        for entry in std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let entry = entry.map_err(|e| e.to_string())?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned).filter(|n| is_channel_name(n)) else { continue };
            let mut found: Option<Live> = None;
            let mut consider = |json: PathBuf, sig: PathBuf| {
                let (Ok(bytes), Ok(sig)) = (std::fs::read(&json), std::fs::read_to_string(&sig)) else { return };
                match gameroo_channel::verify_channel(&bytes, &sig, &self.config.release_key, &name, 0) {
                    Ok(m) if found.as_ref().is_none_or(|f| m.seq > f.manifest.seq) => found = Some(Live::new(m, bytes, sig.trim().to_owned())),
                    Ok(_) => {}
                    Err(e) => eprintln!("{}: {e}", json.display()),
                }
            };
            consider(entry.path().join("manifest.json"), entry.path().join("manifest.sig"));
            if let Ok(history) = std::fs::read_dir(entry.path().join("history")) {
                for h in history.flatten() {
                    let p = h.path();
                    if p.extension().is_some_and(|e| e == "json") {
                        consider(p.clone(), p.with_extension("sig"));
                    }
                }
            }
            if let Some(live) = found {
                println!("channel {name}: seq {}", live.manifest.seq);
                channels.insert(name, live);
            }
        }
        *self.channels.write().unwrap() = channels;
        self.recompute_allowed();
        Ok(())
    }

    /// Who may heartbeat: every live channel's servers, and the extra keys.
    /// A listing whose key is no longer allowed goes at once.
    fn recompute_allowed(&self) {
        let mut allowed: HashSet<String> = self.config.extra_server_keys.iter().cloned().collect();
        for live in self.channels.read().unwrap().values() {
            allowed.extend(live.manifest.servers.iter().map(|s| s.key.clone()));
        }
        self.slots.lock().unwrap().retain(|k, _| allowed.contains(k));
        *self.allowed.write().unwrap() = allowed;
    }

    /// Whether `key` is an official server's: allowed to heartbeat, and to
    /// ask the game routes.
    pub(crate) fn is_server(&self, key: &str) -> bool {
        self.allowed.read().unwrap().contains(key)
    }

    /// Whether `key`'s server is listed now (its heartbeats come).
    pub(crate) fn is_listed(&self, key: &str) -> bool {
        let now = now();
        self.slots.lock().unwrap().get(key).is_some_and(|s| s.entry.is_some() && now.saturating_sub(s.seen) <= KEEP_FOR)
    }

    /// Takes a token from `ip`'s bucket for `class`, or says how long to wait.
    fn take(&self, ip: IpAddr, class: Class) -> Result<(), Response> {
        let (per_min, burst) = class.rate();
        let mut buckets = self.buckets.lock().unwrap();
        let now = Instant::now();
        let b = buckets.entry((limit_ip(ip), class)).or_insert(Bucket { tokens: burst, at: now });
        b.tokens = (b.tokens + now.duration_since(b.at).as_secs_f64() * per_min / 60.0).min(burst);
        b.at = now;
        if b.tokens >= 1.0 {
            b.tokens -= 1.0;
            return Ok(());
        }
        let wait = ((1.0 - b.tokens) * 60.0 / per_min).ceil().max(1.0) as u64;
        let mut r = error(StatusCode::TOO_MANY_REQUESTS, "too many requests");
        r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(wait));
        Err(r)
    }

    fn ip(&self, peer: SocketAddr, headers: &HeaderMap) -> IpAddr {
        let forwarded = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok());
        client_ip(peer.ip(), forwarded, &self.proxies)
    }

    /// A rate-limited request's client: its bucket for `class` is charged.
    pub(crate) fn admit(&self, peer: SocketAddr, headers: &HeaderMap, class: Class) -> Result<IpAddr, Response> {
        let ip = self.ip(peer, headers);
        self.take(ip, class)?;
        Ok(ip)
    }

    /// An admin request: charged to the admin bucket, then the token checked.
    fn admin(&self, peer: SocketAddr, headers: &HeaderMap) -> Result<(), Response> {
        self.admit(peer, headers, Class::Admin)?;
        let token = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).map(str::trim);
        match token {
            Some(t) if same(&sha256(t.as_bytes()), &self.admin_hash) => Ok(()),
            _ => Err(error(StatusCode::UNAUTHORIZED, "a valid admin token is needed")),
        }
    }

    /// Listings, the newest heartbeat of each allowed key still kept.
    /// The servers that share a channel with `key`, itself among them: what
    /// a rollback takes along. A server in no channel (an extra key) is alone.
    pub(crate) fn group_of(&self, key: &str) -> Vec<String> {
        let mut group: Vec<String> = self.channels.read().unwrap().values().filter(|c| c.manifest.server_by_key(key).is_some()).flat_map(|c| c.manifest.servers.iter().map(|s| s.key.to_ascii_lowercase())).collect();
        group.push(key.to_owned());
        group.sort();
        group.dedup();
        group
    }

    /// The name a channel gives the server with this key.
    pub(crate) fn channel_name(&self, key: &str) -> Option<String> {
        self.channels.read().unwrap().values().find_map(|c| c.manifest.server_by_key(key).map(|s| s.name.clone()))
    }

    /// The name of the server with this key, if it is listed now.
    pub(crate) fn listed_name(&self, key: &str) -> Option<String> {
        self.listings().into_iter().find(|e| e.key == key).map(|e| e.live.name)
    }

    fn listings(&self) -> Vec<LiveEntry> {
        let now = now();
        let mut all: Vec<LiveEntry> = self
            .slots
            .lock()
            .unwrap()
            .values()
            .filter(|s| now.saturating_sub(s.seen) <= KEEP_FOR)
            .filter_map(|s| s.entry.clone())
            .collect();
        all.sort_by(|a, b| b.live.players.len().cmp(&a.live.players.len()).then_with(|| a.live.name.cmp(&b.live.name)));
        all
    }

    /// Drops what has run out: listings, old heartbeat times, full buckets.
    fn tidy(&self) {
        let now = now();
        self.slots.lock().unwrap().retain(|_, s| {
            if now.saturating_sub(s.seen) > KEEP_FOR {
                s.entry = None;
            }
            // A heartbeat's time is kept as long as one could be played again.
            now.saturating_sub(s.seen) <= KEEP_FOR + 2 * CLOCK_SLACK
        });
        if let Some(a) = &self.accounts {
            a.tidy(now);
        }
        self.game.tidy(now);
        self.queue.tidy();
        let at = Instant::now();
        self.buckets.lock().unwrap().retain(|(_, class), b| at.duration_since(b.at) < Duration::from_secs(120).max(Duration::from_secs_f64(class.rate().1 * 60.0 / class.rate().0)));
    }

    fn stable(&self) -> Option<(Channel, Option<gameroo_channel::FileRef>)> {
        let channels = self.channels.read().unwrap();
        let live = channels.get(STABLE)?;
        Some((live.manifest.clone(), live.manifest.package.as_ref().map(|p| p.file.clone())))
    }
}

type Shared = State<Arc<Hub>>;
type Peer = ConnectInfo<SocketAddr>;

/// The routes, for `serve` and the tests.
pub fn router(hub: Arc<Hub>) -> Router {
    let max_file = (hub.config.max_file_mib as usize) << 20;
    Router::new()
        .route("/", get(front))
        .route("/page.js", get(page::script))
        .route("/download", get(download))
        .route("/v1/health", get(|| async { reply(StatusCode::OK, json!({ "ok": true })) }))
        .route("/v1/channel/{name}/{file}", get(channel_file))
        .route("/v1/files/{sha}", get(file))
        .route("/v1/servers", get(servers))
        .route("/api/servers", get(api_servers))
        .route("/api/heartbeat", post(heartbeat).layer(DefaultBodyLimit::max(MAX_BEAT)))
        .route("/v1/admin/files/{sha}", put(upload).layer(DefaultBodyLimit::max(max_file)))
        .route("/v1/admin/channel/{name}", put(publish).layer(DefaultBodyLimit::max(MAX_PUBLISH)))
        .route("/v1/auth/register", post(auth::register).layer(DefaultBodyLimit::max(auth::MAX_BODY)))
        .route("/v1/auth/login", post(auth::login).layer(DefaultBodyLimit::max(auth::MAX_BODY)))
        .route("/v1/auth/forgot", post(auth::forgot).layer(DefaultBodyLimit::max(auth::MAX_BODY)))
        .route("/v1/auth/reset", post(auth::reset).layer(DefaultBodyLimit::max(auth::MAX_BODY)))
        .route("/reset", get(reset_page))
        .route("/reset.js", get(page::reset_script))
        .route("/v1/auth/logout", post(auth::logout).layer(DefaultBodyLimit::max(auth::MAX_BODY)))
        .route("/v1/me", get(auth::get_me))
        .route("/v1/me/display-name", post(auth::rename).layer(DefaultBodyLimit::max(auth::MAX_BODY)))
        .route("/v1/me/password", post(auth::password).layer(DefaultBodyLimit::max(auth::MAX_BODY)))
        .route("/v1/me/key-challenge", get(auth::key_challenge))
        .route("/v1/me/keys", post(auth::link_key).layer(DefaultBodyLimit::max(auth::MAX_BODY)))
        .route("/v1/me/keys/{key}", delete(auth::unlink_key))
        .route("/v1/players/{key}", get(auth::player))
        .route("/v1/maps", get(crate::maps::list))
        .route(
            "/v1/maps/{id}",
            get(crate::maps::get).put(crate::maps::put).delete(crate::maps::delete).layer(DefaultBodyLimit::max(crate::maps::MAX_BODY)),
        )
        .route("/v1/community", get(crate::community::list))
        .route(
            "/v1/community/{id}",
            get(crate::community::get).put(crate::community::put).delete(crate::community::delete).layer(DefaultBodyLimit::max(crate::maps::MAX_BODY)),
        )
        .route("/v1/community/{id}/vote", post(crate::community::vote).layer(DefaultBodyLimit::max(auth::MAX_BODY)))
        .route("/admin", get(admin::page))
        .route("/admin.js", get(admin::script))
        .route("/v1/staff/users", get(admin::users))
        .route("/v1/staff/servers", get(crate::orders::about))
        .route("/v1/staff/servers/{key}/order", post(crate::orders::order).layer(DefaultBodyLimit::max(auth::MAX_BODY)))
        .route("/v1/staff/users/{id}/disabled", post(admin::set_disabled).layer(DefaultBodyLimit::max(auth::MAX_BODY)))
        .route("/v1/staff/users/{id}/role", post(admin::set_role).layer(DefaultBodyLimit::max(auth::MAX_BODY)))
        .route("/v1/staff/users/{id}/credits", post(admin::add_credits).layer(DefaultBodyLimit::max(auth::MAX_BODY)))
        .route("/v1/staff/users/{id}/tier-bonus", post(admin::set_tier_bonus).layer(DefaultBodyLimit::max(auth::MAX_BODY)))
        .route("/v1/me/supporter/checkout", post(crate::supporter::checkout).layer(DefaultBodyLimit::max(auth::MAX_BODY)))
        .route("/v1/stripe/webhook", post(crate::supporter::webhook).layer(DefaultBodyLimit::max(crate::supporter::MAX_EVENT)))
        .route("/v1/stripe/connect", post(crate::addons::connect_webhook).layer(DefaultBodyLimit::max(crate::supporter::MAX_EVENT)))
        .route("/v1/crypto/oxapay", post(crate::crypto::webhook).layer(DefaultBodyLimit::max(crate::supporter::MAX_EVENT)))
        .route("/supporter/thanks", get(crate::supporter::thanks))
        .route("/supporter/cancelled", get(crate::supporter::cancelled))
        .route("/addons", get(crate::addons::page))
        .route("/addons.js", get(crate::addons::script))
        .route("/addons-font/{name}", get(crate::addons::font))
        .route("/addons-doc/{slug}", get(crate::addons::doc))
        .route("/v1/market/upload/{kind}", put(crate::addons::upload).layer(DefaultBodyLimit::max(crate::addons::MAX_IMAGE)))
        .route("/v1/market/chunk/{upload}", put(crate::addons::chunk).layer(DefaultBodyLimit::max(crate::addons::CHUNK)))
        .route("/v1/market/file/{kind}/{id}", get(crate::addons::download))
        .route("/v1/market/dl/{sha}/{name}", get(crate::addons::public_file))
        .route("/v1/market/img/{sha}", get(crate::addons::image))
        .route("/v1/market/{what}", get(crate::addons::read).post(crate::addons::act).layer(DefaultBodyLimit::max(64 * 1024)))
        .route("/v1/queue/place", get(crate::queue::place).delete(crate::queue::leave))
        .route("/v1/queue/{server}", post(crate::queue::join).layer(DefaultBodyLimit::max(crate::queue::MAX_JOIN_BODY)))
        .route("/v1/game/keeper", post(crate::orders::keeper).layer(DefaultBodyLimit::max(game::MAX_BODY)))
        .route("/v1/game/queue", post(crate::queue::serve).layer(DefaultBodyLimit::max(crate::queue::MAX_SERVER_BODY)))
        .route("/v1/game/lookup", post(game::lookup).layer(DefaultBodyLimit::max(game::MAX_BODY)))
        .route("/v1/game/profile/{account}", get(game::get_profile).put(game::put_profile).layer(DefaultBodyLimit::max(game::MAX_BODY)))
        .with_state(hub)
}

/// Serves `config` on `listener` until `stop` resolves.
pub async fn run(config: Config, listener: tokio::net::TcpListener, stop: impl Future<Output = ()> + Send + 'static) -> Result<(), String> {
    let hub = Arc::new(Hub::new(config)?);
    let tidy = hub.clone();
    let tidying = tokio::spawn(async move {
        let mut every = tokio::time::interval(Duration::from_secs(30));
        loop {
            every.tick().await;
            tidy.tidy();
        }
    });
    // Run-out sessions, once an hour.
    let sweep = hub.clone();
    let sweeping = tokio::spawn(async move {
        let mut every = tokio::time::interval(Duration::from_secs(3600));
        loop {
            every.tick().await;
            let hub = sweep.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let Some(a) = &hub.accounts {
                    a.tidy_store(now());
                }
            })
            .await;
        }
    });
    // The marketplace's clock: payments due, disputes and offers out of time.
    let market = hub.clone();
    let settling = tokio::spawn(async move {
        let mut every = tokio::time::interval(Duration::from_secs(300));
        loop {
            every.tick().await;
            let hub = market.clone();
            let _ = tokio::task::spawn_blocking(move || crate::addons::tick(&hub)).await;
        }
    });
    let stopping = hub.clone();
    let app = router(hub).into_make_service_with_connect_info::<SocketAddr>();
    let served = axum::serve(listener, app).with_graceful_shutdown(stop).await.map_err(|e| e.to_string());
    // Places in the queues outlive a restart.
    stopping.queue.tidy();
    tidying.abort();
    sweeping.abort();
    settling.abort();
    served
}

/// Starts a hub on a thread of its own: its address. For tests and tools.
pub fn spawn(config: Config) -> Result<SocketAddr, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
            Ok(rt) => rt,
            Err(e) => return drop(tx.send(Err(e.to_string()))),
        };
        rt.block_on(async move {
            let listener = match tokio::net::TcpListener::bind(&config.bind).await {
                Ok(l) => l,
                Err(e) => return drop(tx.send(Err(format!("{}: {e}", config.bind)))),
            };
            let at = listener.local_addr().map_err(|e| e.to_string());
            let _ = tx.send(at);
            if let Err(e) = run(config, listener, std::future::pending()).await {
                eprintln!("gameroo-hub: {e}");
            }
        });
    });
    rx.recv().map_err(|e| e.to_string())?
}

async fn front(State(hub): Shared, ConnectInfo(peer): Peer, headers: HeaderMap) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Read) {
        return r;
    }
    if crate::addons::is_host(&hub, &headers) {
        return crate::addons::shell(&hub);
    }
    let stable = hub.stable();
    let accounts = hub.config.accounts.then_some(hub.config.registration_open);
    let manifest = stable.as_ref().map(|(m, _)| m);
    let queued = |key: &str| hub.queue.counts(key).queued;
    let html = page::front(
        &hub.config.name,
        manifest,
        &hub.listings(),
        &queued,
        accounts,
        hub.config.email.is_some(),
        hub.config.source.as_deref(),
        hub.config
            .addons
            .as_ref()
            .map(|site| site.public_url.as_str()),
    );
    page::secured(axum::response::Html(html).into_response(), &manifest.map(page::ping_origins).unwrap_or_default())
}

/// `GET /reset`: where a password reset link leads. 404 when the hub sends none.
async fn reset_page(State(hub): Shared, ConnectInfo(peer): Peer, headers: HeaderMap) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Read) {
        return r;
    }
    if !hub.config.accounts || hub.config.email.is_none() {
        return error(StatusCode::NOT_FOUND, "this hub sends no email");
    }
    page::secured(axum::response::Html(page::reset(&hub.config.name)).into_response(), &[])
}

/// A stored file as a response, or 404.
async fn send_file(hub: &Hub, sha: &str, headers: &HeaderMap) -> Response {
    let etag = format!("\"{sha}\"");
    if headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()) == Some(etag.as_str()) {
        return StatusCode::NOT_MODIFIED.into_response();
    }
    let path = hub.files_dir().join(sha);
    let Ok(f) = tokio::fs::File::open(&path).await else { return error(StatusCode::NOT_FOUND, "no such file") };
    let Ok(meta) = f.metadata().await else { return error(StatusCode::NOT_FOUND, "no such file") };
    let mut r = Body::from_stream(tokio_util::io::ReaderStream::new(f)).into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(meta.len()));
    if let Ok(v) = HeaderValue::from_str(&etag) {
        h.insert(header::ETAG, v);
    }
    r
}

async fn file(State(hub): Shared, ConnectInfo(peer): Peer, headers: HeaderMap, UrlPath(sha): UrlPath<String>) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Read) {
        return r;
    }
    if !is_hex64(&sha) {
        return error(StatusCode::NOT_FOUND, "no such file");
    }
    let mut r = send_file(&hub, &sha, &headers).await;
    if r.status().is_success() || r.status() == StatusCode::NOT_MODIFIED {
        r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable"));
    }
    r
}

async fn download(State(hub): Shared, ConnectInfo(peer): Peer, headers: HeaderMap) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Read) {
        return r;
    }
    let Some((_, Some(package))) = hub.stable() else { return error(StatusCode::NOT_FOUND, "no download yet") };
    let mut r = send_file(&hub, &package.sha256, &HeaderMap::new()).await;
    if r.status().is_success() {
        let h = r.headers_mut();
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        // The name is [A-Za-z0-9._-] only (the manifest is checked), so it needs no quoting.
        if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{}\"", package.name)) {
            h.insert(header::CONTENT_DISPOSITION, v);
        }
    }
    r
}

async fn channel_file(State(hub): Shared, ConnectInfo(peer): Peer, headers: HeaderMap, UrlPath((name, file)): UrlPath<(String, String)>) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Read) {
        return r;
    }
    let (body, etag, kind) = {
        let channels = hub.channels.read().unwrap();
        let Some(live) = channels.get(&name) else { return error(StatusCode::NOT_FOUND, "no such channel") };
        match file.as_str() {
            "manifest.json" => (live.bytes.clone(), live.etag.clone(), "application/json"),
            "manifest.sig" => (live.sig.clone(), live.sig_etag.clone(), "text/plain; charset=utf-8"),
            _ => return error(StatusCode::NOT_FOUND, "no such file"),
        }
    };
    let fresh = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()) == Some(etag.as_str());
    let mut r = if fresh { StatusCode::NOT_MODIFIED.into_response() } else { ([(header::CONTENT_TYPE, kind)], body).into_response() };
    let h = r.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    if let Ok(v) = HeaderValue::from_str(&etag) {
        h.insert(header::ETAG, v);
    }
    r
}

fn list_reply(body: Value) -> Response {
    let mut r = axum::Json(body).into_response();
    let h = r.headers_mut();
    h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=5"));
    r
}

async fn servers(State(hub): Shared, ConnectInfo(peer): Peer, headers: HeaderMap) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Read) {
        return r;
    }
    // Beside what each server signed: its queue, as the hub has it.
    let servers: Vec<LiveEntry> = hub
        .listings()
        .into_iter()
        .map(|mut e| {
            let counts = hub.queue.counts(&e.key);
            e.queued = counts.queued as u32;
            e.free = counts.free;
            e
        })
        .collect();
    list_reply(json!({ "servers": servers }))
}

/// The same list in `apps/sixm-list`'s shape (`larp_net::list::fetch`).
async fn api_servers(State(hub): Shared, ConnectInfo(peer): Peer, headers: HeaderMap) -> Response {
    if let Err(r) = hub.admit(peer, &headers, Class::Read) {
        return r;
    }
    let servers: Vec<Value> = hub
        .listings()
        .into_iter()
        .map(|e| {
            let mut v = serde_json::to_value(&e.live).unwrap_or_default();
            v["key"] = e.key.into();
            v["seen"] = e.seen.into();
            v
        })
        .collect();
    list_reply(json!({ "servers": servers, "store": "memory" }))
}

/// `larp_net::list`'s heartbeat, with `apps/sixm-list`'s rules, from allowed keys only.
async fn heartbeat(State(hub): Shared, ConnectInfo(peer): Peer, headers: HeaderMap, body: Bytes) -> Response {
    let ip = match hub.admit(peer, &headers, Class::Heartbeat) {
        Ok(ip) => ip,
        Err(r) => return r,
    };
    let Ok(beat) = serde_json::from_slice::<Value>(&body) else { return error(StatusCode::BAD_REQUEST, "not JSON") };
    let Some(payload) = beat.get("payload").and_then(Value::as_str) else { return error(StatusCode::BAD_REQUEST, "no payload") };
    let Ok(p) = serde_json::from_str::<Value>(payload) else { return error(StatusCode::BAD_REQUEST, "the payload is not JSON") };
    let sig = beat.get("sig").and_then(Value::as_str).unwrap_or("");
    let key = p.get("key").and_then(Value::as_str).unwrap_or("");
    // As the list site: the key and signature are lower-case hex.
    if !is_hex64(key) || sig.len() != 128 || !larp_net::identity::verify(key, payload.as_bytes(), sig) {
        return error(StatusCode::UNAUTHORIZED, "not signed by its key");
    }
    let now = now();
    let Some(time) = p.get("time").and_then(Value::as_u64).filter(|t| t.abs_diff(now) <= CLOCK_SLACK) else {
        return error(StatusCode::BAD_REQUEST, "the time is off (check the server's clock)");
    };
    if !hub.allowed.read().unwrap().contains(key) {
        return error(StatusCode::FORBIDDEN, "this server's key is not on the hub's list");
    }
    let mut slots = hub.slots.lock().unwrap();
    // Its last time, when it was seen, and whether it is listed.
    let before = slots.get(key).map(|b| (b.time, b.seen, b.entry.is_some()));
    // A heartbeat seen before (or older) is not taken again.
    if before.is_some_and(|(t, _, _)| time <= t) {
        return error(StatusCode::CONFLICT, "an old heartbeat");
    }
    if p.get("gone") == Some(&Value::Bool(true)) {
        let seen = before.map_or(now, |(_, seen, _)| seen);
        slots.insert(key.to_owned(), Slot { time, seen, entry: None });
        return reply(StatusCode::OK, json!({ "ok": true, "gone": true }));
    }
    if let Some((_, seen, _)) = before.filter(|&(_, seen, listed)| listed && now.saturating_sub(seen) < BEAT_AT_MOST_EVERY) {
        let wait = (BEAT_AT_MOST_EVERY - now.saturating_sub(seen)).max(1);
        let mut r = error(StatusCode::TOO_MANY_REQUESTS, format!("at most one heartbeat every {BEAT_AT_MOST_EVERY} s"));
        r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(wait));
        return r;
    }
    let from = ip.to_string();
    let live = match listing_of(&p, Some(&from)) {
        Ok(l) => l,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    let join = live.join.clone();
    let entry = LiveEntry { live, key: key.to_owned(), seen: now, payload: payload.to_owned(), sig: sig.to_owned(), queued: 0, free: None };
    slots.insert(key.to_owned(), Slot { time, seen: now, entry: Some(entry) });
    reply(StatusCode::OK, json!({ "ok": true, "join": join, "keep_for": KEEP_FOR }))
}

/// `PUT /v1/admin/files/<sha256>`: a file, kept only if it hashes to its name.
async fn upload(State(hub): Shared, ConnectInfo(peer): Peer, headers: HeaderMap, UrlPath(sha): UrlPath<String>, body: Body) -> Response {
    if let Err(r) = hub.admin(peer, &headers) {
        return r;
    }
    if !is_hex64(&sha) {
        return error(StatusCode::BAD_REQUEST, "the name is not a sha256 (64 lower-case hex digits)");
    }
    let to = hub.files_dir().join(&sha);
    if to.is_file() {
        return reply(StatusCode::OK, json!({ "ok": true, "had": true }));
    }
    let most = hub.config.max_file_mib << 20;
    let declared = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > most) {
        return error(StatusCode::PAYLOAD_TOO_LARGE, format!("at most {} MiB", hub.config.max_file_mib));
    }
    let tmp = hub.files_dir().join(format!(".upload-{}-{}", std::process::id(), hub.uploads.fetch_add(1, Ordering::Relaxed)));
    let received = async {
        let mut out = tokio::fs::File::create(&tmp).await.map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
        let mut size = 0u64;
        let mut stream = body.into_data_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| error(StatusCode::PAYLOAD_TOO_LARGE, format!("at most {} MiB", hub.config.max_file_mib)))?;
            size += chunk.len() as u64;
            if size > most {
                return Err(error(StatusCode::PAYLOAD_TOO_LARGE, format!("at most {} MiB", hub.config.max_file_mib)));
            }
            hash.update(&chunk);
            out.write_all(&chunk).await.map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        }
        out.sync_all().await.map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let got: String = hash.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect();
        if got != sha {
            return Err(error(StatusCode::BAD_REQUEST, format!("the body's sha256 is {got}, not {sha}")));
        }
        tokio::fs::rename(&tmp, &to).await.map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        Ok(size)
    }
    .await;
    match received {
        Ok(size) => reply(StatusCode::CREATED, json!({ "ok": true, "size": size })),
        Err(r) => {
            let _ = tokio::fs::remove_file(&tmp).await;
            r
        }
    }
}

/// `PUT /v1/admin/channel/<name>`: a signed manifest goes live if it checks out.
async fn publish(State(hub): Shared, ConnectInfo(peer): Peer, headers: HeaderMap, UrlPath(name): UrlPath<String>, body: Bytes) -> Response {
    if let Err(r) = hub.admin(peer, &headers) {
        return r;
    }
    if !is_channel_name(&name) {
        return error(StatusCode::BAD_REQUEST, "the channel name is not [a-z0-9-]{1,32}");
    }
    let Ok(sent) = serde_json::from_slice::<Value>(&body) else { return error(StatusCode::BAD_REQUEST, "not JSON") };
    let (Some(text), Some(sig)) = (sent.get("manifest").and_then(Value::as_str), sent.get("sig").and_then(Value::as_str)) else {
        return error(StatusCode::BAD_REQUEST, "the body is {\"manifest\": \"<json text>\", \"sig\": \"<hex>\"}");
    };
    let (bytes, sig) = (text.as_bytes().to_vec(), sig.trim().to_owned());
    // One publish at a time, so seq can only go up.
    let _one = hub.publishing.lock().await;
    let live_seq = hub.channels.read().unwrap().get(&name).map_or(0, |l| l.manifest.seq);
    use gameroo_channel::Error as E;
    let manifest = match gameroo_channel::verify_channel(&bytes, &sig, &hub.config.release_key, &name, live_seq + 1) {
        Ok(m) => m,
        Err(e @ E::BadSignature) => return error(StatusCode::FORBIDDEN, e.to_string()),
        Err(e @ E::Rollback { .. }) => return error(StatusCode::CONFLICT, format!("{e} (the live one is {live_seq})")),
        Err(e) => return error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let missing: Vec<String> = manifest
        .files()
        .into_iter()
        .filter(|(_, f)| std::fs::metadata(hub.files_dir().join(&f.sha256)).map_or(true, |m| m.len() != f.size))
        .map(|(what, f)| format!("{what} ({})", f.sha256))
        .collect();
    if !missing.is_empty() {
        return error(StatusCode::CONFLICT, format!("not uploaded yet: {}", missing.join(", ")));
    }
    let dir = hub.channels_dir().join(&name);
    let seq = manifest.seq;
    let written = {
        let (dir, bytes, sig) = (dir.clone(), bytes.clone(), sig.clone());
        tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            // History first: should the swap be cut short, the next start finds it there.
            write_atomic(&dir.join("history").join(format!("{seq}.sig")), sig.as_bytes())?;
            write_atomic(&dir.join("history").join(format!("{seq}.json")), &bytes)?;
            write_atomic(&dir.join("manifest.sig"), sig.as_bytes())?;
            write_atomic(&dir.join("manifest.json"), &bytes)
        })
        .await
    };
    if let Err(e) = written.map_err(|e| e.to_string()).and_then(|r| r.map_err(|e| e.to_string())) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, format!("could not write the manifest: {e}"));
    }
    hub.channels.write().unwrap().insert(name.clone(), Live::new(manifest, bytes, sig));
    hub.recompute_allowed();
    println!("channel {name}: seq {seq} published");
    reply(StatusCode::OK, json!({ "ok": true, "channel": name, "seq": seq }))
}
