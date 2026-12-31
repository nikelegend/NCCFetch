use std::{fs, io::{self, Write}, path::Path};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    url: String,
    /// v0.4 native hosts wait until the GUI has durably queued the transfer.
    #[serde(default)]
    ack: bool,
}
#[derive(Serialize,Deserialize)]
struct Receipt { ok: bool }

fn validate_url(value: &str) -> bool {
    if value.len() > 16_384 || value.chars().any(char::is_control) { return false; }
    matches!(url::Url::parse(value), Ok(u) if matches!(u.scheme(), "http" | "https")
        && u.host_str().is_some() && u.username().is_empty() && u.password().is_none())
}

fn write_receipt(request_path: &Path, accepted: bool) -> io::Result<()> {
    let final_path = request_path.with_extension("ack");
    let temp_path = request_path.with_extension("ack.tmp");
    let bytes = serde_json::to_vec(&Receipt { ok: accepted }).map_err(io::Error::other)?;
    let result = (|| {
        let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&temp_path)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&temp_path, &final_path)
    })();
    if result.is_err() { let _ = fs::remove_file(&temp_path); }
    result
}

pub fn drain_inbox(
    settings_dir: &Path,
    manager: &crate::engine::DownloadManager,
    default_download_dir: &Path,
    connections: usize,
) -> Vec<String> {
    let inbox = settings_dir.join("inbox");
    let mut errors = Vec::new();
    let entries = match fs::read_dir(&inbox) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return errors,
        Err(_) => return vec!["Browser inbox could not be read.".into()],
    };
    for entry in entries.flatten().filter(|e| {
        let p = e.path();
        p.extension().and_then(|x| x.to_str()) == Some("json")
            && p.file_stem().and_then(|x| x.to_str())
                .is_some_and(|x| uuid::Uuid::parse_str(x).is_ok())
    }).take(64) {
        let path = entry.path();
        let request = if entry.file_type().is_ok_and(|t| t.is_file())
            && entry.metadata().is_ok_and(|m| m.len() <= 65_536) {
            fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Request>(&b).ok())
        } else { None };
        let wants_receipt = request.as_ref().is_some_and(|r| r.ack);
        let accepted = match request {
            Some(r) if validate_url(&r.url) => {
                // Only repeat an active, identical transfer. A completed or failed
                // history row must not swallow an intentional new browser download.
                let already_active = manager.items().iter().any(|x| x.url == r.url &&
                    matches!(x.status, crate::engine::Status::Queued | crate::engine::Status::Probing | crate::engine::Status::Downloading));
                already_active || manager.add(r.url, default_download_dir.to_path_buf(), connections).is_ok()
            },
            _ => false,
        };
        // Manager::add writes its durable job before returning success. Never
        // acknowledge a browser hand-off based on the inbox file alone.
        if wants_receipt && write_receipt(&path, accepted).is_err() {
            errors.push("Browser handoff receipt failed; the browser may keep its download.".into());
        }
        if accepted {
            if fs::remove_file(&path).is_err() && path.exists() {
                errors.push("Browser inbox: processed request could not be removed.".into());
            }
        } else {
            if fs::rename(&path, path.with_extension("failed")).is_err() && path.exists() {
                errors.push("Browser inbox: invalid or rejected request; could not quarantine it.".into());
            } else {
                errors.push("Browser download could not be added; request was quarantined.".into());
            }
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipt_only_after_queue_acceptance_and_invalid_url_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = dir.path().join("inbox");
        let downloads = dir.path().join("files");
        fs::create_dir_all(&inbox).unwrap();
        let good = inbox.join(format!("{}.json", uuid::Uuid::new_v4()));
        let bad = inbox.join(format!("{}.json", uuid::Uuid::new_v4()));
        fs::write(&good, br#"{"url":"http://127.0.0.1:1/test.bin","ack":true}"#).unwrap();
        fs::write(&bad, br#"{"url":"file:///C:/test.bin","ack":true}"#).unwrap();
        assert!(!good.with_extension("ack").exists());
        let manager = crate::engine::DownloadManager::new(dir.path().to_path_buf()).unwrap();
        let errors = drain_inbox(dir.path(), &manager, &downloads, 4);
        assert!(!errors.is_empty());
        assert_eq!(manager.items().len(),1);
        assert_eq!(manager.items()[0].url,"http://127.0.0.1:1/test.bin");
        assert!(serde_json::from_slice::<Receipt>(&fs::read(good.with_extension("ack")).unwrap()).unwrap().ok);
        assert!(!serde_json::from_slice::<Receipt>(&fs::read(bad.with_extension("ack")).unwrap()).unwrap().ok);
        assert!(!good.exists());
        assert!(bad.with_extension("failed").exists());
        manager.shutdown();
    }
}
