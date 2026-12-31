use std::{fs, io::{self, Read, Write}, process::{Command, Stdio}};
use serde::{Deserialize, Serialize};

const MAX_MESSAGE: usize = 65_536;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request { #[serde(rename = "type")] kind: String, url: String }
#[derive(Serialize)]
struct InboxRequest<'a> { url: &'a str }
#[derive(Serialize)]
struct Reply { ok: bool, #[serde(skip_serializing_if = "Option::is_none")] error: Option<&'static str> }

fn validate(value: &str) -> bool {
    if value.len() > 16_384 || value.chars().any(char::is_control) { return false; }
    matches!(url::Url::parse(value), Ok(u) if matches!(u.scheme(), "http" | "https")
        && u.host_str().is_some() && u.username().is_empty() && u.password().is_none())
}

fn enqueue(body: &[u8]) -> Result<(), &'static str> {
    let req: Request = serde_json::from_slice(body).map_err(|_| "Invalid request")?;
    if req.kind != "download" || !validate(&req.url) { return Err("Only direct HTTP(S) links are accepted"); }
    let base = std::env::var_os("LOCALAPPDATA").ok_or("Local app data unavailable")?;
    let inbox = std::path::PathBuf::from(base).join("NCCFetch").join("inbox");
    fs::create_dir_all(&inbox).map_err(|_| "Could not open browser inbox")?;
    let app = std::env::current_exe().map_err(|_| "Application unavailable")?
        .with_file_name("nccfetch.exe");
    if !app.is_file() { return Err("NCCFetch executable must be next to the native host"); }
    // The GUI has a single-instance guard and polls this persisted inbox.
    Command::new(app).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn().map_err(|_| "Could not start NCCFetch")?;
    let id = uuid::Uuid::new_v4().to_string();
    let tmp = inbox.join(format!("{id}.tmp"));
    let dest = inbox.join(format!("{id}.json"));
    let payload = serde_json::to_vec(&InboxRequest { url: &req.url }).map_err(|_| "Could not encode request")?;
    let result = (|| -> io::Result<()> {
        let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(&payload)?;
        f.flush()?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, &dest)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
        return Err("Could not persist browser request");
    }
    Ok(())
}

fn reply(out: &mut impl Write, result: Result<(), &'static str>) -> io::Result<()> {
    let response = Reply { ok: result.is_ok(), error: result.err() };
    let body = serde_json::to_vec(&response).map_err(io::Error::other)?;
    out.write_all(&(body.len() as u32).to_le_bytes())?;
    out.write_all(&body)?;
    out.flush()
}

fn main() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    loop {
        let mut size = [0u8; 4];
        match input.read_exact(&mut size) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e),
        }
        let n = u32::from_le_bytes(size) as usize;
        if n == 0 || n > MAX_MESSAGE {
            return reply(&mut output, Err("Invalid native message length"));
        }
        let mut body = vec![0; n];
        input.read_exact(&mut body)?;
        reply(&mut output, enqueue(&body))?;
    }
}
