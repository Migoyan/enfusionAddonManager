//! `eam` (Enfusion Addon Manager) updates the addons of the Arma Reforger
//! Workbench from the folder where the game downloads Workshop mods.
//!
//! This is the command-line interface; `eam-gui` offers the same features in
//! a window. Run `eam --help` for usage.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use anyhow::{Result, bail};
use clap::builder::NonEmptyStringValueParser;
use clap::{Args, Parser, Subcommand};

use enfusion_addon_manager::addon::Addon;
use enfusion_addon_manager::config::Config;
use enfusion_addon_manager::deps::{self, Missing, RemovalPlan};
use enfusion_addon_manager::fsutil;
use enfusion_addon_manager::sync::{self, Action, Backup, Comparison, Pair, Status};

// Help texts are given with `about` and `help` attributes instead of doc
// comments, which clap would otherwise display: the code comments can then
// address developers without showing up in `eam --help`.

// Command-line arguments.
#[derive(Parser)]
#[command(
    name = "eam",
    version,
    about = "Updates, adds and removes the Arma Enfusion Workbench addons, from the game's \
             mod folder (matched by GUID, read from ServerData.json)."
)]
struct Cli {
    #[arg(
        long,
        global = true,
        value_name = "FILE",
        help = "Configuration file [default: %APPDATA%\\enfusion-addon-manager\\config.toml]"
    )]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Show the configuration, or change it if options are given")]
    Config(ConfigArgs),
    #[command(about = "Compare the two folders (default command)")]
    Status(StatusArgs),
    #[command(about = "Update the target addons from the source")]
    Update(UpdateArgs),
    #[command(about = "Add to the target some addons of the source, and those they need")]
    Add(AddArgs),
    #[command(about = "Remove addons from the target (the source is not changed)")]
    Remove(RemoveArgs),
}

// Options of `eam config`.
#[derive(Args)]
struct ConfigArgs {
    #[arg(
        long,
        value_name = "FOLDER",
        help = "Folder where the game downloads mods"
    )]
    source: Option<PathBuf>,
    #[arg(
        long,
        value_name = "FOLDER",
        help = "Workbench addons folder, to be updated"
    )]
    target: Option<PathBuf>,
    #[arg(
        long,
        value_name = "FOLDER",
        conflicts_with = "no_backup",
        help = "Folder where old versions are backed up"
    )]
    backup: Option<PathBuf>,
    #[arg(long, help = "Disable backups: old versions will be deleted")]
    no_backup: bool,
    #[arg(
        long,
        value_name = "N",
        help = "Number of backed-up versions to keep per addon (0 = all)"
    )]
    keep_backups: Option<usize>,
}

// Options of `eam status`.
#[derive(Args, Default)]
struct StatusArgs {
    #[arg(
        long,
        short,
        help = "Also show up-to-date addons, addons not installed and ignored folders"
    )]
    all: bool,
}

// Options of `eam update`.
#[derive(Args)]
struct UpdateArgs {
    #[arg(
        value_name = "ADDON",
        help = "Addons to update: GUID, folder name or part of the name [default: all]"
    )]
    filters: Vec<String>,
    #[arg(
        long,
        short = 'n',
        help = "Show what would be done, without changing anything"
    )]
    dry_run: bool,
    #[arg(long, short, help = "Don't ask for confirmation")]
    yes: bool,
    #[arg(
        long,
        help = "Also copy addons that are up to date, newer than the source or of unknown version"
    )]
    force: bool,
    #[arg(long, help = "Don't back up the old versions this time")]
    no_backup: bool,
}

// Options of `eam add`.
//
// Here and in `eam remove`, empty filters are rejected: they would designate
// every addon, for example when a script passes a variable that is not set.
#[derive(Args)]
struct AddArgs {
    #[arg(
        value_name = "ADDON",
        required = true,
        value_parser = NonEmptyStringValueParser::new(),
        help = "Addons to add: GUID, folder name or part of the name"
    )]
    filters: Vec<String>,
    #[arg(
        long,
        short = 'n',
        help = "Show what would be done, without changing anything"
    )]
    dry_run: bool,
    #[arg(long, short, help = "Don't ask for confirmation")]
    yes: bool,
}

// Options of `eam remove`.
#[derive(Args)]
struct RemoveArgs {
    #[arg(
        value_name = "ADDON",
        required = true,
        value_parser = NonEmptyStringValueParser::new(),
        help = "Addons to remove: GUID, folder name or part of the name"
    )]
    filters: Vec<String>,
    #[arg(
        long,
        short = 'n',
        help = "Show what would be done, without changing anything"
    )]
    dry_run: bool,
    #[arg(long, short, help = "Don't ask for confirmation")]
    yes: bool,
    #[arg(long, help = "Also remove the installed addons that need them")]
    with_dependents: bool,
    #[arg(
        long,
        help = "Also remove the addons they needed, if no other addon needs them"
    )]
    with_unneeded: bool,
    #[arg(long, help = "Delete the addons without backing them up")]
    no_backup: bool,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            // The alternate format prints the whole chain of causes.
            eprintln!("Error: {err:#}");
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

    // Without a subcommand, `eam` behaves like `eam status`.
    match cli
        .command
        .unwrap_or(Command::Status(StatusArgs::default()))
    {
        Command::Config(args) => cmd_config(config, &config_path, args),
        Command::Status(args) => cmd_status(&config, &args),
        Command::Update(args) => cmd_update(&config, &args),
        Command::Add(args) => cmd_add(&config, &args),
        Command::Remove(args) => cmd_remove(&config, &args),
    }
}

/// `eam config`: applies the given options, saves, and shows the configuration.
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
        println!("Configuration saved.");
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
        bail!("{} is not an existing folder", dir.display());
    }
    Ok(std::path::absolute(dir)?)
}

/// Prints the configuration and the file it comes from.
fn show_config(config: &Config, config_path: &Path) {
    let describe = |dir: &Option<PathBuf>| match dir {
        Some(dir) => dir.display().to_string(),
        None => "(not configured)".to_string(),
    };
    println!("Configuration file: {}", config_path.display());
    println!("  source: {}", describe(&config.source));
    println!("  target: {}", describe(&config.target));
    match &config.backup {
        Some(dir) => {
            let kept = match config.keep_backups {
                0 => "all versions".to_string(),
                1 => "1 version".to_string(),
                count => format!("{count} versions"),
            };
            println!("  backup: {} (keeps {kept} per addon)", dir.display());
        }
        None => println!("  backup: disabled"),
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
        "Source: {} ({} addons)",
        source_dir.display(),
        comparison.source_count()
    );
    println!(
        "Target: {} ({} addons)",
        target_dir.display(),
        comparison.pairs.len()
    );
    Ok(comparison)
}

/// `eam status`: prints the addons that differ between the two folders.
fn cmd_status(config: &Config, args: &StatusArgs) -> Result<()> {
    let comparison = compare_folders(config)?;
    println!();

    let shown: Vec<&Pair> = comparison
        .pairs
        .iter()
        .filter(|pair| args.all || pair.status != Status::UpToDate)
        .collect();
    if shown.is_empty() {
        println!("All addons are up to date.");
    } else {
        print_table(&shown, &comparison.only_in_source);
    }

    if args.all {
        if !comparison.only_in_source.is_empty() {
            println!("\nOnly in the source (not installed):");
            for addon in &comparison.only_in_source {
                println!(
                    "  {} {}  [{}]",
                    addon.name,
                    version_text(addon),
                    addon.dir_name
                );
            }
            println!("Run `eam add <ADDON>` to install one of them.");
        }
        if !comparison.held_as_projects.is_empty() {
            println!("\nIn the source, but local projects in the target (never replaced):");
            for addon in &comparison.held_as_projects {
                println!("  {} {}  [{}]", addon.name, version_text(addon), addon.guid);
            }
        }
        if !comparison.ignored_in_target.is_empty() {
            println!("\nIgnored folders in the target:");
            for folder in &comparison.ignored_in_target {
                println!("  {} ({})", folder.dir_name, folder.reason);
            }
        }
    }

    println!("\nSummary: {}.", comparison.summary());
    if comparison.count(Status::UpdateAvailable) > 0 {
        println!("Run `eam update` to apply the updates (`eam update -n` for a dry run).");
    }
    if !args.all {
        println!("`eam status --all` also shows up-to-date and not installed addons.");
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
        "STATUS", "ADDON", "TARGET", "SOURCE"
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
                    "{:<20}  ↳ same name in the source but another GUID: {} (version {})",
                    "",
                    same_name_addon.dir_name,
                    version_text(same_name_addon),
                );
            }
        }
    }
}

/// `eam update`: selects the addons to update, shows the plan, asks for
/// confirmation and applies it.
fn cmd_update(config: &Config, args: &UpdateArgs) -> Result<()> {
    let target_root = config.target()?;
    let comparison = compare_folders(config)?;
    println!();

    let selected = select_updates(&comparison, args);
    if selected.is_empty() {
        println!("Nothing to update.");
        return Ok(());
    }
    // The new versions may need addons that the old ones did not.
    let sources: Vec<&Addon> = selected.iter().map(|(_, source)| *source).collect();
    let missing = missing_dependencies(&comparison, &sources);

    let backup = if args.no_backup {
        None
    } else {
        config.backup_settings()
    };
    print_plan(&selected, &missing, backup.as_ref())?;

    if !should_apply(args.dry_run, args.yes)? {
        return Ok(());
    }
    let mut actions = install_actions(&missing);
    actions.extend(selected.iter().map(|(target, source)| Action::Update {
        target: (*target).clone(),
        source: (*source).clone(),
    }));
    apply_actions(&actions, target_root, backup.as_ref())
}

/// `eam add`: installs the designated addons that only the source has, and
/// their dependencies.
fn cmd_add(config: &Config, args: &AddArgs) -> Result<()> {
    let target_root = config.target()?;
    let comparison = compare_folders(config)?;
    println!();

    for filter in &args.filters {
        if any_match(&comparison.only_in_source, filter) {
            continue;
        }
        let installed = comparison.pairs.iter().map(|pair| &pair.target);
        if any_match(installed, filter) {
            println!("\"{filter}\" is already installed.");
        } else if any_match(&comparison.held_as_projects, filter) {
            println!("\"{filter}\" is a local project in the target, it is not replaced.");
        } else {
            println!("No addon in the source matches \"{filter}\".");
        }
    }
    let selected: Vec<&Addon> = comparison
        .only_in_source
        .iter()
        .filter(|addon| matches_any_filter(addon, &args.filters))
        .collect();
    if selected.is_empty() {
        println!("Nothing to add.");
        return Ok(());
    }
    let missing = missing_dependencies(&comparison, &selected);

    println!("{} addon(s) to add:", selected.len());
    let selected_bytes = print_addon_sizes(&selected)?;
    let required_bytes = print_required(&missing)?;
    println!(
        "Total to copy: {}",
        fsutil::human_size(selected_bytes + required_bytes)
    );
    print_unavailable(&missing);

    if !should_apply(args.dry_run, args.yes)? {
        return Ok(());
    }
    let mut actions = install_actions(&missing);
    actions.extend(selected.iter().map(|addon| Action::Install {
        source: (*addon).clone(),
    }));
    apply_actions(&actions, target_root, None)
}

/// `eam remove`: removes the designated addons from the target.
fn cmd_remove(config: &Config, args: &RemoveArgs) -> Result<()> {
    let target_root = config.target()?;
    let comparison = compare_folders(config)?;
    println!();

    let addons: Vec<&Addon> = comparison.pairs.iter().map(|pair| &pair.target).collect();
    let projects: Vec<&Addon> = comparison.projects_in_target.iter().collect();
    for filter in &args.filters {
        if !any_match(addons.iter().copied(), filter) {
            println!("No addon in the target matches \"{filter}\".");
        }
    }
    let selected: Vec<&Addon> = addons
        .iter()
        .copied()
        .filter(|addon| matches_any_filter(addon, &args.filters))
        .collect();
    if selected.is_empty() {
        println!("Nothing to remove.");
        return Ok(());
    }
    let plan = deps::plan_removal(&selected, &addons, &projects, args.with_dependents, |_| {
        args.with_unneeded
    });

    let backup = if args.no_backup {
        None
    } else {
        config.backup_settings()
    };
    println!("{} addon(s) to remove:", plan.removed.len());
    print_addon_sizes(&plan.removed)?;
    match &backup {
        Some(backup) => println!("They will be backed up to {}", backup.root.display()),
        None => println!("No backup: they will be deleted."),
    }
    print_removal_consequences(&plan, &comparison, args);

    if !should_apply(args.dry_run, args.yes)? {
        return Ok(());
    }
    let actions: Vec<Action> = plan
        .removed
        .iter()
        .map(|addon| Action::Remove {
            target: (*addon).clone(),
        })
        .collect();
    apply_actions(&actions, target_root, backup.as_ref())
}

/// Prints what the user should know before accepting `plan`: the addons that
/// cannot be added back, those that will stop working and those that are no
/// longer needed.
fn print_removal_consequences(plan: &RemovalPlan, comparison: &Comparison, args: &RemoveArgs) {
    let missing_in_source: Vec<&Addon> = comparison
        .pairs
        .iter()
        .filter(|pair| pair.source.is_none())
        .map(|pair| &pair.target)
        .filter(|target| plan.removed.iter().any(|addon| addon.path == target.path))
        .collect();
    if !missing_in_source.is_empty() {
        println!("\nNot in the source, so `eam add` cannot bring them back:");
        print_names(&missing_in_source);
    }
    if !plan.broken.is_empty() {
        println!("\nWarning: still installed, but will miss an addon they need:");
        print_names(&plan.broken);
        if !args.with_dependents && !plan.dependents.is_empty() {
            println!("Add --with-dependents to remove the addons that need the removed ones.");
        }
    }
    if !plan.unneeded.is_empty() && !args.with_unneeded {
        println!("\nNo longer needed by any other addon:");
        print_names(&plan.unneeded);
        println!("Add --with-unneeded to remove them too.");
    }
}

/// Prints the name of each addon on its own line.
fn print_names(addons: &[&Addon]) {
    for addon in addons {
        println!("  {}", addon.name);
    }
}

/// Returns the dependencies to install along with `sources`, the source addons
/// about to be copied.
fn missing_dependencies<'a>(comparison: &'a Comparison, sources: &[&'a Addon]) -> Missing<'a> {
    let addons = comparison.pairs.iter().map(|pair| &pair.target);
    let installed = addons.chain(&comparison.projects_in_target);
    deps::missing_dependencies(sources, installed, &comparison.only_in_source)
}

/// Returns the installations that provide the missing dependencies.
fn install_actions(missing: &Missing) -> Vec<Action> {
    missing
        .required
        .iter()
        .map(|required| Action::Install {
            source: required.addon.clone(),
        })
        .collect()
}

/// Decides whether the plan that was just printed must be applied: never for a
/// dry run, otherwise after confirmation unless `yes` is set.
///
/// # Errors
///
/// Returns an error if the terminal cannot be written to or read from.
fn should_apply(dry_run: bool, yes: bool) -> Result<bool> {
    if dry_run {
        println!("\nDry run: nothing was changed.");
        return Ok(false);
    }
    if !yes && !confirm("\nContinue?")? {
        println!("Cancelled.");
        return Ok(false);
    }
    println!();
    Ok(true)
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
                println!("No addon in the target matches \"{filter}\".");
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
            // Without filters, `eam status` already reports the other cases.
            _ if !has_filters => {}
            (None, _) => println!("{name}: not in source, skipped."),
            (Some(_), status) => println!(
                "{name}: {}, skipped (--force to copy it anyway).",
                status.label()
            ),
        }
    }
    if has_filters && up_to_date_count > 0 {
        println!(
            "{up_to_date_count} addon(s) already up to date, skipped (--force to copy them anyway)."
        );
    }
    selected
}

/// Prints what an update would do: addons, versions, sizes, dependencies to add
/// and backup folder.
///
/// # Errors
///
/// Returns an error if the size of a source addon cannot be computed.
fn print_plan(
    selected: &[(&Addon, &Addon)],
    missing: &Missing,
    backup: Option<&Backup>,
) -> Result<()> {
    println!("{} addon(s) to update:", selected.len());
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
    total_bytes += print_required(missing)?;
    println!("Total to copy: {}", fsutil::human_size(total_bytes));
    match backup {
        Some(backup) => println!(
            "Old versions will be backed up to {}",
            backup.root.display()
        ),
        None => println!("No backup: old versions will be deleted."),
    }
    print_unavailable(missing);
    Ok(())
}

/// Prints the dependencies that will be added, if any, and returns their total
/// size in bytes.
///
/// # Errors
///
/// Returns an error if the size of an addon cannot be computed.
fn print_required(missing: &Missing) -> Result<u64> {
    if missing.required.is_empty() {
        return Ok(0);
    }
    println!(
        "{} addon(s) to add because others need them:",
        missing.required.len()
    );
    let mut total_bytes = 0;
    for required in &missing.required {
        let size_bytes = fsutil::dir_size(&required.addon.path)?;
        total_bytes += size_bytes;
        println!(
            "  {:<45} {:>10} {:>9}  (required by {})",
            truncate(&required.addon.name, 45),
            version_text(required.addon),
            fsutil::human_size(size_bytes),
            required.required_by.name,
        );
    }
    Ok(total_bytes)
}

/// Warns about the dependencies that are not in the source, if any.
fn print_unavailable(missing: &Missing) {
    if missing.unavailable.is_empty() {
        return;
    }
    println!("\nWarning: needed but not in the source, download them with the game first:");
    for unavailable in &missing.unavailable {
        println!(
            "  {} (required by {})",
            unavailable.dependency.label(),
            unavailable.required_by.name
        );
    }
}

/// Prints the name, version and size of each addon, and returns the total size
/// in bytes.
///
/// # Errors
///
/// Returns an error if the size of an addon cannot be computed.
fn print_addon_sizes(addons: &[&Addon]) -> Result<u64> {
    let mut total_bytes = 0;
    for addon in addons {
        let size_bytes = fsutil::dir_size(&addon.path)?;
        total_bytes += size_bytes;
        println!(
            "  {:<45} {:>10} {:>9}  [{}]",
            truncate(&addon.name, 45),
            version_text(addon),
            fsutil::human_size(size_bytes),
            addon.guid,
        );
    }
    Ok(total_bytes)
}

/// Runs each action in turn and prints its outcome.
///
/// A failure does not stop the following actions.
///
/// # Errors
///
/// Returns an error if at least one action failed.
fn apply_actions(actions: &[Action], target_root: &Path, backup: Option<&Backup>) -> Result<()> {
    let mut failure_count = 0;
    for (index, action) in actions.iter().enumerate() {
        print!(
            "[{}/{}] {} ... ",
            index + 1,
            actions.len(),
            action.addon_name()
        );
        // Show the line before the copy starts, since it can take a while.
        io::stdout().flush()?;

        let started_at = Instant::now();
        match action.run(target_root, backup) {
            Ok(warning) => {
                let seconds = started_at.elapsed().as_secs_f64();
                println!("{} ({seconds:.1} s)", action.done_label());
                if let Some(warning) = warning {
                    println!("      warning: {warning}");
                }
            }
            Err(err) => {
                failure_count += 1;
                println!("FAILED\n      {err:#}");
            }
        }
    }

    if failure_count > 0 {
        bail!("{failure_count} of {} addon(s) failed", actions.len());
    }
    println!("\nDone.");
    Ok(())
}

/// Returns `true` if `filter` designates `addon`: either its exact GUID or
/// folder name, or a part of its name or folder name, ignoring case.
///
/// The GUID that ends the folder name is left out of partial matches: `ace`
/// must not designate an unrelated addon because its GUID contains `ACE`.
fn matches_filter(addon: &Addon, filter: &str) -> bool {
    let filter = filter.to_lowercase();
    let guid = addon.guid.to_lowercase();
    let dir_name = addon.dir_name.to_lowercase();
    let dir_name_without_guid = dir_name.strip_suffix(&guid).unwrap_or(&dir_name);
    guid == filter
        || dir_name == filter
        || addon.name.to_lowercase().contains(&filter)
        || dir_name_without_guid.contains(&filter)
}

/// Returns `true` if at least one of `filters` designates `addon`.
fn matches_any_filter(addon: &Addon, filters: &[String]) -> bool {
    filters.iter().any(|filter| matches_filter(addon, filter))
}

/// Returns `true` if `filter` designates at least one of `addons`.
fn any_match<'a>(addons: impl IntoIterator<Item = &'a Addon>, filter: &str) -> bool {
    addons
        .into_iter()
        .any(|addon| matches_filter(addon, filter))
}

/// Asks a yes/no question on the terminal; the default answer is no.
///
/// # Errors
///
/// Returns an error if the terminal cannot be written to or read from.
fn confirm(question: &str) -> Result<bool> {
    print!("{question} [y/N] ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_matches_names_but_not_parts_of_the_guid() {
        let addon = Addon {
            dir_name: "BushwarHeli_65ACE00D9941A380".to_string(),
            path: PathBuf::new(),
            guid: "65ACE00D9941A380".to_string(),
            name: "BUSHWAR Alouette III".to_string(),
            version: None,
            dependencies: Vec::new(),
        };

        assert!(matches_filter(&addon, "alouette"));
        assert!(matches_filter(&addon, "bushwarheli"));
        assert!(matches_filter(&addon, "65ace00d9941a380"));
        assert!(matches_filter(&addon, "BushwarHeli_65ACE00D9941A380"));
        assert!(!matches_filter(&addon, "ace"));
    }
}
