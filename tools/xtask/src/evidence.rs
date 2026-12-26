//! Bind a private, quiescent M4 evidence tree to a separately authenticated record.
//! The caller authenticates the hash and checks the meaning of the results separately.
use super::{inventory, rows};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::error::Error;
use std::fmt::Write as _;
use std::fs::{self, Metadata, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const MAGIC: &str = "subcoin/m4/evidence/1";
const OPEN_FLAGS: i32 = 0x0104; // Darwin O_NOFOLLOW | O_NONBLOCK
const MAX_RECORD_BYTES: u64 = 64 << 10;
const MAX_INDEX_BYTES: u64 = 64 << 20;

pub(super) fn check(root: &Path, external: &Path, expected: &str) -> Result<(), Box<dyn Error>> {
    let root = physical(root)?;
    let external = physical(external)?;
    let kit = fs::symlink_metadata(&root)?;
    if !kit.is_dir() {
        return Err("expected an evidence directory".into());
    }
    for ancestor in external.ancestors().skip(1) {
        let m = fs::metadata(ancestor)?;
        if (m.dev(), m.ino()) == (kit.dev(), kit.ino()) {
            return Err("external record must be outside the evidence tree".into());
        }
    }
    let record = read_regular(&external, MAX_RECORD_BYTES)?;
    if digest(&record) != expected {
        return Err("external record digest mismatch".into());
    }
    let mut header = std::str::from_utf8(&record)?
        .lines()
        .next()
        .ok_or("missing header")?
        .split('\t');
    let (Some(MAGIC), Some(candidate), Some(bundle), Some(hash), None) = (
        header.next(),
        header.next(),
        header.next(),
        header.next(),
        header.next(),
    ) else {
        return Err("invalid external record header".into());
    };
    let ledger = read_regular(&root.join("ledger.csv"), MAX_RECORD_BYTES)?;
    if digest(&ledger) != hash {
        return Err("ledger digest mismatch".into());
    }
    let rows = rows::checked(&ledger, candidate, bundle)?;
    let mut canonical = format!("{MAGIC}\t{candidate}\t{bundle}\t{hash}\n");
    for r in &rows {
        writeln!(
            canonical,
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            r.id,
            r.owner,
            r.reviewer,
            r.obligations,
            r.methods,
            r.invalidation_pins,
            r.evidence_sha256,
            r.utc,
            r.review_utc
        )?;
    }
    if canonical.as_bytes() != record {
        return Err("external record differs from ledger projection".into());
    }
    for row in rows {
        check_row(&root, &row)?;
    }
    Ok(())
}

fn check_row(root: &Path, row: &rows::Row) -> Result<(), Box<dyn Error>> {
    let dir = root.join(&row.id);
    if !fs::symlink_metadata(&dir)?.is_dir() {
        return Err("expected a real row directory".into());
    }
    for item in fs::read_dir(&dir)? {
        if !matches!(item?.file_name().to_str(), Some("index.tsv" | "payload")) {
            return Err(format!("{} contains an unexpected entry", row.id).into());
        }
    }
    let index = read_regular(&root.join(&row.evidence_path), MAX_INDEX_BYTES)?;
    if digest(&index) != row.evidence_sha256 {
        return Err(format!("{} index digest mismatch", row.id).into());
    }
    inventory::verify(&dir.join("payload"), &row.evidence_sha256)?;

    // The shared digest authenticates inventory's hash, mode, length and path columns.
    let mut missing: HashSet<_> = row
        .methods
        .split(' ')
        .flat_map(|m| [format!("{m}/receipt"), format!("{m}/log")])
        .collect();
    for line in std::str::from_utf8(&index)?.lines() {
        let mut fields = line.rsplit('\t');
        if let (Some(path), Some(len)) = (fields.next(), fields.next())
            && len != "0"
        {
            missing.remove(path);
        }
    }
    if !missing.is_empty() {
        return Err(format!("{} missing or empty method evidence", row.id).into());
    }
    Ok(())
}

fn physical(path: &Path) -> Result<PathBuf, Box<dyn Error>> {
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component);
        if fs::symlink_metadata(&current)?.is_symlink() {
            return Err("symlink in evidence path".into());
        }
    }
    Ok(path.canonicalize()?)
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn read_regular(path: &Path, limit: u64) -> Result<Vec<u8>, Box<dyn Error>> {
    let m = fs::symlink_metadata(path)?;
    if !m.is_file() || m.nlink() != 1 || m.mode() & 0o7000 != 0 || m.len() > limit {
        return Err("expected bounded ordinary file without hardlinks".into());
    }
    let id = |m: &Metadata| {
        (
            m.dev(),
            m.ino(),
            m.nlink(),
            m.mode(),
            m.len(),
            m.ctime(),
            m.ctime_nsec(),
        )
    };
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_FLAGS)
        .open(path)?;
    if id(&file.metadata()?) != id(&m) {
        return Err("file identity mismatch".into());
    }
    let mut bytes = Vec::with_capacity(usize::try_from(m.len())?);
    (&file).take(m.len() + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != m.len()
        || id(&file.metadata()?) != id(&m)
        || id(&fs::symlink_metadata(path)?) != id(&m)
    {
        return Err("file changed during read".into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, symlink};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    impl Fixture {
        fn create(base: PathBuf) -> std::io::Result<Self> {
            fs::DirBuilder::new().mode(0o700).create(&base)?;
            Ok(Self(base))
        }
        fn new(tag: &str) -> Self {
            let ns = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let base = std::env::temp_dir()
                .canonicalize()
                .unwrap()
                .join(format!("subcoin-ev-{tag}-{}-{ns}", std::process::id()));
            let f = Self::create(base).unwrap();
            for line in include_str!("m4.csv").lines().skip(1) {
                let fields: Vec<_> = line.split(',').collect();
                let payload = f.0.join("kit").join(fields[0]).join("payload");
                for method in fields[4].split_once(" | ").unwrap().0.split(' ') {
                    let dir = payload.join(method);
                    fs::create_dir_all(&dir).unwrap();
                    fs::write(dir.join("receipt"), b"receipt").unwrap();
                    fs::write(dir.join("log"), b"log").unwrap();
                }
            }
            f
        }
        fn bind(&self) -> String {
            let kit = self.0.join("kit");
            let (cand, bund, pins) = ("b".repeat(64), "c".repeat(64), "a".repeat(64));
            let when = "2024-02-29T23:59:59Z";
            let mut lines = include_str!("m4.csv").lines();
            let mut ledger = lines.next().unwrap().to_owned();
            let mut body = String::new();
            for line in lines {
                let fields: Vec<_> = line.split(',').collect();
                let (id, obligations, methods) =
                    (fields[0], fields[3], fields[4].split_once(" | ").unwrap().0);
                let idx = inventory::inventory(&kit.join(id).join("payload")).unwrap();
                fs::write(kit.join(id).join("index.tsv"), &idx).unwrap();
                let sha = digest(&idx);
                let pre = line.strip_suffix(",,,,,OPEN,,,,,,").unwrap();
                write!(ledger, "\n{pre},{pins},run-1,{cand},{bund},PASS,{when},{id}/index.tsv,{sha},check_2,{when},").unwrap();
                writeln!(
                    body,
                    "{id}\trun-1\tcheck_2\t{obligations}\t{methods}\t{pins}\t{sha}\t{when}\t{when}"
                )
                .unwrap();
            }
            fs::write(kit.join("ledger.csv"), &ledger).unwrap();
            let ext = format!(
                "{MAGIC}\t{cand}\t{bund}\t{}\n{body}",
                digest(ledger.as_bytes())
            );
            fs::write(self.0.join("external.tsv"), &ext).unwrap();
            digest(ext.as_bytes())
        }
    }

    #[test]
    fn binds_external_bytes_and_rejects_aliases() {
        let f = Fixture::new("ext");
        assert!(Fixture::create(f.0.clone()).is_err());
        let expected = f.bind();
        let (kit, ext) = (f.0.join("kit"), f.0.join("external.tsv"));
        check(&kit, &ext, &expected).unwrap();
        assert!(check(&kit, &ext, &"0".repeat(64)).is_err());
        let link = f.0.join("link");
        symlink(&f.0, &link).unwrap();
        assert!(check(&kit, &link.join("external.tsv"), &expected).is_err());
        let inside = kit.join("external.tsv");
        fs::copy(&ext, &inside).unwrap();
        assert!(check(&kit, &inside, &expected).is_err());
        let changed = fs::read_to_string(&ext)
            .unwrap()
            .replacen("check_2", "check_3", 1);
        fs::write(&ext, &changed).unwrap();
        assert!(check(&kit, &ext, &digest(changed.as_bytes())).is_err());
    }

    #[test]
    fn binds_payload_and_requires_nonempty_method_artifacts() {
        let f = Fixture::new("row");
        let (kit, ext) = (f.0.join("kit"), f.0.join("external.tsv"));
        let receipt = kit.join("M4-01/payload/R/receipt");
        let expected = f.bind();
        fs::write(&receipt, b"mutated").unwrap();
        assert!(check(&kit, &ext, &expected).is_err());
        fs::write(&receipt, b"").unwrap();
        assert!(check(&kit, &ext, &f.bind()).is_err());
        fs::write(&receipt, b"ok").unwrap();
        fs::remove_file(kit.join("M4-01/payload/R/log")).unwrap();
        assert!(check(&kit, &ext, &f.bind()).is_err());
    }
}
