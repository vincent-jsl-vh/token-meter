//! Cross-platform clipboard image transfer.
//!
//! - Windows: writes a 32-bit bottom-up `BI_RGB` `CF_DIB` (composited onto the dark `#141416`
//!   card matte so WeChat, QQ, Slack, Feishu, and Paint paste cleanly without alpha fringes).
//! - macOS: encodes an opaque PNG and copies it via `osascript` `«class PNGf»` (zero ObjC deps).
//! - Linux: encodes an opaque PNG and pipes it to `wl-copy --type image/png` with automatic
//!   `xclip -selection clipboard -t image/png -i` fallback.

use anyhow::{Context, Result, anyhow, bail};
use tiny_skia::Pixmap;

const COMPOSITE_BG_R: u32 = 0x14;
const COMPOSITE_BG_G: u32 = 0x14;
const COMPOSITE_BG_B: u32 = 0x16;

fn validate_rgba_buffer(width: u32, height: u32, src: &[u8]) -> Result<usize> {
    if width == 0 || height == 0 {
        bail!("clipboard image dimensions must be non-zero ({width}x{height})");
    }
    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| anyhow!("image dimensions overflow"))?;
    let expected_bytes = pixel_count
        .checked_mul(4)
        .ok_or_else(|| anyhow!("image buffer size overflow"))?;
    if src.len() != expected_bytes {
        bail!(
            "clipboard image byte length mismatch: expected {expected_bytes}, got {}",
            src.len()
        );
    }
    Ok(expected_bytes)
}

#[inline]
fn composite_pixel_over_dark(px: &[u8], premultiplied: bool) -> (u8, u8, u8) {
    let r = px[0] as u32;
    let g = px[1] as u32;
    let b = px[2] as u32;
    let a = px[3] as u32;
    if a == 255 {
        return (r as u8, g as u8, b as u8);
    }
    let inv_a = 255 - a;
    if premultiplied {
        (
            (r + (COMPOSITE_BG_R * inv_a + 127) / 255).min(255) as u8,
            (g + (COMPOSITE_BG_G * inv_a + 127) / 255).min(255) as u8,
            (b + (COMPOSITE_BG_B * inv_a + 127) / 255).min(255) as u8,
        )
    } else {
        (
            ((r * a + COMPOSITE_BG_R * inv_a + 127) / 255).min(255) as u8,
            ((g * a + COMPOSITE_BG_G * inv_a + 127) / 255).min(255) as u8,
            ((b * a + COMPOSITE_BG_B * inv_a + 127) / 255).min(255) as u8,
        )
    }
}

/// Encodes an RGBA8 buffer composited cleanly over `#141416` into PNG bytes (used on macOS/Linux).
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn encode_opaque_png(
    width: u32,
    height: u32,
    src: &[u8],
    premultiplied: bool,
) -> Result<Vec<u8>> {
    validate_rgba_buffer(width, height, src)?;
    let mut pixmap =
        Pixmap::new(width, height).ok_or_else(|| anyhow!("failed to allocate {width}x{height} pixmap"))?;
    let dst = pixmap.data_mut();
    for (dst_px, src_px) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
        let (r, g, b) = composite_pixel_over_dark(src_px, premultiplied);
        dst_px[0] = r;
        dst_px[1] = g;
        dst_px[2] = b;
        dst_px[3] = 0xFF;
    }
    pixmap.encode_png().context("failed to encode clipboard PNG")
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::{mem::size_of, ptr, thread, time::Duration};
    use windows::Win32::{
        Foundation::{GlobalFree, HANDLE, HWND},
        Graphics::Gdi::{BI_RGB, BITMAPINFOHEADER},
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        },
    };

    const CF_DIB: u32 = 8;

    struct ClipboardGuard;

    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }

    /// Builds a `CF_DIB` payload (`BITMAPINFOHEADER` + bottom-up 32bpp BGRA pixels).
    pub(crate) fn build_dib_bytes(
        width: u32,
        height: u32,
        src: &[u8],
        premultiplied: bool,
    ) -> Result<Vec<u8>> {
        let expected_bytes = validate_rgba_buffer(width, height, src)?;
        let header_size = size_of::<BITMAPINFOHEADER>();
        let image_size = u32::try_from(expected_bytes).context("image too large for CF_DIB")?;
        let header = BITMAPINFOHEADER {
            biSize: header_size as u32,
            biWidth: i32::try_from(width).context("image width exceeds i32")?,
            // Positive height = standard bottom-up DIB, universally compatible with WeChat/QQ/Feishu.
            biHeight: i32::try_from(height).context("image height exceeds i32")?,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: image_size,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };

        let mut out = Vec::with_capacity(header_size + expected_bytes);
        let header_bytes = unsafe {
            std::slice::from_raw_parts(
                (&header as *const BITMAPINFOHEADER).cast::<u8>(),
                header_size,
            )
        };
        out.extend_from_slice(header_bytes);

        let row_stride = (width as usize) * 4;
        for y in (0..height as usize).rev() {
            let row = &src[y * row_stride..(y + 1) * row_stride];
            for px in row.chunks_exact(4) {
                let (out_r, out_g, out_b) = composite_pixel_over_dark(px, premultiplied);
                out.push(out_b);
                out.push(out_g);
                out.push(out_r);
                out.push(0xFF);
            }
        }

        Ok(out)
    }

    fn set_dib_clipboard(dib: &[u8]) -> Result<()> {
        unsafe {
            let hmem = GlobalAlloc(GMEM_MOVEABLE, dib.len())
                .context("GlobalAlloc failed for CF_DIB clipboard buffer")?;

            let locked = GlobalLock(hmem);
            if locked.is_null() {
                let _ = GlobalFree(hmem);
                bail!("GlobalLock returned null for CF_DIB buffer");
            }
            ptr::copy_nonoverlapping(dib.as_ptr(), locked.cast::<u8>(), dib.len());
            let _ = GlobalUnlock(hmem);

            // Retry briefly in case another app holds the clipboard open for a few milliseconds.
            let mut opened = false;
            for attempt in 0..6 {
                if OpenClipboard(HWND::default()).is_ok() {
                    opened = true;
                    break;
                }
                if attempt < 5 {
                    thread::sleep(Duration::from_millis(15));
                }
            }
            if !opened {
                let _ = GlobalFree(hmem);
                bail!("OpenClipboard failed after retries");
            }
            let _guard = ClipboardGuard;

            if let Err(err) = EmptyClipboard() {
                let _ = GlobalFree(hmem);
                return Err(err).context("EmptyClipboard failed");
            }

            // Once SetClipboardData succeeds, Windows owns `hmem` — never call GlobalFree on it.
            if let Err(err) = SetClipboardData(CF_DIB, HANDLE(hmem.0)) {
                let _ = GlobalFree(hmem);
                return Err(err).context("SetClipboardData(CF_DIB) failed");
            }
        }
        Ok(())
    }

    pub fn copy_image(width: u32, height: u32, src: &[u8], premultiplied: bool) -> Result<()> {
        let dib = build_dib_bytes(width, height, src, premultiplied)?;
        set_dib_clipboard(&dib)
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use std::{
        fs,
        process::Command,
        sync::atomic::{AtomicU64, Ordering},
    };

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

    pub fn copy_image(width: u32, height: u32, src: &[u8], premultiplied: bool) -> Result<()> {
        let png_bytes = encode_opaque_png(width, height, src, premultiplied)?;
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = std::env::temp_dir().join(format!(
            "token-meter-clip-{}-{seq}.png",
            std::process::id()
        ));
        fs::write(&tmp_path, &png_bytes)
            .with_context(|| format!("failed to write temp clipboard PNG {}", tmp_path.display()))?;

        let escaped = tmp_path
            .to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        let script = format!("set the clipboard to (read (POSIX file \"{escaped}\") as «class PNGf»)");

        let status = Command::new("osascript")
            .args(["-e", &script])
            .status()
            .context("failed to invoke osascript for macOS clipboard copy")?;
        let _ = fs::remove_file(&tmp_path);

        if !status.success() {
            bail!("osascript clipboard copy exited with status {status}");
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use std::{
        io::Write,
        process::{Command, Stdio},
    };

    fn pipe_to_cmd(program: &str, args: &[&str], payload: &[u8]) -> Result<()> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("failed to spawn {program}"))?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(payload)
                .with_context(|| format!("failed to write PNG to {program} stdin"))?;
        }
        let status = child
            .wait()
            .with_context(|| format!("failed waiting on {program}"))?;
        if !status.success() {
            bail!("{program} exited with status {status}");
        }
        Ok(())
    }

    pub fn copy_image(width: u32, height: u32, src: &[u8], premultiplied: bool) -> Result<()> {
        let png_bytes = encode_opaque_png(width, height, src, premultiplied)?;
        if pipe_to_cmd("wl-copy", &["--type", "image/png"], &png_bytes).is_ok() {
            return Ok(());
        }
        pipe_to_cmd(
            "xclip",
            &["-selection", "clipboard", "-t", "image/png", "-i"],
            &png_bytes,
        )
        .context("both wl-copy and xclip failed to copy PNG to Linux clipboard")
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod imp {
    use super::*;

    pub fn copy_image(_width: u32, _height: u32, _src: &[u8], _premultiplied: bool) -> Result<()> {
        bail!("image clipboard copy is not supported on this platform")
    }
}

/// Copies a straight-alpha RGBA8 top-down image buffer to the system clipboard.
pub fn copy_rgba_image_to_clipboard(width: u32, height: u32, rgba: &[u8]) -> Result<()> {
    imp::copy_image(width, height, rgba, false)
}

/// Copies a premultiplied-alpha RGBA8 top-down image buffer (such as `tiny_skia::Pixmap::data()`)
/// to the system clipboard.
pub fn copy_premultiplied_rgba_to_clipboard(
    width: u32,
    height: u32,
    premul_rgba: &[u8],
) -> Result<()> {
    imp::copy_image(width, height, premul_rgba, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn builds_valid_bottom_up_bgra_dib() {
        use std::mem::size_of;
        use windows::Win32::Graphics::Gdi::BITMAPINFOHEADER;

        // 2x2 image: top row red & transparent, bottom row blue & green
        let rgba = [
            255, 0, 0, 255, // (0, 0) red
            0, 0, 0, 0, // (1, 0) transparent -> composites to #141416
            0, 0, 255, 255, // (0, 1) blue
            0, 255, 0, 255, // (1, 1) green
        ];
        let dib = imp::build_dib_bytes(2, 2, &rgba, false).expect("build_dib_bytes");
        assert_eq!(dib.len(), size_of::<BITMAPINFOHEADER>() + 16);

        let header = unsafe { &*(dib.as_ptr().cast::<BITMAPINFOHEADER>()) };
        assert_eq!(header.biSize, 40);
        assert_eq!(header.biWidth, 2);
        assert_eq!(header.biHeight, 2);
        assert_eq!(header.biBitCount, 32);
        assert_eq!(header.biSizeImage, 16);

        let pixels = &dib[40..];
        // Bottom row first: (0,1) blue -> BGRA [255,0,0,255], (1,1) green -> [0,255,0,255]
        assert_eq!(&pixels[0..4], &[255, 0, 0, 255]);
        assert_eq!(&pixels[4..8], &[0, 255, 0, 255]);
        // Top row second: (0,0) red -> BGRA [0,0,255,255], (1,0) transparent -> BGRA [0x16,0x14,0x14,255]
        assert_eq!(&pixels[8..12], &[0, 0, 255, 255]);
        assert_eq!(&pixels[12..16], &[0x16, 0x14, 0x14, 255]);
    }

    #[test]
    fn encodes_valid_opaque_png_for_unix_clipboard() {
        let rgba = [
            255, 0, 0, 255,
            0, 0, 0, 0,
            0, 0, 255, 255,
            0, 255, 0, 255,
        ];
        let png = encode_opaque_png(2, 2, &rgba, false).expect("encode_opaque_png");
        assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
    }

    #[test]
    fn rejects_invalid_dimensions_or_length() {
        assert!(encode_opaque_png(0, 2, &[], false).is_err());
        assert!(encode_opaque_png(2, 2, &[0u8; 8], true).is_err());
    }
}
