//! Finds the bundled server beside the real client executable, following symlinks on `PATH`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::path::realpath;

/// The bundled TypeScript binary's file name.
pub const SERVER: &str = if cfg!(windows) { "agentxcode-server.exe" } else { "agentxcode-server" };

/// This executable's real path, as it was when first asked (at startup). An upgrade moves the running file away, and
/// Linux's `current_exe` follows it there, so a client already open keeps the folder it was installed in.
pub fn executable() -> Option<&'static Path> {
    static EXECUTABLE: OnceLock<Option<PathBuf>> = OnceLock::new();
    let executable = || {
        let exe = std::env::current_exe().ok()?;
        #[cfg(target_os = "android")]
        if is_linker(&exe) {
            // Termux can launch app-private binaries through linker64. In that
            // case /proc/self/exe names the linker. Use the actual executable
            // mapping, never argv[0] or a project-supplied directory.
            return mapped_executable(&std::fs::read_to_string("/proc/self/maps").ok()?);
        }
        Some(realpath(&exe).unwrap_or(exe))
    };
    EXECUTABLE.get_or_init(executable).as_deref()
}

#[cfg(target_os = "android")]
fn is_linker(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == "linker64" || name == "linker")
}

#[cfg(target_os = "android")]
pub fn via_linker() -> bool {
    std::env::current_exe().is_ok_and(|path| is_linker(&path))
}

#[cfg(any(target_os = "android", test))]
fn mapped_executable(maps: &str) -> Option<PathBuf> {
    maps.lines().find_map(|line| {
        if !line.split_ascii_whitespace().nth(1)?.starts_with("r-x") {
            return None;
        }
        let path = Path::new(&line[line.find('/')?..]);
        matches!(path.file_name()?.to_str()?, "agentxcode" | "agentxcode-server").then(|| path.to_owned())
    })
}

/// The Rust binary beside this executable, when there is one ([`beside`]).
pub fn server() -> Option<PathBuf> {
    beside(executable()?)
}

/// Returns the sibling server's real path, without a Windows verbatim prefix. Rejects the client executable itself.
pub fn beside(executable: &Path) -> Option<PathBuf> {
    let real = realpath(executable)?;
    let server = realpath(&real.parent()?.join(SERVER))?;
    (server != real && server.is_file()).then_some(server)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_linker_uses_the_executable_mapping_including_spaces() {
        let maps = "100-200 r--p 0 00:01 2 /other/agentxcode\n200-300 r-xp 0 00:01 3 /system/bin/linker64\n300-400 r-xp 0 00:01 4 /data/my app/native/agentxcode";
        assert_eq!(mapped_executable(maps), Some(PathBuf::from("/data/my app/native/agentxcode")));
        assert_eq!(mapped_executable("100-200 r-xp 0 00:01 1 /tmp/pretend-agentxcode"), None);
    }

    // Expected (the bundled layout): the server is the sibling of the client's real path, through a link to the client; a
    // directory, a missing file or the client itself is none.
    #[test]
    fn the_server_is_the_file_beside_the_clients_real_path() {
        let dir = crate::temp::tempdir().unwrap();
        let real = |path: &Path| realpath(path).unwrap();
        let install = dir.path().join("lib");
        std::fs::create_dir_all(&install).unwrap();
        let client = install.join(if cfg!(windows) { "agentxcode.exe" } else { "agentxcode" });
        std::fs::write(&client, "client").unwrap();
        assert_eq!(beside(&client), None, "no server yet");
        std::fs::create_dir(install.join(SERVER)).unwrap();
        assert_eq!(beside(&client), None, "a directory");
        std::fs::remove_dir(install.join(SERVER)).unwrap();
        std::fs::write(install.join(SERVER), "server").unwrap();
        assert_eq!(beside(&client), Some(real(&install.join(SERVER))));
        assert_eq!(beside(&install.join(SERVER)), None, "the client named opencode");
        assert_eq!(beside(&dir.path().join("missing")), None);
        #[cfg(unix)]
        {
            let bin = dir.path().join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            std::os::unix::fs::symlink(&client, bin.join("agentxcode")).unwrap();
            std::fs::write(bin.join(SERVER), "someone else's").unwrap();
            assert_eq!(beside(&bin.join("agentxcode")), Some(real(&install.join(SERVER))), "through the link");
        }
    }
}
