//! Private, quiescent tree. The caller authenticates its parent and expected digest independently.
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::error::Error;
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs::{self, Metadata, OpenOptions};
use std::io::{self, Read};
use std::os::unix::{
    ffi::OsStrExt,
    fs::{MetadataExt, OpenOptionsExt},
};
use std::path::Path;

// Darwin O_NOFOLLOW | O_NONBLOCK, as in the coin stream reader.
const OPEN_FLAGS: i32 = 0x0104;

const STREAM_BUF_BYTES: usize = 64 << 10;
#[derive(Clone, Copy)]
struct Limits {
    depth: usize,
    entries: usize,
    rel_path: usize,
    index_bytes: usize,
    payload_bytes: u64,
}
const LIMITS: Limits = Limits {
    depth: 64,
    entries: 100_000,
    rel_path: 1024,
    index_bytes: 64 << 20,
    payload_bytes: 32 << 30,
};
type Identity = (u64, u64, u64, u32, u64, i64, i64, i64, i64);

pub(super) fn inventory(root: &Path) -> Result<Vec<u8>, Box<dyn Error>> {
    inventory_with(root, LIMITS)
}

pub(super) fn verify(root: &Path, expected: &str) -> Result<(), Box<dyn Error>> {
    if expected.len() != 64
        || !expected
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err("expected sha256 must be 64 lowercase hex chars".into());
    }
    let actual = hex_lower(&Sha256::digest(inventory(root)?));
    if actual != expected {
        return Err(format!("inventory hash mismatch: expected {expected}, got {actual}").into());
    }
    Ok(())
}

fn inventory_with(root: &Path, lim: Limits) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut rbytes = root.as_os_str().as_bytes();
    while rbytes.len() > 1 {
        let Some(r) = rbytes.strip_suffix(b"/") else {
            break;
        };
        rbytes = r;
    }
    if rbytes.ends_with(b"/.") || rbytes.ends_with(b"/..") || rbytes == b".." {
        return Err("ambiguous root".into());
    }
    let root = Path::new(OsStr::from_bytes(rbytes));
    let rmeta = fs::symlink_metadata(root)?;
    if !rmeta.file_type().is_dir() {
        return Err("root must be a real directory".into());
    }
    let root_id = (rmeta.dev(), rmeta.ino());
    let mut seen = HashSet::from([root_id]);
    let mut stack = vec![(root.to_path_buf(), String::new(), 0usize, root_id)];
    let (mut entries, mut payload) = (0usize, 0u64);
    let (mut records, mut buf) = (Vec::new(), vec![0u8; STREAM_BUF_BYTES]);
    while let Some((dir, prefix, depth, dir_id)) = stack.pop() {
        check_dir(&dir, dir_id)?;
        let (mut folded, mut has_child) = (HashSet::new(), false);
        for item in fs::read_dir(&dir)? {
            let entry = item?;
            entries = entries.checked_add(1).ok_or("entry count overflow")?;
            let next_depth = depth.checked_add(1).ok_or("depth overflow")?;
            if entries > lim.entries || next_depth > lim.depth {
                return Err("entry or depth limit exceeded".into());
            }
            let name = register_component(&mut folded, &entry.file_name())?;
            let rel = join_rel(&prefix, &name, lim.rel_path)?;
            let path = dir.join(&name);
            let lmeta = fs::symlink_metadata(&path)?;
            let inode = (lmeta.dev(), lmeta.ino());
            if !seen.insert(inode) {
                return Err(format!("duplicate inode: {rel}").into());
            }
            let ft = lmeta.file_type();
            if ft.is_dir() {
                stack.push((path, rel, next_depth, inode));
            } else if ft.is_file() {
                let (hash, mode, len) =
                    hash_file(&path, &lmeta, &mut buf, &mut payload, lim.payload_bytes)?;
                records.push((rel, hash, mode, len));
            } else {
                return Err(format!("non-regular entry: {rel}").into());
            }
            has_child = true;
        }
        if !has_child {
            return Err("empty directory rejected".into());
        }
        check_dir(&dir, dir_id)?;
    }
    records.sort_unstable_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let (mut out, mut line) = (Vec::new(), String::new());
    for (path, hash, mode, len) in records {
        line.clear();
        writeln!(line, "{hash}\t{mode:04o}\t{len}\t{path}")?;
        if out
            .len()
            .checked_add(line.len())
            .is_none_or(|n| n > lim.index_bytes)
        {
            return Err("index limit exceeded".into());
        }
        out.extend_from_slice(line.as_bytes());
    }
    Ok(out)
}

fn check_dir(path: &Path, expected_id: (u64, u64)) -> Result<(), Box<dyn Error>> {
    let m = fs::symlink_metadata(path)?;
    if !m.file_type().is_dir() || (m.dev(), m.ino()) != expected_id {
        return Err("directory identity changed".into());
    }
    Ok(())
}

fn identity(m: &Metadata) -> Identity {
    (
        m.dev(),
        m.ino(),
        m.nlink(),
        m.mode(),
        m.len(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
    )
}

fn hash_file(
    path: &Path,
    lmeta: &Metadata,
    buf: &mut [u8],
    payload: &mut u64,
    max_payload: u64,
) -> Result<(String, u32, u64), Box<dyn Error>> {
    let mode = lmeta.mode() & 0o7777;
    if lmeta.nlink() != 1 || (mode & 0o7000) != 0 {
        return Err("hardlink or special mode bits rejected".into());
    }
    let expected_len = lmeta.len();
    if payload
        .checked_add(expected_len)
        .is_none_or(|n| n > max_payload)
    {
        return Err("payload limit exceeded".into());
    }
    let id = identity(lmeta);
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_FLAGS)
        .open(path)?;
    let fmeta = file.metadata()?;
    if !fmeta.file_type().is_file() || identity(&fmeta) != id {
        return Err("file identity mismatch".into());
    }
    let (mut hasher, mut read_total, mut eintr) = (Sha256::new(), 0u64, 0u8);
    loop {
        match file.read(buf) {
            Ok(0) => break,
            Ok(n) => {
                eintr = 0;
                let n64 = u64::try_from(n)?;
                read_total = read_total.checked_add(n64).ok_or("file size overflow")?;
                *payload = payload.checked_add(n64).ok_or("payload size overflow")?;
                if read_total > expected_len || *payload > max_payload {
                    return Err("file grew or payload limit exceeded".into());
                }
                hasher.update(buf.get(..n).ok_or("read length exceeds buffer")?);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                eintr = eintr.checked_add(1).ok_or("interrupted read limit")?;
            }
            Err(e) => return Err(e.into()),
        }
    }
    let (fend, lend) = (file.metadata()?, fs::symlink_metadata(path)?);
    if read_total != expected_len
        || !fend.file_type().is_file()
        || !lend.file_type().is_file()
        || identity(&fend) != id
        || identity(&lend) != id
    {
        return Err("file changed during read".into());
    }
    Ok((hex_lower(&hasher.finalize()), mode, expected_len))
}

fn register_component(folded: &mut HashSet<String>, os: &OsStr) -> Result<String, Box<dyn Error>> {
    let s = os.to_str().ok_or("non-utf8 path component")?;
    if s.is_empty()
        || s == "."
        || s == ".."
        || s.ends_with(' ')
        || s.ends_with('.')
        || s.bytes()
            .any(|b| !(0x20..=0x7e).contains(&b) || b == b'/' || b == b'\\')
    {
        return Err(format!("invalid path component: {s:?}").into());
    }
    if !folded.insert(s.to_ascii_lowercase()) {
        return Err(format!("case-fold collision: {s}").into());
    }
    Ok(s.to_owned())
}

fn join_rel(prefix: &str, name: &str, max_len: usize) -> Result<String, Box<dyn Error>> {
    let len = prefix
        .len()
        .checked_add(usize::from(!prefix.is_empty()))
        .and_then(|n| n.checked_add(name.len()))
        .ok_or("path overflow")?;
    if len > max_len {
        return Err("relative path length limit exceeded".into());
    }
    Ok(if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}/{name}")
    })
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Temp(PathBuf);
    impl std::ops::Deref for Temp {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn fresh_dir(tag: &str) -> Temp {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d = std::env::temp_dir().join(format!(
            "subcoin-inv-{tag}-{}-{ns}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&d).unwrap();
        Temp(d)
    }
    fn put(p: &Path, data: &[u8], mode: u32) {
        fs::write(p, data).unwrap();
        fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn layout_sort_stream_and_verify() {
        let r = fresh_dir("layout");
        fs::create_dir(r.join("a")).unwrap();
        let big = vec![b'x'; 70_000];
        put(&r.join("a/b.txt"), b"sub", 0o644);
        put(&r.join("a-c.txt"), b"dash", 0o755);
        put(&r.join(".hidden"), b"", 0o644);
        put(&r.join("with space.rs"), &big, 0o644);
        let idx = inventory(&r).unwrap();
        let exp = format!(
            "{}\t0644\t0\t.hidden\n{}\t0755\t4\ta-c.txt\n{}\t0644\t3\ta/b.txt\n{}\t0644\t70000\twith space.rs\n",
            hex_lower(&Sha256::digest(b"")),
            hex_lower(&Sha256::digest(b"dash")),
            hex_lower(&Sha256::digest(b"sub")),
            hex_lower(&Sha256::digest(&big))
        );
        assert_eq!(idx, exp.as_bytes());
        let sum = hex_lower(&Sha256::digest(&idx));
        assert!(
            verify(&r, &sum).is_ok()
                && verify(&r, &sum.to_ascii_uppercase()).is_err()
                && verify(&r, "abcd").is_err()
                && verify(&r, &"0".repeat(64)).is_err()
        );
    }

    #[test]
    fn mutation_and_metadata_controls() {
        let d = fresh_dir("mut");
        put(&d.join("a.txt"), b"one", 0o644);
        put(&d.join("b.txt"), b"two", 0o644);
        let sum = hex_lower(&Sha256::digest(inventory(&d).unwrap()));
        let miss = fresh_dir("miss");
        put(&miss.join("a.txt"), b"one", 0o644);
        assert!(verify(&miss, &sum).is_err());
        put(&d.join("a.txt"), b"ONE", 0o644);
        assert!(verify(&d, &sum).is_err());
        put(&d.join("a.txt"), b"one", 0o755);
        assert!(verify(&d, &sum).is_err());
        put(&d.join("a.txt"), b"one", 0o644);
        assert!(verify(&d, &sum).is_ok());
        put(&d.join("extra.txt"), b"x", 0o644);
        assert!(verify(&d, &sum).is_err());
        let spec = fresh_dir("spec");
        put(&spec.join("s.txt"), b"x", 0o4644);
        assert!(inventory(&spec).is_err());
    }

    #[test]
    fn topology_rejections() {
        assert!(inventory(&fresh_dir("empty")).is_err());
        let parent = fresh_dir("froot");
        let fr = parent.join("f");
        put(&fr, b"x", 0o644);
        assert!(inventory(&fr).is_err());
        let ed = fresh_dir("esub");
        put(&ed.join("ok"), b"1", 0o644);
        fs::create_dir(ed.join("sub")).unwrap();
        assert!(inventory(&ed).is_err());
        let real = fresh_dir("real");
        put(&real.join("f"), b"1", 0o644);
        let rl_parent = fresh_dir("rlink");
        let rl = rl_parent.join("lnk");
        symlink(&*real, &rl).unwrap();
        assert!(
            inventory(&rl).is_err() && inventory(Path::new(&format!("{}/", rl.display()))).is_err()
        );
        let sf = fresh_dir("sfile");
        put(&sf.join("f"), b"1", 0o644);
        symlink(sf.join("f"), sf.join("l")).unwrap();
        assert!(inventory(&sf).is_err());
        let sd = fresh_dir("sdir");
        symlink(&*real, sd.join("l")).unwrap();
        assert!(inventory(&sd).is_err());
        let hi = fresh_dir("hin");
        put(&hi.join("a"), b"1", 0o644);
        fs::hard_link(hi.join("a"), hi.join("b")).unwrap();
        assert!(inventory(&hi).is_err());
        let ho = fresh_dir("hout");
        fs::hard_link(real.join("f"), ho.join("b")).unwrap();
        assert!(inventory(&ho).is_err());
    }

    #[test]
    fn components_casefold_and_bounds() {
        let mut f = HashSet::new();
        for bad in [
            "", ".", "..", "a/b", "a\\b", "a ", "a.", "a\tb", "a\nb", "a\x7fb", "café",
        ] {
            assert!(register_component(&mut f, OsStr::new(bad)).is_err());
        }
        assert!(register_component(&mut f, OsStr::from_bytes(b"\xff")).is_err());
        assert!(
            register_component(&mut f, OsStr::new("Foo.rs")).is_ok()
                && register_component(&mut f, OsStr::new("foo.rs")).is_err()
        );
        let d = fresh_dir("bounds");
        fs::create_dir(d.join("sub")).unwrap();
        put(&d.join("sub/file.txt"), b"12345", 0o644);
        let n = inventory(&d).unwrap().len();
        let ok = Limits {
            depth: 2,
            entries: 2,
            rel_path: 12,
            index_bytes: n,
            payload_bytes: 5,
        };
        assert!(
            inventory_with(&d, ok).is_ok()
                && inventory_with(&d, Limits { depth: 1, ..ok }).is_err()
                && inventory_with(&d, Limits { entries: 1, ..ok }).is_err()
        );
        assert!(
            inventory_with(&d, Limits { rel_path: 11, ..ok }).is_err()
                && inventory_with(
                    &d,
                    Limits {
                        index_bytes: n - 1,
                        ..ok
                    }
                )
                .is_err()
                && inventory_with(
                    &d,
                    Limits {
                        payload_bytes: 4,
                        ..ok
                    }
                )
                .is_err()
        );
    }
}
