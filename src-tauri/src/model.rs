//! Runs the AI model with llama.cpp's server program, on this PC only.
//!
//! The model file is the single setting. If there is none, macbar downloads its
//! standard model and saves that. Everything else here is fixed, and
//! nothing outside this file decides how the server is started.

use crate::download::{self, ModelFile, Progress, Stopped};
use crate::folders::display_path;
use crate::storage;
use crate::{organize, requests};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::Read;
use std::net::{Ipv4Addr, TcpListener};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

const START_TIMEOUT: Duration = Duration::from_secs(120);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Shared by the two sets of instructions, half each.
const CONTEXT_TOKENS: u32 = 6144;
const MAX_ANSWER_TOKENS: u32 = 250;
/// Six threads were as fast as ten on a 10-core Snapdragon X Plus, and leave
/// room for other programs.
const MAX_THREADS: usize = 6;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    model: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Status {
    Downloading { received: u64, total: u64 },
    Checking,
    Paused { received: u64, total: u64 },
    Starting,
    Ready,
    Failed { message: String },
}

#[derive(Debug, Serialize)]
pub struct ModelView {
    name: Option<String>,
    /// False if the user chose a model of their own.
    standard: bool,
    status: Status,
}

pub struct ModelManager {
    settings_file: PathBuf,
    models_folder: PathBuf,
    standard_model: ModelFile,
    /// Held while downloading, so two downloads never write to the same file.
    downloading: Mutex<()>,
    inner: Mutex<Inner>,
}

struct Inner {
    model: Option<PathBuf>,
    status: Status,
    server: Option<Server>,
    /// Goes up with each start, so an older, slower start can't overwrite a
    /// newer one.
    generation: u64,
}

impl ModelManager {
    pub fn load(
        settings_file: PathBuf,
        models_folder: PathBuf,
        standard_model: ModelFile,
    ) -> Arc<Self> {
        // Without a readable setting, macbar sets up its standard model.
        let model = storage::read_json::<Settings>(&settings_file)
            .unwrap_or_default()
            .model;
        Arc::new(Self {
            settings_file,
            models_folder,
            standard_model,
            downloading: Mutex::new(()),
            inner: Mutex::new(Inner {
                model,
                status: Status::Starting,
                server: None,
                generation: 0,
            }),
        })
    }

    pub fn view(&self) -> ModelView {
        let mut inner = self.lock();
        let stopped = inner.server.as_mut().is_some_and(|s| !s.is_running());
        if inner.status == Status::Ready && stopped {
            inner.server = None;
            inner.status = failed("The model stopped unexpectedly. Start it again in settings.");
        }
        ModelView {
            name: inner
                .model
                .as_ref()
                .and_then(|m| m.file_name())
                .map(|n| n.to_string_lossy().into_owned()),
            standard: inner.model.as_ref().is_none_or(|m| self.is_standard(m)),
            status: inner.status.clone(),
        }
    }

    /// A connection to the model, if it is ready to answer.
    pub fn client(&self) -> Result<Client, String> {
        let inner = self.lock();
        match (&inner.status, &inner.server) {
            (Status::Ready, Some(server)) => Ok(server.client()),
            (Status::Starting, _) => {
                Err("The model is still starting. Try again soon.".to_string())
            }
            (Status::Downloading { .. } | Status::Checking, _) => {
                Err("The AI model is still being set up. Try again soon.".to_string())
            }
            _ => Err("The AI model isn't running. Check it in settings.".to_string()),
        }
    }

    fn is_standard(&self, model: &Path) -> bool {
        // Saved paths are real paths, which start with \\?\.
        display_path(model) == display_path(&self.standard_path())
    }

    fn standard_path(&self) -> PathBuf {
        let folder = &self.models_folder;
        fs::canonicalize(folder)
            .unwrap_or_else(|_| folder.clone())
            .join(self.standard_model.file_name)
    }

    /// Gets a model running when macbar opens: the saved one, or else the
    /// standard one.
    pub fn launch(self: &Arc<Self>) {
        let saved = self.lock().model.clone();
        match saved {
            Some(model) if model.exists() || !self.is_standard(&model) => self.start(),
            _ => self.set_up_standard(),
        }
    }

    /// Downloads the standard model if needed, saves it as the setting and
    /// starts it. Runs in the background and carries on a paused download.
    pub fn set_up_standard(self: &Arc<Self>) {
        let generation = {
            let mut inner = self.lock();
            inner.generation += 1;
            inner.server = None;
            inner.status = Status::Checking;
            inner.generation
        };
        let manager = Arc::clone(self);
        thread::spawn(move || {
            let one_at_a_time = manager
                .downloading
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let total = manager.standard_model.size;
            let report = |progress: Progress| {
                let mut inner = manager.lock();
                if inner.generation != generation {
                    return false;
                }
                inner.status = match progress {
                    Progress::Received(received) => Status::Downloading { received, total },
                    Progress::Checking => Status::Checking,
                };
                true
            };
            let result = download::fetch(&manager.standard_model, &manager.models_folder, &report);
            drop(one_at_a_time);
            let result = match result {
                Ok(path) => manager.save_and_start(&path, Some(generation)),
                Err(Stopped::Failed(message)) => Err(message),
                Err(Stopped::Asked) => return,
            };
            if let Err(message) = result {
                let mut inner = manager.lock();
                if inner.generation == generation {
                    inner.status = Status::Failed { message };
                }
            }
        });
    }

    /// Stops the download but keeps what has arrived.
    pub fn pause(&self) {
        let mut inner = self.lock();
        let total = self.standard_model.size;
        let received = match inner.status {
            Status::Downloading { received, .. } => received,
            Status::Checking => total,
            _ => return,
        };
        inner.generation += 1;
        inner.status = Status::Paused { received, total };
    }

    /// Checks and saves the chosen model, then starts it.
    pub fn choose(self: &Arc<Self>, path: &Path) -> Result<(), String> {
        self.save_and_start(path, None)
    }

    /// With a generation, does nothing if something newer has happened since.
    fn save_and_start(
        self: &Arc<Self>,
        path: &Path,
        generation: Option<u64>,
    ) -> Result<(), String> {
        let model = check_model_file(path)?;
        {
            let mut inner = self.lock();
            if generation.is_some_and(|g| g != inner.generation) {
                return Ok(());
            }
            let settings = Settings {
                model: Some(model.clone()),
            };
            storage::write_json(&self.settings_file, &settings)
                .map_err(|e| format!("Your model setting couldn't be saved: {e}"))?;
            inner.model = Some(model);
        }
        self.start();
        Ok(())
    }

    /// Starts the saved model in the background, if there is one.
    pub fn start(self: &Arc<Self>) {
        let (model, generation) = {
            let mut inner = self.lock();
            let Some(model) = inner.model.clone() else {
                return;
            };
            inner.generation += 1;
            // Stops the old model first, so two never share the memory.
            inner.server = None;
            inner.status = Status::Starting;
            (model, inner.generation)
        };
        let manager = Arc::clone(self);
        thread::spawn(move || {
            let result = manager.run_start(&model, generation);
            let mut inner = manager.lock();
            if inner.generation != generation {
                return;
            }
            inner.status = match result {
                Ok(()) => Status::Ready,
                Err(message) => {
                    inner.server = None;
                    Status::Failed { message }
                }
            };
            drop(inner);
            // Searching works now. Load the organizing instructions too, so
            // the first organizing request is just as quick.
            if let Ok(client) = manager.client() {
                let _ = client.read_task("Request: create a folder called Photos");
            }
        });
    }

    fn run_start(&self, model: &Path, generation: u64) -> Result<(), String> {
        let model = check_model_file(model)?;
        let server = Server::start(&find_server_program()?, &model)?;
        let client = server.client();
        {
            let mut inner = self.lock();
            if inner.generation != generation {
                return Ok(());
            }
            inner.server = Some(server);
        }
        client.wait_until_ready(|| {
            let mut inner = self.lock();
            inner.generation == generation && inner.server.as_mut().is_some_and(Server::is_running)
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn failed(message: &str) -> Status {
    Status::Failed {
        message: message.to_string(),
    }
}

/// Resolves the path and confirms it really is a GGUF model file.
fn check_model_file(path: &Path) -> Result<PathBuf, String> {
    let real =
        fs::canonicalize(path).map_err(|e| format!("The model file can't be opened: {e}"))?;
    let mut magic = [0u8; 4];
    let is_gguf = real.is_file()
        && File::open(&real)
            .and_then(|mut file| file.read_exact(&mut magic))
            .is_ok()
        && &magic == b"GGUF";
    if is_gguf {
        Ok(real)
    } else {
        Err("That isn't a model file macbar can use. Choose a .gguf file.".to_string())
    }
}

/// The server program has a fixed location. It is never a setting, so nothing
/// can point the app at a different program to run.
fn find_server_program() -> Result<PathBuf, String> {
    let mut places = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        places.push(exe.with_file_name("llama.cpp"));
    }
    if cfg!(debug_assertions) {
        let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        places.push(project.join("llama.cpp").join("b13368"));
    }
    places
        .iter()
        .map(|folder| folder.join("llama-server.exe"))
        .find(|program| program.is_file())
        .ok_or_else(|| "llama.cpp isn't installed with macbar.".to_string())
}

/// A running model server. Dropping it stops the program.
struct Server {
    child: Child,
    /// Windows ends the server when this closes, even if macbar crashes.
    _job: OwnedHandle,
    port: u16,
    key: String,
}

impl Server {
    fn start(program: &Path, model: &Path) -> Result<Self, String> {
        let port = free_port().map_err(|e| format!("No local port is available: {e}"))?;
        let key = random_key()?;
        let mut child = server_command(program, model, port, &key)
            .spawn()
            .map_err(|e| format!("llama.cpp couldn't be started: {e}"))?;
        match end_with_this_app(&child) {
            Ok(job) => Ok(Self {
                child,
                _job: job,
                port,
                key,
            }),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(format!("llama.cpp couldn't be started safely: {e}"))
            }
        }
    }

    fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn client(&self) -> Client {
        Client {
            agent: ureq::Agent::config_builder()
                .timeout_global(Some(REQUEST_TIMEOUT))
                // Requests must go straight to this PC, never through a proxy
                // or on to another address.
                .proxy(None)
                .max_redirects(0)
                .build()
                .into(),
            base_url: format!("http://127.0.0.1:{}", self.port),
            authorization: format!("Bearer {}", self.key),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn server_command(program: &Path, model: &Path, port: u16, key: &str) -> Command {
    let threads = thread::available_parallelism().map_or(4, |n| n.get().min(MAX_THREADS));
    let mut command = Command::new(program);
    // llama.cpp also reads options from LLAMA_ variables, including one that
    // turns on built-in tools. Ignore any that are set on this PC.
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("LLAMA_")
        {
            command.env_remove(name);
        }
    }
    command
        .arg("--model")
        .arg(display_path(model))
        .args(["--host", "127.0.0.1"])
        .args(["--port", &port.to_string()])
        .args(["--ctx-size", &CONTEXT_TOKENS.to_string()])
        .args(["--threads", &threads.to_string()])
        // One slot for each set of instructions, so both stay loaded and
        // switching between finding and organizing is quick.
        .args(["--parallel", "2", "--no-kv-unified"])
        .args(["--cache-ram", "0"])
        .args(["--offline", "--no-ui", "--no-slots"])
        // Not an argument, because other programs can read those.
        .env("LLAMA_API_KEY", key)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    command
}

fn free_port() -> std::io::Result<u16> {
    Ok(TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
        .local_addr()?
        .port())
}

fn random_key() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| format!("A private key couldn't be made: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Ties the child to a Windows job object that ends it when the job closes.
fn end_with_this_app(child: &Child) -> std::io::Result<OwnedHandle> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

    // SAFETY: the handle returned by CreateJobObjectW is checked and then owned
    // by `job`. `limits` outlives the call that reads it and its size is exact.
    // `child` keeps its process handle open for the whole function.
    unsafe {
        let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(handle);
        let configured = SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        );
        if configured == 0
            || AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }
}

#[derive(Clone)]
pub struct Client {
    agent: ureq::Agent,
    base_url: String,
    authorization: String,
}

impl Client {
    /// Waits for the model to load, then sends a first request. That proves
    /// it works, and gets the instructions loaded so later requests are faster.
    fn wait_until_ready(&self, mut still_running: impl FnMut() -> bool) -> Result<(), String> {
        let started = Instant::now();
        while self
            .agent
            .get(format!("{}/health", self.base_url))
            .call()
            .is_err()
        {
            if !still_running() {
                return Err(
                    "The model couldn't start. The file may be damaged, or there may not be enough free memory."
                        .to_string(),
                );
            }
            if started.elapsed() > START_TIMEOUT {
                return Err("The model took too long to start.".to_string());
            }
            thread::sleep(Duration::from_millis(250));
        }
        self.fill_in_filters("Request: photos")?;
        Ok(())
    }

    /// Asks the model to fill in the search filters. llama.cpp only lets it
    /// write JSON in the shape of `answer_schema`.
    pub fn fill_in_filters(&self, request: &str) -> Result<String, String> {
        self.complete(
            0,
            requests::conversation(request),
            requests::answer_schema(),
        )
    }

    /// Asks the model what an organizing request wants. Its answer is only
    /// words from the request, never a path.
    pub fn read_task(&self, request: &str) -> Result<String, String> {
        self.complete(
            1,
            organize::conversation(request),
            organize::answer_schema(),
        )
    }

    fn complete(&self, slot: u32, messages: Value, schema: Value) -> Result<String, String> {
        let body = json!({
            "messages": messages,
            "max_tokens": MAX_ANSWER_TOKENS,
            "temperature": 0,
            "id_slot": slot,
            "chat_template_kwargs": { "enable_thinking": false },
            "response_format": {
                "type": "json_schema",
                "json_schema": { "name": "answer", "strict": true, "schema": schema },
            },
        });
        let error = |e: ureq::Error| format!("The model didn't answer: {e}");
        let reply: Value = self
            .agent
            .post(format!("{}/v1/chat/completions", self.base_url))
            .header("Authorization", &self.authorization)
            .send_json(body)
            .map_err(error)?
            .body_mut()
            .read_json()
            .map_err(error)?;
        reply["choices"][0]["message"]["content"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| "The model's answer couldn't be read.".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn only_real_gguf_files_are_accepted() {
        let temp = tempfile::tempdir().unwrap();
        let (good, fake, tiny) = (
            temp.path().join("good.gguf"),
            temp.path().join("fake.gguf"),
            temp.path().join("tiny.gguf"),
        );
        fs::write(&good, b"GGUF and more").unwrap();
        fs::write(&fake, b"MZ this is a program").unwrap();
        fs::write(&tiny, b"GG").unwrap();
        assert!(check_model_file(&good).is_ok());
        assert!(check_model_file(&fake).is_err());
        assert!(check_model_file(&tiny).is_err());
        assert!(check_model_file(temp.path()).is_err());
        assert!(check_model_file(&temp.path().join("missing.gguf")).is_err());
    }

    #[test]
    fn a_rejected_model_does_not_replace_the_setting() {
        let temp = tempfile::tempdir().unwrap();
        let settings = temp.path().join("settings.json");
        let fake = temp.path().join("fake.gguf");
        fs::write(&fake, b"nope").unwrap();
        let manager = manager(temp.path());
        assert!(manager.choose(&fake).is_err());
        assert!(!settings.exists());
        assert!(manager.view().name.is_none());
    }

    #[test]
    fn damaged_settings_fall_back_to_the_standard_model() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("settings.json"), "not json").unwrap();
        let view = manager(temp.path()).view();
        assert!(view.name.is_none());
        assert!(view.standard);
    }

    const CONTENT: &[u8] = b"GGUF stand-in";

    /// Its standard model has an address that can't be reached.
    fn manager(folder: &Path) -> Arc<ModelManager> {
        let model = ModelFile {
            file_name: "standard.gguf",
            url: "https://127.0.0.1:1/standard.gguf",
            size: CONTENT.len() as u64,
            // The SHA-256 of CONTENT.
            sha256: "5c3c7582af0fd49eaeb426220c1a0e36137c7c83dbe28153af75d115313bf8be",
        };
        ModelManager::load(folder.join("settings.json"), folder.join("models"), model)
    }

    fn wait_for(manager: &ModelManager, wanted: impl Fn(&Status) -> bool) {
        let started = Instant::now();
        while !wanted(&manager.view().status) {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "{:?}",
                manager.view()
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn the_standard_model_is_saved_and_remembered() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("models")).unwrap();
        fs::write(temp.path().join("models/standard.gguf"), CONTENT).unwrap();
        let first = manager(temp.path());
        assert!(first.view().name.is_none());
        first.launch();
        wait_for(&first, |_| temp.path().join("settings.json").exists());

        let view = manager(temp.path()).view();
        assert_eq!(view.name.as_deref(), Some("standard.gguf"));
        assert!(view.standard);
    }

    #[test]
    fn a_first_launch_downloads_and_can_be_paused() {
        let temp = tempfile::tempdir().unwrap();
        let manager = manager(temp.path());
        manager.launch();
        wait_for(&manager, |s| matches!(s, Status::Downloading { .. }));
        assert!(manager.client().is_err());
        manager.pause();
        let paused = Status::Paused {
            received: 0,
            total: CONTENT.len() as u64,
        };
        assert_eq!(manager.view().status, paused);
        // The old download must not change the status after this.
        thread::sleep(Duration::from_millis(600));
        assert_eq!(manager.view().status, paused);
        manager.set_up_standard();
        wait_for(&manager, |s| matches!(s, Status::Downloading { .. }));
        manager.pause();
    }

    #[test]
    fn a_missing_model_of_your_own_is_reported_not_replaced() {
        let temp = tempfile::tempdir().unwrap();
        let gone = temp.path().join("mine.gguf");
        let settings = Settings { model: Some(gone) };
        storage::write_json(&temp.path().join("settings.json"), &settings).unwrap();
        let manager = manager(temp.path());
        manager.launch();
        wait_for(&manager, |s| matches!(s, Status::Failed { .. }));
        assert!(!manager.view().standard);
        assert!(!temp.path().join("models").exists());
    }

    #[test]
    fn server_is_private_and_has_no_tools() {
        let command = server_command(Path::new("s.exe"), Path::new("m.gguf"), 1234, "secret");
        let args = args(&command);
        let host = args.iter().position(|a| a == "--host").unwrap();
        assert_eq!(args[host + 1], "127.0.0.1");
        assert!(args.contains(&"--offline".to_string()));
        assert!(
            !args
                .iter()
                .any(|a| a.contains("tools") || a.contains("mcp"))
        );
        assert!(!args.iter().any(|a| a.contains("secret")));
        assert!(
            command
                .get_envs()
                .any(|(k, v)| k == "LLAMA_API_KEY" && v.is_some_and(|v| v == "secret"))
        );
    }

    #[test]
    fn keys_are_long_and_different() {
        let (a, b) = (random_key().unwrap(), random_key().unwrap());
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
    }

    #[test]
    fn closing_the_job_ends_the_program() {
        let mut child = Command::new("ping")
            .args(["-n", "60", "127.0.0.1"])
            .stdout(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        let job = end_with_this_app(&child).unwrap();
        assert!(child.try_wait().unwrap().is_none());
        // This is what Windows does by itself when an app crashes.
        drop(job);
        let started = Instant::now();
        while child.try_wait().unwrap().is_none() {
            assert!(started.elapsed() < Duration::from_secs(5), "still running");
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Needs a real model, so it only runs when asked:
    /// set MACBAR_TEST_MODEL to a .gguf file, then `cargo test -- --ignored`.
    #[test]
    #[ignore = "needs a real model file"]
    fn real_model_starts_answers_and_stops() {
        let model = std::env::var_os("MACBAR_TEST_MODEL").expect("set MACBAR_TEST_MODEL");
        let model = check_model_file(Path::new(&model)).unwrap();
        let mut server = Server::start(&find_server_program().unwrap(), &model).unwrap();
        let client = server.client();
        client.wait_until_ready(|| server.is_running()).unwrap();
        assert!(client.fill_in_filters("Request: photos").is_ok());

        let stranger = Client {
            authorization: "Bearer wrong".to_string(),
            ..server.client()
        };
        assert!(stranger.fill_in_filters("Request: photos").is_err());

        drop(server);
        assert!(client.fill_in_filters("Request: photos").is_err());
    }

    /// `score` is one of the two scoring functions.
    fn with_real_model<T>(score: impl Fn(&Client) -> T) -> T {
        let model = std::env::var_os("MACBAR_TEST_MODEL").expect("set MACBAR_TEST_MODEL");
        let model = check_model_file(Path::new(&model)).unwrap();
        let mut server = Server::start(&find_server_program().unwrap(), &model).unwrap();
        let client = server.client();
        client.wait_until_ready(|| server.is_running()).unwrap();
        score(&client)
    }

    fn score_finding(samples: &str) -> (usize, usize) {
        with_real_model(|c| requests::tests::score(samples, |r| c.fill_in_filters(r)))
    }

    fn score_organizing(samples: &str) -> (usize, usize) {
        with_real_model(|c| organize::tests::score(samples, |r| c.read_task(r)))
    }

    #[test]
    #[ignore = "needs a real model file"]
    fn real_model_organize_practice_score() {
        score_organizing(include_str!("../eval/organize-practice.json"));
    }

    /// Like the other final score: don't tune the instructions against it.
    #[test]
    #[ignore = "needs a real model file"]
    fn real_model_organize_final_score() {
        let (correct, total) = score_organizing(include_str!("../eval/organize-final.json"));
        assert!(
            correct * 10 >= total * 7,
            "only {correct} of {total} correct"
        );
    }

    fn score_loose(samples: &str) -> (usize, usize) {
        with_real_model(|c| requests::tests::score_loose(samples, |r| c.fill_in_filters(r)))
    }

    #[test]
    #[ignore = "needs a real model file"]
    fn real_model_loose_practice_score() {
        score_loose(include_str!("../eval/loose-practice.json"));
    }

    /// Like the other final scores: don't tune against it.
    #[test]
    #[ignore = "needs a real model file"]
    fn real_model_loose_final_score() {
        let (correct, total) = score_loose(include_str!("../eval/loose-final.json"));
        assert!(
            correct * 10 >= total * 7,
            "only {correct} of {total} correct"
        );
    }

    /// The set to use while improving the instructions.
    #[test]
    #[ignore = "needs a real model file"]
    fn real_model_practice_score() {
        score_finding(include_str!("../eval/practice.json"));
    }

    /// The set for the reported score. Don't tune the instructions against it.
    #[test]
    #[ignore = "needs a real model file"]
    fn real_model_final_score() {
        let (correct, total) = score_finding(include_str!("../eval/final.json"));
        assert!(
            correct * 10 >= total * 7,
            "only {correct} of {total} correct"
        );
    }
}
