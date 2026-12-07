//! Rule modules from the vault's side: checking a program can never change, loading the modules a batch names, and
//! asking them by CPI.
//!
//! BSC pins a module's code hash and checks it at every use. Solana's counterpart is stronger and cheaper: a program
//! deployed without an upgrade authority can never be upgraded or closed, so the vault checks that once, when the
//! module is proposed, added or reopened, and never needs to again.

use anchor_lang::{
    prelude::*,
    solana_program::{
        bpf_loader_upgradeable,
        instruction::Instruction,
        program::{get_return_data, invoke, set_return_data},
    },
    AccountDeserialize,
};
use instant_module_interface as mi;

use crate::{constants::*, error::VaultError, state::ModuleEntry};

/// The last deploy slot of a program that can never change, or `BadModule`. `programdata` is the upgradeable
/// loader's ProgramData account for `program` (any account for a program of the original, non-upgradeable loader).
pub fn immutable_program_slot(program: &AccountInfo, programdata: &AccountInfo) -> Result<u64> {
    require!(program.executable && *program.key != crate::ID, VaultError::BadModule);
    if *program.owner == bpf_loader_upgradeable::ID {
        // UpgradeableLoaderState::Program { programdata_address }: u32 tag 2, then the address.
        let d = program.try_borrow_data()?;
        require!(d.len() >= 36 && d[..4] == [2, 0, 0, 0] && d[4..36] == programdata.key.as_ref()[..], VaultError::BadModule);
        require_keys_eq!(*programdata.owner, bpf_loader_upgradeable::ID, VaultError::BadModule);
        // UpgradeableLoaderState::ProgramData { slot, upgrade_authority_address }: u32 tag 3, u64 slot, then an
        // Option<Pubkey> whose first byte is 0 for None.
        let pd = programdata.try_borrow_data()?;
        require!(pd.len() >= 13 && pd[..4] == [3, 0, 0, 0], VaultError::BadModule);
        require!(pd[12] == 0, VaultError::BadModule);
        Ok(u64::from_le_bytes(pd[4..12].try_into().unwrap()))
    } else if *program.owner == solana_sdk_ids::bpf_loader::ID {
        Ok(0)
    } else {
        err!(VaultError::BadModule)
    }
}

/// A module a batch named: its id, whether it opens new trades, and its program.
pub struct ModuleRef<'a, 'info> {
    pub id: u32,
    pub open: bool,
    pub program: &'a AccountInfo<'info>,
}

/// The first `count` pairs of remaining accounts, each a module's registry entry and its program.
pub fn load_modules<'a, 'info>(
    accounts: &'a [AccountInfo<'info>],
    count: usize,
    vault: &Pubkey,
    program_id: &Pubkey,
) -> Result<Vec<ModuleRef<'a, 'info>>> {
    require!(accounts.len() >= 2 * count, VaultError::BadAccounts);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let (entry_ai, program_ai) = (&accounts[2 * i], &accounts[2 * i + 1]);
        require_keys_eq!(*entry_ai.owner, *program_id, VaultError::BadAccounts);
        let entry = ModuleEntry::try_deserialize(&mut &entry_ai.try_borrow_data()?[..])?;
        let key = Pubkey::create_program_address(
            &[MODULE_SEED, vault.as_ref(), &entry.id.to_le_bytes(), &[entry.bump]],
            program_id,
        )
        .map_err(|_| error!(VaultError::BadAccounts))?;
        require_keys_eq!(key, *entry_ai.key, VaultError::BadAccounts);
        require_keys_eq!(entry.vault, *vault, VaultError::BadAccounts);
        require!(entry.status == MODULE_ADDED, VaultError::BadAccounts);
        require_keys_eq!(entry.program, *program_ai.key, VaultError::BadAccounts);
        require!(program_ai.executable, VaultError::BadAccounts);
        require!(out.iter().all(|m: &ModuleRef| m.id != entry.id), VaultError::BadAccounts);
        out.push(ModuleRef { id: entry.id, open: entry.open, program: program_ai });
    }
    Ok(out)
}

/// Calls a module with no accounts and returns its answer: only from that program, only of the exact expected size,
/// else None (`ModuleFailed`). The return data is cleared first, so an earlier answer can never be read again. The
/// request is the data of `ix`, which the caller reuses from chunk to chunk. A module that fails fails the whole
/// transaction (Solana cannot catch a failed CPI).
pub fn call_module(program: &AccountInfo, ix: &Instruction, answer_len: usize) -> Result<Option<Vec<u8>>> {
    set_return_data(&[]);
    invoke(ix, core::slice::from_ref(program))?;
    Ok(match get_return_data() {
        Some((from, d)) if from == *program.key && d.len() == answer_len => Some(d),
        _ => None,
    })
}

/// A module CPI instruction whose data buffer is reused from chunk to chunk.
pub fn module_ix(program: &AccountInfo, capacity: usize) -> Instruction {
    Instruction { program_id: *program.key, accounts: vec![], data: Vec::with_capacity(capacity) }
}

pub use mi::{DECIDE_ANSWER_LEN, MAX_DECIDE_ITEMS, MAX_OPEN_ITEMS, OPEN_ANSWER_LEN};
