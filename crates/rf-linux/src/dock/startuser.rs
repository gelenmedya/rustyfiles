//! Start reads the account picture on its background worker (#4875).

use crate::thumbs::Bgra;

pub const SIZES: [u32; 11] = [32, 40, 48, 64, 96, 192, 208, 240, 424, 448, 1080];

pub fn key_path(sid: &str) -> String {
    format!("Software\\Microsoft\\Windows\\CurrentVersion\\AccountPicture\\{sid}")
}

pub fn value_name(size: u32) -> String {
    format!("Image{size}")
}

pub fn order(available: &[u32], want: u32) -> Vec<u32> {
    let mut v: Vec<u32> = available.iter().copied().filter(|&s| s >= want).collect();
    v.sort_unstable();
    v
}

pub fn is_picture_name(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".jpg") || lower.ends_with(".jpeg") || lower.ends_with(".png") || lower.ends_with(".bmp")
}

pub fn square_crop(w: u32, h: u32) -> (u32, u32, u32) {
    let side = w.min(h);
    ((w - side) / 2, (h - side) / 2, side)
}

pub fn decode_square(bytes: &[u8], px: u32) -> Option<Bgra> {
    if !(1..=1024).contains(&px) { return None; }
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let (w, h) = reader.into_dimensions().ok()?;
    if w == 0 || h == 0 || w.max(h) > 4096 { return None; }
    let (x, y, side) = square_crop(w, h);
    let square = image::load_from_memory(bytes).ok()?.crop_imm(x, y, side, side).into_rgba8();
    Some(super::icons::fit_square(&super::iconload::rgba_to_bgra(square), px))
}

pub fn current_sid() -> Option<String> {
    None
}

pub fn account_picture(px: u32) -> Option<Bgra> {
    use std::path::Path;
    let mut files = Vec::new();
    if let Some(user) = std::env::var_os("USER")
        && Path::new(&user).file_name() == Some(user.as_os_str())
    {
        files.push(Path::new("/var/lib/AccountsService/icons").join(user));
    }
    if let Some(home) = dirs::home_dir() {
        files.extend([home.join(".face"), home.join(".face.icon")]);
    }
    files.iter().find_map(|path| {
        let meta = path.metadata().ok()?;
        if !meta.is_file() || meta.len() > 8 * 1024 * 1024 { return None; }
        decode_square(&std::fs::read(path).ok()?, px)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_extensionless_picture_is_cropped_in_the_middle_and_keeps_its_colours() {
        let mut pixels = image::RgbaImage::from_pixel(4, 2, image::Rgba([0, 0, 0, 0]));
        for y in 0..2 {
            for x in 1..3 { pixels.put_pixel(x, y, image::Rgba([12, 46, 98, 255])); }
        }
        let mut out = std::io::Cursor::new(Vec::new());
        pixels.write_to(&mut out, image::ImageFormat::Png).unwrap();
        let face = decode_square(out.get_ref(), 2).unwrap();
        assert_eq!((face.width, face.height), (2, 2));
        assert_eq!(face.data, [98, 46, 12, 255].repeat(4));
        assert!(decode_square(b"not a picture", 48).is_none());
        assert!(decode_square(out.get_ref(), 0).is_none());
    }
}
