//! Where the qgateway program lives, and what a relative path on its
//! command line means.
//!
//! The framework reads `.env`, and every relative path inside it, from the
//! folder a process starts in. So the process that will read the settings
//! has to start in the program's own folder. A person may run the program
//! from anywhere else, and a relative path they type means the folder they
//! are standing in. These two keep both true at once.

use std::path::{Path, PathBuf};

/// The folder the qgateway program file sits in. It holds `.env`, and the
/// Host is started from it, wherever `qgateway start` was run.
pub fn program_folder() -> std::io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    exe.parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| std::io::Error::other("the qgateway program has no parent folder"))
}

/// Move this process to the program folder, before any setting is read.
///
/// A relative path on the command line meant the folder the person stood
/// in, so that folder is remembered first: the `start` command resolves
/// `--data-dir` against it through [`data_folder`]. It is held in the
/// environment because the command runs inside the framework, which reads
/// the arguments itself and cannot be handed others.
///
/// # Safety
///
/// The caller must be on a process's first lines, before it has started
/// any other thread. Changing the environment while another thread reads
/// it is undefined behaviour. `main` calls this before `Application::run`
/// builds a runtime, which is the only place it may be called from.
pub unsafe fn enter_program_folder() -> std::io::Result<PathBuf> {
    let stood_in = std::env::current_dir()?;
    let program = program_folder()?;
    std::env::set_current_dir(&program)?;

    // SAFETY: the caller is on the process's first lines, so no other
    // thread exists to read the environment while it changes.
    unsafe { std::env::set_var(STOOD_IN, &stood_in) };
    Ok(program)
}

/// Where the person stood when they ran `qgateway start`.
pub const STOOD_IN: &str = "QGATEWAY_STOOD_IN";

/// The Data folder `--data-dir` named. A relative path is against the
/// folder the person stood in, not against the program folder that
/// `qgateway start` moved to.
pub fn data_folder(data_dir: &str) -> PathBuf {
    let named = PathBuf::from(data_dir);
    if named.is_absolute() {
        return named;
    }
    match std::env::var_os(STOOD_IN) {
        Some(stood_in) => PathBuf::from(stood_in).join(named),
        // Nothing moved this process: `start` was run through the library,
        // as a test does, and the current folder is where the caller is.
        None => named,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `STOOD_IN` is read from the process environment, which tests share,
    /// so each test that touches it puts back whatever was there.
    fn with_stood_in(value: Option<&str>, run: impl FnOnce()) {
        let saved = std::env::var_os(STOOD_IN);
        // SAFETY: tests in this module set and remove `STOOD_IN` one at a
        // time; no other thread reads it while `run` is on the stack.
        unsafe {
            match value {
                Some(value) => std::env::set_var(STOOD_IN, value),
                None => std::env::remove_var(STOOD_IN),
            }
        }
        run();
        unsafe {
            match saved {
                Some(saved) => std::env::set_var(STOOD_IN, saved),
                None => std::env::remove_var(STOOD_IN),
            }
        }
    }

    #[test]
    fn an_absolute_data_folder_is_taken_as_it_is() {
        let absolute = if cfg!(windows) {
            r"C:\elsewhere\data"
        } else {
            "/elsewhere/data"
        };

        with_stood_in(None, || assert_eq!(data_folder(absolute), PathBuf::from(absolute)));
    }

    #[test]
    fn a_relative_data_folder_is_against_where_the_person_stood() {
        let stood_in = if cfg!(windows) {
            r"C:\where\i\stood"
        } else {
            "/where/i/stood"
        };

        with_stood_in(Some(stood_in), || {
            assert_eq!(data_folder("qgdata"), PathBuf::from(stood_in).join("qgdata"));
        });
    }

    #[test]
    fn with_nothing_remembered_a_relative_data_folder_is_against_the_current_folder() {
        with_stood_in(None, || assert_eq!(data_folder("qgdata"), PathBuf::from("qgdata")));
    }
}
