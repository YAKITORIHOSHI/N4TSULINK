//! Starts N4TSULINK when the user signs in, through the system's own list of such programs.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

use crate::update::executable;
use system::Place;

/// The argument that tells N4TSULINK to stay without a window.
pub const WORD: &str = "start";

/// What the system has in its list.
#[derive(Debug, PartialEq)]
struct Entry {
    /// The user can also turn it off in the settings of the system.
    on: bool,
    program: PathBuf,
}

pub fn is_on() -> bool {
    let entry = system::place().ok().and_then(|place| system::read(&place));
    entry.is_some_and(|entry| entry.on)
}

pub fn switch(on: bool) -> Result<()> {
    let place = system::place()?;
    if on {
        write(&place, executable()).context("Could not add N4TSULINK to the startup programs")
    } else {
        system::remove(&place).context("Could not take N4TSULINK out of the startup programs")
    }
}

/// Once the file has been moved, the system does not find it any more.
pub fn mend() {
    if let Ok(place) = system::place() {
        let _ = mend_at(&place, executable());
    }
}

fn mend_at(place: &Place, program: &Path) -> Result<()> {
    match system::read(place) {
        Some(entry) if entry.on && !entry.program.exists() => write(place, program),
        _ => Ok(()),
    }
}

fn write(place: &Place, program: &Path) -> Result<()> {
    let program = program
        .to_str()
        .filter(|program| !program.is_empty() && !program.contains(['\n', '\r']))
        .context("The path of N4TSULINK has letters that cannot be used there")?;
    system::write(place, program)
}

#[cfg(target_os = "linux")]
mod system {
    use std::{fs, io};

    use super::*;
    use crate::link::save_private;

    /// The file that desktops read at sign-in.
    pub type Place = PathBuf;

    pub fn place() -> Result<Place> {
        let folders =
            directories::BaseDirs::new().context("Could not find your settings folder")?;
        Ok(folders.config_dir().join("autostart/n4tsulink.desktop"))
    }

    pub fn read(place: &Place) -> Option<Entry> {
        let text = fs::read_to_string(place).ok()?;
        let value = |wanted| {
            let mut lines = text.lines().filter_map(|line| line.split_once('='));
            lines.find_map(|(key, value)| (key.trim() == wanted).then_some(value.trim()))
        };
        Some(Entry {
            on: value("Hidden") != Some("true")
                && value("X-GNOME-Autostart-enabled") != Some("false"),
            program: value("TryExec")?.replace(r"\\", r"\").into(),
        })
    }

    pub fn write(place: &Place, program: &str) -> Result<()> {
        let mut quoted = String::new();
        for letter in program.chars() {
            match letter {
                '"' | '`' | '$' | '\\' => quoted.extend(['\\', letter]),
                '%' => quoted.push_str("%%"),
                letter => quoted.push(letter),
            }
        }
        // Every value of such a file doubles its backslashes, also those that quote a letter.
        let (quoted, program) = (quoted.replace('\\', r"\\"), program.replace('\\', r"\\"));
        let entry = format!(
            "[Desktop Entry]
Type=Application
Name=N4TSULINK
Comment=Open N4TSULINK in the system tray
Exec=\"{quoted}\" {WORD}
TryExec={program}
Icon=n4tsulink
Terminal=false
"
        );
        Ok(save_private(place, &entry)?)
    }

    pub fn remove(place: &Place) -> Result<()> {
        match fs::remove_file(place) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }
}

#[cfg(windows)]
mod system {
    use std::{ffi::c_void, io, ptr::null_mut};

    use anyhow::ensure;
    use windows_sys::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{
            HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW,
            RegGetValueW, RegSetKeyValueW,
        },
    };

    use super::*;

    const NAME: &str = "N4TSULINK";

    /// The key of the user's own Windows settings in the registry.
    pub type Place = String;

    pub fn place() -> Result<Place> {
        Ok(r"Software\Microsoft\Windows\CurrentVersion".into())
    }

    /// What Windows starts.
    fn run(place: &Place) -> Vec<u16> {
        wide(&format!(r"{place}\Run"))
    }

    /// What the user has turned on or off in Task Manager or in the settings of Windows.
    fn choices(place: &Place) -> Vec<u16> {
        wide(&format!(r"{place}\Explorer\StartupApproved\Run"))
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn get(key: &[u16], kind: u32) -> Option<Vec<u8>> {
        let mut data = vec![0_u8; 2048];
        let mut size = data.len() as u32;
        // SAFETY: Both names end with a zero, and `size` is the length of `data`.
        let result = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                wide(NAME).as_ptr(),
                kind,
                null_mut(),
                data.as_mut_ptr().cast::<c_void>(),
                &mut size,
            )
        };
        data.truncate(size as usize);
        (result == ERROR_SUCCESS).then_some(data)
    }

    fn delete(key: &[u16]) -> Result<()> {
        // SAFETY: Both names end with a zero.
        let result =
            unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), wide(NAME).as_ptr()) };
        match result {
            ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
            error => Err(io::Error::from_raw_os_error(error as i32).into()),
        }
    }

    pub fn read(place: &Place) -> Option<Entry> {
        let command: Vec<u16> = get(&run(place), RRF_RT_REG_SZ)?
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .take_while(|letter| *letter != 0)
            .collect();
        let command = String::from_utf16(&command).ok()?;
        let program = command.strip_prefix('"')?.split_once('"')?.0;
        // Windows sets the lowest bit when the user turns a program off.
        let choice = get(&choices(place), RRF_RT_REG_BINARY);
        let off = choice.is_some_and(|choice| choice.first().is_some_and(|first| first & 1 == 1));
        Some(Entry {
            on: !off,
            program: program.into(),
        })
    }

    pub fn write(place: &Place, program: &str) -> Result<()> {
        let command = wide(&format!("\"{program}\" {WORD}"));
        ensure!(
            command.len() <= 260,
            "Windows allows only shorter paths there. Move N4TSULINK to another folder"
        );
        // SAFETY: Both names end with a zero, and the size is that of the command.
        let result = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                run(place).as_ptr(),
                wide(NAME).as_ptr(),
                REG_SZ,
                command.as_ptr().cast::<c_void>(),
                size_of_val(command.as_slice()) as u32,
            )
        };
        if result != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(result as i32).into());
        }
        delete(&choices(place))
    }

    pub fn remove(place: &Place) -> Result<()> {
        delete(&run(place))?;
        delete(&choices(place))
    }

    #[cfg(test)]
    pub fn turn_off_elsewhere(place: &Place) {
        use windows_sys::Win32::System::Registry::REG_BINARY;

        let choice = [3_u8, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8];
        // SAFETY: Both names end with a zero, and the size is that of the choice.
        let result = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                choices(place).as_ptr(),
                wide(NAME).as_ptr(),
                REG_BINARY,
                choice.as_ptr().cast::<c_void>(),
                choice.len() as u32,
            )
        };
        assert_eq!(result, ERROR_SUCCESS);
    }

    #[cfg(test)]
    pub fn forget(place: &Place) {
        // SAFETY: The name ends with a zero.
        unsafe {
            windows_sys::Win32::System::Registry::RegDeleteTreeW(
                HKEY_CURRENT_USER,
                wide(place).as_ptr(),
            );
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod system {
    use super::*;

    pub type Place = ();

    pub fn place() -> Result<Place> {
        anyhow::bail!("N4TSULINK cannot do this on this system")
    }

    pub fn read(_place: &Place) -> Option<Entry> {
        None
    }

    pub fn write(_place: &Place, _program: &str) -> Result<()> {
        place()
    }

    pub fn remove(_place: &Place) -> Result<()> {
        place()
    }
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    fn place(root: &Path) -> Place {
        root.join("autostart/n4tsulink.desktop")
    }

    #[cfg(windows)]
    fn place(root: &Path) -> Place {
        let name = root.file_name().unwrap().to_str().unwrap();
        format!(r"Software\{name}")
    }

    #[test]
    fn the_switch_is_what_the_system_has() {
        let root = std::env::temp_dir().join(format!("n4tsulink-startup-{}", std::process::id()));
        let place = place(&root);
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(system::read(&place), None);
        system::remove(&place).unwrap();

        let name = if cfg!(windows) {
            "a $b %c `d.exe"
        } else {
            "a \"$b\" %c `d\\e"
        };
        let program = root.join(name);
        std::fs::write(&program, "").unwrap();
        let entry = |on, program: &Path| {
            let program = program.into();
            Some(Entry { on, program })
        };
        write(&place, &program).unwrap();
        assert_eq!(system::read(&place), entry(true, &program));

        // Another copy leaves the entry alone while its program is there.
        let moved = root.join("moved");
        mend_at(&place, &moved).unwrap();
        assert_eq!(system::read(&place), entry(true, &program));
        std::fs::rename(&program, &moved).unwrap();
        mend_at(&place, &moved).unwrap();
        assert_eq!(system::read(&place), entry(true, &moved));

        // Turned off in the settings of the system, it stays off until the user turns it on.
        #[cfg(windows)]
        system::turn_off_elsewhere(&place);
        #[cfg(target_os = "linux")]
        {
            let text = std::fs::read_to_string(&place).unwrap();
            for off in ["Hidden=true", "X-GNOME-Autostart-enabled=false"] {
                std::fs::write(&place, format!("{text}{off}\n")).unwrap();
                assert_eq!(system::read(&place), entry(false, &moved), "{off}");
            }
        }
        assert_eq!(system::read(&place), entry(false, &moved));
        std::fs::remove_file(&moved).unwrap();
        mend_at(&place, &program).unwrap();
        assert_eq!(system::read(&place), entry(false, &moved));
        write(&place, &program).unwrap();
        assert_eq!(system::read(&place), entry(true, &program));

        system::remove(&place).unwrap();
        assert_eq!(system::read(&place), None);
        assert!(write(&place, Path::new("a\nb")).is_err());
        #[cfg(windows)]
        {
            assert!(write(&place, Path::new(&"a".repeat(300))).is_err());
            system::forget(&place);
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
