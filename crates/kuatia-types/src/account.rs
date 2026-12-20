//! [`Account`] records and their [`AccountFlags`].

use crate::envelope::Metadata;
use crate::ids::{AccountId, BookId, DEFAULT_BOOK};
use serde::{Deserialize, Serialize};

bitflags::bitflags! {
    /// Lifecycle and balance-constraint flags for an [`Account`].
    ///
    /// Bits 0 to 7 are the system range. Bits 0 to 2 are the lifecycle
    /// (`FROZEN`, `CLOSED`, `INFLIGHT`). Bits 3 and 4 are the two balance
    /// constraints (`DEBIT_MUST_NOT_EXCEED_CREDIT`,
    /// `CREDIT_MUST_NOT_EXCEED_DEBIT`). Bit 5 declares the normal side
    /// (`CREDIT_NORMAL`). Bits 6 and 7 (`RESERVED_6`, `RESERVED_7`) are held
    /// for a future system flag.
    ///
    /// Bits 8 to 31 are the user range (`USER_0..USER_23`). Combine them with
    /// [`BookPolicy::allowed_flags`](crate::BookPolicy::allowed_flags) to
    /// scope which accounts can take part in a book.
    ///
    /// Every bit has a named constant so `from_bits_truncate` never discards a
    /// set bit on the storage read path.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub struct AccountFlags: u32 {
        /// The account must not be the source or the destination of any
        /// transfer.
        const FROZEN = 1 << 0;
        /// Terminal: no activity after this.
        const CLOSED = 1 << 1;
        /// Holding account for an inflight (authorize, confirm, void)
        /// transaction. It parks funds between the authorize and the
        /// settlement, and it is closed once drained.
        const INFLIGHT = 1 << 2;
        /// The account must create no debit leg, so it pays only by consuming
        /// the credit legs it holds.
        ///
        /// That is the whole rule, and the balance floor follows from it: every
        /// live posting the account owns is then a credit leg, whose magnitude
        /// is never negative, so their sum cannot fall below zero. No balance
        /// read enforces this. When the flag is unset, which is the default,
        /// the account mints a debit leg for whatever its credit legs do not
        /// cover.
        const DEBIT_MUST_NOT_EXCEED_CREDIT = 1 << 3;
        /// The account must create no credit leg, so it absorbs a credit only
        /// by consuming the debit legs it issued. The exact mirror of the flag
        /// above.
        ///
        /// Set it on the account at the boundary of the ledger. It says that
        /// the ledger must never owe value to the outside world, so no transfer
        /// can take out more than went in. A withdrawal does not credit such an
        /// account: it consumes one of the account's debit legs and returns the
        /// remainder as a smaller debit leg, which moves the balance towards
        /// zero and never past it.
        ///
        /// Never set both flags. An account that can create a leg of neither
        /// side can take part in no entry, so `Ledger::create_account` refuses
        /// the pair.
        const CREDIT_MUST_NOT_EXCEED_DEBIT = 1 << 4;
        /// The normal side of this account is credit. So a liability, equity,
        /// income or boundary account states its balance as a positive figure
        /// through [`Ledger::balance_in_normal_side`]. Debit-normal is the
        /// default, which is the flag unset.
        ///
        /// This enforces nothing. A credit-normal account still takes debit
        /// legs, and the two balance constraints are what bound a balance. It
        /// conflicts with neither of them, and it is the one flag a report
        /// reads rather than a guard.
        ///
        /// [`Ledger::balance_in_normal_side`]:
        /// ../../kuatia/ledger/struct.Ledger.html#method.balance_in_normal_side
        const CREDIT_NORMAL = 1 << 5;
        /// Reserved for a future system flag; not for user assignment.
        const RESERVED_6 = 1 << 6;
        /// Reserved for a future system flag; not for user assignment.
        const RESERVED_7 = 1 << 7;
        /// User-defined flag 0.
        const USER_0 = 1 << 8;
        /// User-defined flag 1.
        const USER_1 = 1 << 9;
        /// User-defined flag 2.
        const USER_2 = 1 << 10;
        /// User-defined flag 3.
        const USER_3 = 1 << 11;
        /// User-defined flag 4.
        const USER_4 = 1 << 12;
        /// User-defined flag 5.
        const USER_5 = 1 << 13;
        /// User-defined flag 6.
        const USER_6 = 1 << 14;
        /// User-defined flag 7.
        const USER_7 = 1 << 15;
        /// User-defined flag 8.
        const USER_8 = 1 << 16;
        /// User-defined flag 9.
        const USER_9 = 1 << 17;
        /// User-defined flag 10.
        const USER_10 = 1 << 18;
        /// User-defined flag 11.
        const USER_11 = 1 << 19;
        /// User-defined flag 12.
        const USER_12 = 1 << 20;
        /// User-defined flag 13.
        const USER_13 = 1 << 21;
        /// User-defined flag 14.
        const USER_14 = 1 << 22;
        /// User-defined flag 15.
        const USER_15 = 1 << 23;
        /// User-defined flag 16.
        const USER_16 = 1 << 24;
        /// User-defined flag 17.
        const USER_17 = 1 << 25;
        /// User-defined flag 18.
        const USER_18 = 1 << 26;
        /// User-defined flag 19.
        const USER_19 = 1 << 27;
        /// User-defined flag 20.
        const USER_20 = 1 << 28;
        /// User-defined flag 21.
        const USER_21 = 1 << 29;
        /// User-defined flag 22.
        const USER_22 = 1 << 30;
        /// User-defined flag 23.
        const USER_23 = 1 << 31;
    }
}

/// A registered entity that must exist before it can transact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    /// Stable identity for this account (base account plus subaccount).
    pub id: AccountId,
    /// Version number, one higher on each append, and 1 at creation.
    pub version: u64,
    /// Lifecycle and balance-constraint flags. The two balance constraints are
    /// [`AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT`] and
    /// [`AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT`].
    pub flags: AccountFlags,
    /// Book this entity belongs to.
    pub book: BookId,
    /// Free-form key-value metadata.
    pub metadata: Metadata,
}

impl Account {
    /// Create a version-1 main-subaccount account, with no flags, the default
    /// book and empty metadata. With no flags the account can overdraw without
    /// bound, and a shortfall becomes a negative offset posting. Set
    /// [`AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT`] to forbid that, or use
    /// [`Account::debit_must_not_exceed_credit`]. Set the other fields
    /// explicitly when you need them.
    pub fn new(id: impl Into<AccountId>) -> Self {
        Self::new_ref(id)
    }

    /// The same as [`Account::new`], named for the subaccount-reference case.
    /// The signature is identical.
    pub fn new_ref(id: impl Into<AccountId>) -> Self {
        Self {
            id: id.into(),
            version: 1,
            flags: AccountFlags::empty(),
            book: DEFAULT_BOOK,
            metadata: Metadata::new(),
        }
    }

    /// A version-1 account that creates no debit leg, so it pays only by
    /// consuming the credit legs it holds and its balance cannot fall below
    /// zero. Equivalent to `Account::new(id)` with
    /// [`AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT`] set.
    pub fn debit_must_not_exceed_credit(id: impl Into<AccountId>) -> Self {
        let mut account = Self::new(id);
        account.flags |= AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT;
        account
    }

    /// A version-1 account that creates no credit leg, so it absorbs a credit
    /// only by consuming the debit legs it issued and its balance cannot rise
    /// above zero. Equivalent to `Account::new(id)` with
    /// [`AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT`] set.
    pub fn credit_must_not_exceed_debit(id: impl Into<AccountId>) -> Self {
        let mut account = Self::new(id);
        account.flags |= AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT;
        account
    }

    /// A version-1 account whose normal side is credit. Equivalent to
    /// `Account::new(id)` with [`AccountFlags::CREDIT_NORMAL`] set. It bounds
    /// nothing: combine it with a balance constraint when the account needs
    /// one.
    pub fn credit_normal(id: impl Into<AccountId>) -> Self {
        let mut account = Self::new(id);
        account.flags |= AccountFlags::CREDIT_NORMAL;
        account
    }

    /// Whether the normal side of this account is credit, which means it
    /// carries the [`AccountFlags::CREDIT_NORMAL`] flag. When `false`, the
    /// default, the normal side is debit.
    pub fn is_credit_normal(&self) -> bool {
        self.flags.contains(AccountFlags::CREDIT_NORMAL)
    }

    /// Whether this account forbids overdraft, which means it carries the
    /// [`AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT`] flag and so creates no
    /// debit leg. When `false`, the default, the account can overdraw without
    /// bound.
    pub fn forbids_overdraft(&self) -> bool {
        self.flags
            .contains(AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT)
    }

    /// Whether this account forbids a surplus, which means it carries the
    /// [`AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT`] flag and so creates no
    /// credit leg. When `false`, the default, the balance can rise without
    /// bound.
    pub fn forbids_surplus(&self) -> bool {
        self.flags
            .contains(AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT)
    }

    /// Returns `true` if the account has the `FROZEN` flag set.
    pub fn is_frozen(&self) -> bool {
        self.flags.contains(AccountFlags::FROZEN)
    }

    /// Returns `true` if the account has the `CLOSED` flag set.
    pub fn is_closed(&self) -> bool {
        self.flags.contains(AccountFlags::CLOSED)
    }
}

/// A record carries its own identity, so a caller that holds the row passes it
/// where an account is named and reaches for no field.
impl From<Account> for AccountId {
    fn from(account: Account) -> Self {
        account.id
    }
}

impl From<&Account> for AccountId {
    fn from(account: &Account) -> Self {
        account.id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_flags_cover_every_bit() {
        // Every one of the 32 bits has a named constant, so `all()` fills the
        // whole `u32` and `from_bits_truncate` can never discard a set bit.
        assert_eq!(AccountFlags::all().bits(), u32::MAX);
    }

    #[test]
    fn account_flags_bit_positions() {
        assert_eq!(AccountFlags::FROZEN.bits(), 1 << 0);
        assert_eq!(AccountFlags::INFLIGHT.bits(), 1 << 2);
        assert_eq!(AccountFlags::CREDIT_NORMAL.bits(), 1 << 5);
        assert_eq!(AccountFlags::RESERVED_6.bits(), 1 << 6);
        assert_eq!(AccountFlags::RESERVED_7.bits(), 1 << 7);
        assert_eq!(AccountFlags::USER_0.bits(), 1 << 8);
        assert_eq!(AccountFlags::USER_8.bits(), 1 << 16);
        assert_eq!(AccountFlags::USER_23.bits(), 1 << 31);
    }

    #[test]
    fn account_flags_high_bit_survives_signed_storage_roundtrip() {
        // The SQL backend persists flags via `bits() as i32` and reloads via
        // `from_bits_truncate(bits as u32)`. Bit 31 makes the stored i32
        // negative; this pins that the reinterpret cast is bit-preserving.
        let flags = AccountFlags::USER_23 | AccountFlags::FROZEN;
        let stored = flags.bits() as i32;
        assert!(
            stored < 0,
            "USER_23 should set the sign bit when cast to i32"
        );
        let loaded = AccountFlags::from_bits_truncate(stored as u32);
        assert_eq!(loaded, flags);
    }

    #[test]
    fn debit_must_not_exceed_credit_sets_the_flag() {
        let id = AccountId::new(100);
        let acc = Account::debit_must_not_exceed_credit(id);
        assert!(acc.forbids_overdraft());
        assert!(
            acc.flags
                .contains(AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT)
        );
        // It differs from the default only by that one flag.
        let mut expected = Account::new(id);
        expected.flags |= AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT;
        assert_eq!(acc, expected);
    }

    #[test]
    fn new_account_allows_overdraft_by_default() {
        let acc = Account::new(AccountId::new(101));
        assert!(!acc.forbids_overdraft());
        assert_eq!(acc.version, 1);
        assert_eq!(acc.flags, AccountFlags::empty());
        assert_eq!(acc.book, DEFAULT_BOOK);
        assert!(acc.metadata.is_empty());
    }

    #[test]
    fn debit_must_not_exceed_credit_bit_is_bit_3() {
        assert_eq!(AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT.bits(), 1 << 3);
    }

    #[test]
    fn credit_must_not_exceed_debit_bit_is_bit_4() {
        assert_eq!(AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT.bits(), 1 << 4);
    }

    #[test]
    fn credit_must_not_exceed_debit_sets_the_flag() {
        let id = AccountId::new(100);
        let acc = Account::credit_must_not_exceed_debit(id);
        assert!(acc.forbids_surplus());
        assert!(!acc.forbids_overdraft());
        let mut expected = Account::new(id);
        expected.flags |= AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT;
        assert_eq!(acc, expected);
    }

    #[test]
    fn the_two_constraints_are_independent_bits() {
        // The record can hold both. `Ledger::create_account` is what refuses
        // the pair, because the combination leaves an account inert.
        let mut acc = Account::debit_must_not_exceed_credit(AccountId::new(101));
        acc.flags |= AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT;
        assert!(acc.forbids_overdraft());
        assert!(acc.forbids_surplus());
    }

    #[test]
    fn new_account_allows_a_surplus_by_default() {
        assert!(!Account::new(AccountId::new(102)).forbids_surplus());
    }
}
