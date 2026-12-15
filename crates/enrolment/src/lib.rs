//! The enrolment service's records and rules (decision 0035): an
//! installation registers from the installer with its entity, a contact
//! e-mail and its domain, proves the e-mail with a code, and gets a
//! one-time token ([`token`]) that gives its code and its certificate
//! ([`service`]). The records ([`record`], [`store`]) keep who it is for,
//! where it downloads from ([`gate`]) and how much ([`usage`]).

pub mod gate;
pub mod record;
mod renew;
pub mod service;
pub mod store;
pub use agent::code::key_sha256 as index_key_sha256;
pub use agent::token;
pub mod usage;
