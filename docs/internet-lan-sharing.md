# Sharing a world on the internet

A player opens their world to LAN as usual and gets an **address** they can send a friend. The
friend pastes it into Direct Connection and joins. No port forwarding, no router setting, no
account, and no server of ours in the middle.

It works from a home connection the player cannot configure: from behind a router, from
carrier-grade NAT (CGNAT) on mobile and many fibre connections, and from a symmetric NAT.

## What it is built on

Open to LAN already listens on a local TCP port and speaks the vanilla protocol. This feature puts
an [iroh](https://iroh.computer) tunnel in front of that port. iroh:

1. registers the host with a public **relay**, so both ends can always reach each other;
2. tries to **punch a direct path** between the two computers (UDP hole punching), for the lowest
   latency;
3. **falls back to the relay** when no direct path can be punched, which is the CGNAT and
   symmetric-NAT case.

The game's TCP stream crosses unchanged in every case, so the integrated server sees an ordinary
LAN guest. Nothing in the protocol, the world or guest handling changes, and every LAN feature —
chat, skins, the player list — works over the tunnel.

```
 friend's game                                                          host's game
 ┌──────────────┐ 127.0.0.1:P  ┌───────────┐        QUIC over iroh        ┌───────────┐ 127.0.0.1:LAN ┌──────────────┐
 │ client       │─────────────▶│ guest end │═══ direct, or via relay ═══▶│ host end  │───────────────▶│ integrated   │
 │ (unchanged)  │              │           │                              │           │                │ server (LAN) │
 └──────────────┘              └───────────┘                              └───────────┘                └──────────────┘
```

## The address

A world's address is its endpoint's **public key**, 32 bytes written in z-base-32 as 52 symbols.
It is derived from a key file kept in the world's own folder (`<world>/horizon-lan/lan-iroh.key`),
so:

* reopening a world gives the **same address**, and a friend's Direct Connection entry keeps
  working;
* two worlds are told apart by their address;
* deleting the key file gives the world a new address and breaks old links — it costs nothing else.

### The label and the code

Players see two different things, on purpose:

| What | Looks like | What it is |
| --- | --- | --- |
| **label** | `abcde12345.friends.horizon.dev` | the first ten symbols of the key, plus a domain that is **decoration only**. Nothing resolves it, it is never dialled. Its whole job is to let a player tell two worlds apart in a chat log without reading 52 symbols. |
| **code** | `hzn1-KM4RA-…-E96` | what actually joins: the whole key plus a per-session secret, in groups of five, ending with a two-symbol checksum so a mistyped symbol is caught before anything is dialled. |

The chat shows the **label** and the click copies the **code**. That is why the link text and what
lands in the clipboard differ.

### Why a secret, if the key is the address

A public key is public: anyone who learns it can dial the endpoint. So joining also needs a
**128-bit secret**, fresh every time the world is shared. The host compares it before it will carry
a guest. Knowing the address is not enough to join, and stopping and restarting the share
invalidates every code handed out before.

The comparison is constant-time (`wire::secret_eq`), and the host says "someone tried an address
that doesn't match" in chat rather than staying silent.

## What the player sees

Sharing on the internet, the chat gets a line with the address as a green link:

```
[Horizon] World open on the internet: [abcde12345.friends.horizon.dev] (click to copy the join code)
```

Hovering the link says "Click to copy the join code". Clicking copies the code and confirms:

```
Address copied. Friends paste it into Direct Connection or the server list.
```

As guests arrive, chat says how they were carried:

```
A friend joined: connected directly (point-to-point).
A friend joined: connected through a relay.
```

The status line on the Friends screen reads the same thing continuously, for example
`abcde12345.friends.horizon.dev (relay connected) — 1 friend(s) here`.

When the share cannot start, the reason is in chat rather than in a log file, for instance
`Couldn't share on the internet: Couldn't open the LAN tunnel: …`.

## Using it

* **In game** — the pause menu's **Friends** button opens *Play with Friends*;
  **Share on Internet** starts the share (opening the world to LAN first if it isn't).
  **Stop Internet** ends it.
* **From a terminal** — `horizon-ctl internet share|stop|status` answers in JSON, e.g.
  `{"sharing":true,"label":"abcde12345.friends.horizon.dev","code":"hzn1-…","relay_connected":true,"guests":0,…}`.
* **Joining** — the friend pastes the code into Direct Connection.

## Where the code is

| Path | What |
| --- | --- |
| `crates/horizon-lan-iroh/` | the tunnel: `host.rs` (accept, proxy to the LAN port), `guest.rs` (dial, loopback port), `address.rs` (label, code, checksum), `identity.rs` (the key file), `wire.rs` (the hello and its refusal codes), `proxy.rs` (byte copying), `reach.rs` (which of this machine's addresses to advertise) |
| `crates/horizon-client/src/game/network/internet_share.rs` | the game side: starting and stopping, the chat line, `horizon-ctl internet` |
| `crates/horizon-client/src/net.rs` | the guest side: `is_share`, `join_share`, and the masking of a code in logs |
| `crates/horizon-client/src/game/network/friends/screen.rs` | the **Share on Internet** button |
| `third_party/iroh/` | iroh 1.6.0 built without its `cdylib` (see the README there) |

The feature is `internet-share`, on by default through `horizon-extras`. It has two halves, and
both need it: the host's (`game/network/internet_share.rs`, in `horizon-client`) and the guest's
(`net.rs`, which `horizon-client` only re-exports from `horizon-client-lib`), so the feature
forwards to `horizon-client-lib/internet-share`. Without either half the game compiles as before,
the button does nothing, and a pasted code is refused by name rather than dialled as a host name —
`net::is_share` is a prefix test that needs no tunnel, so a code is masked in the log in every
build.

## Robustness

| Situation | What happens |
| --- | --- |
| No relay reachable | the share still starts and works point-to-point; the status line says so instead of claiming a route it doesn't have. If the endpoint can't bind at all, the share fails with a reason in chat and the world stays open to LAN. |
| Host behind CGNAT or symmetric NAT | iroh never gets a direct path and carries the session over the relay. This is the case the feature exists for. |
| Host closes the world | `lan_close` stops the share (`internet_share_lan_closed`), the endpoint closes and the address stops answering. |
| Player stops sharing | same, and every join code handed out before stops working. |
| Wrong or stale code | the guest is refused with `WrongSecret`; the host notes it in chat. |
| Different game version | refused with `VersionMismatch`, and the host's version is sent back so the guest is told which one to use. |
| World full | refused with `Full`; at most `MAX_GUESTS` (8) are carried at once. |
| A peer sends garbage | the hello is length-checked before anything is allocated (`MAX_HELLO`), and a peer that never finishes its hello is cut off after 10 seconds. |
| A peer stops reading | the refusals are written and flushed **before** the connection closes, so the guest gets the reason rather than "connection lost". |
| The key file is damaged | the player is asked whether to replace it; a replacement changes the world's address, so it is never silent. |

## Testing

### The crate's own tests

```bash
cargo test -p horizon-lan-iroh
```

46 tests. The unit tests cover the address (round-tripping a code, the checksum catching a typo,
case/spaces/dashes, a bare address being refused, telling a code from a host name, the secret
encoding, label vs fingerprint), the
key file (stability across reopen, a damaged file, a nested folder, owner-only permissions on Unix)
and the wire format (a truncated hello, a bad magic, over-long fields, another version, the reply
bytes).

The integration tests (`tests/tunnel.rs`) start a **real TCP server**, a **real iroh endpoint** and
a **real guest connection**, and check that:

* a guest reaches the LAN server and its bytes come back (`HELLO-FROM-LAN`, then an echo);
* a wrong secret is refused and the host notices;
* a different game version is refused and told the host's version;
* stopping the host closes the address, and a stopped host accepts nothing;
* a world folder keeps its address across restarts;
* a code carries the address and a fresh secret each time.

These bind loopback endpoints with `Relays::Disabled`, so they pass with no internet at all.

The guest side has its own two tests in the same file: a real `JoinCode` is dialled through
`join_code` (addresses from the host itself, so no DNS), the tunnel is detached the way the game
detaches it, and the LAN stream still crosses; a code with the wrong secret is refused as a stale
code before any port opens. `address::is_code` is what tells a code from a host name.

### By hand, on one computer

1. Two game folders, or two computers on the same LAN.
2. Host: open a world, pause menu → **Friends** → **Share on Internet**. A line appears in chat
   with the address.
3. Copy the code (click the link, or `horizon-ctl internet status` for the `code` field).
4. Guest: **Direct Connection**, paste the code, **Join Server**.
5. The host's chat says `A friend joined: connected directly (point-to-point)` on a LAN, or
   `through a relay` when the path could not be punched.

To confirm the relay path is exercised, share from a mobile hotspot (CGNAT) and join from another
network.

## Privacy: who sees what

* **Friends with the code** see the world, obviously, and the host's addresses — as with any server
  address.
* **The relay** carries bytes but cannot read them: the QUIC connection is encrypted end to end
  between the two endpoints, and the relay sees ciphertext, sizes and timing only.
* **Horizon** runs no service for this and the game sends nothing about it
  ([telemetry.md](telemetry.md)).
* The key file stays on the host's disk under the world's folder.

## Known limits

* **One world per endpoint id.** The address is per world folder, not per share.
* **The code is long** (82 symbols). It is meant to be pasted, not typed; a typed code is
  checksummed so a slip is caught rather than dialled.
* **`friends.horizon.dev` resolves to nothing.** It is a readability label only. A future version
  could serve short names from a domain, which would make typed addresses possible; that needs a
  service nothing here runs.
* **No rendezvous for discovery.** Friends need the code. Nothing lists open worlds.

## Joining: a code in Direct Connection

The guest end (`horizon_lan_iroh::join`) dials the host, checks the reply and exposes the world on
a loopback port, which the client then joins like any server (`net.rs`'s `join_share`). There is no
ticket and no token: the secret in the code is the capability, checked by the host before it
carries anything.

A pasted code goes straight into **Direct Connection**, which takes it although
`ServerAddress.isValidAddress` would refuse it (a code is longer than a DNS label). `net::is_share`
is the test — the `hzn1-` prefix and a dash — and it is the same test the client uses to:

* keep the code out of `servers.dat` (`remember_direct_join`), where its secret would outlive the
  share;
* keep it out of the log and the crash report (`shown_address` says `Friend's world (shared link)`);
* keep it off the terrain cache on disk, whose folders are named by address (`world_update.rs`);
* skip the DNS lookups an address gets (SRV redirect, older-server ping, "is this server local").

The tunnel the guest opens keeps itself alive: the join happens on the network thread, which no
handle from the join screen reaches, so `Join::detach` moves its runtime to a thread that ends with
the game's connection (or two minutes after the port opens, if nothing ever connects to it).
