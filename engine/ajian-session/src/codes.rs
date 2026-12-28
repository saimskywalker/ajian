//! The numbers that stand for enums in a session file.
//!
//! They are written out here and never derived from the order of the Rust
//! variants, so reordering or adding a variant cannot change the meaning of
//! files already on disk. A number may be added; one in use never changes.

use ajian_model::{Kind, Origin, Provenance, State};

use crate::{Error, Health, Result};

pub(crate) const fn kind(kind: Kind) -> i64 {
    match kind {
        Kind::Other => 0,
        Kind::Photo => 1,
        Kind::Video => 2,
        Kind::Document => 3,
        Kind::Audio => 4,
        Kind::Archive => 5,
    }
}

pub(crate) const fn to_kind(code: i64) -> Result<Kind> {
    Ok(match code {
        0 => Kind::Other,
        1 => Kind::Photo,
        2 => Kind::Video,
        3 => Kind::Document,
        4 => Kind::Audio,
        5 => Kind::Archive,
        _ => return Err(Error::Corrupt("unknown kind code")),
    })
}

pub(crate) const fn state(state: State) -> i64 {
    match state {
        State::Deleted => 0,
        State::Existing => 1,
    }
}

pub(crate) const fn to_state(code: i64) -> Result<State> {
    Ok(match code {
        0 => State::Deleted,
        1 => State::Existing,
        _ => return Err(Error::Corrupt("unknown state code")),
    })
}

pub(crate) const fn origin(origin: Origin) -> i64 {
    match origin {
        Origin::Filesystem => 0,
        Origin::Carved => 1,
    }
}

pub(crate) const fn to_origin(code: i64) -> Result<Origin> {
    Ok(match code {
        0 => Origin::Filesystem,
        1 => Origin::Carved,
        _ => return Err(Error::Corrupt("unknown origin code")),
    })
}

pub(crate) const fn provenance(provenance: Provenance) -> i64 {
    match provenance {
        Provenance::Filesystem => 0,
        Provenance::Journal => 1,
        Provenance::RecycleBin => 2,
        Provenance::Content => 3,
        Provenance::Derived => 4,
    }
}

pub(crate) const fn to_provenance(code: i64) -> Result<Provenance> {
    Ok(match code {
        0 => Provenance::Filesystem,
        1 => Provenance::Journal,
        2 => Provenance::RecycleBin,
        3 => Provenance::Content,
        4 => Provenance::Derived,
        _ => return Err(Error::Corrupt("unknown provenance code")),
    })
}

pub(crate) const fn health(health: Health) -> i64 {
    match health {
        Health::Unknown => 0,
        Health::Intact => 1,
        Health::Partial => 2,
        Health::Damaged => 3,
    }
}

pub(crate) const fn to_health(code: i64) -> Result<Health> {
    Ok(match code {
        0 => Health::Unknown,
        1 => Health::Intact,
        2 => Health::Partial,
        3 => Health::Damaged,
        _ => return Err(Error::Corrupt("unknown health code")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::KINDS;

    #[test]
    fn every_code_decodes_to_what_was_encoded() {
        for k in KINDS {
            assert_eq!(to_kind(kind(k)).unwrap(), k);
        }
        for s in [State::Deleted, State::Existing] {
            assert_eq!(to_state(state(s)).unwrap(), s);
        }
        for o in [Origin::Filesystem, Origin::Carved] {
            assert_eq!(to_origin(origin(o)).unwrap(), o);
        }
        for p in [
            Provenance::Filesystem,
            Provenance::Journal,
            Provenance::RecycleBin,
            Provenance::Content,
            Provenance::Derived,
        ] {
            assert_eq!(to_provenance(provenance(p)).unwrap(), p);
        }
        for h in Health::ALL {
            assert_eq!(to_health(health(h)).unwrap(), h);
        }
    }

    /// These numbers are in files on users' disks. If this test fails, the
    /// change breaks every existing session.
    #[test]
    fn codes_on_disk_do_not_move() {
        assert_eq!(KINDS.map(kind), [1, 2, 3, 4, 5, 0]);
        assert_eq!([state(State::Deleted), state(State::Existing)], [0, 1]);
        assert_eq!([origin(Origin::Filesystem), origin(Origin::Carved)], [0, 1]);
        assert_eq!(provenance(Provenance::Derived), 4);
        assert_eq!(Health::ALL.map(health), [0, 1, 2, 3]);
    }

    #[test]
    fn unknown_codes_are_errors() {
        assert!(to_kind(6).is_err());
        assert!(to_kind(-1).is_err());
        assert!(to_state(2).is_err());
        assert!(to_origin(2).is_err());
        assert!(to_provenance(5).is_err());
        assert!(to_health(i64::MAX).is_err());
    }
}
