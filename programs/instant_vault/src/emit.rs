//! Emitting a batch's event with one allocation.
//!
//! `emit_cpi!` serialises an event into a growing vector, copies it into another and copies that into the CPI
//! instruction: a 5 KB batch event costs about 30 KB of a program heap that never frees, and the heap is 32 KB. That,
//! not the transaction's size, was what bounded a batch. Here the event's bytes are written once, into a buffer
//! sized exactly beforehand, and moved into the same self-CPI `emit_cpi!` makes, so indexers and the IDL see the very
//! same event.

use anchor_lang::{
    prelude::*,
    solana_program::{
        instruction::{AccountMeta, Instruction},
        program::invoke_signed,
    },
    Discriminator,
};

/// Borsh sizes of the batch items, so a buffer can be sized exactly.
pub const TRADE_OPENED_LEN: usize = 2 + 16 + 32 + 32 + 4 + 8 + 1 + 8 + 2 + 2 + 4 + 32 + 8;
pub const ORDER_REJECTED_LEN: usize = 2 + 16 + 32 + 1 + 2;
pub const TRADE_SETTLED_LEN: usize = 2 + 16 + 32 + 1 + 8 + 8;
pub const TRADE_VOIDED_LEN: usize = 2 + 16 + 32 + 32 + 8;
pub const TRADE_SKIPPED_LEN: usize = 2 + 16 + 32 + 1;
pub const TRADE_RELEASED_LEN: usize = 2 + 16 + 32 + 8;

pub struct EventBuf(Vec<u8>);

impl EventBuf {
    /// A buffer for event `E` whose Borsh body is `body_len` bytes.
    pub fn new<E: Discriminator>(body_len: usize) -> Self {
        let mut v = Vec::with_capacity(anchor_lang::event::EVENT_IX_TAG_LE.len() + E::DISCRIMINATOR.len() + body_len);
        v.extend_from_slice(anchor_lang::event::EVENT_IX_TAG_LE);
        v.extend_from_slice(E::DISCRIMINATOR);
        EventBuf(v)
    }

    pub fn put<T: AnchorSerialize>(&mut self, item: &T) -> Result<()> {
        item.serialize(&mut self.0)?;
        Ok(())
    }

    /// A Borsh vector's length prefix.
    pub fn len_prefix(&mut self, n: usize) {
        self.0.extend_from_slice(&(n as u32).to_le_bytes());
    }

    /// Sends the event as `emit_cpi!` does: a self-CPI signed by the event authority.
    pub fn emit(self, event_authority: &AccountInfo) -> Result<()> {
        let ix = Instruction {
            program_id: crate::ID,
            accounts: vec![AccountMeta::new_readonly(*event_authority.key, true)],
            data: self.0,
        };
        invoke_signed(
            &ix,
            core::slice::from_ref(event_authority),
            &[&[b"__event_authority", &[crate::EVENT_AUTHORITY_AND_BUMP.1]]],
        )?;
        Ok(())
    }
}
