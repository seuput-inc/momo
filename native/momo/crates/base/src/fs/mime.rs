//! File viewer types can fall back to a suffix. Markdown images require a signature. A 3D model (`Model3D` in the
//! chat) is named by its header where the format has one (binary glTF 2.0, binary FBX, PLY) and by its suffix
//! otherwise (`.glb`, `.gltf`, `.obj` with its `.mtl`, `.fbx`, `.stl`, `.ply`, `.dae`); the viewer checks the bytes
//! again.

use std::path::Path;

pub(super) const HEAD_BYTES: usize = 512;
const OCTET_STREAM: &str = "application/octet-stream";
pub const DOCX: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
pub const XLSX: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
pub const PPTX: &str = "application/vnd.openxmlformats-officedocument.presentationml.presentation";
/// Hancom's OWPML package (KS X 6101), the ZIP form of a Hangul document.
pub const HWPX: &str = "application/hwp+zip";
pub const ODT: &str = "application/vnd.oasis.opendocument.text";
pub const ODS: &str = "application/vnd.oasis.opendocument.spreadsheet";
pub const ODP: &str = "application/vnd.oasis.opendocument.presentation";
/// iWork '13 and later save a document as one ZIP file; the types are the ones Apple registers.
pub const KEY: &str = "application/vnd.apple.keynote";
pub const PAGES: &str = "application/vnd.apple.pages";
pub const NUMBERS: &str = "application/vnd.apple.numbers";
pub const GLB: &str = "model/gltf-binary";
pub const GLTF: &str = "model/gltf+json";
pub const OBJ: &str = "model/obj";
pub const MTL: &str = "model/mtl";
pub const STL: &str = "model/stl";
pub const DAE: &str = "model/vnd.collada+xml";
/// FBX and PLY have no registered type: these are the names their tools use.
pub const FBX: &str = "application/vnd.autodesk.fbx";
pub const PLY: &str = "application/x-ply";

fn magic(head: &[u8]) -> Option<&'static str> {
    let mime = if head.starts_with(b"%PDF-") {
        "application/pdf"
    } else if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if head.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        "image/gif"
    } else if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WAVE") {
        "audio/wav"
    } else if head.len() >= 12 && &head[4..8] == b"ftyp" {
        match &head[8..12] {
            b"avif" | b"avis" => "image/avif",
            b"qt  " => "video/quicktime",
            b"M4A " | b"M4B " => "audio/mp4",
            _ => "video/mp4",
        }
    } else if head.starts_with(b"\x1a\x45\xdf\xa3") {
        if head[..head.len().min(64)].windows(4).any(|w| w == b"webm") {
            "video/webm"
        } else {
            "video/x-matroska"
        }
    } else if head.starts_with(b"ID3") {
        "audio/mpeg"
    } else if head.starts_with(b"OggS") {
        "audio/ogg"
    } else if head.starts_with(b"fLaC") {
        "audio/flac"
    } else if matches!(
        head,
        [b'P', b'K', 3, 4, ..] | [b'P', b'K', 5, 6, ..] | [b'P', b'K', 7, 8, ..]
    ) {
        "application/zip"
    } else if head.starts_with(b"\x1f\x8b") {
        "application/gzip"
    } else if head.starts_with(b"SQLite format 3\0") {
        "application/vnd.sqlite3"
    } else if head.starts_with(b"glTF") && head.get(4..8) == Some(&[2, 0, 0, 0]) {
        // The 12-byte GLB header: magic, container version 2 (little-endian), total length.
        GLB
    } else if head.starts_with(b"Kaydara FBX Binary  \0") {
        FBX
    } else if head.starts_with(b"ply\nformat ") || head.starts_with(b"ply\r\nformat ") {
        PLY
    } else if head.starts_with(b"BM") && head.get(6..10) == Some(b"\0\0\0\0") {
        "image/bmp"
    } else if matches!(head, [0, 0, 1, 0, low, high, ..] if *low != 0 || *high != 0) {
        "image/x-icon"
    } else if matches!(head, [0xff, n, ..] if n & 0xe0 == 0xe0 && n & 0x18 != 0x08 && n & 0x06 != 0)
    {
        "audio/mpeg"
    } else {
        return None;
    };
    Some(mime)
}

fn extension(path: &str) -> &'static str {
    let Some(ext) = Path::new(path).extension().and_then(|e| e.to_str()) else {
        return OCTET_STREAM;
    };
    // The longest known suffixes are sqlite3 and numbers. Lowercase like JS, including the Kelvin sign in MKV.
    let mut lower = [0; 7];
    let mut len = 0;
    for c in ext.chars().flat_map(char::to_lowercase) {
        if len == lower.len() || !c.is_ascii() {
            return OCTET_STREAM;
        }
        lower[len] = c as u8;
        len += 1;
    }
    match &lower[..len] {
        b"pdf" => "application/pdf",
        b"png" => "image/png",
        b"jpg" | b"jpeg" => "image/jpeg",
        b"gif" => "image/gif",
        b"webp" => "image/webp",
        b"avif" => "image/avif",
        b"bmp" => "image/bmp",
        b"ico" => "image/x-icon",
        b"svg" => "image/svg+xml",
        b"mp4" | b"m4v" => "video/mp4",
        b"mov" => "video/quicktime",
        b"webm" => "video/webm",
        b"mkv" => "video/x-matroska",
        b"ogv" => "video/ogg",
        b"mp3" => "audio/mpeg",
        b"m4a" => "audio/mp4",
        b"aac" => "audio/aac",
        b"wav" => "audio/wav",
        b"ogg" | b"oga" | b"opus" => "audio/ogg",
        b"weba" => "audio/webm",
        b"flac" => "audio/flac",
        b"docx" => DOCX,
        b"xlsx" => XLSX,
        b"pptx" => PPTX,
        b"hwpx" => HWPX,
        b"odt" => ODT,
        b"ods" => ODS,
        b"odp" => ODP,
        b"key" => KEY,
        b"pages" => PAGES,
        b"numbers" => NUMBERS,
        b"zip" => "application/zip",
        b"gz" | b"tgz" => "application/gzip",
        b"tar" => "application/x-tar",
        b"7z" => "application/x-7z-compressed",
        b"sqlite" | b"sqlite3" => "application/vnd.sqlite3",
        b"wasm" => "application/wasm",
        b"glb" => GLB,
        b"gltf" => GLTF,
        b"obj" => OBJ,
        b"mtl" => MTL,
        b"fbx" => FBX,
        b"stl" => STL,
        b"ply" => PLY,
        b"dae" => DAE,
        _ => OCTET_STREAM,
    }
}

pub fn viewer(bytes: &[u8], path: &str) -> &'static str {
    match magic(bytes) {
        None => extension(path),
        Some(container @ ("application/zip" | "video/mp4" | "audio/ogg" | "video/webm")) => {
            let ext = extension(path);
            match (container, ext) {
                (
                    "application/zip",
                    DOCX | XLSX | PPTX | HWPX | ODT | ODS | ODP | KEY | PAGES | NUMBERS,
                )
                | ("video/mp4", "audio/mp4")
                | ("audio/ogg", "video/ogg")
                | ("video/webm", "audio/webm") => ext,
                _ => container,
            }
        }
        Some(mime) => mime,
    }
}

/// The type of the file at `path`, by its first bytes, else by its name.
pub fn of_file(path: &str) -> &'static str {
    let mut head = Vec::new();
    if let Ok(file) = std::fs::File::open(path) {
        let _ = std::io::Read::read_to_end(
            &mut std::io::Read::take(file, HEAD_BYTES as u64),
            &mut head,
        );
    }
    viewer(&head, path)
}

pub fn image(bytes: &[u8]) -> Option<&'static str> {
    let head = &bytes[..bytes.len().min(HEAD_BYTES)];
    if let Some(mime) = magic(head) {
        return mime.starts_with("image/").then_some(mime);
    }
    let start = head.iter().position(|&b| b == b'<')?;
    if !std::str::from_utf8(&head[..start])
        .ok()?
        .chars()
        .all(super::order::is_js_space)
    {
        return None;
    }
    let tag = &head[start..];
    let svg = |w: &[u8]| w.eq_ignore_ascii_case(b"<svg");
    (tag.get(..4).is_some_and(svg)
        || (tag
            .get(..5)
            .is_some_and(|w| w.eq_ignore_ascii_case(b"<?xml"))
            && tag.windows(4).any(svg)))
    .then_some("image/svg+xml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_matches_captured_typescript_signatures() {
        let cases: &[(&[u8], &str, &str)] = &[
            (b"\x1a\x45\xdf\xa3webm", "x.weba", "audio/webm"),
            (b"BM\0\0\0\0\0\0\0\0", "x", "image/bmp"),
            (b"\0\0\x01\0\x01\0", "x", "image/x-icon"),
            (b"\0\0\0\0ftypavis", "x", "image/avif"),
            (b"\0\0\0\0ftypM4B ", "x", "audio/mp4"),
            (b"PK\x05\x06", "x", "application/zip"),
            (b"PK\x07\x08", "x", "application/zip"),
            (b"\xff\xe8", "x", OCTET_STREAM),
            (b"\xff\xf9", "x", OCTET_STREAM),
            (b"\xff\xfe", "x", "audio/mpeg"),
            (b"GIF87a", "x", "image/gif"),
            (b"", "x.mKv", "video/x-matroska"),
        ];
        for &(head, path, expected) in cases {
            assert_eq!(viewer(head, path), expected, "{head:x?} {path}");
        }
    }

    #[test]
    fn a_3d_model_is_a_gltf_binary_by_its_header_and_a_gltf_file_by_its_suffix() {
        let glb = b"glTF\x02\0\0\0\x0c\0\0\0";
        let cases: &[(&[u8], &str, &str)] = &[
            (glb, "house.glb", GLB),
            // The header names the type whatever the file is called.
            (glb, "house.bin", GLB),
            (glb, "house", GLB),
            // glTF 1.0 binaries and a cut header are not ones the viewer reads; the suffix still names the file.
            (b"glTF\x01\0\0\0\x0c\0\0\0", "old.bin", OCTET_STREAM),
            (b"glTF", "cut.bin", OCTET_STREAM),
            (b"", "empty.GLB", GLB),
            (b"{\"asset\":{\"version\":\"2.0\"}}", "scene.gltf", GLTF),
            (b"", "scene.GLTF", GLTF),
            // JSON alone is no model: only the suffix says so.
            (
                b"{\"asset\":{\"version\":\"2.0\"}}",
                "scene.json",
                OCTET_STREAM,
            ),
            // Another signature wins over a model suffix, so a renamed picture or archive is never served as a model.
            (b"\x89PNG\r\n\x1a\n", "fake.glb", "image/png"),
            (b"PK\x03\x04", "fake.gltf", "application/zip"),
        ];
        for &(head, path, expected) in cases {
            assert_eq!(viewer(head, path), expected, "{head:x?} {path}");
        }
        // A model is never a markdown image.
        assert_eq!(image(glb), None);
    }

    #[test]
    fn the_other_model_formats_are_named_by_suffix_and_fbx_and_ply_by_their_headers_too() {
        let fbx = b"Kaydara FBX Binary  \0\x1a\0\xe8\x1c\0\0";
        let ply = b"ply\nformat binary_little_endian 1.0\n";
        let cases: &[(&[u8], &str, &str)] = &[
            (b"", "crate.obj", OBJ),
            (b"", "crate.MTL", MTL),
            (b"", "knight.fbx", FBX),
            (b"", "bracket.STL", STL),
            (b"", "room.ply", PLY),
            (b"", "rig.dae", DAE),
            // Text formats carry no signature: their bytes leave the suffix to name them.
            (b"# crate\nv 0 0 0\n", "crate.obj", OBJ),
            (b"newmtl wood\nKd 1 1 1\n", "crate.mtl", MTL),
            (b"solid bracket\n", "bracket.stl", STL),
            (b"<?xml version=\"1.0\"?><COLLADA>", "rig.dae", DAE),
            (b"; FBX 7.3.0 project file\n", "knight.fbx", FBX),
            // A binary FBX and a PLY say so themselves, whatever the file is called.
            (fbx, "knight.fbx", FBX),
            (fbx, "knight.bin", FBX),
            (ply, "room.ply", PLY),
            (b"ply\r\nformat ascii 1.0\r\n", "room.dat", PLY),
            // Three letters are not a header.
            (b"ply", "note.txt", OCTET_STREAM),
            (b"plywood\n", "note.txt", OCTET_STREAM),
            (b"Kaydara FBX Binary", "cut.bin", OCTET_STREAM),
            // A side file or a look-alike suffix is no model.
            (b"", "crate.objx", OCTET_STREAM),
            (b"", "crate.usdz", OCTET_STREAM),
            // Another signature wins over a model suffix, so a renamed picture or archive is never served as a model.
            (b"\x89PNG\r\n\x1a\n", "fake.obj", "image/png"),
            (b"PK\x03\x04", "fake.fbx", "application/zip"),
            (b"\xff\xd8\xff", "fake.stl", "image/jpeg"),
        ];
        for &(head, path, expected) in cases {
            assert_eq!(viewer(head, path), expected, "{head:x?} {path}");
        }
        // No model is a markdown image.
        for head in [fbx.as_slice(), ply.as_slice(), b"solid a\n"] {
            assert_eq!(image(head), None);
        }
    }

    #[test]
    fn a_zip_based_document_keeps_its_own_type_and_any_other_zip_is_an_archive() {
        let zip = b"PK\x03\x04";
        for (path, expected) in [
            ("deck.pptx", PPTX),
            ("보고서.hwpx", HWPX),
            ("notes.odt", ODT),
            ("budget.ods", ODS),
            ("talk.odp", ODP),
            ("talk.key", KEY),
            ("letter.pages", PAGES),
            ("sums.numbers", NUMBERS),
            ("bundle.jar", "application/zip"),
            ("bundle", "application/zip"),
        ] {
            assert_eq!(viewer(zip, path), expected, "{path}");
        }
        // Another signature still wins over the suffix.
        assert_eq!(viewer(b"%PDF-1.7", "fake.key"), "application/pdf");
    }

    #[test]
    fn empty_files_match_the_captured_typescript_extensions() {
        let cases = [
            ("pdf", "application/pdf"),
            ("png", "image/png"),
            ("jpg jpeg", "image/jpeg"),
            ("gif", "image/gif"),
            ("webp", "image/webp"),
            ("avif", "image/avif"),
            ("bmp", "image/bmp"),
            ("ico", "image/x-icon"),
            ("svg", "image/svg+xml"),
            ("mp4 m4v", "video/mp4"),
            ("mov", "video/quicktime"),
            ("webm", "video/webm"),
            ("mkv", "video/x-matroska"),
            ("ogv", "video/ogg"),
            ("mp3", "audio/mpeg"),
            ("m4a", "audio/mp4"),
            ("aac", "audio/aac"),
            ("wav", "audio/wav"),
            ("ogg oga opus", "audio/ogg"),
            ("weba", "audio/webm"),
            ("flac", "audio/flac"),
            (
                "docx",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            ),
            (
                "xlsx",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ),
            (
                "pptx",
                "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            ),
            ("hwpx", "application/hwp+zip"),
            ("odt", "application/vnd.oasis.opendocument.text"),
            ("ods", "application/vnd.oasis.opendocument.spreadsheet"),
            ("odp", "application/vnd.oasis.opendocument.presentation"),
            ("key", "application/vnd.apple.keynote"),
            ("pages", "application/vnd.apple.pages"),
            ("numbers NUMBERS", "application/vnd.apple.numbers"),
            ("zip", "application/zip"),
            ("gz tgz", "application/gzip"),
            ("tar", "application/x-tar"),
            ("7z", "application/x-7z-compressed"),
            ("sqlite sqlite3", "application/vnd.sqlite3"),
            ("wasm", "application/wasm"),
        ];
        for (suffixes, expected) in cases {
            for suffix in suffixes.split_whitespace() {
                assert_eq!(viewer(&[], &format!("empty.{suffix}")), expected);
            }
        }
    }
}
