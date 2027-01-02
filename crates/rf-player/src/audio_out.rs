//! Ses çıkışı: Windows'ta WASAPI (paylaşımlı mod), Linux'ta PulseAudio/PipeWire (`libpulse.so.0`),
//! testler için sessiz, gerçek zamanlı ilerleyen `NullSink`.

use std::time::Instant;

/// Oynatıcının sesi yazdığı yer. `write` alabildiği kadarını alır (kare sayısı döner); `played_frames`
/// hoparlörden çıkmış kare sayısıdır ve oynatma saati bundan hesaplanır.
pub trait AudioSink: Send {
    fn sample_rate(&self) -> u32;
    fn channels(&self) -> u16;
    fn write(&mut self, interleaved: &[f32]) -> usize;
    fn played_frames(&self) -> u64;
    fn pause(&mut self, on: bool);
    fn set_volume(&mut self, v: f32);
    /// Kuyruktaki çalınmamış sesi atar (atlamada); `played_frames` sayacı korunur.
    fn flush(&mut self) {}
}

/// Sessiz çıkış: yazılanı gerçek zamanda "çalar" (yazılandan ileri gitmez). Arabellek 200 ms.
pub struct NullSink {
    rate: u32,
    channels: u16,
    written: u64,
    /// Duraklatıldığında ya da kuyruk bittiğinde donmuş çalınan sayı.
    base: u64,
    since: Option<Instant>,
    manual: u64,
}

impl NullSink {
    pub fn new(rate: u32, channels: u16) -> NullSink {
        NullSink { rate, channels, written: 0, base: 0, since: None, manual: 0 }
    }

    /// Testler için: saati elle ilerletir.
    pub fn advance_frames(&mut self, n: u64) {
        self.manual += n;
    }

    fn realtime(&self) -> u64 {
        let run = self.since.map_or(0, |t| (t.elapsed().as_secs_f64() * self.rate as f64) as u64);
        (self.base + run).min(self.written)
    }
}

impl AudioSink for NullSink {
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn channels(&self) -> u16 {
        self.channels
    }
    fn write(&mut self, interleaved: &[f32]) -> usize {
        let frames = (interleaved.len() / self.channels.max(1) as usize) as u64;
        let queued = self.written - self.realtime();
        let room = (self.rate as u64 / 5).saturating_sub(queued);
        let n = frames.min(room);
        if self.since.is_some() && self.realtime() == self.written {
            // Kuyruk boşalmıştı: saat yeni veriden başlar.
            self.base = self.written;
            self.since = Some(Instant::now());
        }
        self.written += n;
        n as usize
    }
    fn played_frames(&self) -> u64 {
        self.manual + self.realtime()
    }
    fn pause(&mut self, on: bool) {
        if on {
            self.base = self.realtime();
            self.since = None;
        } else if self.since.is_none() {
            self.since = Some(Instant::now());
        }
    }
    fn set_volume(&mut self, _v: f32) {}
    fn flush(&mut self) {
        self.base = self.realtime();
        self.written = self.base;
        if self.since.is_some() {
            self.since = Some(Instant::now());
        }
    }
}

#[cfg(windows)]
pub use wasapi::wasapi_sink;

#[cfg(not(windows))]
pub fn wasapi_sink() -> anyhow::Result<Box<dyn AudioSink>> {
    anyhow::bail!("WASAPI audio output is Windows-only")
}

/// The default audio output of the current OS (WASAPI on Windows, PulseAudio/PipeWire on Linux).
pub fn default_sink() -> anyhow::Result<Box<dyn AudioSink>> {
    #[cfg(windows)]
    {
        wasapi::wasapi_sink()
    }
    #[cfg(target_os = "linux")]
    {
        linux::linux_sink()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        anyhow::bail!("audio output is not supported on this platform")
    }
}

#[cfg(windows)]
mod wasapi {
    use super::AudioSink;
    use anyhow::Context;
    use windows::Win32::Media::Audio::{
        AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioClient,
        IAudioClock, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eConsole, eRender,
    };
    use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};

    const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
    /// Arabellek süresi (100 ns birimi): 100 ms.
    const BUFFER_HNS: i64 = 1_000_000;

    struct Wasapi {
        client: IAudioClient,
        render: IAudioRenderClient,
        clock: IAudioClock,
        clock_freq: u64,
        buffer_frames: u32,
        rate: u32,
        channels: u16,
        volume: f32,
        started: bool,
        paused: bool,
        /// Atlamada temizlenen kuyruk saat konumunu geri götürmesin diye eklenen düzeltme.
        played_offset: u64,
    }

    // WASAPI nesneleri serbest iş parçacıklıdır (MTA); çıkış tek bir iş parçacığından sürülür.
    unsafe impl Send for Wasapi {}

    /// Varsayılan hoparlöre paylaşımlı modda açılan çıkış (aygıtın örnekleme hızı ve kanal sayısıyla, 32 bit kayan nokta).
    pub fn wasapi_sink() -> anyhow::Result<Box<dyn AudioSink>> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).context("MMDeviceEnumerator")?;
            let dev = en.GetDefaultAudioEndpoint(eRender, eConsole).context("default audio endpoint")?;
            let mut client: IAudioClient = dev.Activate(CLSCTX_ALL, None).context("IAudioClient")?;
            let mix = client.GetMixFormat()?;
            let wf = *mix;
            let rate = wf.nSamplesPerSec;
            let mut channels = wf.nChannels;
            // The engine's own mix format, when it is 32-bit float (it nearly always is), is taken as it is: it carries the speakers'
            // channel mask. A plain WAVEFORMATEX with more than two channels has none, and some devices refuse it with "the parameter
            // is incorrect" (issue 660: a headset whose mix is 7.1 played nothing). Then plain float with conversion, then stereo.
            let float_mix = wf.wBitsPerSample == 32
                && (wf.wFormatTag == WAVE_FORMAT_IEEE_FLOAT || (wf.wFormatTag == 0xFFFE && (*(mix as *const WAVEFORMATEXTENSIBLE)).SubFormat.data1 == 3));
            let plain = |ch: u16| WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
                nChannels: ch,
                nSamplesPerSec: rate,
                nAvgBytesPerSec: rate * u32::from(ch) * 4,
                nBlockAlign: ch * 4,
                wBitsPerSample: 32,
                cbSize: 0,
            };
            let convert = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            let mut result = if float_mix {
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, BUFFER_HNS, 0, mix, None)
            } else {
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, convert, BUFFER_HNS, 0, &plain(channels), None)
            };
            if result.is_err() && float_mix {
                client = dev.Activate(CLSCTX_ALL, None).context("IAudioClient")?;
                result = client.Initialize(AUDCLNT_SHAREMODE_SHARED, convert, BUFFER_HNS, 0, &plain(channels), None);
            }
            if result.is_err() && channels > 2 {
                client = dev.Activate(CLSCTX_ALL, None).context("IAudioClient")?;
                channels = 2;
                result = client.Initialize(AUDCLNT_SHAREMODE_SHARED, convert, BUFFER_HNS, 0, &plain(2), None);
            }
            CoTaskMemFree(Some(mix as *const _));
            result?;
            let buffer_frames = client.GetBufferSize()?;
            let render: IAudioRenderClient = client.GetService()?;
            let clock: IAudioClock = client.GetService()?;
            let clock_freq = clock.GetFrequency()?;
            Ok(Box::new(Wasapi {
                client,
                render,
                clock,
                clock_freq,
                buffer_frames,
                rate,
                channels,
                volume: 1.0,
                started: false,
                paused: true,
                played_offset: 0,
            }))
        }
    }

    impl Wasapi {
        fn device_played(&self) -> u64 {
            let mut pos = 0u64;
            if unsafe { self.clock.GetPosition(&mut pos, None) }.is_err() || self.clock_freq == 0 {
                return 0;
            }
            (pos as u128 * self.rate as u128 / self.clock_freq as u128) as u64
        }
    }

    impl AudioSink for Wasapi {
        fn sample_rate(&self) -> u32 {
            self.rate
        }
        fn channels(&self) -> u16 {
            self.channels
        }
        fn write(&mut self, interleaved: &[f32]) -> usize {
            let ch = self.channels as usize;
            let padding = unsafe { self.client.GetCurrentPadding() }.unwrap_or(self.buffer_frames);
            let room = self.buffer_frames.saturating_sub(padding) as usize;
            let n = (interleaved.len() / ch).min(room);
            if n == 0 {
                return 0;
            }
            unsafe {
                let Ok(ptr) = self.render.GetBuffer(n as u32) else { return 0 };
                let out = std::slice::from_raw_parts_mut(ptr as *mut f32, n * ch);
                for (o, i) in out.iter_mut().zip(interleaved) {
                    *o = i * self.volume;
                }
                let _ = self.render.ReleaseBuffer(n as u32, 0);
                if !self.started && !self.paused {
                    let _ = self.client.Start();
                    self.started = true;
                }
            }
            n
        }
        fn played_frames(&self) -> u64 {
            self.device_played() + self.played_offset
        }
        fn pause(&mut self, on: bool) {
            self.paused = on;
            unsafe {
                if on {
                    let _ = self.client.Stop();
                    self.started = false;
                } else if !self.started {
                    let _ = self.client.Start();
                    self.started = true;
                }
            }
        }
        fn set_volume(&mut self, v: f32) {
            self.volume = v.clamp(0.0, 1.0);
        }
        fn flush(&mut self) {
            let before = self.played_frames();
            unsafe {
                let _ = self.client.Stop();
                let _ = self.client.Reset();
            }
            // Reset aygıt saatini sıfırlar: sayaç geri gitmesin.
            self.played_offset = before.saturating_sub(self.device_played());
            self.started = false;
            if !self.paused {
                unsafe {
                    let _ = self.client.Start();
                }
                self.started = true;
            }
        }
    }

    impl Drop for Wasapi {
        fn drop(&mut self) {
            unsafe {
                let _ = self.client.Stop();
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::AudioSink;
    use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    const RATE: u32 = 48_000;
    const CHANNELS: u16 = 2;
    const FRAME_BYTES: usize = CHANNELS as usize * std::mem::size_of::<f32>();

    /// Opens the default Linux audio output through PulseAudio / PipeWire (`libpulse.so.0`).
    pub fn linux_sink() -> anyhow::Result<Box<dyn AudioSink>> {
        pulse::open()
    }

    unsafe fn dlopen_first(names: &[&CStr]) -> anyhow::Result<*mut c_void> {
        for name in names {
            let h = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            if !h.is_null() {
                return Ok(h);
            }
        }
        anyhow::bail!("library not found: {}", names[0].to_string_lossy())
    }

    unsafe fn load_sym<T: Copy>(handle: *mut c_void, name: &CStr) -> anyhow::Result<T> {
        let p = unsafe { libc::dlsym(handle, name.as_ptr()) };
        if p.is_null() {
            anyhow::bail!("missing symbol {}", name.to_string_lossy());
        }
        Ok(unsafe { std::mem::transmute_copy(&p) })
    }

    /// Clamps `raw` against monotonic clock progression and rebases cleanly after a stream flush.
    #[derive(Default)]
    struct MonoClock {
        offset: AtomicU64,
        high_water: AtomicU64,
        rebase_next: AtomicBool,
    }

    impl MonoClock {
        fn on_flush(&self) {
            self.rebase_next.store(true, Ordering::Relaxed);
        }

        fn update(&self, raw: u64) -> u64 {
            let prev = self.high_water.load(Ordering::Relaxed);
            if self.rebase_next.swap(false, Ordering::Relaxed) {
                // Rebase onto the server's post-flush counter (which may reset to 0 or keep counting).
                if raw <= prev {
                    self.offset.store(prev - raw, Ordering::Relaxed);
                    return prev;
                }
                self.offset.store(0, Ordering::Relaxed);
                self.high_water.store(raw, Ordering::Relaxed);
                return raw;
            }
            let cur = raw.saturating_add(self.offset.load(Ordering::Relaxed));
            if cur > prev {
                self.high_water.store(cur, Ordering::Relaxed);
                cur
            } else {
                prev
            }
        }

        fn last(&self) -> u64 {
            self.high_water.load(Ordering::Relaxed)
        }
    }

    mod pulse {
        use super::*;

        #[cfg(target_endian = "little")]
        const PA_SAMPLE_FLOAT32NE: c_int = 5;
        #[cfg(target_endian = "big")]
        const PA_SAMPLE_FLOAT32NE: c_int = 6;

        const PA_CONTEXT_READY: c_int = 4;
        const PA_CONTEXT_FAILED: c_int = 5;
        const PA_CONTEXT_TERMINATED: c_int = 6;

        const PA_STREAM_READY: c_int = 2;
        const PA_STREAM_FAILED: c_int = 3;
        const PA_STREAM_TERMINATED: c_int = 4;

        const PA_STREAM_START_CORKED: c_uint = 0x1;
        const PA_STREAM_INTERPOLATE_TIMING: c_uint = 0x2;
        const PA_STREAM_AUTO_TIMING_UPDATE: c_uint = 0x8;
        const PA_STREAM_ADJUST_LATENCY: c_uint = 0x2000;

        const PA_SEEK_RELATIVE: c_int = 0;
        const PA_OPERATION_RUNNING: c_int = 0;

        #[repr(C)]
        struct PaSampleSpec {
            format: c_int,
            rate: u32,
            channels: u8,
        }

        #[repr(C)]
        struct PaBufferAttr {
            maxlength: u32,
            tlength: u32,
            prebuf: u32,
            minreq: u32,
            fragsize: u32,
        }

        type NotifyCb = Option<extern "C" fn(*mut c_void, *mut c_void)>;
        type SuccessCb = Option<extern "C" fn(*mut c_void, c_int, *mut c_void)>;

        struct Api {
            threaded_mainloop_new: unsafe extern "C" fn() -> *mut c_void,
            threaded_mainloop_free: unsafe extern "C" fn(*mut c_void),
            threaded_mainloop_start: unsafe extern "C" fn(*mut c_void) -> c_int,
            threaded_mainloop_stop: unsafe extern "C" fn(*mut c_void),
            threaded_mainloop_lock: unsafe extern "C" fn(*mut c_void),
            threaded_mainloop_unlock: unsafe extern "C" fn(*mut c_void),
            threaded_mainloop_wait: unsafe extern "C" fn(*mut c_void),
            threaded_mainloop_signal: unsafe extern "C" fn(*mut c_void, c_int),
            threaded_mainloop_get_api: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
            context_new: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
            context_unref: unsafe extern "C" fn(*mut c_void),
            context_set_state_callback: unsafe extern "C" fn(*mut c_void, NotifyCb, *mut c_void),
            context_connect: unsafe extern "C" fn(*mut c_void, *const c_char, c_uint, *const c_void) -> c_int,
            context_disconnect: unsafe extern "C" fn(*mut c_void),
            context_get_state: unsafe extern "C" fn(*mut c_void) -> c_int,
            stream_new: unsafe extern "C" fn(*mut c_void, *const c_char, *const PaSampleSpec, *const c_void) -> *mut c_void,
            stream_unref: unsafe extern "C" fn(*mut c_void),
            stream_set_state_callback: unsafe extern "C" fn(*mut c_void, NotifyCb, *mut c_void),
            stream_connect_playback: unsafe extern "C" fn(*mut c_void, *const c_char, *const PaBufferAttr, c_uint, *const c_void, *mut c_void) -> c_int,
            stream_disconnect: unsafe extern "C" fn(*mut c_void) -> c_int,
            stream_get_state: unsafe extern "C" fn(*mut c_void) -> c_int,
            stream_writable_size: unsafe extern "C" fn(*const c_void) -> usize,
            stream_write: unsafe extern "C" fn(*mut c_void, *const c_void, usize, *const c_void, i64, c_int) -> c_int,
            stream_get_time: unsafe extern "C" fn(*mut c_void, *mut u64) -> c_int,
            stream_cork: unsafe extern "C" fn(*mut c_void, c_int, SuccessCb, *mut c_void) -> *mut c_void,
            stream_flush: unsafe extern "C" fn(*mut c_void, SuccessCb, *mut c_void) -> *mut c_void,
            operation_unref: unsafe extern "C" fn(*mut c_void),
            operation_get_state: unsafe extern "C" fn(*mut c_void) -> c_int,
        }

        // All fields are immutable C function pointers loaded once for the life of the process.
        unsafe impl Send for Api {}
        unsafe impl Sync for Api {}

        static API: OnceLock<Result<Api, String>> = OnceLock::new();

        fn api() -> anyhow::Result<&'static Api> {
            API.get_or_init(|| unsafe {
                let h = dlopen_first(&[c"libpulse.so.0", c"libpulse.so"]).map_err(|e| e.to_string())?;
                macro_rules! sym {
                    ($name:literal) => {
                        load_sym(h, $name).map_err(|e| e.to_string())?
                    };
                }
                Ok(Api {
                    threaded_mainloop_new: sym!(c"pa_threaded_mainloop_new"),
                    threaded_mainloop_free: sym!(c"pa_threaded_mainloop_free"),
                    threaded_mainloop_start: sym!(c"pa_threaded_mainloop_start"),
                    threaded_mainloop_stop: sym!(c"pa_threaded_mainloop_stop"),
                    threaded_mainloop_lock: sym!(c"pa_threaded_mainloop_lock"),
                    threaded_mainloop_unlock: sym!(c"pa_threaded_mainloop_unlock"),
                    threaded_mainloop_wait: sym!(c"pa_threaded_mainloop_wait"),
                    threaded_mainloop_signal: sym!(c"pa_threaded_mainloop_signal"),
                    threaded_mainloop_get_api: sym!(c"pa_threaded_mainloop_get_api"),
                    context_new: sym!(c"pa_context_new"),
                    context_unref: sym!(c"pa_context_unref"),
                    context_set_state_callback: sym!(c"pa_context_set_state_callback"),
                    context_connect: sym!(c"pa_context_connect"),
                    context_disconnect: sym!(c"pa_context_disconnect"),
                    context_get_state: sym!(c"pa_context_get_state"),
                    stream_new: sym!(c"pa_stream_new"),
                    stream_unref: sym!(c"pa_stream_unref"),
                    stream_set_state_callback: sym!(c"pa_stream_set_state_callback"),
                    stream_connect_playback: sym!(c"pa_stream_connect_playback"),
                    stream_disconnect: sym!(c"pa_stream_disconnect"),
                    stream_get_state: sym!(c"pa_stream_get_state"),
                    stream_writable_size: sym!(c"pa_stream_writable_size"),
                    stream_write: sym!(c"pa_stream_write"),
                    stream_get_time: sym!(c"pa_stream_get_time"),
                    stream_cork: sym!(c"pa_stream_cork"),
                    stream_flush: sym!(c"pa_stream_flush"),
                    operation_unref: sym!(c"pa_operation_unref"),
                    operation_get_state: sym!(c"pa_operation_get_state"),
                })
            })
            .as_ref()
            .map_err(|e| anyhow::anyhow!("{e}"))
        }

        extern "C" fn signal_state(_obj: *mut c_void, ml: *mut c_void) {
            if let Some(Ok(a)) = API.get() {
                unsafe { (a.threaded_mainloop_signal)(ml, 0) };
            }
        }

        extern "C" fn signal_success(_stream: *mut c_void, _ok: c_int, ml: *mut c_void) {
            if let Some(Ok(a)) = API.get() {
                unsafe { (a.threaded_mainloop_signal)(ml, 0) };
            }
        }

        struct PulseSink {
            api: &'static Api,
            ml: *mut c_void,
            ctx: *mut c_void,
            stream: *mut c_void,
            volume: f32,
            paused: bool,
            scratch: Vec<f32>,
            clock: MonoClock,
        }

        // Owned solely by the player-clock thread; all PulseAudio calls synchronize on `ml`.
        unsafe impl Send for PulseSink {}

        impl PulseSink {
            fn wait_op_locked(&self, op: *mut c_void) {
                if op.is_null() {
                    return;
                }
                unsafe {
                    while (self.api.operation_get_state)(op) == PA_OPERATION_RUNNING
                        && (self.api.context_get_state)(self.ctx) == PA_CONTEXT_READY
                        && (self.api.stream_get_state)(self.stream) == PA_STREAM_READY
                    {
                        (self.api.threaded_mainloop_wait)(self.ml);
                    }
                    (self.api.operation_unref)(op);
                }
            }
        }

        pub fn open() -> anyhow::Result<Box<dyn AudioSink>> {
            open_server(None)
        }

        pub(super) fn open_server(server: Option<&CStr>) -> anyhow::Result<Box<dyn AudioSink>> {
            let a = api()?;
            unsafe {
                let ml = (a.threaded_mainloop_new)();
                if ml.is_null() {
                    anyhow::bail!("pa_threaded_mainloop_new failed");
                }
                if (a.threaded_mainloop_start)(ml) < 0 {
                    (a.threaded_mainloop_free)(ml);
                    anyhow::bail!("pa_threaded_mainloop_start failed");
                }
                (a.threaded_mainloop_lock)(ml);

                let cleanup_ctx = |ctx: *mut c_void, disconnect: bool| {
                    (a.context_set_state_callback)(ctx, None, null_mut());
                    if disconnect {
                        (a.context_disconnect)(ctx);
                    }
                    (a.context_unref)(ctx);
                    (a.threaded_mainloop_unlock)(ml);
                    (a.threaded_mainloop_stop)(ml);
                    (a.threaded_mainloop_free)(ml);
                };

                let mainloop_api = (a.threaded_mainloop_get_api)(ml);
                let ctx = (a.context_new)(mainloop_api, c"rustyfiles".as_ptr());
                if ctx.is_null() {
                    (a.threaded_mainloop_unlock)(ml);
                    (a.threaded_mainloop_stop)(ml);
                    (a.threaded_mainloop_free)(ml);
                    anyhow::bail!("pa_context_new failed");
                }
                (a.context_set_state_callback)(ctx, Some(signal_state), ml);
                let server_ptr = server.map_or(null(), CStr::as_ptr);
                if (a.context_connect)(ctx, server_ptr, 0, null()) < 0 {
                    cleanup_ctx(ctx, false);
                    anyhow::bail!("pa_context_connect failed");
                }
                let mut ctx_ready = false;
                loop {
                    match (a.context_get_state)(ctx) {
                        PA_CONTEXT_READY => {
                            ctx_ready = true;
                            break;
                        }
                        PA_CONTEXT_FAILED | PA_CONTEXT_TERMINATED => break,
                        _ => (a.threaded_mainloop_wait)(ml),
                    }
                }
                if !ctx_ready {
                    cleanup_ctx(ctx, true);
                    anyhow::bail!("could not connect to PulseAudio/PipeWire");
                }

                let ss = PaSampleSpec { format: PA_SAMPLE_FLOAT32NE, rate: RATE, channels: CHANNELS as u8 };
                let stream = (a.stream_new)(ctx, c"Playback".as_ptr(), &ss, null());
                if stream.is_null() {
                    cleanup_ctx(ctx, true);
                    anyhow::bail!("pa_stream_new failed");
                }
                (a.stream_set_state_callback)(stream, Some(signal_state), ml);
                // 100 ms target buffer (matching WASAPI's BUFFER_HNS); prebuf = 0 starts playback immediately on uncork.
                let attr = PaBufferAttr {
                    maxlength: u32::MAX,
                    tlength: (RATE / 10) * FRAME_BYTES as u32,
                    prebuf: 0,
                    minreq: u32::MAX,
                    fragsize: u32::MAX,
                };
                let flags = PA_STREAM_START_CORKED | PA_STREAM_INTERPOLATE_TIMING | PA_STREAM_AUTO_TIMING_UPDATE | PA_STREAM_ADJUST_LATENCY;
                let mut stream_ready = false;
                if (a.stream_connect_playback)(stream, null(), &attr, flags, null(), null_mut()) == 0 {
                    loop {
                        if (a.context_get_state)(ctx) != PA_CONTEXT_READY {
                            break;
                        }
                        match (a.stream_get_state)(stream) {
                            PA_STREAM_READY => {
                                stream_ready = true;
                                break;
                            }
                            PA_STREAM_FAILED | PA_STREAM_TERMINATED => break,
                            _ => (a.threaded_mainloop_wait)(ml),
                        }
                    }
                }
                (a.threaded_mainloop_unlock)(ml);

                let sink = PulseSink {
                    api: a,
                    ml,
                    ctx,
                    stream,
                    volume: 1.0,
                    paused: true,
                    scratch: Vec::new(),
                    clock: MonoClock::default(),
                };
                if !stream_ready {
                    drop(sink);
                    anyhow::bail!("pa_stream_connect_playback failed");
                }
                Ok(Box::new(sink))
            }
        }

        impl AudioSink for PulseSink {
            fn sample_rate(&self) -> u32 {
                RATE
            }
            fn channels(&self) -> u16 {
                CHANNELS
            }
            fn write(&mut self, interleaved: &[f32]) -> usize {
                let ch = CHANNELS as usize;
                let avail_in = interleaved.len() / ch;
                if avail_in == 0 {
                    return 0;
                }
                unsafe {
                    (self.api.threaded_mainloop_lock)(self.ml);
                    let written = if (self.api.stream_get_state)(self.stream) == PA_STREAM_READY {
                        let writable = (self.api.stream_writable_size)(self.stream);
                        let room = if writable == usize::MAX { 0 } else { writable / FRAME_BYTES };
                        let n = avail_in.min(room);
                        if n > 0 {
                            let samples = n * ch;
                            self.scratch.clear();
                            self.scratch.extend(interleaved[..samples].iter().map(|&s| s * self.volume));
                            if (self.api.stream_write)(self.stream, self.scratch.as_ptr().cast(), samples * 4, null(), 0, PA_SEEK_RELATIVE) == 0 {
                                n
                            } else {
                                0
                            }
                        } else {
                            0
                        }
                    } else {
                        0
                    };
                    (self.api.threaded_mainloop_unlock)(self.ml);
                    written
                }
            }
            fn played_frames(&self) -> u64 {
                unsafe {
                    (self.api.threaded_mainloop_lock)(self.ml);
                    let mut usec = 0u64;
                    let ok = (self.api.stream_get_state)(self.stream) == PA_STREAM_READY
                        && (self.api.stream_get_time)(self.stream, &mut usec) == 0;
                    (self.api.threaded_mainloop_unlock)(self.ml);
                    if ok {
                        let raw = (usec as u128 * RATE as u128 / 1_000_000) as u64;
                        self.clock.update(raw)
                    } else {
                        self.clock.last()
                    }
                }
            }
            fn pause(&mut self, on: bool) {
                if self.paused == on {
                    return;
                }
                self.paused = on;
                unsafe {
                    (self.api.threaded_mainloop_lock)(self.ml);
                    if (self.api.stream_get_state)(self.stream) == PA_STREAM_READY {
                        let op = (self.api.stream_cork)(self.stream, c_int::from(on), Some(signal_success), self.ml);
                        self.wait_op_locked(op);
                    }
                    (self.api.threaded_mainloop_unlock)(self.ml);
                }
            }
            fn set_volume(&mut self, v: f32) {
                self.volume = v.clamp(0.0, 1.0);
            }
            fn flush(&mut self) {
                let _ = self.played_frames();
                unsafe {
                    (self.api.threaded_mainloop_lock)(self.ml);
                    if (self.api.stream_get_state)(self.stream) == PA_STREAM_READY {
                        let op = (self.api.stream_flush)(self.stream, Some(signal_success), self.ml);
                        self.wait_op_locked(op);
                    }
                    (self.api.threaded_mainloop_unlock)(self.ml);
                }
                self.clock.on_flush();
            }
        }

        impl Drop for PulseSink {
            fn drop(&mut self) {
                unsafe {
                    (self.api.threaded_mainloop_lock)(self.ml);
                    (self.api.stream_set_state_callback)(self.stream, None, null_mut());
                    let _ = (self.api.stream_disconnect)(self.stream);
                    (self.api.stream_unref)(self.stream);
                    (self.api.context_set_state_callback)(self.ctx, None, null_mut());
                    (self.api.context_disconnect)(self.ctx);
                    (self.api.context_unref)(self.ctx);
                    (self.api.threaded_mainloop_unlock)(self.ml);
                    (self.api.threaded_mainloop_stop)(self.ml);
                    (self.api.threaded_mainloop_free)(self.ml);
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{MonoClock, pulse};

        #[test]
        fn mono_clock_rebases_cleanly_after_flush_whether_server_resets_or_not() {
            let c = MonoClock::default();
            assert_eq!(c.update(4800), 4800);
            // Small jitter backwards never moves the clock backwards.
            assert_eq!(c.update(4750), 4800);
            assert_eq!(c.update(9600), 9600);
            // Case 1: server resets stream time to 0 on flush.
            c.on_flush();
            assert_eq!(c.update(0), 9600);
            assert_eq!(c.update(480), 10_080);
            // Case 2: server keeps advancing from an existing value on flush.
            c.on_flush();
            assert_eq!(c.update(12_000), 12_000);
            assert_eq!(c.update(12_480), 12_480);
        }

        #[test]
        fn unreachable_sound_server_returns_an_error_cleanly() {
            assert!(pulse::open_server(Some(c"unix:/nonexistent/rustyfiles-no-sound-server")).is_err());
        }
    }
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod device_tests {
    /// Manual, needs a sound device: the default output opens (issue 660: a multi-channel headset refused the plain format). Plays
    /// nothing. `cargo test -p rf-player --lib device_tests -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn the_default_output_opens() {
        let sink = super::default_sink().expect("the default output opens");
        println!("rate {} channels {}", sink.sample_rate(), sink.channels());
    }

    /// Manual, needs a sound device: plays silence, checks the hardware clock advances, flushes (seek), keeps advancing, and pauses.
    #[test]
    #[ignore]
    fn silence_advances_clock_across_flush_and_pause() {
        let mut sink = super::default_sink().expect("default sink");
        let ch = sink.channels() as usize;
        let silence = vec![0.0f32; 1024 * ch];
        sink.set_volume(0.5);
        sink.pause(false);
        for _ in 0..35 {
            sink.write(&silence);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let p1 = sink.played_frames();
        assert!(p1 > 0, "expected played_frames to advance, got {p1}");
        sink.flush();
        let after_flush = sink.played_frames();
        assert!(after_flush >= p1, "flush must not move clock backwards ({after_flush} < {p1})");
        for _ in 0..30 {
            sink.write(&silence);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let p2 = sink.played_frames();
        assert!(p2 > after_flush, "expected clock to keep advancing after flush ({p2} <= {after_flush})");
        sink.pause(true);
        std::thread::sleep(std::time::Duration::from_millis(80));
        let paused_a = sink.played_frames();
        std::thread::sleep(std::time::Duration::from_millis(150));
        let paused_b = sink.played_frames();
        println!("p1={p1} after_flush={after_flush} p2={p2} paused={paused_a}->{paused_b}");
        assert!(paused_b.saturating_sub(paused_a) < sink.sample_rate() as u64 / 10, "clock kept running while paused ({paused_a} -> {paused_b})");
    }
}
