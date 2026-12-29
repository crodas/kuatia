# An amount carries its direction, as a field and not a sign

> Revised by [ADR-0040](0040-the-ledger-records-no-normal-side.md). The
> normal-side flag and `balance_in_normal_side` are both gone, so this record
> keeps neither. A report flips a balance with `Amount::reversed`.
> [ADR-0038](0038-a-money-column-is-a-magnitude.md) also replaced the amount
> column this record describes. The directed amount itself holds.

* Status: accepted (amended by ADR-0038 and ADR-0040)
* Authors: Cesar Rodas
* Date: 2026-12-19
* Targeted modules: `kuatia-types` (`amount`, `posting`, `internals`,
  `transfer`), `kuatia-core`, `kuatia-storage`, `kuatia-storage-sql`, `kuatia`,
  `kuatia-dashboard`
* Associated tickets/PRs: N/A

## Context and Problem Statement

This record consolidates two earlier ones. The first put a direction on the
surface of an amount and kept one signed integer below it. The second replaced
that representation with two fields, two days later, because the convention
leaked out from under the surface. One subject is one record, and the
representation that was tried first is kept below as the option it was.

A leg stated its direction two times. The posting side as a type put a `Side` on
the posting beside a magnitude that is never negative, and `Posting::signed()`
derived a sign from that side for every fold, every amount column and the
content address. So the side was the statement and the sign was the restatement,
and `Side::split` turned one back into the other.

An `Amount` said nothing about direction at all. A balance came back as a value
whose sign a caller had to interpret, `balance_in_normal_side` existed to flip
that sign, and a sum of balances netted only because integer addition happens to
treat a negative as an opposite.

The posting side as a type considered exactly this shape and rejected it:

> A balance is a signed net. So are a cache point, a projected bound and a
> conservation sum. Each one then needs a second type, and the cleanliness is
> apparent rather than real.

That objection has an answer. If a sum of amounts nets a debit against a credit,
then the tagged type is closed under addition, so a balance **is** a directed
amount and no second type appears.

## Decision Drivers

* A leg states its direction one time, and a reader never applies a convention
  to get it.
* A balance says which way it stands, rather than leave a reader to read a sign
  convention.
* An arithmetic mistake must produce a wrong magnitude and never an inverted
  entry, which is what the posting side as a type bought and this must not give
  back.
* A content address must not move. Every stored `TransferId` depends on the
  preimage.
* A sum of amounts stays closed, so a balance needs no second type.

## Considered Options

#### Name the direction over the signed value

`Amount` keeps one signed value and gains a `direction()` that reads its sign.

**Pros:**

* Good, because nothing changes and no call site has to be decided.

**Cons:**

* Bad, because the direction stays a sign convention with a nicer name, which is
  what the posting side as a type moved away from.
* Bad, because `minor_units` keeps handing out a negative, so a caller can still
  reason in signs.

#### A tagged surface over one signed integer (taken first, then replaced)

`Amount` presents a non-negative magnitude and a `Direction`, and keeps one
private signed `Cent`. `direction()` reads its sign, `minor_units()` is its
magnitude, and `flipped()` is a total negation.

**Pros:**

* Good, because `checked_add` is one integer add, so the netting is correct by
  construction and no normalization branch exists to get wrong.
* Good, because `PartialEq` is unchanged, so a debit of zero equals a credit of
  zero with no special case.
* Good, because an amount column keeps the directed value, so the posting write
  and the posting read are an identity mapping.

**Cons:**

* Bad, and this is what retired it: the surface held and the convention leaked
  out of it. A cover carried a `Direction` beside an amount that already pointed
  that way, and its constructor existed only to stop the two from disagreeing.
  The SQL selection predicate restated `direction()` as `value >= 0` for a
  credit and `value < 0` for a debit, once per backend. `kuatia-dashboard` read
  `minor_units() < 0` on a value that could no longer be negative, so the branch
  was dead and the minus sign never printed. And a caller could still write
  `Amount::from((-500, usd))` and mean a debit.
* Bad, because two spellings of one debit then exist.
* Bad, because a cache point then holds three money columns that do not mean the
  same thing, and the schema does not say so. The balance keeps the directed
  value and the two turnover columns keep a magnitude, both are a `Cent`, and
  writing a directed value into one of those turns it negative. Only the
  conformance fixture catches that. [ADR-0038](0038-a-money-column-is-a-magnitude.md)
  closes it in the schema.

#### Two fields, with a zero that keeps its tag

**Pros:**

* Good, because the constructor normalizes nothing.

**Cons:**

* Bad, because `PartialEq` then has to decide whether a debit of zero equals a
  credit of zero, and deciding it wrong breaks the associativity of a sum under
  equality.

#### Two fields, with a zero magnitude normalized to a credit (chosen)

**Pros:**

* Good, because the direction is a fact about the quantity. Nothing derives it.
* Good, because a negative value stops being an amount at all, so there is one
  way to build a debit.
* Good, because a debit of zero is unrepresentable, which keeps equality a field
  compare.

**Cons:**

* Bad, because the netting is no longer one integer add by construction.
* Bad, because every integer conversion becomes fallible, which touches every
  test fixture in the workspace.

## Decision Outcome

Chosen option: **two fields, with a zero magnitude normalized to a credit.**

`Amount` is `{ asset, magnitude, direction }`. One private constructor holds
both invariants: a magnitude is never negative, and a zero one is a credit.
Every other path goes through it. `minor_units()` cannot disagree with the field
behind it, because it is that field.

`Side` is renamed `Direction` and moves to `amount.rs`. A bare quantity is a
credit, which is what a movement already means: this much arrives. `Display`
names the direction, because a printed amount must not lose what `minor_units`
no longer carries.

`Posting` loses its `side` field, and `signed`, `from_signed`, `Side::applied_to`
and `Side::split` all disappear with it. `Posting::new` is infallible, because a
negative magnitude is the only thing it could refuse and a directed amount
cannot hold one. `PostingError`, `ValidationError::Posting`,
`ValidationError::NegativeMagnitude` and `LedgerError::Posting` all go with it.

The arithmetic keeps its shape. `checked_add` converts both sides to the
directed value, adds once, and builds the result back. So the netting is still
one integer add and no normalization branch exists to invert. The conversion out
is exact, because a magnitude is never the floor of the range and a negation of
it cannot saturate.

The consuming conversions replace the negation. `into_debit`, `into_credit` and
`into_direction` take `self`, because the direction is a field and not a view of
one. `reversed` is the flip a reversal and a counter-entry take, and it is
separate on purpose: `into_debit` says which side, and `reversed` says the other
one, whichever that was.

No public conversion accepts a negative value. The signed integer tuples are
`TryFrom` and answer `AmountError::NegativeMagnitude`, and a decimal string with
a leading minus is refused the same way. The unsigned tuples stay infallible,
and the blanket `TryFrom` of the standard library is what lets both reach
`Denominate::amount`. `internals::from_signed` is the one route that reads a
sign, and the only producer of a directed value in the workspace is the grouped
sum of a backend.

### The seam had to be renamed first

`internals::cent` and `internals::amount` were the one route every affected path
crossed, and both became ambiguous: a caller may want the directed value or the
magnitude, and both are a `Cent`. They are now `signed`, `magnitude`,
`from_signed` and `directed`.

That was the single most valuable step. It turned about forty call sites into
compile errors that a person had to decide one at a time. Without it roughly a
dozen of them were silent direction flips, because the old call and the new one
look the same in a diff.

### What conservation still means

Unchanged. The two buckets are the two sides of the **envelope** and not the two
sides of the book. Each bucket nets a debit against a credit within its own
side, exactly as the signed sum did, so the check stays
`Σ consumed == Σ created` and never becomes `Σ debits == Σ credits`. A funding
entry still proves itself as zero against zero.

Once `checked_add` nets the two directions a reader will assume the buckets are
a debit total and a credit total. They are not.

### The preimage does not move

`NewPosting::to_bytes` and `Posting::to_bytes` each write the asset id and one
16-byte directed value through `internals::signed`. There was never a side byte
to remove. So **`CANONICAL_VERSION` holds at 6** and the golden vector in
`kuatia-core/src/hash.rs` passes with no edit. That is a property of the
preimage and not a test result to hope for.

### The wire carries the direction

The serialized form is `{ asset, magnitude, direction }`. A row of the older
shape fails to decode on a missing field, which is loud.

That is the reverse of the hazard the first of these two records carried. Under
the signed representation a leg was stored as `"side":"Debit"` beside
`"value":"250"`, nothing set `deny_unknown_fields`, and a reader of the new
shape dropped the `side` key in silence and took every stored debit leg for a
credit of the same magnitude. The postings table would have stayed correct,
because it is columns and it is directed, so `balance_exact` and the live index
would still have agreed while every derived read disagreed. Here the two
required fields where the old row has one are what make the failure visible. A
negative magnitude on the wire is refused rather than normalized, because such a
row disagrees with its own direction field.

### Positive Consequences

* `Totals` states what its field names already claimed. The two totals point
  opposite ways, so their sum is the net: nothing for an envelope that conserves
  value, and the balance for an account over its history. Both are asserted.
* `balance_in_normal_side` flips instead of negating and its error path is gone.
  The direction of what it returns now says whether the account stands on its
  normal side, so a debit there is a contra balance and not the side of a leg.
* A fold in `totals.rs` was wrong and this fixed it. It applied a debit to every
  consumed leg whatever side that leg was created on, so an envelope where a
  ceiling account consumes its own debit leg folded the wrong way. It reached
  only the text of a rejection, so nothing failed and no test covered it.
* The dead negative branch in the dashboard is gone, and a debit balance prints
  with a minus again, from its direction rather than from a sign.
* A cover carries one amount, and the money columns follow in
  [ADR-0038](0038-a-money-column-is-a-magnitude.md). The SQL predicate that
  restated the sign convention is an equality on a column now.

### Negative Consequences

* About twenty test fixtures stated a debit leg as `-40`, and that figure reads
  better than a magnitude beside a direction. Each crate keeps a `signed_money`
  helper routed through `internals::from_signed` for them. So the convention
  survives in the fixtures, named as what it is.
* **A database written before this release cannot be read by it**, and that is a
  requirement and not a caveat. The envelope JSON in `transfers.transfer` holds
  a leg, so no migration of the columns alone can save one. The inflight
  metadata is the same hazard with worse consequences: `InflightLeg` is CBOR
  inside the envelope metadata and `read_meta` discards a decode error, so an
  open hold would report `NotInflightTransaction` and the funds would sit in the
  hold subaccount.
* `Amount::from` no longer exists for a signed integer, which breaks every
  caller outside this tree. The error is a missing trait and not a wrong number.
* `minor_units()` changed meaning on the way here, from the directed value to
  the magnitude, and it kept compiling at every call site. Three in production
  needed the directed value: the conservation fold in `kuatia-core::verify`, the
  held-against-wanted check in `inflight`, and the dashboard's formatter.

## Links

* Supersedes the posting side as a type, and answers the objection it raised
  against this shape.
* Keeps the normal-side flag of
  [ADR-0025](0025-an-account-declares-its-normal-side.md) and changes what
  `balance_in_normal_side` returns.
* Restates [ADR-0026](0026-the-turnover-of-an-account.md) in directed terms, and
  adds the identity that the gross pair sums to the balance.
* Keeps the leg rule of [ADR-0034](0034-a-bound-is-a-rule-about-a-leg.md): a
  bound still names the direction an account may not create, and it now reads
  that direction off the amount.
* Collapses the cover of
  [ADR-0037](0037-a-selection-read-answers-a-covering-prefix.md) into one
  amount, and is followed by [ADR-0038](0038-a-money-column-is-a-magnitude.md)
  in the schema.
* Leaves the preimage of
  [ADR-0016](0016-value-date-separate-from-commit-time.md) untouched, which is
  why the content address does not move.
* Background: [accounts.md](../accounts.md),
  [accounting-mapping.md](../accounting-mapping.md).
