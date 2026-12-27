//! Which files a configuration release may carry (decision 0024, point 2):
//! only `.yaml` files under these folders, each at most [`MAX_FILE`] bytes,
//! the package at most [`MAX_PACKAGE`].
//!
//! ```text
//! configuration.yaml
//! catalog/datasets/<dataset>.yaml
//! catalog/rules/<dataset>/<file>.yaml
//! catalog/sources/<source>.yaml          (its driver and fields, never a secret)
//! catalog/sources/<source>/layouts/<series>.yaml  (a files source's formats, quality 0114)
//! catalog/campaigns/<name>.yaml          (made as a draft once on main)
//! catalog/schedules/<name>.yaml          (made once on main)
//! catalog/dimensions.yaml               (the map form's defaults, quality 0111)
//! catalog/governed.yaml                 (what the entity's scripts write, 0111)
//! dashboards/metadata.yaml
//! dashboards/{dashboards,charts,datasets}/<file>.yaml
//! seed/README.md                         (the seed's notes)
//! seed/steps/<NNNN-name>.yaml            (the seed's steps)
//! ```
//!
//! The seed (quality decision 0110) travels with the release so whoever
//! has only the release files sows it (`gd-config seed --release`); the
//! agent applies none of it.
//!
//! No `dashboards/databases/`: the entity's dashboards name the module's
//! connection by its UUID, never a database of their own.

use crate::Refusal;

/// A file's limit: 1 MiB.
pub const MAX_FILE: u64 = 1024 * 1024;
/// A package's limit, archive and files unpacked alike: 16 MiB.
pub const MAX_PACKAGE: u64 = 16 * 1024 * 1024;

/// What a path is, once allowed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// `configuration.yaml`.
    Manifest,
    /// A dataset's mapping, `catalog/datasets/<dataset>.yaml`.
    Mapping { dataset: String },
    /// A dataset's rules file, `catalog/rules/<dataset>/<file>.yaml`.
    Rules { dataset: String, file: String },
    /// A file of the dashboards' export, under `dashboards/`.
    Dashboards,
    /// A source the mappings read, declared without its secrets,
    /// `catalog/sources/<source>.yaml` (decision 0025, point 4).
    Source { name: String },
    /// A files source's formats of one series,
    /// `catalog/sources/<source>/layouts/<series>.yaml` (quality decision
    /// 0114, amendment of 2026-12-27): checked and saved by quality.
    Layouts { source: String, series: String },
    /// A campaign, `catalog/campaigns/<name>.yaml`, made as a draft once the
    /// release is on `main` (decision 0025, point 5).
    Campaign { name: String },
    /// A schedule, `catalog/schedules/<name>.yaml`, made once the release is
    /// on `main` (decision 0025, point 5).
    Schedule { name: String },
    /// The entity's catalog of dimensions, `catalog/dimensions.yaml`: the
    /// map form's defaults it overrides (quality decision 0111).
    Dimensions,
    /// `catalog/governed.yaml`: what the entity's scripts write, read-only
    /// in the platform (quality decision 0111).
    Governed,
    /// The seed's notes or one of its steps, `seed/README.md` or
    /// `seed/steps/<step>.yaml`: read by the config kit, never applied.
    Seed,
}

/// What `path` is, or why it is not allowed.
pub fn classify(path: &str) -> Result<Kind, Refusal> {
    let refuse = |why: &str| Refusal::NotAllowed {
        path: path.to_string(),
        why: why.to_string(),
    };
    let parts: Vec<&str> = path.split('/').collect();
    if parts.iter().any(|p| !valid_part(p)) {
        return Err(refuse(
            "each part a name of letters, digits, '_', '-' or '.'",
        ));
    }
    if parts.as_slice() == ["seed", "README.md"] {
        return Ok(Kind::Seed);
    }
    let last = parts[parts.len() - 1];
    let Some(stem) = last.strip_suffix(".yaml") else {
        return Err(refuse("only .yaml files"));
    };
    match parts.as_slice() {
        ["configuration.yaml"] => Ok(Kind::Manifest),
        ["catalog", "dimensions.yaml"] => Ok(Kind::Dimensions),
        ["catalog", "governed.yaml"] => Ok(Kind::Governed),
        ["catalog", "datasets", _] => Ok(Kind::Mapping {
            dataset: stem.to_string(),
        }),
        ["catalog", "sources", _] => Ok(Kind::Source {
            name: stem.to_string(),
        }),
        ["catalog", "sources", source, "layouts", _] => Ok(Kind::Layouts {
            source: (*source).to_string(),
            series: stem.to_string(),
        }),
        ["catalog", "campaigns", _] => Ok(Kind::Campaign {
            name: stem.to_string(),
        }),
        ["catalog", "schedules", _] => Ok(Kind::Schedule {
            name: stem.to_string(),
        }),
        ["catalog", "rules", dataset, file] => Ok(Kind::Rules {
            dataset: (*dataset).to_string(),
            file: (*file).to_string(),
        }),
        ["dashboards", "metadata.yaml"] => Ok(Kind::Dashboards),
        ["dashboards", "databases", _] => Err(refuse(
            "a database definition: the dashboards use the module's connection",
        )),
        ["dashboards", "dashboards" | "charts" | "datasets", _] => Ok(Kind::Dashboards),
        ["seed", "steps", _] => Ok(Kind::Seed),
        _ => Err(refuse(
            "outside catalog/datasets, catalog/rules/<dataset>, catalog/sources, \
             catalog/sources/<source>/layouts, catalog/campaigns, \
             catalog/schedules, catalog/dimensions.yaml, catalog/governed.yaml, dashboards and \
             seed/steps",
        )),
    }
}

/// A path's part: not empty, not `.` or `..`, not hidden, a plain name.
fn valid_part(part: &str) -> bool {
    !part.is_empty()
        && !part.starts_with('.')
        && part.len() <= 128
        && part
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// `path`'s size within [`MAX_FILE`].
pub fn check_size(path: &str, size: u64) -> Result<(), Refusal> {
    if size > MAX_FILE {
        return Err(Refusal::TooLarge {
            path: path.to_string(),
            size,
            limit: MAX_FILE,
        });
    }
    Ok(())
}

/// A package's (or its files') total within [`MAX_PACKAGE`].
pub fn check_package_size(name: &str, size: u64) -> Result<(), Refusal> {
    if size > MAX_PACKAGE {
        return Err(Refusal::TooLarge {
            path: name.to_string(),
            size,
            limit: MAX_PACKAGE,
        });
    }
    Ok(())
}
