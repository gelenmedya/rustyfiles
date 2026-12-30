//! Applications currently using a capture device (#4875). Inspect the
//! server's active links only. Never open the input device or a stream.
use super::output_of;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct InUse {
    pub microphone: Vec<String>,
    pub camera: Vec<String>,
}

impl InUse {
    pub fn any(&self) -> bool {
        !self.microphone.is_empty() || !self.camera.is_empty()
    }

    fn tidy(mut self) -> Self {
        for names in [&mut self.microphone, &mut self.camera] {
            names.sort_unstable();
            names.dedup();
        }
        self
    }
}

// A stream title can be the private name of a meeting or file. Keep the
// application label only, even for a client without a desktop entry.
fn application(props: &Value, client: &Value) -> Option<String> {
    ["application.name", "application.process.binary", "application.id"].iter().find_map(|&key| {
        [&props[key], &client[key]].into_iter().find_map(|v| {
            let name = v.as_str()?.trim();
            (!name.is_empty()).then(|| name.chars().filter(|c| !c.is_control()).take(96).collect())
        })
    })
}

fn camera(props: &Value) -> bool {
    // Screen sharing may also be a Video/Source. Require a camera backend.
    props["media.class"] == "Video/Source"
        && (matches!(props["device.api"].as_str(), Some("v4l2" | "libcamera"))
            || props["api.v4l2.path"].is_string() || props["api.libcamera.path"].is_string())
}

fn pipewire(json: &str) -> Option<InUse> {
    let objects: Vec<Value> = serde_json::from_str(json).ok()?;
    let mut inputs = HashMap::new();
    let mut clients = HashMap::new();
    let mut streams = HashMap::new();
    let mut links = Vec::new();
    for obj in &objects {
        let info = &obj["info"];
        let props = &info["props"];
        let Some(id) = obj["id"].as_u64() else { continue };
        match obj["type"].as_str() {
            Some("PipeWire:Interface:Node") if info["state"] == "running" => {
                match props["media.class"].as_str() {
                    Some("Audio/Source" | "Audio/Source/Virtual") => { inputs.insert(id, "Stream/Input/Audio"); }
                    Some("Video/Source") if camera(props) => { inputs.insert(id, "Stream/Input/Video"); }
                    Some("Stream/Input/Audio" | "Stream/Input/Video") => { streams.insert(id, props); }
                    _ => {}
                }
            }
            Some("PipeWire:Interface:Link") if info["state"] == "active" => {
                if let (Some(from), Some(to)) = (info["output-node-id"].as_u64(), info["input-node-id"].as_u64()) {
                    links.push((from, to));
                }
            }
            Some("PipeWire:Interface:Client") => { clients.insert(id, props); }
            _ => {}
        }
    }
    let mut seen = InUse::default();
    for (from, to) in links {
        let (Some(&class), Some(&stream)) = (inputs.get(&from), streams.get(&to)) else { continue };
        if stream["media.class"] != class { continue; }
        let client = stream["client.id"].as_u64().and_then(|id| clients.get(&id).copied()).unwrap_or(&Value::Null);
        if let Some(name) = application(stream, client) {
            if class == "Stream/Input/Video" { seen.camera.push(name); } else { seen.microphone.push(name); }
        }
    }
    Some(seen.tidy())
}

fn pulse(sources: &str, recordings: &str) -> Option<InUse> {
    let sources: Vec<Value> = serde_json::from_str(sources).ok()?;
    let inputs: HashSet<_> = sources.iter().filter(|s| {
        s["properties"]["device.class"] != "monitor" && !s["name"].as_str().is_some_and(|n| n.ends_with(".monitor"))
    }).filter_map(|s| s["index"].as_u64()).collect();
    let recordings: Vec<Value> = serde_json::from_str(recordings).ok()?;
    let microphone = recordings.iter().filter(|r| {
        r["corked"] == false && r["source"].as_u64().is_some_and(|id| inputs.contains(&id))
    }).filter_map(|r| application(&r["properties"], &Value::Null)).collect();
    Some(InUse { microphone, camera: Vec::new() }.tidy())
}

pub fn read() -> InUse {
    let pa = || pulse(&output_of(&["pactl", "-f", "json", "list", "sources"])?,
        &output_of(&["pactl", "-f", "json", "list", "source-outputs"])?);
    output_of(&["pw-dump"]).as_deref().and_then(pipewire).or_else(pa).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_active_capture_links_count_once_per_app() {
        let graph = r#"[
            {"id":1,"type":"PipeWire:Interface:Node","info":{"state":"running","props":{"media.class":"Audio/Source"}}},
            {"id":2,"type":"PipeWire:Interface:Node","info":{"state":"running","props":{"media.class":"Audio/Sink"}}},
            {"id":3,"type":"PipeWire:Interface:Node","info":{"state":"running","props":{"media.class":"Video/Source","device.api":"v4l2"}}},
            {"id":4,"type":"PipeWire:Interface:Node","info":{"state":"running","props":{"media.class":"Video/Source","media.role":"Screen"}}},
            {"id":11,"type":"PipeWire:Interface:Node","info":{"state":"running","props":{"media.class":"Stream/Input/Audio","client.id":30}}},
            {"id":12,"type":"PipeWire:Interface:Node","info":{"state":"running","props":{"media.class":"Stream/Input/Audio","application.name":"Desktop audio"}}},
            {"id":13,"type":"PipeWire:Interface:Node","info":{"state":"running","props":{"media.class":"Stream/Input/Video","application.name":"Camera"}}},
            {"id":14,"type":"PipeWire:Interface:Node","info":{"state":"running","props":{"media.class":"Stream/Input/Video","application.name":"Screen"}}},
            {"id":20,"type":"PipeWire:Interface:Link","info":{"state":"active","output-node-id":1,"input-node-id":11}},
            {"id":21,"type":"PipeWire:Interface:Link","info":{"state":"active","output-node-id":1,"input-node-id":11}},
            {"id":22,"type":"PipeWire:Interface:Link","info":{"state":"active","output-node-id":2,"input-node-id":12}},
            {"id":23,"type":"PipeWire:Interface:Link","info":{"state":"active","output-node-id":3,"input-node-id":13}},
            {"id":24,"type":"PipeWire:Interface:Link","info":{"state":"active","output-node-id":4,"input-node-id":14}},
            {"id":25,"type":"PipeWire:Interface:Link","info":{"state":"paused","output-node-id":1,"input-node-id":12}},
            {"id":30,"type":"PipeWire:Interface:Client","info":{"props":{"application.name":"Voice"}}}
        ]"#;
        let seen = pipewire(graph).unwrap();
        assert_eq!(seen.microphone, ["Voice"]);
        assert_eq!(seen.camera, ["Camera"]);
        assert!(!pipewire(&graph.replace("running", "suspended")).unwrap().any());
    }

    #[test]
    fn pulse_filters_monitors_and_paused_capture() {
        let sources = r#"[{"index":1,"name":"mic"},{"index":2,"name":"out.monitor"}]"#;
        let uses = r#"[
            {"source":1,"corked":true,"properties":{"application.name":"Silent"}},
            {"source":1,"corked":false,"properties":{"application.process.binary":"Chat"}},
            {"source":2,"corked":false,"properties":{"application.name":"Playback"}}
        ]"#;
        assert_eq!(pulse(sources, uses).unwrap().microphone, ["Chat"]);
        assert!(application(&serde_json::json!({"media.name":"private title"}), &Value::Null).is_none());
    }
}
