//! Frames of a video as JPEG bytes (`AVAssetImageGenerator`, AVFoundation), for `os_thumbnail::frames`: what the system
//! plays it also draws, so a Mac without `ffmpeg` still shows a model the moments of a recording. Each frame is turned
//! as the video is shown and fits the asked box. The generator blocks its caller, a thread of its own; every object is
//! made and released inside an autorelease pool.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use objc2::encode::{Encode, Encoding, RefEncode};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{AnyThread, msg_send};
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};
use objc2_foundation::{NSDictionary, NSSize, NSString, NSURL};

use super::thumbnail::CGImage;

// The classes are looked up by name (`AnyClass::get`), so the framework must be loaded.
#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGImageRelease(image: *mut CGImage);
}

/// CoreMedia's time: `value / timescale` seconds.
#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

// SAFETY: the C struct's fields in order, `{?=qiIq}` as clang encodes the anonymous struct behind the typedef.
unsafe impl Encode for CMTime {
    const ENCODING: Encoding = Encoding::Struct(
        "?",
        &[
            Encoding::LongLong,
            Encoding::Int,
            Encoding::UInt,
            Encoding::LongLong,
        ],
    );
}

// SAFETY: a pointer to the struct above, as the actual-time out-parameter is declared.
unsafe impl RefEncode for CMTime {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}

const SCALE: i32 = 600;
/// `kCMTimeFlags_Valid`.
const VALID: u32 = 1;

/// The frames at the seconds `at`, in order, sent one by one to `drawn` until it is gone or `until` passes; a moment
/// the system cannot draw is left out.
pub fn jpegs(
    path: &str,
    at: &[f64],
    side: u32,
    until: Instant,
    drawn: &mpsc::Sender<(f64, Vec<u8>)>,
) -> Option<()> {
    autoreleasepool(|_| {
        let assets = AnyClass::get(c"AVURLAsset")?;
        let generators = AnyClass::get(c"AVAssetImageGenerator")?;
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        let options: Option<&AnyObject> = None;
        // SAFETY: the class factory takes a file URL and an optional dictionary.
        let asset: Option<Retained<AnyObject>> =
            unsafe { msg_send![assets, URLAssetWithURL: &*url, options: options] };
        let asset = asset?;
        // SAFETY: the class factory takes the asset made above and retains it.
        let generator: Option<Retained<AnyObject>> =
            unsafe { msg_send![generators, assetImageGeneratorWithAsset: &*asset] };
        let generator = generator?;
        let side = f64::from(side);
        // SAFETY: two properties of the generator, a BOOL and a CGSize.
        unsafe {
            let _: () = msg_send![&*generator, setAppliesPreferredTrackTransform: Bool::YES];
            let _: () = msg_send![&*generator, setMaximumSize: NSSize::new(side, side)];
        }
        for second in at {
            if Instant::now() >= until {
                break;
            }
            let time = CMTime {
                value: (second * f64::from(SCALE)) as i64,
                timescale: SCALE,
                flags: VALID,
                epoch: 0,
            };
            let actual: *mut CMTime = std::ptr::null_mut();
            let error: *mut *mut AnyObject = std::ptr::null_mut();
            let jpeg = autoreleasepool(|_| {
                // SAFETY: the generator's blocking copy. Both out-parameters may be null; the image is ours to release.
                let image: *mut CGImage = unsafe {
                    msg_send![
                        &*generator,
                        copyCGImageAtTime: time,
                        actualTime: actual,
                        error: error
                    ]
                };
                let jpeg = encoded(image);
                if !image.is_null() {
                    // SAFETY: the copy made above, released once; the bitmap kept its own reference.
                    unsafe { CGImageRelease(image) };
                }
                jpeg
            });
            if let Some(jpeg) = jpeg
                && drawn.send((*second, jpeg)).is_err()
            {
                break;
            }
        }
        Some(())
    })
}

fn encoded(image: *mut CGImage) -> Option<Vec<u8>> {
    if image.is_null() {
        return None;
    }
    // SAFETY: NSBitmapImageRep's initializer takes a CGImage and retains it.
    let bitmap: Option<Retained<NSBitmapImageRep>> =
        unsafe { msg_send![NSBitmapImageRep::alloc(), initWithCGImage: image] };
    // SAFETY: no properties, which every file type accepts.
    let data = unsafe {
        bitmap?
            .representationUsingType_properties(NSBitmapImageFileType::JPEG, &NSDictionary::new())
    }?;
    Some(data.to_vec())
}

/// [`jpegs`] on a thread of its own, waited for at most `timeout`; what was drawn until then counts. `held` is dropped
/// when the thread ends, also after a late one.
pub fn within(
    path: &str,
    at: Vec<f64>,
    side: u32,
    timeout: Duration,
    held: impl Send + 'static,
) -> Vec<(f64, Vec<u8>)> {
    let (sent, answer) = mpsc::channel();
    let until = Instant::now() + timeout;
    let path = path.to_owned();
    let started = std::thread::Builder::new()
        .name("video-frames".into())
        .spawn(move || {
            let _held = held;
            jpegs(&path, &at, side, until, &sent);
        });
    let mut frames = Vec::new();
    if started.is_ok() {
        while let Some(left) = until.checked_duration_since(Instant::now())
            && let Ok(frame) = answer.recv_timeout(left)
        {
            frames.push(frame);
        }
    }
    frames
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real AVFoundation on this Mac draws the moments asked for, inside the box.
    #[test]
    fn the_system_draws_a_recordings_moments() {
        let clip = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../../e2e/media/clip.mp4"
        );
        let frames = within(clip, vec![0.0, 0.5], 64, Duration::from_secs(20), ());
        assert_eq!(
            frames.iter().map(|frame| frame.0).collect::<Vec<_>>(),
            [0.0, 0.5]
        );
        assert!(
            frames
                .iter()
                .all(|(_, jpeg)| jpeg.starts_with(b"\xff\xd8\xff"))
        );
    }

    #[test]
    fn a_file_that_is_no_video_gives_no_frames() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("clip.mp4");
        std::fs::write(&file, b"not a video").unwrap();
        let frames = within(
            file.to_str().unwrap(),
            vec![0.0, 1.0],
            320,
            Duration::from_secs(10),
            (),
        );
        assert!(frames.is_empty());
    }
}
