//! The front page: the name, the download, what's new, the official servers
//! with their live status, and (when accounts are on) signing in or creating
//! an account. Plain HTML, the GameRoo look; everything shown is escaped. The
//! account panel's script is `/account.js`, so the page's policy allows no
//! inline script.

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

const STYLE: &str = "
*{box-sizing:border-box;border-radius:0}
body{margin:0;background:#0b0b0c;color:#e8e8e8;font-family:Bahnschrift,'DIN Alternate','Arial Narrow',sans-serif;font-stretch:condensed}
main{max-width:920px;margin:0 auto;padding:48px 20px}
h1{margin:0 0 4px;font-size:56px;letter-spacing:1px;text-transform:uppercase;color:#f5c518}
h2{margin:40px 0 12px;font-size:20px;text-transform:uppercase;letter-spacing:2px;color:#f5c518;border-bottom:2px solid #f5c518;padding-bottom:6px}
p{color:#a8a8a8}
.lead{font-size:18px;margin:0 0 8px}
a.button{display:inline-block;margin-top:8px;padding:14px 28px;background:#f5c518;color:#0b0b0c;font-weight:700;font-size:20px;text-decoration:none;text-transform:uppercase;letter-spacing:1px}
a.button:hover{background:#ffd84d}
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
.panel{background:#151517;padding:20px;max-width:440px}
.tabs{display:flex;gap:20px;border-bottom:1px solid #333;margin-bottom:16px}
.tabs button{background:none;border:0;padding:8px 0;color:#a8a8a8;font:inherit;font-size:16px;text-transform:uppercase;letter-spacing:1px;cursor:pointer;border-bottom:3px solid transparent}
.tabs button.on{color:#e8e8e8;border-bottom-color:#f5c518}
form{display:grid;gap:10px}
label{font-size:13px;text-transform:uppercase;letter-spacing:1px;color:#a8a8a8}
input{width:100%;padding:10px 12px;margin-top:4px;background:#0b0b0c;border:1px solid #333;color:#e8e8e8;font:inherit;font-size:16px}
input:focus{outline:none;border-color:#f5c518}
button.go{padding:12px 18px;background:#f5c518;color:#0b0b0c;border:0;font:inherit;font-weight:700;font-size:16px;text-transform:uppercase;letter-spacing:1px;cursor:pointer}
button.go:hover{background:#ffd84d}
button.ghost{padding:9px 16px;background:transparent;color:#e8e8e8;border:1px solid #444;font:inherit;font-size:14px;text-transform:uppercase;letter-spacing:1px;cursor:pointer}
button.ghost:hover{border-color:#f5c518}
button:disabled{opacity:.5;cursor:default}
.hint{font-size:13px;color:#6c6c6c;margin:0}
.bad{color:#ff6b6b;font-size:14px}
.good{color:#7bd88f;font-size:14px}
.me{display:flex;gap:14px;align-items:center;margin-bottom:14px}
.avatar{width:52px;height:52px;background:#f5c518;color:#0b0b0c;display:flex;align-items:center;justify-content:center;font-size:28px;font-weight:700}
.me b{display:block;font-size:24px}
.me span{color:#a8a8a8;font-size:14px}
dl{display:grid;grid-template-columns:auto 1fr;gap:6px 16px;margin:0 0 16px;font-size:15px}
dt{color:#a8a8a8;text-transform:uppercase;font-size:12px;letter-spacing:1px;padding-top:2px}
dd{margin:0}
.row{display:flex;gap:8px;flex-wrap:wrap;margin-top:8px}
footer{margin-top:48px;color:#555;font-size:13px}
footer a{color:#777}
";

/// The page for the `stable` manifest (if there is one) and the live listings.
/// `accounts`: `None` when accounts are off, else whether new ones may be made.
pub fn front(name: &str, stable: Option<&Channel>, live: &[LiveEntry], accounts: Option<bool>) -> String {
    let name = escape(name);
    let mut html = format!(
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>{name}</title><style>{STYLE}</style></head><body><main>\n<h1>{name}</h1>\n"
    );
    match stable {
        Some(m) => {
            if m.package.is_some() {
                html.push_str("<p class=\"lead\">Download the launcher, unzip it anywhere, and run it: it keeps the game up to date.</p>\n<a class=\"button\" href=\"/download\">Download</a>\n");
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
                        ("server on", format!("Online · {}/{}", l.live.players.len(), l.live.max_players), about)
                    }
                    None => ("server off", "Offline".to_owned(), String::new()),
                };
                html.push_str(&format!(
                    "<div class=\"{class}\"><div><div class=\"name\">{}{region}</div>{about}</div><div class=\"status\">{status}<small>{}</small></div></div>\n",
                    escape(&s.name),
                    escape(&s.join)
                ));
            }
        }
        None => html.push_str("<p>Nothing released yet.</p>\n"),
    }

    if let Some(open) = accounts {
        html.push_str("<h2>Your account</h2>\n");
        html.push_str(&account_panel(open));
    }
    html.push_str("<footer>GameRoo hub · Accounts are optional: you can play without one.</footer>\n</main>");
    if accounts.is_some() {
        html.push_str("<script src=\"/account.js\"></script>");
    }
    html.push_str("</body></html>\n");
    html
}

/// The account panel: Sign in | Create account, or the account once signed in.
/// Filled in by `/account.js`; without script it says so.
fn account_panel(open: bool) -> String {
    let create_tab = if open { "<button type=\"button\" id=\"tab-create\">Create account</button>" } else { "" };
    let create_form = if open {
        "<form id=\"create\" hidden>\
<div><label for=\"c-name\">Display name</label><input id=\"c-name\" autocomplete=\"nickname\" minlength=\"3\" maxlength=\"20\" required>\
<p class=\"hint\">3 to 20 letters, digits, spaces, _ - .</p></div>\
<div><label for=\"c-email\">Email</label><input id=\"c-email\" type=\"email\" autocomplete=\"email\" required>\
<p class=\"hint\">Only for your account: never shown to other players.</p></div>\
<div><label for=\"c-pass\">Password</label><input id=\"c-pass\" type=\"password\" autocomplete=\"new-password\" minlength=\"10\" required></div>\
<div><label for=\"c-confirm\">Confirm password</label><input id=\"c-confirm\" type=\"password\" autocomplete=\"new-password\" required></div>\
<button class=\"go\" type=\"submit\">Create account</button><div class=\"bad\" id=\"c-err\"></div></form>"
    } else {
        ""
    };
    let closed = if open { "" } else { "<p class=\"hint\">New accounts can't be made right now.</p>" };
    format!(
        "<div class=\"panel\" id=\"account\">\
<noscript><p>Turn on JavaScript to sign in here, or use the launcher.</p></noscript>\
<div id=\"out\" hidden><div class=\"tabs\"><button type=\"button\" id=\"tab-signin\" class=\"on\">Sign in</button>{create_tab}</div>\
<form id=\"signin\">\
<div><label for=\"s-login\">Email or display name</label><input id=\"s-login\" autocomplete=\"username\" required></div>\
<div><label for=\"s-pass\">Password</label><input id=\"s-pass\" type=\"password\" autocomplete=\"current-password\" required></div>\
<button class=\"go\" type=\"submit\">Sign in</button><div class=\"bad\" id=\"s-err\"></div>\
<p class=\"hint\">Forgot your password? A GameRoo admin can reset it for you.</p>{closed}</form>\
{create_form}</div>\
<div id=\"in\" hidden>\
<div class=\"me\"><div class=\"avatar\" id=\"m-initial\"></div><div><b id=\"m-name\"></b><span id=\"m-email\"></span></div></div>\
<div class=\"good\" id=\"m-done\"></div>\
<dl><dt>Member since</dt><dd id=\"m-since\"></dd><dt>Linked PCs</dt><dd id=\"m-keys\"></dd></dl>\
<p class=\"hint\">Your PC links itself when you sign in with the launcher, so servers can show your name.</p>\
<div class=\"row\"><button class=\"ghost\" type=\"button\" id=\"m-pw\">Change password</button><button class=\"ghost\" type=\"button\" id=\"m-out\">Sign out</button></div>\
<form id=\"pw\" hidden style=\"margin-top:16px\">\
<div><label for=\"p-cur\">Current password</label><input id=\"p-cur\" type=\"password\" autocomplete=\"current-password\" required></div>\
<div><label for=\"p-new\">New password</label><input id=\"p-new\" type=\"password\" autocomplete=\"new-password\" minlength=\"10\" required></div>\
<div><label for=\"p-confirm\">Confirm new password</label><input id=\"p-confirm\" type=\"password\" autocomplete=\"new-password\" required></div>\
<p class=\"hint\">Your other devices are signed out.</p>\
<div class=\"row\"><button class=\"go\" type=\"submit\">Save password</button><button class=\"ghost\" type=\"button\" id=\"p-cancel\">Cancel</button></div>\
<div class=\"bad\" id=\"p-err\"></div></form>\
</div></div>\n"
    )
}

/// The front page's headers: no inline script, not framed.
pub fn secured(mut r: Response) -> Response {
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; connect-src 'self'; img-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    r
}

/// `GET /account.js`: the account panel's script.
pub async fn account_script() -> Response {
    let mut r = secured(ACCOUNT_JS.into_response());
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/javascript; charset=utf-8"));
    r
}

const ACCOUNT_JS: &str = r#""use strict";
const $ = (id) => document.getElementById(id);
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

function when(t) {
  if (!t) return "-";
  return new Date(t * 1000).toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });
}

function mode(create) {
  $("signin").hidden = create;
  if ($("create")) $("create").hidden = !create;
  $("tab-signin").className = create ? "" : "on";
  if ($("tab-create")) $("tab-create").className = create ? "on" : "";
  $("s-err").textContent = "";
  if ($("c-err")) $("c-err").textContent = "";
  (create ? $("c-name") : $("s-login")).focus();
}

function passwordForm(open) {
  $("pw").hidden = !open;
  $("m-pw").hidden = open;
  $("p-err").textContent = "";
  for (const id of ["p-cur", "p-new", "p-confirm"]) $(id).value = "";
  if (open) { $("m-done").textContent = ""; $("p-cur").focus(); }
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
}

function showOut() {
  $("in").hidden = true;
  $("out").hidden = false;
}

async function load() {
  try { showMe(await api("GET", "/v1/me")); }
  catch (e) { sessionStorage.removeItem(KEY); showOut(); }
}

async function signedIn(r) {
  sessionStorage.setItem(KEY, r.token);
  for (const id of ["s-pass", "c-pass", "c-confirm"]) if ($(id)) $(id).value = "";
  showMe(r.user);
}

async function busy(form, err, work) {
  const b = form.querySelector("button[type=submit]");
  $(err).textContent = "";
  b.disabled = true;
  try { await work(); } catch (e) { $(err).textContent = e.message; } finally { b.disabled = false; }
}

$("tab-signin").addEventListener("click", () => mode(false));
if ($("tab-create")) $("tab-create").addEventListener("click", () => mode(true));

$("signin").addEventListener("submit", (ev) => {
  ev.preventDefault();
  busy($("signin"), "s-err", async () => {
    await signedIn(await api("POST", "/v1/auth/login", { login: $("s-login").value.trim(), password: $("s-pass").value, label: "Hub website" }));
  });
});

if ($("create")) $("create").addEventListener("submit", (ev) => {
  ev.preventDefault();
  busy($("create"), "c-err", async () => {
    if ($("c-pass").value !== $("c-confirm").value) throw new Error("The passwords don't match.");
    await signedIn(await api("POST", "/v1/auth/register", {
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
    $("m-done").textContent = "Password changed." + (n ? " " + n + " other session(s) signed out." : "");
  });
});

$("m-out").addEventListener("click", async () => {
  try { await api("POST", "/v1/auth/logout"); } catch (_) {}
  sessionStorage.removeItem(KEY);
  $("m-done").textContent = "";
  showOut();
});

if (token()) load(); else showOut();
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_escaped() {
        let mut m = Channel::new("stable", 1, 1);
        m.servers.push(gameroo_channel::Server { key: "a".repeat(64), name: "<script>&\"x'".into(), region: Some("<EU>".into()), join: "a.example.com:1".into(), fingerprint: "b".repeat(64) });
        m.notes = "<i>new</i>".into();
        let html = front("Roo <b>", Some(&m), &[], Some(true));
        assert!(!html.contains("<script>&") && !html.contains("Roo <b>") && !html.contains("<EU>") && !html.contains("<i>"));
        assert!(html.contains("Roo &lt;b&gt;") && html.contains("&lt;script&gt;&amp;&quot;x&#39;") && html.contains("Offline") && html.contains("0/1"));
    }

    #[test]
    fn the_account_panel_follows_the_config() {
        let m = Channel::new("stable", 1, 1);
        let off = front("Roo", Some(&m), &[], None);
        assert!(!off.contains("account.js") && !off.contains("id=\"signin\""));
        let closed = front("Roo", Some(&m), &[], Some(false));
        assert!(closed.contains("id=\"signin\"") && !closed.contains("id=\"create\""));
        let open = front("Roo", Some(&m), &[], Some(true));
        assert!(open.contains("id=\"create\"") && open.contains("/account.js"));
    }

    #[test]
    fn dates_are_utc_days() {
        assert_eq!(date(0), "1 Jan 1970");
        assert_eq!(date(1_765_700_000), "14 Dec 2025");
        assert_eq!(date(951_782_400), "29 Feb 2000");
    }
}
