//! The main window: folder settings at the top, the table of addons in the
//! middle, and the update controls with an activity log at the bottom.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

use eframe::egui::{self, Color32, RichText};
use egui_extras::{Column, TableBuilder};

use enfusion_addon_manager::addon::Addon;
use enfusion_addon_manager::config::Config;
use enfusion_addon_manager::fsutil::{dir_size, human_size};
use enfusion_addon_manager::sync::{self, Pair, Status};

use crate::worker::{self, Action, Job, Outcome, WorkerMessage};

const GREEN: Color32 = Color32::from_rgb(70, 170, 70);
const BLUE: Color32 = Color32::from_rgb(80, 150, 220);
const ORANGE: Color32 = Color32::from_rgb(230, 140, 30);
const RED: Color32 = Color32::from_rgb(220, 70, 70);

/// What a line of the addon table is about.
enum Entry {
    /// An addon of the target, with its source counterpart if any.
    Installed(Pair),
    /// An addon that only the source has.
    NotInstalled(Addon),
}

/// A line of the addon table.
struct Row {
    entry: Entry,
    /// Size of the source version; 0 when there is none.
    size_bytes: u64,
    /// Whether the addon is ticked for update or installation.
    selected: bool,
}

impl Row {
    /// Builds a row, ticked if an update is available.
    fn new(entry: Entry) -> Row {
        let mut row = Row {
            entry,
            size_bytes: 0,
            selected: false,
        };
        if let Some(source) = row.source() {
            row.size_bytes = dir_size(&source.path).unwrap_or(0);
        }
        row.selected = row.has_update();
        row
    }

    /// Returns the installed version of the addon, if any.
    fn target(&self) -> Option<&Addon> {
        match &self.entry {
            Entry::Installed(pair) => Some(&pair.target),
            Entry::NotInstalled(_) => None,
        }
    }

    /// Returns the source version of the addon, if any.
    fn source(&self) -> Option<&Addon> {
        match &self.entry {
            Entry::Installed(pair) => pair.source.as_ref(),
            Entry::NotInstalled(source) => Some(source),
        }
    }

    /// Returns the addon that gives the row its name: the installed version
    /// if there is one, else the source version.
    fn addon(&self) -> &Addon {
        match &self.entry {
            Entry::Installed(pair) => &pair.target,
            Entry::NotInstalled(source) => source,
        }
    }

    /// Returns `true` if the source holds a newer version of the addon.
    fn has_update(&self) -> bool {
        matches!(&self.entry, Entry::Installed(pair) if pair.status == Status::UpdateAvailable)
    }

    /// Returns `true` if the row can be ticked: only addons present in the
    /// source can be updated or installed.
    fn is_selectable(&self) -> bool {
        self.source().is_some()
    }

    /// Returns the update or installation to run if the row is ticked, or
    /// `None` if the addon is not in the source.
    fn job(&self) -> Option<Job> {
        let source = self.source()?.clone();
        let action = match self.target() {
            Some(target) => Action::Update {
                target: target.clone(),
                source,
            },
            None => Action::Install { source },
        };
        Some(Job {
            action,
            size_bytes: self.size_bytes,
        })
    }
}

/// Which rows of the addon table are shown.
struct RowFilter {
    /// Part of a name or GUID; an empty text matches every row.
    text: String,
    show_up_to_date: bool,
    show_not_installed: bool,
}

impl RowFilter {
    /// Returns `true` if `row` must be shown.
    fn accepts(&self, row: &Row) -> bool {
        let entry_shown = match &row.entry {
            Entry::Installed(pair) => self.show_up_to_date || pair.status != Status::UpToDate,
            Entry::NotInstalled(_) => self.show_not_installed,
        };
        let text = self.text.to_lowercase();
        let addon = row.addon();
        entry_shown
            && (addon.name.to_lowercase().contains(&text)
                || addon.guid.to_lowercase().contains(&text))
    }
}

/// An addon whose removal awaits the user's confirmation.
struct PendingRemoval {
    target: Addon,
    /// Whether the source also has the addon, so that it can be installed
    /// again.
    in_source: bool,
}

/// A line of the activity log.
struct LogLine {
    text: String,
    is_error: bool,
}

impl LogLine {
    fn info(text: String) -> LogLine {
        LogLine {
            text,
            is_error: false,
        }
    }

    fn error(text: String) -> LogLine {
        LogLine {
            text,
            is_error: true,
        }
    }
}

/// Progress of the jobs running in the background.
struct RunningJobs {
    receiver: Receiver<WorkerMessage>,
    job_count: usize,
    finished_count: usize,
    failure_count: usize,
    /// Number of bytes to copy; 0 for a removal.
    total_bytes: u64,
    finished_bytes: u64,
    /// Name of the addon being processed.
    current_name: Option<String>,
    /// Whether the other rows must stay ticked as they are once the jobs are
    /// over, instead of being ticked again by default.
    keep_ticks: bool,
}

/// State of the window.
pub struct App {
    config: Config,
    config_path: PathBuf,
    /// Backup folder to reuse when backups are switched back on.
    last_backup_dir: Option<PathBuf>,
    rows: Vec<Row>,
    /// Summary of the last comparison, shown above the table.
    summary: String,
    /// Reason why the folders could not be compared, shown instead of the
    /// table.
    load_error: Option<String>,
    filter: RowFilter,
    /// Whether the dialog that confirms the update is open.
    confirming: bool,
    /// When set, the dialog that confirms this removal is open.
    pending_removal: Option<PendingRemoval>,
    running: Option<RunningJobs>,
    log: Vec<LogLine>,
}

impl App {
    /// Loads the configuration and compares the folders.
    pub fn new() -> App {
        let config_path = Config::default_path().unwrap_or_else(|_| PathBuf::from("config.toml"));
        let mut log = Vec::new();
        let config = match Config::load(&config_path) {
            Ok(config) => config,
            Err(err) => {
                log.push(LogLine::error(format!("{err:#}")));
                Config::default()
            }
        };
        let last_backup_dir = config.backup.clone();

        let mut app = App {
            config,
            config_path,
            last_backup_dir,
            rows: Vec::new(),
            summary: String::new(),
            load_error: None,
            filter: RowFilter {
                text: String::new(),
                show_up_to_date: false,
                show_not_installed: true,
            },
            confirming: false,
            pending_removal: None,
            running: None,
            log,
        };
        app.refresh();
        app
    }

    /// Scans both folders again and rebuilds the table.
    fn refresh(&mut self) {
        self.rows.clear();
        self.summary.clear();
        self.load_error = None;

        let (Some(source_dir), Some(target_dir)) = (&self.config.source, &self.config.target)
        else {
            self.load_error = Some("Choose the source folder and the target folder.".to_string());
            return;
        };
        match sync::compare_dirs(source_dir, target_dir) {
            Ok(comparison) => {
                self.summary = comparison.summary();
                let installed = comparison.pairs.into_iter().map(Entry::Installed);
                let not_installed = comparison
                    .only_in_source
                    .into_iter()
                    .map(Entry::NotInstalled);
                self.rows = installed.chain(not_installed).map(Row::new).collect();
            }
            Err(err) => self.load_error = Some(format!("{err:#}")),
        }
    }

    /// Same as [`App::refresh`], but the rows that are still there stay ticked
    /// or unticked as they were.
    fn refresh_keeping_ticks(&mut self) {
        // Folders identify rows better than GUIDs here: an addon that was just
        // removed comes back as a source folder, hence unticked.
        let ticks: HashMap<PathBuf, bool> = self
            .rows
            .iter()
            .map(|row| (row.addon().path.clone(), row.selected))
            .collect();
        self.refresh();
        for row in &mut self.rows {
            if let Some(&selected) = ticks.get(&row.addon().path) {
                row.selected = selected;
            }
        }
    }

    /// Saves the configuration, reporting a failure in the log.
    fn save_config(&mut self) {
        if let Err(err) = self.config.save(&self.config_path) {
            self.log.push(LogLine::error(format!("{err:#}")));
        }
    }

    /// Turns backups on or off. Turning them on reuses the last backup folder,
    /// or asks for one.
    fn set_backup_enabled(&mut self, enabled: bool) {
        if !enabled {
            self.config.backup = None;
        } else if let Some(dir) = self.last_backup_dir.clone().or_else(|| pick_folder(None)) {
            self.last_backup_dir = Some(dir.clone());
            self.config.backup = Some(dir);
        } else {
            // The folder dialog was cancelled: backups stay off.
            return;
        }
        self.save_config();
    }

    /// Starts updating or installing the ticked addons.
    fn start_update(&mut self, context: &egui::Context) {
        // The worker thread needs its own copy of the addons, since the table
        // keeps being displayed (and rebuilt) while it runs.
        let jobs: Vec<Job> = self
            .rows
            .iter()
            .filter(|row| row.selected)
            .filter_map(Row::job)
            .collect();
        let total_bytes = jobs.iter().map(|job| job.size_bytes).sum();
        self.log.push(LogLine::info(format!(
            "Processing {} addon(s), {} to copy…",
            jobs.len(),
            human_size(total_bytes)
        )));
        self.start_jobs(jobs, false, context);
    }

    /// Starts removing `target`.
    fn start_removal(&mut self, target: Addon, context: &egui::Context) {
        self.log
            .push(LogLine::info(format!("Removing {}…", target.name)));
        let job = Job {
            action: Action::Remove { target },
            size_bytes: 0,
        };
        self.start_jobs(vec![job], true, context);
    }

    /// Runs `jobs` on a background thread. See [`RunningJobs::keep_ticks`].
    fn start_jobs(&mut self, jobs: Vec<Job>, keep_ticks: bool, context: &egui::Context) {
        let Some(target_root) = self.config.target.clone() else {
            return;
        };
        let job_count = jobs.len();
        let total_bytes = jobs.iter().map(|job| job.size_bytes).sum();
        let receiver = worker::spawn(
            jobs,
            target_root,
            self.config.backup_settings(),
            context.clone(),
        );
        self.running = Some(RunningJobs {
            receiver,
            job_count,
            finished_count: 0,
            failure_count: 0,
            total_bytes,
            finished_bytes: 0,
            current_name: None,
            keep_ticks,
        });
    }

    /// Handles the messages sent by the worker thread since the last frame.
    fn poll_worker(&mut self) {
        let Some(running) = &mut self.running else {
            return;
        };
        loop {
            match running.receiver.try_recv() {
                Ok(WorkerMessage::Started { name }) => running.current_name = Some(name),
                Ok(WorkerMessage::Finished {
                    name,
                    done_label,
                    size_bytes,
                    duration,
                    outcome,
                }) => {
                    running.finished_count += 1;
                    running.finished_bytes += size_bytes;
                    let seconds = format!("{:.1}", duration.as_secs_f64());
                    let line = match outcome {
                        Outcome::Done => {
                            LogLine::info(format!("✔ {name}: {done_label} ({seconds} s)"))
                        }
                        Outcome::DoneWithWarning(warning) => LogLine::error(format!(
                            "✔ {name}: {done_label} ({seconds} s), warning: {warning}"
                        )),
                        Outcome::Failed(error) => {
                            running.failure_count += 1;
                            LogLine::error(format!("✖ {name}: {error}"))
                        }
                    };
                    self.log.push(line);
                }
                Err(TryRecvError::Empty) => return,
                // The worker thread has ended and dropped its sender.
                Err(TryRecvError::Disconnected) => break,
            }
        }

        let summary = match running.failure_count {
            0 => LogLine::info(format!("Done: {} addon(s) processed.", running.job_count)),
            failure_count => LogLine::error(format!(
                "Done: {failure_count} of {} addon(s) failed.",
                running.job_count
            )),
        };
        let keep_ticks = running.keep_ticks;
        self.log.push(summary);
        self.running = None;
        if keep_ticks {
            self.refresh_keeping_ticks();
        } else {
            self.refresh();
        }
    }

    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        // Changing folders while an update runs would make no sense.
        ui.add_enabled_ui(self.running.is_none(), |ui| {
            egui::Grid::new("settings")
                .num_columns(3)
                .spacing([10.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Source (game mods)");
                    ui.label(path_text(self.config.source.as_deref()));
                    if ui.button("Browse…").clicked()
                        && let Some(dir) = pick_folder(self.config.source.as_deref())
                    {
                        self.config.source = Some(dir);
                        self.save_config();
                        self.refresh();
                    }
                    ui.end_row();

                    ui.label("Target (Workbench)");
                    ui.label(path_text(self.config.target.as_deref()));
                    if ui.button("Browse…").clicked()
                        && let Some(dir) = pick_folder(self.config.target.as_deref())
                    {
                        self.config.target = Some(dir);
                        self.save_config();
                        self.refresh();
                    }
                    ui.end_row();

                    let mut backup_enabled = self.config.backup.is_some();
                    if ui
                        .checkbox(&mut backup_enabled, "Backup")
                        .on_hover_text("Keep the old version of each updated or removed addon")
                        .changed()
                    {
                        self.set_backup_enabled(backup_enabled);
                    }
                    let backup_text = match &self.config.backup {
                        Some(dir) => RichText::new(dir.display().to_string()),
                        None => {
                            RichText::new("disabled: old versions will be deleted").color(ORANGE)
                        }
                    };
                    ui.label(backup_text);
                    ui.horizontal(|ui| {
                        if ui.button("Browse…").clicked()
                            && let Some(dir) = pick_folder(self.config.backup.as_deref())
                        {
                            self.last_backup_dir = Some(dir.clone());
                            self.config.backup = Some(dir);
                            self.save_config();
                        }
                        ui.label("Versions kept");
                        let keep =
                            egui::DragValue::new(&mut self.config.keep_backups).range(0..=99);
                        if ui
                            .add_enabled(self.config.backup.is_some(), keep)
                            .on_hover_text(
                                "Number of backed-up versions to keep per addon (0 = all)",
                            )
                            .changed()
                        {
                            self.save_config();
                        }
                    });
                    ui.end_row();
                });
        });
        ui.add_space(6.0);
    }

    fn table_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Filter");
            ui.add(
                egui::TextEdit::singleline(&mut self.filter.text)
                    .hint_text("name or GUID")
                    .desired_width(220.0),
            );
            ui.checkbox(&mut self.filter.show_up_to_date, "Show up-to-date addons");
            ui.checkbox(
                &mut self.filter.show_not_installed,
                "Show addons not installed",
            );
            let refresh_button = egui::Button::new("Refresh");
            if ui
                .add_enabled(self.running.is_none(), refresh_button)
                .clicked()
            {
                self.refresh();
            }
        });

        if let Some(error) = &self.load_error {
            ui.add_space(12.0);
            ui.label(RichText::new(error).color(RED));
            return;
        }
        ui.label(RichText::new(&self.summary).weak());
        ui.separator();
        self.addon_table(ui);
    }

    fn addon_table(&mut self, ui: &mut egui::Ui) {
        let filter = &self.filter;
        let editable = self.running.is_none();

        if !self.rows.iter().any(|row| filter.accepts(row)) {
            let message = if self.rows.is_empty() {
                "No addons in the source and target folders."
            } else if !filter.text.is_empty() {
                "No addon matches the filter."
            } else {
                "All installed addons are up to date."
            };
            ui.add_space(12.0);
            ui.label(message);
            return;
        }

        let visible_rows = self.rows.iter_mut().filter(|row| filter.accepts(row));
        let mut removal_request = None;

        TableBuilder::new(ui)
            .striped(true)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::exact(24.0))
            .column(Column::remainder().at_least(220.0).clip(true))
            .column(Column::auto().at_least(130.0))
            .column(Column::auto().at_least(80.0))
            .column(Column::auto().at_least(80.0))
            .column(Column::auto().at_least(70.0))
            .column(Column::auto().at_least(60.0))
            .header(22.0, |mut header| {
                for title in ["", "Addon", "Status", "Target", "Source", "Size", ""] {
                    header.col(|ui| {
                        ui.strong(title);
                    });
                }
            })
            .body(|mut body| {
                for row in visible_rows {
                    body.row(22.0, |mut table_row| {
                        table_row.col(|ui| {
                            // Read before `row.selected` is lent to the checkbox.
                            let enabled = editable && row.is_selectable();
                            let checkbox = egui::Checkbox::without_text(&mut row.selected);
                            ui.add_enabled(enabled, checkbox);
                        });
                        table_row.col(|ui| {
                            let addon = row.addon();
                            ui.label(addon.name.as_str())
                                .on_hover_text(format!("{}\nGUID {}", addon.dir_name, addon.guid));
                        });
                        table_row.col(|ui| {
                            ui.label(status_text(&row.entry));
                        });
                        table_row.col(|ui| {
                            ui.label(row.target().map_or("-", version_text));
                        });
                        table_row.col(|ui| {
                            ui.label(row.source().map_or("-", version_text));
                        });
                        table_row.col(|ui| {
                            if row.is_selectable() {
                                ui.label(human_size(row.size_bytes));
                            }
                        });
                        table_row.col(|ui| {
                            let Some(target) = row.target() else {
                                return;
                            };
                            let remove_button = egui::Button::new("Remove…").small();
                            if ui
                                .add_enabled(editable, remove_button)
                                .on_hover_text("Remove this addon from the target folder")
                                .clicked()
                            {
                                removal_request = Some(PendingRemoval {
                                    target: target.clone(),
                                    in_source: row.source().is_some(),
                                });
                            }
                        });
                    });
                }
            });

        if removal_request.is_some() {
            self.pending_removal = removal_request;
        }
    }

    fn actions_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        if let Some(running) = &self.running {
            ui.horizontal(|ui| {
                ui.spinner();
                let position = (running.finished_count + 1).min(running.job_count);
                let current_name = running.current_name.as_deref().unwrap_or("");
                ui.label(format!(
                    "{position} / {}: {current_name}",
                    running.job_count
                ));
            });
            if running.total_bytes > 0 {
                let progress = running.finished_bytes as f32 / running.total_bytes as f32;
                ui.add(egui::ProgressBar::new(progress).show_percentage());
            }
        } else {
            let selected_rows = self
                .rows
                .iter()
                .filter(|row| row.selected && row.is_selectable());
            let selected_count = selected_rows.clone().count();
            let selected_bytes: u64 = selected_rows.clone().map(|row| row.size_bytes).sum();
            let action_label = action_label(selected_rows);

            ui.horizontal(|ui| {
                if ui.button("Select updates").clicked() {
                    for row in &mut self.rows {
                        row.selected = row.has_update();
                    }
                }
                if ui.button("Deselect all").clicked() {
                    for row in &mut self.rows {
                        row.selected = false;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let update_button = egui::Button::new(
                        RichText::new(format!("{action_label} ({selected_count})")).strong(),
                    );
                    if ui.add_enabled(selected_count > 0, update_button).clicked() {
                        self.confirming = true;
                    }
                    ui.label(format!(
                        "{selected_count} selected, {}",
                        human_size(selected_bytes)
                    ));
                });
            });
        }

        if !self.log.is_empty() {
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(120.0)
                .auto_shrink([false, true])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for line in &self.log {
                        let text = RichText::new(&line.text);
                        ui.label(if line.is_error { text.color(RED) } else { text });
                    }
                });
        }
        ui.add_space(6.0);
    }

    fn confirmation_ui(&mut self, context: &egui::Context) {
        let selected: Vec<&Row> = self
            .rows
            .iter()
            .filter(|row| row.selected && row.is_selectable())
            .collect();
        let total_bytes: u64 = selected.iter().map(|row| row.size_bytes).sum();
        let action_label = action_label(selected.iter().copied());
        let replaces_versions = selected.iter().any(|row| row.target().is_some());

        let mut start_requested = false;
        let mut cancel_requested = false;
        let modal = egui::Modal::new(egui::Id::unique("confirm_update")).show(context, |ui| {
            ui.heading(format!("{action_label} {} addon(s)?", selected.len()));
            ui.label(format!("{} to copy.", human_size(total_bytes)));
            if replaces_versions {
                if let Some(dir) = &self.config.backup {
                    ui.label(format!(
                        "Old versions will be backed up to {}.",
                        dir.display()
                    ));
                } else {
                    ui.label(
                        RichText::new("No backup: old versions will be deleted.").color(ORANGE),
                    );
                }
            }
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(260.0)
                .show(ui, |ui| {
                    for row in &selected {
                        ui.label(format!(
                            "{}   {} → {}",
                            row.addon().name,
                            row.target().map_or("not installed", version_text),
                            row.source().map_or("-", version_text)
                        ));
                    }
                });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button(RichText::new(action_label).strong()).clicked() {
                    start_requested = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel_requested = true;
                }
            });
        });

        if cancel_requested || modal.should_close() {
            self.confirming = false;
        }
        if start_requested {
            self.confirming = false;
            self.start_update(context);
        }
    }

    fn removal_ui(&mut self, context: &egui::Context) {
        let Some(removal) = &self.pending_removal else {
            return;
        };
        let target = &removal.target;

        let mut remove_requested = false;
        let mut cancel_requested = false;
        let modal = egui::Modal::new(egui::Id::unique("confirm_removal")).show(context, |ui| {
            ui.heading(format!("Remove {}?", target.name));
            ui.label(format!(
                "Version {}, folder {}",
                version_text(target),
                target.dir_name
            ));
            if let Some(dir) = &self.config.backup {
                ui.label(format!("It will be backed up to {}.", dir.display()));
            } else {
                ui.label(RichText::new("No backup: it will be deleted.").color(ORANGE));
            }
            if !removal.in_source {
                ui.label(
                    RichText::new("It is not in the source folder: it cannot be reinstalled here.")
                        .color(ORANGE),
                );
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button(RichText::new("Remove").strong()).clicked() {
                    remove_requested = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel_requested = true;
                }
            });
        });

        if remove_requested {
            let target = target.clone();
            self.pending_removal = None;
            self.start_removal(target, context);
        } else if cancel_requested || modal.should_close() {
            self.pending_removal = None;
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_worker();

        // Closing the window in the middle of a copy would interrupt it.
        if self.running.is_some() && context.input(|input| input.viewport().close_requested()) {
            context.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.log.push(LogLine::error(
                "Addons are being processed: wait for the end before closing.".to_string(),
            ));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::Panel::top("settings").show(ui, |ui| self.settings_ui(ui));
        egui::Panel::bottom("actions").show(ui, |ui| self.actions_ui(ui));
        egui::CentralPanel::default().show(ui, |ui| self.table_ui(ui));
        if self.confirming {
            self.confirmation_ui(ui.ctx());
        }
        self.removal_ui(ui.ctx());
    }
}

/// Opens the Windows folder picker, starting from `current` if given.
fn pick_folder(current: Option<&Path>) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new();
    if let Some(dir) = current {
        dialog = dialog.set_directory(dir);
    }
    dialog.pick_folder()
}

/// Returns the text shown for an optional folder.
fn path_text(dir: Option<&Path>) -> RichText {
    match dir {
        Some(dir) => RichText::new(dir.display().to_string()),
        None => RichText::new("(not set)").color(ORANGE),
    }
}

/// Returns the colored label of the status of an addon.
fn status_text(entry: &Entry) -> RichText {
    let Entry::Installed(pair) = entry else {
        return RichText::new("not installed").color(BLUE);
    };
    let color = match pair.status {
        Status::UpdateAvailable => GREEN,
        Status::SourceOlder | Status::Unknown => ORANGE,
        Status::MissingInSource | Status::UpToDate => Color32::GRAY,
    };
    RichText::new(pair.status.label()).color(color)
}

/// Returns the verb that describes what will happen to the ticked rows.
fn action_label<'a>(selected_rows: impl Iterator<Item = &'a Row>) -> &'static str {
    let mut has_update = false;
    let mut has_install = false;
    for row in selected_rows {
        match row.entry {
            Entry::Installed(_) => has_update = true,
            Entry::NotInstalled(_) => has_install = true,
        }
    }
    match (has_update, has_install) {
        (true, true) => "Update and install",
        (false, true) => "Install",
        (_, false) => "Update",
    }
}

/// Returns the version of `addon`, or `?` if it is unknown.
fn version_text(addon: &Addon) -> &str {
    addon.version.as_deref().unwrap_or("?")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Creates a fake addon `<root>/<name>_<guid>` at `version`.
    fn create_addon(root: &Path, name: &str, guid: &str, version: &str) {
        let addon_dir = root.join(format!("{name}_{guid}"));
        fs::create_dir_all(&addon_dir).unwrap();
        let json =
            format!(r#"{{"id":"{guid}","name":"{name}","revision":{{"version":"{version}"}}}}"#);
        fs::write(addon_dir.join("ServerData.json"), json).unwrap();
    }

    /// Returns a window state that compares `root/source` with `root/target`.
    fn create_app(root: &Path) -> App {
        let mut app = App {
            config: Config {
                source: Some(root.join("source")),
                target: Some(root.join("target")),
                ..Config::default()
            },
            config_path: root.join("config.toml"),
            last_backup_dir: None,
            rows: Vec::new(),
            summary: String::new(),
            load_error: None,
            filter: RowFilter {
                text: String::new(),
                show_up_to_date: false,
                show_not_installed: true,
            },
            confirming: false,
            pending_removal: None,
            running: None,
            log: Vec::new(),
        };
        app.refresh();
        app
    }

    /// Handles the messages of the worker thread until it ends.
    fn wait_for_worker(app: &mut App) {
        while app.running.is_some() {
            app.poll_worker();
            std::thread::yield_now();
        }
    }

    /// Returns the name of each row, whether the addon is installed and
    /// whether the row is ticked.
    fn row_states(app: &App) -> Vec<(&str, bool, bool)> {
        app.rows
            .iter()
            .map(|row| {
                (
                    row.addon().name.as_str(),
                    row.target().is_some(),
                    row.selected,
                )
            })
            .collect()
    }

    #[test]
    fn removal_keeps_the_ticks_of_the_other_rows() {
        let temp_dir = tempfile::tempdir().unwrap();
        let source_root = temp_dir.path().join("source");
        let target_root = temp_dir.path().join("target");
        for (name, guid) in [("A", "01"), ("B", "02")] {
            create_addon(&source_root, name, guid, "1.1");
            create_addon(&target_root, name, guid, "1.0");
        }
        create_addon(&source_root, "C", "03", "1.0");
        let mut app = create_app(temp_dir.path());
        // Only the available updates are ticked by default.
        assert_eq!(
            row_states(&app),
            [("A", true, true), ("B", true, true), ("C", false, false)]
        );

        // Untick B, tick C, then remove A.
        app.rows[1].selected = false;
        app.rows[2].selected = true;
        let removed = app.rows[0].target().unwrap().clone();
        app.start_removal(removed, &egui::Context::default());
        wait_for_worker(&mut app);

        // A is not ticked, or the next update would install it again.
        assert_eq!(
            row_states(&app),
            [("B", true, false), ("A", false, false), ("C", false, true)]
        );

        app.start_update(&egui::Context::default());
        wait_for_worker(&mut app);

        assert!(target_root.join("C_03").exists());
        assert!(!target_root.join("A_01").exists());
    }
}
