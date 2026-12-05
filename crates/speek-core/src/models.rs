use crate::config::{expand_tilde, Config};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    pub name: String,
    pub path: PathBuf,
}

/// Which engine a model directory is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Vosk,
    /// A sherpa-onnx streaming transducer: tokens.txt + encoder/decoder/joiner .onnx.
    Sherpa,
    /// Moonshine v2 through sherpa-onnx: encoder_model + decoder_model_merged
    /// (.ort or .onnx) + tokens.txt. Not streaming; needs a VAD (see `find_vad`).
    Moonshine,
    /// OpenAI Whisper through whisper.cpp: a `ggml-*.bin` file. Not streaming.
    Whisper,
}

pub fn kind_of(p: &Path) -> Option<Kind> {
    if p.join("am").is_dir() && p.join("conf").is_dir() {
        return Some(Kind::Vosk);
    }
    if p.join("tokens.txt").is_file()
        && moonshine_part(p, "encoder_model").is_some()
        && moonshine_part(p, "decoder_model_merged").is_some()
    {
        return Some(Kind::Moonshine);
    }
    if p.join("tokens.txt").is_file()
        && ["encoder", "decoder", "joiner"].iter().all(|part| onnx_part(p, part).is_some())
    {
        return Some(Kind::Sherpa);
    }
    whisper_file(p).map(|_| Kind::Whisper)
}

/// The `ggml-*.bin` model file of a Whisper model directory.
pub fn whisper_file(dir: &Path) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("ggml-") && n.ends_with(".bin")))
        .collect();
    found.sort();
    found.into_iter().next()
}

/// `<name>.ort` or `<name>.onnx` in a Moonshine model directory.
pub fn moonshine_part(dir: &Path, name: &str) -> Option<PathBuf> {
    ["ort", "onnx"].iter().map(|ext| dir.join(format!("{name}.{ext}"))).find(|p| p.is_file())
}

/// The Silero VAD model Moonshine needs to cut speech into phrases: next to
/// the model, or in the folder that holds it.
pub fn find_vad(model_dir: &Path) -> Option<PathBuf> {
    [Some(model_dir), model_dir.parent()]
        .into_iter()
        .flatten()
        .map(|d| d.join("silero_vad.onnx"))
        .find(|p| p.is_file())
}

/// The `<part>-*.onnx` file of a sherpa model, preferring the int8 one
/// (smaller and faster on CPU).
pub fn onnx_part(dir: &Path, part: &str) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(part) && n.ends_with(".onnx"))
        })
        .collect();
    found.sort_by_key(|p| !p.to_string_lossy().contains(".int8."));
    found.into_iter().next()
}

fn is_model_dir(p: &Path) -> bool {
    kind_of(p).is_some()
}

/// `<checkout>/models` when running a binary from `<checkout>/target/{debug,release}`.
/// None for an installed binary, so it never guesses at an unrelated folder.
pub fn project_models() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let profile_dir = exe.parent()?;
    let target = profile_dir.parent()?;
    let root = target.parent()?;
    let in_checkout = target.file_name()? == "target"
        && matches!(profile_dir.file_name()?.to_str()?, "debug" | "release")
        && root.join("Cargo.toml").is_file();
    let models = root.join("models");
    (in_checkout && models.is_dir()).then_some(models)
}

/// Project-root `models/` is searched first, then the configured paths.
/// Each entry is either a model directory itself or a folder of them.
pub fn search_paths(cfg: &Config, project_models: Option<PathBuf>) -> Vec<PathBuf> {
    project_models
        .into_iter()
        .chain(cfg.model_paths.iter().map(|s| expand_tilde(s)))
        .collect()
}

pub fn discover(paths: &[PathBuf]) -> Vec<Model> {
    let mut out: Vec<Model> = Vec::new();
    let mut add = |path: PathBuf| {
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if !out.iter().any(|m| m.name == name) {
                out.push(Model { name: name.to_string(), path });
            }
        }
    };
    for p in paths {
        if is_model_dir(p) {
            add(p.clone());
        } else if let Ok(rd) = std::fs::read_dir(p) {
            let mut kids: Vec<PathBuf> =
                rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| is_model_dir(p)).collect();
            kids.sort();
            kids.into_iter().for_each(&mut add);
        }
    }
    out
}

/// Outcome of picking the startup model.
#[derive(Debug, PartialEq, Eq)]
pub enum Pick<'a> {
    Default(&'a Model),
    /// Default missing; fell back to the first discovered model.
    Fallback(&'a Model),
    None,
}

/// The file that remembers the model last switched to.
pub fn last_model_path() -> PathBuf {
    crate::log::state_dir().join("last-model")
}

/// A remembered name is longer than any real model name past this.
const MAX_NAME: usize = 255;

/// The model name remembered in `path`; `Ok(None)` if nothing is.
///
/// The name is only ever matched against discovered models, never used as a
/// path, so whatever the file holds cannot make speek load anything outside
/// `model_paths`. A file that is not a plain small file holding one plain
/// name is refused rather than half-read.
pub fn read_last_model(path: &Path) -> Result<Option<String>, String> {
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(err(&e)),
    };
    if !meta.is_file() || meta.len() > MAX_NAME as u64 + 1 {
        return Err(err(&"not a small regular file"));
    }
    let text = std::fs::read_to_string(path).map_err(|e| err(&e))?;
    let name = text.trim_end_matches('\n');
    if !valid_name(name) {
        return Err(err(&"not a model name"));
    }
    Ok(Some(name.to_owned()))
}

/// What a model directory name may be: one path component, printable.
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && name != "."
        && name != ".."
        && !name.chars().any(|c| c == '/' || c.is_control())
}

/// Remember `name` in `path`: written whole to a private temporary file and
/// renamed over the old one, so a crash never leaves half a name.
pub fn write_last_model(path: &Path, name: &str) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    if !valid_name(name) {
        return Err(format!("not a model name: {name:?}"));
    }
    let err = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    if let Some(dir) = path.parent() {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(|e| err(dir, e))?;
    }
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| err(&tmp, e))?;
    f.write_all(format!("{name}\n").as_bytes()).and_then(|_| f.sync_all()).map_err(|e| err(&tmp, e))?;
    std::fs::rename(&tmp, path).map_err(|e| err(path, e))
}

/// The order to try models in at startup: the one last switched to, the
/// configured default, then every other model found, so a remembered or
/// default model that is gone or broken still leaves speek working.
pub fn load_order<'a>(models: &'a [Model], last: Option<&str>, default: &str) -> Vec<&'a Model> {
    let mut order: Vec<&Model> = Vec::new();
    for want in last.into_iter().chain([default]) {
        if let Some(m) = models.iter().find(|m| m.name == want) {
            if !order.contains(&m) {
                order.push(m);
            }
        }
    }
    for m in models {
        if !order.contains(&m) {
            order.push(m);
        }
    }
    order
}

pub fn pick<'a>(models: &'a [Model], default: &str) -> Pick<'a> {
    match models.iter().find(|m| m.name == default) {
        Some(m) => Pick::Default(m),
        None => models.first().map_or(Pick::None, Pick::Fallback),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(name: &str) -> Model {
        Model { name: name.into(), path: PathBuf::from("/models").join(name) }
    }

    fn names(order: Vec<&Model>) -> Vec<&str> {
        order.into_iter().map(|m| m.name.as_str()).collect()
    }

    #[test]
    fn load_order_prefers_last_then_default_then_the_rest() {
        let ms = [m("a"), m("b"), m("c")];
        assert_eq!(names(load_order(&ms, Some("c"), "b")), ["c", "b", "a"]);
        assert_eq!(names(load_order(&ms, None, "b")), ["b", "a", "c"]);
        // A remembered model that is gone is skipped; so is a default.
        assert_eq!(names(load_order(&ms, Some("gone"), "nope")), ["a", "b", "c"]);
        assert_eq!(names(load_order(&ms, Some("b"), "b")), ["b", "a", "c"]);
        assert!(load_order(&[], Some("a"), "a").is_empty());
    }

    #[test]
    fn last_model_roundtrip_and_refusals() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("speek-last-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let p = d.join("state").join("last-model");
        assert_eq!(read_last_model(&p), Ok(None));
        write_last_model(&p, "whisper-large-v3-turbo").unwrap();
        assert_eq!(read_last_model(&p), Ok(Some("whisper-large-v3-turbo".into())));
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(p.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        // Names that are paths, or not names at all, are never written or read.
        for bad in ["", "..", "../../etc", "/abs", "a\nb", &"x".repeat(300)] {
            assert!(write_last_model(&p, bad).is_err(), "{bad:?}");
            std::fs::write(&p, bad).unwrap();
            assert!(read_last_model(&p).is_err(), "{bad:?}");
        }
        std::fs::remove_file(&p).unwrap();
        std::os::unix::fs::symlink("/etc/hostname", &p).unwrap();
        assert!(read_last_model(&p).is_err(), "a symlink is refused");
        std::fs::remove_dir_all(&d).unwrap();
    }

    fn mk(root: &Path, name: &str) -> PathBuf {
        let d = root.join(name);
        std::fs::create_dir_all(d.join("am")).unwrap();
        std::fs::create_dir_all(d.join("conf")).unwrap();
        d
    }

    #[test]
    fn sherpa_dirs_are_recognised_and_prefer_int8() {
        let d = std::env::temp_dir().join(format!("speek-sherpa-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(kind_of(&d), None);
        for f in ["tokens.txt", "encoder-a.onnx", "encoder-a.int8.onnx", "decoder-a.onnx", "joiner-a.onnx"] {
            std::fs::write(d.join(f), b"").unwrap();
        }
        assert_eq!(kind_of(&d), Some(Kind::Sherpa));
        assert_eq!(onnx_part(&d, "encoder"), Some(d.join("encoder-a.int8.onnx")));
        assert_eq!(onnx_part(&d, "decoder"), Some(d.join("decoder-a.onnx")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn moonshine_dirs_and_vad_lookup() {
        let root = std::env::temp_dir().join(format!("speek-moon-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let d = root.join("moon");
        std::fs::create_dir_all(&d).unwrap();
        for f in ["tokens.txt", "encoder_model.ort", "decoder_model_merged.ort"] {
            std::fs::write(d.join(f), b"").unwrap();
        }
        assert_eq!(kind_of(&d), Some(Kind::Moonshine));
        assert_eq!(find_vad(&d), None);
        std::fs::write(root.join("silero_vad.onnx"), b"").unwrap();
        assert_eq!(find_vad(&d), Some(root.join("silero_vad.onnx")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn whisper_dirs_are_recognised() {
        let d = std::env::temp_dir().join(format!("speek-whisper-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("ggml-large-v3.bin.part"), b"").unwrap();
        assert_eq!(kind_of(&d), None);
        std::fs::write(d.join("ggml-large-v3.bin"), b"").unwrap();
        assert_eq!(kind_of(&d), Some(Kind::Whisper));
        assert_eq!(whisper_file(&d), Some(d.join("ggml-large-v3.bin")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn discovers_folder_and_direct_and_dedups() {
        let root = std::env::temp_dir().join(format!("speek-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let a = root.join("a");
        let b = root.join("b");
        mk(&a, "m1");
        mk(&a, "m2");
        std::fs::create_dir_all(a.join("not-a-model")).unwrap();
        let direct = mk(&b, "m1");
        let found = discover(&[a.clone(), direct]);
        let names: Vec<_> = found.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["m1", "m2"]);
        assert_eq!(found[0].path, a.join("m1")); // first path wins
        assert_eq!(pick(&found, "m2"), Pick::Default(&found[1]));
        assert_eq!(pick(&found, "zzz"), Pick::Fallback(&found[0]));
        assert_eq!(pick(&[], "m1"), Pick::None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
