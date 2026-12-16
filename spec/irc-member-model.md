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

`renameNick_preserves_single_member_roles` executes the same `renameNick`
transition used by `applyLine` and proves that an arbitrary single member's
operator and voice facts remain in the resulting roster under a new nickname.
`removal_excludes_nickname` proves that `removeMember`, used by PART, KICK and
QUIT, cannot leave a member under the removed nickname (using the model's IRC
name key). These proofs use no axioms or `sorry`; they prove properties of the
reference model, not the Rust implementation. The rename theorem's input is a
one-member roster, so it does not cover collisions with another listed nick.

The Linux `irc-core` unit test runs `lean --run` on the pinned Lean 4.19.0
model and compares its roster observation after every event with the actual
`MemberTable` observation. At a NAMES end, it also compares the list returned
by `MemberTable::names_end`, which is the `Event::Names` payload consumed by the
application. Member labels are sorted for comparison because the table's map
does not promise iteration order. The corpus includes a fixed representative
sequence and 64 generated sequences (40 events each) from seed `0x1617_2026`.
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
