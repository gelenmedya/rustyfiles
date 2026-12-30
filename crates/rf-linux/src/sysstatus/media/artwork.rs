//! MPRIS artwork for the control centre (#4875). The session bus gives us
//! an untrusted URI. Only read a local picture cached by this user.
use super::{ART_PX, Artwork};
use std::fs::File;
use std::io::{Cursor, Read};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
use std::path::Path;

const MAX_BYTES: usize = 4 * 1024 * 1024;

fn cached_file(root: &Path, path: &Path) -> Option<File> {
    if !root.is_absolute() || root.parent().is_none() { return None; }
    let relative = path.strip_prefix(root).ok()?;
    let name = std::ffi::CString::new(relative.as_os_str().as_bytes()).ok()?;
    let dir = File::open(root).ok()?;
    // Resolve and open in one step so a symlink swap cannot redirect
    // the read. Skip covers if the kernel doesn't support openat2.
    // SAFETY: open_how consists of unsigned integers. Both the string
    // and the structure outlive the call, and we own any returned fd.
    let file = unsafe {
        let mut how: libc::open_how = std::mem::zeroed();
        how.flags = (libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NONBLOCK | libc::O_NOCTTY) as u64;
        how.resolve = libc::RESOLVE_BENEATH | libc::RESOLVE_NO_SYMLINKS | libc::RESOLVE_NO_XDEV;
        let fd = libc::syscall(libc::SYS_openat2, dir.as_raw_fd(), name.as_ptr(), &how, std::mem::size_of_val(&how));
        if fd < 0 { return None; }
        File::from_raw_fd(fd as i32)
    };
    let meta = file.metadata().ok()?;
    // SAFETY: geteuid takes no pointers and has no preconditions.
    (meta.is_file() && meta.uid() == unsafe { libc::geteuid() } && meta.len() <= MAX_BYTES as u64).then_some(file)
}

pub(super) fn load(uri: &str) -> Option<(Vec<u8>, u32)> {
    let path = crate::recent::file_uri_path(uri)?;
    let roots = [dirs::cache_dir(), dirs::runtime_dir(), Some(std::env::temp_dir())];
    let file = roots.iter().flatten().find_map(|root| cached_file(root, &path))?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes).ok()?;
    let art = decode_artwork(&bytes, ART_PX, 0)?;
    Some((art.bgra, art.size))
}

pub fn decode_artwork(bytes: &[u8], size: u32, id: u64) -> Option<Artwork> {
    use image::{ImageFormat, ImageReader, Limits, imageops::FilterType};
    if bytes.len() > MAX_BYTES || size == 0 || size > ART_PX { return None; }
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    if !matches!(reader.format()?, ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP) { return None; }
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let picture = reader.decode().ok()?;
    let (w, h) = (picture.width(), picture.height());
    let side = w.min(h);
    if side == 0 { return None; }
    // Crop first: resizing a tall strip to fill a square can produce
    // an enormous intermediate image.
    let square = picture.crop_imm((w - side) / 2, (h - side) / 2, side, side);
    let mut bgra = square.resize_exact(size, size, FilterType::Triangle).into_rgba8().into_raw();
    for pixel in bgra.chunks_exact_mut(4) { pixel.swap(0, 2); }
    Some(Artwork { size, bgra, id })
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{ArtNext, ArtState};

    #[test]
    fn the_centre_of_a_cover_is_bgra_and_input_is_bounded() {
        let mut picture = image::RgbaImage::new(3, 1);
        picture.put_pixel(1, 0, image::Rgba([1, 2, 3, 170]));
        let mut png = Cursor::new(Vec::new());
        picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let art = decode_artwork(png.get_ref(), 1, 7).unwrap();
        assert_eq!((art.id, art.size, art.bgra), (7, 1, vec![3, 2, 1, 170]));
        assert!(decode_artwork(b"bad image", 8, 0).is_none());
        assert!(decode_artwork(png.get_ref(), u32::MAX, 0).is_none());
        let mut huge = Cursor::new(Vec::new());
        image::RgbaImage::new(4097, 1).write_to(&mut huge, image::ImageFormat::Png).unwrap();
        assert!(decode_artwork(huge.get_ref(), 8, 0).is_none());
        assert!(load("https://example.invalid/cover.jpg").is_none());
        assert!(load("file://remote/tmp/cover.jpg").is_none());
        assert!(cached_file(Path::new("/tmp"), Path::new("/tmp/../etc/hosts")).is_none());
    }

    #[test]
    fn a_missing_cover_does_not_show_the_previous_track_or_retry_forever() {
        let one = ("player".into(), "first".into(), "same.png".into());
        let two = ("player".into(), "second".into(), "same.png".into());
        let mut state = ArtState::new();
        let pixel = || Some((vec![1, 2, 3, 255], 1));
        state.offer(one.clone(), pixel());
        let old = state.picture().unwrap().id;
        assert!(!state.needs_decode(&one));
        for next in [ArtNext::RetryLater, ArtNext::RetryLater, ArtNext::Done] {
            assert!(state.needs_decode(&two));
            assert_eq!(state.offer(two.clone(), None), next);
            assert!(state.picture().is_none());
        }
        assert!(!state.needs_decode(&two));
        assert!(state.needs_decode(&one));
        let mut reopened = ArtState::new();
        reopened.offer(one, pixel());
        assert_ne!(old, reopened.picture().unwrap().id);
    }
}
