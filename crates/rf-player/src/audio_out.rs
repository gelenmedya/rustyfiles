//! Ses çıkışı: WASAPI (paylaşımlı mod) ve testler için sessiz, gerçek zamanlı ilerleyen `NullSink`.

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

#[cfg(target_os = "linux")]
pub use pulse::pulse_sink as wasapi_sink;

#[cfg(not(any(windows, target_os = "linux")))]
pub fn wasapi_sink() -> anyhow::Result<Box<dyn AudioSink>> {
    anyhow::bail!("WASAPI audio output is Windows-only")
}

#[cfg(target_os = "linux")]
mod pulse {
    use std::ffi::{CStr, c_char, c_int, c_void};
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    use anyhow::{anyhow, bail};

    use super::AudioSink;

    const PA_SAMPLE_FLOAT32LE: c_int = 5;
    const PA_SAMPLE_FLOAT32BE: c_int = 6;

    const PA_CONTEXT_READY: c_int = 4;
    const PA_CONTEXT_FAILED: c_int = 5;
    const PA_CONTEXT_TERMINATED: c_int = 6;

    const PA_STREAM_READY: c_int = 2;
    const PA_STREAM_FAILED: c_int = 3;
    const PA_STREAM_TERMINATED: c_int = 4;

    const PA_STREAM_START_CORKED: u32 = 0x0001;
    const PA_STREAM_INTERPOLATE_TIMING: u32 = 0x0002;
    const PA_STREAM_AUTO_TIMING_UPDATE: u32 = 0x0008;
    const PA_STREAM_ADJUST_LATENCY: u32 = 0x2000;

    const PA_SEEK_RELATIVE: c_int = 0;

    /// Target stream latency and maximum in-flight frames (~120 ms at 48 kHz), keeping volume/pause/seek responsive.
    const DEFAULT_RATE: u32 = 48_000;
    const DEFAULT_CHANNELS: u8 = 2;
    const BUFFER_MS: u32 = 120;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct SampleSpec {
        format: c_int,
        rate: u32,
        channels: u8,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct BufferAttr {
        maxlength: u32,
        tlength: u32,
        prebuf: u32,
        minreq: u32,
        fragsize: u32,
    }

    struct PulseLib {
        threaded_mainloop_new: unsafe extern "C" fn() -> *mut c_void,
        threaded_mainloop_free: unsafe extern "C" fn(*mut c_void),
        threaded_mainloop_get_api: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
        threaded_mainloop_start: unsafe extern "C" fn(*mut c_void) -> c_int,
        threaded_mainloop_stop: unsafe extern "C" fn(*mut c_void),
        threaded_mainloop_lock: unsafe extern "C" fn(*mut c_void),
        threaded_mainloop_unlock: unsafe extern "C" fn(*mut c_void),

        context_new: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
        context_unref: unsafe extern "C" fn(*mut c_void),
        context_connect: unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *const c_void) -> c_int,
        context_disconnect: unsafe extern "C" fn(*mut c_void),
        context_get_state: unsafe extern "C" fn(*const c_void) -> c_int,

        stream_new: unsafe extern "C" fn(*mut c_void, *const c_char, *const SampleSpec, *const c_void) -> *mut c_void,
        stream_unref: unsafe extern "C" fn(*mut c_void),
        stream_connect_playback: unsafe extern "C" fn(
            *mut c_void,
            *const c_char,
            *const BufferAttr,
            u32,
            *const c_void,
            *mut c_void,
        ) -> c_int,
        stream_disconnect: unsafe extern "C" fn(*mut c_void) -> c_int,
        stream_get_state: unsafe extern "C" fn(*const c_void) -> c_int,
        stream_get_sample_spec: unsafe extern "C" fn(*mut c_void) -> *const SampleSpec,
        stream_writable_size: unsafe extern "C" fn(*const c_void) -> usize,
        stream_write: unsafe extern "C" fn(
            *mut c_void,
            *const c_void,
            usize,
            Option<unsafe extern "C" fn(*mut c_void)>,
            i64,
            c_int,
        ) -> c_int,
        stream_cork: unsafe extern "C" fn(*mut c_void, c_int, *const c_void, *mut c_void) -> *mut c_void,
        stream_flush: unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void) -> *mut c_void,
        stream_update_timing_info: unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void) -> *mut c_void,
        stream_get_time: unsafe extern "C" fn(*mut c_void, *mut u64) -> c_int,

        operation_unref: unsafe extern "C" fn(*mut c_void),
    }

    unsafe impl Send for PulseLib {}
    unsafe impl Sync for PulseLib {}

    unsafe fn sym<T: Copy>(handle: *mut c_void, name: &CStr) -> anyhow::Result<T> {
        let p = unsafe { libc::dlsym(handle, name.as_ptr()) };
        if p.is_null() {
            bail!("libpulse missing symbol {}", name.to_string_lossy());
        }
        Ok(unsafe { std::mem::transmute_copy(&p) })
    }

    fn lib() -> anyhow::Result<&'static PulseLib> {
        static LIB: OnceLock<Result<PulseLib, String>> = OnceLock::new();
        LIB.get_or_init(|| unsafe {
            let handle = libc::dlopen(c"libpulse.so.0".as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
            if handle.is_null() {
                return Err("libpulse.so.0 not available".into());
            }
            let load = || -> anyhow::Result<PulseLib> {
                Ok(PulseLib {
                    threaded_mainloop_new: sym(handle, c"pa_threaded_mainloop_new")?,
                    threaded_mainloop_free: sym(handle, c"pa_threaded_mainloop_free")?,
                    threaded_mainloop_get_api: sym(handle, c"pa_threaded_mainloop_get_api")?,
                    threaded_mainloop_start: sym(handle, c"pa_threaded_mainloop_start")?,
                    threaded_mainloop_stop: sym(handle, c"pa_threaded_mainloop_stop")?,
                    threaded_mainloop_lock: sym(handle, c"pa_threaded_mainloop_lock")?,
                    threaded_mainloop_unlock: sym(handle, c"pa_threaded_mainloop_unlock")?,
                    context_new: sym(handle, c"pa_context_new")?,
                    context_unref: sym(handle, c"pa_context_unref")?,
                    context_connect: sym(handle, c"pa_context_connect")?,
                    context_disconnect: sym(handle, c"pa_context_disconnect")?,
                    context_get_state: sym(handle, c"pa_context_get_state")?,
                    stream_new: sym(handle, c"pa_stream_new")?,
                    stream_unref: sym(handle, c"pa_stream_unref")?,
                    stream_connect_playback: sym(handle, c"pa_stream_connect_playback")?,
                    stream_disconnect: sym(handle, c"pa_stream_disconnect")?,
                    stream_get_state: sym(handle, c"pa_stream_get_state")?,
                    stream_get_sample_spec: sym(handle, c"pa_stream_get_sample_spec")?,
                    stream_writable_size: sym(handle, c"pa_stream_writable_size")?,
                    stream_write: sym(handle, c"pa_stream_write")?,
                    stream_cork: sym(handle, c"pa_stream_cork")?,
                    stream_flush: sym(handle, c"pa_stream_flush")?,
                    stream_update_timing_info: sym(handle, c"pa_stream_update_timing_info")?,
                    stream_get_time: sym(handle, c"pa_stream_get_time")?,
                    operation_unref: sym(handle, c"pa_operation_unref")?,
                })
            };
            load().map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(|e| anyhow!("{e}"))
    }

    struct PulseSink {
        pa: &'static PulseLib,
        ml: *mut c_void,
        ctx: *mut c_void,
        stream: *mut c_void,
        rate: u32,
        channels: u16,
        max_queued_frames: u64,
        volume: f32,
        paused: bool,
        scratch: Vec<f32>,
        written_epoch: u64,
        base_played: u64,
        last_played: std::cell::Cell<u64>,
    }

    // PulseAudio objects are guarded by `pa_threaded_mainloop_lock` and `PulseSink` is owned by a single player thread.
    unsafe impl Send for PulseSink {}

    pub fn pulse_sink() -> anyhow::Result<Box<dyn AudioSink>> {
        let pa = lib()?;
        unsafe {
            let ml = (pa.threaded_mainloop_new)();
            if ml.is_null() {
                bail!("pa_threaded_mainloop_new failed");
            }
            let api = (pa.threaded_mainloop_get_api)(ml);
            let ctx = (pa.context_new)(api, c"rustyfiles".as_ptr());
            if ctx.is_null() {
                (pa.threaded_mainloop_free)(ml);
                bail!("pa_context_new failed");
            }
            if (pa.context_connect)(ctx, null(), 0, null()) < 0 {
                (pa.context_unref)(ctx);
                (pa.threaded_mainloop_free)(ml);
                bail!("PulseAudio/PipeWire server unavailable");
            }
            if (pa.threaded_mainloop_start)(ml) < 0 {
                (pa.context_disconnect)(ctx);
                (pa.context_unref)(ctx);
                (pa.threaded_mainloop_free)(ml);
                bail!("pa_threaded_mainloop_start failed");
            }

            let deadline = Instant::now() + Duration::from_millis(1500);
            loop {
                (pa.threaded_mainloop_lock)(ml);
                let st = (pa.context_get_state)(ctx);
                (pa.threaded_mainloop_unlock)(ml);
                if st == PA_CONTEXT_READY {
                    break;
                }
                if st == PA_CONTEXT_FAILED || st == PA_CONTEXT_TERMINATED || Instant::now() >= deadline {
                    (pa.threaded_mainloop_lock)(ml);
                    (pa.context_disconnect)(ctx);
                    (pa.context_unref)(ctx);
                    (pa.threaded_mainloop_unlock)(ml);
                    (pa.threaded_mainloop_stop)(ml);
                    (pa.threaded_mainloop_free)(ml);
                    bail!("PulseAudio/PipeWire context did not become ready (state {st})");
                }
                std::thread::sleep(Duration::from_millis(4));
            }

            let format = if cfg!(target_endian = "little") { PA_SAMPLE_FLOAT32LE } else { PA_SAMPLE_FLOAT32BE };
            let spec = SampleSpec { format, rate: DEFAULT_RATE, channels: DEFAULT_CHANNELS };
            let frame_bytes = u32::from(DEFAULT_CHANNELS) * 4;
            let max_queued_frames = u64::from(DEFAULT_RATE) * u64::from(BUFFER_MS) / 1000;
            let tlength = (max_queued_frames as u32) * frame_bytes;
            let attr = BufferAttr {
                maxlength: tlength * 2,
                tlength,
                prebuf: 0,
                minreq: u32::MAX,
                fragsize: u32::MAX,
            };
            let flags = PA_STREAM_START_CORKED
                | PA_STREAM_INTERPOLATE_TIMING
                | PA_STREAM_AUTO_TIMING_UPDATE
                | PA_STREAM_ADJUST_LATENCY;

            (pa.threaded_mainloop_lock)(ml);
            let stream = (pa.stream_new)(ctx, c"preview".as_ptr(), &spec, null());
            let connected = if stream.is_null() {
                -1
            } else {
                (pa.stream_connect_playback)(stream, null(), &attr, flags, null(), null_mut())
            };
            (pa.threaded_mainloop_unlock)(ml);

            if stream.is_null() || connected < 0 {
                (pa.threaded_mainloop_lock)(ml);
                if !stream.is_null() {
                    (pa.stream_unref)(stream);
                }
                (pa.context_disconnect)(ctx);
                (pa.context_unref)(ctx);
                (pa.threaded_mainloop_unlock)(ml);
                (pa.threaded_mainloop_stop)(ml);
                (pa.threaded_mainloop_free)(ml);
                bail!("PulseAudio/PipeWire playback stream connection failed");
            }

            loop {
                (pa.threaded_mainloop_lock)(ml);
                let sst = (pa.stream_get_state)(stream);
                (pa.threaded_mainloop_unlock)(ml);
                if sst == PA_STREAM_READY {
                    break;
                }
                if sst == PA_STREAM_FAILED || sst == PA_STREAM_TERMINATED || Instant::now() >= deadline {
                    (pa.threaded_mainloop_lock)(ml);
                    let _ = (pa.stream_disconnect)(stream);
                    (pa.stream_unref)(stream);
                    (pa.context_disconnect)(ctx);
                    (pa.context_unref)(ctx);
                    (pa.threaded_mainloop_unlock)(ml);
                    (pa.threaded_mainloop_stop)(ml);
                    (pa.threaded_mainloop_free)(ml);
                    bail!("PulseAudio/PipeWire stream did not become ready (state {sst})");
                }
                std::thread::sleep(Duration::from_millis(4));
            }

            (pa.threaded_mainloop_lock)(ml);
            let actual = (pa.stream_get_sample_spec)(stream).as_ref().copied().unwrap_or(spec);
            (pa.threaded_mainloop_unlock)(ml);

            let rate = actual.rate.max(8000);
            let channels = u16::from(actual.channels.max(1));
            let max_queued_frames = u64::from(rate) * u64::from(BUFFER_MS) / 1000;

            Ok(Box::new(PulseSink {
                pa,
                ml,
                ctx,
                stream,
                rate,
                channels,
                max_queued_frames,
                volume: 1.0,
                paused: true,
                scratch: Vec::new(),
                written_epoch: 0,
                base_played: 0,
                last_played: std::cell::Cell::new(0),
            }))
        }
    }

    impl PulseSink {
        fn raw_stream_frames(&self) -> u64 {
            let mut usec = 0u64;
            let rc = unsafe {
                (self.pa.threaded_mainloop_lock)(self.ml);
                let rc = (self.pa.stream_get_time)(self.stream, &mut usec);
                (self.pa.threaded_mainloop_unlock)(self.ml);
                rc
            };
            if rc != 0 {
                return self.last_played.get();
            }
            let frames = (u128::from(usec) * u128::from(self.rate) / 1_000_000) as u64;
            let prev = self.last_played.get();
            let monotonic = frames.max(prev);
            self.last_played.set(monotonic);
            monotonic
        }
    }

    impl AudioSink for PulseSink {
        fn sample_rate(&self) -> u32 {
            self.rate
        }
        fn channels(&self) -> u16 {
            self.channels
        }
        fn write(&mut self, interleaved: &[f32]) -> usize {
            let ch = self.channels as usize;
            if ch == 0 || interleaved.len() < ch {
                return 0;
            }
            let played_now = self.raw_stream_frames();
            let played_in_epoch = played_now.saturating_sub(self.base_played);
            let in_flight = self.written_epoch.saturating_sub(played_in_epoch);
            let cap_room = self.max_queued_frames.saturating_sub(in_flight) as usize;
            if cap_room == 0 {
                return 0;
            }

            let frame_bytes = ch * std::mem::size_of::<f32>();
            unsafe {
                (self.pa.threaded_mainloop_lock)(self.ml);
                let writable_bytes = (self.pa.stream_writable_size)(self.stream);
                if writable_bytes == usize::MAX || writable_bytes < frame_bytes {
                    (self.pa.threaded_mainloop_unlock)(self.ml);
                    return 0;
                }
                let server_room = writable_bytes / frame_bytes;
                let n = (interleaved.len() / ch).min(cap_room).min(server_room);
                if n == 0 {
                    (self.pa.threaded_mainloop_unlock)(self.ml);
                    return 0;
                }
                let samples = n * ch;
                self.scratch.clear();
                self.scratch.extend(interleaved[..samples].iter().map(|&s| s * self.volume));
                let rc = (self.pa.stream_write)(
                    self.stream,
                    self.scratch.as_ptr() as *const c_void,
                    samples * std::mem::size_of::<f32>(),
                    None,
                    0,
                    PA_SEEK_RELATIVE,
                );
                (self.pa.threaded_mainloop_unlock)(self.ml);
                if rc < 0 {
                    return 0;
                }
                self.written_epoch += n as u64;
                n
            }
        }
        fn played_frames(&self) -> u64 {
            self.raw_stream_frames()
        }
        fn pause(&mut self, on: bool) {
            if self.paused == on {
                return;
            }
            self.paused = on;
            unsafe {
                (self.pa.threaded_mainloop_lock)(self.ml);
                let op = (self.pa.stream_cork)(self.stream, c_int::from(on), null(), null_mut());
                if !op.is_null() {
                    (self.pa.operation_unref)(op);
                }
                if !on {
                    let op = (self.pa.stream_update_timing_info)(self.stream, null(), null_mut());
                    if !op.is_null() {
                        (self.pa.operation_unref)(op);
                    }
                }
                (self.pa.threaded_mainloop_unlock)(self.ml);
            }
        }
        fn set_volume(&mut self, v: f32) {
            self.volume = v.clamp(0.0, 1.0);
        }
        fn flush(&mut self) {
            unsafe {
                (self.pa.threaded_mainloop_lock)(self.ml);
                let op = (self.pa.stream_flush)(self.stream, null(), null_mut());
                if !op.is_null() {
                    (self.pa.operation_unref)(op);
                }
                let op = (self.pa.stream_update_timing_info)(self.stream, null(), null_mut());
                if !op.is_null() {
                    (self.pa.operation_unref)(op);
                }
                (self.pa.threaded_mainloop_unlock)(self.ml);
            }
            self.base_played = self.raw_stream_frames();
            self.written_epoch = 0;
        }
    }

    impl Drop for PulseSink {
        fn drop(&mut self) {
            unsafe {
                (self.pa.threaded_mainloop_lock)(self.ml);
                let _ = (self.pa.stream_disconnect)(self.stream);
                (self.pa.stream_unref)(self.stream);
                (self.pa.context_disconnect)(self.ctx);
                (self.pa.context_unref)(self.ctx);
                (self.pa.threaded_mainloop_unlock)(self.ml);
                (self.pa.threaded_mainloop_stop)(self.ml);
                (self.pa.threaded_mainloop_free)(self.ml);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn pulse_sink_connects_and_advances_clock_when_server_runs() {
            let Ok(mut sink) = pulse_sink() else {
                // Headless CI containers without a PulseAudio/PipeWire socket gracefully fall back to NullSink.
                return;
            };
            assert!(sink.sample_rate() >= 8000);
            assert!(sink.channels() >= 1);
            sink.set_volume(0.0); // silent test frames
            sink.pause(false);
            let chunk = vec![0.0f32; 1024 * sink.channels() as usize];
            let mut total_written = 0usize;
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(220) {
                total_written += sink.write(&chunk);
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(total_written > 0, "expected frames written to PulseAudio/PipeWire");
            let played = sink.played_frames();
            assert!(played > 0, "expected playback clock to advance, got 0");
            sink.flush();
            assert!(sink.played_frames() >= played, "played_frames must stay monotonic across flush");
            sink.pause(true);
        }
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
                if self.volume == 1.0 {
                    out.copy_from_slice(&interleaved[..out.len()]);
                } else {
                    for (o, i) in out.iter_mut().zip(interleaved) {
                        *o = i * self.volume;
                    }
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

#[cfg(all(test, windows))]
mod device_tests {
    /// Manual, needs a sound device: the default output opens (issue 660: a multi-channel headset refused the plain format). Plays
    /// nothing. `cargo test -p rf-player --lib device_tests -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn the_default_output_opens() {
        let sink = super::wasapi_sink().expect("the default output opens");
        println!("rate {} channels {}", sink.sample_rate(), sink.channels());
    }
}
