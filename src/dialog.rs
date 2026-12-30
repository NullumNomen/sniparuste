//! The "save as" file picker.

use crate::export;
use crate::gdi::wide;
use crate::lang::tr;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Controls::Dialogs::*;

pub fn save_png(owner: HWND) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    for (d, c) in buf.iter_mut().zip(format!("{}.png", export::stamp()).encode_utf16()) {
        *d = c;
    }
    let (filter, ext) = (wide(tr("PNG 图片\0*.png\0", "PNG image\0*.png\0")), wide("png"));
    unsafe {
        let mut o: OPENFILENAMEW = std::mem::zeroed();
        o.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        o.hwndOwner = owner;
        o.lpstrFilter = filter.as_ptr();
        o.lpstrFile = buf.as_mut_ptr();
        o.nMaxFile = buf.len() as u32;
        o.lpstrDefExt = ext.as_ptr();
        o.Flags = OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_HIDEREADONLY | OFN_PATHMUSTEXIST | OFN_OVERWRITEPROMPT;
        if GetSaveFileNameW(&mut o) == 0 {
            return None;
        }
    }
    let n = buf.iter().position(|c| *c == 0)?;
    Some(std::ffi::OsString::from_wide(&buf[..n]).into())
}
