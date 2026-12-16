//! The shell's thumbnail of a file (`IShellItemImageFactory::GetImage` with `SIIGBF_THUMBNAILONLY`: the thumbnail
//! cache and the file type's thumbnail handler, never the type's icon) as packed top-down BGRA, for `os_thumbnail`.
//! Runs on a thread of the caller's own (`os_thumbnail::native`), which it enters into a single-threaded COM apartment
//! for the call and leaves after it; the bitmap and the memory DC are deleted however the call ends.

use std::ffi::c_void;

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, GetObjectW, HBITMAP, HDC,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize, IBindCtx,
};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_RESIZETOFIT, SIIGBF_THUMBNAILONLY,
};
use windows::core::PCWSTR;

use crate::shell_args::windows_path;

use super::wide;

/// A side past which a returned bitmap is not read (the shell was asked for at most 1024).
const MAX_SIDE: u32 = 4096;

/// COM on this thread, as an apartment, until dropped.
struct Apartment;

impl Apartment {
    fn enter() -> Option<Apartment> {
        // SAFETY: no reserved pointer; a success (S_OK, or S_FALSE when already initialized so) is paired with the
        // CoUninitialize of `drop`, and a failure (another model on this thread) leaves nothing to undo.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
            .is_ok()
            .then_some(Apartment)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: pairs the successful CoInitializeEx of `enter` on this same thread; every COM object of the call was
        // released before (declared after the apartment, so dropped first).
        unsafe { CoUninitialize() };
    }
}

/// A bitmap the caller owns, deleted when dropped.
struct Bitmap(HBITMAP);

impl Drop for Bitmap {
    fn drop(&mut self) {
        // SAFETY: the bitmap GetImage handed over, selected into no DC, deleted once.
        let _ = unsafe { DeleteObject(self.0.into()) };
    }
}

/// A memory DC, deleted when dropped.
struct MemoryDc(HDC);

impl Drop for MemoryDc {
    fn drop(&mut self) {
        // SAFETY: the DC CreateCompatibleDC made, deleted once.
        let _ = unsafe { DeleteDC(self.0) };
    }
}

/// The file's thumbnail fitted to `width`×`height` (its aspect kept): its pixels as packed top-down BGRA with
/// straight alpha, and its size. None when the file has no thumbnail (the shell gives no icon in its place) or any
/// step fails.
pub fn bgra(path: &str, width: u32, height: u32) -> Option<(Vec<u8>, u32, u32)> {
    let _apartment = Apartment::enter()?;
    let name = wide(&windows_path(path));
    // SAFETY: a NUL-terminated path that outlives the call; no bind context.
    let factory: IShellItemImageFactory =
        unsafe { SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None::<&IBindCtx>) }.ok()?;
    let size = SIZE {
        cx: i32::try_from(width).ok()?,
        cy: i32::try_from(height).ok()?,
    };
    // SAFETY: a COM call on the live factory; the bitmap it returns is ours to delete.
    let bitmap =
        Bitmap(unsafe { factory.GetImage(size, SIIGBF_THUMBNAILONLY | SIIGBF_RESIZETOFIT) }.ok()?);
    pixels(&bitmap)
}

/// The bitmap's pixels read back through `GetDIBits` as 32 bits a pixel (24 for a 24-bit bitmap), bottom-up as GDI
/// writes them by default, then made packed top-down BGRA (`dib::bgra`).
fn pixels(bitmap: &Bitmap) -> Option<(Vec<u8>, u32, u32)> {
    let mut facts = BITMAP::default();
    // SAFETY: a live bitmap handle and a BITMAP-sized buffer for its description.
    let written = unsafe {
        GetObjectW(
            bitmap.0.into(),
            size_of::<BITMAP>() as i32,
            Some((&raw mut facts).cast::<c_void>()),
        )
    };
    if written == 0 {
        return None;
    }
    let width = u32::try_from(facts.bmWidth).ok()?;
    let height = facts.bmHeight.unsigned_abs();
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return None;
    }
    let bit_count: u16 = if facts.bmBitsPixel == 24 { 24 } else { 32 };
    let stride = crate::dib::stride(width, bit_count);
    let mut bits = vec![0u8; stride * height as usize];
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: height as i32,
            biPlanes: 1,
            biBitCount: bit_count,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: a memory DC compatible with the screen, deleted by `MemoryDc`.
    let dc = MemoryDc(unsafe { CreateCompatibleDC(None) });
    if dc.0.is_invalid() {
        return None;
    }
    // SAFETY: the bitmap is selected into no DC; `bits` holds `height` rows of `stride` bytes in the format `info`
    // asks for, and both outlive the call.
    let rows = unsafe {
        GetDIBits(
            dc.0,
            bitmap.0,
            0,
            height,
            Some(bits.as_mut_ptr().cast::<c_void>()),
            &mut info,
            DIB_RGB_COLORS,
        )
    };
    if u32::try_from(rows).ok()? != height {
        return None;
    }
    let packed = crate::dib::bgra(&bits, width, info.bmiHeader.biHeight, bit_count)?;
    Some((packed, width, height))
}
