//! Read-only queries and book CRUD.
//!
//! These methods delegate to the [`Store`] and relabel `StoreError` as
//! [`LedgerError`], so a caller gets one error type across the whole API. The
//! store itself is reachable through [`Ledger::store`], for a caller that wants
//! the raw storage error instead.

use kuatia_core::{
    Account, AccountId, Book, BookId, Posting, PostingFilter, PostingId, PostingState,
};
use kuatia_storage::events::LedgerEvent;

use super::Ledger;
use crate::error::LedgerError;
use crate::store::{Page, PostingQuery, PostingScope, TransferQuery, TransferRecord};

impl Ledger {
    /// List all accounts (latest version of each).
    pub async fn list_accounts(&self) -> Result<Vec<Account>, LedgerError> {
        Ok(self.store.list_accounts().await?)
    }

    /// Fetch a single account by id.
    ///
    /// The store answers a set and never one key, so the singular lives here
    /// and not on the trait. A caller that wants one account should not have to
    /// build a set to ask for it, and a caller that wants several must not be
    /// able to reach for this in a loop by mistake.
    pub async fn get_account(
        &self,
        id: impl TryInto<AccountId, Error: Into<LedgerError>>,
    ) -> Result<Account, LedgerError> {
        let id = id.try_into().map_err(Into::into)?;
        self.store
            .get_accounts(std::slice::from_ref(&id))
            .await
            .map(|mut found| found.remove(0))
            .map_err(|_| LedgerError::AccountNotFound(id))
    }

    /// Return every transfer the given account takes part in (exact
    /// subaccount).
    pub async fn history(
        &self,
        account: impl TryInto<AccountId, Error: Into<LedgerError>>,
    ) -> Result<Vec<TransferRecord>, LedgerError> {
        let account = account.try_into().map_err(Into::into)?;
        Ok(self
            .store
            .get_transfers_for_account(account.id, Some(account.sub))
            .await?)
    }

    /// Query transfers, with the filters and the page window applied.
    pub async fn query_transfers(
        &self,
        query: &TransferQuery,
    ) -> Result<Page<TransferRecord>, LedgerError> {
        Ok(self.store.query_transfers(query).await?)
    }

    /// Return all postings (any state) for the given account.
    pub async fn postings(
        &self,
        account: impl TryInto<AccountId, Error: Into<LedgerError>>,
    ) -> Result<Vec<Posting>, LedgerError> {
        let account = account.try_into().map_err(Into::into)?;
        Ok(self
            .store
            .get_postings_by_account(
                account.id,
                Some(account.sub),
                PostingScope::All,
                PostingFilter::All,
            )
            .await?)
    }

    /// Postings by id from the immutable record. A consumed posting still
    /// resolves here. That is what lets a reader show the debit side of a
    /// committed envelope, which stores consumed ids alone.
    pub async fn get_postings(&self, ids: &[PostingId]) -> Result<Vec<Posting>, LedgerError> {
        Ok(self.store.get_postings(ids).await?)
    }

    /// Return all postings for the given account paired with their derived
    /// state, which distinguishes an unspent posting from a spent one.
    pub async fn postings_with_state(
        &self,
        account: impl TryInto<AccountId, Error: Into<LedgerError>>,
    ) -> Result<Vec<(Posting, PostingState)>, LedgerError> {
        let postings = self.postings(account).await?;
        let ids: Vec<PostingId> = postings.iter().map(|p| p.id).collect();
        let states = self.store.get_posting_states(&ids).await?;
        Ok(postings.into_iter().zip(states).collect())
    }

    /// Query postings, with the filters and the page window applied.
    pub async fn query_postings(&self, query: &PostingQuery) -> Result<Page<Posting>, LedgerError> {
        Ok(self.store.query_postings(query).await?)
    }

    /// Return the full version history for an account.
    pub async fn account_history(
        &self,
        id: impl TryInto<AccountId, Error: Into<LedgerError>>,
    ) -> Result<Vec<Account>, LedgerError> {
        Ok(self
            .store
            .get_account_history(&id.try_into().map_err(Into::into)?)
            .await?)
    }

    /// Create a new book.
    pub async fn create_book(&self, book: Book) -> Result<(), LedgerError> {
        let id = book.id;
        if self.store.create_book(book).await? == 0 {
            return Err(LedgerError::BookAlreadyExists(id));
        }
        Ok(())
    }

    /// Fetch a book by id.
    pub async fn get_book(&self, id: &BookId) -> Result<Book, LedgerError> {
        Ok(self.store.get_book(id).await?)
    }

    /// List all books.
    pub async fn list_books(&self) -> Result<Vec<Book>, LedgerError> {
        Ok(self.store.list_books().await?)
    }

    /// Query ledger events after a given sequence number.
    pub async fn get_events_since(
        &self,
        after_seq: u64,
        limit: u32,
    ) -> Result<Vec<LedgerEvent>, LedgerError> {
        Ok(self.store.get_events_since(after_seq, limit).await?)
    }
}
