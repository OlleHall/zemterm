//! Pictures and files for the programs of a tab, saved where its shell runs (see `inbox.rs`)
//! and pasted as a path: a picture on the clipboard, or a file dropped on a `--connect` tab.
//!
//! Claude Code and Codex read a picture from the clipboard themselves on Ctrl+V, which they
//! can not do on another computer than the desktop's; a pasted path to a picture they take
//! as the picture.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, SystemTime};

use winit::event_loop::EventLoopProxy;

use crate::agent;
use crate::inbox;
use crate::lang::{tr, trf};
use crate::pty;
use crate::session::{SessionId, UserEvent};

/// Programs that take Ctrl+V as "paste the picture on the clipboard".
pub const IMAGE_PASTERS: &[&str] = &["claude", "codex"];

/// A copy that takes longer than this is shown.
const QUIET: Duration = Duration::from_millis(400);

pub enum Source {
    /// The picture on the clipboard. `key` is typed instead when there is none (the Ctrl+V
    /// that asked for it, so that the program answers as usual).
    Clipboard { key: Option<String> },
    /// A file on this computer.
    File(PathBuf),
}

pub enum Event {
    /// The copy takes a while: a notice to show until it is done.
    Busy(String),
    /// The text to paste (the path), or what went wrong; `busy` is the notice shown meanwhile.
    Done { result: Result<String, String>, busy: Option<String> },
    /// The clipboard held no picture: type this key after all.
    Key(String),
}

/// Save `source` where the shell of tab `id` runs (on the host of `agent`, or here) in the
/// background; the outcome comes as `UserEvent::Upload`. `suffix` follows the pasted path.
pub fn start(
    id: SessionId,
    source: Source,
    agent: Option<Arc<agent::Client>>,
    suffix: &'static str,
    proxy: EventLoopProxy<UserEvent>,
) {
    let send = move |e: Event| {
        let _ = proxy.send_event(UserEvent::Upload(id, e));
    };
    let _ = thread::Builder::new().name("upload".into()).spawn(move || {
        let place = agent
            .as_ref()
            .map_or_else(|| tr!("this computer", "den här datorn").to_string(), |a| a.label().to_string());
        let (name, data) = match source {
            Source::Clipboard { key } => match clipboard_png() {
                Some(Ok(png)) => (image_name(), png),
                Some(Err(e)) => {
                    let result = Err(trf!(
                        "Could not read the picture on the clipboard: {e}",
                        "Kunde inte läsa bilden i urklipp: {e}",
                    ));
                    return send(Event::Done { result, busy: None });
                },
                None => {
                    if let Some(key) = key {
                        send(Event::Key(key));
                    }
                    return;
                },
            },
            Source::File(path) => match read_file(&path) {
                Ok(file) => file,
                Err(e) => return send(Event::Done { result: Err(e), busy: None }),
            },
        };
        let shown = inbox::clean_name(&name);
        let (tx, rx) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let saved = match &agent {
                Some(a) => a.save(&name, data),
                None => inbox::save(&name, &data).map(|p| p.to_string_lossy().into_owned()).map_err(|e| e.to_string()),
            };
            let _ = tx.send(saved);
        });
        let mut busy = None;
        let saved = rx.recv_timeout(QUIET).or_else(|_| {
            let text = trf!("Copying {shown} to {place}…", "Kopierar {shown} till {place}…");
            send(Event::Busy(text.clone()));
            busy = Some(text);
            rx.recv()
        });
        let result = match saved {
            Ok(Ok(path)) => Ok(pty::shell_join(&[path]) + suffix),
            Ok(Err(e)) => {
                Err(trf!("Could not copy {shown} to {place}:\n{e}", "Kunde inte kopiera {shown} till {place}:\n{e}",))
            },
            Err(_) => Err(trf!("Could not copy {shown} to {place}", "Kunde inte kopiera {shown} till {place}")),
        };
        send(Event::Done { result, busy });
    });
}

/// The picture on the clipboard as PNG; `None` when there is none.
fn clipboard_png() -> Option<Result<Vec<u8>, String>> {
    let image = arboard::Clipboard::new().ok()?.get_image().ok()?;
    let png = encode_png(image.width, image.height, &image.bytes);
    Some(png.and_then(|p| {
        if p.len() > inbox::MAX_SIZE {
            Err(trf!("it is too big ({})", "den är för stor ({})", megabytes(p.len())))
        } else {
            Ok(p)
        }
    }))
}

/// RGBA pixels as PNG (without the alpha channel when every pixel is opaque, as in
/// screenshots).
fn encode_png(width: usize, height: usize, rgba: &[u8]) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 || rgba.len() != width * height * 4 {
        return Err(tr!("unknown picture format", "okänt bildformat").into());
    }
    let rgb: Vec<u8>;
    let (rgba_pixels, _) = rgba.as_chunks::<4>();
    let (pixels, color) = if rgba_pixels.iter().all(|p| p[3] == 255) {
        rgb = rgba_pixels.iter().flat_map(|&[r, g, b, _]| [r, g, b]).collect();
        (&rgb[..], png::ColorType::Rgb)
    } else {
        (rgba, png::ColorType::Rgba)
    };
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, width as u32, height as u32);
    enc.set_color(color);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    let mut w = enc.write_header().map_err(|e| e.to_string())?;
    w.write_image_data(pixels).map_err(|e| e.to_string())?;
    w.finish().map_err(|e| e.to_string())?;
    Ok(out)
}

/// A file to copy: its name and contents.
fn read_file(path: &Path) -> Result<(String, Vec<u8>), String> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.is_dir() {
        return Err(trf!(
            "{name} is a directory; only files can be copied to another computer",
            "{name} är en katalog; bara filer kan kopieras till en annan dator"
        ));
    }
    if !meta.is_file() {
        return Err(trf!("{name} is not a regular file", "{name} är ingen vanlig fil"));
    }
    let too_large = |size| {
        trf!(
            "{name} is too big to copy ({}, at most {})",
            "{name} är för stor för att kopieras ({}, högst {})",
            megabytes(size),
            megabytes(inbox::MAX_SIZE)
        )
    };
    if meta.len() > inbox::MAX_SIZE as u64 {
        return Err(too_large(meta.len() as usize));
    }
    // A file can grow while being copied, and some files report a zero size.
    let mut data = Vec::with_capacity(meta.len() as usize);
    std::fs::File::open(path)
        .and_then(|f| f.take(inbox::MAX_SIZE as u64 + 1).read_to_end(&mut data))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if data.len() > inbox::MAX_SIZE {
        return Err(too_large(data.len()));
    }
    Ok((name, data))
}

/// Name for a picture from the clipboard: `image-20261126-101530.png` (local time).
fn image_name() -> String {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let t = now as libc::time_t;
    // SAFETY: localtime_r only writes the struct it is given.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ok = !unsafe { libc::localtime_r(&t, &mut tm) }.is_null();
    if !ok {
        return format!("image-{now}.png");
    }
    format!(
        "image-{:04}{:02}{:02}-{:02}{:02}{:02}.png",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

fn megabytes(n: usize) -> String {
    format!("{:.0} MB", n as f64 / (1 << 20) as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_png() {
        // Opaque pixels lose the alpha channel; the PNG decodes to the same colours.
        let rgba = [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 9, 9, 9, 255];
        let png = encode_png(2, 2, &rgba).unwrap();
        let mut reader = png::Decoder::new(std::io::Cursor::new(&png)).read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!((info.width, info.height, info.color_type), (2, 2, png::ColorType::Rgb));
        assert_eq!(&buf[..12], &[255, 0, 0, 0, 255, 0, 0, 0, 255, 9, 9, 9]);
        // Transparency is kept.
        let png = encode_png(1, 1, &[1, 2, 3, 4]).unwrap();
        let reader = png::Decoder::new(std::io::Cursor::new(&png)).read_info().unwrap();
        assert_eq!(reader.info().color_type, png::ColorType::Rgba);
        assert!(encode_png(2, 2, &[0; 3]).is_err());
        assert!(image_name().starts_with("image-") && image_name().ends_with(".png"));
    }

    #[test]
    fn reads_dropped_files() {
        let dir = std::env::temp_dir().join(format!("zemterm-upload-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a b.txt");
        std::fs::write(&file, b"hej").unwrap();
        assert_eq!(read_file(&file), Ok(("a b.txt".to_string(), b"hej".to_vec())));
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        assert!(read_file(&dir).unwrap_err().starts_with(&format!("{name} ")));
        assert!(read_file(&dir.join("saknas")).is_err());
        assert!(read_file(Path::new("/dev/null")).is_err());
        std::fs::File::create(&file).unwrap().set_len(inbox::MAX_SIZE as u64 + 1).unwrap();
        assert!(read_file(&file).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
