# Decision 011: Scan-response preference, owner-only advertisements, and game-aware activity

**Date:** 2026-12-27  
**Status:** Accepted  
**Context:** Live Steam Deck, X1C7 laptop, Galaxy A57, and Galaxy Buds3 FE testing of `v1.0.2-rc.1` through `v1.0.2-rc.5`.

## Decision

1. **Prefer the BlueZ scan-response carrier over extended advertising** when
   both are confirmed. The scan-response carrier carries the complete 26-byte
   MCF envelope in a single 30-byte manufacturer AD entry with an empty primary
   manufacturer map. Extended advertising remains the next carrier before the
   22-byte base fallback.
2. **Only the host that owns the Buds advertises to the phone.** Multi-host
   non-owners keep their account advertisement cleared so the phone sees one
   effective Auto Switch peer. Desired audio and Buds ownership are replayed
   from the coordinator after any transport/advertiser restart; advertiser
   failures are retried with a bounded delay rather than silently stopping.
3. **Make local runtime state observable.** The daemon writes a credential-free
   `status.json` snapshot (audio, Buds ownership, advertiser registration and
   carrier, phone command channels, call state, last ownership/route records).
   `seuil status [--json]` reads it; `seuil doctor` reports user-unit active
   state and appends the live summary.
4. **Treat a focused Steam game's held audio stream as active through silent
   moments.** Stream activity recognizes PipeWire `Game` roles and Steam game
   processes (systemd `app-steam-app*` scope, `/proc` ancestry, or Steam launch
   environment markers), and Gamescope focus atoms in Gaming Mode. A held game
   stream keeps `AudioState::Streaming` while it remains RUNNING, uncorked, and
   unmuted, preventing false idle flips and mid-game yields. Notification/alert
   roles and `speech-dispatcher-dummy` sinks are ignored. A focused-game
   transition emits a fresh acquisition opportunity for continuous gameplay.
5. **Keep phone arbitrated release authoritative.** Phone-initiated
   `BUDS_SWITCH` requests still release local profiles and pause MPRIS. No
   periodic aggressive reclaim is added: continuous replay requests can steal
   the Buds while the phone is still playing, and Samsung MCFDS advertises no
   PC foreground/playing state that would justify such a loop.

## Rationale and evidence

- The scan-response complete-envelope path was verified against Samsung MCFDS
  and live phones, and a live Deck run on 2026-12-27 showed phone-initiated
  handoffs (`Phone requested a Buds handoff`) succeeding after the Deck moved
  from `carrier=extended` to `carrier=scan_response`.
- Extended advertising was not proven to reach the phone scanner in this
  environment; making it second preserves it for adapters without scan response.
- Owner-only advertising prevents the phone from seeing two active Auto Switch
  peers; the previous restart bug re-enabled a laptop advertisement after a
  transport restart and was fixed by replaying a full desired-state snapshot.
- Research on Samsung Continuity/MCFDS found no PC foreground-app field in Auto
  Switch; ownership follows playback/audio takeover commands. Gamescope focus
  and Steam process ownership are therefore local activity gates, not protocol
  claims. Reintroducing periodic reclaim without a phone-idle signal would
  recreate the earlier stealing behavior.

## Consequences

- Hosts without BlueZ experimental mode fall back to the 22-byte base payload
  (no type-3 Buds record) and cannot advertise ownership for phone-initiated
  handoff; enabling experimental mode enables scan response on those hosts.
- `seuil status` requires the daemon to have written a recent snapshot and
  reports a stale/stopped state otherwise. Game detection degrades safely to
  the existing peak/window rules when PipeWire, `/proc`, or Gamescope probes are
  unavailable.
- A game held open in a silent menu stays `Streaming` until its stream is
  closed, corked, or muted; phone requests still release the Buds immediately.
