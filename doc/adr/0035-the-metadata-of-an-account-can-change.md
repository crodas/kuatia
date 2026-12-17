# The metadata of an account can change

* Status: accepted
* Authors: Cesar Rodas
* Date: 2026-12-16
* Targeted modules: `kuatia` (`Ledger::set_metadata`, `Ledger::transition`),
  `kuatia-storage` (`events`)
* Associated tickets/PRs: N/A

## Context and Problem Statement

An account's metadata was create-only, and nothing said why.

`Account` carries a `Metadata` map the ledger stores and never reads. It is
where a caller puts a name, an external id, or a reason. An account is
append-only and versioned, and the `accounts` table already writes the metadata
once per version. So the storage held per-version metadata and the library had
no verb to write a second one.

The effect was that a caller who mistyped a name, or who learned an external id
later, had to create a second account. That splits the history of one real
entity across two ids, which is the outcome the version chain exists to prevent.

## Decision Drivers

* An account must keep every version. A change must append and never edit.
* The guards must stay in one place. A new verb must not re-implement the
  closed check or the version chain.
* The inflight layer reads metadata back. Whatever it relies on must keep
  holding.
* No migration, and no change to what a stored row means.

## Considered Options

#### Option 1: Leave it create-only and say so

**Pros:**

* Good, because nothing changes, and a create-only field cannot drift.

**Cons:**

* Bad, because the reason would be invented after the fact. The field is
  descriptive, the ledger never reads it, and the version chain is built for
  exactly this. Nothing about the design argues for the restriction.
* Bad, because the workaround is a second account, which is worse for the
  audit than the change it avoids.

#### Option 2: A mutable metadata column, updated in place

What Formance does. One row per account, overwritten.

**Pros:**

* Good, because a reader of the current state needs no version walk.

**Cons:**

* Bad, because it edits in place, which the account model forbids. An auditor
  could no longer ask what the metadata said at the time of a transfer.

#### Option 3: A new version, through the existing transition

`set_metadata` appends a version carrying the new map, over the same
`commit_transition` the lifecycle verbs use.

**Pros:**

* Good, because the storage already does it. The `accounts` row is keyed by
  `(id, subaccount, version)` and the metadata is a column on it.
* Good, because every guard comes for free: the closed check, the version
  chain, and the atomic version-plus-event write.
* Good, because the history answers what the metadata said at any version.

**Cons:**

* Bad, because a metadata change now costs a version, so a version number no
  longer counts lifecycle changes alone.
* Bad, because it ends the create-only guarantee the inflight layer leans on.

## Decision Outcome

Chosen option: "Option 3". The version chain is the mechanism this needs, and
it was already there.

`Ledger::transition` now takes `impl FnOnce(&mut Account)` instead of
`impl FnOnce(&mut AccountFlags)`. The three lifecycle verbs set a flag on the
account they are handed, and `set_metadata` replaces the map. The mutation must
not touch `id` or `version`: the version is set to the next one in the chain
before it runs, and the store refuses any other.

The whole map is replaced and not merged. A merge would need a second verb for
removal, and a caller that wants to add one key reads the account first. A read
before a write is what the version conflict already expects of any caller.

`LedgerEventKind::AccountMetadataChanged { account_id, version }` joins the
`acct:{id}:{sub}:{version}` arm of `event_dedup_key`. The key does not name the
kind, and it does not need to: one transition owns a version, so the pair stays
unique. No migration: `events.kind` is `TEXT` with no constraint, and
`accounts.metadata` already exists.

**A frozen account accepts the change.** A freeze bars a transfer. Recording why
an account was frozen is not a transfer, and it is the obvious thing a caller
wants to write at that moment.

**A closed account refuses it.** `CLOSED` is terminal, and `transition` already
rejects it for every verb.

**A holding account refuses it.** `doc/inflight.md` states that the deadline of
a hold cannot drift because the metadata of the holding account is create-only,
and `expire_due` reads that deadline back to decide what has expired. A
replacement would move it. So an account carrying `AccountFlags::INFLIGHT` is
refused as `LedgerError::InflightMetadataIsFixed`, and the guard runs before the
version append so a refused account records nothing. This keeps the inflight
invariant a rule of the code rather than a sentence in a document.

### Positive Consequences

* One real entity keeps one account and one history, where before a correction
  needed a second id.
* The metadata of every past version is readable through `account_history`, so
  an auditor can ask what it said at the time.

### Negative Consequences

* A version number no longer counts lifecycle changes alone. Code that read a
  version as "how many times this was frozen or closed" was already wrong, and
  is now visibly wrong.
* The inflight carve-out is a special case on a verb that is otherwise uniform.
  It is enforced and tested, so it cannot rot into a comment.

## Links

* Builds on [ADR-0015](0015-atomic-storage-commit.md), which makes a version
  transition one atomic store write.
* Constrained by
  [ADR-0009](0009-inflight-holds-via-holding-accounts.md), which puts the leg
  table and the deadline of a hold in the metadata of a holding account.
