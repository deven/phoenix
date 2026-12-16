// -*- Rust -*-
//
// List of the running tasks, to find out what the server is doing, or what it is waiting for.
//
// Functions are in it if they have the "framed" attribute.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use std::collections::BTreeMap;

// Get a list of all tasks.  This doesn't wait for those which are running just now, which are marked as "[POLLING]".
pub fn task_list() -> String {
    format_tasks(&async_backtrace::taskdump_tree(false))
}

// Format a dump of the tasks: a tree for each, with the function the task was started with and those it is waiting in.  Tasks
// which are waiting in the same place are only counted.
fn format_tasks(dump: &str) -> String {
    // (The trees are drawn with characters which aren't in ISO Latin-1.)
    let dump = dump.replace("\u{2514}\u{257c}", "`-").replace("\u{251c}\u{257c}", "|-").replace("\u{257c} ", "").replace('\u{2502}', "|");
    let dump = dump.replace("::{{closure}}", "").replace(concat!(env!("CARGO_CRATE_NAME"), "::"), "");

    let mut tasks: BTreeMap<String, usize> = BTreeMap::new();
    let mut task = String::new();
    for line in dump.lines() {
        // (The lines of a tree are indented, except the first.)
        if !line.starts_with([' ', '`', '|']) && !task.is_empty() {
            *tasks.entry(std::mem::take(&mut task)).or_default() += 1;
        }
        task.push_str(if task.is_empty() { "" } else { "\n      " });
        task.push_str(line);
    }
    if !task.is_empty() {
        *tasks.entry(task).or_default() += 1;
    }

    let total: usize = tasks.values().sum();
    let s = if total == 1 { "" } else { "s" };
    let list: String = tasks.iter().map(|(task, count)| format!("{count:>5} {task}\n")).collect();
    format!("{total} task{s}:\n\n{list}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_tasks() {
        let dump = "\u{257c} phoenix_cmc::editor::Editor::run::{{closure}} at src/editor.rs:1:5\n\
                    \u{257c} phoenix_cmc::session::SessionObj::run::{{closure}} at src/session.rs:2:5\n  \
                    \u{2514}\u{257c} phoenix_cmc::session::Session::close::{{closure}} at src/session.rs:3:5\n\
                    \u{257c} phoenix_cmc::editor::Editor::run::{{closure}} at src/editor.rs:1:5\n";
        assert_eq!(
            format_tasks(dump),
            "3 tasks:\n\n    2 editor::Editor::run at src/editor.rs:1:5\n    \
             1 session::SessionObj::run at src/session.rs:2:5\n        `- session::Session::close at src/session.rs:3:5\n"
        );
        assert_eq!(format_tasks(""), "0 tasks:\n\n");
    }

    // The tasks which are waiting are listed, with the functions they are waiting in.
    #[tokio::test]
    async fn test_task_list() {
        #[async_backtrace::framed]
        async fn outer(rx: tokio::sync::oneshot::Receiver<()>) {
            inner(rx).await;
        }
        #[async_backtrace::framed]
        async fn inner(rx: tokio::sync::oneshot::Receiver<()>) {
            let _ = rx.await;
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(outer(rx));
        let start = std::time::Instant::now();
        while !task_list().contains("`- tasks::tests::test_task_list::inner at src/tasks.rs") {
            assert!(start.elapsed().as_secs() < 10, "{}", task_list());
            tokio::task::yield_now().await;
        }
        tx.send(()).unwrap();
        task.await.unwrap();
        assert!(!task_list().contains("test_task_list::outer"));
    }
}
