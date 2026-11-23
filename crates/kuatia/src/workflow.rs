//! Multi-transfer composition over the ledger.
//!
//! [`run_transfers`] commits a sequence of transfers in order and, on the first
//! failure, reverses the already-committed ones in LIFO order via
//! [`Ledger::reverse`], so several transfers behave as one all-or-nothing
//! workflow (an FX trade, a multi-leg settlement). Each single commit is already
//! atomic in the store (ADR-0023); this adds only the cross-transfer unwind,
//! which is why it needs no state of its own.

use kuatia_core::{Receipt, Transfer};

use crate::error::LedgerError;
use crate::ledger::Ledger;

/// Commit each transfer in order, returning the receipts. On the first failure,
/// reverse the already-committed receipts in LIFO order and return the original
/// error. If a reversal itself fails, return [`LedgerError::CompensationFailed`]
/// carrying both the original and the compensation error.
pub async fn run_transfers(
    ledger: &Ledger,
    transfers: &[Transfer],
) -> Result<Vec<Receipt>, LedgerError> {
    let mut receipts: Vec<Receipt> = Vec::new();
    for transfer in transfers {
        match ledger.commit(transfer.clone()).await {
            Ok(receipt) => receipts.push(receipt),
            Err(err) => {
                for receipt in receipts.iter().rev() {
                    if let Err(compensation) = ledger.reverse(&receipt.transfer_id).await {
                        return Err(LedgerError::CompensationFailed {
                            original: Box::new(err),
                            compensation: Box::new(compensation),
                        });
                    }
                }
                return Err(err);
            }
        }
    }
    Ok(receipts)
}
