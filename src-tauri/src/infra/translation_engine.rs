//! PLaMo 3 Translate engine backed by an auto-managed local `llama-server` child process.
//!
//! The production [`LlamaServerTranslationEngine`] validates the GGUF model, resolves the
//! `llama-server` executable, launches it bound to `127.0.0.1` with a one-time API key passed
//! via the `LLAMA_API_KEY` environment variable, polls `/health`, and sends
//! `/v1/chat/completions` requests with `Authorization: Bearer <token>`.
//!
//! Process spawning ([`ServerProcessLauncher`]), HTTP ([`TranslationHttpClient`]) and waiting
//! ([`HealthPollConfig::sleeper`]) are injectable so that lifecycle and error paths can be
//! tested without real binaries, models, or wall-clock waiting.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::Read;
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use ju_core::features::config::service::validate_path_lexical;
use ju_core::features::translation::model::TranslationRequest;
use ju_core::features::translation::service::{
    build_plamo_chat_request, extract_plamo_chat_response,
};
use ju_core::shared::error::{JuError, JuResult};

use crate::infra::storage::validate_existing_file_path;
use crate::infra::whisper_engine::normalize_native_path;

/// Environment variable used to pass the one-time API key to `llama-server`.
pub const LLAMA_API_KEY_ENV: &str = "LLAMA_API_KEY";
/// Loopback host `llama-server` is bound to.
pub const LLAMA_SERVER_HOST: &str = "127.0.0.1";
/// Context size passed to `llama-server` (`-c`).
pub const LLAMA_SERVER_CONTEXT_SIZE: u32 = 4096;
/// Maximum number of trailing `stderr` bytes retained for error summaries.
pub const STDERR_TAIL_CAPACITY: usize = 8 * 1024;
/// Maximum number of characters of `stderr` included in a single error message.
const STDERR_SUMMARY_MAX_CHARS: usize = 1_500;
const REDACTED: &str = "[redacted]";

#[cfg(target_os = "windows")]
const LLAMA_SERVER_BINARY_NAME: &str = "llama-server.exe";
#[cfg(not(target_os = "windows"))]
const LLAMA_SERVER_BINARY_NAME: &str = "llama-server";

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Text translation engine abstraction (production: `llama-server`, tests: mock).
pub trait TranslationEngine: Send + Sync {
    /// Validates `model_path` (and optional `llama_server_path`) and starts the engine.
    fn load_model(&mut self, model_path: &str, llama_server_path: Option<&str>) -> JuResult<()>;

    /// Restarts the engine with the most recently loaded model and server paths.
    fn reload_model(&mut self) -> JuResult<()>;

    /// Stops the engine and releases model memory. Safe to call repeatedly.
    fn unload_model(&mut self);

    /// Canonical path of the loaded translation model, if any.
    fn loaded_model_path(&self) -> Option<&Path>;

    /// Returns `true` when the engine is loaded and able to accept requests.
    fn is_ready(&self) -> bool;

    /// Translates `request.source_text` into `request.target_lang`.
    fn translate(&self, request: &TranslationRequest) -> JuResult<String>;
}

// ---------------------------------------------------------------------------
// HTTP abstraction
// ---------------------------------------------------------------------------

/// Minimal HTTP response returned by [`TranslationHttpClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslationHttpResponse {
    pub status: u16,
    pub body: String,
}

/// Loopback HTTP client used to talk to `llama-server`.
///
/// Implementations must attach `Authorization: Bearer <bearer_token>` to every request and
/// must never include `bearer_token` in returned errors.
pub trait TranslationHttpClient: Send + Sync {
    /// Performs `GET url`.
    fn get(
        &self,
        url: &str,
        bearer_token: &str,
        timeout: Duration,
    ) -> JuResult<TranslationHttpResponse>;

    /// Performs `POST url` with a JSON `body`.
    fn post_json(
        &self,
        url: &str,
        bearer_token: &str,
        body: &str,
        timeout: Duration,
    ) -> JuResult<TranslationHttpResponse>;
}

/// Returns the `Authorization` header value for `token`.
pub fn bearer_authorization_value(token: &str) -> String {
    format!("Bearer {token}")
}

/// Ensures `url` targets `http://127.0.0.1` (loopback-only `llama-server`).
pub fn ensure_loopback_url(url: &str) -> JuResult<()> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|err| JuError::InferenceError(format!("invalid llama-server URL: {err}")))?;
    let host_ok = parsed.scheme() == "http"
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.host_str() == Some(LLAMA_SERVER_HOST);
    if host_ok {
        Ok(())
    } else {
        Err(JuError::InferenceError(
            "llama-server URL must target http://127.0.0.1".to_string(),
        ))
    }
}

enum HttpMethod {
    Get,
    Post(String),
}

struct HttpJob {
    method: HttpMethod,
    url: String,
    bearer_token: String,
    timeout: Duration,
    reply: mpsc::Sender<JuResult<TranslationHttpResponse>>,
}

/// Production [`TranslationHttpClient`] backed by an async `reqwest::Client`.
///
/// Requests run on a dedicated worker thread that owns its own current-thread Tokio runtime,
/// so callers may block on results from any thread (including threads inside another Tokio
/// runtime) without `block_on` nesting panics or `reqwest::blocking` drop panics.
pub struct ReqwestTranslationHttpClient {
    sender: Mutex<Option<mpsc::Sender<HttpJob>>>,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
}

impl fmt::Debug for ReqwestTranslationHttpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReqwestTranslationHttpClient")
            .finish_non_exhaustive()
    }
}

impl ReqwestTranslationHttpClient {
    /// Spawns the HTTP worker thread.
    pub fn new() -> Self {
        let (sender, receiver) = mpsc::channel::<HttpJob>();
        let worker = thread::Builder::new()
            .name("ju-translation-http".to_string())
            .spawn(move || run_http_worker(receiver))
            .ok();
        Self {
            sender: Mutex::new(worker.as_ref().map(|_| sender)),
            worker: Mutex::new(worker),
        }
    }

    fn submit(
        &self,
        method: HttpMethod,
        url: &str,
        bearer_token: &str,
        timeout: Duration,
    ) -> JuResult<TranslationHttpResponse> {
        ensure_loopback_url(url)?;
        let (reply_tx, reply_rx) = mpsc::channel();
        let job = HttpJob {
            method,
            url: url.to_string(),
            bearer_token: bearer_token.to_string(),
            timeout,
            reply: reply_tx,
        };
        {
            let guard = self.sender.lock().map_err(|_| {
                JuError::InferenceError("translation HTTP client lock poisoned".to_string())
            })?;
            let sender = guard.as_ref().ok_or_else(|| {
                JuError::InferenceError("translation HTTP worker is not running".to_string())
            })?;
            sender.send(job).map_err(|_| {
                JuError::InferenceError("translation HTTP worker has stopped".to_string())
            })?;
        }
        reply_rx.recv().map_err(|_| {
            JuError::InferenceError("translation HTTP worker dropped the request".to_string())
        })?
    }
}

impl Default for ReqwestTranslationHttpClient {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ReqwestTranslationHttpClient {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.sender.lock() {
            guard.take();
        }
        if let Ok(mut guard) = self.worker.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
    }
}

impl TranslationHttpClient for ReqwestTranslationHttpClient {
    fn get(
        &self,
        url: &str,
        bearer_token: &str,
        timeout: Duration,
    ) -> JuResult<TranslationHttpResponse> {
        self.submit(HttpMethod::Get, url, bearer_token, timeout)
    }

    fn post_json(
        &self,
        url: &str,
        bearer_token: &str,
        body: &str,
        timeout: Duration,
    ) -> JuResult<TranslationHttpResponse> {
        self.submit(
            HttpMethod::Post(body.to_string()),
            url,
            bearer_token,
            timeout,
        )
    }
}

fn run_http_worker(receiver: mpsc::Receiver<HttpJob>) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .pool_max_idle_per_host(0)
        .build();

    let (runtime, client) = match (runtime, client) {
        (Ok(runtime), Ok(client)) => (runtime, client),
        (runtime_res, client_res) => {
            let message = match (runtime_res.err(), client_res.err()) {
                (Some(err), _) => format!("failed to start translation HTTP runtime: {err}"),
                (None, Some(err)) => format!("failed to build translation HTTP client: {err}"),
                (None, None) => "failed to start translation HTTP worker".to_string(),
            };
            for job in receiver {
                let _ = job
                    .reply
                    .send(Err(JuError::InferenceError(message.clone())));
            }
            return;
        }
    };

    for job in receiver {
        let result = runtime.block_on(execute_http_job(&client, &job));
        let _ = job.reply.send(result);
    }
}

async fn execute_http_job(
    client: &reqwest::Client,
    job: &HttpJob,
) -> JuResult<TranslationHttpResponse> {
    let builder = match &job.method {
        HttpMethod::Get => client.get(&job.url),
        HttpMethod::Post(body) => client
            .post(&job.url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.clone()),
    };
    let response = builder
        .header(reqwest::header::CONNECTION, "close")
        .header(
            reqwest::header::AUTHORIZATION,
            bearer_authorization_value(&job.bearer_token),
        )
        .timeout(job.timeout)
        .send()
        .await
        .map_err(|err| {
            JuError::InferenceError(format!(
                "llama-server request failed: {}",
                describe_reqwest_error(err, &job.bearer_token)
            ))
        })?;
    let status = response.status().as_u16();
    let body = response.text().await.map_err(|err| {
        JuError::InferenceError(format!(
            "failed to read llama-server response: {}",
            describe_reqwest_error(err, &job.bearer_token)
        ))
    })?;
    Ok(TranslationHttpResponse { status, body })
}

fn redact_token(raw: &str, bearer_token: &str) -> String {
    if bearer_token.is_empty() {
        raw.to_string()
    } else {
        raw.replace(bearer_token, REDACTED)
    }
}

fn format_error_chain(err: reqwest::Error) -> String {
    use std::error::Error as _;

    let mut parts = Vec::new();
    let mut current = err.source();
    while let Some(source) = current {
        let text = source.to_string();
        if !text.is_empty() && parts.last().is_none_or(|prev| prev != &text) {
            parts.push(text);
        }
        current = source.source();
    }
    if parts.is_empty() {
        err.without_url().to_string()
    } else {
        parts.join(": ")
    }
}

fn describe_reqwest_error(err: reqwest::Error, bearer_token: &str) -> String {
    if err.is_timeout() {
        "timed out".to_string()
    } else if err.is_connect() {
        "connection failed".to_string()
    } else if err.is_redirect() {
        "unexpected redirect".to_string()
    } else if err.is_body() || err.is_decode() {
        "invalid response body".to_string()
    } else {
        let detail = redact_token(&format_error_chain(err), bearer_token);
        format!("transport error ({detail})")
    }
}

// ---------------------------------------------------------------------------
// Process abstraction
// ---------------------------------------------------------------------------

/// Fully resolved launch specification for a `llama-server` process.
#[derive(Clone, PartialEq, Eq)]
pub struct ServerLaunchSpec {
    /// Normalized executable path (Windows `\\?\` prefix removed).
    pub program: String,
    /// Command-line arguments (never contain the API key).
    pub args: Vec<String>,
    /// One-time API key passed through [`LLAMA_API_KEY_ENV`].
    pub api_key: String,
    /// Port passed through `--port`.
    pub port: u16,
}

impl fmt::Debug for ServerLaunchSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerLaunchSpec")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("api_key", &REDACTED)
            .field("port", &self.port)
            .finish()
    }
}

/// Handle to a running `llama-server` process.
pub trait ServerProcess: Send {
    /// Returns `Some(description)` when the process has already exited.
    fn try_exit_status(&mut self) -> Option<String>;
    /// Terminates the process (`kill`) and reaps it (`wait`).
    fn kill_and_wait(&mut self);
    /// Returns the retained tail of the process `stderr` output.
    fn stderr_tail(&self) -> String;
}

/// Spawns `llama-server` processes.
pub trait ServerProcessLauncher: Send + Sync {
    fn spawn(&self, spec: &ServerLaunchSpec) -> JuResult<Box<dyn ServerProcess>>;
}

/// Production launcher using `std::process::Command` (no shell).
#[derive(Debug, Default, Clone, Copy)]
pub struct StdServerProcessLauncher;

impl ServerProcessLauncher for StdServerProcessLauncher {
    fn spawn(&self, spec: &ServerLaunchSpec) -> JuResult<Box<dyn ServerProcess>> {
        let mut command = Command::new(&spec.program);
        command
            .args(&spec.args)
            .env(LLAMA_API_KEY_ENV, &spec.api_key)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = command.spawn().map_err(|err| {
            JuError::InferenceError(format!("failed to start llama-server: {err}"))
        })?;

        let tail = Arc::new(Mutex::new(BoundedTail::new(STDERR_TAIL_CAPACITY)));
        if let Some(stderr) = child.stderr.take() {
            let tail_clone = Arc::clone(&tail);
            let spawn_res = thread::Builder::new()
                .name("ju-llama-server-stderr".to_string())
                .spawn(move || drain_into_tail(stderr, &tail_clone));
            if let Err(err) = spawn_res {
                let _ = child.kill();
                let _ = child.wait();
                return Err(JuError::InferenceError(format!(
                    "failed to start llama-server stderr reader: {err}"
                )));
            }
        }

        Ok(Box::new(StdServerProcess {
            child: Some(child),
            tail,
        }))
    }
}

struct StdServerProcess {
    child: Option<Child>,
    tail: Arc<Mutex<BoundedTail>>,
}

impl ServerProcess for StdServerProcess {
    fn try_exit_status(&mut self) -> Option<String> {
        let child = self.child.as_mut()?;
        match child.try_wait() {
            Ok(Some(status)) => Some(status.to_string()),
            Ok(None) => None,
            Err(err) => Some(format!("unknown status ({err})")),
        }
    }

    fn kill_and_wait(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn stderr_tail(&self) -> String {
        match self.tail.lock() {
            Ok(guard) => guard.to_lossy_string(),
            Err(poisoned) => poisoned.into_inner().to_lossy_string(),
        }
    }
}

impl Drop for StdServerProcess {
    fn drop(&mut self) {
        self.kill_and_wait();
    }
}

/// Fixed-capacity byte ring that keeps only the most recent bytes.
#[derive(Debug)]
pub struct BoundedTail {
    capacity: usize,
    bytes: VecDeque<u8>,
}

impl BoundedTail {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            bytes: VecDeque::with_capacity(capacity),
        }
    }

    pub fn push(&mut self, chunk: &[u8]) {
        if self.capacity == 0 {
            return;
        }
        let chunk = if chunk.len() > self.capacity {
            &chunk[chunk.len() - self.capacity..]
        } else {
            chunk
        };
        let overflow = (self.bytes.len() + chunk.len()).saturating_sub(self.capacity);
        self.bytes.drain(..overflow);
        self.bytes.extend(chunk.iter().copied());
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn to_lossy_string(&self) -> String {
        let (front, back) = self.bytes.as_slices();
        let mut joined = Vec::with_capacity(front.len() + back.len());
        joined.extend_from_slice(front);
        joined.extend_from_slice(back);
        String::from_utf8_lossy(&joined).into_owned()
    }
}

/// Continuously reads `reader` until EOF, retaining only the bounded tail.
pub fn drain_into_tail<R: Read>(mut reader: R, tail: &Mutex<BoundedTail>) {
    let mut buf = [0u8; 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => match tail.lock() {
                Ok(mut guard) => guard.push(&buf[..n]),
                Err(poisoned) => poisoned.into_inner().push(&buf[..n]),
            },
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Generates a 32-byte one-time API key encoded as lowercase hex using the OS CSPRNG.
pub fn generate_api_key() -> JuResult<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| {
        JuError::InferenceError(format!("failed to generate llama-server API key: {err}"))
    })?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Reserves a free loopback TCP port by binding `127.0.0.1:0` and releasing it.
pub fn allocate_loopback_port() -> JuResult<u16> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|err| {
        JuError::InferenceError(format!("failed to reserve a loopback port: {err}"))
    })?;
    let port = listener
        .local_addr()
        .map_err(|err| JuError::InferenceError(format!("failed to read loopback port: {err}")))?
        .port();
    Ok(port)
}

/// Validates the translation model path and its `GGUF` magic header.
pub fn validate_translation_model(model_path: &str) -> JuResult<PathBuf> {
    let canonical = validate_existing_file_path(model_path, "translation_model_path")?;
    let mut file = std::fs::File::open(&canonical).map_err(|err| {
        JuError::ValidationError(format!("failed to open translation model file: {err}"))
    })?;
    let mut magic = [0u8; 4];
    let mut filled = 0;
    while filled < magic.len() {
        match file.read(&mut magic[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                return Err(JuError::ValidationError(format!(
                    "failed to read translation model header: {err}"
                )));
            }
        }
    }
    if filled < magic.len() || &magic != b"GGUF" {
        return Err(JuError::ValidationError(
            "translation_model_path is not a GGUF file (expected 'GGUF' header); \
             specify the PLaMo 3 Translate GGUF model, not a Whisper model"
                .to_string(),
        ));
    }
    Ok(canonical)
}

fn canonical_regular_file(candidate: &Path) -> Option<PathBuf> {
    let canonical = std::fs::canonicalize(candidate).ok()?;
    canonical.is_file().then_some(canonical)
}

/// Resolves the `llama-server` executable.
///
/// * `explicit` non-blank: validated with [`validate_existing_file_path`] (symlinks rejected).
/// * otherwise: `exe_dir/<binary>` then each `PATH` entry, accepting symlinked installs
///   (e.g. Homebrew) after `canonicalize` + `is_file()`.
pub fn resolve_llama_server_path(
    explicit: Option<&str>,
    exe_dir: Option<&Path>,
    path_var: Option<&OsStr>,
) -> JuResult<PathBuf> {
    if let Some(raw) = explicit.filter(|raw| !raw.trim().is_empty()) {
        return validate_existing_file_path(raw, "llama_server_path");
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = exe_dir {
        candidates.push(dir.join(LLAMA_SERVER_BINARY_NAME));
    }
    if let Some(paths) = path_var {
        candidates.extend(
            std::env::split_paths(paths)
                .filter(|dir| !dir.as_os_str().is_empty())
                .map(|dir| dir.join(LLAMA_SERVER_BINARY_NAME)),
        );
    }

    candidates
        .iter()
        .filter(|candidate| {
            candidate
                .to_str()
                .is_some_and(|raw| validate_path_lexical(raw, "llama_server_path").is_ok())
        })
        .find_map(|candidate| canonical_regular_file(candidate))
        .ok_or_else(|| {
            JuError::ValidationError(format!(
                "{LLAMA_SERVER_BINARY_NAME} was not found next to ju or on PATH; \
                 set llama_server_path explicitly"
            ))
        })
}

/// Builds the `llama-server` argument list (API key is never included).
pub fn build_llama_server_args(model_path: &str, port: u16) -> Vec<String> {
    vec![
        "-m".to_string(),
        model_path.to_string(),
        "--host".to_string(),
        LLAMA_SERVER_HOST.to_string(),
        "--port".to_string(),
        port.to_string(),
        "--jinja".to_string(),
        "--no-prefill-assistant".to_string(),
        "-c".to_string(),
        LLAMA_SERVER_CONTEXT_SIZE.to_string(),
    ]
}

fn summarize_stderr(raw: &str, api_key: &str) -> String {
    let redacted = if api_key.is_empty() {
        raw.to_string()
    } else {
        raw.replace(api_key, REDACTED)
    };
    let trimmed = redacted.trim();
    let char_count = trimmed.chars().count();
    if char_count <= STDERR_SUMMARY_MAX_CHARS {
        return trimmed.to_string();
    }
    trimmed
        .chars()
        .skip(char_count - STDERR_SUMMARY_MAX_CHARS)
        .collect()
}

fn with_stderr(message: String, stderr_summary: &str) -> String {
    if stderr_summary.is_empty() {
        message
    } else {
        format!("{message}; llama-server stderr: {stderr_summary}")
    }
}

// ---------------------------------------------------------------------------
// LlamaServerTranslationEngine
// ---------------------------------------------------------------------------

/// Sleep function used between health polls (replaceable in tests).
pub type Sleeper = Arc<dyn Fn(Duration) + Send + Sync>;

/// Health polling / request timing configuration.
#[derive(Clone)]
pub struct HealthPollConfig {
    /// Maximum number of `/health` polls before giving up.
    pub max_attempts: u32,
    /// Delay between polls.
    pub interval: Duration,
    /// Per-request timeout for `/health`.
    pub health_timeout: Duration,
    /// Per-request timeout for `/v1/chat/completions`.
    pub translate_timeout: Duration,
    /// Sleep implementation used between polls.
    pub sleeper: Sleeper,
}

impl fmt::Debug for HealthPollConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HealthPollConfig")
            .field("max_attempts", &self.max_attempts)
            .field("interval", &self.interval)
            .field("health_timeout", &self.health_timeout)
            .field("translate_timeout", &self.translate_timeout)
            .finish_non_exhaustive()
    }
}

impl Default for HealthPollConfig {
    fn default() -> Self {
        Self {
            max_attempts: 480,
            interval: Duration::from_millis(250),
            health_timeout: Duration::from_secs(2),
            translate_timeout: Duration::from_secs(60),
            sleeper: Arc::new(thread::sleep),
        }
    }
}

/// Source of the executable directory and `PATH` used for `llama-server` auto-detection.
pub type ExecutableSearchEnv = Arc<dyn Fn() -> (Option<PathBuf>, Option<OsString>) + Send + Sync>;

fn process_search_env() -> (Option<PathBuf>, Option<OsString>) {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    (exe_dir, std::env::var_os("PATH"))
}

struct RunningServer {
    process: Box<dyn ServerProcess>,
    port: u16,
    api_key: String,
}

impl RunningServer {
    fn base_url(&self) -> String {
        format!("http://{LLAMA_SERVER_HOST}:{}", self.port)
    }

    fn stderr_summary(&self) -> String {
        summarize_stderr(&self.process.stderr_tail(), &self.api_key)
    }
}

/// [`TranslationEngine`] that manages a local `llama-server` child process.
pub struct LlamaServerTranslationEngine {
    launcher: Arc<dyn ServerProcessLauncher>,
    http: Arc<dyn TranslationHttpClient>,
    poll: HealthPollConfig,
    search_env: ExecutableSearchEnv,
    model_path: Option<PathBuf>,
    last_request: Option<(String, Option<String>)>,
    server: Mutex<Option<RunningServer>>,
}

impl fmt::Debug for LlamaServerTranslationEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LlamaServerTranslationEngine")
            .field("model_path", &self.model_path)
            .field("poll", &self.poll)
            .finish_non_exhaustive()
    }
}

impl LlamaServerTranslationEngine {
    /// Creates an unloaded engine using real process spawning and HTTP.
    pub fn new() -> Self {
        Self::with_components(
            Arc::new(StdServerProcessLauncher),
            Arc::new(ReqwestTranslationHttpClient::new()),
            HealthPollConfig::default(),
        )
    }

    /// Creates an unloaded engine with injected launcher, HTTP client and polling config.
    pub fn with_components(
        launcher: Arc<dyn ServerProcessLauncher>,
        http: Arc<dyn TranslationHttpClient>,
        poll: HealthPollConfig,
    ) -> Self {
        Self {
            launcher,
            http,
            poll,
            search_env: Arc::new(process_search_env),
            model_path: None,
            last_request: None,
            server: Mutex::new(None),
        }
    }

    /// Overrides the executable directory / `PATH` source used for auto-detection.
    pub fn with_search_env(mut self, search_env: ExecutableSearchEnv) -> Self {
        self.search_env = search_env;
        self
    }

    fn take_server(&self) -> Option<RunningServer> {
        match self.server.lock() {
            Ok(mut guard) => guard.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        }
    }

    fn stop_server(&self) {
        if let Some(mut server) = self.take_server() {
            server.process.kill_and_wait();
        }
    }

    fn inspect_server_failure(&self) -> (Option<String>, String) {
        let mut guard = match self.server.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        match guard.as_mut() {
            Some(server) => (server.process.try_exit_status(), server.stderr_summary()),
            None => (None, String::new()),
        }
    }

    fn wait_until_healthy(&self, server: &mut RunningServer) -> JuResult<()> {
        let health_url = format!("{}/health", server.base_url());
        let attempts = self.poll.max_attempts.max(1);
        for attempt in 0..attempts {
            if let Some(status) = server.process.try_exit_status() {
                return Err(JuError::InferenceError(with_stderr(
                    format!("llama-server exited during startup ({status})"),
                    &server.stderr_summary(),
                )));
            }
            if let Ok(response) =
                self.http
                    .get(&health_url, &server.api_key, self.poll.health_timeout)
            {
                if response.status == 200 {
                    return Ok(());
                }
            }
            if attempt + 1 < attempts {
                (self.poll.sleeper)(self.poll.interval);
            }
        }
        if let Some(status) = server.process.try_exit_status() {
            return Err(JuError::InferenceError(with_stderr(
                format!("llama-server exited during startup ({status})"),
                &server.stderr_summary(),
            )));
        }
        Err(JuError::InferenceError(with_stderr(
            format!("llama-server did not become ready after {attempts} health checks"),
            &server.stderr_summary(),
        )))
    }

    fn start(&mut self, model_path: &str, llama_server_path: Option<&str>) -> JuResult<()> {
        let canonical_model = validate_translation_model(model_path)?;
        let (exe_dir, path_var) = (self.search_env)();
        let server_exe =
            resolve_llama_server_path(llama_server_path, exe_dir.as_deref(), path_var.as_deref())?;

        let port = allocate_loopback_port()?;
        let api_key = generate_api_key()?;
        let spec = ServerLaunchSpec {
            program: normalize_native_path(&server_exe),
            args: build_llama_server_args(&normalize_native_path(&canonical_model), port),
            api_key: api_key.clone(),
            port,
        };

        let process = self.launcher.spawn(&spec)?;
        let mut server = RunningServer {
            process,
            port,
            api_key,
        };
        if let Err(err) = self.wait_until_healthy(&mut server) {
            server.process.kill_and_wait();
            return Err(err);
        }

        match self.server.lock() {
            Ok(mut guard) => *guard = Some(server),
            Err(poisoned) => *poisoned.into_inner() = Some(server),
        }
        self.model_path = Some(canonical_model);
        Ok(())
    }
}

impl Default for LlamaServerTranslationEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for LlamaServerTranslationEngine {
    fn drop(&mut self) {
        self.stop_server();
    }
}

impl TranslationEngine for LlamaServerTranslationEngine {
    fn load_model(&mut self, model_path: &str, llama_server_path: Option<&str>) -> JuResult<()> {
        self.unload_model();
        self.last_request = Some((
            model_path.to_string(),
            llama_server_path.map(str::to_string),
        ));
        self.start(model_path, llama_server_path)
    }

    fn reload_model(&mut self) -> JuResult<()> {
        let (model_path, server_path) = self.last_request.clone().ok_or_else(|| {
            JuError::InferenceError("no translation model has been loaded".to_string())
        })?;
        self.unload_model();
        self.start(&model_path, server_path.as_deref())
    }

    fn unload_model(&mut self) {
        self.stop_server();
        self.model_path = None;
    }

    fn loaded_model_path(&self) -> Option<&Path> {
        self.model_path.as_deref()
    }

    fn is_ready(&self) -> bool {
        let mut guard = match self.server.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        match guard.as_mut() {
            Some(server) => server.process.try_exit_status().is_none(),
            None => false,
        }
    }

    fn translate(&self, request: &TranslationRequest) -> JuResult<String> {
        let (url, api_key) = {
            let mut guard = self.server.lock().map_err(|_| {
                JuError::InferenceError("translation engine lock poisoned".to_string())
            })?;
            let server = guard.as_mut().ok_or_else(|| {
                JuError::InferenceError("translation model is not loaded".to_string())
            })?;
            if let Some(status) = server.process.try_exit_status() {
                return Err(JuError::InferenceError(with_stderr(
                    format!(
                        "llama-server exited unexpectedly ({status}); reload the translation model"
                    ),
                    &server.stderr_summary(),
                )));
            }
            (
                format!("{}/v1/chat/completions", server.base_url()),
                server.api_key.clone(),
            )
        };

        let body = build_plamo_chat_request(request).to_string();
        let response = match self
            .http
            .post_json(&url, &api_key, &body, self.poll.translate_timeout)
        {
            Ok(resp) => resp,
            Err(err) => {
                let (exit_status, stderr) = self.inspect_server_failure();
                let base_message = match exit_status {
                    Some(status) => format!(
                        "llama-server exited during translation ({status}); reload the translation model"
                    ),
                    None => match err {
                        JuError::InferenceError(msg) => msg,
                        other => other.to_string(),
                    },
                };
                return Err(JuError::InferenceError(with_stderr(base_message, &stderr)));
            }
        };
        if response.status != 200 {
            let (_, stderr) = self.inspect_server_failure();
            return Err(JuError::InferenceError(with_stderr(
                format!(
                    "llama-server translation request failed with HTTP status {}",
                    response.status
                ),
                &stderr,
            )));
        }
        extract_plamo_chat_response(&response.body)
    }
}

// ---------------------------------------------------------------------------
// Mock
// ---------------------------------------------------------------------------

/// Deterministic mock [`TranslationEngine`] for offline tests.
#[derive(Debug)]
pub struct MockTranslationEngine {
    response: String,
    loaded_path: Option<PathBuf>,
    fail_message: Option<String>,
    recorded: Mutex<Vec<TranslationRequest>>,
    load_count: usize,
    unload_count: usize,
}

impl MockTranslationEngine {
    /// Creates an unloaded mock that returns `response` for every translation.
    pub fn new(response: impl Into<String>) -> Self {
        Self {
            response: response.into(),
            loaded_path: None,
            fail_message: None,
            recorded: Mutex::new(Vec::new()),
            load_count: 0,
            unload_count: 0,
        }
    }

    /// Marks the mock as loaded with `path` without touching the file system.
    pub fn mark_loaded(&mut self, path: impl Into<PathBuf>) {
        self.loaded_path = Some(path.into());
    }

    /// Makes subsequent `translate` calls fail with `message` (`None` clears).
    pub fn set_fail_on_translate(&mut self, message: Option<String>) {
        self.fail_message = message;
    }

    /// Changes the canned translation response.
    pub fn set_response(&mut self, response: impl Into<String>) {
        self.response = response.into();
    }

    /// Returns all received [`TranslationRequest`]s.
    pub fn recorded_requests(&self) -> Vec<TranslationRequest> {
        match self.recorded.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Number of successful `load_model` / `reload_model` calls.
    pub fn load_count(&self) -> usize {
        self.load_count
    }

    /// Number of `unload_model` calls.
    pub fn unload_count(&self) -> usize {
        self.unload_count
    }
}

impl TranslationEngine for MockTranslationEngine {
    fn load_model(&mut self, model_path: &str, llama_server_path: Option<&str>) -> JuResult<()> {
        if let Some(server) = llama_server_path.filter(|raw| !raw.trim().is_empty()) {
            validate_path_lexical(server, "llama_server_path")?;
        }
        let canonical = validate_translation_model(model_path)?;
        self.loaded_path = Some(canonical);
        self.load_count += 1;
        Ok(())
    }

    fn reload_model(&mut self) -> JuResult<()> {
        if self.loaded_path.is_none() {
            return Err(JuError::InferenceError(
                "no translation model has been loaded".to_string(),
            ));
        }
        self.load_count += 1;
        Ok(())
    }

    fn unload_model(&mut self) {
        self.loaded_path = None;
        self.unload_count += 1;
    }

    fn loaded_model_path(&self) -> Option<&Path> {
        self.loaded_path.as_deref()
    }

    fn is_ready(&self) -> bool {
        self.loaded_path.is_some()
    }

    fn translate(&self, request: &TranslationRequest) -> JuResult<String> {
        if self.loaded_path.is_none() {
            return Err(JuError::InferenceError(
                "translation model is not loaded".to_string(),
            ));
        }
        match self.recorded.lock() {
            Ok(mut guard) => guard.push(request.clone()),
            Err(poisoned) => poisoned.into_inner().push(request.clone()),
        }
        if let Some(message) = &self.fail_message {
            return Err(JuError::InferenceError(message.clone()));
        }
        Ok(self.response.clone())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    // ---- Fakes -------------------------------------------------------------

    #[derive(Default)]
    struct FakeProcessState {
        exited: Option<String>,
        killed: usize,
        stderr: String,
    }

    struct FakeProcess {
        state: Arc<Mutex<FakeProcessState>>,
    }

    impl ServerProcess for FakeProcess {
        fn try_exit_status(&mut self) -> Option<String> {
            self.state.lock().unwrap().exited.clone()
        }

        fn kill_and_wait(&mut self) {
            let mut state = self.state.lock().unwrap();
            state.killed += 1;
            if state.exited.is_none() {
                state.exited = Some("killed".to_string());
            }
        }

        fn stderr_tail(&self) -> String {
            self.state.lock().unwrap().stderr.clone()
        }
    }

    #[derive(Default)]
    struct FakeLauncher {
        specs: Mutex<Vec<ServerLaunchSpec>>,
        processes: Mutex<Vec<Arc<Mutex<FakeProcessState>>>>,
        exit_immediately_with_stderr: Mutex<Option<String>>,
    }

    impl FakeLauncher {
        fn process(&self, idx: usize) -> Arc<Mutex<FakeProcessState>> {
            Arc::clone(&self.processes.lock().unwrap()[idx])
        }

        fn specs(&self) -> Vec<ServerLaunchSpec> {
            self.specs.lock().unwrap().clone()
        }
    }

    impl ServerProcessLauncher for FakeLauncher {
        fn spawn(&self, spec: &ServerLaunchSpec) -> JuResult<Box<dyn ServerProcess>> {
            self.specs.lock().unwrap().push(spec.clone());
            let mut state = FakeProcessState::default();
            if let Some(stderr) = self.exit_immediately_with_stderr.lock().unwrap().clone() {
                state.exited = Some("exit code: 1".to_string());
                state.stderr = stderr;
            }
            let state = Arc::new(Mutex::new(state));
            self.processes.lock().unwrap().push(Arc::clone(&state));
            Ok(Box::new(FakeProcess { state }))
        }
    }

    #[derive(Debug, Clone)]
    struct RecordedHttp {
        method: &'static str,
        url: String,
        authorization: String,
        body: Option<String>,
    }

    struct FakeHttp {
        health_failures_before_ready: AtomicUsize,
        chat_status: Mutex<u16>,
        chat_body: Mutex<String>,
        post_error: Mutex<Option<String>>,
        post_exit_target: Mutex<Option<(Arc<Mutex<FakeProcessState>>, String)>>,
        calls: Mutex<Vec<RecordedHttp>>,
    }

    impl FakeHttp {
        fn new(health_failures_before_ready: usize) -> Self {
            Self {
                health_failures_before_ready: AtomicUsize::new(health_failures_before_ready),
                chat_status: Mutex::new(200),
                chat_body: Mutex::new(
                    r#"{"choices":[{"message":{"role":"assistant","content":" Hello world "}}]}"#
                        .to_string(),
                ),
                post_error: Mutex::new(None),
                post_exit_target: Mutex::new(None),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<RecordedHttp> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl TranslationHttpClient for FakeHttp {
        fn get(
            &self,
            url: &str,
            bearer_token: &str,
            _timeout: Duration,
        ) -> JuResult<TranslationHttpResponse> {
            ensure_loopback_url(url)?;
            self.calls.lock().unwrap().push(RecordedHttp {
                method: "GET",
                url: url.to_string(),
                authorization: bearer_authorization_value(bearer_token),
                body: None,
            });
            let remaining = self.health_failures_before_ready.load(Ordering::SeqCst);
            if remaining > 0 {
                self.health_failures_before_ready
                    .store(remaining - 1, Ordering::SeqCst);
                return Ok(TranslationHttpResponse {
                    status: 503,
                    body: r#"{"error":"loading"}"#.to_string(),
                });
            }
            Ok(TranslationHttpResponse {
                status: 200,
                body: r#"{"status":"ok"}"#.to_string(),
            })
        }

        fn post_json(
            &self,
            url: &str,
            bearer_token: &str,
            body: &str,
            _timeout: Duration,
        ) -> JuResult<TranslationHttpResponse> {
            ensure_loopback_url(url)?;
            self.calls.lock().unwrap().push(RecordedHttp {
                method: "POST",
                url: url.to_string(),
                authorization: bearer_authorization_value(bearer_token),
                body: Some(body.to_string()),
            });
            if let Some((target, exit_status)) = self.post_exit_target.lock().unwrap().take() {
                target.lock().unwrap().exited = Some(exit_status);
            }
            if let Some(err_msg) = self.post_error.lock().unwrap().clone() {
                return Err(JuError::InferenceError(err_msg));
            }
            Ok(TranslationHttpResponse {
                status: *self.chat_status.lock().unwrap(),
                body: self.chat_body.lock().unwrap().clone(),
            })
        }
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        model_path: String,
        server_path: String,
        launcher: Arc<FakeLauncher>,
        http: Arc<FakeHttp>,
        sleeps: Arc<Mutex<Vec<Duration>>>,
    }

    fn fixture(health_failures: usize) -> Fixture {
        let dir = tempfile::tempdir().expect("tempdir");
        let model = dir.path().join("plamo-3-translate.gguf");
        std::fs::write(&model, b"GGUF\x03\x00\x00\x00").expect("write gguf");
        let server = dir.path().join(LLAMA_SERVER_BINARY_NAME);
        std::fs::write(&server, b"fake binary").expect("write server");
        Fixture {
            model_path: model.to_string_lossy().into_owned(),
            server_path: server.to_string_lossy().into_owned(),
            _dir: dir,
            launcher: Arc::new(FakeLauncher::default()),
            http: Arc::new(FakeHttp::new(health_failures)),
            sleeps: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn engine_for(fx: &Fixture, max_attempts: u32) -> LlamaServerTranslationEngine {
        let sleeps = Arc::clone(&fx.sleeps);
        LlamaServerTranslationEngine::with_components(
            fx.launcher.clone(),
            fx.http.clone(),
            HealthPollConfig {
                max_attempts,
                interval: Duration::from_millis(250),
                health_timeout: Duration::from_millis(10),
                translate_timeout: Duration::from_millis(10),
                sleeper: Arc::new(move |d| sleeps.lock().unwrap().push(d)),
            },
        )
        .with_search_env(Arc::new(|| (None, None)))
    }

    fn request() -> TranslationRequest {
        TranslationRequest {
            source_text: "こんにちは世界".to_string(),
            target_lang: "en".to_string(),
        }
    }

    // ---- Tests -------------------------------------------------------------

    #[test]
    fn loads_polls_health_and_translates_with_bearer_token_via_env_only() {
        let fx = fixture(2);
        let mut engine = engine_for(&fx, 10);
        assert!(!engine.is_ready());

        engine
            .load_model(&fx.model_path, Some(&fx.server_path))
            .expect("load should succeed");
        assert!(engine.is_ready());
        assert!(engine.loaded_model_path().is_some());
        // Two 503 polls -> two fake sleeps, no real waiting.
        assert_eq!(fx.sleeps.lock().unwrap().len(), 2);

        let specs = fx.launcher.specs();
        assert_eq!(specs.len(), 1);
        let spec = &specs[0];
        assert_eq!(spec.api_key.len(), 64);
        assert!(spec.api_key.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(!spec.args.iter().any(|arg| arg.contains(&spec.api_key)));
        assert!(!spec.program.starts_with(r"\\?\"));
        let expected_args = build_llama_server_args(&spec.args[1], spec.port);
        assert_eq!(spec.args, expected_args);
        assert!(!spec.args[1].starts_with(r"\\?\"));
        assert!(spec
            .args
            .windows(2)
            .any(|w| w[0] == "--host" && w[1] == "127.0.0.1"));
        assert!(spec.args.iter().any(|a| a == "--jinja"));
        assert!(spec.args.iter().any(|a| a == "--no-prefill-assistant"));
        assert!(!format!("{spec:?}").contains(&spec.api_key));

        let translated = engine.translate(&request()).expect("translate");
        assert_eq!(translated, "Hello world");

        let calls = fx.http.calls();
        let expected_auth = format!("Bearer {}", spec.api_key);
        assert!(calls.iter().all(|c| c.authorization == expected_auth));
        assert!(calls.iter().all(|c| c
            .url
            .starts_with(&format!("http://127.0.0.1:{}/", spec.port))));
        let post = calls.iter().find(|c| c.method == "POST").expect("post");
        assert!(post.url.ends_with("/v1/chat/completions"));
        let body: serde_json::Value =
            serde_json::from_str(post.body.as_deref().unwrap()).expect("json body");
        assert_eq!(body["chat_template_kwargs"]["target_lang"], "en");
        assert_eq!(body["messages"][0]["content"], "こんにちは世界");
        assert_eq!(body["stream"], false);
        assert!(!post.body.as_deref().unwrap().contains(&spec.api_key));
    }

    #[test]
    fn each_load_generates_a_fresh_api_key_and_reload_kills_previous_process() {
        let fx = fixture(0);
        let mut engine = engine_for(&fx, 3);
        engine
            .load_model(&fx.model_path, Some(&fx.server_path))
            .expect("load");
        engine.reload_model().expect("reload");

        let specs = fx.launcher.specs();
        assert_eq!(specs.len(), 2);
        assert_ne!(specs[0].api_key, specs[1].api_key);
        assert_eq!(fx.launcher.process(0).lock().unwrap().killed, 1);
        assert_eq!(fx.launcher.process(1).lock().unwrap().killed, 0);
        assert!(engine.is_ready());

        engine.unload_model();
        assert!(!engine.is_ready());
        assert!(engine.loaded_model_path().is_none());
        assert_eq!(fx.launcher.process(1).lock().unwrap().killed, 1);
        assert!(matches!(
            engine.translate(&request()),
            Err(JuError::InferenceError(_))
        ));

        // Unload is idempotent.
        engine.unload_model();
        assert_eq!(fx.launcher.process(1).lock().unwrap().killed, 1);
    }

    #[test]
    fn drop_kills_running_process() {
        let fx = fixture(0);
        {
            let mut engine = engine_for(&fx, 3);
            engine
                .load_model(&fx.model_path, Some(&fx.server_path))
                .expect("load");
        }
        assert_eq!(fx.launcher.process(0).lock().unwrap().killed, 1);
    }

    #[test]
    fn startup_exit_reports_redacted_stderr_and_cleans_up() {
        let fx = fixture(0);
        *fx.launcher.exit_immediately_with_stderr.lock().unwrap() =
            Some("error: unknown model architecture: 'plamo3'".to_string());
        let mut engine = engine_for(&fx, 5);

        let err = engine
            .load_model(&fx.model_path, Some(&fx.server_path))
            .expect_err("startup failure");
        let message = err.to_string();
        assert!(matches!(err, JuError::InferenceError(_)));
        assert!(message.contains("exited during startup"));
        assert!(message.contains("plamo3"));
        let key = &fx.launcher.specs()[0].api_key;
        assert!(!message.contains(key.as_str()));
        assert!(!engine.is_ready());
        assert!(engine.loaded_model_path().is_none());
        assert_eq!(fx.launcher.process(0).lock().unwrap().killed, 1);
    }

    #[test]
    fn health_timeout_uses_injected_sleeper_and_kills_process() {
        let fx = fixture(usize::MAX);
        let mut engine = engine_for(&fx, 4);
        let err = engine
            .load_model(&fx.model_path, Some(&fx.server_path))
            .expect_err("timeout");
        assert!(err.to_string().contains("did not become ready"));
        assert_eq!(fx.sleeps.lock().unwrap().len(), 3);
        assert_eq!(fx.launcher.process(0).lock().unwrap().killed, 1);
        assert!(!engine.is_ready());
    }

    #[test]
    fn crashed_server_fails_translation_and_reload_recovers() {
        let fx = fixture(0);
        let mut engine = engine_for(&fx, 3);
        engine
            .load_model(&fx.model_path, Some(&fx.server_path))
            .expect("load");

        {
            let state = fx.launcher.process(0);
            let mut guard = state.lock().unwrap();
            guard.exited = Some("exit code: 139".to_string());
            guard.stderr = format!(
                "segfault while serving key={}",
                fx.launcher.specs()[0].api_key
            );
        }
        assert!(!engine.is_ready());
        let err = engine.translate(&request()).expect_err("crashed");
        assert!(err.to_string().contains("exited unexpectedly"));
        assert!(err.to_string().contains(REDACTED));
        assert!(!err.to_string().contains(&fx.launcher.specs()[0].api_key));

        engine.reload_model().expect("reload recovers");
        assert!(engine.is_ready());
        assert_eq!(engine.translate(&request()).expect("ok"), "Hello world");
    }

    #[test]
    fn translation_http_errors_and_bad_bodies_are_inference_errors() {
        let fx = fixture(0);
        let mut engine = engine_for(&fx, 3);
        engine
            .load_model(&fx.model_path, Some(&fx.server_path))
            .expect("load");

        *fx.http.chat_status.lock().unwrap() = 401;
        let err = engine.translate(&request()).expect_err("401");
        assert!(err.to_string().contains("401"));
        assert!(!err.to_string().contains(&fx.launcher.specs()[0].api_key));

        *fx.http.chat_status.lock().unwrap() = 200;
        *fx.http.chat_body.lock().unwrap() = r#"{"choices":[]}"#.to_string();
        assert!(matches!(
            engine.translate(&request()),
            Err(JuError::InferenceError(_))
        ));
    }

    #[test]
    fn rejects_non_gguf_models_and_missing_server() {
        let fx = fixture(0);
        let dir = tempfile::tempdir().expect("tempdir");
        let whisper_bin = dir.path().join("ggml-model.bin");
        std::fs::write(&whisper_bin, b"lmgg\x01\x00\x00\x00").expect("write bin");
        let tiny = dir.path().join("tiny.gguf");
        std::fs::write(&tiny, b"GG").expect("write tiny");

        let mut engine = engine_for(&fx, 3);
        for bad in [
            whisper_bin.to_string_lossy().into_owned(),
            tiny.to_string_lossy().into_owned(),
            String::new(),
            "../plamo.gguf".to_string(),
        ] {
            let err = engine
                .load_model(&bad, Some(&fx.server_path))
                .expect_err("bad model");
            assert!(matches!(err, JuError::ValidationError(_)), "{bad}: {err}");
        }

        // No explicit server and empty search env -> not found.
        let err = engine
            .load_model(&fx.model_path, None)
            .expect_err("no server");
        assert!(err.to_string().contains("not found"));
        let err = engine
            .load_model(&fx.model_path, Some("   "))
            .expect_err("blank server falls back to auto-detect");
        assert!(err.to_string().contains("not found"));
        assert!(fx.launcher.specs().is_empty());
    }

    #[test]
    fn resolves_server_from_exe_dir_then_path() {
        let exe_dir = tempfile::tempdir().expect("exe dir");
        let path_dir = tempfile::tempdir().expect("path dir");
        let path_bin = path_dir.path().join(LLAMA_SERVER_BINARY_NAME);
        std::fs::write(&path_bin, b"bin").expect("write path bin");

        let path_var = std::env::join_paths([path_dir.path()]).expect("join paths");
        let found = resolve_llama_server_path(None, Some(exe_dir.path()), Some(&path_var))
            .expect("found on PATH");
        assert_eq!(found, std::fs::canonicalize(&path_bin).unwrap());

        let exe_bin = exe_dir.path().join(LLAMA_SERVER_BINARY_NAME);
        std::fs::write(&exe_bin, b"bin").expect("write exe bin");
        let found = resolve_llama_server_path(Some(""), Some(exe_dir.path()), Some(&path_var))
            .expect("exe dir wins");
        assert_eq!(found, std::fs::canonicalize(&exe_bin).unwrap());

        // A directory named like the binary is not accepted.
        let dir_only = tempfile::tempdir().expect("dir only");
        std::fs::create_dir(dir_only.path().join(LLAMA_SERVER_BINARY_NAME)).expect("mkdir");
        assert!(resolve_llama_server_path(None, Some(dir_only.path()), None).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn auto_detect_accepts_symlink_but_explicit_rejects_it() {
        let real_dir = tempfile::tempdir().expect("real dir");
        let link_dir = tempfile::tempdir().expect("link dir");
        let real_bin = real_dir.path().join("llama-server-real");
        std::fs::write(&real_bin, b"bin").expect("write");
        let link = link_dir.path().join(LLAMA_SERVER_BINARY_NAME);
        std::os::unix::fs::symlink(&real_bin, &link).expect("symlink");

        let path_var = std::env::join_paths([link_dir.path()]).expect("join");
        let found = resolve_llama_server_path(None, None, Some(&path_var)).expect("auto detect");
        assert_eq!(found, std::fs::canonicalize(&real_bin).unwrap());

        let explicit = link.to_string_lossy().into_owned();
        assert!(matches!(
            resolve_llama_server_path(Some(&explicit), None, None),
            Err(JuError::ValidationError(_))
        ));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn explicit_symlink_is_rejected_on_windows_when_symlinks_are_available() {
        let dir = tempfile::tempdir().expect("dir");
        let real_bin = dir.path().join("real-server.exe");
        std::fs::write(&real_bin, b"bin").expect("write");
        let link = dir.path().join("llama-server.exe");
        if std::os::windows::fs::symlink_file(&real_bin, &link).is_err() {
            // Creating symlinks requires Developer Mode or elevation; nothing to verify.
            return;
        }
        let explicit = link.to_string_lossy().into_owned();
        assert!(matches!(
            resolve_llama_server_path(Some(&explicit), None, None),
            Err(JuError::ValidationError(_))
        ));
    }

    #[test]
    fn bounded_tail_keeps_only_latest_bytes() {
        let mut tail = BoundedTail::new(8);
        tail.push(b"hello ");
        tail.push(b"world!");
        assert_eq!(tail.len(), 8);
        assert_eq!(tail.to_lossy_string(), "o world!");
        tail.push(b"0123456789abcdef");
        assert_eq!(tail.to_lossy_string(), "89abcdef");

        let shared = Mutex::new(BoundedTail::new(STDERR_TAIL_CAPACITY));
        let big = vec![b'x'; STDERR_TAIL_CAPACITY * 3 + 17];
        drain_into_tail(std::io::Cursor::new(big), &shared);
        assert_eq!(shared.lock().unwrap().len(), STDERR_TAIL_CAPACITY);
    }

    #[test]
    fn api_keys_are_random_hex() {
        let a = generate_api_key().expect("key a");
        let b = generate_api_key().expect("key b");
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
    }

    #[test]
    fn loopback_url_guard_rejects_other_hosts() {
        assert!(ensure_loopback_url("http://127.0.0.1:8080/health").is_ok());
        assert!(ensure_loopback_url("http://localhost:8080/health").is_err());
        assert!(ensure_loopback_url("http://127.0.0.1.evil.com/health").is_err());
        assert!(ensure_loopback_url("https://127.0.0.1:8080/health").is_err());
        let userinfo_url = format!("http://user:pass{}127.0.0.1:8080/health", '@');
        assert!(ensure_loopback_url(&userinfo_url).is_err());
    }

    #[test]
    fn reqwest_client_sends_bearer_header_to_loopback_server() {
        use std::io::Write;

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("timeout");
            let mut received = Vec::new();
            let mut buf = [0u8; 1024];
            loop {
                let n = stream.read(&mut buf).expect("read");
                if n == 0 {
                    break;
                }
                received.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&received);
                if let Some(head_end) = text.find("\r\n\r\n") {
                    let content_length = text[..head_end]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    if received.len() >= head_end + 4 + content_length {
                        break;
                    }
                }
            }
            let body = r#"{"choices":[{"message":{"content":"ok"}}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).expect("write");
            String::from_utf8_lossy(&received).into_owned()
        });

        let client = ReqwestTranslationHttpClient::new();
        let response = client
            .post_json(
                &format!("http://127.0.0.1:{port}/v1/chat/completions"),
                "secret-token-123",
                r#"{"stream":false}"#,
                Duration::from_secs(5),
            )
            .expect("post");
        assert_eq!(response.status, 200);
        assert_eq!(
            extract_plamo_chat_response(&response.body).expect("extract"),
            "ok"
        );

        let raw_request = server.join().expect("server thread");
        let lower = raw_request.to_ascii_lowercase();
        assert!(lower.contains("authorization: bearer secret-token-123"));
        assert!(raw_request.starts_with("POST /v1/chat/completions"));

        // Non-loopback URLs are rejected before any network I/O.
        assert!(client
            .get("http://example.com/health", "t", Duration::from_millis(10))
            .is_err());
    }

    #[test]
    fn reqwest_client_handles_server_closing_connection_between_get_and_post() {
        use std::io::Write;

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let server = thread::spawn(move || {
            // 1. Accept /health GET, omit Connection: close header, and close socket immediately.
            let (mut health_stream, _) = listener.accept().expect("accept health");
            health_stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("timeout");
            let mut buf = [0u8; 1024];
            let mut health_req = Vec::new();
            while !String::from_utf8_lossy(&health_req).contains("\r\n\r\n") {
                let n = health_stream.read(&mut buf).expect("read health");
                if n == 0 {
                    break;
                }
                health_req.extend_from_slice(&buf[..n]);
            }
            let health_body = r#"{"status":"ok"}"#;
            let health_resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{health_body}",
                health_body.len()
            );
            health_stream
                .write_all(health_resp.as_bytes())
                .expect("write health");
            drop(health_stream);

            // 2. Accept /v1/chat/completions POST on a fresh TCP connection.
            let (mut chat_stream, _) = listener.accept().expect("accept chat");
            chat_stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("timeout");
            let mut chat_req = Vec::new();
            loop {
                let n = chat_stream.read(&mut buf).expect("read chat");
                if n == 0 {
                    break;
                }
                chat_req.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&chat_req);
                if let Some(head_end) = text.find("\r\n\r\n") {
                    let content_length = text[..head_end]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    if chat_req.len() >= head_end + 4 + content_length {
                        break;
                    }
                }
            }
            let chat_body = r#"{"choices":[{"message":{"content":"Translated text"}}]}"#;
            let chat_resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{chat_body}",
                chat_body.len()
            );
            chat_stream
                .write_all(chat_resp.as_bytes())
                .expect("write chat");
            String::from_utf8_lossy(&chat_req).into_owned()
        });

        let client = ReqwestTranslationHttpClient::new();
        let health = client
            .get(
                &format!("http://127.0.0.1:{port}/health"),
                "token-abc",
                Duration::from_secs(5),
            )
            .expect("health get");
        assert_eq!(health.status, 200);

        let chat = client
            .post_json(
                &format!("http://127.0.0.1:{port}/v1/chat/completions"),
                "token-abc",
                r#"{"stream":false}"#,
                Duration::from_secs(5),
            )
            .expect("post after closed health socket");
        assert_eq!(chat.status, 200);
        assert_eq!(
            extract_plamo_chat_response(&chat.body).expect("extract"),
            "Translated text"
        );

        let raw_chat = server.join().expect("server thread");
        let lower = raw_chat.to_ascii_lowercase();
        assert!(lower.contains("connection: close"));
        assert!(lower.contains("authorization: bearer token-abc"));
    }

    #[test]
    fn translate_failure_includes_exit_status_or_stderr_and_redacts_api_key() {
        let fx = fixture(0);
        let mut engine = engine_for(&fx, 3);
        engine
            .load_model(&fx.model_path, Some(&fx.server_path))
            .expect("load");
        let api_key = fx.launcher.specs()[0].api_key.clone();

        // Subcase A: HTTP transport failure while process is alive -> keeps error + stderr (redacted), no double prefix.
        *fx.http.post_error.lock().unwrap() =
            Some("llama-server request failed: transport error (simulated reset)".to_string());
        fx.launcher.process(0).lock().unwrap().stderr = format!("CUDA OOM key={api_key}");
        let err_alive = engine
            .translate(&request())
            .expect_err("transport error while alive");
        let msg_alive = err_alive.to_string();
        assert!(msg_alive.contains("transport error (simulated reset)"));
        assert!(msg_alive.contains("CUDA OOM"));
        assert!(msg_alive.contains(REDACTED));
        assert!(!msg_alive.contains(&api_key));
        assert!(!msg_alive.contains("inference error: inference error:"));

        // Subcase B: process exits during HTTP POST -> reports exit status + stderr (redacted).
        {
            let state = fx.launcher.process(0);
            state.lock().unwrap().stderr = format!("fatal error {api_key}");
            *fx.http.post_exit_target.lock().unwrap() =
                Some((Arc::clone(&state), "exit code: 1".to_string()));
        }
        let err_exited = engine
            .translate(&request())
            .expect_err("transport error after exit");
        let msg_exited = err_exited.to_string();
        assert!(msg_exited.contains("exited during translation (exit code: 1)"));
        assert!(msg_exited.contains("fatal error"));
        assert!(msg_exited.contains(REDACTED));
        assert!(!msg_exited.contains(&api_key));

        // Subcase C: HTTP non-200 status -> includes stderr summary (redacted).
        *fx.http.post_error.lock().unwrap() = None;
        *fx.http.chat_status.lock().unwrap() = 500;
        {
            let state = fx.launcher.process(0);
            let mut guard = state.lock().unwrap();
            guard.exited = None;
            guard.stderr = format!("server error {api_key}");
        }
        let err_500 = engine.translate(&request()).expect_err("500");
        let msg_500 = err_500.to_string();
        assert!(msg_500.contains("HTTP status 500"));
        assert!(msg_500.contains("server error"));
        assert!(msg_500.contains(REDACTED));
        assert!(!msg_500.contains(&api_key));
    }

    #[test]
    fn mock_engine_records_requests_and_injects_errors() {
        let mut mock = MockTranslationEngine::new("Hello");
        assert!(!mock.is_ready());
        assert!(mock.translate(&request()).is_err());
        assert!(mock.recorded_requests().is_empty());

        mock.mark_loaded("mock.gguf");
        assert_eq!(mock.translate(&request()).expect("ok"), "Hello");
        assert_eq!(mock.recorded_requests(), vec![request()]);

        mock.set_fail_on_translate(Some("boom".to_string()));
        assert!(matches!(
            mock.translate(&request()),
            Err(JuError::InferenceError(_))
        ));
        mock.unload_model();
        assert!(!mock.is_ready());
        assert_eq!(mock.unload_count(), 1);
    }
}
