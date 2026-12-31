//! The folders that the user wants apps to work in. They guide an app and lock nothing.

use std::{
    path::{Component, Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use tokio::time::timeout;

use crate::link::{save_private, settings_file};

pub const MOST: usize = 10;
const FILE: &str = "folders.json";

pub fn home() -> PathBuf {
    directories::BaseDirs::new().map_or_else(|| PathBuf::from("."), |dirs| dirs.home_dir().into())
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Folder {
    pub path: PathBuf,
    /// Whether apps should work in it now.
    pub on: bool,
}

/// Version 0.2.0 saved only the paths.
#[derive(Deserialize)]
#[serde(untagged)]
enum Saved {
    Folder(Folder),
    Path(PathBuf),
}

/// A folder, and whether it is there now. It can be on a drive that is not connected.
pub type Found = (String, bool);

#[derive(Default)]
pub struct Folders {
    list: Mutex<Vec<Folder>>,
}

impl Folders {
    pub fn load() -> Self {
        let saved = settings_file(FILE)
            .ok()
            .and_then(|file| std::fs::read(file).ok());
        Self::read(&saved.unwrap_or_default())
    }

    fn read(saved: &[u8]) -> Self {
        let saved: Vec<Saved> = serde_json::from_slice(saved).unwrap_or_default();
        let folder = |saved| match saved {
            Saved::Folder(folder) => folder,
            Saved::Path(path) => Folder { path, on: true },
        };
        let mut list: Vec<Folder> = saved.into_iter().map(folder).collect();
        list.retain(|folder| folder.path.is_absolute());
        list.truncate(MOST);
        Self {
            list: Mutex::new(list),
        }
    }

    pub fn list(&self) -> Vec<Folder> {
        self.list.lock().unwrap().clone()
    }

    /// The folders that apps should work in now. None of them comes first.
    fn in_use(&self) -> Vec<PathBuf> {
        let list = self.list().into_iter();
        list.filter(|folder| folder.on)
            .map(|folder| folder.path)
            .collect()
    }

    /// Without saving it, because tests must not touch the user's own list.
    #[cfg(test)]
    pub fn set(&self, list: &[(&Path, bool)]) {
        let folder = |(path, on): &(&Path, bool)| Folder {
            path: path.into(),
            on: *on,
        };
        *self.list.lock().unwrap() = list.iter().map(folder).collect();
    }

    fn change(&self, change: impl FnOnce(&mut Vec<Folder>)) -> Result<()> {
        let list = {
            let mut list = self.list.lock().unwrap();
            change(&mut list);
            serde_json::to_string_pretty(&*list)?
        };
        let file = settings_file(FILE)?;
        save_private(&file, &list).with_context(|| format!("Could not save {}", file.display()))
    }

    pub fn add(&self, path: PathBuf) -> Result<()> {
        ensure!(
            path.is_absolute() && path.to_str().is_some(),
            "{} cannot be used as a project folder",
            path.display()
        );
        let list = self.list();
        if list.iter().any(|known| known.path == path) {
            return Ok(());
        }
        ensure!(list.len() < MOST, "The list holds {MOST} folders at most");
        self.change(|list| list.push(Folder { path, on: true }))
    }

    pub fn remove(&self, path: &Path) -> Result<()> {
        self.change(|list| list.retain(|known| known.path != path))
    }

    pub fn switch(&self, path: &Path, on: bool) -> Result<()> {
        ensure!(
            self.list().iter().any(|known| known.path == path),
            "{} is not in the list",
            path.display()
        );
        self.change(|list| {
            for folder in list.iter_mut().filter(|known| known.path == path) {
                folder.on = on;
            }
        })
    }

    /// Looks for the folders in use.
    pub async fn found(&self) -> Vec<Found> {
        look_for(self.in_use()).await
    }

    /// Looks for every folder in the list.
    pub async fn found_all(&self) -> Vec<Found> {
        look_for(self.list().into_iter().map(|folder| folder.path)).await
    }

    /// What an app hears before its first call.
    pub fn guidance(&self) -> String {
        let folders = self.in_use();
        let use_these = match folders.as_slice() {
            [] => return self.advice(),
            [only] => format!("The user wants you to work in {}.", only.display()),
            _ => format!(
                "The user wants you to work in these project folders: {}. None of them comes first, so pick by the request, and ask if it is not clear.",
                names(&folders)
            ),
        };
        format!(
            "{use_these} {} The user can switch folders on and off at any time, and computer_info shows the ones in use.",
            self.advice()
        )
    }

    /// The same without the names.
    pub fn advice(&self) -> String {
        let home = home();
        let home = home.display();
        if self.in_use().is_empty() {
            format!("Work in the home folder, {home}, unless the user names another one.")
        } else {
            format!(
                "Commands and relative paths start in the home folder, {home}, so name the folder that you work in. If you need something outside the project folders, ask the user in your chat first, and go there if they agree."
            )
        }
    }

    /// What to add to the answer when an app worked outside the folders in use. An app that is
    /// already connected hears this way that the user has switched one on or off.
    pub fn reminder(&self, place: Option<&str>) -> Option<String> {
        let folders = self.in_use();
        if folders.is_empty() {
            return None;
        }
        let names = names(&folders);
        let Some(place) = place.filter(|place| !place.is_empty()) else {
            return Some(format!(
                "Note: this started in the home folder. The user now wants you to work in: {names}. Name the folder that you work in."
            ));
        };
        let place = resolve(place);
        if folders.iter().any(|folder| is_in(&place, folder)) {
            return None;
        }
        Some(format!(
            "Note: this is outside the folders that the user now wants you to work in: {names}. Ask the user before you go on outside them, unless they have agreed to it."
        ))
    }
}

fn names(folders: &[PathBuf]) -> String {
    let names: Vec<_> = folders
        .iter()
        .map(|folder| folder.display().to_string())
        .collect();
    names.join(", ")
}

/// Compares the names only, because a drive that is gone could take long to answer.
fn is_in(place: &Path, folder: &Path) -> bool {
    let parts = |path: &Path| {
        let mut parts = Vec::new();
        for part in path.components() {
            match part {
                Component::ParentDir => {
                    parts.pop();
                }
                Component::CurDir => {}
                part => {
                    let part = part.as_os_str().to_string_lossy();
                    parts.push(if cfg!(windows) {
                        part.to_lowercase()
                    } else {
                        part.into_owned()
                    });
                }
            }
        }
        parts
    };
    parts(place).starts_with(&parts(folder))
}

/// A drive that does not answer counts as not there.
async fn look_for(folders: impl IntoIterator<Item = PathBuf>) -> Vec<Found> {
    let looks: Vec<_> = folders
        .into_iter()
        .map(|folder| {
            let name = folder.display().to_string();
            let look = tokio::task::spawn_blocking(move || folder.is_dir());
            (name, tokio::spawn(timeout(Duration::from_secs(2), look)))
        })
        .collect();
    let mut found = Vec::new();
    for (name, look) in looks {
        found.push((name, matches!(look.await, Ok(Ok(Ok(true))))));
    }
    found
}

/// Commands and relative paths start in the home folder, for which `~` also stands.
pub fn resolve(path: &str) -> PathBuf {
    match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            home().join(rest.trim_start_matches(['/', '\\']))
        }
        _ => home().join(path),
    }
}

/// The folders in use in one line, for apps and for the window.
pub fn describe(folders: &[Found]) -> String {
    if folders.is_empty() {
        return "the home folder".into();
    }
    let one = |(folder, there): &Found| {
        if *there {
            folder.clone()
        } else {
            format!("{folder} (not there now)")
        }
    };
    folders.iter().map(one).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folders(list: &[(&Path, bool)]) -> Folders {
        let folder = |(path, on): &(&Path, bool)| Folder {
            path: path.into(),
            on: *on,
        };
        let list: Vec<Folder> = list.iter().map(folder).collect();
        Folders::read(&serde_json::to_vec(&list).unwrap())
    }

    #[test]
    fn work_starts_at_home() {
        for (path, expected) in [
            ("", home()),
            ("~", home()),
            ("~/a", home().join("a")),
            ("a/b", home().join("a/b")),
            ("~a", home().join("~a")),
        ] {
            assert_eq!(resolve(path), expected, "{path}");
        }
        let elsewhere = std::env::temp_dir();
        assert_eq!(resolve(elsewhere.to_str().unwrap()), elsewhere);
    }

    #[tokio::test]
    async fn apps_hear_only_of_the_folders_in_use() {
        let root = std::env::temp_dir().join(format!("n4tsulink-folders-{}", std::process::id()));
        let (one, two, off) = (root.join("one"), root.join("two"), root.join("off"));
        std::fs::create_dir_all(&one).unwrap();

        for none in [Folders::default(), folders(&[(&off, false)])] {
            assert!(none.guidance().contains(&home().display().to_string()));
            assert!(!none.guidance().contains(off.to_str().unwrap()));
            assert_eq!(describe(&none.found().await), "the home folder");
            assert_eq!(none.reminder(None), None);
            assert_eq!(none.reminder(off.to_str()), None);
        }

        let some = folders(&[(&off, false), (&one, true), (&two, true)]);
        let found = some.found().await;
        assert_eq!(
            found.iter().map(|(_, there)| *there).collect::<Vec<_>>(),
            [true, false]
        );
        assert!(describe(&found).ends_with("two (not there now)"));
        assert_eq!(some.found_all().await.len(), 3);
        let heard = [
            some.guidance(),
            some.reminder(None).unwrap(),
            some.reminder(off.to_str()).unwrap(),
        ];
        for text in heard {
            assert!(text.contains(one.to_str().unwrap()), "{text}");
            assert!(text.contains(two.to_str().unwrap()), "{text}");
            assert!(!text.contains(off.to_str().unwrap()), "{text}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_work_outside_the_folders_is_pointed_out() {
        let root = std::env::temp_dir();
        let site = root.join("site");
        let folders = folders(&[(&site, true)]);
        let outside = |place: PathBuf| folders.reminder(place.to_str()).is_some();
        assert!(!outside(site.clone()));
        assert!(!outside(site.join("src/main.rs")));
        assert!(!outside(root.join("other/../site/./new")));
        assert!(outside(root.clone()));
        assert!(outside(root.join("site-old")));
        assert!(outside(site.join("../secret")));
        assert!(folders.reminder(Some("~")).is_some());
        assert_eq!(outside(root.join("SITE")), !cfg!(windows));
    }

    #[test]
    fn odd_lists_are_cut_down() {
        for odd in [b"".as_slice(), b"{\"a\": 1}", b"[1]"] {
            assert!(Folders::read(odd).list().is_empty());
        }
        let odd = folders(&[(Path::new("relative"), true), (Path::new(""), true)]);
        assert!(odd.list().is_empty());
        // Version 0.2.0 saved only the paths.
        let old: Vec<PathBuf> = (0..20).map(|n| home().join(n.to_string())).collect();
        let many = Folders::read(&serde_json::to_vec(&old).unwrap());
        assert_eq!(many.list().len(), MOST);
        assert!(many.list().iter().all(|folder| folder.on));
        assert_eq!(many.in_use(), old[..MOST]);
        assert!(many.add(home().join("more")).is_err());
        assert!(many.add("relative".into()).is_err());
        assert!(many.switch(&home().join("more"), true).is_err());
    }
}
