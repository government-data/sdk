//! What an upgrade checks (sdk decision 0029): the same inventory read from
//! the old server after its writers stopped and from the new one after the
//! restore, compared. Rows and their checksums, sequences, objects, grants,
//! roles and databases must be equal; an extension's version may differ
//! (the dump creates it at the new server's default), and is told.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The cluster's side (`sql/cluster.sql`).
pub const CLUSTER_SQL: &str = include_str!("sql/cluster.sql");
/// A database's side (`sql/database.sql`).
pub const DATABASE_SQL: &str = include_str!("sql/database.sql");

/// The settings every inventory's session reads rows with, so a row is the
/// same text on both servers whatever their `postgresql.conf` says.
pub const PGOPTIONS: &str = "-c TimeZone=UTC -c DateStyle=ISO,MDY -c IntervalStyle=postgres \
    -c extra_float_digits=1 -c bytea_output=hex -c statement_timeout=0";

/// What the cluster holds besides its databases' contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cluster {
    pub roles: BTreeMap<String, serde_json::Value>,
    pub members: Vec<String>,
    pub databases: BTreeMap<String, serde_json::Value>,
    pub settings: Vec<String>,
    /// template1's row, for the new cluster's locale (not compared).
    #[serde(default)]
    pub template1: serde_json::Value,
}

/// How many objects of each kind a database has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Objects {
    /// By `relkind`.
    pub relations: BTreeMap<String, u64>,
    pub functions: u64,
    pub constraints: u64,
    pub triggers: u64,
    pub policies: u64,
    pub schemas: u64,
    pub types: u64,
    pub large_objects: u64,
    pub default_acls: u64,
}

/// A database's contents, as counted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Database {
    /// Each table's rows and checksum, as text.
    pub tables: BTreeMap<String, (String, String)>,
    pub sequences: BTreeMap<String, String>,
    pub extensions: BTreeMap<String, String>,
    pub objects: Objects,
    pub acl: String,
}

/// A server's whole inventory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inventory {
    pub cluster: Cluster,
    pub databases: BTreeMap<String, Database>,
}

impl Inventory {
    /// The databases to count, from the cluster's side: every one but
    /// template0 (which takes no connection).
    pub fn database_names(cluster: &Cluster) -> Vec<String> {
        cluster.databases.keys().cloned().collect()
    }

    /// How many tables, rows and sequences it counted.
    pub fn totals(&self) -> (usize, u64, usize) {
        let tables = self.databases.values().map(|d| d.tables.len()).sum();
        let rows = self
            .databases
            .values()
            .flat_map(|d| d.tables.values())
            .map(|(rows, _)| rows.parse::<u64>().unwrap_or(0))
            .sum();
        let sequences = self.databases.values().map(|d| d.sequences.len()).sum();
        (tables, rows, sequences)
    }
}

/// What differs between `old` and `new` (empty: the same), and what is
/// only told (extensions at another version).
pub fn compare(old: &Inventory, new: &Inventory) -> (Vec<String>, Vec<String>) {
    let mut differs = Vec::new();
    let mut told = Vec::new();
    let c = (&old.cluster, &new.cluster);
    map_diff("role", &c.0.roles, &c.1.roles, &mut differs);
    if c.0.members != c.1.members {
        differs.push("role memberships differ".into());
    }
    map_diff("database", &c.0.databases, &c.1.databases, &mut differs);
    if c.0.settings != c.1.settings {
        differs.push("per-database settings differ".into());
    }
    for (name, before) in &old.databases {
        let Some(after) = new.databases.get(name) else {
            differs.push(format!("database {name} is missing"));
            continue;
        };
        database_diff(name, before, after, &mut differs, &mut told);
    }
    for name in new.databases.keys() {
        if !old.databases.contains_key(name) {
            differs.push(format!("database {name} is new"));
        }
    }
    (differs, told)
}

fn database_diff(
    db: &str,
    old: &Database,
    new: &Database,
    differs: &mut Vec<String>,
    told: &mut Vec<String>,
) {
    for (table, (rows, sum)) in &old.tables {
        match new.tables.get(table) {
            None => differs.push(format!("{db}: table {table} is missing")),
            Some((r, _)) if r != rows => {
                differs.push(format!("{db}: table {table} has {r} rows, not {rows}"));
            }
            Some((_, s)) if s != sum => {
                differs.push(format!("{db}: table {table}'s rows differ (checksum)"));
            }
            Some(_) => {}
        }
    }
    for table in new.tables.keys().filter(|t| !old.tables.contains_key(*t)) {
        differs.push(format!("{db}: table {table} is new"));
    }
    map_diff(
        &format!("{db}: sequence"),
        &old.sequences,
        &new.sequences,
        differs,
    );
    for (ext, version) in &old.extensions {
        match new.extensions.get(ext) {
            None => differs.push(format!("{db}: extension {ext} is missing")),
            Some(v) if v != version => told.push(format!("{db}: extension {ext} {version} → {v}")),
            Some(_) => {}
        }
    }
    for ext in new
        .extensions
        .keys()
        .filter(|e| !old.extensions.contains_key(*e))
    {
        differs.push(format!("{db}: extension {ext} is new"));
    }
    if old.objects != new.objects {
        differs.push(format!(
            "{db}: objects differ ({} before, {} after)",
            serde_json::to_string(&old.objects).unwrap_or_default(),
            serde_json::to_string(&new.objects).unwrap_or_default()
        ));
    }
    if old.acl != new.acl {
        differs.push(format!("{db}: grants differ"));
    }
}

fn map_diff<V: PartialEq>(
    what: &str,
    old: &BTreeMap<String, V>,
    new: &BTreeMap<String, V>,
    differs: &mut Vec<String>,
) {
    for (k, v) in old {
        match new.get(k) {
            None => differs.push(format!("{what} {k} is missing")),
            Some(n) if n != v => differs.push(format!("{what} {k} differs")),
            Some(_) => {}
        }
    }
    for k in new.keys().filter(|k| !old.contains_key(*k)) {
        differs.push(format!("{what} {k} is new"));
    }
}

/// `initdb`'s locale arguments for a cluster like the one `template1`
/// describes: its encoding, provider and locales.
pub fn initdb_locale(template1: &serde_json::Value) -> Result<Vec<String>, String> {
    let text = |k: &str| {
        template1
            .get(k)
            .and_then(|v| v.as_str())
            .map(str::to_string)
    };
    let encoding = text("encoding_name").ok_or("template1 has no encoding")?;
    let collate = text("datcollate").ok_or("template1 has no datcollate")?;
    let ctype = text("datctype").ok_or("template1 has no datctype")?;
    let mut args = vec![
        format!("--encoding={encoding}"),
        format!("--lc-collate={collate}"),
        format!("--lc-ctype={ctype}"),
    ];
    // datlocale (17) or daticulocale (15, 16).
    let locale = text("datlocale").or_else(|| text("daticulocale"));
    match text("datlocprovider").as_deref() {
        None | Some("c") => args.push("--locale-provider=libc".into()),
        Some("i") => {
            args.push("--locale-provider=icu".into());
            args.push(format!(
                "--icu-locale={}",
                locale.ok_or("template1's ICU locale is not said")?
            ));
        }
        Some("b") => {
            args.push("--locale-provider=builtin".into());
            args.push(format!(
                "--builtin-locale={}",
                locale.ok_or("template1's builtin locale is not said")?
            ));
        }
        Some(other) => return Err(format!("template1's locale provider {other:?} is unknown")),
    }
    Ok(args)
}
