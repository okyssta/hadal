//! Image attachments: validate, copy under HADAL_HOME and encode for provider
//! requests. Bytes live on disk; a message only stores the metadata and path,
//! never a base64 blob, so resume and compaction stay cheap.

use std::path::{Path, PathBuf};

use base64::Engine;
use uuid::Uuid;

use crate::config::expand_tilde;
use crate::error::{HadalError, Result};
use crate::model::Attachment;

/// Refuse larger files before reading them into memory.
pub const MAX_IMAGE_BYTES: u64 = 5 * 1024 * 1024;
/// One user message carries at most this many images.
pub const MAX_IMAGES_PER_MESSAGE: usize = 4;

/// Resolve a user-supplied path: strip quotes, expand `~`, join `cwd`.
pub fn resolve_path(cwd: &Path, input: &str) -> PathBuf {
    let mut text = input.trim();
    if text.len() >= 2 {
        let first = text.chars().next().unwrap_or(' ');
        let last = text.chars().last().unwrap_or(' ');
        if (first == '"' && last == '"') || (first == '\'' && last == '\'') {
            text = &text[1..text.len() - 1];
        }
    }
    let text = text.strip_prefix("file://").unwrap_or(text).trim();
    let expanded = expand_tilde(text);
    if expanded.is_absolute() {
        expanded
    } else {
        cwd.join(expanded)
    }
}

pub fn human_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Sniff the real format from magic bytes and cross-check the file extension.
fn sniff(name: &str, bytes: &[u8]) -> Result<(&'static str, String)> {
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let expected = match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    };
    let Some(expected) = expected else {
        return Err(HadalError::Config(format!(
            "'{name}' is not an image (use png, jpg, jpeg, webp or gif)"
        )));
    };
    let actual = if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    };
    let Some(mime) = actual else {
        return Err(HadalError::Config(format!(
            "'{name}' does not contain valid image data"
        )));
    };
    if mime != expected {
        return Err(HadalError::Config(format!(
            "'{name}' has a .{ext} extension but its bytes are {mime}"
        )));
    }
    Ok((mime, ext))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4)
        .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn le16(b: &[u8], at: usize) -> Option<u16> {
    b.get(at..at + 2).map(|s| u16::from_le_bytes([s[0], s[1]]))
}

fn be16(b: &[u8], at: usize) -> Option<u16> {
    b.get(at..at + 2).map(|s| u16::from_be_bytes([s[0], s[1]]))
}

fn le24(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 3)
        .map(|s| (s[0] as u32) | ((s[1] as u32) << 8) | ((s[2] as u32) << 16))
}

fn jpeg_dimensions(b: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2usize;
    while i + 4 <= b.len() {
        if b[i] != 0xFF {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < b.len() && b[j] == 0xFF {
            j += 1;
        }
        let Some(&marker) = b.get(j) else {
            return None;
        };
        if marker == 0xD9 || marker == 0xD8 || (0xD0..=0xD7).contains(&marker) {
            i = j + 1;
            continue;
        }
        let Some(len) = be16(b, j + 1) else {
            return None;
        };
        let len = len as usize;
        if len < 2 {
            return None;
        }
        if matches!(
            marker,
            0xC0 | 0xC1
                | 0xC2
                | 0xC3
                | 0xC5
                | 0xC6
                | 0xC7
                | 0xC9
                | 0xCA
                | 0xCB
                | 0xCD
                | 0xCE
                | 0xCF
        ) {
            let h = be16(b, j + 4)?;
            let w = be16(b, j + 6)?;
            return Some((w as u32, h as u32));
        }
        i = j + 1 + len;
    }
    None
}

fn webp_dimensions(b: &[u8]) -> Option<(u32, u32)> {
    match b.get(12..16) {
        Some(b"VP8X") => {
            let w = le24(b, 24)? + 1;
            let h = le24(b, 27)? + 1;
            Some((w, h))
        }
        Some(b"VP8 ") => {
            if b.get(23..26) != Some(&[0x9D, 0x01, 0x2A]) {
                return None;
            }
            let w = (le16(b, 26)? & 0x3FFF) as u32;
            let h = (le16(b, 28)? & 0x3FFF) as u32;
            Some((w, h))
        }
        Some(b"VP8L") => {
            if b.get(20) != Some(&0x2F) {
                return None;
            }
            let b1 = *b.get(21)? as u32;
            let b2 = *b.get(22)? as u32;
            let b3 = *b.get(23)? as u32;
            let b4 = *b.get(24)? as u32;
            let w = 1 + (((b2 & 0x3F) << 8) | b1);
            let h = 1 + (((b4 & 0x0F) << 10) | (b3 << 2) | ((b2 & 0xC0) >> 6));
            Some((w, h))
        }
        _ => None,
    }
}

fn dimensions(mime: &str, b: &[u8]) -> Option<(u32, u32)> {
    match mime {
        "image/png" => Some((be32(b, 16)?, be32(b, 20)?)),
        "image/gif" => Some((le16(b, 6)? as u32, le16(b, 8)? as u32)),
        "image/jpeg" => jpeg_dimensions(b),
        "image/webp" => webp_dimensions(b),
        _ => None,
    }
}

/// Validate bytes and return the metadata. `display_name` keeps the original
/// filename for the transcript; the on-disk name is generated separately.
pub fn inspect(display_name: &str, bytes: &[u8]) -> Result<(String, String, u32, u32)> {
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err(HadalError::Config(format!(
            "'{display_name}' is {} (max {})",
            human_size(bytes.len() as u64),
            human_size(MAX_IMAGE_BYTES)
        )));
    }
    let (mime, ext) = sniff(display_name, bytes)?;
    let (w, h) = dimensions(mime, bytes).ok_or_else(|| {
        HadalError::Config(format!(
            "'{display_name}' has no readable {ext} dimensions (corrupt header)"
        ))
    })?;
    if w == 0 || h == 0 {
        return Err(HadalError::Config(format!(
            "'{display_name}' has zero width or height"
        )));
    }
    Ok((mime.to_string(), ext.to_string(), w, h))
}

/// Validate an image path and copy it under `<HADAL_HOME>/attachments`.
pub fn ingest(home: &Path, cwd: &Path, input: &str) -> Result<Attachment> {
    let shown = input.trim().trim_matches(['"', '\'']).to_string();
    let path = resolve_path(cwd, input);
    let meta = std::fs::metadata(&path)
        .map_err(|e| HadalError::Config(format!("cannot read '{}': {e}", path.display())))?;
    if !meta.is_file() {
        return Err(HadalError::Config(format!(
            "'{}' is not a file",
            path.display()
        )));
    }
    if meta.len() > MAX_IMAGE_BYTES {
        return Err(HadalError::Config(format!(
            "'{shown}' is {} (max {})",
            human_size(meta.len()),
            human_size(MAX_IMAGE_BYTES)
        )));
    }
    let bytes = std::fs::read(&path)
        .map_err(|e| HadalError::Config(format!("cannot read '{}': {e}", path.display())))?;
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&shown)
        .to_string();
    let (mime, ext, w, h) = inspect(&filename, &bytes)?;
    let dir = home.join("attachments");
    std::fs::create_dir_all(&dir)
        .map_err(|e| HadalError::Config(format!("create attachments dir: {e}")))?;
    let stored = dir.join(format!("{}.{}", Uuid::new_v4(), ext));
    std::fs::write(&stored, &bytes)
        .map_err(|e| HadalError::Config(format!("store attachment: {e}")))?;
    Ok(Attachment {
        path: stored.to_string_lossy().to_string(),
        filename,
        mime_type: mime,
        width: w,
        height: h,
        bytes: bytes.len() as u64,
    })
}

pub fn read_bytes(a: &Attachment) -> Result<Vec<u8>> {
    let bytes = std::fs::read(&a.path).map_err(|e| {
        HadalError::Config(format!(
            "attachment '{}' is missing ({}): {e}",
            a.filename, a.path
        ))
    })?;
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err(HadalError::Config(format!(
            "attachment '{}' is {} (max {})",
            a.filename,
            human_size(bytes.len() as u64),
            human_size(MAX_IMAGE_BYTES)
        )));
    }
    Ok(bytes)
}

pub fn base64_standard(a: &Attachment) -> Result<String> {
    Ok(base64::engine::general_purpose::STANDARD.encode(read_bytes(a)?))
}

pub fn data_url(a: &Attachment) -> Result<String> {
    Ok(format!(
        "data:{};base64,{}",
        a.mime_type,
        base64_standard(a)?
    ))
}

/// Compact transcript label, e.g. `[image 1024x768 214 KB · puffer.png]`.
pub fn placeholder(a: &Attachment) -> String {
    let dims = if a.width > 0 && a.height > 0 {
        format!("{}x{}", a.width, a.height)
    } else {
        "unknown size".into()
    };
    if a.filename.trim().is_empty() {
        format!("[image {dims} {}]", human_size(a.bytes))
    } else {
        format!("[image {dims} {} · {}]", human_size(a.bytes), a.filename)
    }
}

/// Deliberately rough: one token per 750 device pixels, floored at the 85-token
/// low-detail tile and capped at 4k. Providers bill differently; the settings
/// panel labels this an estimate.
pub fn estimate_tokens(a: &Attachment) -> u64 {
    if a.width == 0 || a.height == 0 {
        return 85;
    }
    ((a.width as u64 * a.height as u64) / 750).clamp(85, 4_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG_1X1: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x00,
        0x00,
    ];

    #[test]
    fn inspects_png_dimensions() {
        let (mime, ext, w, h) = inspect("one.png", PNG_1X1).unwrap();
        assert_eq!(
            (mime.as_str(), ext.as_str(), w, h),
            ("image/png", "png", 1, 1)
        );
    }

    #[test]
    fn rejects_extension_mismatch_and_non_images() {
        assert!(inspect("one.jpg", PNG_1X1).is_err());
        assert!(inspect("one.png", b"not an image").is_err());
        assert!(inspect("one.txt", PNG_1X1).is_err());
    }

    #[test]
    fn reads_gif_and_jpeg_headers() {
        let gif = b"GIF89a\x02\x00\x03\x00\x00\x00\x00";
        assert_eq!(inspect("a.gif", gif).unwrap().2, 2);
        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00,
            0x03, 0x00, 0x04, 0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01,
        ];
        let (mime, _, w, h) = inspect("a.jpg", &jpeg).unwrap();
        assert_eq!((mime.as_str(), w, h), ("image/jpeg", 4, 3));
    }

    #[test]
    fn resolves_quoted_spaces_and_tilde() {
        let cwd = Path::new("C:/base");
        assert_eq!(
            resolve_path(cwd, "\"my pics/puffer one.png\""),
            cwd.join("my pics/puffer one.png")
        );
        let tilde = resolve_path(cwd, "~/pics/puffer.png");
        assert!(tilde.is_absolute(), "~ was not expanded: {tilde:?}");
        assert!(tilde.ends_with(Path::new("pics").join("puffer.png")));
        assert!(!tilde.to_string_lossy().starts_with('~'));
    }

    #[test]
    fn placeholder_and_estimate_are_compact() {
        let a = Attachment {
            path: "x".into(),
            filename: "puffer.png".into(),
            mime_type: "image/png".into(),
            width: 1024,
            height: 768,
            bytes: 219_000,
        };
        assert_eq!(placeholder(&a), "[image 1024x768 214 KB · puffer.png]");
        assert_eq!(estimate_tokens(&a), 1048);
    }
}
