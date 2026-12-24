use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use image::{GenericImageView, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
use zip::CompressionMethod;
use zip::write::{SimpleFileOptions, ZipWriter};

use super::*;
use image::DynamicImage;

const PRESENTATION_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// A picture of `width`×`height` in `format`, one color.
fn picture_bytes(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
    let mut encoded = Cursor::new(Vec::new());
    if format == ImageFormat::Png {
        RgbaImage::from_pixel(width, height, Rgba([30, 120, 200, 255]))
            .write_to(&mut encoded, format)
            .unwrap();
    } else {
        RgbImage::from_pixel(width, height, Rgb([200, 80, 20]))
            .write_to(&mut encoded, format)
            .unwrap();
    }
    encoded.into_inner()
}

/// A ZIP of `entries`, deflated unless an entry says otherwise.
fn write_zip(path: &Path, entries: &[(&str, Vec<u8>, CompressionMethod)]) {
    let mut zip = ZipWriter::new(std::fs::File::create(path).unwrap());
    for (name, body, method) in entries {
        let options = SimpleFileOptions::default()
            .compression_method(*method)
            .large_file(body.len() > u32::MAX as usize);
        if name.ends_with('/') {
            zip.add_directory(*name, options).unwrap();
        } else {
            zip.start_file(*name, options).unwrap();
            zip.write_all(body).unwrap();
        }
    }
    zip.finish().unwrap();
}

fn deflated(entries: &[(&str, &[u8])]) -> Vec<(&'static str, Vec<u8>, CompressionMethod)> {
    entries
        .iter()
        .map(|(name, body)| {
            (
                &*Box::leak(name.to_string().into_boxed_str()),
                body.to_vec(),
                CompressionMethod::Deflated,
            )
        })
        .collect()
}

fn file(dir: &tempfile::TempDir, name: &str, entries: &[(&str, &[u8])]) -> PathBuf {
    let path = dir.path().join(name);
    write_zip(&path, &deflated(entries));
    path
}

fn preview(path: &Path) -> Preview {
    file_preview(path.to_str().unwrap(), None).unwrap()
}

/// The card picture's size, after checking it is a JPEG `data:` URL inside the card's box.
fn thumbnail_size(preview: &Preview) -> (u32, u32) {
    let image = thumbnail(preview);
    (image.width(), image.height())
}

/// The card picture, after checking it is a JPEG `data:` URL inside the card's box.
fn thumbnail(preview: &Preview) -> DynamicImage {
    let url = preview.thumbnail_data_url.as_deref().expect("a thumbnail");
    let body = url
        .strip_prefix("data:image/jpeg;base64,")
        .expect("a JPEG data URL");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(body)
        .unwrap();
    assert!(bytes.len() <= THUMBNAIL_BYTES, "{} bytes", bytes.len());
    let image = image::load_from_memory_with_format(&bytes, ImageFormat::Jpeg).unwrap();
    assert!(image.width() <= THUMBNAIL_WIDTH && image.height() <= THUMBNAIL_HEIGHT);
    image
}

/// A ZIP end record that names `entries` entries and a directory of `size` bytes at `offset`, without a comment.
fn end_record(entries: u16, size: u32, offset: u32) -> Vec<u8> {
    let mut record = b"PK\x05\x06\0\0\0\0".to_vec();
    record.extend_from_slice(&entries.to_le_bytes());
    record.extend_from_slice(&entries.to_le_bytes());
    record.extend_from_slice(&size.to_le_bytes());
    record.extend_from_slice(&offset.to_le_bytes());
    record.extend_from_slice(&[0, 0]);
    record
}

/// `bytes`, a ZIP without a comment, with one more directory entry per name of `copies`, each naming the data of the
/// entry `from`: an overlapping archive, whose entries all inflate the same compressed run.
fn overlapped(bytes: &[u8], from: &str, copies: &[String]) -> Vec<u8> {
    let end = bytes.len() - 22;
    assert_eq!(&bytes[end..end + 4], b"PK\x05\x06");
    let half = |at: usize| usize::from(u16::from_le_bytes([bytes[at], bytes[at + 1]]));
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    let (count, size, offset) = (half(end + 10), word(end + 12), word(end + 16));
    let mut directory = bytes[offset..offset + size].to_vec();
    let mut model = None;
    let mut at = 0;
    for _ in 0..count {
        let field =
            |from: usize| usize::from(u16::from_le_bytes([directory[from], directory[from + 1]]));
        let (name, rest) = (field(at + 28), field(at + 30) + field(at + 32));
        if &directory[at + 46..at + 46 + name] == from.as_bytes() {
            model = Some((
                directory[at..at + 46].to_vec(),
                directory[at + 46 + name..at + 46 + name + rest].to_vec(),
            ));
        }
        at += 46 + name + rest;
    }
    let (fixed, rest) = model.expect("the entry to copy");
    for name in copies {
        let mut entry = fixed.clone();
        entry[28..30].copy_from_slice(&(name.len() as u16).to_le_bytes());
        entry.extend_from_slice(name.as_bytes());
        entry.extend_from_slice(&rest);
        directory.extend_from_slice(&entry);
    }
    let mut out = bytes[..offset].to_vec();
    out.extend_from_slice(&directory);
    out.extend_from_slice(&end_record(
        (count + copies.len()) as u16,
        directory.len() as u32,
        offset as u32,
    ));
    out
}

fn slide(title: Option<&str>, body: &[&str]) -> Vec<u8> {
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree>"#,
    );
    if let Some(title) = title {
        xml += &format!(
            r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title 1"/><p:nvPr><p:ph type="ctrTitle"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>{title}</a:t></a:r></a:p></p:txBody></p:sp>"#
        );
    }
    xml += r#"<p:sp><p:nvSpPr><p:cNvPr id="3" name="Body"/><p:nvPr><p:ph idx="1"/></p:nvPr></p:nvSpPr><p:txBody>"#;
    for line in body {
        xml += &format!("<a:p><a:r><a:t>{line}</a:t></a:r></a:p>");
    }
    xml += "</p:txBody></p:sp></p:spTree></p:cSld></p:sld>";
    xml.into_bytes()
}

fn slide_rels(images: &[&str]) -> Vec<u8> {
    let mut xml = String::from(
        r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>"#,
    );
    for (index, image) in images.iter().enumerate() {
        xml += &format!(
            r#"<Relationship Id="rId{}" Type="{PRESENTATION_REL}/image" Target="../media/{image}"/>"#,
            index + 2
        );
    }
    xml += r#"<Relationship Id="rId9" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/x.png" TargetMode="External"/></Relationships>"#;
    xml.into_bytes()
}

#[test]
fn a_deck_with_its_own_thumbnail_shows_it_and_its_cover_title_lines_and_slide_count() {
    let dir = tempfile::tempdir().unwrap();
    let thumb = picture_bytes(640, 400, ImageFormat::Jpeg);
    let cover = slide(
        Some("2027 사업 계획 &amp; 전략"),
        &["매출 목표", "신규 시장", "채용 계획", "투자 일정", "부록"],
    );
    let path = file(
        &dir,
        "plan.pptx",
        &[
            ("[Content_Types].xml", b"<Types/>"),
            ("docProps/thumbnail.jpeg", &thumb),
            ("ppt/slides/slide1.xml", &cover),
            ("ppt/slides/slide2.xml", &slide(None, &["둘째"])),
            ("ppt/slides/slide3.xml", &slide(None, &["셋째"])),
            ("ppt/slides/_rels/slide1.xml.rels", &slide_rels(&[])),
        ],
    );
    let card = preview(&path);
    assert_eq!(card.mime, Some(mime::PPTX));
    assert_eq!(thumbnail_size(&card), (480, 300));
    assert_eq!(card.title.as_deref(), Some("2027 사업 계획 & 전략"));
    assert_eq!(
        card.lines,
        ["매출 목표", "신규 시장", "채용 계획", "투자 일정"]
    );
    assert_eq!(
        (card.count, card.count_kind),
        (Some(3), Some(CountKind::Slides))
    );
    assert!(!card.os_thumbnail);
    let wire = serde_json::to_value(&card).unwrap();
    assert_eq!(wire["countKind"], "slides");
    assert!(wire["thumbnailDataUrl"].is_string());
    assert!(wire.get("osThumbnail").is_none() && wire.get("unchanged").is_none());
}

/// A company profile: a cover with no text at all, only a photo (and a small logo) on slide 1, and the words start
/// on slide 2. The photo is the card's picture, and the text comes from the second slide.
#[test]
fn a_cover_with_only_a_photo_shows_the_photo_and_the_next_slides_text() {
    let dir = tempfile::tempdir().unwrap();
    let photo = picture_bytes(1600, 900, ImageFormat::Jpeg);
    let logo = picture_bytes(64, 64, ImageFormat::Png);
    let path = file(
        &dir,
        "회사소개서.pptx",
        &[
            ("ppt/slides/slide1.xml", &slide(None, &[])),
            (
                "ppt/slides/_rels/slide1.xml.rels",
                &slide_rels(&["image1.png", "image2.jpeg", "chart.emf"]),
            ),
            (
                "ppt/slides/slide2.xml",
                &slide(Some("회사 개요"), &["설립 2019년", "임직원 120명"]),
            ),
            ("ppt/media/image1.png", &logo),
            ("ppt/media/image2.jpeg", &photo),
            ("ppt/media/chart.emf", b"not a raster"),
        ],
    );
    let card = preview(&path);
    // The photo (16:9), not the square logo.
    assert_eq!(thumbnail_size(&card), (480, 270));
    assert_eq!(card.title.as_deref(), Some("회사 개요"));
    assert_eq!(card.lines, ["설립 2019년", "임직원 120명"]);
    assert_eq!(card.count, Some(2));
}

#[test]
fn a_deck_follows_its_presentation_order_and_falls_back_to_its_first_media_picture() {
    let dir = tempfile::tempdir().unwrap();
    let presentation = format!(
        r#"<p:presentation xmlns:p="p" xmlns:r="{PRESENTATION_REL}"><p:sldIdLst><p:sldId id="256" r:id="rId3"/><p:sldId id="257" r:id="rId2"/></p:sldIdLst></p:presentation>"#
    );
    let rels = format!(
        r#"<Relationships><Relationship Id="rId1" Type="{PRESENTATION_REL}/slideMaster" Target="slideMasters/slideMaster1.xml"/><Relationship Id="rId2" Type="{PRESENTATION_REL}/slide" Target="slides/slide1.xml"/><Relationship Id="rId3" Type="{PRESENTATION_REL}/slide" Target="/ppt/slides/slide2.xml"/></Relationships>"#
    );
    let path = file(
        &dir,
        "moved.pptx",
        &[
            ("ppt/presentation.xml", presentation.as_bytes()),
            ("ppt/_rels/presentation.xml.rels", rels.as_bytes()),
            ("ppt/slides/slide1.xml", &slide(Some("Was first"), &[])),
            (
                "ppt/slides/slide2.xml",
                &slide(Some("Shown first"), &["moved up"]),
            ),
            (
                "ppt/media/image10.png",
                &picture_bytes(300, 300, ImageFormat::Png),
            ),
            (
                "ppt/media/image2.png",
                &picture_bytes(200, 100, ImageFormat::Png),
            ),
        ],
    );
    let card = preview(&path);
    assert_eq!(card.title.as_deref(), Some("Shown first"));
    // A macro-enabled copy is the same deck (its type stays the archive's: it has no registered one here).
    let macros = dir.path().join("moved.pptm");
    std::fs::copy(&path, &macros).unwrap();
    let same = preview(&macros);
    assert_eq!(same.mime, Some("application/zip"));
    assert_eq!(same.title.as_deref(), Some("Shown first"));
    assert_eq!(
        (same.count, same.count_kind),
        (Some(2), Some(CountKind::Slides))
    );
    assert_eq!(card.lines, ["moved up"]);
    // No picture on the first slide: the deck's first numbered one.
    assert_eq!(thumbnail_size(&card), (200, 100));
}

#[test]
fn a_text_only_deck_gives_its_words_and_leaves_the_picture_to_the_computer() {
    let dir = tempfile::tempdir().unwrap();
    let mut body = String::from(r#"<p:sld xmlns:a="a" xmlns:p="p"><p:cSld><p:spTree>"#);
    body += r#"<p:sp><p:txBody><a:p><a:r><a:t>Quarterly</a:t></a:r><a:r><a:t> review</a:t></a:r></a:p>"#;
    body += r#"<a:p><a:r><a:t>Line</a:t></a:r><a:br/><a:r><a:t>break</a:t></a:r></a:p><a:p/><a:p><a:r><a:t>  spaced   out  </a:t></a:r></a:p></p:txBody></p:sp>"#;
    body += "</p:spTree></p:cSld></p:sld>";
    let path = file(
        &dir,
        "text.pptx",
        &[("ppt/slides/slide1.xml", body.as_bytes())],
    );
    let card = preview(&path);
    assert_eq!(card.title.as_deref(), Some("Quarterly review"));
    assert_eq!(card.lines, ["Line break", "spaced out"]);
    assert!(card.thumbnail_data_url.is_none());
    assert!(card.os_thumbnail);
}

/// Past the 20 MB (and the paired host's 11 MB) a whole-file read refuses, a deck reads its directory and a few
/// entries only.
#[test]
fn a_deck_over_25_megabytes_previews_from_its_directory_and_a_few_entries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large.pptx");
    let video = vec![7u8; 26 * 1024 * 1024];
    write_zip(
        &path,
        &[
            (
                "ppt/slides/slide1.xml",
                slide(Some("Launch"), &["demo video inside"]),
                CompressionMethod::Deflated,
            ),
            (
                "docProps/thumbnail.png",
                picture_bytes(320, 180, ImageFormat::Png),
                CompressionMethod::Deflated,
            ),
            ("ppt/media/media1.mp4", video, CompressionMethod::Stored),
        ],
    );
    assert!(std::fs::metadata(&path).unwrap().len() > 25 * 1024 * 1024);
    let started = Instant::now();
    let card = preview(&path);
    assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    assert_eq!(card.title.as_deref(), Some("Launch"));
    assert_eq!(thumbnail_size(&card), (320, 180));
    assert_eq!(card.count, Some(1));
    assert!(card.size > 25 * 1024 * 1024);
}

#[test]
fn a_hangul_document_shows_its_preview_image_text_and_section_count() {
    let dir = tempfile::tempdir().unwrap();
    let text = "보고서 제목\r\n\r\n1. 개요 &amp; 목적\r\n2. 추진 내용\r\n3. 기대 효과\r\n4. 일정\r\n5. 예산\r\n";
    let path = file(
        &dir,
        "보고서.hwpx",
        &[
            ("mimetype", b"application/hwp+zip"),
            (
                "Preview/PrvImage.png",
                &picture_bytes(724, 1024, ImageFormat::Png),
            ),
            ("Preview/PrvText.txt", text.as_bytes()),
            ("Contents/section0.xml", b"<hs:sec/>"),
            ("Contents/section1.xml", b"<hs:sec/>"),
            ("Contents/header.xml", b"<hh:head/>"),
        ],
    );
    let card = preview(&path);
    assert_eq!(card.mime, Some(mime::HWPX));
    // Portrait: fits the box's height.
    assert_eq!(thumbnail_size(&card), (212, 300));
    assert_eq!(
        card.lines,
        [
            "보고서 제목",
            "1. 개요 &amp; 목적",
            "2. 추진 내용",
            "3. 기대 효과",
            "4. 일정"
        ]
    );
    assert_eq!(
        (card.count, card.count_kind),
        (Some(2), Some(CountKind::Sections))
    );
    assert_eq!(
        serde_json::to_value(&card).unwrap()["countKind"],
        "sections"
    );
}

#[test]
fn a_hangul_document_without_a_preview_image_still_reads_its_text_in_any_encoding() {
    let dir = tempfile::tempdir().unwrap();
    let utf16: Vec<u8> = "\u{feff}첫 줄\r\n둘째 줄"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let (cp949, _, _) = encoding_rs::EUC_KR.encode("한글 문서\n본문");
    for (name, body, expected) in [
        ("utf16.hwpx", utf16, ["첫 줄", "둘째 줄"]),
        ("cp949.hwpx", cp949.into_owned(), ["한글 문서", "본문"]),
    ] {
        let path = file(
            &dir,
            name,
            &[
                ("Preview/PrvText.txt", &body),
                ("Contents/section0.xml", b"<hs:sec/>"),
            ],
        );
        let card = preview(&path);
        assert!(card.thumbnail_data_url.is_none());
        assert!(card.os_thumbnail);
        assert_eq!(card.lines, expected, "{name}");
        assert_eq!(card.count, Some(1));
    }
}

#[test]
fn a_word_document_uses_its_thumbnail_else_its_first_picture_and_reads_its_paragraphs_and_pages() {
    let dir = tempfile::tempdir().unwrap();
    let document = r#"<w:document xmlns:w="w"><w:body>
        <w:p><w:pPr><w:pStyle w:val="Title"/><w:tabs><w:tab w:val="left" w:pos="720"/></w:tabs></w:pPr><w:r><w:t>Annual</w:t></w:r><w:r><w:t xml:space="preserve"> Report</w:t></w:r></w:p>
        <w:p/>
        <w:p><w:r><w:t>Revenue</w:t></w:r><w:r><w:tab/><w:t>grew</w:t></w:r><w:r><w:instrText>PAGE</w:instrText></w:r></w:p>
        <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Cell A</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
        <w:p><w:r><w:t>Four</w:t></w:r></w:p><w:p><w:r><w:t>Five</w:t></w:r></w:p><w:p><w:r><w:t>Six</w:t></w:r></w:p>
        </w:body></w:document>"#;
    let app = "<Properties><Pages>7</Pages><Words>900</Words></Properties>";
    let path = file(
        &dir,
        "report.docx",
        &[
            ("word/document.xml", document.as_bytes()),
            (
                "word/media/image1.png",
                &picture_bytes(100, 50, ImageFormat::Png),
            ),
            ("docProps/app.xml", app.as_bytes()),
        ],
    );
    let card = preview(&path);
    assert_eq!(card.mime, Some(mime::DOCX));
    assert_eq!(
        card.lines,
        ["Annual Report", "Revenue grew", "Cell A", "Four", "Five"]
    );
    assert_eq!(
        (card.count, card.count_kind),
        (Some(7), Some(CountKind::Pages))
    );
    assert_eq!(thumbnail_size(&card), (100, 50));
    assert!(card.title.is_none());

    let thumbed = file(
        &dir,
        "thumbed.docx",
        &[
            ("word/document.xml", document.as_bytes()),
            (
                "docProps/thumbnail.jpeg",
                &picture_bytes(200, 260, ImageFormat::Jpeg),
            ),
            (
                "word/media/image1.png",
                &picture_bytes(100, 50, ImageFormat::Png),
            ),
        ],
    );
    let card = preview(&thumbed);
    assert_eq!(thumbnail_size(&card), (200, 260));
    assert_eq!(card.count, None);
}

#[test]
fn a_workbook_shows_its_first_sheets_corner_and_its_sheet_count() {
    let dir = tempfile::tempdir().unwrap();
    let workbook = format!(
        r#"<workbook xmlns:r="{PRESENTATION_REL}"><sheets><sheet name="Summary" sheetId="2" r:id="rId2"/><sheet name="Data" sheetId="1" r:id="rId1"/></sheets></workbook>"#
    );
    let rels = format!(
        r#"<Relationships><Relationship Id="rId1" Type="{PRESENTATION_REL}/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="{PRESENTATION_REL}/worksheet" Target="worksheets/sheet2.xml"/><Relationship Id="rId3" Type="{PRESENTATION_REL}/sharedStrings" Target="sharedStrings.xml"/></Relationships>"#
    );
    let strings = r#"<sst count="4"><si><t>지역</t></si><si><r><t>매</t></r><r><t>출</t></r></si><si><t>서울</t><rPh><t>そうる</t></rPh></si><si/><si><t>unused</t></si></sst>"#;
    // Data starts at column B: the table starts there, cut to four columns and four rows.
    let summary = r#"<worksheet><sheetData>
        <row r="2"><c r="B2" t="s"><v>0</v></c><c r="C2" t="s"><v>1</v></c><c r="D2" t="inlineStr"><is><t>비고</t></is></c><c r="E2" t="str"><v>합계</v></c><c r="F2"><v>99</v></c></row>
        <row r="3"><c r="B3" t="s"><v>2</v></c><c r="C3"><v>1250.5</v></c><c r="D3" t="b"><v>1</v></c><c r="E3" s="1"/></row>
        <row r="4" spans="1:3"/>
        <row r="5"><c r="B5" t="s"><v>3</v></c><c r="C5"><f>SUM(C3)</f><v>1250.5</v></c></row>
        <row r="6"><c r="B6" t="e"><v>#DIV/0!</v></c></row>
        <row r="7"><c r="B7"><v>7</v></c></row>
        </sheetData></worksheet>"#;
    let path = file(
        &dir,
        "sales.xlsx",
        &[
            ("xl/workbook.xml", workbook.as_bytes()),
            ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
            ("xl/sharedStrings.xml", strings.as_bytes()),
            ("xl/worksheets/sheet1.xml", b"<worksheet><sheetData><row r=\"1\"><c r=\"A1\"><v>1</v></c></row></sheetData></worksheet>"),
            ("xl/worksheets/sheet2.xml", summary.as_bytes()),
        ],
    );
    let card = preview(&path);
    assert_eq!(card.mime, Some(mime::XLSX));
    assert_eq!(
        (card.count, card.count_kind),
        (Some(2), Some(CountKind::Sheets))
    );
    assert_eq!(
        card.table_rows,
        [
            vec!["지역", "매출", "비고", "합계"],
            vec!["서울", "1250.5", "TRUE", ""],
            vec!["", "1250.5", "", ""],
            vec!["#DIV/0!", "", "", ""],
        ]
    );
    assert!(card.thumbnail_data_url.is_none() && card.os_thumbnail);
}

#[test]
fn open_document_files_show_their_thumbnail_text_and_counts() {
    let dir = tempfile::tempdir().unwrap();
    let thumb = picture_bytes(256, 256, ImageFormat::Png);
    let text = r#"<office:document-content><office:automatic-styles><style:style style:name="P1"/></office:automatic-styles><office:body><office:text>
        <text:h text:outline-level="1">Minutes</text:h><text:p>Attendees:<text:s/>Kim,<text:tab/>Lee</text:p><text:p/>
        <text:p>Line<text:line-break/>two <text:span>spans</text:span></text:p></office:text></office:body></office:document-content>"#;
    let meta = r#"<office:document-meta><office:meta><meta:document-statistic meta:table-count="3" meta:page-count="4" meta:word-count="12"/></office:meta></office:document-meta>"#;
    let odt = file(
        &dir,
        "minutes.odt",
        &[
            ("mimetype", b"application/vnd.oasis.opendocument.text"),
            ("Thumbnails/thumbnail.png", &thumb),
            ("content.xml", text.as_bytes()),
            ("meta.xml", meta.as_bytes()),
        ],
    );
    let card = preview(&odt);
    assert_eq!(card.mime, Some(mime::ODT));
    assert_eq!(thumbnail_size(&card), (256, 256));
    assert_eq!(
        card.lines,
        ["Minutes", "Attendees: Kim, Lee", "Line two spans"]
    );
    assert_eq!(
        (card.count, card.count_kind),
        (Some(4), Some(CountKind::Pages))
    );

    let ods = file(&dir, "book.ods", &[("meta.xml", meta.as_bytes())]);
    let card = preview(&ods);
    assert_eq!(
        (card.count, card.count_kind),
        (Some(3), Some(CountKind::Sheets))
    );
    assert!(card.os_thumbnail);

    let slides = r#"<office:presentation><draw:page draw:name="1"><draw:frame><draw:text-box><text:p>Hello</text:p></draw:text-box></draw:frame></draw:page><draw:page draw:name="2"/><style:page-layout/></office:presentation>"#;
    let odp = file(&dir, "talk.odp", &[("content.xml", slides.as_bytes())]);
    let card = preview(&odp);
    assert_eq!(
        (card.count, card.count_kind),
        (Some(2), Some(CountKind::Slides))
    );
    assert_eq!(card.lines, ["Hello"]);
}

#[test]
fn an_iwork_document_shows_its_largest_preview() {
    let dir = tempfile::tempdir().unwrap();
    let path = file(
        &dir,
        "talk.key",
        &[
            ("Index/Document.iwa", b"\x00\x01"),
            (
                "preview-micro.jpg",
                &picture_bytes(32, 20, ImageFormat::Jpeg),
            ),
            (
                "preview-web.jpg",
                &picture_bytes(400, 250, ImageFormat::Jpeg),
            ),
            ("preview.jpg", &picture_bytes(1920, 1200, ImageFormat::Jpeg)),
        ],
    );
    let card = preview(&path);
    assert_eq!(card.mime, Some(mime::KEY));
    assert_eq!(thumbnail_size(&card), (480, 300));

    // Only the micro preview: still a picture.
    let small = file(
        &dir,
        "sums.numbers",
        &[(
            "preview-micro.jpg",
            &picture_bytes(32, 20, ImageFormat::Jpeg),
        )],
    );
    assert_eq!(thumbnail_size(&preview(&small)), (32, 20));
}

#[test]
fn an_archive_counts_its_files_and_lists_its_top_names() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("project.zip");
    let mut entries = deflated(&[
        ("project/", b""),
        ("project/src/", b""),
        ("project/src/main.rs", b"fn main() {}"),
        ("project/src/lib.rs", b""),
        ("project/README.md", b"# hi"),
        ("project/Cargo.toml", b""),
        ("project/.DS_Store", b""),
        ("__MACOSX/project/._README.md", b""),
    ]);
    for (name, _, method) in &mut entries {
        if name.ends_with('/') {
            *method = CompressionMethod::Stored;
        }
    }
    write_zip(&path, &entries);
    let card = preview(&path);
    assert_eq!(card.mime, Some("application/zip"));
    assert_eq!(
        (card.count, card.count_kind),
        (Some(4), Some(CountKind::Files))
    );
    assert_eq!(
        card.lines,
        ["project/src/", "project/README.md", "project/Cargo.toml"]
    );
    assert!(card.thumbnail_data_url.is_none());
    assert!(!card.os_thumbnail);

    // Several top names, cut at six.
    let many = dir.path().join("many.jar");
    let mut zip = ZipWriter::new(std::fs::File::create(&many).unwrap());
    for name in ["a.txt", "b/", "b/c.txt", "d.txt", "e.txt", "f.txt", "g.txt"] {
        if name.ends_with('/') {
            zip.add_directory(name, SimpleFileOptions::default())
                .unwrap();
        } else {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
        }
    }
    zip.finish().unwrap();
    let card = preview(&many);
    assert_eq!(card.count, Some(6));
    assert_eq!(
        card.lines,
        ["a.txt", "b/", "d.txt", "e.txt", "f.txt", "g.txt"]
    );
}

#[test]
fn a_name_without_the_utf8_flag_reads_as_korean_windows_wrote_it() {
    let (korean, _, _) = encoding_rs::EUC_KR.encode("문서.txt");
    assert_eq!(entry_name(&korean), "문서.txt");
    assert_eq!(entry_name("한글.txt".as_bytes()), "한글.txt");
    assert_eq!(entry_name(b"\xff\xfe\xfd"), "\u{fffd}\u{fffd}\u{fffd}");
}

#[test]
fn a_damaged_archive_answers_its_type_size_and_time_only() {
    let dir = tempfile::tempdir().unwrap();
    let good = file(
        &dir,
        "good.pptx",
        &[("ppt/slides/slide1.xml", &slide(Some("Title"), &[]))],
    );
    let bytes = std::fs::read(&good).unwrap();
    let cases: Vec<(&str, Vec<u8>)> = vec![
        (
            "header.pptx",
            b"PK\x03\x04garbage that is no archive".to_vec(),
        ),
        // The directory is cut off.
        ("cut.pptx", bytes[..bytes.len() - 30].to_vec()),
        // The entry's data is overwritten: its inflation fails.
        ("data.pptx", {
            let mut bytes = bytes.clone();
            for byte in &mut bytes[40..60] {
                *byte = 0xff;
            }
            bytes
        }),
        (
            "empty.zip",
            b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0".to_vec(),
        ),
    ];
    for (name, body) in cases {
        let path = dir.path().join(name);
        std::fs::write(&path, &body).unwrap();
        let card = preview(&path);
        assert_eq!(card.size, body.len() as u64, "{name}");
        assert!(card.mime.is_some(), "{name}");
        assert!(card.thumbnail_data_url.is_none(), "{name}");
        assert!(card.table_rows.is_empty(), "{name}");
        if name == "empty.zip" {
            assert_eq!(card.count, Some(0));
        } else {
            assert!(card.title.is_none() && card.lines.is_empty(), "{name}");
        }
    }
}

/// Inflating stops at each entry's cap: a slide that inflates to 24 MB of zeros, a thumbnail that does, and a
/// picture whose pixels would be too many are each read only as far as the cap, and the card is still answered.
#[test]
fn an_inflation_bomb_is_read_only_to_its_cap() {
    let dir = tempfile::tempdir().unwrap();
    let zeros = vec![0u8; 24 * 1024 * 1024];
    let mut text = slide(Some("Bomb"), &["after"]);
    text.extend(std::iter::repeat_n(b' ', 24 * 1024 * 1024));
    let wide = picture_bytes(PICTURE_SIDE + 1, 1, ImageFormat::Png);
    let path = dir.path().join("bomb.pptx");
    write_zip(
        &path,
        &[
            ("ppt/slides/slide1.xml", text, CompressionMethod::Deflated),
            (
                "docProps/thumbnail.png",
                zeros.clone(),
                CompressionMethod::Deflated,
            ),
            ("docProps/thumbnail.jpeg", wide, CompressionMethod::Deflated),
            ("ppt/media/image1.png", zeros, CompressionMethod::Deflated),
        ],
    );
    assert!(std::fs::metadata(&path).unwrap().len() < 1024 * 1024);
    let started = Instant::now();
    let card = preview(&path);
    assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
    assert!(card.thumbnail_data_url.is_none());
    // The slide's text came from its first megabyte.
    assert_eq!(card.title.as_deref(), Some("Bomb"));
    assert_eq!(card.lines, ["after"]);
}

/// An end record that names more entries than the bound, or one that needs ZIP64, is never handed to the reader;
/// a plain archive still says how many entries it has.
#[test]
fn an_archive_naming_too_many_entries_is_not_opened() {
    let dir = tempfile::tempdir().unwrap();
    let good = file(&dir, "small.zip", &[("a.txt", b"a")]);
    let bytes = std::fs::read(&good).unwrap();
    let end = bytes.len() - 22;
    assert_eq!(&bytes[end..end + 4], b"PK\x05\x06");
    for (name, count) in [
        ("many.zip", 30_000u16),
        ("many.pptx", 30_000),
        ("wide.zip", u16::MAX),
    ] {
        let mut forged = bytes.clone();
        forged[end + 8..end + 10].copy_from_slice(&count.to_le_bytes());
        forged[end + 10..end + 12].copy_from_slice(&count.to_le_bytes());
        let path = dir.path().join(name);
        std::fs::write(&path, &forged).unwrap();
        let card = preview(&path);
        assert!(card.lines.is_empty(), "{name}");
        match name {
            "many.zip" => assert_eq!(
                (card.count, card.count_kind),
                (Some(30_000), Some(CountKind::Files))
            ),
            // A ZIP64 marker with no ZIP64 record behind it: no count.
            "wide.zip" => assert_eq!(card.count, None),
            _ => {
                assert_eq!(card.count, None);
                assert!(card.os_thumbnail);
            }
        }
    }
    let mut file = std::fs::File::open(dir.path().join("many.zip")).unwrap();
    let len = file.metadata().unwrap().len();
    let ends = ends(&mut file, len).unwrap().unwrap();
    assert_eq!(
        ends,
        Ends {
            most: 30_000,
            zip64: false,
            last: Some(30_000)
        }
    );
}

#[test]
fn files_without_a_picture_of_their_own_are_left_to_the_computer() {
    let dir = tempfile::tempdir().unwrap();
    let ole = b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1\0\0\0\0";
    for name in [
        "old.ppt",
        "old.doc",
        "old.xls",
        "old.hwp",
        "locked.docx",
        "photo.heic",
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, ole).unwrap();
        let card = preview(&path);
        assert!(card.thumbnail_data_url.is_none(), "{name}");
        assert!(card.os_thumbnail, "{name}");
        assert!(card.lines.is_empty() && card.count.is_none(), "{name}");
    }
    let card = preview(&dir.path().join("locked.docx"));
    assert_eq!(card.mime, Some(mime::DOCX));
}

#[test]
fn a_picture_file_is_drawn_small_and_a_huge_one_is_left_to_the_computer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("photo.jpg");
    std::fs::write(&path, picture_bytes(2400, 1200, ImageFormat::Jpeg)).unwrap();
    let card = preview(&path);
    assert_eq!(card.mime, Some("image/jpeg"));
    assert_eq!(thumbnail_size(&card), (480, 240));
    assert!(!card.os_thumbnail);

    // A transparent PNG is drawn over white, and a small one keeps its size.
    let path = dir.path().join("logo.png");
    let mut clear = Cursor::new(Vec::new());
    RgbaImage::from_pixel(40, 20, Rgba([0, 0, 0, 0]))
        .write_to(&mut clear, ImageFormat::Png)
        .unwrap();
    std::fs::write(&path, clear.into_inner()).unwrap();
    let card = preview(&path);
    let url = card.thumbnail_data_url.as_deref().unwrap();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(url.strip_prefix("data:image/jpeg;base64,").unwrap())
        .unwrap();
    let drawn = image::load_from_memory(&bytes).unwrap().into_rgb8();
    assert_eq!(drawn.dimensions(), (40, 20));
    assert!(drawn.get_pixel(5, 5).0.iter().all(|c| *c > 240));

    // More pixels than the decoder may hold.
    let path = dir.path().join("panorama.png");
    std::fs::write(&path, picture_bytes(PICTURE_SIDE + 1, 2, ImageFormat::Png)).unwrap();
    let card = preview(&path);
    assert!(card.thumbnail_data_url.is_none());
    assert!(card.os_thumbnail);
}

#[test]
fn the_computers_own_thumbnail_is_drawn_as_the_files_picture_and_only_from_a_whole_one() {
    // A Quick Look or shell thumbnail larger than the card, half transparent: fitted, laid on white, a small JPEG.
    let mut drawn = Cursor::new(Vec::new());
    RgbaImage::from_fn(960, 1200, |x, _| {
        if x < 480 {
            Rgba([20, 40, 200, 255])
        } else {
            Rgba([0, 0, 0, 0])
        }
    })
    .write_to(&mut drawn, ImageFormat::Png)
    .unwrap();
    let card = Preview {
        thumbnail_data_url: os_thumbnail_picture(drawn.get_ref()),
        ..Preview::default()
    };
    let image = thumbnail(&card).into_rgb8();
    assert_eq!(image.dimensions(), (240, 300));
    let [red, _, blue] = image.get_pixel(60, 150).0;
    assert!(red < 80 && blue > 150, "{red} {blue}");
    assert!(image.get_pixel(200, 150).0.iter().all(|c| *c > 240));

    // A PNG from the shell or a JPEG frame; a cut one, another format or nothing is not drawn.
    let png = picture_bytes(64, 40, ImageFormat::Png);
    assert!(os_thumbnail_picture(&png).is_some());
    assert!(os_thumbnail_picture(&picture_bytes(64, 40, ImageFormat::Jpeg)).is_some());
    assert!(os_thumbnail_picture(b"GIF89a and the rest").is_none());
    assert!(os_thumbnail_picture(&png[..png.len() / 2]).is_none());
    assert!(os_thumbnail_picture(b"").is_none());
    // More pixels than the decoder may hold.
    assert!(os_thumbnail_picture(&picture_bytes(PICTURE_SIDE + 1, 2, ImageFormat::Png)).is_none());
}

#[test]
fn an_unchanged_file_answers_nothing_new_and_a_missing_one_is_a_fault() {
    let dir = tempfile::tempdir().unwrap();
    let path = file(
        &dir,
        "a.pptx",
        &[("ppt/slides/slide1.xml", &slide(Some("A"), &[]))],
    );
    let first = preview(&path);
    let known = serde_json::json!({"mtimeMs": first.mtime_ms, "size": first.size});
    let again = file_preview(path.to_str().unwrap(), Some(&known)).unwrap();
    assert!(again.unchanged);
    assert!(again.title.is_none() && again.mime.is_none());
    assert!(!again.os_thumbnail);
    let stale = serde_json::json!({"mtimeMs": first.mtime_ms, "size": first.size + 1});
    let fresh = file_preview(path.to_str().unwrap(), Some(&stale)).unwrap();
    assert!(!fresh.unchanged);
    assert_eq!(fresh.title.as_deref(), Some("A"));

    let missing = dir.path().join("gone.pptx");
    assert_eq!(
        file_preview(missing.to_str().unwrap(), None)
            .unwrap_err()
            .code,
        "file_not_found"
    );
    assert_eq!(
        file_preview(dir.path().to_str().unwrap(), None)
            .unwrap_err()
            .code,
        "not_a_file"
    );
}

#[test]
fn the_xml_reader_passes_comments_quotes_and_a_cut_end() {
    let xml = r#"<?xml version="1.0"?><!-- <a:t>hidden</a:t> --><r a="x>y" b='1'><a:t>one &amp; <![CDATA[<two>]]></a:t><e/></r><cut"#;
    let nodes: Vec<Node> = Nodes(xml).collect();
    assert_eq!(
        nodes,
        [
            Node::Open {
                name: "r",
                attrs: r#" a="x>y" b='1'"#,
                empty: false
            },
            Node::Open {
                name: "a:t",
                attrs: "",
                empty: false
            },
            Node::Text("one &amp; "),
            Node::Text("<two>"),
            Node::Close("a:t"),
            Node::Open {
                name: "e",
                attrs: "",
                empty: true
            },
            Node::Close("r"),
        ]
    );
    assert_eq!(
        element_text("<p><Pages> 12 </Pages></p>", "Pages").as_deref(),
        Some(" 12 ")
    );
    assert_eq!(element_text("<Pages>12", "Pages"), None);
}

#[test]
fn relationship_targets_resolve_inside_the_package() {
    assert_eq!(
        part("ppt/slides", "../media/image1.png"),
        "ppt/media/image1.png"
    );
    assert_eq!(part("ppt", "slides/slide1.xml"), "ppt/slides/slide1.xml");
    assert_eq!(part("ppt/slides", "/ppt/media/a.png"), "ppt/media/a.png");
    assert_eq!(part("ppt/slides", "../../../../etc/x.png"), "etc/x.png");
    assert_eq!(
        part("xl", "./worksheets/sheet1.xml"),
        "xl/worksheets/sheet1.xml"
    );
    assert_eq!(column_of("C12"), Some(3));
    assert_eq!(column_of("AA1"), Some(27));
    assert_eq!(column_of("12"), None);
}

#[test]
fn the_end_records_are_read_from_where_zip_starts_its_search() {
    // zip 9.9 searches from size_of::<Zip32CentralDirectoryEnd>() (32) + 4 + 64 KiB before the end: a record there,
    // behind a later one that does not hold, is the one it falls back to.
    const ZIP_SEARCH: usize = 32 + 4 + (1 << 16);
    let dir = tempfile::tempdir().unwrap();
    for (entries, zip64) in [(30_000u16, false), (u16::MAX, true)] {
        let mut bytes = vec![0; 100];
        bytes.extend(end_record(entries, 0, 0));
        bytes.resize(100 + ZIP_SEARCH - 22, 0);
        bytes.extend(end_record(1, 0, 0));
        assert_eq!(bytes.len() - 100, ZIP_SEARCH);
        let path = dir.path().join("hidden.zip");
        std::fs::write(&path, &bytes).unwrap();
        let mut file = std::fs::File::open(&path).unwrap();
        let found = ends(&mut file, bytes.len() as u64).unwrap().unwrap();
        assert_eq!(
            found,
            Ends {
                most: u64::from(entries),
                zip64,
                last: Some(1)
            }
        );
        let card = preview(&path);
        assert!(card.lines.is_empty());
    }
}

#[test]
fn an_archive_that_grows_after_it_was_measured_is_read_as_it_was_measured() {
    let dir = tempfile::tempdir().unwrap();
    let path = file(&dir, "growing.zip", &[("a.txt", b"a"), ("b.txt", b"b")]);
    let measured = std::fs::read(&path).unwrap();
    let len = measured.len() as u64;
    // Then more than zip's search window, ending in a record that names 30,000 entries.
    let mut grown = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    grown.write_all(&vec![0; 70_000]).unwrap();
    grown.write_all(&end_record(30_000, 0, 0)).unwrap();
    drop(grown);

    let mut card = Preview::default();
    let file = std::fs::File::open(&path).unwrap();
    let package =
        Package::open(file, len, Kind::Archive, &mut card).expect("the archive as measured");
    assert_eq!(package.archive.len(), 2);

    // Built on a file already read part way (as `ends` leaves it), the reader starts at the file's start.
    let mut file = std::fs::File::open(&path).unwrap();
    file.seek(SeekFrom::Start(len - 22)).unwrap();
    let mut reader = Budgeted::new(file, Rc::new(Cell::new(u64::MAX)), len).unwrap();
    let mut head = [0; 4];
    reader.read_exact(&mut head).unwrap();
    assert_eq!(&head, b"PK\x03\x04");
    assert_eq!(reader.stream_position().unwrap(), 4);
    assert_eq!(reader.seek(SeekFrom::End(0)).unwrap(), len);
    assert_eq!(reader.seek(SeekFrom::End(-4)).unwrap(), len - 4);
    let mut tail = vec![];
    reader.read_to_end(&mut tail).unwrap();
    assert_eq!(tail, measured[measured.len() - 4..]);
    assert_eq!(reader.seek(SeekFrom::Current(-2)).unwrap(), len - 2);
    assert!(reader.seek(SeekFrom::End(-(len as i64) - 1)).is_err());
}

#[test]
fn entries_sharing_one_compressed_run_inflate_under_the_cards_budget() {
    let dir = tempfile::tempdir().unwrap();
    let small = picture_bytes(100, 50, ImageFormat::Png);
    // (the run's inflated size, directory entries naming it, the real picture's number): six 16 MiB runs exhaust
    // the card's inflate budget inside the tries; forty small ones exhaust the tries inside the budget.
    for (run, copies, last) in [(PICTURE_BYTES as usize, 5, 7), (512 * 1024, 39, 41)] {
        let path = dir.path().join("shared.docx");
        write_zip(
            &path,
            &[
                (
                    "word/document.xml",
                    b"<w:document><w:body><w:p><w:r><w:t>Overlapping</w:t></w:r></w:p></w:body></w:document>"
                        .to_vec(),
                    CompressionMethod::Deflated,
                ),
                ("word/media/image1.png", vec![0; run], CompressionMethod::Deflated),
                (
                    Box::leak(format!("word/media/image{last}.png").into_boxed_str()),
                    small.clone(),
                    CompressionMethod::Stored,
                ),
            ],
        );
        let names: Vec<String> = (2..2 + copies)
            .map(|n| format!("word/media/image{n}.png"))
            .collect();
        let bytes = overlapped(
            &std::fs::read(&path).unwrap(),
            "word/media/image1.png",
            &names,
        );
        std::fs::write(&path, &bytes).unwrap();

        let card = preview(&path);
        assert_eq!(card.lines, ["Overlapping"], "{run}");
        assert!(card.thumbnail_data_url.is_none(), "{run}");
        assert!(card.os_thumbnail, "{run}");

        let len = bytes.len() as u64;
        let mut ignored = Preview::default();
        let mut package = Package::open(
            std::fs::File::open(&path).unwrap(),
            len,
            Kind::Docx,
            &mut ignored,
        )
        .unwrap();
        assert_eq!(package.archive.len(), copies + 3);
        assert!(package.media_picture("word/media/").is_none());
        let inflated = PACKAGE_INFLATED - package.inflated_left;
        assert!(inflated <= PACKAGE_INFLATED, "{inflated}");
        if run < PICTURE_BYTES as usize {
            assert_eq!(inflated, PICTURE_TRIES as u64 * run as u64);
        }
    }
}

#[test]
fn a_listing_of_many_names_stops_at_the_names_it_shows() {
    let spread: Vec<String> = (0..20_000).map(|n| format!("dir{n}/file.txt")).collect();
    assert_eq!(
        top_level(&spread, ""),
        ["dir0/", "dir1/", "dir2/", "dir3/", "dir4/", "dir5/"]
    );
    let mut one = vec!["project/".to_owned()];
    one.extend((0..20_000).map(|n| format!("project/f{n}.txt")));
    assert_eq!(top_level(&one, ""), ["project/"]);
    assert_eq!(
        top_level(&one, "project/"),
        ["f0.txt", "f1.txt", "f2.txt", "f3.txt", "f4.txt", "f5.txt"]
    );

    // An archive of nearly as many entries as one may hold still opens into its one folder.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big.zip");
    let mut zip = ZipWriter::new(std::fs::File::create(&path).unwrap());
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for n in 0..MAX_ENTRIES - 1 {
        zip.start_file(format!("project/f{n}.txt"), stored).unwrap();
    }
    zip.finish().unwrap();
    let card = preview(&path);
    assert_eq!(card.count, Some(MAX_ENTRIES - 1));
    assert_eq!(
        card.lines,
        [
            "project/f0.txt",
            "project/f1.txt",
            "project/f2.txt",
            "project/f3.txt",
            "project/f4.txt",
            "project/f5.txt"
        ]
    );
}

#[test]
fn a_phone_photo_is_drawn_the_way_its_exif_turns_it() {
    // Stored on its side, 1500×1000: the left half red, the right half blue.
    let stored = RgbImage::from_fn(1500, 1000, |x, _| {
        if x < 750 {
            Rgb([220, 20, 20])
        } else {
            Rgb([20, 20, 220])
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let red = |image: &DynamicImage, x: u32, y: u32| {
        let [r, _, b, _] = image.get_pixel(x, y).0;
        r > b
    };
    // (orientation, card size, red at the top or the left)
    for (orientation, size, red_first) in [
        (1, (450, 300), true),
        (3, (450, 300), false),
        (6, (200, 300), true),
        (8, (200, 300), false),
    ] {
        let path = dir.path().join(format!("photo-{orientation}.jpg"));
        std::fs::write(&path, crate::repo_images::exif_jpeg(&stored, orientation)).unwrap();
        let card = preview(&path);
        let image = thumbnail(&card);
        assert_eq!((image.width(), image.height()), size, "{orientation}");
        let (first, last) = if size.0 > size.1 {
            ((20, 150), (430, 150))
        } else {
            ((100, 20), (100, 280))
        };
        assert_eq!(red(&image, first.0, first.1), red_first, "{orientation}");
        assert_eq!(red(&image, last.0, last.1), !red_first, "{orientation}");
    }

    // A photo inside a document is turned the same way.
    let path = dir.path().join("photo.docx");
    write_zip(
        &path,
        &[(
            "word/media/image1.jpg",
            crate::repo_images::exif_jpeg(&stored, 6),
            CompressionMethod::Stored,
        )],
    );
    assert_eq!(thumbnail_size(&preview(&path)), (200, 300));
}
