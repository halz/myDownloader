# Remote control protocol (version 1)

This is the specification for operating myDownloader from another device:
the Android app, another PC running myDownloader, and the browser extension
(through the PC it runs on). The commands and events visible to the UI are
in `src/lib/types.ts`; this file defines how they travel.

Terms:
- **host**: a PC running myDownloader that is operated remotely.
- **controller**: a device that operates a host: the Android app, or another
  PC. A PC can be a host and a controller at the same time.
- **tailnet**: the owner's Tailscale network. Every PC and the phone run
  Tailscale and are in the same tailnet. Controllers connect to hosts
  directly over it. There is no server of our own in between.

## Goals and non-goals

- Only devices the owner paired on the host can operate it.
  - Anything else that can send packets to the host's port is refused
    before any command runs: another tailnet device, a device on the same
    LAN, or a process on the host.
  - So is a device that stole a token but not the matching private key.
- Commands, results and events are encrypted and authenticated end to end by
  the app (Noise), in addition to Tailscale's WireGuard. A path that bypasses
  Tailscale (the host's LAN interface) reveals nothing and cannot forge
  anything.
- A controller removed on the host can do nothing further.
- No secret leaves the host. Commands in `REMOTE_DENIED` (passwords, API
  keys, the local screen and file manager, the remote setup) are refused for
  every remote caller, whatever it sends.
- Not goals:
  - hiding that a host is reachable;
  - protecting a host from a device the user paired and has not removed (a
    'full' controller is trusted with everything outside `REMOTE_DENIED`);
  - protecting a device whose own storage is compromised;
  - working without Tailscale (no port forwarding, no public exposure).

## Identities

- Every device has one static X25519 key pair, made on first use.
  - Desktop: the private key is kept in the OS keychain (see "Storage").
  - Android: in a file in the app-private data directory, excluded from
    backups.
- **Device id**: the first 16 bytes of BLAKE2s-256(public key), base32 (RFC
  4648 alphabet, lowercase, no padding), 26 characters.

## Listening (host)

- **Default off.** When remote control is on, the host listens on TCP
  `listenPort` (default 47822).
- **Bind addresses.** It binds to each of its tailnet addresses only, one
  socket per address, never `0.0.0.0` or `::`:
  - IPv4 in `100.64.0.0/10`;
  - IPv6 in `fd7a:115c:a1e0::/48`;
  - and only on Tailscale's own interface. Linux and Windows: the interface
    name contains "tailscale" (any case), so a Linux host needs Tailscale's
    default interface name (`tailscale0`; a custom `--tun` name makes the
    state `no_tailnet`). macOS: `utun*` (Tailscale's tunnel has no
    distinctive name there), so any `utun` carrying a 100.64/10 or
    `fd7a:115c:a1e0::/48` address qualifies. An address in these ranges on
    another interface (a LAN, a container network, another VPN) is ignored,
    neither bound nor advertised.
- **No tailnet address.** If the host has none (Tailscale not installed, not
  running or logged out), the state is `no_tailnet` and it checks again every
  30 s. Addresses that appear or disappear are bound or released. Failing to
  bind sets `error` with the reason.
- **One endpoint.** `GET /v1/ws` with `Upgrade: websocket`. Every other path
  or method gets 404 with an empty body.
- **Upgrade checks.** All failures get 401 or 403 with an empty body:
  - `Authorization: Bearer <token>` must match one of:
    - a paired controller's **access token**, issued at pairing;
    - the open pairing offer's **pairing token**.

    Only SHA-256 hashes of tokens are stored, and they are compared in
    constant time.
  - A request with an `Origin` header is refused. Browsers send one; our
    clients do not.
  - At most 4 concurrent sockets per token, 64 overall. When a fifth socket
    of a token authenticates, the **oldest** socket of that token is closed:
    the newest wins, so a stolen token cannot keep the owner out. Sockets
    without a session go first; one with a session is closed only when all of
    the token's sockets have one. A token without the key can open sockets
    but not sessions, so it cannot cut the owner's session.
- **Before the upgrade.** A connection that has not finished the HTTP
  upgrade is cut after 5 s (the WebSocket library accepts at most 64 KiB of request), and counts
  against caps of 32 such connections at once and 8 per source address.
  A new connection is never refused for the caps: an older one is closed
  instead. Within an address the oldest goes (newest wins); with 32 in all,
  the oldest of the address that holds the most goes. So addresses that hold
  silent connections cannot keep the owner out: the owner's connection from
  its own address is never the one evicted while another address holds more.
- **What the token is for.** It binds the socket to one device id, or to
  "pairing". It only keeps strangers from opening sockets: everything after
  the upgrade must also pass the Noise checks below.
- **Rate limits.** 600 messages per minute per socket. Beyond that the socket
  is closed with code 4008.
- **Liveness.**
  - A session socket must complete the KK handshake within 10 s of the
    upgrade (and within 10 s after its session ended), or it is closed.
    `0x07` without a session counts as no traffic.
  - The host sends a WebSocket ping every 30 s and closes the socket when no
    pong arrives within 60 s.
  - A send on a socket may take at most 10 s, or the socket is closed.
    Revoking a controller, a config change and turning remote control off
    close a socket also while a send is blocked; events still queued for it
    are dropped.
- **Address checks.** The host does not trust the source address. Tailscale
  already checks it; the app checks the token and the keys.

## Connecting (controller)

- The controller keeps each host's addresses and port from pairing. It tries
  them in order: IPv4 first, then IPv6, a 5 s connect timeout each. The
  WebSocket URL is plain `ws://<address>:<port>/v1/ws`; TLS is not used,
  because Noise and WireGuard already protect the connection.
- In its session handshake, the host sends its current addresses. The
  controller updates its list, so a host whose tailnet address changes is
  still found.
- **Reachability** is "a session handshake completed within the last
  minute". Hosts with a screen attached are pinged with a session ping every
  20 s. Other hosts are probed only when something is sent to them, plus
  once a minute for hosts with pending links.
- **Dead connections.** A session ping unanswered for 15 s drops the
  connection. A request is not sent on a connection that has been silent for
  30 s without a session ping first, answered within 5 s; if it is not, the
  connection is dropped and made again once, then the request falls back as
  for an unreachable host (`add_links_text` is kept, other commands fail).
  While a request waits and nothing has arrived for 10 s, the connection is
  pinged with a 5 s deadline; no pong fails every waiting request ("connection
  lost") and drops the connection. A request that merely times out does not
  drop the connection or fail the others.
- **Reconnects** use backoff 1 s → 60 s with jitter.

## Messages

Every WebSocket message is binary. Its first byte is the type:

| Type | Message | Noise |
| --- | --- | --- |
| `0x01` | session handshake, controller → host | `Noise_KK_25519_ChaChaPoly_BLAKE2s`, message 1 |
| `0x02` | session handshake, host → controller | KK, message 2 |
| `0x03` | session transport | KK transport |
| `0x05` | pairing, controller → host | `Noise_IKpsk2_25519_ChaChaPoly_BLAKE2s`, message 1 |
| `0x06` | pairing, host → controller | IKpsk2, message 2, then the confirmation answer |
| `0x07` | session closed | none |

Framing:
- The rest of the message is the Noise message. `0x07` has no further
  content and makes the other side drop the session. A host sends it when it
  revokes the controller or changes its role.
- One socket carries at most one session. A new handshake on the socket
  replaces the old session.
- Prologue for every pattern: the ASCII bytes `myDownloader/1 ` followed by
  the host's device id.
- WebSocket messages are at most 64 KiB.

The host also checks identity at the handshake:
- **The token must match the key.** A session socket's token belongs to one
  controller, and the KK handshake must prove that controller's static key.
- **No session on a pairing socket.** A pairing token's socket may only carry
  `0x05`.
- A mismatch closes the socket (code 4003).

Anything that fails to decrypt, has an unknown type, or arrives out of order
closes the socket. Such events are logged as counts only.

### Sessions (KK)

- Both sides know each other's static key from pairing. The controller
  starts a session when it first needs the host.
- Handshake payloads are JSON:
  - Message 1: `{ "name": …, "kind": "desktop"|"android", "app": "<version>" }`
  - Message 2: `{ "name": …, "role": "full"|"addOnly", "app": "<version>", "addresses": [ … ], "port": <n> }`
- The host answers message 1 only for a controller in its device list. The
  role comes from the host's own list, never from the controller.
- **Chunking.** Transport plaintext is chunked. Byte 0 is `0` for the last
  chunk of an application message and `1` if more follow. The rest is up to
  60000 bytes of the message. A reassembled message is at most 16 MiB.
- **Application messages** are JSON:
  - `{ "t": "req", "id": <u32>, "cmd": "<Commands key>", "args": {…} }`
  - `{ "t": "res", "id": <u32>, "ok": true, "result": … }` or
    `{ "t": "res", "id": …, "ok": false, "error": "<text>" }`
  - `{ "t": "attach", "on": true|false }`: whether the controller wants this
    host's events.
  - `{ "t": "evt", "name": "<Events key>", "payload": … }`, only while
    attached, and only to a `full` controller (an `addOnly` controller sees
    no download names). `downloads:progress` is merged and sent at most once a second.
    A new session starts with nothing of the last one: no attach, no pending
    progress, and no `evt` before it attaches.
    `remote:*`, `share:*` and `clipboard:links` (the host's clipboard) are
    never forwarded.
  - The controller attaches to the host its screens operate (`remote_attach`)
    and detaches from the previous one.
  - `{ "t": "ping" }` / `{ "t": "pong" }`
- **Checks on every request.** The host checks each request against its
  current device list:
  1. the controller is still listed;
  2. `cmd` is a known command and not in `REMOTE_DENIED`;
  3. an `addOnly` controller may call only `REMOTE_ADD_ONLY`.

  A refused request gets `ok: false` with "This operation is not allowed
  from a remote device" or "This device may only add links", and nothing
  runs.
- **One dispatcher.** Requests run through the same code as the local Tauri
  commands, with the same validation.
- **Timeouts.** A session idle for 10 minutes is dropped by both sides.
  Requests time out on the controller after 60 s, or 120 s for
  `check_links`, `add_links_text` and `add_package`.
- **Replay.** The Noise nonce prevents replay inside a session. A replayed
  handshake message 1 starts a new session the replayer cannot use.

### Links for a host that cannot be reached

- `add_links_text` through `remote_invoke` to a host that cannot be reached
  is kept on the controller:
  - Android: app-private storage. Desktop: SQLite.
  - The record is the args, a `requestId` (16 random bytes, hex) and the
    time it was made.
  - The result is `{ queued: 0, skipped: 0, deferred: true }`.
- When the host is reachable, the controller sends each kept request as a
  normal session request. The `args` carry an extra
  `"requestId": "<hex>"`. The host remembers request ids for 8 days and
  answers a repeated id with the result it gave the first time, without
  adding again. A resend after a lost answer therefore adds nothing twice.
- When the host answers a kept request with an error, the request stays and
  is tried again after 1 min, then 2 min, doubling up to 1 h. After the
  fifth failed delivery it is dropped and `RemoteHost.pendingError` is set
  to the host's error text. A delivery that succeeds clears the error, unless
  something was dropped in the same pass: the reason of a drop is set after
  the deliveries and stays until the next clean pass or until it is
  dismissed.
- A kept request older than 7 days is dropped, and `pendingError` says how
  many links were dropped ("N links could not be delivered within 7 days and were dropped").
- When the host refuses this device (the upgrade is answered with 401), the
  kept requests for it are dropped and `pendingError` says the PC no longer
  accepts this device.
- Kept rows whose args cannot be read are deleted and not counted.
- `RemoteHost.pendingLinks` is the number kept for that host.
  `pendingError` stays until a delivery succeeds or the user dismisses it
  (`dismiss_pending_error`); every change of it is announced with
  `remote:hosts`.
- **Request ids on the host.** At most 1000 per controller (the oldest are
  forgotten first), held under a lock per controller, and deleted when the
  controller is revoked, also when a request of it finishes afterwards.
- **Pages.** `add_links_text` and `check_links` read the link-list pages
  named in the text for a remote controller or for the browser extension
  only at public addresses: loopback, private (RFC 1918), link-local, CGNAT
  100.64/10, IPv6 unique-local and link-local, unspecified, multicast and
  broadcast addresses are refused, as are names that resolve to them and
  redirects to them (checked when the connection is made). Every refusal
  gives the same error ("This page cannot be read (internal address)"), so
  it says nothing about what listens there. No
  proxy is used for such reads. A page read for the owner at this PC is
  unchanged. A watch created or changed by a remote controller is marked and
  read the same way on every check, scheduled ones included; the mark stays
  until the watch is removed.
- **Links already in the list.** `add_links_text` skips a link whose file is
  already an item of the download list (queued, running, paused, or finished
  with its file present) and counts it as skipped, so a double send adds
  nothing twice. The check and the adding are one step per engine, so two
  sends at the same moment add it once.

## Pairing

1. On the host, `start_pairing(role)` makes a pairing token and a 32-byte
   PSK.
2. The offer text is `mydl1:` + base64url (no padding) of the UTF-8 JSON
   `{ "v": 1, "host": "<deviceId>", "hostKey": "<b64url public key>", "hostName": "…", "addresses": [ "100.x.y.z", … ], "port": <n>, "token": "<pairing token>", "psk": "<b64url 32 bytes>", "role": "full"|"addOnly", "exp": <unix seconds> }`.
   - The UI shows it as a QR code and as text to copy.
   - It is a secret: never logged, never stored in SQLite, and cleared from
     memory when the offer ends.
3. The controller (`pair_with_host`):
   - parses and checks the offer: version, expiry, and that every address is
     a tailnet address and the port is in range;
   - connects with the pairing token;
   - sends `0x05`:
     - IKpsk2, initiator = controller, responder static = `hostKey`, PSK =
       `psk`;
     - payload `{ "name": …, "kind": …, "deviceId": …, "app": … }`.
4. The host checks:
   - the offer is still open;
   - `deviceId` equals the id derived from the initiator static key;
   - a device already listed is re-paired: replaced, and its old access
     token invalidated.

   Then it:
   - makes an access token for the controller;
   - answers `0x06` with payload
     `{ "accessToken": "…", "hostName": …, "role": …, "addresses": [ … ], "port": <n> }`.

   The host cannot tell a wrong PSK from message 1, because the PSK enters
   the handshake only at the end of message 2. So it stores nothing yet. The
   controller proves it holds the PSK by sending a second `0x05` whose body is
   a transport message (the keys of the finished handshake) with the plaintext
   `{"t":"confirm"}`. Only then the host:
   - stores the device with the offer's role, the token hash and the public
     key;
   - answers `0x06` with a transport message `{"t":"ok"}` and closes the
     offer. One success ends the offer.

   An answered pairing that is never confirmed counts as a failed attempt.
   - Five failed `0x05` attempts (bad PSK, bad payload, wrong id) also end
     the offer.

   **Confirmation step.** With IKpsk2 the PSK is mixed in only at the end of
   message 2, so message 1 alone cannot prove that the controller knows the
   PSK. Therefore:
   - The host holds the new device, its token and the answer as pending.
   - The controller sends a second `0x05` with the transport-encrypted
     payload `{ "t": "confirm" }`. Only a controller that knows the PSK can
     produce it.
   - The host stores the device and closes the offer only after that
     decrypts. It then answers `0x06` with the transport-encrypted payload
     `{ "t": "ok" }`.
   - An answered pairing that is not confirmed within 30 s counts as one
     failed attempt, and nothing is stored.
5. The controller stores the host: id, name, static key, addresses, port,
   role and access token. It then opens a session socket with the access
   token.

Why someone in the network path cannot take over pairing:
- They never see the PSK or the host's private key, so they cannot complete
  IKpsk2 as either side.
- The offer travels outside the network: on the screen, as a QR code or as
  text the user copies.

`forget_host` on a controller removes the host locally only. The owner
should also revoke the device on the host, since a controller cannot do that
remotely.

A kept request that the host refuses because the controller was removed (the
upgrade gets 401) is dropped with an error shown to the user. It is not
retried until the 7-day limit.

## Revocation and role changes

`revoke_device(id)` on the host:
1. removes the device from the list, which invalidates its access token;
2. sends `0x07` to its open sessions and closes their sockets;
3. drops its remembered request ids;
4. emits `remote:devices`.

From then on its socket upgrades get 401.

`update_device` with a new role sends `0x07`, so the next session gets the
new role.

## Storage

Desktop:
- **Keychain**: one entry, service `io.github.halz.mydownloader`, account
  `remote`. Its value is the JSON
  `{ "privateKey": "<b64url>", "accessTokens": { "<hostId>": "<b64url>" } }`.
- **SQLite tables**:
  - `remote_config` (one row): enabled, listen port, device name, extension
    enabled and port.
  - `remote_devices`: id, name, kind, role, public key, access token SHA-256,
    paired at, last seen.
  - `remote_hosts`: id, name, public key, addresses, port, role, last seen.
  - `remote_pending`: host id, request id, args JSON, made at.
  - `remote_requests`: controller id, request id, result JSON, at.
  - `extension_clients`: id, name, origin, token SHA-256, paired at, last
    used.
- Logs and error texts never contain tokens, PSKs, offers, keys or message
  contents.

Android: the same records for the controller side, kept in app-private
files. The Android app has no host side.

## Browser extension endpoint (desktop, loopback)

The extension talks only to the myDownloader on the same PC. That app adds
the links itself, or forwards them to another PC it controls with
`add_links_text` over the tailnet, kept and sent later if that PC cannot be
reached.

- **Off by default.** When on (`extensionEnabled`), the endpoint listens on
  `127.0.0.1:<extensionPort>` only (default 47821, never equal to
  `listenPort`).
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
      valid for 10 minutes. Every attempt is checked and the right code is
      accepted at once, whatever came before. A wrong answer is held back for
      a second and wrong answers are handled one at a time, so guessing is
      slow; no attempt ends or blocks the code, so another process cannot
      spoil it. The code has 40 bits (32 letters and digits, 8 characters):
      even 10 000 guesses a second for the 10 minutes it lives are 6·10⁶ of
      1.1·10¹², about 5·10⁻⁶. It expires after its 10 minutes or when it is
      used.
    - The request's `Origin` is recorded.
    - The token is 32 random bytes, base64url; only its SHA-256 is stored.
  - `POST /v1/targets`, body `{}` → `[{ "id": "local", "name": "<this PC>", "online": true }, { "id": "<hostId>", "name": …, "online": …, "role": … }, …]`.
    The list is this PC plus the hosts it controls. It is a POST because
    Chrome sends no `Origin` on an extension's GET requests, and every request
    must carry the origin the token was paired from.
  - `POST /v1/links`, body
    `{ "target": "local"|"<hostId>", "text": "…", "sourceUrl": "…"|null }` →
    `AddLinksResult`.
    - `local` runs `add_links_text` here.
    - A host runs it there through `remote_invoke`, kept if that host cannot
      be reached.
    - Each request emits `remote:links-added` with the extension's name.
- A revoked extension's token is rejected at once.

## Versioning

- The `1` in `mydl1:`, in the prologue and in the `/v1/` paths is the
  protocol version.
- A device that receives a newer version answers with a clear error ("This
  device's myDownloader is older; update it") and does not guess.
