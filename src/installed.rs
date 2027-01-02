//! What the Windows installer and N4TSULINK do for each other.
//!
//! The installer puts the program in the user's own folder for apps, where N4TSULINK can still
//! update itself. The rest is in `packaging/windows/setup.iss`.

#[cfg(windows)]
pub use windows::{end_users_of, is_installed, mend};

/// Only Windows has an installer that this program has to know about.
#[cfg(not(windows))]
pub fn is_installed() -> bool {
    true
}

#[cfg(not(windows))]
pub fn mend() {}

#[cfg(windows)]
mod windows {
    use std::{fs, path::PathBuf, ptr::null};

    use anyhow::{Context as _, Result};
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::{
            RestartManager::{
                CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources,
                RmStartSession,
            },
            Threading::{
                OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess,
                WaitForSingleObject,
            },
        },
    };

    use crate::{
        registry::{self, narrow, result, wide},
        update::{VERSION, executable},
    };

    /// Where the installer describes what it installed. Windows shows that in its list of apps.
    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\N4TSULINK_is1";
    /// The description in every version's own file, whatever the user calls the file.
    const NAME: &str = "N4TSULINK";

    pub fn is_installed() -> bool {
        let folder = registry::text(KEY, "InstallLocation").map(fs::canonicalize);
        let own = executable().parent().map(fs::canonicalize);
        matches!((folder, own), (Some(Ok(folder)), Some(Ok(own))) if folder == own)
    }

    /// After an update by itself, the list of apps still has the version of the installer.
    pub fn mend() {
        if is_installed() && registry::text(KEY, "DisplayVersion").as_deref() != Some(VERSION) {
            let _ = registry::set_text(KEY, "DisplayVersion", VERSION);
        }
    }

    /// Ends every other N4TSULINK that has one of these files open or runs from it.
    pub fn end_users_of(files: &[PathBuf]) -> Result<()> {
        for process in users_of(files).context("Could not find out what uses N4TSULINK")? {
            let id = process.Process.dwProcessId;
            if id == std::process::id() || narrow(&process.strAppName).as_deref() != Some(NAME) {
                continue;
            }
            // SAFETY: The handle is used only while it is open.
            unsafe {
                let handle = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, id);
                if !handle.is_null() {
                    TerminateProcess(handle, 1);
                    WaitForSingleObject(handle, 5000);
                    CloseHandle(handle);
                }
            }
        }
        Ok(())
    }

    fn users_of(files: &[PathBuf]) -> std::io::Result<Vec<RM_PROCESS_INFO>> {
        let files: Vec<_> = files
            .iter()
            .filter(|file| file.exists())
            .map(|file| wide(&file.to_string_lossy()))
            .collect();
        let names: Vec<_> = files.iter().map(|file| file.as_ptr()).collect();
        let (mut session, mut key) = (0, [0; CCH_RM_SESSION_KEY as usize + 1]);
        // SAFETY: The key has the length that Windows asks for.
        result(unsafe { RmStartSession(&mut session, 0, key.as_mut_ptr()) })?;
        let mut found = vec![RM_PROCESS_INFO::default(); 64];
        let (mut needed, mut count, mut reasons) = (0, found.len() as u32, 0);
        // SAFETY: Every name ends with a zero, and both counts are those of their lists.
        let code = unsafe {
            let files = names.len() as u32;
            match RmRegisterResources(session, files, names.as_ptr(), 0, null(), 0, null()) {
                0 => RmGetList(
                    session,
                    &mut needed,
                    &mut count,
                    found.as_mut_ptr(),
                    &mut reasons,
                ),
                code => code,
            }
        };
        // SAFETY: The session is open.
        unsafe { RmEndSession(session) };
        result(code)?;
        found.truncate(count as usize);
        Ok(found)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_file_shows_who_has_it_open() {
            let file = std::env::temp_dir().join(format!("n4tsulink-use-{}", std::process::id()));
            let uses = || {
                let found = users_of(&[file.clone(), "C:\\not\\there".into()]).unwrap();
                found
                    .iter()
                    .any(|user| user.Process.dwProcessId == std::process::id())
            };
            let open = fs::File::create(&file).unwrap();
            assert!(uses());
            drop(open);
            assert!(!uses());
            // It never ends itself.
            let open = fs::File::open(&file).unwrap();
            end_users_of(std::slice::from_ref(&file)).unwrap();
            drop(open);
            fs::remove_file(file).unwrap();
        }
    }
}
