//! What the user lets apps do, and the questions that wait for the user's answer.

use std::{
    collections::VecDeque,
    sync::{Mutex, OnceLock},
    time::Duration,
};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use tokio::{sync::oneshot, time::timeout};

use crate::{
    bridge::Visitor,
    link::{save_private, settings_file},
};

/// Leaves time to run the command before the app gives up on its call.
const ANSWER_TIME: Duration = Duration::from_secs(45);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Read,
    Change,
    Run,
}

impl Kind {
    pub const ALL: [Self; 3] = [Self::Read, Self::Change, Self::Run];

    pub fn name(self) -> &'static str {
        match self {
            Self::Read => "Read files",
            Self::Change => "Change files",
            Self::Run => "Run commands",
        }
    }

    /// The word for it on the command line.
    pub fn word(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Change => "change",
            Self::Run => "run",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Rule {
    Allow,
    #[default]
    Ask,
    Block,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Rules {
    read: Rule,
    change: Rule,
    run: Rule,
}

impl Rules {
    /// Anything that cannot be read counts as Ask.
    pub fn load() -> Self {
        settings_file("permissions.json")
            .ok()
            .and_then(|file| std::fs::read(file).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(self) -> Result<()> {
        let file = settings_file("permissions.json")?;
        save_private(&file, &serde_json::to_string_pretty(&self)?)
            .with_context(|| format!("Could not save {}", file.display()))
    }

    pub fn get(self, kind: Kind) -> Rule {
        match kind {
            Kind::Read => self.read,
            Kind::Change => self.change,
            Kind::Run => self.run,
        }
    }

    pub fn set(&mut self, kind: Kind, rule: Rule) {
        *match kind {
            Kind::Read => &mut self.read,
            Kind::Change => &mut self.change,
            Kind::Run => &mut self.run,
        } = rule;
    }
}

/// A question for the user.
#[derive(Clone)]
pub struct Question {
    pub id: u64,
    pub kind: Kind,
    /// Everything the app wants to do, with nothing left out.
    pub text: String,
    /// The device it comes from, if not from this computer's own link.
    pub from: Option<Visitor>,
}

#[derive(Default)]
struct Questions {
    waiting: VecDeque<(Question, oneshot::Sender<bool>)>,
    last_id: u64,
}

#[derive(Default)]
pub struct Permissions {
    rules: Mutex<Rules>,
    questions: Mutex<Questions>,
    /// Shows a new question to the user. Without a window there is nobody to ask.
    alert: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

impl Permissions {
    pub fn new(rules: Rules) -> Self {
        Self {
            rules: Mutex::new(rules),
            ..Self::default()
        }
    }

    pub fn ask_with(&self, alert: impl Fn() + Send + Sync + 'static) {
        let _ = self.alert.set(Box::new(alert));
    }

    pub fn rules(&self) -> Rules {
        *self.rules.lock().unwrap()
    }

    pub fn set(&self, kind: Kind, rule: Rule) -> Result<()> {
        let rules = {
            let mut rules = self.rules.lock().unwrap();
            rules.set(kind, rule);
            *rules
        };
        rules.save()
    }

    /// The question that has waited longest, and how many wait behind it.
    pub fn next(&self) -> Option<(Question, usize)> {
        let waiting = &mut self.questions.lock().unwrap().waiting;
        // The app may have given up on some.
        waiting.retain(|(_, answer)| !answer.is_closed());
        let (first, _) = waiting.front()?;
        Some((first.clone(), waiting.len() - 1))
    }

    pub fn answer(&self, id: u64, allowed: bool) {
        let waiting = &mut self.questions.lock().unwrap().waiting;
        if let Some(index) = waiting.iter().position(|(question, _)| question.id == id)
            && let Some((_, answer)) = waiting.remove(index)
        {
            let _ = answer.send(allowed);
        }
    }

    /// Refuses what still waits and came in one way, for when that way closes.
    pub fn refuse(&self, gone: impl Fn(Option<&Visitor>) -> bool) {
        let waiting = &mut self.questions.lock().unwrap().waiting;
        waiting.retain(|(question, _)| !gone(question.from.as_ref()));
    }

    /// Returns once the user's rules or the user's own answer allow this.
    pub async fn check(
        &self,
        kind: Kind,
        text: &str,
        from: Option<&Visitor>,
    ) -> Result<(), String> {
        let name = kind.name();
        match self.rules().get(kind) {
            Rule::Allow => return Ok(()),
            Rule::Block => {
                return Err(format!(
                    "The user has blocked \"{name}\" in N4TSULINK. Do not try to get around this. Ask the user if you need it."
                ));
            }
            Rule::Ask => {}
        }
        let Some(alert) = self.alert.get() else {
            return Err(format!(
                "N4TSULINK runs without a window here, so it cannot ask the user about \"{name}\". The user can allow it with: n4tsulink permit {} allow",
                kind.word()
            ));
        };
        let (answer, answered) = oneshot::channel();
        {
            let mut questions = self.questions.lock().unwrap();
            questions.last_id += 1;
            let question = Question {
                id: questions.last_id,
                kind,
                text: visible(text),
                from: from.cloned(),
            };
            questions.waiting.push_back((question, answer));
        }
        alert();
        match timeout(ANSWER_TIME, answered).await {
            Ok(Ok(true)) => Ok(()),
            Ok(_) => Err("The user said no to this. Do not try to get around it.".into()),
            Err(_) => Err("The user did not answer in N4TSULINK in time. Ask them to look at its window, then try again.".into()),
        }
    }
}

/// Spells out characters that could make a request look like something else.
fn visible(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for character in text.chars() {
        let hidden = match character {
            '\n' | '\t' => false,
            // Marks that are invisible or that reorder the text around them.
            '\u{ad}'
            | '\u{61c}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
            | '\u{e0000}'..='\u{e007f}' => true,
            other => other.is_control(),
        };
        if hidden {
            shown.extend(character.escape_unicode());
        } else {
            shown.push(character);
        }
    }
    shown
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    async fn asked(permissions: &Permissions) -> (Question, usize) {
        loop {
            if let Some(question) = permissions.next() {
                return question;
            }
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn the_user_decides() {
        let permissions = Arc::new(Permissions::default());
        permissions.ask_with(|| {});
        for allowed in [true, false] {
            let app = Arc::clone(&permissions);
            let call =
                tokio::spawn(async move { app.check(Kind::Run, "rm\u{202e} x", None).await });
            let (question, behind) = asked(&permissions).await;
            assert_eq!((question.kind, behind), (Kind::Run, 0));
            assert_eq!(question.text, "rm\\u{202e} x");
            assert!(!call.is_finished());
            permissions.answer(question.id, allowed);
            assert_eq!(call.await.unwrap().is_ok(), allowed);
        }
        assert!(permissions.next().is_none());
    }

    #[tokio::test]
    async fn going_offline_refuses_what_waits() {
        let permissions = Arc::new(Permissions::default());
        permissions.ask_with(|| {});
        let app = Arc::clone(&permissions);
        let call = tokio::spawn(async move { app.check(Kind::Change, "file", None).await });
        asked(&permissions).await;
        permissions.refuse(|from| from.is_some());
        assert!(permissions.next().is_some());
        permissions.refuse(|from| from.is_none());
        assert!(call.await.unwrap().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn silence_is_a_refusal() {
        let permissions = Permissions::default();
        permissions.ask_with(|| {});
        assert!(permissions.check(Kind::Run, "x", None).await.is_err());
        assert!(permissions.next().is_none());
    }

    #[tokio::test]
    async fn rules_apply_without_a_window() {
        let mut rules = Rules::default();
        rules.set(Kind::Read, Rule::Allow);
        rules.set(Kind::Change, Rule::Block);
        let permissions = Permissions::new(rules);
        assert!(permissions.check(Kind::Read, "x", None).await.is_ok());
        let blocked = permissions
            .check(Kind::Change, "x", None)
            .await
            .unwrap_err();
        assert!(blocked.contains("blocked"));
        let nobody = permissions.check(Kind::Run, "x", None).await.unwrap_err();
        assert!(nobody.contains("n4tsulink permit run allow"));
    }

    #[test]
    fn new_installs_and_partial_settings_ask() {
        let partial: Rules = serde_json::from_str(r#"{"read":"allow"}"#).unwrap();
        assert_eq!(partial.get(Kind::Read), Rule::Allow);
        assert_eq!(partial.get(Kind::Run), Rule::Ask);
        for kind in Kind::ALL {
            assert_eq!(Rules::default().get(kind), Rule::Ask);
        }
    }
}
