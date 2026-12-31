use std::{fs, path::Path};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request { url: String }

fn validate_url(value: &str) -> bool {
    if value.len() > 16_384 || value.chars().any(char::is_control) { return false; }
    matches!(url::Url::parse(value), Ok(u) if matches!(u.scheme(), "http" | "https")
        && u.host_str().is_some() && u.username().is_empty() && u.password().is_none())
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
        let accepted = match request {
            Some(r) if validate_url(&r.url) => {
                if manager.items().iter().any(|x| x.url == r.url) {
                    true
                } else {
                    manager.add(r.url, default_download_dir.to_path_buf(), connections).is_ok()
                }
            }
            _ => false,
        };
        if accepted {
            if fs::remove_file(&path).is_err() {
                errors.push("Browser inbox: processed request could not be removed.".into());
            }
        } else {
            if fs::rename(&path, path.with_extension("failed")).is_err() {
                errors.push("Browser inbox: invalid or rejected request; could not quarantine it.".into());
            } else {
                errors.push("Browser download could not be added; request was quarantined.".into());
            }
        }
    }
    errors
}
