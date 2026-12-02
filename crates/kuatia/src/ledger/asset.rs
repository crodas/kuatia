//! The asset registry: registration, and the lookup an amount of an asset goes
//! through (ADR-0028).

use std::sync::Arc;

use kuatia_core::autoid::AutoId;
use kuatia_core::{Asset, AssetId, Envelope};

use kuatia_storage::error::StoreError;

use super::Ledger;
use crate::error::LedgerError;

/// Tries before a minted id is given up on. Each attempt is one read, and a
/// clash needs a fresh millisecond or counter step, so a handful is plenty.
const MINT_ATTEMPTS: usize = 8;

/// Ids for assets come from the same generator accounts and books use, folded
/// into the `u32` an [`AssetId`] carries. The fold keeps the counter and the
/// low timestamp bits, which is what makes two registrations in one process
/// differ.
///
/// Masked to 31 bits because the `asset` columns are a 4-byte signed integer:
/// an id above that range still round-trips, since the bind and the read cast
/// the same way, but it sits in the table as a negative number, which is a trap
/// for anything that later reads the column as a magnitude.
fn next_asset_id() -> u32 {
    static IDS: AutoId = AutoId::new();
    (IDS.next() as u32) & 0x7fff_ffff
}

impl Ledger {
    /// Register an asset, so amounts of it can be built and read.
    pub async fn create_asset(&self, asset: Asset) -> Result<(), LedgerError> {
        let id = asset.id;
        if self.store.create_asset(asset).await? == 0 {
            return Err(LedgerError::AssetAlreadyExists(id));
        }
        Ok(())
    }

    /// The asset with this code, registering it if the ledger has not seen it
    /// before: `ledger.asset("EUR", "\u{20ac}", 2)`.
    ///
    /// Idempotent, so setup code calls it unconditionally. A code already
    /// registered with other metadata is [`LedgerError::AssetRedefined`] rather
    /// than either definition quietly winning: the stored precision is what
    /// every amount recorded against the asset was written at, and a row is
    /// immutable.
    ///
    /// The id is minted here, the way an account's or a book's is, because the
    /// code is what a caller names and the id is what storage carries
    /// (ADR-0030). Pass an id instead through
    /// [`create_asset`](Self::create_asset) to choose it.
    pub async fn asset(
        &self,
        code: impl Into<String>,
        symbol: impl Into<String>,
        decimals: u8,
    ) -> Result<Arc<Asset>, LedgerError> {
        let code = code.into();
        if let Some(registered) = self.store.get_asset_by_code(&code).await? {
            if registered.decimals != decimals {
                return Err(LedgerError::AssetRedefined {
                    code,
                    registered: registered.decimals,
                    requested: decimals,
                });
            }
            return Ok(self.cache(registered).await);
        }

        // A fresh id, retried past the chance that a truncated snowflake lands
        // on one already taken. The code's own uniqueness is the index's job,
        // so a racing registration of the same code is caught by re-reading it.
        let symbol = symbol.into();
        for _ in 0..MINT_ATTEMPTS {
            let id = AssetId::new(next_asset_id());
            if self.store.get_asset(&id).await.is_ok() {
                continue;
            }
            let asset = Asset::new(id, code.clone(), symbol.clone(), decimals);
            if self.store.create_asset(asset.clone()).await? == 1 {
                return Ok(self.cache(asset).await);
            }
            // Someone else took the code or the id between the read and the
            // insert. Re-read by code: a matching row is the answer, and a
            // mismatched one is the same refusal as above.
            if let Some(registered) = self.store.get_asset_by_code(&code).await? {
                if registered.decimals != decimals {
                    return Err(LedgerError::AssetRedefined {
                        code,
                        registered: registered.decimals,
                        requested: decimals,
                    });
                }
                return Ok(self.cache(registered).await);
            }
        }
        Err(LedgerError::Overflow)
    }

    /// Hold the row in the process cache and hand back the shared handle.
    async fn cache(&self, asset: Asset) -> Arc<Asset> {
        let handle = Arc::new(asset);
        self.assets
            .write()
            .await
            .insert(handle.id, Arc::clone(&handle));
        handle
    }

    /// Fetch a registered asset, cached for the life of the process.
    ///
    /// A registry row never changes, so a hit is always current. A miss is
    /// never cached: an asset registered after a failed lookup would otherwise
    /// stay missing.
    pub async fn asset_by_id(&self, id: impl Into<AssetId>) -> Result<Arc<Asset>, LedgerError> {
        let id = &id.into();
        if let Some(asset) = self.assets.read().await.get(id) {
            return Ok(Arc::clone(asset));
        }
        let asset = match self.store.get_asset(id).await {
            Ok(asset) => Arc::new(asset),
            // Only an absent row means unregistered. Anything else is the store
            // failing, and reporting that as a domain error would tell a caller
            // to register an asset when the database is what is wrong.
            Err(StoreError::NotFound(_)) => return Err(LedgerError::AssetNotFound(*id)),
            Err(e) => return Err(e.into()),
        };
        self.assets.write().await.insert(*id, Arc::clone(&asset));
        Ok(asset)
    }

    /// List every registered asset.
    pub async fn list_assets(&self) -> Result<Vec<Asset>, LedgerError> {
        Ok(self.store.list_assets().await?)
    }

    /// Refuse a transfer denominated in an unregistered asset. Conservation
    /// puts every asset a transfer touches on the created side, so that side is
    /// the whole set. An unregistered asset has no precision, so nothing could
    /// report what the ledger held afterwards.
    pub(crate) async fn require_registered_assets(
        &self,
        envelope: &Envelope,
    ) -> Result<(), LedgerError> {
        let mut seen: Vec<AssetId> = envelope.creates().iter().map(|p| p.asset()).collect();
        seen.sort();
        seen.dedup();
        for asset in &seen {
            self.asset_by_id(asset).await?;
        }
        Ok(())
    }
}
