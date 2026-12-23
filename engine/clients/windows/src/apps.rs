//! "Is this app closed?", answered from Windows' own window and process list.
//!
//! The brain names one app; the answer is about that app only. No app names
//! are built in: a name is matched against what a program calls itself (its
//! file description), its file name and its window titles.

use std::collections::BTreeSet;

use freefall_client_core::protocol::AppState;

/// Titles kept per program: enough to recognise it, bounded for long tasks.
const MAX_TITLES: usize = 50;

/// A program with at least one top-level window, a hidden one included (an
/// app in the tray keeps those).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct App {
    /// File name of the executable, lowercase: `ms-teams.exe`.
    pub exe: String,
    /// What the program calls itself: `Microsoft Teams`. May be empty.
    pub description: String,
    /// Titles of its open windows (visible or minimized).
    pub titles: Vec<String>,
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// `name` stands in `text` as whole words, side by side.
fn holds(text: &str, name: &[String]) -> bool {
    !name.is_empty() && words(text).windows(name.len()).any(|w| w == name)
}

/// `Chat | FA AI | Microsoft Teams`: the program's own name comes last.
fn ends_with(title: &str, name: &[String]) -> bool {
    title.contains([' ', '|']) && title.rsplit(['|', '-', '–', '—']).next().is_some_and(|last| words(last) == name)
}

fn is_exactly(app: &App, name: &[String]) -> bool {
    words(&app.description) == name || words(app.exe.trim_end_matches(".exe")) == name
}

fn is_roughly(app: &App, name: &[String]) -> bool {
    holds(&app.description, name) || app.titles.iter().any(|t| ends_with(t, name))
}

/// Add what is open now to what was seen before.
pub fn remember(seen: &mut Vec<App>, now: Vec<App>) {
    for app in now {
        match seen.iter_mut().find(|a| a.exe == app.exe) {
            Some(old) => {
                for t in app.titles {
                    if !old.titles.contains(&t) && old.titles.len() < MAX_TITLES {
                        old.titles.push(t);
                    }
                }
            }
            None => seen.push(app),
        }
    }
}

/// `seen`: programs noticed since the task began. `now`: those with a window
/// at this moment. `running`: file names of every process, lowercase. `front`:
/// the program whose window is in front.
pub fn state(name: &str, seen: &[App], now: &[App], running: &BTreeSet<String>, front: &str) -> AppState {
    let name = words(name);
    if name.is_empty() {
        return AppState::default();
    }
    let pick = |fits: fn(&App, &[String]) -> bool| -> BTreeSet<&str> {
        seen.iter().filter(|a| fits(a, &name)).map(|a| a.exe.as_str()).collect()
    };
    let mut exes = pick(is_exactly);
    if exes.is_empty() {
        exes = pick(is_roughly);
    }
    if exes.is_empty() {
        // Not a program: a document or a page, known by its window's title.
        let titled = |apps: &[App]| apps.iter().flat_map(|a| &a.titles).filter(|t| holds(t, &name)).count();
        return AppState {
            known: titled(seen) > 0,
            running: None,
            windows: titled(now) as u32,
            front: false,
        };
    }
    AppState {
        known: true,
        running: Some(exes.iter().any(|e| running.contains(*e))),
        windows: now.iter().filter(|a| exes.contains(a.exe.as_str())).map(|a| a.titles.len()).sum::<usize>() as u32,
        front: exes.contains(front),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(name: &str, seen: &[App], now: &[App], running: &BTreeSet<String>) -> AppState {
        super::state(name, seen, now, running, "ms-teams.exe")
    }

    fn app(exe: &str, description: &str, titles: &[&str]) -> App {
        App {
            exe: exe.into(),
            description: description.into(),
            titles: titles.iter().map(|t| t.to_string()).collect(),
        }
    }
    fn exes(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }
    fn start() -> Vec<App> {
        vec![
            app("ms-teams.exe", "Microsoft Teams", &["Chat | FA AI | Microsoft Teams"]),
            app("msedge.exe", "Microsoft Edge", &["Close Microsoft Teams - Help - Microsoft Edge"]),
            app("winword.exe", "Microsoft Word", &["Report - Word"]),
        ]
    }

    #[test]
    fn open_then_in_the_tray_then_gone() {
        let seen = start();
        let s = state("Microsoft Teams", &seen, &seen, &exes(&["ms-teams.exe", "msedge.exe"]));
        assert_eq!((s.known, s.running, s.windows), (true, Some(true), 1), "a page about Teams is not Teams");
        assert!(s.front && !state("Microsoft Edge", &seen, &seen, &exes(&["msedge.exe"])).front);
        let tray = [app("ms-teams.exe", "", &[])];
        let s = state("teams", &seen, &tray, &exes(&["ms-teams.exe"]));
        assert_eq!((s.known, s.running, s.windows), (true, Some(true), 0));
        let s = state("Teams", &seen, &[], &exes(&["msedge.exe"]));
        assert_eq!((s.known, s.running, s.windows), (true, Some(false), 0));
    }

    #[test]
    fn a_name_nobody_saw_is_never_called_gone() {
        assert!(!state("Zalo", &start(), &[], &exes(&[])).known);
        assert!(!state("Team", &start(), &[], &exes(&[])).known, "half a word is another name");
        assert!(!state(" ", &start(), &[], &exes(&[])).known);
    }

    #[test]
    fn a_program_that_hides_its_description_is_known_by_its_title() {
        let seen = [app("ms-teams.exe", "", &["Chat | Microsoft Teams"])];
        let s = state("Microsoft Teams", &seen, &[], &exes(&["ms-teams.exe"]));
        assert_eq!((s.known, s.running, s.windows), (true, Some(true), 0));
    }

    #[test]
    fn a_document_has_windows_but_no_process() {
        let s = state("Report", &start(), &start(), &exes(&["winword.exe"]));
        assert_eq!((s.known, s.running, s.windows), (true, None, 1));
        assert_eq!(state("Report", &start(), &[], &exes(&["winword.exe"])).windows, 0);
    }

    #[test]
    fn what_was_seen_stays_known() {
        let mut seen = start();
        remember(&mut seen, vec![app("zalo.exe", "Zalo", &["Zalo"]), app("winword.exe", "Microsoft Word", &["Letter - Word"])]);
        assert!(state("Zalo", &seen, &[], &exes(&[])).known);
        assert_eq!(seen.iter().find(|a| a.exe == "winword.exe").unwrap().titles.len(), 2);
    }
}
