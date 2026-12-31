//! What apps did on this computer since N4TSULINK started, in pages.

use std::{collections::VecDeque, ops::Range, time::Instant};

/// How many entries fill a page.
const PAGE: usize = 100;
/// How many pages are kept, so that weeks online do not fill the memory.
const PAGES: usize = 100;
/// The window shows only one line of what an app did.
const LETTERS: usize = 500;

/// Where a call came from or went to, if another device takes part.
pub enum Via {
    From(String),
    On(String),
}

pub struct Activity {
    pub at: Instant,
    pub tool: String,
    pub detail: String,
    pub refused: bool,
    pub via: Option<Via>,
}

/// A page never changes once it is full, so new calls do not move what the user reads.
#[derive(Default)]
pub struct Activities {
    /// The oldest page comes first, and so does the oldest entry of each page.
    pages: VecDeque<Vec<Activity>>,
    /// How many of the oldest pages are gone.
    gone: usize,
}

impl Activities {
    pub fn add(&mut self, tool: &str, detail: &str, refused: bool, via: Option<Via>) {
        if self.pages.back().is_none_or(|page| page.len() == PAGE) {
            self.pages.push_back(Vec::new());
            if self.pages.len() > PAGES {
                self.pages.pop_front();
                self.gone += 1;
            }
        }
        if let Some(page) = self.pages.back_mut() {
            page.push(Activity {
                at: Instant::now(),
                tool: tool.to_owned(),
                detail: detail.trim_start().chars().take(LETTERS).collect(),
                refused,
                via,
            });
        }
    }

    /// The numbers of the pages, from the oldest to the newest. A page keeps its number.
    pub fn pages(&self) -> Range<usize> {
        self.gone..self.gone + self.pages.len()
    }

    /// The entries of a page, the newest first.
    pub fn page(&self, number: usize) -> impl Iterator<Item = &Activity> {
        let page = number
            .checked_sub(self.gone)
            .and_then(|index| self.pages.get(index));
        page.into_iter().flatten().rev()
    }

    /// Every entry, the newest first.
    #[cfg(test)]
    pub fn all(&self) -> Vec<&Activity> {
        self.pages()
            .rev()
            .flat_map(|page| self.page(page))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_page_stays_as_it_is() {
        let mut activities = Activities::default();
        assert!(activities.pages().is_empty());
        let add = |activities: &mut Activities, numbers: Range<usize>| {
            for number in numbers {
                activities.add("run_command", &number.to_string(), false, None);
            }
        };
        let page = |activities: &Activities, number| -> Vec<String> {
            let page = activities.page(number);
            page.map(|entry| entry.detail.clone()).collect()
        };
        add(&mut activities, 0..PAGE);
        assert_eq!(activities.pages(), 0..1);
        let first = page(&activities, 0);
        assert_eq!((first.len(), first[0].as_str()), (PAGE, "99"));

        add(&mut activities, PAGE..PAGE + 1);
        assert_eq!(activities.pages(), 0..2);
        assert_eq!(page(&activities, 1), ["100"]);
        assert_eq!(page(&activities, 0), first);

        add(&mut activities, PAGE + 1..PAGE * PAGES + 1);
        assert_eq!(activities.pages(), 1..PAGES + 1);
        assert_eq!(page(&activities, 1).last().unwrap(), "100");
        assert_eq!(page(&activities, PAGES), ["10000"]);
        for missing in [0, PAGES + 1] {
            assert!(page(&activities, missing).is_empty());
        }
        assert_eq!(activities.all().len(), PAGE * (PAGES - 1) + 1);
    }

    #[test]
    fn long_commands_are_cut() {
        let mut activities = Activities::default();
        activities.add("run_command", &"ä".repeat(100_000), false, None);
        assert_eq!(activities.all()[0].detail.chars().count(), LETTERS);
    }
}
