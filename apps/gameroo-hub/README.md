# gameroo-hub

The GameRoo hub: the official server list, signed channel manifests, and the files they name.
The contract is [GAMEROO-HUB.md](../../GAMEROO-HUB.md).

One binary, four commands:

- `gameroo-hub serve --config hub.toml` runs the hub.
- `gameroo-hub token` prints a new admin token and its hash.
- `gameroo-hub publish ...` runs on the release PC, where the release key is.
- `gameroo-hub show --hub URL --release-key HEX` prints the live manifest after verifying it.

Build it with `cargo build --release -p gameroo-hub`.

## Running it

1. Make an admin token:

   ```
   gameroo-hub token
   ```

   It prints the token and a line `admin_token_sha256 = "..."`.
   - The token goes in a file on the release PC (`hub-token.txt`). It is never needed on the hub.
   - The hash goes in `hub.toml`.

2. Write `hub.toml`:

   ```toml
   bind = "127.0.0.1:8080"          # behind a TLS reverse proxy (Caddy) in production
   data_dir = "data"                # relative to this file
   name = "GameRoo"
   release_key = "<public hex>"     # the release key's public half, the same as RELEASE_KEY
   admin_token_sha256 = "<hex>"     # from `gameroo-hub token`
   trusted_proxy = "127.0.0.1"      # whose X-Forwarded-For is believed; omit to believe none
   extra_server_keys = []           # servers allowed to heartbeat besides the manifests' ones
   max_file_mib = 128
   ```

   - `trusted_proxy` takes IPs or CIDRs, comma separated, or `loopback`.
   - Unknown keys are an error, so a typo doesn't go unnoticed.

3. Run it:

   ```
   gameroo-hub serve --config hub.toml
   ```

   It prints `gameroo-hub on http://127.0.0.1:8080`. `GET /v1/health` answers `{"ok":true}`.

Everything is kept under `data_dir`:
- `channels/<name>/manifest.json` and `manifest.sig`;
- `channels/<name>/history/<seq>.json` and `.sig`, every manifest ever published;
- `files/<sha256>`.

Back up `data_dir`. Live listings are only in memory; servers list themselves again within 30 s of a restart.

## Production

Run the hub on `127.0.0.1` and put Caddy in front: it gets and renews the HTTPS certificate by itself.

### Linux: systemd

`/etc/systemd/system/gameroo-hub.service`:

```ini
[Unit]
Description=GameRoo hub
After=network-online.target
Wants=network-online.target

[Service]
User=gameroo
Group=gameroo
WorkingDirectory=/srv/gameroo-hub
ExecStart=/srv/gameroo-hub/gameroo-hub serve --config /srv/gameroo-hub/hub.toml
Restart=on-failure
RestartSec=5
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true
ReadWritePaths=/srv/gameroo-hub/data

[Install]
WantedBy=multi-user.target
```

Then:

```
sudo useradd --system --home /srv/gameroo-hub gameroo
sudo chown -R gameroo:gameroo /srv/gameroo-hub
sudo systemctl daemon-reload
sudo systemctl enable --now gameroo-hub
journalctl -u gameroo-hub -f
```

### Caddy

`/etc/caddy/Caddyfile`:

```
hub.example.com {
	encode gzip
	request_body {
		max_size 130MB
	}
	reverse_proxy 127.0.0.1:8080
}
```

- Caddy sets `X-Forwarded-For`. With `trusted_proxy = "127.0.0.1"` the hub rate-limits each player's own address, not Caddy's.
- Point the DNS name at the box and open ports 80 and 443. Caddy does the rest.

### Windows

Caddy runs on Windows too, with the same `Caddyfile`.

To run the hub as a service, use either of these:

- **NSSM** (recommended). It restarts the hub if it stops and keeps its output in a log:

  ```
  nssm install gameroo-hub C:\gameroo-hub\gameroo-hub.exe serve --config C:\gameroo-hub\hub.toml
  nssm set gameroo-hub AppDirectory C:\gameroo-hub
  nssm set gameroo-hub AppStdout C:\gameroo-hub\hub.log
  nssm set gameroo-hub AppStderr C:\gameroo-hub\hub.log
  nssm start gameroo-hub
  ```

- **sc.exe**. `gameroo-hub` is not a native Windows service, so it needs a wrapper such as NSSM or WinSW. Use `sc.exe` only to manage it once it is installed:

  ```
  sc.exe config gameroo-hub start= auto
  sc.exe query gameroo-hub
  ```

The service account needs to be able to write `data_dir` and nothing else.

## Pointing game servers at it

1. Start each official server with the hub as its list:

   ```
   sixm-server --list https://hub.example.com --public play.example.com:30120 --name "GameRoo EU"
   ```

   At start it prints two lines:

   ```
   ... sixm-server on 0.0.0.0:30120 (UDP/QUIC); certificate sha256 <fingerprint>
   ... server key <key>
   ```

   - The server's key file (`--key`) keeps both the same across restarts. Back it up.
   - With `--list-story` there is a second key, printed as `server key (story mode)`.

2. Add the server to the channel from the release PC:

   ```
   gameroo-hub publish --hub https://hub.example.com --token-file hub-token.txt --key release.key ^
     --add-server "key=<key>,name=GameRoo EU,join=play.example.com:30120,fingerprint=<fingerprint>,region=EU"
   ```

   Until then, the hub refuses its heartbeats with `403`.
   - For a test server that should be listed but not be official, put its key in `extra_server_keys` instead.
   - `--remove-server <key>` takes a server off. Its listing goes at once.

## Publishing

`gameroo-hub publish` runs on the release PC. `tools/gameroo_publish.ps1` runs it with the right files.

```
gameroo-hub publish --hub https://hub.example.com --token-file hub-token.txt --key release.key --channel stable ^
  --launcher target\release\sixm-launcher.exe --launcher-release 3 ^
  --client target\release\sixm.dll --client-release 18801 ^
  --server target\release\sixm-server.exe --server-release 18801 ^
  --package dist\GameRoo-Launcher.zip ^
  --resource forge=..\gta-gamemode-base\resources\forge --resource-version 2026.12.14-1 ^
  --notes "Forge: snapping fixes"
```

What it does:

1. Fetches the live manifest and verifies it with the key's public half.
   - With `--new`, it starts from an empty manifest. Use this for the first release on a channel.
   - Without `--new`, a channel that has no manifest is an error.
2. Applies the options; anything not given stays as it was. Then it raises `seq`.
3. Packs each `--resource` folder, leaving out its top-level `data/`.
   - The `--resource-version`s go with the `--resource`s in order. A missing one is taken from the zip's hash.
4. Asks the hub which files it already has (`HEAD /v1/files/<sha256>`), and uploads only the others.
5. Signs the manifest here and publishes it.

The release key never leaves the PC; only the signature is sent.

`--dry-run` prints the manifest it would publish and uploads nothing. It needs no token.

The hub checks each manifest before it goes live. It refuses a manifest that:
- is not signed with `release_key`;
- has a `seq` that is not higher than the live one;
- names a file that has not been uploaded.

To check what is live:

```
gameroo-hub show --hub https://hub.example.com --release-key <public hex>
```

## Limits

- Requests are rate-limited per IP, with separate token buckets for reads, heartbeats and admin requests. Over the limit the hub answers `429` with `Retry-After`.
- Bodies are capped:
  - heartbeats at 32 KiB;
  - a publish at 1 MiB;
  - uploads at `max_file_mib`.
- The hub has no request timeouts of its own. Keep it behind Caddy, which handles slow clients.
