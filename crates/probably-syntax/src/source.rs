//! Byte-native source handling and deterministic directory discovery.
//!
//! A `SourceFile` never requires UTF-8.  Textual views are produced lossily and
//! are only used for diagnostics and structural heuristics.

use crate::diagnostic::Warning;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Hard limits applied while discovering and reading inputs.  These are
/// resource bounds, not source validity rules.
#[derive(Clone, Debug)]
pub struct DiscoveryLimits {
    pub max_files: usize,
    pub max_file_bytes: usize,
    pub max_total_bytes: usize,
}

impl Default for DiscoveryLimits {
    fn default() -> Self {
        Self {
            max_files: 4096,
            max_file_bytes: 64 * 1024 * 1024,
            max_total_bytes: 256 * 1024 * 1024,
        }
    }
}

/// One compilation unit.  `bytes` may be a truncated prefix when the file is
/// larger than `max_file_bytes`; `reported_size` always records the true size.
#[derive(Clone, Debug)]
pub struct SourceFile {
    /// Path as supplied by the user / discovery.  `None` for stdin-like input.
    pub path: Option<PathBuf>,
    /// Stable, slash-separated display name.
    pub display_name: String,
    pub bytes: Vec<u8>,
    pub reported_size: u64,
    pub truncated: bool,
}

impl SourceFile {
    pub fn from_bytes(name: impl Into<String>, bytes: Vec<u8>) -> Self {
        let reported_size = bytes.len() as u64;
        Self {
            path: None,
            display_name: name.into(),
            bytes,
            reported_size,
            truncated: false,
        }
    }

    pub fn read_limited(
        path: &Path,
        display_name: String,
        limits: &DiscoveryLimits,
    ) -> std::io::Result<Self> {
        let meta = fs::metadata(path)?;
        if !meta.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "input is not a regular file",
            ));
        }
        let reported_size = meta.len();
        let take = (limits.max_file_bytes as u64).min(reported_size);
        let mut file = fs::File::open(path)?;
        let mut buf = Vec::with_capacity(take as usize + 1);
        let mut limited = file.by_ref().take(take + 1);
        limited.read_to_end(&mut buf)?;
        let truncated = buf.len() as u64 > take || reported_size > take;
        if buf.len() as u64 > take {
            buf.truncate(take as usize);
        }
        Ok(Self {
            path: Some(path.to_path_buf()),
            display_name,
            bytes: buf,
            reported_size,
            truncated,
        })
    }

    /// Lossy textual view.  Invalid bytes become U+FFFD for display only.
    pub fn text_lossy(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }

    pub fn is_probably_text(&self) -> bool {
        probably_text(&self.bytes)
    }

    pub fn span_text(&self, span: crate::diagnostic::Span) -> String {
        let start = span.start.min(self.bytes.len());
        let end = span.end.min(self.bytes.len()).max(start);
        String::from_utf8_lossy(&self.bytes[start..end]).into_owned()
    }
}

/// Heuristic: mostly printable ASCII or valid UTF-8 with few control bytes.
pub fn probably_text(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return true;
    }
    let sample_len = bytes.len().min(8192);
    let sample = &bytes[..sample_len];
    if std::str::from_utf8(sample).is_ok() {
        let mut control = 0usize;
        for &b in sample {
            if b < 0x09 || (b > 0x0d && b < 0x20) || b == 0x7f {
                control += 1;
            }
        }
        return control * 20 <= sample.len();
    }
    let printable = sample
        .iter()
        .filter(|&&b| b == b'\n' || b == b'\r' || b == b'\t' || (0x20..=0x7e).contains(&b))
        .count();
    printable * 100 >= sample.len() * 85
}

/// A discovered input entry.
#[derive(Clone, Debug)]
pub struct Discovered {
    pub file: SourceFile,
    pub relative: String,
}

/// Discover regular files deterministically.
///
/// Directories are walked in lexical order.  Symbolic links are never followed
/// and special files are skipped.  If `root` is a file, it is the only unit.
pub fn discover(
    root: &Path,
    limits: &DiscoveryLimits,
) -> std::io::Result<(Vec<Discovered>, Vec<Warning>)> {
    let mut warnings = Vec::new();
    let mut out = Vec::new();
    let root_meta = fs::metadata(root)?;
    if root_meta.is_file() {
        let name = root
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "input".to_string());
        let file = SourceFile::read_limited(root, name, limits)?;
        out.push(Discovered {
            relative: file.display_name.clone(),
            file,
        });
        return Ok((out, warnings));
    }
    if !root_meta.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "input is neither a regular file nor a directory",
        ));
    }

    let mut stack = vec![(root.to_path_buf(), String::new())];
    let mut total_bytes = 0u64;
    while let Some((dir, prefix)) = stack.pop() {
        let mut entries: Vec<_> = fs::read_dir(&dir)?.collect::<Result<Vec<_>, _>>()?;
        entries.sort_by_key(|a| a.file_name());
        // Reverse so lexical order is preserved when pushed onto the stack.
        for entry in entries.into_iter().rev() {
            if out.len() >= limits.max_files {
                warnings.push(Warning::new(
                    format!(
                        "file limit ({}) reached; remaining entries ignored",
                        limits.max_files
                    ),
                    crate::diagnostic::Span::empty(0),
                ));
                return Ok((out, warnings));
            }
            let path = entry.path();
            let rel = if prefix.is_empty() {
                entry.file_name().to_string_lossy().into_owned()
            } else {
                format!("{}/{}", prefix, entry.file_name().to_string_lossy())
            };
            let meta = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(e) => {
                    warnings.push(Warning::new(
                        format!("could not inspect {}: {e}", rel),
                        crate::diagnostic::Span::empty(0),
                    ));
                    continue;
                }
            };
            let ft = meta.file_type();
            if ft.is_symlink() {
                warnings.push(Warning::new(
                    format!("ignored symbolic link {rel}"),
                    crate::diagnostic::Span::empty(0),
                ));
                continue;
            }
            if ft.is_dir() {
                stack.push((path, rel));
                continue;
            }
            if !ft.is_file() {
                warnings.push(Warning::new(
                    format!("ignored non-regular file {rel}"),
                    crate::diagnostic::Span::empty(0),
                ));
                continue;
            }
            if total_bytes.saturating_add(meta.len()) > limits.max_total_bytes as u64 {
                warnings.push(Warning::new(
                    format!("total byte limit reached; {rel} and later files ignored"),
                    crate::diagnostic::Span::empty(0),
                ));
                return Ok((out, warnings));
            }
            total_bytes = total_bytes.saturating_add(meta.len());
            match SourceFile::read_limited(&path, rel.clone(), limits) {
                Ok(file) => {
                    if file.truncated {
                        warnings.push(Warning::new(
                            format!(
                                "{} is {} bytes; analysed the first {} bytes",
                                rel,
                                file.reported_size,
                                file.bytes.len()
                            ),
                            crate::diagnostic::Span::empty(0),
                        ));
                    }
                    out.push(Discovered {
                        file,
                        relative: rel,
                    });
                }
                Err(e) => warnings.push(Warning::new(
                    format!("could not read {rel}: {e}"),
                    crate::diagnostic::Span::empty(0),
                )),
            }
        }
    }
    out.sort_by(|a, b| a.relative.cmp(&b.relative));
    Ok((out, warnings))
}

/// A stable identifier-safe form of a relative path, used for synthesized names.
pub fn sanitize_name(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "file".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_heuristic() {
        assert!(probably_text(b"fn main() {}"));
        assert!(!probably_text(&[0, 1, 2, 3, 4, 5, 6, 7]));
    }

    #[test]
    fn sanitizes() {
        assert_eq!(sanitize_name("a.b/c d"), "a_b_c_d");
    }
}
