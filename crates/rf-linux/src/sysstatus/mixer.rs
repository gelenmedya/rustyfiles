//! Per-program output volume for the Linux dock (#4875). Only playback
//! streams participate. Keep the device separate even when two sinks have
//! the same label, and never send a volume change to a recording stream.
use crate::appvolume::{self, Level, MixerApp, MixerDevice};
use super::{output_of, run_silent};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

struct Stream {
    id: u32,
    pid: Option<u32>,
    device: String,
    app: MixerApp,
}

#[derive(Default)]
struct Graph {
    devices: Vec<MixerDevice>,
    streams: Vec<Stream>,
}

fn number(v: &Value) -> Option<u32> {
    v.as_u64().and_then(|n| n.try_into().ok()).or_else(|| v.as_str()?.parse().ok())
}

fn label<'a>(props: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| props[key].as_str().map(str::trim).filter(|s| !s.is_empty()))
}

fn stream(id: u32, device: String, level: Level, props: &Value, client: &Value) -> Option<Stream> {
    let field = |key| label(props, &[key]).or_else(|| label(client, &[key]));
    let pid = number(&props["application.process.id"]).or_else(|| number(&client["pipewire.sec.pid"]))
        .or_else(|| number(&client["application.process.id"])).filter(|&p| p > 1);
    let package = field("application.id").or_else(|| field("application.icon-name")).or_else(|| field("application.process.binary"))
        .filter(|id| id.len() <= 255 && crate::dock::identity::icon_name(id)).map(str::to_owned);
    let name = field("application.name").or_else(|| field("application.process.binary"))
        .or(package.as_deref()).or_else(|| field("node.name"))?.chars().take(256).collect();
    let app = MixerApp { name, package, exe: None, system: field("media.role") == Some("event"), level };
    Some(Stream { id, pid, device, app })
}

fn pipe_level(info: &Value) -> Option<Level> {
    let props = info["params"]["Props"].as_array()?.iter().find(|p| p["channelVolumes"].is_array() || p["volume"].is_number())?;
    // PipeWire stores linear gains. wpctl and the volume slider use the
    // cube root of those gains, including for a muted stream.
    let gain = props["channelVolumes"].as_array().into_iter().flatten().filter_map(Value::as_f64).reduce(f64::max)
        .or_else(|| props["volume"].as_f64())?;
    Some(Level { volume: gain.clamp(0., 1.).cbrt() as f32, muted: props["mute"].as_bool().unwrap_or(false) })
}

fn pipewire(json: &str) -> Option<Graph> {
    let nodes: Vec<Value> = serde_json::from_str(json).ok()?;
    let mut graph = Graph::default();
    let mut clients = HashMap::new();
    let mut links: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut sinks = HashMap::new();
    let mut default = None;
    for obj in &nodes {
        let info = &obj["info"];
        let props = &info["props"];
        let Some(id) = number(&obj["id"]) else { continue };
        match obj["type"].as_str()? {
            "PipeWire:Interface:Client" => { clients.insert(id, props); }
            "PipeWire:Interface:Link" if info["state"] != "error" => {
                if let (Some(from), Some(to)) = (number(&info["output-node-id"]), number(&info["input-node-id"])) {
                    let outputs = links.entry(from).or_default();
                    if !outputs.contains(&to) { outputs.push(to); }
                }
            }
            "PipeWire:Interface:Metadata" if obj["props"]["metadata.name"] == "default" => {
                default = obj["metadata"].as_array().into_iter().flatten()
                    .find(|m| m["key"] == "default.audio.sink").and_then(|m| m["value"]["name"].as_str());
            }
            "PipeWire:Interface:Node" if props["media.class"] == "Audio/Sink" => {
                let (Some(key), Some(level)) = (props["node.name"].as_str(), pipe_level(info)) else { continue };
                sinks.insert(id, key);
                let name = label(props, &["node.description", "node.nick"]).unwrap_or(key);
                graph.devices.push(MixerDevice { id: format!("wp:{id}"), name: name.into(), level, default: false, apps: Vec::new() });
            }
            _ => {}
        }
    }
    if graph.devices.is_empty() { return None; }
    for dev in &mut graph.devices {
        let id: u32 = dev.id.strip_prefix("wp:")?.parse().ok()?;
        dev.default = sinks.get(&id).copied() == default || sinks.len() == 1;
    }
    for obj in &nodes {
        let info = &obj["info"];
        let props = &info["props"];
        if obj["type"] != "PipeWire:Interface:Node" || props["media.class"] != "Stream/Output/Audio" { continue; }
        let (Some(id), Some(level)) = (number(&obj["id"]), pipe_level(info)) else { continue };
        // Follow actual links through filters. target.object may still name
        // the previous speaker after the user has moved the stream.
        let mut pending = vec![id];
        let mut seen = HashSet::new();
        let sink = loop {
            let Some(n) = pending.pop() else { break None };
            if sinks.contains_key(&n) { break Some(n); }
            if seen.insert(n) && let Some(next) = links.get(&n) { pending.extend(next); }
        };
        let Some(sink) = sink else { continue };
        let client = number(&props["client.id"]).and_then(|n| clients.get(&n)).copied().unwrap_or(&Value::Null);
        if let Some(item) = stream(id, format!("wp:{sink}"), level, props, client) {
            graph.streams.push(item);
        }
    }
    Some(graph)
}

fn pulse_level(item: &Value) -> Option<Level> {
    let gain = item["volume"].as_object()?.values().filter_map(|v| number(&v["value"])).max()?;
    Some(Level { volume: (gain as f32 / 65536.).min(1.), muted: item["mute"].as_bool().unwrap_or(false) })
}

fn pulse(sinks: &str, inputs: &str, default: &str) -> Option<Graph> {
    let mut graph = Graph::default();
    for s in serde_json::from_str::<Vec<Value>>(sinks).ok()? {
        let (Some(id), Some(level), Some(name)) = (number(&s["index"]), pulse_level(&s), label(&s, &["description", "name"])) else { continue };
        graph.devices.push(MixerDevice { id: format!("pa:{id}"), name: name.into(), level, default: s["name"] == default.trim(), apps: Vec::new() });
    }
    for a in serde_json::from_str::<Vec<Value>>(inputs).ok()? {
        let (Some(id), Some(sink), Some(level)) = (number(&a["index"]), number(&a["sink"]), pulse_level(&a)) else { continue };
        if let Some(item) = stream(id, format!("pa:{sink}"), level, &a["properties"], &Value::Null) {
            graph.streams.push(item);
        }
    }
    Some(graph)
}

fn graph() -> Graph {
    let dev = super::audio::snapshot().and_then(|s| s.devices.into_iter().find(|d| d.default));
    if dev.as_ref().is_none_or(|d| !d.id.starts_with("pa:"))
        && let Some(g) = output_of(&["pw-dump"]).as_deref().and_then(pipewire)
    {
        return g;
    }
    let pa = || pulse(&output_of(&["pactl", "-f", "json", "list", "sinks"])?,
        &output_of(&["pactl", "-f", "json", "list", "sink-inputs"])?, &output_of(&["pactl", "get-default-sink"])?);
    pa().unwrap_or_default()
}

pub fn mixer() -> Vec<MixerDevice> {
    let g = graph();
    let rows = appvolume::mixer_rows(g.streams.into_iter().map(|s| (s.device, s.app)).collect());
    appvolume::mixer_devices(g.devices, rows)
}

fn write(device: &str, stream: Option<u32>, volume: f32, unmute: bool) -> bool {
    let Some((api, id)) = device.split_once(':') else { return false };
    let Some(id) = stream.or_else(|| id.parse::<u32>().ok()) else { return false };
    let id = id.to_string();
    let (program, set, mute, value) = match api {
        "wp" => ("wpctl", "set-volume", "set-mute", format!("{volume:.4}")),
        "pa" if stream.is_some() => ("pactl", "set-sink-input-volume", "set-sink-input-mute", format!("{:.2}%", volume * 100.)),
        "pa" => ("pactl", "set-sink-volume", "set-sink-mute", format!("{:.2}%", volume * 100.)),
        _ => return false,
    };
    run_silent(&[program, set, &id, &value]) && (!unmute || run_silent(&[program, mute, &id, "0"]))
}

fn update(device: &str, name: Option<&str>, volume: f32) {
    let g = graph();
    if let Some(name) = name {
        for stream in g.streams.iter().filter(|s| s.device == device && s.app.name == name) {
            write(device, Some(stream.id), volume, volume > 0. && stream.app.level.muted);
        }
    } else if let Some(dev) = g.devices.iter().find(|d| d.id == device) {
        write(device, None, volume, volume > 0. && dev.level.muted);
    }
}

// One worker coalesces a drag by slider. Never start a process per pixel
// or let an older update land after the last one.
type Key = (String, Option<String>);
static WRITING: Mutex<()> = Mutex::new(());

fn enqueue(key: Key, volume: f32) {
    use crossbeam_channel::{Sender, unbounded};
    static QUEUE: OnceLock<Option<Sender<(Key, f32)>>> = OnceLock::new();
    if !volume.is_finite() { return; }
    let tx = QUEUE.get_or_init(|| {
        let (tx, rx) = unbounded::<(Key, f32)>();
        std::thread::Builder::new().name("rf-mixer".into()).spawn(move || {
            while let Ok(first) = rx.recv() {
                let pending: HashMap<_, _> = std::iter::once(first).chain(rx.try_iter()).collect();
                for ((device, name), volume) in pending {
                    let _guard = WRITING.lock().unwrap_or_else(|p| p.into_inner());
                    update(&device, name.as_deref(), volume);
                }
            }
        }).ok().map(|_| tx)
    });
    if let Some(tx) = tx { let _ = tx.send((key, volume.clamp(0., 1.))); }
}

pub fn set_mixer_level(device: &str, name: &str, volume: f32) {
    enqueue((device.into(), Some(name.into())), volume);
}

pub fn set_device_level(device: &str, volume: f32) {
    enqueue((device.into(), None), volume);
}

fn parent(pid: u32) -> Option<u32> {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?.rsplit_once(") ")?.1.split_whitespace().nth(1)?.parse().ok()
}

fn belongs(pid: Option<u32>, apps: &HashSet<u32>, all: &HashSet<u32>, parent: impl Fn(u32) -> Option<u32>) -> Option<bool> {
    let mut pid = pid?;
    for _ in 0..32 {
        if pid < 2 { break; }
        if apps.contains(&pid) { return Some(true); }
        if all.contains(&pid) { return Some(false); }
        pid = parent(pid)?;
    }
    None
}

/// The app wheel already runs on a GPUI worker. A browser's renderer
/// normally plays on behalf of the nearest process with a window.
pub fn nudge(mine: &[isize], all: &[isize], notches: i32, step: i32) -> Option<Level> {
    let _guard = WRITING.lock().unwrap_or_else(|p| p.into_inner());
    let windows = |handles: &[isize]| handles.iter().filter_map(|&h| crate::tasklist::cached_window(h)).collect::<Vec<_>>();
    let target = windows(mine);
    let pids = target.iter().map(|w| w.pid).collect();
    let others = windows(all).iter().map(|w| w.pid).collect();
    let g = graph();
    let streams: Vec<_> = g.streams.iter().filter(|s| {
        belongs(s.pid, &pids, &others, parent).unwrap_or_else(|| {
            // Some Wayland protocols give an app id but no PID. Only
            // accept an exact desktop identity, never a title substring.
            s.app.package.as_deref().is_some_and(|id| target.iter().filter_map(|w| w.app_id.as_deref())
                .any(|app| app.trim_end_matches(".desktop").eq_ignore_ascii_case(id.trim_end_matches(".desktop"))))
        })
    }).collect();
    let level = appvolume::combined(&streams.iter().map(|s| s.app.level).collect::<Vec<_>>())?;
    let next = appvolume::stepped(level, notches, step);
    let mut done = false;
    for s in streams {
        done |= write(&s.device, Some(s.id), next.volume, s.app.level.muted && notches > 0);
    }
    done.then_some(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipewire_uses_the_live_graph_and_the_clients_pid_and_ignores_recording() {
        let g = pipewire(r#"[
            {"id":4,"type":"PipeWire:Interface:Client","info":{"props":{"pipewire.sec.pid":45}}},
            {"id":10,"type":"PipeWire:Interface:Node","info":{"props":{"media.class":"Audio/Sink","node.name":"out"},"params":{"Props":[{"channelVolumes":[1.0]}]}}},
            {"id":12,"type":"PipeWire:Interface:Node","info":{"props":{"media.class":"Stream/Output/Audio","client.id":4,"application.name":"Player","target.object":"old"},"params":{"Props":[{"mute":true,"channelVolumes":[0.125,0.05]}]}}},
            {"id":13,"type":"PipeWire:Interface:Node","info":{"props":{"media.class":"Stream/Input/Audio","application.name":"Recorder"},"params":{"Props":[{"volume":1}]}}},
            {"id":14,"type":"PipeWire:Interface:Link","info":{"output-node-id":12,"input-node-id":9}},
            {"id":15,"type":"PipeWire:Interface:Link","info":{"output-node-id":9,"input-node-id":10}},
            {"id":16,"type":"PipeWire:Interface:Link","info":{"output-node-id":13,"input-node-id":10}}
        ]"#).unwrap();
        assert_eq!(g.streams.len(), 1);
        let s = &g.streams[0];
        assert_eq!((s.pid, s.device.as_str(), s.app.name.as_str()), (Some(45), "wp:10", "Player"));
        assert_eq!(s.app.level, Level { volume: 0.5, muted: true });
    }

    #[test]
    fn pulse_preserves_the_device_and_the_playback_stream_index() {
        let g = pulse(r#"[{"name":"one","description":"Speakers","index":1,"volume":{"mono":{"value":32768}}}]"#,
            r#"[{"index":7,"sink":1,"properties":{"application.name":"Video","application.process.id":"567"},"volume":{"left":{"value":16384}}}]"#, "one\n").unwrap();
        assert!(g.devices[0].default);
        assert_eq!(g.devices[0].level.percent(), 50);
        let s = &g.streams[0];
        assert_eq!((s.id, s.device.as_str(), s.pid, s.app.level.percent()), (7, "pa:1", Some(567), 25));
    }

    #[test]
    fn the_nearest_application_window_owns_a_childs_sound() {
        let apps = HashSet::from([7]);
        let all = HashSet::from([7, 9]);
        assert_eq!(belongs(Some(8), &apps, &all, |n| Some(n-1)), Some(true));
        assert_eq!(belongs(Some(10), &apps, &all, |n| Some(n-1)), Some(false));
        assert_eq!(belongs(Some(8), &apps, &all, Some), None);
        assert_eq!(belongs(Some(0), &apps, &all, Some), None);
    }
}
