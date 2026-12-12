//! hs-core: deterministic simulation, save data and game tables.
//!
//! Pure logic: no rendering, no platform APIs. Shells drive `Sim`
//! at a fixed 30 Hz; rendering lives in hs-render and must stay
//! bit-identical to the SWF (see docs/FINDING_LEDGER.md).
#![allow(clippy::neg_cmp_op_on_partial_ord)] // deliberate NaN guards (cont357 parity)
#![allow(clippy::collapsible_if)] // nested badge gates are not collapsible (cont913)

pub mod data;
pub mod data_generated;
pub mod entities;
pub mod monster_masks;
pub mod save;
pub mod sim;

pub use data::{
    howmany_bows, recompute_stats, BadgeInfo, MissionInfo, SpawnSlot, WeaponInfo, SLOTS,
};
pub use data_generated::{BADGES, MISSIONS, WEAPONS};
pub use save::{Save, Val};
pub use sim::{
    as_round, Arrow, DmgNum, Monster, Phase, PickIcon, Results, Sim, GRAVITY, GROUND_Y, HUNTER_X,
    HUNTER_Y, STAGE_H, STAGE_W,
};

/// Port of AS2 `apply_commas` (frame_1 helper): joins digit groups with commas.
/// cont789 #4/LOOP15: scratch variant - same output bytes as apply_commas.
pub fn apply_commas_into(n: f64, out: &mut String) {
    out.clear();
    if !(n > 0.0) || !n.is_finite() {
        out.push('0');
        return;
    }
    let v = n.trunc();
    if v <= 0.0 {
        out.push('0');
        return;
    }
    let mut digits = [0u8; 20];
    let mut x = v as u64;
    let mut nd = 0usize;
    loop {
        digits[nd] = b'0' + (x % 10) as u8;
        nd += 1;
        x /= 10;
        if x == 0 {
            break;
        }
    }
    for i in (0..nd).rev() {
        if i + 1 < nd && (i + 1) % 3 == 0 {
            out.push(',');
        }
        out.push(digits[i] as char);
    }
}
/// AS2 applycommas(): thousands-separated integer string
/// (delegates to the scratch variant for identical bytes).
pub fn apply_commas(n: f64) -> String {
    // SWF applycommas: digits = ceil(log10(num)); num<=0 or NaN -> "" -> "0"; digits extracted by floor (truncation).
    if !(n > 0.0) || !n.is_finite() {
        return "0".to_string();
    }
    let v = n.trunc();
    if v <= 0.0 {
        return "0".to_string();
    }
    let s = format!("{}", v as u64);
    let bytes = s.as_bytes();
    let mut out = String::new();
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(*b as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fresh() -> Sim {
        Sim::new(Save::default())
    }
    #[test]
    fn apply_commas_into_matches() {
        // cont789: scratch variant byte-identical incl. edge inputs.
        for v in [
            0.0,
            1.0,
            999.0,
            1000.0,
            1234567.0,
            7654321.0,
            -5.0,
            f64::NAN,
            f64::INFINITY,
            1e15,
            0.5,
            999.9,
        ] {
            let mut out = String::from("stale");
            apply_commas_into(v, &mut out);
            assert_eq!(out, apply_commas(v), "v={v}");
        }
    }
    #[test]
    fn apply_commas_basics() {
        assert_eq!(apply_commas(0.0), "0");
        assert_eq!(apply_commas(999.0), "999");
        assert_eq!(apply_commas(1234567.0), "1,234,567");
        assert_eq!(apply_commas(-1234.0), "0"); // SWF: log(neg)=NaN -> "" -> "0"
    }
    #[test]
    fn sim_press_release_creates_arrow_or_charges() {
        let mut sim = fresh();
        sim.start_mission("1");
        assert_eq!(sim.phase, Phase::Combat);
        sim.press_fire();
        for _ in 0..30 {
            sim.tick();
        }
        assert!(sim.bowpower >= 5.0, "pow={}", sim.bowpower);
        sim.release_fire(400.0, 200.0);
        assert!(!sim.arrows.is_empty(), "arrows={}", sim.arrows.len());
    }
    #[test]
    fn sim_tick_menu_noop_keeps_phase() {
        let mut sim = fresh();
        sim.tick();
        assert_eq!(sim.phase, Phase::Menu);
    }
}
