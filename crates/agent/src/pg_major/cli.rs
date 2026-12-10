//! `qd postgres [drop-old]` (sdk decision 0030): which volume holds the
//! PostgreSQL data in use, the old majors' volumes kept since an upgrade,
//! and removing those once a person no longer wants to go back.
//!
//! Old volumes are never removed by themselves: going back to one is the
//! only way back without a restore, and only a person knows when the new
//! major has run long enough. `qd postgres` says how long each was kept.

use updater::state::{Phase, State};

use super::docker;
use super::record::Record;
use crate::paths::Paths;
use crate::postgres::Postgres;

/// The report: the volume in use, the kept and left ones, the last upgrade.
pub fn report(paths: &Paths) -> Result<String, String> {
    let pg = Postgres::new(paths, "");
    if !Record::exists(&pg.record) {
        return Ok("in use:   Compose's own volume (no major upgrade has happened)\n".into());
    }
    let record = Record::load(&pg.record)?;
    let now = chrono::Utc::now();
    let mut out = String::new();
    if let Some(v) = &record.active {
        out.push_str(&format!(
            "in use:   {} (PostgreSQL {}) since {}\n",
            v.volume,
            v.major,
            v.since.to_rfc3339()
        ));
    }
    for (what, list) in [("kept", &record.kept), ("left", &record.stale)] {
        for v in list {
            out.push_str(&format!(
                "{what}:     {} (PostgreSQL {}) for {} days\n",
                v.volume,
                v.major,
                (now - v.since).num_days()
            ));
        }
    }
    if let Some(last) = &record.last {
        out.push_str(&format!(
            "last:     {:?} at {}: {}\n",
            last.ended,
            last.at.to_rfc3339(),
            last.detail
        ));
    }
    if record.old().next().is_some() {
        out.push_str("drop:     qd postgres drop-old removes the kept and left volumes\n");
    }
    Ok(out)
}

/// The kept and left volumes removed (never the one in use); refused while
/// an update is under way (going back may need them). What it removed.
pub fn drop_old(paths: &Paths) -> Result<Vec<String>, String> {
    let pg = Postgres::new(paths, "");
    if let Some(s) = State::load(&paths.state_file())? {
        if !matches!(s.phase, Phase::Idle | Phase::Prepared { .. }) {
            return Err(format!(
                "an update is {}: the old volumes may be needed to go back",
                s.phase.name()
            ));
        }
    }
    let mut record = Record::load(&pg.record)?;
    let active = record.active.as_ref().map(|v| v.volume.clone());
    let mut removed = Vec::new();
    for v in record.old().cloned().collect::<Vec<_>>() {
        if Some(&v.volume) == active.as_ref() {
            continue;
        }
        pg.runner
            .run(&docker(["volume", "rm", &v.volume]))
            .map_err(|e| format!("{}: {e}", v.volume))?;
        record.kept.retain(|k| k.volume != v.volume);
        record.stale.retain(|k| k.volume != v.volume);
        record.save(&pg.record)?;
        tracing::warn!(volume = %v.volume, major = v.major, "an old PostgreSQL volume removed by a person");
        removed.push(format!("{} (PostgreSQL {})", v.volume, v.major));
    }
    Ok(removed)
}
