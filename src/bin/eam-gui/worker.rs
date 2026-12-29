//! Background thread that updates, installs and removes addons, so that the
//! window keeps responding during long copies.
//!
//! The thread reports its progress through a channel: the window reads the
//! messages at each frame. The channel is closed when the thread ends.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use eframe::egui;
use enfusion_addon_manager::addon::Addon;
use enfusion_addon_manager::sync::{self, Backup};

/// What to do with an addon.
pub enum Action {
    /// Replace the installed version with the one of the source.
    Update { target: Addon, source: Addon },
    /// Copy an addon that only the source has.
    Install { source: Addon },
    /// Remove an addon from the target.
    Remove { target: Addon },
}

impl Action {
    /// Returns the name of the addon, as shown to the user.
    fn addon_name(&self) -> &str {
        match self {
            Action::Update { target, .. } | Action::Remove { target } => &target.name,
            Action::Install { source } => &source.name,
        }
    }

    /// Returns the word that describes the action once it is done.
    fn done_label(&self) -> &'static str {
        match self {
            Action::Update { .. } => "updated",
            Action::Install { .. } => "installed",
            Action::Remove { .. } => "removed",
        }
    }

    /// Performs the action. Returns a warning if it is done, but the old
    /// version could not be backed up or deleted.
    ///
    /// # Errors
    ///
    /// Returns an error if the action failed. Nothing has changed then.
    fn run(&self, target_root: &Path, backup: Option<&Backup>) -> Result<Option<String>> {
        match self {
            Action::Update { target, source } => {
                sync::update_addon(target, source, target_root, backup)
            }
            Action::Install { source } => sync::install_addon(source, target_root).map(|()| None),
            Action::Remove { target } => sync::remove_addon(target, target_root, backup),
        }
    }
}

/// One addon to process.
pub struct Job {
    pub action: Action,
    /// Number of bytes to copy from the source, used for the progress bar.
    pub size_bytes: u64,
}

/// What happened to one addon.
pub enum Outcome {
    /// The action succeeded.
    Done,
    /// The action succeeded, but the old version could not be backed up or
    /// deleted.
    DoneWithWarning(String),
    /// Nothing changed.
    Failed(String),
}

/// A message sent by the worker thread to the window.
pub enum WorkerMessage {
    /// The processing of an addon has started.
    Started { name: String },
    /// The processing of an addon is over.
    Finished {
        name: String,
        /// Describes a successful action, for example `updated`.
        done_label: &'static str,
        size_bytes: u64,
        duration: Duration,
        outcome: Outcome,
    },
}

/// Starts a thread that runs each job in turn, and returns the receiving
/// end of the channel on which it reports its progress.
///
/// `context` is used to wake the window up after each message, since egui
/// only repaints when something happens.
pub fn spawn(
    jobs: Vec<Job>,
    target_root: PathBuf,
    backup: Option<Backup>,
    context: egui::Context,
) -> Receiver<WorkerMessage> {
    let (sender, receiver) = mpsc::channel();
    // `move` hands the jobs, paths and sender over to the new thread, which
    // may outlive this function.
    thread::spawn(move || run(jobs, &target_root, backup.as_ref(), &sender, &context));
    receiver
}

/// Runs each job in turn, on the worker thread.
fn run(
    jobs: Vec<Job>,
    target_root: &Path,
    backup: Option<&Backup>,
    sender: &Sender<WorkerMessage>,
    context: &egui::Context,
) {
    for job in jobs {
        let name = job.action.addon_name().to_string();
        let started = WorkerMessage::Started { name: name.clone() };
        if !notify(sender, context, started) {
            return;
        }

        let started_at = Instant::now();
        let outcome = match job.action.run(target_root, backup) {
            Ok(None) => Outcome::Done,
            Ok(Some(warning)) => Outcome::DoneWithWarning(warning),
            Err(err) => Outcome::Failed(format!("{err:#}")),
        };
        let finished = WorkerMessage::Finished {
            name,
            done_label: job.action.done_label(),
            size_bytes: job.size_bytes,
            duration: started_at.elapsed(),
            outcome,
        };
        if !notify(sender, context, finished) {
            return;
        }
    }
}

/// Sends `message` to the window and wakes it up.
///
/// Returns `false` if the window is gone, in which case there is no point in
/// going on.
fn notify(sender: &Sender<WorkerMessage>, context: &egui::Context, message: WorkerMessage) -> bool {
    let delivered = sender.send(message).is_ok();
    context.request_repaint();
    delivered
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Creates an addon folder `<name>_AA` holding a single `<marker>.txt`
    /// file.
    fn create_addon(root: &Path, name: &str, marker: &str) -> Addon {
        let dir_name = format!("{name}_AA");
        let path = root.join(&dir_name);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join(format!("{marker}.txt")), marker).unwrap();
        Addon {
            dir_name,
            path,
            guid: "AA".to_string(),
            name: name.to_string(),
            version: Some(marker.to_string()),
        }
    }

    #[test]
    fn worker_reports_each_step_then_closes_the_channel() {
        let temp_dir = tempfile::tempdir().unwrap();
        let source_root = temp_dir.path().join("source");
        let target_root = temp_dir.path().join("target");
        let job = Job {
            action: Action::Update {
                target: create_addon(&target_root, "Foo", "old"),
                source: create_addon(&source_root, "Foo", "new"),
            },
            size_bytes: 3,
        };

        let receiver = spawn(
            vec![job],
            target_root.clone(),
            None,
            egui::Context::default(),
        );
        // Iterating over a receiver blocks until the next message, and stops
        // once the worker thread has dropped its sender.
        let messages: Vec<WorkerMessage> = receiver.iter().collect();

        assert_eq!(messages.len(), 2);
        assert!(matches!(&messages[0], WorkerMessage::Started { name } if name == "Foo"));
        assert!(matches!(
            &messages[1],
            WorkerMessage::Finished {
                done_label: "updated",
                outcome: Outcome::Done,
                ..
            }
        ));
        assert!(target_root.join("Foo_AA").join("new.txt").exists());
    }

    #[test]
    fn worker_installs_and_removes() {
        let temp_dir = tempfile::tempdir().unwrap();
        let source_root = temp_dir.path().join("source");
        let target_root = temp_dir.path().join("target");
        let removed = create_addon(&target_root, "Old", "old");
        let installed = create_addon(&source_root, "New", "new");
        let jobs = vec![
            Job {
                action: Action::Remove { target: removed },
                size_bytes: 0,
            },
            Job {
                action: Action::Install { source: installed },
                size_bytes: 3,
            },
        ];

        let receiver = spawn(jobs, target_root.clone(), None, egui::Context::default());
        let done_labels: Vec<&str> = receiver
            .iter()
            .filter_map(|message| match message {
                WorkerMessage::Finished {
                    done_label,
                    outcome: Outcome::Done,
                    ..
                } => Some(done_label),
                _ => None,
            })
            .collect();

        assert_eq!(done_labels, ["removed", "installed"]);
        assert!(!target_root.join("Old_AA").exists());
        assert!(target_root.join("New_AA").join("new.txt").exists());
    }
}
