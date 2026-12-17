//! The operator's configuration file, as the module reads it.
//!
//! `start` and `validate_config` take nothing from their caller since
//! logos-co/audit-reports#432 (K-01): the module reads the file the host's
//! environment names in `KANON_RELAYER_CONFIG`. The variable is set once per
//! test process, to a file of that process's own, and a test writes what it
//! wants started into the file while it holds the suite's start lock.

#![allow(dead_code)] // Each suite uses a different part.

use std::path::PathBuf;
use std::sync::OnceLock;

/// The file this process's `KANON_RELAYER_CONFIG` names.
pub fn path() -> &'static PathBuf {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        let path =
            std::env::temp_dir().join(format!("kanon-module-relayer-{}.toml", std::process::id()));
        // Once, before any `start`, and never changed: the variable is read
        // by the module on each `start`, from whatever thread calls it.
        std::env::set_var("KANON_RELAYER_CONFIG", &path);
        path
    })
}

/// Makes `text` the operator's configuration.
pub fn write(text: &str) {
    std::fs::write(path(), text).expect("the configuration file is writable");
}
