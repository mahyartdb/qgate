//! Where the qgateway program lives, and where its Data folder is.
//!
//! The framework reads `.env`, and every relative path inside it, from the
//! folder a process starts in. The database is named relative to that
//! folder, so the Data folder must sit beside the program, and every
//! process that reads the settings has to start there. One install is one
//! folder: the program, its `.env`, and its Data folder in it.

use std::path::{Path, PathBuf};

/// The folder the qgateway program file sits in. It holds `.env`, and the
/// Data folder sits in it.
pub fn program_folder() -> std::io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    exe.parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| std::io::Error::other("the qgateway program has no parent folder"))
}

/// Move this process to the program folder, before any setting is read.
///
/// Every Lifecycle command that touches the install runs there, so the
/// `.env` is found and the database's relative path resolves to the same
/// folder no matter where the person stood.
///
/// # Safety
///
/// The caller must be on a process's first lines, before it has started
/// any other thread. Changing the environment while another thread reads
/// it is undefined behaviour. `main` calls this before `Application::run`
/// builds a runtime, which is the only place it may be called from.
pub unsafe fn enter_program_folder() -> std::io::Result<PathBuf> {
    let program = program_folder()?;
    std::env::set_current_dir(&program)?;
    Ok(program)
}

/// The Data folder `--data-dir` named: a folder name inside the program's
/// folder. Anything else is refused, because the database's relative path
/// in the `.env` can only resolve beside the program.
pub fn data_folder(data_dir: &str) -> std::io::Result<PathBuf> {
    let named = Path::new(data_dir);
    if named.is_absolute()
        || named
            .components()
            .any(|part| part == std::path::Component::ParentDir || part == std::path::Component::RootDir)
    {
        return Err(std::io::Error::other(
            "--data-dir is the name of a folder beside the qgateway program, not a path \
             elsewhere: the database is named relative to the program's own folder",
        ));
    }
    program_folder().map(|program| program.join(named))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name is taken as a folder beside the program.
    #[test]
    fn a_name_is_a_folder_beside_the_program() {
        let folder = data_folder("data").unwrap();
        assert_eq!(
            folder,
            program_folder().unwrap().join("data"),
            "the Data folder sits beside the program"
        );
    }

    /// A path that would put the Data folder somewhere the database's
    /// relative URL cannot reach is refused.
    #[test]
    fn a_path_outside_the_program_folder_is_refused() {
        let absolute = if cfg!(windows) {
            r"C:\elsewhere\data"
        } else {
            "/elsewhere/data"
        };
        assert!(data_folder(absolute).is_err(), "an absolute path is refused");
        assert!(data_folder("../elsewhere").is_err(), "a parent folder is refused");
        assert!(data_folder("a/../data").is_err(), "a parent inside a name is refused");
    }

    /// A name with a separator is still only a name: subfolders are the
    /// Data folder's own business, not the command line's.
    #[test]
    fn a_nested_name_is_taken_as_a_nested_folder_beside_the_program() {
        let folder = data_folder("one/two").unwrap();
        assert_eq!(folder, program_folder().unwrap().join("one").join("two"));
    }
}
