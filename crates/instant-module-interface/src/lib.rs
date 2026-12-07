//! The rule-module ABI of the Instant Markets vault on Solana.
//!
//! A rule module is a program that holds no money and no state. The vault asks it two questions by CPI, with no
//! accounts, so it cannot write anything or move money: may these orders open trades on these readings, and how
//! did these trades come out on these readings. The vault does every check about money, players, limits and
//! signatures before asking, and all the arithmetic after.
//!
//! This is `IRuleModule` from the BSC vault (`crisp-instant-evm/src/RuleModule.sol`) made Solana's way:
//!
//! - **Batched.** A transaction may hold 30 or more trades, and every CPI counts against the 64-entry instruction
//!   trace, so the vault asks about a whole chunk of items in one call instead of one call per trade.
//! - **Return data.** Answers come back through `sol_set_return_data`, at most 1,024 bytes, which is what bounds a
//!   chunk: 30 open answers or 29 decide answers. The vault clears the return data before each call and accepts an
//!   answer only from the module's own program id and only of the exact expected length.
//! - **Binary, little-endian.** No ABI words. A reading's line and an order's terms are bytes whose layout belongs to
//!   the module (Up/Down: one `i64` line, 20 bytes of terms).
//!
//! A module must never fail: a malformed item gets a refusal code, and a malformed request gets no answer at all
//! (which the vault reads as `ModuleFailed`). On Solana a failing CPI fails the whole transaction, unlike EVM's
//! `staticcall`, so a module that errors would stop every trade in the batch.
//!
//! Request (vault → module), instruction data:
//!
//! ```text
//! OPEN   = [0][n] then n × { market_id u64, side u8, terms_len u8, terms, readings_len u8, readings }
//! DECIDE = [1][n] then n × { market_id u64, side u8, state [32],          readings_len u8, readings }
//! reading = market_id u64, seq u64, clock i64, line_len u8, line
//! ```
//!
//! Answer (module → vault), return data:
//!
//! ```text
//! OPEN   = n × { refusal u16, state [32] }                 refusal 0 = may open, keep `state`
//! DECIDE = n × { outcome u8, refusal u16, void_reason [32] } outcome as `Outcome`
//! ```

#![no_std]

extern crate alloc;

use alloc::vec::Vec;

/// The two questions.
pub const OPEN: u8 = 0;
pub const DECIDE: u8 = 1;

/// The most bytes a reading's line may have.
pub const MAX_LINE: usize = 32;
/// The most bytes an order's terms may have.
pub const MAX_TERMS: usize = 64;
/// What a module keeps for an open trade.
pub const STATE_LEN: usize = 32;
/// The most return data a program may set.
pub const MAX_RETURN_DATA: usize = 1024;
pub const OPEN_ANSWER_LEN: usize = 2 + STATE_LEN;
pub const DECIDE_ANSWER_LEN: usize = 1 + 2 + 32;
/// The most items one call may ask about, so that every answer fits in the return data.
pub const MAX_OPEN_ITEMS: usize = MAX_RETURN_DATA / OPEN_ANSWER_LEN;
pub const MAX_DECIDE_ITEMS: usize = MAX_RETURN_DATA / DECIDE_ANSWER_LEN;

/// How a trade came out. `NotYet` means the evidence does not decide it. The numbers are the BSC vault's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Outcome {
    NotYet = 0,
    Won = 1,
    Lost = 2,
    Tied = 3,
    Void = 4,
}

impl Outcome {
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => Outcome::NotYet,
            1 => Outcome::Won,
            2 => Outcome::Lost,
            3 => Outcome::Tied,
            4 => Outcome::Void,
            _ => return None,
        })
    }
}

/// One reading of a market's line, as the oracle signed it. `clock` is the market's own rising counter (the race
/// or match clock in seconds); `line` is up to 32 bytes whose layout belongs to the market's rule module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    pub market_id: u64,
    pub seq: u64,
    pub clock: i64,
    pub line_len: u8,
    pub line: [u8; MAX_LINE],
}

impl Reading {
    /// A reading with the given line bytes, or None if the line is empty or longer than 32 bytes.
    pub fn new(market_id: u64, seq: u64, clock: i64, line: &[u8]) -> Option<Self> {
        if line.is_empty() || line.len() > MAX_LINE {
            return None;
        }
        let mut l = [0u8; MAX_LINE];
        l[..line.len()].copy_from_slice(line);
        Some(Reading { market_id, seq, clock, line_len: line.len() as u8, line: l })
    }

    /// A reading whose line is one little-endian `i64`, as the Up/Down module reads it.
    pub fn with_i64(market_id: u64, seq: u64, clock: i64, line: i64) -> Self {
        Self::new(market_id, seq, clock, &line.to_le_bytes()).unwrap()
    }

    pub fn line(&self) -> &[u8] {
        &self.line[..self.line_len as usize]
    }

    /// Bytes this reading takes inside a request.
    pub fn encoded_len(&self) -> usize {
        8 + 8 + 8 + 1 + self.line_len as usize
    }

    pub fn encode_into(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.market_id.to_le_bytes());
        out.extend_from_slice(&self.seq.to_le_bytes());
        out.extend_from_slice(&self.clock.to_le_bytes());
        out.push(self.line_len);
        out.extend_from_slice(self.line());
    }
}

/// One order to ask a module about.
#[derive(Clone, Copy, Debug)]
pub struct OpenItem<'a> {
    pub market_id: u64,
    pub side: u8,
    pub terms: &'a [u8],
    pub readings: &'a [Reading],
}

/// One open trade to ask a module about.
#[derive(Clone, Copy, Debug)]
pub struct DecideItem<'a> {
    pub market_id: u64,
    pub side: u8,
    pub state: [u8; STATE_LEN],
    pub readings: &'a [Reading],
}

fn put_readings(out: &mut Vec<u8>, readings: &[Reading]) {
    out.push(readings.len() as u8);
    for r in readings {
        r.encode_into(out);
    }
}

/// The instruction data of an `OPEN` request. Callers keep to `MAX_OPEN_ITEMS`, at most 255 readings an item and
/// `MAX_TERMS` bytes of terms.
pub fn encode_open(items: &[OpenItem]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + items.len() * 64);
    out.push(OPEN);
    out.push(items.len() as u8);
    for it in items {
        out.extend_from_slice(&it.market_id.to_le_bytes());
        out.push(it.side);
        out.push(it.terms.len() as u8);
        out.extend_from_slice(it.terms);
        put_readings(&mut out, it.readings);
    }
    out
}

/// The instruction data of a `DECIDE` request.
pub fn encode_decide(items: &[DecideItem]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + items.len() * 112);
    out.push(DECIDE);
    out.push(items.len() as u8);
    for it in items {
        out.extend_from_slice(&it.market_id.to_le_bytes());
        out.push(it.side);
        out.extend_from_slice(&it.state);
        put_readings(&mut out, it.readings);
    }
    out
}

/// A module's answer about one order: the state to keep if `refusal` is 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenAnswer {
    pub refusal: u16,
    pub state: [u8; STATE_LEN],
}

/// A module's answer about one open trade, as it came back: the vault decides what an outcome out of range, a
/// refusal or a void without a reason mean.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecideAnswer {
    pub outcome: u8,
    pub refusal: u16,
    pub void_reason: [u8; 32],
}

/// Answers read back from return data, or None unless it holds exactly `n` of them.
pub fn decode_open_answers(data: &[u8], n: usize) -> Option<Vec<OpenAnswer>> {
    if data.len() != n * OPEN_ANSWER_LEN {
        return None;
    }
    let (chunks, _) = data.as_chunks::<OPEN_ANSWER_LEN>();
    Some(
        chunks
            .iter()
            .map(|c| OpenAnswer { refusal: u16::from_le_bytes([c[0], c[1]]), state: c[2..].try_into().unwrap() })
            .collect(),
    )
}

pub fn decode_decide_answers(data: &[u8], n: usize) -> Option<Vec<DecideAnswer>> {
    if data.len() != n * DECIDE_ANSWER_LEN {
        return None;
    }
    let (chunks, _) = data.as_chunks::<DECIDE_ANSWER_LEN>();
    Some(
        chunks
            .iter()
            .map(|c| DecideAnswer {
                outcome: c[0],
                refusal: u16::from_le_bytes([c[1], c[2]]),
                void_reason: c[3..].try_into().unwrap(),
            })
            .collect(),
    )
}

// ------------------------------------------------------------------------------------------- module side

/// Reads a request without allocating, for modules.
pub struct Cursor<'a> {
    d: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    pub fn new(d: &'a [u8]) -> Self {
        Cursor { d, at: 0 }
    }

    pub fn is_empty(&self) -> bool {
        self.at >= self.d.len()
    }

    pub fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let b = self.d.get(self.at..end)?;
        self.at = end;
        Some(b)
    }

    pub fn u8(&mut self) -> Option<u8> {
        Some(self.bytes(1)?[0])
    }

    pub fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.bytes(8)?.try_into().ok()?))
    }

    pub fn i64(&mut self) -> Option<i64> {
        Some(i64::from_le_bytes(self.bytes(8)?.try_into().ok()?))
    }

    pub fn reading(&mut self) -> Option<Reading> {
        let market_id = self.u64()?;
        let seq = self.u64()?;
        let clock = self.i64()?;
        let len = self.u8()? as usize;
        let line = self.bytes(len)?;
        Reading::new(market_id, seq, clock, line)
    }
}

/// The readings of one item, read lazily: a module that wants at most a few reads them into its own array.
#[derive(Clone, Copy)]
pub struct Readings<'a> {
    pub count: usize,
    bytes: &'a [u8],
}

impl<'a> Readings<'a> {
    /// Reads up to `N` readings into `out`, returning how many were read, or None if they are malformed or more
    /// than `N`.
    pub fn read_into<const N: usize>(&self, out: &mut [Reading; N]) -> Option<usize> {
        if self.count > N {
            return None;
        }
        let mut c = Cursor::new(self.bytes);
        for slot in out.iter_mut().take(self.count) {
            *slot = c.reading()?;
        }
        c.is_empty().then_some(self.count)
    }
}

fn take_readings<'a>(c: &mut Cursor<'a>) -> Option<Readings<'a>> {
    let count = c.u8()? as usize;
    let start = c.at;
    for _ in 0..count {
        c.reading()?;
    }
    Some(Readings { count, bytes: &c.d[start..c.at] })
}

/// One parsed `OPEN` item.
pub struct OpenRequest<'a> {
    pub market_id: u64,
    pub side: u8,
    pub terms: &'a [u8],
    pub readings: Readings<'a>,
}

/// One parsed `DECIDE` item.
pub struct DecideRequest<'a> {
    pub market_id: u64,
    pub side: u8,
    pub state: [u8; STATE_LEN],
    pub readings: Readings<'a>,
}

/// The question and the item count of a request, and a cursor at its first item. None if the request is too short
/// or asks about more items than fit in an answer.
pub fn read_header(data: &[u8]) -> Option<(u8, usize, Cursor<'_>)> {
    let mut c = Cursor::new(data);
    let tag = c.u8()?;
    let n = c.u8()? as usize;
    let max = match tag {
        OPEN => MAX_OPEN_ITEMS,
        DECIDE => MAX_DECIDE_ITEMS,
        _ => return None,
    };
    (n <= max).then_some((tag, n, c))
}

pub fn next_open<'a>(c: &mut Cursor<'a>) -> Option<OpenRequest<'a>> {
    let market_id = c.u64()?;
    let side = c.u8()?;
    let len = c.u8()? as usize;
    let terms = c.bytes(len)?;
    let readings = take_readings(c)?;
    Some(OpenRequest { market_id, side, terms, readings })
}

pub fn next_decide<'a>(c: &mut Cursor<'a>) -> Option<DecideRequest<'a>> {
    let market_id = c.u64()?;
    let side = c.u8()?;
    let state = c.bytes(STATE_LEN)?.try_into().ok()?;
    let readings = take_readings(c)?;
    Some(DecideRequest { market_id, side, state, readings })
}

/// Writes answers without allocating.
pub struct AnswerBuf {
    buf: [u8; MAX_RETURN_DATA],
    len: usize,
}

impl Default for AnswerBuf {
    fn default() -> Self {
        AnswerBuf { buf: [0u8; MAX_RETURN_DATA], len: 0 }
    }
}

impl AnswerBuf {
    pub fn open(&mut self, a: &OpenAnswer) {
        let b = &mut self.buf[self.len..self.len + OPEN_ANSWER_LEN];
        b[..2].copy_from_slice(&a.refusal.to_le_bytes());
        b[2..].copy_from_slice(&a.state);
        self.len += OPEN_ANSWER_LEN;
    }

    pub fn decide(&mut self, a: &DecideAnswer) {
        let b = &mut self.buf[self.len..self.len + DECIDE_ANSWER_LEN];
        b[0] = a.outcome;
        b[1..3].copy_from_slice(&a.refusal.to_le_bytes());
        b[3..].copy_from_slice(&a.void_reason);
        self.len += DECIDE_ANSWER_LEN;
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_fit_the_return_data() {
        assert_eq!(MAX_OPEN_ITEMS, 30);
        assert_eq!(MAX_DECIDE_ITEMS, 29);
        assert!(MAX_OPEN_ITEMS * OPEN_ANSWER_LEN <= MAX_RETURN_DATA);
        assert!(MAX_DECIDE_ITEMS * DECIDE_ANSWER_LEN <= MAX_RETURN_DATA);
    }

    #[test]
    fn requests_round_trip() {
        let rs = [Reading::with_i64(7, 41, 600, -5), Reading::new(7, 42, 601, &[1, 2, 3]).unwrap()];
        let terms = [9u8; 20];
        let data = encode_open(&[
            OpenItem { market_id: 7, side: 1, terms: &terms, readings: &rs[..1] },
            OpenItem { market_id: 8, side: 0, terms: &[], readings: &rs },
        ]);
        let (tag, n, mut c) = read_header(&data).unwrap();
        assert_eq!((tag, n), (OPEN, 2));
        let a = next_open(&mut c).unwrap();
        assert_eq!((a.market_id, a.side, a.terms, a.readings.count), (7, 1, &terms[..], 1));
        let mut got = [Reading::with_i64(0, 0, 0, 0); 2];
        assert_eq!(a.readings.read_into(&mut got), Some(1));
        assert_eq!(got[0], rs[0]);
        let b = next_open(&mut c).unwrap();
        assert_eq!(b.readings.read_into(&mut got), Some(2));
        assert_eq!(got, rs);
        assert!(c.is_empty());

        let data = encode_decide(&[DecideItem { market_id: 7, side: 0, state: [3; 32], readings: &rs }]);
        let (tag, n, mut c) = read_header(&data).unwrap();
        assert_eq!((tag, n), (DECIDE, 1));
        let d = next_decide(&mut c).unwrap();
        assert_eq!((d.state, d.readings.count), ([3; 32], 2));
    }

    #[test]
    fn answers_round_trip_and_wrong_lengths_are_refused() {
        let mut buf = AnswerBuf::default();
        buf.open(&OpenAnswer { refusal: 0, state: [1; 32] });
        buf.open(&OpenAnswer { refusal: 6, state: [0; 32] });
        let got = decode_open_answers(buf.as_slice(), 2).unwrap();
        assert_eq!(got[1].refusal, 6);
        assert!(decode_open_answers(buf.as_slice(), 1).is_none());
        assert!(decode_open_answers(&buf.as_slice()[1..], 2).is_none());

        let mut buf = AnswerBuf::default();
        buf.decide(&DecideAnswer { outcome: 4, refusal: 0, void_reason: [b'x'; 32] });
        let got = decode_decide_answers(buf.as_slice(), 1).unwrap();
        assert_eq!((got[0].outcome, got[0].void_reason), (4, [b'x'; 32]));
    }

    #[test]
    fn malformed_requests_have_no_answer() {
        assert!(read_header(&[]).is_none());
        assert!(read_header(&[2, 0]).is_none());
        assert!(read_header(&[OPEN, 31]).is_none());
        assert!(read_header(&[DECIDE, 30]).is_none());
        let data = encode_open(&[OpenItem { market_id: 1, side: 0, terms: &[1], readings: &[] }]);
        let (_, _, mut c) = read_header(&data[..data.len() - 1]).unwrap();
        assert!(next_open(&mut c).is_none());
        assert!(Reading::new(1, 1, 1, &[]).is_none());
        assert!(Reading::new(1, 1, 1, &[0; 33]).is_none());
    }
}
