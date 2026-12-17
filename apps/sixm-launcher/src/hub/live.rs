//! The server browser's cards: the manifest's official servers, with what
//! their live listings say (only listings that check out, see
//! `gameroo_channel::verify_live`), and the player's ping to each.

use std::collections::HashMap;
use std::time::Duration;

use super::fetch::{self, TEXT_LIMIT};
use super::format::{LiveList, LiveServer, Manifest, verify_signed};

/// Round trips measured per server, the shortest kept.
pub(crate) const PING_SAMPLES: usize = 3;
/// How long one round trip is waited for.
pub(crate) const PING_WAIT: Duration = Duration::from_millis(1500);

/// The round trip to a server's game port: extra information only, whether
/// it is online comes from the hub.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Ping {
    /// Not measured yet.
    Measuring,
    Ms(u32),
    /// No answer: down, or a firewall in the way.
    Unreachable,
}

impl Ping {
    /// Signal strength, 1 to 3 bars: under 80 ms is good, under 150 fair.
    pub fn bars(self) -> Option<u8> {
        match self {
            Ping::Ms(ms) if ms < 80 => Some(3),
            Ping::Ms(ms) if ms < 150 => Some(2),
            Ping::Ms(_) => Some(1),
            _ => None,
        }
    }

    pub fn text(self) -> String {
        match self {
            Ping::Ms(0) => "<1 ms".into(),
            Ping::Ms(ms) => format!("{ms} ms"),
            _ => "—".into(),
        }
    }

    /// For sorting: lower is nearer; unknown last. In 25 ms steps, so two
    /// servers about as near as each other don't swap at every measurement.
    fn order(self) -> u32 {
        match self {
            Ping::Ms(ms) => ms / 25,
            _ => u32::MAX,
        }
    }
}

/// The ping to the server joined at `join` (`host:port`), in whole ms, or
/// `None` if it didn't answer. Blocks: the name lookup, then up to
/// [`PING_SAMPLES`] round trips (`larp_net::probe`: QUIC version
/// negotiation, which joins nothing and which every server answers).
pub(crate) fn measure(join: &str) -> Option<u32> {
    let at = larp_net::probe::resolve(join)?;
    let t = larp_net::probe::rtt(at, PING_SAMPLES, PING_WAIT)?;
    Some(u32::try_from(t.as_millis()).unwrap_or(u32::MAX))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Status {
    Online,
    Offline,
    /// The hub couldn't be reached: nothing is known.
    Unknown,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Card {
    pub key: String,
    pub name: String,
    pub region: Option<String>,
    pub description: String,
    pub tags: Vec<String>,
    /// Players in, and the most there may be.
    pub players: Option<(usize, u32)>,
    /// How many wait in the hub's queue for it, and its free slots by its
    /// own count, if the hub has one.
    pub queued: u32,
    pub free: Option<u32>,
    pub status: Status,
    /// Where to connect and the certificate to expect: the live listing's,
    /// else the manifest's.
    pub join: String,
    pub fingerprint: String,
    pub ping: Ping,
    /// Not one of the channel's servers: one the hub shows only its admins
    /// (a beta server).
    pub staff: bool,
}

/// The most staff servers shown.
pub(crate) const MOST_STAFF: usize = 8;

/// The hub's live listings, each signed by its own key. [`cards`] picks the
/// ones whose key is trusted.
pub(crate) fn fetch(hub: &str) -> Result<Vec<LiveServer>, String> {
    let bytes = fetch::get(hub, "v1/servers", TEXT_LIMIT)?;
    let list: LiveList = serde_json::from_slice(&bytes).map_err(|e| format!("the server list: {e}"))?;
    Ok(verify_signed(&list.servers))
}

/// One card per official server; `live` is `None` when the hub couldn't be
/// reached; `pings` by join address (`None`: no answer). Online first, then
/// the lowest ping, then the most players, then by name. After them, the
/// online servers whose key is in `staff` (what the hub told this signed-in
/// admin, over HTTPS: not signed by the release key as the manifest is).
pub(crate) fn cards(m: &Manifest, live: Option<&[LiveServer]>, pings: &HashMap<String, Option<u32>>, staff: &[String]) -> Vec<Card> {
    let ping_of = |join: &str| match pings.get(join) {
        None => Ping::Measuring,
        Some(Some(ms)) => Ping::Ms(*ms),
        Some(None) => Ping::Unreachable,
    };
    let is_staff = |x: &&LiveServer| staff.iter().any(|k| k.eq_ignore_ascii_case(&x.key)) && m.server_by_key(&x.key).is_none();
    let extra = live.unwrap_or_default().iter().filter(is_staff).take(MOST_STAFF).map(|x| {
        let l = &x.live;
        Card {
            key: x.key.to_ascii_lowercase(),
            name: l.name.clone(),
            region: None,
            description: l.description.clone(),
            tags: std::iter::once("staff only".to_owned()).chain(l.tags.iter().cloned()).collect(),
            players: Some((l.players.len(), l.max_players)),
            queued: x.queued,
            free: x.free,
            status: Status::Online,
            join: l.join.clone(),
            fingerprint: l.fingerprint.clone(),
            ping: ping_of(&l.join),
            staff: true,
        }
    });
    let mut out: Vec<Card> = m
        .servers
        .iter()
        .map(|s| {
            let found = live.and_then(|l| l.iter().find(|x| x.key.eq_ignore_ascii_case(&s.key)));
            let status = match (live, found) {
                (None, _) => Status::Unknown,
                (Some(_), Some(_)) => Status::Online,
                (Some(_), None) => Status::Offline,
            };
            let (description, tags, players) = found.map_or_else(Default::default, |x| {
                let l = &x.live;
                (l.description.clone(), l.tags.clone(), Some((l.players.len(), l.max_players)))
            });
            // The listing is signed by a key the signed manifest lists, so
            // its address and fingerprint are as good as the manifest's.
            let join = found.map_or_else(|| s.join.clone(), |x| x.live.join.clone());
            let ping = ping_of(&join);
            Card {
                key: s.key.to_ascii_lowercase(),
                name: s.name.clone(),
                region: s.region.clone().filter(|r| !r.is_empty()),
                description,
                tags,
                players,
                queued: found.map_or(0, |x| x.queued),
                free: found.and_then(|x| x.free),
                status,
                join,
                fingerprint: found.map_or_else(|| s.fingerprint.clone(), |x| x.live.fingerprint.clone()),
                ping,
                staff: false,
            }
        })
        .chain(extra)
        .collect();
    out.sort_by(|a, b| {
        a.staff
            .cmp(&b.staff)
            .then((b.status == Status::Online).cmp(&(a.status == Status::Online)))
            .then(a.ping.order().cmp(&b.ping.order()))
            .then(b.players.map_or(0, |p| p.0).cmp(&a.players.map_or(0, |p| p.0)))
            .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::super::fetch::test_server::{routes, serve};
    use super::super::format::{LiveEntry, verify_live};
    use super::*;
    use gameroo_channel::Server;
    use gameroo_channel::live::listing_of;
    use larp_net::Identity;
    use larp_net::list::{Listing, beat_body};

    fn manifest(servers: Vec<Server>) -> Manifest {
        let mut m = Manifest::new("stable", 1, 1);
        m.servers = servers;
        m
    }

    fn entry(key: &Identity, name: &str) -> Server {
        Server {
            key: key.public_hex(),
            name: name.into(),
            region: Some("EU".into()),
            join: "play.example.com:30120".into(),
            fingerprint: "a".repeat(64),
        }
    }

    /// A heartbeat as the hub passes it on.
    fn beat(key: &Identity, players: usize) -> LiveEntry {
        let listing = Listing {
            name: "Its own name".into(),
            description: "Free roam".into(),
            tags: vec!["freeroam".into()],
            address: Some("127.0.0.1".into()),
            port: 30121,
            players: (0..players).map(|i| format!("p{i}")).collect(),
            max_players: 32,
            player_count: None,
            fingerprint: "b".repeat(64),
            version: 6,
            icon: None,
        };
        let body: serde_json::Value = serde_json::from_str(&beat_body(key, &listing, 1).unwrap()).unwrap();
        let payload = body["payload"].as_str().unwrap().to_owned();
        let p: serde_json::Value = serde_json::from_str(&payload).unwrap();
        LiveEntry {
            live: listing_of(&p, None).unwrap(),
            key: key.public_hex(),
            seen: 1,
            payload,
            sig: body["sig"].as_str().unwrap().into(),
            queued: 0,
            free: None,
        }
    }

    #[test]
    fn only_listings_signed_by_an_official_key_count() {
        let (a, b, stranger) = (Identity::generate().unwrap(), Identity::generate().unwrap(), Identity::generate().unwrap());
        let m = manifest(vec![entry(&a, "Alpha"), entry(&b, "Bravo")]);
        let mut forged = beat(&b, 9);
        forged.payload = forged.payload.replace("Free roam", "Forged");
        let mut stolen = beat(&stranger, 50);
        stolen.key = a.public_hex();
        let live = verify_live(&[beat(&a, 2), forged, beat(&stranger, 40), stolen], &m);
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].key, a.public_hex());
    }

    #[test]
    fn cards_merge_live_data_and_sort_online_first() {
        let (a, b, c) = (Identity::generate().unwrap(), Identity::generate().unwrap(), Identity::generate().unwrap());
        let m = manifest(vec![entry(&a, "Alpha"), entry(&b, "Bravo"), entry(&c, "Charlie")]);
        // Unreachable hub: all unknown, the manifest's address and pin.
        let unknown = cards(&m, None, &HashMap::new(), &[]);
        assert!(unknown.iter().all(|c| c.status == Status::Unknown && c.players.is_none()));
        assert_eq!(unknown[0].join, "play.example.com:30120");
        assert_eq!(unknown[0].fingerprint, "a".repeat(64));
        let live = verify_live(&[beat(&c, 1), beat(&b, 5)], &m);
        let got = cards(&m, Some(&live), &HashMap::new(), &[]);
        let names: Vec<_> = got.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Bravo", "Charlie", "Alpha"], "online first, then players; the manifest's names");
        assert_eq!(got[0].status, Status::Online);
        assert_eq!(got[0].players, Some((5, 32)));
        assert_eq!((got[0].queued, got[0].free), (0, None));
        // The hub's word on the queue rides beside the signed listing.
        let mut queued = beat(&b, 5);
        (queued.queued, queued.free) = (7, Some(0));
        let got = cards(&m, Some(&verify_live(&[queued], &m)), &HashMap::new(), &[]);
        assert_eq!((got[0].queued, got[0].free, got[0].players), (7, Some(0), Some((5, 32))));
        let live = verify_live(&[beat(&c, 1), beat(&b, 5)], &m);
        let got = cards(&m, Some(&live), &HashMap::new(), &[]);
        assert_eq!(got[0].join, "127.0.0.1:30121");
        assert_eq!(got[0].fingerprint, "b".repeat(64));
        assert_eq!(got[0].tags, ["freeroam"]);
        assert_eq!(got[0].description, "Free roam");
        assert_eq!(got[2].status, Status::Offline);
        assert_eq!(got[2].join, "play.example.com:30120");
    }

    #[test]
    fn an_admin_also_gets_the_staff_servers_that_are_online() {
        let (a, beta, stranger) = (Identity::generate().unwrap(), Identity::generate().unwrap(), Identity::generate().unwrap());
        let m = manifest(vec![entry(&a, "Alpha")]);
        let mut forged = beat(&stranger, 9);
        forged.key = beta.public_hex();
        let live = verify_signed(&[beat(&beta, 4), beat(&a, 1), beat(&stranger, 40), forged]);
        assert_eq!(live.len(), 3, "each signed by its own key; the forged one is gone");
        // A player: only the channel's server, whatever the hub lists.
        let got = cards(&m, Some(&live), &HashMap::new(), &[]);
        assert_eq!(got.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Alpha"]);
        // An admin the hub told of the beta: it comes last, marked, joined at
        // what its own key signed.
        let staff = [beta.public_hex().to_uppercase(), a.public_hex(), "c".repeat(64)];
        let got = cards(&m, Some(&live), &HashMap::new(), &staff);
        assert_eq!(got.len(), 2, "no second card for a channel server, none for the stranger");
        assert!(!got[0].staff && got[0].name == "Alpha");
        let b = &got[1];
        assert!(b.staff && b.status == Status::Online);
        assert_eq!((b.key.as_str(), b.players, b.fingerprint.as_str()), (beta.public_hex().as_str(), Some((4, 32)), "b".repeat(64).as_str()));
        assert_eq!(b.tags, ["staff only", "freeroam"]);
        // Offline, or the hub unreachable: no card for it.
        assert_eq!(cards(&m, Some(&verify_signed(&[beat(&a, 1)])), &HashMap::new(), &staff).len(), 1);
        assert_eq!(cards(&m, None, &HashMap::new(), &staff).len(), 1);
    }

    #[test]
    fn pings_show_and_break_ties_after_online() {
        let (a, b, c, d) = (Identity::generate().unwrap(), Identity::generate().unwrap(), Identity::generate().unwrap(), Identity::generate().unwrap());
        let mut far = entry(&d, "Delta");
        far.join = "far.example.com:30120".into();
        let m = manifest(vec![entry(&a, "Alpha"), entry(&b, "Bravo"), entry(&c, "Charlie"), far]);
        // Bravo and Charlie online with the same players; Alpha and Delta offline.
        let live = verify_live(&[beat(&b, 2), beat(&c, 2)], &m);
        let mut beats = live.clone();
        beats[1].live.join = "127.0.0.1:30122".into();
        let pings: HashMap<String, Option<u32>> = [
            ("127.0.0.1:30121".to_owned(), Some(160)),
            ("127.0.0.1:30122".to_owned(), Some(42)),
            ("far.example.com:30120".to_owned(), Some(5)),
            ("play.example.com:30120".to_owned(), None),
        ]
        .into();
        let got = cards(&m, Some(&beats), &pings, &[]);
        let order: Vec<_> = got.iter().map(|c| (c.name.as_str(), c.ping)).collect();
        assert_eq!(
            order,
            [("Charlie", Ping::Ms(42)), ("Bravo", Ping::Ms(160)), ("Delta", Ping::Ms(5)), ("Alpha", Ping::Unreachable)],
            "online first whatever the ping; then the lowest"
        );
        // Within one 25 ms step, the ping doesn't reorder: players and name do.
        assert_eq!(Ping::Ms(51).order(), Ping::Ms(74).order());
        assert!(Ping::Ms(74).order() < Ping::Ms(75).order());
        // Not measured yet.
        assert!(cards(&m, Some(&live), &HashMap::new(), &[]).iter().all(|c| c.ping == Ping::Measuring));
        let show = |p: Ping| (p.bars(), p.text());
        assert_eq!(show(Ping::Ms(0)), (Some(3), "<1 ms".into()));
        assert_eq!(show(Ping::Ms(79)), (Some(3), "79 ms".into()));
        assert_eq!(show(Ping::Ms(80)), (Some(2), "80 ms".into()));
        assert_eq!(show(Ping::Ms(149)), (Some(2), "149 ms".into()));
        assert_eq!(show(Ping::Ms(150)), (Some(1), "150 ms".into()));
        assert_eq!(show(Ping::Measuring), (None, "—".into()));
        assert_eq!(show(Ping::Unreachable), (None, "—".into()));
    }

    #[test]
    fn a_server_that_does_not_answer_has_no_ping() {
        let quiet = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        assert_eq!(measure(&quiet.local_addr().unwrap().to_string()), None);
        assert_eq!(measure("not an address"), None);
    }

    #[test]
    fn fetches_the_list_from_the_hub() {
        let a = Identity::generate().unwrap();
        let body = serde_json::json!({ "servers": [beat(&a, 3)] }).to_string();
        let hub = serve(routes(&[("/v1/servers", body.as_bytes())]));
        let live = fetch(&hub).unwrap();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].live.players.len(), 3);
        assert!(fetch("http://127.0.0.1:9").is_err());
    }
}
