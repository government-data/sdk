//! Where the records live (decision 0035): one DynamoDB table, its items
//! told apart by their key's prefix, every change made with a condition on
//! the revision read (optimistic, so two writers never lose one another's
//! change). An in-memory store for tests and the local service.
//!
//! - `i#<id>`: an installation ([`Installation`], JSON in `record`);
//! - `t#<token sha256>`: the installation a token belongs to;
//! - `s#<SERIAL>`: the installation a certificate serial belongs to (what
//!   CloudTrail names a session by);
//! - `u#<id>#<YYYY-MM>`: an installation's downloads in a month ([`Usage`]);
//! - `l#<log file>`: a CloudTrail log file already counted;
//! - `r#<registration>`: a registration waiting for its e-mailed code
//!   ([`Registration`]);
//! - `b#<kind>#<value>`: a block on registering (`email`, `email-domain`,
//!   `ip`) and why;
//! - `c#<counter>`: a counter (refused tokens per address per hour,
//!   registrations per address or e-mail per day).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use aws_client::client::AwsError;
use aws_client::dynamodb::{Condition, Item, Table, Written, KEY};
use serde::{Deserialize, Serialize};

use crate::record::Installation;

/// An installation's downloads in one month.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub bucket_bytes: u64,
    pub bucket_objects: u64,
    pub layers: u64,
    pub manifests: u64,
    /// What it pulled: index channels, package and agent versions, image tags.
    #[serde(default)]
    pub pulled: BTreeSet<String>,
    /// Address → last seen (unix seconds).
    #[serde(default)]
    pub addresses: BTreeMap<String, i64>,
    pub last_seen: i64,
}

/// Items kept per usage's pulled set and addresses.
const KEPT: usize = 50;

impl Usage {
    pub fn add(&mut self, other: &Usage) {
        self.bucket_bytes += other.bucket_bytes;
        self.bucket_objects += other.bucket_objects;
        self.layers += other.layers;
        self.manifests += other.manifests;
        self.pulled.extend(other.pulled.iter().cloned());
        while self.pulled.len() > KEPT {
            let first = self.pulled.iter().next().cloned();
            first.map(|f| self.pulled.remove(&f));
        }
        for (a, t) in &other.addresses {
            let e = self.addresses.entry(a.clone()).or_insert(*t);
            *e = (*e).max(*t);
        }
        while self.addresses.len() > KEPT {
            let oldest = self
                .addresses
                .iter()
                .min_by_key(|(_, t)| **t)
                .map(|(a, _)| a.clone());
            oldest.map(|a| self.addresses.remove(&a));
        }
        self.last_seen = self.last_seen.max(other.last_seen);
    }
}

/// A store error: AWS's, or a record that does not read.
pub type StoreResult<T> = Result<T, String>;

/// The records, wherever they are.
pub trait Store {
    /// An installation and the revision it was read at.
    fn get(&self, id: &str) -> StoreResult<Option<(Installation, u64)>>;
    /// A new installation and its token; refused if the id exists.
    fn create(&self, installation: &Installation) -> StoreResult<()>;
    /// Write `installation` when it is still at `revision`: false when it
    /// changed meanwhile (read again and retry).
    fn update(&self, installation: &Installation, revision: u64) -> StoreResult<bool>;
    fn list(&self) -> StoreResult<Vec<Installation>>;
    /// The installation a token's hash belongs to.
    fn by_token(&self, token_sha256: &str) -> StoreResult<Option<String>>;
    fn put_token(&self, token_sha256: &str, id: &str) -> StoreResult<()>;
    fn delete_token(&self, token_sha256: &str) -> StoreResult<()>;
    /// The installation a certificate serial (hex) belongs to.
    fn by_serial(&self, serial: &str) -> StoreResult<Option<String>>;
    fn put_serial(&self, serial: &str, id: &str) -> StoreResult<()>;
    fn usage(&self, id: &str, month: &str) -> StoreResult<(Usage, u64)>;
    fn put_usage(&self, id: &str, month: &str, usage: &Usage, revision: u64) -> StoreResult<bool>;
    /// Mark a log file counted: false when it already was.
    fn claim_log(&self, file: &str) -> StoreResult<bool>;
    /// Take a claim back (counting it failed: it is counted again).
    fn release_log(&self, file: &str) -> StoreResult<()>;
    /// Add one to the counter `name`; its value after.
    fn bump(&self, name: &str) -> StoreResult<u64>;
    fn count(&self, name: &str) -> StoreResult<u64>;
    fn registration(&self, id: &str) -> StoreResult<Option<(Registration, u64)>>;
    /// Write a registration when still at `revision` (0: new).
    fn put_registration(&self, r: &Registration, revision: u64) -> StoreResult<bool>;
    /// The reason a block (`kind`, `value`) holds, if it does.
    fn blocked(&self, kind: &str, value: &str) -> StoreResult<Option<String>>;
    /// Set (`Some(reason)`) or lift (`None`) a block.
    fn set_block(&self, kind: &str, value: &str, reason: Option<&str>) -> StoreResult<()>;
    /// Every block: (kind, value, reason).
    fn blocks(&self) -> StoreResult<Vec<(String, String, String)>>;
}

/// A registration from the installer, waiting for its e-mailed code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registration {
    pub id: String,
    /// The installation id it will have.
    pub installation: String,
    pub entity: String,
    pub email: String,
    pub domain: String,
    /// SHA-256 of the registration id, `:` and the code.
    pub code_sha256: String,
    pub expires: i64,
    pub tries: u32,
    pub from: String,
    pub created: i64,
    /// Done: verified once.
    #[serde(default)]
    pub verified: bool,
}

fn serial_key(serial: &str) -> String {
    format!("s#{}", serial.replace(':', "").to_ascii_uppercase())
}

/// The DynamoDB table.
#[derive(Debug)]
pub struct Dynamo {
    pub table: Table,
}

fn aws(e: AwsError) -> String {
    e.to_string()
}

fn item(pairs: &[(&str, String)]) -> Item {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect()
}

impl Dynamo {
    fn read<T: for<'de> Deserialize<'de>>(&self, key: &str) -> StoreResult<Option<(T, u64)>> {
        let Some(found) = self.table.get(key).map_err(aws)? else {
            return Ok(None);
        };
        let body = found
            .get("record")
            .ok_or_else(|| format!("{key} has no record"))?;
        let value = serde_json::from_str(body).map_err(|e| format!("{key} does not read: {e}"))?;
        let rev = found.get("rev").and_then(|r| r.parse().ok()).unwrap_or(0);
        Ok(Some((value, rev)))
    }

    fn write<T: Serialize>(
        &self,
        key: &str,
        value: &T,
        revision: Option<u64>,
        extra: &[(&str, String)],
    ) -> StoreResult<bool> {
        let body = serde_json::to_string(value).map_err(|e| e.to_string())?;
        let next = revision.map_or(1, |r| r + 1);
        let mut it = item(&[
            (KEY, key.to_string()),
            ("record", body),
            ("rev", next.to_string()),
        ]);
        it.extend(extra.iter().map(|(k, v)| ((*k).to_string(), v.clone())));
        let condition = match revision {
            None => Condition::absent(),
            Some(0) => Condition::absent(),
            Some(r) => Condition::equals(&[("rev", &r.to_string())]),
        };
        Ok(self.table.put(&it, Some(&condition)).map_err(aws)? == Written::Done)
    }

    fn pointer(&self, key: &str) -> StoreResult<Option<String>> {
        Ok(self
            .table
            .get(key)
            .map_err(aws)?
            .and_then(|i| i.get("installation").cloned()))
    }

    fn put_pointer(&self, key: &str, id: &str) -> StoreResult<()> {
        self.table
            .put(
                &item(&[(KEY, key.to_string()), ("installation", id.to_string())]),
                None,
            )
            .map_err(aws)
            .map(|_| ())
    }
}

impl Store for Dynamo {
    fn get(&self, id: &str) -> StoreResult<Option<(Installation, u64)>> {
        self.read(&format!("i#{id}"))
    }

    fn create(&self, installation: &Installation) -> StoreResult<()> {
        let key = format!("i#{}", installation.id);
        let status = installation.status.as_str().to_string();
        if !self.write(&key, installation, None, &[("status", status)])? {
            return Err(format!("installation {} exists already", installation.id));
        }
        self.put_token(&installation.token_sha256, &installation.id)
    }

    fn update(&self, installation: &Installation, revision: u64) -> StoreResult<bool> {
        let key = format!("i#{}", installation.id);
        let status = installation.status.as_str().to_string();
        self.write(
            &key,
            installation,
            Some(revision.max(1)),
            &[("status", status)],
        )
    }

    fn list(&self) -> StoreResult<Vec<Installation>> {
        let mut all = Vec::new();
        for it in self.table.scan("i#").map_err(aws)? {
            let body = it
                .get("record")
                .ok_or("an installation without its record")?;
            all.push(serde_json::from_str(body).map_err(|e| e.to_string())?);
        }
        Ok(all)
    }

    fn by_token(&self, token_sha256: &str) -> StoreResult<Option<String>> {
        self.pointer(&format!("t#{token_sha256}"))
    }

    fn put_token(&self, token_sha256: &str, id: &str) -> StoreResult<()> {
        self.put_pointer(&format!("t#{token_sha256}"), id)
    }

    fn delete_token(&self, token_sha256: &str) -> StoreResult<()> {
        self.table
            .delete(&format!("t#{token_sha256}"), None)
            .map_err(aws)
            .map(|_| ())
    }

    fn by_serial(&self, serial: &str) -> StoreResult<Option<String>> {
        self.pointer(&serial_key(serial))
    }

    fn put_serial(&self, serial: &str, id: &str) -> StoreResult<()> {
        self.put_pointer(&serial_key(serial), id)
    }

    fn usage(&self, id: &str, month: &str) -> StoreResult<(Usage, u64)> {
        Ok(self.read(&format!("u#{id}#{month}"))?.unwrap_or_default())
    }

    fn put_usage(&self, id: &str, month: &str, usage: &Usage, revision: u64) -> StoreResult<bool> {
        let rev = (revision > 0).then_some(revision);
        self.write(&format!("u#{id}#{month}"), usage, rev, &[])
    }

    fn claim_log(&self, file: &str) -> StoreResult<bool> {
        let it = item(&[(KEY, format!("l#{file}"))]);
        Ok(self
            .table
            .put(&it, Some(&Condition::absent()))
            .map_err(aws)?
            == Written::Done)
    }

    fn release_log(&self, file: &str) -> StoreResult<()> {
        self.table
            .delete(&format!("l#{file}"), None)
            .map_err(aws)
            .map(|_| ())
    }

    fn bump(&self, name: &str) -> StoreResult<u64> {
        let key = format!("c#{name}");
        for _ in 0..5 {
            let (count, rev): (u64, u64) = self.read(&key)?.unwrap_or((0, 0));
            if self.write(&key, &(count + 1), (rev > 0).then_some(rev), &[])? {
                return Ok(count + 1);
            }
        }
        Err("a counter is busy".into())
    }

    fn count(&self, name: &str) -> StoreResult<u64> {
        Ok(self
            .read::<u64>(&format!("c#{name}"))?
            .map_or(0, |(c, _)| c))
    }

    fn registration(&self, id: &str) -> StoreResult<Option<(Registration, u64)>> {
        self.read(&format!("r#{id}"))
    }

    fn put_registration(&self, r: &Registration, revision: u64) -> StoreResult<bool> {
        self.write(
            &format!("r#{}", r.id),
            r,
            (revision > 0).then_some(revision),
            &[],
        )
    }

    fn blocked(&self, kind: &str, value: &str) -> StoreResult<Option<String>> {
        Ok(self
            .table
            .get(&format!("b#{kind}#{value}"))
            .map_err(aws)?
            .map(|i| i.get("reason").cloned().unwrap_or_default()))
    }

    fn set_block(&self, kind: &str, value: &str, reason: Option<&str>) -> StoreResult<()> {
        let key = format!("b#{kind}#{value}");
        match reason {
            Some(r) => self
                .table
                .put(&item(&[(KEY, key), ("reason", r.to_string())]), None)
                .map(|_| ()),
            None => self.table.delete(&key, None).map(|_| ()),
        }
        .map_err(aws)
    }

    fn blocks(&self) -> StoreResult<Vec<(String, String, String)>> {
        Ok(self
            .table
            .scan("b#")
            .map_err(aws)?
            .into_iter()
            .filter_map(|i| {
                let key = i.get(KEY)?.strip_prefix("b#")?.to_string();
                let (kind, value) = key.split_once('#')?;
                Some((
                    kind.into(),
                    value.into(),
                    i.get("reason").cloned().unwrap_or_default(),
                ))
            })
            .collect())
    }
}

/// Everything in memory: tests and `enrol-service serve --memory`.
#[derive(Debug, Default)]
pub struct Memory {
    installations: RefCell<BTreeMap<String, (Installation, u64)>>,
    pointers: RefCell<BTreeMap<String, String>>,
    usage: RefCell<BTreeMap<String, (Usage, u64)>>,
    logs: RefCell<BTreeSet<String>>,
    counters: RefCell<BTreeMap<String, u64>>,
    registrations: RefCell<BTreeMap<String, (Registration, u64)>>,
    blocks: RefCell<BTreeMap<(String, String), String>>,
}

impl Store for Memory {
    fn get(&self, id: &str) -> StoreResult<Option<(Installation, u64)>> {
        Ok(self.installations.borrow().get(id).cloned())
    }

    fn create(&self, installation: &Installation) -> StoreResult<()> {
        let mut all = self.installations.borrow_mut();
        if all.contains_key(&installation.id) {
            return Err(format!("installation {} exists already", installation.id));
        }
        all.insert(installation.id.clone(), (installation.clone(), 1));
        drop(all);
        self.put_token(&installation.token_sha256, &installation.id)
    }

    fn update(&self, installation: &Installation, revision: u64) -> StoreResult<bool> {
        let mut all = self.installations.borrow_mut();
        match all.get(&installation.id) {
            Some((_, r)) if *r == revision => {
                all.insert(
                    installation.id.clone(),
                    (installation.clone(), revision + 1),
                );
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn list(&self) -> StoreResult<Vec<Installation>> {
        Ok(self
            .installations
            .borrow()
            .values()
            .map(|(i, _)| i.clone())
            .collect())
    }

    fn by_token(&self, token_sha256: &str) -> StoreResult<Option<String>> {
        Ok(self
            .pointers
            .borrow()
            .get(&format!("t#{token_sha256}"))
            .cloned())
    }

    fn put_token(&self, token_sha256: &str, id: &str) -> StoreResult<()> {
        self.pointers
            .borrow_mut()
            .insert(format!("t#{token_sha256}"), id.into());
        Ok(())
    }

    fn delete_token(&self, token_sha256: &str) -> StoreResult<()> {
        self.pointers
            .borrow_mut()
            .remove(&format!("t#{token_sha256}"));
        Ok(())
    }

    fn by_serial(&self, serial: &str) -> StoreResult<Option<String>> {
        Ok(self.pointers.borrow().get(&serial_key(serial)).cloned())
    }

    fn put_serial(&self, serial: &str, id: &str) -> StoreResult<()> {
        self.pointers
            .borrow_mut()
            .insert(serial_key(serial), id.into());
        Ok(())
    }

    fn usage(&self, id: &str, month: &str) -> StoreResult<(Usage, u64)> {
        Ok(self
            .usage
            .borrow()
            .get(&format!("{id}#{month}"))
            .cloned()
            .unwrap_or_default())
    }

    fn put_usage(&self, id: &str, month: &str, usage: &Usage, revision: u64) -> StoreResult<bool> {
        let key = format!("{id}#{month}");
        let mut all = self.usage.borrow_mut();
        let current = all.get(&key).map_or(0, |(_, r)| *r);
        if current != revision {
            return Ok(false);
        }
        all.insert(key, (usage.clone(), revision + 1));
        Ok(true)
    }

    fn claim_log(&self, file: &str) -> StoreResult<bool> {
        Ok(self.logs.borrow_mut().insert(file.into()))
    }

    fn release_log(&self, file: &str) -> StoreResult<()> {
        self.logs.borrow_mut().remove(file);
        Ok(())
    }

    fn bump(&self, name: &str) -> StoreResult<u64> {
        let mut f = self.counters.borrow_mut();
        let c = f.entry(name.into()).or_insert(0);
        *c += 1;
        Ok(*c)
    }

    fn count(&self, name: &str) -> StoreResult<u64> {
        Ok(self.counters.borrow().get(name).copied().unwrap_or(0))
    }

    fn registration(&self, id: &str) -> StoreResult<Option<(Registration, u64)>> {
        Ok(self.registrations.borrow().get(id).cloned())
    }

    fn put_registration(&self, r: &Registration, revision: u64) -> StoreResult<bool> {
        let mut all = self.registrations.borrow_mut();
        let current = all.get(&r.id).map_or(0, |(_, v)| *v);
        if current != revision {
            return Ok(false);
        }
        all.insert(r.id.clone(), (r.clone(), revision + 1));
        Ok(true)
    }

    fn blocked(&self, kind: &str, value: &str) -> StoreResult<Option<String>> {
        Ok(self
            .blocks
            .borrow()
            .get(&(kind.to_string(), value.to_string()))
            .cloned())
    }

    fn set_block(&self, kind: &str, value: &str, reason: Option<&str>) -> StoreResult<()> {
        let key = (kind.to_string(), value.to_string());
        match reason {
            Some(r) => self.blocks.borrow_mut().insert(key, r.into()),
            None => self.blocks.borrow_mut().remove(&key),
        };
        Ok(())
    }

    fn blocks(&self) -> StoreResult<Vec<(String, String, String)>> {
        Ok(self
            .blocks
            .borrow()
            .iter()
            .map(|((k, v), r)| (k.clone(), v.clone(), r.clone()))
            .collect())
    }
}

/// Read, change and write an installation, again when another writer got
/// there first (at most five times). `change` says whether to write.
pub fn modify(
    store: &dyn Store,
    id: &str,
    mut change: impl FnMut(&mut Installation) -> Result<bool, String>,
) -> Result<Installation, String> {
    for _ in 0..5 {
        let (mut installation, rev) = store
            .get(id)?
            .ok_or_else(|| format!("no installation {id}"))?;
        if !change(&mut installation)? {
            return Ok(installation);
        }
        if store.update(&installation, rev)? {
            return Ok(installation);
        }
    }
    Err(format!("installation {id} kept changing: try again"))
}
