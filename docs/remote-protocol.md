# Remote control protocol (version 1)

This is the specification for operating myDownloader from another device:
the Android app, another PC running myDownloader, and the browser extension
(through the PC it runs on). The commands and events visible to the UI are
in `src/lib/types.ts`; this file defines how they travel.

Terms:
- **host**: a PC running myDownloader that is operated remotely.
- **controller**: a device that operates a host (the Android app, or another
  PC). A PC can be a host and a controller at the same time.
- **relay**: the Cloudflare Worker in `relay/`. It forwards ciphertext between
  a host and its controllers and keeps queued messages. It can read nothing
  but routing data.

## Goals and non-goals

- The relay, and anyone who can read or change traffic to it, learns which
  device ids talk to which and when, the size of messages, and nothing else.
  They cannot read or forge commands, results or events, and cannot pair a
  device of their own.
- A controller removed on the host can do nothing further, including use of
  the host's relay room.
- No secret leaves the host: commands in `REMOTE_DENIED` (passwords, API keys,
  the local screen and file manager, the remote setup) are refused for every
  remote caller, whatever it sends.
- Not a goal: hiding that a device is online; protecting a host from a device
  the user paired and has not removed (a 'full' controller is trusted with
  everything outside `REMOTE_DENIED`); protecting a device whose own storage
  is compromised.

## Identities

- Every device has one static X25519 key pair, made on first use.
  - Desktop: the private key is kept in the OS keychain (one `keyring` entry
    with the JSON object described under "Storage").
  - Android: in a file in the app-private data directory, excluded from
    backups.
- **Device id**: the first 16 bytes of BLAKE2s-256(public key), base32
  (RFC 4648 alphabet, lowercase, no padding), 26 characters.
- A device's name and kind travel only inside encrypted messages.

## Relay rooms and tokens

- Each host has one **room**: a random 16-byte id (base32, lowercase, no
  padding).
- Access to a room needs a **bearer token**: 32 random bytes, base64url
  without padding. The relay stores only SHA-256 of each token.
  - The host has its own token.
  - Every controller has its own **member token**, issued by the host at
    pairing.
  - A token belongs to exactly one device id. The relay binds a connection to
    the device id of the token it presented, so a device cannot appear under
    another device's id.
- Routing: the relay delivers host → member and member → host only. Members
  cannot address each other.

### HTTP API (relay)

All requests use `Authorization: Bearer <token>`. Errors are JSON
`{ "error": "<code>" }` with status 400, 401, 403, 404, 409, 413 or 429.

- `POST /v1/rooms/{room}/claim`, body `{ "host": "<deviceId>" }`
  - Creates the room with this token as the host token and `host` as the
    host device.
  - On a room that exists: 200 when the token is the host token, 409
    otherwise.
- `GET /v1/rooms/{room}/ws` with `Upgrade: websocket`
  - Opens the device's socket. The device is the one the token belongs to.
  - A second socket of the same device replaces the first, which is closed
    with code 4000.

### Socket frames

Socket frames are JSON text, at most 192 KiB. `data` is base64url of a binary
message (see "Messages"), at most 128 KiB decoded.

Device → relay:
- `{ "op": "send", "to": "<deviceId>", "data": "…", "queue": false }`
  - Delivered if `to` is connected, else answered with
    `{ "op": "error", "code": "offline", "to": … }`.
  - With `"queue": true` (only member → host), the message is stored when the
    host is offline: at most 7 days, at most 200 messages per sender, and
    `{ "op": "queued", "mid": "<relay message id>" }` is returned.
- `{ "op": "ack", "mid": "…" }` (host only): delete a delivered queued
  message.
- Host only, membership:
  - `{ "op": "member-add", "device": "<id>", "tokenHash": "<hex sha256>", "ttl": <seconds or null> }`
  - `{ "op": "member-remove", "device": "<id>" }`
    - Closes that member's socket (code 4001) and deletes its queued
      messages.
  - A member with `ttl` expires on its own. Pairing uses this.
- `{ "op": "ping" }`

Relay → device:
- `{ "op": "recv", "from": "<deviceId>", "data": "…", "mid": "<id or null>" }`
  - `mid` is set for a queued message. The host acks it after handling it.
  - Queued messages are delivered when the host connects, oldest first.
- `{ "op": "presence", "online": ["<deviceId>", …] }`
  - The host gets the connected members. A member gets the host only.
  - Sent on connect and on every change.
- `{ "op": "error", "code": "…", … }`, `{ "op": "pong" }`

Limits:
- 600 frames per minute per room, 120 per device; above that, error
  `rate_limited` and the frame is dropped.
- 64 members per room.
- Rooms with no host connection for 90 days are deleted.

## Messages

Every `data` is a binary message. Its first byte is the type:

| Type | Message | Noise |
| --- | --- | --- |
| `0x01` | session handshake, controller → host | `Noise_KK_25519_ChaChaPoly_BLAKE2s`, message 1 |
| `0x02` | session handshake, host → controller | KK, message 2 |
| `0x03` | session transport | KK transport |
| `0x04` | queued request, controller → host | `Noise_K_25519_ChaChaPoly_BLAKE2s`, one-way |
| `0x05` | pairing, controller → host | `Noise_IKpsk2_25519_ChaChaPoly_BLAKE2s`, message 1 |
| `0x06` | pairing, host → controller | IKpsk2, message 2 |
| `0x07` | session closed | none |

- Bytes 1..9 are an 8-byte session id chosen by the controller. A controller
  may have one session per host at a time; a new handshake replaces it.
- The rest is the Noise message.
- Prologue for every pattern: the ASCII bytes `myDownloader/1 ` followed by
  the room id.
- `0x07` carries only the session id and makes the other side drop that
  session. A host sends it when it revokes the controller or when the
  controller's role changes.
- Anything that fails to decrypt, has an unknown type, or comes from a device
  the receiver does not know is dropped without an answer. Such drops are
  logged as counts only.

### Sessions (KK)

- The controller starts a session when a screen first needs the host. Both
  sides already know each other's static key from pairing.
- The handshake payloads are JSON:
  - Message 1: `{ "name": …, "kind": "desktop"|"android", "app": "<version>" }`
  - Message 2: `{ "name": …, "role": "full"|"addOnly", "app": "<version>" }`
- The host answers message 1 only for a controller in its device list. It
  takes the role from its own list, never from the controller.
- Transport plaintext is chunked:
  - Byte 0 is `0` for the last chunk of an application message, `1` if more
    follow. The rest is up to 60000 bytes of the message.
  - A reassembled message is at most 16 MiB.
- Application messages are JSON:
  - `{ "t": "req", "id": <u32>, "cmd": "<Commands key>", "args": {…} }`
  - `{ "t": "res", "id": <u32>, "ok": true, "result": … }` or
    `{ "t": "res", "id": …, "ok": false, "error": "<text>" }`
  - `{ "t": "attach", "on": true|false }`: whether the controller wants this
    host's events.
  - `{ "t": "evt", "name": "<Events key>", "payload": … }`: only while
    attached. `downloads:progress` is merged and sent at most once a second.
    `remote:*` and `share:*` events are never forwarded.
- The host checks every request, every time, against its current device list:
  1. the controller is still listed;
  2. `cmd` is a known command and not in `REMOTE_DENIED`;
  3. a controller with role `addOnly` may only call `REMOTE_ADD_ONLY`.
  A refused request gets `ok: false` with
  "This operation is not allowed from a remote device" or
  "This device may only add links". Nothing is run.
- Requests run through the same code as the local Tauri commands (one
  dispatcher), with the same validation.
- A session that sees no traffic for 10 minutes is dropped by both sides. Any
  socket reconnect also drops the session.
- Replay inside a session is prevented by the Noise nonce. A replayed
  handshake message 1 starts a new session that the replayer cannot use.

### Queued requests (K, one-way)

Used only for `add_links_text` when the host is offline (presence says so, or
a send was answered `offline`).

- The plaintext is
  `{ "t": "queued", "mid": "<16 random bytes, hex>", "at": <unix seconds>, "cmd": "add_links_text", "args": {…} }`.
- The host handles it only when all of these hold:
  - the sender is in its device list;
  - its role allows `add_links_text`;
  - `at` is no more than 8 days old and no more than 10 minutes in the
    future;
  - `mid` has not been seen in the last 8 days. Seen ids are stored.
- Then the host acks the relay message (`ack`) whether it handled the request
  or refused it, and emits `remote:links-added`.
- Weaker than a session: no forward secrecy if the controller's private key
  is later stolen. This is accepted for a list of links.

## Pairing

1. On the host, `start_pairing(role)` makes:
   - a pairing token, registered at the relay with
     `member-add { device: "pair-" + 8 random hex, ttl: 600 }`;
   - a 32-byte PSK.
2. The offer text is `mydl1:` + base64url (no padding) of the UTF-8 JSON
   `{ "v": 1, "relay": "<url>", "room": "<room>", "host": "<deviceId>", "hostKey": "<b64url public key>", "hostName": "…", "pairDevice": "pair-…", "token": "<pairing token>", "psk": "<b64url 32 bytes>", "role": "full"|"addOnly", "exp": <unix seconds> }`.
   - The UI shows it as a QR code and as text to copy.
   - It is a secret: never logged, never stored in SQLite, and cleared from
     memory when the offer ends.
3. The controller (`pair_with_host`):
   - parses and checks the offer (version, expiry, relay URL rules as in
     `set_remote_config`);
   - connects to the room with the pairing token;
   - sends `0x05` to the host:
     - IKpsk2, initiator = controller, responder static = `hostKey`, PSK =
       `psk`;
     - payload `{ "name": …, "kind": …, "deviceId": …, "app": … }`.
4. The host checks that:
   - the offer is still open;
   - `deviceId` equals the id derived from the initiator static key in the
     handshake;
   - the device is not already listed. A listed one is re-paired: replaced
     and its old member token removed.

   Then it:
   - makes a member token for the controller and registers it
     (`member-add`, no ttl);
   - stores the device with the offer's role;
   - answers `0x06` with payload
     `{ "memberToken": "…", "hostName": …, "role": … }`;
   - removes the pairing member and closes the offer. One success ends the
     offer.
   - Five failed `0x05` attempts (bad PSK, bad payload) also end the offer.
5. The controller stores the host (id, name, static key, relay URL, room,
   role, member token) and reconnects with its member token.

Why a relay cannot take over pairing:
- It never sees the PSK or the host's private key, so it cannot complete
  IKpsk2 as either side.
- The offer travels outside the relay: on the screen, as a QR code or as text
  the user copies.

## Revocation and role changes

`revoke_device(id)` on the host:
1. removes the device from the list;
2. sends `0x07` to the device's open session;
3. sends `member-remove`, which closes its socket and drops its queued
   messages;
4. emits `remote:devices`.

From then on:
- the relay rejects its token;
- the host would drop its messages anyway, since the device is unknown.

`update_device` with a new role sends `0x07`, so the next session gets the
new role.

## Relay URL rules

- `https://` only.
- `http://` is allowed only for loopback (`127.0.0.1`, `[::1]`, `localhost`),
  for local tests with `wrangler dev`.
- No credentials in the URL, no query, no fragment.
- WebSocket URLs are derived (`wss://` / `ws://`).
- Certificates are verified (rustls with the platform roots). Nothing in the
  protocol depends on TLS for confidentiality.

## Storage

Desktop:
- **Keychain**: one entry, service `io.github.halz.mydownloader`, account
  `remote`. Its value is the JSON
  `{ "privateKey": "<b64url>", "hostToken": "<b64url>", "memberTokens": { "<hostId>": "<b64url>" } }`.
- **SQLite tables**:
  - `remote_config` (one row): enabled, relay URL, device name, room id,
    extension enabled and port.
  - `remote_devices`: id, name, kind, role, public key, paired at,
    last seen.
  - `remote_hosts`: id, name, public key, relay URL, room, role, last seen.
  - `remote_seen`: mid, at.
  - `extension_clients`: id, name, origin, token SHA-256, paired at,
    last used.
- Logs and error texts never contain tokens, PSKs, offers, keys or message
  contents.

Android: the same records, kept in app-private files. The Android app has no
host side.

## Browser extension endpoint (desktop, loopback)

The extension talks only to the myDownloader on the same PC. That app adds
the links itself, or forwards them to another PC it controls with
`add_links_text` through the relay.

- **Off by default.** When on (`extensionEnabled`), the endpoint listens on
  `127.0.0.1:<extensionPort>` only, never on other interfaces.
- **Checks on every request**, failing with 403 and no detail:
  - `Host` is exactly `127.0.0.1:<port>` or `localhost:<port>`. This defeats
    DNS rebinding.
  - `Origin` is present and starts with `chrome-extension://` or
    `moz-extension://`. Any `http(s)://` or `null` origin is rejected.
  - Except for `/v1/pair`:
    - `Authorization: Bearer <token>` matches a paired extension;
    - `Origin` equals the origin recorded for it at pairing.
  - `POST` bodies must be `Content-Type: application/json`, at most 64 KiB.
- **No CORS headers are sent.** Extensions with host permission for
  `http://127.0.0.1/*` do not need them; web pages are refused anyway.
- **Endpoints**:
  - `POST /v1/pair`, body `{ "code": "…", "name": "Chrome" }` →
    `{ "id": "…", "token": "…" }`.
    - `code` comes from `start_extension_pairing`. It is single-use and
      valid for 10 minutes. Five wrong codes end the current code.
    - The request's `Origin` is recorded.
    - The token is 32 random bytes, base64url; only its SHA-256 is stored.
  - `GET /v1/targets` → `[{ "id": "local", "name": "<this PC>", "online": true }, { "id": "<hostId>", "name": …, "online": …, "role": … }, …]`.
    The list is this PC plus the hosts it controls.
  - `POST /v1/links`, body
    `{ "target": "local"|"<hostId>", "text": "…", "sourceUrl": "…"|null }` →
    `AddLinksResult`.
    - `local` runs `add_links_text` here.
    - A host runs it there through `remote_invoke`; it is queued if that host
      is offline.
    - Each request emits `remote:links-added` with the extension's name.
- A revoked extension's token is rejected at once.

## Versioning

- The `1` in `mydl1:`, the prologue and the `/v1/` paths is the protocol
  version.
- A device that receives a newer version answers with a clear error ("This
  device's myDownloader is older; update it") and does not guess.
