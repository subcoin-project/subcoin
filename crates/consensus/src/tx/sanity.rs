use alloc::collections::BTreeSet;

use crate::wiretx::Tx;
use crate::{Error, OutPoint, money};

use crate::limits::{self, SizeError};

/// Bitcoin Core `COutPoint::IsNull()` sentinel (`hash = 00*32, n = 0xffffffff`).
const NULL_OUTPOINT: OutPoint = OutPoint {
    txid: [0u8; 32],
    vout: u32::MAX,
};

/// Returns `true` iff `tx` matches Bitcoin Core `CTransaction::IsCoinBase()`.
pub fn is_coinbase(tx: &Tx<'_>) -> bool {
    matches!(tx.inputs.as_slice(), [input] if input.prev == NULL_OUTPOINT)
}

/// Stateless Bitcoin Core v31.0 `CheckTransaction` (`src/consensus/tx_check.cpp`).
pub fn check_transaction(tx: &Tx<'_>) -> Result<(), Error> {
    limits::check_size(tx.inputs.len(), tx.outputs.len(), tx.stripped).map_err(|error| {
        Error::Invalid(match error {
            SizeError::NoInputs => "bad-txns-vin-empty",
            SizeError::NoOutputs => "bad-txns-vout-empty",
            SizeError::Oversize => "bad-txns-oversize",
        })
    })?;

    let mut total_out = 0u64;
    for out in &tx.outputs {
        let value = match money::checked_output_value(out.value) {
            Some(v) => v,
            None if out.value < 0 => return Err(Error::Invalid("bad-txns-vout-negative")),
            None => return Err(Error::Invalid("bad-txns-vout-toolarge")),
        };
        total_out = match money::add_money(total_out, value) {
            Some(sum) => sum,
            None => return Err(Error::Invalid("bad-txns-txouttotal-toolarge")),
        };
    }

    let mut seen = BTreeSet::new();
    for input in &tx.inputs {
        if !seen.insert(input.prev) {
            return Err(Error::Invalid("bad-txns-inputs-duplicate"));
        }
    }

    match tx.inputs.as_slice() {
        [input] if input.prev == NULL_OUTPOINT => {
            if !limits::coinbase_script_len_ok(input.script.len()) {
                return Err(Error::Invalid("bad-cb-length"));
            }
        }
        inputs => {
            for input in inputs {
                if input.prev == NULL_OUTPOINT {
                    return Err(Error::Invalid("bad-txns-prevout-null"));
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use alloc::vec::Vec;

    use super::*;
    use crate::wiretx::{TxIn, TxOut};

    const MAX_MONEY: i64 = 2_100_000_000_000_000;

    fn outpoint(tag: u8, vout: u32) -> OutPoint {
        OutPoint {
            txid: [tag; 32],
            vout,
        }
    }

    fn tx_in<'a>(prev: OutPoint, script: &'a [u8]) -> TxIn<'a> {
        TxIn {
            prev,
            script,
            sequence: u32::MAX,
            witness: Vec::new(),
        }
    }

    fn tx_out<'a>(value: i64) -> TxOut<'a> {
        TxOut { value, script: &[] }
    }

    fn make_tx<'a>(inputs: Vec<TxIn<'a>>, outputs: Vec<TxOut<'a>>, stripped: usize) -> Tx<'a> {
        Tx {
            version: 1,
            inputs,
            outputs,
            lock_time: 0,
            txid: [0u8; 32],
            wtxid: [0u8; 32],
            stripped,
            total: stripped,
        }
    }

    #[test]
    fn valid_transactions_and_boundaries() {
        let regular = make_tx(vec![tx_in(outpoint(1, 0), &[])], vec![tx_out(1_000)], 60);
        assert!(!is_coinbase(&regular));
        assert_eq!(check_transaction(&regular), Ok(()));

        // Witness data does not count toward bad-txns-oversize.
        let mut segwit = make_tx(
            vec![tx_in(outpoint(2, 0), &[]), tx_in(outpoint(2, 1), &[])],
            vec![tx_out(0), tx_out(MAX_MONEY - 1), tx_out(1)],
            1_000_000,
        );
        segwit.inputs[0].witness = vec![&[0x01; 64]];
        segwit.total = 4_000_000;
        assert!(!is_coinbase(&segwit));
        assert_eq!(check_transaction(&segwit), Ok(()));

        // Partial-null prevouts are neither coinbase nor null outpoints.
        for prev in [outpoint(0, 0), outpoint(1, u32::MAX)] {
            let tx = make_tx(vec![tx_in(prev, &[])], vec![tx_out(0)], 60);
            assert!(!is_coinbase(&tx));
            assert_eq!(check_transaction(&tx), Ok(()));
        }

        let script2 = [0x51; 2];
        let script100 = [0x51; 100];
        for script in [&script2[..], &script100[..]] {
            let cb = make_tx(vec![tx_in(NULL_OUTPOINT, script)], vec![tx_out(0)], 60);
            assert!(is_coinbase(&cb));
            assert_eq!(check_transaction(&cb), Ok(()));
        }
    }

    #[test]
    fn rejects_all_core_conditions_and_boundaries() {
        let empty_in = make_tx(Vec::new(), vec![tx_out(0)], 10);
        assert!(!is_coinbase(&empty_in));
        assert_eq!(
            check_transaction(&empty_in),
            Err(Error::Invalid("bad-txns-vin-empty"))
        );

        let empty_out = make_tx(vec![tx_in(outpoint(1, 0), &[])], Vec::new(), 60);
        assert_eq!(
            check_transaction(&empty_out),
            Err(Error::Invalid("bad-txns-vout-empty"))
        );

        for stripped in [1_000_001, usize::MAX] {
            let tx = make_tx(vec![tx_in(outpoint(1, 0), &[])], vec![tx_out(0)], stripped);
            assert_eq!(
                check_transaction(&tx),
                Err(Error::Invalid("bad-txns-oversize"))
            );
        }

        for val in [-1, i64::MIN] {
            let tx = make_tx(vec![tx_in(outpoint(1, 0), &[])], vec![tx_out(val)], 60);
            assert_eq!(
                check_transaction(&tx),
                Err(Error::Invalid("bad-txns-vout-negative"))
            );
        }

        for val in [MAX_MONEY + 1, i64::MAX] {
            let tx = make_tx(vec![tx_in(outpoint(1, 0), &[])], vec![tx_out(val)], 60);
            assert_eq!(
                check_transaction(&tx),
                Err(Error::Invalid("bad-txns-vout-toolarge"))
            );
        }

        let total_overflow = make_tx(
            vec![tx_in(outpoint(1, 0), &[])],
            vec![tx_out(MAX_MONEY), tx_out(1)],
            60,
        );
        assert_eq!(
            check_transaction(&total_overflow),
            Err(Error::Invalid("bad-txns-txouttotal-toolarge"))
        );

        let dup = make_tx(
            vec![tx_in(outpoint(7, 3), &[]), tx_in(outpoint(7, 3), &[])],
            vec![tx_out(1)],
            100,
        );
        assert_eq!(
            check_transaction(&dup),
            Err(Error::Invalid("bad-txns-inputs-duplicate"))
        );

        let script101 = [0xAA; 101];
        for script in [&[][..], &[0xAA][..], &script101[..]] {
            let cb = make_tx(vec![tx_in(NULL_OUTPOINT, script)], vec![tx_out(0)], 60);
            assert!(is_coinbase(&cb));
            assert_eq!(check_transaction(&cb), Err(Error::Invalid("bad-cb-length")));
        }

        for inputs in [
            vec![tx_in(outpoint(1, 0), &[]), tx_in(NULL_OUTPOINT, &[])],
            vec![tx_in(NULL_OUTPOINT, &[]), tx_in(outpoint(1, 0), &[])],
        ] {
            let tx = make_tx(inputs, vec![tx_out(0)], 100);
            assert!(!is_coinbase(&tx));
            assert_eq!(
                check_transaction(&tx),
                Err(Error::Invalid("bad-txns-prevout-null"))
            );
        }
    }

    #[test]
    fn enforces_core_rejection_order() {
        let tx = make_tx(Vec::new(), Vec::new(), 1_000_001);
        assert_eq!(
            check_transaction(&tx),
            Err(Error::Invalid("bad-txns-vin-empty"))
        );

        let tx = make_tx(
            vec![tx_in(NULL_OUTPOINT, &[]), tx_in(NULL_OUTPOINT, &[])],
            Vec::new(),
            1_000_001,
        );
        assert_eq!(
            check_transaction(&tx),
            Err(Error::Invalid("bad-txns-vout-empty"))
        );

        let tx = make_tx(
            vec![tx_in(outpoint(1, 0), &[])],
            vec![tx_out(-1)],
            1_000_001,
        );
        assert_eq!(
            check_transaction(&tx),
            Err(Error::Invalid("bad-txns-oversize"))
        );

        let tx = make_tx(
            vec![tx_in(outpoint(1, 0), &[])],
            vec![tx_out(MAX_MONEY), tx_out(-1)],
            60,
        );
        assert_eq!(
            check_transaction(&tx),
            Err(Error::Invalid("bad-txns-vout-negative"))
        );

        let tx = make_tx(
            vec![tx_in(outpoint(1, 0), &[])],
            vec![tx_out(MAX_MONEY), tx_out(MAX_MONEY + 1)],
            60,
        );
        assert_eq!(
            check_transaction(&tx),
            Err(Error::Invalid("bad-txns-vout-toolarge"))
        );

        // Total overflow on index 1 short-circuits before index 2 negative and duplicate inputs.
        let tx = make_tx(
            vec![tx_in(outpoint(1, 0), &[]), tx_in(outpoint(1, 0), &[])],
            vec![tx_out(MAX_MONEY), tx_out(1), tx_out(-1)],
            100,
        );
        assert_eq!(
            check_transaction(&tx),
            Err(Error::Invalid("bad-txns-txouttotal-toolarge"))
        );

        // Duplicate null prevouts report duplicate before null prevout.
        let tx = make_tx(
            vec![tx_in(NULL_OUTPOINT, &[]), tx_in(NULL_OUTPOINT, &[])],
            vec![tx_out(0)],
            100,
        );
        assert_eq!(
            check_transaction(&tx),
            Err(Error::Invalid("bad-txns-inputs-duplicate"))
        );
    }
}
