//! [`Asset`]: what an [`AssetId`] means, and the precision its amounts are
//! written at.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::ids::AssetId;
use kuatia_money::Scale;

/// A registered unit of value. Conservation is enforced per asset, so this
/// names a conservation boundary (the signed-posting model) and not merely a label.
///
/// A row is immutable once created. An edit to the precision would reinterpret
/// every amount already recorded against it, because what is stored is minor
/// units and nothing else.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Asset {
    /// Identity, supplied by the caller rather than minted, so an asset can be
    /// named in code before the registry is reachable.
    pub id: AssetId,
    /// Short code a person uses for the asset, such as `USD` or `BTC`.
    pub code: String,
    /// Symbol for presentation, such as `$`. Never parsed.
    pub symbol: String,
    /// Decimal places between the amount a person writes and the minor units
    /// stored. It is 2 for a cent currency, 8 for satoshis, and 0 for a
    /// countable good.
    pub decimals: u8,
}

impl Asset {
    /// Define an asset. Nothing is persisted until the ledger registers it.
    pub fn new(
        id: AssetId,
        code: impl Into<String>,
        symbol: impl Into<String>,
        decimals: u8,
    ) -> Self {
        Self {
            id,
            code: code.into(),
            symbol: symbol.into(),
            decimals,
        }
    }

    /// The scale the amounts of this asset are written at, which a decimal
    /// string parses and formats against. Crate-internal: an amount parses and
    /// formats itself, and nothing public hands out a `Scale` (ADR-0021).
    pub(crate) fn scale(&self) -> Scale {
        Scale::new(self.decimals)
    }
}

/// An asset names itself, so anything that takes an `impl Into<AssetId>`
/// accepts the registry row or the shared handle as readily as the id. The
/// `&AssetId` impl is what lets a caller that already holds the id write it the
/// same way as before.
impl From<&AssetId> for AssetId {
    fn from(id: &AssetId) -> Self {
        *id
    }
}

impl From<Asset> for AssetId {
    fn from(asset: Asset) -> Self {
        asset.id
    }
}

impl From<&Asset> for AssetId {
    fn from(asset: &Asset) -> Self {
        asset.id
    }
}

impl From<Arc<Asset>> for AssetId {
    fn from(asset: Arc<Asset>) -> Self {
        asset.id
    }
}

impl From<&Arc<Asset>> for AssetId {
    fn from(asset: &Arc<Asset>) -> Self {
        asset.id
    }
}
