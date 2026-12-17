# An exact split by weight, in the pure core

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-12-17
* Targeted modules: `kuatia-core` (`allocate`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

A split is the one composition case the library pushed onto the caller.

Formance states a percentage split in Numscript, in a few lines. Kuatia has one
transfer verb and a builder, so a caller that wants to divide a payment between
three parties computes the three parts itself. Division leaves a remainder,
which means every caller that writes that loop picks a remainder rule, and two
callers in one application pick two.

The rule matters more than it looks. One hundred minor units into three equal
shares is thirty-three each and one left over. Drop it and the entry destroys
value, so the conservation check refuses the transfer. Give it to everyone and
the entry creates value, and the check refuses it again. So a caller who gets it
wrong finds out, which is the one mercy here, and a caller who gets it right has
written arithmetic that belongs in the library.

## Decision Drivers

* The parts must sum to the total exactly. Conservation refuses anything else,
  so an inexact split is not a rounding choice but a failed commit.
* The rule must be total. The same input must give the same split, so two
  processes that compute one allocation agree.
* No new transfer verb. [ADR-0025](0025-one-transfer-verb.md) left exactly one,
  and four were removed to get there.
* Pure arithmetic belongs in the pure core, where a property test reaches every
  branch with no store.

## Considered Options

#### Option 1: Leave the arithmetic with the caller

**Pros:**

* Good, because the library stays smaller, and the conservation check already
  refuses a split that does not add up.

**Cons:**

* Bad, because every caller writes the same loop and picks its own remainder
  rule. Two rules in one application is two answers to one question.
* Bad, because the refusal arrives at the commit. A caller learns that its
  arithmetic was wrong from a conservation error, which names the asset and not
  the mistake.

#### Option 2: A Numscript-shaped DSL

**Pros:**

* Good, because it states a multi-source allocation and a split in one place,
  which is what Formance callers reach for.

**Cons:**

* Bad, because it moves the entry definition out of Rust and out of the type
  system. The builder exists to keep it in both, and a DSL undoes that.
* Bad, because a DSL is a parser, an evaluator and an error surface, for a
  problem whose hard part is one integer rule.

#### Option 3: A split verb on `TransferBuilder`

**Pros:**

* Good, because the call site reads as one statement.

**Cons:**

* Bad, because it is a second transfer verb, and ADR-0025 removed four to leave
  one. A reader would then ask which verb a payment uses.
* Bad, because the builder lives in `kuatia-types` and the arithmetic belongs in
  `kuatia-core`, which depends on it and not the other way round. The verb would
  drag the rule into the wrong crate.

## Decision Outcome

Chosen option: Option 3's arithmetic without its verb.
`kuatia_core::allocate(total, weights)` returns one `Amount` per weight, and the
caller feeds each part to `TransferBuilder::transfer`. The one verb stays the one
verb.

```rust
let parts = allocate(&fee, &[70, 20, 10])?;
let mut builder = TransferBuilder::new();
for (account, part) in [alice, bob, carol].into_iter().zip(parts) {
    builder = builder.transfer(payer, account, part);
}
```

The rule is largest remainder. Each party takes the floor of its share, and the
minor units left over go one each to the parties whose dropped fraction was
largest, ties broken by position. A dropped fraction is compared as its
numerator over the one shared denominator, so the comparison needs no division
and rounds nothing away.

Three inputs are refused rather than answered. An empty weight list has no
answer, and zero parts would destroy the whole amount. A weight list of zeroes
leaves the amount nowhere to go. A negative total is not a distribution: a
negative share is a claim against a party and not a payment to one.

### Positive Consequences

* The parts always sum to the total, so a split can never fail the conservation
  check.
* The same input always gives the same split, so two processes agree.
* Each part is within one minor unit of its exact share, which the property
  tests assert over the generated range.
* The arithmetic is pure, so it needs no store, no async and no fixture.

### Negative Consequences

* The call site is two statements rather than one, because there is no verb.
  That is the price of keeping one verb, and it is paid at every split.
* `allocate` divides one amount among parties. It does not gather one amount
  from several sources, which is the other half of what Numscript does. Nothing
  here claims to answer that.
* A caller can still ignore it and write its own loop. The library cannot stop
  that, and the conservation check is what catches the result.

## Links

* Keeps [ADR-0025](0025-one-transfer-verb.md)
* Tested as property in [ADR-0042](0042-fault-injection-with-the-walk-as-the-oracle.md)
