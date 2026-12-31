//! The folders that the user wants apps to work in. They guide an app and lock nothing.

use std::{
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

use anyhow::{Context as _, Result, ensure};
use tokio::time::timeout;

use crate::link::{save_private, settings_file};

pub const MOST: usize = 10;
const FILE: &str = "folders.json";

pub fn home() -> PathBuf {
    directories::BaseDirs::new().map_or_else(|| PathBuf::from("."), |dirs| dirs.home_dir().into())
}

/// A folder, and whether it is there now. It can be on a drive that is not connected.
pub type Found = (String, bool);

#[derive(Default)]
pub struct Folders {
    /// The first one is where work starts.
    list: Mutex<Vec<PathBuf>>,
}

impl Folders {
    pub fn load() -> Self {
        let saved = settings_file(FILE)
            .ok()
            .and_then(|file| std::fs::read(file).ok());
        Self::read(&saved.unwrap_or_default())
    }

    fn read(saved: &[u8]) -> Self {
        let mut list: Vec<PathBuf> = serde_json::from_slice(saved).unwrap_or_default();
        list.retain(|folder| folder.is_absolute());
        list.truncate(MOST);
        Self {
            list: Mutex::new(list),
        }
    }

    pub fn list(&self) -> Vec<PathBuf> {
        self.list.lock().unwrap().clone()
    }

    fn change(&self, change: impl FnOnce(&mut Vec<PathBuf>)) -> Result<()> {
        let list = {
            let mut list = self.list.lock().unwrap();
            change(&mut list);
            serde_json::to_string_pretty(&*list)?
        };
        let file = settings_file(FILE)?;
        save_private(&file, &list).with_context(|| format!("Could not save {}", file.display()))
    }

    pub fn add(&self, folder: PathBuf) -> Result<()> {
        ensure!(
            folder.is_absolute() && folder.to_str().is_some(),
            "{} cannot be used as a project folder",
            folder.display()
        );
        let list = self.list();
        if list.contains(&folder) {
            return Ok(());
        }
        ensure!(list.len() < MOST, "The list holds {MOST} folders at most");
        self.change(|list| list.push(folder))
    }

    pub fn remove(&self, folder: &Path) -> Result<()> {
        self.change(|list| list.retain(|known| known != folder))
    }

    /// Moves a folder to the top of the list.
    pub fn start_in(&self, folder: &Path) -> Result<()> {
        self.change(|list| {
            if let Some(index) = list.iter().position(|known| known == folder) {
                list[..=index].rotate_right(1);
            }
        })
    }

    /// Looks for every folder. A drive that does not answer counts as not there.
    pub async fn found(&self) -> Vec<Found> {
        let looks: Vec<_> = self
            .list()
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

    /// Where commands and relative paths start: the first folder, or home without a list.
    pub fn start(&self) -> Result<PathBuf, String> {
        let list = self.list();
        let Some(first) = list.first() else {
            return Ok(home());
        };
        if first.is_dir() {
            return Ok(first.clone());
        }
        // Another folder could be the wrong project, so the app has to choose.
        Err(format!(
            "The user's first project folder, {}, is not there now. It may have been moved or deleted, or its drive is not connected. Tell the user, or name a folder with its whole path. computer_info lists them.",
            first.display()
        ))
    }

    /// `~` stands for home, and a relative path begins in the first folder.
    pub fn resolve(&self, path: &str) -> Result<PathBuf, String> {
        match path.strip_prefix('~') {
            Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
                Ok(home().join(rest.trim_start_matches(['/', '\\'])))
            }
            _ if path.is_empty() => self.start(),
            _ if Path::new(path).is_absolute() => Ok(path.into()),
            _ => Ok(self.start()?.join(path)),
        }
    }

    /// What an app hears before its first call.
    pub fn guidance(&self) -> String {
        let list: Vec<_> = self
            .list()
            .iter()
            .map(|folder| folder.display().to_string())
            .collect();
        match list.as_slice() {
            [] => format!(
                "Work in the home folder, {}, unless the user names another one.",
                home().display()
            ),
            [only] => format!(
                "The user wants you to work in {only}. Commands and relative paths start there."
            ),
            [first, others @ ..] => format!(
                "The user wants you to work in these project folders: {first}, {}. Pick the one that fits the request, and ask if it is not clear. Commands and relative paths start in the first one, so use whole paths for the others.",
                others.join(", ")
            ),
        }
    }
}

/// The list in one line, for apps and for the window.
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

    fn folders(list: &[&Path]) -> Folders {
        Folders::read(&serde_json::to_vec(list).unwrap())
    }

    #[tokio::test]
    async fn work_starts_in_the_first_folder() {
        let root = std::env::temp_dir().join(format!("n4tsulink-folders-{}", std::process::id()));
        let (one, two) = (root.join("one"), root.join("two"));
        std::fs::create_dir_all(&one).unwrap();

        let none = Folders::default();
        assert_eq!(none.start().unwrap(), home());
        assert_eq!(none.resolve("a/b").unwrap(), home().join("a/b"));
        assert!(none.guidance().contains(&home().display().to_string()));
        assert_eq!(describe(&none.found().await), "the home folder");

        let both = folders(&[&one, &two]);
        assert_eq!(both.start().unwrap(), one);
        assert_eq!(both.resolve("a").unwrap(), one.join("a"));
        assert_eq!(both.resolve("~/a").unwrap(), home().join("a"));
        assert_eq!(both.resolve(two.to_str().unwrap()).unwrap(), two);
        let found = both.found().await;
        assert_eq!(
            found.iter().map(|(_, there)| *there).collect::<Vec<_>>(),
            [true, false]
        );
        assert!(describe(&found).ends_with("two (not there now)"));

        // A missing first folder is not replaced by another project in silence.
        let missing = folders(&[&two, &one]);
        assert!(missing.start().unwrap_err().contains("is not there now"));
        assert!(missing.resolve("a").is_err());
        assert_eq!(missing.resolve("~").unwrap(), home());
        assert_eq!(missing.resolve(one.to_str().unwrap()).unwrap(), one);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn odd_lists_are_cut_down() {
        assert!(Folders::read(b"").list().is_empty());
        assert!(Folders::read(b"{\"a\": 1}").list().is_empty());
        assert!(
            folders(&[Path::new("relative"), Path::new("")])
                .list()
                .is_empty()
        );
        let many: Vec<PathBuf> = (0..20).map(|n| home().join(n.to_string())).collect();
        let many: Vec<&Path> = many.iter().map(PathBuf::as_path).collect();
        let many = folders(&many);
        assert_eq!(many.list().len(), MOST);
        assert!(many.add(home().join("more")).is_err());
        assert!(many.add("relative".into()).is_err());
    }
}
