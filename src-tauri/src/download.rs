//! Downloads macbar's standard model. This is the only code that uses the
//! internet, and it can only fetch the one file described here.

use crate::storage;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// A connection is replaced after this long. Nothing is lost, because each one
/// carries on from the last byte saved. It also means a stalled one can't hang.
const BODY_TIMEOUT: Duration = Duration::from_secs(120);
/// Tries in a row that bring no new data before giving up.
const MAX_TRIES: u32 = 8;
const MAX_WAIT: Duration = Duration::from_secs(30);
/// Left free, so the download can't fill the disk.
const SPARE_BYTES: u64 = 1024 * 1024 * 1024;

pub struct ModelFile {
    pub file_name: &'static str,
    /// Names one exact version, so the file can't change later.
    pub url: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

/// The model macbar sets up by itself. Apache 2.0 license.
pub const STANDARD_MODEL: ModelFile = ModelFile {
    file_name: "Qwen3-4B-Q4_K_M.gguf",
    url: "https://huggingface.co/Qwen/Qwen3-4B-GGUF/resolve/bc640142c66e1fdd12af0bd68f40445458f3869b/Qwen3-4B-Q4_K_M.gguf",
    size: 2_497_280_256,
    sha256: "7485fe6f11af29433bc51cab58009521f205840f5b4ae3a32fa7f92e8534fdf5",
};

pub enum Progress {
    Received(u64),
    Checking,
}

/// Why `fetch` ended without a model.
#[derive(Debug, PartialEq, Eq)]
pub enum Stopped {
    /// It was asked to stop. What has arrived is kept for next time.
    Asked,
    Failed(String),
}

impl Stopped {
    fn file(e: io::Error) -> Self {
        Self::Failed(format!("The AI model couldn't be saved: {e}"))
    }
}

/// Returns the checked model file, downloading whatever is still missing.
/// `report` returns false to stop.
pub fn fetch(
    model: &ModelFile,
    folder: &Path,
    report: &dyn Fn(Progress) -> bool,
) -> Result<PathBuf, Stopped> {
    fetch_with(&https_agent(), model, folder, report)
}

fn https_agent() -> ureq::Agent {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .https_only(true)
        .tls_config(tls)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_recv_response(Some(CONNECT_TIMEOUT))
        .timeout_recv_body(Some(BODY_TIMEOUT))
        .user_agent("macbar")
        .build()
        .into()
}

fn fetch_with(
    agent: &ureq::Agent,
    model: &ModelFile,
    folder: &Path,
    report: &dyn Fn(Progress) -> bool,
) -> Result<PathBuf, Stopped> {
    fs::create_dir_all(folder).map_err(Stopped::file)?;
    let finished = folder.join(model.file_name);
    if fs::metadata(&finished).is_ok_and(|m| m.is_file() && m.len() == model.size)
        && is_genuine(&finished, model, report)?
    {
        return Ok(finished);
    }

    let partial = folder.join(format!("{}.part", model.file_name));
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&partial)
        .map_err(Stopped::file)?;
    if file.metadata().map_err(Stopped::file)?.len() > model.size {
        file.set_len(0).map_err(Stopped::file)?;
    }
    download(agent, model, folder, &mut file, report)?;

    if !is_genuine(&partial, model, report)? {
        // Start again from nothing next time.
        file.set_len(0).map_err(Stopped::file)?;
        return Err(Stopped::Failed(
            "The downloaded AI model was damaged, so macbar won't use it. Try again.".to_string(),
        ));
    }
    file.sync_all().map_err(Stopped::file)?;
    drop(file);
    storage::replace_own_file(&partial, &finished).map_err(Stopped::file)?;
    Ok(finished)
}

/// Adds to `file` until it's complete, reconnecting as needed.
fn download(
    agent: &ureq::Agent,
    model: &ModelFile,
    folder: &Path,
    file: &mut File,
    report: &dyn Fn(Progress) -> bool,
) -> Result<(), Stopped> {
    let mut received = file.seek(SeekFrom::End(0)).map_err(Stopped::file)?;
    let needed = model.size - received;
    if free_space(folder).is_some_and(|free| free < needed + SPARE_BYTES) {
        let gb = (needed + SPARE_BYTES).div_ceil(1_000_000_000);
        return Err(Stopped::Failed(format!(
            "There isn't enough room for the AI model. Free up about {gb} GB, then try again."
        )));
    }

    let mut tries = 0;
    while received < model.size {
        let before = received;
        if !report(Progress::Received(received)) {
            return Err(Stopped::Asked);
        }
        let problem = match receive(agent, model, file, &mut received, report) {
            Ok(()) => "the connection closed early".to_string(),
            Err(Interrupted::Connection(e)) => e,
            Err(Interrupted::Stopped(stopped)) => return Err(stopped),
        };
        if received > before {
            tries = 0;
            continue;
        }
        tries += 1;
        if tries == MAX_TRIES {
            return Err(Stopped::Failed(format!(
                "The AI model couldn't be downloaded. Check your internet connection, then try again. ({problem})"
            )));
        }
        // Waits a little longer each time, but still stops promptly.
        let wait = Duration::from_millis(500 << tries).min(MAX_WAIT);
        for _ in 0..wait.as_millis() / 250 {
            if !report(Progress::Received(received)) {
                return Err(Stopped::Asked);
            }
            thread::sleep(Duration::from_millis(250));
        }
    }
    Ok(())
}

enum Interrupted {
    /// Worth another try.
    Connection(String),
    Stopped(Stopped),
}

/// Makes one connection and saves what arrives.
fn receive(
    agent: &ureq::Agent,
    model: &ModelFile,
    file: &mut File,
    received: &mut u64,
    report: &dyn Fn(Progress) -> bool,
) -> Result<(), Interrupted> {
    let connection = |e: &dyn std::fmt::Display| Interrupted::Connection(e.to_string());
    let saving = |e| Interrupted::Stopped(Stopped::file(e));

    let mut request = agent.get(model.url);
    if *received > 0 {
        request = request.header("Range", format!("bytes={received}-"));
    }
    let reply = request.call().map_err(|e| connection(&e))?;
    if *received > 0 {
        let expected = format!("bytes {received}-");
        let continues = reply.status() == 206
            && reply
                .headers()
                .get("content-range")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.starts_with(&expected));
        if !continues {
            // The server is sending the file from the start.
            file.set_len(0).map_err(saving)?;
            file.rewind().map_err(saving)?;
            *received = 0;
            if reply.status() != 200 {
                return Err(Interrupted::Connection("unexpected reply".to_string()));
            }
        }
    }

    // Never saves more than the expected size, whatever the server sends.
    let mut body = reply.into_body().into_reader().take(model.size - *received);
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let count = body.read(&mut buffer).map_err(|e| connection(&e))?;
        if count == 0 {
            return Ok(());
        }
        file.write_all(&buffer[..count]).map_err(saving)?;
        *received += count as u64;
        if !report(Progress::Received(*received)) {
            return Err(Interrupted::Stopped(Stopped::Asked));
        }
    }
}

/// Whether the file is exactly the published one.
fn is_genuine(
    path: &Path,
    model: &ModelFile,
    report: &dyn Fn(Progress) -> bool,
) -> Result<bool, Stopped> {
    let mut file = File::open(path).map_err(Stopped::file)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        if !report(Progress::Checking) {
            return Err(Stopped::Asked);
        }
        let count = file.read(&mut buffer).map_err(Stopped::file)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    let found: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok(found == model.sha256)
}

/// Returns None if Windows can't say.
fn free_space(folder: &Path) -> Option<u64> {
    let wide: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: `wide` ends with a zero and, like `free`, outlives the call. The
    // two values macbar doesn't need may be null.
    let worked = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &raw mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (worked != 0).then_some(free)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::cell::Cell;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    /// How the stand-in server answers.
    #[derive(Clone, Copy, PartialEq)]
    enum Behavior {
        Normal,
        /// Closes the connection after this many bytes.
        CutsOff(usize),
        IgnoresRange,
        Refuses,
    }

    fn content() -> Vec<u8> {
        let mut bytes = b"GGUF".to_vec();
        bytes.extend((0..700_000u32).map(|i| (i % 251) as u8));
        bytes
    }

    /// Serves `sent` on this PC. Returns the file details, as if `real` were
    /// the published file, and the Range header of each request.
    fn serve(
        sent: Vec<u8>,
        real: &[u8],
        behavior: Behavior,
    ) -> (ModelFile, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/model.gguf", listener.local_addr().unwrap());
        let ranges = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&ranges);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut range = String::new();
                for line in BufReader::new(stream.try_clone().unwrap()).lines() {
                    let line = line.unwrap().to_ascii_lowercase();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(value) = line.strip_prefix("range: ") {
                        range = value.to_string();
                    }
                }
                seen.lock().unwrap().push(range.clone());
                let from = match behavior {
                    Behavior::IgnoresRange => 0,
                    _ => range
                        .trim_start_matches("bytes=")
                        .trim_end_matches('-')
                        .parse()
                        .unwrap_or(0),
                };
                let status = match (behavior, from) {
                    (Behavior::Refuses, _) => "503 Busy".to_string(),
                    (_, 0) => "200 OK".to_string(),
                    _ => format!(
                        "206 Partial\r\nContent-Range: bytes {from}-{}/{}",
                        sent.len() - 1,
                        sent.len()
                    ),
                };
                let body = &sent[from..];
                let shown = match behavior {
                    Behavior::CutsOff(count) => &body[..count.min(body.len())],
                    Behavior::Refuses => &[],
                    _ => body,
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    if behavior == Behavior::Refuses {
                        0
                    } else {
                        body.len()
                    }
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(shown);
            }
        });
        let sha256: String = Sha256::digest(real)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let model = ModelFile {
            file_name: "model.gguf",
            url: url.leak(),
            size: real.len() as u64,
            sha256: sha256.leak(),
        };
        (model, ranges)
    }

    fn plain_agent() -> ureq::Agent {
        ureq::Agent::config_builder().proxy(None).build().into()
    }

    #[test]
    fn a_whole_file_is_downloaded_and_then_reused() {
        let temp = tempfile::tempdir().unwrap();
        let (model, requests) = serve(content(), &content(), Behavior::Normal);
        let folder = temp.path().join("models");
        let largest = Cell::new(0);
        let report = |p: Progress| {
            if let Progress::Received(n) = p {
                assert!(n >= largest.get());
                largest.set(n);
            }
            true
        };
        let path = fetch_with(&plain_agent(), &model, &folder, &report).unwrap();
        assert_eq!(fs::read(&path).unwrap(), content());
        assert_eq!(largest.get(), model.size);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);

        fetch_with(&plain_agent(), &model, &folder, &|_| true).unwrap();
        assert_eq!(requests.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_broken_connection_carries_on_where_it_stopped() {
        let temp = tempfile::tempdir().unwrap();
        let (model, requests) = serve(content(), &content(), Behavior::CutsOff(300_000));
        let path = fetch_with(&plain_agent(), &model, temp.path(), &|_| true).unwrap();
        assert_eq!(fs::read(path).unwrap(), content());
        let requests = requests.lock().unwrap();
        assert_eq!(requests[0], "");
        assert!(requests.len() >= 3);
        assert!(requests[1..].iter().all(|r| r.starts_with("bytes=")));
    }

    #[test]
    fn stopping_keeps_what_arrived() {
        let temp = tempfile::tempdir().unwrap();
        let (model, requests) = serve(content(), &content(), Behavior::Normal);
        let stop = |p: Progress| !matches!(p, Progress::Received(n) if n > 0);
        let result = fetch_with(&plain_agent(), &model, temp.path(), &stop);
        assert_eq!(result, Err(Stopped::Asked));
        let kept = fs::metadata(temp.path().join("model.gguf.part"))
            .unwrap()
            .len();
        assert!(kept > 0 && kept < model.size);
        assert!(!temp.path().join("model.gguf").exists());

        let path = fetch_with(&plain_agent(), &model, temp.path(), &|_| true).unwrap();
        assert_eq!(fs::read(path).unwrap(), content());
        assert_eq!(requests.lock().unwrap()[1], format!("bytes={kept}-"));
    }

    #[test]
    fn a_server_that_starts_over_is_handled() {
        let temp = tempfile::tempdir().unwrap();
        let (model, _) = serve(content(), &content(), Behavior::IgnoresRange);
        fs::write(temp.path().join("model.gguf.part"), b"GGUF123").unwrap();
        let path = fetch_with(&plain_agent(), &model, temp.path(), &|_| true).unwrap();
        assert_eq!(fs::read(path).unwrap(), content());
    }

    #[test]
    fn a_file_that_is_not_the_published_one_is_never_used() {
        let temp = tempfile::tempdir().unwrap();
        let mut changed = content();
        changed[5000] ^= 1;
        let (model, _) = serve(changed, &content(), Behavior::Normal);
        let result = fetch_with(&plain_agent(), &model, temp.path(), &|_| true);
        assert!(matches!(result, Err(Stopped::Failed(m)) if m.contains("damaged")));
        assert!(!temp.path().join("model.gguf").exists());
        let partial = fs::metadata(temp.path().join("model.gguf.part")).unwrap();
        assert_eq!(partial.len(), 0);
    }

    #[test]
    fn a_damaged_finished_file_is_replaced() {
        let temp = tempfile::tempdir().unwrap();
        let (model, _) = serve(content(), &content(), Behavior::Normal);
        fs::write(temp.path().join("model.gguf"), vec![0; content().len()]).unwrap();
        let path = fetch_with(&plain_agent(), &model, temp.path(), &|_| true).unwrap();
        assert_eq!(fs::read(path).unwrap(), content());
    }

    #[test]
    fn waiting_to_reconnect_can_be_stopped() {
        let temp = tempfile::tempdir().unwrap();
        let (model, requests) = serve(content(), &content(), Behavior::Refuses);
        let calls = Cell::new(0);
        let report = |_: Progress| {
            calls.set(calls.get() + 1);
            calls.get() < 4
        };
        let result = fetch_with(&plain_agent(), &model, temp.path(), &report);
        assert_eq!(result, Err(Stopped::Asked));
        assert_eq!(requests.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_file_too_big_for_the_disk_is_refused_first() {
        let temp = tempfile::tempdir().unwrap();
        let (mut model, requests) = serve(content(), &content(), Behavior::Normal);
        model.size = u64::MAX / 4;
        let result = fetch_with(&plain_agent(), &model, temp.path(), &|_| true);
        assert!(matches!(result, Err(Stopped::Failed(m)) if m.contains("enough room")));
        assert!(requests.lock().unwrap().is_empty());
    }

    #[test]
    fn only_secure_addresses_are_used() {
        let temp = tempfile::tempdir().unwrap();
        let (model, requests) = serve(content(), &content(), Behavior::Normal);
        let calls = Cell::new(0);
        let report = |_: Progress| {
            calls.set(calls.get() + 1);
            calls.get() < 3
        };
        assert!(fetch(&model, temp.path(), &report).is_err());
        assert!(requests.lock().unwrap().is_empty());
        assert!(STANDARD_MODEL.url.starts_with("https://"));
    }

    /// Fetches the first part of the real model, then stops.
    #[test]
    #[ignore = "needs the internet"]
    fn real_download_starts_and_resumes() {
        let temp = tempfile::tempdir().unwrap();
        let partial = temp.path().join("Qwen3-4B-Q4_K_M.gguf.part");
        for goal in [1_000_000, 2_000_000] {
            let enough = |p: Progress| !matches!(p, Progress::Received(n) if n > goal);
            let result = fetch(&STANDARD_MODEL, temp.path(), &enough);
            assert_eq!(result, Err(Stopped::Asked));
        }
        let bytes = fs::read(&partial).unwrap();
        assert_eq!(&bytes[..4], b"GGUF");
        if let Some(local) = std::env::var_os("MACBAR_TEST_MODEL") {
            let mut start = vec![0; bytes.len()];
            File::open(local).unwrap().read_exact(&mut start).unwrap();
            assert!(bytes == start, "the resumed download doesn't match");
        }
    }
}
