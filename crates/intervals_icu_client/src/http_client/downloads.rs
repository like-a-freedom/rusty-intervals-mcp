//! File-download endpoints.
//!
//! Three thin wrappers around the private `download_file` helper that lives in
//! [`http_client::mod`], plus `download_activity_file_with_progress` which
//! streams the body and reports progress (or honours a cancellation signal).

use crate::http_client::ReqwestIntervalsClient;
use crate::{IntervalsError, Result, TransportError};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::StreamExt;
use tokio::io::AsyncWriteExt;

// Publish only complete files. Keep the temporary file on the same filesystem
// so a rename replaces the destination in one operation.
pub(super) struct PendingDownload(std::path::PathBuf);

impl PendingDownload {
    pub(super) async fn create(
        destination: &std::path::Path,
    ) -> std::io::Result<(Self, tokio::fs::File)> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!(".intervals-{}-{id}.part", std::process::id());
            let path = destination.with_file_name(name);
            if path == destination {
                continue;
            }
            match options.open(&path).await {
                Ok(file) => return Ok((Self(path), file)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    pub(super) async fn publish(mut self, destination: &std::path::Path) -> std::io::Result<()> {
        tokio::fs::rename(&self.0, destination).await?;
        self.0.clear();
        Ok(())
    }
}

impl Drop for PendingDownload {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

impl ReqwestIntervalsClient {
    pub(crate) async fn fetch_download_activity_file(
        &self,
        activity_id: &str,
        output_path: Option<std::path::PathBuf>,
    ) -> Result<Option<String>> {
        let url = format!("{}/api/v1/activity/{}/file", self.base_url, activity_id);
        self.download_file(url, output_path).await
    }

    pub(crate) async fn fetch_download_activity_file_with_progress(
        &self,
        activity_id: &str,
        output_path: Option<std::path::PathBuf>,
        progress_tx: tokio::sync::mpsc::Sender<crate::DownloadProgress>,
        mut cancel_rx: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<String>> {
        let cancelled = || IntervalsError::Cancelled {
            reason: "download cancelled".to_string(),
        };
        if *cancel_rx.borrow() {
            return Err(cancelled());
        }
        let url = format!("{}/api/v1/activity/{}/file", self.base_url, activity_id);
        let (resp, method, _slot) = self
            .execute_raw_with_method(self.request(reqwest::Method::GET, &url))
            .await?;
        if !resp.status().is_success() {
            return Err(self.error_from_response_with_method(resp, &method).await);
        }

        let total = resp
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok());

        if *cancel_rx.borrow() {
            return Err(cancelled());
        }
        let mut file = match &output_path {
            Some(path) => Some(PendingDownload::create(path).await?),
            None => None,
        };
        let mut stream = resp.bytes_stream();
        let mut downloaded = 0u64;
        let mut all_bytes = Vec::new();
        let mut listening = true;
        loop {
            let chunk = tokio::select! {
                biased;
                change = cancel_rx.changed(), if listening => {
                    // A dropped sender has no more changes and must not starve the stream.
                    listening = change.is_ok();
                    if *cancel_rx.borrow() {return Err(cancelled());}
                    continue;
                }
                c = stream.next() => c,
            };
            let Some(chunk) = chunk else { break };
            let bytes = chunk
                .map_err(TransportError::from)
                .map_err(IntervalsError::from)?;
            if let Some((_, file)) = &mut file {
                file.write_all(&bytes).await?;
            } else {
                all_bytes.extend_from_slice(&bytes);
            }
            downloaded = downloaded.saturating_add(bytes.len() as u64);
            let _ = progress_tx.try_send(crate::DownloadProgress {
                bytes_downloaded: downloaded,
                total_bytes: total,
            });
            if *cancel_rx.borrow() {
                return Err(cancelled());
            }
        }
        if let (Some((pending, mut file)), Some(path)) = (file, output_path) {
            file.flush().await?;
            file.sync_all().await?;
            drop(file);
            if *cancel_rx.borrow() {
                return Err(cancelled());
            }
            pending.publish(&path).await?;
            Ok(Some(path.to_string_lossy().into_owned()))
        } else {
            Ok(Some(STANDARD.encode(&all_bytes)))
        }
    }

    pub(crate) async fn fetch_download_fit_file(
        &self,
        activity_id: &str,
        output_path: Option<std::path::PathBuf>,
    ) -> Result<Option<String>> {
        let url = format!("{}/api/v1/activity/{}/fit-file", self.base_url, activity_id);
        self.download_file(url, output_path).await
    }

    pub(crate) async fn fetch_download_gpx_file(
        &self,
        activity_id: &str,
        output_path: Option<std::path::PathBuf>,
    ) -> Result<Option<String>> {
        let url = format!("{}/api/v1/activity/{}/gpx-file", self.base_url, activity_id);
        self.download_file(url, output_path).await
    }
}
