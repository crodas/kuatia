//! Shared data layer. Reads the ledger and builds the DTOs consumed by both the
//! JSON API ([`crate::api`]) and the server-rendered HTML views
//! ([`crate::ui`]). Everything here is read-only. A monetary value stays an
//! [`Amount`], which carries the asset it is in. So the presentation layer
//! formats it at the own scale of that asset, and needs no lookup of its own.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::fmt;
use std::str;
use std::sync::Arc;

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use kuatia::error::LedgerError;
use kuatia::ledger::Ledger;
use kuatia_core::{
    Account, AccountId, Amount, Asset, AssetId, DEFAULT_BOOK, Direction, Envelope, NewPosting,
    Posting, PostingId, PostingState, REFERENCE_KEY, is_compaction,
};
use kuatia_storage::events::{LedgerEvent, LedgerEventKind};
use kuatia_storage::store::{TransferQuery, TransferRecord};
use serde::Serialize;
use tera::Tera;

use crate::seed::{EXTERNAL, account_label};

/// Shared handler state.
#[derive(Clone)]
pub struct AppState {
    pub ledger: Arc<Ledger>,
    pub assets: Arc<Vec<Asset>>,
    pub tera: Arc<Tera>,
}

// ---------------------------------------------------------------------------
// DTOs
// ---------------------------------------------------------------------------

#[derive(Serialize)]
pub struct AccountDto {
    pub id: AccountId,
    /// IBAN-style account code (machine format, checksum-valid) for the full
    /// id.
    pub code: String,
    /// Subaccount id (`0` is the main account). Mirrors `id.sub` for templates.
    pub sub: i64,
    pub label: Option<&'static str>,
    pub version: u64,
    /// Whether the account carries the `DEBIT_MUST_NOT_EXCEED_CREDIT` flag, so
    /// its balance must not go negative. When `false` the account can overdraw.
    pub debit_must_not_exceed_credit: bool,
    /// Whether the account carries the `CREDIT_MUST_NOT_EXCEED_DEBIT` flag, so
    /// its balance must not go positive. When `false` the balance can rise
    /// without bound.
    pub credit_must_not_exceed_debit: bool,
    pub frozen: bool,
    pub closed: bool,
    pub positions: Vec<PositionDto>,
}

/// One asset on one account: the gross pair that passed through it beside the
/// net it stands at. The net alone cannot tell an idle account from one that
/// took in and paid out the same value.
#[derive(Serialize)]
pub struct PositionDto {
    pub balance: Amount,
    pub debit: Amount,
    pub credit: Amount,
}

#[derive(Serialize)]
pub struct PostingDto {
    pub id: String,
    pub owner: AccountId,
    pub amount: Amount,
    pub status: String,
}

/// Which column an entry line falls in once normalized by sign. A negative
/// credit is a debit, which is what gives an entry that consumes nothing (a
/// deposit) a debit side at all.
#[derive(Debug, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EntrySide {
    /// Value that leaves an account.
    Debit,
    /// Value that arrives at an account.
    Credit,
}

/// Why a line exists, read off the envelope rather than guessed from the sign.
#[derive(Debug, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EntryLineKind {
    /// A consumed posting.
    Spend,
    /// A created posting with a payer: the destination side of a movement.
    Receive,
    /// A created credit leg with no payer, returned to the account that was
    /// debited. The record cannot tell this apart from the
    /// output of a movement whose `from` and `to` are the same account.
    Change,
    /// A created debit leg with no payer. An account that permits overdraft
    /// takes this leg to fund a shortfall, and it is also the whole debit side
    /// of a deposit.
    Offset,
    /// The one created posting of a compaction, which is the net of the live
    /// postings the same entry consumed. It lands on either side, so it reads
    /// as neither change nor an offset position.
    Netted,
}

/// One posting's effect, as one line of a journal entry.
#[derive(Serialize)]
pub struct EntryLineDto {
    pub side: EntrySide,
    pub kind: EntryLineKind,
    pub posting: String,
    pub owner: AccountId,
    pub label: Option<&'static str>,
    /// The magnitude, exactly as the posting holds it. `side` above carries the
    /// direction, so a client reads a quantity here and never a sign.
    pub amount: Amount,
    pub payer: Option<AccountId>,
    pub payer_label: Option<&'static str>,
}

/// One asset's half of an entry. Conservation is per asset, so a multi-asset
/// transfer has no single pair of totals.
#[derive(Serialize)]
pub struct EntryAssetDto {
    pub asset: AssetId,
    pub code: String,
    pub debits: Vec<EntryLineDto>,
    pub credits: Vec<EntryLineDto>,
    pub debit_total: Amount,
    pub credit_total: Amount,
    /// What the payer-funded credits moved, as against what change and offsets
    /// shuffled. Derived from `payer`, which is descriptive provenance, so the
    /// totals above stay the authoritative pair.
    pub moved: Amount,
    /// The two totals agree whenever the envelope conserved value. So a false
    /// here is a ledger bug a reader must see, and not a state to design for.
    pub balanced: bool,
}

/// A metadata value as far as it could be read. An enum rather than an optional
/// string beside an optional hex, so "neither" cannot be expressed.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MetadataValueDto {
    /// Readable text.
    Text(String),
    /// Not text: its length, and a hex sample of its head.
    Bytes {
        /// Byte length, so a value that is not text still reports something
        /// true about itself.
        len: usize,
        /// Capped lowercase hex.
        hex: String,
    },
}

/// One metadata pair, decoded for display.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct MetadataPairDto {
    pub key: String,
    pub value: MetadataValueDto,
}

/// One committed envelope as a journal entry.
#[derive(Serialize)]
pub struct EntryDto {
    pub id: String,
    pub created_at: i64,
    /// The caller's own label for this entry, from the reserved metadata key.
    /// Part of the content address, so an entry is identified by it as much as
    /// by `id`. `None` when the caller set none, and `None` too when the bytes
    /// are not text, in which case the pair appears in `metadata` instead.
    pub reference: Option<String>,
    /// Every other metadata pair, the reference excluded.
    pub metadata: Vec<MetadataPairDto>,
    /// The day the entry takes effect, when the caller set one. The commit
    /// instant is `created_at` and is always the ledger's own clock.
    pub value_date: Option<String>,
    /// `None` for the default book, which every transfer is in unless an
    /// application uses books.
    pub book: Option<i64>,
    pub assets: Vec<EntryAssetDto>,
}

#[derive(Serialize)]
pub struct EventDto {
    pub seq: u64,
    pub timestamp: i64,
    pub kind: &'static str,
    pub account: Option<AccountId>,
    pub transfer: Option<String>,
}

#[derive(Serialize)]
pub struct OverviewDto {
    pub accounts: usize,
    pub transfers: u64,
    pub assets: usize,
    pub issuance: Vec<IssuanceDto>,
}

/// What the boundary account put into the ledger and took back out, per asset.
///
/// Stated from the point of view of the ledger rather than of that account, so
/// a reader does not have to flip a boundary debit to read circulation.
#[derive(Serialize)]
pub struct IssuanceDto {
    pub issued: Amount,
    pub redeemed: Amount,
    pub circulating: Amount,
}

#[derive(Serialize)]
pub struct AccountDetailDto {
    pub account: AccountDto,
    /// The non-closed subaccounts that share the base id of this account, the
    /// viewed account included. So a base account and its subaccounts are
    /// navigable together, and never summed.
    pub subaccounts: Vec<AccountDto>,
    pub postings: Vec<PostingDto>,
    pub entries: Vec<EntryDto>,
}

// ---------------------------------------------------------------------------
// Conversions
// ---------------------------------------------------------------------------

fn hex32(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn posting_id(id: &PostingId) -> String {
    format!("{}:{}", hex32(&id.transfer.0), id.index)
}

/// A row survives on a non-zero pair even when the balance is zero, because an
/// account that took in and paid out the same value is not idle.
///
/// The pair counts the legs that face a counterparty, which is what ADR-0026
/// chose. A journal entry below the same account draws its two columns per leg
/// instead, so a payer that spent a posting of 100 to pay 30 shows 100 in the
/// feed and 30 here.
async fn account_dto(state: &AppState, account: &Account) -> Result<AccountDto, ApiError> {
    let mut positions = Vec::new();
    for asset in state.assets.iter() {
        let balance = state.ledger.balance(&account.id, asset.id).await?;
        let flow = state.ledger.turnover(&account.id, asset.id).await?;
        if !balance.is_zero() || !flow.debit.is_zero() || !flow.credit.is_zero() {
            positions.push(PositionDto {
                balance,
                debit: flow.debit,
                credit: flow.credit,
            });
        }
    }
    Ok(AccountDto {
        id: account.id,
        code: account.id.to_string(),
        sub: account.id.sub,
        label: account_label(account.id),
        version: account.version,
        debit_must_not_exceed_credit: account.forbids_overdraft(),
        credit_must_not_exceed_debit: account.forbids_surplus(),
        frozen: account.is_frozen(),
        closed: account.is_closed(),
        positions,
    })
}

/// Longest metadata value rendered as hex, in bytes. Metadata carries no size
/// limit, and the reserved `inflight` key holds a CBOR blob, so a value is
/// sampled rather than printed whole.
const HEX_SAMPLE_BYTES: usize = 32;

/// A metadata value as text, or `None` when the bytes are not text.
///
/// A caller can write any bytes and the reserved `inflight` key holds CBOR, so
/// invalid UTF-8 is an ordinary input here rather than a failure. A control
/// character disqualifies a value too, because a binary payload can decode as
/// UTF-8 and still be unreadable.
fn metadata_text(value: &[u8]) -> Option<String> {
    let text = match str::from_utf8(value) {
        Ok(text) => text,
        Err(_) => return None,
    };
    if text.is_empty() || text.chars().any(char::is_control) {
        return None;
    }
    Some(text.to_string())
}

/// A sample of a value's bytes as lowercase hex, truncated with an ellipsis so
/// an unbounded blob cannot flood the page.
fn metadata_hex(value: &[u8]) -> String {
    let head: String = value
        .iter()
        .take(HEX_SAMPLE_BYTES)
        .map(|b| format!("{b:02x}"))
        .collect();
    if value.len() > HEX_SAMPLE_BYTES {
        return format!("{head}\u{2026}");
    }
    head
}

/// The metadata pairs for display.
///
/// The reference is held back only when it reached the entry head. So a
/// reference whose bytes are not text still appears here, and falls between the
/// two nowhere.
fn metadata_pairs(envelope: &Envelope, reference_shown: bool) -> Vec<MetadataPairDto> {
    envelope
        .metadata()
        .iter()
        .filter(|(key, _)| !(reference_shown && key.as_str() == REFERENCE_KEY))
        .map(|(key, value)| MetadataPairDto {
            key: key.clone(),
            value: match metadata_text(value) {
                Some(text) => MetadataValueDto::Text(text),
                None => MetadataValueDto::Bytes {
                    len: value.len(),
                    hex: metadata_hex(value),
                },
            },
        })
        .collect()
}

/// Classify a created posting from the shape the resolver gave it. A payer is
/// set only for a movement output between two accounts. Change and offset
/// differ by side alone, and a compaction's net posting can land on either
/// side. So only the entry it belongs to can tell it apart from those two.
fn created_kind(posting: &NewPosting, compaction: bool) -> EntryLineKind {
    match posting.payer {
        _ if compaction => EntryLineKind::Netted,
        Some(_) => EntryLineKind::Receive,
        None if posting.amount.direction().is_debit() => EntryLineKind::Offset,
        None => EntryLineKind::Change,
    }
}

/// The column a line belongs in. Consuming a credit leg takes value out of an
/// account, and so does creating a debit leg, so both are debits of the entry.
/// A line's own direction therefore flips when the entry consumes it.
///
/// The two column totals are equal only as a consequence of per-asset
/// conservation, which compares the signed sums of the two sides of the
/// envelope.
fn entry_side(consumed: bool, direction: Direction) -> EntrySide {
    match (consumed, direction) {
        (true, Direction::Credit) | (false, Direction::Debit) => EntrySide::Debit,
        (true, Direction::Debit) | (false, Direction::Credit) => EntrySide::Credit,
    }
}

/// Sum one column.
///
/// One column mixes a consumed credit leg with a created debit leg, so the
/// lines are normalized to one side before they get here. A strict
/// `checked_add` is what holds that: a line that kept the direction its posting
/// carries would cancel the column instead of totalling it, and a deposit's
/// debit column would come to nothing while `balanced` reported the opposite of
/// the truth.
fn quantity_sum<'a>(
    asset: &Arc<Asset>,
    lines: impl Iterator<Item = &'a EntryLineDto>,
) -> Result<Amount, ApiError> {
    let mut total = Amount::zero(Arc::clone(asset));
    for line in lines {
        total = total
            .checked_add(&line.amount)
            .map_err(ApiError::from_display)?;
    }
    Ok(total)
}

/// Build one journal entry from a committed record and the consumed postings
/// read back for it.
///
/// A consumed id absent from `consumed` is a 500, and not a partly drawn entry.
/// A posting row is written once and never deleted. So an envelope that names
/// one the table does not hold is a corrupt database.
fn entry_dto(
    record: &TransferRecord,
    consumed: &HashMap<PostingId, Posting>,
) -> Result<EntryDto, ApiError> {
    let envelope = &record.envelope;
    let mut lines: Vec<EntryLineDto> =
        Vec::with_capacity(envelope.consumes.len() + envelope.creates.len());

    for id in &envelope.consumes {
        let posting = consumed.get(id).ok_or_else(|| {
            ApiError::internal(format!(
                "consumed posting {} is missing from the record",
                posting_id(id)
            ))
        })?;
        lines.push(EntryLineDto {
            side: entry_side(true, posting.amount.direction()),
            kind: EntryLineKind::Spend,
            posting: posting_id(id),
            owner: posting.owner,
            label: account_label(posting.owner),
            // The column above names the direction, so the line carries a
            // quantity. See `quantity_sum`.
            amount: posting.amount.clone().into_credit(),
            payer: None,
            payer_label: None,
        });
    }

    for (index, posting) in envelope.creates.iter().enumerate() {
        // A created posting's id is its position in `creates` under the
        // transfer id, which is how the commit path mints it.
        let id = PostingId {
            transfer: record.receipt.transfer_id,
            index: index as u16,
        };
        lines.push(EntryLineDto {
            side: entry_side(false, posting.amount.direction()),
            kind: created_kind(posting, is_compaction(envelope)),
            posting: posting_id(&id),
            owner: posting.owner,
            label: account_label(posting.owner),
            amount: posting.amount.clone().into_credit(),
            payer: posting.payer,
            payer_label: posting.payer.and_then(account_label),
        });
    }

    // Group by asset, keeping each group's own handle: every amount carries its
    // `Arc<Asset>`, so the registry is not needed here. A transfer spans a
    // handful of assets at most, so a linear scan beats a map.
    let mut groups: Vec<(Arc<Asset>, Vec<EntryLineDto>)> = Vec::new();
    for line in lines {
        match groups
            .iter_mut()
            .find(|(asset, _)| asset.id == line.amount.asset_id())
        {
            Some((_, group)) => group.push(line),
            None => groups.push((Arc::clone(line.amount.asset()), vec![line])),
        }
    }
    // Stable across the dashboard's poll, which reorders nothing else.
    groups.sort_by(|(a, _), (b, _)| a.code.cmp(&b.code));

    let mut out = Vec::with_capacity(groups.len());
    for (asset, group) in groups {
        let (debits, credits): (Vec<EntryLineDto>, Vec<EntryLineDto>) =
            group.into_iter().partition(|l| l.side == EntrySide::Debit);
        let debit_total = quantity_sum(&asset, debits.iter())?;
        let credit_total = quantity_sum(&asset, credits.iter())?;
        let moved = quantity_sum(
            &asset,
            credits.iter().filter(|l| l.kind == EntryLineKind::Receive),
        )?;
        out.push(EntryAssetDto {
            asset: asset.id,
            code: asset.code.clone(),
            balanced: debit_total == credit_total,
            debits,
            credits,
            debit_total,
            credit_total,
            moved,
        });
    }

    let book = envelope.book();
    let reference = envelope.reference().and_then(metadata_text);
    Ok(EntryDto {
        id: hex32(&record.receipt.transfer_id.0),
        created_at: record.created_at,
        metadata: metadata_pairs(envelope, reference.is_some()),
        reference,
        value_date: envelope.value_date().map(|d| {
            let (year, month, day) = d.civil();
            format!("{year:04}-{month:02}-{day:02}")
        }),
        book: if book == DEFAULT_BOOK {
            None
        } else {
            Some(book.0)
        },
        assets: out,
    })
}

/// One batched lookup of every consumed posting across a page of entries, so a
/// feed of N entries costs one query rather than N.
async fn consumed_index(
    state: &AppState,
    records: &[TransferRecord],
) -> Result<HashMap<PostingId, Posting>, ApiError> {
    let mut ids: Vec<PostingId> = records
        .iter()
        .flat_map(|r| r.envelope.consumes.iter().copied())
        .collect();
    ids.sort();
    ids.dedup();
    let postings = state.ledger.get_postings(&ids).await?;
    Ok(postings.into_iter().map(|p| (p.id, p)).collect())
}

fn event_dto(event: &LedgerEvent) -> EventDto {
    let (kind, account, transfer) = match &event.kind {
        LedgerEventKind::TransferCommitted { transfer_id } => {
            ("TransferCommitted", None, Some(hex32(&transfer_id.0)))
        }
        LedgerEventKind::AccountCreated { account_id } => {
            ("AccountCreated", Some(*account_id), None)
        }
        LedgerEventKind::AccountFrozen { account_id, .. } => {
            ("AccountFrozen", Some(*account_id), None)
        }
        LedgerEventKind::AccountUnfrozen { account_id, .. } => {
            ("AccountUnfrozen", Some(*account_id), None)
        }
        LedgerEventKind::AccountClosed { account_id, .. } => {
            ("AccountClosed", Some(*account_id), None)
        }
        LedgerEventKind::AccountMetadataChanged { account_id, .. } => {
            ("AccountMetadataChanged", Some(*account_id), None)
        }
    };
    EventDto {
        seq: event.seq,
        timestamp: event.timestamp,
        kind,
        account,
        transfer,
    }
}

// ---------------------------------------------------------------------------
// Builders: read the ledger and assemble DTOs.
// ---------------------------------------------------------------------------

/// Ledger-wide summary: counts, and what the boundary account issued, redeemed
/// and still has in circulation per asset.
pub async fn overview(state: &AppState) -> Result<OverviewDto, ApiError> {
    let accounts = state.ledger.list_accounts().await?;
    let page = state
        .ledger
        .query_transfers(&TransferQuery::default())
        .await?;

    let mut issuance = Vec::new();
    for asset in state.assets.iter() {
        let flow = state.ledger.turnover(&EXTERNAL, asset).await?;
        let circulating = state.ledger.balance(&EXTERNAL, asset).await?;
        if !flow.debit.is_zero() || !flow.credit.is_zero() {
            issuance.push(IssuanceDto {
                issued: flow.debit,
                redeemed: flow.credit,
                circulating,
            });
        }
    }

    Ok(OverviewDto {
        accounts: accounts.len(),
        transfers: page.total,
        assets: state.assets.len(),
        issuance,
    })
}

/// Every account (sorted by id) with its balances.
pub async fn accounts(state: &AppState) -> Result<Vec<AccountDto>, ApiError> {
    let mut accounts = state.ledger.list_accounts().await?;
    accounts.sort_by_key(|a| (a.id.id, a.id.sub));
    let mut out = Vec::with_capacity(accounts.len());
    for account in &accounts {
        out.push(account_dto(state, account).await?);
    }
    Ok(out)
}

/// Human-readable label for a posting's derived state.
fn posting_state_label(state: &PostingState) -> &'static str {
    match state {
        PostingState::Live => "Live",
        PostingState::Spent => "Spent",
        PostingState::Missing => "Missing",
    }
}

/// One account with its postings (largest first) and the transfers it took part
/// in.
pub async fn account_detail(state: &AppState, id: AccountId) -> Result<AccountDetailDto, ApiError> {
    let account = state.ledger.get_account(&id).await?;

    let mut postings: Vec<PostingDto> = state
        .ledger
        .postings_with_state(&id)
        .await?
        .iter()
        .map(|(p, state)| PostingDto {
            id: posting_id(&p.id),
            owner: p.owner,
            amount: p.amount.clone(),
            status: posting_state_label(state).to_string(),
        })
        .collect();
    postings.sort_by_key(|p| Reverse(p.amount.minor_units()));

    let records = state.ledger.history(&id).await?;
    let consumed = consumed_index(state, &records).await?;
    let mut entries = Vec::with_capacity(records.len());
    for record in &records {
        entries.push(entry_dto(record, &consumed)?);
    }

    // The base account and its non-closed subaccounts, so the detail page can
    // list every partition with its own (segregated) balances.
    let mut subaccounts = Vec::new();
    for sub_id in state.ledger.list_subaccounts(&id).await? {
        let sub_account = state.ledger.get_account(&sub_id).await?;
        subaccounts.push(account_dto(state, &sub_account).await?);
    }

    Ok(AccountDetailDto {
        account: account_dto(state, &account).await?,
        subaccounts,
        postings,
        entries,
    })
}

/// Recent transfers as journal entries, newest first.
pub async fn transfers(state: &AppState, limit: Option<u32>) -> Result<Vec<EntryDto>, ApiError> {
    let query = TransferQuery {
        limit: limit.or(Some(100)),
        ..Default::default()
    };
    let page = state.ledger.query_transfers(&query).await?;
    let consumed = consumed_index(state, &page.items).await?;
    let mut out = Vec::with_capacity(page.items.len());
    for record in &page.items {
        out.push(entry_dto(record, &consumed)?);
    }
    out.sort_by_key(|e| Reverse(e.created_at));
    Ok(out)
}

/// Ledger events after `after`, oldest first (as stored).
pub async fn events(state: &AppState, after: u64, limit: u32) -> Result<Vec<EventDto>, ApiError> {
    let events = state.ledger.get_events_since(after, limit).await?;
    Ok(events.iter().map(event_dto).collect())
}

// ---------------------------------------------------------------------------
// Error handling
// ---------------------------------------------------------------------------

/// Any handler failure. Rendered as a JSON error body with a 500, or a 404 for
/// an account that does not exist. Shared by the JSON and HTML handlers.
#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: message.into(),
        }
    }

    /// Build a 500 from any displayable error (used by the HTML render path).
    pub fn from_display(err: impl fmt::Display) -> Self {
        Self::internal(err.to_string())
    }

    /// Build a 400 from a displayable error (used for a malformed account id in
    /// the URL).
    pub fn bad_request(err: impl fmt::Display) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: err.to_string(),
        }
    }
}

impl From<LedgerError> for ApiError {
    fn from(err: LedgerError) -> Self {
        let status = match err {
            LedgerError::AccountNotFound(_) => StatusCode::NOT_FOUND,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self {
            status,
            message: err.to_string(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(serde_json::json!({ "error": self.message })),
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuatia_core::internals;
    use kuatia_core::{
        BookId, COMPACTION_KEY, EnvelopeBuilder, Metadata, Receipt, TransferId, ValueDate,
    };

    /// A seeded demo ledger, so the turnover semantics this module relies on
    /// are pinned against a real commit path and not against a fixture.
    async fn seeded() -> AppState {
        let ledger = crate::seed::connect("sqlite::memory:")
            .await
            .expect("an in-memory ledger");
        crate::seed::populate(&ledger).await.expect("demo data");
        let assets = Arc::new(ledger.list_assets().await.expect("the registry"));
        AppState {
            ledger,
            assets,
            tera: Arc::new(crate::ui::build_tera().expect("templates compile")),
        }
    }

    fn position_in<'a>(dto: &'a AccountDto, code: &str) -> &'a PositionDto {
        dto.positions
            .iter()
            .find(|p| p.balance.asset().code == code)
            .expect("the account holds that asset")
    }

    /// Carol is funded 200.00 and pays 250.00, so she stands at a debit of
    /// 50.00. The pair must report what she took in and what she paid, and not
    /// the 200.00 posting she consumed to do it.
    #[tokio::test]
    async fn an_overdrawn_account_reports_a_debit_balance_and_its_gross_pair() {
        let state = seeded().await;
        let carol = state
            .ledger
            .get_account(&crate::seed::CAROL)
            .await
            .expect("Carol exists");

        let dto = account_dto(&state, &carol).await.expect("a position");
        let usd = position_in(&dto, "USD");

        assert_eq!(usd.balance.minor_units(), 5_000);
        assert_eq!(usd.balance.direction(), Direction::Debit);
        assert_eq!(usd.debit.minor_units(), 25_000);
        assert_eq!(usd.credit.minor_units(), 20_000);
    }

    /// The boundary account funds 1000.00 and 200.00 USD and takes nothing
    /// back, so every dollar it issued is still in circulation.
    #[tokio::test]
    async fn the_boundary_account_reports_what_it_issued_and_redeemed() {
        let state = seeded().await;

        let dto = overview(&state).await.expect("the summary");
        let usd = dto
            .issuance
            .iter()
            .find(|i| i.circulating.asset().code == "USD")
            .expect("USD was issued");

        assert_eq!(usd.issued.minor_units(), 120_000);
        assert_eq!(usd.redeemed.minor_units(), 0);
        assert_eq!(usd.circulating.minor_units(), 120_000);
        assert_eq!(usd.circulating.direction(), Direction::Debit);
    }

    fn pyg() -> Arc<Asset> {
        Arc::new(Asset::new(AssetId::new(1), "PYG", "\u{20b2}", 0))
    }

    fn usd() -> Arc<Asset> {
        Arc::new(Asset::new(AssetId::new(2), "USD", "$", 2))
    }

    /// A leg stated with the sign as the direction. The fixtures below are
    /// about which side a leg landed on, and `-100` reads better than a
    /// magnitude beside a direction. It goes through the integer seam, because
    /// a public conversion refuses a negative.
    fn amount(value: i64, asset: &Arc<Asset>) -> Amount {
        internals::from_signed(Arc::clone(asset), internals::Cent::from(value))
    }

    fn created(owner: i64, value: i64, asset: &Arc<Asset>, payer: Option<i64>) -> NewPosting {
        NewPosting {
            owner: AccountId::new(owner),
            amount: amount(value, asset),
            payer: payer.map(AccountId::new),
        }
    }

    fn consumed(owner: i64, value: i64, asset: &Arc<Asset>, index: u16) -> Posting {
        Posting::new(
            PostingId {
                transfer: TransferId([index as u8; 32]),
                index,
            },
            AccountId::new(owner),
            amount(value, asset),
        )
    }

    fn record(consumes: Vec<PostingId>, creates: Vec<NewPosting>) -> TransferRecord {
        TransferRecord {
            envelope: EnvelopeBuilder::new()
                .consumes(consumes)
                .creates(creates)
                .build(),
            receipt: Receipt {
                transfer_id: TransferId([9u8; 32]),
            },
            created_at: 0,
            canonical_version: None,
        }
    }

    /// A record whose envelope carries metadata, so the entry head has
    /// something to show.
    fn record_with(
        metadata: Metadata,
        book: BookId,
        value_date: Option<ValueDate>,
    ) -> TransferRecord {
        let pyg = pyg();
        let mut envelope = EnvelopeBuilder::new()
            .creates(vec![
                created(2, 100, &pyg, Some(1)),
                created(1, -100, &pyg, None),
            ])
            .metadata(metadata)
            .book(book);
        if let Some(value_date) = value_date {
            envelope = envelope.value_date(value_date);
        }
        TransferRecord {
            envelope: envelope.build(),
            receipt: Receipt {
                transfer_id: TransferId([9u8; 32]),
            },
            created_at: 0,
            canonical_version: None,
        }
    }

    fn meta(pairs: &[(&str, &[u8])]) -> Metadata {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_vec()))
            .collect()
    }

    fn index(postings: Vec<Posting>) -> HashMap<PostingId, Posting> {
        postings.into_iter().map(|p| (p.id, p)).collect()
    }

    #[test]
    fn a_payer_funded_create_is_a_credit() {
        let pyg = pyg();
        let spent = consumed(1, 100, &pyg, 1);
        let entry = entry_dto(
            &record(vec![spent.id], vec![created(2, 100, &pyg, Some(1))]),
            &index(vec![spent]),
        )
        .unwrap();

        let asset = &entry.assets[0];
        assert_eq!(asset.credits.len(), 1);
        assert_eq!(asset.credits[0].kind, EntryLineKind::Receive);
        assert_eq!(asset.credits[0].side, EntrySide::Credit);
        assert_eq!(asset.debits[0].kind, EntryLineKind::Spend);
    }

    #[test]
    fn a_positive_payerless_create_is_change() {
        let pyg = pyg();
        let spent = consumed(1, 100, &pyg, 1);
        let entry = entry_dto(
            &record(
                vec![spent.id],
                vec![created(2, 60, &pyg, Some(1)), created(1, 40, &pyg, None)],
            ),
            &index(vec![spent]),
        )
        .unwrap();

        let change: Vec<_> = entry.assets[0]
            .credits
            .iter()
            .filter(|l| l.kind == EntryLineKind::Change)
            .collect();
        assert_eq!(change.len(), 1);
        assert_eq!(change[0].amount.minor_units(), 40);
    }

    #[test]
    fn a_negative_payerless_create_is_an_offset_on_the_debit_side() {
        // The old rendering called this change and dimmed it, which hid the
        // only record of where a deposit's value came from.
        let pyg = pyg();
        let entry = entry_dto(
            &record(
                Vec::new(),
                vec![created(2, 100, &pyg, Some(1)), created(1, -100, &pyg, None)],
            ),
            &HashMap::new(),
        )
        .unwrap();

        let asset = &entry.assets[0];
        assert_eq!(asset.debits.len(), 1);
        assert_eq!(asset.debits[0].kind, EntryLineKind::Offset);
        assert_eq!(asset.debits[0].side, EntrySide::Debit);
        assert_eq!(asset.debits[0].owner, AccountId::new(1));
        assert_eq!(asset.credits.len(), 1);
        assert_eq!(asset.debit_total, asset.credit_total);
        assert_eq!(asset.debit_total.minor_units(), 100);
        assert!(asset.balanced);
    }

    #[test]
    fn a_compactions_net_posting_is_neither_change_nor_an_offset() {
        // Its sign says nothing about what it is: the same fold yields a
        // credit leg on one account and a debit leg on another. Only
        // the entry's own marker tells a reader which it is.
        let pyg = pyg();
        let first = consumed(1, -300, &pyg, 1);
        let second = consumed(1, 100, &pyg, 2);
        let mut record = record(
            vec![first.id, second.id],
            vec![created(1, -200, &pyg, None)],
        );
        record.envelope.metadata = meta(&[(COMPACTION_KEY, b"")]);
        let entry = entry_dto(&record, &index(vec![first, second])).unwrap();

        let asset = &entry.assets[0];
        let debits: Vec<EntryLineKind> = asset.debits.iter().map(|l| l.kind).collect();
        assert_eq!(debits, vec![EntryLineKind::Spend, EntryLineKind::Netted]);
        assert_eq!(asset.debit_total, asset.credit_total);
        assert!(asset.balanced);
    }

    #[test]
    fn an_overdraft_splits_the_debit_side_between_a_spend_and_an_offset() {
        let pyg = pyg();
        let spent = consumed(1, 200, &pyg, 1);
        let entry = entry_dto(
            &record(
                vec![spent.id],
                vec![created(2, 250, &pyg, Some(1)), created(1, -50, &pyg, None)],
            ),
            &index(vec![spent]),
        )
        .unwrap();

        let asset = &entry.assets[0];
        let kinds: Vec<EntryLineKind> = asset.debits.iter().map(|l| l.kind).collect();
        assert_eq!(kinds, vec![EntryLineKind::Spend, EntryLineKind::Offset]);
        assert_eq!(asset.debit_total.minor_units(), 250);
        assert_eq!(asset.credit_total.minor_units(), 250);
        assert_eq!(asset.moved.minor_units(), 250);
    }

    #[test]
    fn the_reported_entry_balances_above_what_it_moved() {
        // The entry from the dashboard report: one consumed posting, three
        // payments, change back to the payer, and two offsets.
        let pyg = pyg();
        let spent = consumed(4, 27_827_117, &pyg, 1);
        let entry = entry_dto(
            &record(
                vec![spent.id],
                vec![
                    created(5, 225_455, &pyg, Some(1)),
                    created(5, 22_545, &pyg, Some(6)),
                    created(7, 181_153, &pyg, Some(4)),
                    created(4, 27_645_964, &pyg, None),
                    created(1, -225_455, &pyg, None),
                    created(6, -22_545, &pyg, None),
                ],
            ),
            &index(vec![spent]),
        )
        .unwrap();

        let asset = &entry.assets[0];
        assert_eq!(asset.debit_total.minor_units(), 28_075_117);
        assert_eq!(asset.credit_total.minor_units(), 28_075_117);
        assert_eq!(asset.moved.minor_units(), 429_153);
        assert!(asset.balanced);
    }

    /// One column mixes a consumed credit leg with a created debit leg. Those
    /// point opposite ways on the postings they come from, so a column that
    /// kept the posting's own direction would cancel instead of totalling. A
    /// funding entry is the smallest case: both of its lines land in a column
    /// of their own, and the debit column must read the offset and not nothing.
    #[test]
    fn a_funding_entry_totals_its_columns_rather_than_cancelling_them() {
        let pyg = pyg();
        let entry = entry_dto(
            &record(
                vec![],
                vec![
                    created(1, 500, &pyg, Some(99)),
                    created(99, -500, &pyg, None),
                ],
            ),
            &HashMap::new(),
        )
        .unwrap();

        let asset = &entry.assets[0];
        assert_eq!(
            asset.debit_total.minor_units(),
            500,
            "the offset leg is the debit column, and it must not cancel to nothing"
        );
        assert_eq!(asset.credit_total.minor_units(), 500);
        assert!(asset.balanced);

        // And every line reports a quantity, because its column names the side.
        for line in asset.debits.iter().chain(asset.credits.iter()) {
            assert_eq!(
                line.amount.direction(),
                Direction::Credit,
                "a line carries a quantity, never a direction of its own"
            );
        }
    }

    #[test]
    fn each_asset_of_a_trade_balances_on_its_own() {
        let pyg = pyg();
        let usd = usd();
        let pyg_spent = consumed(1, 100, &pyg, 1);
        let usd_spent = consumed(2, 500, &usd, 2);
        let entry = entry_dto(
            &record(
                vec![pyg_spent.id, usd_spent.id],
                vec![
                    created(2, 100, &pyg, Some(1)),
                    created(1, 500, &usd, Some(2)),
                ],
            ),
            &index(vec![pyg_spent, usd_spent]),
        )
        .unwrap();

        assert_eq!(entry.assets.len(), 2);
        // Ordered by code, so the rendering does not shuffle between polls.
        assert_eq!(entry.assets[0].code, "PYG");
        assert_eq!(entry.assets[1].code, "USD");
        for asset in &entry.assets {
            assert!(asset.balanced);
        }
    }

    #[test]
    fn a_consumed_posting_absent_from_the_record_is_an_error() {
        let pyg = pyg();
        let spent = consumed(1, 100, &pyg, 1);
        assert!(
            entry_dto(
                &record(vec![spent.id], vec![created(2, 100, &pyg, Some(1))]),
                &HashMap::new(),
            )
            .is_err()
        );
    }

    #[test]
    fn a_reference_reaches_the_entry_head() {
        let metadata = meta(&[(REFERENCE_KEY, b"sale_document:121753171608473607")]);
        let entry = entry_dto(&record_with(metadata, DEFAULT_BOOK, None), &HashMap::new()).unwrap();

        assert_eq!(
            entry.reference.as_deref(),
            Some("sale_document:121753171608473607")
        );
        // The reference has its own field, so it is not repeated as a pair.
        assert!(entry.metadata.is_empty());
    }

    #[test]
    fn a_non_reference_key_stays_a_pair() {
        let metadata = meta(&[(REFERENCE_KEY, b"payment:7"), ("note", b"second till")]);
        let entry = entry_dto(&record_with(metadata, DEFAULT_BOOK, None), &HashMap::new()).unwrap();

        assert_eq!(entry.reference.as_deref(), Some("payment:7"));
        assert_eq!(entry.metadata.len(), 1);
        assert_eq!(entry.metadata[0].key, "note");
        assert_eq!(
            entry.metadata[0].value,
            MetadataValueDto::Text("second till".to_string())
        );
    }

    #[test]
    fn a_binary_value_reports_its_length_and_hex_instead_of_text() {
        // The shape of the reserved `inflight` key, which holds CBOR.
        let metadata = meta(&[("inflight", &[0xa1, 0x64, 0xff, 0x00, 0xfe])]);
        let entry = entry_dto(&record_with(metadata, DEFAULT_BOOK, None), &HashMap::new()).unwrap();

        assert_eq!(entry.metadata.len(), 1);
        assert_eq!(
            entry.metadata[0].value,
            MetadataValueDto::Bytes {
                len: 5,
                hex: "a164ff00fe".to_string()
            }
        );
    }

    #[test]
    fn valid_utf8_carrying_a_control_character_is_not_text() {
        let metadata = meta(&[("note", b"one\0two")]);
        let entry = entry_dto(&record_with(metadata, DEFAULT_BOOK, None), &HashMap::new()).unwrap();

        assert!(matches!(
            entry.metadata[0].value,
            MetadataValueDto::Bytes { .. }
        ));
    }

    #[test]
    fn a_binary_reference_falls_through_to_the_pairs() {
        // The head only takes text, and nothing may vanish because of that.
        let metadata = meta(&[(REFERENCE_KEY, &[0xff, 0x00])]);
        let entry = entry_dto(&record_with(metadata, DEFAULT_BOOK, None), &HashMap::new()).unwrap();

        assert_eq!(entry.reference, None);
        assert_eq!(entry.metadata.len(), 1);
        assert_eq!(entry.metadata[0].key, REFERENCE_KEY);
        assert_eq!(
            entry.metadata[0].value,
            MetadataValueDto::Bytes {
                len: 2,
                hex: "ff00".to_string()
            }
        );
    }

    #[test]
    fn a_long_value_is_sampled_rather_than_printed_whole() {
        let long = vec![0xffu8; HEX_SAMPLE_BYTES * 4];
        let hex = metadata_hex(&long);

        assert_eq!(hex.chars().count(), HEX_SAMPLE_BYTES * 2 + 1);
        assert!(hex.ends_with('\u{2026}'));
    }

    #[test]
    fn only_a_non_default_book_is_reported() {
        let default = entry_dto(
            &record_with(Metadata::new(), DEFAULT_BOOK, None),
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(default.book, None);

        let named = entry_dto(
            &record_with(Metadata::new(), BookId::new(42), None),
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(named.book, Some(42));
    }

    #[test]
    fn a_value_date_renders_as_a_calendar_day() {
        let date = ValueDate::new(2026, 3, 9).expect("a real date");
        let entry = entry_dto(
            &record_with(Metadata::new(), DEFAULT_BOOK, Some(date)),
            &HashMap::new(),
        )
        .unwrap();

        assert_eq!(entry.value_date.as_deref(), Some("2026-03-09"));
    }

    #[test]
    fn an_unset_value_date_is_absent() {
        let entry = entry_dto(
            &record_with(Metadata::new(), DEFAULT_BOOK, None),
            &HashMap::new(),
        )
        .unwrap();

        assert_eq!(entry.value_date, None);
    }

    #[test]
    fn a_reference_is_carried_raw_for_the_template_to_escape() {
        let metadata = meta(&[(REFERENCE_KEY, b"<script>alert(1)</script>")]);
        let entry = entry_dto(&record_with(metadata, DEFAULT_BOOK, None), &HashMap::new()).unwrap();

        assert_eq!(
            entry.reference.as_deref(),
            Some("<script>alert(1)</script>")
        );
    }
}
