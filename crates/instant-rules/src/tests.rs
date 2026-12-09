//! The BSC vault's rule and money tests, ported. Each case names the Foundry test it comes from in
//! `crisp-updown-contracts/test/`.

extern crate std;

use crate::updown::{self, Caps, Decision, State, Terms};
use crate::*;
use proptest::prelude::*;

const UP: u8 = 0;
const DOWN: u8 = 1;

fn r(seq: u64, clock: i64, line: i64) -> Reading {
    Reading::with_i64(7, seq, clock, line)
}

fn open_t(side: u8, t: &Terms, entry: &[Reading], caps: &Caps) -> Result<State, u16> {
    updown::open(side, &t.encode(), entry, caps)
}

/// RuleParity.t.sol `_cases`, from crisp-updown's rules.rs `up_and_down_and_tie`, in order.
#[test]
fn up_and_down_and_tie() {
    use Outcome::*;
    let cases: [(u8, i64, i64, Outcome); 12] = [
        (UP, 100, 101, Won),
        (UP, 100, 99, Lost),
        (DOWN, 100, 99, Won),
        // Team B's lead shrinking from 500 to 400 is the line going up: team A gained ground.
        (UP, -500, -400, Won),
        (DOWN, -500, -400, Lost),
        (DOWN, -500, -900, Won),
        // A lead that changes hands is the line crossing zero, and is read like any other move.
        (DOWN, 200, -500, Won),
        (UP, 200, -500, Lost),
        (UP, -800, 300, Won),
        // The same size of lead on the other side is not a tie: the line moved the whole way across.
        (DOWN, 400, -400, Won),
        (UP, -500, -500, Tied),
        (DOWN, 0, 0, Tied),
    ];
    for (side, entry, settle, want) in cases {
        assert_eq!(updown::outcome(Side::from_u8(side).unwrap(), entry, settle), want, "{side} {entry} {settle}");
        // End to end through the module: open on the entry line, decide on the settle line.
        let terms = Terms { duration: 30, quoted_seq: 1, entry_lag: 3, max_late: 20 };
        let st = open_t(side, &terms, &[r(1, 600, entry)], &updown::DEPLOY_CAPS).unwrap();
        assert_eq!(updown::decide(side, &st, &[r(2, 629, entry), r(3, 630, settle)]), Decision::Decided(want));
        // And the money agrees with `returned`, fee 0.
        let s = settle_money(want, 100, 0, 190);
        assert_eq!(s.back, returned(want, 100, 190));
    }
}

fn settle_money(o: Outcome, stake: u64, bps: u16, price: u16) -> Settlement {
    settle(o, stake, bps, price, false)
}

/// RuleParity.t.sol `test_payoutRoundsDownAndNeverMints`.
#[test]
fn payout_rounds_down_and_never_mints() {
    assert_eq!(payout(100, 190), 190);
    assert_eq!(payout(15, 190), 28); // 28.5 rounds down
    assert_eq!(returned(Outcome::Tied, 15, 190), 15);
    assert_eq!(returned(Outcome::Lost, 15, 190), 0);
    for stake in 1..2000u64 {
        assert!(payout(stake, 190) <= stake * 19 / 10);
        assert!(liability(stake, 190) < stake);
    }
}

/// RuleParity.t.sol `test_settlingWaitsThenSettlesThenGivesUp`: entry clock 600, duration 30, so the settle time
/// is 630; 20 seconds of lateness allowed.
#[test]
fn settling_waits_then_settles_then_gives_up() {
    let st = State { entry_line: 0, entry_seq: 1, settle_at: 630, max_late: 20 };
    assert_eq!(updown::decide(UP, &st, &[r(2, 628, 0), r(3, 629, 1)]), Decision::NotYet(updown::NOT_FIRST_AT_OR_AFTER));
    assert_eq!(updown::decide(UP, &st, &[r(2, 629, 0), r(3, 651, 1)]), Decision::Void(updown::LATE_TICK));
    assert_eq!(updown::decide(UP, &st, &[r(2, 629, 0), r(3, 630, 1)]), Decision::Decided(Outcome::Won));
    assert_eq!(updown::decide(UP, &st, &[r(2, 629, 0), r(3, 650, 1)]), Decision::Decided(Outcome::Won));
}

/// Modules.t.sol `test_openRefusals`, with the test deploy's caps (120 s late, 10 readings of lag).
#[test]
fn open_refusals() {
    let caps = Caps { max_late: 120, max_entry_lag: 10 };
    let ok = Terms { duration: 30, quoted_seq: 100, entry_lag: 3, max_late: 20 };
    let e = [r(100, 600, 5)];
    assert_eq!(open_t(2, &ok, &e, &caps), Err(updown::BAD_SIDE));
    assert_eq!(open_t(0, &Terms { duration: 0, ..ok }, &e, &caps), Err(updown::BAD_TERMS));
    assert_eq!(open_t(0, &Terms { max_late: 121, ..ok }, &e, &caps), Err(updown::LATE_ABOVE_CAP));
    assert_eq!(open_t(0, &Terms { entry_lag: 11, ..ok }, &e, &caps), Err(updown::LAG_ABOVE_CAP));
    assert_eq!(open_t(0, &ok, &[r(100, 600, 5), r(101, 601, 5)], &caps), Err(updown::ENTRY_COUNT));
    assert_eq!(open_t(0, &ok, &[], &caps), Err(updown::ENTRY_COUNT));
    assert_eq!(open_t(0, &ok, &[r(99, 600, 5)], &caps), Err(updown::ENTRY_OUT_OF_RANGE));
    assert_eq!(open_t(0, &ok, &[r(104, 600, 5)], &caps), Err(updown::ENTRY_OUT_OF_RANGE));
    assert_eq!(open_t(0, &ok, &[r(100, i64::MAX - 10, 5)], &caps), Err(updown::BAD_LINE));
    let st = open_t(0, &ok, &e, &caps).unwrap();
    assert_eq!(st, State { entry_line: 5, entry_seq: 100, settle_at: 630, max_late: 20 });
    // The last reading the lag allows still opens.
    assert!(open_t(0, &ok, &[r(103, 600, 5)], &caps).is_ok());
}

/// Modules.t.sol `test_decideRefusalsAndVoid`, F1's 3 seconds of lateness.
#[test]
fn decide_refusals_and_void() {
    let st = State { entry_line: 5, entry_seq: 100, settle_at: 630, max_late: 3 };
    assert_eq!(updown::decide(0, &st, &[r(101, 630, 9)]), Decision::NotYet(updown::EVIDENCE_COUNT));
    assert_eq!(updown::decide(0, &st, &[r(101, 629, 5), r(103, 630, 9)]), Decision::NotYet(updown::NOT_CONSECUTIVE));
    assert_eq!(updown::decide(0, &st, &[r(u64::MAX, 629, 5), r(0, 630, 9)]), Decision::NotYet(updown::NOT_CONSECUTIVE));
    assert_eq!(updown::decide(0, &st, &[r(98, 629, 5), r(99, 630, 9)]), Decision::NotYet(updown::NOT_CONSECUTIVE));
    assert_eq!(updown::decide(0, &st, &[r(101, 630, 5), r(102, 631, 9)]), Decision::NotYet(updown::NOT_FIRST_AT_OR_AFTER));
    assert_eq!(updown::decide(0, &st, &[r(101, 629, 5), r(102, 634, 9)]), Decision::Void(updown::LATE_TICK));
    assert_eq!(updown::decide(0, &st, &[r(101, 629, 5), r(102, 633, 9)]), Decision::Decided(Outcome::Won));
    // The entry reading itself may be the first of the two.
    assert_eq!(updown::decide(0, &st, &[r(100, 629, 5), r(101, 633, 4)]), Decision::Decided(Outcome::Lost));
}

/// UpDownVault.t.sol SettleTest's money cases.
#[test]
fn settle_money_cases() {
    // 10.00 at 1.90 with a 1% fee: 1,881 cents back, a 10-cent fee, and the house pays 891.
    let a = amounts(1000, 100, 190, false);
    assert_eq!(a, Amounts { fee: 10, pay: 1881, liability: 891 });
    let won = settle(Outcome::Won, 1000, 100, 190, false);
    assert_eq!((won.back, won.fee, won.house_gain, won.release), (1881, 10, 0, 891));
    let lost = settle(Outcome::Lost, 1000, 100, 190, false);
    assert_eq!((lost.back, lost.fee, lost.house_gain, lost.release), (0, 10, 891 + 990, 891));
    let tied = settle(Outcome::Tied, 1000, 100, 190, false);
    assert_eq!((tied.back, tied.fee, tied.house_gain), (1000, 0, 891));
    // A 99-cent stake pays no fee at 1% and 188 back on a win.
    let small = amounts(99, 100, 190, false);
    assert_eq!((small.fee, small.pay), (0, 188));
}

/// UpDownVault.t.sol FeeRoundsUpTest.
#[test]
fn fee_rounds_up() {
    assert_eq!(fee_of(99, 100, true), 1);
    assert_eq!(fee_of(100, 100, true), 1);
    assert_eq!(fee_of(101, 100, true), 2);
    assert_eq!(fee_of(99, 100, false), 0);
}

/// Audit.t.sol FeeRoundsUpLimitTest (finding A-03): the fee charged after rounding must stay within the limit.
#[test]
fn rounded_fee_stays_within_the_limit() {
    // A 1-cent stake at 1%, rounded up, would charge 1 cent: 100%.
    assert!(!fee_within(1, 100, 500, 100, true));
    assert!(fee_within(100, 100, 500, 100, true));
    // The rate is held to both the vault's ceiling and the order's own limit.
    assert!(!fee_within(1000, 101, 500, 100, false));
    assert!(!fee_within(1000, 101, 100, 500, false));
    assert!(fee_within(1000, 100, 100, 100, false));
}

/// UpDownVault.t.sol DailyLossTest, limit 30.00, on the pure rule plus `settle`'s loss.
#[test]
fn daily_loss() {
    let limit = 3000;
    // Open stakes count as at risk.
    assert!(daily_loss_ok(true, 0, 0, 2000, limit));
    assert!(!daily_loss_ok(true, 0, 2000, 1001, limit));
    assert!(daily_loss_ok(true, 0, 2000, 1000, limit));
    // A loss counts the full stake, fee included.
    let lost = settle(Outcome::Lost, 2000, 100, 190, false);
    assert_eq!(lost.loss, 2000);
    assert!(!daily_loss_ok(true, 2000, 0, 1001, limit));
    assert!(daily_loss_ok(true, 2000, 0, 1000, limit));
    // A win offsets: lost 20, then won 9 on a 10 Down at 1.90.
    let won = settle(Outcome::Won, 1000, 0, 190, false);
    assert_eq!(2000 + won.loss, 1100);
    assert!(daily_loss_ok(true, 1100, 0, 1900, limit));
    // A day in profit does not buy room past the limit (A-15).
    let big = settle(Outcome::Won, 2000, 0, 400, false);
    assert_eq!(big.loss, -6000);
    assert!(!daily_loss_ok(true, -6000, 0, 3001, limit));
    assert!(daily_loss_ok(true, -6000, 0, 3000, limit));
    // Ties and voids do not count.
    assert_eq!(settle(Outcome::Tied, 2000, 100, 190, false).loss, 0);
    assert_eq!(settle(Outcome::Void, 2000, 100, 190, false).loss, 0);
    // Yesterday's loss does not count today.
    assert!(daily_loss_ok(false, 3000, 0, 3000, limit));
}

/// DailyLossTest `test_resetsAtDayBoundary`: days start at midnight UTC+8 with an 8-hour offset.
#[test]
fn day_boundary() {
    let offset = 8 * 3600;
    let next_day = 1_764_806_400 - offset; // 2025-12-04 00:00 UTC+8
    assert_eq!(day_of(next_day - 1, offset) + 1, day_of(next_day, offset));
    assert_eq!(day_of(next_day, offset), (next_day + offset) / 86_400);
}

#[test]
fn reading_message_round_trips() {
    let reading = Reading::with_i64(42, 9, -3, -812);
    let (m, n) = reading_message(*b"tag12345", 7_001, &reading);
    assert_eq!(n, 48);
    assert_eq!(&m[8..16], &7_001u64.to_le_bytes(), "the event id follows the tag");
    assert_eq!(
        parse_reading_message(&m[..n]),
        Some((*b"tag12345", EventReading { event_id: 7_001, reading }))
    );
    // The header alone, or a line past 32 bytes, is not a reading.
    assert_eq!(parse_reading_message(&m[..40]), None);
    assert_eq!(parse_reading_message(&[0u8; 73]), None);
    // A module's line may be any size from 1 to 32 bytes.
    let wide = Reading::new(42, 9, -3, &[0xAB; 32]).unwrap();
    let (m, n) = reading_message(*b"tag12345", 7_001, &wide);
    assert_eq!(
        (n, parse_reading_message(&m[..n])),
        (72, Some((*b"tag12345", EventReading { event_id: 7_001, reading: wide })))
    );
    // The same reading of another event is another message.
    assert_ne!(reading_message(*b"tag12345", 7_002, &reading).0, reading_message(*b"tag12345", 7_001, &reading).0);
}

#[test]
fn pool_closed_is_24() {
    assert_eq!(Refusal::PoolClosed as u8, 24);
    assert_eq!(Refusal::NoTradeSlot as u8, 23);
}

proptest! {
    /// Modules.t.sol `testFuzz_packRoundTrips`.
    #[test]
    fn state_packs_and_unpacks(line in any::<i64>(), seq in any::<u64>(), settle_at in any::<i64>(), late in any::<u32>()) {
        let st = State { entry_line: line, entry_seq: seq, settle_at, max_late: late };
        prop_assert_eq!(State::unpack(&st.pack()), st);
    }

    /// RuleParity.t.sol `testFuzz_outcomeMatchesRule`, restated independently.
    #[test]
    fn outcome_matches_rule(up in any::<bool>(), entry in any::<i64>(), settle in any::<i64>()) {
        let diff = settle as i128 - entry as i128;
        let want = if diff == 0 { Outcome::Tied } else if (diff > 0) == up { Outcome::Won } else { Outcome::Lost };
        prop_assert_eq!(updown::outcome(if up { Side::Up } else { Side::Down }, entry, settle), want);
    }

    /// RuleParity.t.sol `testFuzz_payoutMatchesRule`.
    #[test]
    fn payout_matches_rule(stake in any::<u32>(), price in 101u16..=1000) {
        let want = stake as u64 * price as u64 / 100;
        prop_assert_eq!(payout(stake as u64, price), want);
        prop_assert_eq!(liability(stake as u64, price), want - stake as u64);
    }

    /// Audit.t.sol ConservationFuzzTest: every settlement moves exactly the stake and the locked liability.
    #[test]
    fn settlement_conserves_money(stake in 1u64..1_000_000_000, price in 101u16..=1000, bps in 0u16..=500, up in any::<bool>(), o in 1u8..=4) {
        let outcome = [Outcome::Won, Outcome::Lost, Outcome::Tied, Outcome::Void][(o - 1) as usize];
        let s = settle(outcome, stake, bps, price, up);
        let a = amounts(stake, bps, price, up);
        prop_assert_eq!(stake + a.liability, s.back + s.house_gain + s.fee);
        prop_assert_eq!(s.release, a.liability);
        prop_assert!(s.back <= a.pay.max(stake));
    }
}

/// Solana's encodings: terms are 20 bytes and a line is one 8-byte `i64`; anything else is refused with the codes BSC
/// gives a word that does not fit (Modules.t.sol `test_openRefusals`, `testFuzz_termsRoundTrip`, `testFuzz_lineRoundTrips`).
#[test]
fn terms_and_lines_of_the_wrong_size_are_refused() {
    let caps = updown::DEPLOY_CAPS;
    let t = Terms { duration: 15, quoted_seq: 5, entry_lag: 3, max_late: 3 };
    let e = [r(5, 100, 1)];
    assert_eq!(updown::open(0, &t.encode()[..19], &e, &caps), Err(updown::BAD_TERMS));
    assert_eq!(updown::open(0, &[0u8; 21], &e, &caps), Err(updown::BAD_TERMS));
    let short_line = Reading::new(7, 5, 100, &[1, 2, 3, 4]).unwrap();
    assert_eq!(updown::open(0, &t.encode(), &[short_line], &caps), Err(updown::BAD_LINE));
    let st = updown::open(0, &t.encode(), &e, &caps).unwrap();
    let late_line = Reading::new(7, 7, 115, &[9; 9]).unwrap();
    assert_eq!(updown::decide(0, &st, &[r(6, 114, 1), late_line]), Decision::NotYet(updown::BAD_LINE));
    // A late settle reading is a proven void before its line is even read, as on BSC.
    let too_late = Reading::new(7, 7, 119, &[9; 9]).unwrap();
    assert_eq!(updown::decide(0, &st, &[r(6, 114, 1), too_late]), Decision::Void(updown::LATE_TICK));
}

proptest! {
    #[test]
    fn terms_round_trip(d in any::<u32>(), q in any::<u64>(), l in any::<u32>(), m in any::<u32>()) {
        let t = Terms { duration: d, quoted_seq: q, entry_lag: l, max_late: m };
        prop_assert_eq!(Terms::decode(&t.encode()), Some(t));
    }

    #[test]
    fn lines_round_trip(line in any::<i64>(), seq in any::<u64>(), clock in any::<i64>()) {
        let r = Reading::with_i64(3, seq, clock, line);
        prop_assert_eq!(updown::line_of(&r), Some(line));
    }
}
