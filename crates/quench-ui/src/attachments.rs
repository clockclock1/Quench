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

/// Wraps raw image bytes in a `data:` URL.
///
/// Returns `None` when the image is larger than [`MAX_IMAGE_BYTES`], so callers can surface a
/// notice instead of building a request the provider will reject.
pub(crate) fn encode_image_data_url(mime: &str, bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let mime = normalize_mime(mime);
    let encoded = BASE64.encode(bytes);
    Some(format!("data:{mime};base64,{encoded}"))
}

/// Maps a file extension to the MIME type used in the `data:` URL.
pub(crate) fn mime_for_extension(extension: &str) -> &'static str {
    match extension
        .trim_start_matches('.')
        .to_ascii_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        _ => "image/png",
    }
}

/// Falls back to PNG for an empty MIME type.
fn normalize_mime(mime: &str) -> &str {
    let trimmed = mime.trim();
    if trimmed.is_empty() {
        "image/png"
    } else {
        trimmed
    }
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
                .and_then(|_| encode_image_data_url(mime_for_extension(&ext), &bytes));
            if let Some(url) = url {
                images.push(url)
            } else {
                rejected = true
            }
        } else {
            files.push(
                path.strip_prefix(workspace)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/"),
            );
        }
    }
    (files, images, rejected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_png_bytes_as_a_data_url() {
        let url = encode_image_data_url("image/png", &[0x89, b'P', b'N', b'G']).expect("encoded");
        assert!(url.starts_with("data:image/png;base64,"), "got {url}");
        assert!(url.ends_with("iVBORw=="), "got {url}");
    }

    #[test]
    fn rejects_empty_and_oversized_images() {
        assert!(encode_image_data_url("image/png", &[]).is_none());
        let oversized = vec![0u8; MAX_IMAGE_BYTES + 1];
        assert!(encode_image_data_url("image/png", &oversized).is_none());
    }

    #[test]
    fn empty_mime_defaults_to_png() {
        let url = encode_image_data_url("  ", &[1, 2, 3]).expect("encoded");
        assert!(url.starts_with("data:image/png;base64,"), "got {url}");
    }

    #[test]
    fn extension_mapping_covers_the_dialog_filter() {
        assert_eq!(mime_for_extension("png"), "image/png");
        assert_eq!(mime_for_extension(".JPG"), "image/jpeg");
        assert_eq!(mime_for_extension("jpeg"), "image/jpeg");
        assert_eq!(mime_for_extension("webp"), "image/webp");
        assert_eq!(mime_for_extension("gif"), "image/gif");
        assert_eq!(mime_for_extension("bmp"), "image/bmp");
        for extension in IMAGE_EXTENSIONS {
            assert!(!mime_for_extension(extension).is_empty());
        }
    }

    #[test]
    fn size_labels_stay_readable() {
        assert_eq!(image_size_label(512), "512 B");
        assert_eq!(image_size_label(2048), "2 KB");
        assert_eq!(image_size_label(1024 * 1024), "1.0 MB");
        assert_eq!(image_size_label(3 * 1024 * 1024 / 2), "1.5 MB");
    }
}
