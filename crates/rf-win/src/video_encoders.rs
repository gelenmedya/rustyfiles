//! The graphics cards of this PC as video encoders: which there are, by the name Task Manager gives them, what each can encode, and
//! how a conversion is put on one of them (`convert_video` does that in the helper process).
//!
//! A card is chosen by giving the Sink Writer a Direct3D device of that card: it then takes that card's encoder. On a laptop with two
//! cards NVIDIA's encoder still refuses to start (0x8000FFFF) in a program that runs on the other card, unless NVIDIA's own library is
//! in the process first ([`wake`]).

use std::sync::OnceLock;

use anyhow::{Context, Result, anyhow, ensure};
use rf_convert::VideoTarget;
use rf_convert::encoder::{ENCODED, Encoder};
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Multithread};
use windows::Win32::Graphics::Direct3D12::ID3D12Device;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1};
use windows::Win32::Media::MediaFoundation::*;
use windows::core::{GUID, HRESULT, Interface};

pub const INTEL: u16 = 0x8086;
pub const NVIDIA: u16 = 0x10de;
pub const AMD: u16 = 0x1002;

/// A graphics card.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub encoder: Encoder,
    /// The driver's name for it, which is what Task Manager writes.
    pub name: String,
    pub vendor: u16,
    pub driver: String,
    /// Whether Windows lists an encoder of it, for each format of [`ENCODED`].
    pub encodes: [bool; 3],
}

/// What this PC can encode video with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PcEncoders {
    /// The cards, the one a program runs on by itself first.
    pub cards: Vec<Card>,
    /// Whether Windows has an encoder of its own on the CPU, for each format of [`ENCODED`].
    pub cpu: [bool; 3],
    /// The processor's name, as Task Manager shows it.
    pub cpu_name: String,
}

fn place(target: VideoTarget) -> Option<usize> {
    ENCODED.iter().position(|t| *t == target)
}

impl PcEncoders {
    /// The cards that encode `target`, the one a program runs on first.
    pub fn cards_for(&self, target: VideoTarget) -> Vec<Encoder> {
        let Some(i) = place(target) else { return Vec::new() };
        self.cards.iter().filter(|c| c.encodes[i]).map(|c| c.encoder).collect()
    }

    /// Whether the CPU encodes `target`.
    pub fn cpu_for(&self, target: VideoTarget) -> bool {
        place(target).is_some_and(|i| self.cpu[i])
    }

    /// The cards and their drivers in one line: test results are kept for as long as it stays the same.
    pub fn signature(&self) -> String {
        self.cards.iter().map(|c| format!("{} {}", c.encoder.key(), c.driver)).collect::<Vec<_>>().join("; ")
    }
}

/// The hardware cards in Windows' order, each with what it is called here.
fn adapters() -> Vec<(Encoder, IDXGIAdapter1)> {
    let mut found: Vec<(Encoder, IDXGIAdapter1)> = Vec::new();
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return found };
        for i in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(i) else { break };
            let Ok(about) = adapter.GetDesc1() else { continue };
            if about.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            let (vendor, device) = (about.VendorId as u16, about.DeviceId as u16);
            let nth = (0u8..=u8::MAX).find(|n| !found.iter().any(|(e, _)| *e == Encoder::Card { vendor, device, nth: *n })).unwrap_or_default();
            found.push((Encoder::Card { vendor, device, nth }, adapter));
        }
    }
    found
}

fn subtype(target: VideoTarget) -> GUID {
    match target {
        VideoTarget::Mp4Hevc => MFVideoFormat_HEVC,
        VideoTarget::Mp4Av1 => MFVideoFormat_AV1,
        _ => MFVideoFormat_H264,
    }
}

/// The hardware encoders for `subtype` of the card `luid`.
pub(crate) fn encoders_of_card(luid: LUID, subtype: GUID) -> Vec<IMFActivate> {
    let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: subtype };
    let mut about: Option<IMFAttributes> = None;
    let (mut list, mut n) = (std::ptr::null_mut(), 0u32);
    let ok = unsafe {
        if MFCreateAttributes(&mut about, 1).is_err() {
            return Vec::new();
        }
        let Some(about) = about else { return Vec::new() };
        let bytes = std::slice::from_raw_parts((&raw const luid).cast::<u8>(), size_of::<LUID>());
        about.SetBlob(&MFT_ENUM_ADAPTER_LUID, bytes).is_ok()
            && MFTEnum2(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG(MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_SORTANDFILTER.0), None, Some(&output), &about, &mut list, &mut n).is_ok()
    };
    let found = crate::convert_video::take_list(list, n);
    if ok { found } else { Vec::new() }
}

/// Asks Windows what this PC encodes with. Some tens of milliseconds, and no card is woken: call it off the interface thread.
pub fn ask() -> PcEncoders {
    crate::convert_video::startup();
    let cards = adapters()
        .into_iter()
        .filter_map(|(encoder, adapter)| {
            let about = unsafe { adapter.GetDesc1() }.ok()?;
            let end = about.Description.iter().position(|c| *c == 0).unwrap_or(about.Description.len());
            let driver = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) }.unwrap_or_default() as u64;
            Some(Card {
                encoder,
                name: String::from_utf16_lossy(&about.Description[..end]).trim().to_string(),
                vendor: about.VendorId as u16,
                driver: format!("{}.{}.{}.{}", driver >> 48, driver >> 32 & 0xffff, driver >> 16 & 0xffff, driver & 0xffff),
                encodes: ENCODED.map(|t| !encoders_of_card(about.AdapterLuid, subtype(t)).is_empty()),
            })
        })
        .collect();
    PcEncoders { cards, cpu: ENCODED.map(|t| crate::convert_video::cpu_encoder_listed(subtype(t))), cpu_name: crate::bench::processor_name() }
}

/// Whether `card` has hardware made for encoding each format of [`ENCODED`]; `None` when its driver does not say. Without it the
/// encoder is a program on the card's 3D part, and slow: Intel's AV1 one before Arc. Wakes a card that sleeps (a third of a second).
pub fn has_encoding_hardware(card: Encoder) -> [Option<bool>; 3] {
    use windows::Win32::System::LibraryLoader::GetProcAddress;
    use windows::core::{s, w};
    type Create = unsafe extern "system" fn(*mut std::ffi::c_void, D3D_FEATURE_LEVEL, *const GUID, *mut *mut std::ffi::c_void) -> HRESULT;
    let ask = || -> Option<ID3D12VideoDevice3> {
        let adapter = adapters().into_iter().find(|(e, _)| *e == card)?.1;
        unsafe {
            // (looked up when first used: linked, every start of the program would load Direct3D 12)
            let create: Create = std::mem::transmute(GetProcAddress(crate::load_system_dll(w!("d3d12.dll")).ok()?, s!("D3D12CreateDevice"))?);
            let mut device = std::ptr::null_mut();
            create(adapter.as_raw(), D3D_FEATURE_LEVEL_11_0, &ID3D12Device::IID, &mut device).ok().ok()?;
            ID3D12Device::from_raw(device).cast().ok()
        }
    };
    let Some(device) = ask() else { return [None; 3] };
    [D3D12_VIDEO_ENCODER_CODEC_H264, D3D12_VIDEO_ENCODER_CODEC_HEVC, D3D12_VIDEO_ENCODER_CODEC(2)].map(|codec| {
        let mut answer = D3D12_FEATURE_DATA_VIDEO_ENCODER_CODEC { NodeIndex: 0, Codec: codec, IsSupported: false.into() };
        let size = size_of_val(&answer) as u32;
        unsafe { device.CheckFeatureSupport(D3D12_FEATURE_VIDEO_ENCODER_CODEC, (&raw mut answer).cast(), size) }.ok().map(|_| answer.IsSupported.as_bool())
    })
}

/// NVIDIA's encoder starts in a program that runs on a laptop's other card only when NVIDIA's own library is there already (measured
/// on an Intel and RTX 4080 laptop: refused with 0x8000FFFF without it, 10 starts of 10 with it). It is a part of the driver.
fn wake(vendor: u16) {
    static NVAPI: OnceLock<bool> = OnceLock::new();
    if vendor == NVIDIA {
        NVAPI.get_or_init(|| unsafe { crate::load_system_dll(windows::core::w!("nvapi64.dll")) }.is_ok());
    }
}

/// A card made ready to encode in this process.
pub(crate) struct Ready {
    pub manager: IMFDXGIDeviceManager,
    pub luid: LUID,
    pub vendor: u16,
}

pub(crate) fn ready(card: Encoder) -> Result<Ready> {
    let Encoder::Card { vendor, .. } = card else { return Err(anyhow!("not a graphics card")) };
    wake(vendor);
    let adapter = adapters().into_iter().find(|(e, _)| *e == card).ok_or_else(|| anyhow!("the graphics card is not in this PC"))?.1;
    unsafe {
        let luid = adapter.GetDesc1()?.AdapterLuid;
        let mut device = None;
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            Default::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
        .context("the graphics card does not start")?;
        let device = device.ok_or_else(|| anyhow!("no device"))?;
        // (the encoder uses it from threads of its own)
        let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
        let (mut token, mut manager) = (0u32, None);
        MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
        let manager = manager.ok_or_else(|| anyhow!("no device manager"))?;
        manager.ResetDevice(&device, token)?;
        ensure!(luid.LowPart != 0 || luid.HighPart != 0, "the graphics card has no identity");
        Ok(Ready { manager, luid, vendor })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(vendor: u16, device: u16, encodes: [bool; 3]) -> Card {
        Card { encoder: Encoder::Card { vendor, device, nth: 0 }, name: "card".into(), vendor, driver: "1.2.3.4".into(), encodes }
    }

    #[test]
    fn a_format_gets_the_cards_that_encode_it() {
        let (a, b) = (card(INTEL, 1, [true, true, false]), card(NVIDIA, 2, [true, true, true]));
        let pc = PcEncoders { cards: vec![a.clone(), b.clone()], cpu: [true, false, false], cpu_name: String::new() };
        assert_eq!(pc.cards_for(VideoTarget::Mp4H264), [a.encoder, b.encoder]);
        assert_eq!(pc.cards_for(VideoTarget::Mp4Av1), [b.encoder]);
        assert!(pc.cards_for(VideoTarget::Mp3).is_empty());
        assert!(pc.cpu_for(VideoTarget::Mp4H264) && !pc.cpu_for(VideoTarget::Mp4Av1));
        assert_eq!(pc.signature(), "8086-0001-0 1.2.3.4; 10de-0002-0 1.2.3.4");
    }

    /// What this PC has (`--nocapture` shows it); a PC with no card at all, as CI's, is fine.
    #[test]
    fn this_pcs_cards_are_told_apart() {
        let pc = ask();
        println!("{pc:#?}");
        for (i, c) in pc.cards.iter().enumerate() {
            println!("{}: encoding hardware {:?}", c.name, has_encoding_hardware(c.encoder));
            assert!(!c.name.is_empty());
            assert!(!pc.cards[..i].iter().any(|o| o.encoder == c.encoder));
        }
    }
}
