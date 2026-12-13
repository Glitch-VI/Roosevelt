//! What a refused pipeline was given, written out for a probe to read
//! (`diagnostics` builds, `LARP_DUMP_REFUSED=<folder>`).
//!
//! The runtime refuses a pipeline with `E_INVALIDARG` and, without the debug
//! layer, says nothing about why. Asking the layer costs the whole run (every
//! pipeline is then made at a crawl), so a refusal is written out instead:
//! each stage's translated DXIL, the serialised root signature and one line
//! naming the state. `tools/compat-probe`'s `refusal_scan` hands those bytes
//! to a device of its own, with the layer on, beside the game, and reads what
//! the layer says about each one.
//!
//! Nothing is written unless the switch is set: a run without it copies no
//! DXIL at all ([`on`]).

use std::path::{Path, PathBuf};

/// The folder `LARP_DUMP_REFUSED` names, in a build with `diagnostics`.
fn folder() -> Option<PathBuf> {
    if !cfg!(feature = "diagnostics") {
        return None;
    }
    std::env::var_os("LARP_DUMP_REFUSED").map(PathBuf::from)
}

/// Whether refusals are written at all: false unless the switch is set, so
/// the DXIL is never copied for a run that does not want the files.
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| folder().is_some())
}

/// A file name from a pipeline's name (`[compute b8f3...]`), ASCII letters,
/// digits, `-` and `_` only.
fn file_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

/// Writes one refusal: `name` names the pipeline, `text` says its state, one
/// line per field `key=value` (the probe reads them), `root` the serialised
/// root signature and `stages` each stage with its translated DXIL.
pub(crate) fn write(name: &str, text: &str, root: &[u8], stages: &[(&str, &[u8])]) {
    let Some(dir) = folder() else {
        return;
    };
    static SAID: std::sync::Once = std::sync::Once::new();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        SAID.call_once(|| {
            tracing::warn!(error = %e, dir = %dir.display(), "LARP_DUMP_REFUSED: the folder cannot be made, no refusal is written");
        });
        return;
    }
    let file = file_name(name);
    let mut listing = format!("{text}\n");
    for (stage, dxil) in stages {
        let path = dir.join(format!("{file}.{stage}.dxil"));
        if std::fs::write(&path, dxil).is_ok() {
            listing.push_str(&format!("stage={stage} file={}\n", file_of(&path)));
        }
    }
    let root_path = dir.join(format!("{file}.root.bin"));
    if std::fs::write(&root_path, root).is_ok() {
        listing.push_str(&format!("root={}\n", file_of(&root_path)));
    }
    let _ = std::fs::write(dir.join(format!("{file}.txt")), listing);
}

/// The step's file name, as the probe finds it beside the description.
fn file_of(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().to_string()
}

#[cfg(test)]
mod tests {
    use super::file_name;

    #[test]
    fn a_pipeline_name_becomes_a_file_name() {
        assert_eq!(file_name("[compute b8f3f7979d6bbc50]"), "compute-b8f3f7979d6bbc50");
        assert_eq!(file_name("[vertex 4abf, pixel 00fa]"), "vertex-4abf-pixel-00fa");
        assert_eq!(file_name("[]"), "");
    }
}
