//! A batch's signed readings. The oracle signs each reading with ed25519; the operator puts the signatures in an
//! `Ed25519Program` instruction earlier in the same transaction, and the runtime verifies every signature in it
//! before any instruction runs. A batch reads that instruction back through the instructions sysvar and takes from
//! it only what the runtime verified:
//!
//! - it is the nearest Ed25519 instruction before the batch, so `[ed25519, settle_trades, open_trades]` shares one
//!   set of readings: a player's payout and their next stake in one transaction, in that order;
//! - every offset points inside that instruction (index `u16::MAX`), so the bytes read here are the bytes verified;
//! - every public key is the vault's oracle;
//! - every message is exactly one reading carrying this vault's tag (program, vault and cluster), and the event it is
//!   a reading of.

use anchor_lang::prelude::*;
use instant_rules::{parse_reading_message, EventReading, READING_HEADER_LEN, READING_MESSAGE_MAX};
use solana_instructions_sysvar::{load_current_index_checked, load_instruction_at_checked};

use crate::{constants::MAX_READINGS_PER_BATCH, error::VaultError, state::Vault};

/// `Ed25519SignatureOffsets`: seven little-endian u16s.
const OFFSETS_LEN: usize = 14;
const HEADER_LEN: usize = 2;
const THIS_INSTRUCTION: u16 = u16::MAX;

/// The readings signed for this batch, in the order the Ed25519 instruction lists them. None in the transaction is
/// no readings: an order or settle that names one is then refused by index, as on BSC with an empty array.
pub fn batch_readings(instructions: &AccountInfo, vault: &Vault) -> Result<Vec<EventReading>> {
    require_keys_eq!(*instructions.key, solana_sdk_ids::sysvar::instructions::ID, VaultError::BadReadings);
    let current = load_current_index_checked(instructions)? as usize;
    for i in (0..current).rev() {
        let ix = load_instruction_at_checked(i, instructions)?;
        if ix.program_id == solana_sdk_ids::ed25519_program::ID {
            return parse(&ix.data, vault);
        }
    }
    Ok(Vec::new())
}

fn u16_at(d: &[u8], at: usize) -> Result<u16> {
    let b = d.get(at..at + 2).ok_or(VaultError::BadReadings)?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

fn slice(d: &[u8], at: u16, len: usize) -> Result<&[u8]> {
    let at = at as usize;
    Ok(d.get(at..at + len).ok_or(VaultError::BadReadings)?)
}

/// The readings in an Ed25519 instruction's data, each checked as described above.
pub fn parse(d: &[u8], vault: &Vault) -> Result<Vec<EventReading>> {
    let n = *d.first().ok_or(VaultError::BadReadings)? as usize;
    require!((1..=MAX_READINGS_PER_BATCH).contains(&n), VaultError::BadReadings);
    require!(d.len() >= HEADER_LEN + n * OFFSETS_LEN, VaultError::BadReadings);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let o = HEADER_LEN + i * OFFSETS_LEN;
        let signature_offset = u16_at(d, o)?;
        let signature_ix = u16_at(d, o + 2)?;
        let key_offset = u16_at(d, o + 4)?;
        let key_ix = u16_at(d, o + 6)?;
        let message_offset = u16_at(d, o + 8)?;
        let message_len = u16_at(d, o + 10)? as usize;
        let message_ix = u16_at(d, o + 12)?;
        if signature_ix != THIS_INSTRUCTION || key_ix != THIS_INSTRUCTION || message_ix != THIS_INSTRUCTION {
            msg!("reading {}: points outside the ed25519 instruction", i);
            return err!(VaultError::BadReadings);
        }
        slice(d, signature_offset, 64)?;
        if slice(d, key_offset, 32)? != vault.oracle.as_ref() {
            msg!("reading {}: not signed by the oracle", i);
            return err!(VaultError::BadReadings);
        }
        require!(message_len > READING_HEADER_LEN && message_len <= READING_MESSAGE_MAX, VaultError::BadReadings);
        let (tag, reading) =
            parse_reading_message(slice(d, message_offset, message_len)?).ok_or(VaultError::BadReadings)?;
        if tag != vault.tag {
            msg!("reading {}: signed for another vault, program or cluster", i);
            return err!(VaultError::BadReadings);
        }
        out.push(reading);
    }
    Ok(out)
}
