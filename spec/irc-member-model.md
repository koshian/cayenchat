# IRC member reference model (PoC)

## Scope and specification sources

The executable reference model in `formalization/MemberModel.lean` covers one
connection's channel membership and the `o`/`v` ranks used by the default
`PREFIX`. Its starting point is the `irc-core` responsibility in
`spec/architecture.md`, D123 in `spec/decisions.md`, and the existing roster
behavior recorded in `spec/feature-parity.md` and `spec/development.md`:

- an own JOIN creates a fresh empty channel roster;
- another member's JOIN adds an unranked member and leaves an already listed
  member (and its ranks) unchanged;
- NAMES replies accumulate until the end marker; the first reply after a
  completed NAMES list starts the next list. A live JOIN received before the
  first end marker remains in that roster, and another JOIN for an already
  listed member does not erase its ranks;
- PART and KICK remove the named member, QUIT removes it from every roster,
  and an own PART/KICK removes the channel roster;
- NICK moves the member to the new nickname and retains its ranks;
- `+o`, `-o`, `+v` and `-v` update only the named member's corresponding rank.

This is an abstract event model. NAMES entries model parsed nick/rank pairs,
not raw IRC line parsing; KICK's actor/reason and event output are omitted, and
only the default operator/voice ranks are modeled. It does not model transport, server ordering,
resource limits, custom `PREFIX`, or arbitrary Unicode nickname folding. Rust's
existing tests continue to cover the IRC parser, server event translation,
limits and protocol fixtures.

## Proof and Rust comparison

`rename_preserves_roles` proves that the rename operation changes only the
nickname field, so both rank facts survive. `removal_excludes_nickname` proves
that a removed member cannot remain in that roster under the removed nickname
(using the model's IRC name key). Both use no axioms or `sorry`; they prove
properties of the reference model, not the Rust implementation.

The Linux `irc-core` unit test runs `lean --run` on the pinned Lean 4.19.0
model and compares its roster observation after every event with the actual
`MemberTable` observation. The corpus includes a fixed representative sequence
and 64 generated sequences (40 events each) from seed `0x1617_2026`. On failure,
the test prints the input event stream and both observations so the run can be
reproduced. A separate test passes intentionally different observations to the
same comparison predicate and checks that the mismatch is rejected.

CI installs Lean only in the Linux test job. The Rust production crates and
product build do not depend on Lean. The comparison test is Linux-only; all
existing workspace tests remain enabled on every configured platform.

## First-stage result and next scope

This PoC checks basic membership, NAMES replacement, nickname rename and role
updates against `irc-core`; it does not constitute full IRC session
formalization. The next useful extensions are server-provided PREFIX/CASEMAPPING
and more faithful NAMES fragment handling, after specifying their interaction
with concurrent membership events. CAP, registration, disconnect and network
timing remain outside this stage.
