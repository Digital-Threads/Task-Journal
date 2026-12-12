//! Pluggable LLM backend for the journal's optional AI operations
//! (consolidation, dream backfill). One small trait, several adapters, picked by
//! name so this public package can grow new providers without touching callers.
//!
//! Default is **`claude-p`** — the local Claude CLI on your subscription, so the
//! out-of-the-box experience needs no API key. Override with `TJ_BACKEND` (env,
//! global) or a per-command `--backend`:
//!
//! - `claude-p` (default) — local `claude -p`, Haiku, subscription auth.
//! - `codex` — local `codex exec`, subscription auth, no API key
//!   (`TJ_CODEX_MODEL`, `TJ_CODEX_TIMEOUT_SECS`).
//! - `anthropic` — direct Anthropic API (`ANTHROPIC_API_KEY`).
//! - `openai` — any OpenAI-compatible chat API (`OPENAI_API_KEY`,
//!   `TJ_OPENAI_BASE_URL`, `TJ_OPENAI_MODEL`). Covers OpenAI and other
//!   compatible providers by pointing the base URL.
//! - `ollama` — a local Ollama model (its OpenAI-compatible endpoint), **free**:
//!   no key, no network beyond localhost. `TJ_OLLAMA_URL`, `TJ_OLLAMA_MODEL`.
//!
//! A backend that isn't usable (no key, no `claude` on PATH) yields `Ok(None)`
//! from [`backend_from_env`] so the caller skips cleanly — we never fabricate
//! output without a model.

use anyhow::{anyhow, Context};
use serde::{Deserialize, Serialize};
use std::process::Command;
use std::time::Duration;

/// Token usage reported by a backend for one call. `cost_usd` is `None` when
/// the backend doesn't report a price (most APIs report tokens, not dollars;
/// `claude -p` reports `total_cost_usd`, which is 0 under a subscription).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LlmUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: Option<f64>,
}

impl LlmUsage {
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens + self.output_tokens
    }

    /// Accumulate another call's usage into this one.
    pub fn add(&mut self, other: LlmUsage) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cost_usd = match (self.cost_usd, other.cost_usd) {
            (Some(a), Some(b)) => Some(a + b),
            (a, None) => a,
            (None, b) => b,
        };
    }
}

/// One AI call: a prompt in, the model's text reply out.
pub trait LlmBackend: Send + Sync {
    fn complete(&self, prompt: &str, max_tokens: u32) -> anyhow::Result<String>;
    /// Stable label for logs / provenance.
    fn name(&self) -> &'static str;
    /// Like [`complete`](Self::complete) but also reports token usage when the
    /// backend exposes it. Default: run `complete` and report no usage, so
    /// mocks and minimal backends need not implement it.
    fn complete_usage(&self, prompt: &str, max_tokens: u32) -> anyhow::Result<(String, LlmUsage)> {
        Ok((self.complete(prompt, max_tokens)?, LlmUsage::default()))
    }
}

/// Resolve the backend from an explicit name (e.g. a `--backend` flag) or
/// `TJ_BACKEND`, defaulting to `claude-p`. Returns:
/// - `Ok(Some(_))` — a usable backend,
/// - `Ok(None)` — the chosen backend is unavailable (no key / no `claude`); the
///   caller should skip,
/// - `Err(_)` — an unknown backend name (a typo worth surfacing).
pub fn backend_from_env(explicit: Option<&str>) -> anyhow::Result<Option<Box<dyn LlmBackend>>> {
    let name = explicit
        .map(str::to_string)
        .or_else(|| std::env::var("TJ_BACKEND").ok())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "claude-p".to_string());

    match name.trim() {
        "claude-p" | "claude" | "agent-sdk" => {
            if claude_on_path() {
                Ok(Some(Box::new(ClaudeCliBackend::from_env())))
            } else {
                Ok(None)
            }
        }
        "anthropic" | "api" => match std::env::var("ANTHROPIC_API_KEY") {
            Ok(key) if !key.is_empty() => Ok(Some(Box::new(AnthropicBackend::new(key)))),
            _ => Ok(None),
        },
        // Up to 0.28.x "codex" was an alias for the OpenAI API backend, which
        // needed an API key and never touched the Codex CLI. It now means what
        // it says: the local `codex exec`, on the user's subscription.
        "codex" | "codex-cli" => {
            if codex_on_path() {
                Ok(Some(Box::new(CodexCliBackend::from_env())))
            } else {
                Ok(None)
            }
        }
        "openai" => match std::env::var("OPENAI_API_KEY") {
            Ok(key) if !key.is_empty() => Ok(Some(Box::new(OpenAiBackend::openai(key)))),
            _ => Ok(None),
        },
        "ollama" => Ok(Some(Box::new(OpenAiBackend::ollama()))),
        other => Err(anyhow!(
            "unknown backend '{other}' (expected: claude-p, codex, anthropic, openai, ollama)"
        )),
    }
}

// ---------------------------------------------------------------------------
// claude -p (default) — local CLI, subscription auth, no API key.
// ---------------------------------------------------------------------------

pub struct ClaudeCliBackend {
    model: String,
}

impl ClaudeCliBackend {
    pub fn from_env() -> Self {
        let model =
            std::env::var("TJ_CONSOLIDATE_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_string());
        Self { model }
    }
}

impl LlmBackend for ClaudeCliBackend {
    fn complete(&self, prompt: &str, max_tokens: u32) -> anyhow::Result<String> {
        self.complete_usage(prompt, max_tokens).map(|(t, _)| t)
    }
    fn name(&self) -> &'static str {
        "claude-p"
    }
    fn complete_usage(&self, prompt: &str, _max_tokens: u32) -> anyhow::Result<(String, LlmUsage)> {
        run_claude_json_usage(&ClaudeBinaryStdinRunner, &self.model, prompt)
    }
}

/// Default model. `claude --model` accepts the short alias and resolves it to
/// the current dated id (`claude-haiku-4-5-20251001`).
pub const DEFAULT_MODEL: &str = "claude-haiku-4-5";

/// Env var stamped onto every spawned `claude -p` / `codex exec` subprocess, so
/// a hook that still checks it can tell such a child from a real session.
pub const IN_CLASSIFIER_ENV: &str = "TJ_IN_CLASSIFIER";

/// "Run the claude command and hand back its raw stdout." The production
/// impl shells out to `claude`; tests inject a fake returning canned JSON.
pub trait CommandRunner: Send + Sync {
    /// Run the classification for `prompt` against `model`, returning the raw
    /// stdout (the `--output-format json` wrapper) on success.
    fn run(&self, model: &str, prompt: &str) -> anyhow::Result<String>;

    /// True when the runner feeds the prompt on **stdin** rather than as a
    /// positional argv arg. Callers MUST use a stdin runner: the base
    /// command ends with `--disallowed-tools <tools>`, which the current
    /// `claude` CLI parses greedily — a positional prompt right after it is
    /// swallowed as bogus deny-rules (`Permission deny rule "You" matches no
    /// known tool`), failing every classification. Defaults to false.
    fn feeds_prompt_on_stdin(&self) -> bool {
        false
    }
}

/// Build the base `claude` invocation: print mode, the pinned model, the JSON
/// envelope, an isolated MCP config, and — critically — the
/// [`IN_CLASSIFIER_ENV`] recursion marker. The prompt goes on stdin (see
/// [`ClaudeBinaryStdinRunner`]), never as a positional arg. Extracted so
/// a unit test can assert the marker is present without spawning `claude` (the
/// missing marker is exactly what let the fork bomb through before).
fn base_claude_command(model: &str) -> Command {
    let mut cmd = Command::new("claude");
    cmd.arg("-p")
        .arg("--model")
        .arg(model)
        .arg("--output-format")
        .arg("json")
        .arg("--strict-mcp-config")
        // We never use tools in these one-shot text calls — denying the
        // built-in toolset keeps their schemas out of the prompt, roughly
        // halving the harness overhead. (The cache-creation cost floor
        // remains; for true pennies use a direct API backend.)
        .arg("--disallowed-tools")
        .arg(DISABLED_TOOLS)
        .env(IN_CLASSIFIER_ENV, "1");
    cmd
}

/// Built-in tools denied in our one-shot `claude -p` calls (we only want a text
/// completion, never tool use). Listed explicitly because there is no wildcard.
const DISABLED_TOOLS: &str = "Bash Read Edit Write Glob Grep Task WebFetch \
WebSearch NotebookEdit TodoWrite BashOutput KillBash";

/// Build the error for a non-zero `claude -p` exit. With `--output-format
/// json` claude reports the real cause (invalid model, usage limit, auth) as
/// JSON on **stdout**, not stderr — so surface both, capped, or the user just
/// sees a bare "exit status 1".
fn claude_exit_error(
    status: std::process::ExitStatus,
    stdout: &[u8],
    stderr: &[u8],
) -> anyhow::Error {
    let cap = |b: &[u8]| {
        let s = String::from_utf8_lossy(b);
        let s = s.trim().to_string();
        if s.chars().count() > 600 {
            format!("{}…", s.chars().take(600).collect::<String>())
        } else {
            s
        }
    };
    let out = cap(stdout);
    let err = cap(stderr);
    let detail = match (out.is_empty(), err.is_empty()) {
        (true, true) => "(no output)".to_string(),
        (false, true) => out,
        (true, false) => err,
        (false, false) => format!("{err} | stdout: {out}"),
    };
    anyhow!("`claude -p` exited with {status}: {detail}")
}

/// Per-call wall-clock ceiling for a `claude -p` invocation. A spawned full
/// Claude Code instance normally answers in seconds; this kills a wedged one so
/// a multi-chunk enrich can't hang the whole `complete`. Override with
/// `TJ_CLAUDE_TIMEOUT_SECS`.
fn claude_timeout() -> std::time::Duration {
    let secs = std::env::var("TJ_CLAUDE_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(90);
    std::time::Duration::from_secs(secs)
}

/// Wait for `child` up to `timeout`, draining stdout/stderr concurrently so a
/// full pipe can't deadlock the wait. On timeout the child is killed and an
/// error naming `what` (e.g. "claude -p") is returned; otherwise the captured
/// output is handed back.
pub(crate) fn wait_with_timeout(
    mut child: std::process::Child,
    timeout: std::time::Duration,
    what: &str,
) -> anyhow::Result<std::process::Output> {
    use std::io::Read;
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let so = std::thread::spawn(move || {
        let mut b = Vec::new();
        if let Some(p) = out_pipe.as_mut() {
            let _ = p.read_to_end(&mut b);
        }
        b
    });
    let se = std::thread::spawn(move || {
        let mut b = Vec::new();
        if let Some(p) = err_pipe.as_mut() {
            let _ = p.read_to_end(&mut b);
        }
        b
    });
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("`{what}` timed out after {}s", timeout.as_secs());
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    };
    Ok(std::process::Output {
        status,
        stdout: so.join().unwrap_or_default(),
        stderr: se.join().unwrap_or_default(),
    })
}

/// Production runner: invokes the local `claude` binary in print mode, pinned
/// to the given model, asking for the JSON envelope and an isolated MCP config
/// (`--strict-mcp-config` keeps the project's own MCP servers — including this
/// very journal — out of the classification subprocess). The prompt goes on
/// **stdin**, not as an argv argument: that sidesteps the `--disallowed-tools`
/// collision (see [`CommandRunner::feeds_prompt_on_stdin`]) and the
/// per-argument size limit (`E2BIG`, ~128 KiB on Linux) that a whole session
/// transcript in dream backfill would blow. `claude -p` with no positional
/// prompt reads the prompt from stdin.
pub struct ClaudeBinaryStdinRunner;

impl CommandRunner for ClaudeBinaryStdinRunner {
    fn feeds_prompt_on_stdin(&self) -> bool {
        true
    }

    fn run(&self, model: &str, prompt: &str) -> anyhow::Result<String> {
        use std::io::Write;
        use std::process::Stdio;
        let mut child = base_claude_command(model)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("failed to spawn `claude` (is Claude Code installed and on PATH?)")?;
        // Write the prompt, then drop the handle to close stdin so `claude`
        // sees EOF and starts working.
        child
            .stdin
            .take()
            .context("claude stdin was not captured")?
            .write_all(prompt.as_bytes())
            .context("failed to write prompt to claude stdin")?;
        let output = wait_with_timeout(child, claude_timeout(), "claude -p")?;
        if !output.status.success() {
            return Err(claude_exit_error(
                output.status,
                &output.stdout,
                &output.stderr,
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

/// The JSON wrapper emitted by `claude --output-format json`. We read the error
/// flag, the `result` string (the model's verdict text), and the usage/cost so
/// callers can report what a call actually consumed.
#[derive(serde::Deserialize)]
struct CliEnvelope {
    #[serde(default)]
    is_error: bool,
    #[serde(default)]
    result: Option<String>,
    #[serde(default)]
    subtype: Option<String>,
    #[serde(default)]
    usage: Option<EnvelopeUsage>,
    #[serde(default)]
    total_cost_usd: Option<f64>,
}

#[derive(serde::Deserialize, Default)]
struct EnvelopeUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
}

/// Like [`run_claude_json`] but also returns the envelope's reported token
/// usage and cost (zeros when the envelope omits them).
pub fn run_claude_json_usage(
    runner: &dyn CommandRunner,
    model: &str,
    prompt: &str,
) -> anyhow::Result<(String, crate::llm::LlmUsage)> {
    let stdout = runner.run(model, prompt)?;
    let envelope: CliEnvelope = serde_json::from_str(stdout.trim()).with_context(|| {
        format!(
            "claude --output-format json wrapper parse failed; got: {}",
            stdout.trim()
        )
    })?;
    if envelope.is_error {
        return Err(anyhow!(
            "claude reported an error (subtype={})",
            envelope.subtype.as_deref().unwrap_or("unknown")
        ));
    }
    let u = envelope.usage.unwrap_or_default();
    let usage = crate::llm::LlmUsage {
        // Only our *fresh* prompt tokens — NOT the cached Claude Code system
        // prompt + tool schemas (cache_read/creation), which are harness
        // overhead, not work the user asked for. The dollar `cost` below still
        // reflects everything (claude computes it with the cache discount), so
        // a small token count next to a few-cents cost is the honest signal
        // that claude -p's overhead dominates — switch to a direct API backend
        // to avoid it.
        input_tokens: u.input_tokens,
        output_tokens: u.output_tokens,
        cost_usd: envelope.total_cost_usd,
    };
    let result = envelope
        .result
        .ok_or_else(|| anyhow!("claude json wrapper had no `result` field"))?;
    Ok((result, usage))
}

/// Probe whether `claude` resolves on PATH and runs. Cheap (`--version` does
/// no network) and tolerant — any spawn/exec failure means "not available".
pub fn claude_on_path() -> bool {
    Command::new("claude")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// codex exec — local Codex CLI, subscription auth, no API key.
// ---------------------------------------------------------------------------

/// Probe whether `codex` resolves on PATH and runs. Same contract as
/// [`claude_on_path`]: any failure means "not
/// available", never an error.
pub fn codex_on_path() -> bool {
    std::process::Command::new("codex")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub struct CodexCliBackend {
    /// `None` leaves the model to Codex's own configuration.
    model: Option<String>,
}

impl CodexCliBackend {
    pub fn from_env() -> Self {
        Self {
            model: std::env::var("TJ_CODEX_MODEL")
                .ok()
                .filter(|s| !s.trim().is_empty()),
        }
    }
}

/// Per-call ceiling for `codex exec`, mirroring `TJ_CLAUDE_TIMEOUT_SECS`.
fn codex_timeout() -> std::time::Duration {
    let secs = std::env::var("TJ_CODEX_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(90);
    std::time::Duration::from_secs(secs)
}

impl LlmBackend for CodexCliBackend {
    fn complete(&self, prompt: &str, max_tokens: u32) -> anyhow::Result<String> {
        self.complete_usage(prompt, max_tokens).map(|(t, _)| t)
    }

    fn name(&self) -> &'static str {
        "codex-exec"
    }

    fn complete_usage(&self, prompt: &str, _max_tokens: u32) -> anyhow::Result<(String, LlmUsage)> {
        use std::io::Write;
        use std::process::{Command, Stdio};

        // `codex exec` streams its progress to stdout, so the answer is taken
        // from `--output-last-message` instead of the pipe. A plain temp path
        // (no tempfile dependency in this crate) is enough: we write it once
        // and delete it right after reading.
        let out_path = std::env::temp_dir().join(format!(
            "task-journal-codex-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));

        let mut cmd = Command::new("codex");
        cmd.arg("exec")
            // Classification is a pure question: no session files, no git
            // requirement, no writes, no colour codes in the answer.
            .arg("--ephemeral")
            .arg("--skip-git-repo-check")
            .args(["--sandbox", "read-only"])
            .args(["--color", "never"])
            .arg("-o")
            .arg(&out_path)
            // `codex exec` runs the user's ~/.codex hooks; the marker makes our
            // own `ingest-hook` no-op inside this child instead of recursing.
            .env(IN_CLASSIFIER_ENV, "1");
        if let Some(model) = &self.model {
            cmd.args(["-m", model]);
        }
        // `-` makes Codex read the prompt from stdin, which keeps a
        // transcript-sized prompt away from the argv size limit.
        cmd.arg("-");

        // Run inside a closure so the output file is removed on every exit
        // path — a failed stdin write and a timeout included.
        let mut run = || -> anyhow::Result<std::process::Output> {
            let mut child = cmd
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .context("failed to spawn `codex` (is the Codex CLI installed and on PATH?)")?;
            child
                .stdin
                .take()
                .context("codex stdin was not captured")?
                .write_all(prompt.as_bytes())
                .context("failed to write prompt to codex stdin")?;
            wait_with_timeout(child, codex_timeout(), "codex exec")
        };
        let output = run();
        let answer = std::fs::read_to_string(&out_path).unwrap_or_default();
        let _ = std::fs::remove_file(&out_path);
        let output = output?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            anyhow::bail!(
                "`codex exec` failed ({}): {}",
                output.status,
                stderr.trim().chars().take(400).collect::<String>()
            );
        }
        let answer = answer.trim().to_string();
        if answer.is_empty() {
            anyhow::bail!("`codex exec` produced no final message");
        }
        // Codex reports no token accounting on this path; a subscription run
        // costs nothing per call anyway, so an empty usage is honest.
        Ok((answer, LlmUsage::default()))
    }
}

// ---------------------------------------------------------------------------
// Anthropic direct API.
// ---------------------------------------------------------------------------

pub struct AnthropicBackend {
    api_key: String,
    model: String,
    base_url: String,
    timeout: Duration,
}

impl AnthropicBackend {
    pub fn new(api_key: String) -> Self {
        let model = std::env::var("TJ_CONSOLIDATE_MODEL")
            .unwrap_or_else(|_| "claude-haiku-4-5-20251001".to_string());
        let base_url = std::env::var("TJ_CONSOLIDATE_BASE_URL")
            .unwrap_or_else(|_| "https://api.anthropic.com".to_string());
        Self {
            api_key,
            model,
            base_url,
            timeout: Duration::from_secs(60),
        }
    }
}

#[derive(Serialize)]
struct AnthropicReq<'a> {
    model: &'a str,
    max_tokens: u32,
    messages: Vec<AnthropicMsg<'a>>,
}
#[derive(Serialize)]
struct AnthropicMsg<'a> {
    role: &'a str,
    content: &'a str,
}
#[derive(Deserialize)]
struct AnthropicResp {
    content: Vec<AnthropicBlock>,
    #[serde(default)]
    usage: AnthropicUsage,
}
#[derive(Deserialize, Default)]
struct AnthropicUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
}
#[derive(Deserialize)]
struct AnthropicBlock {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    text: String,
}

impl LlmBackend for AnthropicBackend {
    fn complete(&self, prompt: &str, max_tokens: u32) -> anyhow::Result<String> {
        self.complete_usage(prompt, max_tokens).map(|(t, _)| t)
    }
    fn name(&self) -> &'static str {
        "anthropic"
    }
    fn complete_usage(&self, prompt: &str, max_tokens: u32) -> anyhow::Result<(String, LlmUsage)> {
        let body = AnthropicReq {
            model: &self.model,
            max_tokens,
            messages: vec![AnthropicMsg {
                role: "user",
                content: prompt,
            }],
        };
        let resp: AnthropicResp = ureq::post(&format!("{}/v1/messages", self.base_url))
            .timeout(self.timeout)
            .set("x-api-key", &self.api_key)
            .set("anthropic-version", "2023-06-01")
            .set("content-type", "application/json")
            .send_json(serde_json::to_value(&body)?)
            .context("Anthropic API request failed")?
            .into_json()
            .context("decode Anthropic response")?;
        let usage = LlmUsage {
            input_tokens: resp.usage.input_tokens,
            output_tokens: resp.usage.output_tokens,
            cost_usd: None,
        };
        let text = resp
            .content
            .iter()
            .find(|b| b.kind == "text")
            .map(|b| b.text.clone())
            .ok_or_else(|| anyhow!("no text content in Anthropic response"))?;
        Ok((text, usage))
    }
}

// ---------------------------------------------------------------------------
// OpenAI-compatible — covers OpenAI, Codex, Ollama, and any compatible server.
// ---------------------------------------------------------------------------

pub struct OpenAiBackend {
    api_key: Option<String>,
    model: String,
    base_url: String,
    label: &'static str,
    timeout: Duration,
}

impl OpenAiBackend {
    pub fn openai(api_key: String) -> Self {
        Self {
            api_key: Some(api_key),
            model: std::env::var("TJ_OPENAI_MODEL").unwrap_or_else(|_| "gpt-4o-mini".to_string()),
            base_url: std::env::var("TJ_OPENAI_BASE_URL")
                .unwrap_or_else(|_| "https://api.openai.com".to_string()),
            label: "openai",
            timeout: Duration::from_secs(60),
        }
    }

    pub fn ollama() -> Self {
        Self {
            api_key: None, // local; no auth
            model: std::env::var("TJ_OLLAMA_MODEL").unwrap_or_else(|_| "llama3.1".to_string()),
            base_url: std::env::var("TJ_OLLAMA_URL")
                .unwrap_or_else(|_| "http://localhost:11434".to_string()),
            label: "ollama",
            timeout: Duration::from_secs(120),
        }
    }
}

#[derive(Serialize)]
struct OpenAiReq<'a> {
    model: &'a str,
    max_tokens: u32,
    messages: Vec<AnthropicMsg<'a>>,
}
#[derive(Deserialize)]
struct OpenAiResp {
    choices: Vec<OpenAiChoice>,
    #[serde(default)]
    usage: OpenAiUsage,
}
#[derive(Deserialize, Default)]
struct OpenAiUsage {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,
}
#[derive(Deserialize)]
struct OpenAiChoice {
    message: OpenAiMsg,
}
#[derive(Deserialize)]
struct OpenAiMsg {
    #[serde(default)]
    content: String,
}

impl LlmBackend for OpenAiBackend {
    fn complete(&self, prompt: &str, max_tokens: u32) -> anyhow::Result<String> {
        self.complete_usage(prompt, max_tokens).map(|(t, _)| t)
    }
    fn complete_usage(&self, prompt: &str, max_tokens: u32) -> anyhow::Result<(String, LlmUsage)> {
        let body = OpenAiReq {
            model: &self.model,
            max_tokens,
            messages: vec![AnthropicMsg {
                role: "user",
                content: prompt,
            }],
        };
        let mut req = ureq::post(&format!("{}/v1/chat/completions", self.base_url))
            .timeout(self.timeout)
            .set("content-type", "application/json");
        if let Some(key) = &self.api_key {
            req = req.set("authorization", &format!("Bearer {key}"));
        }
        let resp: OpenAiResp = req
            .send_json(serde_json::to_value(&body)?)
            .with_context(|| format!("{} request failed", self.label))?
            .into_json()
            .context("decode OpenAI-compatible response")?;
        let usage = LlmUsage {
            input_tokens: resp.usage.prompt_tokens,
            output_tokens: resp.usage.completion_tokens,
            cost_usd: None,
        };
        let text = resp
            .choices
            .into_iter()
            .next()
            .map(|c| c.message.content)
            .ok_or_else(|| anyhow!("no choices in {} response", self.label))?;
        Ok((text, usage))
    }
    fn name(&self) -> &'static str {
        self.label
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct EnvGuard(&'static str, Option<String>);
    impl EnvGuard {
        fn set(k: &'static str, v: &str) -> Self {
            let prev = std::env::var(k).ok();
            std::env::set_var(k, v);
            Self(k, prev)
        }
        fn unset(k: &'static str) -> Self {
            let prev = std::env::var(k).ok();
            std::env::remove_var(k);
            Self(k, prev)
        }
    }
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match &self.1 {
                Some(v) => std::env::set_var(self.0, v),
                None => std::env::remove_var(self.0),
            }
        }
    }

    /// `codex` used to resolve to the OpenAI API backend, so an OPENAI_API_KEY
    /// in the environment must no longer pull the wrong backend in. Whether the
    /// Codex CLI is installed decides between `Some(codex-exec)` and `None`.
    #[test]
    fn codex_backend_is_the_codex_cli_not_the_openai_api() {
        let _l = crate::test_env_lock();
        let _key = EnvGuard::set("OPENAI_API_KEY", "sk-should-not-be-used");
        match backend_from_env(Some("codex")).unwrap() {
            Some(b) => assert_eq!(b.name(), "codex-exec"),
            None => assert!(
                !codex_on_path(),
                "codex is on PATH, so the backend must resolve"
            ),
        }
    }

    /// A stand-in `codex` that writes `TJ_IN_CLASSIFIER` into its `-o` file,
    /// then sleeps `FAKE_CODEX_SLEEP` seconds when that is set.
    #[cfg(unix)]
    fn fake_codex_dir() -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::TempDir::new().unwrap();
        let script = dir.path().join("codex");
        std::fs::write(
            &script,
            "#!/bin/sh\nout=\"\"\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = \"-o\" ]; then out=\"$2\"; shift; fi\n  shift\ndone\ncat > /dev/null\nprintf 'in_classifier=%s' \"$TJ_IN_CLASSIFIER\" > \"$out\"\nif [ -n \"$FAKE_CODEX_SLEEP\" ]; then exec sleep \"$FAKE_CODEX_SLEEP\"; fi\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        dir
    }

    #[cfg(unix)]
    fn path_with(dir: &std::path::Path) -> EnvGuard {
        let old = std::env::var("PATH").unwrap_or_default();
        EnvGuard::set("PATH", &format!("{}:{old}", dir.display()))
    }

    /// `codex exec` runs the user's ~/.codex hooks; without the marker a
    /// `dream`/`complete` run re-enters `ingest-hook` from inside itself.
    #[cfg(unix)]
    #[test]
    fn codex_child_runs_with_the_recursion_marker() {
        let _l = crate::test_env_lock();
        let dir = fake_codex_dir();
        let _path = path_with(dir.path());
        let _marker = EnvGuard::unset("TJ_IN_CLASSIFIER");
        let _sleep = EnvGuard::unset("FAKE_CODEX_SLEEP");

        let (answer, _) = CodexCliBackend { model: None }
            .complete_usage("classify me", 64)
            .unwrap();

        assert_eq!(answer, "in_classifier=1");
    }

    #[cfg(unix)]
    #[test]
    fn codex_output_file_is_removed_when_the_call_times_out() {
        let _l = crate::test_env_lock();
        let dir = fake_codex_dir();
        let _path = path_with(dir.path());
        let _timeout = EnvGuard::set("TJ_CODEX_TIMEOUT_SECS", "1");
        let _sleep = EnvGuard::set("FAKE_CODEX_SLEEP", "5");

        let res = CodexCliBackend { model: None }.complete_usage("classify me", 64);

        assert!(res.is_err(), "a wedged codex must time out");
        let prefix = format!("task-journal-codex-{}-", std::process::id());
        let left: Vec<_> = std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
            .collect();
        assert!(left.is_empty(), "codex temp file leaked: {left:?}");
    }

    /// The timeout error names the binary that hung, not always `claude -p`.
    #[cfg(unix)]
    #[test]
    fn codex_timeout_error_names_codex() {
        let _l = crate::test_env_lock();
        let dir = fake_codex_dir();
        let _path = path_with(dir.path());
        let _timeout = EnvGuard::set("TJ_CODEX_TIMEOUT_SECS", "1");
        let _sleep = EnvGuard::set("FAKE_CODEX_SLEEP", "5");

        let err = CodexCliBackend { model: None }
            .complete_usage("classify me", 64)
            .unwrap_err()
            .to_string();

        assert!(err.contains("`codex exec` timed out"), "{err}");
    }

    #[test]
    fn unknown_backend_errors() {
        let _l = crate::test_env_lock();
        assert!(backend_from_env(Some("nonsense")).is_err());
    }

    #[test]
    fn anthropic_unavailable_without_key_is_none() {
        let _l = crate::test_env_lock();
        let _g = EnvGuard::unset("ANTHROPIC_API_KEY");
        assert!(backend_from_env(Some("anthropic")).unwrap().is_none());
    }

    #[test]
    fn anthropic_with_key_resolves() {
        let _l = crate::test_env_lock();
        let _g = EnvGuard::set("ANTHROPIC_API_KEY", "k");
        let b = backend_from_env(Some("anthropic")).unwrap().unwrap();
        assert_eq!(b.name(), "anthropic");
    }

    #[test]
    fn ollama_always_resolves_no_key() {
        let _l = crate::test_env_lock();
        let b = backend_from_env(Some("ollama")).unwrap().unwrap();
        assert_eq!(b.name(), "ollama");
    }

    #[test]
    fn openai_calls_chat_completions_and_parses() {
        let mut server = mockito::Server::new();
        let m = server
            .mock("POST", "/v1/chat/completions")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                serde_json::json!({
                    "choices": [{"message": {"role": "assistant", "content": "hello from openai"}}]
                })
                .to_string(),
            )
            .create();
        let b = OpenAiBackend {
            api_key: Some("k".into()),
            model: "gpt-4o-mini".into(),
            base_url: server.url(),
            label: "openai",
            timeout: Duration::from_secs(5),
        };
        let out = b.complete("hi", 64).unwrap();
        m.assert();
        assert_eq!(out, "hello from openai");
    }

    #[test]
    fn anthropic_calls_messages_and_parses() {
        let mut server = mockito::Server::new();
        let m = server
            .mock("POST", "/v1/messages")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                serde_json::json!({
                    "content": [{"type": "text", "text": "hello from anthropic"}]
                })
                .to_string(),
            )
            .create();
        let b = AnthropicBackend {
            api_key: "k".into(),
            model: "claude-haiku-4-5-20251001".into(),
            base_url: server.url(),
            timeout: Duration::from_secs(5),
        };
        let out = b.complete("hi", 64).unwrap();
        m.assert();
        assert_eq!(out, "hello from anthropic");
    }
}
