    use std::path::{Path, PathBuf};
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum LinkType { Wifi, Ethernet, Other }
    #[derive(Debug, Clone)]
    pub struct Share {
        pub name: String,
        pub remark: String,
        pub printer: bool,
    }
    pub fn server_root(_p: &Path) -> Option<String> { None }
    pub fn shares(_server: &str) -> std::io::Result<Vec<Share>> { Ok(Vec::new()) }
    /// The link toward the outside and its rate in Mbit/s, as on Windows: the interface of the default route
    /// (/proc/net/route), Wi-Fi when it has a `wireless` folder in sysfs (its transmit rate from `iw`), else Ethernet's
    /// `speed`. Issue 2: Ferry's speed estimate had no link to start from on Linux.
    pub fn lan_link() -> Option<(LinkType, u32)> {
        let routes = std::fs::read_to_string("/proc/net/route").ok()?;
        let iface = default_route(&routes)?;
        let sys = Path::new("/sys/class/net").join(&iface);
        if sys.join("wireless").exists() {
            let out = std::process::Command::new("iw").args(["dev", &iface, "link"]).output().ok()?;
            return wifi_rate(&String::from_utf8_lossy(&out.stdout)).map(|m| (LinkType::Wifi, m));
        }
        let mbps = std::fs::read_to_string(sys.join("speed")).ok()?.trim().parse::<i64>().ok().filter(|m| *m > 0)?;
        let kind = if sys.join("device").exists() { LinkType::Ethernet } else { LinkType::Other };
        Some((kind, mbps.min(i64::from(u32::MAX)) as u32))
    }
    /// The interface of the first default route (destination 0.0.0.0) in /proc/net/route's text.
    fn default_route(table: &str) -> Option<String> {
        table.lines().skip(1).map(|l| l.split_whitespace().collect::<Vec<_>>()).find(|f| f.len() > 2 && f[1] == "00000000").map(|f| f[0].to_string())
    }
    /// "tx bitrate: 135.0 MBit/s ..." in `iw dev <if> link`'s text, in whole Mbit/s.
    fn wifi_rate(text: &str) -> Option<u32> {
        let rest = text.lines().find_map(|l| l.trim().strip_prefix("tx bitrate:"))?;
        let m = rest.split_whitespace().next()?.parse::<f32>().ok()?;
        (m >= 1.).then_some(m as u32)
    }
    #[cfg(test)]
    #[test]
    fn the_link_is_read_from_the_route_table_and_iw() {
        let table = "Iface\tDestination\tGateway\tFlags\nwlp3s0\t0044A8C0\t00000000\t0001\nwlp3s0\t00000000\t0144A8C0\t0003\n";
        assert_eq!(default_route(table).as_deref(), Some("wlp3s0"));
        assert_eq!(default_route("Iface\tDestination\n"), None);
        assert_eq!(wifi_rate("Connected to x\n\trx bitrate: 150.0 MBit/s\n\ttx bitrate: 135.0 MBit/s MCS 6\n"), Some(135));
        assert_eq!(wifi_rate("Not connected.\n"), None);
    }
    pub fn network_shortcuts() -> Vec<(String, PathBuf)> { Vec::new() }
    pub fn map_drive_dialog(_owner: isize) {}
    pub fn disconnect_drive_dialog(_owner: isize) {}

    /// The network drives the user mapped to come back at every sign-in.
    pub fn restore_remembered_drives() -> Vec<(char, u32)> {
        Vec::new()
    }

    /// Where a folder that the network refused for lack of a sign-in can be signed in to: a mapped drive's letter, or a share.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum SignInPlace {
        /// `Z:`: the drive's remembered connection is made again, asking for the name and password.
        Drive(char),
        /// `\\server\share`: a connection to the share, asking for the name and password.
        Share(String),
    }

    /// The share (`\\server\share`) a UNC path is in, or the letter of a drive path (`Z:\a\b` -> `Z`).
    pub fn sign_in_place(path: &Path) -> Option<SignInPlace> {
        let s = path.to_str()?;
        let s = s.strip_prefix(r"\\?\UNC\").map(|r| format!(r"\\{r}")).unwrap_or_else(|| s.strip_prefix(r"\\?\").unwrap_or(s).to_string());
        if let Some(rest) = s.strip_prefix(r"\\") {
            let mut parts = rest.split('\\').filter(|p| !p.is_empty());
            let (server, share) = (parts.next()?, parts.next()?);
            if server == "?" || server == "." {
                return None;
            }
            return Some(SignInPlace::Share(format!(r"\\{server}\{share}")));
        }
        let b = s.as_bytes();
        (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':').then(|| SignInPlace::Drive(b[0].to_ascii_uppercase() as char))
    }

    /// Whether a listing failed because the network wants a (another) sign-in.
    pub fn sign_in_error(text: &str) -> bool {
        [1326u32, 86, 1244].iter().any(|c| text == crate::ListError::Os(*c).to_string())
    }

    /// Whether the folder at `path` should ask for a sign in after the listing error `text`.
    pub fn sign_in_wanted(path: &Path, text: &str) -> bool {
        if sign_in_error(text) {
            return true;
        }
        if text != crate::ListError::AccessDenied.to_string() {
            return false;
        }
        match sign_in_place(path) {
            Some(SignInPlace::Share(share)) => share.rsplit('\\').next().is_some_and(|name| name.ends_with('$')),
            _ => false,
        }
    }

    /// Windows' own sign-in window for the place a refused network folder is in.
    pub fn sign_in(_place: &SignInPlace) -> bool {
        false
    }
