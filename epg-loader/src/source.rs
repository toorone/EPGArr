//! Fetching the XMLTV source and undoing gzip.

use anyhow::{anyhow, bail, Context, Result};
use flate2::read::MultiGzDecoder;
use std::io::Read;
use std::path::Path;

/// A source may be huge, but not endless.
const MAX_DOWNLOAD: usize = 4 << 30;
const MAX_UNPACKED: u64 = 8 << 30;

/// May this file be read as a guide source? Only .xml and .gz files, and never
/// EPGArr's own data or system folders. Returns what is wrong.
pub fn check_path(path: &str) -> Option<&'static str> {
    let lower = path.to_ascii_lowercase();
    if !(lower.ends_with(".xml") || lower.ends_with(".gz")) {
        return Some("A file on the server must be an .xml or .gz file.");
    }
    if path.split('/').any(|p| p == ".." || p == ".") {
        return Some("The file path must be a full path without dots.");
    }
    let no = ["/data", "/proc", "/sys", "/dev", "/etc", "/root", "/run", "/var/run", "/app"];
    no.iter().any(|n| lower == *n || lower.starts_with(&format!("{n}/"))).then_some("That folder cannot be used as a source.")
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
pub async fn fetch(client: &reqwest::Client, src: &str, base: &Path) -> Result<Vec<u8>> {
    let lower = src.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let mut resp = client
            .get(src)
            .send()
            .await
            .map_err(|e| anyhow!("downloading source_url: {}", e.without_url()))?;
        let status = resp.status();
        if !status.is_success() {
            bail!("downloading source_url: HTTP {status}");
        }
        let mut out = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| anyhow!("downloading source_url: {}", e.without_url()))? {
            if out.len() + chunk.len() > MAX_DOWNLOAD {
                bail!("the source is larger than {} GB", MAX_DOWNLOAD >> 30);
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    } else {
        if let Some(e) = check_path(src) {
            bail!("{e}");
        }
        // The same again for where a link really leads, and nothing from the data folder.
        let real = tokio::fs::canonicalize(src).await.with_context(|| format!("reading source file {src}"))?;
        if let Some(e) = check_path(&real.to_string_lossy()) {
            bail!("{e}");
        }
        let own = tokio::fs::canonicalize(base).await.unwrap_or_else(|_| base.to_path_buf());
        if real.starts_with(&own) || !real.is_file() {
            bail!("That file cannot be used as a source.");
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
    async fn files_that_are_not_sources_are_refused() {
        let dir = std::env::temp_dir().join(format!("epgarr-src-{}", std::process::id()));
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(dir.join("ok.xml"), SAMPLE).unwrap();
        std::fs::write(data.join("own.xml"), SAMPLE).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", dir.join("link.xml")).unwrap();
        let c = reqwest::Client::new();
        let get = |p: std::path::PathBuf| {
            let (c, data) = (c.clone(), data.clone());
            async move { fetch(&c, &p.to_string_lossy(), &data).await }
        };
        assert_eq!(get(dir.join("ok.xml")).await.unwrap(), SAMPLE);
        assert!(get(data.join("own.xml")).await.is_err(), "EPGArr's own files");
        assert!(get(dir.join("link.xml")).await.is_err(), "a link to something else");
        assert!(get("/etc/passwd".into()).await.is_err());
        std::fs::remove_dir_all(&dir).unwrap();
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
