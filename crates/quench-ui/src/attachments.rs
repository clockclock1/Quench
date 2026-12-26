//! Inline image attachments for the composer.
//!
//! The composer never touches the filesystem on the GPUI thread: a pasted image is already in
//! memory as raw bytes, and an image the user picked from disk is read on a blocking worker. Both
//! paths end as a `data:` URL so the kernel can inline it into the next chat request.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

/// Largest encoded image payload accepted by the provider, in bytes.
/// Base64 inflates a 5 MiB image to roughly 6.7 MiB in the request body.
pub(crate) const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;

/// Clipboard screenshots are often uncompressed BMP/DIB bitmaps. A normal
/// 4K screenshot is ~32 MiB before encoding. Bound the *source* independently
/// from the final payload so a valid image need not be saved to the workspace
/// or manually resized first.
pub(crate) const MAX_IMAGE_IMPORT_BYTES: usize = 129 * 1024 * 1024;
const MAX_IMAGE_IMPORT_PIXELS: u64 = 32 * 1024 * 1024;
const MAX_IMAGE_IMPORT_AXIS: u32 = 16_384;
const MAX_IMAGE_PIXELS: u64 = 16_777_216;
/// Maximum longest edge for normalized vision photos so 4–6 camera photos stay compact
/// (~200–400 KiB each instead of 4–6 MiB raw) and upload quickly without tripping gateway limits.
const MAX_IMAGE_EDGE: u32 = 2048;
/// Soft target for a single encoded image payload (750 KiB raw ≈ 1.0 MiB base64).
/// Transparent PNGs that cannot be lossy-encoded still fall back up to [`MAX_IMAGE_BYTES`].
const SINGLE_IMAGE_TARGET_BYTES: usize = 750 * 1024;

/// File extensions the composer offers in the attach dialog.
pub(crate) const IMAGE_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "webp", "gif", "bmp"];

/// A bounded writer avoids allocating a huge intermediate PNG before checking
/// its size. Once an encoder exceeds the final provider limit, abandon it.
struct ImagePayload {
    bytes: Vec<u8>,
    limit: usize,
}

impl ImagePayload {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
        }
    }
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

fn data_url(mime: &str, data: &[u8]) -> String {
    format!("data:{mime};base64,{}", BASE64.encode(data))
}

fn bounded_png_limit(image: &image::DynamicImage, limit: usize) -> Option<String> {
    use image::{ImageEncoder as _, codecs::png::PngEncoder};
    let mut payload = ImagePayload::new(limit);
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

fn bounded_jpeg_limit(image: &image::DynamicImage, quality: u8, limit: usize) -> Option<String> {
    use image::{ImageEncoder as _, codecs::jpeg::JpegEncoder};
    let mut payload = ImagePayload::new(limit);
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

fn bounded_png(image: &image::DynamicImage) -> Option<String> {
    bounded_png_limit(image, MAX_IMAGE_BYTES)
}

fn bounded_jpeg(image: &image::DynamicImage, quality: u8) -> Option<String> {
    bounded_jpeg_limit(image, quality, MAX_IMAGE_BYTES)
}

/// Validate on a worker, never trusting clipboard labels or filenames. Keep
/// already-compatible small images byte-identical. For large explicit image
/// imports, normalize locally and bound the final encoded bytes/pixels. Prefer
/// lossless PNG; if it cannot fit, use high-quality JPEG for opaque images only
/// (never discard transparency), then reduce dimensions with a bounded loop.
/// Nothing is written to disk or fetched from the network.
pub(crate) fn encode_image_data_url(bytes: &[u8]) -> Option<String> {
    use image::{AnimationDecoder as _, DynamicImage, ImageFormat as F, ImageReader, Limits};
    use std::io::Cursor;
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
    let decoded = source.decode().ok()?;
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

    // Apply EXIF orientation before stripping metadata so phone photos stay upright
    // when viewed by vision models.
    let mut decoded = decoded;
    if needs_orient {
        decoded.apply_orientation(orientation);
    }

    // Avoid taking transparent screenshots through JPEG. Fully opaque RGBA
    // (common in clipboard bitmaps) can be safely encoded without alpha.
    let mut image = if decoded.color().has_alpha() {
        let rgba = decoded.into_rgba8();
        if rgba.pixels().any(|pixel| pixel.0[3] != 255) {
            DynamicImage::ImageRgba8(rgba)
        } else {
            DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(rgba).into_rgb8())
        }
    } else {
        DynamicImage::ImageRgb8(decoded.into_rgb8())
    };
    let opaque = !image.color().has_alpha();

    // Scale oversized photos down to `MAX_IMAGE_EDGE` longest side (keeping exact aspect ratio)
    // so multi-photo prompts stay well within gateway/proxy payload caps.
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

    // Prefer lossless PNG for UI screenshots/BMP/transparent sources when it fits the compact
    // target. For opaque JPEG/WebP photos, stay in JPEG so re-encoding never inflates file size.
    if (!opaque || !matches!(format, F::Jpeg | F::WebP))
        && let Some(url) = bounded_png_limit(&image, SINGLE_IMAGE_TARGET_BYTES)
    {
        return Some(url);
    }
    if opaque {
        for _ in 0..6 {
            for quality in [85, 78, 70] {
                if let Some(url) = bounded_jpeg_limit(&image, quality, SINGLE_IMAGE_TARGET_BYTES) {
                    return Some(url);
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
        if let Some(url) = bounded_png(&image) {
            return Some(url);
        }
        if opaque {
            for quality in [90, 82, 72] {
                if let Some(url) = bounded_jpeg(&image, quality) {
                    return Some(url);
                }
            }
        }
        let (w, h) = (image.width(), image.height());
        if w == 1 && h == 1 {
            break;
        }
        image = image.resize_exact(
            (w * 3 / 4).max(1),
            (h * 3 / 4).max(1),
            image::imageops::FilterType::Lanczos3,
        );
    }
    None
}
/// Human-friendly size for the composer chip, e.g. `1.4 MB`.
pub(crate) fn image_size_label(bytes: usize) -> String {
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

/// Formats a canonicalized local filesystem path for prompt display, removing
/// Windows verbatim prefixes (`\\?\C:\...` -> `C:\...`, `\\?\UNC\srv\share` -> `\\srv\share`).
pub(crate) fn clean_local_display_path(path: &std::path::Path) -> String {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        stripped.to_string()
    } else {
        raw.into_owned()
    }
}

/// Resolves files and folders explicitly dropped, pasted, or picked by the user.
///
/// - Every file type is accepted (documents, archives, media, binaries, unknown extensions,
///   extensionless files, and directories).
/// - Supported images that decode cleanly within payload limits are inlined as vision `data:` URLs.
/// - Non-image files, unsupported/oversized/animated images, images past `MAX_PENDING_IMAGES`,
///   and directories are attached by path: workspace-relative inside the workspace, or the clean
///   absolute local path when dragged/picked from elsewhere on disk.
/// - Non-image external paths are never read here; only existence and display path are resolved.
pub(crate) fn prepare_dropped(
    workspace: &std::path::Path,
    paths: Vec<std::path::PathBuf>,
) -> (Vec<String>, Vec<String>, bool) {
    use quench_core::WorkspaceRoot;
    use std::io::Read as _;
    let root = WorkspaceRoot::new(workspace).ok();
    let mut files = Vec::new();
    let mut images = Vec::new();
    let mut rejected = false;
    for path in paths {
        if path.as_os_str().is_empty() || path.to_string_lossy().contains('\0') {
            rejected = true;
            continue;
        }
        let in_workspace = root.as_ref().and_then(|r| r.resolve_existing(&path).ok());
        if let Some(resolved) = in_workspace {
            if resolved.is_dir() {
                if let Some(root) = &root {
                    let rel = root.display_path(&resolved);
                    if rel == "." || rel.is_empty() {
                        files.push("./".to_string());
                    } else if rel.ends_with('/') || rel.ends_with('\\') {
                        files.push(rel);
                    } else {
                        files.push(format!("{rel}/"));
                    }
                }
                continue;
            }
            if resolved.is_file() {
                let ext = resolved
                    .extension()
                    .and_then(|v| v.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if IMAGE_EXTENSIONS.contains(&ext.as_str())
                    && images.len() < crate::app::MAX_PENDING_IMAGES
                {
                    let mut bytes = Vec::new();
                    let url = std::fs::File::open(&resolved)
                        .and_then(|file| {
                            file.take(MAX_IMAGE_IMPORT_BYTES as u64 + 1)
                                .read_to_end(&mut bytes)
                        })
                        .ok()
                        .and_then(|_| encode_image_data_url(&bytes));
                    if let Some(url) = url {
                        images.push(url);
                        continue;
                    }
                }
                if let Some(root) = &root {
                    files.push(root.display_path(&resolved));
                }
                continue;
            }
            rejected = true;
            continue;
        }

        // External local path explicitly dropped/pasted/picked by the user.
        let Ok(meta) = std::fs::metadata(&path) else {
            rejected = true;
            continue;
        };
        let display_target = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let clean = clean_local_display_path(&display_target);
        if meta.is_dir() {
            if clean.ends_with('/') || clean.ends_with('\\') {
                files.push(clean);
            } else {
                let sep = std::path::MAIN_SEPARATOR;
                files.push(format!("{clean}{sep}"));
            }
            continue;
        }
        if meta.is_file() {
            let ext = path
                .extension()
                .and_then(|v| v.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if IMAGE_EXTENSIONS.contains(&ext.as_str())
                && images.len() < crate::app::MAX_PENDING_IMAGES
                && let Some(parent) = path.parent()
                && let Ok(ext_root) = WorkspaceRoot::new(parent)
                && let Ok(resolved) = ext_root.resolve_existing(&path)
            {
                let mut bytes = Vec::new();
                let url = std::fs::File::open(&resolved)
                    .and_then(|file| {
                        file.take(MAX_IMAGE_IMPORT_BYTES as u64 + 1)
                            .read_to_end(&mut bytes)
                    })
                    .ok()
                    .and_then(|_| encode_image_data_url(&bytes));
                if let Some(url) = url {
                    images.push(url);
                    continue;
                }
            }
            // Attach the exact local path for all other file types (and fallback images).
            files.push(clean);
            continue;
        }
        rejected = true;
    }
    (files, images, rejected)
}

/// Resolve all references inside the active workspace. Explicitly picked external
/// images grant read access only to the selected file under its own parent.
pub(crate) fn prepare(
    workspace: &std::path::Path,
    paths: Vec<std::path::PathBuf>,
    images_only: bool,
) -> (Vec<String>, Vec<String>, bool) {
    use quench_core::WorkspaceRoot;
    use std::io::Read as _;
    let root = WorkspaceRoot::new(workspace).ok();
    let mut files = Vec::new();
    let mut images = Vec::new();
    let mut rejected = false;
    for path in paths {
        let ext = path
            .extension()
            .and_then(|v| v.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let image = IMAGE_EXTENSIONS.contains(&ext.as_str());
        if images_only && !image {
            rejected = true;
            continue;
        }
        let resolved = if image && path.is_absolute() && !path.starts_with(workspace) {
            path.parent()
                .and_then(|parent| WorkspaceRoot::new(parent).ok())
                .and_then(|root| root.resolve_existing(&path).ok())
        } else {
            root.as_ref()
                .and_then(|root| root.resolve_existing(&path).ok())
        };
        let Some(resolved) = resolved.filter(|p| p.is_file()) else {
            rejected = true;
            continue;
        };
        if image {
            if images.len() >= crate::app::MAX_PENDING_IMAGES {
                rejected = true;
                continue;
            }
            let mut bytes = Vec::new();
            let url = std::fs::File::open(resolved)
                .and_then(|file| {
                    file.take(MAX_IMAGE_IMPORT_BYTES as u64 + 1)
                        .read_to_end(&mut bytes)
                })
                .ok()
                .and_then(|_| encode_image_data_url(&bytes));
            if let Some(url) = url {
                images.push(url)
            } else {
                rejected = true
            }
        } else {
            // Use the sandbox's canonical workspace spelling, not the path
            // supplied by the picker (which may be absolute or use aliases).
            if let Some(root) = &root {
                files.push(root.display_path(&resolved));
            } else {
                rejected = true;
            }
        }
    }
    (files, images, rejected)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(format: image::ImageFormat) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 1)
            .write_to(&mut out, format)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn preserves_real_bytes_and_normalizes_portable_formats() {
        use image::ImageFormat::*;
        for (format, mime) in [
            (Png, "png"),
            (Jpeg, "jpeg"),
            (WebP, "webp"),
            (Bmp, "png"),
            (Gif, "png"),
        ] {
            let bytes = sample(format);
            let url = encode_image_data_url(&bytes).unwrap();
            let payload = url
                .strip_prefix(&format!("data:image/{mime};base64,"))
                .unwrap();
            let decoded = BASE64.decode(payload).unwrap();
            assert_eq!(image::load_from_memory(&decoded).unwrap().width(), 2);
            if !matches!(format, Bmp | Gif) {
                assert_eq!(decoded, bytes);
            }
        }
    }

    fn decoded_payload(url: &str) -> (String, Vec<u8>, image::DynamicImage) {
        let (prefix, payload) = url.split_once(',').unwrap();
        let bytes = BASE64.decode(payload).unwrap();
        assert!(bytes.len() <= MAX_IMAGE_BYTES);
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert!(u64::from(decoded.width()) * u64::from(decoded.height()) <= MAX_IMAGE_PIXELS);
        (prefix.to_owned(), bytes, decoded)
    }

    /// A Windows screenshot is usually delivered as a large uncompressed DIB/
    /// BMP even when the eventual PNG is quite small.
    fn screenshot_bmp() -> Vec<u8> {
        let image = image::RgbImage::from_fn(1920, 1080, |x, y| {
            image::Rgb([(x / 32) as u8, (y / 32) as u8, 160])
        });
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut out, image::ImageFormat::Bmp)
            .unwrap();
        assert!(out.get_ref().len() > MAX_IMAGE_BYTES);
        out.into_inner()
    }

    #[test]
    fn full_hd_clipboard_bitmap_imports_as_lossless_png_without_workspace() {
        let bytes = screenshot_bmp();
        let (prefix, _, decoded) = decoded_payload(&encode_image_data_url(&bytes).unwrap());
        assert_eq!(prefix, "data:image/png;base64");
        assert_eq!((decoded.width(), decoded.height()), (1920, 1080));
        assert_eq!(decoded.to_rgb8().get_pixel(832, 416).0, [26, 13, 160]);
    }

    #[test]
    fn high_entropy_large_image_is_encoded_inside_provider_budget() {
        let mut seed = 0x517c_c1b7u32;
        let mut raw = vec![0u8; 2048 * 1024 * 3];
        for byte in &mut raw {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *byte = seed as u8;
        }
        let image = image::RgbImage::from_raw(2048, 1024, raw).unwrap();
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        assert!(out.get_ref().len() > MAX_IMAGE_BYTES);
        let (_, _, decoded) = decoded_payload(&encode_image_data_url(out.get_ref()).unwrap());
        assert!(decoded.width() <= 2048 && decoded.height() <= 1024);
        assert_eq!(decoded.width() / decoded.height(), 2);
    }

    #[test]
    fn screenshot_above_provider_pixel_limit_is_resized_without_manual_preparation() {
        let mut out = std::io::Cursor::new(Vec::new());
        let screenshot = image::DynamicImage::new_rgb8(5000, 3400);
        assert!(u64::from(screenshot.width()) * u64::from(screenshot.height()) > MAX_IMAGE_PIXELS);
        screenshot
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        let (_, _, decoded) = decoded_payload(&encode_image_data_url(out.get_ref()).unwrap());
        assert!(decoded.width() < 5000 && decoded.height() < 3400);
        assert!(
            (f64::from(decoded.width()) / f64::from(decoded.height()) - 5000. / 3400.).abs()
                < 0.002
        );
    }

    #[test]
    fn high_resolution_phone_photo_is_downscaled_for_multi_image_requests() {
        // 4000x3000 noisy RGB image compressed as JPEG simulates a real phone photo (~2–4 MiB).
        let mut seed = 0x9e37_79b9u32;
        let mut raw = vec![0u8; 3200 * 2400 * 3];
        for byte in &mut raw {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *byte = seed as u8;
        }
        let image = image::RgbImage::from_raw(3200, 2400, raw).unwrap();
        let mut out = std::io::Cursor::new(Vec::new());
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90)
            .encode_image(&image::DynamicImage::ImageRgb8(image))
            .unwrap();
        let (prefix, bytes, decoded) =
            decoded_payload(&encode_image_data_url(out.get_ref()).unwrap());
        assert_eq!(prefix, "data:image/jpeg;base64");
        assert!(decoded.width() <= MAX_IMAGE_EDGE && decoded.height() <= MAX_IMAGE_EDGE);
        assert!(bytes.len() <= SINGLE_IMAGE_TARGET_BYTES);
    }

    #[test]
    fn oversized_transparent_png_does_not_lose_alpha_to_jpeg_fallback() {
        let mut seed = 0x8129_7a43u32;
        let mut raw = vec![0u8; 1800 * 1000 * 4];
        for byte in &mut raw {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *byte = seed as u8;
        }
        let image = image::RgbaImage::from_raw(1800, 1000, raw).unwrap();
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        assert!(out.get_ref().len() > MAX_IMAGE_BYTES);
        let (prefix, _, decoded) = decoded_payload(&encode_image_data_url(out.get_ref()).unwrap());
        assert_eq!(prefix, "data:image/png;base64");
        assert!(decoded.color().has_alpha());
        assert!(decoded.to_rgba8().pixels().any(|pixel| pixel.0[3] != 255));
    }
    #[test]
    fn explicit_external_bitmap_import_does_not_relax_non_image_file_scope() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let screenshot = dir.path().join("external-screenshot.bmp");
        let note = workspace.join("note.txt");
        let external = dir.path().join("private.txt");
        std::fs::write(&screenshot, screenshot_bmp()).unwrap();
        std::fs::write(&note, "workspace reference").unwrap();
        std::fs::write(&external, "not authorized as a workspace reference").unwrap();
        let (files, images, rejected) =
            prepare(&workspace, vec![screenshot, note, external], false);
        assert_eq!(files, ["note.txt"]);
        assert_eq!(images.len(), 1);
        assert!(rejected);
        let (_, _, decoded) = decoded_payload(&images[0]);
        assert_eq!((decoded.width(), decoded.height()), (1920, 1080));
    }
    #[test]
    fn rejects_fake_truncated_empty_or_oversized_input() {
        for bytes in [
            &[][..],
            b"not an image",
            b"GIF89a",
            &sample(image::ImageFormat::Png)[..20],
            &vec![0; MAX_IMAGE_BYTES + 1],
        ] {
            assert!(encode_image_data_url(bytes).is_none());
        }
    }

    #[test]
    fn workspace_file_reference_never_falls_back_to_an_absolute_path() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("work");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::create_dir(dir.path().join("other")).unwrap();
        let file = workspace.join("note.txt");
        std::fs::write(&file, "fixture").unwrap();
        let alias = dir.path().join("other").join("..").join("work");
        let (files, images, rejected) = prepare(&alias, vec![file], false);
        assert_eq!(files, ["note.txt"]);
        assert!(images.is_empty());
        assert!(!rejected);
    }
    #[test]
    fn size_labels_stay_readable() {
        assert_eq!(image_size_label(512), "512 B");
        assert_eq!(image_size_label(2048), "2 KB");
        assert_eq!(image_size_label(1024 * 1024), "1.0 MB");
        assert_eq!(image_size_label(3 * 1024 * 1024 / 2), "1.5 MB");
    }

    #[test]
    fn clean_local_display_path_strips_windows_verbatim_prefixes() {
        assert_eq!(
            clean_local_display_path(std::path::Path::new(r"\\?\C:\Users\demo\report.pdf")),
            r"C:\Users\demo\report.pdf"
        );
        assert_eq!(
            clean_local_display_path(std::path::Path::new(r"\\?\UNC\server\share\file.zip")),
            r"\\server\share\file.zip"
        );
        assert_eq!(
            clean_local_display_path(std::path::Path::new("/tmp/notes.md")),
            "/tmp/notes.md"
        );
    }

    #[test]
    fn prepare_dropped_accepts_every_file_type_external_paths_and_directories() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        let ext_dir = dir.path().join("downloads");
        std::fs::create_dir_all(workspace.join("docs")).unwrap();
        std::fs::create_dir_all(&ext_dir).unwrap();

        let ws_pdf = workspace.join("docs").join("spec.pdf");
        let ws_dir = workspace.join("docs");
        let ws_img = workspace.join("pic.png");
        let ext_zip = ext_dir.join("bundle.zip");
        let ext_bin = ext_dir.join("Makefile"); // extensionless
        let ext_bad_img = ext_dir.join("broken.png"); // invalid image bytes -> fall back to path
        let missing = ext_dir.join("does-not-exist.exe");

        std::fs::write(&ws_pdf, b"%PDF-1.7").unwrap();
        std::fs::write(&ws_img, sample(image::ImageFormat::Png)).unwrap();
        std::fs::write(&ext_zip, b"PK\x03\x04").unwrap();
        std::fs::write(&ext_bin, b"all:\n\techo ok\n").unwrap();
        std::fs::write(&ext_bad_img, b"not actually a png").unwrap();

        let (files, images, rejected) = prepare_dropped(
            &workspace,
            vec![
                ws_pdf,
                ws_dir,
                ws_img,
                ext_zip.clone(),
                ext_bin.clone(),
                ext_bad_img.clone(),
                ext_dir.clone(),
                missing,
            ],
        );
        // Only the nonexistent path is rejected.
        assert!(rejected);
        // Valid workspace PNG is inlined as a vision attachment.
        assert_eq!(images.len(), 1);
        assert!(images[0].starts_with("data:image/png;base64,"));
        // Workspace file & directory keep relative paths.
        assert!(files.iter().any(|f| f == "docs/spec.pdf"), "{files:?}");
        assert!(files.iter().any(|f| f == "docs/"), "{files:?}");
        // External files (zip, extensionless, invalid png) & directory keep exact local paths.
        let expect_zip = clean_local_display_path(&std::fs::canonicalize(&ext_zip).unwrap());
        let expect_bin = clean_local_display_path(&std::fs::canonicalize(&ext_bin).unwrap());
        let expect_bad = clean_local_display_path(&std::fs::canonicalize(&ext_bad_img).unwrap());
        let expect_dir = format!(
            "{}{}",
            clean_local_display_path(&std::fs::canonicalize(&ext_dir).unwrap()),
            std::path::MAIN_SEPARATOR
        );
        assert!(files.contains(&expect_zip), "{files:?}");
        assert!(files.contains(&expect_bin), "{files:?}");
        assert!(files.contains(&expect_bad), "{files:?}");
        assert!(files.contains(&expect_dir), "{files:?}");
        assert_eq!(files.len(), 6);
    }

    #[test]
    fn prepare_dropped_spills_extra_images_beyond_limit_as_paths() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let mut paths = Vec::new();
        for i in 0..(crate::app::MAX_PENDING_IMAGES + 2) {
            let p = workspace.join(format!("img_{i}.png"));
            std::fs::write(&p, sample(image::ImageFormat::Png)).unwrap();
            paths.push(p);
        }
        let (files, images, rejected) = prepare_dropped(&workspace, paths);
        assert!(!rejected);
        assert_eq!(images.len(), crate::app::MAX_PENDING_IMAGES);
        assert_eq!(files.len(), 2);
        assert_eq!(
            files[0],
            format!("img_{}.png", crate::app::MAX_PENDING_IMAGES)
        );
        assert_eq!(
            files[1],
            format!("img_{}.png", crate::app::MAX_PENDING_IMAGES + 1)
        );
    }
}
