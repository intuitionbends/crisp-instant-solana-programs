//! A test-only rule module: the Solana counterpart of the toy and hostile modules in
//! `crisp-instant-evm/test/utils/ModuleMocks.sol`. Never deployed.
//!
//! What it does is chosen by the order: the first byte of the terms on open, and the first byte of the state (the
//! terms' remaining bytes, kept at open) on decide. A "whole call" mode changes the answer to the whole request, as
//! a misbehaving program would.

use instant_module_interface::{self as mi, AnswerBuf, DecideAnswer, OpenAnswer};
use solana_account_info::AccountInfo;
use solana_program_error::{ProgramError, ProgramResult};
use solana_pubkey::Pubkey;

#[cfg(not(feature = "no-entrypoint"))]
solana_program_entrypoint::entrypoint!(process_instruction);

/// Open modes (terms[0]).
pub const OPEN_ACCEPT: u8 = 0; // state = terms[1..], so terms[1] picks the decide mode
pub const OPEN_REFUSE: u8 = 1; // refusal code = u16 from terms[1..3]
pub const OPEN_SHORT_ANSWER: u8 = 2; // whole call: one byte too few
pub const OPEN_NO_ANSWER: u8 = 3; // whole call: no return data
pub const OPEN_FAIL: u8 = 4; // whole call: the program fails
pub const OPEN_BURN: u8 = 5; // whole call: runs out of compute

/// Decide modes (state[0]).
pub const WIN: u8 = 0;
pub const LOSE: u8 = 1;
pub const TIE: u8 = 2;
pub const VOID: u8 = 3; // reason "toy_void"
pub const VOID_NO_REASON: u8 = 4;
pub const NOT_YET: u8 = 5; // refusal 7
pub const OUT_OF_RANGE: u8 = 6; // outcome 9
pub const REFUSE_BUT_WIN: u8 = 7; // outcome Won with refusal 5
pub const DECIDE_FAIL: u8 = 8; // whole call: the program fails
pub const DECIDE_NO_ANSWER: u8 = 9; // whole call: no return data

pub const TOY_VOID: [u8; 32] = *b"toy_void\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";

enum Whole {
    Normal,
    Short,
    None,
    Fail,
    Burn,
}

pub fn process_instruction(_program_id: &Pubkey, _accounts: &[AccountInfo], data: &[u8]) -> ProgramResult {
    let Some((tag, n, mut c)) = mi::read_header(data) else { return Ok(()) };
    let mut out = AnswerBuf::default();
    let mut whole = Whole::Normal;
    for _ in 0..n {
        if tag == mi::OPEN {
            let Some(it) = mi::next_open(&mut c) else { return Ok(()) };
            let mode = it.terms.first().copied().unwrap_or(OPEN_REFUSE);
            let mut state = [0u8; 32];
            let rest = it.terms.get(1..).unwrap_or(&[]);
            let k = rest.len().min(32);
            state[..k].copy_from_slice(&rest[..k]);
            let a = match mode {
                OPEN_ACCEPT => OpenAnswer { refusal: 0, state },
                OPEN_REFUSE => {
                    let code = u16::from_le_bytes([rest.first().copied().unwrap_or(1), rest.get(1).copied().unwrap_or(0)]);
                    OpenAnswer { refusal: code.max(1), state: [0; 32] }
                }
                OPEN_SHORT_ANSWER => {
                    whole = Whole::Short;
                    OpenAnswer { refusal: 0, state }
                }
                OPEN_NO_ANSWER => {
                    whole = Whole::None;
                    OpenAnswer { refusal: 0, state }
                }
                OPEN_FAIL => {
                    whole = Whole::Fail;
                    OpenAnswer { refusal: 0, state }
                }
                _ => {
                    whole = Whole::Burn;
                    OpenAnswer { refusal: 0, state }
                }
            };
            out.open(&a);
        } else {
            let Some(it) = mi::next_decide(&mut c) else { return Ok(()) };
            let none = [0u8; 32];
            let a = match it.state[0] {
                WIN => DecideAnswer { outcome: 1, refusal: 0, void_reason: none },
                LOSE => DecideAnswer { outcome: 2, refusal: 0, void_reason: none },
                TIE => DecideAnswer { outcome: 3, refusal: 0, void_reason: none },
                VOID => DecideAnswer { outcome: 4, refusal: 0, void_reason: TOY_VOID },
                VOID_NO_REASON => DecideAnswer { outcome: 4, refusal: 0, void_reason: none },
                NOT_YET => DecideAnswer { outcome: 0, refusal: 7, void_reason: none },
                OUT_OF_RANGE => DecideAnswer { outcome: 9, refusal: 0, void_reason: none },
                REFUSE_BUT_WIN => DecideAnswer { outcome: 1, refusal: 5, void_reason: none },
                DECIDE_FAIL => {
                    whole = Whole::Fail;
                    DecideAnswer { outcome: 1, refusal: 0, void_reason: none }
                }
                _ => {
                    whole = Whole::None;
                    DecideAnswer { outcome: 1, refusal: 0, void_reason: none }
                }
            };
            out.decide(&a);
        }
    }
    match whole {
        Whole::Normal => solana_cpi::set_return_data(out.as_slice()),
        Whole::Short => solana_cpi::set_return_data(&out.as_slice()[..out.as_slice().len() - 1]),
        Whole::None => {}
        Whole::Fail => return Err(ProgramError::Custom(77)),
        Whole::Burn => {
            let mut x: u64 = 1;
            loop {
                x = core::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(1));
            }
        }
    }
    Ok(())
}
