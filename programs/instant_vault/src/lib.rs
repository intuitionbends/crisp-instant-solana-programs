//! The Instant Markets vault on Solana: custody and settlement for trades decided in seconds.
//!
//! **InstantVault v1: one pool per event.** It holds, in one token, each player's balance, a treasury, one pool per
//! event (a race, a match) and the fees, kept apart in its books. Every trade draws on its own event's pool and on
//! nothing else, so an event can lose at most what its pool holds; all of the event's markets share it. The allocator
//! moves free money between the treasury and the pools. The operator fills orders signed by players' session keys,
//! each opening a trade, and settles them from readings signed by the oracle, each naming its event. A rule module
//! named in each order says whether it may open and how it came out; the vault does every check about money and all
//! the arithmetic.
//!
//! This is `InstantVault` v1 from `crisp-instant-evm`, with the same money rules, checks in the same order, refusal
//! numbers, pools, roles and batch behaviour (the shared spec of 8 December 2026), built the Solana way:
//!
//! - one program, many vault instances (`["vault", id]`); the wallet and session keys sign transactions instead of
//!   EIP-712 messages; readings are ed25519, verified by the Ed25519 program in the same transaction;
//! - a trade lives in a slot of its player's account; rule modules are separate programs that can never change,
//!   asked by CPI once per chunk; events come once per batch;
//! - a pool is an account (`["pool", vault, event_id]`) that exists while it is open; every batch is of one event and
//!   writes only its pool and its players, never the vault, so events run in parallel; the operator's liveness is a
//!   heartbeat account;
//! - batches are sized for v1 transactions (4,096 bytes, 12 signatures, 64 accounts) and run in parallel.
//!
//! Words follow the Instant Markets glossary: an order is filled, which opens a trade; a trade is settled won, lost
//! or tied, or voided with a reason.

pub mod constants;
pub mod emit;
pub mod error;
pub mod events;
pub mod instructions;
pub mod readings;
pub mod registry;
pub mod state;

use anchor_lang::prelude::*;

pub use constants::*;
pub use instructions::*;
pub use state::*;

declare_id!("3k7WAiW3KGMyumGxHYYMEmgF86wwekDs3jeUMeFJZ6pQ");

/// The 8 bytes that name a vault, its program and its cluster inside every signed reading: the start of
/// sha256(`"instant-vault/1/reading"` ‖ program id ‖ vault ‖ cluster genesis hash). The counterpart of BSC's
/// EIP-712 domain (name, version, chain id, contract).
pub fn vault_tag(program_id: &Pubkey, vault: &Pubkey, genesis_hash: &[u8; 32]) -> [u8; 8] {
    let h = solana_sha256_hasher::hashv(&[instant_rules::READING_DOMAIN, program_id.as_ref(), vault.as_ref(), genesis_hash]);
    h.to_bytes()[..8].try_into().unwrap()
}

#[program]
pub mod instant_vault {
    use super::*;

    // -------------------------------------------------------------------------------- setup and the treasury

    pub fn initialize<'info>(ctx: Context<'info, Initialize<'info>>, id: u64, args: InitializeArgs) -> Result<()> {
        admin::handle_initialize(ctx, id, args)
    }

    pub fn fund_house<'info>(ctx: Context<'info, FundHouse<'info>>, amount: u64) -> Result<()> {
        admin::handle_fund_house(ctx, amount)
    }

    pub fn withdraw_house<'info>(ctx: Context<'info, WithdrawHouse<'info>>, amount: u64) -> Result<()> {
        admin::handle_withdraw_house(ctx, amount)
    }

    pub fn set_fee_bps<'info>(ctx: Context<'info, AdminOnly<'info>>, fee_bps: u16) -> Result<()> {
        admin::handle_set_fee_bps(ctx, fee_bps)
    }

    pub fn set_fee_recipient<'info>(ctx: Context<'info, SetFeeRecipient<'info>>) -> Result<()> {
        admin::handle_set_fee_recipient(ctx)
    }

    pub fn withdraw_fees<'info>(ctx: Context<'info, WithdrawFees<'info>>) -> Result<()> {
        admin::handle_withdraw_fees(ctx)
    }

    pub fn transfer_admin<'info>(ctx: Context<'info, AdminOnly<'info>>, to: Pubkey) -> Result<()> {
        admin::handle_transfer_admin(ctx, to)
    }

    pub fn accept_admin<'info>(ctx: Context<'info, AcceptAdmin<'info>>) -> Result<()> {
        admin::handle_accept_admin(ctx)
    }

    pub fn pause<'info>(ctx: Context<'info, Pause<'info>>) -> Result<()> {
        admin::handle_pause(ctx)
    }

    pub fn unpause<'info>(ctx: Context<'info, AdminOnly<'info>>) -> Result<()> {
        admin::handle_unpause(ctx)
    }

    // ------------------------------------------------------------------------------------------------ pools

    pub fn open_pool<'info>(ctx: Context<'info, OpenPool<'info>>, event_id: u64, amount: u64) -> Result<()> {
        pools::handle_open_pool(ctx, event_id, amount)
    }

    pub fn fund_pool<'info>(ctx: Context<'info, MovePool<'info>>, amount: u64) -> Result<()> {
        pools::handle_fund_pool(ctx, amount)
    }

    pub fn sweep_pool<'info>(ctx: Context<'info, MovePool<'info>>, amount: u64) -> Result<()> {
        pools::handle_sweep_pool(ctx, amount)
    }

    pub fn close_pool<'info>(ctx: Context<'info, ClosePool<'info>>) -> Result<()> {
        pools::handle_close_pool(ctx)
    }

    pub fn release_stale<'info>(ctx: Context<'info, ReleaseStale<'info>>, trade_ids: Vec<[u8; 16]>) -> Result<()> {
        pools::handle_release_stale(ctx, trade_ids)
    }

    // ----------------------------------------------------------------------------------------- key rotation

    pub fn propose_key<'info>(ctx: Context<'info, AdminOnly<'info>>, role: u8, key: Pubkey) -> Result<()> {
        keys::handle_propose_key(ctx, role, key)
    }

    pub fn cancel_key<'info>(ctx: Context<'info, AdminOnly<'info>>, role: u8) -> Result<()> {
        keys::handle_cancel_key(ctx, role)
    }

    pub fn execute_key<'info>(ctx: Context<'info, AdminOnly<'info>>, role: u8) -> Result<()> {
        keys::handle_execute_key(ctx, role)
    }

    // ------------------------------------------------------------------------------------------ rule modules

    pub fn propose_module<'info>(ctx: Context<'info, ProposeModule<'info>>, id: u32) -> Result<()> {
        modules::handle_propose_module(ctx, id)
    }

    pub fn cancel_module<'info>(ctx: Context<'info, CancelModule<'info>>) -> Result<()> {
        modules::handle_cancel_module(ctx)
    }

    pub fn add_module<'info>(ctx: Context<'info, AddModule<'info>>) -> Result<()> {
        modules::handle_add_module(ctx)
    }

    pub fn close_module<'info>(ctx: Context<'info, CloseModule<'info>>) -> Result<()> {
        modules::handle_close_module(ctx)
    }

    pub fn reopen_module<'info>(ctx: Context<'info, ReopenModule<'info>>) -> Result<()> {
        modules::handle_reopen_module(ctx)
    }

    // --------------------------------------------------------------------------------------------- players

    pub fn authorise<'info>(ctx: Context<'info, Authorise<'info>>, permission: PermissionArgs) -> Result<()> {
        player::handle_authorise(ctx, permission)
    }

    pub fn deposit<'info>(ctx: Context<'info, Deposit<'info>>, session_key: Pubkey, amount: u64) -> Result<()> {
        player::handle_deposit(ctx, session_key, amount)
    }

    pub fn withdraw<'info>(ctx: Context<'info, Withdraw<'info>>, amount: u64) -> Result<()> {
        player::handle_withdraw(ctx, amount)
    }

    pub fn revoke<'info>(ctx: Context<'info, Revoke<'info>>, session_key: Pubkey) -> Result<()> {
        player::handle_revoke(ctx, session_key)
    }

    pub fn exit<'info>(ctx: Context<'info, Exit<'info>>) -> Result<()> {
        player::handle_exit(ctx)
    }

    pub fn close_player<'info>(ctx: Context<'info, ClosePlayer<'info>>) -> Result<()> {
        player::handle_close_player(ctx)
    }

    pub fn heartbeat<'info>(ctx: Context<'info, Beat<'info>>) -> Result<()> {
        player::handle_heartbeat(ctx)
    }

    // ----------------------------------------------------------------------------------------------- trades

    pub fn open_trades<'info>(ctx: Context<'info, OpenTrades<'info>>, event_id: u64, modules: u8, fills: Vec<Fill>) -> Result<()> {
        trading::handle_open_trades(ctx, event_id, modules, fills)
    }

    pub fn settle_trades<'info>(
        ctx: Context<'info, SettleTrades<'info>>,
        event_id: u64,
        modules: u8,
        items: Vec<SettleItem>,
    ) -> Result<()> {
        trading::handle_settle_trades(ctx, event_id, modules, items)
    }

    pub fn void_trades<'info>(ctx: Context<'info, VoidTrades<'info>>, event_id: u64, items: Vec<VoidItem>) -> Result<()> {
        trading::handle_void_trades(ctx, event_id, items)
    }
}
