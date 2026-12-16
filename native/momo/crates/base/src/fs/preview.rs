//! The chat's attachment card (`fs:file-preview`): a small picture and a few facts about a file, read where the file
//! is instead of copying the whole file to the page. A ZIP-based document (Office, HWPX, OpenDocument, iWork) or a
//! plain archive is opened by its central directory, and only the few entries the card needs are inflated, each
//! under a cap, so a 200 MB deck costs a few hundred kilobytes of reads. The picture is drawn again as a JPEG that
//! fits 480×300 (never enlarged), tens of kilobytes as a `data:` URL.
//!
//! A file that carries no picture of its own (a legacy `.ppt`, `.doc`, `.xls` or `.hwp`, a HEIC photo, a deck saved
//! without a thumbnail) answers without one and [`Preview::os_thumbnail`] set: the place where the computer's own
//! thumbnailer can add one (`ipc/fs` in the core), so no format rule here changes when it does.
//!
//! What a damaged or hostile archive can cost is bounded before the `zip` crate reads it: the end records it would
//! search are read first, and one that needs ZIP64 or names more than [`MAX_ENTRIES`] entries is not opened; the file
//! ends where its size said when it was looked at, even if it grows meanwhile; every read from disk goes through a
//! byte budget (the directory's, then each entry's, all under one for the card), every inflated entry stops at its cap
//! and all of them at the card's, and at most [`PICTURE_TRIES`] pictures are tried. A failure leaves only the file's
//! type, size and time, never a fault: the card then shows a plain chip.

use std::cell::Cell;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::rc::Rc;

use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, ImageFormat, RgbImage};
use serde::Serialize;
use serde_json::Value;
use zip::ZipArchive;

use super::error::Codes;
use super::{disk, mime};
use crate::repo_images::{attribute, decode_raster};
use crate::server::Fault;
use crate::web_peek::clean;

/// The card's picture fits this box; a smaller picture keeps its size.
pub const THUMBNAIL_WIDTH: u32 = 480;
pub const THUMBNAIL_HEIGHT: u32 = 300;
/// An archive whose end record names more entries is not opened (an Office file holds a few hundred). A plain
/// archive still answers the count its end record gives.
pub const MAX_ENTRIES: u64 = 20_000;
/// Bytes read from disk to open an archive: its end records and its central directory.
const DIRECTORY_BUDGET: u64 = 4 * 1024 * 1024;
/// Bytes read from disk past an entry's data: its local header, name and extra field.
const HEADER_SLACK: u64 = 256 * 1024;
/// Bytes one card reads from disk past the directory, and inflates, over all the entries it opens: many entries
/// can share one compressed run (an overlapping archive), so each entry's own cap does not bound their sum.
const PACKAGE_READ: u64 = 32 * 1024 * 1024;
const PACKAGE_INFLATED: u64 = 32 * 1024 * 1024;
/// Pictures a list of candidates (a slide's, a media folder's) tries before the card goes without one.
const PICTURE_TRIES: usize = 8;
/// Inflated bytes of one XML or text entry: the card needs its first lines only, and a cut document still reads.
const TEXT_BYTES: u64 = 1024 * 1024;
/// Inflated bytes of one embedded picture.
const PICTURE_BYTES: u64 = 16 * 1024 * 1024;
/// A picture file is read whole to draw it; a larger one waits for the computer's thumbnailer.
const IMAGE_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// A picture wider or taller than this, or one whose decoding needs more memory, is not drawn.
const PICTURE_SIDE: u32 = 8192;
const PICTURE_ALLOC: u64 = 96 * 1024 * 1024;
/// The encoded picture's bytes; a larger one is encoded again at a lower quality.
const THUMBNAIL_BYTES: usize = 64 * 1024;
/// Characters of one text line, and lines of a card.
const LINE_CHARS: usize = 160;
const CELL_CHARS: usize = 40;
const LINES: usize = 5;
const SLIDE_LINES: usize = 4;
const TABLE_SIDE: usize = 4;
/// Names an archive's card lists.
const LIST_NAMES: usize = 6;

/// What the card's number counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CountKind {
    Slides,
    Sheets,
    Pages,
    /// A Hangul document's sections (`Contents/section*.xml`); HWPX records no page count.
    Sections,
    Files,
}

/// The answer (`IpcFsFilePreviewResult` without `ok`, which the caller adds).
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub size: u64,
    pub mtime_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime: Option<&'static str>,
    /// The file still has the `known` mtime and size: the caller's copy is current and nothing else is said.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unchanged: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_data_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub table_rows: Vec<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count_kind: Option<CountKind>,
    /// No picture came from the file, and it is a kind the computer's thumbnailer may draw (anything but a plain
    /// archive). Never sent.
    #[serde(skip)]
    pub os_thumbnail: bool,
}

/// The card of the file at `path` (absolute), or nothing new while it still has `known`'s mtime and size. Only a file
/// that cannot be read at all is a fault.
pub fn file_preview(path: &str, known: Option<&Value>) -> Result<Preview, Fault> {
    let fail = |error: super::error::NodeError| error.fault(Codes::Missing);
    let meta = disk::stat(path).map_err(fail)?;
    if !meta.is_file() {
        return Err(Fault::new("not_a_file", "Not a file"));
    }
    let size = meta.len();
    let mtime_ms = disk::mtime_ms(&meta);
    let known = |key: &str| known.and_then(|known| known.get(key)?.as_f64());
    if known("mtimeMs") == Some(mtime_ms) && known("size") == Some(size as f64) {
        return Ok(Preview {
            size,
            mtime_ms,
            unchanged: true,
            ..Preview::default()
        });
    }
    let mut file = disk::open(path).map_err(fail)?;
    let mut head = [0; mime::HEAD_BYTES];
    let read = disk::read_into(
        &mut file,
        &mut head[..size.min(mime::HEAD_BYTES as u64) as usize],
    )
    .map_err(fail)?;
    let head = &head[..read];
    let mime = mime::viewer(head, path);
    let mut preview = Preview {
        size,
        mtime_ms,
        mime: Some(mime),
        ..Preview::default()
    };
    let kind = Kind::of(mime, head, path);
    match kind {
        Kind::Picture(format) if size <= IMAGE_FILE_BYTES => {
            let mut bytes = Vec::with_capacity(size as usize);
            if file.seek(SeekFrom::Start(0)).is_ok()
                && file.take(IMAGE_FILE_BYTES).read_to_end(&mut bytes).is_ok()
            {
                preview.thumbnail_data_url = picture(&bytes, Some(format));
            }
        }
        Kind::Picture(_) | Kind::Other => {}
        _ => {
            if let Some(mut package) = Package::open(file, size, kind, &mut preview) {
                package.describe(kind, &mut preview);
            }
        }
    }
    preview.os_thumbnail = preview.thumbnail_data_url.is_none() && kind != Kind::Archive;
    Ok(preview)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Pptx,
    Docx,
    Xlsx,
    Hwpx,
    Odt,
    Ods,
    Odp,
    IWork,
    /// Any other ZIP file: its entries are counted and the first names listed.
    Archive,
    Picture(ImageFormat),
    Other,
}

impl Kind {
    /// From the viewer's type (signature first, then suffix), so a renamed file is read as what it is. A macro or
    /// template variant of an Office or OpenDocument file has no type of its own there: its suffix names it.
    fn of(mime: &str, head: &[u8], path: &str) -> Kind {
        let suffix = path
            .rsplit_once('.')
            .map(|(_, suffix)| suffix.to_ascii_lowercase())
            .unwrap_or_default();
        let mime = match (mime, suffix.as_str()) {
            ("application/zip", "pptm" | "ppsx" | "ppsm" | "potx" | "potm") => mime::PPTX,
            ("application/zip", "docm" | "dotx" | "dotm") => mime::DOCX,
            ("application/zip", "xlsm" | "xltx" | "xltm") => mime::XLSX,
            ("application/zip", "ott") => mime::ODT,
            ("application/zip", "ots") => mime::ODS,
            ("application/zip", "otp") => mime::ODP,
            _ => mime,
        };
        match mime {
            mime::PPTX => Kind::Pptx,
            mime::DOCX => Kind::Docx,
            mime::XLSX => Kind::Xlsx,
            mime::HWPX => Kind::Hwpx,
            mime::ODT => Kind::Odt,
            mime::ODS => Kind::Ods,
            mime::ODP => Kind::Odp,
            mime::KEY | mime::PAGES | mime::NUMBERS => Kind::IWork,
            "application/zip" => Kind::Archive,
            _ => match image::guess_format(head) {
                Ok(format @ (ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP)) => {
                    Kind::Picture(format)
                }
                _ => Kind::Other,
            },
        }
        .zipped(head)
    }

    /// A document type named only by its suffix is read as a package only when its bytes are one (an encrypted
    /// `.docx` is an OLE file, and a legacy one renamed is too).
    fn zipped(self, head: &[u8]) -> Kind {
        let zip = matches!(head, [b'P', b'K', 3, 4, ..] | [b'P', b'K', 5, 6, ..]);
        match self {
            Kind::Picture(_) | Kind::Other => self,
            _ if zip => self,
            _ => Kind::Other,
        }
    }
}

/// A file read through a byte budget that the package refills before each step: past it every read fails, so no
/// directory, header or entry can make the reader walk the whole file. The file ends at `len`, the size [`ends`]
/// searched, even when it has grown since: otherwise `zip` would search a later tail nobody checked.
struct Budgeted {
    file: File,
    left: Rc<Cell<u64>>,
    len: u64,
    at: u64,
}

impl Budgeted {
    /// `file` read from its start, whatever was read of it before ([`ends`] leaves it near its end), so `at` is
    /// where the file really is.
    fn new(mut file: File, left: Rc<Cell<u64>>, len: u64) -> io::Result<Budgeted> {
        file.rewind()?;
        Ok(Budgeted {
            file,
            left,
            len,
            at: 0,
        })
    }
}

impl Read for Budgeted {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let left = self.left.get();
        if left == 0 && !buffer.is_empty() {
            return Err(io::Error::other("over the preview's read budget"));
        }
        let want = (buffer.len() as u64)
            .min(left)
            .min(self.len.saturating_sub(self.at));
        let read = self.file.read(&mut buffer[..want as usize])?;
        self.left.set(left - read as u64);
        self.at += read as u64;
        Ok(read)
    }
}

impl Seek for Budgeted {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let to = match position {
            SeekFrom::Start(to) => Some(to),
            SeekFrom::End(by) => self.len.checked_add_signed(by),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
        }
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek outside the file"))?;
        self.at = self.file.seek(SeekFrom::Start(to))?;
        Ok(self.at)
    }
}

/// What the end records `zip` would search say, read before it does: the window holds the one it searches (zip 9.9
/// starts `size_of::<Zip32CentralDirectoryEnd>() + 4 + 64 KiB` = 65,572 bytes before the end), with room to spare
/// should that struct grow, and every candidate in it counts, since `zip` falls back to an earlier one when a later
/// one does not hold.
#[derive(Debug, Default, PartialEq, Eq)]
struct Ends {
    /// The most entries any candidate names.
    most: u64,
    /// A candidate needs ZIP64 (a count or a directory field at its maximum).
    zip64: bool,
    /// The entries the last record names (its ZIP64 record's count when it has one and it reads).
    last: Option<u64>,
}

fn ends(file: &mut File, len: u64) -> io::Result<Option<Ends>> {
    const RECORD: usize = 22;
    const WINDOW: u64 = 128 + (1 << 16);
    let start = len.saturating_sub(WINDOW);
    let mut tail = vec![0; (len - start) as usize];
    file.seek(SeekFrom::Start(start))?;
    file.read_exact(&mut tail)?;
    if tail.len() < RECORD {
        return Ok(None);
    }
    let mut found: Option<Ends> = None;
    for at in (0..=tail.len() - RECORD).rev() {
        if tail[at..at + 4] != *b"PK\x05\x06" {
            continue;
        }
        let half = |offset: usize| u16::from_le_bytes([tail[at + offset], tail[at + offset + 1]]);
        let word = |offset: usize| {
            u32::from_le_bytes(
                tail[at + offset..at + offset + 4]
                    .try_into()
                    .expect("4 bytes"),
            )
        };
        let entries = half(8).max(half(10));
        let zip64 = entries == u16::MAX || word(12) == u32::MAX || word(16) == u32::MAX;
        let first = found.is_none();
        let ends = found.get_or_insert_with(Ends::default);
        ends.most = ends.most.max(u64::from(entries));
        ends.zip64 |= zip64;
        if first {
            ends.last = Some(u64::from(entries));
            if zip64 {
                ends.last = zip64_entries(file, &tail, start, at).ok().flatten();
            }
        }
    }
    Ok(found)
}

/// The entry count of the ZIP64 record the locator before the end record at `tail[at]` points to.
fn zip64_entries(file: &mut File, tail: &[u8], start: u64, at: usize) -> io::Result<Option<u64>> {
    let Some(locator) = at.checked_sub(20).map(|from| &tail[from..at]) else {
        return Ok(None);
    };
    if locator[..4] != *b"PK\x06\x07" {
        return Ok(None);
    }
    let offset = u64::from_le_bytes(locator[8..16].try_into().expect("8 bytes"));
    if offset >= start + at as u64 {
        return Ok(None);
    }
    let mut record = [0; 56];
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(&mut record)?;
    Ok((record[..4] == *b"PK\x06\x06")
        .then(|| u64::from_le_bytes(record[32..40].try_into().expect("8 bytes"))))
}

/// An opened archive, the budget its next read goes through, and what the card may still read and inflate.
struct Package {
    archive: ZipArchive<BufReader<Budgeted>>,
    budget: Rc<Cell<u64>>,
    read_left: u64,
    inflated_left: u64,
}

/// An entry's inflated bytes; `whole` when they are all of it, read without an error.
struct Inflated {
    bytes: Vec<u8>,
    whole: bool,
}

impl Package {
    /// The archive behind `file`, or none: not a ZIP, damaged, too large a directory. A plain archive past the
    /// entry bound still gets the count its last end record names.
    fn open(mut file: File, len: u64, kind: Kind, preview: &mut Preview) -> Option<Package> {
        let ends = ends(&mut file, len).ok()??;
        if ends.zip64 || ends.most > MAX_ENTRIES {
            if kind == Kind::Archive {
                preview.count = ends.last;
                preview.count_kind = ends.last.map(|_| CountKind::Files);
            }
            return None;
        }
        let budget = Rc::new(Cell::new(DIRECTORY_BUDGET));
        let reader = BufReader::with_capacity(
            64 * 1024,
            Budgeted::new(file, Rc::clone(&budget), len).ok()?,
        );
        let archive = ZipArchive::new(reader).ok()?;
        // The end records said no more; a directory that holds more anyway is not read further.
        if archive.len() as u64 > MAX_ENTRIES {
            return None;
        }
        Some(Package {
            archive,
            budget,
            read_left: PACKAGE_READ,
            inflated_left: PACKAGE_INFLATED,
        })
    }

    fn names(&self) -> impl Iterator<Item = &[u8]> {
        self.archive.file_names_raw()
    }

    /// Names of the form `<prefix><digits><suffix>`, counted.
    fn count(&self, prefix: &str, suffix: &str) -> u64 {
        self.names()
            .filter(|name| numbered(name, prefix, suffix).is_some())
            .count() as u64
    }

    /// The entry `name` inflated up to `cap` bytes, reading at most its compressed bytes and its header from disk,
    /// and no more than the card has left of either.
    fn entry(&mut self, name: &str, cap: u64) -> Option<Inflated> {
        let index = self.archive.index_for_name(name)?;
        let data = self.archive.by_index_data(index).ok()?;
        if !data.is_file() || data.encrypted() {
            return None;
        }
        let cap = cap.min(self.inflated_left);
        if cap == 0 || self.read_left == 0 {
            return None;
        }
        let stored = data.compressed_size().min(cap.saturating_mul(2));
        let budget = stored.saturating_add(HEADER_SLACK).min(self.read_left);
        self.budget.set(budget);
        let mut bytes = Vec::new();
        let read = match self.archive.by_index(index) {
            Ok(entry) => entry.take(cap + 1).read_to_end(&mut bytes).map(drop),
            Err(error) => Err(error.into()),
        };
        self.read_left -= budget - self.budget.get();
        self.inflated_left -= (bytes.len() as u64).min(self.inflated_left);
        self.budget.set(0);
        if read.is_err() && bytes.is_empty() {
            return None;
        }
        let cut = bytes.len() as u64 > cap;
        bytes.truncate(cap as usize);
        Some(Inflated {
            bytes,
            whole: read.is_ok() && !cut,
        })
    }

    /// The first `TEXT_BYTES` of a text entry; a cut or damaged one still gives what was read.
    fn text(&mut self, name: &str) -> Option<String> {
        let inflated = self.entry(name, TEXT_BYTES)?;
        Some(String::from_utf8_lossy(&inflated.bytes).into_owned())
    }

    /// The entry, whole, drawn as the card's picture.
    fn picture(&mut self, name: &str) -> Option<String> {
        let inflated = self.entry(name, PICTURE_BYTES)?;
        inflated
            .whole
            .then(|| picture(&inflated.bytes, None))
            .flatten()
    }

    /// The first of `names` the archive holds that draws.
    fn first_picture(&mut self, names: &[&str]) -> Option<String> {
        names.iter().find_map(|name| self.picture(name))
    }

    fn describe(&mut self, kind: Kind, preview: &mut Preview) {
        match kind {
            Kind::Pptx => self.pptx(preview),
            Kind::Docx => self.docx(preview),
            Kind::Xlsx => self.xlsx(preview),
            Kind::Hwpx => self.hwpx(preview),
            Kind::Odt | Kind::Ods | Kind::Odp => self.odf(kind, preview),
            Kind::IWork => {
                preview.thumbnail_data_url = self.first_picture(&[
                    "preview.jpg",
                    "preview-web.jpg",
                    "QuickLook/Thumbnail.jpg",
                    "preview-micro.jpg",
                ]);
            }
            Kind::Archive => self.archive(preview),
            Kind::Picture(_) | Kind::Other => {}
        }
    }

    /// The package's own thumbnail (`docProps/thumbnail.*`), which Office writes when asked to save one.
    fn office_thumbnail(&mut self) -> Option<String> {
        self.first_picture(&[
            "docProps/thumbnail.jpeg",
            "docProps/thumbnail.jpg",
            "docProps/thumbnail.png",
        ])
    }

    /// The parts a relationship file lists for `wanted` types (`…/officeDocument/2006/relationships/<type>`),
    /// resolved against the part `base` they belong to, in the file's order.
    fn related(&mut self, rels: &str, base: &str, wanted: &str) -> Vec<(String, String)> {
        let Some(xml) = self.text(rels) else {
            return vec![];
        };
        let folder = base.rsplit_once('/').map_or("", |(folder, _)| folder);
        Nodes(&xml)
            .filter_map(|node| match node {
                Node::Open { name, attrs, .. } if local(name) == "Relationship" => Some(attrs),
                _ => None,
            })
            .filter(|attrs| attribute(attrs, "TargetMode") != Some("External"))
            .filter(|attrs| {
                attribute(attrs, "Type").is_some_and(|t| t.rsplit('/').next() == Some(wanted))
            })
            .filter_map(|attrs| {
                let id = attribute(attrs, "Id")?;
                let target = attribute(attrs, "Target")?;
                Some((id.to_owned(), part(folder, target)))
            })
            .collect()
    }

    /// The parts a document lists in its own order (`<p:sldId r:id>`, `<sheet r:id>`), through its relationships;
    /// the numbered names (`slide1.xml`, `slide2.xml`, …) when it lists none.
    fn ordered(
        &mut self,
        main: &str,
        element: &str,
        kind: &str,
        numbered_as: (&str, &str),
    ) -> Vec<String> {
        let rels = match main.rsplit_once('/') {
            Some((folder, file)) => format!("{folder}/_rels/{file}.rels"),
            None => format!("_rels/{main}.rels"),
        };
        let targets = self.related(&rels, main, kind);
        let order: Vec<String> = self
            .text(main)
            .map(|xml| {
                Nodes(&xml)
                    .filter_map(|node| match node {
                        Node::Open { name, attrs, .. } if local(name) == element => {
                            attribute(attrs, "r:id").map(str::to_owned)
                        }
                        _ => None,
                    })
                    .filter_map(|id| {
                        targets
                            .iter()
                            .find(|(rid, _)| *rid == id)
                            .map(|(_, p)| p.clone())
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !order.is_empty() {
            return order;
        }
        let (prefix, suffix) = numbered_as;
        let mut found: Vec<(u64, String)> = self
            .names()
            .filter_map(|name| {
                let number = numbered(name, prefix, suffix)?;
                Some((number, String::from_utf8_lossy(name).into_owned()))
            })
            .collect();
        found.sort();
        found.into_iter().map(|(_, name)| name).collect()
    }

    fn pptx(&mut self, preview: &mut Preview) {
        let count = self.count("ppt/slides/slide", ".xml");
        preview.count = Some(count);
        preview.count_kind = Some(CountKind::Slides);
        let slides = self.ordered(
            "ppt/presentation.xml",
            "sldId",
            "slide",
            ("ppt/slides/slide", ".xml"),
        );
        for slide in slides.iter().take(2) {
            let Some(xml) = self.text(slide) else {
                continue;
            };
            let (title, lines) = slide_text(&xml);
            if title.is_some() || !lines.is_empty() {
                preview.title = title;
                preview.lines = lines;
                break;
            }
        }
        preview.thumbnail_data_url = self.office_thumbnail().or_else(|| {
            let first = slides.first()?.clone();
            self.slide_picture(&first)
        });
    }

    /// The largest raster the slide shows (a cover photo), else the first raster of the deck's media.
    fn slide_picture(&mut self, slide: &str) -> Option<String> {
        let (folder, file) = slide.rsplit_once('/')?;
        let rels = format!("{folder}/_rels/{file}.rels");
        let mut pictures: Vec<(u64, String)> = self
            .related(&rels, slide, "image")
            .into_iter()
            .filter(|(_, part)| raster_name(part))
            .filter_map(|(_, part)| {
                let index = self.archive.index_for_name(&part)?;
                let size = self.archive.by_index_data(index).ok()?.size();
                Some((size, part))
            })
            .collect();
        pictures.sort_by_key(|picture| std::cmp::Reverse(picture.0));
        pictures
            .into_iter()
            .take(PICTURE_TRIES)
            .find_map(|(_, part)| self.picture(&part))
            .or_else(|| self.media_picture("ppt/media/"))
    }

    /// The first raster under `folder`, in its numbered order (`image1.png` before `image10.png`).
    fn media_picture(&mut self, folder: &str) -> Option<String> {
        let mut media: Vec<(u64, String)> = self
            .names()
            .filter_map(|name| {
                let name = std::str::from_utf8(name).ok()?;
                let file = name.strip_prefix(folder)?;
                if file.contains('/') || !raster_name(file) {
                    return None;
                }
                let digits: String = file.chars().filter(char::is_ascii_digit).collect();
                Some((digits.parse().unwrap_or(u64::MAX), name.to_owned()))
            })
            .collect();
        media.sort();
        media
            .into_iter()
            .take(PICTURE_TRIES)
            .find_map(|(_, name)| self.picture(&name))
    }

    fn docx(&mut self, preview: &mut Preview) {
        if let Some(xml) = self.text("word/document.xml") {
            preview.lines = paragraphs(&xml, &["p"], &["t"], LINES);
        }
        preview.count = self
            .text("docProps/app.xml")
            .and_then(|xml| element_text(&xml, "Pages")?.trim().parse().ok());
        preview.count_kind = preview.count.map(|_| CountKind::Pages);
        preview.thumbnail_data_url = self
            .office_thumbnail()
            .or_else(|| self.media_picture("word/media/"));
    }

    fn xlsx(&mut self, preview: &mut Preview) {
        preview.count = Some(self.count("xl/worksheets/sheet", ".xml"));
        preview.count_kind = Some(CountKind::Sheets);
        self.xlsx_table(preview);
        preview.thumbnail_data_url = self.office_thumbnail();
    }

    fn xlsx_table(&mut self, preview: &mut Preview) {
        let sheets = self.ordered(
            "xl/workbook.xml",
            "sheet",
            "worksheet",
            ("xl/worksheets/sheet", ".xml"),
        );
        let Some(xml) = sheets.first().cloned().and_then(|sheet| self.text(&sheet)) else {
            return;
        };
        let cells = sheet_cells(&xml);
        let wanted = cells
            .iter()
            .filter_map(|cell| match cell.value {
                Stored::Shared(index) => Some(index),
                _ => None,
            })
            .max();
        let strings = match wanted {
            Some(last) => self
                .text("xl/sharedStrings.xml")
                .map(|xml| shared_strings(&xml, last))
                .unwrap_or_default(),
            None => vec![],
        };
        preview.table_rows = table(&cells, &strings);
    }

    fn hwpx(&mut self, preview: &mut Preview) {
        if let Some(inflated) = self.entry("Preview/PrvText.txt", TEXT_BYTES) {
            preview.lines = plain_lines(&inflated.bytes, LINES);
        }
        preview.count = Some(self.count("Contents/section", ".xml"));
        preview.count_kind = Some(CountKind::Sections);
        preview.thumbnail_data_url = self.first_picture(&[
            "Preview/PrvImage.png",
            "Preview/PrvImage.jpg",
            "Preview/PrvImage.jpeg",
        ]);
    }

    fn odf(&mut self, kind: Kind, preview: &mut Preview) {
        let content = self.entry("content.xml", TEXT_BYTES);
        if let Some(content) = &content {
            let xml = String::from_utf8_lossy(&content.bytes);
            preview.lines = paragraphs(&xml, &["p", "h"], &[], LINES);
            if kind == Kind::Odp && content.whole {
                let pages = Nodes(&xml)
                    .filter(|node| matches!(node, Node::Open { name, .. } if *name == "draw:page"))
                    .count();
                preview.count = Some(pages as u64);
            }
        }
        if kind != Kind::Odp {
            let statistic = if kind == Kind::Odt {
                "meta:page-count"
            } else {
                "meta:table-count"
            };
            preview.count = self.text("meta.xml").and_then(|xml| {
                Nodes(&xml).find_map(|node| match node {
                    Node::Open { name, attrs, .. } if local(name) == "document-statistic" => {
                        attribute(attrs, statistic)?.parse().ok()
                    }
                    _ => None,
                })
            });
        }
        preview.count_kind = preview.count.map(|_| match kind {
            Kind::Odt => CountKind::Pages,
            Kind::Ods => CountKind::Sheets,
            _ => CountKind::Slides,
        });
        preview.thumbnail_data_url = self.first_picture(&["Thumbnails/thumbnail.png"]);
    }

    /// The number of files and the first names at the archive's top (inside its one folder when it has only one).
    fn archive(&mut self, preview: &mut Preview) {
        let names: Vec<String> = self
            .names()
            .map(entry_name)
            .filter(|name| !junk(name))
            .collect();
        preview.count = Some(names.iter().filter(|name| !name.ends_with('/')).count() as u64);
        preview.count_kind = Some(CountKind::Files);
        let tops = top_level(&names, "");
        preview.lines = match tops.as_slice() {
            [only] if only.ends_with('/') => top_level(&names, only)
                .into_iter()
                .map(|name| format!("{only}{name}"))
                .collect(),
            _ => tops,
        };
    }
}

/// `<prefix><digits><suffix>`'s number.
fn numbered(name: &[u8], prefix: &str, suffix: &str) -> Option<u64> {
    let digits = name
        .strip_prefix(prefix.as_bytes())?
        .strip_suffix(suffix.as_bytes())?;
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(digits).ok()?.parse().ok()
}

/// A part named in a relationship, resolved against the folder of the part that names it (`../media/a.png` from
/// `ppt/slides`); a leading `/` is the package root.
fn part(folder: &str, target: &str) -> String {
    let mut parts: Vec<&str> = if target.starts_with('/') {
        vec![]
    } else {
        folder.split('/').filter(|s| !s.is_empty()).collect()
    };
    for piece in target.split('/') {
        match piece {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            piece => parts.push(piece),
        }
    }
    parts.join("/")
}

fn raster_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".webp"]
        .iter()
        .any(|suffix| lower.ends_with(suffix))
}

/// An entry's name as the person wrote it: UTF-8 when it is, else Korean Windows' code page (which most ZIPs made
/// there without the UTF-8 flag use), else the bytes as best read.
fn entry_name(raw: &[u8]) -> String {
    if let Ok(name) = std::str::from_utf8(raw) {
        return name.to_owned();
    }
    encoding_rs::EUC_KR
        .decode_without_bom_handling_and_without_replacement(raw)
        .map_or_else(
            || String::from_utf8_lossy(raw).into_owned(),
            |name| name.into_owned(),
        )
}

/// macOS's resource forks and Finder files, which a ZIP made there carries.
fn junk(name: &str) -> bool {
    name.starts_with("__MACOSX/") || name.rsplit('/').next() == Some(".DS_Store")
}

/// The first [`LIST_NAMES`] distinct names under `folder`, a folder's with its `/`, in the archive's order: the walk
/// ends once it has them, so a list of 20,000 names compares each with at most that many.
fn top_level(names: &[String], folder: &str) -> Vec<String> {
    let mut tops: Vec<String> = vec![];
    for name in names {
        let Some(rest) = name.strip_prefix(folder).filter(|rest| !rest.is_empty()) else {
            continue;
        };
        let top = rest.find('/').map_or(rest, |slash| &rest[..=slash]);
        if !tops.iter().any(|seen| seen == top) {
            tops.push(top.to_owned());
            if tops.len() == LIST_NAMES {
                break;
            }
        }
    }
    tops
}

/// Up to `max` non-empty lines of a plain text entry (HWPX's `PrvText.txt`): as its byte order mark says, else
/// UTF-8 when it is, else UTF-16 when half its odd bytes are zero (Latin text without a mark), else Korean Windows'
/// code page.
fn plain_lines(bytes: &[u8], max: usize) -> Vec<String> {
    let sample = &bytes[..bytes.len().min(128)];
    let zeros = sample
        .iter()
        .skip(1)
        .step_by(2)
        .filter(|b| **b == 0)
        .count();
    let text = if let Some((encoding, mark)) = encoding_rs::Encoding::for_bom(bytes) {
        encoding.decode_without_bom_handling(&bytes[mark..]).0
    } else if let Some(text) =
        encoding_rs::UTF_8.decode_without_bom_handling_and_without_replacement(bytes)
        && !(sample.len() >= 4 && zeros * 4 >= sample.len())
    {
        text
    } else if sample.len() >= 4 && zeros * 4 >= sample.len() {
        encoding_rs::UTF_16LE.decode_without_bom_handling(bytes).0
    } else {
        encoding_rs::EUC_KR.decode_without_bom_handling(bytes).0
    };
    text.lines()
        .filter_map(|line| plain(line, LINE_CHARS))
        .take(max)
        .collect()
}

/// A text line with its whitespace runs made one space, cut at `max` characters; None when it is empty. Plain text
/// has no entities, so `&` stays as written.
fn plain(line: &str, max: usize) -> Option<String> {
    clean(&line.replace('&', "&amp;"), max)
}

/// The card's picture from the PNG the computer's own thumbnailer drew for a file without one ([`Preview::os_thumbnail`],
/// the shell's `fs.osThumbnail`): the same bounds, fit, white ground and JPEG as a picture the file carries. None for
/// anything but a PNG this build decodes.
pub fn os_thumbnail_picture(png: &[u8]) -> Option<String> {
    picture(png, Some(ImageFormat::Png))
}

/// The card's picture: a raster the build decodes, under the decoder's bounds, drawn again to fit the card, turned
/// as its EXIF orientation says (a phone's portrait photo is stored on its side), and encoded as a JPEG on white (a
/// transparent picture's background), which carries no EXIF.
fn picture(bytes: &[u8], format: Option<ImageFormat>) -> Option<String> {
    let format = match format {
        Some(format) => format,
        None => image::guess_format(bytes).ok()?,
    };
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
    ) {
        return None;
    }
    let (decoded, orientation) = decode_raster(bytes, format, PICTURE_SIDE, PICTURE_ALLOC)?;
    // Shrunk first, so turning it copies the small picture; a quarter turn swaps the box it must fit.
    let quarter = matches!(
        orientation,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    );
    let mut small = if quarter {
        fit(decoded, THUMBNAIL_HEIGHT, THUMBNAIL_WIDTH)
    } else {
        fit(decoded, THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT)
    };
    small.apply_orientation(orientation);
    let rgb = opaque(small);
    let mut quality = 82;
    loop {
        let mut encoded = Vec::new();
        JpegEncoder::new_with_quality(&mut encoded, quality)
            .encode_image(&rgb)
            .ok()?;
        if encoded.len() <= THUMBNAIL_BYTES || quality <= 40 {
            return Some(format!(
                "data:image/jpeg;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(encoded)
            ));
        }
        quality -= 21;
    }
}

/// Smaller to fit a `width`×`height` box, never larger. A camera-sized picture is first halved fast, then filtered.
fn fit(image: DynamicImage, width: u32, height: u32) -> DynamicImage {
    if image.width() <= width && image.height() <= height {
        return image;
    }
    let image = if image.width() > 4 * width || image.height() > 4 * height {
        image.thumbnail(2 * width, 2 * height)
    } else {
        image
    };
    image.resize(width, height, FilterType::Triangle)
}

/// The picture over white.
fn opaque(image: DynamicImage) -> RgbImage {
    if !image.color().has_alpha() {
        return image.into_rgb8();
    }
    let rgba = image.into_rgba8();
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let over =
            |c: u8| ((u32::from(c) * u32::from(a) + 255 * (255 - u32::from(a)) + 127) / 255) as u8;
        image::Rgb([over(r), over(g), over(b)])
    })
}

/// One step through an XML document: a tag or the text between two. Enough for the few elements a card reads: no
/// DTD, names as written (prefix included). A document cut under its cap simply ends.
#[derive(Debug, PartialEq, Eq)]
enum Node<'a> {
    Open {
        name: &'a str,
        attrs: &'a str,
        empty: bool,
    },
    Close(&'a str),
    Text(&'a str),
}

struct Nodes<'a>(&'a str);

impl<'a> Iterator for Nodes<'a> {
    type Item = Node<'a>;

    fn next(&mut self) -> Option<Node<'a>> {
        loop {
            let rest = self.0;
            if rest.is_empty() {
                return None;
            }
            let Some(tag) = rest.strip_prefix('<') else {
                let end = rest.find('<').unwrap_or(rest.len());
                self.0 = &rest[end..];
                return Some(Node::Text(&rest[..end]));
            };
            if let Some(body) = tag.strip_prefix("![CDATA[") {
                let end = body.find("]]>").unwrap_or(body.len());
                self.0 = body.get(end + 3..).unwrap_or("");
                return Some(Node::Text(&body[..end]));
            }
            if let Some(body) = tag.strip_prefix("!--") {
                self.0 = body.find("-->").map_or("", |end| &body[end + 3..]);
                continue;
            }
            let end = tag_end(tag)?;
            self.0 = &tag[end + 1..];
            let inner = &tag[..end];
            if inner.starts_with(['?', '!']) {
                continue;
            }
            if let Some(name) = inner.strip_prefix('/') {
                return Some(Node::Close(name.trim()));
            }
            let (inner, empty) = match inner.strip_suffix('/') {
                Some(inner) => (inner, true),
                None => (inner, false),
            };
            let split = inner
                .find(|c: char| c.is_ascii_whitespace())
                .unwrap_or(inner.len());
            return Some(Node::Open {
                name: &inner[..split],
                attrs: &inner[split..],
                empty,
            });
        }
    }
}

/// Where a tag that starts after its `<` ends, quoted attribute values passed over.
fn tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    for (at, byte) in tag.bytes().enumerate() {
        match quote {
            Some(open) if byte == open => quote = None,
            Some(_) => {}
            None if matches!(byte, b'"' | b'\'') => quote = Some(byte),
            None if byte == b'>' => return Some(at),
            None => {}
        }
    }
    None
}

/// A name without its prefix (`a:p` is `p`).
fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

/// Elements whose start or empty tag stands for a space inside a paragraph.
fn spacing(name: &str) -> bool {
    matches!(local(name), "br" | "cr" | "tab" | "s" | "line-break")
}

/// Up to `max` non-empty paragraphs (`para` elements by local name) in document order, each paragraph's text taken
/// from its `text` elements only, or from everything inside it when `text` is empty. A paragraph inside another
/// (a text box in a paragraph) is read as its own.
fn paragraphs(xml: &str, para: &[&str], text: &[&str], max: usize) -> Vec<String> {
    let mut found = vec![];
    let mut open: Vec<String> = vec![];
    let mut in_text = 0usize;
    for node in Nodes(xml) {
        match node {
            Node::Open {
                name, empty: false, ..
            } if para.contains(&local(name)) => open.push(String::new()),
            Node::Close(name) if para.contains(&local(name)) => {
                if let Some(raw) = open.pop()
                    && let Some(line) = clean(&raw, LINE_CHARS)
                {
                    found.push(line);
                    if found.len() == max {
                        break;
                    }
                }
            }
            Node::Open {
                name, empty: false, ..
            } if text.contains(&local(name)) => in_text += 1,
            Node::Close(name) if text.contains(&local(name)) => in_text = in_text.saturating_sub(1),
            Node::Open { name, .. } if spacing(name) => {
                if let Some(raw) = open.last_mut() {
                    raw.push(' ');
                }
            }
            Node::Text(raw) if text.is_empty() || in_text > 0 => {
                if let Some(paragraph) = open.last_mut() {
                    paragraph.push_str(raw);
                }
            }
            _ => {}
        }
    }
    found
}

/// A slide's title (the text of its title placeholder, else its first paragraph) and the lines after it.
fn slide_text(xml: &str) -> (Option<String>, Vec<String>) {
    let mut title = None;
    let mut lines = vec![];
    let mut shapes = 0usize;
    let mut title_shape = false;
    let mut paragraph: Option<String> = None;
    let mut in_text = false;
    for node in Nodes(xml) {
        match node {
            Node::Open {
                name, empty: false, ..
            } if local(name) == "sp" => {
                shapes += 1;
                if shapes == 1 {
                    title_shape = false;
                }
            }
            Node::Close(name) if local(name) == "sp" => shapes = shapes.saturating_sub(1),
            Node::Open { name, attrs, .. } if local(name) == "ph" => {
                title_shape |= matches!(attribute(attrs, "type"), Some("title" | "ctrTitle"));
            }
            Node::Open {
                name: "a:p",
                empty: false,
                ..
            } => paragraph = Some(String::new()),
            Node::Close("a:p") => {
                if let Some(line) = paragraph.take().and_then(|raw| clean(&raw, LINE_CHARS)) {
                    if title_shape && shapes > 0 && title.is_none() {
                        title = Some(line);
                    } else {
                        lines.push(line);
                    }
                }
            }
            Node::Open {
                name: "a:t",
                empty: false,
                ..
            } => in_text = true,
            Node::Close("a:t") => in_text = false,
            Node::Open { name: "a:br", .. } => {
                if let Some(raw) = &mut paragraph {
                    raw.push(' ');
                }
            }
            Node::Text(raw) if in_text => {
                if let Some(paragraph) = &mut paragraph {
                    paragraph.push_str(raw);
                }
            }
            _ => {}
        }
        if title.is_some() && lines.len() >= SLIDE_LINES {
            break;
        }
    }
    if title.is_none() && !lines.is_empty() {
        title = Some(lines.remove(0));
    }
    lines.truncate(SLIDE_LINES);
    (title, lines)
}

/// The text of the first `name` element (by local name).
fn element_text(xml: &str, name: &str) -> Option<String> {
    let mut nodes = Nodes(xml);
    nodes.find(
        |node| matches!(node, Node::Open { name: open, empty: false, .. } if local(open) == name),
    )?;
    let mut text = String::new();
    for node in nodes {
        match node {
            Node::Text(raw) => text.push_str(raw),
            Node::Close(close) if local(close) == name => return Some(text),
            _ => {}
        }
    }
    None
}

/// A cell's value as the sheet stores it.
#[derive(Debug, PartialEq)]
enum Stored {
    Shared(usize),
    Text(String),
}

#[derive(Debug, PartialEq)]
struct SheetCell {
    row: u32,
    column: u32,
    value: Stored,
}

/// The cells of a sheet's first `TABLE_SIDE` rows that hold a value.
fn sheet_cells(xml: &str) -> Vec<SheetCell> {
    let mut cells = vec![];
    let mut rows = 0;
    let mut row = 0;
    let mut column = 0;
    // The open cell: its type and the raw text of its `<v>` or inline `<t>`.
    let mut cell: Option<(String, String)> = None;
    let mut in_value = false;
    for node in Nodes(xml) {
        match node {
            Node::Open { name, attrs, empty } if local(name) == "row" => {
                if rows == TABLE_SIDE {
                    break;
                }
                row = attribute(attrs, "r")
                    .and_then(|r| r.parse().ok())
                    .unwrap_or(row + 1);
                column = 0;
                if empty {
                    continue;
                }
            }
            Node::Close(name) if local(name) == "row" => {
                if cells.last().is_some_and(|cell: &SheetCell| cell.row == row) {
                    rows += 1;
                }
            }
            Node::Open { name, attrs, empty } if local(name) == "c" => {
                column = attribute(attrs, "r")
                    .and_then(column_of)
                    .unwrap_or(column + 1);
                if !empty {
                    cell = Some((
                        attribute(attrs, "t").unwrap_or("n").to_owned(),
                        String::new(),
                    ));
                }
            }
            Node::Open {
                name, empty: false, ..
            } if matches!(local(name), "v" | "t") => in_value = true,
            Node::Close(name) if matches!(local(name), "v" | "t") => in_value = false,
            Node::Text(raw) if in_value => {
                if let Some((_, value)) = &mut cell {
                    value.push_str(raw);
                }
            }
            Node::Close(name) if local(name) == "c" => {
                let Some((kind, raw)) = cell.take() else {
                    continue;
                };
                let value = match kind.as_str() {
                    "s" => match raw.trim().parse() {
                        Ok(index) => Stored::Shared(index),
                        Err(_) => continue,
                    },
                    "b" => {
                        Stored::Text(if raw.trim() == "1" { "TRUE" } else { "FALSE" }.to_owned())
                    }
                    _ => match clean(&raw, CELL_CHARS) {
                        Some(text) => Stored::Text(text),
                        None => continue,
                    },
                };
                cells.push(SheetCell { row, column, value });
            }
            _ => {}
        }
    }
    cells
}

/// `C12`'s column, from 1.
fn column_of(reference: &str) -> Option<u32> {
    let letters: String = reference
        .chars()
        .take_while(char::is_ascii_alphabetic)
        .collect();
    if letters.is_empty() || letters.len() > 3 {
        return None;
    }
    Some(letters.bytes().fold(0, |n, b| {
        n * 26 + u32::from(b.to_ascii_uppercase() - b'A' + 1)
    }))
}

/// The shared strings up to index `last`: each `<si>`'s text runs, its phonetic guides (`<rPh>`) left out.
fn shared_strings(xml: &str, last: usize) -> Vec<String> {
    let mut strings = vec![];
    let mut item: Option<String> = None;
    let mut in_text = false;
    let mut phonetic = 0usize;
    for node in Nodes(xml) {
        match node {
            Node::Open {
                name, empty: false, ..
            } if local(name) == "si" => item = Some(String::new()),
            Node::Open {
                name, empty: true, ..
            } if local(name) == "si" => strings.push(String::new()),
            Node::Close(name) if local(name) == "si" => {
                strings.push(
                    item.take()
                        .and_then(|raw| clean(&raw, CELL_CHARS))
                        .unwrap_or_default(),
                );
            }
            Node::Open {
                name, empty: false, ..
            } if local(name) == "rPh" => phonetic += 1,
            Node::Close(name) if local(name) == "rPh" => phonetic = phonetic.saturating_sub(1),
            Node::Open {
                name, empty: false, ..
            } if local(name) == "t" => in_text = true,
            Node::Close(name) if local(name) == "t" => in_text = false,
            Node::Text(raw) if in_text && phonetic == 0 => {
                if let Some(item) = &mut item {
                    item.push_str(raw);
                }
            }
            _ => {}
        }
        if strings.len() > last {
            break;
        }
    }
    strings
}

/// The rows of `cells`, from the leftmost column that holds a value, at most `TABLE_SIDE` wide; a shared string the
/// read prefix does not reach is left empty.
fn table(cells: &[SheetCell], strings: &[String]) -> Vec<Vec<String>> {
    let Some(left) = cells.iter().map(|cell| cell.column).min() else {
        return vec![];
    };
    let mut rows: Vec<(u32, Vec<String>)> = vec![];
    for cell in cells {
        let Some(offset) = cell
            .column
            .checked_sub(left)
            .map(|n| n as usize)
            .filter(|n| *n < TABLE_SIDE)
        else {
            continue;
        };
        let text = match &cell.value {
            Stored::Shared(index) => strings.get(*index).cloned().unwrap_or_default(),
            Stored::Text(text) => text.clone(),
        };
        if rows.last().is_none_or(|(row, _)| *row != cell.row) {
            rows.push((cell.row, vec![String::new(); TABLE_SIDE]));
        }
        rows.last_mut().expect("a row").1[offset] = text;
    }
    let mut rows: Vec<Vec<String>> = rows
        .into_iter()
        .map(|(_, row)| row)
        .filter(|row| row.iter().any(|cell| !cell.is_empty()))
        .collect();
    let width = rows
        .iter()
        .map(|row| {
            row.iter()
                .rposition(|cell| !cell.is_empty())
                .map_or(0, |at| at + 1)
        })
        .max()
        .unwrap_or(0);
    for row in &mut rows {
        row.truncate(width);
    }
    rows
}

#[cfg(test)]
mod tests;
