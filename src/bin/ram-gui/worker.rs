//! Background thread that applies the updates, so that the window keeps
//! responding during long copies.
//!
//! The thread reports its progress through a channel: the window reads the
//! messages at each frame. The channel is closed when the thread ends.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;
use enfusion_addon_manager::addon::Addon;
use enfusion_addon_manager::sync::{self, Backup};

/// One addon to update.
pub struct Job {
    pub target: Addon,
    pub source: Addon,
    /// Size of the source version, used for the progress bar.
    pub size_bytes: u64,
}

/// What happened to one addon.
pub enum Outcome {
    /// The new version is in place.
    Updated,
    /// The new version is in place, but the old one could not be backed up or
    /// deleted.
    UpdatedWithWarning(String),
    /// Nothing changed.
    Failed(String),
}

/// A message sent by the worker thread to the window.
pub enum WorkerMessage {
    /// The update of an addon has started.
    Started { name: String },
    /// The update of an addon is over.
    Finished {
        name: String,
        size_bytes: u64,
        duration: Duration,
        outcome: Outcome,
    },
}

/// Starts a thread that updates each job in turn, and returns the receiving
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

/// Updates each job in turn. Runs on the worker thread.
fn run(
    jobs: Vec<Job>,
    target_root: &Path,
    backup: Option<&Backup>,
    sender: &Sender<WorkerMessage>,
    context: &egui::Context,
) {
    for job in jobs {
        let started = WorkerMessage::Started {
            name: job.target.name.clone(),
        };
        if !notify(sender, context, started) {
            return;
        }

        let started_at = Instant::now();
        let outcome = match sync::update_addon(&job.target, &job.source, target_root, backup) {
            Ok(None) => Outcome::Updated,
            Ok(Some(warning)) => Outcome::UpdatedWithWarning(warning),
            Err(err) => Outcome::Failed(format!("{err:#}")),
        };
        let finished = WorkerMessage::Finished {
            name: job.target.name,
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

    /// Creates an addon folder holding a single `<marker>.txt` file.
    fn create_addon(root: &Path, marker: &str) -> Addon {
        let path = root.join("Foo_AA");
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join(format!("{marker}.txt")), marker).unwrap();
        Addon {
            dir_name: "Foo_AA".to_string(),
            path,
            guid: "AA".to_string(),
            name: "Foo".to_string(),
            version: Some(marker.to_string()),
        }
    }

    #[test]
    fn worker_reports_each_step_then_closes_the_channel() {
        let temp_dir = tempfile::tempdir().unwrap();
        let source_root = temp_dir.path().join("source");
        let target_root = temp_dir.path().join("target");
        let job = Job {
            target: create_addon(&target_root, "old"),
            source: create_addon(&source_root, "new"),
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
                outcome: Outcome::Updated,
                ..
            }
        ));
        assert!(target_root.join("Foo_AA").join("new.txt").exists());
    }
}
