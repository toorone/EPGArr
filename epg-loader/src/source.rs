//! Fetching the XMLTV source and undoing gzip.

use anyhow::{anyhow, bail, Context, Result};
use flate2::read::MultiGzDecoder;
use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::time::Duration;

/// A source may be huge, but not endless.
const MAX_DOWNLOAD: usize = 4 << 30;
const MAX_UNPACKED: u64 = 8 << 30;

/// What a refused private address says.
pub const LAN: &str =
    "That address is on a private network (your LAN or this server). Turn on \"Allow LAN sources\" in Settings › Advanced to use it.";

/// The only folder guide files may be read from.
pub fn files_dir(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join("sources")
}

/// May this file be read as a guide source? Only .xml and .gz files in
/// <data dir>/sources. Returns what is wrong.
pub fn check_path(path: &str, data_dir: &Path) -> Option<&'static str> {
    let lower = path.to_ascii_lowercase();
    let dir = format!("{}/", files_dir(data_dir).to_string_lossy().replace('\\', "/"));
    if !path.starts_with(&dir) || path.split('/').any(|p| p == ".." || p == ".") {
        return Some("A file on the server must be in /data/sources.");
    }
    (!(lower.ends_with(".xml") || lower.ends_with(".gz"))).then_some("A file on the server must be an .xml or .gz file.")
}

/// Not on the internet: this machine, the local network and other special addresses.
pub fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let o = a.octets();
            a.is_private()
                || a.is_loopback()
                || a.is_link_local()
                || a.is_unspecified()
                || a.is_broadcast()
                || a.is_multicast()
                || a.is_documentation()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 198 && (o[1] & 0xfe) == 18)
                || o[0] >= 240
        }
        IpAddr::V6(a) => {
            let s = a.segments();
            if let Some(v4) = a.to_ipv4_mapped() {
                return is_private(IpAddr::V4(v4));
            }
            // Addresses that carry an IPv4 one inside: 64:ff9b::/96 (NAT64), 2002::/16 (6to4).
            if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return is_private(IpAddr::V4(std::net::Ipv4Addr::from(((s[6] as u32) << 16) | s[7] as u32)));
            }
            if s[0] == 0x2002 {
                return is_private(IpAddr::V4(std::net::Ipv4Addr::from(((s[1] as u32) << 16) | s[2] as u32)));
            }
            a.is_loopback()
                || a.is_unspecified()
                || a.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00
                || (s[0] & 0xffc0) == 0xfe80
                || (s[0] & 0xffc0) == 0xfec0
                || s[..6] == [0; 6]
                || (s[0] == 0x2001 && s[1] == 0xdb8)
        }
    }
}

/// Does this address name a private host by itself (an IP address, localhost)?
/// Names are looked up when connecting (PublicOnly).
pub fn names_private(u: &reqwest::Url) -> bool {
    let h = u.host_str().unwrap_or("").trim_end_matches('.').to_ascii_lowercase();
    match h.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
        Ok(ip) => is_private(ip),
        Err(_) => h == "localhost" || h.ends_with(".localhost") || h == "host.docker.internal",
    }
}

/// Looks names up and leaves out private addresses, so the address that was
/// checked is the one connected to.
struct PublicOnly;

impl reqwest::dns::Resolve for PublicOnly {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let found: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
            let public: Vec<SocketAddr> = found.into_iter().filter(|a| !is_private(a.ip())).collect();
            if public.is_empty() {
                return Err(LAN.into());
            }
            Ok(Box::new(public.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// The client for downloading sources. Unless `allow_lan`, it connects to
/// public addresses only, also after redirects.
pub fn client(allow_lan: bool, connect: Duration, total: Duration) -> Result<reqwest::Client> {
    let b = reqwest::Client::builder()
        .user_agent(concat!("epg-loader/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(connect)
        .timeout(total);
    let b = if allow_lan {
        b
    } else {
        // Through a proxy the proxy would choose the address, so none is used.
        b.no_proxy().dns_resolver(std::sync::Arc::new(PublicOnly)).redirect(reqwest::redirect::Policy::custom(|a| {
            if names_private(a.url()) {
                a.error(LAN)
            } else if a.previous().len() >= 10 {
                a.error("too many redirects")
            } else {
                a.follow()
            }
        }))
    };
    b.build().context("building HTTP client")
}

/// Is every address of this host private? (For saying so when a guide is saved.)
pub async fn resolves_private(src: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(src) else { return false };
    if names_private(&u) {
        return true;
    }
    let host = u.host_str().unwrap_or("").to_string();
    match tokio::time::timeout(Duration::from_secs(4), tokio::net::lookup_host((host, 0))).await {
        Ok(Ok(found)) => {
            let all: Vec<SocketAddr> = found.collect();
            !all.is_empty() && all.iter().all(|a| is_private(a.ip()))
        }
        _ => false,
    }
}

/// What went wrong, without the address (it may hold a password).
fn why(e: reqwest::Error) -> anyhow::Error {
    let mut c: Option<&(dyn std::error::Error + 'static)> = Some(&e);
    while let Some(x) = c {
        if x.to_string().contains(LAN) {
            return anyhow!(LAN);
        }
        c = x.source();
    }
    anyhow!("downloading source_url: {}", e.without_url())
}

/// A logo or poster link from a feed that may be used: http or https, nothing else.
pub fn is_web_link(s: &str) -> bool {
    let s = s.trim();
    let rest = match s.get(..8) {
        Some(p) if p.eq_ignore_ascii_case("https://") => &s[8..],
        _ => match s.get(..7) {
            Some(p) if p.eq_ignore_ascii_case("http://") => &s[7..],
            _ => return false,
        },
    };
    s.len() <= 2048 && !s.chars().any(char::is_control) && rest.chars().next().is_some_and(|c| c.is_alphanumeric() || c == '[')
}

/// True when the bytes start with the gzip magic number.
pub fn is_gzip(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b
}

/// Gunzip if needed and strip a UTF-8 byte order mark.
pub fn decode(bytes: Vec<u8>) -> Result<Vec<u8>> {
    let mut out = if is_gzip(&bytes) {
        // A small file can unpack to far more than fits: stop at a limit.
        let mut d = MultiGzDecoder::new(&bytes[..]).take(MAX_UNPACKED + 1);
        let mut out = Vec::with_capacity((bytes.len() * 8).min(1 << 30));
        d.read_to_end(&mut out).context("decompressing gzipped source")?;
        if out.len() as u64 > MAX_UNPACKED {
            bail!("the source unpacks to more than {} GB", MAX_UNPACKED >> 30);
        }
        out
    } else {
        bytes
    };
    if out.starts_with(&[0xEF, 0xBB, 0xBF]) {
        out.drain(..3);
    }
    Ok(out)
}

/// Download an http(s) URL or read a local file. Error messages never include
/// the URL, because IPTV source URLs often carry a username and password.
pub async fn fetch(client: &reqwest::Client, src: &str, data_dir: &Path, allow_lan: bool) -> Result<Vec<u8>> {
    let lower = src.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        if !allow_lan && reqwest::Url::parse(src).is_ok_and(|u| names_private(&u)) {
            bail!(LAN);
        }
        let mut resp = client.get(src).send().await.map_err(why)?;
        let status = resp.status();
        if !status.is_success() {
            bail!("downloading source_url: HTTP {status}");
        }
        let mut out = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(why)? {
            if out.len() + chunk.len() > MAX_DOWNLOAD {
                bail!("the source is larger than {} GB", MAX_DOWNLOAD >> 30);
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    } else {
        if let Some(e) = check_path(src, data_dir) {
            bail!("{e}");
        }
        // Where a link really leads counts.
        let real = tokio::fs::canonicalize(src).await.with_context(|| format!("reading source file {src}"))?;
        let dir = tokio::fs::canonicalize(files_dir(data_dir)).await.context("reading the sources folder")?;
        if !real.starts_with(&dir) || !real.is_file() {
            bail!("A file on the server must be in /data/sources.");
        }
        tokio::fs::read(&real).await.with_context(|| format!("reading source file {}", real.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;

    const SAMPLE: &[u8] = include_bytes!("../tests/sample.xml");

    #[cfg(unix)]
    #[tokio::test]
    async fn files_only_from_the_sources_folder() {
        let dir = std::env::temp_dir().join(format!("epgarr-src-{}", std::process::id()));
        let sources = files_dir(&dir);
        std::fs::create_dir_all(&sources).unwrap();
        std::fs::write(sources.join("ok.xml"), SAMPLE).unwrap();
        std::fs::write(dir.join("users.xml"), SAMPLE).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", sources.join("link.xml")).unwrap();
        let c = client(false, Duration::from_secs(2), Duration::from_secs(5)).unwrap();
        for (p, ok) in [
            (sources.join("ok.xml").display().to_string(), true),
            (dir.join("users.xml").display().to_string(), false),
            (sources.join("link.xml").display().to_string(), false),
            (format!("{}/../users.xml", sources.display()), false),
            ("/etc/passwd".into(), false),
        ] {
            assert_eq!(fetch(&c, &p, &dir, true).await.is_ok(), ok, "{p}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn private_addresses() {
        for ip in ["127.0.0.1", "10.1.2.3", "172.16.0.1", "192.168.1.1", "169.254.169.254", "100.64.0.1", "0.0.0.0", "198.18.0.1", "255.255.255.255",
                   "224.0.0.1", "::1", "::", "fe80::1", "fd00::1", "::ffff:192.168.1.1", "64:ff9b::a00:1", "2002:c0a8:101::1", "ff02::1", "::7f00:1"] {
            assert!(is_private(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "93.184.216.34", "172.32.0.1", "100.128.0.1", "2606:4700::1111", "64:ff9b::101:101"] {
            assert!(!is_private(ip.parse().unwrap()), "{ip}");
        }
        // Other ways to write the same addresses.
        for u in ["http://127.1/", "http://2130706433/", "http://0x7f.0.0.1/", "http://[::1]:8080/", "http://LOCALHOST./", "http://a.localhost/", "http://0300.0250.1.1/"] {
            assert!(names_private(&reqwest::Url::parse(u).unwrap()), "{u}");
        }
        assert!(!names_private(&reqwest::Url::parse("https://example.com/x").unwrap()));
    }

    /// A tiny web server: answers the first request with `reply`.
    async fn serve(reply: String) -> u16 {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let mut b = [0; 2048];
                let _ = s.read(&mut b).await;
                let _ = s.write_all(reply.as_bytes()).await;
            }
        });
        port
    }

    #[tokio::test]
    async fn lan_sources_need_the_setting_also_after_a_redirect() {
        let t = Duration::from_secs(5);
        let end = serve("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\n<tv/>".into()).await;
        let url = format!("http://127.0.0.1:{end}/g.xml");
        let d = std::env::temp_dir();
        let (open, shut) = (client(true, t, t).unwrap(), client(false, t, t).unwrap());
        assert_eq!(fetch(&open, &url, &d, true).await.unwrap(), b"<tv/>");
        assert_eq!(fetch(&shut, &url, &d, false).await.unwrap_err().to_string(), LAN);
        // A name that leads to this machine.
        let err = shut.get(format!("http://localhost:{end}/")).send().await.unwrap_err();
        assert_eq!(why(err).to_string(), LAN);
        // A public-looking host (pinned to this machine for the test) that redirects to a private one.
        let hop = serve(format!("HTTP/1.1 302 Found\r\nLocation: {url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")).await;
        let via = reqwest::Client::builder()
            .no_proxy()
            .resolve("public.example", SocketAddr::from(([127, 0, 0, 1], hop)))
            .redirect(reqwest::redirect::Policy::custom(|a| if names_private(a.url()) { a.error(LAN) } else { a.follow() }))
            .build()
            .unwrap();
        let err = via.get(format!("http://public.example:{hop}/")).send().await.unwrap_err();
        assert_eq!(why(err).to_string(), LAN);
        assert!(resolves_private("http://localhost/x").await && resolves_private("http://192.168.1.9/x").await);
    }

    #[test]
    fn only_web_links() {
        for ok in ["http://x/a.png", "HTTPS://x.com/a b.png?q=1", "https://[2001:db8::1]/a"] {
            assert!(is_web_link(ok), "{ok}");
        }
        for bad in ["", "javascript:alert(1)", "data:image/png;base64,AA", "//x/a.png", "file:///etc/passwd", "ftp://x/a", "http://", "http:///a", "logo.png", "http://x/\na", "vbscript:x"] {
            assert!(!is_web_link(bad), "{bad}");
        }
    }

    #[test]
    fn detects_plain_xml() {
        assert!(!is_gzip(SAMPLE));
        assert!(!is_gzip(b""));
        assert!(!is_gzip(&[0x1f]));
        assert_eq!(decode(SAMPLE.to_vec()).unwrap(), SAMPLE);
    }

    #[test]
    fn detects_and_decodes_gzip() {
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(SAMPLE).unwrap();
        let gz = enc.finish().unwrap();
        assert!(is_gzip(&gz));
        assert_eq!(decode(gz).unwrap(), SAMPLE);
    }

    #[test]
    fn strips_bom() {
        let mut v = vec![0xEF, 0xBB, 0xBF];
        v.extend_from_slice(b"<tv/>");
        assert_eq!(decode(v).unwrap(), b"<tv/>");
    }
}
