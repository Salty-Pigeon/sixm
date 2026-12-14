//! How far away a server is, without joining it: the round trip to its game
//! port, measured with QUIC's own version negotiation (RFC 9000 §6).
//!
//! A server's QUIC endpoint answers a long-header packet that names a version
//! it does not speak with a Version Negotiation packet, at once and keeping no
//! state: no connection is made, the server's log says nothing and no player
//! is added. The question is padded to 1,200 bytes (servers drop shorter
//! ones, RFC 9000 §5.2.2) and the answer is a few dozen, so it can't be used
//! to multiply traffic at someone else. Every sixm server already answers it,
//! whatever its build: nothing on the server side is needed.
//!
//! The version asked for is a reserved one (`0x?a?a?a?a`, RFC 9000 §15) that
//! no server will ever speak. The answer names our random connection IDs
//! back, so an answer is matched to its question.

use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

/// The smallest datagram a server answers (RFC 9000 §14.1).
const SIZE: usize = 1200;
/// A reserved version: never spoken, always negotiated.
const VERSION: u32 = 0x1a2a_3a4a;
const CID: usize = 8;

/// The address to probe for `join` (`host:port`): IPv4 first, as servers
/// listen there. Blocks for the name lookup.
pub fn resolve(join: &str) -> Option<SocketAddr> {
    let all: Vec<SocketAddr> = join.trim().to_socket_addrs().ok()?.collect();
    all.iter().find(|a| a.is_ipv4()).or(all.first()).copied()
}

/// The question: an Initial-shaped long header with the reserved version,
/// our connection IDs, padded.
fn question(dst: &[u8; CID], src: &[u8; CID]) -> Vec<u8> {
    let mut q = Vec::with_capacity(SIZE);
    q.push(0xc0);
    q.extend(VERSION.to_be_bytes());
    q.push(CID as u8);
    q.extend(dst);
    q.push(CID as u8);
    q.extend(src);
    q.resize(SIZE, 0);
    q
}

/// Whether `d` is a Version Negotiation packet answering the question with
/// these IDs: it names them back the other way round.
fn answers(d: &[u8], dst: &[u8; CID], src: &[u8; CID]) -> bool {
    let n = CID as u8;
    d.len() >= 7 + 2 * CID
        && d[0] & 0x80 != 0
        && d[1..5] == [0; 4]
        && d[5] == n
        && d[6..6 + CID] == src[..]
        && d[6 + CID] == n
        && d[7 + CID..7 + 2 * CID] == dst[..]
}

fn ids() -> Option<([u8; CID], [u8; CID])> {
    let mut b = [0u8; 2 * CID];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).ok()?;
    let (d, s) = b.split_at(CID);
    Some((d.try_into().ok()?, s.try_into().ok()?))
}

/// One round trip, or `None` if no answer came within `wait`.
fn once(socket: &UdpSocket, wait: Duration) -> Option<Duration> {
    let (dst, src) = ids()?;
    let began = Instant::now();
    socket.send(&question(&dst, &src)).ok()?;
    let mut buf = [0u8; 512];
    loop {
        let left = wait.checked_sub(began.elapsed()).filter(|l| !l.is_zero())?;
        socket.set_read_timeout(Some(left.max(Duration::from_millis(1)))).ok()?;
        match socket.recv(&mut buf) {
            Ok(n) if answers(&buf[..n], &dst, &src) => return Some(began.elapsed()),
            // Someone else's, or a late answer to an earlier question.
            Ok(_) => {}
            // Timed out, or the port is closed (an ICMP error).
            Err(_) => return None,
        }
    }
}

/// The shortest of up to `samples` round trips to the server at `at`, each
/// waited for at most `wait`. `None`: nothing answered (down, or a firewall
/// in the way). Two misses before any answer end it early.
pub fn rtt(at: SocketAddr, samples: usize, wait: Duration) -> Option<Duration> {
    let local: SocketAddr = if at.is_ipv4() { ([0u8; 4], 0).into() } else { ([0u16; 8], 0).into() };
    let socket = UdpSocket::bind(local).ok()?;
    socket.connect(at).ok()?;
    let mut best: Option<Duration> = None;
    let mut missed = 0;
    for _ in 0..samples {
        match once(&socket, wait) {
            Some(t) => best = Some(best.map_or(t, |b| b.min(t))),
            None => missed += 1,
        }
        if best.is_none() && missed >= 2 {
            break;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server;

    #[test]
    fn the_question_is_answered_and_matched() {
        let (dst, src) = ids().unwrap();
        let q = question(&dst, &src);
        assert_eq!(q.len(), SIZE);
        // What a server sends back: its IDs the other way round, then versions.
        let mut a = vec![0xc3, 0, 0, 0, 0, 8];
        a.extend(src);
        a.push(8);
        a.extend(dst);
        a.extend([0x0a, 0x1a, 0x2a, 0x3a, 0, 0, 0, 1]);
        assert!(answers(&a, &dst, &src));
        assert!(!answers(&a, &src, &dst), "someone else's question");
        for cut in 0..7 + 2 * CID {
            assert!(!answers(&a[..cut], &dst, &src));
        }
        assert_eq!(resolve("127.0.0.1:30120"), Some("127.0.0.1:30120".parse().unwrap()));
        assert!(resolve("no port").is_none());
    }

    /// A real server answers without anyone joining it, and says nothing.
    #[test]
    fn a_server_answers_without_being_joined() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (logs, lines) = std::sync::mpsc::channel();
        let opts = server::ServerOptions { bind: (std::net::Ipv4Addr::LOCALHOST, 0).into(), ..Default::default() };
        let s = rt.block_on(server::start(opts, move |line| { let _ = logs.send(line); })).unwrap();
        let before: Vec<String> = lines.try_iter().collect();
        let t = rtt(s.addr, 3, Duration::from_millis(1500)).expect("an answer");
        assert!(t < Duration::from_millis(500), "{t:?}");
        std::thread::sleep(Duration::from_millis(100));
        assert!(s.players().is_empty());
        assert_eq!(lines.try_iter().collect::<Vec<_>>(), Vec::<String>::new(), "nothing logged (before: {before:?})");
        // Nothing listening: no answer, soon.
        let quiet = UdpSocket::bind("127.0.0.1:0").unwrap();
        let began = Instant::now();
        assert!(rtt(quiet.local_addr().unwrap(), 3, Duration::from_millis(300)).is_none());
        assert!(began.elapsed() < Duration::from_millis(900));
    }
}
