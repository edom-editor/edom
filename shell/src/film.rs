//! Filming a scripted run (`film DIR [FPS]`, decision 0204, spec/shell/film.md).
//!
//! While a film runs, the script runner asks it for a frame at a steady rate. Each frame is
//! what the engine itself draws of the focused frame, read back into memory
//! (`Engine::render_to_frame`, no screen capture, so the window may be invisible), with the
//! latest picture of each web view shown in it pasted over the view's box: web pages and
//! PDFs are native views the engine does not draw, and WebKit draws them into a picture of
//! its own on request (`WebHost::snapshot`). A thread of the film's compares each frame
//! with the one before, writes the new ones as PNG files, and at the end writes
//! `frames.ffconcat`, which gives each file how long it was on screen, for ffmpeg's concat
//! demuxer.
//!
//! Nothing here runs on the editor's thread but the render and the requests for pictures:
//! comparing, pasting, decoding WebKit's pictures and encoding PNG files happen on the
//! film's threads.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use petra::edom_core::BufferId;
use petra::{Engine, Frame};

use crate::web::WebHost;

/// The frame rate a `film` step takes unless it says.
pub const DEFAULT_FPS: u32 = 30;

/// The highest frame rate a `film` step takes.
pub const MAX_FPS: u32 = 120;

/// How often a web view is asked for a new picture while it is shown.
const PICTURE_EVERY: Duration = Duration::from_millis(50);

/// How many frames may wait for the film's thread before one is dropped (R6).
const QUEUE: usize = 6;

/// How long a film waits for the first pictures of the web views shown before its first
/// frame is written all the same.
const FIRST_PICTURE: Duration = Duration::from_secs(2);

/// How many threads encode PNG files.
const ENCODERS: usize = 3;

/// The manifest's name in the film's directory.
pub const MANIFEST: &str = "frames.ffconcat";

/// A box in a frame's pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// A web view shown in a frame: its box, and the part of it that is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shown {
    pub buffer: BufferId,
    pub rect: Area,
    pub clip: Area,
}

/// A picture of a web view, decoded: `0x00RRGGBB` pixels, row-major.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

enum Job {
    Frame {
        at: Duration,
        frame: Frame,
        shown: Vec<Shown>,
    },
    Picture {
        buffer: BufferId,
        path: PathBuf,
    },
    End {
        at: Duration,
    },
}

/// What a finished film wrote.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Summary {
    /// Frames taken.
    pub frames: usize,
    /// Of them, the ones that differed from the one before: the files written.
    pub written: usize,
    /// Frames not taken because the film's thread was behind (R6).
    pub dropped: usize,
    /// How long the film ran.
    pub length: Duration,
}

/// A film under way.
pub struct Film {
    dir: PathBuf,
    interval: Duration,
    started: Instant,
    next_at: Instant,
    sender: SyncSender<Job>,
    worker: Option<JoinHandle<Result<Summary, String>>>,
    frames: usize,
    dropped: usize,
    /// Pictures asked of web views and not answered yet, by the file they go to.
    asked: HashMap<PathBuf, BufferId>,
    /// When each web view was last asked for a picture.
    last_asked: HashMap<BufferId, Instant>,
    serial: u64,
}

impl Film {
    /// Start a film in `dir` (made if missing; frames a film left there before are
    /// removed) at `fps` frames a second.
    pub fn start(dir: &Path, fps: u32) -> Result<Film, String> {
        let fps = fps.clamp(1, MAX_FPS);
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        clear(dir)?;
        std::fs::create_dir_all(dir.join(".pages")).map_err(|e| e.to_string())?;
        let (sender, receiver) = mpsc::sync_channel(QUEUE);
        let worker = {
            let dir = dir.to_owned();
            std::thread::Builder::new()
                .name("film".to_owned())
                .spawn(move || develop(&dir, &receiver))
                .map_err(|e| e.to_string())?
        };
        let now = Instant::now();
        Ok(Film {
            dir: dir.to_owned(),
            interval: Duration::from_secs(1) / fps,
            started: now,
            next_at: now,
            sender,
            worker: Some(worker),
            frames: 0,
            dropped: 0,
            asked: HashMap::new(),
            last_asked: HashMap::new(),
            serial: 0,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Take a frame if one is due, and ask the web views shown for new pictures.
    pub fn tick(&mut self, engine: &mut Engine, web: Option<&mut WebHost>) {
        let now = Instant::now();
        if now < self.next_at {
            return;
        }
        // Frames keep to the clock: one late tick does not make the next ones come early.
        self.next_at += self.interval;
        if self.next_at < now {
            self.next_at = now + self.interval;
        }
        let focused = engine.editor().focused_frame();
        engine.use_frame(focused);
        let shown: Vec<Shown> = engine
            .web_surfaces()
            .into_iter()
            .filter(|s| s.visible && s.frame == focused)
            .map(|s| Shown {
                buffer: s.buffer,
                rect: Area {
                    x: s.rect.x,
                    y: s.rect.y,
                    width: s.rect.width,
                    height: s.rect.height,
                },
                clip: Area {
                    x: s.clip.x,
                    y: s.clip.y,
                    width: s.clip.width,
                    height: s.clip.height,
                },
            })
            .collect();
        if let Some(web) = web {
            for page in &shown {
                let waiting = self.asked.values().any(|b| *b == page.buffer);
                let recent = self
                    .last_asked
                    .get(&page.buffer)
                    .is_some_and(|at| now.duration_since(*at) < PICTURE_EVERY);
                if !waiting && !recent {
                    self.serial += 1;
                    let path = self.dir.join(".pages").join(format!("{}.png", self.serial));
                    web.snapshot(page.buffer, &path);
                    self.asked.insert(path, page.buffer);
                    self.last_asked.insert(page.buffer, now);
                }
            }
        }
        let mut frame = Frame::new(0, 0);
        if engine.render_to_frame(&mut frame).is_err() {
            return;
        }
        self.frames += 1;
        let job = Job::Frame {
            at: now.duration_since(self.started),
            frame,
            shown,
        };
        match self.sender.try_send(job) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => self.dropped += 1,
            Err(TrySendError::Disconnected(_)) => {}
        }
    }

    /// A picture a web view was asked for arrived in `path` (or failed). Whether it was
    /// the film's.
    pub fn picture(&mut self, path: &Path, error: Option<&str>) -> bool {
        let Some(buffer) = self.asked.remove(path) else {
            return false;
        };
        if error.is_none() {
            // Blocks only while the thread is behind: a picture is never dropped, or the
            // page would show an older one until the next.
            let _ = self.sender.send(Job::Picture {
                buffer,
                path: path.to_owned(),
            });
        }
        true
    }

    /// End the film: wait for its files and write the manifest.
    pub fn finish(mut self) -> Result<Summary, String> {
        let at = self.started.elapsed();
        let _ = self.sender.send(Job::End { at });
        let worker = self.worker.take().ok_or("the film ended twice")?;
        let mut summary = worker
            .join()
            .map_err(|_| "the film's thread panicked".to_owned())??;
        summary.frames = self.frames;
        summary.dropped = self.dropped;
        let _ = std::fs::remove_dir_all(self.dir.join(".pages"));
        Ok(summary)
    }
}

/// Remove what a film left in `dir` before: its frames, manifest and pictures; nothing
/// else.
fn clear(dir: &Path) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if is_frame_name(&name) || name == MANIFEST {
            let _ = std::fs::remove_file(entry.path());
        } else if name == ".pages" {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    Ok(())
}

/// The file name of frame `index`.
pub fn frame_name(index: usize) -> String {
    format!("frame-{index:06}.png")
}

fn is_frame_name(name: &str) -> bool {
    name.strip_prefix("frame-")
        .and_then(|rest| rest.strip_suffix(".png"))
        .is_some_and(|digits| digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// The film's thread: paste pictures, drop repeats, hand new frames to the encoders, and
/// write the manifest at the end.
fn develop(dir: &Path, jobs: &Receiver<Job>) -> Result<Summary, String> {
    let (encode, encoded) = mpsc::sync_channel::<(PathBuf, Frame)>(ENCODERS * 2);
    let encoded = Arc::new(Mutex::new(encoded));
    let failure: Arc<Mutex<Option<String>>> = Arc::default();
    let encoders: Vec<JoinHandle<()>> = (0..ENCODERS)
        .map(|_| {
            let (encoded, failure) = (encoded.clone(), failure.clone());
            std::thread::spawn(move || loop {
                let next = encoded.lock().map(|r| r.recv());
                let Ok(Ok((path, frame))) = next else {
                    return;
                };
                if let Err(error) = write_png(&path, &frame) {
                    failure
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .get_or_insert(error);
                }
            })
        })
        .collect();
    let mut pictures: HashMap<BufferId, Picture> = HashMap::new();
    let mut last: Option<Frame> = None;
    // Each frame written and when it was taken.
    let mut written: Vec<(String, Duration)> = Vec::new();
    let mut end = Duration::ZERO;
    for job in jobs {
        match job {
            Job::Picture { buffer, path } => {
                if let Ok(picture) = read_png(&path) {
                    pictures.insert(buffer, picture);
                }
                let _ = std::fs::remove_file(&path);
            }
            Job::Frame {
                at,
                mut frame,
                shown,
            } => {
                // A film does not open on a web view's empty box: until each view shown
                // has a picture, for at most FIRST_PICTURE, no frame is written (R3).
                let waiting = shown
                    .iter()
                    .any(|page| !pictures.contains_key(&page.buffer));
                if written.is_empty() && waiting && at < FIRST_PICTURE {
                    continue;
                }
                for page in &shown {
                    if let Some(picture) = pictures.get(&page.buffer) {
                        paste(&mut frame, picture, page);
                    }
                }
                if last.as_ref() == Some(&frame) {
                    continue;
                }
                let name = frame_name(written.len());
                written.push((name.clone(), at));
                if encode.send((dir.join(&name), frame.clone())).is_err() {
                    break;
                }
                last = Some(frame);
            }
            Job::End { at } => {
                end = at;
                break;
            }
        }
    }
    drop(encode);
    for encoder in encoders {
        let _ = encoder.join();
    }
    if let Some(error) = failure.lock().ok().and_then(|mut f| f.take()) {
        return Err(error);
    }
    std::fs::write(dir.join(MANIFEST), manifest(&written, end)).map_err(|e| e.to_string())?;
    Ok(Summary {
        frames: 0,
        written: written.len(),
        dropped: 0,
        length: end,
    })
}

/// The concat demuxer's list (`ffconcat version 1.0`): each frame for as long as it was
/// shown, until the next one or the film's end, and the last named again, as the demuxer
/// needs to give it its duration.
pub fn manifest(frames: &[(String, Duration)], end: Duration) -> String {
    let mut text = String::from("ffconcat version 1.0\n");
    for (index, (name, at)) in frames.iter().enumerate() {
        let until = frames
            .get(index + 1)
            .map_or(end, |(_, next)| *next)
            .max(*at);
        let shown = until - *at;
        text.push_str(&format!(
            "file '{name}'\nduration {}.{:06}\n",
            shown.as_secs(),
            shown.subsec_micros()
        ));
    }
    if let Some((name, _)) = frames.last() {
        text.push_str(&format!("file '{name}'\n"));
    }
    text
}

/// Paste `picture` over `page.rect` of `frame`, scaled to the box, showing only the part
/// inside `page.clip` and the frame.
pub fn paste(frame: &mut Frame, picture: &Picture, page: &Shown) {
    let (rect, clip) = (page.rect, page.clip);
    if rect.width == 0 || rect.height == 0 || picture.width == 0 || picture.height == 0 {
        return;
    }
    let x0 = clip.x.max(rect.x);
    let y0 = clip.y.max(rect.y);
    let x1 = (clip.x + clip.width)
        .min(rect.x + rect.width)
        .min(frame.width);
    let y1 = (clip.y + clip.height)
        .min(rect.y + rect.height)
        .min(frame.height);
    for y in y0..y1 {
        let sy =
            (u64::from(y - rect.y) * u64::from(picture.height) / u64::from(rect.height)) as usize;
        let row = &picture.pixels[sy * picture.width as usize..][..picture.width as usize];
        let out = &mut frame.pixels[(y * frame.width) as usize..][..frame.width as usize];
        for x in x0..x1 {
            let sx =
                (u64::from(x - rect.x) * u64::from(picture.width) / u64::from(rect.width)) as usize;
            out[x as usize] = row[sx];
        }
    }
}

/// Write `frame` as an 8-bit RGB PNG file.
pub fn write_png(path: &Path, frame: &Frame) -> Result<(), String> {
    let file = File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), frame.width, frame.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    let mut bytes = Vec::with_capacity(frame.pixels.len() * 3);
    for p in &frame.pixels {
        bytes.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
    }
    writer.write_image_data(&bytes).map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())?;
    Ok(())
}

/// Read a PNG file (WebKit's picture of a page) into `0x00RRGGBB` pixels, alpha dropped.
pub fn read_png(path: &Path) -> Result<Picture, String> {
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut decoder = png::Decoder::new(BufReader::new(file));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let size = reader
        .output_buffer_size()
        .ok_or("the picture is too large")?;
    let mut buffer = vec![0; size];
    let info = reader.next_frame(&mut buffer).map_err(|e| e.to_string())?;
    let (width, height) = (info.width, info.height);
    let channels = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => return Err("an indexed picture was not expanded".to_owned()),
    };
    let mut pixels = Vec::with_capacity(width as usize * height as usize);
    for y in 0..height as usize {
        let row = &buffer[y * info.line_size..][..width as usize * channels];
        for px in row.chunks_exact(channels) {
            let (r, g, b) = if channels < 3 {
                (px[0], px[0], px[0])
            } else {
                (px[0], px[1], px[2])
            };
            pixels.push(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b));
        }
    }
    Ok(Picture {
        width,
        height,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: u32, height: u32, colour: u32) -> Frame {
        Frame {
            width,
            height,
            pixels: vec![colour; (width * height) as usize],
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("edom-film-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    // spec: shell/film#R3
    #[test]
    fn a_picture_is_pasted_scaled_into_its_box_and_only_inside_the_clip() {
        let mut out = frame(8, 6, 0x000000);
        // A 2x2 picture of four colours over a 4x4 box at (2, 1): each source pixel
        // covers 2x2 of the box. The clip leaves out the box's bottom row.
        let picture = Picture {
            width: 2,
            height: 2,
            pixels: vec![0x11, 0x22, 0x33, 0x44],
        };
        let page = Shown {
            buffer: 7,
            rect: Area {
                x: 2,
                y: 1,
                width: 4,
                height: 4,
            },
            clip: Area {
                x: 2,
                y: 1,
                width: 4,
                height: 3,
            },
        };
        paste(&mut out, &picture, &page);
        let at = |x: u32, y: u32| out.pixels[(y * 8 + x) as usize];
        assert_eq!(at(2, 1), 0x11);
        assert_eq!(at(3, 2), 0x11);
        assert_eq!(at(4, 1), 0x22);
        assert_eq!(at(5, 2), 0x22);
        assert_eq!(at(2, 3), 0x33);
        assert_eq!(at(5, 3), 0x44);
        // Outside the box and below the clip: untouched.
        assert_eq!(at(1, 1), 0);
        assert_eq!(at(6, 1), 0);
        assert_eq!(at(2, 4), 0, "the clip's bottom row is left as drawn");
        assert_eq!(at(2, 0), 0);
    }

    // spec: shell/film#R4
    #[test]
    fn the_manifest_gives_each_frame_its_time_on_screen_and_repeats_the_last() {
        let frames = vec![
            ("frame-000000.png".to_owned(), Duration::ZERO),
            ("frame-000001.png".to_owned(), Duration::from_millis(500)),
        ];
        let text = manifest(&frames, Duration::from_millis(1250));
        assert_eq!(
            text,
            "ffconcat version 1.0\n\
             file 'frame-000000.png'\nduration 0.500000\n\
             file 'frame-000001.png'\nduration 0.750000\n\
             file 'frame-000001.png'\n"
        );
        assert_eq!(
            manifest(&[], Duration::from_secs(1)),
            "ffconcat version 1.0\n"
        );
    }

    // spec: shell/film#R5
    #[test]
    fn a_frame_round_trips_through_png() {
        let dir = scratch("png");
        let mut picture = frame(3, 2, 0x123456);
        picture.pixels[4] = 0xabcdef;
        let path = dir.join("one.png");
        write_png(&path, &picture).unwrap();
        let read = read_png(&path).unwrap();
        assert_eq!((read.width, read.height), (3, 2));
        assert_eq!(read.pixels, picture.pixels);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // spec: shell/film#R4, shell/film#R5
    #[test]
    fn repeated_frames_are_written_once_and_the_manifest_lasts_until_the_end() {
        let dir = scratch("develop");
        std::fs::write(dir.join("frame-000009.png"), b"old").unwrap();
        std::fs::write(dir.join("keep.txt"), b"mine").unwrap();
        clear(&dir).unwrap();
        assert!(
            !dir.join("frame-000009.png").exists(),
            "an old film's frame goes"
        );
        assert!(dir.join("keep.txt").exists(), "nothing else does");
        let (sender, receiver) = mpsc::sync_channel(QUEUE);
        let worker = {
            let dir = dir.clone();
            std::thread::spawn(move || develop(&dir, &receiver))
        };
        let ms = Duration::from_millis;
        for (at, colour) in [(0, 1), (100, 1), (200, 2), (300, 2), (400, 1)] {
            sender
                .send(Job::Frame {
                    at: ms(at),
                    frame: frame(4, 4, colour),
                    shown: Vec::new(),
                })
                .unwrap();
        }
        sender.send(Job::End { at: ms(1000) }).unwrap();
        let summary = worker.join().unwrap().unwrap();
        assert_eq!(summary.written, 3);
        let manifest = std::fs::read_to_string(dir.join(MANIFEST)).unwrap();
        assert!(manifest.contains("file 'frame-000000.png'\nduration 0.200000\n"));
        assert!(manifest.contains("file 'frame-000001.png'\nduration 0.200000\n"));
        assert!(manifest.contains("file 'frame-000002.png'\nduration 0.600000\n"));
        assert!(!dir.join("frame-000003.png").exists());
        assert_eq!(
            read_png(&dir.join("frame-000001.png")).unwrap().pixels[0],
            2
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // spec: shell/film#R3
    #[test]
    fn a_web_views_picture_is_pasted_into_the_frames_after_it() {
        let dir = scratch("pages");
        let picture_path = dir.join("page.png");
        write_png(&picture_path, &frame(2, 2, 0x00ff00)).unwrap();
        let (sender, receiver) = mpsc::sync_channel(QUEUE);
        let worker = {
            let dir = dir.clone();
            std::thread::spawn(move || develop(&dir, &receiver))
        };
        let page = Shown {
            buffer: 3,
            rect: Area {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
            },
            clip: Area {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
            },
        };
        let blank = |ms: u64| Job::Frame {
            at: Duration::from_millis(ms),
            frame: frame(4, 4, 0),
            shown: vec![page],
        };
        // Before the page's first picture the film does not open (R3)...
        sender.send(blank(0)).unwrap();
        // ... until it has waited long enough: then the frame as drawn.
        sender.send(blank(2500)).unwrap();
        sender
            .send(Job::Picture {
                buffer: 3,
                path: picture_path.clone(),
            })
            .unwrap();
        sender.send(blank(2600)).unwrap();
        sender
            .send(Job::End {
                at: Duration::from_secs(3),
            })
            .unwrap();
        assert_eq!(worker.join().unwrap().unwrap().written, 2);
        let before = read_png(&dir.join(frame_name(0))).unwrap();
        let after = read_png(&dir.join(frame_name(1))).unwrap();
        assert_eq!(before.pixels[0], 0, "no picture yet: the frame as drawn");
        assert_eq!(after.pixels[0], 0x00ff00);
        assert_eq!(after.pixels[5], 0x00ff00);
        assert_eq!(after.pixels[2], 0, "outside the view's box");
        assert!(
            !picture_path.exists(),
            "a picture's file is removed once read"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
