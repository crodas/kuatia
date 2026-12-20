# kuatia-money

Monetary amounts for the kuatia ledger.

`Cent` is a signed amount in an asset's smallest unit. It wraps an integer
whose width is an internal detail: the public API never names the backing type,
and no serialized form reveals it. The width is chosen once at compile time
through the `Backing` alias, which defaults to `i64` and switches to `i128`
under the `i128` cargo feature.

All arithmetic is checked. Addition, subtraction, and negation return
`OverflowError` instead of wrapping, so the ledger's per-asset conservation sum
can never silently round or overflow.

## Key types

| Type | Description |
|------|-------------|
| `Cent` | Signed amount in an asset's smallest unit, checked arithmetic |
| `Backing` | The integer type behind every `Cent` (`i64`, or `i128` via feature) |
| `CentBacking` | Trait an integer must satisfy to back a `Cent` |
| `OverflowError` | Returned when a checked operation would overflow |
| `encode_storage_i128` / `decode_storage_i128` | The 16-byte order-preserving storage encoding |

## Encodings

A `Cent` has two fixed-width byte forms, both 128 bits wide whatever the
backing, and they are deliberately different:

- `to_canonical_bytes` / `from_canonical_bytes`: two's-complement big-endian.
  The content-addressed hash preimage, frozen by `CANONICAL_VERSION`, so the
  same amount hashes identically under any backing.
- `to_storage_bytes` / `from_storage_bytes`: the same bytes with the sign bit
  flipped. This is what the SQLite backend stores. A byte-wise comparison of two
  of them matches the numeric order of the amounts, so an amount column can be
  ordered and range-filtered. See ADR-0013.

## Features

- `i128`: swap the backing integer from `i64` to `i128` across the whole
  dependency chain.
