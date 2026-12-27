"""Run process cuts and real SQLite failures in a disposable, instrumented test copy."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys

if not __debug__ or not sys.flags.isolated:
    raise SystemExit("use python3 -IBS tools/fault-driver/transaction-cuts.py NEW_OUTPUT")

root = Path(__file__).resolve().parents[2]
out = Path(sys.argv[1]).resolve()
assert not out.is_relative_to(root)
out.mkdir()
src = out / "source"
src.mkdir()
for name in ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "bins", "crates", "tools",
             "tests", "fixtures", "verification"]:
    p = root / name
    assert not p.is_symlink()
    if p.is_dir():
        assert all(not f.is_symlink() for f in p.rglob("*"))
        shutil.copytree(p, src/name)
    else:
        shutil.copyfile(p, src/name)


def digest(p):
    return hashlib.sha256(p.read_bytes()).hexdigest()


def inventory():
    return "".join(f"{digest(p)}  {p.relative_to(src)}\n" for p in sorted(src.rglob("*")) if p.is_file())


def inject(file, anchor, replacement):
    p = src/"crates"/file
    text = p.read_text()
    assert text.count(anchor) == 1, (file, anchor)
    p.write_text(text.replace(anchor, replacement))


base = inventory()
for line in base.splitlines():
    h, name = line.split("  ", 1)
    assert digest(root/name) == h
(out/"base.sha256").write_text(base)
shutil.copyfile(src/"tools/fault-driver/transactions.rs", src/"crates/node/src/regtest_fixture/driver/transactions.rs")
with (src/"crates/node/src/regtest_fixture/driver.rs").open("a") as f:
    f.write("\n#[cfg(test)] mod transactions;\n")
with (src/"crates/storage/src/lib.rs").open("a") as f:
    f.write('''
impl Drop for Store {
    fn drop(&mut self){
        let Ok(role)=std::env::var("CUT_ROLE") else{return};
        if !matches!(role.as_str(),"close-lost"|"close-clean"){return}
        let root=std::path::PathBuf::from(std::env::var_os("CUT_WORK").unwrap());
        assert_eq!(std::thread::current().name(),Some("sc-close"));
        assert_eq!(Arc::strong_count(&self.gate),1);
        assert!(root.join("flushed").is_file());
        assert!(matches!(Self::open(&root.join("db")),Err(StoreError::Fault(sc::Fault::Busy))));
        std::fs::write(root.join("locked"),b"sc-close").unwrap();
        loop {std::thread::park();}
    }
}
fn stall_mark(marker:&str) {
    if std::env::var("CUT_ROLE").is_ok_and(|r|r.starts_with("stall-")) {
        let dir=std::path::PathBuf::from(std::env::var_os("CUT_WORK").unwrap());
        std::fs::write(dir.join(marker), std::thread::current().name().unwrap()).unwrap();
        if marker != "pinned" { loop { std::thread::park(); } }
    }
}
fn hit(seq:u64, kind:&str, point:&str) -> bool {
    if std::env::var("CUT_TARGET").ok().as_deref()==Some(&format!("{seq}-{kind}-{point}")){
        eprintln!("CUT {seq}-{kind}-{point}");
        return true
    }
    false
}
fn cut(seq:u64,kind:&str,point:&str){
    if hit(seq,kind,point){std::process::exit(86)}
}
''')
inject("storage/src/commit.rs", "    require(inserted == 1)?;\n\n    let updated = db\n        .prepare_cached(\"UPDATE meta SET seq = ?1 WHERE id = 1\")?",
       '''    require(inserted == 1)?;
    crate::cut(req.sequence,"Reserve","row");
    let updated = db
        .prepare_cached("UPDATE meta SET seq = ?1 WHERE id = 1")?''')
inject("storage/src/commit.rs", "    let (new_generation, new_tip) = apply_payload()?;", '''
    let (new_generation, new_tip) = apply_payload()?;
    crate::cut(req.sequence,&format!("{outcome_kind:?}"),"payload");''')
inject("storage/src/handles.rs", "            let meta = schema::meta(&db)?;",
       '''            let meta = schema::meta(&db)?;
            if !validation {crate::cut(meta.seq,"Query","pin");}''')
inject("storage/src/lib.rs", "            let result = schema::meta(&tx).and_then(|m| {", '''
            stall_mark("writer");
            let seq=ticket.request.sequence;
            let kind=match &write {
                sc::Write::Reserve(_)=>"Reserve".to_string(),
                sc::Write::Cancel(_)=>"Cancel".to_string(),
                _=>format!("{:?}",ticket.request.kind),
            };
            if hit(seq,&kind,"abort"){
                let table=if kind=="Reserve"{"pending"}else{"outcomes"};
                tx.execute_batch(&format!("CREATE TEMP TRIGGER fail BEFORE INSERT ON {table}
                    BEGIN SELECT RAISE(ABORT, 'test-abort'); END;"))?;
            }
            let result = schema::meta(&tx).and_then(|m| {''')
inject("storage/src/lib.rs", "                Ok((result, dead_segs, prepared, branch_next_gen)) => {\n                    tx.commit().map_err(|_| StoreError::Uncertain)?;", '''
                Ok((result, dead_segs, prepared, branch_next_gen)) => {
                    cut(seq,&kind,"before");
                    if hit(seq,&kind,"commit"){
                        tx.execute_batch("CREATE TEMP TABLE fk_p(k INTEGER PRIMARY KEY);
                         CREATE TEMP TABLE fk_c(k INTEGER REFERENCES fk_p(k) DEFERRABLE INITIALLY DEFERRED);
                         INSERT INTO fk_c VALUES(1);")?;
                    }
                    tx.commit().map_err(|e| {
                        if let rusqlite::Error::SqliteFailure(code,_) = &e {
                            eprintln!("commit-error={}",code.extended_code);
                        }
                        StoreError::Uncertain
                    })?;
                    if seq==34 && kind=="Catalog" && matches!(std::env::var("CUT_TARGET").as_deref(),
                        Ok("34-Catalog-after"|"34-Catalog-lost")) {
                        let dir=std::path::PathBuf::from(std::env::var_os("CUT_WORK").unwrap());
                        let mut saved=ticket.boot.to_be_bytes().to_vec();
                        saved.extend(ticket.dispatch.to_be_bytes());
                        saved.extend(ticket.request.digest);
                        std::fs::write(dir.join("catalog-34.ticket"),saved).unwrap();
                    }
                    cut(seq,&kind,"after");
                    if hit(seq,&kind,"lost"){return Err(StoreError::Uncertain)}''')
inject("storage/src/lib.rs", "                Err(error) => {\n                    tx.rollback().map_err(|_| StoreError::Uncertain)?;",
       '''                Err(error) => {
                    if let StoreError::Sql(rusqlite::Error::SqliteFailure(code,_))=&error{
                        eprintln!("statement-error={}",code.extended_code);
                    }
                    tx.rollback().map_err(|_| StoreError::Uncertain)?;''')
inject("storage/src/handles.rs", "        Ok(SnapshotHandle { pin, plan })",
       '        crate::stall_mark("pinned"); Ok(SnapshotHandle { pin, plan })')
inject("storage/src/handles.rs", "        let ok = self.release().is_ok();",
       '        if !self._lease.is_validation() {crate::stall_mark("cleanup");} let ok = self.release().is_ok();')
with (src/"crates/storage/src/barrier.rs").open("a") as f:
    f.write("impl Lease {pub(crate) fn is_validation(&self)->bool{self.validation}}\n")
inject("node/src/regtest_fixture/observe.rs","BufWriter::new(file)", "BufWriter::with_capacity(8192,StallSink(file))")
with (src/"crates/node/src/regtest_fixture/observe.rs").open("a") as f:
    f.write('''
struct StallSink(std::fs::File);
impl Write for StallSink{
    fn write(&mut self,bytes:&[u8])->std::io::Result<usize>{
        if std::env::var("CUT_ROLE").is_ok_and(|v|matches!(v.as_str(),"stall-trace"|"trace-only")){
            assert!(bytes.len()>7000);
            let root=std::path::PathBuf::from(std::env::var_os("CUT_WORK").unwrap());
            std::fs::write(root.join("observer"),thread::current().name().unwrap()).unwrap();
            loop {thread::park()}
        }
        self.0.write(bytes)
    }
    fn flush(&mut self)->std::io::Result<()>{
        self.0.flush()?;
        if std::env::var("CUT_ROLE").is_ok_and(|r|r.starts_with("close-")){
            let root=std::path::PathBuf::from(std::env::var_os("CUT_WORK").unwrap());
            std::fs::write(root.join("flushed"),b"")?;
        }
        Ok(())
    }
}
''')
pins = inventory()
(out/"instrumented.sha256").write_text(pins)
env = dict(os.environ, CARGO_TARGET_DIR=str(out/"build"), CARGO_NET_OFFLINE="true")
cmd = ["cargo","test","-j","4","--locked","--offline","-p","subcoin-node","--lib",
       "--no-run","--message-format=json-render-diagnostics"]
build = subprocess.run(cmd, cwd=src, env=env, capture_output=True, text=True, timeout=300)
(out/"build.log").write_text(build.stderr)
if build.returncode:
    raise SystemExit(build.stderr[-1800:])
binary, = [Path(r["executable"]) for r in map(json.loads,build.stdout.splitlines()) if r.get("executable")]
binary_id = digest(binary)
(out/"binary.sha256").write_text(binary_id+"  "+str(binary)+"\n")
print("compiled", binary_id, flush=True)


def run(mode, work, role, target="", rc=0):
    assert digest(binary) == binary_id
    label = work.name + "." + role
    proc = subprocess.run([binary,"--exact","regtest_fixture::driver::transactions::cut_case","--nocapture"],
                          cwd=src, env=dict(env,CUT_WORK=str(work),CUT_ROLE=role,
                                           CUT_MODE=mode,CUT_TARGET=target),
                          capture_output=True, text=True, timeout=20)
    text = proc.stdout + proc.stderr
    (out/(label+".log")).open("x").write(text)
    assert proc.returncode == rc, (label,proc.returncode,text[-970:])
    if rc == 0:
        assert "1 passed; 0 failed" in text, label
    if target:
        assert text.count("CUT "+target+"\n")==1, (label,text[-530:])
    if target.endswith("-commit"):
        assert "commit-error=787" in text
    if target.endswith("-abort"):
        assert "statement-error=1811" in text
    if role=="recover":
        stale=work.name.endswith(("-34-Catalog-after", "-34-Catalog-lost"))
        assert text.count("INJECTED stale-34-catalog\n")==int(stale), label


def image(work):
    p=work/"db/state.sqlite"
    with sqlite3.connect(p.as_uri()+"?mode=ro",uri=True) as db:
        assert db.execute("PRAGMA quick_check").fetchall()==[("ok",)]
        gen,tip,ns=db.execute("SELECT generation,tip,namespace FROM meta").fetchone()
        coins=db.execute("SELECT k,v FROM coins WHERE namespace=? ORDER BY k",(ns,)).fetchall()
        active=db.execute("SELECT height,hash,mtp FROM active ORDER BY height").fetchall()
        blocks=db.execute("SELECT * FROM blocks ORDER BY admission").fetchall()
        journal=db.execute("SELECT seq,result FROM outcomes ORDER BY seq").fetchall()
        pending=db.execute("SELECT request FROM pending").fetchall()
        return gen,tip,coins,active,blocks,journal,pending


def matrix(mode, seq):
    b33_dir=out/(mode+"-base33")
    b33_dir.mkdir()
    run(mode,b33_dir,"prepare33")
    b33=image(b33_dir)
    prepared=out/(mode+"-base")
    prepared.mkdir()
    run(mode,prepared,"prepare")
    old=image(prepared)
    clean=out/(mode+"-clean")
    clean.mkdir()
    shutil.copytree(prepared/"db",clean/"db")
    run(mode,clean,"clean")
    new=image(clean)
    # The active index includes genesis. Catalog changes generation, never the active chain.
    assert len(b33[2])==17 and len(b33[3])==18 and len(b33[4])==len(b33[5])==33 and not b33[6]
    assert old[0]!=b33[0] and old[1:4]==b33[1:4] and old[4][:-1]==b33[4]
    assert old[5][:-1]==b33[5] and not old[6]
    assert (prepared/"prepare.journal").read_text().splitlines()[-1].startswith("34 Catalog 35 ")
    assert old!=new and len(new[2])==18 and new[4][:-1]==old[4] and not new[6]
    assert (clean/"clean.journal").read_text().splitlines()[-1].startswith(f"{seq} Apply 36 ")
    print(mode, "controls", hashlib.sha256(repr((b33,old,new)).encode()).hexdigest(),flush=True)
    cases=[(34,"Query","pin")]
    for n,kind in [(34,"Catalog"),(35,"Reserve"),(36,"Stage"),(seq,"Apply"),(35,"Cancel")]:
        for point in ["row" if kind=="Reserve" else "payload","before","after","commit","abort","lost"]:
            cases.append((n,kind,point))
    for n,kind,point in cases:
        target=f"{n}-{kind}-{point}"
        work=out/(mode+"-"+target)
        work.mkdir()
        source=b33_dir if kind=="Catalog" else prepared
        shutil.copytree(source/"db",work/"db")
        if kind=="Cancel":
            run(mode,work,"seed","35-Reserve-after",86)
        fault=point in {"commit","abort","lost"}
        role="pin" if kind=="Query" else ("cancel-fence" if kind=="Cancel" else "fence") if fault else "cut"
        run(mode,work,role,target,0 if fault else 86)
        terminal=point in {"after","lost"}
        published=terminal and kind=="Apply"
        cur=image(work)
        if kind=="Catalog":
            assert (work/"catalog-34.ticket").is_file()==terminal, target
            if terminal:
                assert cur==old, target
            else:
                assert cur[:6]==b33[:6] and len(cur[6])==1, target
                # The serialized outcome starts with the full original request.
                assert old[5][-1][1].startswith(cur[6][0][0]), target
        else:
            assert cur[:5]==(new[:5] if published else old[:5]), target
            has_pending=(kind=="Reserve" and terminal) or (kind in {"Stage","Apply","Cancel"} and not terminal)
            assert bool(cur[6])==has_pending, target
        run(mode,work,"recover")
        rec=image(work)
        assert rec[:5]==new[:5] and not rec[6], target
        journal=(work/"recover.journal").read_text().splitlines()
        assert len(rec[5])==len(journal), target
        if kind=="Catalog":
            assert len(journal)==seq+int(not terminal) and rec[5][:33]==b33[5], target
            if terminal:
                assert rec==new, target
            else:
                assert journal[33].startswith("34 Cancel 34 "), target
                assert rec[5][33][1].startswith(cur[6][0][0]), target
            i=34 if terminal else 35
            assert journal[i-1].startswith(f"{i} Catalog 35 "), target
            assert journal[-1].startswith(f"{len(journal)} Apply 36 "), target
        elif kind!="Query":
            expect="Cancel" if kind=="Cancel" or (kind=="Reserve" and terminal) else kind if terminal else "Stage" if kind=="Reserve" else "Cancel"
            assert journal[n-1].startswith(f"{n} {expect} "), (target,journal[n-1])
        status="new" if published else "old"
        if kind=="Catalog":
            status="catalog" if terminal else "pending"
        print(mode,target,status,len(journal),"recovered",flush=True)
        if kind=="Query":
            assert inventory()==pins
    return b33,old,new[:4]


def stall(role):
    import time
    work=out/role
    work.mkdir()
    start=time.monotonic()
    run("delta",work,role,rc=75)
    assert 5 <= time.monotonic()-start < 12
    assert (work/"draining").is_file()
    if role in ("stall-trace","trace-only"):
        assert (work/"observer").read_text()=="sc-trace"
    if role=="stall-trace":
        assert (work/"expired").is_file()
    if role!="trace-only":
        assert (work/"writer").read_text().startswith("sc-wr-")
        assert (work/"pinned").read_text()==(work/"cleanup").read_text()
        assert (work/"cleanup").read_text().startswith("sc-qry-")
    run("delta",work,"recover")
    assert len(image(work)[2])==18
    print(role,"exit 75, supervised cleanup, recovered",flush=True)


def close(role):
    import time
    work=out/role
    work.mkdir()
    lost=role=="close-lost"
    start=time.monotonic()
    run("delta",work,role,"1-Apply-lost" if lost else "",rc=75)
    assert 5 <= time.monotonic()-start < 12
    assert (work/"locked").read_bytes()==b"sc-close" and (work/"flushed").is_file()
    raw=(work/(role+".trace")).read_text()
    assert ("\tfence\t" in raw)==lost
    before=image(work)
    assert len(before[5])==(1 if lost else 70) and not before[6]
    run("delta",work,"recover")
    after=image(work)
    assert len(after[5])==70 and after[5][:len(before[5])]==before[5]
    print(role,"exit 75, supervised last connection, recovered",flush=True)


for role in ("close-lost","close-clean"):
    close(role)
for role in ("stall-trace","trace-only","stall-held","stall-unreaped"):
    stall(role)
assert matrix("delta",70)==matrix("rebuild",53)
assert inventory()==pins and digest(binary)==binary_id
