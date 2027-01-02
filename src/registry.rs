//! The user's own part of the Windows registry.

use std::{ffi::c_void, io, ptr::null_mut};

use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR},
    System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW,
        RegGetValueW, RegSetKeyValueW,
    },
};

/// How Windows takes text.
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Reads text up to the zero that ends it.
pub fn narrow(text: &[u16]) -> Option<String> {
    String::from_utf16(text.split(|letter| *letter == 0).next()?).ok()
}

pub fn result(code: WIN32_ERROR) -> io::Result<()> {
    match code {
        ERROR_SUCCESS => Ok(()),
        code => Err(io::Error::from_raw_os_error(code as i32)),
    }
}

fn get(key: &str, name: &str, kind: u32) -> Option<Vec<u8>> {
    let mut data = vec![0_u8; 2048];
    let mut size = data.len() as u32;
    // SAFETY: Both names end with a zero, and `size` is the length of `data`.
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            kind,
            null_mut(),
            data.as_mut_ptr().cast::<c_void>(),
            &mut size,
        )
    };
    data.truncate(size as usize);
    (code == ERROR_SUCCESS).then_some(data)
}

pub fn binary(key: &str, name: &str) -> Option<Vec<u8>> {
    get(key, name, RRF_RT_REG_BINARY)
}

pub fn text(key: &str, name: &str) -> Option<String> {
    let data = get(key, name, RRF_RT_REG_SZ)?;
    let letters = data.as_chunks::<2>().0.iter();
    narrow(
        &letters
            .map(|pair| u16::from_le_bytes(*pair))
            .collect::<Vec<_>>(),
    )
}

pub fn set(key: &str, name: &str, kind: u32, data: &[u8]) -> io::Result<()> {
    // SAFETY: Both names end with a zero, and the size is that of the data.
    result(unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            kind,
            data.as_ptr().cast::<c_void>(),
            data.len() as u32,
        )
    })
}

pub fn set_text(key: &str, name: &str, text: &str) -> io::Result<()> {
    let data: Vec<u8> = wide(text).into_iter().flat_map(u16::to_le_bytes).collect();
    set(key, name, REG_SZ, &data)
}

/// Also fine if it is not there.
pub fn delete(key: &str, name: &str) -> io::Result<()> {
    // SAFETY: Both names end with a zero.
    let code =
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(name).as_ptr()) };
    match code {
        ERROR_FILE_NOT_FOUND => Ok(()),
        code => result(code),
    }
}
