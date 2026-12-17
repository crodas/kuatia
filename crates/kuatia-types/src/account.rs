//! [`Account`] records and their [`AccountFlags`].

use crate::envelope::Metadata;
use crate::ids::{AccountId, BookId, DEFAULT_BOOK};
use serde::{Deserialize, Serialize};

bitflags::bitflags! {
    /// Lifecycle and balance-constraint flags for an [`Account`].
    ///
    /// Bits 0 to 7 are the system range. Bits 0 to 2 are the lifecycle
    /// (`FROZEN`, `CLOSED`, `INFLIGHT`), bits 3 and 4 are the two balance
    /// constraints (`DEBIT_MUST_NOT_EXCEED_CREDIT`,
    /// `CREDIT_MUST_NOT_EXCEED_DEBIT`), bit 5 declares the normal side
    /// (`CREDIT_NORMAL`) and bit 6 is the clearing rule
    /// (`BALANCE_MUST_NET_TO_ZERO`). Bit 7 (`RESERVED_7`) is held for a future
    /// system flag.
    ///
    /// Bits 8 to 31 are the user range (`USER_0..USER_23`). Combine them with
    /// [`BookPolicy::allowed_flags`](crate::BookPolicy::allowed_flags) to scope
    /// which accounts can take part in a book.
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
        /// The debits of the account must never exceed its credits. Its balance
        /// must not go negative, and it must not hold a negative posting.
        ///
        /// When the flag is unset, which is the default, the account can
        /// overdraw without bound. A negative offset posting covers the
        /// shortfall, and the ledger records the transfer if it conserves value
        /// per asset.
        const DEBIT_MUST_NOT_EXCEED_CREDIT = 1 << 3;
        /// The credits of the account must never exceed its debits. Its balance
        /// must not go positive, which is a ceiling at zero and the mirror of
        /// the flag above.
        ///
        /// Set it on the account at the boundary of the ledger to say that the
        /// ledger must never owe value to the outside world: no transfer can
        /// take out more than went in. Never set both flags: the floor forbids
        /// a negative posting as well as a negative balance, so an account with
        /// both could hold no posting of either sign, and
        /// `Ledger::create_account` refuses one.
        ///
        /// Unlike the floor, this is a rule on the balance alone and not on a
        /// posting. A positive posting is what every credit creates, so an
        /// account that could hold none could never receive value at all.
        const CREDIT_MUST_NOT_EXCEED_DEBIT = 1 << 4;
        /// The normal side of this account is credit, so a liability, equity,
        /// income or a boundary account states its balance as a positive figure
        /// through [`Ledger::balance_in_normal_side`]. Debit-normal is the
        /// default, which is the flag unset.
        ///
        /// This enforces nothing. A credit-normal account still takes debit
        /// legs, and the two balance constraints are what bound a balance. It
        /// conflicts with neither of them, and it is the one flag a report
        /// reads rather than a guard.
        ///
        /// [`Ledger::balance_in_normal_side`]: ../../kuatia/ledger/struct.Ledger.html#method.balance_in_normal_side
        const CREDIT_NORMAL = 1 << 5;
        /// The balance of the account must net to zero, so every credit it
        /// takes must be matched by a debit and every debit by a credit. It is
        /// the floor and the ceiling at once, which leaves exactly one
        /// permitted balance.
        ///
        /// Set it on a clearing or suspense account, where value passes through
        /// and must not settle. An entry that leaves value behind is refused,
        /// so the account cannot quietly become a store of value.
        ///
        /// It bounds the balance and never a posting, so the account takes legs
        /// of either side freely inside one transfer. That is what lets value
        /// pass through it at all: a credit in and a debit out net to zero, and
        /// both are written by the same entry.
        ///
        /// It states the whole rule on its own, so it conflicts with either
        /// balance constraint. Each of those permits a range on one side where
        /// this permits one point, so the pair would state two rules about one
        /// balance and leave one of them dead. `Ledger::create_account` refuses
        /// the combination.
        const BALANCE_MUST_NET_TO_ZERO = 1 << 6;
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

    /// A version-1 account whose debits must never exceed its credits. Its
    /// balance must not go negative, and it must not hold a negative posting.
    /// Equivalent to `Account::new(id)` with
    /// [`AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT`] set.
    pub fn debit_must_not_exceed_credit(id: impl Into<AccountId>) -> Self {
        let mut account = Self::new(id);
        account.flags |= AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT;
        account
    }

    /// A version-1 account whose credits must never exceed its debits, so its
    /// balance must not go positive. Equivalent to `Account::new(id)` with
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

    /// A version-1 account whose balance must net to zero, which is the floor
    /// and the ceiling at once. Equivalent to `Account::new(id)` with
    /// [`AccountFlags::BALANCE_MUST_NET_TO_ZERO`] set.
    pub fn balance_must_net_to_zero(id: impl Into<AccountId>) -> Self {
        let mut account = Self::new(id);
        account.flags |= AccountFlags::BALANCE_MUST_NET_TO_ZERO;
        account
    }

    /// Whether the balance of this account must net to zero, which means it
    /// carries the [`AccountFlags::BALANCE_MUST_NET_TO_ZERO`] flag.
    pub fn must_net_to_zero(&self) -> bool {
        self.flags.contains(AccountFlags::BALANCE_MUST_NET_TO_ZERO)
    }

    /// Whether this account forbids overdraft, which means it carries the
    /// [`AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT`] flag. When `false`, the
    /// default, the account can overdraw without bound.
    pub fn forbids_overdraft(&self) -> bool {
        self.flags
            .contains(AccountFlags::DEBIT_MUST_NOT_EXCEED_CREDIT)
    }

    /// Whether this account forbids a surplus, which means it carries the
    /// [`AccountFlags::CREDIT_MUST_NOT_EXCEED_DEBIT`] flag. When `false`, the
    /// default, the balance can rise without bound.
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
        assert_eq!(AccountFlags::BALANCE_MUST_NET_TO_ZERO.bits(), 1 << 6);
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
