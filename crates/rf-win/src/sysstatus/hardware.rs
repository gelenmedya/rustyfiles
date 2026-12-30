use std::ffi::c_void;

use windows::Win32::Foundation::{FILETIME, FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::core::{s, w};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Readings {
    pub cpu: Option<u8>,
    pub gpu: Option<u8>,
    pub celsius: Option<u8>,
}

pub struct Sampler {
    times: Option<(u64, u64, u64)>,
    nvml: Option<Nvml>,
}

impl Sampler {
    pub fn start() -> Self {
        Self { times: None, nvml: Nvml::open() }
    }

    pub fn read(&mut self) -> Readings {
        let now = times();
        let cpu = self.times.zip(now).and_then(|(a, b)| cpu_load(a, b));
        self.times = now;
        let mut result = Readings { cpu, ..Default::default() };
        if let Some(nvml) = &self.nvml
            && !nvml.read(&mut result)
        {
            self.nvml = None;
            self.nvml = Nvml::open();
        }
        result
    }
}

fn times() -> Option<(u64, u64, u64)> {
    let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    let ticks = |v: FILETIME| u64::from(v.dwHighDateTime) << 32 | u64::from(v.dwLowDateTime);
    Some((ticks(idle), ticks(kernel), ticks(user)))
}

fn cpu_load(a: (u64, u64, u64), b: (u64, u64, u64)) -> Option<u8> {
    let idle = b.0.checked_sub(a.0)?;
    let total = b.1.checked_sub(a.1)?.checked_add(b.2.checked_sub(a.2)?)?;
    let busy = total.checked_sub(idle)?;
    Some(busy.checked_mul(100)?.checked_div(total)? as u8)
}

type Init = unsafe extern "C" fn() -> i32;
type ByIndex = unsafe extern "C" fn(u32, *mut *mut c_void) -> i32;
type Temperature = unsafe extern "C" fn(*mut c_void, i32, *mut u32) -> i32;
type Utilization = unsafe extern "C" fn(*mut c_void, *mut [u32; 2]) -> i32;

struct Nvml {
    lib: HMODULE,
    shutdown: Option<Init>,
    device: *mut c_void,
    temperature: Option<Temperature>,
    utilization: Option<Utilization>,
}

impl Drop for Nvml {
    fn drop(&mut self) {
        unsafe {
            if let Some(shutdown) = self.shutdown {
                shutdown();
            }
            let _ = FreeLibrary(self.lib);
        }
    }
}

impl Nvml {
    fn open() -> Option<Self> {
        unsafe {
            let lib = LoadLibraryExW(w!("nvml.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            let mut nvml = Self { lib, shutdown: None, device: std::ptr::null_mut(), temperature: None, utilization: None };
            let init: Init = std::mem::transmute(GetProcAddress(lib, s!("nvmlInit_v2"))?);
            let shutdown: Init = std::mem::transmute(GetProcAddress(lib, s!("nvmlShutdown"))?);
            let by_index: ByIndex = std::mem::transmute(GetProcAddress(lib, s!("nvmlDeviceGetHandleByIndex_v2"))?);
            if init() != 0 {
                return None;
            }
            nvml.shutdown = Some(shutdown);
            if by_index(0, &mut nvml.device) != 0 || nvml.device.is_null() {
                return None;
            }
            nvml.temperature = GetProcAddress(lib, s!("nvmlDeviceGetTemperature")).map(|p| std::mem::transmute(p));
            nvml.utilization = GetProcAddress(lib, s!("nvmlDeviceGetUtilizationRates")).map(|p| std::mem::transmute(p));
            Some(nvml)
        }
    }

    fn read(&self, out: &mut Readings) -> bool {
        const UNINITIALIZED: i32 = 1;
        const GPU_LOST: i32 = 15;
        if let Some(temperature) = self.temperature {
            let mut value = 0;
            match unsafe { temperature(self.device, 0, &mut value) } {
                0 if (1..150).contains(&value) => out.celsius = Some(value as u8),
                UNINITIALIZED | GPU_LOST => return false,
                _ => {}
            }
        }
        if let Some(utilization) = self.utilization {
            let mut rates = [0; 2];
            match unsafe { utilization(self.device, &mut rates) } {
                0 if rates[0] <= 100 => out.gpu = Some(rates[0] as u8),
                UNINITIALIZED | GPU_LOST => return false,
                _ => {}
            }
        }
        true
    }
}
