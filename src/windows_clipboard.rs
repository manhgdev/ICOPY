use anyhow::{ensure, Result};
use icopy::protocol::{self, Kind, Offer};
use std::{
    mem::{size_of, zeroed},
    ptr, slice,
};
use windows_sys::Win32::{
    Foundation::{GlobalFree, HGLOBAL, HWND},
    Graphics::Gdi::{BITMAPV5HEADER, BI_BITFIELDS, LCS_GM_IMAGES},
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard,
            SetClipboardData,
        },
        Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
        Ole::{CF_DIBV5, CF_UNICODETEXT},
    },
};

struct Allocation(HGLOBAL);

impl Drop for Allocation {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                GlobalFree(self.0);
            }
        }
    }
}

struct ClipboardLock;

impl Drop for ClipboardLock {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

pub fn apply(window: HWND, version: u64, offer: &Offer) -> Result<u64> {
    let (format, bytes) = match offer.metadata().kind {
        Kind::Text | Kind::Url | Kind::Handoff => {
            let bytes = std::str::from_utf8(offer.payload())?
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect();
            (CF_UNICODETEXT, bytes)
        }
        Kind::Image => (CF_DIBV5, bitmap(offer.payload())?),
        Kind::Video | Kind::File => return Ok(version),
    };

    unsafe {
        let mut memory = Allocation(GlobalAlloc(GMEM_MOVEABLE, bytes.len()));
        ensure!(!memory.0.is_null(), "clipboard allocation failed");
        let destination = GlobalLock(memory.0);
        ensure!(
            !destination.is_null(),
            "clipboard allocation could not be locked"
        );
        ptr::copy_nonoverlapping(bytes.as_ptr(), destination.cast(), bytes.len());
        GlobalUnlock(memory.0);

        ensure!(OpenClipboard(window) != 0, "clipboard is busy");
        let _lock = ClipboardLock;
        ensure!(
            u64::from(GetClipboardSequenceNumber()) == version,
            "clipboard changed before write"
        );
        ensure!(EmptyClipboard() != 0, "could not empty clipboard");
        ensure!(
            !SetClipboardData(format.into(), memory.0).is_null(),
            "could not write clipboard"
        );
        memory.0 = ptr::null_mut();
        Ok(GetClipboardSequenceNumber().into())
    }
}

fn bitmap(bytes: &[u8]) -> Result<Vec<u8>> {
    let rgba = protocol::decode_image(bytes)?.into_rgba8();
    let (width, height) = rgba.dimensions();
    let mut pixels = rgba.into_raw();
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }

    // A top-down DIBV5 stores pixels as BGRA with explicit channel masks.
    let mut header: BITMAPV5HEADER = unsafe { zeroed() };
    header.bV5Size = size_of::<BITMAPV5HEADER>() as u32;
    header.bV5Width = width as i32;
    header.bV5Height = -(height as i32);
    header.bV5Planes = 1;
    header.bV5BitCount = 32;
    header.bV5Compression = BI_BITFIELDS;
    header.bV5SizeImage = pixels.len() as u32;
    header.bV5RedMask = 0x00ff0000;
    header.bV5GreenMask = 0x0000ff00;
    header.bV5BlueMask = 0x000000ff;
    header.bV5AlphaMask = 0xff000000;
    header.bV5CSType = 0x73524742;
    header.bV5Intent = LCS_GM_IMAGES as u32;
    let header_bytes = unsafe {
        slice::from_raw_parts(
            ptr::from_ref(&header).cast::<u8>(),
            size_of::<BITMAPV5HEADER>(),
        )
    };
    let mut dib = Vec::with_capacity(header_bytes.len() + pixels.len());
    dib.extend_from_slice(header_bytes);
    dib.extend_from_slice(&pixels);
    Ok(dib)
}
