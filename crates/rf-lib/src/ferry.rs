//! Ferry nearby file sharing (wrapping `rf-nearby`: mDNS/DNS-SD discovery + QUIC/TLS 1.3).

use std::ffi::{CString, c_char, c_void};
use std::sync::Arc;

use rf_nearby::{
    Config, EstimateSource, LinkKind, Nearby, NearbyError, NearbyListener, NetStatus, Offer, Peer,
    SpeedResult, TransferResult, Visibility,
};
use serde::{Deserialize, Serialize};

use crate::{
    RfStatus, SendPtr, cstr_json_strings, cstr_to_str, ffi_ptr, ffi_try, into_cstring,
    set_last_error, write_json_out,
};

/// Callback invoked by Ferry on background threads whenever an event occurs.
/// - `event_type`: one of `"peers_changed"`, `"offer"`, `"receiving"`, `"progress"`,
///   `"finished"`, `"pairing_code"`, `"paired"`, `"visibility_changed"`, `"speed_measured"`, `"status"`.
/// - `payload_json`: UTF-8 JSON object describing the event (valid only during the callback).
pub type RfFerryEventCallback = extern "C" fn(
    event_type: *const c_char,
    payload_json: *const c_char,
    user_data: *mut c_void,
);

#[derive(Serialize)]
struct PeerJson {
    id: String,
    name: String,
    os: String,
    trusted: bool,
    link_kind: &'static str,
    link_mbps: u32,
    estimate_bps: u64,
    estimate_source: &'static str,
    rtt_ms: u32,
}

impl From<Peer> for PeerJson {
    fn from(p: Peer) -> Self {
        let link_kind = match p.link_kind {
            LinkKind::Unknown => "unknown",
            LinkKind::Wifi => "wifi",
            LinkKind::Ethernet => "ethernet",
            LinkKind::Other => "other",
        };
        let estimate_source = match p.estimate_source {
            EstimateSource::Unknown => "unknown",
            EstimateSource::Link => "link",
            EstimateSource::Transfer => "transfer",
            EstimateSource::Measured => "measured",
        };
        Self {
            id: p.id,
            name: p.name,
            os: p.os,
            trusted: p.trusted,
            link_kind,
            link_mbps: p.link_mbps,
            estimate_bps: p.estimate_bps,
            estimate_source,
            rtt_ms: p.rtt_ms,
        }
    }
}

#[derive(Serialize)]
struct OfferJson {
    id: u64,
    transfer: u64,
    from_id: String,
    from_name: String,
    from_os: String,
    trusted: bool,
    names: Vec<String>,
    file_count: u64,
    total_bytes: u64,
}

impl From<Offer> for OfferJson {
    fn from(o: Offer) -> Self {
        Self {
            id: o.id,
            transfer: o.transfer,
            from_id: o.from_id,
            from_name: o.from_name,
            from_os: o.from_os,
            trusted: o.trusted,
            names: o.names,
            file_count: o.file_count,
            total_bytes: o.total_bytes,
        }
    }
}

fn vis_to_str(v: Visibility) -> &'static str {
    match v {
        Visibility::Off => "off",
        Visibility::Trusted => "trusted",
        Visibility::Everyone => "everyone",
    }
}

fn parse_vis(s: &str) -> Result<Visibility, RfStatus> {
    match s.to_ascii_lowercase().as_str() {
        "off" => Ok(Visibility::Off),
        "trusted" => Ok(Visibility::Trusted),
        "everyone" => Ok(Visibility::Everyone),
        _ => {
            set_last_error(format!("invalid visibility: {s}"));
            Err(RfStatus::Other)
        }
    }
}

fn map_nearby_err(e: NearbyError) -> RfStatus {
    set_last_error(e.to_string());
    match e {
        NearbyError::UnknownPeer(_) => RfStatus::NotFound,
        _ => RfStatus::Other,
    }
}

struct BridgeListener {
    cb: Option<RfFerryEventCallback>,
    ud: SendPtr,
}

impl BridgeListener {
    fn emit<T: Serialize>(&self, event: &str, payload: &T) {
        let Some(cb) = self.cb else { return };
        let Ok(json) = serde_json::to_string(payload) else { return };
        let Ok(c_evt) = CString::new(event) else { return };
        let Ok(c_pay) = CString::new(json) else { return };
        cb(c_evt.as_ptr(), c_pay.as_ptr(), self.ud.0);
    }
}

impl NearbyListener for BridgeListener {
    fn peers_changed(&self, peers: Vec<Peer>) {
        let list: Vec<PeerJson> = peers.into_iter().map(PeerJson::from).collect();
        self.emit("peers_changed", &list);
    }
    fn offer(&self, offer: Offer) {
        self.emit("offer", &OfferJson::from(offer));
    }
    fn receiving(&self, offer: Offer) {
        self.emit("receiving", &OfferJson::from(offer));
    }
    fn progress(&self, transfer: u64, done: u64, total: u64) {
        #[derive(Serialize)]
        struct P {
            transfer: u64,
            done: u64,
            total: u64,
        }
        self.emit("progress", &P { transfer, done, total });
    }
    fn finished(&self, transfer: u64, result: TransferResult) {
        #[derive(Serialize)]
        struct F {
            transfer: u64,
            ok: bool,
            cancelled: bool,
            error: Option<String>,
            paths: Vec<String>,
        }
        self.emit(
            "finished",
            &F {
                transfer,
                ok: result.ok,
                cancelled: result.cancelled,
                error: result.error,
                paths: result.paths,
            },
        );
    }
    fn pairing_code(&self, peer: String, code: String) {
        #[derive(Serialize)]
        struct C {
            peer: String,
            code: String,
        }
        self.emit("pairing_code", &C { peer, code });
    }
    fn paired(&self, peer: String, ok: bool) {
        #[derive(Serialize)]
        struct P {
            peer: String,
            ok: bool,
        }
        self.emit("paired", &P { peer, ok });
    }
    fn visibility_changed(&self, visibility: Visibility) {
        #[derive(Serialize)]
        struct V {
            visibility: &'static str,
        }
        self.emit("visibility_changed", &V { visibility: vis_to_str(visibility) });
    }
    fn speed_measured(&self, peer: String, result: SpeedResult) {
        #[derive(Serialize)]
        struct S {
            peer: String,
            ok: bool,
            up_bps: u64,
            down_bps: u64,
            rtt_ms: u32,
            error: Option<String>,
        }
        self.emit(
            "speed_measured",
            &S {
                peer,
                ok: result.ok,
                up_bps: result.up_bps,
                down_bps: result.down_bps,
                rtt_ms: result.rtt_ms,
                error: result.error,
            },
        );
    }
    fn status(&self, status: NetStatus) {
        #[derive(Serialize)]
        struct St {
            ready: bool,
            reason: Option<String>,
        }
        let st = match status {
            NetStatus::Ready => St { ready: true, reason: None },
            NetStatus::DiscoveryUnavailable { reason } => St { ready: false, reason: Some(reason) },
        };
        self.emit("status", &st);
    }
}

#[derive(Deserialize)]
struct FerryConfigJson {
    name: String,
    #[serde(default = "default_os")]
    os: String,
    state_dir: String,
    inbox: String,
    #[serde(default)]
    auto_accept_trusted: bool,
    #[serde(default)]
    port: u16,
    #[serde(default = "default_true")]
    discovery: bool,
    #[serde(default = "default_ten")]
    everyone_minutes: u32,
    #[serde(default)]
    local_only: bool,
}

fn default_os() -> String {
    "linux".into()
}
fn default_true() -> bool {
    true
}
fn default_ten() -> u32 {
    10
}

/// Opaque Ferry nearby-sharing service handle.
pub struct RfFerry {
    inner: Arc<Nearby>,
}

/// Starts the Ferry nearby-sharing service from `config_json`.
/// `on_event` may be `NULL`. Free with `rf_ferry_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_ferry_start(
    config_json: *const c_char,
    on_event: Option<RfFerryEventCallback>,
    user_data: *mut c_void,
) -> *mut RfFerry {
    ffi_ptr(|| {
        let raw = unsafe { cstr_to_str(config_json)? };
        let cfg: FerryConfigJson = serde_json::from_str(raw).map_err(|e| {
            set_last_error(format!("invalid Ferry config JSON: {e}"));
            RfStatus::InvalidJson
        })?;
        let listener = Arc::new(BridgeListener { cb: on_event, ud: SendPtr(user_data) });
        let nearby = Nearby::start(
            Config {
                name: cfg.name,
                os: cfg.os,
                state_dir: cfg.state_dir,
                inbox: cfg.inbox,
                auto_accept_trusted: cfg.auto_accept_trusted,
                port: cfg.port,
                discovery: cfg.discovery,
                everyone_minutes: cfg.everyone_minutes,
                local_only: cfg.local_only,
            },
            listener,
        )
        .map_err(map_nearby_err)?;
        Ok(Box::into_raw(Box::new(RfFerry { inner: nearby })))
    })
}

/// Stops and frees a Ferry handle. Safe to call with `NULL`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_ferry_free(ferry: *mut RfFerry) {
    if !ferry.is_null() {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            let boxed = Box::from_raw(ferry);
            boxed.inner.stop();
        }));
    }
}

/// Returns this device's Ferry ID (free with `rf_string_free`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_ferry_id(ferry: *const RfFerry) -> *mut c_char {
    ffi_ptr(|| {
        let f = unsafe { ferry.as_ref() }.ok_or(RfStatus::NullArg)?;
        Ok(into_cstring(f.inner.id()))
    })
}

/// Returns this device's UDP listening port.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_ferry_port(ferry: *const RfFerry) -> u16 {
    let Some(f) = (unsafe { ferry.as_ref() }) else { return 0 };
    f.inner.port()
}

/// Sets visibility: `"off"`, `"trusted"`, or `"everyone"`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_ferry_set_visibility(
    ferry: *const RfFerry,
    visibility: *const c_char,
) -> i32 {
    ffi_try(|| {
        let f = unsafe { ferry.as_ref() }.ok_or(RfStatus::NullArg)?;
        let v = parse_vis(unsafe { cstr_to_str(visibility)? })?;
        f.inner.set_visibility(v);
        Ok(())
    })
}

/// Lists discovered peers as JSON.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_ferry_peers_json(
    ferry: *const RfFerry,
    out_json: *mut *mut c_char,
) -> i32 {
    ffi_try(|| {
        let f = unsafe { ferry.as_ref() }.ok_or(RfStatus::NullArg)?;
        let peers: Vec<PeerJson> = f.inner.peers().into_iter().map(PeerJson::from).collect();
        unsafe { write_json_out(out_json, &peers) }
    })
}

/// Sends `paths_json` (JSON array of paths) to `peer_id`. Writes transfer ID to `out_transfer_id`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_ferry_send(
    ferry: *const RfFerry,
    peer_id: *const c_char,
    paths_json: *const c_char,
    out_transfer_id: *mut u64,
) -> i32 {
    ffi_try(|| {
        let f = unsafe { ferry.as_ref() }.ok_or(RfStatus::NullArg)?;
        let pid = unsafe { cstr_to_str(peer_id)? }.to_string();
        let paths = unsafe { cstr_json_strings(paths_json)? };
        let tid = f.inner.send(pid, paths).map_err(map_nearby_err)?;
        if let Some(out) = unsafe { out_transfer_id.as_mut() } {
            *out = tid;
        }
        Ok(())
    })
}

/// Accepts an incoming offer `offer_id`, saving received files into `dest_dir`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_ferry_accept(
    ferry: *const RfFerry,
    offer_id: u64,
    dest_dir: *const c_char,
) -> i32 {
    ffi_try(|| {
        let f = unsafe { ferry.as_ref() }.ok_or(RfStatus::NullArg)?;
        let dest = unsafe { cstr_to_str(dest_dir)? }.to_string();
        f.inner.accept(offer_id, dest);
        Ok(())
    })
}

/// Rejects an incoming offer `offer_id`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_ferry_reject(ferry: *const RfFerry, offer_id: u64) -> i32 {
    ffi_try(|| {
        let f = unsafe { ferry.as_ref() }.ok_or(RfStatus::NullArg)?;
        f.inner.reject(offer_id);
        Ok(())
    })
}

/// Cancels an active transfer by `transfer_id`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_ferry_cancel(ferry: *const RfFerry, transfer_id: u64) -> i32 {
    ffi_try(|| {
        let f = unsafe { ferry.as_ref() }.ok_or(RfStatus::NullArg)?;
        f.inner.cancel(transfer_id);
        Ok(())
    })
}

/// Initiates pairing with `peer_id`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_ferry_pair(ferry: *const RfFerry, peer_id: *const c_char) -> i32 {
    ffi_try(|| {
        let f = unsafe { ferry.as_ref() }.ok_or(RfStatus::NullArg)?;
        let pid = unsafe { cstr_to_str(peer_id)? }.to_string();
        f.inner.pair(pid).map_err(map_nearby_err)
    })
}

/// Confirms or rejects a pairing code for `peer_id`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_ferry_confirm_pairing(
    ferry: *const RfFerry,
    peer_id: *const c_char,
    accept: bool,
) -> i32 {
    ffi_try(|| {
        let f = unsafe { ferry.as_ref() }.ok_or(RfStatus::NullArg)?;
        let pid = unsafe { cstr_to_str(peer_id)? }.to_string();
        f.inner.confirm_pairing(pid, accept);
        Ok(())
    })
}

/// Forgets (unpairs) a trusted peer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rf_ferry_forget(ferry: *const RfFerry, peer_id: *const c_char) -> i32 {
    ffi_try(|| {
        let f = unsafe { ferry.as_ref() }.ok_or(RfStatus::NullArg)?;
        let pid = unsafe { cstr_to_str(peer_id)? }.to_string();
        f.inner.forget(pid).map_err(map_nearby_err)
    })
}
