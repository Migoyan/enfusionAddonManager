//! `ram` (enfusion Addon Manager) updates the addons of the Arma Reforger
//! Workbench from the folder where the game downloads Workshop mods.
//!
//! This is the command-line interface; `ram-gui` offers the same features in
//! a window. Run `ram --help` for usage. User-facing text is in French.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use anyhow::{Result, bail};
use clap::{Args, Parser, Subcommand};

use enfusion_addon_manager::addon::Addon;
use enfusion_addon_manager::config::Config;
use enfusion_addon_manager::fsutil;
use enfusion_addon_manager::sync::{self, Backup, Comparison, Pair, Status};

// Help texts are given with `about` and `help` attributes instead of doc
// comments, which clap would otherwise display: this keeps the interface in
// French and the code comments in English.

// Command-line arguments.
#[derive(Parser)]
#[command(
    name = "ram",
    version,
    about = "Met à jour les addons du Workbench Arma enfusion depuis le dossier de mods du jeu \
             (association par GUID, lu dans ServerData.json)."
)]
struct Cli {
    #[arg(
        long,
        global = true,
        value_name = "FICHIER",
        help = "Fichier de configuration [défaut : %APPDATA%\\reforger-addon-manager\\config.toml]"
    )]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Affiche la configuration, ou la modifie si des options sont données")]
    Config(ConfigArgs),
    #[command(about = "Compare les deux dossiers (commande par défaut)")]
    Status(StatusArgs),
    #[command(about = "Met à jour les addons de la cible depuis la source")]
    Update(UpdateArgs),
}

// Options of `ram config`.
#[derive(Args)]
struct ConfigArgs {
    #[arg(
        long,
        value_name = "DOSSIER",
        help = "Dossier où le jeu télécharge les mods"
    )]
    source: Option<PathBuf>,
    #[arg(
        long,
        value_name = "DOSSIER",
        help = "Dossier addons du Workbench, à mettre à jour"
    )]
    target: Option<PathBuf>,
    #[arg(
        long,
        value_name = "DOSSIER",
        conflicts_with = "no_backup",
        help = "Dossier où sauvegarder les anciennes versions"
    )]
    backup: Option<PathBuf>,
    #[arg(
        long,
        help = "Désactive la sauvegarde : les anciennes versions seront supprimées"
    )]
    no_backup: bool,
    #[arg(
        long,
        value_name = "N",
        help = "Nombre de versions sauvegardées à garder par addon (0 = toutes)"
    )]
    keep_backups: Option<usize>,
}

// Options of `ram status`.
#[derive(Args, Default)]
struct StatusArgs {
    #[arg(
        long,
        short,
        help = "Affiche aussi les addons à jour, ceux qui ne sont pas installés et les dossiers ignorés"
    )]
    all: bool,
}

// Options of `ram update`.
#[derive(Args)]
struct UpdateArgs {
    #[arg(
        value_name = "ADDON",
        help = "Addons à traiter : GUID, nom de dossier ou morceau du nom [défaut : tous]"
    )]
    filters: Vec<String>,
    #[arg(
        long,
        short = 'n',
        help = "Montre ce qui serait fait, sans rien modifier"
    )]
    dry_run: bool,
    #[arg(long, short, help = "Ne demande pas de confirmation")]
    yes: bool,
    #[arg(
        long,
        help = "Recopie aussi les addons à jour, plus récents que la source ou de version inconnue"
    )]
    force: bool,
    #[arg(
        long,
        help = "Ne sauvegarde pas les anciennes versions pour cette fois"
    )]
    no_backup: bool,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            // The alternate format prints the whole chain of causes.
            eprintln!("Erreur : {err:#}");
            ExitCode::FAILURE
        }
    }
}

/// Loads the configuration and runs the requested command.
fn run(cli: Cli) -> Result<()> {
    let config_path = match cli.config {
        Some(path) => path,
        None => Config::default_path()?,
    };
    let config = Config::load(&config_path)?;

    // Without a subcommand, `ram` behaves like `ram status`.
    match cli
        .command
        .unwrap_or(Command::Status(StatusArgs::default()))
    {
        Command::Config(args) => cmd_config(config, &config_path, args),
        Command::Status(args) => cmd_status(&config, &args),
        Command::Update(args) => cmd_update(&config, &args),
    }
}

/// `ram config`: applies the given options, saves, and shows the configuration.
fn cmd_config(mut config: Config, config_path: &Path, args: ConfigArgs) -> Result<()> {
    let changed = args.source.is_some()
        || args.target.is_some()
        || args.backup.is_some()
        || args.no_backup
        || args.keep_backups.is_some();

    if let Some(dir) = args.source {
        config.source = Some(existing_dir(&dir)?);
    }
    if let Some(dir) = args.target {
        config.target = Some(existing_dir(&dir)?);
    }
    if let Some(dir) = args.backup {
        // The backup folder does not need to exist: it is created on first use.
        config.backup = Some(std::path::absolute(dir)?);
    }
    if args.no_backup {
        config.backup = None;
    }
    if let Some(keep) = args.keep_backups {
        config.keep_backups = keep;
    }

    if changed {
        config.save(config_path)?;
        println!("Configuration enregistrée.");
    }
    show_config(&config, config_path);
    Ok(())
}

/// Returns the absolute path of `dir`.
///
/// # Errors
///
/// Returns an error if `dir` is not an existing folder.
fn existing_dir(dir: &Path) -> Result<PathBuf> {
    if !dir.is_dir() {
        bail!("{} n'est pas un dossier existant", dir.display());
    }
    Ok(std::path::absolute(dir)?)
}

/// Prints the configuration and the file it comes from.
fn show_config(config: &Config, config_path: &Path) {
    let describe = |dir: &Option<PathBuf>| match dir {
        Some(dir) => dir.display().to_string(),
        None => "(non configuré)".to_string(),
    };
    println!("Fichier de configuration : {}", config_path.display());
    println!("  source     : {}", describe(&config.source));
    println!("  cible      : {}", describe(&config.target));
    match &config.backup {
        Some(dir) => {
            let kept = match config.keep_backups {
                0 => "toutes les versions".to_string(),
                1 => "1 version".to_string(),
                count => format!("{count} versions"),
            };
            println!("  sauvegarde : {} (garde {kept} par addon)", dir.display());
        }
        None => println!("  sauvegarde : désactivée"),
    }
}

/// Scans the configured folders, pairs their addons and prints how many each
/// folder holds.
///
/// # Errors
///
/// Returns an error if a folder is not configured, if both are the same
/// folder, or if one of them cannot be listed.
fn compare_folders(config: &Config) -> Result<Comparison> {
    let source_dir = config.source()?;
    let target_dir = config.target()?;
    let comparison = sync::compare_dirs(source_dir, target_dir)?;
    println!(
        "Source : {} ({} addons)",
        source_dir.display(),
        comparison.source_count()
    );
    println!(
        "Cible  : {} ({} addons)",
        target_dir.display(),
        comparison.pairs.len()
    );
    Ok(comparison)
}

/// `ram status`: prints the addons that differ between the two folders.
fn cmd_status(config: &Config, args: &StatusArgs) -> Result<()> {
    let comparison = compare_folders(config)?;
    println!();

    let shown: Vec<&Pair> = comparison
        .pairs
        .iter()
        .filter(|pair| args.all || pair.status != Status::UpToDate)
        .collect();
    if shown.is_empty() {
        println!("Tous les addons sont à jour.");
    } else {
        print_table(&shown, &comparison.only_in_source);
    }

    if args.all {
        if !comparison.only_in_source.is_empty() {
            println!("\nPrésents uniquement dans la source (non installés) :");
            for addon in &comparison.only_in_source {
                println!(
                    "  {} {}  [{}]",
                    addon.name,
                    version_text(addon),
                    addon.dir_name
                );
            }
        }
        if !comparison.ignored_in_target.is_empty() {
            println!("\nDossiers ignorés dans la cible :");
            for folder in &comparison.ignored_in_target {
                println!("  {} ({})", folder.dir_name, folder.reason);
            }
        }
    }

    println!("\nRésumé : {}.", comparison.summary());
    if comparison.count(Status::UpdateAvailable) > 0 {
        println!(
            "Lancez `ram update` pour appliquer les mises à jour (`ram update -n` pour simuler)."
        );
    }
    if !args.all {
        println!("`ram status --all` affiche aussi les addons à jour et non installés.");
    }
    Ok(())
}

/// Prints one line per pair: status, name and both versions.
fn print_table(pairs: &[&Pair], only_in_source: &[Addon]) {
    const MAX_NAME_WIDTH: usize = 45;
    let name_width = pairs
        .iter()
        .map(|pair| pair.target.name.chars().count())
        .max()
        .unwrap_or(0)
        .clamp(5, MAX_NAME_WIDTH);

    println!(
        "{:<20}  {:<name_width$}  {:>10}  {:>10}",
        "ÉTAT", "ADDON", "CIBLE", "SOURCE"
    );
    for pair in pairs {
        let source_version = pair.source.as_ref().map_or("-", version_text);
        println!(
            "{:<20}  {:<name_width$}  {:>10}  {:>10}",
            pair.status.label(),
            truncate(&pair.target.name, name_width),
            version_text(&pair.target),
            source_version,
        );

        // An addon with the same name but another GUID is a different mod,
        // often an older publication; point it out to avoid confusion.
        if pair.status == Status::MissingInSource {
            let same_name_addon = only_in_source
                .iter()
                .find(|addon| addon.name.eq_ignore_ascii_case(&pair.target.name));
            if let Some(same_name_addon) = same_name_addon {
                println!(
                    "{:<20}  ↳ même nom dans la source mais autre GUID : {} (version {})",
                    "",
                    same_name_addon.dir_name,
                    version_text(same_name_addon),
                );
            }
        }
    }
}

/// `ram update`: selects the addons to update, shows the plan, asks for
/// confirmation and applies it.
fn cmd_update(config: &Config, args: &UpdateArgs) -> Result<()> {
    let target_root = config.target()?;
    let comparison = compare_folders(config)?;
    println!();

    let selected = select_updates(&comparison, args);
    if selected.is_empty() {
        println!("Rien à mettre à jour.");
        return Ok(());
    }

    let backup = if args.no_backup {
        None
    } else {
        config.backup_settings()
    };
    print_plan(&selected, backup.as_ref())?;

    if args.dry_run {
        println!("\nSimulation : rien n'a été modifié.");
        return Ok(());
    }
    if !args.yes && !confirm("\nContinuer ?")? {
        println!("Annulé.");
        return Ok(());
    }
    println!();
    apply_updates(&selected, target_root, backup.as_ref())
}

/// Returns the addons to update, as `(target, source)` pairs borrowed from
/// `comparison`.
///
/// Without filters, every addon with a newer source version is selected.
/// With filters, only the addons they designate are considered, and the
/// reason why some of them are skipped is printed.
fn select_updates<'a>(
    comparison: &'a Comparison,
    args: &UpdateArgs,
) -> Vec<(&'a Addon, &'a Addon)> {
    let has_filters = !args.filters.is_empty();

    let mut designated: Vec<&Pair> = Vec::new();
    if has_filters {
        for filter in &args.filters {
            let mut filter_matched = false;
            for pair in &comparison.pairs {
                if matches_filter(&pair.target, filter) {
                    filter_matched = true;
                    // Two filters may designate the same addon.
                    let already_designated = designated
                        .iter()
                        .any(|known| known.target.guid == pair.target.guid);
                    if !already_designated {
                        designated.push(pair);
                    }
                }
            }
            if !filter_matched {
                println!("Aucun addon de la cible ne correspond à « {filter} ».");
            }
        }
    } else {
        designated.extend(&comparison.pairs);
    }

    let mut selected = Vec::new();
    let mut up_to_date_count = 0;
    for pair in designated {
        let name = &pair.target.name;
        match (&pair.source, pair.status) {
            (Some(source), status) if args.force || status == Status::UpdateAvailable => {
                selected.push((&pair.target, source));
            }
            (Some(_), Status::UpToDate) => up_to_date_count += 1,
            // Without filters, `ram status` already reports the other cases.
            _ if !has_filters => {}
            (None, _) => println!("{name} : absent de la source, ignoré."),
            (Some(_), status) => println!(
                "{name} : {}, ignoré (--force pour le recopier quand même).",
                status.label()
            ),
        }
    }
    if has_filters && up_to_date_count > 0 {
        println!("{up_to_date_count} addon(s) déjà à jour, ignoré(s) (--force pour les recopier).");
    }
    selected
}

/// Prints what an update would do: addons, versions, sizes and backup folder.
///
/// # Errors
///
/// Returns an error if the size of a source addon cannot be computed.
fn print_plan(selected: &[(&Addon, &Addon)], backup: Option<&Backup>) -> Result<()> {
    println!("{} addon(s) à mettre à jour :", selected.len());
    let mut total_bytes = 0;
    for (target, source) in selected {
        let size_bytes = fsutil::dir_size(&source.path)?;
        total_bytes += size_bytes;
        println!(
            "  {:<45} {:>10} -> {:<10} {:>9}",
            truncate(&target.name, 45),
            version_text(target),
            version_text(source),
            fsutil::human_size(size_bytes),
        );
    }
    println!("Total à copier : {}", fsutil::human_size(total_bytes));
    match backup {
        Some(backup) => println!(
            "Les anciennes versions seront sauvegardées dans {}",
            backup.root.display()
        ),
        None => println!("Pas de sauvegarde : les anciennes versions seront supprimées."),
    }
    Ok(())
}

/// Updates each selected addon in turn and prints the outcome.
///
/// A failure does not stop the following updates.
///
/// # Errors
///
/// Returns an error if at least one update failed.
fn apply_updates(
    selected: &[(&Addon, &Addon)],
    target_root: &Path,
    backup: Option<&Backup>,
) -> Result<()> {
    let mut failure_count = 0;
    for (index, (target, source)) in selected.iter().enumerate() {
        print!("[{}/{}] {} ... ", index + 1, selected.len(), target.name);
        // Show the line before the copy starts, since it can take a while.
        io::stdout().flush()?;

        let started_at = Instant::now();
        match sync::update_addon(target, source, target_root, backup) {
            Ok(warning) => {
                let seconds = format!("{:.1}", started_at.elapsed().as_secs_f64());
                println!("ok ({} s)", seconds.replace('.', ","));
                if let Some(warning) = warning {
                    println!("      attention : {warning}");
                }
            }
            Err(err) => {
                failure_count += 1;
                println!("ÉCHEC\n      {err:#}");
            }
        }
    }

    if failure_count > 0 {
        bail!(
            "{failure_count} mise(s) à jour sur {} en échec",
            selected.len()
        );
    }
    println!("\nTerminé.");
    Ok(())
}

/// Returns `true` if `filter` designates `addon`: either its exact GUID, or a
/// part of its name or folder name, ignoring case.
fn matches_filter(addon: &Addon, filter: &str) -> bool {
    let filter = filter.to_lowercase();
    addon.guid.eq_ignore_ascii_case(&filter)
        || addon.name.to_lowercase().contains(&filter)
        || addon.dir_name.to_lowercase().contains(&filter)
}

/// Asks a yes/no question on the terminal; the default answer is no.
///
/// # Errors
///
/// Returns an error if the terminal cannot be written to or read from.
fn confirm(question: &str) -> Result<bool> {
    print!("{question} [o/N] ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_lowercase().as_str(),
        "o" | "oui" | "y" | "yes"
    ))
}

/// Returns the version of `addon`, or `?` if it is unknown.
fn version_text(addon: &Addon) -> &str {
    addon.version.as_deref().unwrap_or("?")
}

/// Shortens `text` to at most `max_chars` characters, ending with `…` when cut.
///
/// Counts characters rather than bytes, since accented letters take several
/// bytes in UTF-8.
fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut truncated: String = text.chars().take(max_chars - 1).collect();
        truncated.push('…');
        truncated
    }
}
