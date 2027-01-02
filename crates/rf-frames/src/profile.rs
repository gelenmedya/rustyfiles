//! A picture's own colour profile made sRGB by the Windows Imaging Component. The Mac needs none of it: there the layer that shows the
//! picture is given the profile.

use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICBitmapSource, IWICColorContext, IWICImagingFactory, WICBitmapDitherTypeNone,
    WICBitmapPaletteTypeCustom,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance, CoInitializeEx};
use windows::core::Interface;

use crate::thumbs::Bgra;

/// (the same as rf-win's `shell::ensure_com`)
fn ensure_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    }
}

// WIC can change channel values even when converting the Windows standard
// sRGB profile to EXIF sRGB. Match the whole profile, never its display name.
pub fn is_windows_srgb_profile(bytes: &[u8]) -> bool {
    use sha2::{Digest, Sha256};
    bytes.len() == 3144
        && format!("{:x}", Sha256::digest(bytes)) == "2b3aa1645779a9e634744faf9b01e9102b0c9b88fd6deced7934df86b949af7e"
}

// The camera and Photoshop readers have already unpacked their pixels. Keep the source
// precision until WIC has applied the document profile, then return straight RGBA. With a CMYK profile `rgb` holds four
// 8-bit parts a pixel, 0 for no ink.
pub fn profile_to_srgb(bytes: &[u8], width: u32, height: u32, rgb: &[u8], bits: u16) -> Option<Vec<u8>> {
    use windows::Win32::Graphics::Imaging::{GUID_WICPixelFormat24bppRGB, GUID_WICPixelFormat32bppCMYK, GUID_WICPixelFormat48bppRGB};
    let (format, pixel) = match (bytes.get(16..20)?, bits) {
        (b"RGB ", 8) => (GUID_WICPixelFormat24bppRGB, 3),
        (b"RGB ", 16) => (GUID_WICPixelFormat48bppRGB, 6),
        (b"CMYK", 8) => (GUID_WICPixelFormat32bppCMYK, 4),
        _ => return None,
    };
    let stride = width.checked_mul(pixel)?;
    if !(128..=4 << 20).contains(&bytes.len())
        || rgb.is_empty() || stride.checked_mul(height)? as usize != rgb.len()
    {
        return None;
    }
    ensure_com();
    unsafe {
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let profile = factory.CreateColorContext().ok()?;
        profile.InitializeFromMemory(bytes).ok()?;
        let bitmap = factory.CreateBitmapFromMemory(width, height, &format, stride, rgb).ok()?;
        let src = bitmap.cast().ok()?;
        let wide = || -> Option<Bgra> {
            use windows::Win32::Graphics::Imaging::GUID_WICPixelFormat64bppRGBA;
            let converted = srgb_source(&factory, &profile, &src, &GUID_WICPixelFormat64bppRGBA)?;
            let conv = factory.CreateFormatConverter().ok()?;
            conv.Initialize(&converted, &GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
            copy_bgra(&conv.cast().ok()?, width, height)
        };
        let mut data = (if bits == 16 { wide() } else { None })
            .or_else(|| transform_to_srgb(&factory, &profile, &src, width, height))?.data;
        for pixel in data.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        Some(data)
    }
}

pub fn transform_to_srgb(factory: &IWICImagingFactory, profile: &IWICColorContext,
    src: &IWICBitmapSource, width: u32, height: u32) -> Option<Bgra> {
    let source = srgb_source(factory, profile, src, &GUID_WICPixelFormat32bppBGRA)?;
    copy_bgra(&source, width, height)
}

pub fn srgb_source(factory: &IWICImagingFactory, profile: &IWICColorContext, src: &IWICBitmapSource, output: &windows::core::GUID) -> Option<IWICBitmapSource> {
    unsafe {
        let srgb = factory.CreateColorContext().ok()?;
        srgb.InitializeFromExifColorSpace(1).ok()?;
        // WIC's scaler can return premultiplied float pixels for a 16-bit PNG. The
        // colour transform needs straight channels and does not accept that float layout.
        use windows::Win32::Graphics::Imaging::{GUID_WICPixelFormat128bppPRGBAFloat, GUID_WICPixelFormat48bppRGB, GUID_WICPixelFormat64bppRGBA};
        let straight;
        // WIC also supports 48bpp BGR but not 48bpp RGB as a transform input.
        let format = src.GetPixelFormat().ok()?;
        let src = if format == GUID_WICPixelFormat128bppPRGBAFloat || format == GUID_WICPixelFormat48bppRGB {
            let converter = factory.CreateFormatConverter().ok()?;
            converter.Initialize(src, &GUID_WICPixelFormat64bppRGBA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
            straight = converter.cast::<IWICBitmapSource>().ok()?;
            &straight
        } else {
            src
        };
        let transform = factory.CreateColorTransformer().ok()?;
        transform.Initialize(src, profile, &srgb, output).ok()?;
        transform.cast().ok()
    }
}

pub fn copy_bgra(src: &IWICBitmapSource, width: u32, height: u32) -> Option<Bgra> {
    unsafe {
        let stride = width.checked_mul(4)?;
        let mut data = vec![0; stride.checked_mul(height)? as usize];
        src.CopyPixels(std::ptr::null(), stride, &mut data).ok()?;
        Some(Bgra { width, height, data })
    }
}
