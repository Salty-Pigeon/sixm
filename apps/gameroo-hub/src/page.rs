//! The front page: the name, the download, what's new, the official servers
//! with their live status and the player's ping to each, and (when accounts
//! are on) signing in or creating an account. Plain HTML, the GameRoo look;
//! everything shown is escaped. The page's script is `/page.js`, so its
//! policy allows no inline script.
//!
//! Ping: a browser can't send the launcher's QUIC probe, so the page times a
//! small HTTPS request to `https://<server host>/ping` instead (the same
//! machine, so the same route). Each game server's machine answers it (Caddy:
//! `respond /ping 204`); where nothing answers, no ping is shown.

use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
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

/// Unix seconds as a UTC date, such as `14 Dec 2026`.
pub fn date(unix: u64) -> String {
    // Howard Hinnant's days-to-civil.
    let z = (unix / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!("{day} {} {year}", MONTHS[(month - 1) as usize])
}

/// The HTTPS origin a server's ping is timed against: its join address's
/// host, when that is a DNS name (an IP has no certificate to offer).
pub fn ping_origin(join: &str) -> Option<String> {
    let host = join.rsplit_once(':').map_or(join, |(h, _)| h).to_ascii_lowercase();
    let named = host.len() <= 253
        && host.contains('.')
        && host.bytes().any(|b| b.is_ascii_lowercase())
        && host.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
        && !host.starts_with(['.', '-'])
        && !host.ends_with(['.', '-']);
    named.then(|| format!("https://{host}"))
}

/// Every ping origin of a manifest's servers, for the page's policy.
pub fn ping_origins(m: &Channel) -> Vec<String> {
    let mut all: Vec<String> = m.servers.iter().filter_map(|s| ping_origin(&s.join)).collect();
    all.sort();
    all.dedup();
    all
}

const STYLE: &str = "
*{box-sizing:border-box;border-radius:0}
[hidden]{display:none!important}
body{margin:0;background:#0b0b0c;color:#e8e8e8;font-family:Bahnschrift,'DIN Alternate','Arial Narrow',sans-serif;font-stretch:condensed}
main{max-width:960px;margin:0 auto;padding:40px 20px 48px}
.top{display:flex;justify-content:space-between;align-items:center;gap:16px;margin-bottom:8px}
h1{margin:0;font-size:56px;line-height:1;letter-spacing:1px;text-transform:uppercase;color:#f5c518}
.chip{display:inline-flex;align-items:center;gap:10px;padding:8px 14px;border:1px solid #f5c518;color:#f5c518;text-decoration:none;font-size:15px;text-transform:uppercase;letter-spacing:1px}
.chip:hover{background:#f5c518;color:#0b0b0c}
.chip.in{border-color:#3a3a3e;color:#e8e8e8;text-transform:none;letter-spacing:0;font-size:16px}
.chip.in:hover{border-color:#f5c518;background:none;color:#e8e8e8}
.chip i{font-style:normal;width:22px;height:22px;background:#f5c518;color:#0b0b0c;display:inline-flex;align-items:center;justify-content:center;font-weight:700;font-size:13px}
h2{margin:44px 0 14px;font-size:20px;text-transform:uppercase;letter-spacing:2px;color:#f5c518;border-bottom:2px solid #f5c518;padding-bottom:6px}
p{color:#a8a8a8}
.lead{font-size:18px;margin:12px 0 8px}
a.button{display:inline-block;margin-top:8px;padding:14px 28px;background:#f5c518;color:#0b0b0c;font-weight:700;font-size:20px;text-decoration:none;text-transform:uppercase;letter-spacing:1px}
a.button:hover{background:#ffd84d}
.about{margin-top:14px;color:#8a8a8a;font-size:13px;line-height:1.6}
.about code{color:#d0d0d0;word-break:break-all}
.about a{color:#f5c518}
.stats{display:grid;grid-template-columns:repeat(auto-fit,minmax(150px,1fr));gap:8px;margin:28px 0 8px}
.stat{background:#151517;padding:12px 14px;border-top:3px solid #333}
.stat.hot{border-top-color:#f5c518}
.stat b{display:block;font-size:28px;color:#e8e8e8;font-variant-numeric:tabular-nums}
.stat span{font-size:12px;text-transform:uppercase;letter-spacing:1px;color:#a8a8a8}
.notes{background:#151517;padding:14px 16px;border-left:4px solid #f5c518;color:#d0d0d0;line-height:1.45}
.notes small{display:block;margin-top:8px;color:#6c6c6c}
.server{display:flex;justify-content:space-between;gap:16px;padding:14px 16px;margin-bottom:8px;background:#151517;border-left:4px solid #333}
.server.on{border-left-color:#f5c518}
.name{font-size:20px;font-weight:700}
.region{font-size:12px;padding:1px 6px;margin-left:8px;background:#2a2a2d;color:#ccc;text-transform:uppercase;letter-spacing:1px;vertical-align:middle}
.about{color:#a8a8a8;font-size:14px;margin-top:4px}
.who{color:#6c6c6c;font-size:13px;margin-top:6px}
.tags{margin-top:6px}
.tags span{display:inline-block;font-size:11px;padding:1px 6px;margin:0 4px 4px 0;border:1px solid #333;color:#a8a8a8;text-transform:uppercase;letter-spacing:1px}
.status{text-align:right;white-space:nowrap;font-size:16px}
.status small{display:block;color:#6c6c6c;font-size:12px;margin-top:4px;font-family:Consolas,monospace}
.on .status{color:#f5c518}
.off .status{color:#6c6c6c}
.ping{display:inline-flex;align-items:center;gap:6px;margin-top:6px;font-size:14px;color:#a8a8a8;font-variant-numeric:tabular-nums}
.ping::before{content:'';width:8px;height:8px;background:#555}
.ping.good::before{background:#7bd88f}.ping.ok::before{background:#f5c518}.ping.slow::before{background:#ff6b6b}
.acct{display:grid;grid-template-columns:1fr minmax(0,420px);gap:40px;align-items:start}
@media (max-width:760px){.acct{grid-template-columns:1fr;gap:20px}h1{font-size:44px}.server{flex-direction:column;gap:8px}.status{text-align:left}}
.perks{list-style:none;margin:0;padding:0;display:grid;gap:18px}
.perks li{padding-left:18px;border-left:3px solid #f5c518}
.perks b{display:block;font-size:18px;color:#e8e8e8;margin-bottom:2px}
.perks span{color:#a8a8a8;font-size:15px;line-height:1.4}
.pitch .lead{margin:0 0 22px;color:#e8e8e8;font-size:22px}
.card{background:#151517;border:1px solid #232326;padding:24px}
.seg{display:grid;grid-template-columns:1fr 1fr;background:#0b0b0c;border:1px solid #2a2a2d;padding:3px;margin-bottom:22px}
.seg button{background:none;border:0;padding:10px 0;color:#8a8a8a;font:inherit;font-size:15px;text-transform:uppercase;letter-spacing:1px;cursor:pointer}
.seg button:hover{color:#e8e8e8}
.seg button.on{background:#f5c518;color:#0b0b0c;font-weight:700}
.card h3{margin:0 0 18px;font-size:22px;text-transform:uppercase;letter-spacing:1px}
form{display:grid;gap:16px}
.field{display:grid;gap:6px}
.lrow{display:flex;justify-content:space-between;align-items:baseline}
label{font-size:12px;text-transform:uppercase;letter-spacing:1.5px;color:#a8a8a8}
.peek{background:none;border:0;padding:0;color:#8a8a8a;font:inherit;font-size:12px;text-transform:uppercase;letter-spacing:1px;cursor:pointer}
.peek:hover{color:#f5c518}
input{width:100%;height:46px;padding:0 14px;background:#0b0b0c;border:1px solid #333;color:#e8e8e8;font:inherit;font-size:17px}
input::placeholder{color:#555}
input:hover{border-color:#444}
input:focus{outline:none;border-color:#f5c518;box-shadow:0 0 0 1px #f5c518}
.hint{font-size:13px;color:#6c6c6c;margin:0;line-height:1.35}
button.go{height:50px;margin-top:4px;background:#f5c518;color:#0b0b0c;border:0;font:inherit;font-weight:700;font-size:17px;text-transform:uppercase;letter-spacing:1.5px;cursor:pointer}
button.go:hover{background:#ffd84d}
button.ghost{height:42px;padding:0 18px;background:transparent;color:#e8e8e8;border:1px solid #444;font:inherit;font-size:14px;text-transform:uppercase;letter-spacing:1px;cursor:pointer}
button.ghost:hover{border-color:#f5c518}
button.ghost.danger:hover{border-color:#ff6b6b;color:#ff6b6b}
button:disabled{opacity:.5;cursor:default}
.err{background:#2a1416;border-left:3px solid #ff6b6b;padding:10px 12px;color:#f0d0d0;font-size:14px}
.ok{background:#14261a;border-left:3px solid #7bd88f;padding:10px 12px;color:#d0f0d8;font-size:14px;margin-bottom:16px}
.textlink{align-self:center;background:none;border:0;padding:8px;color:#a8a8a8;font:inherit;font-size:14px;text-decoration:underline;cursor:pointer}
.textlink:hover{color:#f5c518}
.row button.go{flex:1;height:42px;margin:0;font-size:15px}
.foot{margin-top:18px;padding-top:16px;border-top:1px solid #262629;text-align:center}
.me{display:flex;gap:16px;align-items:center;margin-bottom:20px}
.avatar{flex:none;width:60px;height:60px;background:#f5c518;color:#0b0b0c;display:flex;align-items:center;justify-content:center;font-size:32px;font-weight:700}
.me b{display:block;font-size:26px;line-height:1.1;word-break:break-word}
.me span{color:#a8a8a8;font-size:14px;word-break:break-all}
.minis{display:grid;grid-template-columns:1fr 1fr;gap:8px;margin-bottom:16px}
.minis div{background:#0b0b0c;border:1px solid #232326;padding:10px 12px}
.minis span{display:block;font-size:11px;text-transform:uppercase;letter-spacing:1px;color:#8a8a8a}
.minis b{font-size:18px}
.row{display:flex;gap:8px;flex-wrap:wrap}
.row>*{flex:1;height:48px;margin:0}
.sup{margin:0 0 16px;padding:14px;background:#0b0b0c;border:1px solid #232326;border-left:3px solid #f5c518}
.sup>b{display:block;font-size:18px;margin-bottom:6px}
.sup .hint{margin-top:6px}
.buy{display:flex;gap:8px;align-items:center;margin:12px 0 4px}
.buy button.ghost{width:42px;padding:0;font-size:18px}
.buy span{min-width:48px;text-align:center;font-size:17px;font-variant-numeric:tabular-nums}
.buy button.go{flex:1;height:42px;margin:0;font-size:15px}
#pw{margin-top:20px;padding-top:20px;border-top:1px solid #262629}
footer{margin-top:56px;color:#555;font-size:13px}
footer a{color:#8a8a8a}
";

/// The page for the `stable` manifest (if there is one) and the live listings.
/// `queued`: how many wait for the server with that key.
/// `accounts`: `None` when accounts are off, else whether new ones may be made.
pub fn front(name: &str, stable: Option<&Channel>, live: &[LiveEntry], queued: &dyn Fn(&str) -> usize, accounts: Option<bool>, email: bool, source: Option<&str>) -> String {
    let name = escape(name);
    let chip = if accounts.is_some() { "<a class=\"chip\" id=\"chip\" href=\"#account\">Sign in</a>" } else { "" };
    let mut html = format!(
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>{name}</title><style>{STYLE}</style></head><body><main>\n<div class=\"top\"><h1>{name}</h1>{chip}</div>\n"
    );
    match stable {
        Some(m) => {
            if let Some(p) = &m.package {
                // The launcher alone installs itself; a zip is unpacked first.
                let how = if p.file.name.to_ascii_lowercase().ends_with(".zip") {
                    "Download the launcher, unzip it anywhere, and run it: it keeps the game up to date."
                } else {
                    "GameRoo Launcher for Windows installs itself when you run it. It downloads and updates the multiplayer mod and Forge."
                };
                html.push_str(&format!("<p class=\"lead\">{how}</p>\n<a class=\"button\" href=\"/download\">Download GameRoo Launcher</a>\n"));
                // What a careful player checks before running a download.
                html.push_str(&format!(
                    "<p class=\"about\">SHA-256 of {}: <code>{}</code><br>This download is not digitally signed by a Windows publisher. If your browser flags it, stop and check the warning before running the file. A matching hash confirms the file matches this release, but cannot prove it is safe.",
                    escape(&p.file.name),
                    escape(&p.file.sha256)
                ));
                // An outside check of this exact file: VirusTotal looks a file up by its hash.
                if gameroo_channel::is_hex64(&p.file.sha256) {
                    html.push_str(&format!(
                        "<br>Scanned by antivirus engines: <a href=\"https://www.virustotal.com/gui/file/{}\" target=\"_blank\" rel=\"noopener noreferrer\">see this file's VirusTotal report</a>.",
                        p.file.sha256.to_ascii_lowercase()
                    ));
                }
                if let Some(source) = source.filter(|s| s.starts_with("https://")) {
                    html.push_str(&format!("<br>Open source (GPL-3.0-or-later): <a href=\"{}\" rel=\"noopener\">the source code</a>.", escape(source)));
                }
                html.push_str("</p>\n");
            } else {
                html.push_str("<p class=\"lead\">No download yet.</p>\n");
            }

            // The numbers at a glance.
            let official: Vec<(&gameroo_channel::Server, Option<&LiveEntry>)> = m.servers.iter().map(|s| (s, live.iter().find(|l| l.key == s.key))).collect();
            let up = official.iter().filter(|(_, l)| l.is_some()).count();
            let players: usize = official.iter().filter_map(|(_, l)| l.map(|l| l.live.players.len())).sum();
            let stat = |hot: bool, value: String, what: &str| format!("<div class=\"stat{}\"><b>{value}</b><span>{what}</span></div>", if hot { " hot" } else { "" });
            html.push_str("<div class=\"stats\">");
            html.push_str(&stat(players > 0, players.to_string(), "Players online"));
            html.push_str(&stat(up > 0, format!("{up}/{}", m.servers.len()), "Servers online"));
            if let Some(c) = &m.client {
                html.push_str(&stat(false, format!("#{}", c.release), "Game build"));
            }
            html.push_str(&stat(false, date(m.published), "Last update"));
            html.push_str("</div>\n");

            if !m.notes.is_empty() {
                html.push_str(&format!(
                    "<h2>What's new</h2>\n<div class=\"notes\">{}<small>Release {} · {}</small></div>\n",
                    escape(&m.notes).replace('\n', "<br>"),
                    m.seq,
                    date(m.published)
                ));
            }

            html.push_str("<h2>Servers</h2>\n");
            if m.servers.is_empty() {
                html.push_str("<p>No servers yet.</p>\n");
            }
            for (s, on) in &official {
                let region = s.region.as_deref().map(|r| format!("<span class=\"region\">{}</span>", escape(r))).unwrap_or_default();
                let (class, status, about) = match on {
                    Some(l) => {
                        let mut about = String::new();
                        if !l.live.description.is_empty() {
                            about.push_str(&format!("<div class=\"about\">{}</div>", escape(&l.live.description)));
                        }
                        if !l.live.tags.is_empty() {
                            let tags: String = l.live.tags.iter().take(8).map(|t| format!("<span>{}</span>", escape(t))).collect();
                            about.push_str(&format!("<div class=\"tags\">{tags}</div>"));
                        }
                        if !l.live.players.is_empty() {
                            const SHOWN: usize = 12;
                            let mut who: Vec<String> = l.live.players.iter().take(SHOWN).map(|p| escape(p)).collect();
                            if l.live.players.len() > SHOWN {
                                who.push(format!("and {} more", l.live.players.len() - SHOWN));
                            }
                            about.push_str(&format!("<div class=\"who\">Playing: {}</div>", who.join(", ")));
                        }
                        let waiting = match queued(&l.key) {
                            0 => String::new(),
                            n => format!(" · {n} in queue"),
                        };
                        ("server on", format!("Online · {}/{}{waiting}", l.live.players.len(), l.live.max_players), about)
                    }
                    None => ("server off", "Offline".to_owned(), String::new()),
                };
                // Filled in by the script once timed; hidden if it can't be.
                let ping = ping_origin(&s.join).map(|o| format!("<div><span class=\"ping\" data-ping=\"{}/ping\" hidden></span></div>", escape(&o))).unwrap_or_default();
                html.push_str(&format!(
                    "<div class=\"{class}\"><div><div class=\"name\">{}{region}</div>{about}</div><div class=\"status\">{status}<small>{}</small>{ping}</div></div>\n",
                    escape(&s.name),
                    escape(&s.join)
                ));
            }
        }
        None => html.push_str("<p>Nothing released yet.</p>\n"),
    }

    if let Some(open) = accounts {
        html.push_str("<h2 id=\"account\">Your GameRoo account</h2>\n");
        html.push_str(&account_section(open, email));
    }
    html.push_str("<footer>GameRoo hub. Built on <a href=\"https://github.com/traidy2222/sixm\" rel=\"noopener\">SixM</a> by traidy2222 and its contributors.</footer>\n</main><script src=\"/page.js\"></script></body></html>\n");
    html
}

/// A labelled input. `peek`: a Show/Hide switch for a password.
fn field(id: &str, label: &str, kind: &str, auto: &str, extra: &str, hint: &str, peek: bool) -> String {
    let peek = if peek { format!("<button type=\"button\" class=\"peek\" data-for=\"{id}\">Show</button>") } else { String::new() };
    let hint = if hint.is_empty() { String::new() } else { format!("<p class=\"hint\">{hint}</p>") };
    format!(
        "<div class=\"field\"><div class=\"lrow\"><label for=\"{id}\">{label}</label>{peek}</div>\
<input id=\"{id}\" type=\"{kind}\" autocomplete=\"{auto}\" {extra} required>{hint}</div>"
    )
}

/// The account section: why have one, beside Sign in | Create account, or the
/// account once signed in. Filled in by `/page.js`; without script it says so.
/// `email`: the hub sends reset links, so a forgotten password is asked for here.
fn account_section(open: bool, email: bool) -> String {
    let seg = if open {
        "<div class=\"seg\" role=\"tablist\"><button type=\"button\" id=\"tab-signin\" class=\"on\">Sign in</button><button type=\"button\" id=\"tab-create\">Create account</button></div>"
    } else {
        "<h3>Sign in</h3>"
    };
    let signin = format!(
        "<form id=\"signin\">{}{}<div class=\"err\" id=\"s-err\" hidden></div><button class=\"go\" type=\"submit\">Sign in</button>{}</form>{}",
        field("s-login", "Email or display name", "text", "username", "", "", false),
        field("s-pass", "Password", "password", "current-password", "", "", true),
        if email { "<button class=\"textlink\" type=\"button\" id=\"s-forgot\">Forgot your password?</button>" } else { "" },
        if email {
            format!(
                "<form id=\"forgot\" hidden>{}<div class=\"err\" id=\"f-err\" hidden></div><div class=\"ok\" id=\"f-done\" hidden></div>\
<div class=\"row\"><button class=\"ghost\" type=\"button\" id=\"f-cancel\">Back</button><button class=\"go\" type=\"submit\">Send reset link</button></div></form>",
                field("f-email", "Your account's email", "email", "email", "", "We'll email you a link to choose a new password. It works for one hour.", false),
            )
        } else {
            String::new()
        },
    );
    let create = if open {
        format!(
            "<form id=\"create\" hidden>{}{}{}{}<div class=\"err\" id=\"c-err\" hidden></div><button class=\"go\" type=\"submit\">Create account</button></form>",
            field("c-name", "Display name", "text", "nickname", "minlength=\"3\" maxlength=\"20\"", "What other players see. 3 to 20 letters, digits, spaces, _ - .", false),
            field("c-email", "Email", "email", "email", "", "Only for signing in. Never shown to other players.", false),
            field("c-pass", "Password", "password", "new-password", "minlength=\"10\"", "At least 10 characters.", true),
            field("c-confirm", "Confirm password", "password", "new-password", "", "", false),
        )
    } else {
        String::new()
    };
    let foot = match (open, email) {
        (true, false) => "Forgot your password? A GameRoo admin can reset it for you.",
        (false, false) => "New accounts can't be made right now. Forgot your password? A GameRoo admin can reset it for you.",
        (false, true) => "New accounts can't be made right now.",
        (true, true) => "",
    };
    let foot = if foot.is_empty() { String::new() } else { format!("<p class=\"hint foot\">{foot}</p>") };
    let pw = format!(
        "<form id=\"pw\" hidden>{}{}{}<p class=\"hint\">Your other devices will be signed out.</p><div class=\"err\" id=\"p-err\" hidden></div>\
<div class=\"row\"><button class=\"ghost\" type=\"button\" id=\"p-cancel\">Cancel</button><button class=\"go\" type=\"submit\">Save password</button></div></form>",
        field("p-cur", "Current password", "password", "current-password", "", "", true),
        field("p-new", "New password", "password", "new-password", "minlength=\"10\"", "At least 10 characters.", false),
        field("p-confirm", "Confirm new password", "password", "new-password", "", "", false),
    );
    format!(
        "<div class=\"acct\">\
<div class=\"pitch\"><p class=\"lead\">One account for every GameRoo server.</p><ul class=\"perks\">\
<li><b>Your name in game</b><span>Servers show your display name instead of an anonymous key.</span></li>\
<li><b>Progress that follows you</b><span>Your level, credits and items are kept on the hub, so they're there on any PC.</span></li>\
<li><b>Optional</b><span>You can play without one. Sign in here or in the launcher.</span></li></ul></div>\
<div class=\"card\"><noscript><p>Turn on JavaScript to sign in here, or use the launcher.</p></noscript>\
<div id=\"out\" hidden>{seg}{signin}{create}{foot}</div>\
<div id=\"in\" hidden>\
<div class=\"me\"><div class=\"avatar\" id=\"m-initial\"></div><div><b id=\"m-name\"></b><span id=\"m-email\"></span></div></div>\
<div class=\"ok\" id=\"m-done\" hidden></div>\
<div class=\"minis\"><div><span>Member since</span><b id=\"m-since\"></b></div><div><span>Linked PCs</span><b id=\"m-keys\"></b></div></div>\
<p class=\"hint\" style=\"margin-bottom:16px\">Sign in with the launcher on a PC to link it, so servers can show your name.</p>\
<div class=\"sup\" id=\"sup\" hidden><b>Support GameRoo</b><p class=\"hint\" id=\"sup-what\"></p><p class=\"hint\" id=\"sup-have\" hidden></p>\
<div class=\"buy\"><button class=\"ghost\" type=\"button\" id=\"sup-less\" aria-label=\"One fewer\">&minus;</button><span id=\"sup-n\"></span><button class=\"ghost\" type=\"button\" id=\"sup-more\" aria-label=\"One more\">+</button><button class=\"go\" type=\"button\" id=\"sup-go\"></button></div>\
<div class=\"err\" id=\"sup-err\" hidden></div><p class=\"hint\">You pay on Stripe's page. This site never sees your card.</p></div>\
<div class=\"row\" id=\"m-acts\"><button class=\"ghost\" type=\"button\" id=\"m-pw\">Change password</button><button class=\"ghost danger\" type=\"button\" id=\"m-out\">Sign out</button></div>\
{pw}</div></div></div>\n"
    )
}

/// The page's headers: no inline script, not framed. `ping`: the origins the
/// script may time requests to.
pub fn secured(mut r: Response, ping: &[String]) -> Response {
    let connect: String = ping.iter().map(|o| format!(" {o}")).collect();
    let policy = format!(
        "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; connect-src 'self'{connect}; img-src 'self'; font-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
    );
    let h = r.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&policy) {
        h.insert(header::CONTENT_SECURITY_POLICY, v);
    }
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    r
}

/// `GET /page.js`: the page's script.
pub async fn script() -> Response {
    let mut r = secured(PAGE_JS.into_response(), &[]);
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/javascript; charset=utf-8"));
    r
}

/// `GET /reset`: where a reset link leads. Its token is after the `#`: the
/// script reads it, so no server is ever sent it in an address.
pub fn reset(name: &str) -> String {
    let name = escape(name);
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta name=\"robots\" content=\"noindex\"><title>New password · {name}</title>\
<style>body{{margin:0;background:#0b0b0c;color:#e8e8e8;font-family:Bahnschrift,'DIN Alternate','Arial Narrow',sans-serif}}main{{max-width:420px;margin:14vh auto 0;padding:0 24px}}h1{{font-size:34px;margin:0 0 20px}}\
p{{color:#a8a8a8;font-size:16px;line-height:1.5}}a{{color:#f5c518}}form{{display:flex;flex-direction:column;gap:8px}}label{{font-size:14px;color:#a8a8a8;margin-top:8px}}\
input{{height:46px;padding:0 12px;background:#151517;border:1px solid #333;color:#fff;font:inherit;font-size:16px}}input:focus{{outline:none;border-color:#f5c518}}\
.hint{{font-size:13px;color:#8a8a8a;margin:0}}.err{{background:#2a1416;border-left:3px solid #ff6b6b;padding:10px 12px;color:#f0d0d0;font-size:14px;margin:8px 0 0}}\
button{{height:50px;margin-top:14px;background:#f5c518;color:#0b0b0c;border:0;font:inherit;font-weight:700;font-size:17px;text-transform:uppercase;letter-spacing:1.5px;cursor:pointer}}button:disabled{{opacity:.6}}</style>\
</head><body><main><h1>Choose a new password</h1><noscript><p>Turn on JavaScript to choose a new password.</p></noscript>\
<form id=\"f\" hidden><label for=\"n\">New password</label><input id=\"n\" type=\"password\" autocomplete=\"new-password\" minlength=\"10\" required><p class=\"hint\">At least 10 characters.</p>\
<label for=\"c\">Confirm new password</label><input id=\"c\" type=\"password\" autocomplete=\"new-password\" required><p class=\"err\" id=\"e\" role=\"alert\" hidden></p><button type=\"submit\">Save password</button></form>\
<p id=\"done\" hidden>Your password is changed, and every device was signed out. <a href=\"/#account\">Sign in</a> with the new one, here or in the launcher.</p>\
<p id=\"bad\" hidden>This link isn't complete. Open the link in the email again, or <a href=\"/#account\">ask for a new one</a>.</p>\
</main><script src=\"/reset.js\"></script></body></html>"
    )
}

/// `GET /reset.js`: the reset page's script.
pub async fn reset_script() -> Response {
    let mut r = secured(RESET_JS.into_response(), &[]);
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/javascript; charset=utf-8"));
    r
}

const RESET_JS: &str = r#""use strict";
const $ = (id) => document.getElementById(id);
const token = location.hash.slice(1);
// Once read, the token leaves the address bar and the history.
history.replaceState(null, "", location.pathname);
$(token ? "f" : "bad").hidden = false;
if (token) $("n").focus();
$("f").addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const e = $("e");
  const show = (text) => { e.textContent = text; e.hidden = false; };
  e.hidden = true;
  if ($("n").value !== $("c").value) return show("The passwords don't match.");
  const b = $("f").querySelector("button");
  b.disabled = true;
  try {
    const r = await fetch("/v1/auth/reset", {
      method: "POST", cache: "no-store",
      headers: { "Content-Type": "application/json", "Accept": "application/json" },
      body: JSON.stringify({ token, new: $("n").value }),
    });
    let data = {};
    try { data = await r.json(); } catch (_) {}
    if (!r.ok) return show(data.error || ("HTTP " + r.status));
    $("f").hidden = true;
    $("done").hidden = false;
  } catch (_) {
    show("The hub can't be reached: try again in a moment.");
  } finally { b.disabled = false; }
});
"#;

const PAGE_JS: &str = r#""use strict";
const $ = (id) => document.getElementById(id);

// Ping: the quickest of a few small requests to each server's machine. The
// first one also opens the connection, so it isn't counted.
async function timeOnce(url) {
  const start = performance.now();
  await fetch(url + "?t=" + Math.random(), { mode: "no-cors", cache: "no-store", credentials: "omit", referrerPolicy: "no-referrer" });
  return performance.now() - start;
}
async function ping(el) {
  try {
    await timeOnce(el.dataset.ping);
    let best = Infinity;
    for (let i = 0; i < 4; i++) best = Math.min(best, await timeOnce(el.dataset.ping));
    const ms = Math.max(1, Math.round(best));
    el.textContent = "Ping " + ms + " ms";
    el.className = "ping " + (ms < 80 ? "good" : ms < 160 ? "ok" : "slow");
    el.title = "Your ping to this server, from this browser";
    el.hidden = false;
  } catch (_) { el.hidden = true; }
}
document.querySelectorAll("[data-ping]").forEach(ping);

// The account section.
const KEY = "gameroo-token";
function token() { return sessionStorage.getItem(KEY) || ""; }

async function api(method, path, body) {
  const headers = { "Accept": "application/json" };
  if (token()) headers["Authorization"] = "Bearer " + token();
  if (body !== undefined) headers["Content-Type"] = "application/json";
  const r = await fetch(path, { method, headers, body: body === undefined ? undefined : JSON.stringify(body), cache: "no-store" });
  let data = {};
  try { data = await r.json(); } catch (_) {}
  if (!r.ok) { const e = new Error(data.error || ("HTTP " + r.status)); e.status = r.status; throw e; }
  return data;
}

function say(id, text) { const e = $(id); if (e) { e.textContent = text || ""; e.hidden = !text; } }

function when(t) {
  if (!t) return "-";
  return new Date(t * 1000).toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });
}

function chip(me) {
  const c = $("chip");
  if (!c) return;
  c.replaceChildren();
  if (me) {
    const i = document.createElement("i");
    i.textContent = (me.display_name || "?").charAt(0).toUpperCase();
    c.append(i, me.display_name);
    c.className = "chip in";
  } else {
    c.textContent = "Sign in";
    c.className = "chip";
  }
}

function mode(create) {
  $("signin").hidden = create;
  if ($("create")) $("create").hidden = !create;
  if ($("tab-signin")) $("tab-signin").className = create ? "" : "on";
  if ($("tab-create")) $("tab-create").className = create ? "on" : "";
  if ($("forgot")) $("forgot").hidden = true;
  say("s-err"); say("c-err");
  (create ? $("c-name") : $("s-login")).focus();
}

// A forgotten password: the hub emails a link, when it sends email.
function forgot(open) {
  $("forgot").hidden = !open;
  $("signin").hidden = open;
  if ($("create")) $("create").hidden = true;
  if ($("tab-signin")) $("tab-signin").className = "on";
  if ($("tab-create")) $("tab-create").className = "";
  say("f-err"); say("f-done");
  if (open) {
    const typed = $("s-login").value.trim();
    $("f-email").value = typed.includes("@") ? typed : "";
    $("f-email").focus();
  } else $("s-login").focus();
}

function passwordForm(open) {
  $("pw").hidden = !open;
  $("m-acts").hidden = open;
  say("p-err");
  for (const id of ["p-cur", "p-new", "p-confirm"]) $(id).value = "";
  if (open) { say("m-done"); $("p-cur").focus(); }
}

function showMe(me) {
  $("out").hidden = true;
  $("in").hidden = false;
  $("m-initial").textContent = (me.display_name || "?").charAt(0).toUpperCase();
  $("m-name").textContent = me.display_name;
  $("m-email").textContent = me.email;
  $("m-since").textContent = when(me.created);
  const n = (me.linked_keys || []).length;
  $("m-keys").textContent = n === 0 ? "None yet" : String(n);
  passwordForm(false);
  showSupport(me);
  chip(me);
}

// Supporting: shown when the hub takes payments. Paying happens on Stripe's page.
let offer = null;
let quantity = 1;
function price(n) {
  const cents = offer.price_cents * n;
  const amount = cents % 100 === 0 ? String(cents / 100) : (cents / 100).toFixed(2);
  const currency = String(offer.currency || "").toUpperCase();
  return (["USD", "AUD", "CAD", "NZD"].includes(currency) ? "$" : "") + amount + " " + currency;
}
function showQuantity() {
  const most = offer.max_quantity || 1;
  quantity = Math.min(Math.max(quantity, 1), most);
  $("sup-n").textContent = "\u00d7 " + quantity;
  $("sup-less").disabled = quantity <= 1;
  $("sup-more").disabled = quantity >= most;
  $("sup-go").textContent = "Support \u00b7 " + price(quantity);
}
function showSupport(me) {
  offer = me.supporter || null;
  $("sup").hidden = !offer;
  if (!offer) return;
  const tiers = offer.tiers === 1 ? "+1 queue tier" : "+" + offer.tiers + " queue tiers";
  $("sup-what").textContent = "Supporting GameRoo is how we expand: more and bigger servers, more gamemodes and new features. Each " + price(1) + " gives your account " + tiers + ", kept for good" + (offer.credits > 0 ? ", and " + Number(offer.credits).toLocaleString("en") + " credits in game" : "") + ". Higher tiers get into a full server first. Buy as many as you like.";
  const have = me.supporter_tiers || 0;
  say("sup-have", "You are tier " + (me.tier || 0) + (have ? ", with " + have + " supporter tier" + (have === 1 ? "" : "s") + ". Thank you!" : "."));
  say("sup-err");
  showQuantity();
}

function showOut() {
  $("in").hidden = true;
  $("out").hidden = false;
  chip(null);
}

async function load() {
  try { showMe(await api("GET", "/v1/me")); }
  catch (e) { sessionStorage.removeItem(KEY); showOut(); }
}

function signedIn(r) {
  sessionStorage.setItem(KEY, r.token);
  for (const id of ["s-pass", "c-pass", "c-confirm"]) if ($(id)) $(id).value = "";
  showMe(r.user);
}

async function busy(form, err, work) {
  const b = form.querySelector("button[type=submit]");
  say(err);
  b.disabled = true;
  try { await work(); } catch (e) { say(err, e.message); } finally { b.disabled = false; }
}

if ($("account")) {
  document.querySelectorAll(".peek").forEach((b) => b.addEventListener("click", () => {
    const i = $(b.dataset.for);
    const show = i.type === "password";
    i.type = show ? "text" : "password";
    b.textContent = show ? "Hide" : "Show";
  }));
  if ($("tab-signin")) $("tab-signin").addEventListener("click", () => mode(false));
  if ($("tab-create")) $("tab-create").addEventListener("click", () => mode(true));

  $("signin").addEventListener("submit", (ev) => {
    ev.preventDefault();
    busy($("signin"), "s-err", async () => {
      signedIn(await api("POST", "/v1/auth/login", { login: $("s-login").value.trim(), password: $("s-pass").value, label: "Hub website" }));
    });
  });

  if ($("forgot")) {
    $("s-forgot").addEventListener("click", () => forgot(true));
    $("f-cancel").addEventListener("click", () => forgot(false));
    $("forgot").addEventListener("submit", (ev) => {
      ev.preventDefault();
      say("f-done");
      busy($("forgot"), "f-err", async () => {
        await api("POST", "/v1/auth/forgot", { email: $("f-email").value.trim() });
        say("f-done", "If there's an account with that email, a reset link is on its way. Check your spam folder too.");
      });
    });
  }

  if ($("create")) $("create").addEventListener("submit", (ev) => {
    ev.preventDefault();
    busy($("create"), "c-err", async () => {
      if ($("c-pass").value !== $("c-confirm").value) throw new Error("The passwords don't match.");
      signedIn(await api("POST", "/v1/auth/register", {
        display_name: $("c-name").value.trim(), email: $("c-email").value.trim(), password: $("c-pass").value, label: "Hub website",
      }));
    });
  });

  $("m-pw").addEventListener("click", () => passwordForm(true));
  $("p-cancel").addEventListener("click", () => passwordForm(false));
  $("pw").addEventListener("submit", (ev) => {
    ev.preventDefault();
    busy($("pw"), "p-err", async () => {
      if ($("p-new").value !== $("p-confirm").value) throw new Error("The passwords don't match.");
      const r = await api("POST", "/v1/me/password", { current: $("p-cur").value, new: $("p-new").value });
      passwordForm(false);
      const n = r.sessions_ended || 0;
      say("m-done", "Password changed." + (n ? " " + n + " other session(s) signed out." : ""));
    });
  });

  $("sup-less").addEventListener("click", () => { quantity -= 1; showQuantity(); });
  $("sup-more").addEventListener("click", () => { quantity += 1; showQuantity(); });
  $("sup-go").addEventListener("click", async () => {
    say("sup-err");
    $("sup-go").disabled = true;
    try {
      const r = await api("POST", "/v1/me/supporter/checkout", { quantity });
      if (typeof r.url !== "string" || !r.url.startsWith("https://")) throw new Error("The payment page can't be opened right now.");
      location.assign(r.url);
    } catch (e) { say("sup-err", e.message); $("sup-go").disabled = false; }
  });

  $("m-out").addEventListener("click", async () => {
    try { await api("POST", "/v1/auth/logout"); } catch (_) {}
    sessionStorage.removeItem(KEY);
    say("m-done");
    showOut();
  });

  if (token()) load(); else showOut();
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_escaped() {
        let mut m = Channel::new("stable", 1, 1);
        m.servers.push(gameroo_channel::Server { key: "a".repeat(64), name: "<script>&\"x'".into(), region: Some("<EU>".into()), join: "a.example.com:1".into(), fingerprint: "b".repeat(64) });
        m.notes = "<i>new</i>".into();
        let html = front("Roo <b>", Some(&m), &[], &|_| 0, Some(true), false, None);
        assert!(!html.contains("<script>&") && !html.contains("Roo <b>") && !html.contains("<EU>") && !html.contains("<i>new"));
        assert!(html.contains("Roo &lt;b&gt;") && html.contains("&lt;script&gt;&amp;&quot;x&#39;") && html.contains("Offline") && html.contains("0/1"));
        assert!(html.contains("data-ping=\"https://a.example.com/ping\""));
    }

    #[test]
    fn the_download_says_what_it_is() {
        let mut m = Channel::new("stable", 1, 1);
        m.package = Some(gameroo_channel::Package { file: gameroo_channel::FileRef { name: "Roo.zip".into(), sha256: "c".repeat(64), size: 1 } });
        // The file's hash, the unsigned-app note, and the source when it is an https address.
        let html = front("Roo", Some(&m), &[], &|_| 0, None, false, Some("https://example.com/roo?a=1&b=2"));
        assert!(html.contains(&format!("SHA-256 of Roo.zip: <code>{}</code>", "c".repeat(64))) && !html.contains("Run anyway"));
        assert!(html.contains("href=\"https://example.com/roo?a=1&amp;b=2\""));
        // The outside scan is looked up by the file's hash, so it follows each new download.
        assert!(html.contains(&format!("href=\"https://www.virustotal.com/gui/file/{}\"", "c".repeat(64))));
        m.package.as_mut().unwrap().file.sha256 = "\"><script>".into();
        assert!(!front("Roo", Some(&m), &[], &|_| 0, None, false, None).contains("virustotal"));
        m.package.as_mut().unwrap().file.sha256 = "c".repeat(64);
        // A zip is unpacked; the launcher alone is just run.
        assert!(html.contains("unzip it anywhere") && html.contains("not digitally signed"));
        m.package.as_mut().unwrap().file.name = "Roo.exe".into();
        let alone = front("Roo", Some(&m), &[], &|_| 0, None, false, None);
        assert!(alone.contains("installs itself") && alone.contains("Download GameRoo Launcher") && !alone.contains("unzip") && alone.contains("SHA-256 of Roo.exe"));
        m.package.as_mut().unwrap().file.name = "Roo.zip".into();
        for none in [None, Some("javascript:alert(1)"), Some("http://example.com")] {
            assert!(!front("Roo", Some(&m), &[], &|_| 0, None, false, none).contains("Open source"));
        }
        // No download: nothing to say about it.
        assert!(!front("Roo", Some(&Channel::new("stable", 1, 1)), &[], &|_| 0, None, false, None).contains("SHA-256"));
    }

    #[test]
    fn the_account_section_follows_the_config() {
        let m = Channel::new("stable", 1, 1);
        let off = front("Roo", Some(&m), &[], &|_| 0, None, false, None);
        assert!(!off.contains("id=\"signin\"") && !off.contains("id=\"chip\""));
        let closed = front("Roo", Some(&m), &[], &|_| 0, Some(false), false, None);
        assert!(closed.contains("id=\"signin\"") && !closed.contains("id=\"create\"") && !closed.contains("tab-create"));
        let open = front("Roo", Some(&m), &[], &|_| 0, Some(true), false, None);
        assert!(open.contains("id=\"create\" hidden") && open.contains("/page.js") && open.contains("id=\"chip\""));
        // A forgotten password is asked for here only when the hub sends email.
        assert!(!open.contains("id=\"forgot\"") && open.contains("A GameRoo admin can reset it"));
        let mailed = front("Roo", Some(&m), &[], &|_| 0, Some(true), true, None);
        assert!(mailed.contains("id=\"forgot\" hidden") && mailed.contains("id=\"s-forgot\"") && !mailed.contains("admin can reset") && !mailed.contains("class=\"hint foot\""));
        assert!(PAGE_JS.contains("/v1/auth/forgot") && RESET_JS.contains("/v1/auth/reset") && reset("Roo").contains("/reset.js"));
        // Supporting is there for the script to show, when the hub takes payments.
        assert!(open.contains("id=\"sup\" hidden") && PAGE_JS.contains("/v1/me/supporter/checkout"));
    }

    #[test]
    fn pings_only_go_to_named_hosts() {
        assert_eq!(ping_origin("us1.gameroo.org:30120").as_deref(), Some("https://us1.gameroo.org"));
        assert_eq!(ping_origin("Play.Example.COM:1").as_deref(), Some("https://play.example.com"));
        for bad in ["1.2.3.4:30120", "[::1]:30120", "localhost:1", "a\"b.com:1", "x y.com:1", "-a.com:1", ".a.com:1"] {
            assert_eq!(ping_origin(bad), None, "{bad}");
        }
        let mut m = Channel::new("stable", 1, 1);
        for join in ["b.example.com:1", "a.example.com:2", "b.example.com:3", "9.9.9.9:1"] {
            m.servers.push(gameroo_channel::Server { join: join.into(), ..Default::default() });
        }
        assert_eq!(ping_origins(&m), ["https://a.example.com", "https://b.example.com"]);
    }

    #[test]
    fn the_policy_names_the_ping_origins() {
        let r = secured("x".into_response(), &["https://a.example.com".into()]);
        let csp = r.headers().get(header::CONTENT_SECURITY_POLICY).unwrap().to_str().unwrap();
        assert!(csp.contains("connect-src 'self' https://a.example.com;") && csp.contains("script-src 'self';"));
    }

    #[test]
    fn dates_are_utc_days() {
        assert_eq!(date(0), "1 Jan 1970");
        assert_eq!(date(1_765_700_000), "14 Dec 2025");
        assert_eq!(date(951_782_400), "29 Feb 2000");
    }
}
