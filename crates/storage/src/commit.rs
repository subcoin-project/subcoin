use rusqlite::{Connection, params};

use crate::segments::{SegmentKind, SegmentStore};
use crate::{Meta, Result, apply, codec, require, sc};

const MAX_OUTCOMES: u64 = 4096;

pub(crate) fn execute(
    db: &Connection,
    segs: &SegmentStore,
    m: Meta,
    write: &sc::Write,
    skip_coins: bool,
) -> Result<(sc::ResultKind, Vec<(SegmentKind, u64)>)> {
    require(m.boot != 0)?;
    require(m.generation != 0)?;
    require(m.retired <= m.seq)?;

    let ticket = write.ticket();
    if ticket.boot != m.boot || ticket.dispatch == 0 {
        return Err(sc::Fault::Fenced.into());
    }

    let mut dead_segments = Vec::new();
    let req = ticket.request;
    let res = match write {
        sc::Write::ReserveExtension(p) => {
            require(m.network == Some(*p.payload()))?;
            require(matches!(
                req.kind,
                sc::Kind::Apply | sc::Kind::Catalog | sc::Kind::Stage | sc::Kind::Prune
            ))?;
            reserve(db, m, req)?
        }
        sc::Write::Prune(p) => {
            require(m.network.is_some())?;
            check_kind(req.kind, sc::Kind::Prune)?;
            check_current(req, m)?;
            terminal(db, m, req, sc::Kind::Prune, || {
                dead_segments = crate::prune::apply(db, m, req, *p.payload())?;
                Ok((m.generation, m.tip))
            })?
        }
        sc::Write::AdvanceBranch(p) => {
            require(m.network == Some(p.payload().network) && m.coins_synced)?;
            check_kind(req.kind, sc::Kind::Stage)?;
            check_current(req, m)?;
            terminal(db, m, req, sc::Kind::Stage, || {
                crate::native_stage::stage(db, segs, m, req, p.payload())?;
                Ok((m.generation, m.tip))
            })?
        }
        sc::Write::Extend(p) => {
            if p.payload().branch.is_some() {
                require(
                    m.network == Some(p.payload().network)
                        && m.coins_synced
                        && matches!(req.kind, sc::Kind::Apply | sc::Kind::Catalog),
                )?;
                check_current(req, m)?;
                let out = terminal(db, m, req, req.kind, || {
                    let (generation, tip) = crate::native_publish::apply_admission(
                        db,
                        segs,
                        m,
                        p.payload(),
                        req.kind,
                        Some(req),
                    )?;
                    let expected = if req.kind == sc::Kind::Apply {
                        p.payload().tip
                    } else {
                        m.tip
                    };
                    require(tip == expected && Some(generation) == m.generation.checked_add(1))?;
                    Ok((generation, tip))
                })?;
                return Ok((out, dead_segments));
            }
            check_kind(req.kind, sc::Kind::Apply)?;
            check_current(req, m)?;
            terminal(db, m, req, sc::Kind::Apply, || {
                if skip_coins {
                    crate::append::publish_metadata(db, segs, m, p.payload())
                } else {
                    crate::append::publish(db, segs, m, p.payload())
                }
            })?
        }
        sc::Write::ExtendBatch(p) => {
            check_kind(req.kind, sc::Kind::Apply)?;
            check_current(req, m)?;
            terminal_batch(db, m, req, || {
                crate::append::publish_batch(db, segs, m, p.payload(), !skip_coins)
            })?
        }
        _ if m.network.is_some() && !matches!(write, sc::Write::Cancel(_)) => {
            return Err(sc::Fault::Unsupported.into());
        }
        sc::Write::Reserve(_) => reserve(db, m, req)?,
        sc::Write::Apply(permit) => {
            check_kind(req.kind, sc::Kind::Apply)?;
            check_current(req, m)?;
            let expected_gen = m.generation.checked_add(1).ok_or(sc::Fault::Overflow)?;
            let expected_tip = permit.payload().block.tip;
            terminal(db, m, req, sc::Kind::Apply, || {
                let (new_generation, new_tip) = apply::publish(db, m, write)?;
                require(
                    new_generation == expected_gen && new_tip == expected_tip && new_tip != m.tip,
                )?;
                Ok((new_generation, new_tip))
            })?
        }
        sc::Write::Catalog(_) => {
            check_kind(req.kind, sc::Kind::Catalog)?;
            check_current(req, m)?;
            let expected_gen = m.generation.checked_add(1).ok_or(sc::Fault::Overflow)?;
            terminal(db, m, req, sc::Kind::Catalog, || {
                let (new_generation, new_tip) = apply::publish(db, m, write)?;
                require(new_generation == expected_gen && new_tip == m.tip)?;
                Ok((new_generation, new_tip))
            })?
        }
        sc::Write::Stage(_) => {
            check_kind(req.kind, sc::Kind::Stage)?;
            check_current(req, m)?;
            terminal(db, m, req, sc::Kind::Stage, || {
                let (new_generation, new_tip) = apply::publish(db, m, write)?;
                require(new_generation == m.generation && new_tip == m.tip)?;
                Ok((new_generation, new_tip))
            })?
        }
        sc::Write::Cancel(permit) => {
            check_reservable_kind(req.kind)?;
            let cancel = permit.payload();
            if cancel.generation != m.generation
                || cancel.tip != m.tip
                || req.generation == 0
                || req.generation > m.generation
                || (req.generation == m.generation && req.base != m.tip)
            {
                return Err(sc::Fault::Stale.into());
            }
            terminal(db, m, req, sc::Kind::Cancel, || {
                if m.network.is_some() {
                    crate::native_stage::discard(db, m)?;
                } else {
                    db.execute("DELETE FROM staging", [])?;
                }
                Ok((m.generation, m.tip))
            })?
        }
    };
    Ok((res, dead_segments))
}

fn reserve(db: &Connection, m: Meta, req: sc::Request) -> Result<sc::ResultKind> {
    check_reservable_kind(req.kind)?;
    check_current(req, m)?;
    if crate::recover::read_pending(db)?.is_some() {
        return Err(sc::Fault::Busy.into());
    }
    require(m.seq - m.retired <= MAX_OUTCOMES)?;

    let next_seq = m.seq.checked_add(1).ok_or(sc::Fault::Overflow)?;
    if req.sequence != next_seq {
        return Err(sc::Fault::Conflict.into());
    }

    let raw_req = encode_request(&req)?;
    let raw_seq = next_seq.to_be_bytes();

    let inserted = db
        .prepare_cached("INSERT INTO pending (id, request) VALUES (1, ?1)")?
        .execute(params![raw_req.as_slice()])?;
    require(inserted == 1)?;

    let updated = db
        .prepare_cached("UPDATE meta SET seq = ?1 WHERE id = 1")?
        .execute(params![raw_seq.as_slice()])?;
    require(updated == 1)?;

    Ok(sc::ResultKind::Reserved)
}

fn terminal<F>(
    db: &Connection,
    m: Meta,
    req: sc::Request,
    outcome_kind: sc::Kind,
    apply_payload: F,
) -> Result<sc::ResultKind>
where
    F: FnOnce() -> Result<(u64, sc::Tip)>,
{
    let Some(pending) = crate::recover::read_pending(db)? else {
        return Err(sc::Fault::Conflict.into());
    };
    if pending != req {
        return Err(sc::Fault::Conflict.into());
    }
    require(pending.sequence == m.seq)?;
    require(m.seq > m.retired)?;
    let unretired = m.seq - m.retired;
    require(unretired <= MAX_OUTCOMES + 1)?;

    let raw_seq = req.sequence.to_be_bytes();
    let (new_generation, new_tip) = apply_payload()?;

    let outcome = sc::Outcome {
        request: req,
        kind: outcome_kind,
        generation: new_generation,
        tip: new_tip,
    };
    let raw_outcome = encode_outcome(&outcome)?;
    let raw_generation = new_generation.to_be_bytes();
    let raw_tip = encode_tip(&new_tip)?;

    let new_retired = m.seq.saturating_sub(MAX_OUTCOMES);
    let raw_retired = new_retired.to_be_bytes();

    let inserted = db
        .prepare_cached("INSERT INTO outcomes (seq, result) VALUES (?1, ?2)")?
        .execute(params![raw_seq.as_slice(), raw_outcome.as_slice()])?;
    require(inserted == 1)?;

    let cleared = db
        .prepare_cached("DELETE FROM pending WHERE id = 1")?
        .execute([])?;
    require(cleared == 1)?;

    if new_retired != m.retired {
        require(new_retired == m.retired + 1)?;
        require(
            db.prepare_cached("DELETE FROM outcomes WHERE seq = ?1")?
                .execute([raw_retired])?
                == 1,
        )?;
    }

    let updated = db
        .prepare_cached("UPDATE meta SET generation = ?1, tip = ?2, retired = ?3 WHERE id = 1")?
        .execute(params![
            raw_generation.as_slice(),
            raw_tip.as_slice(),
            raw_retired.as_slice(),
        ])?;
    require(updated == 1)?;

    Ok(sc::ResultKind::Terminal(Box::new(outcome)))
}

fn terminal_batch<F>(
    db: &Connection,
    m: Meta,
    req: sc::Request,
    apply_payload: F,
) -> Result<sc::ResultKind>
where
    F: FnOnce() -> Result<Vec<sc::Outcome>>,
{
    let Some(pending) = crate::recover::read_pending(db)? else {
        return Err(sc::Fault::Conflict.into());
    };
    if pending != req {
        return Err(sc::Fault::Conflict.into());
    }
    require(pending.sequence == m.seq)?;
    require(m.seq > m.retired)?;
    let unretired = m.seq - m.retired;
    require(unretired <= MAX_OUTCOMES + 1)?;

    let outcomes = apply_payload()?;
    require(!outcomes.is_empty())?;
    let last = outcomes.last().ok_or(sc::Fault::Corrupt)?;
    let final_seq = last.request.sequence;
    let final_gen = last.generation;
    let final_tip = last.tip;
    let new_retired = final_seq.saturating_sub(MAX_OUTCOMES);
    require(new_retired >= m.retired)?;

    {
        let mut ins_out =
            db.prepare_cached("INSERT INTO outcomes (seq, result) VALUES (?1, ?2)")?;
        for outcome in &outcomes {
            let raw_seq = outcome.request.sequence.to_be_bytes();
            let raw_out = encode_outcome(outcome)?;
            require(ins_out.execute(params![raw_seq.as_slice(), raw_out.as_slice()])? == 1)?;
        }
    }

    require(
        db.prepare_cached("DELETE FROM pending WHERE id = 1")?
            .execute([])?
            == 1,
    )?;

    if new_retired > m.retired {
        let expected_del =
            usize::try_from(new_retired - m.retired).map_err(|_| sc::Fault::Overflow)?;
        let raw_retired = new_retired.to_be_bytes();
        let deleted = db
            .prepare_cached("DELETE FROM outcomes WHERE seq <= ?1")?
            .execute([raw_retired.as_slice()])?;
        require(deleted == expected_del)?;
    }

    let raw_seq = final_seq.to_be_bytes();
    let raw_gen = final_gen.to_be_bytes();
    let raw_tip = encode_tip(&final_tip)?;
    let raw_retired = new_retired.to_be_bytes();
    require(
        db.prepare_cached(
            "UPDATE meta SET seq = ?1, generation = ?2, tip = ?3, retired = ?4 WHERE id = 1",
        )?
        .execute(params![
            raw_seq.as_slice(),
            raw_gen.as_slice(),
            raw_tip.as_slice(),
            raw_retired.as_slice(),
        ])? == 1,
    )?;

    Ok(sc::ResultKind::TerminalBatch(outcomes))
}

fn check_reservable_kind(kind: sc::Kind) -> Result<()> {
    match kind {
        sc::Kind::Apply | sc::Kind::Catalog | sc::Kind::Stage | sc::Kind::Prune => Ok(()),
        sc::Kind::Cancel => Err(sc::Fault::Conflict.into()),
    }
}

fn check_kind(actual: sc::Kind, expected: sc::Kind) -> Result<()> {
    if actual != expected {
        return Err(sc::Fault::Conflict.into());
    }
    Ok(())
}

fn check_current(req: sc::Request, m: Meta) -> Result<()> {
    if req.generation != m.generation || req.base != m.tip {
        return Err(sc::Fault::Stale.into());
    }
    Ok(())
}

fn encode_tip(tip: &sc::Tip) -> Result<Vec<u8>> {
    let raw = codec::tip(tip);
    require(codec::parse_tip(&raw)? == *tip)?;
    Ok(raw)
}

fn encode_request(req: &sc::Request) -> Result<Vec<u8>> {
    let raw = codec::request(req);
    require(codec::parse_request(&raw)? == *req)?;
    Ok(raw)
}

fn encode_outcome(outcome: &sc::Outcome) -> Result<Vec<u8>> {
    let raw = codec::outcome(outcome);
    require(codec::parse_outcome(&raw)? == *outcome)?;
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Store, schema};

    #[test]
    fn retirement_survives_reopen_and_an_intervening_rollback() {
        let dir = std::env::temp_dir().join(format!("subcoin-retire-{}", std::process::id()));
        let (s, _, image) = Store::create(&dir).unwrap();
        let first = sc::Request {
            generation: 1,
            base: image.tip,
            sequence: 1,
            digest: [1; 32],
            kind: sc::Kind::Apply,
        };
        {
            let mut db = s.writer.lock().unwrap();
            let tx = db.transaction().unwrap();
            let row = sc::Outcome {
                request: first,
                kind: sc::Kind::Cancel,
                tip: image.tip,
                generation: 1,
            };
            {
                let mut insert = tx
                    .prepare("INSERT INTO outcomes(seq,result) VALUES (?1,?2)")
                    .unwrap();
                for sequence in 1..4096u64 {
                    let value = sc::Outcome {
                        request: sc::Request { sequence, ..first },
                        ..row
                    };
                    insert
                        .execute(params![sequence.to_be_bytes(), codec::outcome(&value)])
                        .unwrap();
                }
            }
            tx.execute("UPDATE meta SET seq=?1", [4095u64.to_be_bytes()])
                .unwrap();
            tx.commit().unwrap();
            for (sequence, rollback) in [(4096, false), (4097, true), (4097, false)] {
                let tx = db.transaction().unwrap();
                let req = sc::Request { sequence, ..first };
                let m = schema::meta(&tx).unwrap();
                assert_eq!(m.retired, 0);
                reserve(&tx, m, req).unwrap();
                let m = schema::meta(&tx).unwrap();
                let wrong = sc::Request {
                    digest: [2; 32],
                    ..req
                };
                assert!(matches!(
                    terminal(&tx, m, wrong, sc::Kind::Cancel, || panic!()),
                    Err(crate::StoreError::Fault(sc::Fault::Conflict))
                ));
                terminal(&tx, m, req, sc::Kind::Cancel, || Ok((1, m.tip))).unwrap();
                assert_eq!(schema::meta(&tx).unwrap().retired, sequence - 4096);
                if rollback {
                    tx.rollback().unwrap()
                } else {
                    tx.commit().unwrap()
                }
            }
        }
        drop(s);
        let (s, _, image) = Store::open(&dir).unwrap();
        assert_eq!(
            (image.journal.retired, image.journal.outcomes.len()),
            (1, 4096)
        );
        assert!(matches!(
            s.resolve(1, first.digest),
            Err(crate::StoreError::Fault(sc::Fault::Retired))
        ));
        for seq in [2, 4097] {
            assert!(
                matches!(s.resolve(seq,first.digest),Ok(sc::Recovery::Replay(o)) if o.request.sequence==seq)
            );
        }
    }
}
