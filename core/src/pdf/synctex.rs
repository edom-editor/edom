//! SyncTeX: from a place in a PDF to the line of the source that made it (backward
//! search), and from a line of the source to its place in the PDF (forward search), as
//! pdf-tools' pdf-sync does (spec/web/pdf.md §SyncTeX).
//!
//! A TeX engine run with `-synctex=1` writes `NAME.synctex.gz` beside `NAME.pdf`: a gzip of
//! a text file whose format is SyncTeX's (`synctex_parser_readme.md` of the SyncTeX
//! distribution; `man 5 synctex`). It is read here, by edom, not by a program: the file is
//! data a project made, so it is bounded as any untrusted input is (the `SYNCTEX_*`
//! constants), and it is read on a thread of its own, never on the editor's.
//!
//! The format, as far as edom reads it:
//!
//! ```text
//! SyncTeX Version:1
//! Input:1:/home/me/paper/main.tex        an input file and its tag
//! Output:pdf
//! Magnification:1000
//! Unit:1
//! X Offset:0
//! Y Offset:0
//! Content:
//! !123                                   a byte offset (ignored)
//! {1                                     page 1 starts
//! [1,10:4736286,48183520:26673152,41740672,0      a vbox: tag,line:h,v:W,H,D
//! (1,12:4736286,7090176:26673152,655360,0         an hbox
//! x1,12:4736286,7090176                  a boundary: tag,line:h,v
//! k1,12:5000000,7090176:-32768           a kern: tag,line:h,v:W
//! g1,12:6000000,=                        a glue (`=`: the v before)
//! $1,13:7000000,7090176                  math
//! )                                      the hbox ends
//! ]                                      the vbox ends
//! }1                                     page 1 ends
//! Postamble:
//! Count:7
//! Post scriptum:
//! ```
//!
//! A position is `tag,line[,column]`; `h` and `v` are measured from the page's top-left
//! corner, `v` down, in the file's units: a length in big points (1/72 inch, the PDF's
//! unit) is `n × Unit / 65781.76 × Magnification / 1000 + offset`, the offset being
//! `X Offset × Unit / 65781.76` (`Y Offset` for `v`), as `synctex_parser.c` computes it. A
//! box spans `h..h+W` across and `v-H..v+D` down; `v` is its baseline.

use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use crate::fs::{normalize, FileAccess, FileKind, FsErrorKind};

/// The largest SyncTeX file read, as it is on disk (gzipped or not): 64 MiB.
pub const SYNCTEX_FILE_MAX: u64 = 64 << 20;
/// The most text a SyncTeX file may unpack to: 512 MiB. A gzip bomb stops here.
pub const SYNCTEX_TEXT_MAX: u64 = 512 << 20;
/// The longest line of a SyncTeX file: 64 KiB.
pub const SYNCTEX_LINE_MAX: usize = 64 << 10;
/// The most input files a SyncTeX file may name.
pub const SYNCTEX_INPUTS_MAX: usize = 65_536;
/// The most records one page may have.
pub const SYNCTEX_PAGE_RECORDS_MAX: usize = 1 << 20;
/// The deepest boxes may nest.
pub const SYNCTEX_DEPTH_MAX: usize = 4096;
/// The longest input file name, in bytes.
pub const SYNCTEX_PATH_MAX: usize = 4096;

/// Scaled points (TeX's unit) in a big point (the PDF's).
const SP_PER_BP: f64 = 65_781.76;

/// A line of a source file, which backward search finds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncSource {
    /// The input file as the SyncTeX file names it, made absolute against the SyncTeX
    /// file's directory and normalised (no `.` or `..`).
    pub path: PathBuf,
    /// 1-based.
    pub line: usize,
    /// 1-based, when the engine recorded columns (most do not).
    pub column: Option<usize>,
}

/// A place in the PDF, which forward search finds: the box of the line of text there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SyncSpot {
    /// The page, from 0.
    pub page: usize,
    /// The left edge, in big points from the page's left.
    pub x: f32,
    /// The baseline, in big points down from the page's top.
    pub y: f32,
    pub width: f32,
    /// Above the baseline, and below it.
    pub height: f32,
    pub depth: f32,
}

/// Why a SyncTeX file could not be used: its message, said in the echo area.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncError(pub String);

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn err(message: impl Into<String>) -> SyncError {
    SyncError(message.into())
}

/// The SyncTeX file beside the PDF at `pdf`: `NAME.synctex.gz`, else `NAME.synctex`, when
/// it is a regular file.
pub fn synctex_beside(files: &FileAccess, pdf: &Path) -> Option<PathBuf> {
    let stem = pdf.file_stem()?.to_string_lossy().into_owned();
    let dir = pdf.parent().unwrap_or(Path::new("/"));
    ["synctex.gz", "synctex"]
        .into_iter()
        .map(|ext| dir.join(format!("{stem}.{ext}")))
        .find(|path| {
            files
                .metadata(path)
                .is_ok_and(|meta| meta.kind == FileKind::File)
        })
}

/// The bytes of the SyncTeX file at `path`, within [`SYNCTEX_FILE_MAX`].
pub fn read_synctex(files: &FileAccess, path: &Path) -> Result<Vec<u8>, SyncError> {
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    match files.metadata(path) {
        Ok(meta) if meta.len > SYNCTEX_FILE_MAX => {
            return Err(err(format!("{name} is larger than 64 MiB; not read")));
        }
        Ok(_) => {}
        Err(e) if e.kind == FsErrorKind::NotFound => {
            return Err(err(format!("{name} is not there")));
        }
        Err(e) => return Err(err(format!("Cannot read {name}: {}", e.message))),
    }
    files
        .read(path, SYNCTEX_FILE_MAX)
        .map_err(|e| err(format!("Cannot read {name}: {}", e.message)))
}

// ----- reading the text ------------------------------------------------------------------

/// A gzip member's deflate stream, inflated as it is read (RFC 1952). Only the first
/// member is read; its CRC is not checked (what it unpacks to is parsed and bounded
/// anyway).
struct Gunzip<'a> {
    input: &'a [u8],
    state: Box<miniz_oxide::inflate::stream::InflateState>,
    done: bool,
}

/// Where the deflate stream of a gzip file starts, past its header.
fn gzip_body(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 18 || bytes[0] != 0x1f || bytes[1] != 0x8b || bytes[2] != 8 {
        return None;
    }
    let flags = bytes[3];
    let mut at = 10;
    if flags & 0x04 != 0 {
        let extra = usize::from(*bytes.get(at)?) | usize::from(*bytes.get(at + 1)?) << 8;
        at += 2 + extra;
    }
    for flag in [0x08, 0x10] {
        if flags & flag != 0 {
            at += bytes.get(at..)?.iter().position(|b| *b == 0)? + 1;
        }
    }
    if flags & 0x02 != 0 {
        at += 2;
    }
    (at <= bytes.len()).then_some(at)
}

impl Read for Gunzip<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        use miniz_oxide::inflate::stream::inflate;
        use miniz_oxide::{MZError, MZFlush, MZStatus};
        if self.done || out.is_empty() {
            return Ok(0);
        }
        loop {
            let result = inflate(&mut self.state, self.input, out, MZFlush::None);
            self.input = &self.input[result.bytes_consumed.min(self.input.len())..];
            match result.status {
                Ok(MZStatus::StreamEnd) => {
                    self.done = true;
                    return Ok(result.bytes_written);
                }
                Ok(_) | Err(MZError::Buf) => {
                    if result.bytes_written > 0 {
                        return Ok(result.bytes_written);
                    }
                    if result.bytes_consumed == 0 {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "the gzip stream is cut short",
                        ));
                    }
                }
                Err(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "the gzip stream is broken",
                    ));
                }
            }
        }
    }
}

/// The text of a SyncTeX file's bytes: unpacked when they are a gzip, as they are
/// otherwise; at most [`SYNCTEX_TEXT_MAX`] bytes and one more, to tell that it is too long.
fn text_of(bytes: &[u8]) -> Result<Box<dyn Read + '_>, SyncError> {
    let reader: Box<dyn Read + '_> = if bytes.starts_with(&[0x1f, 0x8b]) {
        let at = gzip_body(bytes).ok_or_else(|| err("The SyncTeX file is not a gzip file"))?;
        Box::new(Gunzip {
            input: &bytes[at..],
            state: miniz_oxide::inflate::stream::InflateState::new_boxed(
                miniz_oxide::DataFormat::Raw,
            ),
            done: false,
        })
    } else {
        Box::new(bytes)
    };
    Ok(Box::new(reader.take(SYNCTEX_TEXT_MAX + 1)))
}

/// The lines of a reader, each at most [`SYNCTEX_LINE_MAX`] bytes, the whole at most
/// [`SYNCTEX_TEXT_MAX`].
struct Lines<R> {
    reader: R,
    line: Vec<u8>,
    total: u64,
    max: u64,
}

impl<R: BufRead> Lines<R> {
    fn new(reader: R, max: u64) -> Lines<R> {
        Lines {
            reader,
            line: Vec::new(),
            total: 0,
            max,
        }
    }

    /// The next line without its line feed, `None` at the end.
    fn next(&mut self) -> Result<Option<&[u8]>, SyncError> {
        self.line.clear();
        loop {
            let available = match self.reader.fill_buf() {
                Ok(available) => available,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(err(format!("The SyncTeX file cannot be read: {e}"))),
            };
            if available.is_empty() {
                if self.line.is_empty() {
                    return Ok(None);
                }
                break;
            }
            let (take, found) = match available.iter().position(|b| *b == b'\n') {
                Some(n) => (n + 1, true),
                None => (available.len(), false),
            };
            let piece = &available[..if found { take - 1 } else { take }];
            if self.line.len() + piece.len() > SYNCTEX_LINE_MAX {
                return Err(err("The SyncTeX file has a line over 64 KiB; not used"));
            }
            self.line.extend_from_slice(piece);
            self.reader.consume(take);
            self.total += take as u64;
            if self.total > self.max {
                return Err(err(
                    "The SyncTeX file unpacks to more than 512 MiB; not used",
                ));
            }
            if found {
                break;
            }
        }
        if self.line.last() == Some(&b'\r') {
            self.line.pop();
        }
        Ok(Some(&self.line))
    }
}

// ----- records -----------------------------------------------------------------------------

/// What a SyncTeX file's preamble and post scriptum say of its units.
#[derive(Debug, Clone, Copy)]
struct Scale {
    pre_unit: f64,
    pre_magnification: f64,
    pre_x: f64,
    pre_y: f64,
    post_magnification: Option<f64>,
    /// In scaled points.
    post_x: Option<f64>,
    post_y: Option<f64>,
}

impl Default for Scale {
    fn default() -> Scale {
        // synctex_parser.c's defaults for a preamble that does not say.
        Scale {
            pre_unit: 8192.0,
            pre_magnification: 1000.0,
            pre_x: 578.0,
            pre_y: 578.0,
            post_magnification: None,
            post_x: None,
            post_y: None,
        }
    }
}

impl Scale {
    /// Big points in one of the file's units.
    fn unit(&self) -> f64 {
        let unit = self.pre_unit / SP_PER_BP * self.post_magnification.unwrap_or(1.0);
        unit * self.pre_magnification / 1000.0
    }

    fn x_offset(&self) -> f64 {
        self.post_x
            .map_or(self.pre_x * self.pre_unit / SP_PER_BP, |x| x / SP_PER_BP)
    }

    fn y_offset(&self) -> f64 {
        self.post_y
            .map_or(self.pre_y * self.pre_unit / SP_PER_BP, |y| y / SP_PER_BP)
    }

    fn h(&self, h: i32) -> f64 {
        f64::from(h) * self.unit() + self.x_offset()
    }

    fn v(&self, v: i32) -> f64 {
        f64::from(v) * self.unit() + self.y_offset()
    }

    fn size(&self, n: i32) -> f64 {
        f64::from(n) * self.unit()
    }
}

/// A dimension of the post scriptum (`X Offset:1in`) in scaled points; a bare number is
/// taken as points.
fn dimension(text: &str) -> Option<f64> {
    let text = text.trim();
    let end = text
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+')))
        .unwrap_or(text.len());
    let value: f64 = text[..end].parse().ok()?;
    let pt = 65_536.0;
    let per = match text[end..].trim() {
        "" | "pt" => pt,
        "sp" => 1.0,
        "bp" => SP_PER_BP,
        "in" => 72.27 * pt,
        "cm" => 72.27 / 2.54 * pt,
        "mm" => 72.27 / 25.4 * pt,
        "pc" => 12.0 * pt,
        "dd" => 1238.0 / 1157.0 * pt,
        "cc" => 12.0 * 1238.0 / 1157.0 * pt,
        _ => return None,
    };
    let sp = value * per;
    sp.is_finite().then_some(sp)
}

/// One record of a page.
#[derive(Debug, Clone, Copy)]
struct Rec {
    kind: u8,
    tag: u32,
    line: u32,
    column: Option<u32>,
    h: i32,
    v: i32,
    w: i32,
    ht: i32,
    d: i32,
    /// The box it is in: an index into the page's records.
    parent: Option<u32>,
}

impl Rec {
    fn is_box(&self) -> bool {
        matches!(self.kind, b'[' | b'(' | b'v' | b'h')
    }
}

/// `tag,line[,column]:h,v[:W[,H[,D]]]` after a record's kind; `last_v` is what `=` stands
/// for in the `v` field.
fn parse_fields(kind: u8, rest: &[u8], last_v: &mut i32) -> Option<Rec> {
    let rest = std::str::from_utf8(rest).ok()?;
    let mut parts = rest.split(':');
    let position = parts.next()?;
    let place = parts.next()?;
    let size = parts.next();
    let mut position = position.split(',');
    let tag: u32 = position.next()?.trim().parse().ok()?;
    let line: u32 = position.next()?.trim().parse().ok()?;
    let column: Option<u32> = match position.next() {
        Some(c) => c
            .trim()
            .parse::<i64>()
            .ok()
            .and_then(|c| u32::try_from(c).ok()),
        None => None,
    };
    let mut place = place.split(',');
    let h: i32 = place.next()?.trim().parse().ok()?;
    let v = place.next()?.trim();
    let v: i32 = if v == "=" { *last_v } else { v.parse().ok()? };
    *last_v = v;
    let mut size = size.unwrap_or("").split(',');
    let mut next = || -> i32 {
        size.next()
            .and_then(|n| n.trim().parse::<i32>().ok())
            .unwrap_or(0)
    };
    let (w, ht, d) = (next(), next(), next());
    Some(Rec {
        kind,
        tag,
        line,
        column,
        h,
        v,
        w,
        ht,
        d,
        parent: None,
    })
}

/// What a scan of the file is after: one page's records, or the records of some tags.
trait Visit {
    /// A record of page `page` (from 1), in a box whose ancestors are `boxes` (outermost
    /// first). Returns false to stop the scan with an error (too many records).
    fn record(&mut self, page: usize, rec: Rec, boxes: &[Rec]) -> Result<(), SyncError>;
    /// An input file and its tag.
    fn input(&mut self, tag: u32, path: &Path);
}

/// Read every line of the SyncTeX text in `bytes`, handing `visit` the records and
/// inputs; the scale is returned for the end, when the post scriptum has been read.
fn scan(bytes: &[u8], base: &Path, visit: &mut dyn Visit) -> Result<Scale, SyncError> {
    let mut lines = Lines::new(
        BufReader::with_capacity(64 << 10, text_of(bytes)?),
        SYNCTEX_TEXT_MAX,
    );
    let mut scale = Scale::default();
    let mut content = false;
    let mut post = false;
    let mut page: Option<usize> = None;
    let mut boxes: Vec<Rec> = Vec::new();
    let mut form_depth = 0usize;
    let mut last_v = 0i32;
    let mut inputs = 0usize;
    let mut version = false;
    while let Some(line) = lines.next()? {
        if line.is_empty() {
            continue;
        }
        let text = std::str::from_utf8(line).unwrap_or("");
        if !version {
            if !text.starts_with("SyncTeX Version:") {
                return Err(err("This is not a SyncTeX file"));
            }
            version = true;
            continue;
        }
        if let Some(rest) = line.strip_prefix(b"Input:") {
            // `Input:TAG:PATH`, before the content or in it.
            let rest = String::from_utf8_lossy(rest);
            let Some((tag, path)) = rest.split_once(':') else {
                continue;
            };
            let (Ok(tag), false) = (tag.trim().parse::<u32>(), path.len() > SYNCTEX_PATH_MAX)
            else {
                continue;
            };
            inputs += 1;
            if inputs > SYNCTEX_INPUTS_MAX {
                return Err(err(
                    "The SyncTeX file names more than 65536 inputs; not used",
                ));
            }
            let path = Path::new(path);
            let absolute = if path.is_absolute() {
                normalize(path)
            } else {
                normalize(&base.join(path))
            };
            visit.input(tag, &absolute);
            continue;
        }
        if !content {
            if text == "Content:" {
                content = true;
                continue;
            }
            let number = |prefix: &str| -> Option<f64> {
                text.strip_prefix(prefix)?
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
            };
            if let Some(n) = number("Unit:") {
                scale.pre_unit = if n > 0.0 { n } else { 8192.0 };
            } else if let Some(n) = number("Magnification:") {
                scale.pre_magnification = if n > 0.0 { n } else { 1000.0 };
            } else if let Some(n) = number("X Offset:") {
                scale.pre_x = n;
            } else if let Some(n) = number("Y Offset:") {
                scale.pre_y = n;
            }
            continue;
        }
        if post {
            if let Some(rest) = text.strip_prefix("Magnification:") {
                if let Ok(n) = rest.trim().parse::<f64>() {
                    if n.is_finite() && n > 0.0 {
                        scale.post_magnification = Some(n);
                    }
                }
            } else if let Some(rest) = text.strip_prefix("X Offset:") {
                scale.post_x = dimension(rest).or(scale.post_x);
            } else if let Some(rest) = text.strip_prefix("Y Offset:") {
                scale.post_y = dimension(rest).or(scale.post_y);
            }
            continue;
        }
        if text == "Post scriptum:" {
            post = true;
            continue;
        }
        let kind = line[0];
        let rest = &line[1..];
        match kind {
            b'{' => {
                let n = std::str::from_utf8(rest)
                    .ok()
                    .and_then(|n| n.trim().parse::<usize>().ok());
                page = n;
                boxes.clear();
                form_depth = 0;
            }
            b'}' => {
                page = None;
                boxes.clear();
            }
            b'<' => form_depth += 1,
            b'>' => form_depth = form_depth.saturating_sub(1),
            b']' | b')' => {
                if form_depth == 0 {
                    boxes.pop();
                }
            }
            b'[' | b'(' | b'v' | b'h' | b'x' | b'k' | b'g' | b'$' | b'r' => {
                let (Some(page), 0) = (page, form_depth) else {
                    continue;
                };
                let rec = match parse_fields(kind, rest, &mut last_v) {
                    Some(rec) => rec,
                    // A box that does not parse still opens one, so that its end closes
                    // it and not another; with no line, it names nothing.
                    None if matches!(kind, b'[' | b'(') => Rec {
                        kind,
                        tag: 0,
                        line: 0,
                        column: None,
                        h: 0,
                        v: 0,
                        w: 0,
                        ht: 0,
                        d: 0,
                        parent: None,
                    },
                    None => continue,
                };
                visit.record(page, rec, &boxes)?;
                if matches!(kind, b'[' | b'(') {
                    if boxes.len() >= SYNCTEX_DEPTH_MAX {
                        return Err(err(
                            "The SyncTeX file nests boxes deeper than 4096; not used",
                        ));
                    }
                    boxes.push(rec);
                }
            }
            _ => {}
        }
    }
    if !version {
        return Err(err("This is not a SyncTeX file"));
    }
    Ok(scale)
}

// ----- backward ----------------------------------------------------------------------------

struct Backward {
    page: usize,
    records: Vec<Rec>,
    /// Indices into `records` of the open boxes, in step with the scan's `boxes`.
    open: Vec<u32>,
    inputs: std::collections::HashMap<u32, PathBuf>,
}

impl Visit for Backward {
    fn record(&mut self, page: usize, mut rec: Rec, boxes: &[Rec]) -> Result<(), SyncError> {
        if page != self.page {
            self.open.clear();
            return Ok(());
        }
        self.open.truncate(boxes.len());
        rec.parent = self.open.last().copied();
        if self.records.len() >= SYNCTEX_PAGE_RECORDS_MAX {
            return Err(err("The page has more than 2^20 SyncTeX records; not used"));
        }
        let index = self.records.len() as u32;
        self.records.push(rec);
        if matches!(rec.kind, b'[' | b'(') {
            self.open.push(index);
        }
        Ok(())
    }

    fn input(&mut self, tag: u32, path: &Path) {
        self.inputs.insert(tag, path.to_owned());
    }
}

/// The source line that made the point (`x`, `y`) of page `page` (from 0), in big points
/// from the page's top-left corner with `y` down, by the SyncTeX text in `bytes` (a gzip
/// or not). Relative input names are taken from `base`, the SyncTeX file's directory.
/// `Ok(None)` when nothing on the page names a source line.
pub fn backward(
    bytes: &[u8],
    base: &Path,
    page: usize,
    x: f64,
    y: f64,
) -> Result<Option<SyncSource>, SyncError> {
    let mut found = Backward {
        page: page + 1,
        records: Vec::new(),
        open: Vec::new(),
        inputs: std::collections::HashMap::new(),
    };
    let scale = scan(bytes, base, &mut found)?;
    let records = &found.records;
    let usable = |r: &Rec| r.line > 0 && found.inputs.contains_key(&r.tag);
    // The point in each record's terms, in big points.
    let left = |r: &Rec| scale.h(r.h).min(scale.h(r.h) + scale.size(r.w));
    let right = |r: &Rec| scale.h(r.h).max(scale.h(r.h) + scale.size(r.w));
    let top = |r: &Rec| scale.v(r.v) - scale.size(r.ht);
    let bottom = |r: &Rec| scale.v(r.v) + scale.size(r.d);
    let contains = |r: &Rec| x >= left(r) && x <= right(r) && y >= top(r) && y <= bottom(r);
    // The smallest line (hbox) the point is in.
    let inner = records
        .iter()
        .enumerate()
        .filter(|(_, r)| matches!(r.kind, b'(' | b'h') && contains(r))
        .min_by(|(_, a), (_, b)| {
            let area = |r: &Rec| (right(r) - left(r)) * (bottom(r) - top(r));
            area(a).total_cmp(&area(b))
        })
        .map(|(n, _)| n);
    let source = |r: &Rec| SyncSource {
        path: found.inputs[&r.tag].clone(),
        line: r.line as usize,
        column: r.column.filter(|c| *c > 0).map(|c| c as usize),
    };
    if let Some(n) = inner {
        let in_box = records
            .iter()
            .filter(|r| r.parent == Some(n as u32) && !r.is_box() && usable(r));
        // What is just left of the point, else what is nearest it, on the box's line.
        let before = in_box
            .clone()
            .filter(|r| scale.h(r.h) <= x)
            .max_by(|a, b| a.h.cmp(&b.h));
        let nearest = || {
            in_box.clone().min_by(|a, b| {
                (scale.h(a.h) - x)
                    .abs()
                    .total_cmp(&(scale.h(b.h) - x).abs())
            })
        };
        if let Some(r) = before.or_else(nearest) {
            return Ok(Some(source(r)));
        }
        // The box itself, or the nearest of its ancestors that names a line.
        let mut at = Some(n as u32);
        while let Some(i) = at {
            let r = &records[i as usize];
            if usable(r) {
                return Ok(Some(source(r)));
            }
            at = r.parent;
        }
    }
    // In no line: the nearest record, a line before a page's vbox, distance down counting
    // more than across.
    let distance = |r: &Rec| {
        let dy = if y < top(r) {
            top(r) - y
        } else if y > bottom(r) {
            y - bottom(r)
        } else {
            0.0
        };
        let dx = if x < left(r) {
            left(r) - x
        } else if x > right(r) {
            x - right(r)
        } else {
            0.0
        };
        dy * 4.0 + dx
    };
    let nearest = |vbox: bool| {
        records
            .iter()
            .filter(|r| usable(r) && matches!(r.kind, b'[' | b'v') == vbox)
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))
    };
    Ok(nearest(false).or_else(|| nearest(true)).map(source))
}

// ----- forward -----------------------------------------------------------------------------

/// The first record of a line: its page and where it is, with the box it is in.
#[derive(Debug, Clone, Copy)]
struct Hit {
    page: usize,
    line: u32,
    rec: Rec,
    /// The hbox it is in, if any.
    within: Option<Rec>,
}

struct Forward<'a> {
    target: &'a Path,
    canonical: Option<PathBuf>,
    files: Option<&'a FileAccess>,
    line: u32,
    tags: std::collections::HashSet<u32>,
    exact: Option<Hit>,
    /// The first record of the nearest line after the target, and before it.
    after: Option<Hit>,
    before: Option<Hit>,
}

impl Visit for Forward<'_> {
    fn record(&mut self, page: usize, rec: Rec, boxes: &[Rec]) -> Result<(), SyncError> {
        if !self.tags.contains(&rec.tag) || rec.line == 0 || rec.kind == b'[' {
            return Ok(());
        }
        let within = if rec.kind == b'(' {
            Some(rec)
        } else {
            boxes.iter().rev().find(|b| b.kind == b'(').copied()
        };
        let hit = Hit {
            page,
            line: rec.line,
            rec,
            within,
        };
        if rec.line == self.line {
            if self.exact.is_none() {
                self.exact = Some(hit);
            }
        } else if rec.line > self.line {
            if self.after.is_none_or(|a| rec.line < a.line) {
                self.after = Some(hit);
            }
        } else if self.before.is_none_or(|b| rec.line > b.line) {
            self.before = Some(hit);
        }
        Ok(())
    }

    fn input(&mut self, tag: u32, path: &Path) {
        let same = path == self.target
            || (path.file_name() == self.target.file_name()
                && self.canonical.is_some()
                && self
                    .files
                    .and_then(|files| files.canonicalize(path).ok())
                    .is_some_and(|p| Some(p) == self.canonical));
        if same {
            self.tags.insert(tag);
        } else {
            // A tag named again for another file is that file's now.
            self.tags.remove(&tag);
        }
    }
}

/// Where line `line` (1-based) of the source file `file` (absolute) is in the PDF, by the
/// SyncTeX text in `bytes`: the first place of that line, else of the nearest line after
/// it, else before it. `files`, when given, compares file names that differ only by links.
/// `Ok(None)` when the file is not one of the PDF's inputs, or none of its lines is there.
pub fn forward(
    bytes: &[u8],
    base: &Path,
    file: &Path,
    line: usize,
    files: Option<&FileAccess>,
) -> Result<Option<SyncSpot>, SyncError> {
    let target = normalize(file);
    let canonical = files.and_then(|f| f.canonicalize(&target).ok());
    let mut found = Forward {
        target: &target,
        canonical,
        files,
        line: u32::try_from(line).unwrap_or(u32::MAX),
        tags: std::collections::HashSet::new(),
        exact: None,
        after: None,
        before: None,
    };
    let scale = scan(bytes, base, &mut found)?;
    let Some(hit) = found.exact.or(found.after).or(found.before) else {
        return Ok(None);
    };
    let line_box = hit.within.unwrap_or(hit.rec);
    #[allow(clippy::cast_possible_truncation)]
    let spot = SyncSpot {
        page: hit.page.saturating_sub(1),
        x: scale.h(hit.rec.h) as f32,
        y: scale.v(line_box.v) as f32,
        width: scale.size(line_box.w).abs() as f32,
        height: scale.size(line_box.ht).max(0.0) as f32,
        depth: scale.size(line_box.d).max(0.0) as f32,
    };
    let usable = [spot.x, spot.y, spot.width, spot.height, spot.depth]
        .iter()
        .all(|n| n.is_finite());
    Ok(usable.then_some(spot))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A SyncTeX file as pdfTeX writes one, by hand: two pages of `main.tex`, an `\input`
    /// of `chapter.tex` on the second.
    pub(crate) const FIXTURE: &str = include_str!("testdata/paper.synctex");

    /// `text` as a gzip file, as the engine writes `NAME.synctex.gz`.
    pub(crate) fn gzip(text: &[u8]) -> Vec<u8> {
        let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3];
        out.extend(miniz_oxide::deflate::compress_to_vec(text, 6));
        // The CRC is not checked; the length is the text's.
        out.extend([0, 0, 0, 0]);
        out.extend((text.len() as u32).to_le_bytes());
        out
    }

    fn base() -> &'static Path {
        Path::new("/home/me/paper")
    }

    /// One point of a box, in big points: TeX's sp over 65781.76 (Unit 1, no offset).
    fn bp(sp: i32) -> f64 {
        f64::from(sp) / SP_PER_BP
    }

    // spec: web/pdf#R125
    #[test]
    fn a_click_finds_the_line_that_made_it() {
        // The second line of the first paragraph: hbox at v 7745536 (line 12).
        let found = backward(FIXTURE.as_bytes(), base(), 0, bp(6_000_000), bp(7_700_000))
            .unwrap()
            .unwrap();
        assert_eq!(found.path, Path::new("/home/me/paper/main.tex"));
        assert_eq!(found.line, 12);
        // The first line: line 11.
        let found = backward(FIXTURE.as_bytes(), base(), 0, bp(6_000_000), bp(7_050_000))
            .unwrap()
            .unwrap();
        assert_eq!(found.line, 11);
        // Math within the line (`$` at 9000000) names its own line.
        let found = backward(FIXTURE.as_bytes(), base(), 0, bp(9_500_000), bp(7_700_000))
            .unwrap()
            .unwrap();
        assert_eq!(found.line, 13);
    }

    // spec: web/pdf#R125
    #[test]
    fn a_click_on_the_second_page_finds_the_input_file() {
        let found = backward(FIXTURE.as_bytes(), base(), 1, bp(6_000_000), bp(7_050_000))
            .unwrap()
            .unwrap();
        // A relative input name is the SyncTeX file's directory's.
        assert_eq!(found.path, Path::new("/home/me/paper/chapter.tex"));
        assert_eq!(found.line, 3);
        assert_eq!(found.column, Some(5));
        // In no line: the nearest line, not the page's vbox.
        let found = backward(FIXTURE.as_bytes(), base(), 1, bp(6_000_000), 700.0)
            .unwrap()
            .unwrap();
        assert_eq!(found.path, Path::new("/home/me/paper/main.tex"));
        assert_eq!(found.line, 22);
    }

    // spec: web/pdf#R126
    #[test]
    fn a_line_is_found_in_the_pdf() {
        let main = Path::new("/home/me/paper/main.tex");
        let spot = forward(FIXTURE.as_bytes(), base(), main, 12, None)
            .unwrap()
            .unwrap();
        assert_eq!(spot.page, 0);
        assert!((f64::from(spot.y) - bp(7_745_536)).abs() < 0.01, "{spot:?}");
        assert!((f64::from(spot.height) - bp(655_360)).abs() < 0.01);
        // A line with no record: the next line that has one.
        let spot = forward(FIXTURE.as_bytes(), base(), main, 14, None)
            .unwrap()
            .unwrap();
        assert_eq!(spot.page, 0);
        assert!((f64::from(spot.y) - bp(8_400_896)).abs() < 0.01, "{spot:?}");
        // Past the last line: the last.
        let spot = forward(FIXTURE.as_bytes(), base(), main, 400, None)
            .unwrap()
            .unwrap();
        assert_eq!(spot.page, 1);
        // The input on page two, named relatively in the file.
        let chapter = Path::new("/home/me/paper/chapter.tex");
        let spot = forward(FIXTURE.as_bytes(), base(), chapter, 3, None)
            .unwrap()
            .unwrap();
        assert_eq!(spot.page, 1);
        // A file that is not an input.
        let other = Path::new("/home/me/paper/other.tex");
        assert_eq!(
            forward(FIXTURE.as_bytes(), base(), other, 3, None),
            Ok(None)
        );
    }

    // spec: web/pdf#R124
    #[test]
    fn a_gzipped_file_reads_as_its_text() {
        let gz = gzip(FIXTURE.as_bytes());
        let plain = backward(FIXTURE.as_bytes(), base(), 0, bp(6_000_000), bp(7_700_000));
        let packed = backward(&gz, base(), 0, bp(6_000_000), bp(7_700_000));
        assert_eq!(plain, packed);
        // Cut short: an error, never a panic.
        let cut = &gz[..gz.len() / 2];
        assert!(backward(cut, base(), 0, 1.0, 1.0).is_err());
    }

    // spec: web/pdf#R127
    #[test]
    fn what_is_not_synctex_or_too_big_is_refused() {
        assert_eq!(
            backward(b"%PDF-1.5\n", base(), 0, 1.0, 1.0),
            Err(err("This is not a SyncTeX file"))
        );
        assert_eq!(
            backward(b"", base(), 0, 1.0, 1.0),
            Err(err("This is not a SyncTeX file"))
        );
        // A line over 64 KiB.
        let mut long = b"SyncTeX Version:1\nInput:1:".to_vec();
        long.extend(std::iter::repeat_n(b'a', SYNCTEX_LINE_MAX + 1));
        assert!(backward(&long, base(), 0, 1.0, 1.0)
            .unwrap_err()
            .0
            .contains("64 KiB"));
        // Boxes nested too deep.
        let mut deep = b"SyncTeX Version:1\nContent:\n{1\n".to_vec();
        for _ in 0..=SYNCTEX_DEPTH_MAX {
            deep.extend(b"(1,1:0,0:10,10,0\n");
        }
        assert!(backward(&deep, base(), 0, 1.0, 1.0)
            .unwrap_err()
            .0
            .contains("4096"));
    }

    // spec: web/pdf#R127
    #[test]
    fn what_unpacks_past_the_bound_stops_there() {
        // A small gzip of many short lines: read until the bound, then an error.
        let text = "x1,1:0,0\n".repeat(200_000);
        let gz = gzip(text.as_bytes());
        assert!(gz.len() < text.len() / 20);
        let mut lines = Lines::new(BufReader::new(text_of(&gz).unwrap()), 64 << 10);
        let error = loop {
            match lines.next() {
                Ok(Some(_)) => {}
                Ok(None) => panic!("read past the bound"),
                Err(e) => break e,
            }
        };
        assert!(error.0.contains("512 MiB"), "{error}");
        assert!(lines.total <= (64 << 10) + 16);
    }

    // spec: web/pdf#R127
    #[test]
    fn malformed_records_and_numbers_are_skipped() {
        let text = "SyncTeX Version:1\nInput:1:/a.tex\nInput:x:/b.tex\nUnit:1\nX Offset:0\n\
                    Y Offset:0\nContent:\n{1\n\
                    (1,7:notanumber,1:2,3,4\n(1,8:99999999999,1:2,3,4\n\
                    (1,9:100,=:200,300,400\nx1,9:150,=\n)\n}1\n";
        let found = backward(text.as_bytes(), base(), 0, bp(150), bp(100))
            .unwrap()
            .unwrap();
        assert_eq!(found.line, 9);
        assert_eq!(found.path, Path::new("/a.tex"));
        // A page that is not there finds nothing.
        assert_eq!(backward(text.as_bytes(), base(), 5, 1.0, 1.0), Ok(None));
    }

    #[test]
    fn units_follow_the_preamble_and_the_post_scriptum() {
        let mut scale = Scale::default();
        // synctex's defaults: an 8192 sp unit and a one-inch offset.
        assert!((scale.h(0) - 578.0 * 8192.0 / SP_PER_BP).abs() < 1e-9);
        scale.pre_unit = 1.0;
        scale.pre_x = 0.0;
        assert!((scale.h(65_782) - 1.0).abs() < 1e-3);
        scale.post_magnification = Some(2.0);
        assert!((scale.size(65_782) - 2.0).abs() < 1e-3);
        scale.post_x = dimension("1in");
        assert!((scale.x_offset() - 72.0).abs() < 1e-6);
        assert_eq!(dimension("3furlongs"), None);
    }
}
