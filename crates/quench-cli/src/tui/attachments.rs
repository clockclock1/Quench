//! Drag-and-drop file/image path parsing and inline image encoding for the TUI.
//!
//! Mirrors the desktop composer's attachment contract:
//! - Supported still images within payload limits are encoded as `data:<mime>;base64,...`
//!   URLs and forwarded in `UserCommand::SendMessage { images }`.
//! - Non-image files, directories, oversized/animated images, and images beyond
//!   [`MAX_PENDING_IMAGES`] are attached by path using the same `[Attached files]` block
//!   format as `quench-ui`.

use std::io::{Cursor, Read as _};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use quench_core::WorkspaceRoot;

/// Largest encoded image payload accepted per image (5 MiB raw ≈ 6.7 MiB base64).
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
/// Maximum raw source bytes read from clipboard/disk before normalization (e.g. 4K BMP/DIB).
pub const MAX_IMAGE_IMPORT_BYTES: usize = 129 * 1024 * 1024;
const MAX_IMAGE_IMPORT_PIXELS: u64 = 32 * 1024 * 1024;
const MAX_IMAGE_IMPORT_AXIS: u32 = 16_384;
const MAX_IMAGE_PIXELS: u64 = 16_777_216;
const MAX_IMAGE_EDGE: u32 = 2048;
const SINGLE_IMAGE_TARGET_BYTES: usize = 750 * 1024;
/// Maximum number of inline vision images attached to one TUI prompt.
pub const MAX_PENDING_IMAGES: usize = 10;

/// One encoded image waiting in the TUI composer.
#[derive(Debug, Clone)]
pub struct AttachedImage {
    /// Short display label (filename or `image-1.png`).
    pub label: String,
    /// `data:<mime>;base64,...` URL sent to the provider.
    pub data_url: String,
    /// Raw encoded image payload size in bytes (for chip display).
    pub byte_len: usize,
}

/// Result of resolving a batch of dropped/pasted filesystem paths.
#[derive(Debug, Default)]
pub struct PreparedAttachments {
    pub images: Vec<AttachedImage>,
    pub files: Vec<String>,
    pub rejected: usize,
}

struct ImagePayload {
    bytes: Vec<u8>,
    limit: usize,
}

impl std::io::Write for ImagePayload {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(std::io::Error::other("image exceeds payload limit"));
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn data_url(mime: &str, data: &[u8]) -> (String, usize) {
    (
        format!("data:{mime};base64,{}", BASE64.encode(data)),
        data.len(),
    )
}

fn bounded_png_limit(image: &image::DynamicImage, limit: usize) -> Option<(String, usize)> {
    use image::{ImageEncoder as _, codecs::png::PngEncoder};
    let mut payload = ImagePayload {
        bytes: Vec::new(),
        limit,
    };
    PngEncoder::new(&mut payload)
        .write_image(
            image.as_bytes(),
            image.width(),
            image.height(),
            image.color().into(),
        )
        .ok()?;
    Some(data_url("image/png", &payload.bytes))
}

fn bounded_jpeg_limit(
    image: &image::DynamicImage,
    quality: u8,
    limit: usize,
) -> Option<(String, usize)> {
    use image::{ImageEncoder as _, codecs::jpeg::JpegEncoder};
    let mut payload = ImagePayload {
        bytes: Vec::new(),
        limit,
    };
    JpegEncoder::new_with_quality(&mut payload, quality)
        .write_image(
            image.as_bytes(),
            image.width(),
            image.height(),
            image.color().into(),
        )
        .ok()?;
    Some(data_url("image/jpeg", &payload.bytes))
}

/// Validates, normalizes, and encodes raw image bytes into `(data_url, encoded_byte_len)`.
///
/// Never trusts filename extensions or clipboard labels; rejects animated GIFs,
/// unsupported formats, and corrupt/oversized inputs.
pub fn encode_image_data_url(bytes: &[u8]) -> Option<(String, usize)> {
    use image::{AnimationDecoder as _, DynamicImage, ImageFormat as F, ImageReader, Limits};
    if bytes.is_empty() || bytes.len() > MAX_IMAGE_IMPORT_BYTES {
        return None;
    }
    let format = image::guess_format(bytes).ok()?;
    let native_mime = match format {
        F::Png => Some("image/png"),
        F::Jpeg => Some("image/jpeg"),
        F::WebP => Some("image/webp"),
        F::Bmp | F::Gif => None,
        _ => return None,
    };
    let reader = || ImageReader::with_format(Cursor::new(bytes), format);
    let (w, h) = reader().into_dimensions().ok()?;
    let pixels = u64::from(w) * u64::from(h);
    if w == 0
        || h == 0
        || w > MAX_IMAGE_IMPORT_AXIS
        || h > MAX_IMAGE_IMPORT_AXIS
        || pixels > MAX_IMAGE_IMPORT_PIXELS
    {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_IMPORT_AXIS);
    limits.max_image_height = Some(MAX_IMAGE_IMPORT_AXIS);
    limits.max_alloc = Some(256 * 1024 * 1024);

    let orientation = {
        use image::ImageDecoder as _;
        reader()
            .into_decoder()
            .ok()
            .and_then(|mut decoder| {
                let _ = decoder.set_limits(limits.clone());
                decoder.orientation().ok()
            })
            .unwrap_or(image::metadata::Orientation::NoTransforms)
    };
    let mut source = reader();
    source.limits(limits.clone());
    let mut decoded = source.decode().ok()?;

    if format == F::Gif {
        use image::ImageDecoder as _;
        let mut decoder = image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).ok()?;
        decoder.set_limits(limits).ok()?;
        if decoder.into_frames().nth(1).is_some() {
            return None;
        }
    }

    let needs_orient = orientation != image::metadata::Orientation::NoTransforms;
    if let Some(mime) = native_mime
        && !needs_orient
        && bytes.len() <= SINGLE_IMAGE_TARGET_BYTES
        && w <= MAX_IMAGE_EDGE
        && h <= MAX_IMAGE_EDGE
        && pixels <= MAX_IMAGE_PIXELS
    {
        return Some(data_url(mime, bytes));
    }

    if needs_orient {
        decoded.apply_orientation(orientation);
    }

    let mut image = if decoded.color().has_alpha() {
        let rgba = decoded.into_rgba8();
        if rgba.pixels().any(|p| p.0[3] != 255) {
            DynamicImage::ImageRgba8(rgba)
        } else {
            DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(rgba).into_rgb8())
        }
    } else {
        DynamicImage::ImageRgb8(decoded.into_rgb8())
    };
    let opaque = !image.color().has_alpha();

    let max_dim = image.width().max(image.height());
    if max_dim > MAX_IMAGE_EDGE {
        let scale = f64::from(MAX_IMAGE_EDGE) / f64::from(max_dim);
        let (nw, nh) = (
            (f64::from(image.width()) * scale).round().max(1.0) as u32,
            (f64::from(image.height()) * scale).round().max(1.0) as u32,
        );
        image = image.resize_exact(nw, nh, image::imageops::FilterType::Lanczos3);
    } else if pixels > MAX_IMAGE_PIXELS {
        let scale = (MAX_IMAGE_PIXELS as f64 / pixels as f64).sqrt();
        let (nw, nh) = (
            (f64::from(image.width()) * scale).floor().max(1.0) as u32,
            (f64::from(image.height()) * scale).floor().max(1.0) as u32,
        );
        image = image.resize_exact(nw, nh, image::imageops::FilterType::Lanczos3);
    }

    if (!opaque || !matches!(format, F::Jpeg | F::WebP))
        && let Some(encoded) = bounded_png_limit(&image, SINGLE_IMAGE_TARGET_BYTES)
    {
        return Some(encoded);
    }
    if opaque {
        for _ in 0..6 {
            for quality in [85, 78, 70] {
                if let Some(encoded) =
                    bounded_jpeg_limit(&image, quality, SINGLE_IMAGE_TARGET_BYTES)
                {
                    return Some(encoded);
                }
            }
            let (cw, ch) = (image.width(), image.height());
            if cw <= 512 && ch <= 512 {
                break;
            }
            image = image.resize_exact(
                (cw * 3 / 4).max(1),
                (ch * 3 / 4).max(1),
                image::imageops::FilterType::Lanczos3,
            );
        }
    }

    for _ in 0..8 {
        if let Some(encoded) = bounded_png_limit(&image, MAX_IMAGE_BYTES) {
            return Some(encoded);
        }
        if opaque {
            for quality in [90, 82, 72] {
                if let Some(encoded) = bounded_jpeg_limit(&image, quality, MAX_IMAGE_BYTES) {
                    return Some(encoded);
                }
            }
        }
        let (cw, ch) = (image.width(), image.height());
        if cw == 1 && ch == 1 {
            break;
        }
        image = image.resize_exact(
            (cw * 3 / 4).max(1),
            (ch * 3 / 4).max(1),
            image::imageops::FilterType::Lanczos3,
        );
    }
    None
}

/// Human-friendly size label for attachment chips, e.g. `128 KB` or `1.4 MB`.
pub fn image_size_label(bytes: usize) -> String {
    const KIB: usize = 1024;
    const MIB: usize = KIB * 1024;
    if bytes >= MIB {
        format!("{:.1} MB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.0} KB", bytes as f64 / KIB as f64)
    } else {
        format!("{bytes} B")
    }
}

/// Removes Windows verbatim prefixes (`\\?\C:\...`, `\\?\UNC\srv\share`) for clean display.
pub fn clean_local_display_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        stripped.to_string()
    } else {
        raw.into_owned()
    }
}

/// Decodes a `file://` URI (handling `%XX` UTF-8 escapes and Windows `/C:/...` roots).
pub fn parse_file_uri(raw: &str) -> Option<PathBuf> {
    let rest = raw.trim().strip_prefix("file://")?;
    // Ignore remote hosts (`file://server/share/...` is rare; handle `file://localhost/...` and `file:///...`).
    let path_part = if let Some(p) = rest.strip_prefix("localhost/") {
        format!("/{p}")
    } else if rest.starts_with('/') {
        rest.to_owned()
    } else {
        return None;
    };
    let bytes = path_part.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            decoded.push(val);
            i += 3;
            continue;
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    let s = String::from_utf8(decoded).ok()?;
    #[cfg(windows)]
    {
        let s = if s.len() >= 3 && s.starts_with('/') && s.as_bytes()[2] == b':' {
            s[1..].replace('/', "\\")
        } else {
            s.replace('/', "\\")
        };
        Some(PathBuf::from(s))
    }
    #[cfg(not(windows))]
    {
        Some(PathBuf::from(s))
    }
}

fn looks_like_filesystem_path(s: &str) -> bool {
    if s.is_empty() || s.contains('\0') {
        return false;
    }
    if s.starts_with("file://") {
        return true;
    }
    if s.starts_with("\\\\") || s.starts_with('/') || s.starts_with("./") || s.starts_with("../") {
        return true;
    }
    if s.starts_with(".\\") || s.starts_with("..\\") {
        return true;
    }
    let bytes = s.as_bytes();
    // Windows drive letter path (`C:\...` or `C:/...`).
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    false
}

/// Tokenizes shell/terminal-pasted path text (quotes, PowerShell `& '...'`, `file://`,
/// newline-separated paths, and Unix backslash-escaped spaces).
fn split_path_tokens(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    // Single-line unquoted path that directly exists on disk (e.g. `C:\Users\Me\my photo.png`).
    if !trimmed.contains('\n')
        && !trimmed.starts_with('"')
        && !trimmed.starts_with('\'')
        && !trimmed.starts_with("& ")
        && looks_like_filesystem_path(trimmed)
        && Path::new(trimmed).exists()
    {
        return vec![trimmed.to_owned()];
    }

    let mut tokens = Vec::new();
    let mut chars = trimmed.chars().peekable();
    while let Some(&ch) = chars.peek() {
        if ch.is_whitespace() {
            chars.next();
            continue;
        }
        // PowerShell drag-and-drop prefixes paths with `& ` before a single/double quoted string.
        if ch == '&' {
            let mut look = chars.clone();
            look.next();
            while look.peek().is_some_and(|c| c.is_whitespace()) {
                look.next();
            }
            if look.peek().is_some_and(|&c| c == '\'' || c == '"') {
                chars.next();
                continue;
            }
        }
        if ch == '"' || ch == '\'' {
            let quote = ch;
            chars.next();
            let mut tok = String::new();
            let mut closed = false;
            while let Some(c) = chars.next() {
                if c == quote {
                    // PowerShell escapes literal single quotes inside '...' as ''.
                    if quote == '\'' && chars.peek() == Some(&'\'') {
                        chars.next();
                        tok.push('\'');
                        continue;
                    }
                    closed = true;
                    break;
                }
                tok.push(c);
            }
            if !closed {
                return Vec::new();
            }
            if !tok.is_empty() {
                tokens.push(tok);
            }
            continue;
        }

        let mut tok = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_whitespace() {
                break;
            }
            #[cfg(not(windows))]
            if c == '\\' {
                chars.next();
                if let Some(esc) = chars.next() {
                    tok.push(esc);
                    continue;
                }
                break;
            }
            tok.push(c);
            chars.next();
        }
        if !tok.is_empty() {
            tokens.push(tok);
        }
    }
    tokens
}

/// Parses pasted/dragged terminal text as filesystem path(s).
///
/// Returns an empty `Vec` unless **every** token looks like a path or `file://` URI
/// AND already exists on disk, preventing normal code snippets or prose from being
/// misclassified as file drops.
pub fn parse_dropped_paths(raw: &str) -> Vec<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Vec::new();
    }
    // Check line-by-line unquoted paths first (e.g. multi-line `file://` or paths with spaces).
    let lines: Vec<&str> = trimmed
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() > 1
        && lines
            .iter()
            .all(|l| looks_like_filesystem_path(l) && !l.starts_with('"') && !l.starts_with('\''))
    {
        let mut out = Vec::with_capacity(lines.len());
        let mut all_exist = true;
        for line in lines {
            let candidate = if line.starts_with("file://") {
                parse_file_uri(line)
            } else {
                Some(PathBuf::from(line))
            };
            match candidate {
                Some(p) if p.exists() => out.push(p),
                _ => {
                    all_exist = false;
                    break;
                }
            }
        }
        if all_exist && !out.is_empty() {
            return out;
        }
    }

    let tokens = split_path_tokens(trimmed);
    if tokens.is_empty() {
        return Vec::new();
    }
    let mut paths = Vec::with_capacity(tokens.len());
    for tok in tokens {
        if !looks_like_filesystem_path(&tok) {
            return Vec::new();
        }
        let path = if tok.starts_with("file://") {
            match parse_file_uri(&tok) {
                Some(p) => p,
                None => return Vec::new(),
            }
        } else {
            PathBuf::from(tok)
        };
        if !path.exists() {
            return Vec::new();
        }
        paths.push(path);
    }
    paths
}

fn read_image_file_bounded(path: &Path) -> Option<(String, usize)> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_IMAGE_IMPORT_BYTES as u64 {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::with_capacity(meta.len().min(4 * 1024 * 1024) as usize);
    (&mut file)
        .take((MAX_IMAGE_IMPORT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_IMAGE_IMPORT_BYTES {
        return None;
    }
    encode_image_data_url(&bytes)
}

fn display_path_for_workspace(root: Option<&WorkspaceRoot>, path: &Path) -> Option<String> {
    if let Some(r) = root
        && let Ok(resolved) = r.resolve_existing(path)
        && let Ok(rel) = resolved.strip_prefix(r.root())
    {
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if !rel_str.is_empty() {
            return Some(rel_str);
        }
    }
    let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    Some(clean_local_display_path(&canon))
}

/// Resolves dropped/pasted paths into inline vision images and `[Attached files]` paths.
pub fn prepare_paths(
    workspace: &Path,
    paths: Vec<PathBuf>,
    existing_image_count: usize,
) -> PreparedAttachments {
    let root = WorkspaceRoot::new(workspace).ok();
    let mut out = PreparedAttachments::default();
    let mut image_slots_used = existing_image_count;

    for path in paths {
        if path.as_os_str().is_empty() || path.to_string_lossy().contains('\0') {
            out.rejected += 1;
            continue;
        }
        let candidate = if path.is_absolute() {
            path
        } else {
            workspace.join(path)
        };
        if !candidate.exists() {
            out.rejected += 1;
            continue;
        }
        // Try inline vision encoding when it's a file and slots remain.
        if candidate.is_file()
            && image_slots_used < MAX_PENDING_IMAGES
            && let Some((url, byte_len)) = read_image_file_bounded(&candidate)
        {
            let label = candidate
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("image")
                .to_owned();
            out.images.push(AttachedImage {
                label,
                data_url: url,
                byte_len,
            });
            image_slots_used += 1;
            continue;
        }
        match display_path_for_workspace(root.as_ref(), &candidate) {
            Some(display) => {
                if !out.files.contains(&display) {
                    out.files.push(display);
                }
            }
            None => out.rejected += 1,
        }
    }
    out
}

/// Appends the `[Attached files]` block using the exact same contract as `quench-ui`.
pub fn format_prompt_with_files(text: &str, files: &[String]) -> String {
    let trimmed = text.trim();
    if files.is_empty() {
        return trimmed.to_owned();
    }
    let mut out = String::new();
    if !trimmed.is_empty() {
        out.push_str(trimmed);
        out.push_str("\n\n");
    }
    out.push_str("[Attached files]\n");
    for (idx, path) in files.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str("- ");
        out.push_str(path);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_png_bytes(rgba: [u8; 4]) -> Vec<u8> {
        use image::{ImageEncoder as _, codecs::png::PngEncoder};
        let mut buf = Vec::new();
        PngEncoder::new(&mut buf)
            .write_image(&rgba, 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        buf
    }

    #[test]
    fn parses_quoted_powershell_unquoted_and_file_uri_drops_only_when_existing() {
        let dir = tempfile::tempdir().unwrap();
        let file_a = dir.path().join("my photo.png");
        let file_b = dir.path().join("notes file.txt");
        std::fs::write(&file_a, tiny_png_bytes([10, 20, 30, 255])).unwrap();
        std::fs::write(&file_b, "hello").unwrap();

        let quoted = format!("\"{}\"", file_a.display());
        assert_eq!(parse_dropped_paths(&quoted), vec![file_a.clone()]);

        let multi = format!("\"{}\" \"{}\"", file_a.display(), file_b.display());
        assert_eq!(
            parse_dropped_paths(&multi),
            vec![file_a.clone(), file_b.clone()]
        );

        let ps = format!("& '{}'", file_a.display());
        assert_eq!(parse_dropped_paths(&ps), vec![file_a.clone()]);

        let unquoted = file_a.to_string_lossy().into_owned();
        assert_eq!(parse_dropped_paths(&unquoted), vec![file_a.clone()]);

        let multiline = format!("{}\n{}", file_a.display(), file_b.display());
        assert_eq!(
            parse_dropped_paths(&multiline),
            vec![file_a.clone(), file_b.clone()]
        );

        let uri = {
            let p = file_a
                .to_string_lossy()
                .replace('\\', "/")
                .replace(' ', "%20");
            if p.starts_with('/') {
                format!("file://{p}")
            } else {
                format!("file:///{p}")
            }
        };
        assert_eq!(parse_dropped_paths(&uri), vec![file_a.clone()]);

        // Normal prose and non-existing paths must NOT be treated as file drops.
        assert!(parse_dropped_paths("hello world").is_empty());
        assert!(parse_dropped_paths("fn main() { println!(\"hi\"); }").is_empty());
        let missing = dir.path().join("does-not-exist.png");
        assert!(parse_dropped_paths(&format!("\"{}\"", missing.display())).is_empty());
    }

    #[test]
    fn prepare_paths_inlines_images_and_relativizes_workspace_files() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir(&ws).unwrap();
        let img = ws.join("shot.png");
        let doc = ws.join("src_doc.txt");
        let ext = dir.path().join("external.log");
        std::fs::write(&img, tiny_png_bytes([255, 0, 0, 255])).unwrap();
        std::fs::write(&doc, "doc body").unwrap();
        std::fs::write(&ext, "external").unwrap();

        let prepared = prepare_paths(&ws, vec![img, doc, ext.clone()], 0);
        assert_eq!(prepared.rejected, 0);
        assert_eq!(prepared.images.len(), 1);
        assert_eq!(prepared.images[0].label, "shot.png");
        assert!(
            prepared.images[0]
                .data_url
                .starts_with("data:image/png;base64,")
        );
        assert_eq!(prepared.files.len(), 2);
        assert_eq!(prepared.files[0], "src_doc.txt");
        assert!(prepared.files[1].ends_with("external.log"));

        let prompt = format_prompt_with_files("Check these", &prepared.files);
        assert!(prompt.starts_with("Check these\n\n[Attached files]\n- src_doc.txt\n- "));
        let files_only = format_prompt_with_files("", &prepared.files);
        assert!(files_only.starts_with("[Attached files]\n- src_doc.txt"));
    }

    #[test]
    fn encode_image_rejects_non_image_bytes() {
        assert!(encode_image_data_url(b"not an image at all").is_none());
        assert!(encode_image_data_url(b"").is_none());
        let (url, len) = encode_image_data_url(&tiny_png_bytes([1, 2, 3, 255])).unwrap();
        assert!(url.starts_with("data:image/png;base64,"));
        assert!(len > 0);
    }
}
