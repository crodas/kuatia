//! Server-rendered HTML views (Tera templates) with htmx-driven live refresh.
//!
//! Full-page routes render the whole document; `/ui/*` routes render just the
//! dynamic fragment that htmx polls and swaps in place. Both read from the same
//! [`crate::data`] builders as the JSON API, then format money and timestamps
//! for display. Templates and static assets are embedded in the binary, so the
//! server needs no files on disk at runtime.

use axum::{
    Router,
    extract::{Path, Query, State},
    http::header,
    response::{Html, IntoResponse, Response},
    routing::get,
};
use kuatia_core::{AccountId, Amount};
use serde::{Deserialize, Serialize};
use tera::{Context, Tera};

use crate::data::{
    self, AccountDto, ApiError, AppState, EntryAssetDto, EntryDto, EntryLineDto, EntryLineKind,
    EntrySide, EventDto, MetadataPairDto, MetadataValueDto, OverviewDto, PostingDto,
};
use crate::seed::account_label;

// ---------------------------------------------------------------------------
// Tera setup: templates embedded via include_str!.
// ---------------------------------------------------------------------------

/// Build the Tera instance with all templates registered by name.
pub fn build_tera() -> Result<Tera, tera::Error> {
    let mut tera = Tera::default();
    tera.add_raw_templates(vec![
        ("base.html", include_str!("../templates/base.html")),
        (
            "pages/overview.html",
            include_str!("../templates/pages/overview.html"),
        ),
        (
            "pages/accounts.html",
            include_str!("../templates/pages/accounts.html"),
        ),
        (
            "pages/account.html",
            include_str!("../templates/pages/account.html"),
        ),
        (
            "pages/transfers.html",
            include_str!("../templates/pages/transfers.html"),
        ),
        (
            "pages/events.html",
            include_str!("../templates/pages/events.html"),
        ),
        (
            "partials/overview.html",
            include_str!("../templates/partials/overview.html"),
        ),
        (
            "partials/accounts.html",
            include_str!("../templates/partials/accounts.html"),
        ),
        (
            "partials/account.html",
            include_str!("../templates/partials/account.html"),
        ),
        (
            "partials/entry.html",
            include_str!("../templates/partials/entry.html"),
        ),
        (
            "partials/transfers.html",
            include_str!("../templates/partials/transfers.html"),
        ),
        (
            "partials/events.html",
            include_str!("../templates/partials/events.html"),
        ),
    ])?;
    Ok(tera)
}

/// Build the UI router: full pages, `/ui/*` htmx partials, and `/static/*`.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(overview_page))
        .route("/accounts", get(accounts_page))
        .route("/accounts/{uuid}", get(account_page))
        .route("/transfers", get(transfers_page))
        .route("/events", get(events_page))
        .route("/ui/overview", get(overview_partial))
        .route("/ui/accounts", get(accounts_partial))
        .route("/ui/accounts/{uuid}", get(account_partial))
        .route("/ui/transfers", get(transfers_partial))
        .route("/ui/events", get(events_partial))
        .route("/static/dashboard.css", get(css))
        .route("/static/htmx.min.js", get(htmx_js))
        .with_state(state)
}

// ---------------------------------------------------------------------------
// View models: DTOs with money and timestamps pre-formatted for display.
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct MoneyView {
    text: String,
    negative: bool,
}

/// How much of an entry to draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Detail {
    /// The movements alone: what the entry did, with none of the UTXO mechanism
    /// that carried it.
    Movements,
    /// Every posting, with the per-asset conservation totals.
    All,
}

impl Detail {
    /// Read the mode off `?details=`. An unrecognized value falls back to the
    /// default, so a mistyped URL still shows the feed.
    fn from_query(params: &DetailParams) -> Self {
        match params.details.as_deref() {
            Some("all") => Self::All,
            _ => Self::Movements,
        }
    }

    /// The query suffix that carries this mode, empty for the default.
    fn suffix(self) -> &'static str {
        match self {
            Self::Movements => "",
            Self::All => "?details=all",
        }
    }

    fn flipped(self) -> Self {
        match self {
            Self::Movements => Self::All,
            Self::All => Self::Movements,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Movements => "all details",
            Self::All => "movements only",
        }
    }
}

/// `?details=all`. A `String` rather than a deserialized enum, so an
/// unrecognized value falls back to the default and does not fail the request.
#[derive(Deserialize)]
struct DetailParams {
    details: Option<String>,
}

/// What a feed page needs to draw its entries and keep the mode across the htmx
/// poll.
#[derive(Serialize)]
struct DetailView {
    all: bool,
    /// The `/ui/*` URL htmx polls, with the mode in it so a swap does not reset
    /// it.
    live_url: String,
    /// The same page with the mode flipped.
    toggle_url: String,
    toggle_label: &'static str,
}

impl DetailView {
    /// Build the mode's view for one page, where `page` is the full-page path
    /// and `live` its `/ui/*` counterpart.
    fn new(detail: Detail, page: &str, live: &str) -> Self {
        Self {
            all: detail == Detail::All,
            live_url: format!("{live}{}", detail.suffix()),
            toggle_url: format!("{page}{}", detail.flipped().suffix()),
            toggle_label: detail.label(),
        }
    }
}

#[derive(Serialize)]
struct BalanceView {
    code: String,
    money: MoneyView,
}

#[derive(Serialize)]
struct AccountView {
    /// Raw numeric base id. The display uses `display_id`; routes use `link`.
    id: i64,
    sub: i64,
    /// The account's IBAN-style code, grouped for display (five blocks of
    /// four).
    display_id: String,
    /// Full-page detail link, keyed by the machine-format code
    /// (`/accounts/<code>`).
    link: String,
    name: String,
    version: u64,
    policy_kind: &'static str,
    frozen: bool,
    closed: bool,
    balances: Vec<BalanceView>,
}

#[derive(Serialize)]
struct PostingView {
    short_id: String,
    status: String,
    money: MoneyView,
}

/// An account as it appears in a row. It holds a name to read, the full code to
/// hover, and a link, so a counterparty is navigable and not dead text.
#[derive(Serialize)]
struct AcctRefView {
    name: String,
    title: String,
    link: String,
}

#[derive(Serialize)]
struct EntryLineView {
    /// Also the CSS class on the note, so a kind is styled and the template
    /// takes no branch on it.
    kind: &'static str,
    note: &'static str,
    posting_short: String,
    account: AcctRefView,
    /// The account that funded a payer-funded credit, so both accounts on a
    /// line are navigable.
    payer: Option<AcctRefView>,
    money: MoneyView,
    /// Marks a line the viewed account owns. False on the ledger-wide feed.
    mine: bool,
}

/// One movement: value from the payer to the owner of a payer-funded posting.
/// Debits one account and credits the other by the same amount, so a movement
/// view balances by construction rather than by appeal to conservation.
#[derive(Serialize)]
struct MovementRowView {
    from: AcctRefView,
    to: AcctRefView,
    money: MoneyView,
    /// True when the viewed account is on either side of the movement.
    mine: bool,
    posting_short: String,
}

#[derive(Serialize)]
struct EntryAssetView {
    code: String,
    /// What the entry did, which is what the default mode shows. Empty for an
    /// envelope that records no payer at all, such as a reversal.
    movements: Vec<MovementRowView>,
    debits: Vec<EntryLineView>,
    credits: Vec<EntryLineView>,
    debit_total: MoneyView,
    credit_total: MoneyView,
    moved: MoneyView,
    /// Shown in either mode. A false is a conservation bug in the record, and
    /// not a property of what the screen shows.
    balanced: bool,
}

/// A caller-supplied string shown short, with the whole of it in `title`.
/// Metadata carries no length limit, so a long one would break the row.
#[derive(Serialize)]
struct TruncatedView {
    short: String,
    full: String,
}

#[derive(Serialize)]
struct MetadataPairView {
    key: String,
    /// The text, or a byte count when the value is not text.
    value: String,
    /// Hover text: the whole value, or its hex when it is not text.
    title: String,
}

#[derive(Serialize)]
struct EntryView {
    short_id: String,
    full_id: String,
    time: String,
    /// The caller's label for this entry, which heads it when present.
    reference: Option<TruncatedView>,
    metadata: Vec<MetadataPairView>,
    value_date: Option<String>,
    book: Option<i64>,
    assets: Vec<EntryAssetView>,
}

#[derive(Serialize)]
struct EventView {
    seq: u64,
    kind: &'static str,
    /// The account the event names, linked like any other account reference.
    account: Option<AcctRefView>,
    transfer_short: Option<String>,
    time: String,
}

#[derive(Serialize)]
struct IssuedView {
    code: String,
    money: MoneyView,
}

// ---------------------------------------------------------------------------
// Formatting helpers
// ---------------------------------------------------------------------------

/// Render an amount at the scale and symbol of its own asset, with thousands
/// separators in the integer part.
///
/// Works from the minor units and the decimals of the asset, and not from any
/// money type. The ledger hands out amounts, and the integer behind one is the
/// only number a presentation layer needs.
fn fmt_amount(amount: &Amount) -> MoneyView {
    let decimals = usize::from(amount.asset().decimals);
    let units = amount.minor_units();
    let negative = units < 0;

    // Left-pad so a value smaller than one unit still has an integer digit.
    let digits = format!("{:0>width$}", units.unsigned_abs(), width = decimals + 1);
    let split = digits.len() - decimals;
    let grouped = group_thousands(&digits[..split]);
    let body = if decimals == 0 {
        grouped
    } else {
        format!("{grouped}.{}", &digits[split..])
    };

    let sign = if negative { "-" } else { "" };
    MoneyView {
        text: format!("{sign}{}{body}", amount.asset().symbol),
        negative,
    }
}

/// The magnitude alone. The column of an entry cell already carries its
/// direction, so a minus sign there would read as a second one against it.
fn fmt_magnitude(amount: &Amount) -> MoneyView {
    MoneyView {
        text: fmt_amount(amount).text.trim_start_matches('-').to_string(),
        negative: false,
    }
}

/// Insert commas every three digits from the right.
fn group_thousands(digits: &str) -> String {
    let bytes = digits.as_bytes();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    let len = bytes.len();
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            out.push(',');
        }
        out.push(*b as char);
    }
    out
}

/// A short hex form of an id for compact display.
fn short_hex(hex: &str) -> String {
    if hex.len() <= 14 {
        return hex.to_string();
    }
    format!("{}…{}", &hex[..8], &hex[hex.len() - 6..])
}

/// Longest caller-supplied string shown in a row, in characters.
const TEXT_DISPLAY_CHARS: usize = 48;

/// Shorten a caller-supplied string for display, and keep the whole of it for
/// the `title` attribute. Counts characters, not bytes, so a multi-byte
/// character is never cut in half.
fn truncate(text: &str) -> TruncatedView {
    let short = if text.chars().count() > TEXT_DISPLAY_CHARS {
        let head: String = text.chars().take(TEXT_DISPLAY_CHARS).collect();
        format!("{head}\u{2026}")
    } else {
        text.to_string()
    };
    TruncatedView {
        short,
        full: text.to_string(),
    }
}

/// A metadata pair as a row. It shows the text when the value has any, and its
/// size when not. The hex sample sits behind the hover, so a value that is not
/// text stays inspectable.
fn metadata_pair_view(dto: &MetadataPairDto) -> MetadataPairView {
    let (value, title) = match &dto.value {
        MetadataValueDto::Text(text) => (truncate(text).short, text.clone()),
        MetadataValueDto::Bytes { len, hex } => (format!("{len} bytes"), hex.clone()),
    };
    MetadataPairView {
        key: dto.key.clone(),
        value,
        title,
    }
}

/// Format unix milliseconds as `YYYY-MM-DD HH:MM:SS UTC` without a date crate.
fn fmt_millis(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (h, m, s) = (tod / 3600, (tod % 3600) / 60, tod % 60);
    let (y, mo, d) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{m:02}:{s:02} UTC")
}

/// Days since the Unix epoch to a civil (year, month, day). Hinnant's
/// algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

// ---------------------------------------------------------------------------
// View builders: DTO to view model.
// ---------------------------------------------------------------------------

/// Display an account id as its IBAN-style code in grouped (spaced) format.
fn acct_display(id: AccountId) -> String {
    id.to_grouped()
}

/// The detail route path for an account, keyed by the machine-format code:
/// `/accounts/<code>`.
fn acct_link(id: AccountId) -> String {
    format!("/accounts/{id}")
}

/// First and last block of the grouped code, as `C2AU…S255`. Twenty opaque
/// characters in a feed row read as noise.
fn acct_short(id: AccountId) -> String {
    let grouped = id.to_grouped();
    let mut blocks = grouped.split(' ');
    match (blocks.next(), grouped.rsplit(' ').next()) {
        (Some(first), Some(last)) if first != last => format!("{first}…{last}"),
        _ => grouped,
    }
}

/// An account as a row reference: its label when it has one, else the short
/// code, with the full code kept for the `title` attribute.
fn acct_ref(id: AccountId, label: Option<&str>) -> AcctRefView {
    AcctRefView {
        name: label.map(String::from).unwrap_or_else(|| acct_short(id)),
        title: acct_display(id),
        link: acct_link(id),
    }
}

fn account_view(dto: &AccountDto) -> AccountView {
    let display_id = acct_display(dto.id);
    let link = acct_link(dto.id);
    AccountView {
        id: dto.id.id,
        sub: dto.sub,
        link,
        name: dto
            .label
            .map(String::from)
            .unwrap_or_else(|| display_id.clone()),
        display_id,
        version: dto.version,
        // Both flags at once are refused at creation, so no stored account
        // reaches the first arm. It names what a reader would otherwise see as
        // an ordinary floored account.
        policy_kind: match (
            dto.debit_must_not_exceed_credit,
            dto.credit_must_not_exceed_debit,
        ) {
            (true, true) => "ConflictingBounds",
            (true, false) => "DebitMustNotExceedCredit",
            (false, true) => "CreditMustNotExceedDebit",
            (false, false) => "Unbounded",
        },
        frozen: dto.frozen,
        closed: dto.closed,
        balances: dto
            .balances
            .iter()
            .map(|b| BalanceView {
                code: b.asset().code.clone(),
                money: fmt_amount(b),
            })
            .collect(),
    }
}

/// The word after the amount, which says why the line is on its side. A
/// payer-funded credit says "from" and names the payer beside it.
fn line_note(kind: EntryLineKind, side: EntrySide) -> &'static str {
    match kind {
        EntryLineKind::Receive => "from",
        EntryLineKind::Change => "change",
        EntryLineKind::Offset => "offset",
        EntryLineKind::Netted => "netted",
        EntryLineKind::Spend if side == EntrySide::Credit => "offset retired",
        EntryLineKind::Spend => "spent",
    }
}

fn kind_class(kind: EntryLineKind) -> &'static str {
    match kind {
        EntryLineKind::Spend => "spend",
        EntryLineKind::Receive => "receive",
        EntryLineKind::Change => "change",
        EntryLineKind::Offset => "offset",
        EntryLineKind::Netted => "netted",
    }
}

fn line_view(dto: &EntryLineDto, viewpoint: Option<AccountId>) -> EntryLineView {
    EntryLineView {
        kind: kind_class(dto.kind),
        note: line_note(dto.kind, dto.side),
        posting_short: short_hex(&dto.posting),
        account: acct_ref(dto.owner, dto.label),
        payer: dto.payer.map(|p| acct_ref(p, dto.payer_label)),
        money: fmt_magnitude(&dto.amount),
        mine: viewpoint == Some(dto.owner),
    }
}

/// The movements of one asset group, each from the payer of a payer-funded
/// posting to its owner.
///
/// Filtered by kind and not by column. A `Receive` is a credit in practice, but
/// the sign is what places a line, and this must not depend on that. A
/// `Receive` with no payer cannot be a movement and is dropped, which the
/// contract of the resolver makes unreachable.
fn movement_rows(dto: &EntryAssetDto, viewpoint: Option<AccountId>) -> Vec<MovementRowView> {
    dto.debits
        .iter()
        .chain(dto.credits.iter())
        .filter(|l| l.kind == EntryLineKind::Receive)
        .filter_map(|l| {
            let payer = l.payer?;
            Some(MovementRowView {
                from: acct_ref(payer, l.payer_label),
                to: acct_ref(l.owner, l.label),
                money: fmt_magnitude(&l.amount),
                mine: viewpoint == Some(l.owner) || viewpoint == Some(payer),
                posting_short: short_hex(&l.posting),
            })
        })
        .collect()
}

fn entry_view(dto: &EntryDto, viewpoint: Option<AccountId>) -> EntryView {
    EntryView {
        short_id: short_hex(&dto.id),
        full_id: dto.id.clone(),
        time: fmt_millis(dto.created_at),
        reference: dto.reference.as_deref().map(truncate),
        metadata: dto.metadata.iter().map(metadata_pair_view).collect(),
        value_date: dto.value_date.clone(),
        book: dto.book,
        assets: dto
            .assets
            .iter()
            .map(|a| EntryAssetView {
                code: a.code.clone(),
                movements: movement_rows(a, viewpoint),
                debits: a.debits.iter().map(|l| line_view(l, viewpoint)).collect(),
                credits: a.credits.iter().map(|l| line_view(l, viewpoint)).collect(),
                debit_total: fmt_magnitude(&a.debit_total),
                credit_total: fmt_magnitude(&a.credit_total),
                moved: fmt_magnitude(&a.moved),
                balanced: a.balanced,
            })
            .collect(),
    }
}

fn posting_view(dto: &PostingDto) -> PostingView {
    PostingView {
        short_id: short_hex(&dto.id),
        status: dto.status.clone(),
        money: fmt_amount(&dto.amount),
    }
}

fn event_view(dto: &EventDto) -> EventView {
    EventView {
        seq: dto.seq,
        kind: dto.kind,
        account: dto.account.map(|a| acct_ref(a, account_label(a))),
        transfer_short: dto.transfer.as_deref().map(short_hex),
        time: fmt_millis(dto.timestamp),
    }
}

fn issued_view(dto: &OverviewDto) -> Vec<IssuedView> {
    dto.issued
        .iter()
        .map(|i| IssuedView {
            code: i.asset().code.clone(),
            money: fmt_amount(i),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Context builders
// ---------------------------------------------------------------------------

async fn overview_ctx(state: &AppState) -> Result<Context, ApiError> {
    let dto = data::overview(state).await?;
    let mut ctx = Context::new();
    ctx.insert("nav", "overview");
    ctx.insert("accounts_count", &dto.accounts);
    ctx.insert("transfers_count", &dto.transfers);
    ctx.insert("assets_count", &dto.assets);
    ctx.insert("issued", &issued_view(&dto));
    Ok(ctx)
}

async fn accounts_ctx(state: &AppState) -> Result<Context, ApiError> {
    let dtos = data::accounts(state).await?;
    let views: Vec<AccountView> = dtos.iter().map(account_view).collect();
    let mut ctx = Context::new();
    ctx.insert("nav", "accounts");
    ctx.insert("accounts", &views);
    Ok(ctx)
}

async fn account_ctx(state: &AppState, id: AccountId, detail: Detail) -> Result<Context, ApiError> {
    let dto = data::account_detail(state, id).await?;
    let page = acct_link(id);
    let mut ctx = Context::new();
    ctx.insert("nav", "accounts");
    ctx.insert(
        "detail",
        &DetailView::new(detail, &page, &format!("/ui{page}")),
    );
    ctx.insert("account", &account_view(&dto.account));
    ctx.insert(
        "subaccounts",
        &dto.subaccounts.iter().map(account_view).collect::<Vec<_>>(),
    );
    ctx.insert(
        "postings",
        &dto.postings.iter().map(posting_view).collect::<Vec<_>>(),
    );
    ctx.insert(
        "entries",
        &dto.entries
            .iter()
            .map(|e| entry_view(e, Some(id)))
            .collect::<Vec<_>>(),
    );
    Ok(ctx)
}

async fn transfers_ctx(state: &AppState, detail: Detail) -> Result<Context, ApiError> {
    let dtos = data::transfers(state, None).await?;
    let views: Vec<EntryView> = dtos.iter().map(|e| entry_view(e, None)).collect();
    let mut ctx = Context::new();
    ctx.insert("nav", "transfers");
    ctx.insert(
        "detail",
        &DetailView::new(detail, "/transfers", "/ui/transfers"),
    );
    ctx.insert("entries", &views);
    Ok(ctx)
}

async fn events_ctx(state: &AppState) -> Result<Context, ApiError> {
    let dtos = data::events(state, 0, 200).await?;
    // Newest first for display.
    let views: Vec<EventView> = dtos.iter().rev().map(event_view).collect();
    let mut ctx = Context::new();
    ctx.insert("nav", "events");
    ctx.insert("events", &views);
    Ok(ctx)
}

// ---------------------------------------------------------------------------
// Rendering + handlers
// ---------------------------------------------------------------------------

fn render(state: &AppState, template: &str, ctx: &Context) -> Result<Html<String>, ApiError> {
    state
        .tera
        .render(template, ctx)
        .map(Html)
        .map_err(ApiError::from_display)
}

async fn overview_page(State(state): State<AppState>) -> Result<Html<String>, ApiError> {
    render(&state, "pages/overview.html", &overview_ctx(&state).await?)
}
async fn overview_partial(State(state): State<AppState>) -> Result<Html<String>, ApiError> {
    render(
        &state,
        "partials/overview.html",
        &overview_ctx(&state).await?,
    )
}

async fn accounts_page(State(state): State<AppState>) -> Result<Html<String>, ApiError> {
    render(&state, "pages/accounts.html", &accounts_ctx(&state).await?)
}
async fn accounts_partial(State(state): State<AppState>) -> Result<Html<String>, ApiError> {
    render(
        &state,
        "partials/accounts.html",
        &accounts_ctx(&state).await?,
    )
}

async fn account_page(
    State(state): State<AppState>,
    Path(uuid): Path<String>,
    Query(params): Query<DetailParams>,
) -> Result<Html<String>, ApiError> {
    let account = uuid.parse().map_err(ApiError::bad_request)?;
    let detail = Detail::from_query(&params);
    render(
        &state,
        "pages/account.html",
        &account_ctx(&state, account, detail).await?,
    )
}
async fn account_partial(
    State(state): State<AppState>,
    Path(uuid): Path<String>,
    Query(params): Query<DetailParams>,
) -> Result<Html<String>, ApiError> {
    let account = uuid.parse().map_err(ApiError::bad_request)?;
    let detail = Detail::from_query(&params);
    render(
        &state,
        "partials/account.html",
        &account_ctx(&state, account, detail).await?,
    )
}

async fn transfers_page(
    State(state): State<AppState>,
    Query(params): Query<DetailParams>,
) -> Result<Html<String>, ApiError> {
    let detail = Detail::from_query(&params);
    render(
        &state,
        "pages/transfers.html",
        &transfers_ctx(&state, detail).await?,
    )
}
async fn transfers_partial(
    State(state): State<AppState>,
    Query(params): Query<DetailParams>,
) -> Result<Html<String>, ApiError> {
    let detail = Detail::from_query(&params);
    render(
        &state,
        "partials/transfers.html",
        &transfers_ctx(&state, detail).await?,
    )
}

async fn events_page(State(state): State<AppState>) -> Result<Html<String>, ApiError> {
    render(&state, "pages/events.html", &events_ctx(&state).await?)
}
async fn events_partial(State(state): State<AppState>) -> Result<Html<String>, ApiError> {
    render(&state, "partials/events.html", &events_ctx(&state).await?)
}

async fn css() -> Response {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("../static/dashboard.css"),
    )
        .into_response()
}

async fn htmx_js() -> Response {
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        include_str!("../static/htmx.min.js"),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(reference: Option<&str>) -> EntryView {
        EntryView {
            short_id: "5f128a19\u{2026}d0cad6".to_string(),
            full_id: "5f128a197488cc1e".to_string(),
            time: "2026-12-02 23:23:38 UTC".to_string(),
            reference: reference.map(truncate),
            metadata: Vec::new(),
            value_date: None,
            book: None,
            assets: Vec::new(),
        }
    }

    fn render_feed(entries: Vec<EntryView>) -> String {
        render_feed_at(entries, Detail::All)
    }

    fn render_feed_at(entries: Vec<EntryView>, detail: Detail) -> String {
        let tera = build_tera().expect("templates compile");
        let mut ctx = Context::new();
        ctx.insert(
            "detail",
            &DetailView::new(detail, "/transfers", "/ui/transfers"),
        );
        ctx.insert("entries", &entries);
        tera.render("partials/transfers.html", &ctx)
            .expect("the feed renders")
    }

    fn acct(id: i64, label: Option<&'static str>) -> AcctRefView {
        acct_ref(AccountId::new(id), label)
    }

    fn money(text: &str) -> MoneyView {
        MoneyView {
            text: text.to_string(),
            negative: false,
        }
    }

    fn movement(from: &'static str, to: &'static str, amount: &str) -> MovementRowView {
        MovementRowView {
            from: acct(1, Some(from)),
            to: acct(2, Some(to)),
            money: money(amount),
            mine: false,
            posting_short: "9f0a\u{2026}0001".to_string(),
        }
    }

    fn posting_line(kind: &'static str, note: &'static str, amount: &str) -> EntryLineView {
        EntryLineView {
            kind,
            note,
            posting_short: "9f0a\u{2026}0001".to_string(),
            account: acct(3, Some("L59E")),
            payer: None,
            money: money(amount),
            mine: false,
        }
    }

    /// An asset group with both readings of the same entry, the way
    /// `entry_view` builds one. `mechanism` is given as a spec, so each column
    /// gets its own lines and the view type needs no `Clone`.
    fn asset(
        movements: Vec<MovementRowView>,
        mechanism: &[(&'static str, &'static str, &'static str)],
    ) -> EntryAssetView {
        let lines = || -> Vec<EntryLineView> {
            mechanism
                .iter()
                .map(|(kind, note, amount)| posting_line(kind, note, amount))
                .collect()
        };
        EntryAssetView {
            code: "PYG".to_string(),
            movements,
            debits: lines(),
            credits: lines(),
            debit_total: money("\u{20b2}28,075,117"),
            credit_total: money("\u{20b2}28,075,117"),
            moved: money("\u{20b2}429,153"),
            balanced: true,
        }
    }

    fn entry_with(assets: Vec<EntryAssetView>) -> EntryView {
        let mut view = entry(Some("sale_document:7"));
        view.assets = assets;
        view
    }

    #[test]
    fn a_reference_heads_the_entry_and_the_hash_sits_under_it() {
        let html = render_feed(vec![entry(Some("sale_document:7"))]);

        let head = html
            .split("entry-sub")
            .next()
            .expect("the head precedes the sub-row");
        assert!(head.contains("sale_document:7"));
        assert!(!head.contains("5f128a19"));
        assert!(html.contains("entry-sub"));
    }

    #[test]
    fn without_a_reference_the_hash_heads_the_entry() {
        let html = render_feed(vec![entry(None)]);

        let head = html
            .split("entry-sub")
            .next()
            .expect("the head precedes the sub-row");
        assert!(head.contains("5f128a19"));
        assert!(!html.contains("class=\"reference\""));
    }

    #[test]
    fn a_reference_carrying_markup_is_escaped() {
        // Metadata is caller-controlled, so the feed's safety rests on Tera
        // autoescaping a template named `.html`. This is that guarantee.
        let html = render_feed(vec![entry(Some("<script>alert(1)</script>"))]);

        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;script&gt;"));
    }

    #[test]
    fn a_long_reference_is_shortened_for_the_row_and_kept_for_the_hover() {
        let long = "sale_document:".to_string() + &"9".repeat(80);
        let view = truncate(&long);

        assert_eq!(view.short.chars().count(), TEXT_DISPLAY_CHARS + 1);
        assert!(view.short.ends_with('\u{2026}'));
        assert_eq!(view.full, long);
    }

    #[test]
    fn a_multibyte_reference_is_cut_between_characters() {
        let text = "\u{e1}".repeat(TEXT_DISPLAY_CHARS + 10);
        let view = truncate(&text);

        assert_eq!(view.short.chars().count(), TEXT_DISPLAY_CHARS + 1);
    }

    #[test]
    fn the_default_view_shows_movements_and_no_mechanism() {
        let html = render_feed_at(
            vec![entry_with(vec![asset(
                vec![
                    movement("Treasury", "C2AU", "\u{20b2}225,455"),
                    movement("VNWM", "C2AU", "\u{20b2}22,545"),
                    movement("L59E", "IOER", "\u{20b2}181,153"),
                ],
                &[
                    ("offset", "offset", "\u{20b2}225,455"),
                    ("change", "change", "\u{20b2}27,645,964"),
                ],
            )])],
            Detail::Movements,
        );

        assert!(!html.contains("note offset"));
        assert!(!html.contains("note change"));
        assert!(html.contains("Treasury"));
        assert!(html.contains("IOER"));
        // Both columns close on what moved, not on the conservation total.
        assert_eq!(html.matches("\u{20b2}429,153").count(), 3);
        assert!(!html.contains("\u{20b2}28,075,117"));
    }

    #[test]
    fn all_details_shows_the_mechanism_and_the_conservation_totals() {
        let html = render_feed_at(
            vec![entry_with(vec![asset(
                vec![movement("Treasury", "C2AU", "\u{20b2}225,455")],
                &[
                    ("offset", "offset", "\u{20b2}225,455"),
                    ("change", "change", "\u{20b2}27,645,964"),
                ],
            )])],
            Detail::All,
        );

        assert!(html.contains("note offset"));
        assert!(html.contains("note change"));
        assert_eq!(html.matches("\u{20b2}28,075,117").count(), 2);
    }

    #[test]
    fn an_entry_with_no_movement_falls_back_to_its_postings() {
        // The reversal shape: every created posting is payer-less, so there is
        // no movement to show and the default view must not render blank.
        let html = render_feed_at(
            vec![entry_with(vec![asset(
                Vec::new(),
                &[("change", "change", "\u{20b2}100")],
            )])],
            Detail::Movements,
        );

        assert!(html.contains("no movement recorded"));
        assert!(html.contains("note change"));
    }

    #[test]
    fn a_deposit_reads_as_two_movement_rows_rather_than_an_empty_column() {
        let html = render_feed_at(
            vec![entry_with(vec![asset(
                vec![movement("External", "Alice", "$1,000.00")],
                &[("offset", "offset", "$1,000.00")],
            )])],
            Detail::Movements,
        );

        assert!(html.contains("External"));
        assert!(html.contains("Alice"));
        assert!(!html.contains("nothing consumed"));
    }

    #[test]
    fn the_mode_is_in_the_polled_url_so_a_swap_does_not_reset_it() {
        let movements = DetailView::new(Detail::Movements, "/transfers", "/ui/transfers");
        assert_eq!(movements.live_url, "/ui/transfers");
        assert_eq!(movements.toggle_url, "/transfers?details=all");
        assert_eq!(movements.toggle_label, "all details");
        assert!(!movements.all);

        let all = DetailView::new(Detail::All, "/transfers", "/ui/transfers");
        assert_eq!(all.live_url, "/ui/transfers?details=all");
        assert_eq!(all.toggle_url, "/transfers");
        assert_eq!(all.toggle_label, "movements only");
        assert!(all.all);
    }

    #[test]
    fn an_unrecognized_mode_falls_back_to_the_default() {
        let nonsense = DetailParams {
            details: Some("nonsense".to_string()),
        };
        assert_eq!(Detail::from_query(&nonsense), Detail::Movements);

        let absent = DetailParams { details: None };
        assert_eq!(Detail::from_query(&absent), Detail::Movements);

        let all = DetailParams {
            details: Some("all".to_string()),
        };
        assert_eq!(Detail::from_query(&all), Detail::All);
    }
}
