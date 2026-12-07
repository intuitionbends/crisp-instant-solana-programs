//! UpDownModule (rule module 1) on Solana: Up/Down on a line, for F1 duels and Dota 2 leads alike.
//!
//! The vault asks it, by CPI with no accounts, whether a chunk of orders may open trades and how a chunk of open
//! trades came out (`instant-module-interface`). It answers through return data and holds nothing. The rule itself
//! is `instant_rules::updown`, a restatement of `crisp-instant-evm/src/modules/UpDownModule.sol` with its codes.
//!
//! The caps are compiled in, the Solana counterpart of the BSC module's constructor values: a signed lateness of at
//! most 20 seconds and an entry lag of at most 3 readings. The vault only takes a module whose program can never be
//! upgraded, so these can never change under an open trade.
//!
//! It never fails: an item it cannot accept gets a refusal code, and a request it cannot read gets no answer, which
//! the vault reads as `ModuleFailed`. A failing CPI would fail the vault's whole transaction.

use instant_module_interface::{self as mi, AnswerBuf, DecideAnswer, OpenAnswer, Reading};
use instant_rules::updown::{self, Decision, State, DEPLOY_CAPS};
use solana_account_info::AccountInfo;
use solana_program_error::ProgramResult;
use solana_pubkey::Pubkey;

#[cfg(not(feature = "no-entrypoint"))]
solana_program_entrypoint::entrypoint!(process_instruction);

pub fn process_instruction(_program_id: &Pubkey, _accounts: &[AccountInfo], data: &[u8]) -> ProgramResult {
    if let Some(answers) = answer(data) {
        solana_cpi::set_return_data(answers.as_slice());
    }
    Ok(())
}

/// Module 1 reads at most two readings (one at entry, two as evidence); an item naming more is refused by count,
/// so three slots tell "one" and "two" from "more".
const READ: usize = 3;

fn readings(r: &mi::Readings, out: &mut [Reading; READ]) -> Option<usize> {
    if r.count > READ {
        // More than module 1 ever takes: the count check refuses it whatever the readings say.
        return Some(READ);
    }
    r.read_into(out)
}

/// The answers to a request, or None if it cannot be read.
pub fn answer(data: &[u8]) -> Option<AnswerBuf> {
    let (tag, n, mut c) = mi::read_header(data)?;
    let mut out = AnswerBuf::default();
    let blank = Reading::with_i64(0, 0, 0, 0);
    for _ in 0..n {
        let mut rs = [blank; READ];
        if tag == mi::OPEN {
            let it = mi::next_open(&mut c)?;
            let k = readings(&it.readings, &mut rs)?;
            let a = match updown::open(it.side, it.terms, &rs[..k], &DEPLOY_CAPS) {
                Ok(st) => OpenAnswer { refusal: 0, state: st.pack() },
                Err(code) => OpenAnswer { refusal: code, state: [0; 32] },
            };
            out.open(&a);
        } else {
            let it = mi::next_decide(&mut c)?;
            let k = readings(&it.readings, &mut rs)?;
            let a = match updown::decide(it.side, &State::unpack(&it.state), &rs[..k]) {
                Decision::Decided(o) => DecideAnswer { outcome: o as u8, refusal: 0, void_reason: [0; 32] },
                Decision::Void(reason) => DecideAnswer { outcome: mi::Outcome::Void as u8, refusal: 0, void_reason: reason },
                Decision::NotYet(code) => DecideAnswer { outcome: mi::Outcome::NotYet as u8, refusal: code, void_reason: [0; 32] },
            };
            out.decide(&a);
        }
    }
    c.is_empty().then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use instant_module_interface::{decode_decide_answers, decode_open_answers, encode_decide, encode_open, DecideItem, OpenItem};
    use instant_rules::updown::Terms;

    fn r(seq: u64, clock: i64, line: i64) -> Reading {
        Reading::with_i64(7, seq, clock, line)
    }

    #[test]
    fn opens_and_decides_a_chunk() {
        let t = Terms { duration: 15, quoted_seq: 10, entry_lag: 3, max_late: 3 }.encode();
        let bad = Terms { duration: 15, quoted_seq: 10, entry_lag: 3, max_late: 21 }.encode();
        let e = [r(11, 100, 50)];
        let req = encode_open(&[
            OpenItem { market_id: 7, side: 0, terms: &t, readings: &e },
            OpenItem { market_id: 7, side: 2, terms: &t, readings: &e },
            OpenItem { market_id: 7, side: 1, terms: &bad, readings: &e },
            OpenItem { market_id: 7, side: 1, terms: &t, readings: &[r(11, 100, 50), r(12, 101, 50), r(13, 102, 5), r(14, 103, 5)] },
        ]);
        let got = decode_open_answers(answer(&req).unwrap().as_slice(), 4).unwrap();
        assert_eq!(got[0].refusal, 0);
        assert_eq!(State::unpack(&got[0].state), State { entry_line: 50, entry_seq: 11, settle_at: 115, max_late: 3 });
        assert_eq!(got[1].refusal, updown::BAD_SIDE);
        assert_eq!(got[2].refusal, updown::LATE_ABOVE_CAP);
        assert_eq!(got[3].refusal, updown::ENTRY_COUNT);

        let st = got[0].state;
        let req = encode_decide(&[
            DecideItem { market_id: 7, side: 0, state: st, readings: &[r(20, 114, 50), r(21, 115, 51)] },
            DecideItem { market_id: 7, side: 1, state: st, readings: &[r(20, 114, 50), r(21, 115, 51)] },
            DecideItem { market_id: 7, side: 0, state: st, readings: &[r(20, 114, 50), r(21, 119, 51)] },
            DecideItem { market_id: 7, side: 0, state: st, readings: &[r(20, 114, 50)] },
        ]);
        let got = decode_decide_answers(answer(&req).unwrap().as_slice(), 4).unwrap();
        assert_eq!((got[0].outcome, got[0].refusal), (1, 0));
        assert_eq!((got[1].outcome, got[1].refusal), (2, 0));
        assert_eq!((got[2].outcome, got[2].void_reason), (4, updown::LATE_TICK));
        assert_eq!((got[3].outcome, got[3].refusal), (0, updown::EVIDENCE_COUNT));
    }

    #[test]
    fn a_request_it_cannot_read_gets_no_answer() {
        assert!(answer(&[]).is_none());
        assert!(answer(&[9, 1]).is_none());
        let t = Terms { duration: 15, quoted_seq: 10, entry_lag: 3, max_late: 3 }.encode();
        let req = encode_open(&[OpenItem { market_id: 7, side: 0, terms: &t, readings: &[r(11, 100, 50)] }]);
        assert!(answer(&req[..req.len() - 1]).is_none());
        let mut longer = req.clone();
        longer.push(0);
        assert!(answer(&longer).is_none());
    }
}
