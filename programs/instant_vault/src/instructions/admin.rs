//! Creating a vault and running the treasury: the admin funds and withdraws the treasury, sets the fee ceiling within
//! the limit fixed at initialize and the fees' recipient, hands the role over in two steps and unpauses; the guardian
//! pauses; anyone sweeps the fees to their recipient. Pools are the allocator's (`pools.rs`).

use anchor_lang::{prelude::*, system_program, Discriminator};
use anchor_spl::token::{self, Mint, Token, TokenAccount, TransferChecked};

use super::{now, pay_out};
use crate::{
    constants::*,
    error::VaultError,
    events::*,
    registry::immutable_program_slot,
    state::{Heartbeat, ModuleEntry, PendingKey, Vault},
    vault_tag,
};

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug)]
pub struct InitializeArgs {
    pub admin: Pubkey,
    pub operator: Pubkey,
    pub oracle: Pubkey,
    pub guardian: Pubkey,
    /// Moves free money between the treasury and pools. Never the operator's or the oracle's key.
    pub allocator: Pubkey,
    /// Token base units in one unit (one cent): 10,000 for USDC.
    pub unit: u64,
    /// The highest fee ceiling the vault will ever take. The ceiling itself starts at 0, as on BSC.
    pub fee_limit_bps: u16,
    pub fee_rounds_up: bool,
    pub max_price_x100: u16,
    pub silence_s: u32,
    pub day_offset_s: u32,
    pub key_change_delay_s: u32,
    /// The cluster's genesis hash, so readings signed for this vault on one cluster never verify on another.
    pub genesis_hash: [u8; 32],
}

/// Creates vault `id`. Only the program's upgrade authority may, so nobody can take an id first. Remaining accounts
/// are the initial rule modules, registered as ids 1, 2, ... without the delay (they are as public as the vault):
/// for each, its registry entry (writable, to be created), its program and its ProgramData.
#[event_cpi]
#[derive(Accounts)]
#[instruction(id: u64)]
pub struct Initialize<'info> {
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(init, payer = payer, space = 8 + Vault::INIT_SPACE, seeds = [VAULT_SEED, &id.to_le_bytes()], bump)]
    pub vault: Box<Account<'info, Vault>>,
    pub mint: Box<Account<'info, Mint>>,
    #[account(
        init,
        payer = payer,
        seeds = [TOKENS_SEED, vault.key().as_ref()],
        bump,
        token::mint = mint,
        token::authority = vault,
        token::token_program = token_program,
    )]
    pub tokens: Box<Account<'info, TokenAccount>>,
    #[account(token::mint = mint)]
    pub fee_recipient: Box<Account<'info, TokenAccount>>,
    #[account(init, payer = payer, space = 8 + Heartbeat::INIT_SPACE, seeds = [HEARTBEAT_SEED, vault.key().as_ref()], bump)]
    pub heartbeat: Box<Account<'info, Heartbeat>>,
    #[account(constraint = this_program.programdata_address()? == Some(program_data.key()) @ VaultError::NotUpgradeAuthority)]
    pub this_program: Program<'info, crate::program::InstantVault>,
    #[account(constraint = program_data.upgrade_authority_address == Some(payer.key()) @ VaultError::NotUpgradeAuthority)]
    pub program_data: Account<'info, ProgramData>,
    pub token_program: Program<'info, Token>,
    pub system_program: Program<'info, System>,
}

pub fn handle_initialize<'info>(ctx: Context<'info, Initialize<'info>>, id: u64, a: InitializeArgs) -> Result<()> {
    let zero = Pubkey::default();
    require!(
        a.admin != zero && a.operator != zero && a.oracle != zero && a.guardian != zero && a.allocator != zero,
        VaultError::ZeroKey
    );
    require!(a.unit > 0 && a.fee_limit_bps as u64 <= instant_rules::BPS, VaultError::BadConfig);
    require!(a.silence_s > 0 && (a.day_offset_s as i64) < DAY_S, VaultError::BadConfig);
    require!(a.max_price_x100 >= instant_rules::MIN_PRICE_X100 && a.key_change_delay_s > 0, VaultError::BadConfig);
    require!(
        a.operator != a.oracle && a.allocator != a.operator && a.allocator != a.oracle,
        VaultError::RolesMustDiffer
    );

    let vault_key = ctx.accounts.vault.key();
    let t = now()?;
    let v = &mut ctx.accounts.vault;
    v.id = id;
    v.admin = a.admin;
    v.pending_admin = zero;
    v.operator = a.operator;
    v.oracle = a.oracle;
    v.guardian = a.guardian;
    v.allocator = a.allocator;
    v.pending_keys = [PendingKey::default(); ROLES];
    v.fee_recipient = ctx.accounts.fee_recipient.key();
    v.mint = ctx.accounts.mint.key();
    v.tokens = ctx.accounts.tokens.key();
    v.tag = vault_tag(&crate::ID, &vault_key, &a.genesis_hash);
    v.unit = a.unit;
    v.fee_bps = 0;
    v.fee_limit_bps = a.fee_limit_bps;
    v.fee_rounds_up = a.fee_rounds_up;
    v.max_price_x100 = a.max_price_x100;
    v.silence_s = a.silence_s;
    v.day_offset_s = a.day_offset_s;
    v.key_change_delay_s = a.key_change_delay_s;
    v.treasury = 0;
    v.fees = 0;
    v.bump = ctx.bumps.vault;
    v.tokens_bump = ctx.bumps.tokens;
    v.heartbeat_bump = ctx.bumps.heartbeat;
    let tag = v.tag;
    let h = &mut ctx.accounts.heartbeat;
    h.vault = vault_key;
    h.last_operator_at = t;
    h.bump = ctx.bumps.heartbeat;

    let ra = ctx.remaining_accounts;
    require!(ra.len().is_multiple_of(3), VaultError::BadAccounts);
    let payer = ctx.accounts.payer.to_account_info();
    for (i, triple) in ra.chunks(3).enumerate() {
        let (entry_ai, program_ai, programdata_ai) = (&triple[0], &triple[1], &triple[2]);
        let module_id = (i + 1) as u32;
        let program_slot = immutable_program_slot(program_ai, programdata_ai)?;
        let entry = ModuleEntry {
            vault: vault_key,
            id: module_id,
            program: program_ai.key(),
            status: MODULE_ADDED,
            open: true,
            eta: t,
            program_slot,
            bump: 0,
        };
        create_module_entry(&payer, entry_ai, &ctx.accounts.system_program, entry, ctx.program_id)?;
        emit_cpi!(ModuleAdded { vault: vault_key, id: module_id, program: program_ai.key(), program_slot });
    }

    emit_cpi!(VaultInitialized {
        vault: vault_key,
        id,
        admin: a.admin,
        operator: a.operator,
        oracle: a.oracle,
        guardian: a.guardian,
        allocator: a.allocator,
        mint: ctx.accounts.mint.key(),
        fee_recipient: ctx.accounts.fee_recipient.key(),
        tag,
    });
    Ok(())
}

/// Creates a module's registry entry at its PDA (even if someone sent lamports there first) and writes it.
pub(crate) fn create_module_entry<'info>(
    payer: &AccountInfo<'info>,
    entry_ai: &AccountInfo<'info>,
    system: &Program<'info, System>,
    mut entry: ModuleEntry,
    program_id: &Pubkey,
) -> Result<()> {
    let id = entry.id.to_le_bytes();
    let (key, bump) = Pubkey::find_program_address(&[MODULE_SEED, entry.vault.as_ref(), &id], program_id);
    require_keys_eq!(key, *entry_ai.key, VaultError::BadAccounts);
    require!(entry_ai.data_is_empty() && *entry_ai.owner == system_program::ID, VaultError::ModuleExists);
    entry.bump = bump;
    let space = 8 + ModuleEntry::INIT_SPACE;
    let seeds: &[&[u8]] = &[MODULE_SEED, entry.vault.as_ref(), &id, &[bump]];
    let rent = Rent::get()?.minimum_balance(space);
    let short = rent.saturating_sub(entry_ai.lamports());
    if short > 0 {
        system_program::transfer(
            CpiContext::new(system.key(), system_program::Transfer { from: payer.clone(), to: entry_ai.clone() }),
            short,
        )?;
    }
    system_program::allocate(
        CpiContext::new_with_signer(system.key(), system_program::Allocate { account_to_allocate: entry_ai.clone() }, &[seeds]),
        space as u64,
    )?;
    system_program::assign(
        CpiContext::new_with_signer(system.key(), system_program::Assign { account_to_assign: entry_ai.clone() }, &[seeds]),
        program_id,
    )?;
    let mut data = entry_ai.try_borrow_mut_data()?;
    data[..8].copy_from_slice(ModuleEntry::DISCRIMINATOR);
    entry.serialize(&mut &mut data[8..])?;
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct FundHouse<'info> {
    pub admin: Signer<'info>,
    #[account(mut, has_one = admin @ VaultError::NotAdmin, has_one = tokens, has_one = mint)]
    pub vault: Box<Account<'info, Vault>>,
    #[account(mut, token::mint = mint, token::authority = admin)]
    pub admin_tokens: Box<Account<'info, TokenAccount>>,
    #[account(mut)]
    pub tokens: Box<Account<'info, TokenAccount>>,
    pub mint: Box<Account<'info, Mint>>,
    pub token_program: Program<'info, Token>,
}

/// Pulls `amount` from the admin into the treasury.
pub fn handle_fund_house<'info>(ctx: Context<'info, FundHouse<'info>>, amount: u64) -> Result<()> {
    let v = &mut ctx.accounts.vault;
    v.treasury = v.treasury.checked_add(amount).ok_or(VaultError::Overflow)?;
    token::transfer_checked(
        CpiContext::new(
            ctx.accounts.token_program.key(),
            TransferChecked {
                from: ctx.accounts.admin_tokens.to_account_info(),
                mint: ctx.accounts.mint.to_account_info(),
                to: ctx.accounts.tokens.to_account_info(),
                authority: ctx.accounts.admin.to_account_info(),
            },
        ),
        amount,
        ctx.accounts.mint.decimals,
    )?;
    emit_cpi!(HouseFunded { vault: ctx.accounts.vault.key(), from: ctx.accounts.admin.key(), amount });
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct WithdrawHouse<'info> {
    pub admin: Signer<'info>,
    #[account(mut, has_one = admin @ VaultError::NotAdmin, has_one = tokens, has_one = mint)]
    pub vault: Box<Account<'info, Vault>>,
    #[account(mut, token::mint = mint)]
    pub to: Box<Account<'info, TokenAccount>>,
    #[account(mut)]
    pub tokens: Box<Account<'info, TokenAccount>>,
    pub mint: Box<Account<'info, Mint>>,
    pub token_program: Program<'info, Token>,
}

/// Treasury money only: never a pool's, a player's or the fees.
pub fn handle_withdraw_house<'info>(ctx: Context<'info, WithdrawHouse<'info>>, amount: u64) -> Result<()> {
    require!(amount <= ctx.accounts.vault.treasury, VaultError::InsufficientHouse);
    ctx.accounts.vault.treasury -= amount;
    let a = &ctx.accounts;
    pay_out(&a.vault, &a.tokens, &a.mint, &a.to, &a.token_program, amount)?;
    emit_cpi!(HouseWithdrawn { vault: a.vault.key(), to: a.to.key(), amount });
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct AdminOnly<'info> {
    pub admin: Signer<'info>,
    #[account(mut, has_one = admin @ VaultError::NotAdmin)]
    pub vault: Box<Account<'info, Vault>>,
}

/// The fee ceiling for trades opened from now on; each trade keeps the rate it opened with.
pub fn handle_set_fee_bps<'info>(ctx: Context<'info, AdminOnly<'info>>, fee_bps: u16) -> Result<()> {
    require!(fee_bps <= ctx.accounts.vault.fee_limit_bps, VaultError::FeeAboveLimit);
    ctx.accounts.vault.fee_bps = fee_bps;
    emit_cpi!(FeeBpsSet { vault: ctx.accounts.vault.key(), fee_bps });
    Ok(())
}

/// Proposes a new admin; the zero key cancels a proposal. The role moves only on `accept_admin`.
pub fn handle_transfer_admin<'info>(ctx: Context<'info, AdminOnly<'info>>, to: Pubkey) -> Result<()> {
    ctx.accounts.vault.pending_admin = to;
    emit_cpi!(AdminProposed { vault: ctx.accounts.vault.key(), pending_admin: to });
    Ok(())
}

/// Lifts a pause. Admin only, so a hot guardian key can stop the vault but not restart it.
pub fn handle_unpause<'info>(ctx: Context<'info, AdminOnly<'info>>) -> Result<()> {
    ctx.accounts.vault.paused = false;
    emit_cpi!(Unpaused { vault: ctx.accounts.vault.key(), by: ctx.accounts.admin.key() });
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct AcceptAdmin<'info> {
    pub new_admin: Signer<'info>,
    #[account(mut)]
    pub vault: Box<Account<'info, Vault>>,
}

pub fn handle_accept_admin<'info>(ctx: Context<'info, AcceptAdmin<'info>>) -> Result<()> {
    let who = ctx.accounts.new_admin.key();
    let v = &mut ctx.accounts.vault;
    require!(v.pending_admin == who && who != Pubkey::default(), VaultError::NotPendingAdmin);
    let previous_admin = v.admin;
    v.admin = who;
    v.pending_admin = Pubkey::default();
    emit_cpi!(AdminTransferred { vault: ctx.accounts.vault.key(), previous_admin, new_admin: who });
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct SetFeeRecipient<'info> {
    pub admin: Signer<'info>,
    #[account(mut, has_one = admin @ VaultError::NotAdmin)]
    pub vault: Box<Account<'info, Vault>>,
    #[account(token::mint = vault.mint)]
    pub fee_recipient: Box<Account<'info, TokenAccount>>,
}

pub fn handle_set_fee_recipient<'info>(ctx: Context<'info, SetFeeRecipient<'info>>) -> Result<()> {
    let fee_recipient = ctx.accounts.fee_recipient.key();
    ctx.accounts.vault.fee_recipient = fee_recipient;
    emit_cpi!(FeeRecipientSet { vault: ctx.accounts.vault.key(), fee_recipient });
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct WithdrawFees<'info> {
    #[account(mut, has_one = tokens, has_one = mint, has_one = fee_recipient)]
    pub vault: Box<Account<'info, Vault>>,
    #[account(mut)]
    pub fee_recipient: Box<Account<'info, TokenAccount>>,
    #[account(mut)]
    pub tokens: Box<Account<'info, TokenAccount>>,
    pub mint: Box<Account<'info, Mint>>,
    pub token_program: Program<'info, Token>,
}

/// Anyone may sweep the fees; they only ever go to the recipient the admin set. Works while paused.
pub fn handle_withdraw_fees<'info>(ctx: Context<'info, WithdrawFees<'info>>) -> Result<()> {
    let amount = ctx.accounts.vault.fees;
    if amount == 0 {
        return Ok(());
    }
    ctx.accounts.vault.fees = 0;
    let a = &ctx.accounts;
    pay_out(&a.vault, &a.tokens, &a.mint, &a.fee_recipient, &a.token_program, amount)?;
    emit_cpi!(FeesWithdrawn { vault: a.vault.key(), to: a.fee_recipient.key(), amount });
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct Pause<'info> {
    pub guardian: Signer<'info>,
    #[account(mut, has_one = guardian @ VaultError::NotGuardian)]
    pub vault: Box<Account<'info, Vault>>,
}

/// Stops new deposits and new fills. Settling, voids, withdrawals, exits, releases, pool moves and fee sweeps keep
/// working.
pub fn handle_pause<'info>(ctx: Context<'info, Pause<'info>>) -> Result<()> {
    ctx.accounts.vault.paused = true;
    emit_cpi!(Paused { vault: ctx.accounts.vault.key(), by: ctx.accounts.guardian.key() });
    Ok(())
}
