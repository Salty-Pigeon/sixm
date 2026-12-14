//! The server browser's cards: the manifest's official servers, with what
//! their live listings say (only listings that check out, see
//! `gameroo_channel::verify_live`).

use super::fetch::{self, TEXT_LIMIT};
use super::format::{LiveList, LiveServer, Manifest, verify_live};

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
    pub status: Status,
    /// Where to connect and the certificate to expect: the live listing's,
    /// else the manifest's.
    pub join: String,
    pub fingerprint: String,
}

/// The live listings of the manifest's servers.
pub(crate) fn fetch(hub: &str, m: &Manifest) -> Result<Vec<LiveServer>, String> {
    let bytes = fetch::get(hub, "v1/servers", TEXT_LIMIT)?;
    let list: LiveList = serde_json::from_slice(&bytes).map_err(|e| format!("the server list: {e}"))?;
    Ok(verify_live(&list.servers, m))
}

/// One card per official server; `live` is `None` when the hub couldn't be
/// reached. Online first, then the most players, then by name.
pub(crate) fn cards(m: &Manifest, live: Option<&[LiveServer]>) -> Vec<Card> {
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
            Card {
                key: s.key.to_ascii_lowercase(),
                name: s.name.clone(),
                region: s.region.clone().filter(|r| !r.is_empty()),
                description,
                tags,
                players,
                status,
                // The listing is signed by a key the signed manifest lists, so
                // its fingerprint is as good as the manifest's.
                join: found.map_or_else(|| s.join.clone(), |x| x.live.join.clone()),
                fingerprint: found.map_or_else(|| s.fingerprint.clone(), |x| x.live.fingerprint.clone()),
            }
        })
        .collect();
    out.sort_by(|a, b| {
        (b.status == Status::Online)
            .cmp(&(a.status == Status::Online))
            .then(b.players.map_or(0, |p| p.0).cmp(&a.players.map_or(0, |p| p.0)))
            .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::super::fetch::test_server::{routes, serve};
    use super::super::format::LiveEntry;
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
            fingerprint: "b".repeat(64),
            version: 6,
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
        let unknown = cards(&m, None);
        assert!(unknown.iter().all(|c| c.status == Status::Unknown && c.players.is_none()));
        assert_eq!(unknown[0].join, "play.example.com:30120");
        assert_eq!(unknown[0].fingerprint, "a".repeat(64));
        let live = verify_live(&[beat(&c, 1), beat(&b, 5)], &m);
        let got = cards(&m, Some(&live));
        let names: Vec<_> = got.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Bravo", "Charlie", "Alpha"], "online first, then players; the manifest's names");
        assert_eq!(got[0].status, Status::Online);
        assert_eq!(got[0].players, Some((5, 32)));
        assert_eq!(got[0].join, "127.0.0.1:30121");
        assert_eq!(got[0].fingerprint, "b".repeat(64));
        assert_eq!(got[0].tags, ["freeroam"]);
        assert_eq!(got[0].description, "Free roam");
        assert_eq!(got[2].status, Status::Offline);
        assert_eq!(got[2].join, "play.example.com:30120");
    }

    #[test]
    fn fetches_the_list_from_the_hub() {
        let a = Identity::generate().unwrap();
        let m = manifest(vec![entry(&a, "Alpha")]);
        let body = serde_json::json!({ "servers": [beat(&a, 3)] }).to_string();
        let hub = serve(routes(&[("/v1/servers", body.as_bytes())]));
        let live = fetch(&hub, &m).unwrap();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].live.players.len(), 3);
        assert!(fetch("http://127.0.0.1:9", &m).is_err());
    }
}
