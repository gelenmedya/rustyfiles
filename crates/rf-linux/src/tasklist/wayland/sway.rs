//! Sway's foreign-toplevel handles lack workspace and frame information
//! and ignore set_minimized. Use its local IPC for geometry and, on
//! request, its scratchpad to hide a window (#4875).
use super::{Placement, WaylandCommand, WaylandWindow, display_name, frame_rect};
use crate::dock::Rect;
use anyhow::{Result, ensure};
use crossbeam_channel::Receiver;
use serde::Deserialize;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

static SCRATCHPAD: AtomicBool = AtomicBool::new(false);

pub fn set_sway_scratchpad(enabled: bool) {
    SCRATCHPAD.store(enabled, Ordering::Relaxed);
}

const COMMAND: u32 = 0;
const SUBSCRIBE: u32 = 2;
const GET_TREE: u32 = 4;

fn read(stream: &mut impl Read) -> Result<(u32, Vec<u8>)> {
    let mut header = [0; 14];
    stream.read_exact(&mut header)?;
    ensure!(&header[..6] == b"i3-ipc", "unexpected Sway IPC header");
    let len = u32::from_ne_bytes(header[6..10].try_into()?) as usize;
    ensure!(len <= 16 * 1024 * 1024, "oversized Sway IPC message");
    let kind = u32::from_ne_bytes(header[10..14].try_into()?);
    let mut data = vec![0; len];
    stream.read_exact(&mut data)?;
    Ok((kind, data))
}

fn request<T: serde::de::DeserializeOwned>(stream: &mut UnixStream, kind: u32, arg: &str) -> Result<T> {
    let mut buf = Vec::with_capacity(14 + arg.len());
    buf.extend_from_slice(b"i3-ipc");
    buf.extend_from_slice(&u32::try_from(arg.len())?.to_ne_bytes());
    buf.extend_from_slice(&kind.to_ne_bytes());
    buf.extend_from_slice(arg.as_bytes());
    stream.write_all(&buf)?;
    let (reply, data) = read(stream)?;
    ensure!(reply == kind, "unexpected Sway reply");
    Ok(serde_json::from_slice(&data)?)
}

#[derive(Deserialize)]
struct Reply { success: bool }

#[derive(Default, Deserialize)]
#[serde(default)]
struct Bounds { x: i32, y: i32, width: i32, height: i32 }

impl Bounds {
    fn frame(&self) -> [i32; 4] { [self.x, self.y, self.width, self.height] }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Node {
    id: u32,
    name: Option<String>,
    current_workspace: Option<String>,
    nodes: Vec<Node>,
    floating_nodes: Vec<Node>,
    rect: Bounds,
    pid: Option<i64>,
    app_id: Option<String>,
    window_properties: Option<HashMap<String, serde_json::Value>>,
    focused: bool,
    visible: Option<bool>,
    urgent: bool,
    sticky: bool,
    fullscreen_mode: u32,
    scratchpad_state: Option<String>,
}

#[derive(Clone)]
struct View {
    window: WaylandWindow,
    work: [i32; 4],
    floating: bool,
    in_scratchpad: bool,
}

type Views = HashMap<u32, View>;

#[derive(Default)]
struct Desktop {
    views: Views,
    outputs: Vec<(String, Rect)>,
}

impl Desktop {
    fn read(root: &Node, hidden: &mut Views) -> Self {
        let mut desk = Self::default();
        for output in &root.nodes {
            let Some(name) = output.name.as_deref() else { continue };
            let Some(bounds) = frame_rect(output.rect.frame()) else { continue };
            if name != "__i3" { desk.outputs.push((name.to_owned(), bounds)); }
            for ws in &output.nodes {
                let elsewhere = output.current_workspace.is_some() && output.current_workspace != ws.name;
                let screen = (name != "__i3").then(|| display_name(name));
                desk.walk(ws, screen.as_deref(), elsewhere, ws.rect.frame(), false, hidden);
            }
        }
        // A manual scratchpad show or close ends our ownership. Never adopt
        // somebody else's scratchpad windows, including on a dock restart.
        hidden.retain(|id, _| desk.views.get(id).is_some_and(|v| v.window.minimized));
        desk
    }

    fn walk(&mut self, node: &Node, screen: Option<&str>, elsewhere: bool, work: [i32; 4], floating: bool, hidden: &Views) {
        for child in &node.nodes { self.walk(child, screen, elsewhere, work, floating, hidden); }
        for child in &node.floating_nodes { self.walk(child, screen, elsewhere, work, true, hidden); }
        let Some(pid) = node.pid.and_then(|p| u32::try_from(p).ok()) else { return };
        let id = node.id;
        if id == 0 || id >= super::super::NATIVE as u32 { return; }
        let Some(screen) = screen else {
            if let Some(mut saved) = hidden.get(&id).cloned() {
                saved.window.minimized = true;
                saved.window.activated = false;
                saved.window.placement.elsewhere = false;
                saved.window.placement.movable = false;
                saved.window.placement.fit = false;
                saved.window.placement.attention = node.urgent;
                if let Some(title) = &node.name { saved.window.title.clone_from(title); }
                self.views.insert(id, saved);
            }
            return;
        };
        let app_id = node.app_id.clone().filter(|s| !s.is_empty()).or_else(|| {
            let props = node.window_properties.as_ref()?;
            ["class", "instance"].into_iter().find_map(|key| props.get(key)?.as_str().filter(|s| !s.is_empty()).map(str::to_owned))
        });
        let frame = node.rect.frame();
        let placement = Placement {
            pid,
            movable: true,
            fit: floating && node.fullscreen_mode == 0,
            frame: Some(frame),
            output_name: Some(screen.to_owned()),
            maximized: !floating && frame == work,
            fullscreen: node.fullscreen_mode != 0,
            elsewhere: elsewhere && !node.sticky,
            // Unselected tabs and stacked windows still have dock buttons.
            obscured: node.visible == Some(false),
            attention: node.urgent,
            ..Placement::default()
        };
        self.views.insert(id, View {
            window: WaylandWindow {
                id: id as isize, title: node.name.clone().unwrap_or_default(),
                app_id, minimized: false, activated: node.focused, placement,
            },
            work, floating,
            in_scratchpad: node.scratchpad_state.as_deref().is_some_and(|s| s != "none"),
        });
    }

    fn action(&self, cmd: WaylandCommand, enabled: bool) -> Option<(String, Option<u32>)> {
        let id = match cmd {
            WaylandCommand::Activate(id) | WaylandCommand::Minimize(id, _) | WaylandCommand::Close(id) | WaylandCommand::Place(id, _) => id,
            WaylandCommand::Notifications => return None,
        };
        let view = self.views.get(&id)?;
        // Criteria contain only compositor IDs. Never interpolate titles,
        // app IDs or workspace names into an IPC command.
        let prefix = format!("[con_id={id}]");
        let action = match cmd {
            WaylandCommand::Minimize(_, true) => {
                if !enabled || view.window.minimized || view.in_scratchpad { return None; }
                return Some((format!("{prefix} move scratchpad"), Some(id)));
            }
            WaylandCommand::Close(_) => "kill".into(),
            WaylandCommand::Place(_, Some((x, y))) => {
                if !view.window.placement.movable { return None; }
                let (name, _) = self.outputs.iter().find(|(_, r)| r.contains(x, y))?;
                // Treat the output name as data even for a virtual output.
                if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) { return None; }
                format!("move container to output \"{name}\"")
            }
            WaylandCommand::Place(_, None) => {
                if !view.window.placement.fit { return None; }
                let frame = frame_rect(view.window.placement.frame?)?;
                let r = crate::dock::winmove::fitted_rect(frame, frame_rect(view.work)?);
                format!("resize set {} {}, move absolute position {} {}", r.width(), r.height(), r.left, r.top)
            }
            WaylandCommand::Notifications => return None,
            _ if view.window.minimized => {
                // A window stays a scratchpad member until floating is
                // disabled. Restore the original bounds for floating clients.
                let mut restore = String::from("move workspace current, floating disable");
                if view.floating {
                    restore.push_str(", floating enable");
                    if let Some([x, y, w, h]) = view.window.placement.frame
                        && let Some(frame) = frame_rect([x, y, w, h])
                        && self.outputs.iter().any(|(_, r)| r.covers(&frame))
                    {
                        restore.push_str(&format!(", resize set {w} {h}, move absolute position {x} {y}"));
                    }
                }
                restore.push_str(", focus");
                restore
            }
            _ => "focus".into(),
        };
        Some((format!("{prefix} {action}"), None))
    }
}

pub(super) fn run(shared: &Mutex<HashMap<u32, WaylandWindow>>, commands: &Receiver<WaylandCommand>, path: &std::path::Path) -> Result<()> {
    let connect = || -> Result<UnixStream> {
        let socket = UnixStream::connect(path)?;
        socket.set_read_timeout(Some(Duration::from_secs(2)))?;
        socket.set_write_timeout(Some(Duration::from_secs(2)))?;
        Ok(socket)
    };
    let mut ipc = connect()?;
    let mut events = connect()?;
    let reply: Reply = request(&mut events, SUBSCRIBE, r#"["workspace","window","output","shutdown"]"#)?;
    ensure!(reply.success, "Sway refused the window subscription");
    events.set_read_timeout(None)?;
    let shutdown = events.try_clone()?;
    let (tx, rx) = crossbeam_channel::bounded(1);
    std::thread::Builder::new().name("rf-sway-events".into()).spawn(move || {
        while read(&mut events).is_ok() {
            // A focus change can send many events. One fresh tree covers all.
            if let Err(crossbeam_channel::TrySendError::Disconnected(_)) = tx.try_send(()) { break; }
        }
    })?;
    let mut hidden = Views::new();
    let result = (|| -> Result<()> {
        loop {
            let tree = request(&mut ipc, GET_TREE, "")?;
            let desk = Desktop::read(&tree, &mut hidden);
            crate::dock::system::set_wayland_layout(desk.outputs.iter().map(|(n, r)| (display_name(n), *r)).collect());
            let windows = desk.views.iter().map(|(&id, view)| (id, view.window.clone())).collect();
            *shared.lock().unwrap_or_else(|p| p.into_inner()) = windows;
            // A resize need not send a window event, particularly on older Sway.
            let refresh = if desk.views.values().any(|v| v.floating && !v.window.minimized) { 500 } else { 5000 };
            crossbeam_channel::select! {
                recv(rx) -> event => { event?; }
                recv(commands) -> command => {
                    let Ok(command) = command else { return Ok(()) };
                    if let Some((action, hide)) = desk.action(command, SCRATCHPAD.load(Ordering::Relaxed)) {
                        let replies: Vec<Reply> = request(&mut ipc, COMMAND, &action)?;
                        if !replies.is_empty() && replies.iter().all(|r| r.success)
                            && let Some(id) = hide
                        {
                            hidden.insert(id, desk.views[&id].clone());
                        }
                    }
                }
                default(Duration::from_millis(refresh)) => {}
            }
        }
    })();
    let _ = shutdown.shutdown(std::net::Shutdown::Both);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> Node {
        serde_json::from_str(r#"{"nodes":[
          {"name":"__i3","rect":{"width":1600,"height":900},"nodes":[{"name":"__i3_scratch",
            "floating_nodes":[{"id":25,"pid":777,"name":"Private","visible":false}]}]},
          {"name":"DP-1","current_workspace":"1","rect":{"x":-1600,"width":1600,"height":900},"nodes":[
            {"name":"1","rect":{"x":-1600,"width":1600,"height":830},"nodes":[{"nodes":[
              {"id":3,"pid":321,"app_id":"notes","focused":true,"visible":true,"rect":{"x":-1600,"width":1600,"height":830}},
              {"id":4,"pid":322,"window_properties":{"class":"Writer"},"visible":false}]}],
              "floating_nodes":[{"id":5,"pid":323,"name":"\"; exit","rect":{"x":-555,"y":70,"width":300,"height":400}}]},
            {"name":"3","nodes":[{"id":6,"pid":324,"urgent":true,"fullscreen_mode":1}]}]}
        ]}"#).unwrap()
    }

    #[test]
    fn each_output_has_its_own_current_workspace_and_stacked_windows_stay_listed() {
        let desk = Desktop::read(&tree(), &mut Views::new());
        assert_eq!(desk.outputs, [("DP-1".into(), Rect::new(-1600, 0, 0, 900))]);
        let windows: Vec<_> = desk.views.values().map(|v| &v.window).collect();
        let (here, focus) = super::super::listed(&windows, false);
        assert_eq!((here.len(), focus), (3, 3));
        assert_eq!(desk.views[&3].window.placement.pid, 321);
        assert!(desk.views[&3].window.placement.maximized);
        assert!(desk.views[&4].window.placement.obscured);
        assert_eq!(desk.views[&4].window.app_id.as_deref(), Some("Writer"));
        assert_eq!(super::super::listed(&windows, true).0.len(), 4);
        assert!(desk.views[&6].window.placement.attention);
        assert!(desk.views[&6].window.placement.fullscreen);
        assert_eq!(desk.action(WaylandCommand::Activate(6), false).unwrap().0, "[con_id=6] focus");
    }

    #[test]
    fn scratchpad_is_opt_in_and_a_dock_hidden_window_can_always_be_restored() {
        let mut root = tree();
        let mut hidden = Views::new();
        let desk = Desktop::read(&root, &mut hidden);
        assert!(desk.action(WaylandCommand::Activate(25), true).is_none());
        for id in [3, 5] {
            let command = WaylandCommand::Minimize(id, true);
            assert!(desk.action(command, false).is_none());
            assert_eq!(desk.action(command, true), Some((format!("[con_id={id}] move scratchpad"), Some(id))));
            hidden.insert(id, desk.views[&id].clone());
        }
        let tiled = root.nodes[1].nodes[0].nodes[0].nodes.remove(0);
        let floating = root.nodes[1].nodes[0].floating_nodes.remove(0);
        root.nodes[0].nodes[0].floating_nodes.extend([tiled, floating]);
        let desk = Desktop::read(&root, &mut hidden);
        assert!(desk.views[&3].window.minimized && !desk.views[&3].window.activated);
        assert_eq!(desk.action(WaylandCommand::Activate(3), false).unwrap().0, "[con_id=3] move workspace current, floating disable, focus");
        assert_eq!(desk.action(WaylandCommand::Activate(5), false).unwrap().0, "[con_id=5] move workspace current, floating disable, floating enable, resize set 300 400, move absolute position -555 70, focus");
        let mut visible = tree();
        visible.nodes[1].nodes[0].floating_nodes[0].scratchpad_state = Some("fresh".into());
        let desk = Desktop::read(&visible, &mut hidden);
        assert!(hidden.is_empty());
        assert!(desk.action(WaylandCommand::Minimize(5, true), true).is_none());
    }

    #[test]
    fn only_known_outputs_can_be_named_and_only_floating_views_are_resized() {
        let mut desk = Desktop::read(&tree(), &mut Views::new());
        let target = WaylandCommand::Place(3, Some((-400, 500)));
        assert_eq!(desk.action(target, false).unwrap().0, r#"[con_id=3] move container to output "DP-1""#);
        assert!(desk.action(WaylandCommand::Place(3, None), false).is_none());
        assert!(desk.action(WaylandCommand::Place(3, Some((40, 10))), false).is_none());
        assert_eq!(desk.action(WaylandCommand::Place(5, None), false).unwrap().0, "[con_id=5] resize set 300 400, move absolute position -555 70");
        desk.outputs[0].0 = "DP-1\"; exit".to_string();
        assert!(desk.action(target, false).is_none());
    }

    #[test]
    fn replies_must_be_complete_and_bounded() {
        for len in [8, u32::MAX] {
            let mut msg = b"i3-ipc".to_vec();
            msg.extend_from_slice(&len.to_ne_bytes());
            msg.extend_from_slice(&GET_TREE.to_ne_bytes());
            assert!(read(&mut &msg[..]).is_err());
        }
        assert!(read(&mut &[0; 14][..]).is_err());
    }
}
