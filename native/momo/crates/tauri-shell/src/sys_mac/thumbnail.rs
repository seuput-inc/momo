//! Quick Look's thumbnail of a file (`QLThumbnailGenerator`, QuickLookThumbnailing, macOS 10.15+) as PNG bytes, for
//! `os_thumbnail`. Only the `.thumbnail` representation is asked for, never the file type's icon or the icon-like
//! low-quality stand-in, and an answer of any other kind is dropped: a file Quick Look cannot draw gives nothing. The
//! generator answers on a queue of its own; the asking thread (a blocking worker, never the UI thread) waits at most
//! `timeout`, then cancels the request. Every object is made and released inside an autorelease pool, on both threads.

use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use objc2::encode::{Encoding, RefEncode};
use objc2::rc::{Allocated, Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{AnyThread, msg_send};
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};
use objc2_foundation::{NSDictionary, NSSize, NSString, NSURL};

// The classes are looked up by name (`AnyClass::get`), so the framework must be loaded.
#[link(name = "QuickLookThumbnailing", kind = "framework")]
unsafe extern "C" {}

/// `QLThumbnailGenerationRequestRepresentationTypeThumbnail`: the file's own picture, never its icon.
const ASK_THUMBNAIL: usize = 1 << 2;
/// `QLThumbnailRepresentationTypeThumbnail`, the kind of representation kept.
const THUMBNAIL: isize = 2;

/// CoreGraphics' opaque image, only ever behind a pointer.
#[repr(C)]
pub(super) struct CGImage {
    _opaque: [u8; 0],
}

// SAFETY: `CGImageRef` is `struct CGImage *`, encoded `^{CGImage=}` as in the headers.
unsafe impl RefEncode for CGImage {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("CGImage", &[]));
}

/// The thumbnail of the file at `path`, at most `width`×`height` pixels, as a PNG with its alpha; None when Quick Look
/// has none for it, failed, or did not answer within `timeout`.
pub fn png(path: &str, width: u32, height: u32, timeout: Duration) -> Option<Vec<u8>> {
    autoreleasepool(|_| {
        let generators = AnyClass::get(c"QLThumbnailGenerator")?;
        let requests = AnyClass::get(c"QLThumbnailGenerationRequest")?;
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        let size = NSSize::new(f64::from(width), f64::from(height));
        // SAFETY: allocating an instance of the class just looked up.
        let request: Allocated<AnyObject> = unsafe { msg_send![requests, alloc] };
        // SAFETY: QLThumbnailGenerationRequest's designated initializer: a file URL, a size in points, the scale and
        // the representation types, as its header declares them.
        let request: Option<Retained<AnyObject>> = unsafe {
            msg_send![
                request,
                initWithFileAtURL: &*url,
                size: size,
                scale: 1.0f64,
                representationTypes: ASK_THUMBNAIL
            ]
        };
        let request = request?;
        // SAFETY: the shared generator, a class property.
        let generator: Option<Retained<AnyObject>> =
            unsafe { msg_send![generators, sharedGenerator] };
        let generator = generator?;
        let (sent, answer) = mpsc::sync_channel::<Option<Vec<u8>>>(1);
        let done = RcBlock::new(move |thumbnail: *mut AnyObject, _error: *mut AnyObject| {
            // SAFETY: Quick Look hands a representation (or nil) that lives for the handler's run.
            let thumbnail = unsafe { thumbnail.as_ref() };
            let png = thumbnail.and_then(|thumbnail| autoreleasepool(|_| encoded(thumbnail)));
            let _ = sent.try_send(png);
        });
        // SAFETY: the request made above and a handler of `(QLThumbnailRepresentation *, NSError *)`, as declared;
        // the generator copies the block and calls it once, on a queue of its own.
        let _: () = unsafe {
            msg_send![
                &*generator,
                generateBestRepresentationForRequest: &*request,
                completionHandler: &*done
            ]
        };
        match answer.recv_timeout(timeout) {
            Ok(png) => png,
            Err(_) => {
                // SAFETY: cancels the request made above; one already answered is ignored.
                let _: () = unsafe { msg_send![&*generator, cancelRequest: &*request] };
                None
            }
        }
    })
}

/// A representation's picture as PNG bytes, alpha kept (the core lays it on white); nothing for any other kind.
fn encoded(thumbnail: &AnyObject) -> Option<Vec<u8>> {
    // SAFETY: QLThumbnailRepresentation's `type`, an NSInteger.
    let kind: isize = unsafe { msg_send![thumbnail, type] };
    if kind != THUMBNAIL {
        return None;
    }
    // SAFETY: its `CGImage`, owned by the representation, which outlives this call.
    let image: *mut CGImage = unsafe { msg_send![thumbnail, CGImage] };
    if image.is_null() {
        return None;
    }
    // SAFETY: NSBitmapImageRep's initializer takes a CGImage and retains it.
    let bitmap: Option<Retained<NSBitmapImageRep>> =
        unsafe { msg_send![NSBitmapImageRep::alloc(), initWithCGImage: image] };
    // SAFETY: no properties, which every file type accepts.
    let data = unsafe {
        bitmap?.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }?;
    Some(data.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real Quick Look on this Mac: a PDF has a thumbnail, bytes of no known kind have none (no icon stands in),
    /// and a missing file has none.
    #[test]
    fn quick_look_draws_a_document_and_not_an_unknown_file() {
        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("page.pdf");
        std::fs::write(&pdf, one_page_pdf()).unwrap();
        let drawn = png(pdf.to_str().unwrap(), 480, 300, Duration::from_secs(20))
            .expect("Quick Look draws a PDF");
        assert_eq!(&drawn[..8], b"\x89PNG\r\n\x1a\n");
        let mut reader = png::Decoder::new(std::io::Cursor::new(&drawn))
            .read_info()
            .unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let frame = reader.next_frame(&mut pixels).unwrap();
        assert!(
            frame.width <= 480 && frame.height <= 300,
            "{}x{}",
            frame.width,
            frame.height
        );
        assert!(frame.width > 0 && frame.height > 0);

        let unknown = dir.path().join("blob.unknownbin");
        std::fs::write(
            &unknown,
            (0..4096u32)
                .map(|n| (n * 7919 % 251) as u8)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert!(png(unknown.to_str().unwrap(), 480, 300, Duration::from_secs(20)).is_none());
        let gone = dir.path().join("gone.pdf");
        assert!(png(gone.to_str().unwrap(), 480, 300, Duration::from_secs(20)).is_none());
    }

    /// A one-page PDF with a filled rectangle and a line of text, offsets computed.
    fn one_page_pdf() -> Vec<u8> {
        let content = b"0.2 0.4 0.8 rg 40 40 300 200 re f BT /F1 36 Tf 60 300 Td (Momo) Tj ET";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 396] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> >> >>"
                .to_owned(),
            format!(
                "<< /Length {} >>\nstream\n{}\nendstream",
                content.len(),
                String::from_utf8_lossy(content)
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (n, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", n + 1).as_bytes());
        }
        let xref = pdf.len();
        pdf.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
        );
        for offset in offsets {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        pdf
    }
}
