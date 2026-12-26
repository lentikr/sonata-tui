use crate::player::{AudioError, AudioPlayer, PreparedTrack};
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;
use tempfile::TempPath;
use tokio::io::AsyncWriteExt;

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(45))
            .build()
            .unwrap_or_default()
    })
}

fn network_error(err: reqwest::Error) -> AudioError {
    AudioError::Network(err.without_url().to_string())
}

async fn response(url: &str) -> Result<reqwest::Response, AudioError> {
    let resp = client().get(url).send().await.map_err(network_error)?;
    if resp.status() != reqwest::StatusCode::OK {
        return Err(AudioError::Network(format!("HTTP {}", resp.status())));
    }
    Ok(resp)
}

// A unique, same-filesystem temp path per request. Dropping a failed or
// cancelled future removes its partial file and never truncates a cache hit.
async fn download(url: &str, dest: Option<&Path>) -> Result<TempPath, AudioError> {
    let dir = match dest {
        Some(path) => path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .to_owned(),
        None => std::env::temp_dir(),
    };
    tokio::fs::create_dir_all(&dir).await?;
    let mut resp = response(url).await?;
    let expected_len = resp.content_length();
    let (file, path) = tempfile::Builder::new()
        .prefix("sonata-")
        .suffix(".part")
        .tempfile_in(dir)?
        .into_parts();
    let mut writer =
        tokio::io::BufWriter::with_capacity(64 * 1024, tokio::fs::File::from_std(file));
    let mut bytes = 0u64;
    while let Some(chunk) = resp.chunk().await.map_err(network_error)? {
        writer.write_all(&chunk).await?;
        bytes += chunk.len() as u64;
    }
    writer.flush().await?;
    drop(writer);
    if bytes == 0 || expected_len.is_some_and(|expected| expected != bytes) {
        return Err(AudioError::Network("incomplete audio download".into()));
    }
    Ok(path)
}

impl AudioPlayer {
    /// Probe the open file before publishing a new cache entry. The decoder
    /// retains its own handle across temporary file cleanup or cache eviction.
    pub async fn prepare_download(
        url: &str,
        dest: Option<&Path>,
    ) -> Result<PreparedTrack, AudioError> {
        let path = download(url, dest).await?;
        let track = Self::prepare_file(path.to_path_buf()).await?;
        if let Some(dest) = dest {
            path.persist(dest).map_err(|e| e.error)?;
        }
        Ok(track)
    }

    pub async fn download_to_file(url: &str, dest: &Path) -> Result<(), AudioError> {
        download(url, Some(dest))
            .await?
            .persist(dest)
            .map_err(|e| e.error)?;
        Ok(())
    }

    pub async fn download_bytes(url: &str) -> Result<Vec<u8>, AudioError> {
        Ok(response(url)
            .await?
            .bytes()
            .await
            .map_err(network_error)?
            .to_vec())
    }
}
