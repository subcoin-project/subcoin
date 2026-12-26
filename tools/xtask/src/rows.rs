//! Checks M4 ledger structure. The caller must authenticate the identities, pins and evidence.

use std::error::Error;

const TEMPLATE: &[u8] = include_bytes!("m4.csv");
const MAX_LEDGER_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Row {
    pub(super) id: String,
    pub(super) owner: String,
    pub(super) reviewer: String,
    pub(super) methods: String,
    pub(super) obligations: String,
    pub(super) evidence_path: String,
    pub(super) evidence_sha256: String,
    pub(super) invalidation_pins: String,
    pub(super) utc: String,
    pub(super) review_utc: String,
}

pub(super) fn checked(
    ledger: &[u8],
    candidate: &str,
    bundle: &str,
) -> Result<Vec<Row>, Box<dyn Error>> {
    if !digest(candidate) || !digest(bundle) {
        return Err("invalid candidate or bundle digest".into());
    }
    let template = records(TEMPLATE)?;
    let mut out = Vec::with_capacity(template.len());
    for (expected, row) in template.iter().zip(records(ledger)?) {
        if !expected.iter().take(5).eq(row.iter().take(5)) {
            return Err(format!("ledger differs from template at {}", &expected[0]).into());
        }
        let [
            id,
            _,
            _,
            obligations,
            method_domain,
            invalidation_pins,
            owner,
            row_candidate,
            row_bundle,
            result,
            utc,
            evidence_path,
            evidence_sha256,
            reviewer,
            review_utc,
            _,
        ] = std::array::from_fn(|i| &row[i]);
        let (methods, _) = method_domain
            .split_once(" | ")
            .ok_or("missing method domain")?;
        if row_candidate != candidate || row_bundle != bundle || result != "PASS" {
            return Err(format!("{id} has no passing result for this candidate and bundle").into());
        }
        if !role_id(owner) || !role_id(reviewer) || owner == reviewer {
            return Err(format!("{id} requires distinct owner and reviewer IDs").into());
        }
        if !timestamp(utc) || !timestamp(review_utc) || review_utc < utc {
            return Err(format!("{id} has invalid result or review time").into());
        }
        if !digest(invalidation_pins)
            || !digest(evidence_sha256)
            || evidence_path.strip_prefix(id) != Some("/index.tsv")
        {
            return Err(format!("{id} has malformed pins or evidence reference").into());
        }
        out.push(Row {
            id: id.to_owned(),
            owner: owner.to_owned(),
            reviewer: reviewer.to_owned(),
            methods: methods.to_owned(),
            obligations: obligations.to_owned(),
            evidence_path: evidence_path.to_owned(),
            evidence_sha256: evidence_sha256.to_owned(),
            invalidation_pins: invalidation_pins.to_owned(),
            utc: utc.to_owned(),
            review_utc: review_utc.to_owned(),
        });
    }
    Ok(out)
}

fn records(bytes: &[u8]) -> Result<Vec<csv::StringRecord>, Box<dyn Error>> {
    if bytes.len() > MAX_LEDGER_BYTES {
        return Err("M4 ledger exceeds 64 KiB".into());
    }
    let text = std::str::from_utf8(bytes)?;
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines = text.split_terminator(eol);
    if lines.next() != std::str::from_utf8(TEMPLATE)?.lines().next() {
        return Err("expected exact M4 header".into());
    }
    // csv skips blank lines and tolerates malformed quotes. Check physical lines first.
    for line in lines {
        if line.is_empty()
            || line
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
            || !valid_quotes(line)
        {
            return Err("invalid M4 ledger framing".into());
        }
    }
    let mut reader = csv::Reader::from_reader(bytes);
    if reader.headers()?.len() != 16 {
        return Err("unexpected M4 column count".into());
    }
    let rows = reader.records().take(13).collect::<Result<Vec<_>, _>>()?;
    if rows.len() != 12 {
        return Err("expected twelve M4 rows".into());
    }
    Ok(rows)
}

fn valid_quotes(line: &str) -> bool {
    let mut bytes = line.bytes().peekable();
    let mut quoted = false;
    let mut start = true;
    while let Some(b) = bytes.next() {
        if b == b'"' {
            if quoted && bytes.next_if_eq(&b'"').is_some() {
                continue;
            }
            if (!quoted && !start) || (quoted && !matches!(bytes.peek(), None | Some(b','))) {
                return false;
            }
            quoted = !quoted;
        }
        start = b == b',';
    }
    !quoted
}

fn digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn role_id(s: &str) -> bool {
    s.len() <= 64
        && s.split(['-', '_']).all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

fn timestamp(s: &str) -> bool {
    let pattern = b"0000-00-00T00:00:00Z";
    if s.len() != pattern.len()
        || !s.bytes().zip(pattern).all(|(b, &p)| {
            if p == b'0' {
                b.is_ascii_digit()
            } else {
                b == p
            }
        })
    {
        return false;
    }
    let value = |range: std::ops::Range<usize>| s[range].parse::<u16>().unwrap_or(u16::MAX);
    let year = value(0..4);
    let leap = year.is_multiple_of(400) || (year.is_multiple_of(4) && !year.is_multiple_of(100));
    let days = match value(5..7) {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => 28 + u16::from(leap),
        _ => return false,
    };
    year > 0
        && (1..=days).contains(&value(8..10))
        && value(11..13) < 24
        && value(14..16) < 60
        && value(17..19) < 60
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHEN: &str = "2024-02-29T23:59:59Z";

    fn fixture() -> String {
        let mut lines = std::str::from_utf8(TEMPLATE).unwrap().lines();
        let mut text = lines.next().unwrap().to_owned();
        for line in lines {
            let id = line.split_once(',').unwrap().0;
            let prefix = line.strip_suffix(",,,,,OPEN,,,,,,").unwrap();
            text.push_str(&format!(
                "\n{prefix},{},run-1,{},{},PASS,{WHEN},{id}/index.tsv,{},check_2,{WHEN},",
                "a".repeat(64),
                "b".repeat(64),
                "c".repeat(64),
                "d".repeat(64)
            ));
        }
        text
    }

    fn parse(text: &str) -> Result<Vec<Row>, Box<dyn Error>> {
        checked(text.as_bytes(), &"b".repeat(64), &"c".repeat(64))
    }

    #[test]
    fn projects_methods_and_preserves_quoted_fields() {
        let text = fixture();
        let rows = parse(&text).unwrap();
        let quoted = format!("{text}\"a, \"\"quoted\"\" note\"\n");
        assert_eq!(parse(&quoted).unwrap(), rows);
        assert_eq!(parse(&quoted.replace('\n', "\r\n")).unwrap(), rows);
        assert_eq!(rows.len(), 12);
        assert_eq!(rows[5].methods, "V T D F");
        assert_eq!(rows[5].obligations, "F1 B1 U1");
        assert_eq!(rows[5].evidence_path, "M4-06/index.tsv");
    }

    #[test]
    fn binds_rows_to_template_candidate_and_reviewer() {
        let text = fixture();
        let lines: Vec<_> = text.lines().collect();
        assert!(parse(&lines[..12].join("\n")).is_err());
        assert!(parse(std::str::from_utf8(TEMPLATE).unwrap()).is_err());
        for (from, to) in [
            (lines[12], lines[1]),
            ("P0 X1", "P0"),
            ("V R |", "V |"),
            ("Result,", "Results,"),
            ("PASS", "FAIL"),
            ("check_2", "run-1"),
            ("run-1", "Run-1"),
            ("check_2", "check__2"),
            ("bbbb", "0bbb"),
            ("cccc", "1ccc"),
            ("aaaa", "AAaa"),
            ("dddd", "Zddd"),
            ("M4-03/index.tsv", "M4-04/index.tsv"),
            ("2024-", "1900-"),
            ("check_2,2024", "check_2,2020"),
        ] {
            assert!(parse(&text.replacen(from, to, 1)).is_err(), "{from}");
        }
    }

    #[test]
    fn rejects_malformed_csv_and_enforces_byte_limit() {
        let text = fixture();
        for suffix in [
            "\n\n", "\r", "\t", ",", "\"", "x\"y", "\"x\"y", "\"a\nb\"", "\u{2028}",
        ] {
            assert!(parse(&format!("{text}{suffix}")).is_err(), "{suffix:?}");
        }
        assert!(parse(&format!("\u{feff}{text}")).is_err());
        assert!(parse(&text.replacen('\n', "\r\n", 1)).is_err());
        let full = text.clone() + &"x".repeat(MAX_LEDGER_BYTES - text.len());
        assert!(parse(&full).is_ok());
        assert!(parse(&(full + "x")).is_err());
    }
}
