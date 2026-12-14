//! Asking the hub: small documents, and files checked against the signed
//! manifest (size and sha256) before anything is written.

use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use super::format::{FileRef, check_file, valid_sha256};

/// The longest a manifest or the server list may be.
pub(crate) const TEXT_LIMIT: u64 = 1024 * 1024;

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build()
        .into()
}

pub(crate) fn url(hub: &str, path: &str) -> String {
    format!("{}/{}", hub.trim_end_matches('/'), path.trim_start_matches('/'))
}

/// `GET hub/path`, at most `limit` bytes.
pub(crate) fn get(hub: &str, path: &str, limit: u64) -> Result<Vec<u8>, String> {
    let mut res = agent(Duration::from_secs(10))
        .get(url(hub, path))
        .header("Cache-Control", "no-cache")
        .call()
        .map_err(|e| format!("{path}: {e}"))?;
    let status = res.status().as_u16();
    if status != 200 {
        return Err(format!("{path}: HTTP {status}"));
    }
    res.body_mut().with_config().limit(limit).read_to_vec().map_err(|e| format!("{path}: {e}"))
}

/// Downloads `file` from the hub: no more than its size, and only if its
/// sha256 is the one signed. `progress` hears (done, total) now and then.
pub(crate) fn download(hub: &str, file: &FileRef, progress: &mut dyn FnMut(u64, u64)) -> Result<Vec<u8>, String> {
    if !valid_sha256(&file.sha256) {
        return Err(format!("{}: not a sha256", file.name));
    }
    let path = format!("v1/files/{}", file.sha256);
    let mut res = agent(Duration::from_secs(600)).get(url(hub, &path)).call().map_err(|e| format!("{}: {e}", file.name))?;
    let status = res.status().as_u16();
    if status != 200 {
        return Err(format!("{}: HTTP {status}", file.name));
    }
    let mut reader = res.body_mut().with_config().limit(file.size.saturating_add(1)).reader();
    let mut bytes = Vec::with_capacity(file.size.min(256 << 20) as usize);
    let mut chunk = vec![0u8; 64 * 1024];
    let mut told = Instant::now();
    progress(0, file.size);
    loop {
        let n = reader.read(&mut chunk).map_err(|e| format!("{}: {e}", file.name))?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
        if bytes.len() as u64 > file.size {
            return Err(format!("{}: larger than the {} bytes signed", file.name, file.size));
        }
        if told.elapsed() > Duration::from_millis(100) {
            progress(bytes.len() as u64, file.size);
            told = Instant::now();
        }
    }
    progress(bytes.len() as u64, file.size);
    check_file(file, &bytes)?;
    Ok(bytes)
}

/// Whether the file at `path` is `file`, as signed.
pub(crate) fn matches(path: &Path, file: &FileRef) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.len() == file.size)
        && crate::read(path, file.size).is_ok_and(|b| check_file(file, &b).is_ok())
}

#[cfg(test)]
pub(crate) mod test_server {
    //! A web server on this machine for tests: path → (status, body).
    use std::collections::BTreeMap;
    use std::io::{Read, Write};
    use std::sync::{Arc, Mutex};

    pub(crate) type Routes = Arc<Mutex<BTreeMap<String, (u16, Vec<u8>)>>>;

    pub(crate) fn serve(routes: Routes) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut asked = [0u8; 4096];
                let n = stream.read(&mut asked).unwrap_or(0);
                let asked = String::from_utf8_lossy(&asked[..n]).into_owned();
                let path = asked.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let (status, body) = routes.lock().unwrap().get(&path).cloned().unwrap_or((404, Vec::new()));
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(&body);
            }
        });
        at
    }

    pub(crate) fn routes(list: &[(&str, &[u8])]) -> Routes {
        Arc::new(Mutex::new(list.iter().map(|(p, b)| (p.to_string(), (200, b.to_vec()))).collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::test_server::*;
    use super::*;

    fn file(bytes: &[u8]) -> FileRef {
        FileRef::of("x.bin", bytes)
    }

    #[test]
    fn downloads_only_the_file_signed() {
        let good = b"the real file".to_vec();
        let f = file(&good);
        let routes = routes(&[(&format!("/v1/files/{}", f.sha256), &good)]);
        let hub = serve(routes.clone());
        let mut seen = Vec::new();
        assert_eq!(download(&hub, &f, &mut |d, t| seen.push((d, t))).unwrap(), good);
        assert_eq!(seen.last(), Some(&(good.len() as u64, good.len() as u64)));
        // Swapped, or longer than signed: refused.
        routes.lock().unwrap().insert(format!("/v1/files/{}", f.sha256), (200, b"the fake file".to_vec()));
        assert!(download(&hub, &f, &mut |_, _| {}).unwrap_err().contains("sha256"));
        routes.lock().unwrap().insert(format!("/v1/files/{}", f.sha256), (200, b"the real file, and more".to_vec()));
        assert!(download(&hub, &f, &mut |_, _| {}).is_err());
        routes.lock().unwrap().insert(format!("/v1/files/{}", f.sha256), (200, b"short".to_vec()));
        assert!(download(&hub, &f, &mut |_, _| {}).unwrap_err().contains("bytes"));
        assert!(download(&hub, &FileRef { sha256: "../x".into(), ..f }, &mut |_, _| {}).is_err());
    }
}
