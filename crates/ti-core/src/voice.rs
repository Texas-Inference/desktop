//! Local-first on-device speech-to-text transcription boundary (AB-305).
//!
//! Validates base64-encoded RIFF/WAVE payloads, writes audio strictly to a
//! `0o600` temporary file guarded by RAII drop cleanup, invokes a configured
//! local Whisper CLI with direct argv (zero shell interpolation) and a bounded
//! timeout, and guarantees zero residual audio files on disk on success, error,
//! crash, cancellation, or timeout.

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use base64::Engine as _;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::app::{CommandError, CommandResult};

/// Maximum decoded WAV payload size accepted for local transcription (10 MiB).
pub const MAX_AUDIO_BYTES: usize = 10 * 1024 * 1024;

/// Upper bound on base64 string length before decoding (prevents OOM DoS).
const MAX_BASE64_LEN: usize = (MAX_AUDIO_BYTES / 3 + 2) * 4;

/// Maximum captured stdout/stderr bytes from a local STT engine (1 MiB).
const MAX_OUTPUT_BYTES: u64 = 1024 * 1024;

/// Maximum characters of engine stderr included in a UI-facing `CommandError`.
const MAX_STDERR_ERROR_CHARS: usize = 512;

/// Default maximum wall-clock execution time for one transcription.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// Environment variable pointing to a local whisper binary (`whisper-cli`,
/// `whisper-cpp`, or `mlx_whisper`).
pub const ENV_WHISPER_BIN: &str = "TI_WHISPER_BIN";

/// Environment variable pointing to a local whisper model file.
pub const ENV_WHISPER_MODEL: &str = "TI_WHISPER_MODEL";

/// Result of a local speech-to-text transcription.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptResult {
    pub text: String,
    pub engine: String,
    pub duration_ms: u64,
}

/// Availability and configuration status of local on-device speech-to-text.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStatus {
    pub local_available: bool,
    pub engine: Option<String>,
    pub model_configured: bool,
}

/// Runtime configuration for local speech-to-text (env-backed in production,
/// directly injectable in unit tests).
#[derive(Debug, Clone)]
pub struct VoiceConfig {
    pub bin: Option<PathBuf>,
    pub model: Option<PathBuf>,
    pub temp_dir: PathBuf,
    pub timeout: Duration,
    pub search_path: Option<Vec<PathBuf>>,
}

impl VoiceConfig {
    /// Reads voice settings from the process environment.
    pub fn from_env() -> Self {
        let bin = std::env::var_os(ENV_WHISPER_BIN)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let model = std::env::var_os(ENV_WHISPER_MODEL)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let search_path = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect());
        Self {
            bin,
            model,
            temp_dir: std::env::temp_dir(),
            timeout: DEFAULT_TIMEOUT,
            search_path,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EngineKind {
    WhisperCpp,
    MlxWhisper,
}

#[derive(Debug, Clone)]
struct ResolvedEngine {
    kind: EngineKind,
    bin: PathBuf,
    model: Option<PathBuf>,
}

/// Inspects local speech-to-text availability from the process environment.
pub fn voice_status() -> VoiceStatus {
    voice_status_with_config(&VoiceConfig::from_env())
}

/// Inspects local speech-to-text availability using an explicit config.
pub fn voice_status_with_config(config: &VoiceConfig) -> VoiceStatus {
    match inspect_config(config) {
        Ok((status, _)) => status,
        Err(_) => VoiceStatus {
            local_available: false,
            engine: None,
            model_configured: false,
        },
    }
}

/// Transcribes a base64-encoded WAV payload using the locally configured
/// Whisper CLI engine.
pub async fn transcribe_audio(
    wav_base64: String,
    language: Option<String>,
) -> CommandResult<TranscriptResult> {
    transcribe_audio_with_config(&VoiceConfig::from_env(), &wav_base64, language.as_deref()).await
}

/// Transcribes a base64-encoded WAV payload using an explicit `VoiceConfig`.
pub async fn transcribe_audio_with_config(
    config: &VoiceConfig,
    wav_base64: &str,
    language: Option<&str>,
) -> CommandResult<TranscriptResult> {
    let started = Instant::now();
    let validated_lang = validate_language(language)?;
    let wav_bytes = decode_and_validate_wav(wav_base64)?;

    let (status, resolved) = inspect_config(config)?;
    let Some(engine) = resolved else {
        let detail = if status.engine.is_some() && !status.model_configured {
            "Local Whisper binary was found, but TI_WHISPER_MODEL is not configured."
        } else {
            "No local Whisper engine is installed. Set TI_WHISPER_BIN and TI_WHISPER_MODEL for local speech-to-text."
        };
        return Err(CommandError::new("stt_unavailable", detail));
    };

    // Guard the temporary WAV file with RAII drop cleanup before any work.
    let temp_wav = TempAudioFile::create(&config.temp_dir, &wav_bytes)?;
    let text = run_engine(
        &engine,
        temp_wav.path(),
        &config.temp_dir,
        validated_lang.as_deref(),
        config.timeout,
    )
    .await?;

    // Explicitly drop temp_wav before returning (also runs on any early error/panic).
    drop(temp_wav);

    Ok(TranscriptResult {
        text,
        engine: "local_whisper".to_string(),
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

/// Validates that a configured path has no NUL bytes and no `..` traversal.
fn validate_path_safe(path: &Path) -> CommandResult<()> {
    let raw = path.as_os_str();
    if raw.is_empty() {
        return Err(CommandError::new(
            "audio_invalid",
            "Voice configuration path is empty.",
        ));
    }
    if raw.to_string_lossy().contains('\0') {
        return Err(CommandError::new(
            "audio_invalid",
            "Voice configuration path contains a NUL byte.",
        ));
    }
    for component in path.components() {
        if matches!(component, Component::ParentDir) {
            return Err(CommandError::new(
                "audio_invalid",
                "Voice configuration path cannot contain parent directory traversal ('..').",
            ));
        }
    }
    Ok(())
}

/// Validates an optional BCP-47 / ISO-639 language tag against a strict
/// allowlist so shell metacharacters and CLI flags can never pass through.
pub fn validate_language(language: Option<&str>) -> CommandResult<Option<String>> {
    let Some(raw) = language else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Ok(None);
    }
    let bytes = raw.as_bytes();
    if bytes.len() < 2 || bytes.len() > 16 {
        return Err(CommandError::new(
            "audio_invalid",
            "Language code must be 2 to 16 ASCII characters.",
        ));
    }
    if !bytes[0].is_ascii_alphabetic() {
        return Err(CommandError::new(
            "audio_invalid",
            "Language code must start with an ASCII letter.",
        ));
    }
    if bytes.last() == Some(&b'-') {
        return Err(CommandError::new(
            "audio_invalid",
            "Language code cannot end with a hyphen.",
        ));
    }
    let mut prev_hyphen = false;
    for &b in bytes {
        if b == b'-' {
            if prev_hyphen {
                return Err(CommandError::new(
                    "audio_invalid",
                    "Language code cannot contain consecutive hyphens.",
                ));
            }
            prev_hyphen = true;
        } else if b.is_ascii_alphanumeric() {
            prev_hyphen = false;
        } else {
            return Err(CommandError::new(
                "audio_invalid",
                "Language code contains invalid characters.",
            ));
        }
    }
    Ok(Some(raw.to_string()))
}

/// Decodes standard base64 and verifies RIFF/WAVE header, payload size, and
/// non-empty PCM frames.
pub fn decode_and_validate_wav(wav_base64: &str) -> CommandResult<Vec<u8>> {
    let trimmed = wav_base64.trim();
    if trimmed.is_empty() {
        return Err(CommandError::new(
            "audio_invalid",
            "Audio payload is empty.",
        ));
    }
    if trimmed.len() > MAX_BASE64_LEN {
        return Err(CommandError::new(
            "audio_too_large",
            "Audio payload exceeds the 10 MiB limit.",
        ));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(trimmed)
        .map_err(|_| CommandError::new("audio_invalid", "Audio payload is not valid base64."))?;
    if bytes.len() > MAX_AUDIO_BYTES {
        return Err(CommandError::new(
            "audio_too_large",
            "Audio payload exceeds the 10 MiB limit.",
        ));
    }
    validate_wav_bytes(&bytes)?;
    Ok(bytes)
}

/// Validates a RIFF/WAVE byte buffer, requiring valid `fmt ` metadata and at
/// least one complete frame of PCM audio in the `data` chunk.
pub fn validate_wav_bytes(bytes: &[u8]) -> CommandResult<()> {
    if bytes.len() < 44 {
        return Err(CommandError::new(
            "audio_invalid",
            "Audio payload is too short to be a valid WAV file.",
        ));
    }
    if &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(CommandError::new(
            "audio_invalid",
            "Audio payload must be a RIFF/WAVE file.",
        ));
    }

    let mut fmt_block_align: Option<usize> = None;
    let mut data_bytes: Option<usize> = None;
    let mut offset: usize = 12;
    let mut chunks_seen: usize = 0;

    while offset + 8 <= bytes.len() && chunks_seen < 64 {
        chunks_seen += 1;
        let chunk_id = &bytes[offset..offset + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let data_start = offset + 8;

        if chunk_id == b"fmt " {
            if chunk_size < 16
                || data_start
                    .checked_add(16)
                    .is_none_or(|end| end > bytes.len())
            {
                return Err(CommandError::new(
                    "audio_invalid",
                    "WAV fmt chunk is truncated or malformed.",
                ));
            }
            let audio_format = u16::from_le_bytes([bytes[data_start], bytes[data_start + 1]]);
            let channels = u16::from_le_bytes([bytes[data_start + 2], bytes[data_start + 3]]);
            let sample_rate = u32::from_le_bytes([
                bytes[data_start + 4],
                bytes[data_start + 5],
                bytes[data_start + 6],
                bytes[data_start + 7],
            ]);
            let block_align = u16::from_le_bytes([bytes[data_start + 12], bytes[data_start + 13]]);
            let bits_per_sample =
                u16::from_le_bytes([bytes[data_start + 14], bytes[data_start + 15]]);

            let format_ok = matches!(audio_format, 1 | 3 | 0xFFFE);
            let channels_ok = (1..=8).contains(&channels);
            let rate_ok = (8_000..=192_000).contains(&sample_rate);
            let bits_ok = matches!(bits_per_sample, 8 | 16 | 24 | 32);
            if !format_ok || !channels_ok || !rate_ok || !bits_ok || block_align == 0 {
                return Err(CommandError::new(
                    "audio_invalid",
                    "Unsupported or malformed WAV audio format.",
                ));
            }
            fmt_block_align = Some(block_align as usize);
        } else if chunk_id == b"data" {
            let available = bytes.len().saturating_sub(data_start);
            data_bytes = Some(available.min(chunk_size));
        }

        // RIFF chunks are padded to an even byte boundary.
        let padded = chunk_size.checked_add(chunk_size & 1);
        let Some(next) = padded.and_then(|p| data_start.checked_add(p)) else {
            break;
        };
        if next <= offset {
            break;
        }
        offset = next;
    }

    let Some(block_align) = fmt_block_align else {
        return Err(CommandError::new(
            "audio_invalid",
            "WAV file is missing a valid fmt chunk.",
        ));
    };
    let Some(pcm_len) = data_bytes else {
        return Err(CommandError::new(
            "audio_invalid",
            "WAV file is missing a data chunk.",
        ));
    };
    if pcm_len < block_align {
        return Err(CommandError::new(
            "audio_invalid",
            "WAV file contains no audio frames.",
        ));
    }
    Ok(())
}

fn classify_engine(path: &Path) -> (EngineKind, String) {
    let name = path
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or("whisper-cli")
        .to_ascii_lowercase();
    if name.contains("mlx_whisper") {
        (EngineKind::MlxWhisper, "mlx_whisper".to_string())
    } else if name.contains("whisper-cpp") {
        (EngineKind::WhisperCpp, "whisper-cpp".to_string())
    } else {
        (EngineKind::WhisperCpp, "whisper-cli".to_string())
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn find_on_path(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let candidates: Vec<String> = if cfg!(windows) && !name.ends_with(".exe") {
        vec![format!("{name}.exe"), name.to_string()]
    } else {
        vec![name.to_string()]
    };
    for dir in dirs {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for cand in &candidates {
            let full = dir.join(cand);
            if is_executable_file(&full) {
                return Some(full);
            }
        }
    }
    None
}

fn inspect_config(config: &VoiceConfig) -> CommandResult<(VoiceStatus, Option<ResolvedEngine>)> {
    if let Some(bin) = &config.bin {
        validate_path_safe(bin)?;
    }
    if let Some(model) = &config.model {
        validate_path_safe(model)?;
    }

    let search_dirs = config.search_path.as_deref().unwrap_or(&[]);

    // Resolve binary: explicit TI_WHISPER_BIN first, else well-known CLI names on PATH.
    let resolved_bin = if let Some(bin) = &config.bin {
        let is_bare = bin.components().count() == 1
            && matches!(bin.components().next(), Some(Component::Normal(_)));
        if is_bare {
            bin.to_str().and_then(|s| find_on_path(s, search_dirs))
        } else if is_executable_file(bin) {
            Some(bin.clone())
        } else {
            None
        }
    } else {
        ["whisper-cli", "whisper-cpp", "mlx_whisper"]
            .iter()
            .find_map(|name| find_on_path(name, search_dirs))
    };

    let Some(bin_path) = resolved_bin else {
        let model_configured = config.model.as_ref().is_some_and(|m| m.is_file());
        return Ok((
            VoiceStatus {
                local_available: false,
                engine: None,
                model_configured,
            },
            None,
        ));
    };

    let (kind, engine_name) = classify_engine(&bin_path);
    match kind {
        EngineKind::WhisperCpp => {
            let model_path = config.model.as_ref().filter(|m| m.is_file()).cloned();
            let model_configured = model_path.is_some();
            let resolved = model_path.map(|model| ResolvedEngine {
                kind,
                bin: bin_path,
                model: Some(model),
            });
            Ok((
                VoiceStatus {
                    local_available: model_configured,
                    engine: Some(engine_name),
                    model_configured,
                },
                resolved,
            ))
        }
        EngineKind::MlxWhisper => {
            let model_path = config.model.clone();
            let model_configured = model_path.is_some();
            Ok((
                VoiceStatus {
                    local_available: true,
                    engine: Some(engine_name),
                    model_configured,
                },
                Some(ResolvedEngine {
                    kind,
                    bin: bin_path,
                    model: model_path,
                }),
            ))
        }
    }
}

fn random_hex_16() -> CommandResult<String> {
    let mut buf = [0u8; 16];
    getrandom::fill(&mut buf)
        .map_err(|e| CommandError::new("stt_failed", format!("RNG failed: {e}")))?;
    let mut out = String::with_capacity(32);
    for b in buf {
        out.push_str(&format!("{b:02x}"));
    }
    Ok(out)
}

/// RAII temporary WAV file created with `0o600` permissions (on Unix) and
/// unconditionally unlinked on `Drop`.
struct TempAudioFile {
    path: PathBuf,
}

impl TempAudioFile {
    fn create(dir: &Path, wav_bytes: &[u8]) -> CommandResult<Self> {
        let filename = format!("ti-voice-{}.wav", random_hex_16()?);
        let path = dir.join(filename);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&path).map_err(|e| {
            CommandError::new(
                "stt_failed",
                format!("Could not create temp audio file: {e}"),
            )
        })?;
        // Wrap immediately so any write/flush error still triggers Drop cleanup.
        let guard = Self { path };
        file.write_all(wav_bytes).map_err(|e| {
            CommandError::new(
                "stt_failed",
                format!("Could not write temp audio file: {e}"),
            )
        })?;
        file.flush().map_err(|e| {
            CommandError::new(
                "stt_failed",
                format!("Could not flush temp audio file: {e}"),
            )
        })?;
        drop(file);
        Ok(guard)
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempAudioFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// RAII temporary directory (`0o700` on Unix) for engines like `mlx_whisper`
/// that write a transcript file alongside execution.
struct TempOutputDir {
    path: PathBuf,
}

impl TempOutputDir {
    fn create(dir: &Path) -> CommandResult<Self> {
        let name = format!("ti-voice-out-{}", random_hex_16()?);
        let path = dir.join(name);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&path)
                .map_err(|e| {
                    CommandError::new(
                        "stt_failed",
                        format!("Could not create temp output directory: {e}"),
                    )
                })?;
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir(&path).map_err(|e| {
                CommandError::new(
                    "stt_failed",
                    format!("Could not create temp output directory: {e}"),
                )
            })?;
        }
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempOutputDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// RAII guard that `SIGKILL`s the isolated Unix process group (`-pgid`) on
/// timeout or future cancellation/drop so grandchild processes are never
/// orphaned. Disarmed only after `child.wait()` finishes normally.
#[cfg(unix)]
struct ProcessGroupGuard {
    pgid: Option<libc::pid_t>,
}

#[cfg(unix)]
impl ProcessGroupGuard {
    fn new(child_pid: Option<u32>) -> Self {
        let pgid = child_pid
            .and_then(|p| libc::pid_t::try_from(p).ok())
            .filter(|&p| p > 0);
        Self { pgid }
    }

    fn kill_group(&mut self) {
        if let Some(pgid) = self.pgid.take() {
            // SAFETY: `pgid > 0` was isolated by `cmd.process_group(0)` and has
            // not been reaped yet, so `-pgid` targets only this child's process
            // group.
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
        }
    }

    fn disarm(&mut self) {
        self.pgid = None;
    }
}

#[cfg(unix)]
impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        self.kill_group();
    }
}

fn read_file_bounded(path: &Path, limit: u64) -> std::io::Result<String> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    file.take(limit).read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn truncate_utf8(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}...")
    } else {
        taken
    }
}

async fn run_engine(
    engine: &ResolvedEngine,
    wav_path: &Path,
    temp_dir: &Path,
    language: Option<&str>,
    timeout: Duration,
) -> CommandResult<String> {
    let mut cmd = Command::new(&engine.bin);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let out_dir = match engine.kind {
        EngineKind::WhisperCpp => {
            if let Some(model) = &engine.model {
                cmd.arg("-m").arg(model);
            }
            cmd.arg("-f").arg(wav_path).arg("--no-timestamps");
            if let Some(lang) = language {
                cmd.arg("-l").arg(lang);
            }
            None
        }
        EngineKind::MlxWhisper => {
            let dir = TempOutputDir::create(temp_dir)?;
            cmd.arg(wav_path)
                .arg("--output-format")
                .arg("txt")
                .arg("--output-dir")
                .arg(dir.path());
            if let Some(model) = &engine.model {
                cmd.arg("--model").arg(model);
            }
            if let Some(lang) = language {
                cmd.arg("--language").arg(lang);
            }
            Some(dir)
        }
    };

    let mut child = cmd.spawn().map_err(|e| {
        CommandError::new(
            "stt_failed",
            format!("Failed to launch local speech-to-text engine: {e}"),
        )
    })?;
    // Declared after `child` so on future drop/cancellation it drops first and
    // SIGKILLs the isolated process group before `child` is reaped.
    #[cfg(unix)]
    let mut pg_guard = ProcessGroupGuard::new(child.id());

    let mut stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| CommandError::new("stt_failed", "Engine stdout pipe unavailable."))?;
    let mut stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| CommandError::new("stt_failed", "Engine stderr pipe unavailable."))?;

    let work = async {
        let read_out = async {
            let mut buf = Vec::new();
            {
                let mut limited = (&mut stdout_pipe).take(MAX_OUTPUT_BYTES);
                limited.read_to_end(&mut buf).await?;
            }
            // Drain excess output so verbose engines never deadlock on a full pipe.
            let _ = tokio::io::copy(&mut stdout_pipe, &mut tokio::io::sink()).await;
            Ok::<Vec<u8>, std::io::Error>(buf)
        };
        let read_err = async {
            let mut buf = Vec::new();
            {
                let mut limited = (&mut stderr_pipe).take(MAX_OUTPUT_BYTES);
                limited.read_to_end(&mut buf).await?;
            }
            // Drain excess stderr so verbose engines never deadlock on a full pipe.
            let _ = tokio::io::copy(&mut stderr_pipe, &mut tokio::io::sink()).await;
            Ok::<Vec<u8>, std::io::Error>(buf)
        };
        let (out_res, err_res, status_res) = tokio::join!(read_out, read_err, child.wait());
        (out_res, err_res, status_res)
    };

    let (out_res, err_res, status_res) = match tokio::time::timeout(timeout, work).await {
        Ok(res) => {
            #[cfg(unix)]
            pg_guard.disarm();
            res
        }
        Err(_) => {
            #[cfg(unix)]
            pg_guard.kill_group();
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(CommandError::new(
                "stt_timeout",
                "Local transcription timed out.",
            ));
        }
    };

    let status = status_res.map_err(|e| {
        CommandError::new(
            "stt_failed",
            format!("Failed waiting for local engine: {e}"),
        )
    })?;
    let stdout_bytes = out_res.unwrap_or_default();
    let stderr_bytes = err_res.unwrap_or_default();

    if !status.success() {
        let stderr_raw = String::from_utf8_lossy(&stderr_bytes);
        let stderr_text = truncate_utf8(stderr_raw.trim(), MAX_STDERR_ERROR_CHARS);
        let detail = if stderr_text.is_empty() {
            format!("Local transcription failed with exit status {status}.")
        } else {
            format!("Local transcription failed: {stderr_text}")
        };
        return Err(CommandError::new("stt_failed", detail));
    }

    let raw_text = if let Some(dir) = &out_dir {
        let stem = wav_path.file_stem().unwrap_or_default();
        let txt_path = dir.path().join(format!("{}.txt", stem.to_string_lossy()));
        match read_file_bounded(&txt_path, MAX_OUTPUT_BYTES) {
            Ok(content) => content,
            Err(_) => String::from_utf8_lossy(&stdout_bytes).into_owned(),
        }
    } else {
        String::from_utf8_lossy(&stdout_bytes).into_owned()
    };

    Ok(sanitize_transcript(&raw_text))
}

/// Strips dangerous ASCII control characters (keeping newlines and tabs) and
/// trims surrounding whitespace.
fn sanitize_transcript(raw: &str) -> String {
    raw.chars()
        .filter(|&c| !c.is_control() || c == '\n' || c == '\t')
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Generates a valid minimal 16 kHz mono 16-bit PCM WAV buffer with
    /// `num_samples` non-empty samples.
    pub fn make_test_wav(num_samples: usize) -> Vec<u8> {
        let sample_rate: u32 = 16_000;
        let channels: u16 = 1;
        let bits_per_sample: u16 = 16;
        let block_align = channels * (bits_per_sample / 8);
        let byte_rate = sample_rate * u32::from(block_align);
        let data_size = (num_samples * usize::from(block_align)) as u32;
        let riff_size = 36u32 + data_size;

        let mut buf = Vec::with_capacity(44 + data_size as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&riff_size.to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&channels.to_le_bytes());
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&byte_rate.to_le_bytes());
        buf.extend_from_slice(&block_align.to_le_bytes());
        buf.extend_from_slice(&bits_per_sample.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_size.to_le_bytes());
        for i in 0..num_samples {
            let sample = ((i % 256) as i16).wrapping_mul(64);
            buf.extend_from_slice(&sample.to_le_bytes());
        }
        buf
    }

    fn encode_b64(bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    #[cfg(unix)]
    fn write_mock_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, body).expect("write mock script");
        let mut perms = std::fs::metadata(&path).expect("metadata").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).expect("chmod");
        path
    }

    fn count_entries(dir: &Path) -> usize {
        std::fs::read_dir(dir)
            .expect("read_dir")
            .filter_map(Result::ok)
            .count()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn valid_wav_transcribes_through_local_whisper_and_deletes_temp_file() {
        let scratch = tempfile::tempdir().expect("tempdir");
        let audio_tmp = tempfile::tempdir().expect("audio temp");
        let model = scratch.path().join("ggml-base.bin");
        std::fs::write(&model, b"fake-model").expect("write model");

        // Mock whisper-cli verifies the wav file exists, has strict 0600 permissions, and prints transcript.
        let bin = write_mock_script(
            scratch.path(),
            "whisper-cli",
            "#!/bin/sh\n\
             wav=\"\"\n\
             lang=\"\"\n\
             while [ $# -gt 0 ]; do\n\
               case \"$1\" in\n\
                 -f) wav=\"$2\"; shift 2 ;;\n\
                 -l) lang=\"$2\"; shift 2 ;;\n\
                 -m) shift 2 ;;\n\
                 *) shift ;;\n\
               esac\n\
             done\n\
             [ -f \"$wav\" ] || { echo 'missing wav' >&2; exit 2; }\n\
             mode=$(ls -l \"$wav\" | awk '{print substr($1, 1, 10)}')\n\
             [ \"$mode\" = \"-rw-------\" ] || { echo \"bad mode: $mode\" >&2; exit 3; }\n\
             printf '  hello from local whisper (%s)  \\n' \"$lang\"\n",
        );

        let config = VoiceConfig {
            bin: Some(bin),
            model: Some(model),
            temp_dir: audio_tmp.path().to_path_buf(),
            timeout: Duration::from_secs(5),
            search_path: Some(vec![]),
        };

        let status = voice_status_with_config(&config);
        assert!(status.local_available);
        assert_eq!(status.engine.as_deref(), Some("whisper-cli"));
        assert!(status.model_configured);

        let wav_b64 = encode_b64(&make_test_wav(1600));
        let res = transcribe_audio_with_config(&config, &wav_b64, Some("en-US"))
            .await
            .expect("transcription should succeed");
        assert_eq!(res.text, "hello from local whisper (en-US)");
        assert_eq!(res.engine, "local_whisper");
        assert_eq!(
            count_entries(audio_tmp.path()),
            0,
            "temp audio file must be deleted on success"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn temp_audio_file_is_0600_and_deleted_on_error_and_timeout() {
        use std::os::unix::fs::PermissionsExt;

        let scratch = tempfile::tempdir().expect("tempdir");
        let audio_tmp = tempfile::tempdir().expect("audio temp");
        let perm_record = scratch.path().join("perm.txt");
        let model = scratch.path().join("ggml-tiny.bin");
        std::fs::write(&model, b"fake-model").expect("write model");

        // Verify TempAudioFile creates 0o600 directly.
        {
            let guard = TempAudioFile::create(audio_tmp.path(), &make_test_wav(32))
                .expect("create temp wav");
            let mode = std::fs::metadata(guard.path())
                .expect("stat temp wav")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "temp audio file must be 0o600");
            assert_eq!(count_entries(audio_tmp.path()), 1);
        }
        assert_eq!(count_entries(audio_tmp.path()), 0, "RAII drop must unlink");

        // 1) Engine crashes with non-zero exit code.
        let crash_bin = write_mock_script(
            scratch.path(),
            "whisper-cli",
            &format!(
                "#!/bin/sh\n\
                 echo checked > {}\n\
                 echo 'segfault simulated' >&2\n\
                 exit 139\n",
                perm_record.display()
            ),
        );
        let crash_cfg = VoiceConfig {
            bin: Some(crash_bin),
            model: Some(model.clone()),
            temp_dir: audio_tmp.path().to_path_buf(),
            timeout: Duration::from_secs(5),
            search_path: Some(vec![]),
        };
        let wav_b64 = encode_b64(&make_test_wav(320));
        let err = transcribe_audio_with_config(&crash_cfg, &wav_b64, None)
            .await
            .expect_err("crash must fail");
        assert_eq!(err.code, "stt_failed");
        assert!(err.message.contains("segfault simulated"));
        assert_eq!(
            count_entries(audio_tmp.path()),
            0,
            "0 residual files after engine crash"
        );

        // 2) Engine hangs past bounded timeout.
        let slow_bin = write_mock_script(scratch.path(), "whisper-slow", "#!/bin/sh\nsleep 10\n");
        let timeout_cfg = VoiceConfig {
            bin: Some(slow_bin),
            model: Some(model),
            temp_dir: audio_tmp.path().to_path_buf(),
            timeout: Duration::from_millis(120),
            search_path: Some(vec![]),
        };
        let err = transcribe_audio_with_config(&timeout_cfg, &wav_b64, None)
            .await
            .expect_err("timeout must fail");
        assert_eq!(err.code, "stt_timeout");
        assert_eq!(
            count_entries(audio_tmp.path()),
            0,
            "0 residual files after engine timeout"
        );
    }

    #[tokio::test]
    async fn rejects_malformed_non_wav_empty_frames_and_oversized_inputs() {
        let scratch = tempfile::tempdir().expect("tempdir");
        let cfg = VoiceConfig {
            bin: None,
            model: None,
            temp_dir: scratch.path().to_path_buf(),
            timeout: Duration::from_secs(5),
            search_path: Some(vec![]),
        };

        // Empty payload.
        let err = transcribe_audio_with_config(&cfg, "   ", None)
            .await
            .expect_err("empty must fail");
        assert_eq!(err.code, "audio_invalid");

        // Malformed base64.
        let err = transcribe_audio_with_config(&cfg, "!!!not-base64!!!", None)
            .await
            .expect_err("bad b64 must fail");
        assert_eq!(err.code, "audio_invalid");

        // Non-WAV binary payload (e.g., PNG header).
        let err = transcribe_audio_with_config(&cfg, &encode_b64(&[0x89; 64]), None)
            .await
            .expect_err("non-wav must fail");
        assert_eq!(err.code, "audio_invalid");

        // Valid WAV header with 0 PCM frames.
        let empty_wav = make_test_wav(0);
        let err = transcribe_audio_with_config(&cfg, &encode_b64(&empty_wav), None)
            .await
            .expect_err("empty pcm frames must fail");
        assert_eq!(err.code, "audio_invalid");

        // Oversized (> 10 MiB) payload rejected before writing anything.
        let huge = vec![b'A'; MAX_BASE64_LEN + 16];
        let huge_str = String::from_utf8(huge).expect("ascii");
        let err = transcribe_audio_with_config(&cfg, &huge_str, None)
            .await
            .expect_err("oversized must fail");
        assert_eq!(err.code, "audio_too_large");

        // Decoded size > 10 MiB.
        let big_wav = vec![0u8; MAX_AUDIO_BYTES + 4];
        let err = transcribe_audio_with_config(&cfg, &encode_b64(&big_wav), None)
            .await
            .expect_err("decoded oversized must fail");
        assert_eq!(err.code, "audio_too_large");

        // Valid WAV when no local engine is configured -> stt_unavailable.
        let valid_wav = encode_b64(&make_test_wav(160));
        let err = transcribe_audio_with_config(&cfg, &valid_wav, None)
            .await
            .expect_err("unconfigured engine must return stt_unavailable");
        assert_eq!(err.code, "stt_unavailable");
        assert_eq!(count_entries(scratch.path()), 0);
    }

    #[tokio::test]
    async fn rejects_command_injection_in_language_and_path_traversal_in_config() {
        let scratch = tempfile::tempdir().expect("tempdir");
        let valid_wav = encode_b64(&make_test_wav(160));

        // Injection vectors in `language`.
        let base_cfg = VoiceConfig {
            bin: None,
            model: None,
            temp_dir: scratch.path().to_path_buf(),
            timeout: Duration::from_secs(5),
            search_path: Some(vec![]),
        };
        for bad_lang in [
            "; rm -rf /",
            "en; whoami",
            "$(cat /etc/passwd)",
            "en`id`",
            "--output-file=/tmp/pwn",
            "-m",
            "en/../../etc/passwd",
            "en\n--bad",
            "a",
            "en--us",
            "en-",
            "123",
            "english-language-too-long",
        ] {
            let err = transcribe_audio_with_config(&base_cfg, &valid_wav, Some(bad_lang))
                .await
                .expect_err(&format!("language {bad_lang:?} must be rejected"));
            assert_eq!(err.code, "audio_invalid", "bad_lang={bad_lang:?}");
        }

        // Valid BCP-47 languages pass validation.
        assert_eq!(
            validate_language(Some("en")).unwrap().as_deref(),
            Some("en")
        );
        assert_eq!(
            validate_language(Some("en-US")).unwrap().as_deref(),
            Some("en-US")
        );
        assert_eq!(
            validate_language(Some("zh-Hans")).unwrap().as_deref(),
            Some("zh-Hans")
        );
        assert_eq!(validate_language(None).unwrap(), None);

        // Path traversal in TI_WHISPER_BIN fails closed.
        let bad_bin_cfg = VoiceConfig {
            bin: Some(PathBuf::from("/usr/local/bin/../../bin/sh")),
            model: None,
            temp_dir: scratch.path().to_path_buf(),
            timeout: Duration::from_secs(5),
            search_path: Some(vec![]),
        };
        let err = transcribe_audio_with_config(&bad_bin_cfg, &valid_wav, None)
            .await
            .expect_err("path traversal in bin must fail closed");
        assert_eq!(err.code, "audio_invalid");
        assert!(!voice_status_with_config(&bad_bin_cfg).local_available);

        // Path traversal in TI_WHISPER_MODEL fails closed.
        let bad_model_cfg = VoiceConfig {
            bin: None,
            model: Some(PathBuf::from("../secret/model.bin")),
            temp_dir: scratch.path().to_path_buf(),
            timeout: Duration::from_secs(5),
            search_path: Some(vec![]),
        };
        let err = transcribe_audio_with_config(&bad_model_cfg, &valid_wav, None)
            .await
            .expect_err("path traversal in model must fail closed");
        assert_eq!(err.code, "audio_invalid");
        assert!(!voice_status_with_config(&bad_model_cfg).local_available);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn mlx_whisper_transcribes_and_leaves_zero_residual_files_or_dirs() {
        let scratch = tempfile::tempdir().expect("tempdir");
        let audio_tmp = tempfile::tempdir().expect("audio temp");

        let bin = write_mock_script(
            scratch.path(),
            "mlx_whisper",
            "#!/bin/sh\n\
             wav=\"$1\"; shift\n\
             outdir=\"\"\n\
             while [ $# -gt 0 ]; do\n\
               case \"$1\" in\n\
                 --output-dir) outdir=\"$2\"; shift 2 ;;\n\
                 --output-format|--model|--language) shift 2 ;;\n\
                 *) shift ;;\n\
               esac\n\
             done\n\
             stem=$(basename \"$wav\" .wav)\n\
             printf 'مرحبا world\\007!\\n' > \"$outdir/$stem.txt\"\n",
        );

        let cfg = VoiceConfig {
            bin: Some(bin),
            model: None,
            temp_dir: audio_tmp.path().to_path_buf(),
            timeout: Duration::from_secs(5),
            search_path: Some(vec![]),
        };
        let status = voice_status_with_config(&cfg);
        assert!(status.local_available);
        assert_eq!(status.engine.as_deref(), Some("mlx_whisper"));

        let res = transcribe_audio_with_config(&cfg, &encode_b64(&make_test_wav(320)), None)
            .await
            .expect("mlx_whisper should succeed");
        assert_eq!(res.text, "مرحبا world!");
        assert_eq!(res.engine, "local_whisper");
        assert_eq!(
            count_entries(audio_tmp.path()),
            0,
            "both wav file and mlx output dir must be cleaned up"
        );
    }

    #[test]
    fn temp_audio_file_is_deleted_even_on_panic_unwind() {
        let audio_tmp = tempfile::tempdir().expect("audio temp");
        let dir = audio_tmp.path().to_path_buf();
        let wav = make_test_wav(64);
        let outcome = std::panic::catch_unwind(move || {
            let _guard = TempAudioFile::create(&dir, &wav).expect("create temp wav");
            assert_eq!(count_entries(&dir), 1);
            panic!("simulated panic while holding temp wav");
        });
        assert!(outcome.is_err());
        assert_eq!(
            count_entries(audio_tmp.path()),
            0,
            "RAII drop must unlink temp wav on panic unwind"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn drains_verbose_stderr_over_2_mib_without_pipe_deadlock() {
        let scratch = tempfile::tempdir().expect("tempdir");
        let audio_tmp = tempfile::tempdir().expect("audio temp");
        let model = scratch.path().join("ggml-base.bin");
        std::fs::write(&model, b"fake-model").expect("write model");

        // Emit 2.5 MiB on stderr (well above 1 MiB cap + OS pipe buffer) then print transcript.
        let bin = write_mock_script(
            scratch.path(),
            "whisper-cli",
            "#!/bin/sh\n\
             dd if=/dev/zero bs=65536 count=40 2>/dev/null | tr '\\0' 'x' >&2\n\
             printf 'transcript after verbose stderr\\n'\n",
        );
        let cfg = VoiceConfig {
            bin: Some(bin),
            model: Some(model),
            temp_dir: audio_tmp.path().to_path_buf(),
            timeout: Duration::from_secs(5),
            search_path: Some(vec![]),
        };
        let res = transcribe_audio_with_config(&cfg, &encode_b64(&make_test_wav(320)), None)
            .await
            .expect("verbose stderr must drain cleanly without pipe deadlock");
        assert_eq!(res.text, "transcript after verbose stderr");
        assert_eq!(count_entries(audio_tmp.path()), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_kills_entire_process_group_including_grandchildren() {
        let scratch = tempfile::tempdir().expect("tempdir");
        let audio_tmp = tempfile::tempdir().expect("audio temp");
        let model = scratch.path().join("ggml-base.bin");
        std::fs::write(&model, b"fake-model").expect("write model");

        let pid_file = scratch.path().join("grandchild.pid");
        let bin = write_mock_script(
            scratch.path(),
            "whisper-cli",
            &format!(
                "#!/bin/sh\n\
                 sleep 30 &\n\
                 printf '%s\\n' \"$!\" > '{}'\n\
                 wait\n",
                pid_file.display(),
            ),
        );
        let cfg = VoiceConfig {
            bin: Some(bin),
            model: Some(model),
            temp_dir: audio_tmp.path().to_path_buf(),
            timeout: Duration::from_millis(1500),
            search_path: Some(vec![]),
        };

        let err = transcribe_audio_with_config(&cfg, &encode_b64(&make_test_wav(160)), None)
            .await
            .expect_err("hanging wrapper must time out");
        assert_eq!(err.code, "stt_timeout");
        assert_eq!(count_entries(audio_tmp.path()), 0);

        let gpid_str = std::fs::read_to_string(&pid_file)
            .expect("wrapper script should have recorded grandchild pid");
        let gpid: libc::pid_t = gpid_str.trim().parse().expect("valid pid");
        assert!(gpid > 0);

        // Give the OS kernel a brief moment to reap the SIGKILLed grandchild.
        let mut dead = false;
        for _ in 0..50 {
            let rc = unsafe { libc::kill(gpid, 0) };
            if rc == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
                dead = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            dead,
            "grandchild pid {gpid} must be dead after process-group SIGKILL"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ignores_non_executable_files_and_empty_path_segments() {
        use std::os::unix::fs::PermissionsExt;

        let scratch = tempfile::tempdir().expect("tempdir");
        let audio_tmp = tempfile::tempdir().expect("audio temp");
        let model = scratch.path().join("ggml-base.bin");
        std::fs::write(&model, b"fake-model").expect("write model");

        let non_exec = scratch.path().join("whisper-cli");
        std::fs::write(&non_exec, "#!/bin/sh\necho hi\n").expect("write file");
        let mut perms = std::fs::metadata(&non_exec).expect("meta").permissions();
        perms.set_mode(0o644);
        std::fs::set_permissions(&non_exec, perms).expect("chmod 0644");

        // Explicit non-executable binary path must report unavailable.
        let explicit_cfg = VoiceConfig {
            bin: Some(non_exec.clone()),
            model: Some(model.clone()),
            temp_dir: audio_tmp.path().to_path_buf(),
            timeout: Duration::from_secs(5),
            search_path: Some(vec![]),
        };
        assert!(!voice_status_with_config(&explicit_cfg).local_available);
        let err =
            transcribe_audio_with_config(&explicit_cfg, &encode_b64(&make_test_wav(160)), None)
                .await
                .expect_err("non-executable binary must fail closed as stt_unavailable");
        assert_eq!(err.code, "stt_unavailable");

        // PATH with empty segment + dir containing 0644 file must skip both.
        let path_cfg = VoiceConfig {
            bin: None,
            model: Some(model),
            temp_dir: audio_tmp.path().to_path_buf(),
            timeout: Duration::from_secs(5),
            search_path: Some(vec![PathBuf::from(""), scratch.path().to_path_buf()]),
        };
        assert!(!voice_status_with_config(&path_cfg).local_available);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn caps_mlx_txt_output_and_truncates_utf8_stderr_safely() {
        let scratch = tempfile::tempdir().expect("tempdir");
        let audio_tmp = tempfile::tempdir().expect("audio temp");
        let model = scratch.path().join("ggml-base.bin");
        std::fs::write(&model, b"fake-model").expect("write model");

        // 1) mlx_whisper writing a 1.5 MiB .txt file is capped at MAX_OUTPUT_BYTES.
        let mlx_bin = write_mock_script(
            scratch.path(),
            "mlx_whisper",
            "#!/bin/sh\n\
             wav=\"$1\"; shift\n\
             outdir=\"\"\n\
             while [ $# -gt 0 ]; do\n\
               case \"$1\" in\n\
                 --output-dir) outdir=\"$2\"; shift 2 ;;\n\
                 --output-format|--model|--language) shift 2 ;;\n\
                 *) shift ;;\n\
               esac\n\
             done\n\
             stem=$(basename \"$wav\" .wav)\n\
             dd if=/dev/zero bs=65536 count=24 2>/dev/null | tr '\\0' 'a' > \"$outdir/$stem.txt\"\n",
        );
        let mlx_cfg = VoiceConfig {
            bin: Some(mlx_bin),
            model: None,
            temp_dir: audio_tmp.path().to_path_buf(),
            timeout: Duration::from_secs(5),
            search_path: Some(vec![]),
        };
        let res = transcribe_audio_with_config(&mlx_cfg, &encode_b64(&make_test_wav(160)), None)
            .await
            .expect("mlx bounded read should succeed");
        assert_eq!(res.text.len(), MAX_OUTPUT_BYTES as usize);
        assert_eq!(count_entries(audio_tmp.path()), 0);

        // 2) Long multi-byte UTF-8 stderr is truncated cleanly on a char boundary.
        let loud_fail = write_mock_script(
            scratch.path(),
            "whisper-cli",
            "#!/bin/sh\n\
             i=0\n\
             while [ $i -lt 200 ]; do\n\
               printf '⚠️error-🚀-' >&2\n\
               i=$((i + 1))\n\
             done\n\
             exit 1\n",
        );
        let fail_cfg = VoiceConfig {
            bin: Some(loud_fail),
            model: Some(model),
            temp_dir: audio_tmp.path().to_path_buf(),
            timeout: Duration::from_secs(5),
            search_path: Some(vec![]),
        };
        let err = transcribe_audio_with_config(&fail_cfg, &encode_b64(&make_test_wav(160)), None)
            .await
            .expect_err("failing binary must return error");
        assert_eq!(err.code, "stt_failed");
        assert!(err.message.ends_with("..."));
        assert!(err.message.chars().count() <= MAX_STDERR_ERROR_CHARS + 64);
        assert_eq!(count_entries(audio_tmp.path()), 0);
    }
}
