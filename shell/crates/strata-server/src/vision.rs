//! The image path: decode the request's images, run `strata-vision`, and hand the engine one combined
//! `SVE1` embeddings file for `GENI`.
//!
//! `strata-vision` is resident: `READY <n_embd> <reader>`, then `ENC <image> <out>` →
//! `OK <n_tokens> <nx> <ny> <ms>`.  Each output is `int32 {SVE1, n_tokens, nx, ny, n_embd}` followed by
//! `float32[n_tokens][n_embd]`; a request with several pictures concatenates those files in prompt order.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

#[derive(Debug, thiserror::Error)]
pub enum VisionError {
    #[error("vision io: {0}")]
    Io(#[from] std::io::Error),
    #[error("the vision reader did not become ready: {0}")]
    Ready(String),
    #[error("the vision reader failed: {0}")]
    Failed(String),
    #[error("image: {0}")]
    Image(String),
    #[error("vision is not configured")]
    NotConfigured,
}

#[derive(Debug, Clone)]
pub struct VisionConfig {
    pub exe: PathBuf,
    /// Arguments before the reader's own (a wrapper script, or a test's mock).
    pub prefix: Vec<String>,
    pub mmproj: PathBuf,
    pub model: Option<PathBuf>,
    pub gpu: bool,
    pub threads: u32,
    pub max_tokens: u32,
    pub startup_timeout: Duration,
}

impl VisionConfig {
    fn args(&self) -> Vec<String> {
        let mut args = self.prefix.clone();
        args.extend([
            "--mmproj".into(),
            self.mmproj.display().to_string(),
            "--threads".into(),
            self.threads.to_string(),
        ]);
        if let Some(model) = &self.model {
            args.push("--model".into());
            args.push(model.display().to_string());
        }
        if self.gpu {
            args.push("--gpu".into());
        }
        if self.max_tokens > 0 {
            args.push("--max-tokens".into());
            args.push(self.max_tokens.to_string());
        }
        args
    }
}

pub struct VisionClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    pub n_embd: u32,
    pub reader: String,
}

impl VisionClient {
    pub async fn spawn(cfg: &VisionConfig) -> Result<Self, VisionError> {
        let mut child = Command::new(&cfg.exe)
            .args(cfg.args())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| VisionError::Ready("no stdin".into()))?;
        let stdout = child.stdout.take().ok_or_else(|| VisionError::Ready("no stdout".into()))?;
        let mut stdout = BufReader::new(stdout);
        let ready = async {
            let mut line = String::new();
            loop {
                line.clear();
                if stdout.read_line(&mut line).await? == 0 {
                    return Err(VisionError::Ready("the reader exited before READY".into()));
                }
                let line = line.trim();
                if let Some(rest) = line.strip_prefix("READY ") {
                    let mut f = rest.split_whitespace();
                    let n_embd = f.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                    let reader = f.next().unwrap_or("own").to_string();
                    return Ok((n_embd, reader));
                }
                if let Some(rest) = line.strip_prefix("ERR") {
                    return Err(VisionError::Ready(rest.trim().to_string()));
                }
            }
        };
        let (n_embd, reader) = tokio::time::timeout(cfg.startup_timeout, ready)
            .await
            .map_err(|_| VisionError::Ready(format!("timed out after {:?}", cfg.startup_timeout)))??;
        Ok(Self {
            child,
            stdin,
            stdout,
            n_embd,
            reader,
        })
    }

    /// `ENC <image> <out>` — returns `(n_tokens, nx, ny, ms)`.
    pub async fn encode(&mut self, image: &Path, out: &Path) -> Result<(u32, u32, u32, f64), VisionError> {
        let line = format!("ENC {} {}\n", image.display(), out.display());
        self.stdin.write_all(line.as_bytes()).await?;
        self.stdin.flush().await?;
        let mut reply = String::new();
        let read = async {
            loop {
                reply.clear();
                if self.stdout.read_line(&mut reply).await? == 0 {
                    return Err(VisionError::Failed("the reader exited".into()));
                }
                let reply = reply.trim();
                if let Some(rest) = reply.strip_prefix("OK ") {
                    let f: Vec<&str> = rest.split_whitespace().collect();
                    let n = f.first().and_then(|v| v.parse().ok()).unwrap_or(0);
                    let nx = f.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);
                    let ny = f.get(2).and_then(|v| v.parse().ok()).unwrap_or(0);
                    let ms = f.get(3).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                    return Ok((n, nx, ny, ms));
                }
                if let Some(rest) = reply.strip_prefix("ERR") {
                    return Err(VisionError::Failed(rest.trim().to_string()));
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(600), read)
            .await
            .map_err(|_| VisionError::Failed("the reader timed out".into()))?
    }

    pub async fn shutdown(mut self) {
        let _ = self.stdin.write_all(b"QUIT\n").await;
        let _ = self.stdin.flush().await;
        let _ = tokio::time::timeout(Duration::from_secs(10), self.child.wait()).await;
    }
}

/// A resident reader plus the temporary directory its files live in.
pub struct VisionService {
    cfg: VisionConfig,
    client: Mutex<Option<VisionClient>>,
    dir: PathBuf,
}

impl VisionService {
    pub fn new(cfg: VisionConfig) -> Self {
        let dir = std::env::temp_dir().join(format!("strata-vision-{}", std::process::id()));
        Self {
            cfg,
            client: Mutex::new(None),
            dir,
        }
    }

    pub fn configured(&self) -> bool {
        self.cfg.exe.is_file() && self.cfg.mmproj.is_file()
    }

    /// Encode `images` (already written to disk) into one combined `SVE1` file, in order.
    pub async fn encode_all(&self, images: &[PathBuf]) -> Result<(PathBuf, Vec<u32>), VisionError> {
        if images.is_empty() {
            return Err(VisionError::Image("no images".into()));
        }
        tokio::fs::create_dir_all(&self.dir).await?;
        let mut guard = self.client.lock().await;
        if guard.is_none() {
            *guard = Some(VisionClient::spawn(&self.cfg).await?);
        }
        let client = guard.as_mut().unwrap();
        let mut parts = Vec::new();
        let mut counts = Vec::with_capacity(images.len());
        for (i, image) in images.iter().enumerate() {
            let out = self.dir.join(format!("img-{i}.sve"));
            let (tokens, _, _, _) = client.encode(image, &out).await?;
            counts.push(tokens);
            parts.push(out);
        }
        let combined = self.dir.join(format!("req-{}.sve", uuid::Uuid::new_v4().simple()));
        let mut data = Vec::new();
        for part in &parts {
            data.extend_from_slice(&tokio::fs::read(part).await?);
        }
        tokio::fs::write(&combined, &data).await?;
        for part in parts {
            let _ = tokio::fs::remove_file(part).await;
        }
        Ok((combined, counts))
    }

    pub async fn shutdown(&self) {
        let mut guard = self.client.lock().await;
        if let Some(client) = guard.take() {
            client.shutdown().await;
        }
        let _ = tokio::fs::remove_dir_all(&self.dir).await;
    }
}

/// Every image URL in the messages, in prompt order.
pub fn collect_image_urls(messages: &[strata_chat::ChatMessage]) -> Vec<String> {
    let mut out = Vec::new();
    for m in messages {
        let Some(serde_json::Value::Array(parts)) = m.content.as_ref() else { continue };
        for part in parts {
            let Some(obj) = part.as_object() else { continue };
            match obj.get("type").and_then(serde_json::Value::as_str) {
                Some("image_url") => {
                    let url = obj
                        .get("image_url")
                        .and_then(|v| v.get("url").or(Some(v)))
                        .and_then(serde_json::Value::as_str);
                    if let Some(url) = url {
                        out.push(url.to_string());
                    }
                }
                Some("image") => {
                    let url = obj
                        .get("image")
                        .and_then(|v| v.get("url").or(Some(v)))
                        .and_then(serde_json::Value::as_str);
                    if let Some(url) = url {
                        out.push(url.to_string());
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// Write the request's pictures to a temp directory and return the paths (q4lite encodes them).
pub async fn write_images(state: &crate::state::AppState, urls: &[String]) -> Result<Vec<PathBuf>, VisionError> {
    let dir = std::env::temp_dir().join(format!("strata-img-{}", std::process::id()));
    tokio::fs::create_dir_all(&dir).await?;
    let mut paths = Vec::with_capacity(urls.len());
    for (i, url) in urls.iter().enumerate() {
        match parse_image_url(url)? {
            ImageSource::Data { mime, bytes } => {
                if !supported_mime(&mime) {
                    return Err(VisionError::Image(format!("unsupported image type {mime}; send PNG, JPEG, BMP or GIF")));
                }
                let path = dir.join(format!("in-{i}.{}", extension_for(&mime)));
                tokio::fs::write(&path, bytes).await?;
                paths.push(path);
            }
            ImageSource::Path(path) => {
                if tokio::fs::metadata(&path).await.is_err() {
                    return Err(VisionError::Image(format!("no such image: {}", path.display())));
                }
                paths.push(path);
            }
            ImageSource::Remote(url) => {
                if !state.settings.allow_remote_images {
                    return Err(VisionError::Image("remote image URLs are disabled; send a data: URL".into()));
                }
                return Err(VisionError::Image(format!(
                    "remote image URLs are not downloaded ({url}); send a data: URL or a local path",
                )));
            }
        }
    }
    Ok(paths)
}

impl VisionService {
    /// Write the request's images to the reader's directory and encode them into one `SVE1` file.
    pub async fn prepare(&self, urls: &[String], allow_remote: bool) -> Result<(PathBuf, Vec<u32>), VisionError> {
        if !self.configured() {
            return Err(VisionError::NotConfigured);
        }
        tokio::fs::create_dir_all(&self.dir).await?;
        let mut paths = Vec::with_capacity(urls.len());
        for (i, url) in urls.iter().enumerate() {
            match parse_image_url(url)? {
                ImageSource::Data { mime, bytes } => {
                    if !supported_mime(&mime) {
                        return Err(VisionError::Image(format!(
                            "unsupported image type {mime}; send PNG, JPEG, BMP or GIF"
                        )));
                    }
                    if bytes.len() > 32 << 20 {
                        return Err(VisionError::Image("image is larger than 32 MB".into()));
                    }
                    let path = self.dir.join(format!("in-{i}.{}", extension_for(&mime)));
                    tokio::fs::write(&path, bytes).await?;
                    paths.push(path);
                }
                ImageSource::Path(path) => {
                    let meta = tokio::fs::metadata(&path)
                        .await
                        .map_err(|e| VisionError::Image(format!("{}: {e}", path.display())))?;
                    if meta.len() > 32 << 20 {
                        return Err(VisionError::Image("image is larger than 32 MB".into()));
                    }
                    paths.push(path);
                }
                ImageSource::Remote(url) => {
                    if !allow_remote {
                        return Err(VisionError::Image(
                            "remote image URLs are disabled; send the image as a data: URL or set vision.allow_remote"
                                .into(),
                        ));
                    }
                    return Err(VisionError::Image(format!(
                        "remote image URLs are not downloaded ({url}); send a data: URL or a local path"
                    )));
                }
            }
        }
        self.encode_all(&paths).await
    }
}

/// One image as it arrived in the request.
#[derive(Debug, Clone, PartialEq)]
pub enum ImageSource {
    /// `data:image/png;base64,...`
    Data { mime: String, bytes: Vec<u8> },
    /// A local path (`file://` or a plain path).
    Path(PathBuf),
    /// `http(s)://...` — refused unless `vision.allow_remote`.
    Remote(String),
}

pub fn parse_image_url(url: &str) -> Result<ImageSource, VisionError> {
    if let Some(rest) = url.strip_prefix("data:") {
        let (meta, payload) = rest
            .split_once(',')
            .ok_or_else(|| VisionError::Image("malformed data URL".into()))?;
        let mime = meta.split(';').next().unwrap_or("application/octet-stream").to_string();
        let bytes = if meta.ends_with(";base64") {
            base64_decode(payload).map_err(|e| VisionError::Image(e))?
        } else {
            payload.as_bytes().to_vec()
        };
        return Ok(ImageSource::Data { mime, bytes });
    }
    if let Some(rest) = url.strip_prefix("file://") {
        return Ok(ImageSource::Path(PathBuf::from(rest)));
    }
    if url.starts_with("http://") || url.starts_with("https://") {
        return Ok(ImageSource::Remote(url.to_string()));
    }
    Ok(ImageSource::Path(PathBuf::from(url)))
}

fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    fn val(c: u8) -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0u32;
    for b in bytes {
        if b == b'=' {
            break;
        }
        let v = val(b).ok_or_else(|| "invalid base64".to_string())? as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}

/// The formats the reader's decoder (stb_image) takes directly.
pub fn supported_mime(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/jpg" | "image/bmp" | "image/gif"
    )
}

pub fn extension_for(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/bmp" => "bmp",
        "image/gif" => "gif",
        _ => "jpg",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_data_urls() {
        let src = parse_image_url("data:image/png;base64,aGVsbG8=").unwrap();
        match src {
            ImageSource::Data { mime, bytes } => {
                assert_eq!(mime, "image/png");
                assert_eq!(bytes, b"hello");
            }
            _ => panic!("data"),
        }
    }

    #[test]
    fn classifies_paths_and_urls() {
        assert_eq!(
            parse_image_url("C:/img.png").unwrap(),
            ImageSource::Path(PathBuf::from("C:/img.png"))
        );
        assert!(matches!(
            parse_image_url("https://example.com/a.png").unwrap(),
            ImageSource::Remote(_)
        ));
    }

    #[test]
    fn base64_round_trip() {
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode("aGVsbG8").unwrap(), b"hello");
    }
}
