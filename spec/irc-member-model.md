# IRC member reference model (PoC)

## Scope and specification sources

The executable reference model in `formalization/MemberModel.lean` covers one
connection's channel membership and the `o`/`v` ranks used by the default
`PREFIX`. Its starting point is the `irc-core` responsibility in
`spec/architecture.md` (especially the roster and published `Event::Names`
behavior in the member-management section), D123 in `spec/decisions.md`, and
the existing roster behavior recorded in `spec/feature-parity.md` and
`spec/development.md`:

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

The primary invariant is `good`: in every channel roster, no two members have
nicknames equal under the model's IRC `key`. `all_input_lines_preserve_good`
proves it for the empty initial state after any finite list of input lines.
Input parsing is separated into `parse`, the event transition is `step`, and
`applyLine`—the function used by the executable comparison harness—is exactly
`step state (parse line)`. The preservation proof covers each event branch,
including JOIN, folded NAMES accumulation, PART, KICK, own-channel removal,
QUIT, NICK, MODE and ignored input. In particular, `setMember` replaces an
existing folded nickname, so NAMES and MODE updates preserve uniqueness.

`renameNick_preserves_member_roles` additionally applies the actual `renameNick`
transition to an arbitrary connection state and any listed channel, proving
that a found member remains discoverable by its new nickname with operator and
voice unchanged. `removal_excludes_nickname` is a helper about `removeMember`;
it is not presented as a proof that the event transitions remove members.
These proofs have no `sorry` or project-defined axioms; Lean's `#print axioms`
reports only the standard `propext` and `Quot.sound` dependencies. They prove
properties of the reference model, not the Rust implementation. If a rename
collides with an already listed nickname, the model follows `setMember` and
replaces that entry.

The Linux `irc-core` unit test runs `lean --run` on the pinned Lean 4.19.0
model and compares its roster observation after every event with the actual
`MemberTable` observation. At a NAMES end, it also compares the list returned
by `MemberTable::names_end`, which is the `Event::Names` payload consumed by the
application. Each published member is compared as its nickname, role symbol,
and operator-group flag, sorted by the original nickname string because the
table's map does not promise iteration order and the implementations use
different internal case-mapping representations. This distinguishes members
with the same display label but different operator grouping. The corpus
includes fixed representative sequences and 64 generated sequences (40 events
each) from seed `0x1617_2026`.
The test wire format rejects reserved delimiters in fields. On failure, the
test prints the input event stream, observation counts, and the differing or
missing observation so the run can be reproduced. A separate test sends both
an intentionally changed value and a missing observation through that same
diagnostic path.

CI installs Lean only in the Linux test job. The elan installer is fetched from
the fixed v4.1.2 release and checked against its SHA-256 before execution; the
Lean toolchain itself is pinned to 4.19.0. The Rust production crates and
product build do not depend on Lean. The comparison test is Linux-only; all
existing workspace tests remain enabled on every configured platform. In the
local cached environment, the Lean/Rust comparison took 0.9 seconds; first-time
elan and Lean downloads took about 14 seconds.

For commit `db2e118f693df88a1b748d5e923257ec656bef61`, the successful Linux CI
job on [workflow run 49729133783](https://github.com/koshian/cayenchat/actions/runs/49729133783)
restored the Lean toolchain cache and completed the Lean setup step in about 1
second. The workspace `Test` step, which includes the Lean/Rust comparison,
took 4 minutes 46 seconds; CI does not report the comparison test separately,
so that is an upper bound for its hosted-run time, not a measurement of the
comparison alone. These timings describe a cache-hit CI run, not a first-time
Lean installation.

## First-stage result and next scope

This PoC checks basic membership, NAMES replacement and its published result,
nickname rename and role updates against `irc-core`; it does not constitute full IRC session
formalization. The next useful extensions are server-provided PREFIX/CASEMAPPING
and more faithful NAMES fragment handling, after specifying their interaction
with concurrent membership events. CAP, registration, disconnect and network
timing remain outside this stage.
