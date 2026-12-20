# Decision 005: Single Handoff Coordinator Authority and Pending-Exchange Lifecycle

## Status
Accepted (2026-12-18)

## Context
Open issue #12 showed the handoff path had no single decision authority. Media
watchers, connection watchers, the advertiser, and transport tasks could each
initiate or influence a transfer, so concurrent local playback and phone
requests raced. Duplicate or premature A2DP pulls followed delayed replies,
rejections, reconnects, and overlapping requests, and acquisition could fire
while Linux already held the Buds audio profile. The contract also preserves
PR #20's BR/EDR bearer ownership direction: the ownership watcher follows
`Bearer.BREDR1.Connected` when BlueZ exposes it, without creating a second
ownership record.

## Decision
One handoff coordinator owns every transfer decision. Watchers deliver
observations, the advertiser renders the latest desired state, and transport
tasks report results; none of them decides a transfer. The coordinator's
pending-exchange lifecycle governs A2DP pulls:

- Only the current pending exchange can trigger an A2DP pull, exactly once:
  the coordinator completes and clears the current pending exchange atomically
  on its successful reply before dispatching the pull, and a duplicate success
  reply for the cleared exchange is ignored.
- A rejection clears the pending exchange and pulls nothing.
- A reconnect invalidates the current pending exchange; a reply arriving after
  the reconnect is ignored.
- Overlapping local playback and phone requests serialize through the
  coordinator, keeping one current pending exchange.

Acquisition gating: the coordinator skips acquisition while Linux holds the
Buds audio profile and records the skip reason; it allows acquisition on a
residual generic BlueZ connection. The preserved policies stay in force: the
10 s dwell, call handling (an active HFP call blocks media-reason handoffs
while call-reason switching stays allowed), and verified pause plus profile
teardown before a release reply to the phone.

CoC readiness (socket connectivity and negotiated security) is verified before
the Samsung handshake starts; a failed check blocks the handshake and names the
failing check. Profile-ownership and route-readiness instrumentation makes the
gate state observable.

## Rationale
- A single serialized decision point removes the race class that produced
  duplicate A2DP pulls; the pending-exchange identity is the only key that may
  pull.
- Skipping acquisition while Linux holds the audio profile prevents fighting
  the local stack; allowing acquisition on a residual generic BlueZ connection
  keeps recovery working when the profile is already down.
- Keeping the dwell, call, and release-ordering policies inside the
  coordinator preserves the verified baseline behavior while the ownership
  moves.
- The readiness gate converts opaque post-handshake failures into named,
  logged pre-handshake failures.
- PR #20's BR/EDR bearer ownership direction stays in the watcher observation
  source; the coordinator consumes that observation and adds no second
  ownership record.

## Alternatives Considered
- Distributed decisions: each component decides its own transfers. Rejected:
  concurrent phone and local events race.
- Serializing only at the A2DP pull: exchanges pull directly and a mutex
  guards the pull. Rejected: stale exchanges still pull after reconnects.
- Readiness checks only at dial time: start the handshake and detect failure
  from its errors. Rejected: failures surface late and without a named cause.

## Consequences
- Positive: deterministic handoffs under concurrent events; no A2DP pull from
  stale or rejected exchanges; skip reasons observable.
- Negative: the coordinator is a serialization point; its state must survive
  reconnects and invalidate cleanly.
- Neutral: PR #20's BR/EDR bearer ownership direction feeds the watcher
  observation; the coordinator remains its sole decision authority.

## References
- Specification: `specs/spec-open-issues-fixes.md`
- Requirements: `docs/requirements/FR-NFR-seuil-open-issues.md` FR-031 to FR-034, FR-037, FR-039, FR-041
- Acceptance: SC-103, SC-105, SC-107
- Decision log entry: `DECISIONS.md` (2026-12-18: Single handoff coordinator authority)

## Related Decisions
- 003-steamos-deck-support.md (dwell and timing defaults)
- PR #20 (BR/EDR bearer ownership direction, merged; the watcher reports its observation to the coordinator)
