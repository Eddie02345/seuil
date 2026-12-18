# Decision 006: Galaxy A54 Peer NS/AP Mapping (Network Metadata)

## Status
Accepted (2026-12-18)

## Context
Open issue #13: peer device context reuses the Ctx record shape, and the
earlier NS audio-state decision (`DECISIONS.md:12`, 2026-11-18 protocol model)
treated the NS byte as an audio-state anchor. Applying that anchor to peer
advertisements misreads network state as audio state. A Galaxy A54 peer
provided the verified observation for the peer-side byte meaning.

## Decision
In peer device context, NS is a network-status bitset and peer context
metadata:

- Peer NS bit 2 (`0x04`) indicates Wi-Fi association.
- The optional AP byte derives from the peer's Wi-Fi BSSID and is used for
  Continuity access-point comparison.
- Peer NS and AP are network metadata only: they never feed audio-state
  parsing or handoff audio state.
- Earbud-format NS audio-state parsing is unchanged (`0x48` streaming, `0x08`
  idle, other disconnected, per `docs/PROTOCOL_SPEC.md` section 2.6).
- Call policy consumes an explicit call-state observation rather than
  inferring call state from peer NS or audio-state bytes.

This mapping supersedes the earlier NS audio-state decision for peer context
only. It is recorded in `docs/PROTOCOL_SPEC.md` section 2.11.

## Rationale
- The verified A54 observation shows bit 2 tracks Wi-Fi association, not audio
  playback, in peer context.
- Deriving AP from the Wi-Fi BSSID matches how Continuity compares
  access points between peers.
- Keeping earbud parsing untouched preserves the verified audio-state anchor
  that the handoff policy depends on.
- An explicit call-state observation gives call policy a source that does not
  shift with network metadata.

## Alternatives Considered
- Reuse the earbud NS anchor for peers. Rejected: it misreads network state as
  audio state and can trigger wrong handoffs.
- Ignore peer NS and AP entirely. Rejected: Wi-Fi association and AP
  comparison are useful Continuity context once treated as metadata.
- Infer call state from peer NS bits. Rejected: unverified and unstable;
  call policy now uses an explicit observation.

## Consequences
- Positive: peer context parses correctly on the A54; audio-state parsing and
  handoff behavior are unchanged for earbuds.
- Negative: peer NS bit semantics beyond bit 2 remain unverified and must not
  be depended on.
- Neutral: the earlier NS audio-state decision stays authoritative for
  earbud-format advertisements.

## References
- Protocol notes: `docs/PROTOCOL_SPEC.md` section 2.11
- Specification: `specs/spec-open-issues-fixes.md` (peer NS/AP and explicit call-state requirements)
- Requirements: `docs/requirements/FR-NFR-seuil-open-issues.md` FR-035, FR-036
- Acceptance: SC-104
- Decision log entry: `DECISIONS.md` (2026-12-18: Peer NS and AP are network metadata)

## Related Decisions
- 001-samsung-continuity-implementation.md (advertisement structure)
- DECISIONS.md:12 (earbud NS audio-state decision, unchanged for earbuds)
