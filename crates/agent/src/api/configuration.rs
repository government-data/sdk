//! The calls of an entity's configuration release (decision 0024, point
//! 7), served by the module that consumes `catalog` (core decision 0107:
//! the quality module, no longer the core) under its `configuration.path`
//! (`/updater/v1/configuration`) on its internal route:
//!
//! | Call | Method |
//! | --- | --- |
//! | `PUT <path>/{version}` | [`UpdaterApi::put_configuration`] |
//! | `GET <path>` | [`UpdaterApi::configuration`] |
//! | `PUT <path>/{version}/dashboards` | [`UpdaterApi::put_configuration_dashboards`] |
//! | `POST <path>/{version}/approve`, `PUT <path>/{version}/conflicts/{dataset}/{file}`, `DELETE <path>/{version}` | [`UpdaterApi::decide_configuration`] (`qd config approve\|resolve\|discard`) |
//!
//! The catalog's files travel in the body only; no body is logged.

use serde::{Deserialize, Serialize};

use super::{ModuleAt, UpdaterApi};
use crate::configuration::state::Dashboards;

/// A rules file of a dataset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RulesFile {
    pub file: String,
    pub yaml: String,
}

/// A dataset of the release: its mapping and its rules files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DatasetBody {
    pub dataset: String,
    pub mapping: String,
    pub rules: Vec<RulesFile>,
}

/// The body of `PUT …/configuration/{version}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Submission {
    pub version: String,
    pub source_tag: String,
    pub source_commit: String,
    pub repository: String,
    pub sha256: String,
    pub operator: String,
    /// Only the compile check and the changes against `main`.
    pub dry_run: bool,
    pub datasets: Vec<DatasetBody>,
    /// The sources it declares, without secrets (decision 0025, point 4);
    /// left out when none, as a core that knows none expects.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<SourceBody>,
    /// The campaigns it carries, made as drafts once on `main` (decision
    /// 0025, point 5); left out when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub campaigns: Vec<SourceBody>,
    /// The schedules it carries, made once on `main`; left out when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub schedules: Vec<SourceBody>,
    /// The map form's documents (`catalog/dimensions.yaml`,
    /// `catalog/governed.yaml`, quality decision 0111), by path; left out
    /// when none, as a quality that knows none expects.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub documents: Vec<DocumentBody>,
    /// Its files sources' formats (quality decision 0114, amendment of
    /// 2026-12-27); left out when none, as a quality that knows none
    /// expects.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub layouts: Vec<LayoutsBody>,
    /// Loaded in stages from Settings (core decision 0114): kept whole,
    /// nothing written until a person loads a stage; left out when not.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub staged: bool,
    /// Its seed's steps, for the page (left out when none).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub seed: Vec<SeedStepBody>,
    /// How many dashboards' files it carries (left out when none).
    #[serde(skip_serializing_if = "is_zero")]
    pub dashboards: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// A seed step of the release: its id (`0001-base`) and its description.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SeedStepBody {
    pub step: String,
    pub description: String,
}

/// A files source's formats of one series,
/// `catalog/sources/<source>/layouts/<series>.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LayoutsBody {
    pub source: String,
    pub series: String,
    pub yaml: String,
}

/// A document the release carries for quality's map form: its path in
/// the repository and its YAML.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocumentBody {
    pub path: String,
    pub yaml: String,
}

/// A named file the release carries besides its datasets (a source, a
/// campaign, a schedule): its name and its YAML.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceBody {
    pub name: String,
    pub yaml: String,
}

/// A file changed on both sides since the last release.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Conflict {
    pub dataset: String,
    pub file: String,
    /// Not a conflict to choose: an edit exported from the installation
    /// that the release does not carry yet (quality decision 0111, point
    /// 6); the installation's file is kept unless `--keep release`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exported: bool,
}

impl Conflict {
    /// The line naming it, with what `qd config resolve` would do.
    pub fn line(&self, version: &str) -> String {
        if self.exported {
            format!(
                "exported    {}/{}: exported from here, not in the configuration yet; \
                 the installation's file is kept (sudo qd config resolve {version} {}/{} \
                 --keep release to take the release's)",
                self.dataset, self.file, self.dataset, self.file
            )
        } else {
            format!(
                "conflict    {}/{} (sudo qd config resolve {version} {}/{} --keep release|local)",
                self.dataset, self.file, self.dataset, self.file
            )
        }
    }
}

/// The conflicts still to choose (an exported edit is not one).
pub fn open(conflicts: &[Conflict]) -> Vec<&Conflict> {
    conflicts.iter().filter(|c| !c.exported).collect()
}

/// What the core made of a release (and, in a dry run, would make).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Answer {
    /// `applied`, `pending_approval`, `refused`, `superseded`,
    /// `discarded`; in a dry run `checked`.
    pub state: String,
    #[serde(default)]
    pub main_commit: Option<String>,
    /// Why a refusal: the file, the rule and the reason class.
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub conflicts: Vec<Conflict>,
    /// The sources the mappings name that the installation lacks.
    #[serde(default)]
    pub missing_sources: Vec<String>,
    /// The sources the release declares (without server or credentials).
    #[serde(default)]
    pub declared_sources: Vec<String>,
    /// The campaigns and schedules the release carries, in a dry run.
    #[serde(default)]
    pub campaigns: Vec<String>,
    #[serde(default)]
    pub schedules: Vec<String>,
    /// The files that differ from `main` (`dataset/file`), in a dry run.
    #[serde(default)]
    pub changes: Vec<String>,
}

/// A release as `GET …/configuration` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Listed {
    pub version: String,
    pub sha256: String,
    pub state: String,
    /// Its datasets (a module that predates them says none).
    #[serde(default)]
    pub datasets: Vec<String>,
    #[serde(default)]
    pub main_commit: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub conflicts: Vec<Conflict>,
    /// A staged release: when a stage last asked for its dashboards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dashboards_requested_at: Option<String>,
}

/// `GET …/configuration`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Overview {
    #[serde(default)]
    pub releases: Vec<Listed>,
    /// The last compile check of `main`, as the core says it.
    #[serde(default)]
    pub compatibility: Option<serde_json::Value>,
}

#[derive(Serialize)]
struct DashboardsBody<'a> {
    sha256: &'a str,
    #[serde(flatten)]
    dashboards: &'a Dashboards,
}

impl UpdaterApi {
    /// `PUT /updater/v1/configuration/{version}`: the release to the
    /// catalog, a draft or (on an empty catalog) straight to `main`.
    pub fn put_configuration(&self, at: &ModuleAt, s: &Submission) -> Result<Answer, String> {
        let body = serde_json::to_value(s).map_err(|e| e.to_string())?;
        let v = self.call_module(at, "PUT", &format!("/{}", s.version), Some(&body))?;
        serde_json::from_value(v).map_err(|e| format!("PUT configuration: its answer: {e}"))
    }

    /// `GET /updater/v1/configuration`.
    pub fn configuration(&self, at: &ModuleAt) -> Result<Overview, String> {
        let v = self.call_module(at, "GET", "", None)?;
        serde_json::from_value(v).map_err(|e| format!("GET configuration: its answer: {e}"))
    }

    /// `PUT /updater/v1/configuration/{version}/dashboards`: what the
    /// dashboards' step did.
    pub fn put_configuration_dashboards(
        &self,
        at: &ModuleAt,
        version: &str,
        sha256: &str,
        dashboards: &Dashboards,
    ) -> Result<(), String> {
        let body = serde_json::to_value(DashboardsBody { sha256, dashboards })
            .map_err(|e| e.to_string())?;
        let rest = format!("/{version}/dashboards");
        self.call_module(at, "PUT", &rest, Some(&body)).map(|_| ())
    }

    /// A decision on a draft (`rest` after the configuration's path):
    /// the answer's status and JSON, a refusal included; `Err` only when
    /// the module did not answer.
    pub fn decide_configuration(
        &self,
        at: &ModuleAt,
        method: &str,
        rest: &str,
        body: &serde_json::Value,
    ) -> Result<(u16, serde_json::Value), String> {
        self.call_module_answer(at, method, rest, Some(body))
    }
}
