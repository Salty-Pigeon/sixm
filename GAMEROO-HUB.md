# GameRoo hub

One small web service that the GameRoo launcher talks to. It does these things:

1. **Server list.** It shows only the official servers, with live status.
2. **Updates.** It delivers the launcher, `sixm.dll`, `sixm-server.exe`, and content such as the `forge` resource.
3. **Accounts**, which are optional: a display name, an email and a password, linked to the player's SixM key.
4. Later, it will host shared maps. That is the reason for a real service and not static files.

It lives in `apps/gameroo-hub`, a single binary. `crates/gameroo-channel` holds the format both sides share.

## Design principles for the Hub, Addons and launcher

- Lead with the next action. On the homepage that is downloading the launcher. Keep browsing addons visible alongside it. On a phone, put the download first. In the launcher, keep Play primary and give Addons its own tab.
- Keep the same wordmark and order for Hub and Addons. Mark the active destination with an underline and `aria-current`. Keep search, requests and selling inside the marketplace.
- Use gold for the primary action, selection and focus. Use text alongside status colors. Use an 8 px spacing scale and align section edges. The web uses Sora headings and Manrope body text. The launcher keeps its native type and control sizes.
- Keep the unsigned download warning visible. Put the checksum, scan and source links under **Verify this download**. Keep the download and marketplace links usable without scripts.
- The web palette and navigation live in `apps/gameroo-hub/assets/common.css`. Match the launcher's color constants in `apps/sixm-launcher/src/gui.rs` when changing them. Check keyboard focus, long account names and widths from 320 px to desktop.
- The homepage uses `addons.public_url` when enabled. The launcher opens `/addons?from=launcher` on its own hub, which redirects to the same marketplace or back home when disabled. The marketplace uses the email or supporter public URL for its Hub link when available.

## Trust: the release key signs everything that matters

The hub is online, so it can be broken into. The release key is not: it is
`%USERPROFILE%\.gameroo-release\release.key`, the same key that signs `update.json` today.

Everything a launcher installs, and the list of official servers, is in one **channel manifest**
signed with that key. The launcher checks it against `RELEASE_KEY` and refuses anything else.

A hub that has been taken over can only:
- withhold updates;
- hold back the latest manifest, which shows as stale;
- hide a server.

It cannot:
- push code;
- add a server;
- send players to an impostor. The game checks the certificate fingerprint on connect, and the signed manifest supplies that fingerprint.

Rollback protection:
- Every manifest has a `seq`.
- The launcher remembers the highest one it has accepted and never takes a lower one.
- The hub does the same when a new manifest is published.

## Channel manifest: `gameroo-channel` v1

`manifest.json`, which is UTF-8 JSON and signed as exact bytes. `manifest.sig` holds the Ed25519 signature of those bytes, in hex, made with `larp_net::Identity`, exactly like `update.sig`.

```json
{
  "format": "gameroo-channel",
  "version": 1,
  "channel": "stable",
  "seq": 7,
  "published": 1765700000,
  "notes": "Forge: snapping fixes",
  "launcher": { "release": 3, "file": { "name": "GameRoo-Launcher.exe", "sha256": "…", "size": 123 } },
  "package":  { "file": { "name": "GameRoo-Launcher.exe", "sha256": "…", "size": 123 } },
  "client":   { "release": 18801, "file": { "name": "sixm.dll", "sha256": "…", "size": 123 } },
  "server":   { "release": 18801, "file": { "name": "sixm-server.exe", "sha256": "…", "size": 123 } },
  "resources": {
    "forge": { "version": "2026.12.14-1", "file": { "name": "forge.zip", "sha256": "…", "size": 123 } }
  },
  "servers": [
    { "key": "<64 hex>", "name": "GameRoo EU", "region": "EU", "join": "play.example.net:30120",
      "fingerprint": "<64 hex>" }
  ]
}
```

### Fields

- Every part is optional, except `format`, `version`, `channel`, `seq` and `published`.
- Unknown fields are ignored, so v1 launchers keep working when fields are added.
- `channel`: `[a-z0-9-]{1,32}`. The launcher asks for `stable`. A tester can switch to another channel in the Developer settings.
- `launcher.release` is a plain counter, `LAUNCHER_RELEASE` in the launcher. The launcher replaces itself when the counter is higher.
- `client.release` is the existing `RELEASE` number (`BUILD * 100 + FORK_RELEASE`). It is written to the same `.sixm-launcher-state.json` the GitHub path writes.
- `package` is the file a new player downloads from the hub's front page: the launcher alone (`GameRoo-Launcher.exe`), or a zip of it.
- `resources.<name>`:
  - `<name>` is `[a-z0-9_]{1,32}`;
  - the file is a zip of the resource folder's contents.
- `servers` is the official list:
  - `key` is the server's identity key, which is what signs its heartbeats;
  - `join` and `fingerprint` are the fallback address and certificate, used when there is no live heartbeat;
  - `region` is optional;
  - at most 64 servers.

### Limits

`gameroo-channel` refuses a manifest that breaks any of these:
- the manifest is at most 256 KiB;
- keys, hashes and fingerprints are 64 lower-case hex digits;
- `notes` is at most 2000 characters, with no control characters except new lines;
- a server's `name` is 1 to 48 characters and its `region` 1 to 32, both trimmed, with no control characters;
- `join` is `host:port` or `[v6]:port`, and the port is 1 to 65535;
- a server key appears only once;
- there are at most 64 resources, and a resource's `version` is `[A-Za-z0-9._+-]{1,64}`;
- a file's `size` is at most 1 GiB.

### Files

- A file is served at `GET /v1/files/<sha256>`, content-addressed and immutable.
- `name` is only for the download's filename and the launcher's log. Allowed characters are `[A-Za-z0-9._-]`, up to 64.

### Resource zips

- Paths are relative and use `/`.
- Each path segment matches `[A-Za-z0-9._-]+`, and no segment is `.` or `..`.
- No absolute paths or drive letters, and no symlinks.
- The zip never contains a top-level `data/`. That folder holds the player's maps and is never shipped or overwritten.
- Limits: at most 4096 entries, 64 MiB unpacked and 16 MiB per file.
- Both the packer and the unpacker enforce these rules.

Windows needs a few more rules, which both sides also enforce:
- No segment ends in `.`.
- No segment is a device name (`con`, `nul`, `com1` and so on).
- No two paths differ only in case.
- No path is both a file and a folder.

The unpacker also:
- takes only stored or deflated entries, and nothing encrypted;
- counts the bytes it really unpacks, not only the sizes the zip declares;
- unpacks into a folder beside the destination, then swaps that folder into place.

## Hub HTTP API

Public:

| | |
|---|---|
| `GET /` | Front page: name, download button (the `stable` package), server list |
| `GET /download` | The `stable` channel's `package` file, `Content-Disposition: attachment` |
| `GET /v1/health` | `{"ok":true}` |
| `GET /v1/channel/<name>/manifest.json` · `manifest.sig` | The live manifest; `ETag`, `Cache-Control: no-cache` |
| `GET /v1/files/<sha256>` | A file; `Cache-Control: public, max-age=31536000, immutable` |
| `GET /v1/servers` | Live listings of allowed servers, each with its signed `payload` and `sig` |
| `GET /api/servers` | The same list, upstream `sixm-list` shape (for `mod sixm site <hub>`) |
| `POST /api/heartbeat` | Upstream heartbeat protocol (`larp_net::list`), so `sixm-server --list <hub>` works unchanged |

Heartbeats follow the same rules as `apps/sixm-list`:
- signed by the key they name;
- clock within 300 s;
- an older heartbeat is refused (409), and at most one every 10 s per key (429);
- a server stays listed for 120 s after its last heartbeat;
- `gone` removes it at once. Its time is kept, so an older heartbeat can't be replayed to list the server again.

An entry in `/v1/servers` has:
- the cleaned listing fields (`name`, `description`, `tags`, `address`, `port`, `players`, `max_players`, `fingerprint`, `version`);
- `join`, `key` and `seen`;
- `payload` and `sig`, exactly as the server sent them.

`gameroo_channel::verify_live` reads the listing from the signed `payload`, not from the hub's copy. `join` is signed only when the server gave an `address`. Otherwise it is the address the hub saw, and the signed `fingerprint` still pins the server.

`/api/servers` is the same list without `payload` and `sig`.

Two differences from `sixm-list`:
- **Only allowed keys are listed.** Allowed keys are those in any live channel's `servers`, plus `extra_server_keys` in `hub.toml`. Any other key gets 403.
- **Listings are kept in memory.** They expire in 2 minutes anyway.

The address is the heartbeat's `address` if it has one. Otherwise it is the peer's address. `X-Forwarded-For` is read only from a `trusted_proxy`.

Admin requests need `Authorization: Bearer <token>`. The hub keeps only the token's SHA-256, in `hub.toml`.

| | |
|---|---|
| `PUT /v1/admin/files/<sha256>` | Upload a file. Refused if the body's hash differs. At most `max_file_mib` |
| `PUT /v1/admin/channel/<name>` | Body `{"manifest":"<exact json text>","sig":"<hex>"}` |

The hub checks a published manifest before it goes live:
- the signature, against `release_key` in `hub.toml`;
- that `format` and `version` are right and `channel` matches the URL;
- that `seq` is higher than the live one;
- that every file it names is already uploaded.

Then it swaps it in atomically and keeps the old one in `history/`.

Status codes for admin requests:

| | |
|---|---|
| 401 | No token, or the wrong one |
| 403 | The signature is wrong |
| 409 | `seq` is not higher than the live one, or a file isn't uploaded yet |
| 400 | Anything else is wrong, such as the channel not matching the URL |
| 413 | The body is too big |

A file upload answers `201` when the file is stored and `200` when the hub already has it.

Rate limits are per IP (an IPv6 /64 counts as one address): separate token buckets for reads, heartbeats, admin requests, account changes (sign-in and the like) and new accounts. Request bodies are capped.

### Accounts

Accounts are optional. Anyone can play without one, and the launcher never makes Play wait for one. Each account is linked to the player's SixM key. Official game servers look the key up when a player joins and keep the player's progress (level, credits, items) on the hub under the account (see [Game servers](#game-servers)). A player with no linked key plays as a guest, and a guest's progress isn't kept.

Rules (`gameroo_channel::account`; the hub enforces them and the launcher checks them as the player types):
- **Display name**: 3 to 20 characters, trimmed. Allowed are ASCII letters, digits, single spaces, `_`, `-` and `.`, with at least one letter or digit. Case doesn't count for uniqueness (`display_key` is the lower-case form). Reserved names, such as `admin`, `gameroo`, `moderator`, `staff`, `support`, `system` and `server`, are refused, whatever their case or punctuation. So is any name starting with `admin`, `gameroo`, `moderator`, `official`, `staff` or `support`.
- **Email**: only its shape is checked, and it is at most 254 characters. It is stored in lower case and is unique. It is not verified. Nothing is sent to it unless the hub is set up to send email ([Email](#email)): then it gets password reset links and supporter receipts, and nothing else.
- **Password**: 10 to 128 characters. It can't be the email, the part before the `@`, or the display name, in any case. It can't be one of a short built-in list of the most common passwords, or one character repeated.

Sessions:
- A session token is 32 random bytes, base64url, 43 characters.
- The token is given out once. The hub keeps only its SHA-256.
- It is sent as `Authorization: Bearer <token>`.
- A session ends 90 days after it was last used.

All bodies and answers are JSON, and bodies are at most 4 KiB. An error is `{"error": "...", "field": "..."}`. `field` is there when the error is about one field: `display_name`, `email`, `password`, `current`, `new`, `token`, `key`, `challenge` or `sig`.

| | |
|---|---|
| `POST /v1/auth/register` | `{display_name, email, password, label?}` → `201 {token, user}`. `403` when registration is closed, `409` if the name or email is taken |
| `POST /v1/auth/login` | `{login, password, label?}`, where `login` is the email or the display name, in any case → `{token, user}` |
| `POST /v1/auth/logout` | Ends the current session |
| `POST /v1/auth/forgot` | `{email}` → `{ok}`. Emails a password reset link to the account with that email. The answer is the same when there is no such account. `404` when the hub sends no email ([Email](#email)) |
| `POST /v1/auth/reset` | `{token, new}` → `{ok}`. `token` is the one in a reset link. Sets the password and ends every session. `400` with `field: "token"` when the link has run out or was used |
| `GET /v1/me` | `{id, display_name, email, created, level, tier, tier_bonus, supporter_tiers, supporter, next_tier_level, linked_keys: [{key, linked}], staff_servers: [key]}`. Tiers and supporters are explained below. `staff_servers` is the hub's `extra_server_keys` for an admin or super admin, and empty for everyone else |
| `POST /v1/me/supporter/checkout` | `{quantity}` (1 to 100) → `{url}`: the Stripe page where the account pays. `404` when the hub takes no payments, `502` when Stripe can't be reached |
| `POST /v1/me/display-name` | `{display_name}` → the account, as in `/v1/me` |
| `POST /v1/me/password` | `{current, new}` → `{ok, sessions_ended}`. Every other session of the account ends. A wrong `current` is `403`, not `401` |
| `GET /v1/me/key-challenge` | `{challenge, expires}`. One open challenge per account, for 5 minutes, used once |
| `POST /v1/me/keys` | `{key, challenge, sig}` → the account. `sig` is the SixM identity's signature (`larp_net::Identity::sign_hex`) of `gameroo-link-key\n<user id>\n<challenge>` |
| `DELETE /v1/me/keys/<key>` | Unlinks one of the account's keys → the account. `404` if this account doesn't hold it. Game servers then treat that key as a guest |
| `GET /v1/players/<key>` | Public: `{"display_name": ...}`, or `404` if the key isn't linked or its account is disabled. Never the email |

`user` is the same object as `GET /v1/me`. `label` is a short note kept with the session, such as `GameRoo Launcher`.

Tiers:
- An account earns one tier for every 10 levels, up to tier 10 at level 100. The level is the one in its game progress (1 if it has none).
- Staff can give an account bonus tiers on top, 0 to 20: `tier_bonus`.
- Each supporter payment adds bought tiers, with no upper limit that a player will meet: `supporter_tiers`.
- `tier` is the three added together.
- `next_tier_level` is the level that earns the next tier, or `null` at level 100 and above.

Signing in:
- A wrong password and an unknown account get the same answer: `401 Wrong email/name or password.`
- For an unknown account the password is still checked, against a dummy hash, so both take about as long.
- A disabled account gets `403`, but only when the password is right.
- Failures are counted per login, whether or not the account exists. Five are free. After that the login waits 1 s, then 2 s, 4 s and so on, up to 15 minutes, and is answered `429` with `Retry-After` until then. A success clears the count.
- A wrong `current` password on `/v1/me/password` is throttled the same way, per account.
- One password check runs at a time for a login. A second sign-in for it sent meanwhile gets `429`, so requests sent together get no extra guesses.
- An address (or IPv6 /64) with 30 wrong passwords, at any accounts, waits the same doubling way.

Password hashes:
- argon2id (19 MiB, 2 passes, 1 lane), kept as PHC strings.
- A hash made with other settings is made again at the next sign-in.
- At most 4 hashes are worked out at once. Up to 32 requests wait for one, for at most 10 s; the rest get `503` and `Retry-After`.

Linking a SixM key:
- The signed message names the account and the purpose, so a signature can't be reused for another account or taken for something else the key signs.
- A key belongs to one account. Proving it again from another account moves it there, because whoever holds the key file is the player.
- An account holds at most 8 keys.

Status codes: `400` for bad input, `401` for no session or one that has ended, `403` as above, `404` when `accounts = false` in `hub.toml`, `409` for a taken name or email or a stale challenge, `413` for a body that is too big, and `429` for too many tries.

Per IP:
- sign-ins and account changes: 30 a minute, 20 at once;
- new accounts: 12 an hour, 5 at once.

### Supporters

With a `[supporter]` table in `hub.toml`, a signed-in player can pay to support the hub. Each one bought gives the account bought tiers (1), for the price set there (500 cents, `usd`). A hub can also give credits with each one (`credits`, none unless set). A player may buy as many as they like, up to 100 in one payment.

How a payment goes:
- The launcher's account panel and the website's account card both have a **Support** button. It asks `POST /v1/me/supporter/checkout` and opens the `url` it gets in the browser.
- That page is Stripe Checkout. The hub never sees a card, and sends Stripe only the account's id, never its name or email.
- Stripe then calls `POST /v1/stripe/webhook`. The hub checks the `Stripe-Signature` header against the webhook's signing secret, and takes events at most 5 minutes old.
- On `checkout.session.completed` or `checkout.session.async_payment_succeeded` with `payment_status: paid`, the account gets its tiers, and its credits if the hub gives any. Each checkout is counted once, however often Stripe tells of it.
- On `charge.refunded` (a full refund) or `charge.dispute.created`, what that payment gave is taken back, never below 0. A part refund changes nothing.
- Stripe sends the payer back to `/supporter/thanks` or `/supporter/cancelled`.

`supporter` in `/v1/me` is `{price_cents, currency, tiers, credits, max_quantity}`, or `null` when the hub takes no payments. Credits reach a player in a game when their server next saves, as with credits from staff.

Setting it up in Stripe: make a webhook endpoint for `https://<hub>/v1/stripe/webhook` with the four events above, and put its signing secret and an API key in `hub.toml`. A restricted key that may only write Checkout Sessions is enough. For the marketplace's direct sales, make a second endpoint that listens to events on connected accounts, for `https://<hub>/v1/stripe/connect`, with the same four events and `account.updated`; its signing secret is `stripe_connect_secret` in `[addons]`.

Each payment is a row in the `purchases` table of `accounts.db` (schema step 7): the checkout, the payment, the account, what it gave, the amount and whether it was refunded. The rows stay when an account is deleted.

### Email

With an `[email]` table in `hub.toml`, the hub sends mail through [Postmark](https://postmarkapp.com). Without one it sends none, and the routes below answer `404`. It sends three messages, as plain text, each only to the account's own address:

- **A password reset link**, when someone asks for one with the account's email (`POST /v1/auth/forgot`, or *Forgot your password?* on the hub page).
- **A note that the password changed**, after a reset link was used.
- **A supporter's receipt**, when a payment comes through ([Supporters](#supporters)): the amount, what it gave and the payment's reference.

How a reset works:

- The link is `https://<hub>/reset#<token>`. The token is after the `#`, so a browser never sends it in an address and no web server or proxy logs it. The page's script reads it and posts it with the new password to `POST /v1/auth/reset`.
- A link works for one hour, and once. Using it ends every session of the account and every other link sent to it.
- The hub keeps only a hash of each token, in the `password_resets` table of `accounts.db` (schema step 8).
- Asking never says whether an account exists: the answer is the same, and the mail goes out after it.
- An account is sent one link in two minutes and five a day. One address (or IPv6 /64) may ask five times at once and twelve times an hour, then gets `429`.
- A disabled account is sent nothing.

Mail is sent after the answer, on its own. If Postmark is down, the hub's log says which message didn't go (by account id, never the address); a reset is asked for again, and a payment stands without its receipt.

Setting it up in Postmark: verify the sender's domain (its DKIM and Return-Path DNS records), and put the server's API token and the sender's address in `hub.toml`.

### Addons

Sellers verify a Discord account in Account > Discord before staff approve a version, before restoring a listing or when applying for a job. Drafts remain available. This verifies access to a Discord account only. The ID stays private and can link to one seller. To configure the bot, supply a systemd service credential with `LoadCredential=discord-seller:/etc/gameroo-secrets/discord-seller` and keep the source file readable by root only. The bot profile and support invite in the marketplace site must match your community.

The signed-in endpoints `discord.start` and `discord.check` under `/v1/market/` issue a 15-minute code and check the bot's ten most recent direct messages with the specified Discord user. The hub stores the link and verification time, clears the used code and does not store message history.

With an `[addons]` table in `hub.toml`, the hub is also an addons marketplace: a site where people list addons (gamemodes, maps, vehicles, scripts) free or for a price, and where people ask for an addon to be made and creators apply for the job. It uses the hub's accounts. Without the table every route below answers `404`.

The site is one page (`/addons`, and `/` for requests that come to the `[addons]` address). Its script draws everything from the routes below and puts what people wrote on the page as text, never as HTML. Its style and script are `apps/gameroo-hub/assets/addons/`, its two typefaces `assets/fonts/` (see the notice there), and the words of its help pages `content/addons/` (one JSON file a page: text, lists and notes, with `{tokens}` the script fills from this hub's settings). The help pages are at `#/help`. The terms, privacy and seller agreement pages are drafts: only staff see them until `legal = true`. The contact page shows `support_email`.

How it works:

- **Listing.** A creator makes a listing, then uploads its file (a zip) as a version. Every version, staff's own included, is public only after staff (an admin or super admin) approved it; staff download it first. A newer upload replaces one still waiting. Staff can remove a listing, and people can report one.
- **Files.** A zip is sent in pieces of at most 16 MiB and written straight to the disk, so its size isn't held in memory or stopped by a proxy's body limit. A creator's file is at most `max_file_mib`; staff's own files have no limit. A download uses a link that works for one minute (`file.ticket`), so the browser saves the file itself.
- **Virus scans.** With `virustotal_key` set, each waiting version is looked up on VirusTotal by its sha256. A file VirusTotal doesn't know is sent to it (under its sha256, not its name; files over 650 MiB can't be). Staff see the result beside the version: how many scanners flag it, and a link to the report. A result is kept by sha256, so it outlives the file. Sending a file to VirusTotal shares it with VirusTotal and its partners.
- **Disk room.** `reserve_gib` of the data disk is always left free. Nothing is removed on a timer. When an upload would cut into the reserve, the versions still waiting for staff lose their files, the biggest first, until it fits: their scans stay, their creators are told, and the same file can be sent again. If that isn't enough the upload is refused (507). Approved files and deliveries are never removed. Files nothing names any more (versions rejected or replaced) are deleted every few minutes.
- **Getting.** A signed-in account gets a free addon with one click. A paid one is bought through Stripe Checkout; the hub gives it only when Stripe says, in the signed webhook, that the money came. Only an account that has an addon can download or review it (one review each, and one reply from the creator).
- **Requests and jobs.** A request has a budget. A creator applies with a price, a number of days and a message; only the asker reads applications. Accepting one makes a job and, if it has a price, sends the asker to pay. The creator delivers a zip; the client releases the payment, or it is released by itself 5 days after delivery.
- **Money.** Payments are in US dollars and go to the hub's own Stripe account (the one in `[supporter]`). A staff member's addons and jobs are the hub's own: staff need no payout account to charge, no fee is taken, and the whole payment stays in the hub's Stripe account (what counts is the seller's role when the payment is made). An addon's payment is released as soon as it is paid; a job's is held until the client releases it. On release the creator's part goes to their own Stripe account (Stripe Connect; they set it up from the site, and Stripe checks who they are) and the hub keeps `fee_percent`. The fee is only taken on what is released, never on what is refunded.
- **Direct sales.** With `stripe_connect_secret` set, a creator's addon is paid for on the creator's own Stripe account instead (a direct charge): the creator is the seller, Stripe's fees, refunds and chargebacks are theirs, and the hub's `fee_percent` is the payment's application fee. Stripe tells the hub of it at `POST /v1/stripe/connect`, and the hub counts a payment only when it came from the account of the addon's own creator. A full refund or a chargeback there takes the addon from the buyer, and on a full refund the hub gives its fee back. `account.updated` keeps what each account can do up to date: taking payments (to sell addons) and being paid by the hub (for jobs). Staff listings and jobs are paid to the hub's account as before.
- **Crypto.** With `oxapay_merchant_key`, an addon can also be paid for in crypto through OxaPay: the hub makes an OxaPay invoice in US dollars (the buyer picks the coin, OxaPay turns it into USDT in the hub's OxaPay balance) and gives the addon when OxaPay's signed callback at `POST /v1/crypto/oxapay` says it was paid and OxaPay's own record of the payment agrees. The creator's part stays on the hub's books (`mk_crypto_payouts`) and, with `oxapay_payout_key`, is sent to the USDT address they set once `crypto_payout_usd` is owed, the network's fee taken off. A creator with only an address can charge for addons, paid in crypto only. A payout is a row before it is asked for and only one per creator is in flight: one OxaPay never answered stays "needs a check" until staff mark it sent or not sent. Jobs are not paid in crypto.
- **Disputes.** A client can open one on a job before its release; the money stays held. Addon sales have none: a refund is made in Stripe, by the creator for a direct sale, and otherwise by hand in the hub's account (refund the payment, reverse the transfer). The creator has 3 days to offer a refund of 0 to 100 percent, and silence refunds everything. The opener accepts the offer or asks staff, whose decision is final. An offer nobody answers in 5 days stands.
- **Safety.** A row is `settling` from the decision until Stripe has done its part, and each Stripe call that moves money carries an idempotency key made from the row's id: a failed call is tried again every 5 minutes and never done twice. A payment charged back at the bank is frozen and shown to staff. Nothing about an account but its id goes to Stripe.
- **Email.** With `[email]`, the people concerned are told of sales, applications, deliveries, disputes, decisions and payouts.

While `paid` is off (the default) every price must be 0 and Stripe is never called.

| Route | What it does |
|---|---|
| `GET /addons`, `GET /addons.js` | The site and its script |
| `GET /addons-font/{name}`, `GET /addons-doc/{slug}` | The site's typefaces, and one help page as JSON |
| `GET /v1/market/config` | `{fee_percent, paid, rates, categories, max_file_mib, scans, ...}` |
| `GET /v1/market/{what}?id=...` | `addons` (`q`, `category`, `price`, `sort`), `addon`, `creator`, `requests`, `request`: public. `me`, `job`, `dispute`: signed in, and only for who it concerns. `staff`: staff |
| `POST /v1/market/{action}` | Signed in. `addon.save`, `addon.state`, `addon.get`, `addon.review`, `addon.reply`, `addon.report`, `addon.refund`, `addon.shot.remove`, `bio.save`, `request.save`, `request.close`, `apply`, `application.withdraw`, `application.accept`, `job.pay`, `job.cancel`, `job.release`, `job.review`, `job.dispute`, `dispute.message`, `dispute.offer`, `dispute.accept`, `dispute.escalate`, `dispute.withdraw`, `payouts.connect`, `payouts.refresh`, `upload.begin`, `upload.state`, `file.ticket`; staff: `staff.version`, `staff.addon`, `staff.report`, `staff.decide`, `staff.rescan`, `staff.tick`. An action that needs paying answers `{url}`: Stripe's page |
| `PUT /v1/market/upload/{kind}?id=...` | The body is a picture. `cover` and `shot`: a PNG, JPEG or WebP of at most 2 MiB for addon `id` |
| `PUT /v1/market/chunk/{upload}?at=...` | The next piece of a zip, at most 16 MiB, starting at byte `at`. First `POST /v1/market/upload.begin` with `{kind, id, name, size}` and what goes with it (`version` and `notes` for a `version` of addon `id`; `note` for the `delivery` of job `id`): it answers `{upload, chunk}`. A piece out of turn gets 416, and `upload.state` says how much has arrived. The last piece answers `{done: true}` |
| `GET /v1/market/file/{kind}/{id}` | `addon` (its live version), `version`, `delivery`: the zip, for an account that may have it: signed in, or with `?t=` a link from `file.ticket` |
| `GET /v1/market/dl/{sha}/{name}` | The file of a free addon that is live, for anyone, with `Cache-Control: public, max-age=14400` so a CDN in front can serve it. `file.ticket` answers `{url}` with this address for such an addon. A paid addon, one version and a delivery are never served here. A file taken down can still come from the CDN's cache for up to four hours |
| `GET /v1/market/img/{sha}` | A cover or screenshot |

### Game servers

Official game servers keep players' progress on the hub. Only servers whose key is allowed (the same set as heartbeats: any live channel's `servers` plus `extra_server_keys`) may call these routes, and every request is signed by the server's identity key, the one in `sixm-server.key`.

Signing (`larp_net::game_api`): each request carries
- `x-gameroo-key`: the server key (hex);
- `x-gameroo-time`: unix seconds;
- `x-gameroo-nonce`: 16 random bytes, hex;
- `x-gameroo-sig`: the key's signature of `gameroo-game-request\n<key>\n<time>\n<nonce>\n<METHOD>\n<path>\n<sha256 of the body, hex>`.

The path is the one the hub sees, so the hub must be served at the root of its address (a proxy may not add a prefix). The time must be within 300 s, and a nonce is accepted once per key while its time is still in range.

| | |
|---|---|
| `POST /v1/game/lookup` | `{keys: [hex, ...]}` (at most 64) → `{players: {<key>: {account, display_name, admin, tier_bonus} or null}}`. `account` is the account id as a string, and `tier_bonus` is the tiers on top of the ones its level earns: staff's and bought, added. Unlinked keys and disabled accounts are `null` |
| `GET /v1/game/profile/<account>` | `{data, version}`. An account with no progress yet is `{data: {}, version: 0}`. `404` for no such account or a disabled one |
| `PUT /v1/game/profile/<account>` | `{data, version}`, where `version` is the one the server loaded → `{version}` (one higher). `data` must be a JSON object of at most 64 KiB. `409 {error, data, version}` with the hub's copy if someone else wrote first |

| `POST /v1/game/queue` | `{free, players: [hex, ...], about}` → `{admit: [{key, left}], queued, hold, staff}`. See Queues, below |

Status codes: `400` malformed, or a clock more than 300 s off; `401` missing or bad signature, or a nonce seen before; `403` a key that isn't allowed; `404` accounts off, or no such account; `409` stale version; `413` too big; `429` too many requests; `503` if the hub is holding too many nonces.

### Queues

A full official server has a queue. The player waits in the launcher, and the hub decides who is next.

Order:
- The highest tier goes first (Tiers, above). The tier is the one the account had when it joined the queue.
- Within a tier, whoever joined the queue first goes first.
- A guest (a SixM key linked to no account) goes after every account.

| | |
|---|---|
| `POST /v1/queue/<server>` | `{key, time, sig}` → `{ticket, ...place}`. `server` is the server's key. `sig` is the SixM key's signature of `gameroo-queue\n<server>\n<key>\n<time>` (`gameroo_channel::account::queue_message`), and `time` is unix seconds within 300 s of the hub's clock. `404` for a key that isn't an official server's, `409` if the server is offline or its queue is full (200 players), `429` with `Retry-After` after two missed spots |
| `GET /v1/queue/place` | The ticket goes in `x-gameroo-ticket` → the place: `{state, server, position, of, tier, guest, eta, left}`. `404` once the place is gone |
| `DELETE /v1/queue/place` | Gives the place up → `{ok, left}` |

A place:
- `state` is `waiting` or `ready`. `ready` means a slot is held on the server for the key, for `left` more seconds: join now.
- `position` is 1 for the next player in, and `of` is how many wait.
- `eta` is a guess at the wait in seconds, from how fast players got in over the last 15 minutes. It is `null` until two players got in.

Rules:
- A player has one place. Joining the same queue again (a restarted launcher, or another PC on the same account) keeps the place and gives a new ticket. Joining another server's queue gives up the first place.
- The launcher asks for its place every few seconds. A waiting place nobody asked about for 45 s is dropped.
- A player let in has 180 s to join. One who doesn't leaves the queue. Two of those in a row and the key can't queue for 5 minutes.
- The account is the one the key is linked to, as on a game server. No session is needed.

The game server's side (`POST /v1/game/queue`, signed like the other game routes):
- The server sends `free`, the slots nobody is in and that it holds for nobody the hub didn't name, and `players`, the SixM keys of everyone in it.
- `admit` lists every key the server should hold a slot for, with the seconds each has `left`. The list is whole each time, so a lost answer loses nothing.
- A key in `players` has joined: its place ends.
- `staff` lists the SixM keys of the hub's admins and super admins. A server with staff slots lets them in above its most players, before it has looked their account up.
- `queued` is how many still wait. A server counts them as slots spoken for, so a player who connects without a place can't take a waiting player's slot.
- `orders` lists what a super admin ordered of the server since it last asked (see [Server orders](#server-orders)); an older hub leaves it out.

`GET /v1/servers` also says, beside each listing, `queued` and `free` (the server's last count, or `null` if it hasn't asked in 20 s). They are the hub's word, not signed by the server.

What the launcher does with it (`apps/sixm-launcher/src/hub/queue.rs`):
- A server's card says how many wait. Play reads "Join queue" when the server has no free slot or others already wait, and the launcher takes a place instead of starting the game. It signs with the SixM key the game joins with, and makes that key if the game never ran.
- While it waits it shows the place, the tier and the guess at the wait, and asks the hub every 3 s. Leaving the queue, or closing the launcher while still waiting, gives the place up.
- When the slot is held it flashes its taskbar button, plays a sound, starts the game and joins. If the game already runs it asks first ("Join now") and shows the time left.
- A hub with no queues (`404`) is joined directly, as before.

The queues are kept in `data_dir/queue.json`, written when they change (every 30 s at most, and when the hub stops), so a restart keeps everyone's place.

Rate limits: 1800 a minute (600 at once) per IP, and the same again per server key.

What a server does with it (`apps/sixm-server/src/accounts.rs`):
- It turns accounts on only when it is listed (`--list <hub>`) on a hub other than the public list.
- When a player joins, it looks their key up. Until the hub answers, the player is "connecting"; if the hub can't be reached it tries again (1 s, doubling up to 60 s). A hub without accounts (`404`) makes everyone a guest.
- Scripts load a profile once a player is known and save it whenever it changes. Saves are written behind: the newest copy goes out within about 5 s, one at a time per account, and again when the player leaves, the resource stops or the server shuts down (it waits up to 3 s then).
- A `409` means another server wrote first: the server drops its copy, takes the hub's, logs it and tells the scripts (`account_reloaded`).
- A failed save is kept and tried again with the same backoff; `400`, `404` and `413` are dropped and logged.

### Server orders

A super admin can restart an official server from the admin page (`/admin`, its Servers table) without being in the game.

| | |
|---|---|
| `POST /v1/staff/servers/<key>/order` | `{"order": word}` with a super admin's session → `{"ok": true}`. `<key>` is the server's key. `409` if that server isn't online now, `400` for a word that isn't one of the four |

The words:
- `restart`: the server's own `restart`. Players are told, it counts 30 seconds down, stops cleanly and starts again; their games reconnect by themselves.
- `restart_now`: the same with no countdown.
- `restart_cancel`: calls a countdown off.
- `restart_gameroo`: starts only the `gameroo` resource again. The game under way ends; nobody is disconnected.

How an order reaches the server:
- The hub never connects to a server. The order waits in the hub's memory and goes out in the answer to the server's next `POST /v1/game/queue`, which a server sends every 3 seconds, signed with its key. It is given once.
- An order the server didn't fetch within 30 seconds is dropped, so a server that was away doesn't restart long after somebody asked. At most four wait for one server, and the same word twice is one order. A hub restart forgets them.
- The server turns each word into the console line it stands for (`apps/sixm-server/src/queue.rs`, `order_line`) and does it as if typed in its window. Any other word is ignored, so a hub can have a server do these four things and nothing else.
- A server takes no orders with `orders = false` under `[list]` in `server.toml` (or `--no-hub-orders`): it logs what was ordered and does nothing.
- The hub logs each order with the super admin's account id; the server logs each one it gets.

What a server says of itself:
- With each `POST /v1/game/queue` a server also sends `about`: `{build, commit, orders, resources: {<name>: <version>}}`. That is its SixM build, the commit it was built from when known, whether it takes the hub's orders, and the version of each resource it runs.
- The hub keeps the last one for two minutes, in memory, cut down to those fields: short plain words only, at most 48 resources.
- `GET /v1/staff/servers` with a super admin's session → `{servers: {<key>: about}}`. The admin page's **Version** column shows the build and the `gameroo` resource's version; the other resources are in the cell's tooltip.
- A server too old to send `about` has no entry. The page says so, and greys its buttons out, because such a server takes no orders either. The same goes for one that says `orders: false`.

Not checked in a running game yet: that players' games reconnect after a restart ordered this way.

### The keeper: stop, start and roll back

A server that is stopped asks the hub nothing, so it can't be told to start. The keeper is a small helper that runs beside the game servers on their machine and does what a server can't do for itself.

```
gameroo-hub keeper --hub https://hub.example.com --server one=/srv/one --server two=/srv/two --store /var/lib/gameroo-keeper
```

- `--server name=folder`, once for each server it keeps. The folder holds the server's `sixm-server.key` and `resources/gameroo`. The server's service is `sixm-<name>` (`--unit-prefix` changes the `sixm-`).
- It runs as root: it reads the servers' keys and runs `systemctl start` and `systemctl stop`. Keep it to machines you run.
- Every 5 seconds, for each server, it sends `POST /v1/game/keeper`, signed with that server's own key like the other game routes: `{name, running, gameroo: {current, previous}}`. The answer is `{orders: [word, ...]}`. No new key is needed, and the hub never connects to the machine.

The three words a keeper acts on, and nothing else:
- `start`, `stop`: the server's service.
- `rollback_gameroo`: the gamemode's folder goes back to the version before it. Its `data/` is kept (players' saves, published maps). A running server is stopped for the swap and started again.

The versions it can go back to:
- Once a minute the keeper looks at `resources/gameroo`, all but `data/`. A content it has not seen is copied into `--store` as the newest version. The last 6 are kept.
- Going back takes the version kept before the running one. The version left is set aside (`left-...` in the store), so the next new version follows the good one. Right after the keeper is first installed there is nothing to go back to: it has only seen one version.

On the hub:
- `POST /v1/staff/servers/<key>/order` also takes `start`, `stop` and `rollback_gameroo`. They go to the server's keeper, which must have asked in the last 30 seconds (`409` otherwise). They are kept and given once like a server's orders.
- `rollback_gameroo` goes to every server that shares a channel with `<key>`, so the launcher's servers stay on the same gamemode. If one of them has no keeper answering, or they don't keep the same earlier version, nothing is rolled back (`409`). A server in no channel, such as a beta, goes back alone.
- `GET /v1/staff/servers` also gives `keepers: {<key>: {name, title, running, gameroo: {current, previous}, with: [key, ...]}}`. The admin page uses it to show a stopped server with a **Start** button, and **Stop** and **Roll back to ...** on a running one.

Not checked: a rollback on a server with players on it.

### Maps

Forge maps published into the official servers' gamemode map pools. A super admin (`gameroo-hub user promote <who>`) publishes from the launcher's Forge tab; each game server pulls them on a timer into its gameroo resource, which plays them. Needs `accounts = true`.

| | |
|---|---|
| `GET /v1/maps` | `{maps: [{id, name, modes, by, updated, sha256, size}, ...]}`. Public |
| `GET /v1/maps/<id>` | `{id, name, modes, by, updated, map}`, the record `sha256` and `size` describe. Public |
| `PUT /v1/maps/<id>` | `{modes: ["tdm", ...], map}` → `{map: <entry>}`. A super admin's session. `map` is the Forge map (`format: "gameroo-forge-map"`, its `id` the one in the path, `objects` and `markers` lists). Publishing again replaces the map and its pools |
| `DELETE /v1/maps/<id>` | Takes it out of every pool. A super admin's session |

Limits: a map id is `m-` and lower-case letters, digits and `-`; at most 4 MiB a map, 500 maps, 16 modes a map; a mode id is lower-case letters, digits and `_`. `401` signed out, `403` not a super admin, `400` a bad map or modes.

Kept under `data_dir/maps/`: `<id>.json` (the record as served) and `index.json` (the list).

On a game server, as the server's user, about every minute (a systemd timer):

```
gameroo-hub maps-pull --hub https://<hub> --to /opt/gameroo/<server>/resources/gameroo/data/published
```

It downloads only maps whose SHA-256 changed, deletes `m-*.json` that were unpublished, and writes `index.json`. The resource reads the folder again every 15 s.

### Community maps

Forge maps players submit from the launcher's Forge tab (a map's Submit to community…) for everyone to try and vote on. The launcher's Community list shows them best voted first. Open in Forge copies one into the player's library; the arrows vote it up or down. A super admin publishes the good ones into gamemodes' pools from the hub's admin page (Community maps): it reads the map here and `PUT`s it to `/v1/maps/<id>`. Needs `accounts = true`.

| | |
|---|---|
| `GET /v1/community` | `{maps: [{id, name, by_id, by, description, modes, submitted, updated, sha256, size, up, down, mine}, ...], me, published: {<id>: [modes]}}`, best first (score, then votes, then newest). Public; signed in, `mine` is your vote (1, -1, 0) and `me` your account id |
| `GET /v1/community/<id>` | `{id, name, by, description, modes, updated, map}`. Public |
| `PUT /v1/community/<id>` | `{map, description, modes}`: submits, or updates your own (its votes stay). Signed in. `modes` are suggestions and may be empty; `description` at most 300 characters |
| `DELETE /v1/community/<id>` | Withdraws it, with its votes. Who submitted it, or a super admin |
| `POST /v1/community/<id>/vote` | `{vote: 1 \| -1 \| 0}` (0 takes your vote back). Signed in; not on your own map |

Limits: as for maps, and at most 10 maps an account (super admins: any) and 1000 in all. `403` someone else's map, or a vote on your own; `409` over a limit.

With `community_webhook` set in `hub.toml` (a Discord webhook's address), the hub posts each new map there: its name, who made it, the description and the suggested gamemodes. An update to a map is not posted again. The post is sent after the answer to the launcher, so a webhook that is down never fails a submission; the hub's log says when a post didn't go.

Kept as `data_dir/community/<id>.json`; the list and votes are the `community_maps` and `community_votes` tables in `accounts.db` (schema step 5). Deleting an account deletes its maps' entries and its votes.

### Storage

Everything is kept under `data_dir`:
- `channels/<name>/manifest.json` and `manifest.sig`
- `channels/<name>/history/<seq>.json` and `<seq>.sig`
- `files/<sha256>`
- `accounts.db` (with `-wal` and `-shm` beside it): the accounts, in SQLite
- `maps/`: the published maps (Maps, above)
- `community/`: the community maps (Community maps, above)
- `market/zip/<sha256>` and `market/img/<sha256>`: the marketplace's addons, deliveries and pictures (Addons, above), and `market/part/<id>`: uploads still arriving; its listings, payments and disputes are the `mk_*` tables in `accounts.db`

Every published manifest, the live one included, is also written to `history/`, and history is written first. At start the hub loads the highest `seq` that verifies, from either the live files or `history/`. So a publish that is cut short between the two files is still picked up.

`accounts.db`:
- It is in WAL mode, and a `migrations` table records which schema steps have been applied.
- Its tables are `users` (`id`, `display_name`, `display_key`, `email`, `password_hash`, `created`, `updated`, `disabled`), `sessions` (`token_sha256`, `user_id`, `created`, `last_used`, `expires`, `label`), `player_keys` (`key`, `user_id`, `linked`) and `profiles` (`user_id`, `data`, `version`, `updated`, `updated_by`: the game progress, as JSON, and the server key that last wrote it). `profiles` came in schema step 2, applied by itself at the first start of a hub that has it. Deleting an account deletes its profile.
- SQLite is built into the binary (`rusqlite`'s `bundled`), so the hub needs no system library on Linux.

### Config: `hub.toml`

```toml
bind = "127.0.0.1:8080"          # behind a TLS reverse proxy (Caddy) in production
data_dir = "data"
name = "GameRoo"
release_key = "<public hex>"     # the same as RELEASE_KEY
admin_token_sha256 = "<hex>"     # `gameroo-hub token` prints a token and this
trusted_proxy = "127.0.0.1"      # whose X-Forwarded-For is believed; omit to believe none
extra_server_keys = []
max_file_mib = 128
accounts = true                  # player accounts; false: the account routes answer 404
registration_open = true         # false: no new accounts (sign-in still works)
community_webhook = "https://discord.com/api/webhooks/<id>/<token>"   # told of each new community map; omit to tell nobody

[supporter]                      # supporter payments (Supporters, above); omit to take none
stripe_secret_key = "sk_live_..."        # or a restricted key, rk_live_...
stripe_webhook_secret = "whsec_..."      # the signing secret of the webhook for /v1/stripe/webhook
public_url = "https://hub.example"       # this hub's address: where Stripe sends the payer back
price_cents = 500                        # what one costs
currency = "usd"
tiers = 1                                # what one gives
credits = 0                              # credits given on top; 0 or left out: none

[email]                          # mail through Postmark (Email, above); omit to send none
postmark_token = "..."                   # the Postmark server's API token
from = "GameRoo <noreply@hub.example>"   # a sender address Postmark has verified
public_url = "https://hub.example"       # this hub's address: where a reset link leads
stream = "outbound"                      # the Postmark message stream (this is the default)

[addons]                         # the addons marketplace (Addons, above); omit for none
public_url = "https://addons.example"    # the marketplace's own address
fee_percent = 20                         # what the hub keeps of each released payment (default 20)
paid = false                             # true: addons and jobs may cost money (needs [supporter])
max_file_mib = 50                        # the biggest addon or delivery a creator may send (staff: any size)
reserve_gib = 50                         # disk always left free: unapproved files make way for it
# virustotal_key = "..."                 # scan every uploaded version, for staff to see
# oxapay_merchant_key = "..."            # addons can be paid for in crypto (Crypto, above)
# oxapay_payout_key = "..."              # the hub sends creators' crypto parts itself
# crypto_payout_usd = 20                 # what is owed before a crypto payout (default 20)
# stripe_connect_secret = "whsec_..."   # creators' addons are paid for on their own Stripe accounts (Direct sales, above)
# support_email = "help@example.org"   # shown on the site's contact page
# legal = true                           # show the terms, privacy and seller agreement to everyone

[addons.rates]                   # rough rates for showing prices in other currencies
AUD = 1.5                                # one US dollar is 1.5 of them; payments stay in US dollars
```

`hub.toml` holds the Stripe keys, the OxaPay keys, the Postmark token and the VirusTotal key, so only the hub's own user should be able to read it.

## The `gameroo-hub` binary

- `gameroo-hub serve --config hub.toml`
- `gameroo-hub token` prints a new admin token and the hash to put in `hub.toml`.
- `gameroo-hub publish` runs on the release PC, where the key is. Options:
  - `--hub URL --token-file F --key F --channel stable`
  - `[--launcher EXE --launcher-release N] [--package FILE]`
  - `[--client DLL --client-release N] [--server EXE --server-release N]`
  - `[--resource NAME=DIR --resource-version V]...`
  - `[--add-server key=…,name=…,join=…,fingerprint=…[,region=…]] [--remove-server KEY]`
  - `[--notes TEXT] [--dry-run] [--new]`
  - The `--resource-version`s go with the `--resource`s in order. A missing one is the first 12 hex digits of the zip's sha256.
  - `--add-server` adds the server, or replaces the one with the same key.
  - `--dry-run` uploads nothing and needs no `--token-file`.

  What it does:
  1. Fetches and verifies the live manifest. With `--new`, it starts from an empty one.
  2. Applies the changes and raises `seq`.
  3. Packs resource folders, leaving out `data/`.
  4. Uploads only the files the hub doesn't have.
  5. Signs the manifest locally and publishes it.

  The key never leaves the PC.
- `gameroo-hub maps-pull --hub URL --to DIR` brings a game server's published maps up to date (Maps, above).
- `gameroo-hub user --config hub.toml <action>` looks after accounts. It works on `data_dir/accounts.db` directly, even while the hub runs. `<who>` is a display name, in any case, or an email:
  - `list`
  - `show <who>`: the account, its sessions, its SixM keys and a summary of its game progress
  - `reset-profile <who>`: empties its game progress (level, credits, items). Servers that have it loaded get the empty copy at their next save
  - `reset-password <who>`: prints a temporary password and ends every session. On a hub that sends no email this is the only way to reset a password; with email ([Email](#email)), players reset their own.
  - `disable <who>`: it can't sign in, its sessions end, and `/v1/players` stops naming it
  - `enable <who>`
  - `rename <who> <new>`
  - `tier-bonus <who> <n>`: gives it `n` tiers (0 to 20) on top of the ones its level earns. 0 takes them back
  - `delete <who>`: also deletes its sessions and key links
  - `promote <who>` / `demote <who>`: makes it a super admin, or not. A super admin:
    - is an admin on every official server (`/v1/game/lookup` says `"admin": true`, and `sixm-server`'s `is_admin` counts it), from the next time the player joins;
    - can sign in to the hub's admin page, `/admin`. The page lists every account with its email, progress, linked PCs and last sign-in, and can disable or enable an account, except a super admin's. It also sets an account's role, credits and bonus tiers, and its Servers table restarts an official server ([Server orders](#server-orders)). It uses the account routes plus `GET /v1/staff/users` and `POST /v1/staff/users/<id>/disabled`, `/role`, `/credits` and `/tier-bonus`, which answer only a super admin's session.
- `gameroo-hub show --hub URL [--channel stable] (--release-key HEX | --key F)` prints the live manifest after verifying it. It needs the release key's public half to verify with, because the hub's word for it would prove nothing.

`sixm-server` prints its key at start, on the line after the fingerprint: `server key <hex>`. That is the key `--add-server` needs. With `--list-story` it prints a second line, `server key (story mode) <hex>`.

## Launcher

The hub's address is fixed into the build:
- At build time it comes from the `GAMEROO_HUB` environment variable, which `tools/build_launcher.ps1` reads from `%USERPROFILE%\.gameroo-release\hub.txt`.
- It is never in the source. The source is public, and the hub's address is private.
- A build without it works as before: GitHub DLL updates and a server box where you type an address.

With a hub:

### Start

1. In the background, fetch and verify the manifest. Refuse a `seq` lower than the one remembered, and cache it under `%LOCALAPPDATA%\GameRooLauncher\channel\`.
2. If the hub can't be reached, use the cache and show its age.

### Addons tab

With a hub, Ctrl+3 opens the Addons tab. It reads the newest 200 public listings
from `/v1/market/addons` without sending account credentials. Search by name,
summary, category or creator. Refresh retries a failed request and keeps the
previous results visible. Listing details, requests, purchases and creator tools
open in the browser. The launcher does not install marketplace files.

### Play tab

- Lists the manifest's `servers`, merged with live listings.
- A live listing is used only if its `sig` verifies with its `key` and that key is in the manifest.
- Each card shows the name, region, description, tags, players out of the maximum, and the status: Online, Offline, or Unknown when the hub can't be reached.
- Each card also shows the player's ping to the server: signal bars and the time, green under 80 ms, yellow under 150 ms, red beyond, and "—" while measuring or when nothing answers. Ping is extra information only; the status still comes from the hub's heartbeats.
  - While the tab shows, the launcher pings every server's `join` every 25 s, and at once when a card's address is new. Name lookups and probes run on background threads, one per server.
  - The probe is QUIC version negotiation (`larp_net::probe`): a 1,200-byte long-header packet naming a reserved version goes to the game port, and the server's QUIC endpoint answers with a Version Negotiation packet of a few dozen bytes. It is stateless, so no connection is made, nothing is logged and no player is added. Every sixm server answers it, whatever its build, so servers need no change. The launcher sends up to 3 probes, waits up to 1.5 s for each, and keeps the shortest. Two misses before any answer means no answer.
  - Online servers come first, then the lowest ping, then the most players, then by name.
- **Play** on a card installs or updates, then starts the game. It joins `join` with the pin `fingerprint`, which goes into `last-server.txt` as `addr fp`.
- If the game is already running, nothing is installed. When SixM is installed and is the build the channel offers, Play asks the running game to join: it appends `<id> mod sixm join <addr> <fp>` to the game's control file (`LARP_CONTROL`, else `larp\control.txt` in the game's local folder). Otherwise it says to close the game to update SixM first.
- The server played last comes first, marked **Last played**.
- **Staff servers.** A signed-in admin also gets a card for each online server whose key is in their `staff_servers` (`GET /v1/me`): a server outside the channel, such as a beta. These cards come last and carry a **STAFF ONLY** tag. Their name, address and fingerprint are from the listing the server's own key signed. Which keys count comes from the hub over HTTPS, not from the signed manifest, so only an admin's launcher shows them. An offline staff server has no card.
- There is no free-text server box. Direct connect is under Settings → Developer.

### Updates

`sixm.dll`:
- Comes from the manifest's `client` when there is one; otherwise from GitHub as before.
- Checked by size and sha256 against the signed manifest.

Launcher self-update:
1. Download the new launcher next to the exe as `sixm-launcher.new.exe` and verify it.
2. Show a banner: "Update ready · Restart".
3. On restart, rename the running exe to `.old`, move the new one into place, start it, and exit.
4. The next start deletes `.old`.

If the folder is read-only, the banner explains why instead of updating.

### Installing

The download is the launcher alone. Started from wherever it was saved (`install.rs`), it:
1. Copies itself to `%LOCALAPPDATA%\GameRooLauncher\app\GameRoo Launcher.exe` and adds a Start menu shortcut.
2. Starts the installed copy and exits. The window says where it now lives and that the download can be deleted.

- A launcher already installed is started instead, unless the downloaded one is a newer release.
- The download itself is never deleted or changed.
- It stays where it is when a `content\` folder sits beside it (the portable zip), when it was built without a hub, or when it runs from cargo's `target` folder.
- If installing fails, it runs from where it is and says why.
- To remove it, delete the `GameRooLauncher` folder and the shortcut. There is no uninstaller.

### Content

The `forge` resource and `sixm-server.exe` go into `%LOCALAPPDATA%\GameRooLauncher\content\`:
- Each version gets its own folder, `<kind>\<sha256>\`, and `current.json` points at the live one.
- The launcher that comes alone has neither until its first check of the hub; the Forge tab says it is downloading.
- A launcher from the portable zip has a `content\` seed beside the exe, used until the hub delivers newer.
- When the Forge workspace is prepared, the resource code is replaced but its `data/`, the player's maps, is kept.

### Settings

- Shows the hub status, the channel, installed versions, the manifest's age and notes, and **Check for updates**.
- Under Game, **Runners found on this PC** lists every `larp.exe` and `vodka.exe` in the usual places (`detect.rs`): VODKA's, AmericasLauncher's, beside the game and the launcher, Desktop, Downloads and Documents, local app data, and each drive's top, `Games` and `Program Files`. **Use** makes one the runner. With none chosen and exactly one found, it is chosen.
- Developer section, closed by default: a different hub, the channel and direct connect. Forge always runs the launcher's own `forge` resource and `sixm-server.exe` (downloaded, or the seed shipped with it); Repair under GameRoo hub downloads them again.

### Account

With a hub, the top bar has an account chip that shows **Sign in** or the player's display name. It opens the account panel:
- **Signed out:** *Sign in* (email or display name, and password) or *Create account* (display name, email, password and confirm). Fields are checked as the player types, by the hub's own rules. Enter submits, Esc closes, and the passwords can be shown.
- **Signed in:** the name and email, whether the SixM key is linked, change display name, change password, and sign out.
- **Supporter**, when the hub takes supporter payments: the account's supporter tiers, and a button to the Supporter tab.

### Supporter tab

The fifth tab (Ctrl+5), shown with a hub that has accounts unless the hub has said it takes no payments:
- It says first where the money goes: more and bigger servers, more gamemodes and new features.
- Then what the supporter gets: a higher tier, so a higher place in the queue for a full server, on every server and for good. It also says that the same tier goes in joining order, and that a tier bought while waiting counts from the next time the player joins a queue.
- Signed in, it shows the account's tier, where it comes from (level, supporting, staff) and the tier after the payment, a quantity, and the **Support** button that opens the payment page in the browser.
- Signed out, it asks the player to sign in.
- After the payment page opens, the launcher asks the hub every few seconds while the tab or the account panel is open, and says thanks once the tiers have come.

How the session is kept:
- The token is kept only in `%LOCALAPPDATA%\GameRooLauncher\account.bin`, encrypted with DPAPI for the current Windows user. It is never in `settings.json` or the log.
- It is sent only to the hub that gave it out.
- On a `401` the launcher forgets it and shows the player as signed out.

Linking the SixM key:
- After signing in, and at each start while the key isn't linked yet, the launcher links it in the background.
- The key is the mod's `%LOCALAPPDATA%\larp\mods-data\sixm\identity.key`, read only with `larp_net::Identity::load`. If there is no key there, nothing is linked and nothing is said.

All requests run on background threads. Play never waits for the account.

Publishing maps: signed in as a super admin, a map's card in the Forge tab shows the pools it is published in and a **Publish…** button (**Map pools…** once published). Its dialog ticks the gamemodes and checks the saved map against each (`hub/pools.rs` `MODES`, kept in step with gameroo's modes): a mode it isn't ready for shows what it needs and can't be ticked. It warns loudly when Forge has unsaved changes. **Publish** sends the map's last saved version, and **Unpublish** takes it out of every pool. The Forge tab's **Pools** view (for everyone, with a hub) lists each gamemode's published maps and whether each is ready, reading each map once per version. The view is the **Published** segment. A super admin gets **Edit in Forge** on every published map: one that isn't in their library (another admin's, or their own from another PC) is first put in Forge's `inbox/` with its id kept, then opened; the resource takes the inbox in when it picks up the launcher's open request, running or not. Publishing it again after editing updates the same pool entry.

## Release flow

`tools/gameroo_publish.ps1` runs the whole release:
1. Builds the NUI, the mod, the server and the launcher (with `GAMEROO_HUB`).
2. Takes the package named with `-Package` (made by `apps/sixm-launcher/package.ps1`).
3. Publishes with `gameroo-hub publish`, using the key, `hub.txt` and `hub-token.txt` from `%USERPROFILE%\.gameroo-release\`.
4. Takes the forge resource from `..\gta-gamemode-base\resources\forge`.

## Running the hub

Run it on any Linux or Windows box behind Caddy, which takes care of HTTPS. `apps/gameroo-hub/README.md` has:
- a systemd unit;
- a `Caddyfile`;
- the Windows service equivalent;
- the steps to point your game servers at it: `--list https://hub… --public host:port`.

## Windows publisher verification

The hub signature authenticates the release manifest to GameRoo. Windows checks
the EXE separately through Authenticode. Use a publicly trusted code-signing
certificate or hosted signing service for the final Windows package and the
launcher updates. Timestamp signatures and verify the publisher and status with
`Get-AuthenticodeSignature` before generating hashes and signing the manifest.
Update the unsigned notice in the hub page when a verified package is published.
Verify the downloaded EXE against the published SHA-256 and publisher again.

For a Chrome warning, record its exact wording, download URL and release hash.
Check the site's [Security Issues report](https://support.google.com/webmasters/answer/9044101)
and follow [Google's software guidelines](https://developers.google.com/search/docs/monitor-debug/security/malware).
Resolve findings before requesting review. An uncommon download can still
trigger a warning even with a valid signature.
