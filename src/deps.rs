//! Dependencies between addons: what an installation needs, and what a removal
//! breaks or leaves without use.
//!
//! Dependencies are read from the project file of each addon, which only lists
//! the direct ones: the functions of this module follow them from addon to
//! addon.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

use crate::addon::{Addon, Dependency};

/// An addon to install because another one needs it.
#[derive(Debug)]
pub struct Required<'a> {
    pub addon: &'a Addon,
    /// One of the addons that need it.
    pub required_by: &'a Addon,
}

/// A dependency that is neither installed nor in the source.
#[derive(Debug)]
pub struct Unavailable<'a> {
    pub dependency: &'a Dependency,
    /// One of the addons that need it.
    pub required_by: &'a Addon,
}

/// The result of [`missing_dependencies`].
#[derive(Debug, Default)]
pub struct Missing<'a> {
    /// Dependencies that can be installed from the source.
    pub required: Vec<Required<'a>>,
    /// Dependencies that the user must first download with the game.
    pub unavailable: Vec<Unavailable<'a>>,
}

/// Returns the dependencies, direct or not, that must be installed along with
/// `selected`, the source addons about to be copied to the target.
///
/// `installed` holds what the target contains, local projects included, and
/// `source` the addons that can be installed.
pub fn missing_dependencies<'a>(
    selected: &[&'a Addon],
    installed: impl IntoIterator<Item = &'a Addon>,
    source: impl IntoIterator<Item = &'a Addon>,
) -> Missing<'a> {
    let installed = by_guid(installed);
    let source = by_guid(source);

    let mut missing = Missing::default();
    let mut known: HashSet<&str> = selected.iter().map(|addon| addon.guid.as_str()).collect();
    let mut queue: VecDeque<&'a Addon> = selected.iter().copied().collect();
    while let Some(addon) = queue.pop_front() {
        for dependency in &addon.dependencies {
            // Also what ends the loop when addons depend on each other.
            if !known.insert(&dependency.guid) {
                continue;
            }
            if let Some(found) = installed.get(dependency.guid.as_str()) {
                // Installed, but one of its own dependencies may be missing.
                queue.push_back(found);
            } else if let Some(found) = source.get(dependency.guid.as_str()) {
                missing.required.push(Required {
                    addon: found,
                    required_by: addon,
                });
                queue.push_back(found);
            } else {
                missing.unavailable.push(Unavailable {
                    dependency,
                    required_by: addon,
                });
            }
        }
    }
    missing
}

/// The consequences of a removal, computed by [`plan_removal`].
#[derive(Debug)]
pub struct RemovalPlan<'a> {
    /// Everything to remove: the selected addons, plus the dependents and the
    /// unneeded addons that were asked for.
    pub removed: Vec<&'a Addon>,
    /// Installed addons that need one of the selected ones, directly or not.
    pub dependents: Vec<&'a Addon>,
    /// Addons that were only needed by removed ones. They may still be wanted
    /// for themselves, which only the user knows.
    pub unneeded: Vec<&'a Addon>,
    /// Addons and local projects that stay, but lose a dependency.
    pub broken: Vec<&'a Addon>,
}

/// Works out what removing the addons `selected` implies.
///
/// `addons` and `projects` hold the addons and the local projects of the
/// target. Projects are never removed, but what they need is not unneeded.
///
/// `with_dependents` also removes [`RemovalPlan::dependents`], and
/// `with_unneeded` tells which of [`RemovalPlan::unneeded`] to remove as well.
pub fn plan_removal<'a>(
    selected: &[&'a Addon],
    addons: &[&'a Addon],
    projects: &[&'a Addon],
    with_dependents: bool,
    with_unneeded: impl Fn(&Addon) -> bool,
) -> RemovalPlan<'a> {
    let dependents: Vec<&Addon> = dependents_of(selected, addons);
    let mut removed = selected.to_vec();
    if with_dependents {
        removed.extend(&dependents);
    }

    let unneeded = unneeded_without(&removed, &dependents, addons, projects);
    removed.extend(unneeded.iter().filter(|addon| with_unneeded(addon)));

    let everything: Vec<&Addon> = addons.iter().chain(projects).copied().collect();
    let broken = dependents_of(&removed, &everything);
    RemovalPlan {
        removed,
        dependents,
        unneeded,
        broken,
    }
}

/// Returns the addons of `installed` that need one of `removed`, directly or
/// not, and are not removed themselves.
fn dependents_of<'a>(removed: &[&Addon], installed: &[&'a Addon]) -> Vec<&'a Addon> {
    let removed_paths = paths(removed);
    let (removed, mut remaining): (Vec<&Addon>, Vec<&Addon>) = installed
        .iter()
        .partition(|addon| removed_paths.contains(addon.path.as_path()));

    // A second folder with the same GUID still provides the addon.
    let mut lost: HashSet<&str> = removed.iter().map(|addon| addon.guid.as_str()).collect();
    for addon in &remaining {
        lost.remove(addon.guid.as_str());
    }

    let mut dependents = Vec::new();
    loop {
        let (affected, unaffected): (Vec<&Addon>, Vec<&Addon>) =
            remaining.into_iter().partition(|addon| {
                addon
                    .dependencies
                    .iter()
                    .any(|dependency| lost.contains(dependency.guid.as_str()))
            });
        if affected.is_empty() {
            return dependents;
        }
        lost.extend(affected.iter().map(|addon| addon.guid.as_str()));
        dependents.extend(affected);
        remaining = unaffected;
    }
}

/// Returns the addons that `removed` need, directly or not, and that nothing
/// else needs. `dependents` are the addons known to need a removed one.
fn unneeded_without<'a>(
    removed: &[&'a Addon],
    dependents: &[&'a Addon],
    addons: &[&'a Addon],
    projects: &[&'a Addon],
) -> Vec<&'a Addon> {
    let installed = by_guid(addons.iter().chain(projects).copied());
    let removed_paths = paths(removed);
    let dependent_paths = paths(dependents);

    // A dependency that also needs a removed addon is already reported as a
    // dependent.
    let used_by_removed = guids_needed_by(removed, &installed);
    let (candidates, others): (Vec<&Addon>, Vec<&Addon>) = addons
        .iter()
        .filter(|addon| !removed_paths.contains(addon.path.as_path()))
        .partition(|addon| {
            used_by_removed.contains(addon.guid.as_str())
                && !dependent_paths.contains(addon.path.as_path())
        });

    // Candidates that need each other do not count as users: only what the
    // other addons and the projects need, directly or not, is needed.
    let users: Vec<&Addon> = others.iter().chain(projects).copied().collect();
    let still_needed = guids_needed_by(&users, &installed);
    candidates
        .into_iter()
        .filter(|addon| !still_needed.contains(addon.guid.as_str()))
        .collect()
}

/// Returns the GUIDs of the dependencies of `addons`, direct or not.
fn guids_needed_by<'a>(
    addons: &[&'a Addon],
    installed: &HashMap<&'a str, &'a Addon>,
) -> HashSet<&'a str> {
    let mut needed = HashSet::new();
    let mut stack = addons.to_vec();
    while let Some(addon) = stack.pop() {
        for dependency in &addon.dependencies {
            if needed.insert(dependency.guid.as_str())
                && let Some(found) = installed.get(dependency.guid.as_str())
            {
                stack.push(found);
            }
        }
    }
    needed
}

fn by_guid<'a>(addons: impl IntoIterator<Item = &'a Addon>) -> HashMap<&'a str, &'a Addon> {
    addons
        .into_iter()
        .map(|addon| (addon.guid.as_str(), addon))
        .collect()
}

/// Returns the folders of `addons`, which identify them even when two folders
/// hold the same GUID.
fn paths<'a>(addons: &[&'a Addon]) -> HashSet<&'a Path> {
    addons.iter().map(|addon| addon.path.as_path()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Creates an addon whose name is also its GUID.
    fn addon(name: &str, dependencies: &[&str]) -> Addon {
        Addon {
            dir_name: name.to_string(),
            path: PathBuf::from(name),
            guid: name.to_string(),
            name: name.to_string(),
            version: None,
            dependencies: dependencies
                .iter()
                .map(|guid| Dependency {
                    guid: guid.to_string(),
                    name: None,
                })
                .collect(),
        }
    }

    fn names(addons: &[&Addon]) -> Vec<String> {
        let mut names: Vec<String> = addons.iter().map(|addon| addon.name.clone()).collect();
        names.sort();
        names
    }

    fn plan<'a>(
        selected: &'a Addon,
        addons: &'a [Addon],
        projects: &'a [Addon],
        with_dependents: bool,
        with_unneeded: bool,
    ) -> RemovalPlan<'a> {
        let addons: Vec<&Addon> = addons.iter().collect();
        let projects: Vec<&Addon> = projects.iter().collect();
        plan_removal(&[selected], &addons, &projects, with_dependents, |_| {
            with_unneeded
        })
    }

    #[test]
    fn missing_dependencies_are_followed_from_addon_to_addon() {
        // Radio is installed, but Car, which it needs, is not.
        let installed = [addon("Core", &[]), addon("Radio", &["Car"])];
        let source = [
            addon("Pack", &["Core", "Radio", "Tank", "Absent"]),
            addon("Tank", &["Talos"]),
            addon("Talos", &["Tank"]),
            addon("Car", &[]),
            addon("Unrelated", &[]),
        ];

        let missing = missing_dependencies(&[&source[0]], &installed, &source);

        let required: Vec<(&str, &str)> = missing
            .required
            .iter()
            .map(|found| (found.addon.name.as_str(), found.required_by.name.as_str()))
            .collect();
        assert_eq!(
            required,
            [("Tank", "Pack"), ("Car", "Radio"), ("Talos", "Tank")]
        );
        assert_eq!(missing.unavailable.len(), 1);
        assert_eq!(missing.unavailable[0].dependency.guid, "Absent");
        assert_eq!(missing.unavailable[0].required_by.name, "Pack");
    }

    #[test]
    fn selected_addons_are_not_reported_as_missing() {
        let source = [addon("Pack", &["Core"]), addon("Core", &[])];
        let missing = missing_dependencies(&[&source[0], &source[1]], &[], &source);
        assert!(missing.required.is_empty());
        assert!(missing.unavailable.is_empty());
    }

    #[test]
    fn removal_reports_dependents_and_can_include_them() {
        let addons = [
            addon("Core", &[]),
            addon("Medical", &["Core"]),
            addon("Pack", &["Medical"]),
            addon("Other", &[]),
        ];
        let projects = [addon("MyProject", &["Medical"])];

        let alone = plan(&addons[0], &addons, &projects, false, false);
        assert_eq!(names(&alone.removed), ["Core"]);
        assert_eq!(names(&alone.dependents), ["Medical", "Pack"]);
        assert_eq!(names(&alone.broken), ["Medical", "MyProject", "Pack"]);

        // A project is never removed, so it stays broken.
        let with_dependents = plan(&addons[0], &addons, &projects, true, false);
        assert_eq!(names(&with_dependents.removed), ["Core", "Medical", "Pack"]);
        assert_eq!(names(&with_dependents.broken), ["MyProject"]);
    }

    #[test]
    fn unneeded_addons_are_those_that_nothing_else_needs() {
        let addons = [
            addon("Pack", &["Tank", "Shared", "ForProject"]),
            // Two addons that need each other do not keep each other needed.
            addon("Tank", &["Talos"]),
            addon("Talos", &["Tank"]),
            addon("Shared", &[]),
            addon("Other", &["Shared"]),
            addon("ForProject", &[]),
            // Nothing needs it, but it has nothing to do with this removal.
            addon("Alone", &[]),
        ];
        let projects = [addon("MyProject", &["ForProject"])];

        let suggested = plan(&addons[0], &addons, &projects, false, false);
        assert_eq!(names(&suggested.unneeded), ["Talos", "Tank"]);
        assert_eq!(names(&suggested.removed), ["Pack"]);
        assert!(suggested.broken.is_empty());

        let accepted = plan(&addons[0], &addons, &projects, false, true);
        assert_eq!(names(&accepted.removed), ["Pack", "Talos", "Tank"]);
        assert!(accepted.broken.is_empty());
    }

    #[test]
    fn dependents_that_stay_keep_their_dependencies_needed() {
        let addons = [
            addon("Core", &["Lib"]),
            addon("Lib", &[]),
            addon("Medical", &["Core", "Lib"]),
        ];
        assert!(
            plan(&addons[0], &addons, &[], false, false)
                .unneeded
                .is_empty()
        );
        let with_dependents = plan(&addons[0], &addons, &[], true, false);
        assert_eq!(names(&with_dependents.unneeded), ["Lib"]);
    }

    #[test]
    fn a_second_copy_of_an_addon_keeps_its_dependents_working() {
        let mut copy = addon("Core", &[]);
        copy.path = PathBuf::from("CoreCopy");
        let addons = [addon("Core", &[]), copy, addon("Medical", &["Core"])];

        let plan = plan(&addons[0], &addons, &[], false, false);

        assert_eq!(plan.removed.len(), 1);
        assert!(plan.dependents.is_empty());
        assert!(plan.broken.is_empty());
    }
}
