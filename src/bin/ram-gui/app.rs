//! The main window: folder settings at the top, the table of addons in the
//! middle, and the update controls with an activity log at the bottom.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

use eframe::egui::{self, Color32, RichText};
use egui_extras::{Column, TableBuilder};

use enfusion_addon_manager::addon::Addon;
use enfusion_addon_manager::config::Config;
use enfusion_addon_manager::fsutil::{dir_size, human_size};
use enfusion_addon_manager::sync::{self, Pair, Status};

use crate::worker::{self, Job, Outcome, WorkerMessage};

const GREEN: Color32 = Color32::from_rgb(70, 170, 70);
const ORANGE: Color32 = Color32::from_rgb(230, 140, 30);
const RED: Color32 = Color32::from_rgb(220, 70, 70);

/// A line of the addon table.
struct Row {
    target: Addon,
    source: Option<Addon>,
    status: Status,
    /// Size of the source version; 0 when there is none.
    size_bytes: u64,
    /// Whether the addon is ticked for update.
    selected: bool,
}

impl Row {
    /// Builds a row from a pair, ticked if an update is available.
    fn from_pair(pair: Pair) -> Row {
        let size_bytes = match &pair.source {
            Some(source) => dir_size(&source.path).unwrap_or(0),
            None => 0,
        };
        let selected = pair.status == Status::UpdateAvailable;
        Row {
            target: pair.target,
            source: pair.source,
            status: pair.status,
            size_bytes,
            selected,
        }
    }

    /// Returns `true` if the row can be ticked: only addons present in the
    /// source can be updated.
    fn is_selectable(&self) -> bool {
        self.source.is_some()
    }

    /// Returns `true` if the row passes the table filters. `filter` must be in
    /// lower case; an empty filter matches every row.
    fn is_visible(&self, filter: &str, show_up_to_date: bool) -> bool {
        let status_shown = show_up_to_date || self.status != Status::UpToDate;
        let filter_matches = self.target.name.to_lowercase().contains(filter)
            || self.target.guid.to_lowercase().contains(filter);
        status_shown && filter_matches
    }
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

/// Progress of the update running in the background.
struct RunningUpdate {
    receiver: Receiver<WorkerMessage>,
    job_count: usize,
    finished_count: usize,
    failure_count: usize,
    total_bytes: u64,
    finished_bytes: u64,
    /// Name of the addon being updated.
    current_name: Option<String>,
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
    filter: String,
    show_up_to_date: bool,
    /// Whether the confirmation dialog is open.
    confirming: bool,
    running: Option<RunningUpdate>,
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
            filter: String::new(),
            show_up_to_date: false,
            confirming: false,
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
            self.load_error = Some("Choisissez le dossier source et le dossier cible.".to_string());
            return;
        };
        match sync::compare_dirs(source_dir, target_dir) {
            Ok(comparison) => {
                self.summary = comparison.summary();
                self.rows = comparison.pairs.into_iter().map(Row::from_pair).collect();
            }
            Err(err) => self.load_error = Some(format!("{err:#}")),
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

    /// Starts updating the ticked addons on a background thread.
    fn start_update(&mut self, context: &egui::Context) {
        let Some(target_root) = self.config.target.clone() else {
            return;
        };
        // The worker thread needs its own copy of the addons, since the table
        // keeps being displayed (and rebuilt) while it runs.
        let jobs: Vec<Job> = self
            .rows
            .iter()
            .filter(|row| row.selected)
            .filter_map(|row| {
                let source = row.source.clone()?;
                Some(Job {
                    target: row.target.clone(),
                    source,
                    size_bytes: row.size_bytes,
                })
            })
            .collect();
        let job_count = jobs.len();
        let total_bytes = jobs.iter().map(|job| job.size_bytes).sum();

        self.log.push(LogLine::info(format!(
            "Mise à jour de {job_count} addon(s), {} à copier…",
            human_size(total_bytes)
        )));
        let receiver = worker::spawn(
            jobs,
            target_root,
            self.config.backup_settings(),
            context.clone(),
        );
        self.running = Some(RunningUpdate {
            receiver,
            job_count,
            finished_count: 0,
            failure_count: 0,
            total_bytes,
            finished_bytes: 0,
            current_name: None,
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
                    size_bytes,
                    duration,
                    outcome,
                }) => {
                    running.finished_count += 1;
                    running.finished_bytes += size_bytes;
                    let seconds = format!("{:.1}", duration.as_secs_f64()).replace('.', ",");
                    let line = match outcome {
                        Outcome::Updated => LogLine::info(format!("✔ {name} ({seconds} s)")),
                        Outcome::UpdatedWithWarning(warning) => {
                            LogLine::error(format!("✔ {name} ({seconds} s), attention : {warning}"))
                        }
                        Outcome::Failed(error) => {
                            running.failure_count += 1;
                            LogLine::error(format!("✖ {name} : {error}"))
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
            0 => LogLine::info(format!(
                "Terminé : {} addon(s) mis à jour.",
                running.job_count
            )),
            failure_count => LogLine::error(format!(
                "Terminé : {failure_count} échec(s) sur {} addon(s).",
                running.job_count
            )),
        };
        self.log.push(summary);
        self.running = None;
        self.refresh();
    }

    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        // Changing folders while an update runs would make no sense.
        ui.add_enabled_ui(self.running.is_none(), |ui| {
            egui::Grid::new("settings")
                .num_columns(3)
                .spacing([10.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Source (mods du jeu)");
                    ui.label(path_text(self.config.source.as_deref()));
                    if ui.button("Choisir…").clicked()
                        && let Some(dir) = pick_folder(self.config.source.as_deref())
                    {
                        self.config.source = Some(dir);
                        self.save_config();
                        self.refresh();
                    }
                    ui.end_row();

                    ui.label("Cible (Workbench)");
                    ui.label(path_text(self.config.target.as_deref()));
                    if ui.button("Choisir…").clicked()
                        && let Some(dir) = pick_folder(self.config.target.as_deref())
                    {
                        self.config.target = Some(dir);
                        self.save_config();
                        self.refresh();
                    }
                    ui.end_row();

                    let mut backup_enabled = self.config.backup.is_some();
                    if ui
                        .checkbox(&mut backup_enabled, "Sauvegarde")
                        .on_hover_text("Ranger l'ancienne version de chaque addon mis à jour")
                        .changed()
                    {
                        self.set_backup_enabled(backup_enabled);
                    }
                    let backup_text = match &self.config.backup {
                        Some(dir) => RichText::new(dir.display().to_string()),
                        None => {
                            RichText::new("désactivée : les anciennes versions seront supprimées")
                                .color(ORANGE)
                        }
                    };
                    ui.label(backup_text);
                    ui.horizontal(|ui| {
                        if ui.button("Choisir…").clicked()
                            && let Some(dir) = pick_folder(self.config.backup.as_deref())
                        {
                            self.last_backup_dir = Some(dir.clone());
                            self.config.backup = Some(dir);
                            self.save_config();
                        }
                        ui.label("Versions gardées");
                        let keep =
                            egui::DragValue::new(&mut self.config.keep_backups).range(0..=99);
                        if ui
                            .add_enabled(self.config.backup.is_some(), keep)
                            .on_hover_text("Nombre de versions sauvegardées par addon (0 = toutes)")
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
            ui.label("Filtre");
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("nom ou GUID")
                    .desired_width(220.0),
            );
            ui.checkbox(&mut self.show_up_to_date, "Afficher les addons à jour");
            let refresh_button = egui::Button::new("Actualiser");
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
        let filter = self.filter.to_lowercase();
        let show_up_to_date = self.show_up_to_date;
        let editable = self.running.is_none();

        if !self
            .rows
            .iter()
            .any(|row| row.is_visible(&filter, show_up_to_date))
        {
            let message = if self.rows.is_empty() {
                "Aucun addon dans le dossier cible."
            } else if !filter.is_empty() {
                "Aucun addon ne correspond au filtre."
            } else {
                "Tous les addons sont à jour."
            };
            ui.add_space(12.0);
            ui.label(message);
            return;
        }

        let visible_rows = self
            .rows
            .iter_mut()
            .filter(|row| row.is_visible(&filter, show_up_to_date));

        TableBuilder::new(ui)
            .striped(true)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::exact(24.0))
            .column(Column::remainder().at_least(220.0).clip(true))
            .column(Column::auto().at_least(130.0))
            .column(Column::auto().at_least(80.0))
            .column(Column::auto().at_least(80.0))
            .column(Column::auto().at_least(70.0))
            .header(22.0, |mut header| {
                for title in ["", "Addon", "État", "Cible", "Source", "Taille"] {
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
                            ui.label(row.target.name.as_str()).on_hover_text(format!(
                                "{}\nGUID {}",
                                row.target.dir_name, row.target.guid
                            ));
                        });
                        table_row.col(|ui| {
                            ui.label(status_text(row.status));
                        });
                        table_row.col(|ui| {
                            ui.label(version_text(&row.target));
                        });
                        table_row.col(|ui| {
                            ui.label(row.source.as_ref().map_or("-", version_text));
                        });
                        table_row.col(|ui| {
                            if row.is_selectable() {
                                ui.label(human_size(row.size_bytes));
                            }
                        });
                    });
                }
            });
    }

    fn actions_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        if let Some(running) = &self.running {
            let progress = if running.total_bytes == 0 {
                0.0
            } else {
                running.finished_bytes as f32 / running.total_bytes as f32
            };
            ui.horizontal(|ui| {
                ui.spinner();
                let position = (running.finished_count + 1).min(running.job_count);
                let current_name = running.current_name.as_deref().unwrap_or("");
                ui.label(format!(
                    "{position} / {} : {current_name}",
                    running.job_count
                ));
            });
            ui.add(egui::ProgressBar::new(progress).show_percentage());
        } else {
            let selected_rows = self
                .rows
                .iter()
                .filter(|row| row.selected && row.is_selectable());
            let selected_count = selected_rows.clone().count();
            let selected_bytes: u64 = selected_rows.map(|row| row.size_bytes).sum();

            ui.horizontal(|ui| {
                if ui.button("Cocher les mises à jour").clicked() {
                    for row in &mut self.rows {
                        row.selected = row.status == Status::UpdateAvailable;
                    }
                }
                if ui.button("Tout décocher").clicked() {
                    for row in &mut self.rows {
                        row.selected = false;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let update_button = egui::Button::new(
                        RichText::new(format!("Mettre à jour ({selected_count})")).strong(),
                    );
                    if ui.add_enabled(selected_count > 0, update_button).clicked() {
                        self.confirming = true;
                    }
                    ui.label(format!(
                        "{selected_count} sélectionné(s), {}",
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

        let mut start_requested = false;
        let mut cancel_requested = false;
        let modal = egui::Modal::new(egui::Id::unique("confirm_update")).show(context, |ui| {
            ui.heading(format!("Mettre à jour {} addon(s) ?", selected.len()));
            ui.label(format!("{} à copier.", human_size(total_bytes)));
            if let Some(dir) = &self.config.backup {
                ui.label(format!(
                    "Les anciennes versions seront sauvegardées dans {}.",
                    dir.display()
                ));
            } else {
                ui.label(
                    RichText::new("Pas de sauvegarde : les anciennes versions seront supprimées.")
                        .color(ORANGE),
                );
            }
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(260.0)
                .show(ui, |ui| {
                    for row in &selected {
                        let source_version = row.source.as_ref().map_or("-", version_text);
                        ui.label(format!(
                            "{}   {} → {}",
                            row.target.name,
                            version_text(&row.target),
                            source_version
                        ));
                    }
                });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button(RichText::new("Mettre à jour").strong()).clicked() {
                    start_requested = true;
                }
                if ui.button("Annuler").clicked() {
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
}

impl eframe::App for App {
    fn logic(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_worker();

        // Closing the window in the middle of a copy would interrupt it.
        if self.running.is_some() && context.input(|input| input.viewport().close_requested()) {
            context.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.log.push(LogLine::error(
                "Une mise à jour est en cours : attendez la fin avant de fermer.".to_string(),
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
        None => RichText::new("(non choisi)").color(ORANGE),
    }
}

/// Returns the colored label of a status.
fn status_text(status: Status) -> RichText {
    let color = match status {
        Status::UpdateAvailable => GREEN,
        Status::SourceOlder | Status::Unknown => ORANGE,
        Status::MissingInSource | Status::UpToDate => Color32::GRAY,
    };
    RichText::new(status.label()).color(color)
}

/// Returns the version of `addon`, or `?` if it is unknown.
fn version_text(addon: &Addon) -> &str {
    addon.version.as_deref().unwrap_or("?")
}
