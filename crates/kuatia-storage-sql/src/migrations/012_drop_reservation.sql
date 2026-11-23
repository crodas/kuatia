-- Nothing can set `live_postings.reservation` any more: the reserve and release
-- primitives are gone and the commit transaction treats membership of this table
-- as the whole of a posting's liveness (ADR-0025). A surviving row that still
-- carries a token becomes spendable, which is correct: it was never consumed, so
-- it always counted toward the balance, and the write-ahead saga that owned the
-- token no longer exists to finalize or release it.
ALTER TABLE live_postings DROP COLUMN reservation;
