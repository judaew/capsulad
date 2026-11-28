//! PulseAudio output through the verified `pa_simple` C API, loaded with
//! `libloading` (dlopen) — no link-time dependency (spec 6/12.5/19.3).
//!
//! Backend choice (spec 12.5): the pure-Rust `pulseaudio` crate (0.3.2) was
//! evaluated and rejected for v1 — it is a protocol-level callback API
//! (`Client`/`PlaybackStream` + `PlaybackSource`) without a blocking
//! write/drain path and without introspection for volume; the spec itself
//! lists `pa_simple` as the verified working path (`libpulse-simple.so.0`,
//! PulseAudio 16.1 on the target). No backend switch: pa_simple is the only
//! supported path; library locations stay overridable for local testing.
//!
//! The library handle is stored BEFORE all function pointers and freed last
//! (spec 6: "the library handle must outlive all function pointers").

use std::ffi::{c_char, c_int, c_void, CString};
use std::sync::Arc;

use libloading::Library;

use crate::audio::pcm::{PcmChunk, PcmSpec};
use crate::config::Config;
use crate::error::{CapError, CapResult};

const PA_STREAM_PLAYBACK: c_int = 1;
const PA_STREAM_RECORD: c_int = 2;
/// `PA_SAMPLE_S16LE` from pulse/def.h (U8=0, ALAW=1, ULAW=2, S16LE=3).
const PA_SAMPLE_S16LE: c_int = 3;

/// C layout of `pa_sample_spec` (pulse/sample.h):
/// `typedef struct pa_sample_spec { pa_sample_format_t format; uint32_t rate;
/// uint8_t channels; }` — field order is format, rate, channels. The previous
/// order (rate, channels, format) fed the rate into the format enum and made
/// `pa_simple_new` fail with PA_ERR_INVALID ("Invalid argument") on device
/// (verified 2026-11-20, device test report).
#[repr(C)]
struct PaSampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

/// C layout of `pa_buffer_attr` (pulse/def.h, PulseAudio 16.1). All fields are
/// `uint32_t`; `(uint32_t) -1` means "server default".
#[repr(C)]
struct PaBufferAttr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}

/// Playback buffering for one stream, in milliseconds. Used by the A2DP AAC
/// sink to pre-buffer enough audio to absorb BlueZ/RTP jitter; local sounds
/// keep the PulseAudio defaults.
#[derive(Clone, Copy, Debug)]
pub struct PulseBufferConfig {
    pub tlength_ms: u32,
    pub prebuf_ms: u32,
    pub minreq_ms: u32,
}

impl PulseBufferConfig {
    fn to_pa(self, spec: PcmSpec) -> PaBufferAttr {
        let bytes_per_ms = (spec.rate as u64 * spec.channels as u64 * 2 / 1000).max(1);
        let bytes = |ms: u32| (bytes_per_ms * ms.max(1) as u64).min(u32::MAX as u64) as u32;
        PaBufferAttr {
            maxlength: u32::MAX,
            tlength: bytes(self.tlength_ms),
            prebuf: bytes(self.prebuf_ms),
            minreq: bytes(self.minreq_ms),
            fragsize: u32::MAX,
        }
    }
}

type PaSimpleNewFn = unsafe extern "C" fn(
    server: *const c_char,
    name: *const c_char,
    dir: c_int,
    dev: *const c_char,
    stream_name: *const c_char,
    ss: *const PaSampleSpec,
    map: *const c_void,
    attr: *const c_void,
    error: *mut c_int,
) -> *mut c_void;
type PaSimpleFn = unsafe extern "C" fn(*mut c_void, *const c_void, usize, *mut c_int) -> c_int;
type PaSimpleReadFn = unsafe extern "C" fn(*mut c_void, *mut c_void, usize, *mut c_int) -> c_int;
type PaSimpleFreeFn = unsafe extern "C" fn(*mut c_void);
type PaSimpleDrainFn = unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int;
type PaStrErrorFn = unsafe extern "C" fn(c_int) -> *const c_char;

struct PulseLibs {
    /// Kept alive (and dropped last) for the lifetime of all pointers.
    _simple_lib: Arc<Library>,
    _lib: Arc<Library>,
    pa_simple_new: PaSimpleNewFn,
    pa_simple_write: PaSimpleFn,
    pa_simple_read: PaSimpleReadFn,
    pa_simple_drain: PaSimpleDrainFn,
    pa_simple_free: PaSimpleFreeFn,
    pa_strerror: PaStrErrorFn,
}

// The C API is thread-safe per-connection; each PulseSimple owns one pointer.
unsafe impl Send for PulseLibs {}
unsafe impl Send for PulseSimple {}
// AudioSession implementations (e.g. AirPlay) may require Sync; we only use the
// connection from one callback at a time.
unsafe impl Sync for PulseSimple {}

fn load_lib(soname: &str) -> CapResult<Arc<Library>> {
    // Prefer exact override, fall back to plain soname.
    match unsafe { Library::new(soname) } {
        Ok(l) => Ok(Arc::new(l)),
        Err(e) => {
            // Try lib64 location explicitly (device has both /usr/lib and /usr/lib64).
            if !soname.contains('/') {
                for dir in ["/usr/lib64", "/usr/lib"] {
                    if let Ok(l) = unsafe { Library::new(format!("{dir}/{soname}")) } {
                        return Ok(Arc::new(l));
                    }
                }
            }
            Err(CapError::PulseUnavailable(format!(
                "cannot load '{soname}': {e}"
            )))
        }
    }
}

fn last_error(libs: &PulseLibs, code: c_int) -> String {
    unsafe {
        let ptr = (libs.pa_strerror)(code);
        if ptr.is_null() {
            return format!("pulse error {code}");
        }
        std::ffi::CStr::from_ptr(ptr).to_string_lossy().into_owned()
    }
}

/// Open one `pa_simple` stream. The library handle lives inside `PulseLibs`
/// and outlives the returned pointer (spec 6).
fn open_conn(
    cfg: &Config,
    spec: PcmSpec,
    stream_name: &str,
    dir: c_int,
    device: Option<&str>,
    buffering: Option<PulseBufferConfig>,
) -> CapResult<(Arc<PulseLibs>, *mut c_void)> {
    let simple_lib = load_lib(&cfg.lib_pulse_simple)?;
    let lib = load_lib(&cfg.lib_pulse)?;

    unsafe {
        fn get<T: Copy>(lib: &Library, name: &[u8]) -> CapResult<T> {
            unsafe {
                lib.get::<T>(name)
                    .map(|s| *s)
                    .map_err(|e| CapError::Dlopen(format!("symbol lookup: {e}")))
            }
        }
        let new_fn: PaSimpleNewFn = get(&simple_lib, b"pa_simple_new\0")?;
        let write_fn: PaSimpleFn = get(&simple_lib, b"pa_simple_write\0")?;
        let read_fn: PaSimpleReadFn = get(&simple_lib, b"pa_simple_read\0")?;
        let drain_fn: PaSimpleDrainFn = get(&simple_lib, b"pa_simple_drain\0")?;
        let free_fn: PaSimpleFreeFn = get(&simple_lib, b"pa_simple_free\0")?;
        let strerror_fn: PaStrErrorFn = get(&lib, b"pa_strerror\0")?;

        let libs = Arc::new(PulseLibs {
            _simple_lib: simple_lib,
            _lib: lib,
            pa_simple_new: new_fn,
            pa_simple_write: write_fn,
            pa_simple_read: read_fn,
            pa_simple_drain: drain_fn,
            pa_simple_free: free_fn,
            pa_strerror: strerror_fn,
        });

        let name = CString::new("capsula").unwrap();
        let stream = CString::new(stream_name).unwrap();
        let dev = device.map(|d| CString::new(d).unwrap());
        let dev_ptr = dev.as_ref().map_or(std::ptr::null(), |d| d.as_ptr());
        let ss = PaSampleSpec {
            rate: spec.rate,
            channels: spec.channels as u8,
            format: PA_SAMPLE_S16LE,
        };
        let attr = buffering.map(|b| b.to_pa(spec));
        let attr_ptr = attr.as_ref().map_or(std::ptr::null(), |a| {
            a as *const PaBufferAttr as *const c_void
        });
        let mut err: c_int = 0;
        let conn = (libs.pa_simple_new)(
            std::ptr::null(), // default server
            name.as_ptr(),
            dir,
            dev_ptr, // null => default sink/source, otherwise an explicit one
            stream.as_ptr(),
            &ss,
            std::ptr::null(), // default channel map
            attr_ptr,         // null => server defaults
            &mut err,
        );
        if conn.is_null() {
            return Err(CapError::Pulse(last_error(&libs, err)));
        }
        Ok((libs, conn))
    }
}

/// One PulseAudio playback connection (per lane, spec 13.1/13.2).
pub struct PulseSimple {
    libs: Arc<PulseLibs>,
    conn: *mut c_void,
    spec: PcmSpec,
    stream_name: String,
}

impl PulseSimple {
    /// Open a playback stream with the decoded spec (PulseAudio performs
    /// server-side resampling toward the sink — spec 12.4: no local resampler).
    pub fn open(cfg: &Config, spec: PcmSpec, stream_name: &str) -> CapResult<PulseSimple> {
        Self::open_on_device(cfg, spec, stream_name, None)
    }

    /// Open a stream on an explicit sink. `None` keeps PulseAudio's default
    /// sink (`master`), whose volume is driven by AVRCP.
    pub fn open_on_device(
        cfg: &Config,
        spec: PcmSpec,
        stream_name: &str,
        device: Option<&str>,
    ) -> CapResult<PulseSimple> {
        Self::open_with_buffering_on_device(cfg, spec, stream_name, None, device)
    }

    /// Open a stream with explicit playback buffering. `pa_simple` connects
    /// with `PA_STREAM_ADJUST_LATENCY`, so `tlength` is the total target
    /// latency (sink + per-stream buffer) rather than only the stream buffer.
    pub fn open_with_buffering(
        cfg: &Config,
        spec: PcmSpec,
        stream_name: &str,
        buffering: Option<PulseBufferConfig>,
    ) -> CapResult<PulseSimple> {
        Self::open_with_buffering_on_device(cfg, spec, stream_name, buffering, None)
    }

    fn open_with_buffering_on_device(
        cfg: &Config,
        spec: PcmSpec,
        stream_name: &str,
        buffering: Option<PulseBufferConfig>,
        device: Option<&str>,
    ) -> CapResult<PulseSimple> {
        let (libs, conn) = open_conn(
            cfg,
            spec,
            stream_name,
            PA_STREAM_PLAYBACK,
            device,
            buffering,
        )?;
        Ok(PulseSimple {
            libs,
            conn,
            spec,
            stream_name: stream_name.to_string(),
        })
    }

    /// Blocking write of one chunk's PCM (pa_simple_write).
    pub fn write_chunk(&self, chunk: &PcmChunk) -> CapResult<()> {
        if chunk.spec != self.spec {
            return Err(CapError::Pulse(format!(
                "spec mismatch: stream is {:?}, chunk {:?}",
                self.spec, chunk.spec
            )));
        }
        let bytes = chunk.bytes();
        let mut err: c_int = 0;
        let rc = unsafe {
            (self.libs.pa_simple_write)(self.conn, bytes.as_ptr().cast(), bytes.len(), &mut err)
        };
        if rc < 0 {
            return Err(CapError::Pulse(last_error(&self.libs, err)));
        }
        Ok(())
    }

    /// Wait until all buffered data has been played (pa_simple_drain).
    pub fn drain(&self) -> CapResult<()> {
        let mut err: c_int = 0;
        let rc = unsafe { (self.libs.pa_simple_drain)(self.conn, &mut err) };
        if rc < 0 {
            return Err(CapError::Pulse(last_error(&self.libs, err)));
        }
        Ok(())
    }
}

impl std::fmt::Debug for PulseSimple {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PulseSimple")
            .field("spec", &self.spec)
            .field("stream_name", &self.stream_name)
            .finish()
    }
}

impl Drop for PulseSimple {
    fn drop(&mut self) {
        if !self.conn.is_null() {
            unsafe { (self.libs.pa_simple_free)(self.conn) };
            self.conn = std::ptr::null_mut();
        }
        // `libs` drops after conn (field order in struct).
    }
}

/// Blocking `pa_simple` capture stream (assistant microphone).
///
/// The device exposes a 1 ch / 16 kHz `speex` source with AEC and beamforming;
/// raw 6/7 ch `mics` sources are deliberately not used for ASR.
pub struct PulseRecord {
    libs: Arc<PulseLibs>,
    conn: *mut c_void,
}

unsafe impl Send for PulseRecord {}

impl PulseRecord {
    pub fn open(cfg: &Config, spec: PcmSpec, source: &str) -> CapResult<PulseRecord> {
        let (libs, conn) = open_conn(
            cfg,
            spec,
            "capsula-assistant-mic",
            PA_STREAM_RECORD,
            Some(source),
            None,
        )?;
        Ok(PulseRecord { libs, conn })
    }

    /// Read exactly `buf.len()` bytes (pa_simple_read blocks until full).
    pub fn read(&mut self, buf: &mut [u8]) -> CapResult<()> {
        let mut err: c_int = 0;
        let rc = unsafe {
            (self.libs.pa_simple_read)(self.conn, buf.as_mut_ptr().cast(), buf.len(), &mut err)
        };
        if rc < 0 {
            return Err(CapError::Pulse(last_error(&self.libs, err)));
        }
        Ok(())
    }
}

impl Drop for PulseRecord {
    fn drop(&mut self) {
        if !self.conn.is_null() {
            unsafe { (self.libs.pa_simple_free)(self.conn) };
            self.conn = std::ptr::null_mut();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_missing_library_is_clean_error() {
        let cfg = Config {
            lib_pulse_simple: "libdefinitely-not-here.so.9".into(),
            ..Config::default()
        };
        let r = PulseSimple::open(
            &cfg,
            PcmSpec {
                rate: 48000,
                channels: 2,
            },
            "test",
        );
        assert!(matches!(r, Err(CapError::PulseUnavailable(_))));
    }

    #[test]
    fn pa_sample_spec_layout() {
        // Verify the FFI struct layout matches pa_sample_spec
        // (pa_sample_format_t format; uint32_t rate; uint8_t channels).
        assert_eq!(std::mem::size_of::<PaSampleSpec>(), 12);
        assert_eq!(std::mem::offset_of!(PaSampleSpec, format), 0);
        assert_eq!(std::mem::offset_of!(PaSampleSpec, rate), 4);
        assert_eq!(std::mem::offset_of!(PaSampleSpec, channels), 8);
    }
}
