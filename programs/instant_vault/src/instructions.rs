pub mod admin;
pub mod keys;
pub mod modules;
pub mod player;
pub mod pools;
pub mod trading;

pub use admin::*;
pub use keys::*;
pub use modules::*;
pub use player::*;
pub use pools::*;
pub use trading::*;

use anchor_lang::{prelude::*, Discriminator};
use anchor_spl::token::{self, Mint, Token, TokenAccount, TransferChecked};
use core::cell::{Ref, RefMut};

use crate::{
    constants::*,
    error::VaultError,
    state::{Player, Vault},
};

pub(crate) fn now() -> Result<i64> {
    Ok(Clock::get()?.unix_timestamp)
}

/// Units to token base units, refusing to overflow.
pub(crate) fn base(units: u64, unit: u64) -> Result<u64> {
    units.checked_mul(unit).ok_or_else(|| error!(VaultError::Overflow))
}

/// Pays out of the vault's token account, signed by the vault.
pub(crate) fn pay_out<'info>(
    vault: &Account<'info, Vault>,
    tokens: &Account<'info, TokenAccount>,
    mint: &Account<'info, Mint>,
    to: &Account<'info, TokenAccount>,
    token_program: &Program<'info, Token>,
    amount: u64,
) -> Result<()> {
    if amount == 0 {
        return Ok(());
    }
    let id = vault.id.to_le_bytes();
    let seeds: &[&[u8]] = &[VAULT_SEED, &id, &[vault.bump]];
    token::transfer_checked(
        CpiContext::new_with_signer(
            token_program.key(),
            TransferChecked {
                from: tokens.to_account_info(),
                mint: mint.to_account_info(),
                to: to.to_account_info(),
                authority: vault.to_account_info(),
            },
            &[seeds],
        ),
        amount,
        mint.decimals,
    )
}

/// Checks that an account given by index is a player of `vault`: owned by this program, a `Player`, at its PDA.
fn check_player(ai: &AccountInfo, vault: &Pubkey, program_id: &Pubkey) -> Result<()> {
    require_keys_eq!(*ai.owner, *program_id, VaultError::BadAccounts);
    let data = ai.try_borrow_data()?;
    require!(data.len() >= Player::SPACE && data[..8] == Player::DISCRIMINATOR[..], VaultError::BadAccounts);
    let p: &Player = bytemuck::from_bytes(&data[8..Player::SPACE]);
    require_keys_eq!(p.vault, *vault, VaultError::BadAccounts);
    let key = Pubkey::create_program_address(&[PLAYER_SEED, vault.as_ref(), p.wallet.as_ref(), &[p.bump]], program_id)
        .map_err(|_| error!(VaultError::BadAccounts))?;
    require_keys_eq!(key, *ai.key, VaultError::BadAccounts);
    Ok(())
}

/// A batch's player, read-only. Call `check_player` once first.
pub(crate) fn player_ref<'a>(ai: &'a AccountInfo) -> Result<Ref<'a, Player>> {
    Ok(Ref::map(ai.try_borrow_data()?, |d| bytemuck::from_bytes(&d[8..Player::SPACE])))
}

/// A batch's player, writable. Call `check_player` once first.
pub(crate) fn player_mut<'a>(ai: &'a AccountInfo) -> Result<RefMut<'a, Player>> {
    require!(ai.is_writable, VaultError::BadAccounts);
    Ok(RefMut::map(ai.try_borrow_mut_data()?, |d| bytemuck::from_bytes_mut(&mut d[8..Player::SPACE])))
}

/// Checks every remaining account at or after `first` that `indexes` name as a player, once each.
pub(crate) fn check_players(
    accounts: &[AccountInfo],
    first: usize,
    indexes: impl Iterator<Item = u8>,
    vault: &Pubkey,
    program_id: &Pubkey,
) -> Result<()> {
    let mut seen = [false; 256];
    for i in indexes {
        let i = i as usize;
        require!(i >= first && i < accounts.len(), VaultError::BadAccounts);
        if !seen[i] {
            check_player(&accounts[i], vault, program_id)?;
            seen[i] = true;
        }
    }
    Ok(())
}
