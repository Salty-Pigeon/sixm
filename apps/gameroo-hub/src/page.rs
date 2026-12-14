//! The front page: the name, the download, and the official servers with
//! their live status. Plain HTML, the GameRoo look; everything shown is escaped.

use gameroo_channel::{Channel, LiveEntry};

/// `s` safe inside HTML text and attribute values.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

const STYLE: &str = "
*{box-sizing:border-box;border-radius:0}
body{margin:0;background:#0b0b0c;color:#e8e8e8;font-family:Bahnschrift,'DIN Alternate','Arial Narrow',sans-serif;font-stretch:condensed}
main{max-width:860px;margin:0 auto;padding:48px 20px}
h1{margin:0 0 4px;font-size:56px;letter-spacing:1px;text-transform:uppercase;color:#f5c518}
h2{margin:40px 0 12px;font-size:20px;text-transform:uppercase;letter-spacing:2px;color:#f5c518;border-bottom:2px solid #f5c518;padding-bottom:6px}
p{color:#a8a8a8}
a.button{display:inline-block;margin-top:16px;padding:14px 28px;background:#f5c518;color:#0b0b0c;font-weight:700;font-size:20px;text-decoration:none;text-transform:uppercase;letter-spacing:1px}
a.button:hover{background:#ffd84d}
.server{display:flex;justify-content:space-between;gap:16px;padding:14px 16px;margin-bottom:8px;background:#151517;border-left:4px solid #333}
.server.on{border-left-color:#f5c518}
.name{font-size:20px;font-weight:700}
.about{color:#a8a8a8;font-size:14px;margin-top:4px}
.status{text-align:right;white-space:nowrap;font-size:16px}
.on .status{color:#f5c518}
.off .status{color:#6c6c6c}
footer{margin-top:48px;color:#555;font-size:13px}
";

/// The page for the `stable` manifest (if there is one) and the live listings.
pub fn front(name: &str, stable: Option<&Channel>, live: &[LiveEntry]) -> String {
    let name = escape(name);
    let mut html = format!(
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>{name}</title><style>{STYLE}</style></head><body><main>\n<h1>{name}</h1>\n"
    );
    match stable {
        Some(m) => {
            if m.package.is_some() {
                html.push_str("<p>Download the launcher, unzip it anywhere, and run it: it keeps the game up to date.</p>\n<a class=\"button\" href=\"/download\">Download</a>\n");
            } else {
                html.push_str("<p>No download yet.</p>\n");
            }
            if !m.notes.is_empty() {
                html.push_str(&format!("<p>{}</p>\n", escape(&m.notes).replace('\n', "<br>")));
            }
            html.push_str("<h2>Servers</h2>\n");
            if m.servers.is_empty() {
                html.push_str("<p>No servers yet.</p>\n");
            }
            for s in &m.servers {
                let on = live.iter().find(|l| l.key == s.key);
                let region = s.region.as_deref().map(|r| format!(" · {}", escape(r))).unwrap_or_default();
                let (class, status, about) = match on {
                    Some(l) => ("server on", format!("Online · {}/{}", l.live.players.len(), l.live.max_players), escape(&l.live.description)),
                    None => ("server off", "Offline".to_owned(), String::new()),
                };
                html.push_str(&format!(
                    "<div class=\"{class}\"><div><div class=\"name\">{}{region}</div><div class=\"about\">{about}</div></div><div class=\"status\">{status}</div></div>\n",
                    escape(&s.name)
                ));
            }
        }
        None => html.push_str("<p>Nothing released yet.</p>\n"),
    }
    html.push_str("<footer>GameRoo hub</footer>\n</main></body></html>\n");
    html
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_escaped() {
        let mut m = Channel::new("stable", 1, 1);
        m.servers.push(gameroo_channel::Server { key: "a".repeat(64), name: "<script>&\"x'".into(), region: Some("<EU>".into()), join: "a.example.com:1".into(), fingerprint: "b".repeat(64) });
        let html = front("Roo <b>", Some(&m), &[]);
        assert!(!html.contains("<script>") && !html.contains("<b>") && !html.contains("<EU>"));
        assert!(html.contains("&lt;script&gt;&amp;&quot;x&#39;") && html.contains("Offline"));
    }
}
