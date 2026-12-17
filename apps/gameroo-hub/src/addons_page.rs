//! The addons marketplace's site: one page and its script (`crate::addons`
//! serves them). The script draws everything from `/v1/market/...`, and
//! puts what people wrote on the page as text, never as HTML.

use crate::page::escape;

const STYLE: &str = "\
*{box-sizing:border-box}body{margin:0;background:#0b0b0c;color:#e8e8e8;font-family:Bahnschrift,'DIN Alternate','Barlow','Arial Narrow',sans-serif;font-size:16px;line-height:1.45}\
a{color:#ffcb1f;text-decoration:none}a:hover{text-decoration:underline}\
header{border-bottom:1px solid #26262a;background:#101012;position:sticky;top:0;z-index:5}\
.bar{max-width:1180px;margin:0 auto;padding:0 20px;display:flex;align-items:center;gap:22px;height:60px}\
.brand{font-size:24px;font-weight:700;letter-spacing:1px;color:#fff;text-transform:uppercase}.brand b{color:#ffcb1f}\
nav{display:flex;gap:18px;flex:1;flex-wrap:wrap}nav a{color:#c8c8c8;text-transform:uppercase;letter-spacing:1px;font-size:14px;padding:6px 0}nav a.on{color:#ffcb1f;border-bottom:2px solid #ffcb1f}\
main{max-width:1180px;margin:0 auto;padding:28px 20px 80px}\
h1{font-size:34px;margin:0 0 6px;line-height:1.15}h2{font-size:22px;margin:34px 0 12px;text-transform:uppercase;letter-spacing:1px}h3{font-size:18px;margin:0 0 6px}\
p{margin:0 0 12px}.dim{color:#9a9aa0}.small{font-size:14px}.pre{white-space:pre-wrap;overflow-wrap:anywhere}\
.row{display:flex;gap:12px;flex-wrap:wrap;align-items:center}.grow{flex:1}.right{margin-left:auto}\
.grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(250px,1fr));gap:16px}\
.card{background:#151517;border:1px solid #26262a;display:flex;flex-direction:column;color:inherit}.card:hover{border-color:#ffcb1f;text-decoration:none}\
.card .pic{aspect-ratio:16/9;background:#1d1d21;display:flex;align-items:center;justify-content:center;color:#55555c;font-size:13px;text-transform:uppercase;letter-spacing:2px;overflow:hidden}\
.pic img,.shots img{width:100%;height:100%;object-fit:cover;display:block}.card .in{padding:12px 14px;display:flex;flex-direction:column;gap:4px;flex:1}\
.price{font-weight:700;color:#ffcb1f}.stars{color:#ffcb1f;letter-spacing:1px}\
.box{background:#151517;border:1px solid #26262a;padding:16px 18px;margin:0 0 14px}\
.tag{display:inline-block;font-size:12px;text-transform:uppercase;letter-spacing:1px;padding:2px 8px;border:1px solid #3a3a40;color:#c8c8c8}\
.tag.good{border-color:#3d7a4a;color:#8fd6a0}.tag.warn{border-color:#8a6d1c;color:#ffcb1f}.tag.bad{border-color:#8a3030;color:#ff8f8f}\
button,.btn{height:42px;padding:0 18px;background:#ffcb1f;color:#0b0b0c;border:0;font:inherit;font-weight:700;font-size:15px;text-transform:uppercase;letter-spacing:1px;cursor:pointer;display:inline-flex;align-items:center}\
button:hover,.btn:hover{background:#ffd84d;text-decoration:none}button:disabled{opacity:.55;cursor:default}\
button.ghost,.btn.ghost{background:transparent;color:#e8e8e8;border:1px solid #3a3a40}button.ghost:hover,.btn.ghost:hover{border-color:#ffcb1f;color:#ffcb1f;background:transparent}\
button.danger{background:transparent;color:#ff8f8f;border:1px solid #8a3030}\
form{display:flex;flex-direction:column;gap:6px;max-width:640px}label{font-size:14px;color:#b0b0b6;margin-top:8px}\
input,select,textarea{background:#101012;border:1px solid #3a3a40;color:#fff;font:inherit;padding:10px 12px;width:100%}textarea{min-height:120px;resize:vertical}\
input:focus,select:focus,textarea:focus,button:focus-visible,a:focus-visible{outline:2px solid #ffcb1f;outline-offset:1px}\
.hint{font-size:13px;color:#8a8a90;margin:0}.err{background:#2a1416;border-left:3px solid #ff6b6b;padding:10px 12px;color:#f0d0d0;font-size:14px;margin:6px 0}\
.ok{background:#14261a;border-left:3px solid #6bd68a;padding:10px 12px;color:#d0f0d8;font-size:14px;margin:6px 0 14px}\
.note{background:#231e0e;border-left:3px solid #ffcb1f;padding:10px 12px;color:#f0e6c0;font-size:14px;margin:6px 0 14px}\
table{width:100%;border-collapse:collapse;margin:0 0 14px}.scroll{overflow-x:auto}th,td{text-align:left;padding:9px 10px;border-bottom:1px solid #26262a;vertical-align:top}th{font-size:12px;text-transform:uppercase;letter-spacing:1px;color:#9a9aa0;font-weight:400}\
.cols{display:grid;grid-template-columns:minmax(0,1fr) 320px;gap:26px}@media(max-width:860px){.cols{grid-template-columns:1fr}.bar{height:auto;padding:10px 20px;flex-wrap:wrap}}\
.shots{display:grid;grid-template-columns:repeat(auto-fill,minmax(180px,1fr));gap:10px;margin:0 0 14px}.shots>*{aspect-ratio:16/9;background:#1d1d21;position:relative}\
.msg{border-left:2px solid #3a3a40;padding:4px 12px;margin:0 0 12px}.msg.me{border-color:#ffcb1f}\
.tabs{display:flex;gap:6px;flex-wrap:wrap;margin:14px 0 20px}.tabs a{padding:8px 14px;border:1px solid #3a3a40;color:#c8c8c8;text-transform:uppercase;font-size:13px;letter-spacing:1px}.tabs a.on{border-color:#ffcb1f;color:#ffcb1f}\
footer{max-width:1180px;margin:0 auto;padding:0 20px 40px;color:#77777d;font-size:13px}";

/// The page: a frame the script fills. `hub_url`: the hub's own site, if known.
pub fn html(name: &str, hub_url: &str) -> String {
    let name = escape(name);
    let home = if hub_url.is_empty() { String::new() } else { format!("<a href=\"{}\">{name} home</a>", escape(hub_url)) };
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>{name} Addons</title><style>{STYLE}</style></head><body>\
<header><div class=\"bar\"><a class=\"brand\" href=\"#/\">{name} <b>Addons</b></a><nav id=\"nav\"></nav><div class=\"row\" id=\"side\"></div></div></header>\
<main id=\"main\"><noscript><p>Turn on JavaScript to use {name} Addons.</p></noscript></main>\
<footer><p>Payments are taken in US dollars through Stripe. Other currencies shown are rough conversions. {home}</p></footer>\
<script src=\"/addons.js\"></script></body></html>"
    )
}

pub const JS: &str = r####""use strict";
const KEY = "gameroo-addons-token";
const SYM = { USD: "$", AUD: "A$", NZD: "NZ$", CAD: "C$", GBP: "£", EUR: "€" };
let CFG = { rates: {}, categories: [] }, ME = null, CUR = localStorage.getItem("gr-cur") || "USD";

function h(tag, attrs, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (k === "on") for (const [ev, f] of Object.entries(v)) e.addEventListener(ev, f);
    else if (k === "class") e.className = v;
    else if (k === "value") e.value = v;
    else if (v === true) e.setAttribute(k, "");
    else if (v !== false && v != null) e.setAttribute(k, v);
  }
  for (const c of kids.flat(9)) if (c != null && c !== false) e.append(c.nodeType ? c : String(c));
  return e;
}
const token = () => localStorage.getItem(KEY) || "";
async function api(method, path, body) {
  const headers = { "Accept": "application/json" };
  if (token()) headers["Authorization"] = "Bearer " + token();
  const file = body instanceof Blob;
  if (body !== undefined && !file) headers["Content-Type"] = "application/json";
  const r = await fetch(path, { method, headers, body: body === undefined ? undefined : file ? body : JSON.stringify(body), cache: "no-store" });
  let data = {};
  try { data = await r.json(); } catch (_) {}
  if (!r.ok) { const e = new Error(data.error || ("Something went wrong (" + r.status + ").")); e.status = r.status; e.field = data.field; throw e; }
  return data;
}
const get = (what, q) => api("GET", "/v1/market/" + what + (q ? "?" + new URLSearchParams(q) : ""));
const act = (action, body) => api("POST", "/v1/market/" + action, body || {});
const upload = (kind, q, file) => api("PUT", "/v1/market/upload/" + kind + "?" + new URLSearchParams(q), file);
// A zip goes up in pieces, so it can be any size, and a piece that fails is sent again.
async function sendZip(kind, q, file, say) {
  const up = await act("upload.begin", Object.assign({ kind, name: file.name, size: file.size }, q));
  let at = 0, fails = 0;
  for (;;) {
    say("Uploading " + Math.floor(at * 100 / file.size) + "%");
    try {
      const out = await api("PUT", "/v1/market/chunk/" + up.upload + "?at=" + at, file.slice(at, at + up.chunk));
      if (out.done) return out;
      at = out.received; fails = 0;
      if (at >= file.size) say("Checking the file");
    } catch (e) {
      if (++fails > 5 || (e.status && ![416, 429, 500, 502, 503, 504].includes(e.status))) throw e;
      await new Promise(r => setTimeout(r, 2000 * fails));
      at = (await act("upload.state", { id: up.upload })).received;
    }
  }
}
const limit = () => ME && ME.staff ? "Any size (staff)." : "At most " + size(CFG.max_file_mib * 1048576) + ".";

const usd = c => "$" + (c / 100).toFixed(2);
function money(c) {
  if (!c) return "Free";
  const rate = CFG.rates[CUR];
  if (CUR === "USD" || !rate) return usd(c);
  return usd(c) + " (about " + (SYM[CUR] || CUR + " ") + (c / 100 * rate).toFixed(2) + ")";
}
const when = t => t ? new Date(t * 1000).toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" }) : "";
function left(t) {
  const s = t - Date.now() / 1000;
  if (s <= 0) return "any minute now";
  if (s < 3600) return "in " + Math.ceil(s / 60) + " min";
  if (s < 86400) return "in " + Math.ceil(s / 3600) + " h";
  return "in " + Math.ceil(s / 86400) + " days";
}
const stars = r => h("span", { class: "stars", title: (Math.round(r * 10) / 10) + " of 5" }, "★".repeat(Math.round(r)) + "☆".repeat(5 - Math.round(r)));
const size = n => n >= 1073741824 ? (n / 1073741824).toFixed(1) + " GB" : n >= 1048576 ? (n / 1048576).toFixed(n % 1048576 ? 1 : 0) + " MB" : Math.max(1, Math.round(n / 1024)) + " KB";
const go = hash => { if (location.hash === "#" + hash) render(); else location.hash = hash; };
const cap = s => s ? s[0].toUpperCase() + s.slice(1) : "";
const STATES = {
  draft: ["Draft", ""], live: ["Live", "good"], hidden: ["Hidden", ""], removed: ["Removed by staff", "bad"], pending: ["Waiting for review", "warn"], rejected: ["Not approved", "bad"], expired: ["File removed", "bad"],
  paid: ["Held", "warn"], released: ["Paid out", "good"], refunded: ["Refunded", ""], split: ["Part refunded", ""], settling: ["Settling", "warn"], chargeback: ["Charged back", "bad"],
  open: ["Open", "good"], assigned: ["In progress", "warn"], done: ["Done", ""], closed: ["Closed", ""],
  sent: ["Waiting", "warn"], accepted: ["Accepted", "good"], declined: ["Not chosen", ""], withdrawn: ["Withdrawn", ""],
  unpaid: ["Waiting for payment", "warn"], working: ["Being made", "warn"], delivered: ["Delivered", "good"], cancelled: ["Cancelled", ""],
  offer: ["Offer made", "warn"], review: ["With staff", "warn"],
};
const tag = (state, free) => { const s = STATES[state] || [cap(state), ""]; return h("span", { class: "tag " + s[1] }, free && state === "released" ? "Owned" : s[0]); };

// A form: `fields` are {k, label, type, value, hint, options, rows, need}. `send(values)` does it.
function form(fields, button, send, extra) {
  const inputs = {}, errs = {};
  const general = h("div", { class: "err", hidden: true, role: "alert" });
  const rows = fields.map(f => {
    const id = "f-" + f.k + "-" + Math.random().toString(36).slice(2, 7);
    let input;
    if (f.type === "textarea") input = h("textarea", { id, rows: f.rows || 6 }, f.value || "");
    else if (f.type === "select") { input = h("select", { id }, f.options.map(o => h("option", { value: o[0] }, o[1]))); input.value = f.value == null ? f.options[0][0] : f.value; }
    else if (f.type === "money") input = h("input", { id, type: "number", min: "0", step: "0.01", inputmode: "decimal", value: f.value ? (f.value / 100).toFixed(2) : "0" });
    else if (f.type === "file") input = h("input", { id, type: "file", accept: f.accept });
    else input = h("input", { id, type: f.type || "text", value: f.value == null ? "" : f.value, autocomplete: f.auto || "off" });
    inputs[f.k] = [input, f];
    errs[f.k] = h("div", { class: "err", hidden: true });
    return [h("label", { for: id }, f.label), input, f.hint && h("p", { class: "hint" }, f.hint), errs[f.k]];
  });
  const b = h("button", { type: "submit" }, button);
  const el = h("form", { novalidate: true, on: { submit: async ev => {
    ev.preventDefault();
    general.hidden = true;
    for (const e of Object.values(errs)) e.hidden = true;
    const v = {};
    for (const [k, [input, f]] of Object.entries(inputs)) {
      if (f.type === "file") v[k] = input.files[0] || null;
      else if (f.type === "money") v[k] = Math.round(parseFloat(input.value || "0") * 100) || 0;
      else if (f.type === "number" || f.int) v[k] = parseInt(input.value, 10) || 0;
      else v[k] = input.value;
      if (f.need && !v[k]) { errs[k].textContent = f.need; errs[k].hidden = false; input.focus(); return; }
    }
    b.disabled = true;
    try { await send(v, t => { b.textContent = t; }); }
    catch (e) {
      if (e.status === 401) return signedOut();
      const at = e.field && errs[e.field] ? errs[e.field] : general;
      at.textContent = e.message; at.hidden = false;
      if (e.field && inputs[e.field]) inputs[e.field][0].focus();
    }
    finally { b.disabled = false; b.textContent = button; }
  } } }, rows, general, h("div", { class: "row" }, b, extra));
  return el;
}
// A button that does `f` and shows what went wrong beside it.
function doer(label, f, cls, ask) {
  const err = h("span", { class: "err", hidden: true, role: "alert" });
  const b = h("button", { type: "button", class: cls || "", on: { click: async () => {
    if (ask && !confirm(ask)) return;
    err.hidden = true; b.disabled = true;
    try { await f(); } catch (e) { if (e.status === 401) return signedOut(); err.textContent = e.message; err.hidden = false; } finally { b.disabled = false; }
  } } }, label);
  return h("span", { class: "row" }, b, err);
}
async function download(kind, id) {
  // A link that works for a minute: the browser saves the file itself, however big.
  const t = await act("file.ticket", { kind, id });
  const a = h("a", { href: t.url || "/v1/market/file/" + kind + "/" + id + "?t=" + t.ticket, download: "" });
  document.body.append(a); a.click(); a.remove();
}
function need() {
  if (token()) return true;
  sessionStorage.setItem("gr-after", location.hash);
  go("/signin");
  return false;
}
function signedOut() { localStorage.removeItem(KEY); ME = null; sessionStorage.setItem("gr-after", location.hash); go("/signin"); }
const pic = sha => sha ? h("img", { src: "/v1/market/img/" + sha, alt: "", loading: "lazy" }) : "No picture";
const cats = (all) => (all ? [["", "All categories"]] : []).concat(CFG.categories.map(c => [c, cap(c)]));
function table(heads, rows, empty) {
  if (!rows.length) return h("p", { class: "dim" }, empty);
  return h("div", { class: "scroll" }, h("table", {}, h("thead", {}, h("tr", {}, heads.map(x => h("th", { scope: "col" }, x)))), h("tbody", {}, rows.map(r => h("tr", {}, r.map(c => h("td", {}, c)))))));
}
function addonCard(a) {
  return h("a", { class: "card", href: "#/addon/" + a.id },
    h("div", { class: "pic" }, pic(a.cover)),
    h("div", { class: "in" }, h("h3", {}, a.title), h("div", { class: "dim small" }, a.summary),
      h("div", { class: "row small", style: "margin-top:auto;padding-top:8px" }, h("span", { class: "price" }, money(a.price)), a.reviews ? [stars(a.rating), h("span", { class: "dim" }, "(" + a.reviews + ")")] : null, h("span", { class: "dim right" }, a.by))));
}

// ---- pages ----
const PAGES = {};

PAGES[""] = async function () {
  const state = { q: "", category: "", price: "", sort: "new" };
  const list = h("div", { class: "grid" });
  async function load() {
    list.replaceChildren(h("p", { class: "dim" }, "Loading..."));
    const r = await get("addons", state);
    list.replaceChildren(...(r.addons.length ? r.addons.map(addonCard) : [h("p", { class: "dim" }, "Nothing here yet. Be the first to list an addon.")]));
  }
  const pick = (k, options) => { const s = h("select", { "aria-label": k, style: "width:auto", on: { change: () => { state[k] = s.value; load(); } } }, options.map(o => h("option", { value: o[0] }, o[1]))); return s; };
  let timer;
  const search = h("input", { type: "search", placeholder: "Search addons", "aria-label": "Search addons", class: "grow", style: "min-width:200px", on: { input: () => { clearTimeout(timer); timer = setTimeout(() => { state.q = search.value; load(); }, 250); } } });
  load();
  return [h("h1", {}, "Addons for " + (CFG.name || "GameRoo")), h("p", { class: "dim" }, "Gamemodes, maps, vehicles and scripts made by the community. Free and paid."),
    h("div", { class: "row", style: "margin:18px 0" }, search, pick("category", cats(true)), pick("price", [["", "Any price"], ["free", "Free"], ["paid", "Paid"]]), pick("sort", [["new", "Newest"], ["top", "Best rated"], ["popular", "Most downloaded"]])), list];
};

PAGES.addon = async function (id, flag) {
  const r = await get("addon", { id });
  const a = r.addon, mine = r.mine, p = mine.purchase;
  const out = [];
  if (flag === "paid" && !mine.owned) { out.push(h("div", { class: "ok" }, "Thanks! Your payment is on its way. This page updates when it arrives.")); setTimeout(() => { if (location.hash === "#/addon/" + id + "/paid") render(); }, 4000); }
  if (flag === "paid" && mine.owned) out.push(h("div", { class: "ok" }, "Payment received. You can download it now."));
  if (a.state !== "live") out.push(h("div", { class: "note" }, "Only you and staff see this page: ", STATES[a.state] ? STATES[a.state][0] : a.state, a.note ? ". Staff wrote: " + a.note : "."));
  const buy = [];
  if (mine.owner) buy.push(h("a", { class: "btn", href: "#/edit/" + a.id }, "Edit addon"));
  if (mine.owned || mine.owner || mine.staff) { if (a.version_id) buy.push(doer("Download", () => download("addon", a.id), mine.owner ? "ghost" : "")); }
  else buy.push(doer(a.price ? "Buy for " + usd(a.price) : "Get it free", async () => { if (!need()) return; const d = await act("addon.get", { id: a.id }); if (d.url) location.href = d.url; else render(); }));
  const side = h("div", {}, h("div", { class: "box" }, h("div", { class: "price", style: "font-size:26px" }, money(a.price)), h("div", { class: "row", style: "margin:12px 0" }, buy),
    a.price && !mine.owned ? h("p", { class: "hint" }, "Refund within " + CFG.refund_days + " days if it doesn't work.") : null,
    h("p", { class: "small dim", style: "margin-top:12px" }, "By ", h("a", { href: "#/creator/" + a.creator }, a.by), h("br"), cap(a.category), " · ", a.got, a.got === 1 ? " download" : " downloads", h("br"), "Updated ", when(a.updated))),
    p && p.amount > 0 ? h("div", { class: "box small" }, h("div", { class: "row" }, "Your payment: ", usd(p.amount), tag(p.state)),
      p.state === "paid" && !mine.dispute ? [h("p", { class: "hint", style: "margin:8px 0" }, "Refund window ends " + left(p.release_at) + "."), refundForm(a.id)] : null,
      mine.dispute ? h("p", { style: "margin:8px 0 0" }, h("a", { href: "#/dispute/" + mine.dispute }, "See the refund request")) : null) : null,
    token() && !mine.owner ? reportBox(a.id) : null,
    mine.staff ? h("div", { class: "box small" }, h("h3", {}, "Staff"), a.state === "removed"
      ? doer("Put back", async () => { await act("staff.addon", { id: a.id, removed: false, note: "" }); render(); }, "ghost")
      : form([{ k: "note", label: "Why remove it (the creator is told)", type: "textarea", rows: 2 }], "Remove addon", async v => { await act("staff.addon", { id: a.id, removed: true, note: v.note }); render(); })) : null);
  const body = h("div", {}, a.cover ? h("div", { class: "shots", style: "grid-template-columns:1fr" }, h("div", {}, pic(a.cover))) : null,
    h("p", { class: "pre" }, a.description || a.summary),
    a.shots.length ? h("div", { class: "shots" }, a.shots.map(s => h("a", { href: "/v1/market/img/" + s, target: "_blank", rel: "noopener" }, pic(s)))) : null,
    h("h2", {}, "Versions"), table(["Version", "Added", "Size", "What changed", ""], r.versions.map(v => [v.version, when(v.created), size(v.size), h("span", { class: "pre" }, v.notes || ""), [v.state !== "live" ? tag(v.state) : null, v.note ? h("div", { class: "small dim" }, v.note) : null]]), "No version is approved yet."),
    h("h2", {}, "Reviews"), reviews(a, r));
  out.push(h("h1", {}, a.title), h("p", { class: "dim" }, a.summary, a.reviews ? [" · ", stars(a.rating), " ", a.reviews, a.reviews === 1 ? " review" : " reviews"] : null), h("div", { class: "cols", style: "margin-top:18px" }, body, side));
  return out;
};
function refundForm(id) {
  const box = h("div", {});
  box.append(h("button", { type: "button", class: "ghost", on: { click: () => box.replaceChildren(form([{ k: "reason", label: "What is wrong with it?", type: "textarea", rows: 3, hint: "The creator answers first. If you can't agree, staff decide." }], "Ask for a refund", async v => { const d = await act("addon.refund", { id, reason: v.reason }); go("/dispute/" + d.dispute); })) } }, "Ask for a refund"));
  return box;
}
function reportBox(id) {
  const box = h("div", { class: "small" });
  box.append(h("a", { href: "#", class: "dim", on: { click: ev => { ev.preventDefault(); box.replaceChildren(form([{ k: "reason", label: "What is wrong with this addon?", type: "textarea", rows: 3 }], "Report to staff", async v => { await act("addon.report", { id, reason: v.reason }); box.replaceChildren(h("div", { class: "ok" }, "Thanks. Staff will look at it.")); })); } } }, "Report this addon"));
  return box;
}
function reviews(a, r) {
  const mine = r.mine, uid = ME && ME.id, out = [];
  const own = r.reviews.find(x => x.user === uid);
  if (mine.owned && !mine.owner) out.push(h("div", { class: "box" }, h("h3", {}, own ? "Your review" : "Write a review"),
    form([{ k: "rating", label: "Stars", type: "select", int: true, value: own ? String(own.rating) : "5", options: [5, 4, 3, 2, 1].map(x => [String(x), x + (x === 1 ? " star" : " stars")]) }, { k: "body", label: "What did you think?", type: "textarea", rows: 3, value: own ? own.body : "" }],
      own ? "Change review" : "Post review", async v => { await act("addon.review", { id: a.id, rating: v.rating, body: v.body }); render(); })));
  if (!r.reviews.length) out.push(h("p", { class: "dim" }, "No reviews yet. Only people who have the addon can review it."));
  for (const x of r.reviews) {
    out.push(h("div", { class: "box" }, h("div", { class: "row" }, stars(x.rating), h("b", {}, x.by), h("span", { class: "dim small" }, when(x.updated))), x.body ? h("p", { class: "pre", style: "margin:8px 0 0" }, x.body) : null,
      x.reply ? h("div", { class: "msg", style: "margin:12px 0 0" }, h("div", { class: "small dim" }, "Reply from " + a.by), h("div", { class: "pre" }, x.reply)) : null,
      mine.owner && !x.reply ? form([{ k: "body", label: "Reply (once)", type: "textarea", rows: 2 }], "Reply", async v => { await act("addon.reply", { id: a.id, user: x.user, body: v.body }); render(); }) : null));
  }
  return out;
}

PAGES.creator = async function (id) {
  const c = await get("creator", { id });
  return [h("h1", {}, c.name), h("p", { class: "dim" }, c.addons.length, c.addons.length === 1 ? " addon" : " addons", " · ", c.jobs_done, c.jobs_done === 1 ? " job done" : " jobs done"), c.bio ? h("p", { class: "pre" }, c.bio) : null,
    h("h2", {}, "Addons"), c.addons.length ? h("div", { class: "grid" }, c.addons.map(addonCard)) : h("p", { class: "dim" }, "None yet."),
    h("h2", {}, "Job reviews"), c.job_reviews.length ? c.job_reviews.map(x => h("div", { class: "box" }, h("div", { class: "row" }, stars(x.rating), h("b", {}, x.by), h("span", { class: "dim small" }, x.title)), x.review ? h("p", { class: "pre", style: "margin:8px 0 0" }, x.review) : null)) : h("p", { class: "dim" }, "None yet.")];
};

PAGES.sell = async function () {
  if (!need()) return [];
  const me = await get("me");
  return [h("div", { class: "row" }, h("h1", { class: "grow" }, "Your addons"), h("a", { class: "btn", href: "#/edit/new" }, "List an addon")),
    h("p", { class: "dim" }, "Listing is free. " + (CFG.paid ? ME.staff ? "You are staff: what your paid addons and jobs earn stays in " + (CFG.name || "GameRoo") + "'s own Stripe account, with no fee and no payout." : "On paid addons " + (CFG.name || "GameRoo") + " keeps " + CFG.fee_percent + "% and you get the rest, " + CFG.refund_days + " days after each sale." : "Paid addons open later: for now everything is free.")),
    CFG.paid && !me.creator.ready && !ME.staff ? h("div", { class: "note" }, "To charge for addons or take paid jobs, ", h("a", { href: "#/account/payouts" }, "set up payouts"), " first.") : null,
    table(["Addon", "Price", "Status", "Downloads", ""], me.addons.map(a => [h("a", { href: "#/addon/" + a.id }, a.title), money(a.price), [tag(a.state), a.pending ? [" ", tag("pending")] : null], a.got, h("a", { href: "#/edit/" + a.id }, "Edit")]), "You haven't listed anything yet.")];
};

PAGES.edit = async function (id) {
  if (!need()) return [];
  const fresh = id === "new";
  const r = fresh ? null : await get("addon", { id });
  const a = fresh ? { price: 0 } : r.addon;
  if (!fresh && !r.mine.owner) throw new Error("That addon isn't yours.");
  const details = form([
    { k: "title", label: "Name", value: a.title },
    { k: "summary", label: "One line about it", value: a.summary, hint: "Shown on the card. 10 to 160 characters." },
    { k: "category", label: "Category", type: "select", options: cats(false), value: a.category },
    { k: "price", label: "Price in US dollars (0 is free)", type: "money", value: a.price, hint: CFG.paid ? ME.staff ? "A staff listing: each sale stays in " + (CFG.name || "GameRoo") + "'s Stripe account." : "You get " + (100 - CFG.fee_percent) + "% of each sale." : "Paid addons aren't open yet: leave it at 0." },
    { k: "description", label: "Description", type: "textarea", rows: 10, value: a.description, hint: "What it does, how to install it, what it needs." },
  ], fresh ? "Save and continue" : "Save", async v => { const d = await act("addon.save", Object.assign({ id: fresh ? 0 : a.id }, v)); if (fresh) go("/edit/" + d.id); else render(); });
  if (fresh) return [h("h1", {}, "List an addon"), h("p", { class: "dim" }, "First the details, then the pictures and the file."), details];
  const img = (kind, label) => form([{ k: "file", label, type: "file", accept: "image/png,image/jpeg,image/webp", need: "Choose a picture.", hint: "PNG, JPEG or WebP, at most 2 MB. 16:9 looks best." }], "Upload", async v => { await upload(kind, { id: a.id }, v.file); render(); });
  return [h("div", { class: "row" }, h("h1", { class: "grow" }, a.title), tag(a.state), h("a", { class: "btn ghost", href: "#/addon/" + a.id }, "View page")),
    a.state === "draft" ? h("div", { class: "note" }, "This addon is a draft. Upload its file below: once staff approve it, it goes live.") : null,
    a.state === "removed" ? h("div", { class: "err" }, "Staff removed this addon. ", a.note) : null,
    h("h2", {}, "File"), table(["Version", "Added", "Size", "Status", ""], r.versions.map(v => [v.version, when(v.created), size(v.size), [tag(v.state), v.note ? h("div", { class: "small dim" }, v.note) : null], doer("Download", () => download("version", v.id), "ghost")]), "No file yet."),
    form([{ k: "file", label: "The addon, as a .zip", type: "file", accept: ".zip,application/zip", need: "Choose the .zip file.", hint: limit() + " Staff check every version before people can download it." },
      { k: "version", label: "Version", value: r.versions.length ? "" : "1.0.0", need: "Give it a version, like 1.0.0." }, { k: "notes", label: "What changed", type: "textarea", rows: 3 }],
      "Upload version", async (v, say) => { await sendZip("version", { id: a.id, version: v.version, notes: v.notes }, v.file, say); render(); }),
    h("h2", {}, "Pictures"), h("div", { class: "shots" }, a.cover ? h("div", {}, pic(a.cover)) : null, a.shots.map(s => h("div", {}, pic(s), h("button", { type: "button", class: "ghost", style: "position:absolute;right:6px;top:6px;height:30px;background:#0b0b0c", on: { click: async () => { await act("addon.shot.remove", { id: a.id, sha: s }); render(); } } }, "Remove")))),
    h("div", { class: "row", style: "align-items:flex-start;gap:30px" }, img("cover", "Cover picture"), a.shots.length < 5 ? img("shot", "Add a screenshot") : null),
    h("h2", {}, "Details"), details,
    a.version_id && a.state !== "removed" ? [h("h2", {}, "Visibility"), a.state === "hidden"
      ? doer("Show it again", async () => { await act("addon.state", { id: a.id, hidden: false }); render(); })
      : doer("Hide from the marketplace", async () => { await act("addon.state", { id: a.id, hidden: true }); render(); }, "ghost"), h("p", { class: "hint", style: "margin-top:8px" }, "People who already have it can still download it.")] : null];
};

PAGES.requests = async function () {
  const state = { category: "", state: "" };
  const list = h("div", {});
  async function load() {
    const r = await get("requests", state);
    list.replaceChildren(...(r.requests.length ? r.requests.map(q => h("a", { class: "card", style: "margin-bottom:12px", href: "#/request/" + q.id }, h("div", { class: "in" },
      h("div", { class: "row" }, h("h3", { class: "grow" }, q.title), h("span", { class: "price" }, q.budget ? "Budget " + money(q.budget) : "Unpaid"), q.state !== "open" ? tag(q.state) : null),
      h("div", { class: "dim small" }, q.body), h("div", { class: "small dim" }, cap(q.category), " · by ", q.by, " · ", when(q.created), " · ", q.applications, q.applications === 1 ? " application" : " applications")))) : [h("p", { class: "dim" }, "No requests here yet.")]));
  }
  const pick = (k, options) => { const s = h("select", { "aria-label": k, style: "width:auto", on: { change: () => { state[k] = s.value; load(); } } }, options.map(o => h("option", { value: o[0] }, o[1]))); return s; };
  load();
  return [h("div", { class: "row" }, h("h1", { class: "grow" }, "Requests"), h("a", { class: "btn", href: "#/new-request" }, "Ask for an addon")),
    h("p", { class: "dim" }, "Say what you want made and what you'd pay. Creators apply, you pick one. Your money is held until the work is delivered."),
    h("div", { class: "row", style: "margin:18px 0" }, pick("category", cats(true)), pick("state", [["", "Open"], ["all", "All"]])), list];
};

PAGES["new-request"] = async function () {
  if (!need()) return [];
  return [h("h1", {}, "Ask for an addon"), form([
    { k: "title", label: "What do you want made?" },
    { k: "category", label: "Category", type: "select", options: cats(false) },
    { k: "budget", label: "Your budget in US dollars (0 if unpaid)", type: "money", hint: CFG.paid ? "Creators can offer a different price. You pay when you accept one." : "Paid jobs aren't open yet: leave it at 0." },
    { k: "body", label: "Describe it", type: "textarea", rows: 10, hint: "What it should do, what a finished job looks like, any deadline." },
  ], "Post request", async v => { const d = await act("request.save", v); go("/request/" + d.id); })];
};

PAGES.request = async function (id) {
  const r = await get("request", { id });
  const q = r.request, uid = ME && ME.id, own = r.applications.find(x => x.creator === uid);
  const out = [h("div", { class: "row" }, h("h1", { class: "grow" }, q.title), tag(q.state)),
    h("p", { class: "dim" }, cap(q.category), " · by ", h("a", { href: "#/creator/" + q.asker }, q.by), " · ", when(q.created), " · ", h("span", { class: "price" }, q.budget ? "Budget " + money(q.budget) : "Unpaid")),
    r.job ? h("div", { class: "ok" }, h("a", { href: "#/job/" + r.job }, "Open the job")) : null, h("div", { class: "box pre" }, q.body)];
  if (r.mine.asker || r.mine.staff) {
    out.push(h("h2", {}, "Applications (" + r.count + ")"));
    if (!r.applications.length) out.push(h("p", { class: "dim" }, "Nobody has applied yet."));
    for (const p of r.applications) out.push(h("div", { class: "box" }, h("div", { class: "row" }, h("a", { href: "#/creator/" + p.creator }, h("b", {}, p.by)), h("span", { class: "dim small" }, p.jobs_done, " jobs done"), h("span", { class: "price right" }, money(p.price)), h("span", {}, p.days, p.days === 1 ? " day" : " days"), tag(p.state)),
      h("p", { class: "pre", style: "margin:10px 0" }, p.message),
      r.mine.asker && q.state === "open" && p.state === "sent" ? doer(p.price ? "Accept and pay " + usd(p.price) : "Accept", async () => { const d = await act("application.accept", { id: p.id }); if (d.url) location.href = d.url; else go("/job/" + d.job); }, "", p.price ? null : "Accept this application?") : null));
    if (r.mine.asker && q.state === "open") out.push(doer("Close this request", async () => { await act("request.close", { id: q.id }); render(); }, "ghost", "Close this request? Nobody can apply after that."));
  } else {
    out.push(h("h2", {}, "Apply"), h("p", { class: "dim" }, r.count, r.count === 1 ? " creator has applied." : " creators have applied."));
    if (own) out.push(h("div", { class: "box" }, h("div", { class: "row" }, "Your application: ", h("span", { class: "price" }, money(own.price)), own.days + " days", tag(own.state)), h("p", { class: "pre", style: "margin:10px 0" }, own.message),
      own.state === "sent" ? doer("Withdraw", async () => { await act("application.withdraw", { id: own.id }); render(); }, "ghost") : null));
    if (q.state === "open" && (!own || own.state === "sent" || own.state === "withdrawn")) out.push(token() ? form([
      { k: "price", label: "Your price in US dollars (0 if you'd do it free)", type: "money", value: own ? own.price : q.budget, hint: CFG.paid ? ME && ME.staff ? "Staff work: the payment stays in " + (CFG.name || "GameRoo") + "'s Stripe account." : "You get " + (100 - CFG.fee_percent) + "% when the job is released." : "Paid jobs aren't open yet." },
      { k: "days", label: "Days you need", type: "number", value: own ? own.days : 7 },
      { k: "message", label: "Why you", type: "textarea", rows: 5, value: own ? own.message : "", hint: "How you'd build it and what you've made before." },
    ], own ? "Change application" : "Apply", async v => { await act("apply", Object.assign({ request: q.id }, v)); render(); }) : h("a", { class: "btn", href: "#/signin", on: { click: () => sessionStorage.setItem("gr-after", location.hash) } }, "Sign in to apply"));
  }
  return out;
};

PAGES.job = async function (id, flag) {
  if (!need()) return [];
  const r = await get("job", { id });
  const j = r.job, m = r.mine, out = [];
  if (flag === "paid" && j.state === "unpaid") { out.push(h("div", { class: "ok" }, "Thanks! Your payment is on its way. This page updates when it arrives.")); setTimeout(() => { if (location.hash === "#/job/" + id + "/paid") render(); }, 4000); }
  out.push(h("div", { class: "row" }, h("h1", { class: "grow" }, j.title), tag(j.state)),
    h("p", { class: "dim" }, "Client ", h("a", { href: "#/creator/" + j.client_id }, j.client), " · Creator ", h("a", { href: "#/creator/" + j.creator_id }, j.creator), " · ", h("span", { class: "price" }, j.amount ? usd(j.amount) : "Unpaid"), " · ", h("a", { href: "#/request/" + j.request_id }, "The request")));
  const fee = Math.floor(j.amount * j.fee_percent / 100);
  if (j.amount && m.creator && ["working", "delivered"].includes(j.state)) out.push(h("p", { class: "small dim" }, j.fee_percent >= 100 ? "Staff work: the payment stays in " + (CFG.name || "GameRoo") + "'s Stripe account when it is released." : "You get " + usd(j.amount - fee) + " when it is released (" + usd(fee) + " fee)."));
  if (j.dispute) out.push(h("div", { class: "note" }, "There is an open dispute on this job. ", h("a", { href: "#/dispute/" + j.dispute }, "Open it")));
  else if (r.last_dispute) out.push(h("p", { class: "small" }, h("a", { href: "#/dispute/" + r.last_dispute }, "See the closed dispute")));
  if (j.state === "unpaid") out.push(h("div", { class: "box" }, m.client ? [h("p", {}, "Pay " + usd(j.amount) + " to start the job. It is held, and only goes to the creator when you release it."),
    h("div", { class: "row" }, doer("Pay " + usd(j.amount), async () => { const d = await act("job.pay", { id: j.id }); location.href = d.url; }), doer("Cancel", async () => { await act("job.cancel", { id: j.id }); go("/request/" + j.request_id); }, "ghost"))] : h("p", {}, "Waiting for the client's payment. Don't start before it arrives.")));
  if (j.state === "working") out.push(h("div", { class: "box" }, h("p", {}, m.creator ? "The job is yours" + (j.amount ? " and the payment is held" : "") + ". Deliver the work below when it's done." : "The creator is working on it" + (j.amount ? ". Your payment is held until you release it." : "."))));
  if (j.name) out.push(h("div", { class: "box" }, h("h3", {}, "Delivery"), h("p", { class: "dim small" }, "Delivered ", when(j.delivered_at), " · ", j.name, " · ", size(j.size)), j.note ? h("p", { class: "pre" }, j.note) : null, doer("Download", () => download("delivery", j.id), "ghost")));
  if (j.state === "delivered" && !j.dispute) out.push(h("div", { class: "box" }, m.client ? [h("p", {}, j.amount ? "Check the work. Releasing sends the payment to the creator: it can't be undone. If you do nothing, it is released " + left(j.release_at) + "." : "Check the work, then mark the job done."),
    doer(j.amount ? "Release " + usd(j.amount) : "Mark done", async () => { await act("job.release", { id: j.id }); render(); }, "", j.amount ? "Release the payment to the creator? This can't be undone." : null)] : h("p", {}, j.amount ? "Waiting for the client to release the payment. It is released by itself " + left(j.release_at) + "." : "Waiting for the client to mark it done.")));
  if (m.creator && ["working", "delivered"].includes(j.state)) out.push(h("h2", {}, j.name ? "Deliver again" : "Deliver"), form([
    { k: "file", label: "The work, as a .zip", type: "file", accept: ".zip,application/zip", need: "Choose the .zip file.", hint: limit() },
    { k: "note", label: "Note to the client", type: "textarea", rows: 4 }], "Deliver", async (v, say) => { await sendZip("delivery", { id: j.id, note: v.note }, v.file, say); render(); }));
  if (m.client && j.amount > 0 && ["working", "delivered"].includes(j.state) && !j.dispute) {
    const box = h("div", { style: "margin-top:20px" });
    box.append(h("button", { type: "button", class: "danger", on: { click: () => box.replaceChildren(h("h2", {}, "Open a dispute"), h("p", { class: "dim" }, "The payment stays held. The creator has " + CFG.answer_days + " days to answer; if you can't agree, staff decide."), form([{ k: "reason", label: "What went wrong?", type: "textarea", rows: 4 }], "Open dispute", async v => { const d = await act("job.dispute", { id: j.id, reason: v.reason }); go("/dispute/" + d.dispute); })) } }, "Something is wrong"));
    out.push(box);
  }
  if (["released", "split", "refunded"].includes(j.state)) out.push(h("div", { class: "box" }, h("p", {}, j.state === "refunded" ? "This job was refunded in full." : j.refunded ? usd(j.refunded) + " was refunded and the rest paid out." : j.amount ? "The payment was released to the creator." : "This job is done.")));
  if (j.rating) out.push(h("div", { class: "box" }, h("div", { class: "row" }, stars(j.rating), h("b", {}, j.client)), j.review ? h("p", { class: "pre", style: "margin:8px 0 0" }, j.review) : null));
  else if (m.client && ["released", "split"].includes(j.state)) out.push(h("h2", {}, "Review the creator"), form([{ k: "rating", label: "Stars", type: "select", int: true, value: "5", options: [5, 4, 3, 2, 1].map(x => [String(x), x + (x === 1 ? " star" : " stars")]) }, { k: "body", label: "How did it go?", type: "textarea", rows: 3 }], "Post review", async v => { await act("job.review", { id: j.id, rating: v.rating, body: v.body }); render(); }));
  return out;
};

PAGES.dispute = async function (id) {
  if (!need()) return [];
  const r = await get("dispute", { id });
  const d = r.dispute, m = r.mine, uid = ME && ME.id;
  const about = d.kind === "job" ? h("a", { href: "#/job/" + d.ref_id }, "the job \"" + d.title + "\"") : "the addon \"" + d.title + "\"";
  const out = [h("div", { class: "row" }, h("h1", { class: "grow" }, d.kind === "job" ? "Dispute" : "Refund request"), tag(d.state)),
    h("p", { class: "dim" }, d.opener, " about ", about, " · ", usd(d.amount), " · opened ", when(d.created))];
  if (d.state === "open") out.push(h("div", { class: "note" }, m.other ? "Answer with an offer " + left(d.deadline) + ", or it is refunded in full." : d.other + " has to answer " + left(d.deadline) + ", or it is refunded in full."));
  if (d.state === "offer") out.push(h("div", { class: "note" }, d.other + " offers to refund " + d.offer + "% (" + usd(Math.floor(d.amount * d.offer / 100)) + "). ", m.opener ? "Accept it or ask staff to decide " + left(d.deadline) + ". After that the offer stands." : "Waiting for " + d.opener + "'s answer."));
  if (d.state === "review") out.push(h("div", { class: "note" }, "Staff are reading both sides. Their decision is final."));
  if (d.state === "closed") out.push(h("div", { class: "ok" }, d.outcome, d.refund_percent != null ? " " + d.refund_percent + "% refunded (" + usd(Math.floor(d.amount * d.refund_percent / 100)) + ")." : ""));
  out.push(h("h2", {}, "What was said"), h("div", { class: "msg" + (d.opener_id === uid ? " me" : "") }, h("div", { class: "small dim" }, d.opener, " · ", when(d.created)), h("div", { class: "pre" }, d.reason)),
    r.messages.map(x => h("div", { class: "msg" + (x.user === uid ? " me" : "") }, h("div", { class: "small dim" }, x.by, x.user !== d.opener_id && x.user !== d.other_id ? " (staff)" : "", " · ", when(x.created)), h("div", { class: "pre" }, x.body))));
  if (d.state !== "closed") {
    out.push(form([{ k: "body", label: "Add a message", type: "textarea", rows: 3 }], "Send", async v => { await act("dispute.message", { id: d.id, body: v.body }); render(); }));
    if (m.other && ["open", "offer"].includes(d.state)) out.push(h("h2", {}, d.state === "offer" ? "Change your offer" : "Make an offer"), form([{ k: "refund_percent", label: "Percent to refund (0 to 100)", type: "number", value: d.offer == null ? 100 : d.offer, hint: "100 refunds everything and closes it at once. 0 means you think nothing is owed." }], "Offer", async v => { await act("dispute.offer", { id: d.id, refund_percent: v.refund_percent }); render(); }));
    if (m.opener) out.push(h("h2", {}, "Your choices"), h("div", { class: "row" },
      d.state === "offer" ? doer("Accept " + d.offer + "% refund", async () => { await act("dispute.accept", { id: d.id }); render(); }, "", "Accept the offer? This closes the dispute.") : null,
      d.state === "offer" ? doer("Ask staff to decide", async () => { await act("dispute.escalate", { id: d.id }); render(); }, "ghost") : null,
      doer("Withdraw", async () => { await act("dispute.withdraw", { id: d.id }); render(); }, "ghost", "Withdraw? Nothing is refunded.")));
    if (m.staff) out.push(h("h2", {}, "Staff decision"), form([{ k: "refund_percent", label: "Percent to refund (0 to 100)", type: "number", value: d.offer == null ? 50 : d.offer }, { k: "note", label: "Why (both sides read this)", type: "textarea", rows: 3 }], "Decide (final)", async v => { if (!confirm("Decide " + v.refund_percent + "% refunded? This is final and moves the money.")) return; await act("staff.decide", { id: d.id, refund_percent: v.refund_percent, note: v.note }); render(); }));
  }
  return out;
};

PAGES.account = async function (tab) {
  if (!need()) return [];
  tab = tab || "purchases";
  const me = await get("me");
  const tabs = [["purchases", "Purchases"], ["jobs", "Jobs"], ["requests", "Requests"], ["sales", "Sales"], ["disputes", "Disputes"], ["payouts", "Payouts"]];
  const out = [h("h1", {}, me.name), h("div", { class: "tabs" }, tabs.map(t => h("a", { href: "#/account/" + t[0], class: t[0] === tab ? "on" : "" }, t[1])))];
  if (tab === "purchases") out.push(table(["Addon", "Paid", "Status", "When", ""], me.purchases.map(p => [h("a", { href: "#/addon/" + p.addon_id }, p.title || "(gone)"), money(p.amount), tag(p.state, !p.amount), when(p.created), ["paid", "released", "split", "settling"].includes(p.state) ? doer("Download", () => download("addon", p.addon_id), "ghost") : null]), "You haven't got any addons yet."));
  if (tab === "jobs") out.push(table(["Job", "You are", "Amount", "Status", "When"], me.jobs.map(j => [h("a", { href: "#/job/" + j.id }, j.title || "(gone)"), j.client_id === me.id ? "Client" : "Creator", j.amount ? usd(j.amount) : "Unpaid", [tag(j.state), j.dispute ? [" ", tag("review")] : null], when(j.created)]), "No jobs yet."));
  if (tab === "requests") out.push(h("h2", { style: "margin-top:0" }, "Your requests"), table(["Request", "Budget", "Status", "When"], me.requests.map(q => [h("a", { href: "#/request/" + q.id }, q.title), money(q.budget), tag(q.state), when(q.created)]), "You haven't asked for anything."),
    h("h2", {}, "Your applications"), table(["Request", "Your price", "Days", "Status"], me.applications.map(p => [h("a", { href: "#/request/" + p.request_id }, p.title || "(gone)"), money(p.price), p.days, tag(p.state)]), "You haven't applied to anything."));
  if (tab === "sales") out.push(h("div", { class: "row", style: "margin-bottom:14px" }, h("div", { class: "box", style: "margin:0" }, h("div", { class: "dim small" }, "Held for you"), h("div", { class: "price", style: "font-size:24px" }, usd(me.creator.pending))), h("div", { class: "box", style: "margin:0" }, h("div", { class: "dim small" }, "Paid out"), h("div", { class: "price", style: "font-size:24px" }, usd(me.creator.paid_out)))),
    table(["Addon", "Paid", "Your part", "Status", "When"], me.sales.map(p => [h("a", { href: "#/addon/" + p.addon_id }, p.title || "(gone)"), usd(p.amount), usd(Math.floor((p.amount - p.refunded) * (100 - p.fee_percent) / 100)), [tag(p.state), p.state === "paid" ? h("div", { class: "small dim" }, "paid out " + left(p.release_at)) : null], when(p.created)]), "No sales yet."));
  if (tab === "disputes") out.push(table(["About", "Amount", "You are", "Status", ""], me.disputes.map(d => [d.title || "(gone)", usd(d.amount), d.opener_id === me.id ? "Asking" : "Answering", tag(d.state), h("a", { href: "#/dispute/" + d.id }, "Open")]), "No disputes. Good."));
  if (tab === "payouts") {
    const box = h("div", { class: "box" }, h("p", { class: "dim" }, "Checking..."));
    out.push(h("p", { class: "dim" }, CFG.paid ? "You are paid through Stripe, straight to your bank. Stripe asks who you are once; " + (CFG.name || "GameRoo") + " never sees your bank details." : "Payments aren't open yet. You can still list free addons."), box,
      h("h2", {}, "About you"), form([{ k: "bio", label: "Shown on your creator page", type: "textarea", rows: 4, value: me.creator.bio }], "Save", async v => { await act("bio.save", v); render(); }));
    if (CFG.paid) act("payouts.refresh").then(s => {
      const start = label => doer(label, async () => { const d = await act("payouts.connect"); location.href = d.url; });
      if (s.ready) box.replaceChildren(h("div", { class: "row" }, tag("live"), h("b", {}, "Payouts are set up.")), h("p", { class: "dim small", style: "margin:8px 0 0" }, "You can charge for addons and take paid jobs."));
      else if (s.account) box.replaceChildren(h("p", {}, s.details_submitted ? "Stripe is still checking your details. This can take a day or two." : "Stripe needs a few more details before it can pay you."), start("Continue with Stripe"));
      else box.replaceChildren(h("p", {}, "Set up payouts to charge for addons and take paid jobs."), start("Set up payouts"));
    }).catch(e => box.replaceChildren(h("div", { class: "err" }, e.message)));
    else box.replaceChildren(h("p", { class: "dim" }, "Nothing to set up yet."));
  }
  return out;
};

PAGES.staff = async function () {
  if (!need()) return [];
  const s = await get("staff"), u = s.usage || {};
  // What VirusTotal made of a version's file.
  const scan = v => {
    const link = h("a", { href: "https://www.virustotal.com/gui/file/" + v.sha256, target: "_blank", rel: "noopener noreferrer" }, "Open on VirusTotal");
    const again = doer("Scan again", async () => { await act("staff.rescan", { id: v.id }); render(); }, "ghost");
    if (!CFG.scans) return h("div", { class: "note small" }, "Virus scan: no scanner is set up on this hub.");
    if (v.scan === "done") {
      const bad = v.malicious + v.suspicious, all = bad + v.harmless + v.undetected;
      return h("div", { class: (bad ? "err" : "note") + " small" }, h("b", {}, "Virus scan: " + (bad ? bad + " of " + all + " scanners flag this file" : "clean, " + all + " scanners")),
        bad ? " (" + v.malicious + " malicious, " + v.suspicious + " suspicious)" : "", " · checked ", when(v.checked), " · ", link);
    }
    if (v.scan === "toobig") return h("div", { class: "note small" }, "Virus scan: too big for VirusTotal (650 MB at most). Check it by hand.");
    if (v.scan === "failed") return h("div", { class: "err small" }, "Virus scan: VirusTotal gave no result. ", again);
    return h("div", { class: "note small" }, v.scan === "sent" ? "Virus scan: sent to VirusTotal, waiting for its result." : "Virus scan: waiting its turn (a few minutes).");
  };
  return [h("h1", {}, "Staff"),
    h("p", { class: "dim small" }, "Files waiting for review: ", size(u.pending || 0), " · approved and delivered: ", size(u.kept || 0),
      u.free != null ? [" · disk free: ", size(u.free), " (", size(u.reserve || 0), " always kept free: when an upload needs the room, the biggest waiting files are removed first)"] : null),
    h("h2", {}, "Versions waiting (" + s.versions.length + ")"), s.versions.length ? s.versions.map(v => h("div", { class: "box" }, h("div", { class: "row" }, h("a", { href: "#/addon/" + v.addon_id }, h("b", {}, v.title)), "version " + v.version, h("span", { class: "dim small" }, "by ", v.by, " · ", v.name, " · ", size(v.size), " · ", money(v.price))),
      v.notes ? h("p", { class: "pre small", style: "margin:8px 0" }, v.notes) : null, scan(v), h("div", { class: "row", style: "margin:8px 0" }, doer("Download to check", () => download("version", v.id), "ghost"), doer("Approve", async () => { await act("staff.version", { id: v.id, approve: true, note: "" }); render(); }, "", "Approve this version? Open the zip first: people will run it on their servers.")),
      form([{ k: "note", label: "Or say why not (the creator is told)", type: "textarea", rows: 2 }], "Reject", async x => { await act("staff.version", { id: v.id, approve: false, note: x.note }); render(); }))) : h("p", { class: "dim" }, "Nothing waiting."),
    h("h2", {}, "Reports (" + s.reports.length + ")"), table(["Addon", "By", "Reason", ""], s.reports.map(x => [h("a", { href: "#/addon/" + x.addon_id }, x.title || "(gone)"), x.by, h("span", { class: "pre" }, x.reason), doer("Done", async () => { await act("staff.report", { id: x.id }); render(); }, "ghost")]), "No open reports."),
    h("h2", {}, "Disputes (" + s.disputes.length + ")"), table(["About", "Amount", "Between", "Status", ""], s.disputes.map(d => [d.title || "(gone)", usd(d.amount), d.opener + " and " + d.other, tag(d.state), h("a", { href: "#/dispute/" + d.id }, "Open")]), "No open disputes."),
    h("h2", {}, "Money that needs a look (" + s.stuck.length + ")"), table(["What", "Amount", "Status", "Since"], s.stuck.map(x => [cap(x.kind) + " " + x.id, usd(x.amount), tag(x.state), when(x.updated)]), "Nothing stuck."),
    h("p", { class: "hint" }, "Settling means Stripe hasn't done its part yet (often: the creator's payouts aren't ready). It is tried again every 5 minutes."), doer("Try settlements now", async () => { await act("staff.tick"); render(); }, "ghost")];
};

PAGES.signin = async function () {
  const done = async r => { localStorage.setItem(KEY, r.token); await who(); const to = sessionStorage.getItem("gr-after") || "#/"; sessionStorage.removeItem("gr-after"); go(to.replace(/^#/, "") || "/"); };
  const out = [h("h1", {}, "Sign in"), h("p", { class: "dim" }, "Use your " + (CFG.name || "GameRoo") + " account: the same one as in the launcher."),
    form([{ k: "login", label: "Email or name", auto: "username", need: "Enter your email or name." }, { k: "password", label: "Password", type: "password", auto: "current-password", need: "Enter your password." }], "Sign in",
      async v => done(await api("POST", "/v1/auth/login", { login: v.login, password: v.password, label: "Addons site" })))];
  if (CFG.registration_open) out.push(h("h2", {}, "New here?"), form([{ k: "display_name", label: "Name", auto: "nickname" }, { k: "email", label: "Email", type: "email", auto: "email" }, { k: "password", label: "Password", type: "password", auto: "new-password", hint: "At least 10 characters." }], "Make an account",
    async v => done(await api("POST", "/v1/auth/register", { display_name: v.display_name, email: v.email, password: v.password, label: "Addons site" }))));
  return out;
};

// ---- frame ----
async function who() {
  ME = null;
  if (!token()) return;
  try { const m = await api("GET", "/v1/me"); const u = m.user || m; ME = { id: u.id, name: u.display_name, staff: u.role === "admin" || u.role === "super_admin" }; }
  catch (e) { if (e.status === 401) localStorage.removeItem(KEY); }
}
function frame(page) {
  const links = [["", "Browse"], ["requests", "Requests"], ["sell", "Sell"]];
  if (ME) links.push(["account", "Account"]);
  if (ME && ME.staff) links.push(["staff", "Staff"]);
  const on = { addon: "", creator: "", edit: "sell", request: "requests", "new-request": "requests", job: "account", dispute: "account" }[page];
  document.getElementById("nav").replaceChildren(...links.map(l => h("a", { href: "#/" + l[0], class: (on === undefined ? page : on) === l[0] ? "on" : "" }, l[1])));
  const side = [];
  const codes = ["USD"].concat(Object.keys(CFG.rates || {}));
  if (codes.length > 1) { const s = h("select", { "aria-label": "Show prices in", style: "width:auto;padding:6px 8px", on: { change: () => { CUR = s.value; localStorage.setItem("gr-cur", CUR); render(); } } }, codes.map(c => h("option", { value: c }, c))); s.value = codes.includes(CUR) ? CUR : "USD"; side.push(s); }
  if (ME) side.push(h("span", { class: "small dim" }, ME.name), h("button", { type: "button", class: "ghost", style: "height:34px", on: { click: async () => { try { await api("POST", "/v1/auth/logout", {}); } catch (_) {} localStorage.removeItem(KEY); ME = null; go("/"); } } }, "Sign out"));
  else side.push(h("a", { class: "btn", style: "height:34px", href: "#/signin" }, "Sign in"));
  document.getElementById("side").replaceChildren(...side);
}
let drawing = 0;
async function render() {
  const mine = ++drawing;
  const [page, ...args] = location.hash.replace(/^#\/?/, "").split("/").map(decodeURIComponent);
  const main = document.getElementById("main");
  frame(page);
  const f = PAGES[page];
  let kids;
  try { kids = f ? await f(...args) : [h("h1", {}, "Not found"), h("p", {}, h("a", { href: "#/" }, "Back to the addons"))]; }
  catch (e) {
    if (e.status === 401) return signedOut();
    kids = [h("h1", {}, e.status === 404 ? "Not found" : "That didn't work"), h("div", { class: "err" }, e.message), h("p", {}, h("a", { href: "#/" }, "Back to the addons"))];
  }
  if (mine !== drawing) return;
  main.replaceChildren(...[kids].flat(9).filter(k => k != null && k !== false));
  frame(page);
  window.scrollTo(0, 0);
}
window.addEventListener("hashchange", render);
(async () => {
  try { CFG = await get("config"); } catch (e) { document.getElementById("main").replaceChildren(h("div", { class: "err" }, "The marketplace can't be reached: " + e.message)); return; }
  await who();
  render();
})();
"####;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_escapes_its_name_and_loads_only_its_script() {
        let page = html("Roo <b>", "https://hub.example/?a=\"b\"");
        assert!(page.contains("Roo &lt;b&gt; <b>Addons</b>") && !page.contains("Roo <b>"));
        assert!(page.contains("href=\"https://hub.example/?a=&quot;b&quot;\""));
        assert_eq!(page.matches("<script").count(), 1);
        assert!(page.contains("<script src=\"/addons.js\"></script>"));
        // Nothing people wrote is ever put on the page as HTML.
        assert!(!JS.contains("innerHTML") && !JS.contains("document.write") && !JS.contains("eval("));
    }
}
