//! Experimental retained icon layer below the transparent GPUI swap chain.
use windows::core::{Interface, Result, Error, PCWSTR};
use windows::Win32::{
    Foundation::{COLORREF, HWND, POINT, E_FAIL},
    Graphics::{Direct3D::D3D_DRIVER_TYPE_HARDWARE, Direct3D11::*, DirectComposition::*,
        Dxgi::{Common::*, IDXGIDevice, IDXGISurface}, Gdi::*},
};

#[derive(PartialEq)]
pub struct Picture {
    pub id: usize,
    pub width: u32,
    pub height: u32,
    pub icon: (i32, i32, u32),
    pub label_y: i32,
    pub line_height: i32,
    pub font: i32,
    pub family: String,
    pub lines: Vec<String>,
    pub arrow: bool,
}

struct Entry {
    picture: Picture,
    visual: IDCompositionVisual,
    alpha: IDCompositionEffectGroup,
    opacity: u8,
    base: f32,
}

pub struct Layer {
    device: IDCompositionDevice,
    target: IDCompositionTarget,
    root: IDCompositionVisual,
    context: ID3D11DeviceContext,
    entries: Vec<Entry>,
    count: usize,
    dirty: bool,
}

impl Layer {
    pub fn new(hwnd: isize) -> Result<Self> {
        unsafe {
            let (mut gpu, mut context) = (None, None);
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION,
                Some(&mut gpu), None, Some(&mut context))?;
            let dxgi: IDXGIDevice = gpu.ok_or(Error::from(E_FAIL))?.cast()?;
            let device: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            // GPUI owns the topmost target. Never replace its root.
            let target = device.CreateTargetForHwnd(HWND(hwnd as _), false)?;
            let root = device.CreateVisual()?;
            target.SetRoot(&root)?;
            Ok(Self { device, target, root, context: context.ok_or(Error::from(E_FAIL))?,
                entries: Vec::new(), count: 0, dirty: false })
        }
    }

    pub fn begin(&mut self) { self.count = 0; }

    pub fn place(&mut self, pos: (i32, i32), picture: Picture, size: (u32, u32), pixels: &[u8], base: f32, opacity: f32) -> Result<()> {
        unsafe {
            let i = self.count;
            if self.entries.get(i).is_none_or(|e| e.picture != picture) {
                let (w, h) = (picture.width, picture.height);
                let rgba = raster(&picture, size, pixels)?;
                let surface = self.device.CreateSurface(w, h, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED)?;
                let mut offset = POINT::default();
                let buffer: IDXGISurface = surface.BeginDraw(None, &mut offset)?;
                let upload = buffer.cast::<ID3D11Texture2D>().map(|texture| {
                    let (x, y) = (offset.x as u32, offset.y as u32);
                    let region = D3D11_BOX { left: x, top: y, right: x+w, bottom: y+h, front: 0, back: 1 };
                    self.context.UpdateSubresource(&texture, 0, Some(&region), rgba.as_ptr().cast(), w*4, 0);
                });
                drop(buffer);
                surface.EndDraw()?;
                upload?;
                let visual = self.device.CreateVisual()?;
                let alpha = self.device.CreateEffectGroup()?;
                visual.SetContent(&surface)?;
                visual.SetEffect(&alpha)?;
                let entry = Entry { picture, visual, alpha, opacity: 255, base };
                if i < self.entries.len() {
                    self.root.RemoveVisual(&self.entries[i].visual)?;
                    self.entries[i] = entry;
                } else {
                    self.entries.push(entry);
                }
                self.root.AddVisual(&self.entries[i].visual, true, None)?;
            }
            let entry = &mut self.entries[i];
            entry.visual.SetOffsetX2(pos.0 as f32)?;
            entry.visual.SetOffsetY2(pos.1 as f32)?;
            entry.base = base;
            self.count += 1;
            self.dirty = true;
            self.set(i, opacity)
        }
    }

    pub fn set(&mut self, i: usize, opacity: f32) -> Result<()> {
        let entry = self.entries.get_mut(i).ok_or(Error::from(E_FAIL))?;
        let value = (opacity * entry.base * 255.0) as u8;
        if value != entry.opacity {
            unsafe { entry.alpha.SetOpacity2(f32::from(value) / 255.0)?; }
            entry.opacity = value;
            self.dirty = true;
        }
        Ok(())
    }

    pub fn commit(&mut self) -> Result<()> {
        unsafe {
            for entry in self.entries.drain(self.count..) {
                self.root.RemoveVisual(&entry.visual)?;
                self.dirty = true;
            }
            if self.dirty {
                self.device.Commit()?;
                self.dirty = false;
            }
        }
        Ok(())
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        unsafe {
            let _ = self.target.SetRoot(None);
            let _ = self.device.Commit();
        }
    }
}

// Build a grayscale coverage mask once per caption. GDI doesn't write usable alpha.
fn raster(p: &Picture, (sw, sh): (u32, u32), pixels: &[u8]) -> Result<Vec<u8>> {
    let (w, h) = (p.width, p.height);
    if !(1..=2048).contains(&w) || !(1..=2048).contains(&h) || sw == 0 || sh == 0
        || u64::from(sw) * u64::from(sh) != (pixels.len() / 4) as u64 {
        return Err(E_FAIL.into());
    }
    let mut out = vec![0u8; (w*h*4) as usize];
    let family: Vec<_> = p.family.encode_utf16().chain([0]).collect();
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() { return Err(E_FAIL.into()); }
        let mut info = BITMAPINFO::default();
        info.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32, biHeight: -(h as i32), biPlanes: 1, biBitCount: 32, ..Default::default() };
        let mut bits = std::ptr::null_mut();
        let bitmap = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(b) => b,
            Err(e) => { let _ = DeleteDC(dc); return Err(e); }
        };
        let font = CreateFontW(-p.font, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, 0, PCWSTR(family.as_ptr()));
        let old = SelectObject(dc, bitmap.into());
        let original = SelectObject(dc, font.into());
        std::ptr::write_bytes(bits.cast::<u8>(), 0, out.len());
        let _ = SetBkMode(dc, TRANSPARENT);
        let _ = SetTextAlign(dc, TA_CENTER);
        let _ = SetTextColor(dc, COLORREF(0xffffff));
        for (i, line) in p.lines.iter().enumerate() {
            let text: Vec<_> = line.encode_utf16().collect();
            let _ = TextOutW(dc, w as i32 / 2, p.label_y + i as i32 * p.line_height, &text);
        }
        let _ = GdiFlush();
        let mask = std::slice::from_raw_parts(bits.cast::<u8>(), out.len());
        for (i, pixel) in out.chunks_exact_mut(4).enumerate() {
            let a = mask[i*4];
            let shadow = if i >= w as usize { mask[(i-w as usize)*4] } else { 0 };
            pixel.copy_from_slice(&[a, a, a, a + ((255-a) as u16 * shadow as u16 / 255) as u8]);
        }
        SelectObject(dc, original);
        SelectObject(dc, old);
        let _ = DeleteObject(font.into());
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
    }
    let (left, top, side) = p.icon;
    let scale = side as f32 / sw.max(sh) as f32;
    let (dw, dh) = ((sw as f32 * scale).round() as i32, (sh as f32 * scale).round() as i32);
    for y in 0..dh {
        for x in 0..dw {
            let dx = left + (side as i32 - dw)/2 + x;
            let dy = top + (side as i32 - dh)/2 + y;
            if dx < 0 || dy < 0 || dx >= w as i32 || dy >= h as i32 { continue; }
            let src = ((y as usize * sh as usize / dh as usize) * sw as usize + x as usize * sw as usize / dw as usize)*4;
            let dst = (dy as usize*w as usize + dx as usize)*4;
            let a = pixels[src+3];
            for c in 0..3 { out[dst+c] = ((pixels[src+c] as u16 * a as u16 + 127)/255) as u8; }
            out[dst+3] = a;
        }
    }
    if p.arrow {
        let side = (side as i32 * 34 / 100).max(10);
        for y in 0..side {
            for x in 0..side {
                let dx = left + x;
                let dy = top + p.icon.2 as i32 - side + y;
                if dx < 0 || dy < 0 || dx >= w as i32 || dy >= h as i32 { continue; }
                let dst = (dy as usize*w as usize + dx as usize)*4;
                let mark = x >= side/4 && y >= side/4 && x <= side*3/4 && y <= side*3/4
                    && (x >= side*2/3 || y <= side/3 || (x+y-side).abs() <= side/10);
                out[dst..dst+4].copy_from_slice(if mark { &[160,80,15,255] } else { &[255;4] });
            }
        }
    }
    Ok(out)
}
