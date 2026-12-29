# A selection read answers a covering prefix of one side

* Status: accepted (amended by ADR-0038)
* Authors: Cesar Rodas
* Date: 2026-12-19
* Targeted modules: `kuatia-storage` (`store`, `query`, `mem_store`,
  `store_tests`), `kuatia-storage-sql` (`posting`), `kuatia-core`
  (`posting_resolution`, `batch`), `kuatia` (`ledger::commit`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

This record consolidates two earlier ones. The first narrowed the selection read
to a covering prefix of one side and carried the cover as a struct of a side and
a net. The second collapsed that struct into one directed amount, once a
direction became a field. One subject is one record.

Posting selection consumes the legs of one side, takes the largest first, and
stops once what it took covers the net. The store answered the whole live set of
the account, so selection discarded most of what it was handed.

The leg rule put that read on the path of every commit (ADR-0034). Before it, an
account with no bound minted what it owed and read nothing. After it, every
account that owes a net reads its own legs first, and the account at the boundary
of the ledger is the worst case: it holds debit legs only, so a payment out of it
scanned a set that grows with the whole ledger and found no leg it could spend.

The earlier design that minted an offset for an unbounded account refused this
read. It did so because selection ran against a set the store could not order,
and the leg rule removed that reason: the amount column orders numerically on
both backends now (ADR-0013).

## Decision Drivers

* The read is on the commit path of every account that owes a net, and the
  boundary account holds the largest live set in the ledger.
* Which legs an entry consumes decides its content address. So the order must be
  stated one time, and never once per backend.
* `InsufficientFunds` reports the sum of every eligible leg, and that figure must
  stay exact.
* A batch must not refuse a payment the account can make.
* One fact is stated one time, or the two copies drift.

## Considered Options

#### Keep the whole-set read and cut it in Rust

**Pros:**

* Good, because no trait changes and no backend changes.

**Cons:**

* Bad, because every row of the live set crosses the storage boundary to be
  thrown away.
* Bad, because the set it crosses grows with the ledger on the one account every
  payment out of the ledger draws on.

#### Move the whole of selection into the store

This is the move recommended future ADR 5 describes.

**Pros:**

* Good, because it moves the least data of any option.

**Cons:**

* Bad, because the resolve decision leaves the pure core, so the content address
  depends on a backend rather than on a deterministic function.
* Bad, because two backends must then agree on change, on the payer of a change
  leg, and on the error, and no golden vector can pin any of it.

#### The store answers a covering prefix of one side, asked for by a side and a net

A `Cover { take, net }` names both, and a constructor orients the net onto the
side so the two cannot disagree.

**Pros:**

* Good, because the orientation has one enforcement point.

**Cons:**

* Bad, because a struct literal bypasses that point, which is what the commit
  path did.
* Bad, because once a direction is a field of an amount, the field the
  constructor reconciles is a copy of the direction of the net.

#### The store answers a covering prefix, asked for by one directed amount (chosen)

**Pros:**

* Good, because selection keeps the decision and the store keeps the rows.
* Good, because the prefix is safe by construction: every leg left out is no
  larger than every leg answered.
* Good, because the side and the magnitude cannot be stated apart, so they
  cannot disagree.

**Cons:**

* Bad, because `get_postings_by_account` changes shape, which breaks every
  implementor outside this tree.
* Bad, because the orientation becomes the caller's obligation, with nothing to
  enforce it.

## Decision Outcome

Chosen option: **the fourth**. `PostingScope::Cover(&Amount)`: the direction of
that amount is the side selection may consume, and its magnitude is the net it
owes. A backend must satisfy three rules:

1. Answer only the legs whose direction is the direction of the net.
2. Answer **either** the shortest magnitude-descending prefix whose magnitudes
   reach that magnitude, **or** every eligible leg when they reach less than
   that.
3. Order the answer by magnitude descending, then by posting id ascending.

Rule 2 is two cases on purpose. The prefix is what makes the cut safe. The
whole-set case is what keeps `InsufficientFunds` honest: a short answer reaches
selection only when the legs do not cover the net, and then the answer is the
whole eligible set, so the sum it reports is exact.

Rule 3 decides the content address. Selection re-sorts stably by magnitude, so
the posting id is what settles which of two equal legs an entry consumes. A
backend that broke a tie any other way would give one intent two transfer ids.
`cover_order` in `crates/kuatia-storage/src/query.rs` is the one place that rule
lives, and both backends call it.

A batch asks for the net plus what its earlier requests already spent on the same
account and side. Without that, the overlay that drops consumed legs could cut a
covering prefix short and refuse a payment the account can make.

### The obligation moves, and nothing can check it

`side_to_consume` in `kuatia-core` is the one function that decides the side. It
is read by the caller that builds the cover and by the filter selection applies
to the answer, and `load_available` orients the net onto it before the read. Two
copies of that rule could disagree, and the read would then narrow to a side
selection never looks at.

A caller that passes a net pointing the other way produces a read that compiles,
prepares, runs, and answers the wrong side of the book. Selection then mints a
leg or reports `InsufficientFunds` against legs the account holds. No backend can
tell that from an account that holds nothing on the side it was asked for.

Three things stand in for the constructor the struct form had:

* The doc comment of the variant states the obligation in words, and names
  `side_to_consume` as the thing to read rather than guess.
* `cover_answers_one_side_only` asserts the direction of every leg it was
  answered, and not its id alone. Before, a backend that answered the right ids
  for the wrong reason passed.
* `cover_answers_the_debit_side_in_magnitude_order` covers the prefix cut on the
  debit side, which nothing covered. Seven of the eight cover tests ask for the
  credit side only.

### A zero net is a credit

A magnitude of nothing points nowhere, so `Amount` normalizes it to a credit. A
zero net on the debit side is therefore not representable, and such a read
narrows to the credit side instead.

Nothing observes that. `cover_order` truncates a zero net to an empty prefix on
either side, and resolution refuses a movement of zero before it builds a cover.
The conformance suite asserts both halves, so the reasoning is written down
rather than discovered.

### The SQL form is two statements

`kuatia_i128_sum` is an aggregate and not a window function, so no single
statement can stop at the row that covers the net. The backend reads one page of
64 rows, largest first, and reads again without a limit only when that page both
fills and falls short. Largest-first makes a covering prefix one or two legs in
the ordinary case, so the second statement is rare.

The magnitude column is qualified in the predicate and in the order. On
PostgreSQL that column is selected under an alias of its own name, and a bare
column name in an `ORDER BY` binds to the output name first, which would order
two decimal strings and put "9" above "100".

### Positive Consequences

* A commit against a live set of 1024 falls from 69.8 µs to 53.4 µs in memory,
  and `resolve` over the same set falls from 47.2 µs to 39.2 µs.
* Against a SQLite file the figures come back most of the way from the cost the
  leg rule added: a commit from 7.91 ms to 1.74 ms, and an atomic batch of 32
  from 245.6 ms to 60.5 ms.
* A backend can seek the answer rather than scan for it, which the index over the
  magnitude and the direction then does
  ([ADR-0038](0038-a-money-column-is-a-magnitude.md)).
* The asset, the side and the net are one value, which finishes what the posting
  scope started. `Cover`, `Cover::new` and the `take` field all go, and
  `cover_order` takes the amount it already read a magnitude from.

### Negative Consequences

* `resolve` over a single leg costs about 7 percent more, because the cover and
  the array of magnitudes are built whatever the size of the set.
* The rows the two backends answer must now agree on an order as well as on a
  set, so the conformance suite carries eight more tests.
* An unordered read is still available, and a caller that passes no cover reads
  the whole set in posting-id order. Compaction, the lifecycle check and the
  paginated query each want that, so the narrow form cannot be the only one.
* `PostingScope::Cover` takes a reference with a lifetime, so a caller must keep
  the net alive across the await. It already did.

## Links

* Makes the read of [ADR-0034](0034-a-bound-is-a-rule-about-a-leg.md) cheap.
  That record put selection on every commit path, and this one narrows what
  selection has to read.
* Follows [ADR-0035](0035-an-amount-carries-its-direction.md), which is
  what makes one amount able to say both halves.
* Indexed and reshaped by
  [ADR-0038](0038-a-money-column-is-a-magnitude.md). Without that index a
  backend sorts the whole account bucket and the limit stops nothing.
* Rests on the exact order of the amount column from
  [ADR-0013](0013-native-money-columns.md), which
  `blob_order_matches_numeric_order` pins on SQLite.
* Completes the set-shaped contract of
  [ADR-0036](0036-a-store-read-answers-a-set.md) on the one read that still
  carried a field beside its amount.
* Its figures are in [performance.md](../performance.md).
* Leaves the preimage of
  [ADR-0016](0016-value-date-separate-from-commit-time.md) untouched, so
  `CANONICAL_VERSION` stays 6. A pinned transfer id in the integration tests now
  covers a selection over equal legs, which nothing pinned before.
