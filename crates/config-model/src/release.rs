//! A release's files checked against its manifest and the installation
//! (decision 0024, point 5): the agent's checks before anything reaches
//! the core, and `qsdk config pack`'s before anything is written.

use std::collections::BTreeMap;

use semver::Version;

use crate::paths::{check_package_size, check_size, classify, Kind};
use crate::{secrets, sha256_hex, FileHash, Manifest, Refusal, MANIFEST};

/// What the installation expects of a release.
#[derive(Debug, Clone, Default)]
pub struct Expected {
    /// The repository it takes (`qd config init`); `None` takes any (pack).
    pub repository: Option<String>,
    /// The platform version installed; `None` skips the range (pack).
    pub platform: Option<Version>,
}

/// One dataset of the catalog: its mapping and its rules files, by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatasetFiles {
    pub dataset: String,
    pub mapping: String,
    /// `(file, yaml)`, sorted by file.
    pub rules: Vec<(String, String)>,
}

/// A release whose every check passed.
#[derive(Debug, Clone)]
pub struct Release {
    pub manifest: Manifest,
    /// Every file but the manifest, by path, as text.
    pub files: BTreeMap<String, String>,
}

impl Release {
    /// Checks `files` (every file of the archive, `configuration.yaml`
    /// among them, by path) against the manifest and `expected`.
    pub fn verify(
        mut files: BTreeMap<String, Vec<u8>>,
        expected: &Expected,
    ) -> Result<Self, Refusal> {
        let manifest = files
            .remove(MANIFEST)
            .ok_or_else(|| Refusal::Missing(MANIFEST.into()))?;
        let manifest = Manifest::parse(&text(MANIFEST, manifest)?)?;
        if let Some(want) = &expected.repository {
            if !want.eq_ignore_ascii_case(&manifest.repository) {
                return Err(Refusal::OtherRepository {
                    want: want.clone(),
                    got: manifest.repository.clone(),
                });
            }
        }
        if let Some(installed) = &expected.platform {
            if !manifest.platform.matches(installed) {
                return Err(Refusal::Platform {
                    range: manifest.platform.to_string(),
                    installed: installed.to_string(),
                });
            }
        }
        let listed: BTreeMap<&str, &str> = manifest
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.sha256.as_str()))
            .collect();
        if let Some(extra) = files.keys().find(|p| !listed.contains_key(p.as_str())) {
            return Err(Refusal::Unlisted(extra.clone()));
        }
        if let Some(missing) = listed.keys().find(|p| !files.contains_key(**p)) {
            return Err(Refusal::Missing((*missing).to_string()));
        }
        let total = files.values().map(|b| b.len() as u64).sum();
        check_package_size("the release's files", total)?;
        let mut texts = BTreeMap::new();
        for (path, bytes) in files {
            if sha256_hex(&bytes) != listed[path.as_str()] {
                return Err(Refusal::Hash(path));
            }
            let body = check_file(&path, bytes)?;
            texts.insert(path, body);
        }
        let release = Self {
            manifest,
            files: texts,
        };
        release.catalog()?;
        release.documents()?;
        Ok(release)
    }

    /// `catalog/dimensions.yaml` and `catalog/governed.yaml`, if carried,
    /// checked (quality decision 0111).
    pub fn documents(&self) -> Result<(), Refusal> {
        let datasets: Vec<String> = self.catalog()?.into_iter().map(|d| d.dataset).collect();
        for (path, body) in &self.files {
            let why = match classify(path)? {
                Kind::Dimensions => crate::dimensions::check(body),
                Kind::Governed => crate::governed::check(body, &datasets),
                _ => continue,
            };
            if !why.is_empty() {
                return Err(Refusal::Invalid {
                    path: path.clone(),
                    why: why.join("; "),
                });
            }
        }
        Ok(())
    }

    /// The catalog's datasets, by name, each with its mapping; a rules
    /// folder without a mapping is refused.
    pub fn catalog(&self) -> Result<Vec<DatasetFiles>, Refusal> {
        let mut datasets: BTreeMap<String, DatasetFiles> = BTreeMap::new();
        let mut rules: Vec<(String, String, String)> = Vec::new();
        for (path, body) in &self.files {
            match classify(path)? {
                Kind::Mapping { dataset } => {
                    let files = DatasetFiles {
                        dataset: dataset.clone(),
                        mapping: body.clone(),
                        rules: Vec::new(),
                    };
                    datasets.insert(dataset, files);
                }
                Kind::Rules { dataset, file } => rules.push((dataset, file, body.clone())),
                Kind::Manifest
                | Kind::Dashboards
                | Kind::Source { .. }
                | Kind::Layouts { .. }
                | Kind::Campaign { .. }
                | Kind::Schedule { .. }
                | Kind::Dimensions
                | Kind::Governed
                | Kind::Seed => {}
            }
        }
        for (dataset, file, body) in rules {
            let d = datasets
                .get_mut(&dataset)
                .ok_or(Refusal::NoMapping(dataset))?;
            d.rules.push((file, body));
        }
        Ok(datasets.into_values().collect())
    }

    /// The sources the release declares (`catalog/sources/<source>.yaml`),
    /// by name, each with its YAML: their driver and fields, no secret.
    pub fn sources(&self) -> Vec<(String, String)> {
        self.files
            .iter()
            .filter_map(|(p, b)| match classify(p) {
                Ok(Kind::Source { name }) => Some((name, b.clone())),
                _ => None,
            })
            .collect()
    }

    /// The files sources' formats the release carries
    /// (`catalog/sources/<source>/layouts/<series>.yaml`): source, series
    /// and YAML each, checked by quality.
    pub fn layouts(&self) -> Vec<(String, String, String)> {
        self.files
            .iter()
            .filter_map(|(p, b)| match classify(p) {
                Ok(Kind::Layouts { source, series }) => Some((source, series, b.clone())),
                _ => None,
            })
            .collect()
    }

    /// The campaigns the release carries (`catalog/campaigns/<name>.yaml`),
    /// by name with their YAML.
    pub fn campaigns(&self) -> Vec<(String, String)> {
        self.files
            .iter()
            .filter_map(|(p, b)| match classify(p) {
                Ok(Kind::Campaign { name }) => Some((name, b.clone())),
                _ => None,
            })
            .collect()
    }

    /// The schedules the release carries (`catalog/schedules/<name>.yaml`),
    /// by name with their YAML.
    pub fn schedules(&self) -> Vec<(String, String)> {
        self.files
            .iter()
            .filter_map(|(p, b)| match classify(p) {
                Ok(Kind::Schedule { name }) => Some((name, b.clone())),
                _ => None,
            })
            .collect()
    }

    /// The map form's documents (`catalog/dimensions.yaml`,
    /// `catalog/governed.yaml`, quality decision 0111), by path with their
    /// YAML: sent to the core with the release.
    pub fn form_documents(&self) -> Vec<(String, String)> {
        self.files
            .iter()
            .filter(|(p, _)| matches!(classify(p), Ok(Kind::Dimensions | Kind::Governed)))
            .map(|(p, b)| (p.clone(), b.clone()))
            .collect()
    }

    /// The seed's files (`seed/README.md`, `seed/steps/*.yaml`), by path:
    /// carried for the config kit, never sent to the core.
    pub fn seed(&self) -> Vec<(&str, &str)> {
        self.files
            .iter()
            .filter(|(p, _)| matches!(classify(p), Ok(Kind::Seed)))
            .map(|(p, b)| (p.as_str(), b.as_str()))
            .collect()
    }

    /// Its seed's steps (`seed/steps/<step>.yaml`), sorted, each with its
    /// `description` (empty when it has none or does not read): what
    /// Settings shows before a seed (core decision 0114).
    pub fn seed_steps(&self) -> Vec<SeedStep> {
        #[derive(serde::Deserialize)]
        struct Head {
            #[serde(default)]
            description: String,
        }
        let mut out: Vec<SeedStep> = self
            .seed()
            .into_iter()
            .filter_map(|(p, body)| {
                let name = p.strip_prefix("seed/steps/")?;
                let step = name
                    .strip_suffix(".yaml")
                    .or_else(|| name.strip_suffix(".yml"))?;
                if step.contains('/') {
                    return None;
                }
                let description = serde_saphyr::from_str::<Head>(body)
                    .map(|h| h.description.trim().to_string())
                    .unwrap_or_default();
                Some(SeedStep {
                    step: step.to_string(),
                    description,
                })
            })
            .collect();
        out.sort_by(|a, b| a.step.cmp(&b.step));
        out
    }

    /// The dashboards' files, by path under `dashboards/`.
    pub fn dashboards(&self) -> Vec<(&str, &str)> {
        self.files
            .iter()
            .filter_map(|(p, b)| Some((p.strip_prefix("dashboards/")?, b.as_str())))
            .collect()
    }
}

/// A seed step of a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeedStep {
    pub step: String,
    pub description: String,
}

/// The manifest's entries for `files` (path to bytes), sorted, after the
/// allowlist, size and secret checks: what `qsdk config pack` records.
pub fn hashes(files: &BTreeMap<String, Vec<u8>>) -> Result<Vec<FileHash>, Refusal> {
    let mut total = 0u64;
    let mut out = Vec::new();
    for (path, bytes) in files {
        if classify(path)? == Kind::Manifest {
            continue;
        }
        total += bytes.len() as u64;
        check_file(path, bytes.clone())?;
        out.push(FileHash {
            path: path.clone(),
            sha256: sha256_hex(bytes),
        });
    }
    check_package_size("the release's files", total)?;
    Ok(out)
}

/// A file's checks: allowed, within its size, text, no secret.
fn check_file(path: &str, bytes: Vec<u8>) -> Result<String, Refusal> {
    classify(path)?;
    check_size(path, bytes.len() as u64)?;
    let body = text(path, bytes)?;
    secrets::check(path, &body)?;
    Ok(body)
}

fn text(path: &str, bytes: Vec<u8>) -> Result<String, Refusal> {
    String::from_utf8(bytes).map_err(|_| Refusal::NotText(path.to_string()))
}
