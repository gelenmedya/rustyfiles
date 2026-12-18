use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{misc, Error};

/// A single HTTP header (name and value pair) to be sent with a web request.
#[allow(non_snake_case)]
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct HttpHeader {
    /// The name of the HTTP header (eg. "Authorization").
    pub Name: String,
    /// The value of the HTTP header.
    pub Value: String,
}

/// Options to customize HTTP requests (custom headers, timeout, etc).
#[allow(non_snake_case)]
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct HttpOptions {
    /// Additional headers to send with each request.
    pub Headers: Vec<HttpHeader>,
    /// Timeout applied to the entire request (connection + transfer), in milliseconds.
    /// The default of 0 means requests never time out.
    pub TimeoutMilliseconds: u64,
}

/// Downloads a file from a URL and writes it to a file while reporting progress from 0-100.
pub fn download_url_to_file<A, S: AsRef<Path>>(url: &str, file_path: S, options: Option<&HttpOptions>, mut progress: A) -> Result<(), Error>
where
    A: FnMut(i16),
{
    let file_path = file_path.as_ref();
    let agent = get_download_agent(options)?;
    let mut req = agent.get(url);
    if !has_user_agent(options) {
        req = req.header("User-Agent", "rustyfiles");
    }
    if let Some(options) = options {
        for header in &options.Headers {
            req = req.header(&header.Name, &header.Value);
        }
    }
    let mut response = req.call()?;
    if !response.status().is_success() {
        return Err(status_error(response.status().as_u16(), &response.body_mut().read_to_string().unwrap_or_default()));
    }
    let (head, body) = response.into_parts();

    let total_size = head
        .headers
        .get("Content-Length")
        .and_then(|s| s.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());
    let mut file = misc::retry_io(|| File::create(file_path))?;

    const CHUNK_SIZE: usize = 2 * 1024 * 1024; // 2MB
    let mut downloaded: u64 = 0;
    let mut buffer = vec![0; CHUNK_SIZE];
    let mut reader = body.into_reader();

    let mut last_progress = 0;

    loop {
        let size = reader.read(&mut buffer)?; // Explicitly propagate errors
        if size == 0 {
            break; // End of stream
        }
        file.write_all(&buffer[..size])?;
        downloaded += size as u64;

        if let Some(total) = total_size {
            // floor to nearest 5% to reduce message spam
            let new_progress = (downloaded as f64 / total as f64 * 20.0).floor() as i16 * 5;
            if new_progress > last_progress {
                last_progress = new_progress;
                progress(last_progress);
            }
        }
    }

    Ok(())
}

/// Downloads a file from a URL and returns it as a string.
pub fn download_url_as_string(url: &str, options: Option<&HttpOptions>) -> Result<String, Error> {
    let agent = get_download_agent(options)?;
    let mut req = agent.get(url);
    if !has_user_agent(options) {
        req = req.header("User-Agent", "rustyfiles");
    }
    if let Some(options) = options {
        for header in &options.Headers {
            req = req.header(&header.Name, &header.Value);
        }
    }
    let mut response = req.call()?;
    let status = response.status().as_u16();
    let body = response.body_mut().read_to_string()?;
    if status >= 400 {
        return Err(status_error(status, &body));
    }
    Ok(body)
}

fn has_user_agent(options: Option<&HttpOptions>) -> bool {
    options.is_some_and(|o| o.Headers.iter().any(|h| h.Name.eq_ignore_ascii_case("User-Agent")))
}

/// rustyfiles: a refused update check used to show only the bare status code because the answer body was thrown away
/// (issue 2240). GitHub puts the reason in that body. Keep the reason so the card can say why it was refused.
fn status_error(status: u16, body: &str) -> Error {
    match server_message(body) {
        Some(message) => Error::Other(format!("http status: {status}: {message}")),
        None => Error::Other(format!("http status: {status}")),
    }
}

fn server_message(body: &str) -> Option<String> {
    let message = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|value| value.get("message").and_then(|m| m.as_str()).map(str::to_string))
        .or_else(|| body.lines().next().map(str::trim).filter(|line| !line.is_empty()).map(str::to_string))?;
    Some(message.chars().take(200).collect())
}

fn get_download_agent(options: Option<&HttpOptions>) -> Result<ureq::Agent, Error> {
    // rustyfiles (issue 3752): keep one agent for the whole process so its connection pool can be reused.
    // A check asks for the release feed of every release one after another; each call used to build a fresh agent and
    // pay for a new TLS handshake to GitHub. Here that handshake takes 3 s through the system proxy (13 s without it),
    // which pushed the six sequential downloads past the check's timeout. Clones of an agent share its pool.
    static SHARED: OnceLock<ureq::Agent> = OnceLock::new();
    let timeout_ms = options.map(|o| o.TimeoutMilliseconds).unwrap_or(0);
    if timeout_ms == 0 {
        return Ok(SHARED.get_or_init(|| build_download_agent(0)).clone());
    }
    Ok(build_download_agent(timeout_ms))
}

fn build_download_agent(timeout_ms: u64) -> ureq::Agent {
    // let tls_builder = native_tls::TlsConnector::builder();
    // let tls_connector = tls_builder.build()?;
    // Ok(ureq::AgentBuilder::new().tls_connector(tls_connector.into()).build())
    // rustyfiles: trust what Windows trusts (its certificate store and policy) instead of only the roots built into the program, so
    // updates work behind a proxy, a filter or a company network that adds its own root certificate (rustyfiles issue 121).
    let mut config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .tls_config(ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build());
    if let Some(proxy) = system_proxy() {
        config = config.proxy(Some(proxy));
    }
    if timeout_ms > 0 {
        config = config.timeout_global(Some(Duration::from_millis(timeout_ms)));
    }
    config.build().into()
}

/// The proxy the user's own traffic goes through, if there is one. ureq reads only the environment by itself (rustyfiles issue
/// 1477: with a global proxy on, the add-on list still ended in "timeout: connect"). The environment comes first, then Windows'
/// system proxy from the registry (issue 3752), as in the add-on list's own client (crates/rf-app/src/addons.rs).
fn system_proxy() -> Option<ureq::Proxy> {
    if let Some(from_env) = ureq::Proxy::try_from_env() {
        return Some(from_env);
    }
    #[cfg(windows)]
    {
        windows_proxy().and_then(|server| ureq::Proxy::new(&server).ok())
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Windows' system proxy as a URL: `ProxyEnable` switches it on, `ProxyServer` is either `host:port` for every protocol or a
/// `;`-separated list of `protocol=host:port`.
#[cfg(windows)]
fn windows_proxy() -> Option<String> {
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ};

    const SETTINGS: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings");
    let mut enabled = 0u32;
    let mut bytes = std::mem::size_of::<u32>() as u32;
    // SAFETY: `enabled` and `bytes` are valid for the call; the subkey and value name are static strings.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            SETTINGS,
            w!("ProxyEnable"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut enabled as *mut u32).cast()),
            Some(&mut bytes),
        )
    };
    if status != ERROR_SUCCESS || enabled == 0 {
        return None;
    }
    let mut bytes = 0u32;
    // Ask for the size first: `ProxyServer` is a string, possibly a `;` list.
    // SAFETY: the output buffer is null so the call only writes the size.
    let status = unsafe { RegGetValueW(HKEY_CURRENT_USER, SETTINGS, w!("ProxyServer"), RRF_RT_REG_SZ, None, None, Some(&mut bytes)) };
    if status != ERROR_SUCCESS || bytes == 0 {
        return None;
    }
    let mut buffer = vec![0u16; (bytes as usize).div_ceil(2)];
    // SAFETY: `buffer` has room for `bytes` from the call above.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            SETTINGS,
            w!("ProxyServer"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let length = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    proxy_url(&String::from_utf16_lossy(&buffer[..length]))
}

/// The proxy address out of a `ProxyServer` value: the first entry that names a usable protocol, or the bare `host:port`
/// that counts for every protocol.
fn proxy_url(server: &str) -> Option<String> {
    for part in server.split(';') {
        let (protocol, address) = match part.trim().split_once('=') {
            Some((p, a)) => (p.trim().to_ascii_lowercase(), a.trim()),
            None => ("http".to_string(), part.trim()),
        };
        let scheme = match protocol.as_str() {
            "http" | "https" => "http",
            "socks" | "socks5" => "socks5",
            _ => continue,
        };
        if !address.is_empty() {
            return Some(format!("{scheme}://{address}"));
        }
    }
    None
}

#[test]
fn the_registry_proxy_value_turns_into_a_proxy_url() {
    // one proxy for every protocol
    assert_eq!(proxy_url("127.0.0.1:7890").as_deref(), Some("http://127.0.0.1:7890"));
    // per-protocol entries: the proxy itself is still plain HTTP
    assert_eq!(proxy_url("http=10.0.0.2:8080;https=10.0.0.2:8080").as_deref(), Some("http://10.0.0.2:8080"));
    // SOCKS5, as WinINET writes it
    assert_eq!(proxy_url("socks=10.0.0.3:1080").as_deref(), Some("socks5://10.0.0.3:1080"));
    // entries of protocols we cannot speak are skipped
    assert_eq!(proxy_url("ftp=10.0.0.4:21;http=10.0.0.4:8080").as_deref(), Some("http://10.0.0.4:8080"));
    assert!(proxy_url(";=;").is_none());
}

#[test]
fn test_server_message_reads_the_reason() {
    assert_eq!(server_message("{\"message\":\"API rate limit exceeded\"}").as_deref(), Some("API rate limit exceeded"));
    assert_eq!(server_message("Forbidden\nmore").as_deref(), Some("Forbidden"));
    assert_eq!(server_message(""), None);
}

#[test]
fn test_download_uses_tls_and_encoding_correctly() {
    assert_eq!(
        download_url_as_string("https://dotnetcli.blob.core.windows.net/dotnet/WindowsDesktop/5.0/latest.version", None).unwrap(),
        "5.0.17"
    );
}

#[test]
fn test_download_file_reports_progress() {
    // https://www.ip-toolbox.com/speedtest-files/
    //"https://proof.ovh.net/files/10Mb.dat"
    let test_file = "https://velopacktesting.blob.core.windows.net/ci-test-files/10Mb.dat";
    let mut prog_count = 0;
    let mut last_prog = 0;

    let tmpfile = tempfile::NamedTempFile::new().unwrap();
    let tmppath = tmpfile.path();

    download_url_to_file(test_file, Path::new(tmppath), None, |p| {
        assert!(p >= last_prog);
        prog_count += 1;
        last_prog = p;
    })
    .unwrap();

    assert!(prog_count >= 4);
    assert!(prog_count <= 20);
    assert_eq!(last_prog, 100);

    let meta = tmppath.metadata().unwrap();
    let len = meta.len();

    assert_eq!(len, 10 * 1024 * 1024);
}

#[test]
fn test_interrupted_download() {
    use std::io::Write;
    use std::net::TcpListener;
    use std::thread;

    // Start a simple HTTP server that cuts the connection mid-download
    let listener = TcpListener::bind("127.0.0.1:0").expect("Failed to bind test server");
    let addr = listener.local_addr().unwrap();

    thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            // Write a partial HTTP response
            let response = "HTTP/1.1 200 OK\r\nContent-Length: 100000\r\n\r\n";
            stream.write_all(response.as_bytes()).expect("Failed to write response");

            // Send part of the data, then close the connection early
            let partial_data = vec![0u8; 1024]; // 1 KB
            stream.write_all(&partial_data).expect("Failed to write partial data");

            // Connection closes here, simulating an interrupted download
            thread::sleep(std::time::Duration::from_millis(100));
        }
    });

    let tmpfile = tempfile::NamedTempFile::new().unwrap();
    let result = download_url_to_file(&format!("http://{}", addr), tmpfile.path(), None, |_| {});

    assert!(result.is_err(), "Download should fail due to connection interruption");
}

#[test]
fn test_successful_download() {
    use std::io::Write;
    use std::net::TcpListener;
    use std::thread;

    // Start a simple HTTP server
    let listener = TcpListener::bind("127.0.0.1:0").expect("Failed to bind test server");
    let addr = listener.local_addr().unwrap();

    thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            // Write a full HTTP response with full content
            let response = "HTTP/1.1 200 OK\r\nContent-Length: 10240\r\n\r\n";
            stream.write_all(response.as_bytes()).expect("Failed to write response");

            // Send full 10KB of data
            let full_data = vec![0u8; 10240];
            stream.write_all(&full_data).expect("Failed to write full data");

            // give client time to receive and disconnect
            thread::sleep(std::time::Duration::from_millis(100));
        }
    });

    let tmpfile = tempfile::NamedTempFile::new().unwrap();
    let _ = download_url_to_file(&format!("http://{}", addr), tmpfile.path(), None, |_| {}).unwrap();

    // Verify that the downloaded file has the expected size
    let metadata = tmpfile.path().metadata().unwrap();
    assert_eq!(metadata.len(), 10240, "Downloaded file size should match the expected content size");
}
