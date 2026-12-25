use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::render::engine::{Engine, Frame, Snapshot};
use crate::term;
use crate::term::kitty;

const IMAGE_LIMIT: Duration = Duration::from_secs(4);
const MAX_BYTES: u64 = 256 << 20;

pub struct Job {
    pub file: PathBuf,
    pub out: PathBuf,
    pub cols: u16,
    /// Without it, the rest of the page.
    pub rows: Option<u16>,
    pub scroll: u32,
    pub dark: Option<bool>,
}

pub fn run(job: &Job) -> i32 {
    match render(job) {
        Ok((scroll, max)) => {
            let mut out = std::io::stdout().lock();
            if writeln!(out, "{scroll} {max}").and_then(|()| out.flush()).is_err() {
                return 1;
            }
            0
        }
        Err(e) => {
            eprintln!("mdd: {e}");
            1
        }
    }
}

fn render(job: &Job) -> Result<(u32, u32), String> {
    if !std::fs::metadata(&job.file).is_ok_and(|m| m.is_file()) {
        return Err(format!("{} isn't a regular file. --render reads only files", shown_path(&job.file)));
    }
    if same_file(&job.file, &job.out) {
        return Err(format!("the PNG would replace {}. Give --render another path", shown_path(&job.file)));
    }
    let desktop = job.dark.is_none().then(|| std::thread::spawn(crate::appearance::desktop_dark));
    let cols = u32::from(job.cols);
    let p = Page::open(desktop.map(std::thread::JoinHandle::join).and_then(Result::ok).flatten(), None)?;
    p.engine.set_offline(true);
    let mut shown = p.shown;
    if let Some(dark) = job.dark {
        shown.set_dark(dark);
    }
    let src = read(&job.file)?;
    let page = p.lay_out(&src, &job.file, cols, &shown);
    let rows = job.rows.map_or(page, u32::from);
    let (width, height) = (cols * p.cell.0, rows * p.cell.1);
    if u64::from(width) * u64::from(height) * 4 > MAX_BYTES {
        return Err(format!("a {width}x{height} px picture is too big. Use fewer --cols or --rows"));
    }
    let max = page.saturating_sub(rows);
    let scroll = job.scroll.min(max);
    let bmp = p.draw(scroll, rows, p.scale)?;
    let png = kitty::png(bmp.width, bmp.height, &bmp.rgba).ok_or("can't encode PNG")?;
    write(&job.out, &png).map_err(|e| format!("can't write {}: {}", shown_path(&job.out), crate::error::io(&e)))?;
    Ok((scroll, max))
}

/// An engine set up for a program that draws pages without a viewer. `--render` and `--headless` both use it, so the
/// same rows come out the same.
pub struct Page {
    pub engine: Engine,
    pub shown: crate::appearance::Shown,
    pub scale: f64,
    /// Device pixels.
    pub cell: (u32, u32),
}

impl Page {
    /// `cell` is in CSS px, for a client that isn't a terminal.
    pub fn open(dark: Option<bool>, cell: Option<(f64, f64)>) -> Result<Page, String> {
        if let Some(m) = crate::render::text::missing_fonts() {
            return Err(m.to_string());
        }
        let display = term::screen::display_scale();
        let scale = display * term::screen::zoom();
        let cell = match cell {
            Some((w, h)) => ((w * display) as u32, (h * display) as u32),
            None => tty_cell(display).unwrap_or_else(|| term::fallback_cell(display)),
        };
        let engine = Engine::new(800.0, scale, crate::config::font_smoothing());
        engine.set_still(true);
        let mut shown = crate::appearance::Shown::new(&crate::config::get().themes);
        if let Some(dark) = dark {
            shown.set_host(dark);
        }
        Ok(Page { engine, shown, scale, cell })
    }

    /// Lays `src` out at `cols` cells and returns how many rows it takes.
    pub fn lay_out(&self, src: &[u8], file: &Path, cols: u32, shown: &crate::appearance::Shown) -> u32 {
        let e = &self.engine;
        let css = |px: u32| f64::from(px) / self.scale;
        let frame = Frame { width: css(cols * self.cell.0), max_width: css(crate::config::get().max_width.px(self.cell.0)), ..e.frame() };
        e.load(&String::from_utf8_lossy(src), &crate::render::images::base_dir(file, false), frame, shown.theme(), crate::config::get().callouts);
        if e.pending_images() > 0 {
            e.wait_images(IMAGE_LIMIT);
        }
        ((e.layout().height * self.scale).ceil() as u32).div_ceil(self.cell.1).max(1)
    }

    pub fn draw(&self, top: u32, rows: u32, scale: f64) -> Result<Snapshot<Vec<u8>>, String> {
        let css = |rows: u32| f64::from(rows * self.cell.1) / self.scale;
        self.engine.snapshot(css(top), css(rows), scale, |n| Some(vec![0; n])).ok_or_else(|| "can't draw the page".to_string())
    }
}

fn tty_cell(scale: f64) -> Option<(u32, u32)> {
    let tty = std::fs::File::open("/dev/tty").ok()?;
    term::size_of(std::os::fd::AsRawFd::as_raw_fd(&tty)).cell_px(scale)
}

pub fn read(file: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(file).map_err(|e| format!("{}: {}", shown_path(file), crate::error::io(&e)))
}

fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => false,
    }
}

fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let name = path.file_name().map_or_else(Default::default, |n| n.to_string_lossy().into_owned());
    if let Some(dir) = path.parent() {
        crate::sweep::parts(if dir.as_os_str().is_empty() { Path::new(".") } else { dir });
    }
    let part = path.with_file_name(crate::sweep::part_name(&name, std::process::id()));
    let done = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&part)
        .and_then(|mut f| {
            if let Ok(m) = std::fs::metadata(path) {
                f.set_permissions(m.permissions())?;
            }
            f.write_all(bytes)
        })
        .and_then(|()| std::fs::rename(&part, path));
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done
}

fn shown_path(p: &Path) -> String {
    term::printable(&p.display().to_string())
}
