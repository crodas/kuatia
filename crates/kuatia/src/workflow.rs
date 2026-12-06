//! Multi-transfer composition over the ledger.
//!
//! [`run_transfers`] commits a sequence of transfers in order. On the first
//! failure it reverses the committed ones in LIFO order, through
//! [`Ledger::reverse`]. So several transfers behave as one all-or-nothing
//! workflow, such as an FX trade or a multi-leg settlement.
//!
//! Each single commit is already atomic in the store (ADR-0023). This adds the
//! cross-transfer unwind alone, which is why it needs no state of its own.

use kuatia_core::{Receipt, Transfer};

use crate::error::LedgerError;
use crate::ledger::Ledger;

/// Commit each transfer in order and return the receipts. On the first failure,
/// reverse the committed receipts in LIFO order and return the original error.
/// If a reversal itself fails, return [`LedgerError::CompensationFailed`],
/// which carries both the original and the compensation error.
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
