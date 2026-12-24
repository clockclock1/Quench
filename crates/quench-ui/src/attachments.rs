//! Inline image attachments for the composer.
//!
//! The composer never touches the filesystem on the GPUI thread: a pasted image is already in
//! memory as raw bytes, and an image the user picked from disk is read on a blocking worker. Both
//! paths end as a `data:` URL so the kernel can inline it into the next chat request.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

/// Largest single image accepted, in bytes.
///
/// Base64 inflates by roughly 4/3, so a 5 MiB image becomes a ~6.7 MiB request body; the cap
/// keeps one paste inside every provider's request limit.
pub(crate) const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;

/// File extensions the composer offers in the attach dialog.
pub(crate) const IMAGE_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "webp", "gif", "bmp"];

/// Validate on a worker, never trusting the clipboard label or filename. Normalize
/// BMP and single-frame GIF to a media type understood by all vision adapters.
pub(crate) fn encode_image_data_url(bytes: &[u8]) -> Option<String> {
    use image::{AnimationDecoder as _, ImageFormat as F, ImageReader, Limits};
    use std::io::Cursor;
    if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let format = image::guess_format(bytes).ok()?;
    let mime = match format {
        F::Png | F::Bmp | F::Gif => "image/png",
        F::Jpeg => "image/jpeg",
        F::WebP => "image/webp",
        _ => return None,
    };
    let reader = || ImageReader::with_format(Cursor::new(bytes), format);
    let (w, h) = reader().into_dimensions().ok()?;
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 16_777_216 {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_alloc = Some(128 * 1024 * 1024);
    let mut source = reader();
    source.limits(limits.clone());
    let decoded = source.decode().ok()?;
    let mut png = Cursor::new(Vec::new());
    let data = if matches!(format, F::Bmp | F::Gif) {
        if format == F::Gif {
            use image::ImageDecoder as _;
            let mut decoder = image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).ok()?;
            decoder.set_limits(limits).ok()?;
            if decoder.into_frames().nth(1).is_some() {
                return None;
            }
        }
        decoded.write_to(&mut png, F::Png).ok()?;
        if png.get_ref().len() > MAX_IMAGE_BYTES {
            return None;
        }
        png.get_ref().as_slice()
    } else {
        bytes
    };
    Some(format!("data:{mime};base64,{}", BASE64.encode(data)))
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
                    file.take(MAX_IMAGE_BYTES as u64 + 1)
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
}
