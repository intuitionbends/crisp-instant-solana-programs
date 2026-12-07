//! The Up/Down rule (module 1): Up wins if the line is higher at the first reading at or after the settle time than
//! at entry, Down if it is lower; an unchanged line is a tie. F1 duels and Dota 2 leads both use it, each with its
//! own timing in the terms the order carries.
//!
//! A restatement of `crisp-instant-evm/src/modules/UpDownModule.sol` with the same checks in the same order and the
//! same codes. What changes is the encoding: terms are 20 little-endian bytes instead of four ABI words, and a line
//! is one little-endian `i64` (8 bytes) instead of an ABI word. A terms field or line of the wrong size is refused
//! with the same code BSC gives a word too wide for its field.

use crate::{Outcome, Reading, Side};

pub const MODULE_ID: u32 = 1;

// Refusal codes, as UpDownModule's.
pub const BAD_SIDE: u16 = 1;
pub const BAD_TERMS: u16 = 2;
pub const LATE_ABOVE_CAP: u16 = 3;
pub const LAG_ABOVE_CAP: u16 = 4;
pub const ENTRY_COUNT: u16 = 5;
pub const ENTRY_OUT_OF_RANGE: u16 = 6;
pub const BAD_LINE: u16 = 7;
pub const EVIDENCE_COUNT: u16 = 8;
pub const NOT_CONSECUTIVE: u16 = 9;
pub const NOT_FIRST_AT_OR_AFTER: u16 = 10;

/// The void reason of a trade whose first reading at or after its settle time came later than it signed for:
/// ASCII, left-aligned in 32 bytes, as on BSC.
pub const LATE_TICK: [u8; 32] = *b"late_tick\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";

/// What the order says about timing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Terms {
    /// Seconds from the entry reading's clock to the settle time.
    pub duration: u32,
    /// The reading the player's quote was priced on.
    pub quoted_seq: u64,
    /// How many readings after `quoted_seq` the entry may land.
    pub entry_lag: u32,
    /// How many seconds after the settle time the settling reading may come before the trade is void.
    pub max_late: u32,
}

/// Terms' size on the wire: duration u32, quoted_seq u64, entry_lag u32, max_late u32, little-endian.
pub const TERMS_LEN: usize = 20;

impl Terms {
    pub fn encode(&self) -> [u8; TERMS_LEN] {
        let mut b = [0u8; TERMS_LEN];
        b[0..4].copy_from_slice(&self.duration.to_le_bytes());
        b[4..12].copy_from_slice(&self.quoted_seq.to_le_bytes());
        b[12..16].copy_from_slice(&self.entry_lag.to_le_bytes());
        b[16..20].copy_from_slice(&self.max_late.to_le_bytes());
        b
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != TERMS_LEN {
            return None;
        }
        Some(Terms {
            duration: u32::from_le_bytes(b[0..4].try_into().unwrap()),
            quoted_seq: u64::from_le_bytes(b[4..12].try_into().unwrap()),
            entry_lag: u32::from_le_bytes(b[12..16].try_into().unwrap()),
            max_late: u32::from_le_bytes(b[16..20].try_into().unwrap()),
        })
    }
}

/// The most any trade may sign for, fixed when the module is built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    pub max_late: u32,
    pub max_entry_lag: u32,
}

/// The caps of the deployed module, as on BSC mainnet: 20 seconds late (Dota's own setting; F1 signs 3) and 3
/// readings of entry lag. A signer mistake cannot sign looser timing than this.
pub const DEPLOY_CAPS: Caps = Caps { max_late: 20, max_entry_lag: 3 };

/// What the vault keeps for an open trade: the entry line, the entry reading, the settle time and the lateness
/// limit, packed little-endian into 32 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub entry_line: i64,
    pub entry_seq: u64,
    pub settle_at: i64,
    pub max_late: u32,
}

impl State {
    pub fn pack(&self) -> [u8; 32] {
        let mut s = [0u8; 32];
        s[0..8].copy_from_slice(&self.entry_line.to_le_bytes());
        s[8..16].copy_from_slice(&self.entry_seq.to_le_bytes());
        s[16..24].copy_from_slice(&self.settle_at.to_le_bytes());
        s[24..28].copy_from_slice(&self.max_late.to_le_bytes());
        s
    }

    pub fn unpack(s: &[u8; 32]) -> Self {
        State {
            entry_line: i64::from_le_bytes(s[0..8].try_into().unwrap()),
            entry_seq: u64::from_le_bytes(s[8..16].try_into().unwrap()),
            settle_at: i64::from_le_bytes(s[16..24].try_into().unwrap()),
            max_late: u32::from_le_bytes(s[24..28].try_into().unwrap()),
        }
    }
}

/// A reading's line as module 1 reads it: one little-endian `i64`, or None for any other size.
pub fn line_of(r: &Reading) -> Option<i64> {
    (r.line_len == 8).then(|| i64::from_le_bytes(r.line[..8].try_into().unwrap()))
}

/// May this order open? The state to keep, or a refusal code. `side` and `terms` are the raw bytes from the order.
pub fn open(side: u8, terms: &[u8], entry: &[Reading], caps: &Caps) -> Result<State, u16> {
    if side > Side::Down as u8 {
        return Err(BAD_SIDE);
    }
    let t = match Terms::decode(terms) {
        Some(t) if t.duration != 0 => t,
        _ => return Err(BAD_TERMS),
    };
    if t.max_late > caps.max_late {
        return Err(LATE_ABOVE_CAP);
    }
    if t.entry_lag > caps.max_entry_lag {
        return Err(LAG_ABOVE_CAP);
    }
    if entry.len() != 1 {
        return Err(ENTRY_COUNT);
    }
    let r = &entry[0];
    if r.seq < t.quoted_seq || r.seq - t.quoted_seq > t.entry_lag as u64 {
        return Err(ENTRY_OUT_OF_RANGE);
    }
    let entry_line = line_of(r).ok_or(BAD_LINE)?;
    let settle_at = r.clock.checked_add(t.duration as i64).ok_or(BAD_LINE)?;
    Ok(State { entry_line, entry_seq: r.seq, settle_at, max_late: t.max_late })
}

/// A module's answer about an open trade.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// The evidence does not decide it, with the code saying why.
    NotYet(u16),
    /// Won, lost or tied.
    Decided(Outcome),
    /// Void, proven from the evidence, with its reason.
    Void([u8; 32]),
}

/// How did it come out? Evidence is two readings with consecutive `seq`: the first before the settle time and the
/// second at or after it, the first not before the entry reading. The oracle signs one reading per `seq`, so
/// nothing lies between them, and the second is the first at or after the settle time.
pub fn decide(side: u8, state: &State, evidence: &[Reading]) -> Decision {
    if evidence.len() != 2 {
        return Decision::NotYet(EVIDENCE_COUNT);
    }
    let (p, q) = (&evidence[0], &evidence[1]);
    if p.seq == u64::MAX || q.seq != p.seq + 1 || p.seq < state.entry_seq {
        return Decision::NotYet(NOT_CONSECUTIVE);
    }
    if !(p.clock < state.settle_at && q.clock >= state.settle_at) {
        return Decision::NotYet(NOT_FIRST_AT_OR_AFTER);
    }
    if q.clock as i128 - state.settle_at as i128 > state.max_late as i128 {
        return Decision::Void(LATE_TICK);
    }
    let Some(settle_line) = line_of(q) else {
        return Decision::NotYet(BAD_LINE);
    };
    // `side` was checked at open; a byte that is not Up reads as Down, as on BSC.
    Decision::Decided(outcome(Side::from_u8(side).unwrap_or(Side::Down), state.entry_line, settle_line))
}

/// Up wins if the line rose, Down if it fell; unchanged is a tie.
pub fn outcome(side: Side, entry_line: i64, settle_line: i64) -> Outcome {
    if settle_line == entry_line {
        Outcome::Tied
    } else if (settle_line > entry_line) == (side == Side::Up) {
        Outcome::Won
    } else {
        Outcome::Lost
    }
}
