//! Bounded local task transactions. Never opens agenda, calendar or network data.
use crate::config_store::{self, Object};
use serde::Deserialize;
use serde_json::Value;
use std::path::PathBuf;

pub(crate) const MAX_TEXT_CHARS: usize = 512;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub(crate) struct Task {
    pub text: String,
    pub done: bool,
    #[serde(default, rename = "type")]
    pub kind: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Selection {
    generation: u64,
    index: usize,
}

pub(crate) enum Edit<'a> {
    Add(&'a str),
    Toggle(Selection),
    Remove(Selection),
    ResetDaily,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Issue {
    ReadFailed,
    Missing,
    Changed,
    SaveFailed,
    InvalidDraft,
}

impl Issue {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::ReadFailed => "Can't read tasks. Original file kept.",
            Self::Missing => "Task file missing. Restore it to edit.",
            Self::Changed => "Tasks changed. Please try again.",
            Self::SaveFailed => "Couldn't save tasks. Please try again.",
            Self::InvalidDraft => "Use 1 to 512 characters for a task.",
        }
    }
}

pub(crate) struct Tasks {
    path: Option<PathBuf>,
    raw: Option<Object>,
    items: Vec<Task>,
    generation: u64,
    read_issue: Option<Issue>,
    edit_issue: Option<Issue>,
}

fn decode(raw: &Object) -> Result<Vec<Task>, Issue> {
    raw.get("tasks")
        .and_then(Value::as_array)
        .ok_or(Issue::ReadFailed)?
        .iter()
        .map(|entry| Task::deserialize(entry).map_err(|_| Issue::ReadFailed))
        .collect()
}

impl Tasks {
    pub(crate) fn configured() -> Self {
        let path = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|home| home.is_absolute())
            .map(|home| home.join(".local/state/todos.json"));
        Self::open(path)
    }

    fn open(path: Option<PathBuf>) -> Self {
        let mut task_list = Self {
            path,
            raw: None,
            items: Vec::new(),
            generation: 0,
            read_issue: None,
            edit_issue: None,
        };
        task_list.refresh();
        task_list
    }

    pub(crate) fn items(&self) -> &[Task] {
        &self.items
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn issue(&self) -> Option<Issue> {
        self.read_issue.or(self.edit_issue)
    }

    #[allow(dead_code)]
    pub(crate) fn unavailable(&self) -> bool {
        self.raw.is_none() && self.read_issue.is_some()
    }

    pub(crate) fn select(&self, index: usize) -> Option<Selection> {
        (index < self.items.len()).then_some(Selection {
            generation: self.generation,
            index,
        })
    }

    fn snapshot(&mut self, raw: Object, items: Vec<Task>) {
        if self.raw.as_ref() != Some(&raw) {
            self.generation = self.generation.wrapping_add(1);
            self.raw = Some(raw);
            self.items = items;
        }
    }

    pub(crate) fn refresh(&mut self) -> bool {
        let before = (self.generation, self.issue());
        let before_read_issue = self.read_issue;
        let updated = self
            .path
            .as_deref()
            .ok_or(Issue::ReadFailed)
            .and_then(|path| config_store::read_object_at(path).map_err(|_| Issue::ReadFailed));
        self.read_issue = match updated {
            Ok(Some(raw)) => match decode(&raw) {
                Ok(items) => {
                    self.snapshot(raw, items);
                    None
                }
                Err(error) => Some(error),
            },
            // A once-present list disappearing is not equivalent to a new list.
            Ok(None) if self.raw.is_some() => Some(Issue::Missing),
            Ok(None) => None,
            Err(error) => Some(error),
        };
        if before_read_issue != self.read_issue {
            // A disappearance or corruption breaks the identity of an old
            // press, even if the user restores the same bytes later.
            self.generation = self.generation.wrapping_add(1);
        }
        if self.read_issue.is_none()
            && matches!(self.edit_issue, Some(Issue::Missing | Issue::ReadFailed))
        {
            self.edit_issue = None;
        }
        before != (self.generation, self.issue())
    }

    pub(crate) fn commit(&mut self, edit: Edit<'_>) -> bool {
        if self.read_issue.is_some() {
            self.refresh();
        }
        let result = self.commit_checked(edit);
        self.edit_issue = result.err();
        if self.edit_issue == Some(Issue::Changed) {
            self.refresh();
        } else if result.is_ok() {
            self.read_issue = None;
        }
        result.is_ok()
    }

    fn commit_checked(&mut self, edit: Edit<'_>) -> Result<(), Issue> {
        let path = self.path.as_deref().ok_or(Issue::SaveFailed)?;
        if let Some(issue) = self.read_issue {
            return Err(issue);
        }
        match edit {
            Edit::Toggle(selected) | Edit::Remove(selected)
                if self.select(selected.index) != Some(selected) =>
            {
                return Err(Issue::Changed);
            }
            Edit::Add(text)
                if text.trim().is_empty() || text.trim().chars().count() > MAX_TEXT_CHARS =>
            {
                return Err(Issue::InvalidDraft);
            }
            _ => {}
        }
        if matches!(edit, Edit::ResetDaily)
            && !self
                .items
                .iter()
                .any(|task| task.kind == "daily" && task.done)
        {
            return Ok(());
        }

        let expected = self.raw.as_ref();
        let mut failure = Issue::SaveFailed;
        let (new_raw, items) = config_store::update_with_existing(path, |data, existing| {
            if existing != expected.is_some() || expected.is_some_and(|previous| previous != data) {
                failure = if !existing {
                    Issue::Missing
                } else {
                    Issue::Changed
                };
                return Err("The visible task list is no longer current.".into());
            }
            if !existing {
                data.insert("lastResetDate".into(), Value::String(String::new()));
                data.insert("tasks".into(), Value::Array(Vec::new()));
            }
            let values = data
                .get_mut("tasks")
                .and_then(Value::as_array_mut)
                .ok_or_else(|| {
                    failure = Issue::ReadFailed;
                    "Expected an array of tasks.".to_string()
                })?;
            match edit {
                Edit::Add(text) => values.push(serde_json::json!({
                    "text": text.trim(),
                    "done": false,
                    "type": "general",
                    "lastCompletedDate": "",
                })),
                Edit::Toggle(selected) => {
                    let next = !self.items[selected.index].done;
                    values[selected.index]["done"] = Value::Bool(next);
                }
                Edit::Remove(selected) => {
                    values.remove(selected.index);
                }
                Edit::ResetDaily => {
                    for (value, task) in values.iter_mut().zip(&self.items) {
                        if task.kind == "daily" && task.done {
                            value["done"] = Value::Bool(false);
                        }
                    }
                }
            }
            let items = decode(data).map_err(|error| {
                failure = error;
                "The updated task list is not readable.".to_string()
            })?;
            Ok((data.clone(), items))
        })
        .map_err(|_| failure)?;
        self.snapshot(new_raw, items);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs::{self, File, OpenOptions},
        os::{fd::AsRawFd, unix::fs::PermissionsExt},
        sync::atomic::{AtomicUsize, Ordering},
    };

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "atlantis-local-tasks-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> PathBuf {
            self.0.join("todos.json")
        }
        fn write(&self, data: &str) {
            fs::write(self.path(), data).unwrap();
        }
        fn data(&self) -> Value {
            serde_json::from_slice(&fs::read(self.path()).unwrap()).unwrap()
        }
        fn open(&self) -> Tasks {
            Tasks::open(Some(self.path()))
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const LEGACY: &str = r#"{"lastResetDate":"fixture-date","customRoot":{"kept":true},"tasks":[{"text":"Same","done":true,"type":"daily","lastCompletedDate":"fixture-date","color":"blue"},{"text":"Same","done":true,"type":"general","color":"green"}]}"#;

    #[test]
    fn first_add_commits_a_private_file_and_is_present_after_reopen() {
        let fixture = Fixture::new();
        let mut list = fixture.open();
        assert!(!fixture.path().exists());
        assert!(!list.unavailable());
        assert!(list.commit(Edit::Add("  First task  ")));
        assert_eq!(list.items()[0].text, "First task");
        let reopened = fixture.open();
        assert_eq!(reopened.items(), list.items());
        assert_eq!(
            fs::metadata(fixture.path()).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn malformed_at_start_is_not_an_empty_editable_list_and_can_recover() {
        let fixture = Fixture::new();
        for malformed in [
            "{broken",
            r#"{"tasks":42}"#,
            r#"{"tasks":[{"text":"Missing done"}]}"#,
        ] {
            fixture.write(malformed);
            let mut list = fixture.open();
            assert!(list.unavailable());
            assert_eq!(list.issue(), Some(Issue::ReadFailed));
            assert!(!list.commit(Edit::Add("Preserve me")));
            assert_eq!(fs::read_to_string(fixture.path()).unwrap(), malformed);
        }
        let mut list = fixture.open();
        fixture.write(LEGACY);
        assert!(list.refresh());
        assert_eq!(list.issue(), None);
        assert!(list.commit(Edit::Add("Preserve me")));
        assert_eq!(list.items().len(), 3);
    }

    #[test]
    fn malformed_or_missing_after_load_preserves_the_last_confirmed_view() {
        let fixture = Fixture::new();
        fixture.write(LEGACY);
        let mut list = fixture.open();
        let selected = list.select(0).unwrap();
        fixture.write("{ broken");
        assert!(list.refresh());
        assert!(!list.commit(Edit::Remove(selected)));
        assert_eq!(list.items().len(), 2);
        assert_eq!(fs::read_to_string(fixture.path()).unwrap(), "{ broken");
        fs::remove_file(fixture.path()).unwrap();
        assert!(list.refresh());
        assert_eq!(list.issue(), Some(Issue::Missing));
        assert!(!list.commit(Edit::Add("Don't recreate")));
        assert!(!fixture.path().exists());
        fixture.write(LEGACY);
        assert!(list.refresh());
        assert_eq!(list.issue(), None);
        assert!(!list.commit(Edit::Remove(selected)));
        assert_eq!(list.issue(), Some(Issue::Changed));
        assert!(list.commit(Edit::Add("Resumed")));
    }

    #[test]
    fn concurrent_reorder_never_deletes_a_different_task() {
        let fixture = Fixture::new();
        fixture.write(LEGACY);
        let mut list = fixture.open();
        let pressed = list.select(0).unwrap();
        let mut external = fixture.data();
        external["tasks"].as_array_mut().unwrap().swap(0, 1);
        fixture.write(&external.to_string());
        assert!(!list.commit(Edit::Remove(pressed)));
        assert_eq!(list.issue(), Some(Issue::Changed));
        assert_eq!(fixture.data(), external);
        assert!(!list.commit(Edit::Toggle(pressed)));
        let current = list.select(1).unwrap();
        assert!(list.commit(Edit::Remove(current)));
        assert_eq!(fixture.data()["tasks"][0]["color"], "green");
    }

    #[test]
    fn add_retries_against_latest_without_dropping_other_instances_data() {
        let fixture = Fixture::new();
        fixture.write(LEGACY);
        let mut one = fixture.open();
        let mut two = fixture.open();
        assert!(one.commit(Edit::Add("first writer")));
        assert!(!two.commit(Edit::Add("second writer")));
        assert_eq!(two.issue(), Some(Issue::Changed));
        assert!(two.commit(Edit::Add("second writer")));
        let list = fixture.open();
        assert_eq!(list.items()[2].text, "first writer");
        assert_eq!(list.items()[3].text, "second writer");
    }

    #[test]
    fn targeted_task_operations_keep_all_unknown_keys_and_file_permissions() {
        let fixture = Fixture::new();
        fixture.write(LEGACY);
        fs::set_permissions(fixture.path(), fs::Permissions::from_mode(0o640)).unwrap();
        let mut list = fixture.open();
        assert!(list.commit(Edit::ResetDaily));
        let first = fixture.data();
        assert_eq!(first["tasks"][0]["done"], false);
        assert_eq!(first["tasks"][1]["done"], true);
        assert_eq!(first["tasks"][0]["lastCompletedDate"], "fixture-date");
        assert_eq!(first["customRoot"]["kept"], true);
        assert_eq!(first["lastResetDate"], "fixture-date");
        assert_eq!(first["tasks"][0]["color"], "blue");
        let selected = list.select(1).unwrap();
        assert!(list.commit(Edit::Toggle(selected)));
        assert_eq!(fixture.data()["tasks"][1]["color"], "green");
        assert_eq!(fixture.data()["tasks"][1]["done"], false);
        assert_eq!(
            fs::metadata(fixture.path()).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }

    #[test]
    fn failed_save_never_displays_an_uncommitted_change_and_retry_keeps_input() {
        let fixture = Fixture::new();
        fixture.write(LEGACY);
        let mut list = fixture.open();
        let lock_path = fixture.0.join(".atlantis-settings.lock");
        let lock: File = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(lock_path)
            .unwrap();
        assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
        let input = "Stay visible until saved";
        assert!(!list.commit(Edit::Add(input)));
        assert_eq!(list.issue(), Some(Issue::SaveFailed));
        assert_eq!(list.items().len(), 2);
        assert_eq!(fs::read_to_string(fixture.path()).unwrap(), LEGACY);
        drop(lock);
        assert!(list.commit(Edit::Add(input)));
        assert_eq!(list.issue(), None);
        assert_eq!(list.items()[2].text, input);
    }

    #[test]
    fn clearing_the_last_filtered_page_updates_exact_tasks_instead_of_reusing_stale_rows() {
        use crate::todo_paging::TaskPage;
        let fixture = Fixture::new();
        let all_tasks: Vec<_> = (0..13)
            .map(|n| serde_json::json!({"text": format!("task-{n}"), "done": (1..=5).contains(&n)}))
            .collect();
        fixture.write(&serde_json::json!({"tasks": all_tasks}).to_string());
        let mut list = fixture.open();
        let active: Vec<_> = list
            .items()
            .iter()
            .enumerate()
            .filter_map(|(index, item)| (!item.done).then_some(index))
            .collect();
        let last_result = TaskPage::new(active.len(), 1).range().start;
        assert_eq!(active[last_result], 11);
        let selected = list.select(active[last_result]).unwrap();
        assert!(list.commit(Edit::Toggle(selected)));
        assert!(list.items()[11].done);
        assert!(!list.items()[12].done);
        assert!(!list.commit(Edit::Remove(selected)));
        let current = list.select(12).unwrap();
        assert!(list.commit(Edit::Toggle(current)));
        let remaining = list.items().iter().filter(|item| !item.done).count();
        assert_eq!(TaskPage::new(remaining, 1).index(), 0);
        assert_eq!(fixture.data()["tasks"][12]["done"], true);
    }

    #[test]
    fn oversized_or_empty_draft_keeps_the_previous_list_byte_identical() {
        let fixture = Fixture::new();
        fixture.write(LEGACY);
        let mut list = fixture.open();
        for draft in ["   ".to_owned(), "界".repeat(MAX_TEXT_CHARS + 1)] {
            assert!(!list.commit(Edit::Add(&draft)));
            assert_eq!(list.issue(), Some(Issue::InvalidDraft));
            assert_eq!(fs::read_to_string(fixture.path()).unwrap(), LEGACY);
        }
    }
}
