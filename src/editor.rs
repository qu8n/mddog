use std::path::Path;
use std::process::{Command, Stdio};

fn resolve<'a>(visual: Option<&'a str>, editor: Option<&'a str>) -> &'a str {
    [visual, editor].into_iter().flatten().map(str::trim).find(|e| !e.is_empty()).unwrap_or("vi")
}

pub fn command(editor: &str, file: &Path) -> Command {
    let file = if file.is_relative() { Path::new(".").join(file) } else { file.to_path_buf() };
    let mut c = Command::new("/bin/sh");
    c.arg("-c").arg(format!("{editor} \"$1\"")).arg("sh").arg(file);
    c
}

pub fn run(file: &Path) -> Result<(), String> {
    run_at(file, None)
}

pub(crate) fn run_at(file: &Path, source_line: Option<u32>) -> Result<(), String> {
    let [visual, editor] = ["VISUAL", "EDITOR"].map(|v| std::env::var(v).ok());
    let line = resolve(visual.as_deref(), editor.as_deref());
    let name = line.split_whitespace().next().and_then(|p| Path::new(p).file_name()).map_or_else(|| line.to_string(), |n| n.to_string_lossy().into_owned());
    let mut c = command(line, file);
    c.env_remove(crate::rex_plugin::VIEWER);
    match source_line {
        Some(line) => c.env("MDDOG_SOURCE_LINE", line.to_string()),
        None => c.env_remove("MDDOG_SOURCE_LINE"),
    };
    let tty = |w: bool| std::fs::OpenOptions::new().read(!w).write(w).open("/dev/tty").map(Stdio::from).unwrap_or_else(|_| Stdio::inherit());
    c.stdin(tty(false)).stdout(tty(true)).stderr(tty(true));
    match c.status() {
        Ok(s) if s.success() => Ok(()),
        Ok(s) if s.code() == Some(127) => Err(format!("Editor \"{name}\" not found. Set $VISUAL or $EDITOR to your editor")),
        Ok(s) => Err(format!("Editor \"{name}\" failed ({s})")),
        Err(e) => Err(format!("Could not start the editor: {}", crate::error::io(&e))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn d5_editor_command() {
        let c = command("nvim -u NONE", Path::new("/tmp/a b.md"));
        let args: Vec<_> = c.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(c.get_program(), "/bin/sh");
        assert_eq!(args, vec!["-c", "nvim -u NONE \"$1\"", "sh", "/tmp/a b.md"]);
        let c = command("vi", Path::new("+!touch pwned.md"));
        assert_eq!(c.get_args().nth(3).unwrap(), "./+!touch pwned.md");
        let c = command("vi", Path::new("-R.md"));
        assert_eq!(c.get_args().nth(3).unwrap(), "./-R.md");
    }

    #[test]
    fn a_blank_or_unset_variable_falls_through() {
        assert_eq!(resolve(Some(" nvim "), Some("ed")), "nvim");
        assert_eq!(resolve(Some("  "), Some("ed")), "ed");
        assert_eq!(resolve(None, Some("ed")), "ed");
        assert_eq!(resolve(Some(""), Some("  ")), "vi");
        assert_eq!(resolve(None, None), "vi");
    }
}
