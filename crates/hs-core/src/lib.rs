pub mod data;
pub mod monster_masks;
pub mod data_generated;
pub mod save;
pub mod sim;

pub use data::{BadgeInfo, MissionInfo, SpawnSlot, WeaponInfo, SLOTS};
pub use data_generated::{BADGES, MISSIONS, WEAPONS};
pub use save::{Save, Val};
pub use sim::{
    as_round, howmany_bows, recompute_stats, Arrow, DmgNum, Monster, Phase, PickIcon, Results, Sim,
    GRAVITY, GROUND_Y, HUNTER_X, HUNTER_Y, STAGE_H, STAGE_W,
};

/// Port of AS2 `apply_commas` (frame_1 helper): joins digit groups with commas.
pub fn apply_commas(n: f64) -> String {
    // SWF applycommas: digits = ceil(log10(num)); num<=0 or NaN -> "" -> "0"; digits extracted by floor (truncation).
    if !(n > 0.0) || !n.is_finite() {
        return "0".to_string();
    }
    let v = n.trunc();
    if v <= 0.0 { return "0".to_string(); }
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
        assert!(sim.arrows.len() >= 1, "arrows={}", sim.arrows.len());
    }
    #[test]
    fn sim_tick_menu_noop_keeps_phase() {
        let mut sim = fresh();
        sim.tick();
        assert_eq!(sim.phase, Phase::Menu);
    }
}
