//! Structural interpretation of inputs that are not plausible Probably source.
//!
//! The analysis is deterministic and bounded.  It recognizes a handful of
//! container headers, integer progressions, exact periodic data and text
//! statistics, then emits a small canonical Probably program whose output is
//! derived from the input.  Input bytes are sampled and used in real arithmetic
//! at run time; they are never executed and never embedded unused.

use crate::result::{Interpretation, InterpretationKind};
use probably_syntax::probably_text;

#[derive(Clone, Debug)]
pub struct Candidate {
    pub source: String,
    pub kind: InterpretationKind,
    pub interpretation: Interpretation,
}

/// Return deterministic structural candidates in priority order.  The first
/// candidate is the preferred interpretation.  An empty vector means "no
/// structural opinion".
pub fn candidates(bytes: &[u8]) -> Vec<Candidate> {
    candidates_limited(bytes, usize::MAX)
}

/// Like [`candidates`], but inspects at most `max_structural_bytes` bytes for
/// format detection and progression/repetition recognition.  Generated programs
/// still sample the full input deterministically, so their reported size and
/// arithmetic remain faithful to the whole input.
pub fn candidates_limited(bytes: &[u8], max_structural_bytes: usize) -> Vec<Candidate> {
    let mut out = Vec::new();
    if bytes.is_empty() {
        out.push(empty_candidate());
        return out;
    }
    let limit = max_structural_bytes.max(1).min(bytes.len());
    let window = &bytes[..limit];
    if let Some(header) = detect_header(window) {
        out.push(header_candidate(bytes, header));
    }
    let text = probably_text(window);
    if text {
        if let Some(prog) = detect_progression(window) {
            out.push(progression_candidate(&prog));
        }
    }
    if let Some(rep) = detect_repetition(window) {
        out.push(repetition_candidate(bytes, &rep));
    }
    if text {
        out.push(text_candidate(bytes));
    }
    out.push(binary_candidate(bytes));
    out
}

fn empty_candidate() -> Candidate {
    Candidate {
        source: "fn main() {\n    print(\"probably: empty input\")\n}\n".to_string(),
        kind: InterpretationKind::Empty,
        interpretation: Interpretation::new(
            InterpretationKind::Empty,
            100,
            "empty input interpreted as an empty program",
            100,
        )
        .with_evidence(vec!["input length is zero".to_string()]),
    }
}

#[derive(Clone, Debug)]
struct Header {
    format: &'static str,
    width: Option<i64>,
    height: Option<i64>,
    detail: Option<String>,
}

fn be16(b: &[u8], at: usize) -> Option<u16> {
    let s = b.get(at..at + 2)?;
    Some(u16::from_be_bytes([s[0], s[1]]))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at + 4)?;
    Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn le16(b: &[u8], at: usize) -> Option<u16> {
    let s = b.get(at..at + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn detect_header(b: &[u8]) -> Option<Header> {
    if b.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        let width = be32(b, 16).map(i64::from);
        let height = be32(b, 20).map(i64::from);
        return Some(Header {
            format: "png",
            width,
            height,
            detail: Some(format!(
                "bit depth {}, colour type {}",
                b.get(24).copied().unwrap_or(0),
                b.get(25).copied().unwrap_or(0)
            )),
        });
    }
    if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        return Some(Header {
            format: "gif",
            width: le16(b, 6).map(i64::from),
            height: le16(b, 8).map(i64::from),
            detail: None,
        });
    }
    if b.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some(Header {
            format: "jpeg",
            width: jpeg_dimensions(b).map(|(w, _)| i64::from(w)),
            height: jpeg_dimensions(b).map(|(_, h)| i64::from(h)),
            detail: None,
        });
    }
    if b.starts_with(b"%PDF-") {
        let version = b
            .get(5..8)
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .unwrap_or_default();
        return Some(Header {
            format: "pdf",
            width: None,
            height: None,
            detail: Some(format!("version {version}")),
        });
    }
    if b.starts_with(b"PK\x03\x04") || b.starts_with(b"PK\x05\x06") {
        return Some(Header {
            format: "zip",
            width: None,
            height: None,
            detail: Some(format!(
                "{} entry signature(s)",
                count_slice(b, b"PK\x03\x04")
            )),
        });
    }
    if b.starts_with(b"\x7fELF") {
        let class = match b.get(4).copied().unwrap_or(0) {
            1 => "32-bit",
            2 => "64-bit",
            _ => "unknown-class",
        };
        let endian = match b.get(5).copied().unwrap_or(0) {
            1 => "little-endian",
            2 => "big-endian",
            _ => "unknown-endian",
        };
        let machine = if b.get(5) == Some(&2) {
            be16(b, 18)
        } else {
            le16(b, 18)
        };
        return Some(Header {
            format: "elf",
            width: None,
            height: None,
            detail: Some(format!(
                "{class} {endian} machine {}",
                machine.map(i64::from).unwrap_or(0)
            )),
        });
    }
    if b.starts_with(b"BM") {
        return Some(Header {
            format: "bmp",
            width: le32(b, 18).map(|v| i64::from(v as i32)),
            height: le32(b, 22).map(|v| i64::from(v as i32)),
            detail: None,
        });
    }
    if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WAVE") {
        return Some(Header {
            format: "wav",
            width: None,
            height: None,
            detail: Some(format!(
                "{} channel(s), {} Hz",
                le16(b, 22).unwrap_or(0),
                le32(b, 24).unwrap_or(0)
            )),
        });
    }
    if b.starts_with(b"ID3") || b.starts_with(&[0xff, 0xfb]) || b.starts_with(&[0xff, 0xf3]) {
        return Some(Header {
            format: "mp3",
            width: None,
            height: None,
            detail: None,
        });
    }
    None
}

fn jpeg_dimensions(b: &[u8]) -> Option<(u16, u16)> {
    let mut pos = 2usize;
    while pos + 4 <= b.len() {
        if b[pos] != 0xff {
            pos += 1;
            continue;
        }
        let marker = b[pos + 1];
        if matches!(marker, 0xd8 | 0xd9) {
            pos += 2;
            continue;
        }
        let len = usize::from(be16(b, pos + 2)?);
        if matches!(
            marker,
            0xc0 | 0xc1
                | 0xc2
                | 0xc3
                | 0xc5
                | 0xc6
                | 0xc7
                | 0xc9
                | 0xca
                | 0xcb
                | 0xcd
                | 0xce
                | 0xcf
        ) {
            let h = be16(b, pos + 5)?;
            let w = be16(b, pos + 7)?;
            return Some((w, h));
        }
        if len < 2 {
            break;
        }
        pos = pos.saturating_add(2 + len);
    }
    None
}

fn count_slice(haystack: &[u8], needle: &[u8]) -> usize {
    if needle.is_empty() {
        return 0;
    }
    let mut count = 0;
    let mut i = 0;
    while i + needle.len() <= haystack.len() {
        if &haystack[i..i + needle.len()] == needle {
            count += 1;
            i += needle.len();
        } else {
            i += 1;
        }
    }
    count
}

/// Deterministic, evenly spaced sample covering the whole input.
pub fn sample(bytes: &[u8], max: usize) -> Vec<u8> {
    if max == 0 {
        return Vec::new();
    }
    if bytes.len() <= max {
        return bytes.to_vec();
    }
    (0..max)
        .map(|i| bytes[i.saturating_mul(bytes.len()) / max])
        .collect()
}

fn array_literal(bytes: &[u8]) -> String {
    let mut out = String::from("[");
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&b.to_string());
    }
    out.push(']');
    out
}

/// Shared body that turns a byte sample into runtime arithmetic.
fn sampled_stats_program(label: &str, fields: &[(&str, i64)], bytes: &[u8]) -> String {
    let sample = sample(bytes, 64);
    let mut out = String::new();
    out.push_str("fn main() {\n");
    out.push_str(&format!("    print(\"probably: {label}\")\n"));
    for (name, value) in fields {
        out.push_str(&format!("    print(\"{name}\")\n"));
        out.push_str(&format!("    print({value})\n"));
    }
    out.push_str(&format!("    let data = {}\n", array_literal(&sample)));
    out.push_str("    let mut total = 0\n");
    out.push_str("    let mut high = 0\n");
    out.push_str("    for b in data {\n");
    out.push_str("        total += b\n");
    out.push_str("        if b > high {\n");
    out.push_str("            high = b\n");
    out.push_str("        }\n");
    out.push_str("    }\n");
    out.push_str("    print(\"sample sum\")\n");
    out.push_str("    print(total)\n");
    out.push_str("    print(\"sample max\")\n");
    out.push_str("    print(high)\n");
    out.push_str("}\n");
    out
}

fn header_candidate(bytes: &[u8], header: Header) -> Candidate {
    let mut fields: Vec<(&str, i64)> = vec![("size", bytes.len() as i64)];
    if let Some(w) = header.width {
        fields.push(("width", w));
    }
    if let Some(h) = header.height {
        fields.push(("height", h));
    }
    let mut evidence = vec![
        format!("recognized `{}` container signature", header.format),
        format!("input length {} bytes", bytes.len()),
    ];
    if let Some(w) = header.width {
        evidence.push(format!("declared width {w}"));
    }
    if let Some(h) = header.height {
        evidence.push(format!("declared height {h}"));
    }
    if let Some(detail) = &header.detail {
        evidence.push(detail.clone());
    }
    let source = sampled_stats_program(header.format, &fields, bytes);
    let mut interpretation = Interpretation::new(
        InterpretationKind::HeaderStructural,
        92,
        format!(
            "recognized {} container; derived dimensions and byte statistics",
            header.format
        ),
        90,
    )
    .with_evidence(evidence);
    if header.width.is_some() || header.height.is_some() {
        interpretation.confidence = 96;
        interpretation.score = 95;
    }
    Candidate {
        source,
        kind: InterpretationKind::HeaderStructural,
        interpretation,
    }
}

#[derive(Clone, Debug)]
enum ProgressionKind {
    Arithmetic,
    Quadratic,
    Geometric,
}

#[derive(Clone, Debug)]
struct Progression {
    kind: ProgressionKind,
    values: Vec<i64>,
    first: i64,
    step: i64,
    second: i64,
    ratio: i64,
}

fn detect_progression(bytes: &[u8]) -> Option<Progression> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut values = Vec::new();
    let mut it = text.char_indices().peekable();
    while let Some((i, ch)) = it.next() {
        if ch.is_ascii_digit()
            || (ch == '-' && it.peek().map(|(_, c)| c.is_ascii_digit()).unwrap_or(false))
        {
            let start = i;
            let mut end = i + ch.len_utf8();
            while let Some((j, c)) = it.peek().copied() {
                if c.is_ascii_digit() {
                    end = j + 1;
                    it.next();
                } else {
                    break;
                }
            }
            if let Ok(v) = text[start..end].parse::<i64>() {
                values.push(v);
            }
            if values.len() > 64 {
                break;
            }
        }
    }
    if values.len() < 4 {
        return None;
    }
    let n = values.len();
    let d0 = values[1].checked_sub(values[0])?;
    let arithmetic = values
        .windows(2)
        .all(|w| w[1].checked_sub(w[0]) == Some(d0));
    if arithmetic {
        let first = values[0];
        return Some(Progression {
            kind: ProgressionKind::Arithmetic,
            values,
            first,
            step: d0,
            second: 0,
            ratio: 0,
        });
    }
    if n >= 5 {
        let s0 = values[2].checked_sub(values[1])?;
        let second = s0.checked_sub(d0)?;
        let quadratic = {
            let mut ok = true;
            for i in 2..n {
                let first_diff = values[i].checked_sub(values[i - 1]);
                let prev_diff = values[i - 1].checked_sub(values[i - 2]);
                match (first_diff, prev_diff) {
                    (Some(a), Some(b)) if a.checked_sub(b) == Some(second) => {}
                    _ => {
                        ok = false;
                        break;
                    }
                }
            }
            ok
        };
        if quadratic {
            let first = values[0];
            return Some(Progression {
                kind: ProgressionKind::Quadratic,
                values,
                first,
                step: d0,
                second,
                ratio: 0,
            });
        }
    }
    if values[0] != 0 && values[1].checked_rem(values[0]) == Some(0) {
        let ratio = values[1] / values[0];
        if ratio != 0 {
            let geometric = values.windows(2).all(|w| {
                (w[0] as i128)
                    .checked_mul(ratio as i128)
                    .map(|v| v == w[1] as i128)
                    .unwrap_or(false)
            });
            if geometric {
                let first = values[0];
                return Some(Progression {
                    kind: ProgressionKind::Geometric,
                    values,
                    first,
                    step: 0,
                    second: 0,
                    ratio,
                });
            }
        }
    }
    None
}

fn progression_candidate(prog: &Progression) -> Candidate {
    let count = prog.values.len().min(64);
    let source = match prog.kind {
        ProgressionKind::Arithmetic => format!(
            "fn main() {{\n    let mut value = {}\n    let step = {}\n    for i in 0..{} {{\n        print(value)\n        value += step\n    }}\n}}\n",
            prog.first, prog.step, count
        ),
        ProgressionKind::Quadratic => format!(
            "fn main() {{\n    let mut value = {}\n    let mut diff = {}\n    let second = {}\n    for i in 0..{} {{\n        print(value)\n        value += diff\n        diff += second\n    }}\n}}\n",
            prog.first, prog.step, prog.second, count
        ),
        ProgressionKind::Geometric => format!(
            "fn main() {{\n    let mut value = {}\n    let ratio = {}\n    for i in 0..{} {{\n        print(value)\n        value *= ratio\n    }}\n}}\n",
            prog.first, prog.ratio, count
        ),
    };
    let (label, detail, score) = match prog.kind {
        ProgressionKind::Arithmetic => ("arithmetic", format!("step {}", prog.step), 82),
        ProgressionKind::Quadratic => (
            "quadratic",
            format!(
                "first difference {}, second difference {}",
                prog.step, prog.second
            ),
            84,
        ),
        ProgressionKind::Geometric => ("geometric", format!("ratio {}", prog.ratio), 82),
    };
    Candidate {
        source,
        kind: InterpretationKind::ProgressionStructural,
        interpretation: Interpretation::new(
            InterpretationKind::ProgressionStructural,
            84,
            format!(
                "{} progression of {} terms interpreted as arithmetic",
                label,
                prog.values.len()
            ),
            score,
        )
        .with_evidence(vec![
            format!("{} integer tokens", prog.values.len()),
            detail,
            format!("first terms: {}", preview_i64(&prog.values)),
        ]),
    }
}

fn preview_i64(values: &[i64]) -> String {
    values
        .iter()
        .take(8)
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Clone, Debug)]
struct Repetition {
    period: usize,
    repeats: usize,
}

fn minimal_period(data: &[u8]) -> usize {
    let n = data.len();
    if n == 0 {
        return 0;
    }
    let mut pi = vec![0usize; n];
    let mut k = 0usize;
    for i in 1..n {
        while k > 0 && data[i] != data[k] {
            k = pi[k - 1];
        }
        if data[i] == data[k] {
            k += 1;
        }
        pi[i] = k;
    }
    n - pi[n - 1]
}

fn detect_repetition(bytes: &[u8]) -> Option<Repetition> {
    if bytes.len() < 12 {
        return None;
    }
    let window = &bytes[..bytes.len().min(1 << 20)];
    let period = minimal_period(window);
    if period == 0 || period * 3 > window.len() {
        return None;
    }
    let periodic = window
        .iter()
        .enumerate()
        .all(|(i, b)| i < period || window[i - period] == *b);
    if !periodic {
        return None;
    }
    let repeats = bytes.len() / period;
    if repeats < 3 {
        return None;
    }
    Some(Repetition { period, repeats })
}

fn repetition_candidate(bytes: &[u8], rep: &Repetition) -> Candidate {
    let unit = sample(&bytes[..rep.period.min(bytes.len())], 64);
    let source = format!(
        "fn main() {{\n    print(\"probably: periodic\")\n    print(\"period\")\n    print({})\n    print(\"repeats\")\n    print({})\n    let unit = {}\n    let mut total = 0\n    for b in unit {{\n        total += b\n    }}\n    print(\"unit sum\")\n    print(total)\n}}\n",
        rep.period,
        rep.repeats,
        array_literal(&unit)
    );
    Candidate {
        source,
        kind: InterpretationKind::RepetitionStructural,
        interpretation: Interpretation::new(
            InterpretationKind::RepetitionStructural,
            78,
            format!(
                "input repeats a {}-byte unit {} times",
                rep.period, rep.repeats
            ),
            75 + (rep.repeats.min(20) as i64),
        )
        .with_evidence(vec![
            format!("minimal period {} bytes", rep.period),
            format!("complete repeats {}", rep.repeats),
            format!("bytes analysed {}", bytes.len()),
        ]),
    }
}

fn text_candidate(bytes: &[u8]) -> Candidate {
    let text = String::from_utf8_lossy(bytes);
    let lines = if text.is_empty() {
        0
    } else {
        text.bytes().filter(|&b| b == b'\n').count() + usize::from(!text.ends_with('\n'))
    };
    let words = text.split_whitespace().count();
    let chars = text.chars().count();
    let control = text
        .bytes()
        .filter(|&b| (b < 0x20 && !matches!(b, b'\n' | b'\r' | b'\t')) || b == 0x7f)
        .count();
    let source = sampled_stats_program(
        "text",
        &[
            ("bytes", bytes.len() as i64),
            ("lines", lines as i64),
            ("words", words as i64),
            ("characters", chars as i64),
            ("control bytes", control as i64),
        ],
        bytes,
    );
    Candidate {
        source,
        kind: InterpretationKind::TextStructural,
        interpretation: Interpretation::new(
            InterpretationKind::TextStructural,
            55,
            format!(
                "text with {} byte(s), {} line(s), {} word(s); computed byte statistics",
                bytes.len(),
                lines,
                words
            ),
            50,
        )
        .with_evidence(vec![
            "printable/whitespace ratio passed the text heuristic".to_string(),
            format!("{} lines", lines),
            format!("{} words", words),
            format!("{} non-text control bytes", control),
        ]),
    }
}

fn binary_candidate(bytes: &[u8]) -> Candidate {
    let sample = sample(bytes, 128);
    let distinct = {
        let mut seen = [false; 256];
        let mut count = 0;
        for &b in &sample {
            if !seen[b as usize] {
                seen[b as usize] = true;
                count += 1;
            }
        }
        count
    };
    let source = sampled_stats_program(
        "binary",
        &[
            ("bytes", bytes.len() as i64),
            ("sampled bytes", sample.len() as i64),
            ("distinct sampled values", distinct as i64),
        ],
        bytes,
    );
    Candidate {
        source,
        kind: InterpretationKind::BinaryFallback,
        interpretation: Interpretation::new(
            InterpretationKind::BinaryFallback,
            40,
            format!(
                "unrecognized binary input; sampled {} of {} bytes for arithmetic",
                sample.len(),
                bytes.len()
            ),
            30,
        )
        .with_evidence(vec![
            "no known container signature".to_string(),
            "input did not look like canonical Probably".to_string(),
            format!("{} distinct sampled byte values", distinct),
        ]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use probably_syntax::parse;

    fn compiles(candidate: &Candidate) -> bool {
        let parsed = parse(candidate.source.as_bytes());
        !parsed.program.items.is_empty()
    }

    #[test]
    fn png_header_is_recognized() {
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        bytes.extend_from_slice(&[0, 0, 0, 13]);
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&640u32.to_be_bytes());
        bytes.extend_from_slice(&480u32.to_be_bytes());
        bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
        let cs = candidates(&bytes);
        assert_eq!(cs[0].kind, InterpretationKind::HeaderStructural);
        assert!(cs[0].source.contains("640"));
        assert!(cs[0].source.contains("480"));
        assert!(compiles(&cs[0]));
    }

    #[test]
    fn arithmetic_progression() {
        let prog = detect_progression(b"3, 7, 11, 15, 19, 23").unwrap();
        assert!(matches!(prog.kind, ProgressionKind::Arithmetic));
        assert_eq!(prog.step, 4);
    }

    #[test]
    fn quadratic_progression() {
        let prog = detect_progression(b"1 4 9 16 25 36").unwrap();
        assert!(matches!(prog.kind, ProgressionKind::Quadratic));
        assert_eq!(prog.second, 2);
    }

    #[test]
    fn geometric_progression() {
        let prog = detect_progression(b"2 6 18 54 162").unwrap();
        assert!(matches!(prog.kind, ProgressionKind::Geometric));
        assert_eq!(prog.ratio, 3);
    }

    #[test]
    fn repetition_is_found() {
        let bytes = b"abcabcabcabcabcabc";
        let rep = detect_repetition(bytes).unwrap();
        assert_eq!(rep.period, 3);
        assert_eq!(rep.repeats, 6);
    }

    #[test]
    fn every_candidate_is_parseable() {
        let samples: Vec<Vec<u8>> = vec![
            Vec::new(),
            b"hello world".to_vec(),
            b"1 2 4 8 16 32".to_vec(),
            vec![0u8; 100],
            (0..=255).collect(),
            b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec(),
        ];
        for bytes in samples {
            for c in candidates(&bytes) {
                assert!(compiles(&c), "candidate did not parse: {}", c.source);
            }
        }
    }
}
