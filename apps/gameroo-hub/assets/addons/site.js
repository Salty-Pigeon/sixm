"use strict";
const KEY = "gameroo-addons-token";
const SYM = { USD: "$", AUD: "A$", NZD: "NZ$", CAD: "C$", GBP: "£", EUR: "€" };
let CFG = { rates: {}, categories: [] }, ME = null, CUR = localStorage.getItem("gr-cur") || "USD";
// What the front page is filtered by: kept while people look around.
const FILTER = { q: "", category: "", price: "", sort: "new" };
let HOME = null;
const NAME = () => CFG.name || "GameRoo";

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
// Line drawings, drawn for this site.
const ICON = {
  all: "M4 6h16M4 12h16M4 18h16",
  gamemode: "M6 21V4M6 5h12l-2.5 4 2.5 4H6",
  map: "M12 21s-6-5.6-6-10.2a6 6 0 1 1 12 0C18 15.400 12 21 12 21zM12 13a2.200 2.200 0 1 0 0-4.400 2.200 2.200 0 0 0 0 4.400z",
  vehicle: "M4 17v-4l2.200-5h11.600L20 13v4M4 17h16M6 17v2M18 17v2M7.500 13.500h.01M16.500 13.500h.01",
  weapon: "M12 3v4M12 17v4M3 12h4M17 12h4M12 16a4 4 0 1 0 0-8 4 4 0 0 0 0 8z",
  script: "M8 8l-4 4 4 4M16 8l4 4-4 4M13.500 5.500l-3 13",
  ui: "M4 5h16v14H4zM4 9.500h16M7 7.300h.01",
  tool: "M5 7h8M17 7h2M5 17h2M11 17h8M15 5v4M9 15v4",
  other: "M5 5h5v5H5zM14 5h5v5h-5zM5 14h5v5H5zM14 14h5v5h-5z",
  check: "M5 12.500l4.500 4.500L19 7",
  shield: "M12 3l7 3v6c0 4.200-3 7.300-7 9-4-1.700-7-4.800-7-9V6zM9 12l2.200 2.200L15 10",
  download: "M12 4v11M7 11l5 5 5-5M5 20h14",
  back: "M4 12a8 8 0 1 0 2.600-5.900M4 4v4.500h4.500",
  chat: "M5 5h14v10h-8l-5 4v-4H5z",
  coin: "M12 20a8 8 0 1 0 0-16 8 8 0 0 0 0 16zM12 7.500v9M14.500 9.800h-3.700a1.600 1.600 0 0 0 0 3.200h2.400a1.600 1.600 0 0 1 0 3.200H9.300",
  box: "M12 3l8 4.500v9L12 21l-8-4.500v-9zM4 7.500l8 4.500 8-4.500M12 12v9",
  search: "M11 18a7 7 0 1 0 0-14 7 7 0 0 0 0 14zM20 20l-4-4",
  mail: "M4 6h16v12H4zM4 7l8 6 8-6",
  book: "M5 4h10a3 3 0 0 1 3 3v13H8a3 3 0 0 1-3-3zM5 17a3 3 0 0 1 3-3h10",
};
const NS = "http://www.w3.org/2000/svg";
function icon(name, px) {
  const s = document.createElementNS(NS, "svg"), p = document.createElementNS(NS, "path");
  const set = { viewBox: "0 0 24 24", width: px || 20, height: px || 20, fill: "none", stroke: "currentColor", "stroke-width": "2", "stroke-linecap": "round", "stroke-linejoin": "round", "aria-hidden": "true" };
  for (const [k, v] of Object.entries(set)) s.setAttribute(k, v);
  p.setAttribute("d", ICON[name] || ICON.other);
  s.append(p);
  return s;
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
// The price in the currency the visitor chose, or "" when that is US dollars.
function rough(c) {
  const rate = CFG.rates[CUR];
  return CUR !== "USD" && rate ? (SYM[CUR] || CUR + " ") + (c / 100 * rate).toFixed(2) : "";
}
function money(c) {
  if (!c) return "Free";
  return rough(c) ? usd(c) + " (about " + rough(c) + ")" : usd(c);
}
const when = t => t ? new Date(t * 1000).toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" }) : "";
function left(t) {
  const s = t - Date.now() / 1000;
  if (s <= 0) return "any minute now";
  if (s < 3600) return "in " + Math.ceil(s / 60) + " min";
  if (s < 86400) return "in " + Math.ceil(s / 3600) + " h";
  return "in " + Math.ceil(s / 86400) + " days";
}
const one = r => (Math.round(r * 10) / 10).toFixed(1);
const stars = r => h("span", { class: "stars", role: "img", "aria-label": one(r) + " out of 5 stars" }, "★".repeat(Math.round(r)) + "☆".repeat(5 - Math.round(r)));
const size = n => n >= 1073741824 ? (n / 1073741824).toFixed(1) + " GB" : n >= 1048576 ? (n / 1048576).toFixed(n % 1048576 ? 1 : 0) + " MB" : Math.max(1, Math.round(n / 1024)) + " KB";
const many = (n, word, words) => n + " " + (n === 1 ? word : words || word + "s");
const go = hash => { if (location.hash === "#" + hash) render(); else location.hash = hash; };
const cap = s => s ? s[0].toUpperCase() + s.slice(1) : "";
const KIND = { gamemode: ["Gamemode", "Gamemodes"], map: ["Map", "Maps"], vehicle: ["Vehicle", "Vehicles"], weapon: ["Weapon", "Weapons"], script: ["Script", "Scripts"], ui: ["UI", "UI"], tool: ["Tool", "Tools"], other: ["Other", "Other"] };
const kind = (c, plural) => KIND[c] ? KIND[c][plural ? 1 : 0] : cap(c);
const STATES = {
  draft: ["Draft", ""], live: ["Live", "good"], hidden: ["Hidden", ""], removed: ["Removed by staff", "bad"], pending: ["Waiting for review", "warn"], rejected: ["Not approved", "bad"], expired: ["File removed", "bad"],
  paid: ["Held", "warn"], released: ["Paid out", "good"], refunded: ["Refunded", ""], split: ["Part refunded", ""], settling: ["Settling", "warn"], chargeback: ["Charged back", "bad"],
  open: ["Open", "good"], assigned: ["In progress", "warn"], done: ["Done", ""], closed: ["Closed", ""],
  sent: ["Waiting", "warn"], accepted: ["Accepted", "good"], declined: ["Not chosen", ""], withdrawn: ["Withdrawn", ""],
  unpaid: ["Waiting for payment", "warn"], working: ["Being made", "warn"], delivered: ["Delivered", "good"], cancelled: ["Cancelled", ""],
  offer: ["Offer made", "warn"], review: ["With staff", "warn"],
};
const tag = (state, free) => { const s = STATES[state] || [cap(state), ""]; return h("span", { class: "tag " + s[1] }, free && state === "released" ? "Owned" : s[0]); };

// Asks before something that can't be taken back. Cancel has the focus.
function sure(text, yes) {
  return new Promise(done => {
    const d = h("dialog", { class: "ask", "aria-labelledby": "ask-q" }, h("p", { id: "ask-q" }, text), h("div", { class: "row" },
      h("button", { type: "button", class: "ghost", on: { click: () => d.close("no") } }, "Cancel"),
      h("button", { type: "button", on: { click: () => d.close("yes") } }, yes || "Yes, go ahead")));
    d.addEventListener("close", () => { d.remove(); done(d.returnValue === "yes"); });
    document.body.append(d);
    d.showModal();
  });
}

// A form: `fields` are {k, label, type, value, hint, options, rows, need}. `send(values)` does it.
function form(fields, button, send, extra, cls) {
  const inputs = {}, errs = {};
  const general = h("div", { class: "err", hidden: true, role: "alert" });
  const rows = fields.map(f => {
    const id = "f-" + f.k + "-" + Math.random().toString(36).slice(2, 7);
    let input;
    const says = (f.hint ? id + "-h " : "") + id + "-e";
    if (f.type === "textarea") input = h("textarea", { id, rows: f.rows || 6, "aria-describedby": says }, f.value || "");
    else if (f.type === "select") { input = h("select", { id, "aria-describedby": says }, f.options.map(o => h("option", { value: o[0] }, o[1]))); input.value = f.value == null ? f.options[0][0] : f.value; }
    else if (f.type === "money") input = h("input", { id, type: "number", min: "0", step: "0.01", inputmode: "decimal", value: f.value ? (f.value / 100).toFixed(2) : "0", "aria-describedby": says });
    else if (f.type === "file") input = h("input", { id, type: "file", accept: f.accept, "aria-describedby": says });
    else input = h("input", { id, type: f.type || "text", value: f.value == null ? "" : f.value, autocomplete: f.auto || "off", "aria-describedby": says });
    inputs[f.k] = [input, f];
    errs[f.k] = h("div", { class: "err", id: id + "-e", hidden: true });
    return [h("label", { for: id }, f.label), input, f.hint && h("p", { class: "hint", id: id + "-h" }, f.hint), errs[f.k]];
  });
  const b = h("button", { type: "submit", class: cls || "" }, button);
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
// A button that does `f` and shows what went wrong beside it. `ask`: checked first.
function doer(label, f, cls, ask, yes) {
  const err = h("span", { class: "err", hidden: true, role: "alert" });
  const b = h("button", { type: "button", class: cls || "", on: { click: async () => {
    if (ask && !(await sure(ask, yes))) return;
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
const img = sha => h("img", { src: "/v1/market/img/" + sha, alt: "", loading: "lazy" });
// An addon's picture, or a drawing of its category when it has none.
const cover = (a, cls, px) => h("div", { class: "pic c-" + a.category + (cls ? " " + cls : "") }, a.cover ? img(a.cover) : h("span", { class: "blank" }, icon(a.category, px || 44)));
const cats = all => (all ? [["", "All categories"]] : []).concat(CFG.categories.map(c => [c, kind(c)]));
const head = (title, sub, ...side) => h("div", { class: "head" }, h("div", {}, h("h1", {}, title), sub ? h("p", { class: "dim" }, sub) : null), side);
const empty = (pic, title, text, ...more) => h("div", { class: "empty" }, icon(pic, 36), h("h3", {}, title), text ? h("p", {}, text) : null, more);
function table(heads, rows, none) {
  if (!rows.length) return typeof none === "string" ? h("div", { class: "empty plain" }, none) : none;
  return h("div", { class: "scroll" }, h("table", {}, h("thead", {}, h("tr", {}, heads.map(x => h("th", { scope: "col" }, x || h("span", { class: "sr" }, "Actions"))))), h("tbody", {}, rows.map(r => h("tr", {}, r.map((c, i) => h("td", { "data-th": heads[i] || null }, c)))))));
}
function addonCard(a) {
  return h("a", { class: "card", href: "#/addon/" + a.id },
    h("div", { class: "pic c-" + a.category }, a.cover ? img(a.cover) : h("span", { class: "blank" }, icon(a.category, 44)),
      h("span", { class: "pill" + (a.price ? "" : " free") }, !a.price ? "Free" : rough(a.price) ? usd(a.price) + " · ≈ " + rough(a.price) : usd(a.price))),
    h("div", { class: "in" }, h("div", { class: "eyebrow" }, kind(a.category)), h("h3", {}, a.title), h("p", { class: "sum" }, a.summary),
      h("div", { class: "meta" }, h("span", { class: "by" }, a.by),
        a.reviews ? h("span", { class: "rate" }, h("span", { "aria-hidden": "true" }, "★ " + one(a.rating)), h("span", { class: "sr" }, one(a.rating) + " out of 5 stars, " + many(a.reviews, "review"))) : null,
        h("span", {}, icon("download", 14), a.got, h("span", { class: "sr" }, " downloads")))));
}
const skeletons = n => Array.from({ length: n }, () => h("div", { class: "card", "aria-hidden": "true" }, h("div", { class: "pic sk" , style: "aspect-ratio:4/3;border-radius:0" }), h("div", { class: "in" }, h("div", { class: "sk", style: "height:14px;width:40%" }), h("div", { class: "sk", style: "height:20px;width:80%;margin-top:6px" }), h("div", { class: "sk", style: "height:14px;margin-top:6px" }))));

// ---- pages ----
const PAGES = Object.create(null);

PAGES[""] = async function () {
  const drawn = drawing;
  const all = (await get("addons", { sort: "popular" })).addons;
  const best = all[0];
  const list = h("div", { class: "grid" }), found = h("h2", { "aria-live": "polite", tabindex: "-1" }, "Addons");
  const hero = h("div", {});
  const clear = h("button", { type: "button", class: "ghost sm", hidden: true, on: { click: () => { FILTER.q = FILTER.category = FILTER.price = ""; document.getElementById("q").value = ""; load(); found.focus(); } } }, "Clear filters");
  const catBtn = c => h("button", { type: "button", class: "cat", "aria-pressed": "false", "data-c": c, on: { click: () => { FILTER.category = c; load(); } } }, icon(c || "all", 18), c ? kind(c, true) : "All addons");
  const cat = [""].concat(CFG.categories).map(catBtn);
  const price = [["", "Any price"], ["free", "Free"], ["paid", "Paid"]].map(p => h("label", { class: "opt" }, h("input", { type: "radio", name: "price", value: p[0], on: { change: () => { FILTER.price = p[0]; load(); } } }), p[1]));
  const sort = h("select", { "aria-label": "Sort by", on: { change: () => { FILTER.sort = sort.value; load(); } } }, [["new", "Newest"], ["popular", "Most downloaded"], ["top", "Best rated"]].map(o => h("option", { value: o[0] }, o[1])));
  let turn = 0;
  async function load() {
    const mine = ++turn, on = FILTER.q || FILTER.category || FILTER.price;
    for (const b of cat) b.setAttribute("aria-pressed", String(b.dataset.c === FILTER.category));
    for (const p of price) p.firstChild.checked = p.firstChild.value === FILTER.price;
    sort.value = FILTER.sort;
    clear.hidden = !on; hero.hidden = !!on;
    list.setAttribute("aria-busy", "true");
    list.replaceChildren(...skeletons(6));
    let r;
    try { r = await get("addons", FILTER); }
    catch (e) { if (mine === turn) { list.removeAttribute("aria-busy"); list.replaceChildren(h("div", { class: "err", style: "grid-column:1/-1" }, e.message)); } return; }
    if (mine !== turn) return;
    list.removeAttribute("aria-busy");
    const n = r.addons.length;
    found.textContent = FILTER.q ? many(n, "result") + " for \"" + FILTER.q + "\"" : FILTER.category ? kind(FILTER.category, true) + " (" + n + ")" : on ? many(n, "addon") : "All addons (" + n + ")";
    if (n) list.replaceChildren(...r.addons.map(addonCard));
    else if (on) list.replaceChildren(empty("search", "Nothing matches that", "Try other words or fewer filters. If it doesn't exist yet, you can ask a creator to make it.", h("div", { class: "row", style: "justify-content:center" }, h("button", { type: "button", class: "ghost", on: { click: () => clear.click() } }, "Clear filters"), h("a", { class: "btn", href: "#/new-request" }, "Ask for an addon"))));
    else list.replaceChildren(empty("box", "No addons yet", "Be the first to list one. Listing is free.", h("a", { class: "btn", href: "#/edit/new" }, "List an addon")));
  }
  if (drawn !== drawing) return [];
  HOME = load;
  document.getElementById("q").value = FILTER.q;
  if (best) hero.append(h("section", { class: "feat", "aria-label": "Featured addon" },
    h("div", { class: "txt" }, h("div", { class: "eyebrow" }, best.got ? "Most downloaded" : "New on " + NAME() + " Addons"), h("h2", {}, best.title), h("p", {}, best.summary),
      h("div", { class: "row" }, h("a", { class: "btn", href: "#/addon/" + best.id }, best.price ? "See it · " + usd(best.price) : "See it · Free"), h("span", { class: "dim small" }, "by " + best.by))),
    cover(best, "", 72)));
  else hero.append(h("section", { class: "feat" },
    h("div", { class: "txt" }, h("div", { class: "eyebrow" }, "Community marketplace"), h("h2", {}, "Addons for " + NAME() + " servers"), h("p", {}, "Gamemodes, maps, vehicles and scripts made by the community. Free and paid."),
      h("div", { class: "row" }, h("a", { class: "btn", href: "#/edit/new" }, "List an addon"), h("a", { class: "btn ghost", href: "#/help/selling" }, "How selling works"))),
    h("div", { class: "pic c-gamemode" }, h("span", { class: "blank" }, icon("box", 84)))));
  hero.append(h("ul", { class: "trust" },
    h("li", {}, icon("shield", 22), h("span", {}, h("b", {}, "Checked by staff"), "Every version is looked at before anyone can download it.")),
    CFG.paid ? h("li", {}, icon("back", 22), h("span", {}, h("b", {}, CFG.refund_days + "-day refunds"), "If a paid addon doesn't work, ask for your money back.")) : null,
    CFG.paid ? h("li", {}, icon("coin", 22), h("span", {}, h("b", {}, "Creators keep " + (100 - CFG.fee_percent) + "%"), "Most of what you pay goes to the person who made it.")) : h("li", {}, icon("coin", 22), h("span", {}, h("b", {}, "Free to use"), "Everything here is free for now. Paid addons open later."))));
  load();
  return [h("h1", { class: "sr" }, "Addons for " + NAME() + " servers"), hero, h("div", { class: "browse" },
    h("aside", { class: "filters", "aria-label": "Filters" }, h("div", { class: "eyebrow" }, "Category"), cat, h("div", { class: "eyebrow", id: "price-h" }, "Price"), h("div", { role: "radiogroup", "aria-labelledby": "price-h", class: "opts" }, price)),
    h("div", {}, h("div", { class: "found" }, found, clear, sort), list)),
    h("div", { class: "cta" },
      h("div", {}, icon("chat", 26), h("h2", {}, "Can't find what you need?"), h("p", {}, "Say what you want made and what you'd pay. Creators apply and you pick one. Your money is held until the work is delivered."), h("a", { class: "btn ghost", href: "#/requests" }, "See requests")),
      h("div", {}, icon("coin", 26), h("h2", {}, "Made something good?"), h("p", {}, "Listing is free." + (CFG.paid ? " On paid addons you keep " + (100 - CFG.fee_percent) + "% of every sale." : " Share it with every " + NAME() + " server.")), h("a", { class: "btn ghost", href: "#/help/selling" }, "Read the seller guide")))];
};

PAGES.addon = async function (id, flag) {
  const r = await get("addon", { id });
  const a = r.addon, mine = r.mine, p = mine.purchase;
  const out = [];
  if (flag === "paid" && !mine.owned) { out.push(h("div", { class: "ok", role: "status" }, "Thanks! Your payment is on its way. This page updates when it arrives.")); setTimeout(() => { if (location.hash === "#/addon/" + id + "/paid") render(true); }, 4000); }
  if (flag === "paid" && mine.owned) out.push(h("div", { class: "ok", role: "status" }, "Payment received. You can download it now."));
  if (a.state !== "live") out.push(h("div", { class: "note" }, mine.owner || mine.staff ? ["Only you and staff see this page: ", STATES[a.state] ? STATES[a.state][0] : a.state, a.note ? ". Staff wrote: " + a.note : "."]
    : a.state === "removed" ? "Staff removed this addon from the marketplace, so it can't be downloaded any more. You see this page because you got it." : "The creator has hidden this addon from the marketplace. You see this page because you have it, and you can still download it."));
  const buy = [];
  if (mine.owned || mine.owner || mine.staff) { if (a.version_id && (a.state !== "removed" || mine.owner || mine.staff)) buy.push(doer([icon("download", 18), "Download"], () => download("addon", a.id), "wide")); }
  else buy.push(doer(a.price ? "Buy for " + usd(a.price) : "Get it free", async () => { if (!need()) return; const d = await act("addon.get", { id: a.id }); if (d.url) location.href = d.url; else render(); }, "wide"));
  if (mine.owner) buy.push(h("a", { class: "btn ghost wide", href: "#/edit/" + a.id }, "Edit addon"));
  const now = r.versions.find(v => v.id === a.version_id);
  const check = t => h("li", {}, icon("check", 16), h("span", {}, t));
  const side = h("div", { class: "stick" },
    h("div", { class: "box buy" },
      h("div", { class: "amount" }, a.price ? usd(a.price) : "Free", a.price ? h("small", {}, "USD", rough(a.price) ? " · about " + rough(a.price) : "") : null),
      mine.owned && !mine.owner ? h("p", { class: "small", style: "margin:8px 0 0;color:var(--good)" }, "You have this addon.") : null,
      h("div", { style: "display:grid;gap:10px;margin-top:16px" }, buy),
      h("ul", { class: "checks" }, check("Checked by staff before it went live"), a.price ? check("Refund within " + CFG.refund_days + " days if it doesn't work") : null, a.price ? check("Paid safely through Stripe") : null, check("New versions are yours at no extra cost"))),
    p && p.amount > 0 ? h("div", { class: "box small" }, h("div", { class: "row" }, h("b", { class: "grow" }, "Your payment"), usd(p.amount), tag(p.state)),
      p.state === "paid" && !mine.dispute ? [h("p", { class: "hint", style: "margin:10px 0" }, "The refund window ends " + left(p.release_at) + "."), refundForm(a.id)] : null,
      mine.dispute ? h("p", { style: "margin:10px 0 0" }, h("a", { href: "#/dispute/" + mine.dispute }, "See the refund request")) : null) : null,
    h("div", { class: "box" }, h("dl", { class: "facts" },
      h("dt", {}, "Category"), h("dd", {}, kind(a.category)),
      now ? [h("dt", {}, "Version"), h("dd", {}, now.version), h("dt", {}, "Size"), h("dd", {}, size(now.size))] : null,
      h("dt", {}, "Updated"), h("dd", {}, when(a.updated)),
      h("dt", {}, "First listed"), h("dd", {}, when(a.created)),
      h("dt", {}, "Downloads"), h("dd", {}, a.got))),
    h("div", { class: "box who" }, h("span", { class: "ava big", "aria-hidden": "true" }, (a.by || "?")[0].toUpperCase()), h("div", {}, h("div", { class: "eyebrow" }, "Made by"), h("a", { href: "#/creator/" + a.creator }, h("b", {}, a.by)), h("div", { class: "small" }, h("a", { class: "dim", href: "#/creator/" + a.creator }, "See everything they made")))),
    token() && !mine.owner ? reportBox(a.id) : null,
    mine.staff ? h("div", { class: "box small", style: "margin-top:16px" }, h("h3", {}, "Staff"), a.state === "removed"
      ? doer("Put back", async () => { await act("staff.addon", { id: a.id, removed: false, note: "" }); render(); }, "ghost")
      : form([{ k: "note", label: "Why remove it (the creator is told)", type: "textarea", rows: 2 }], "Remove addon", async v => { await act("staff.addon", { id: a.id, removed: true, note: v.note }); render(); }, null, "danger")) : null);
  // The pictures: one big, the rest to pick from.
  const pics = (a.cover ? [a.cover] : []).concat(a.shots);
  let gallery = cover(a, "shot", 84);
  if (pics.length) {
    const big = h("a", { class: "pic shot c-" + a.category, href: "/v1/market/img/" + pics[0], target: "_blank", rel: "noopener", "aria-label": "Open the picture full size" }, h("img", { src: "/v1/market/img/" + pics[0], alt: "Picture of " + a.title }));
    const thumbs = pics.map((s, i) => h("button", { type: "button", "aria-pressed": String(i === 0), "aria-label": "Show picture " + (i + 1) + " of " + pics.length, on: { click: () => { big.href = "/v1/market/img/" + s; big.firstChild.src = "/v1/market/img/" + s; thumbs.forEach((t, j) => t.setAttribute("aria-pressed", String(i === j))); } } }, img(s)));
    gallery = [big, pics.length > 1 ? h("div", { class: "thumbs" }, thumbs) : null];
  }
  const body = h("div", {}, gallery,
    h("h2", {}, "About this addon"), h("p", { class: "pre" }, a.description || a.summary),
    h("h2", {}, "Versions"), r.versions.length ? h("div", { class: "box" }, r.versions.map(v => h("div", { class: "ver" },
      h("div", {}, h("b", {}, v.version), " ", v.state !== "live" ? tag(v.state) : v.id === a.version_id ? h("span", { class: "tag good" }, "Latest") : null, h("div", { class: "small dim" }, when(v.created), " · ", size(v.size))),
      h("div", { class: "grow" }, h("div", { class: "pre" }, v.notes || h("span", { class: "dim" }, "No notes.")), v.note ? h("div", { class: "small dim" }, "Staff: ", v.note) : null)))) : h("p", { class: "dim" }, "No version is approved yet."),
    h("h2", {}, "Reviews"), reviews(a, r));
  out.push(h("ol", { class: "crumbs", "aria-label": "You are here" }, h("li", {}, h("a", { href: "#/" }, "Addons")), h("li", {}, h("a", { href: "#/", on: { click: () => { FILTER.q = ""; FILTER.price = ""; FILTER.category = a.category; } } }, kind(a.category, true))), h("li", { "aria-current": "page" }, a.title)),
    h("h1", {}, a.title), h("p", { class: "lead" }, a.summary),
    h("p", { class: "row small dim", style: "margin:12px 0 0" }, a.reviews ? h("span", { class: "row", style: "gap:6px" }, stars(a.rating), h("b", { style: "color:var(--text)" }, one(a.rating)), "(" + many(a.reviews, "review") + ")") : h("span", {}, "No reviews yet"), h("span", {}, many(a.got, "download")), h("span", {}, "by ", h("a", { href: "#/creator/" + a.creator }, a.by))),
    h("div", { class: "cols" }, body, side));
  return out;
};
function refundForm(id) {
  const box = h("div", {});
  box.append(h("button", { type: "button", class: "ghost sm", on: { click: () => { box.replaceChildren(form([{ k: "reason", label: "What is wrong with it?", type: "textarea", rows: 3, hint: "The creator answers first. If you can't agree, staff decide." }], "Ask for a refund", async v => { const d = await act("addon.refund", { id, reason: v.reason }); go("/dispute/" + d.dispute); })); box.querySelector("textarea").focus(); } } }, "Ask for a refund"));
  return box;
}
function reportBox(id) {
  const box = h("div", { class: "small" });
  box.append(h("button", { type: "button", class: "link quiet", on: { click: () => { const f = form([{ k: "reason", label: "What is wrong with this addon?", type: "textarea", rows: 3, hint: "Staff read every report. See the content rules in Help." }], "Report to staff", async v => { await act("addon.report", { id, reason: v.reason }); box.replaceChildren(h("div", { class: "ok", role: "status" }, "Thanks. Staff will look at it.")); }); box.replaceChildren(f); f.querySelector("textarea").focus(); } } }, "Report this addon"));
  return box;
}
function reviews(a, r) {
  const mine = r.mine, uid = ME && ME.id, out = [];
  const own = r.reviews.find(x => x.user === uid);
  if (r.reviews.length && r.reviews.length === a.reviews) {
    const bars = [5, 4, 3, 2, 1].map(n => { const c = r.reviews.filter(x => x.rating === n).length; return [h("span", {}, n + (n === 1 ? " star" : " stars")), h("i", { "aria-hidden": "true" }, h("b", { style: "width:" + Math.round(c * 100 / r.reviews.length) + "%" })), h("span", {}, c)]; });
    out.push(h("div", { class: "box score" }, h("div", {}, h("div", { class: "n" }, one(a.rating)), stars(a.rating), h("div", { class: "small dim" }, many(a.reviews, "review"))), h("div", { class: "bars" }, bars)));
  }
  const mineForm = () => form([{ k: "rating", label: "Stars", type: "select", int: true, value: own ? String(own.rating) : "5", options: [5, 4, 3, 2, 1].map(x => [String(x), x + (x === 1 ? " star" : " stars")]) }, { k: "body", label: "What did you think?", type: "textarea", rows: 3, value: own ? own.body : "" }],
      own ? "Change review" : "Post review", async v => { await act("addon.review", { id: a.id, rating: v.rating, body: v.body }); render(); });
  if (mine.owned && !mine.owner) out.push(own ? h("details", { class: "box fold" }, h("summary", {}, "Change your review"), mineForm()) : h("div", { class: "box" }, h("h3", {}, "Write a review"), mineForm()));
  if (!r.reviews.length) out.push(h("p", { class: "dim" }, "No reviews yet. Only people who have the addon can review it."));
  for (const x of r.reviews) {
    out.push(h("div", { class: "box" }, h("div", { class: "row" }, h("span", { class: "ava", "aria-hidden": "true" }, (x.by || "?")[0].toUpperCase()), h("b", {}, x.by), stars(x.rating), h("span", { class: "dim small right" }, when(x.updated))), x.body ? h("p", { class: "pre", style: "margin:12px 0 0" }, x.body) : null,
      x.reply ? h("div", { class: "reply" }, h("div", { class: "eyebrow" }, "Reply from " + a.by), h("div", { class: "pre" }, x.reply)) : null,
      mine.owner && !x.reply ? form([{ k: "body", label: "Reply (once)", type: "textarea", rows: 2 }], "Reply", async v => { await act("addon.reply", { id: a.id, user: x.user, body: v.body }); render(); }) : null));
  }
  return out;
}

PAGES.creator = async function (id) {
  const c = await get("creator", { id });
  return [h("div", { class: "who", style: "margin-bottom:8px" }, h("span", { class: "ava big", "aria-hidden": "true" }, (c.name || "?")[0].toUpperCase()), h("div", {}, h("h1", { class: "tight" }, c.name), h("p", { class: "dim tight" }, many(c.addons.length, "addon"), " · ", c.jobs_done, c.jobs_done === 1 ? " job done" : " jobs done"))),
    c.bio ? h("p", { class: "pre lead", style: "margin-top:16px" }, c.bio) : null,
    h("h2", {}, "Addons"), c.addons.length ? h("div", { class: "grid" }, c.addons.map(addonCard)) : h("p", { class: "dim" }, "None yet."),
    h("h2", {}, "Job reviews"), c.job_reviews.length ? c.job_reviews.map(x => h("div", { class: "box" }, h("div", { class: "row" }, h("b", {}, x.by), stars(x.rating), h("span", { class: "dim small right" }, x.title)), x.review ? h("p", { class: "pre", style: "margin:10px 0 0" }, x.review) : null)) : h("p", { class: "dim" }, "None yet.")];
};

PAGES.sell = async function () {
  if (!need()) return [];
  const me = await get("me");
  return [head("Your addons", "Listing is free. " + (CFG.paid ? ME && ME.staff ? "You are staff: what your paid addons and jobs earn stays in " + NAME() + "'s own Stripe account, with no fee and no payout." : "On paid addons " + NAME() + " keeps " + CFG.fee_percent + "% and you get the rest, " + CFG.refund_days + " days after each sale." : "Paid addons open later: for now everything is free."), h("a", { class: "btn ghost", href: "#/help/selling" }, "Seller guide"), h("a", { class: "btn", href: "#/edit/new" }, "List an addon")),
    CFG.paid && !me.creator.ready && !(ME && ME.staff) ? h("div", { class: "note" }, "To charge for addons or take paid jobs, ", h("a", { href: "#/account/payouts" }, "set up payouts"), " first.") : null,
    table(["Addon", "Price", "Status", "Downloads", ""], me.addons.map(a => [h("a", { href: "#/addon/" + a.id }, h("b", {}, a.title)), money(a.price), h("span", { class: "row", style: "gap:6px" }, tag(a.state), a.pending ? tag("pending") : null), a.got, h("a", { class: "btn ghost sm", href: "#/edit/" + a.id }, "Edit")]),
      empty("box", "You haven't listed anything yet", "An addon needs a name, a few words about it and a .zip file. Staff check it, then it goes live.", h("a", { class: "btn", href: "#/edit/new" }, "List your first addon")))];
};

PAGES.edit = async function (id) {
  if (!need()) return [];
  const fresh = id === "new";
  const r = fresh ? null : await get("addon", { id });
  const a = fresh ? { price: 0 } : r.addon;
  if (!fresh && !r.mine.owner) throw new Error("That addon isn't yours.");
  const details = form([
    { k: "title", label: "Name", value: a.title },
    { k: "summary", label: "One line about it", type: "textarea", rows: 2, value: a.summary, hint: "Shown on the card. 10 to 160 characters." },
    { k: "category", label: "Category", type: "select", options: cats(false), value: a.category },
    { k: "price", label: "Price in US dollars (0 is free)", type: "money", value: a.price, hint: CFG.paid ? ME && ME.staff ? "A staff listing: each sale stays in " + NAME() + "'s Stripe account." : "You get " + (100 - CFG.fee_percent) + "% of each sale." : "Paid addons aren't open yet: leave it at 0." },
    { k: "description", label: "Description", type: "textarea", rows: 10, value: a.description, hint: "What it does, how to install it, what it needs." },
  ], fresh ? "Save and continue" : "Save", async v => { const d = await act("addon.save", Object.assign({ id: fresh ? 0 : a.id }, v)); if (fresh) go("/edit/" + d.id); else render(); });
  if (fresh) return [head("List an addon", "First the details, then the pictures and the file. Nothing is shown to anyone until staff approve the file."), h("div", { class: "box", style: "max-width:700px" }, details),
    h("p", { class: "small dim" }, "New to selling? Read the ", h("a", { href: "#/help/selling" }, "seller guide"), " and the ", h("a", { href: "#/help/content-rules" }, "content rules"), ".")];
  const pic = (kind, label) => form([{ k: "file", label, type: "file", accept: "image/png,image/jpeg,image/webp", need: "Choose a picture.", hint: "PNG, JPEG or WebP, at most 2 MB. 4:3 or 16:9 looks best." }], "Upload", async v => { await upload(kind, { id: a.id }, v.file); render(); }, null, "ghost");
  return [h("div", { class: "head" }, h("div", {}, h("h1", {}, a.title), h("p", { class: "tight" }, tag(a.state))), h("a", { class: "btn ghost", href: "#/addon/" + a.id }, "View page")),
    a.state === "draft" ? h("div", { class: "note" }, "This addon is a draft. Upload its file below: once staff approve it, it goes live.") : null,
    a.state === "removed" ? h("div", { class: "err" }, "Staff removed this addon. ", a.note) : null,
    h("h2", {}, "File"), table(["Version", "Added", "Size", "Status", ""], r.versions.map(v => [h("b", {}, v.version), when(v.created), size(v.size), [tag(v.state), v.note ? h("div", { class: "small dim" }, v.note) : null], doer("Download", () => download("version", v.id), "ghost sm")]), "No file yet."),
    h("div", { class: "box", style: "max-width:700px" }, h("h3", {}, r.versions.length ? "Upload a new version" : "Upload the file"), form([{ k: "file", label: "The addon, as a .zip", type: "file", accept: ".zip,application/zip", need: "Choose the .zip file.", hint: limit() + " Staff check every version before people can download it." },
      { k: "version", label: "Version", value: r.versions.length ? "" : "1.0.0", need: "Give it a version, like 1.0.0." }, { k: "notes", label: "What changed", type: "textarea", rows: 3 }],
      "Upload version", async (v, say) => { await sendZip("version", { id: a.id, version: v.version, notes: v.notes }, v.file, say); render(); })),
    h("h2", {}, "Pictures"), a.cover || a.shots.length ? h("div", { class: "grid", style: "margin-bottom:16px;grid-template-columns:repeat(auto-fill,minmax(150px,200px))" }, a.cover ? h("div", { class: "card" }, h("div", { class: "pic", style: "aspect-ratio:4/3" }, img(a.cover)), h("div", { class: "in small dim" }, "Cover")) : null,
      a.shots.map(s => h("div", { class: "card" }, h("div", { class: "pic", style: "aspect-ratio:4/3" }, img(s)), h("div", { class: "in" }, doer("Remove", async () => { await act("addon.shot.remove", { id: a.id, sha: s }); render(); }, "ghost sm"))))) : null,
    h("div", { class: "row top", style: "gap:16px" }, h("div", { class: "box grow", style: "min-width:260px" }, pic("cover", "Cover picture")), a.shots.length < 5 ? h("div", { class: "box grow", style: "min-width:260px" }, pic("shot", "Add a screenshot (" + a.shots.length + " of 5)")) : null),
    h("h2", {}, "Details"), h("div", { class: "box", style: "max-width:700px" }, details),
    a.version_id && a.state !== "removed" ? [h("h2", {}, "Visibility"), a.state === "hidden"
      ? doer("Show it again", async () => { await act("addon.state", { id: a.id, hidden: false }); render(); })
      : doer("Hide from the marketplace", async () => { await act("addon.state", { id: a.id, hidden: true }); render(); }, "ghost"), h("p", { class: "hint", style: "margin-top:10px" }, "People who already have it can still download it.")] : null];
};

PAGES.requests = async function () {
  const state = { category: "", state: "" };
  const list = h("div", { "aria-live": "polite" });
  let turn = 0;
  async function load() {
    const mine = ++turn, r = await get("requests", state);
    if (mine !== turn) return;
    list.replaceChildren(...(r.requests.length ? r.requests.map(q => h("a", { class: "card", style: "margin-bottom:14px", href: "#/request/" + q.id }, h("div", { class: "in", style: "padding:18px 20px;gap:8px" },
      h("div", { class: "row" }, h("h3", { class: "grow" }, q.title), q.state !== "open" ? tag(q.state) : null, h("span", { class: "tag " + (q.budget ? "warn" : "") }, q.budget ? "Budget " + money(q.budget) : "No budget")),
      h("p", { class: "sum" }, q.body), h("div", { class: "small dim" }, kind(q.category), " · by ", q.by, " · ", when(q.created), " · ", many(q.applications, "application"))))) : [empty("chat", "No requests here yet", "Need something that isn't in the marketplace? Describe it and creators can apply to make it.", h("a", { class: "btn", href: "#/new-request" }, "Ask for an addon"))]));
  }
  const pick = (k, label, options) => { const s = h("select", { "aria-label": label, style: "width:auto", on: { change: () => { state[k] = s.value; load().catch(e => list.replaceChildren(h("div", { class: "err" }, e.message))); } } }, options.map(o => h("option", { value: o[0] }, o[1]))); return s; };
  await load();
  return [head("Requests", "Say what you want made and what you'd pay. Creators apply, you pick one. Your money is held until the work is delivered.", h("a", { class: "btn", href: "#/new-request" }, "Ask for an addon")),
    h("div", { class: "row pick", style: "margin:0 0 20px" }, pick("category", "Category", cats(true)), pick("state", "Show", [["", "Open requests"], ["all", "All requests"]])), list];
};

PAGES["new-request"] = async function () {
  if (!need()) return [];
  return [head("Ask for an addon", "Creators see your request and apply with a price and a time. You only pay when you accept one."), h("div", { class: "box", style: "max-width:700px" }, form([
    { k: "title", label: "What do you want made?" },
    { k: "category", label: "Category", type: "select", options: cats(false) },
    { k: "budget", label: "Your budget in US dollars (0 if unpaid)", type: "money", hint: CFG.paid ? "Creators can offer a different price. You pay when you accept one." : "Paid jobs aren't open yet: leave it at 0." },
    { k: "body", label: "Describe it", type: "textarea", rows: 10, hint: "What it should do, what a finished job looks like, any deadline." },
  ], "Post request", async v => { const d = await act("request.save", v); go("/request/" + d.id); }))];
};

PAGES.request = async function (id) {
  const r = await get("request", { id });
  const q = r.request, uid = ME && ME.id, own = r.applications.find(x => x.creator === uid);
  const out = [h("ol", { class: "crumbs", "aria-label": "You are here" }, h("li", {}, h("a", { href: "#/requests" }, "Requests")), h("li", { "aria-current": "page" }, q.title)),
    h("div", { class: "head" }, h("div", {}, h("h1", {}, q.title), h("p", { class: "dim" }, kind(q.category), " · by ", h("a", { href: "#/creator/" + q.asker }, q.by), " · ", when(q.created))), tag(q.state), h("span", { class: "tag " + (q.budget ? "warn" : "") }, q.budget ? "Budget " + money(q.budget) : "No budget")),
    r.job ? h("div", { class: "ok" }, "This request became a job. ", h("a", { href: "#/job/" + r.job }, "Open the job")) : null, h("div", { class: "box pre" }, q.body)];
  if (r.mine.asker || r.mine.staff) {
    out.push(h("h2", {}, "Applications (" + r.count + ")"));
    if (!r.applications.length) out.push(h("p", { class: "dim" }, "Nobody has applied yet."));
    for (const p of r.applications) out.push(h("div", { class: "box" }, h("div", { class: "row" }, h("span", { class: "ava", "aria-hidden": "true" }, (p.by || "?")[0].toUpperCase()), h("a", { href: "#/creator/" + p.creator }, h("b", {}, p.by)), h("span", { class: "dim small" }, p.jobs_done, p.jobs_done === 1 ? " job done" : " jobs done"), h("span", { class: "price right" }, money(p.price)), h("span", {}, many(p.days, "day")), tag(p.state)),
      h("p", { class: "pre", style: "margin:12px 0" }, p.message),
      r.mine.asker && q.state === "open" && p.state === "sent" ? doer(p.price ? "Accept and pay " + usd(p.price) : "Accept", async () => { const d = await act("application.accept", { id: p.id }); if (d.url) location.href = d.url; else go("/job/" + d.job); }, "", p.price ? null : "Accept this application?", "Accept") : null));
    if (r.mine.asker && q.state === "open") out.push(doer("Close this request", async () => { await act("request.close", { id: q.id }); render(); }, "ghost", "Close this request? Nobody can apply after that.", "Close it"));
  } else {
    out.push(h("h2", {}, "Apply"), h("p", { class: "dim" }, r.count, r.count === 1 ? " creator has applied." : " creators have applied."));
    if (own) out.push(h("div", { class: "box" }, h("div", { class: "row" }, h("b", {}, "Your application"), h("span", { class: "price" }, money(own.price)), many(own.days, "day"), tag(own.state)), h("p", { class: "pre", style: "margin:12px 0" }, own.message),
      own.state === "sent" ? doer("Withdraw", async () => { await act("application.withdraw", { id: own.id }); render(); }, "ghost sm") : null));
    if (q.state === "open" && (!own || own.state === "sent" || own.state === "withdrawn")) out.push(token() ? h("div", { class: "box", style: "max-width:700px" }, form([
      { k: "price", label: "Your price in US dollars (0 if you'd do it free)", type: "money", value: own ? own.price : q.budget, hint: CFG.paid ? ME && ME.staff ? "Staff work: the payment stays in " + NAME() + "'s Stripe account." : "You get " + (100 - CFG.fee_percent) + "% when the job is released." : "Paid jobs aren't open yet." },
      { k: "days", label: "Days you need", type: "number", value: own ? own.days : 7 },
      { k: "message", label: "Why you", type: "textarea", rows: 5, value: own ? own.message : "", hint: "How you'd build it and what you've made before." },
    ], own ? "Change application" : "Apply", async v => { await act("apply", Object.assign({ request: q.id }, v)); render(); })) : h("a", { class: "btn", href: "#/signin", on: { click: () => sessionStorage.setItem("gr-after", location.hash) } }, "Sign in to apply"));
  }
  return out;
};

PAGES.job = async function (id, flag) {
  if (!need()) return [];
  const r = await get("job", { id });
  const j = r.job, m = r.mine, out = [];
  if (flag === "paid" && j.state === "unpaid") { out.push(h("div", { class: "ok", role: "status" }, "Thanks! Your payment is on its way. This page updates when it arrives.")); setTimeout(() => { if (location.hash === "#/job/" + id + "/paid") render(true); }, 4000); }
  out.push(h("ol", { class: "crumbs", "aria-label": "You are here" }, h("li", {}, h("a", { href: "#/account/jobs" }, "Your jobs")), h("li", { "aria-current": "page" }, j.title)),
    h("div", { class: "head" }, h("div", {}, h("h1", {}, j.title),
      h("p", { class: "dim" }, "Client ", h("a", { href: "#/creator/" + j.client_id }, j.client), " · Creator ", h("a", { href: "#/creator/" + j.creator_id }, j.creator), " · ", j.amount ? h("span", { class: "price" }, usd(j.amount)) : "Free job", " · ", h("a", { href: "#/request/" + j.request_id }, "The request"))), tag(j.state)));
  const fee = Math.floor(j.amount * j.fee_percent / 100);
  if (j.amount && m.creator && ["working", "delivered"].includes(j.state)) out.push(h("p", { class: "small dim" }, j.fee_percent >= 100 ? "Staff work: the payment stays in " + NAME() + "'s Stripe account when it is released." : "You get " + usd(j.amount - fee) + " when it is released (" + usd(fee) + " fee)."));
  if (j.dispute) out.push(h("div", { class: "note" }, "There is an open dispute on this job. ", h("a", { href: "#/dispute/" + j.dispute }, "Open it")));
  else if (r.last_dispute) out.push(h("p", { class: "small" }, h("a", { href: "#/dispute/" + r.last_dispute }, "See the closed dispute")));
  if (j.state === "unpaid") out.push(h("div", { class: "box" }, m.client ? [h("p", {}, "Pay " + usd(j.amount) + " to start the job. It is held, and only goes to the creator when you release it."),
    h("div", { class: "row" }, doer("Pay " + usd(j.amount), async () => { const d = await act("job.pay", { id: j.id }); location.href = d.url; }), doer("Cancel", async () => { await act("job.cancel", { id: j.id }); go("/request/" + j.request_id); }, "ghost"))] : h("p", {}, "Waiting for the client's payment. Don't start before it arrives.")));
  if (j.state === "working") out.push(h("div", { class: "box" }, h("p", {}, m.creator ? "The job is yours" + (j.amount ? " and the payment is held" : "") + ". Deliver the work below when it's done." : "The creator is working on it" + (j.amount ? ". Your payment is held until you release it." : "."))));
  if (j.name) out.push(h("div", { class: "box" }, h("h3", {}, "Delivery"), h("p", { class: "dim small" }, "Delivered ", when(j.delivered_at), " · ", j.name, " · ", size(j.size)), j.note ? h("p", { class: "pre" }, j.note) : null, doer([icon("download", 18), "Download"], () => download("delivery", j.id), "ghost")));
  if (j.state === "delivered" && !j.dispute) out.push(h("div", { class: "box" }, m.client ? [h("p", {}, j.amount ? "Check the work. Releasing sends the payment to the creator: it can't be undone. If you do nothing, it is released " + left(j.release_at) + "." : "Check the work, then mark the job done."),
    doer(j.amount ? "Release " + usd(j.amount) : "Mark done", async () => { await act("job.release", { id: j.id }); render(); }, "", j.amount ? "Release the payment to the creator? This can't be undone." : null, "Release it")] : h("p", {}, j.amount ? "Waiting for the client to release the payment. It is released by itself " + left(j.release_at) + "." : "Waiting for the client to mark it done.")));
  if (m.creator && ["working", "delivered"].includes(j.state)) out.push(h("h2", {}, j.name ? "Deliver again" : "Deliver"), h("div", { class: "box", style: "max-width:700px" }, form([
    { k: "file", label: "The work, as a .zip", type: "file", accept: ".zip,application/zip", need: "Choose the .zip file.", hint: limit() },
    { k: "note", label: "Note to the client", type: "textarea", rows: 4 }], "Deliver", async (v, say) => { await sendZip("delivery", { id: j.id, note: v.note }, v.file, say); render(); })));
  if (m.client && j.amount > 0 && ["working", "delivered"].includes(j.state) && !j.dispute) {
    const box = h("div", { style: "margin-top:24px" });
    box.append(h("button", { type: "button", class: "danger", on: { click: () => { box.replaceChildren(h("h2", {}, "Open a dispute"), h("p", { class: "dim" }, "The payment stays held. The creator has " + CFG.answer_days + " days to answer; if you can't agree, staff decide. ", h("a", { href: "#/help/refunds" }, "How disputes work")), form([{ k: "reason", label: "What went wrong?", type: "textarea", rows: 4 }], "Open dispute", async v => { const d = await act("job.dispute", { id: j.id, reason: v.reason }); go("/dispute/" + d.dispute); })); box.querySelector("textarea").focus(); } } }, "Something is wrong"));
    out.push(box);
  }
  if (["released", "split", "refunded"].includes(j.state)) out.push(h("div", { class: "box" }, h("p", {}, j.state === "refunded" ? "This job was refunded in full." : j.refunded ? usd(j.refunded) + " was refunded and the rest paid out." : j.amount ? "The payment was released to the creator." : "This job is done.")));
  if (j.rating) out.push(h("div", { class: "box" }, h("div", { class: "row" }, h("b", {}, j.client), stars(j.rating)), j.review ? h("p", { class: "pre", style: "margin:10px 0 0" }, j.review) : null));
  else if (m.client && ["released", "split"].includes(j.state)) out.push(h("h2", {}, "Review the creator"), h("div", { class: "box", style: "max-width:700px" }, form([{ k: "rating", label: "Stars", type: "select", int: true, value: "5", options: [5, 4, 3, 2, 1].map(x => [String(x), x + (x === 1 ? " star" : " stars")]) }, { k: "body", label: "How did it go?", type: "textarea", rows: 3 }], "Post review", async v => { await act("job.review", { id: j.id, rating: v.rating, body: v.body }); render(); })));
  return out;
};

PAGES.dispute = async function (id) {
  if (!need()) return [];
  const r = await get("dispute", { id });
  const d = r.dispute, m = r.mine, uid = ME && ME.id;
  const about = d.kind === "job" ? h("a", { href: "#/job/" + d.ref_id }, "the job \"" + (d.title || "(gone)") + "\"") : "the addon \"" + (d.title || "(gone)") + "\"";
  const out = [h("ol", { class: "crumbs", "aria-label": "You are here" }, h("li", {}, h("a", { href: "#/account/disputes" }, "Your disputes")), h("li", { "aria-current": "page" }, d.title || "(gone)")),
    h("div", { class: "head" }, h("div", {}, h("h1", {}, d.kind === "job" ? "Dispute" : "Refund request"),
      h("p", { class: "dim" }, d.opener, " about ", about, " · ", usd(d.amount), " · opened ", when(d.created))), tag(d.state))];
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
      d.state === "offer" ? doer("Accept " + d.offer + "% refund", async () => { await act("dispute.accept", { id: d.id }); render(); }, "", "Accept the offer? This closes the dispute.", "Accept it") : null,
      d.state === "offer" ? doer("Ask staff to decide", async () => { await act("dispute.escalate", { id: d.id }); render(); }, "ghost") : null,
      doer("Withdraw", async () => { await act("dispute.withdraw", { id: d.id }); render(); }, "ghost", "Withdraw? Nothing is refunded.", "Withdraw")));
    if (m.staff) out.push(h("h2", {}, "Staff decision"), form([{ k: "refund_percent", label: "Percent to refund (0 to 100)", type: "number", value: d.offer == null ? 50 : d.offer }, { k: "note", label: "Why (both sides read this)", type: "textarea", rows: 3 }], "Decide (final)", async v => { if (!(await sure("Decide " + v.refund_percent + "% refunded? This is final and moves the money.", "Decide"))) return; await act("staff.decide", { id: d.id, refund_percent: v.refund_percent, note: v.note }); render(); }, null, "danger"));
  }
  out.push(h("p", { class: "small dim", style: "margin-top:28px" }, h("a", { href: "#/help/refunds" }, "How refunds and disputes work")));
  return out;
};

PAGES.account = async function (tab) {
  if (!need()) return [];
  tab = tab || "purchases";
  const me = await get("me");
  const tabs = [["purchases", "Purchases"], ["jobs", "Jobs"], ["requests", "Requests"], ["sales", "Sales"], ["disputes", "Disputes"], ["payouts", "Payouts"]];
  const out = [h("div", { class: "who" }, h("span", { class: "ava big", "aria-hidden": "true" }, (me.name || "?")[0].toUpperCase()), h("div", {}, h("h1", { class: "tight" }, me.name), h("a", { class: "small dim", href: "#/creator/" + me.id }, "See your public page"))),
    h("div", { class: "tabs", role: "navigation", "aria-label": "Account" }, tabs.map(t => h("a", { href: "#/account/" + t[0], class: t[0] === tab ? "on" : "", "aria-current": t[0] === tab ? "page" : null }, t[1])))];
  if (tab === "purchases") out.push(table(["Addon", "Paid", "Status", "When", ""], me.purchases.map(p => [h("a", { href: "#/addon/" + p.addon_id }, h("b", {}, p.title || "(gone)")), money(p.amount), tag(p.state, !p.amount), when(p.created), ["paid", "released", "split", "settling"].includes(p.state) ? doer("Download", () => download("addon", p.addon_id), "ghost sm") : null]),
    empty("box", "You haven't got any addons yet", "Free and paid addons you get show up here, ready to download again.", h("a", { class: "btn", href: "#/" }, "Browse addons"))));
  if (tab === "jobs") out.push(table(["Job", "You are", "Amount", "Status", "When"], me.jobs.map(j => [h("a", { href: "#/job/" + j.id }, h("b", {}, j.title || "(gone)")), j.client_id === me.id ? "Client" : "Creator", j.amount ? usd(j.amount) : "Free", h("span", { class: "row", style: "gap:6px" }, tag(j.state), j.dispute ? tag("review") : null), when(j.created)]),
    empty("chat", "No jobs yet", "A job starts when a request's owner accepts an application.", h("a", { class: "btn ghost", href: "#/requests" }, "See requests"))));
  if (tab === "requests") out.push(h("h2", { style: "margin-top:0" }, "Your requests"), table(["Request", "Budget", "Status", "When"], me.requests.map(q => [h("a", { href: "#/request/" + q.id }, h("b", {}, q.title)), money(q.budget), tag(q.state), when(q.created)]), "You haven't asked for anything."),
    h("h2", {}, "Your applications"), table(["Request", "Your price", "Days", "Status"], me.applications.map(p => [h("a", { href: "#/request/" + p.request_id }, h("b", {}, p.title || "(gone)")), money(p.price), p.days, tag(p.state)]), "You haven't applied to anything."));
  if (tab === "sales") out.push(h("div", { class: "row", style: "margin-bottom:18px" }, h("div", { class: "stat" }, h("span", { class: "dim small" }, "Held for you"), h("b", {}, usd(me.creator.pending))), h("div", { class: "stat" }, h("span", { class: "dim small" }, "Paid out"), h("b", {}, usd(me.creator.paid_out)))),
    table(["Addon", "Paid", "Your part", "Status", "When"], me.sales.map(p => [h("a", { href: "#/addon/" + p.addon_id }, h("b", {}, p.title || "(gone)")), usd(p.amount), usd(Math.floor((p.amount - p.refunded) * (100 - p.fee_percent) / 100)), [tag(p.state), p.state === "paid" ? h("div", { class: "small dim" }, "paid out " + left(p.release_at)) : null], when(p.created)]), "No sales yet."));
  if (tab === "disputes") out.push(table(["About", "Amount", "You are", "Status", ""], me.disputes.map(d => [h("b", {}, d.title || "(gone)"), usd(d.amount), d.opener_id === me.id ? "Asking" : "Answering", tag(d.state), h("a", { class: "btn ghost sm", href: "#/dispute/" + d.id }, "Open")]), "No disputes. Good."));
  if (tab === "payouts") {
    const box = h("div", { class: "box", "aria-live": "polite" }, h("p", { class: "dim" }, "Checking..."));
    out.push(h("p", { class: "dim", style: "max-width:68ch" }, CFG.paid ? "You are paid through Stripe, straight to your bank. Stripe asks who you are once; " + NAME() + " never sees your bank details." : "Payments aren't open yet. You can still list free addons."), box,
      h("h2", {}, "About you"), h("div", { class: "box", style: "max-width:700px" }, form([{ k: "bio", label: "Shown on your creator page", type: "textarea", rows: 4, value: me.creator.bio }], "Save", async v => { await act("bio.save", v); render(); })));
    if (CFG.paid) act("payouts.refresh").then(s => {
      const start = label => doer(label, async () => { const d = await act("payouts.connect"); location.href = d.url; });
      if (s.ready) box.replaceChildren(h("div", { class: "row" }, tag("live"), h("b", {}, "Payouts are set up.")), h("p", { class: "dim small", style: "margin:10px 0 0" }, "You can charge for addons and take paid jobs."));
      else if (s.account) box.replaceChildren(h("p", {}, s.details_submitted ? "Stripe is still checking your details. This can take a day or two." : "Stripe needs a few more details before it can pay you."), start("Continue with Stripe"));
      else box.replaceChildren(h("p", {}, "Set up payouts to charge for addons and take paid jobs."), start("Set up payouts"));
    }).catch(e => box.replaceChildren(h("div", { class: "err" }, e.message)));
    else box.remove();
  }
  return out;
};

PAGES.staff = async function () {
  if (!need()) return [];
  const s = await get("staff"), u = s.usage || {};
  // What VirusTotal made of a version's file.
  const scan = v => {
    const link = h("a", { href: "https://www.virustotal.com/gui/file/" + v.sha256, target: "_blank", rel: "noopener noreferrer" }, "Open on VirusTotal");
    const again = doer("Scan again", async () => { await act("staff.rescan", { id: v.id }); render(); }, "ghost sm");
    if (!CFG.scans) return h("div", { class: "note small" }, "Virus scan: no scanner is set up on this hub.");
    if (v.scan === "done") {
      const bad = v.malicious + v.suspicious, all = bad + v.harmless + v.undetected;
      return h("div", { class: (bad ? "err" : "ok") + " small" }, h("b", {}, "Virus scan: " + (bad ? bad + " of " + all + " scanners flag this file" : "clean, " + all + " scanners")),
        bad ? " (" + v.malicious + " malicious, " + v.suspicious + " suspicious)" : "", " · checked ", when(v.checked), " · ", link);
    }
    if (v.scan === "toobig") return h("div", { class: "note small" }, "Virus scan: too big for VirusTotal (650 MB at most). Check it by hand.");
    if (v.scan === "failed") return h("div", { class: "err small" }, "Virus scan: VirusTotal gave no result. ", again);
    return h("div", { class: "note small" }, v.scan === "sent" ? "Virus scan: sent to VirusTotal, waiting for its result." : "Virus scan: waiting its turn (a few minutes).");
  };
  return [head("Staff", null),
    h("div", { class: "row", style: "margin-bottom:8px" }, h("div", { class: "stat" }, h("span", { class: "dim small" }, "Waiting for review"), h("b", {}, size(u.pending || 0))), h("div", { class: "stat" }, h("span", { class: "dim small" }, "Approved and delivered"), h("b", {}, size(u.kept || 0))),
      u.free != null ? h("div", { class: "stat" }, h("span", { class: "dim small" }, "Disk free"), h("b", {}, size(u.free))) : null),
    u.free != null ? h("p", { class: "hint" }, size(u.reserve || 0) + " is always kept free: when an upload needs the room, the biggest waiting files are removed first.") : null,
    h("h2", {}, "Versions waiting (" + s.versions.length + ")"), s.versions.length ? s.versions.map(v => h("div", { class: "box" }, h("div", { class: "row" }, h("a", { href: "#/addon/" + v.addon_id }, h("b", {}, v.title)), "version " + v.version, h("span", { class: "dim small" }, "by ", v.by, " · ", v.name, " · ", size(v.size), " · ", money(v.price))),
      v.notes ? h("p", { class: "pre small", style: "margin:10px 0" }, v.notes) : null, scan(v), h("div", { class: "row", style: "margin:10px 0" }, doer("Download to check", () => download("version", v.id), "ghost"), doer("Approve", async () => { await act("staff.version", { id: v.id, approve: true, note: "" }); render(); }, v.scan === "done" && v.malicious + v.suspicious ? "ghost" : "", "Approve this version? Open the zip first: people will run it on their servers.", "Approve")),
      form([{ k: "note", label: "Or say why not (the creator is told)", type: "textarea", rows: 2 }], "Reject", async x => { await act("staff.version", { id: v.id, approve: false, note: x.note }); render(); }, null, "danger"))) : h("div", { class: "empty plain" }, "Nothing waiting."),
    h("h2", {}, "Reports (" + s.reports.length + ")"), table(["Addon", "By", "Reason", ""], s.reports.map(x => [h("a", { href: "#/addon/" + x.addon_id }, x.title || "(gone)"), x.by, h("span", { class: "pre" }, x.reason), doer("Done", async () => { await act("staff.report", { id: x.id }); render(); }, "ghost sm")]), "No open reports."),
    h("h2", {}, "Disputes (" + s.disputes.length + ")"), table(["About", "Amount", "Between", "Status", ""], s.disputes.map(d => [d.title || "(gone)", usd(d.amount), d.opener + " and " + d.other, tag(d.state), h("a", { class: "btn ghost sm", href: "#/dispute/" + d.id }, "Open")]), "No open disputes."),
    h("h2", {}, "Money that needs a look (" + s.stuck.length + ")"), table(["What", "Amount", "Status", "Since"], s.stuck.map(x => [cap(x.kind) + " " + x.id, usd(x.amount), tag(x.state), when(x.updated)]), "Nothing stuck."),
    h("p", { class: "hint", style: "margin-bottom:12px" }, "Settling means Stripe hasn't done its part yet (often: the creator's payouts aren't ready). It is tried again every 5 minutes."), doer("Try settlements now", async () => { await act("staff.tick"); render(); }, "ghost")];
};

PAGES.signin = async function () {
  // A refused sign-in is an answer to show, not a session that ended.
  const post = (path, body) => api("POST", path, body).catch(e => { if (e.status === 401) e.status = 400; throw e; });
  const done = async r => { localStorage.setItem(KEY, r.token); await who(); const to = sessionStorage.getItem("gr-after") || "#/"; sessionStorage.removeItem("gr-after"); go(to.replace(/^#/, "") || "/"); };
  const lost = h("div", {});
  if (CFG.email) lost.append(h("button", { type: "button", class: "link", on: { click: () => { const f = form([{ k: "email", label: "Your account's email", type: "email", auto: "email", need: "Enter your email." }], "Send reset link",
    async v => { await post("/v1/auth/forgot", { email: v.email }); lost.replaceChildren(h("div", { class: "ok", role: "status" }, "If that email has an account, a reset link is on its way. It works for a short time.")); }); lost.replaceChildren(h("h3", { style: "margin-top:8px" }, "Reset your password"), f); f.querySelector("input").focus(); } } }, "Forgot your password?"));
  const terms = CFG.legal ? h("p", { class: "hint", style: "margin-top:12px" }, "By making an account you agree to the ", h("a", { href: "#/help/terms" }, "terms"), " and the ", h("a", { href: "#/help/privacy" }, "privacy policy"), ".") : null;
  return [h("h1", {}, "Sign in"), h("p", { class: "lead" }, "Use your " + NAME() + " account: the same one as in the launcher."),
    h("div", { class: "duo" },
      h("div", { class: "box" }, h("h2", {}, "Welcome back"), form([{ k: "login", label: "Email or name", auto: "username", need: "Enter your email or name." }, { k: "password", label: "Password", type: "password", auto: "current-password", need: "Enter your password." }], "Sign in",
        async v => done(await post("/v1/auth/login", { login: v.login, password: v.password, label: "Addons site" }))), h("div", { style: "margin-top:16px" }, lost)),
      CFG.registration_open ? h("div", { class: "box" }, h("h2", {}, "New here?"), h("p", { class: "dim small" }, "One account works here and in the launcher."), form([{ k: "display_name", label: "Name", auto: "nickname", hint: "Shown on your addons and reviews." }, { k: "email", label: "Email", type: "email", auto: "email" }, { k: "password", label: "Password", type: "password", auto: "new-password", hint: "At least 10 characters." }], "Make an account",
        async v => done(await post("/v1/auth/register", { display_name: v.display_name, email: v.email, password: v.password, label: "Addons site" })), null, "ghost"), terms) : null)];
};

// ---- help ----
const HELP = [["", "Questions and answers"], ["buying", "How buying works"], ["refunds", "Refunds and disputes"], ["selling", "Seller guide"], ["content-rules", "Content rules"], ["about", "About"], ["contact", "Contact support"]];
const LEGAL = [["terms", "Terms of use"], ["privacy", "Privacy"], ["seller-agreement", "Seller agreement"]];
// The policy pages are drafts until the hub's settings say they are final: until then only staff see them.
const legal = () => !!(CFG.legal || (ME && ME.staff));
const DOCS = {};
// Fills the `{tokens}` in help text from this hub's own settings.
function fill(s) {
  const t = { name: NAME(), fee: CFG.fee_percent, keep: 100 - CFG.fee_percent, refund_days: CFG.refund_days, release_days: CFG.release_days, answer_days: CFG.answer_days, offer_days: CFG.offer_days,
    max_file: size(CFG.max_file_mib * 1048576), min_price: usd(CFG.min_price), max_addon_price: usd(CFG.max_addon_price), max_job_price: usd(CFG.max_job_price) };
  s = String(s).replace(/\{([a-z_]+)\}/g, (all, k) => t[k] == null ? all : t[k]);
  return CFG.support_email ? s.split("[CONTACT EMAIL]").join(CFG.support_email) : s;
}
// Help text with its `[words](#/page)` links made real. Everything else stays text.
function rich(s) {
  s = fill(s);
  const out = [], re = /\[([^\]]+)\]\((#\/[^)\s]*)\)/g;
  let at = 0, m;
  while ((m = re.exec(s))) {
    if (m.index > at) out.push(s.slice(at, m.index));
    const slug = m[2].startsWith("#/help/") ? m[2].slice(7) : null;
    out.push(LEGAL.some(l => l[0] === slug) && !legal() ? m[1] : h("a", { href: m[2] }, m[1]));
    at = re.lastIndex;
  }
  if (at < s.length) out.push(s.slice(at));
  return out;
}
function contact() {
  if (!CFG.support_email) return h("div", { class: "box" }, h("h3", {}, "Email"), h("p", { class: "dim" }, "A support address is being set up. Until it is here, use the refund, dispute and report tools described above: they reach staff directly."));
  return h("div", { class: "box" }, h("h3", {}, "Email us"), h("p", { class: "dim" }, "Write to ", h("b", { style: "color:var(--text)" }, CFG.support_email), ". Say which account, addon or job it is about."), h("a", { class: "btn", href: "mailto:" + CFG.support_email }, icon("mail", 18), "Email support"));
}
const blocks = list => list.map(b => b.p != null ? h("p", {}, rich(b.p)) : b.ul ? h("ul", {}, b.ul.map(x => h("li", {}, rich(x)))) : b.ol ? h("ol", {}, b.ol.map(x => h("li", {}, rich(x)))) : b.note != null ? h("div", { class: "note" }, rich(b.note)) : b.contact ? contact() : null);

PAGES.help = async function (slug) {
  slug = slug || "";
  const policy = LEGAL.some(l => l[0] === slug);
  if (!(policy ? legal() : HELP.some(l => l[0] === slug))) { const e = new Error("There is no help page with that name."); e.status = 404; throw e; }
  const file = slug || "faq";
  if (!DOCS[file]) DOCS[file] = await api("GET", "/addons-doc/" + file);
  const d = DOCS[file];
  const link = l => h("a", { href: "#/help" + (l[0] ? "/" + l[0] : ""), class: l[0] === slug ? "on" : "", "aria-current": l[0] === slug ? "page" : null }, l[1]);
  const side = h("nav", { class: "helpnav", "aria-label": "Help pages" }, h("div", { class: "eyebrow" }, "Help"), HELP.map(link), legal() ? [h("div", { class: "eyebrow" }, "Policies"), LEGAL.map(link)] : null);
  let body;
  if (d.topics) {
    const groups = d.topics.map(t => {
      const items = t.items.map(i => ({ el: h("details", { class: "qa" }, h("summary", {}, fill(i.q)), h("div", { class: "ans" }, h("p", {}, rich(i.a)))), text: fill(i.q + " " + i.a).replace(/\]\(#\/[^)]*\)/g, " ").toLowerCase() }));
      return { sec: h("section", {}, h("h2", {}, t.name), items.map(i => i.el)), items };
    });
    const none = h("div", { hidden: true, role: "status", style: "margin-top:24px" }, empty("search", "No answer matches that", "Try other words, or write to us.", h("a", { class: "btn ghost", href: "#/help/contact" }, "Contact support")));
    const box = h("input", { type: "search", placeholder: "Search the answers", "aria-label": "Search the answers", style: "max-width:520px;margin-top:20px", on: { input: () => {
      const q = box.value.trim().toLowerCase();
      let any = false;
      for (const g of groups) { let n = 0; for (const i of g.items) { const on = !q || i.text.includes(q); i.el.hidden = !on; if (q.length > 2 && on) i.el.open = true; if (on) n++; } g.sec.hidden = !n; any = any || n > 0; }
      none.hidden = any;
    } } });
    const guide = (to, pic, title, text) => h("a", { href: "#/help/" + to }, icon(pic, 24), h("b", {}, title), text);
    body = h("div", { class: "doc" }, h("h1", {}, "How can we help?"), h("p", { class: "lead" }, "Answers about buying, selling, refunds and your account on " + NAME() + " Addons."), box,
      h("div", { class: "guides" }, guide("buying", "box", "Buying", "Getting, paying for and downloading addons."), guide("refunds", "back", "Refunds", "Getting money back, and how disputes are settled."), guide("selling", "coin", "Selling", "Listing, review, prices and getting paid."), guide("contact", "mail", "Contact", "Which route to use for which problem.")),
      groups.map(g => g.sec), none);
  } else {
    const secs = d.sections.map(s => h("section", { tabindex: "-1" }, h("h2", {}, fill(s.h)), blocks(s.blocks)));
    body = h("article", { class: "doc" },
      policy && !CFG.legal ? h("div", { class: "note" }, "This page is a draft and the site only links it for staff. It has gaps in [SQUARE BRACKETS] and has not been checked by a lawyer.") : null,
      h("h1", {}, fill(d.title)), d.intro ? h("p", { class: "lead" }, rich(d.intro)) : null,
      d.sections.length > 3 ? h("div", { class: "toc" }, h("div", { class: "eyebrow" }, "On this page"), d.sections.map((s, i) => h("button", { type: "button", class: "link", on: { click: () => { secs[i].scrollIntoView(); secs[i].focus({ preventScroll: true }); } } }, fill(s.h)))) : null,
      secs,
      slug !== "contact" ? h("div", { class: "box", style: "margin-top:44px" }, h("h3", {}, "Still stuck?"), h("p", { class: "dim" }, "Look through the ", h("a", { href: "#/help" }, "questions and answers"), " or ", h("a", { href: "#/help/contact" }, "contact support"), ".")) : null);
  }
  return [h("div", { class: "help" }, side, body)];
};

// ---- frame ----
async function who() {
  ME = null;
  if (!token()) return;
  try { const m = await api("GET", "/v1/me"); const u = m.user || m; ME = { id: u.id, name: u.display_name, staff: u.role === "admin" || u.role === "super_admin" }; }
  catch (e) { if (e.status === 401) localStorage.removeItem(KEY); }
}
function frame(page) {
  const links = [["", "Browse"], ["requests", "Requests"], ["sell", "Sell"], ["help", "Help"]];
  if (ME && ME.staff) links.push(["staff", "Staff"]);
  const on = { addon: "", creator: "", edit: "sell", request: "requests", "new-request": "requests", job: "account", dispute: "account" }[page];
  const at = on === undefined ? page : on;
  document.getElementById("nav").replaceChildren(...links.map(l => h("a", { href: "#/" + l[0], class: at === l[0] ? "on" : "", "aria-current": at === l[0] ? "page" : null }, l[1])));
  const side = [];
  const codes = ["USD"].concat(Object.keys(CFG.rates || {}));
  if (codes.length > 1) { const s = h("select", { "aria-label": "Show prices in", on: { change: () => { CUR = s.value; localStorage.setItem("gr-cur", CUR); render(true).then(() => { const n = document.querySelector("#side select"); if (n) n.focus(); }); } } }, codes.map(c => h("option", { value: c }, c))); s.value = codes.includes(CUR) ? CUR : "USD"; side.push(s); }
  if (ME) side.push(h("a", { class: "me", href: "#/account", title: "Your account" }, h("span", { class: "ava", "aria-hidden": "true" }, (ME.name || "?")[0].toUpperCase()), h("span", {}, ME.name)),
    h("button", { type: "button", class: "ghost sm", on: { click: async () => { try { await api("POST", "/v1/auth/logout", {}); } catch (_) {} localStorage.removeItem(KEY); ME = null; go("/"); } } }, "Sign out"));
  else if (page !== "signin") side.push(h("a", { class: "btn sm", href: "#/signin", on: { click: () => sessionStorage.setItem("gr-after", location.hash) } }, "Sign in"));
  document.getElementById("side").replaceChildren(...side);
  const col = (title, list) => h("div", {}, h("div", { class: "eyebrow" }, title), list.map(l => h("a", { href: l[0] }, l[1])));
  document.getElementById("foot").replaceChildren(
    h("div", {}, h("a", { class: "brand", href: "#/" }, NAME() + " ", h("b", {}, "Addons")), h("p", {}, "Gamemodes, maps, vehicles and scripts for " + NAME() + " servers, made by the community.")),
    col("Marketplace", [["#/", "Browse addons"], ["#/requests", "Requests"], ["#/sell", "Sell an addon"], ["#/account", "Your account"]]),
    col("Help", [["#/help", "Questions and answers"], ["#/help/buying", "How buying works"], ["#/help/refunds", "Refunds and disputes"], ["#/help/selling", "Seller guide"], ["#/help/contact", "Contact support"]]),
    col("About", [["#/help/about", "About " + NAME() + " Addons"], ["#/help/content-rules", "Content rules"]].concat(legal() ? LEGAL.map(l => ["#/help/" + l[0], l[1]]) : [])));
}
let drawing = 0, first = true;
// `quiet`: a redraw nobody asked for, which leaves the scroll and the focus alone.
async function render(quiet) {
  quiet = quiet === true;
  const mine = ++drawing;
  const [page, ...args] = location.hash.replace(/^#\/?/, "").split("/").map(decodeURIComponent);
  const main = document.getElementById("main");
  HOME = null;
  frame(page);
  const f = PAGES[page];
  // A page that takes a while shows that it is coming.
  const wait = setTimeout(() => { if (mine === drawing && !quiet) main.replaceChildren(h("div", { class: "sk", style: "height:44px;max-width:420px;margin-bottom:18px" }), h("div", { class: "sk", style: "height:18px;max-width:640px;margin-bottom:28px" }), h("div", { class: "sk", style: "height:320px" }), h("p", { class: "sr", role: "status" }, "Loading")); }, 250);
  let kids;
  const back = h("p", {}, h("a", { class: "btn ghost", href: "#/" }, "Back to the addons"));
  try { kids = f ? await f(...args) : [h("h1", { class: "sr" }, "Page not found"), empty("search", "Page not found", "That address doesn't lead anywhere.", h("a", { class: "btn", href: "#/" }, "Browse addons"))]; }
  catch (e) {
    clearTimeout(wait);
    if (e.status === 401) return signedOut();
    kids = e.status === 404 ? [h("h1", { class: "sr" }, "Not found"), empty("search", "Not found", e.message, h("a", { class: "btn", href: "#/" }, "Browse addons"))] : [h("h1", {}, "That didn't work"), h("div", { class: "err", role: "alert" }, e.message), back];
  }
  clearTimeout(wait);
  if (mine !== drawing) return;
  main.replaceChildren(...[kids].flat(9).filter(k => k != null && k !== false));
  frame(page);
  const title = main.querySelector("h1");
  document.title = (title && page ? title.textContent + " · " : "") + NAME() + " Addons";
  if (!quiet) {
    window.scrollTo(0, 0);
    // Keyboard and screen reader users land on the new page, not on the link they left.
    if (!first) main.focus({ preventScroll: true });
  }
  first = false;
}
window.addEventListener("hashchange", () => render());
(async () => {
  const main = document.getElementById("main"), q = document.getElementById("q");
  document.getElementById("skip").addEventListener("click", ev => { ev.preventDefault(); main.focus(); });
  let timer;
  const find = now => { clearTimeout(timer); timer = setTimeout(() => { FILTER.q = q.value.trim(); if (HOME) HOME(); else if (now) go("/"); }, now ? 0 : 250); };
  q.addEventListener("input", () => { if (HOME) find(false); });
  document.getElementById("find").addEventListener("submit", ev => { ev.preventDefault(); find(true); });
  try { CFG = await get("config"); } catch (e) { main.replaceChildren(h("div", { class: "err", role: "alert" }, "The marketplace can't be reached: " + e.message)); return; }
  await who();
  render();
})();
