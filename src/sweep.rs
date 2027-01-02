//! Removes what mddog runs left behind when they died without cleaning up, as a SIGKILL does: temp
//! files, folders and sockets whose run is gone, and remote images past their lifetime.

use std::fs::Metadata;
use std::io;
use std::os::unix::fs::FileTypeExt;
use std::path::Path;
use std::time::SystemTime;

/// Sweeps on a side thread, so it never holds up a paint.
pub fn spawn() {
    let _ = std::thread::Builder::new().name("sweep".into()).spawn(|| {
        crate::trace::mark("sweep started");
        leftovers(&std::env::temp_dir(), crate::tmp::owner, |_| true);
        if let Some(dir) = crate::remote_control::private_dir() {
            leftovers(&dir, crate::remote_control::owner, is_socket);
        }
        crate::render::remote::prune_disk(SystemTime::now());
        crate::trace::mark("swept");
    });
}

/// Only ESRCH proves a pid is gone. A reused pid keeps the entry until that process ends too.
fn dead(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the pid exists; it sends nothing.
    pid > 0 && unsafe { libc::kill(pid, 0) } == -1 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

pub fn parts(dir: &Path) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Some(pid) = e.file_name().to_str().and_then(part_owner) else { continue };
        let path = e.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        if meta.is_file() && crate::tmp::mine(&meta) && dead(pid) {
            remove(&path, &meta);
        }
    }
}

pub fn part_name(name: &str, pid: u32) -> String {
    format!(".{name}.mdd-{pid}.part")
}

fn part_owner(name: &str) -> Option<i32> {
    name.strip_prefix('.')?.strip_suffix(".part")?.rsplit_once(".mdd-")?.1.parse().ok()
}

fn remove(path: &Path, meta: &Metadata) {
    let _ = if meta.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
}

fn is_socket(meta: &Metadata) -> bool {
    meta.file_type().is_socket()
}

fn leftovers(dir: &Path, owner: fn(&str) -> Option<i32>, ours: fn(&Metadata) -> bool) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Some(pid) = e.file_name().to_str().and_then(owner) else { continue };
        let path = e.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        if crate::tmp::mine(&meta) && ours(&meta) && dead(pid) {
            remove(&path, &meta);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gone_pid() -> i32 {
        let mut c = std::process::Command::new("true").spawn().unwrap();
        let pid = c.id() as i32;
        c.wait().unwrap();
        pid
    }

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("mddog-sweep-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn removes_what_dead_processes_left_and_nothing_else() {
        let d = dir("temp");
        let (gone, live) = (gone_pid(), std::process::id());
        let tiles_gone = d.join(format!("mddog-tiles-{gone}-ab"));
        let tiles_live = d.join(format!("mddog-tiles-{live}-ab"));
        for t in [&tiles_gone, &tiles_live] {
            std::fs::create_dir(t).unwrap();
            std::fs::write(t.join("1-0.png"), b"x").unwrap();
        }
        let files_gone: Vec<_> = [format!("mddog-{gone}-ab-stdin.md"), format!("tty-graphics-protocol-mddog-{gone}-ab-q")].iter().map(|n| d.join(n)).collect();
        let stdin_live = d.join(format!("mddog-{live}-ab-stdin.md"));
        let foreign = d.join(format!("other-{gone}-ab-stdin.md"));
        for f in files_gone.iter().chain([&stdin_live, &foreign]) {
            std::fs::write(f, b"x").unwrap();
        }

        leftovers(&d, crate::tmp::owner, |_| true);

        assert!(!tiles_gone.exists());
        for f in &files_gone {
            assert!(!f.exists(), "{}", f.display());
        }
        for kept in [&tiles_live, &stdin_live, &foreign] {
            assert!(kept.exists(), "{}", kept.display());
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn removes_only_the_sockets_of_gone_runs() {
        let d = dir("run");
        let bind = |pid: i32| {
            let path = d.join(format!("{pid}.sock"));
            drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
            path
        };
        let (gone, live) = (bind(gone_pid()), bind(std::process::id() as i32));
        let (file, folder) = (d.join(format!("{}.sock", gone_pid())), d.join(format!("{}.sock", gone_pid())));
        std::fs::write(&file, b"x").unwrap();
        std::fs::create_dir(&folder).unwrap();
        leftovers(&d, crate::remote_control::owner, is_socket);
        assert!(!gone.exists());
        assert!(live.exists() && file.exists() && folder.exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn removes_only_the_render_parts_of_gone_runs() {
        let d = dir("parts");
        let (gone, live) = (gone_pid(), std::process::id());
        let stale = d.join(part_name("a-59x43-0", gone as u32));
        let running = d.join(part_name("a-59x43-0", live));
        let other = d.join(format!(".a.{gone}.part"));
        let png = d.join("a-59x43-0");
        for f in [&stale, &running, &other, &png] {
            std::fs::write(f, b"x").unwrap();
        }
        parts(&d);
        assert!(!stale.exists());
        assert!(running.exists() && other.exists() && png.exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
