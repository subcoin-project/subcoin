use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

const EXPECTED_ROWS: usize = 1355;
const EXPECTED_MANIFEST_IDS: usize = 112;
const PROFILE: &str = "regtest-v31-plain";
const MANIFEST_SHA256: &str = "17d40e6b981ada017c7d0beab6dc26904476d2384c1950a690c0fd29cf42aba2";
const GENESIS_TIP: &str = "06226e46111a0b59caaf126043eb5bbf28c34f3a5e332a1fc7b2b73cf188910f";
const ZERO_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

struct ManifestRow {
    parent: String,
    sha256: String,
    status: String,
    height: u64,
    tip_internal: String,
}

#[derive(Clone, Copy)]
struct Row<'a> {
    index: u64,
    op: u64,
    event: &'a str,
    digest: &'a str,
    pre_gen: u64,
    pre_tip: &'a str,
    post_gen: u64,
    post_tip: &'a str,
    detail: &'a str,
}

#[derive(Clone, Copy)]
enum WriteMode {
    Apply,
    Catalog,
}

#[derive(Clone, Copy, Default)]
struct WriteLabels {
    val_start: Option<&'static str>,
    val_finish: Option<&'static str>,
    reserve: Option<&'static str>,
    stage: Option<&'static str>,
    durable: Option<&'static str>,
    publish: Option<&'static str>,
    ret: Option<&'static str>,
}

struct WriteSpec<'a> {
    op: u64,
    id: &'a str,
    entry: &'a ManifestRow,
    read_keys: u64,
    mode: WriteMode,
    labels: WriteLabels,
}

struct Cursor<'a> {
    rows: Vec<Row<'a>>,
    pos: usize,
    generation: u64,
    tip: String,
    next_job: u64,
    next_ticket: u64,
    block_digests: HashSet<String>,
    seen_auth: HashSet<String>,
    labels: Vec<&'static str>,
}

impl<'a> Cursor<'a> {
    fn new(rows: Vec<Row<'a>>, manifest: &HashMap<String, ManifestRow>) -> Self {
        let block_digests = manifest.values().map(|r| r.sha256.clone()).collect();
        Self {
            rows,
            pos: 0,
            generation: 1,
            tip: GENESIS_TIP.to_string(),
            next_job: 1,
            next_ticket: 1,
            block_digests,
            seen_auth: HashSet::new(),
            labels: Vec::new(),
        }
    }

    fn alloc_job(&mut self) -> u64 {
        let id = self.next_job;
        self.next_job += 1;
        id
    }

    fn alloc_ticket(&mut self) -> u64 {
        let id = self.next_ticket;
        self.next_ticket += 1;
        id
    }

    fn emit(&mut self, label: Option<&'static str>) {
        if let Some(label) = label {
            self.labels.push(label);
        }
    }

    fn next_row(&mut self) -> Result<Row<'a>, String> {
        let row = *self
            .rows
            .get(self.pos)
            .ok_or_else(|| format!("unexpected end of trace at row {}", self.pos + 1))?;
        self.pos += 1;
        Ok(row)
    }

    fn expect_same(&mut self, op: u64, event: &str, detail: &str) -> Result<Row<'a>, String> {
        let row = self.next_row()?;
        if row.op != op
            || row.event != event
            || row.pre_gen != self.generation
            || row.pre_tip != self.tip
            || row.post_gen != self.generation
            || row.post_tip != self.tip
            || row.detail != detail
        {
            return Err(format!(
                "row {}: expected op={op} event={event} detail={detail} at generation={} tip={}",
                row.index, self.generation, self.tip
            ));
        }
        Ok(row)
    }

    fn expect_transition(
        &mut self,
        op: u64,
        event: &str,
        post_gen: u64,
        post_tip: &str,
        detail: &str,
    ) -> Result<Row<'a>, String> {
        let row = self.next_row()?;
        if row.op != op
            || row.event != event
            || row.pre_gen != self.generation
            || row.pre_tip != self.tip
            || row.post_gen != post_gen
            || row.post_tip != post_tip
            || row.detail != detail
        {
            return Err(format!(
                "row {}: expected transition op={op} event={event} detail={detail} ({}->{post_gen})",
                row.index, self.generation
            ));
        }
        Ok(row)
    }

    fn expect_pinned_answer(
        &mut self,
        op: u64,
        pre_gen: u64,
        pre_tip: &str,
    ) -> Result<Row<'a>, String> {
        let row = self.next_row()?;
        if row.op != op
            || row.event != "answer"
            || row.pre_gen != pre_gen
            || row.pre_tip != pre_tip
            || row.post_gen != self.generation
            || row.post_tip != self.tip
        {
            return Err(format!(
                "row {}: expected pinned answer op={op} ({pre_gen}->{})",
                row.index, self.generation
            ));
        }
        Ok(row)
    }

    fn consume_validation(
        &mut self,
        op: u64,
        id: &str,
        digest: &str,
        read_keys: u64,
        labels: (Option<&'static str>, Option<&'static str>),
    ) -> Result<(), String> {
        let val_job = self.alloc_job();
        let job_detail = val_job.to_string();
        let read_detail = format!("{val_job}.1.{read_keys}");

        let row = self.expect_same(op, "invoke", id)?;
        check_digest(&row, digest)?;

        let row = self.expect_same(op, "validate", &job_detail)?;
        check_digest(&row, digest)?;

        let row = self.expect_same(op, "validated-step", &job_detail)?;
        check_digest(&row, digest)?;

        let row = self.expect_same(op, "read", &read_detail)?;
        check_digest(&row, digest)?;
        self.emit(labels.0);

        let row = self.expect_same(op, "read-complete", &read_detail)?;
        check_digest(&row, digest)?;

        let row = self.expect_same(op, "validate", &job_detail)?;
        check_digest(&row, digest)?;

        let row = self.expect_same(op, "validated-step", &job_detail)?;
        check_digest(&row, digest)?;
        self.emit(labels.1);

        Ok(())
    }

    fn consume_write_group(&mut self, spec: &WriteSpec<'_>) -> Result<(), String> {
        if spec.entry.status != "ok" {
            return Err(format!("manifest status for {} is not ok", spec.id));
        }
        self.consume_validation(
            spec.op,
            spec.id,
            &spec.entry.sha256,
            spec.read_keys,
            (spec.labels.val_start, spec.labels.val_finish),
        )?;

        let res_job = self.alloc_job();
        let exec_job = self.alloc_job();
        let ticket = self.alloc_ticket();
        let res_detail = format!("{res_job}.{ticket}");
        let exec_detail = format!("{exec_job}.{ticket}");

        let reserve = self.expect_same(spec.op, "reserve", &res_detail)?;
        let auth = reserve.digest.to_string();
        if auth == spec.entry.sha256
            || self.block_digests.contains(&auth)
            || !self.seen_auth.insert(auth.clone())
        {
            return Err(format!(
                "row {}: invalid or reused authorization digest",
                reserve.index
            ));
        }

        let reserved = self.expect_same(spec.op, "reserved", &res_detail)?;
        check_digest(&reserved, &auth)?;
        self.emit(spec.labels.reserve);

        let (exec_event, ret_prefix, next_tip) = match spec.mode {
            WriteMode::Apply => {
                if spec.entry.tip_internal == self.tip {
                    return Err(format!("apply {} did not advance tip", spec.id));
                }
                ("apply", "Apply", spec.entry.tip_internal.clone())
            }
            WriteMode::Catalog => {
                if spec.entry.tip_internal == self.tip {
                    return Err(format!("catalog {} matches active tip", spec.id));
                }
                ("catalog", "Catalog", self.tip.clone())
            }
        };

        let stage = self.expect_same(spec.op, exec_event, &exec_detail)?;
        check_digest(&stage, &auth)?;
        self.emit(spec.labels.stage);

        let durable = self.expect_same(spec.op, "durable", &exec_detail)?;
        check_digest(&durable, &auth)?;
        self.emit(spec.labels.durable);

        let next_gen = self.generation + 1;
        let publish =
            self.expect_transition(spec.op, "publish", next_gen, &next_tip, &exec_detail)?;
        check_digest(&publish, &auth)?;
        self.emit(spec.labels.publish);

        let ret_detail = format!("{ret_prefix}.{ticket}");
        let ret = self.expect_transition(spec.op, "return", next_gen, &next_tip, &ret_detail)?;
        check_digest(&ret, &auth)?;
        self.emit(spec.labels.ret);

        self.generation = next_gen;
        self.tip = next_tip;
        Ok(())
    }

    fn ensure_distinct_effect_digest(&self, row: &Row<'_>) -> Result<(), String> {
        if self.block_digests.contains(row.digest) || self.seen_auth.contains(row.digest) {
            return Err(format!(
                "row {}: unexpected block or auth digest reuse",
                row.index
            ));
        }
        Ok(())
    }
}

pub(super) fn project(trace: &str, manifest: &str) -> Result<Vec<&'static str>, String> {
    if !trace.ends_with('\n') {
        return Err("unterminated trace".into());
    }
    let manifest_map = parse_manifest(manifest)?;
    let rows = parse_trace(trace)?;
    let mut cursor = Cursor::new(rows, &manifest_map);

    let open = cursor.expect_same(0, "open", "fork.1.0")?;
    cursor.ensure_distinct_effect_digest(&open)?;

    for k in 1..=100_u64 {
        let id = format!("c{k:03}");
        let parent = if k == 1 {
            "genesis".to_string()
        } else {
            format!("c{:03}", k - 1)
        };
        let entry = manifest_entry(&manifest_map, &id, &parent, k)?;
        cursor.consume_write_group(&WriteSpec {
            op: k,
            id: &id,
            entry,
            read_keys: 1,
            mode: WriteMode::Apply,
            labels: WriteLabels::default(),
        })?;
    }

    let a_entry = manifest_entry(&manifest_map, "a101", "c100", 101)?;
    cursor.consume_write_group(&WriteSpec {
        op: 101,
        id: "a101",
        entry: a_entry,
        read_keys: 3,
        mode: WriteMode::Apply,
        labels: WriteLabels {
            val_start: Some("a_val_start"),
            val_finish: Some("a_val_finish"),
            reserve: Some("a_reserve"),
            stage: Some("a_stage"),
            durable: Some("a_durable"),
            publish: Some("a_publish"),
            ret: Some("a_reset"),
        },
    })?;

    let b_entry = manifest_entry(&manifest_map, "b101", "c100", 101)?;
    cursor.consume_write_group(&WriteSpec {
        op: 102,
        id: "b101",
        entry: b_entry,
        read_keys: 5,
        mode: WriteMode::Catalog,
        labels: WriteLabels {
            val_finish: Some("b_eval"),
            publish: Some("b_catalog"),
            ..WriteLabels::default()
        },
    })?;

    let y_pin_job = cursor.alloc_job();
    let y_pin_gen = cursor.generation;
    let y_pin_tip = cursor.tip.clone();
    let y_query = cursor.expect_same(201, "query", "vout.0")?;
    cursor.ensure_distinct_effect_digest(&y_query)?;
    let y_query_digest = y_query.digest;
    let y_pin = cursor.expect_same(201, "pin", &y_pin_job.to_string())?;
    check_digest(&y_pin, y_query_digest)?;
    cursor.emit(Some("y_query_start"));

    let bad_entry = manifest_entry(&manifest_map, "inv_dblspend_102", "b101", 101)?;
    if bad_entry.status != "bad-txns-inputs-missingorspent" {
        return Err(format!(
            "unexpected manifest rejection for inv_dblspend_102: {}",
            bad_entry.status
        ));
    }
    cursor.consume_validation(
        103,
        "inv_dblspend_102",
        &bad_entry.sha256,
        2,
        (Some("bad_val_start"), None),
    )?;
    let bad_ret = cursor.expect_same(103, "return", &bad_entry.status)?;
    if bad_ret.digest == bad_entry.sha256 {
        return Err(format!(
            "row {}: rejection digest matched proposal digest",
            bad_ret.index
        ));
    }
    cursor.ensure_distinct_effect_digest(&bad_ret)?;
    cursor.emit(Some("bad_val_finish"));

    let c_entry = manifest_entry(&manifest_map, "c102", "b101", 102)?;
    cursor.consume_write_group(&WriteSpec {
        op: 104,
        id: "c102",
        entry: c_entry,
        read_keys: 1,
        mode: WriteMode::Apply,
        labels: WriteLabels {
            val_start: Some("c_val_start"),
            val_finish: Some("c_val_finish"),
            reserve: Some("c_reserve"),
            stage: Some("c_stage"),
            durable: Some("c_durable"),
            publish: Some("c_publish"),
            ret: None,
        },
    })?;

    let y_ans = cursor.expect_pinned_answer(201, y_pin_gen, &y_pin_tip)?;
    if y_ans.digest == y_query_digest {
        return Err(format!(
            "row {}: Y answer digest matched query digest",
            y_ans.index
        ));
    }
    cursor.ensure_distinct_effect_digest(&y_ans)?;
    validate_y_answer_detail(y_ans.detail, y_pin_job, y_pin_gen, a_entry.height)?;
    cursor.emit(Some("y_query_finish"));

    let c_pin_job = cursor.alloc_job();
    let c_pin_gen = cursor.generation;
    let c_query = cursor.expect_same(202, "query", "vout.0")?;
    check_digest(&c_query, y_query_digest)?;
    let c_pin = cursor.expect_same(202, "pin", &c_pin_job.to_string())?;
    check_digest(&c_pin, y_query_digest)?;
    cursor.emit(Some("c_query_start"));

    let c_ans_detail = format!("{c_pin_job}.{c_pin_gen}.absent");
    let c_ans = cursor.expect_same(202, "answer", &c_ans_detail)?;
    if c_ans.digest == y_query_digest || c_ans.digest == y_ans.digest {
        return Err(format!(
            "row {}: fresh absent answer digest not distinct",
            c_ans.index
        ));
    }
    cursor.ensure_distinct_effect_digest(&c_ans)?;
    cursor.emit(Some("c_query_finish"));

    let shutdown = cursor.expect_same(0, "shutdown", "joined")?;
    if shutdown.digest == open.digest {
        return Err(format!(
            "row {}: shutdown digest matched open digest",
            shutdown.index
        ));
    }
    cursor.ensure_distinct_effect_digest(&shutdown)?;

    if cursor.pos != cursor.rows.len() {
        return Err(format!(
            "unconsumed trailing rows: consumed {} of {}",
            cursor.pos,
            cursor.rows.len()
        ));
    }
    Ok(cursor.labels)
}

fn manifest_entry<'a>(
    manifest: &'a HashMap<String, ManifestRow>,
    id: &str,
    parent: &str,
    height: u64,
) -> Result<&'a ManifestRow, String> {
    let entry = manifest
        .get(id)
        .ok_or_else(|| format!("missing manifest entry: {id}"))?;
    if entry.parent != parent || entry.height != height {
        return Err(format!(
            "manifest metadata mismatch for {id}: expected parent={parent} height={height}"
        ));
    }
    Ok(entry)
}

fn check_digest(row: &Row<'_>, expected: &str) -> Result<(), String> {
    if row.digest != expected {
        return Err(format!(
            "row {}: digest mismatch for {}",
            row.index, row.event
        ));
    }
    Ok(())
}

fn validate_y_answer_detail(
    detail: &str,
    pin_job: u64,
    pin_gen: u64,
    expected_height: u64,
) -> Result<(), String> {
    let parts: Vec<&str> = detail.split('.').collect();
    if parts.len() != 6 {
        return Err(format!("invalid Y answer detail: {detail}"));
    }
    if parse_u64_strict(parts[0])? != pin_job {
        return Err(format!("Y answer job mismatch: {detail}"));
    }
    if parse_u64_strict(parts[1])? != pin_gen {
        return Err(format!("Y answer generation mismatch: {detail}"));
    }
    let value = parse_u64_strict(parts[2])?;
    if value != 4_999_999_000 {
        return Err(format!("Y answer value out of range: {detail}"));
    }
    if parse_u64_strict(parts[3])? != expected_height {
        return Err(format!("Y answer height mismatch: {detail}"));
    }
    if parts[4] != "0" {
        return Err(format!("Y answer coinbase flag mismatch: {detail}"));
    }
    if parts[5] != "51" {
        return Err(format!("Y answer script tag invalid: {detail}"));
    }
    Ok(())
}

fn parse_manifest(manifest: &str) -> Result<HashMap<String, ManifestRow>, String> {
    let actual_sha = sha256_hex(manifest.as_bytes());
    if actual_sha != MANIFEST_SHA256 {
        return Err(format!(
            "manifest sha256 mismatch: expected {MANIFEST_SHA256}, got {actual_sha}"
        ));
    }
    if manifest.contains('\r') || !manifest.is_ascii() {
        return Err("manifest must be ASCII LF".to_string());
    }
    let body = manifest.strip_suffix('\n').unwrap_or(manifest);
    if body.is_empty() || body.ends_with('\n') {
        return Err("manifest has empty lines".to_string());
    }
    let mut rows = HashMap::with_capacity(EXPECTED_MANIFEST_IDS);
    for (idx, line) in body.split('\n').enumerate() {
        if idx == 0 && line.starts_with("id\t") {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() != 9 {
            return Err(format!(
                "manifest line {} expected 9 columns, got {}",
                idx + 1,
                cols.len()
            ));
        }
        let id = cols[0];
        let parent = cols[1];
        let sha256 = cols[2];
        let status = cols[3];
        let height = parse_u64_strict(cols[4])?;
        let tip_display = cols[5];
        let chainwork = cols[6];
        let coins_file = cols[7];
        let coins_sha256 = cols[8];
        if !is_token(id)
            || !is_token(parent)
            || !is_hex64(sha256)
            || !is_token(status)
            || !is_hex64(chainwork)
            || !is_token(coins_file)
            || (coins_sha256 != "-" && !is_hex64(coins_sha256))
        {
            return Err(format!("invalid manifest record at line {}", idx + 1));
        }
        let tip_internal = reverse_hex_bytes(tip_display)?;
        let entry = ManifestRow {
            parent: parent.to_string(),
            sha256: sha256.to_string(),
            status: status.to_string(),
            height,
            tip_internal,
        };
        if rows.insert(id.to_string(), entry).is_some() {
            return Err(format!("duplicate manifest id: {id}"));
        }
    }
    if rows.len() != EXPECTED_MANIFEST_IDS {
        return Err(format!(
            "manifest expected {EXPECTED_MANIFEST_IDS} unique ids, got {}",
            rows.len()
        ));
    }
    Ok(rows)
}

fn parse_trace(trace: &str) -> Result<Vec<Row<'_>>, String> {
    if trace.contains('\r') || !trace.is_ascii() {
        return Err("trace must be ASCII LF".to_string());
    }
    let body = trace.strip_suffix('\n').unwrap_or(trace);
    if body.is_empty() || body.ends_with('\n') {
        return Err("trace has empty lines".to_string());
    }
    let mut rows = Vec::with_capacity(EXPECTED_ROWS);
    for (idx, line) in body.split('\n').enumerate() {
        rows.push(parse_row(line, (idx + 1) as u64)?);
    }
    if rows.len() != EXPECTED_ROWS {
        return Err(format!(
            "trace expected {EXPECTED_ROWS} rows, got {}",
            rows.len()
        ));
    }
    Ok(rows)
}

fn parse_row(line: &str, expected_index: u64) -> Result<Row<'_>, String> {
    let cols: Vec<&str> = line.split('\t').collect();
    if cols.len() != 10 {
        return Err(format!(
            "row {expected_index}: expected 10 columns, got {}",
            cols.len()
        ));
    }
    let index = parse_u64_strict(cols[0])?;
    if index != expected_index {
        return Err(format!("row {expected_index}: index mismatch, got {index}"));
    }
    let op = parse_u64_strict(cols[1])?;
    let event = cols[2];
    if !is_known_event(event) {
        return Err(format!("row {index}: unknown event {event}"));
    }
    let digest = cols[3];
    if !is_hex64(digest) || digest == ZERO_HASH {
        return Err(format!("row {index}: invalid digest {digest}"));
    }
    let pre_gen = parse_u64_strict(cols[4])?;
    let pre_tip = cols[5];
    if !is_hex64(pre_tip) {
        return Err(format!("row {index}: invalid pre-tip {pre_tip}"));
    }
    let post_gen = parse_u64_strict(cols[6])?;
    let post_tip = cols[7];
    if !is_hex64(post_tip) {
        return Err(format!("row {index}: invalid post-tip {post_tip}"));
    }
    if cols[8] != PROFILE {
        return Err(format!("row {index}: invalid profile {}", cols[8]));
    }
    let detail = cols[9];
    if !is_token(detail) {
        return Err(format!("row {index}: invalid detail"));
    }
    Ok(Row {
        index,
        op,
        event,
        digest,
        pre_gen,
        pre_tip,
        post_gen,
        post_tip,
        detail,
    })
}

fn is_known_event(event: &str) -> bool {
    matches!(
        event,
        "open"
            | "invoke"
            | "validate"
            | "validated-step"
            | "read"
            | "read-complete"
            | "reserve"
            | "reserved"
            | "apply"
            | "catalog"
            | "durable"
            | "publish"
            | "return"
            | "query"
            | "pin"
            | "answer"
            | "shutdown"
    )
}

fn parse_u64_strict(s: &str) -> Result<u64, String> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("invalid decimal integer: {s}"));
    }
    if s.len() > 1 && s.starts_with('0') {
        return Err(format!("non-canonical leading zero: {s}"));
    }
    s.parse::<u64>()
        .map_err(|e| format!("u64 overflow for {s}: {e}"))
}

fn is_token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic())
}

fn is_lower_hex(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && is_lower_hex(s)
}

fn reverse_hex_bytes(hex: &str) -> Result<String, String> {
    if !is_hex64(hex) {
        return Err(format!("invalid 32-byte lowercase hex: {hex}"));
    }
    let bytes = hex.as_bytes();
    let mut out = String::with_capacity(64);
    for i in (0..64).step_by(2).rev() {
        out.push(bytes[i] as char);
        out.push(bytes[i + 1] as char);
    }
    Ok(out)
}

fn sha256_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}
