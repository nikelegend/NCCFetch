use std::{fs, io::{self, Read, Write}, process::{Command, Stdio}, thread, time::{Duration, Instant}};
use serde::{Deserialize, Serialize};

const MAX_MESSAGE: usize = 65_536;
const QUEUE_TIMEOUT: Duration = Duration::from_secs(8);
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request { #[serde(rename = "type")] kind: String, url: String }
#[derive(Serialize)]
struct InboxRequest<'a> { url: &'a str, ack: bool }
#[derive(Deserialize)]
struct Receipt { ok: bool }
#[derive(Serialize)]
struct Reply { ok: bool, #[serde(skip_serializing_if = "Option::is_none")] error: Option<&'static str> }

fn validate(value: &str) -> bool {
    if value.len() > 16_384 || value.chars().any(char::is_control) { return false; }
    matches!(url::Url::parse(value), Ok(u) if matches!(u.scheme(), "http" | "https")
        && u.host_str().is_some() && u.username().is_empty() && u.password().is_none())
}

fn wait_receipt(dest: &std::path::Path, timeout: Duration) -> Result<(), &'static str> {
    let ack = dest.with_extension("ack");
    let failed = dest.with_extension("failed");
    let deadline = Instant::now() + timeout;
    loop {
        if ack.is_file() {
            let result = fs::metadata(&ack).ok().filter(|m| m.len() <= 256)
                .and_then(|_| fs::read(&ack).ok())
                .and_then(|b| serde_json::from_slice::<Receipt>(&b).ok());
            let _ = fs::remove_file(&ack);
            return match result {
                Some(Receipt { ok: true }) => Ok(()),
                _ => Err("NCCFetch rejected or could not confirm the download"),
            };
        }
        if failed.is_file() { return Err("NCCFetch rejected the request"); }
        if Instant::now() >= deadline {
            // The browser resumes its original item on a timeout. Remove only
            // our own pending request if possible to limit duplicate transfers.
            // If the GUI was already accepting it, a duplicate is possible,
            // but the original download is never cancelled without a receipt.
            let _ = fs::remove_file(dest);
            return Err("NCCFetch did not confirm the download. Continue in the browser.");
        }
        thread::sleep(Duration::from_millis(65));
    }
}

fn enqueue(body: &[u8]) -> Result<(), &'static str> {
    let req: Request = serde_json::from_slice(body).map_err(|_| "Invalid request")?;
    if req.kind != "download" || !validate(&req.url) { return Err("Only direct HTTP(S) links are accepted"); }
    let base = std::env::var_os("LOCALAPPDATA").ok_or("Local app data unavailable")?;
    let inbox = std::path::PathBuf::from(base).join("NCCFetch").join("inbox");
    fs::create_dir_all(&inbox).map_err(|_| "Could not open browser inbox")?;
    let app = std::env::current_exe().map_err(|_| "Application unavailable")?.with_file_name("nccfetch.exe");
    if !app.is_file() { return Err("NCCFetch executable must be next to the native host"); }
    // The GUI has a single-instance guard and polls the persisted inbox.
    Command::new(app).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn().map_err(|_| "Could not start NCCFetch")?;
    let id = uuid::Uuid::new_v4().to_string();
    let tmp = inbox.join(format!("{id}.tmp"));
    let dest = inbox.join(format!("{id}.json"));
    let payload = serde_json::to_vec(&InboxRequest { url: &req.url, ack: true }).map_err(|_| "Could not encode request")?;
    let result = (|| -> io::Result<()> {
        let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(&payload)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, &dest)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
        return Err("Could not persist browser request");
    }
    wait_receipt(&dest, QUEUE_TIMEOUT)
}

fn reply(out: &mut impl Write, result: Result<(), &'static str>) -> io::Result<()> {
    let response = Reply { ok: result.is_ok(), error: result.err() };
    let body = serde_json::to_vec(&response).map_err(io::Error::other)?;
    out.write_all(&(body.len() as u32).to_le_bytes())?;
    out.write_all(&body)?;
    out.flush()
}

fn run_stream(input: &mut impl Read, output: &mut impl Write, mut enqueue_fn: impl FnMut(&[u8]) -> Result<(), &'static str>) -> io::Result<()> {
    loop {
        let mut size = [0u8; 4];
        match input.read_exact(&mut size) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e),
        }
        let n = u32::from_le_bytes(size) as usize;
        if n == 0 || n > MAX_MESSAGE {
            return reply(output, Err("Invalid native message length"));
        }
        let mut body = vec![0; n];
        input.read_exact(&mut body)?;
        reply(output, enqueue_fn(&body))?;
    }
}

fn main() -> io::Result<()> {
    run_stream(&mut io::stdin().lock(), &mut io::stdout().lock(), enqueue)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_receipt_is_required_and_timeout_removes_pending_request() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("test.json");
        fs::write(&dest, b"{}").unwrap();
        assert!(wait_receipt(&dest, Duration::ZERO).is_err());
        assert!(!dest.exists());
        fs::write(dest.with_extension("ack"), br#"{"ok":true}"#).unwrap();
        assert!(wait_receipt(&dest, Duration::ZERO).is_ok());
        assert!(!dest.with_extension("ack").exists());
        fs::write(dest.with_extension("ack"), br#"{"ok":false}"#).unwrap();
        assert!(wait_receipt(&dest, Duration::ZERO).is_err());
    }
    #[test]
    fn framing_emits_a_single_json_reply() {
        let body = br#"{"type":"download","url":"https://example.invalid/file.bin"}"#;
        let mut framed = Vec::new();
        framed.extend_from_slice(&(body.len() as u32).to_le_bytes());
        framed.extend_from_slice(body);
        let mut input = io::Cursor::new(framed);
        let mut output = Vec::new();
        run_stream(&mut input, &mut output, |bytes| {
            assert_eq!(bytes,body); Ok(())
        }).unwrap();
        let n=u32::from_le_bytes(output[..4].try_into().unwrap()) as usize;
        assert_eq!(output.len(), n+4);
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&output[4..]).unwrap()["ok"], true);
    }
    #[test]
    fn oversized_frame_is_rejected_without_enqueuing() {
        let mut input=io::Cursor::new(((MAX_MESSAGE+1) as u32).to_le_bytes());
        let mut output=Vec::new();
        run_stream(&mut input, &mut output, |_| panic!("must not enqueue")).unwrap();
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&output[4..]).unwrap()["ok"], false);
    }
}
