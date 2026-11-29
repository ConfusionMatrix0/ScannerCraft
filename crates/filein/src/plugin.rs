//! Zero-rebuild out-of-process decoder plugins (`research/file-input.md` §4.1).
//!
//! Discovers `*.ron` manifest files in configured `decoders/` directories and wraps each
//! available external executable in an [`ExternalDecoder`] implementing [`InputDecoder`].
//! Uses direct `std::process::Command` invocation (no shell) and zero `unsafe` code.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use imgproc::Image16;
use serde::{Deserialize, Serialize};

use crate::{
    DecodeOptions, Error, InputDecoder, LoadedImage, ProbeConfidence, SourceInfo, ext_lower,
};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Optional magic-byte rule inside a [`PluginManifest`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MagicRule {
    pub offset: usize,
    /// Lowercase or uppercase hexadecimal byte sequence (e.g. `"6674797063727820"`).
    pub hex: String,
}

/// Output transfer contract for an external decoder executable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum OutputFormat {
    /// External command writes a 16-bit linear TIFF to `{output}`.
    #[default]
    Tiff16File,
    /// External command writes a 16-bit big-endian binary PPM (`P6`, `maxval = 65535`) to stdout.
    Ppm16Stdout,
}

/// Manifest schema for `decoders/*.ron` (`file-input.md` §4.1).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    #[serde(default = "default_category")]
    pub category: String,
    pub extensions: Vec<String>,
    #[serde(default)]
    pub magic: Vec<MagicRule>,
    #[serde(default = "default_priority")]
    pub priority: i32,
    pub command: String,
    pub args: Vec<String>,
    #[serde(default)]
    pub output_format: OutputFormat,
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
}

fn default_category() -> String {
    "Camera RAW".into()
}
fn default_priority() -> i32 {
    60
}
fn default_timeout() -> u64 {
    120
}

struct CompiledMagic {
    offset: usize,
    bytes: Vec<u8>,
}

/// Runtime-discovered external decoder backed by a standalone executable.
pub struct ExternalDecoder {
    manifest: PluginManifest,
    manifest_path: PathBuf,
    executable: PathBuf,
    exts: Vec<String>,
    magic: Vec<CompiledMagic>,
}

impl ExternalDecoder {
    /// Parse a `.ron` manifest and resolve its executable. Returns `Ok(None)` when the
    /// configured command is not installed on this machine.
    pub fn from_manifest_file(manifest_path: &Path) -> Result<Option<Self>, Error> {
        let text = std::fs::read_to_string(manifest_path)?;
        let manifest: PluginManifest = ron::from_str(&text).map_err(|e| Error::Manifest {
            path: manifest_path.to_path_buf(),
            message: e.to_string(),
        })?;

        let Some(executable) = resolve_executable(&manifest.command, manifest_path.parent()) else {
            log::debug!(
                "filein: skipping plugin '{}' ({}): command '{}' not found",
                manifest.id,
                manifest_path.display(),
                manifest.command
            );
            return Ok(None);
        };

        let exts = manifest
            .extensions
            .iter()
            .map(|e| e.trim_start_matches('.').to_ascii_lowercase())
            .filter(|e| !e.is_empty())
            .collect();

        let mut magic = Vec::new();
        for rule in &manifest.magic {
            if let Some(bytes) = decode_hex(&rule.hex) {
                magic.push(CompiledMagic {
                    offset: rule.offset,
                    bytes,
                });
            }
        }

        Ok(Some(Self {
            manifest,
            manifest_path: manifest_path.to_path_buf(),
            executable,
            exts,
            magic,
        }))
    }
}

/// Scan `dir` for `*.ron` plugin manifests and return all decoders whose executables exist.
pub fn discover_dir(dir: &Path) -> Vec<ExternalDecoder> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("ron"))
        })
        .collect();
    paths.sort();

    let mut out = Vec::new();
    for p in paths {
        match ExternalDecoder::from_manifest_file(&p) {
            Ok(Some(dec)) => out.push(dec),
            Ok(None) => {}
            Err(e) => log::warn!(
                "filein: ignoring invalid plugin manifest {}: {e}",
                p.display()
            ),
        }
    }
    out
}

impl InputDecoder for ExternalDecoder {
    fn id(&self) -> &str {
        &self.manifest.id
    }

    fn display_name(&self) -> &str {
        &self.manifest.name
    }

    fn category(&self) -> &str {
        &self.manifest.category
    }

    fn priority(&self) -> i32 {
        self.manifest.priority
    }

    fn extensions(&self) -> &[String] {
        &self.exts
    }

    fn is_external(&self) -> bool {
        true
    }

    fn manifest_path(&self) -> Option<&Path> {
        Some(&self.manifest_path)
    }

    fn probe(&self, path: &Path, header: &[u8]) -> ProbeConfidence {
        let magic_ok = self.magic.iter().any(|m| {
            m.offset
                .checked_add(m.bytes.len())
                .and_then(|end| header.get(m.offset..end))
                .is_some_and(|slice| slice == m.bytes.as_slice())
        });
        if magic_ok {
            return ProbeConfidence::MagicMatch;
        }
        if let Some(ext) = ext_lower(path)
            && self.exts.iter().any(|e| e == &ext)
        {
            return ProbeConfidence::ExtensionOnly;
        }
        ProbeConfidence::None
    }

    fn decode(&self, path: &Path, opts: &DecodeOptions) -> Result<LoadedImage, Error> {
        let temp_out = TempFileGuard::new(&self.manifest.id);
        let input_str = path.to_string_lossy().into_owned();
        let output_str = temp_out.path.to_string_lossy().into_owned();
        let wb_str = opts.wb.as_cli_arg();
        let cam_str = opts
            .cameras_dir
            .as_deref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();

        let mut args = Vec::with_capacity(self.manifest.args.len());
        let mut skip_next = false;
        for (i, a) in self.manifest.args.iter().enumerate() {
            if skip_next {
                skip_next = false;
                continue;
            }
            // If an optional `--cameras-dir {cameras_dir}` pair has no cameras_dir, omit it.
            if a == "--cameras-dir"
                && self
                    .manifest
                    .args
                    .get(i + 1)
                    .is_some_and(|n| n == "{cameras_dir}")
                && cam_str.is_empty()
            {
                skip_next = true;
                continue;
            }
            let replaced = a
                .replace("{input}", &input_str)
                .replace("{output}", &output_str)
                .replace("{wb}", wb_str)
                .replace("{cameras_dir}", &cam_str);
            args.push(replaced);
        }

        let mut cmd = Command::new(&self.executable);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .stdout(match self.manifest.output_format {
                OutputFormat::Tiff16File => Stdio::null(),
                OutputFormat::Ppm16Stdout => Stdio::piped(),
            });
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|e| Error::External {
            decoder: self.manifest.id.clone(),
            message: format!("failed to launch {}: {e}", self.executable.display()),
        })?;

        let timeout = Duration::from_secs(self.manifest.timeout_secs.max(5));
        let output = wait_with_timeout(&mut child, timeout, &self.manifest.id)?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(Error::External {
                decoder: self.manifest.id.clone(),
                message: if stderr.is_empty() {
                    format!("exited with status {}", output.status)
                } else {
                    stderr
                },
            });
        }

        let mut loaded = match self.manifest.output_format {
            OutputFormat::Tiff16File => crate::tiff::load_tiff_full(&temp_out.path)?,
            OutputFormat::Ppm16Stdout => {
                let image = parse_ppm16(&output.stdout)?;
                LoadedImage {
                    image,
                    infrared: None,
                    dpi: None,
                    icc: None,
                    xmp: None,
                    info: SourceInfo::default(),
                }
            }
        };

        loaded.info.decoder_id = self.manifest.id.clone();
        if let Some(ext) = ext_lower(path) {
            loaded.info.format_name = format!("{} (.{})", self.manifest.name, ext.to_uppercase());
        } else {
            loaded.info.format_name = self.manifest.name.clone();
        }
        Ok(loaded)
    }
}

struct TempFileGuard {
    path: PathBuf,
}

impl TempFileGuard {
    fn new(prefix: &str) -> Self {
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let safe_prefix: String = prefix
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let path = std::env::temp_dir().join(format!(
            "scannercraft-{safe_prefix}-{}-{n}.tif",
            std::process::id()
        ));
        Self { path }
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn wait_with_timeout(
    child: &mut std::process::Child,
    timeout: Duration,
    decoder_id: &str,
) -> Result<std::process::Output, Error> {
    // Drain stdout and stderr on background threads so large Ppm16Stdout buffers never deadlock.
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stdout_pipe {
            let _ = std::io::Read::read_to_end(&mut s, &mut buf);
        }
        buf
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stderr_pipe {
            let _ = std::io::Read::read_to_end(&mut s, &mut buf);
        }
        buf
    });

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Error::External {
                        decoder: decoder_id.to_string(),
                        message: format!("timed out after {} s", timeout.as_secs()),
                    });
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => {
                return Err(Error::External {
                    decoder: decoder_id.to_string(),
                    message: format!("wait error: {e}"),
                });
            }
        }
    };

    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

/// Resolve an executable name relative to `manifest_dir`, next to the current binary, or on `PATH`.
fn resolve_executable(command: &str, manifest_dir: Option<&Path>) -> Option<PathBuf> {
    let cmd_path = Path::new(command);
    if cmd_path.is_absolute() {
        return existing_exe(cmd_path);
    }
    if let Some(mdir) = manifest_dir
        && let Some(found) = existing_exe(&mdir.join(command))
    {
        return Some(found);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        if let Some(found) = existing_exe(&exe_dir.join(command)) {
            return Some(found);
        }
        // Cargo test binaries live in target/debug/deps/; sibling binaries live in target/debug/.
        if let Some(parent) = exe_dir.parent()
            && let Some(found) = existing_exe(&parent.join(command))
        {
            return Some(found);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if let Some(found) = existing_exe(&dir.join(command)) {
                return Some(found);
            }
        }
    }
    None
}

fn existing_exe(candidate: &Path) -> Option<PathBuf> {
    if candidate.is_file() {
        return Some(candidate.to_path_buf());
    }
    #[cfg(windows)]
    {
        if candidate.extension().is_none() {
            let with_exe = candidate.with_extension("exe");
            if with_exe.is_file() {
                return Some(with_exe);
            }
        }
    }
    None
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if !clean.is_ascii() || !clean.len().is_multiple_of(2) || clean.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    for i in (0..clean.len()).step_by(2) {
        let byte = u8::from_str_radix(&clean[i..i + 2], 16).ok()?;
        out.push(byte);
    }
    Some(out)
}

/// Parse a binary 16-bit big-endian PPM (`P6`, `maxval = 65535`) buffer into [`Image16`].
pub fn parse_ppm16(bytes: &[u8]) -> Result<Image16, Error> {
    let mut pos = 0usize;
    let next_token = |pos: &mut usize| -> Option<&str> {
        loop {
            while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
                *pos += 1;
            }
            if *pos < bytes.len() && bytes[*pos] == b'#' {
                while *pos < bytes.len() && bytes[*pos] != b'\n' {
                    *pos += 1;
                }
                continue;
            }
            break;
        }
        let start = *pos;
        while *pos < bytes.len() && !bytes[*pos].is_ascii_whitespace() {
            *pos += 1;
        }
        (*pos > start).then(|| std::str::from_utf8(&bytes[start..*pos]).ok())?
    };

    let magic = next_token(&mut pos).ok_or_else(|| Error::Unsupported("empty PPM".into()))?;
    let channels: u8 = match magic {
        "P6" => 3,
        "P5" => 1,
        other => {
            return Err(Error::Unsupported(format!(
                "unsupported PPM magic '{other}'"
            )));
        }
    };
    let w: u32 = next_token(&mut pos)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| Error::Unsupported("invalid PPM width".into()))?;
    let h: u32 = next_token(&mut pos)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| Error::Unsupported("invalid PPM height".into()))?;
    let maxval: u32 = next_token(&mut pos)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| Error::Unsupported("invalid PPM maxval".into()))?;
    if maxval != 65535 {
        return Err(Error::Unsupported(format!(
            "PPM maxval must be 65535 (got {maxval})"
        )));
    }
    // Single whitespace separator after maxval.
    if pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }

    let sample_count = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(usize::from(channels)))
        .ok_or_else(|| Error::Unsupported("PPM dimensions overflow".into()))?;
    let byte_len = sample_count
        .checked_mul(2)
        .ok_or_else(|| Error::Unsupported("PPM payload size overflow".into()))?;
    let end = pos
        .checked_add(byte_len)
        .ok_or_else(|| Error::Unsupported("PPM payload offset overflow".into()))?;
    let payload = bytes
        .get(pos..end)
        .ok_or_else(|| Error::Unsupported("truncated 16-bit PPM payload".into()))?;
    let data: Vec<u16> = payload
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&b| u16::from_be_bytes(b))
        .collect();
    Image16::from_vec(w, h, channels, data)
        .ok_or_else(|| Error::Unsupported("invalid PPM dimensions".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ppm16_round_trip() {
        let mut buf = b"P6\n# comment\n2 1\n65535\n".to_vec();
        for v in [100u16, 200, 300, 65535, 0, 32768] {
            buf.extend_from_slice(&v.to_be_bytes());
        }
        let img = parse_ppm16(&buf).unwrap();
        assert_eq!(img.width(), 2);
        assert_eq!(img.height(), 1);
        assert_eq!(img.channels(), 3);
        assert_eq!(img.data(), &[100, 200, 300, 65535, 0, 32768]);
    }

    #[test]
    fn external_plugin_manifest_loads_custom_format_without_rebuild() {
        let dir = std::env::temp_dir().join(format!("filein-plugin-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Create a dummy `.testraw` file containing a valid 16-bit TIFF payload so a simple
        // OS copy command (no custom binary required!) acts as our zero-rebuild external decoder.
        let src_path = dir.join("frame.testraw");
        let expected =
            Image16::from_vec(2, 2, 3, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]).unwrap();
        fileout::save_tiff16(&src_path, &expected, 600).unwrap();

        #[cfg(windows)]
        let (cmd, args) = (
            "cmd.exe",
            vec![
                "/C".to_string(),
                "copy".to_string(),
                "/Y".to_string(),
                "{input}".to_string(),
                "{output}".to_string(),
            ],
        );
        #[cfg(not(windows))]
        let (cmd, args) = ("cp", vec!["{input}".to_string(), "{output}".to_string()]);

        let manifest = PluginManifest {
            id: "test-custom-raw".into(),
            name: "Test Custom RAW".into(),
            category: "Custom RAW".into(),
            extensions: vec!["testraw".into()],
            magic: vec![],
            priority: 70,
            command: cmd.into(),
            args,
            output_format: OutputFormat::Tiff16File,
            timeout_secs: 30,
        };
        let manifest_path = dir.join("testraw.ron");
        std::fs::write(&manifest_path, ron::to_string(&manifest).unwrap()).unwrap();

        let reg = crate::DecoderRegistry::with_plugin_dirs(std::slice::from_ref(&dir));
        assert!(
            reg.file_filters()
                .iter()
                .any(|(cat, exts)| cat == "Custom RAW" && exts.contains(&"testraw".to_string()))
        );
        let loaded = reg.load_default(&src_path).unwrap();
        assert_eq!(loaded.image, expected);
        assert_eq!(loaded.dpi, Some(600));
        assert_eq!(loaded.info.decoder_id, "test-custom-raw");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decode_hex_rejects_non_ascii_and_ppm_rejects_overflow() {
        assert!(decode_hex("€a").is_none());
        assert_eq!(
            decode_hex("49 49 2a 00"),
            Some(vec![0x49, 0x49, 0x2a, 0x00])
        );
        assert!(parse_ppm16(b"P6\n4294967295 4294967295\n65535\n").is_err());
    }
}
