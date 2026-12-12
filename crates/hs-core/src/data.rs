//! Static tables generated from the SWF (see tools/gen_data.py).

use crate::data_generated::WEAPONS;
use crate::save::Save;
use crate::sim::as_round;

/// One purchasable bow: cost and combat stats.
#[derive(Clone, Copy, Debug)]
pub struct WeaponInfo {
    pub name: &'static str,
    pub atk_rep: f64,
    pub cost: f64,
    pub req_s: f64,
    pub z: f64,
}

/// One badge definition (title/description shown in the badge panel).
#[derive(Clone, Copy, Debug)]
pub struct BadgeInfo {
    pub key: &'static str,
    pub name: &'static str,
    pub desc: &'static str,
    pub earn: &'static str,
}

/// One monster spawn slot of a mission (template for spawned monsters).
#[derive(Clone, Copy, Debug)]
pub struct SpawnSlot {
    pub odds: f64,
    pub speed: f64,
    pub xp: f64,
    pub hp: f64,
    pub kb: f64,
    pub growth: f64,
    pub ystart: f64,
    pub link: &'static str,
    pub boss: &'static str,
    pub fx: i32,
}

/// One mission: requirements plus its three spawn slots (a/b/c).
#[derive(Clone, Copy, Debug)]
pub struct MissionInfo {
    pub key: &'static str,
    pub name: &'static str,
    pub req_gp: f64,
    pub gs: f64,
    pub a: SpawnSlot,
    pub b: SpawnSlot,
    pub c: SpawnSlot,
}

/// Slot indices "a"/"b"/"c" used to address a mission's spawn slots.
pub const SLOTS: usize = 3;

impl MissionInfo {
    /// Spawn slot by index (0=a, 1=b, 2=c; any other value yields c).
    pub fn slot(&self, i: usize) -> &SpawnSlot {
        match i {
            0 => &self.a,
            1 => &self.b,
            _ => &self.c,
        }
    }
    /// True for the m77 placeholder slot row (odds sentinel 9999).
    pub fn is_placeholder(&self) -> bool {
        self.a.odds == 9999.0
    }
}

/// Union of both walk frames' bitmap extents in origin space (from assets/pack/manifest.json):
/// (w,h,ox,oy) such that [x-ox, x-ox+w] x [y-oy, y-oy+h] covers either frame. Used ONLY as the
/// bbox reject in arrow_shape_hit; the per-frame alpha mask (mask_hit) decides actual hits.
pub static MONSTER_DIMS: &[(&str, f64, f64, f64, f64)] = &[
    ("alishar", 243.0, 268.0, 0.0, 242.0),
    ("axestump", 77.0, 93.0, 0.0, 66.0),
    ("bain", 113.0, 79.0, 0.0, 53.0),
    ("blackknight", 92.0, 88.0, 0.0, 67.0),
    ("bluesnail", 41.0, 39.0, 0.0, 13.0),
    ("blueturtle", 154.0, 119.0, 0.0, 93.0),
    ("bowman", 59.0, 78.0, 0.0, 43.0),
    ("brexton", 178.0, 157.0, 0.0, 131.0),
    ("bubbling", 75.0, 87.0, 0.0, 61.0),
    ("cerebes", 112.0, 80.0, 0.0, 54.0),
    ("chiefgray", 94.0, 117.0, 0.0, 90.0),
    ("chronos", 57.0, 62.0, 0.0, 46.0),
    ("cooliezombie", 62.0, 91.0, 0.0, 65.0),
    ("crog", 312.0, 304.0, 75.0, 298.0),
    ("cuzco", 244.0, 217.0, 65.0, 270.0),
    ("darkcornian", 188.0, 156.0, 20.0, 130.0),
    ("darkpepe", 75.0, 68.0, 0.0, 42.0),
    ("deathteddy", 146.0, 168.0, 0.0, 142.0),
    ("drake", 133.0, 97.0, 0.0, 71.0),
    ("drumbunny", 47.0, 54.0, 0.0, 28.0),
    ("dualghostpirate", 173.0, 191.0, 0.0, 163.0),
    ("ergoth", 245.0, 287.0, 100.0, 261.0),
    ("fierry", 57.0, 78.0, 0.0, 78.0),
    ("fireboar", 83.0, 58.0, 0.0, 32.0),
    ("gatekeeper", 284.0, 191.0, 0.0, 165.0),
    ("ghostpirate", 173.0, 191.0, 0.0, 163.0),
    ("gm", 76.0, 175.0, -1.5, 147.8),
    ("greencornian", 170.0, 159.0, 0.0, 133.0),
    ("greensnail", 43.0, 33.0, 0.0, 7.0),
    ("grim", 166.0, 144.0, 0.0, 118.0),
    ("grupin", 60.0, 63.0, 0.0, 37.0),
    ("hector", 109.0, 57.0, 0.0, 31.0),
    ("hornyshroom", 56.0, 56.0, 0.0, 30.0),
    ("icedrake", 133.0, 97.0, 0.0, 71.0),
    ("ironhog", 68.0, 49.0, 0.0, 23.0),
    ("jrbalrog", 177.0, 170.0, 0.0, 144.0),
    ("jrnecki", 33.0, 37.0, 0.0, 11.0),
    ("jryeti", 59.0, 60.0, 0.0, 33.0),
    ("kentaurus", 127.0, 136.0, 30.0, 110.0),
    ("lorang", 76.0, 69.0, 0.0, 36.0),
    ("lucida", 63.0, 84.0, 0.0, 58.0),
    ("lunarpixie", 59.0, 88.0, 0.0, 67.0),
    ("lusterpixie", 59.0, 88.0, 0.0, 67.0),
    ("lycanthrope", 171.0, 170.0, 0.0, 144.0),
    ("masterchronos", 86.0, 82.0, 0.0, 66.0),
    ("masterdeathteddy", 153.0, 168.0, 0.0, 142.0),
    ("mecateon", 81.0, 93.0, 0.0, 67.0),
    ("mt09", 135.0, 131.0, 0.0, 105.0),
    ("musclestone", 159.0, 120.0, 0.0, 87.0),
    ("officerskeleton", 89.0, 96.0, 10.0, 70.0),
    ("opachu", 177.0, 229.0, 44.0, 200.0),
    ("orangemush", 64.0, 86.0, 0.0, 60.0),
    ("pepe", 73.0, 68.0, 0.0, 42.0),
    ("platoonchronos", 79.0, 78.0, 0.0, 62.0),
    ("reddrake", 133.0, 97.0, 0.0, 71.0),
    ("redsnail", 41.0, 39.0, 0.0, 13.0),
    ("redturtle", 156.0, 131.0, 0.0, 105.0),
    ("ribbonpig", 67.0, 54.0, 0.0, 28.0),
    ("shark", 142.0, 103.0, 0.0, 77.0),
    ("slime", 88.0, 84.0, 0.0, 58.0),
    ("slimeking", 88.0, 84.0, 10.0, 58.0),
    ("squid", 140.0, 107.0, 0.0, 81.0),
    ("starpixie", 59.0, 88.0, 0.0, 67.0),
    ("tauromacis", 193.0, 122.0, 0.0, 96.0),
    ("taurospear", 211.0, 125.0, 0.0, 99.0),
    ("thief", 47.0, 66.0, 0.0, 40.0),
    ("toytrojan", 159.0, 127.0, 0.0, 101.0),
    ("truezakum", 585.0, 473.0, 175.65, 355.4),
    ("ultragray", 86.0, 109.0, 0.0, 83.0),
    ("warrior", 74.0, 95.0, 0.0, 68.0),
    ("werewolf", 171.0, 170.0, 0.0, 144.0),
    ("wildboar", 72.0, 50.0, 0.0, 24.0),
    ("wildkargo", 166.0, 101.0, 0.0, 75.0),
    ("yeti", 121.0, 117.0, 0.0, 91.0),
    ("yetiandpepe", 121.0, 246.0, 0.0, 220.0),
    ("zakum", 264.0, 266.0, 20.0, 240.0),
    ("zetagray", 105.0, 103.0, 0.0, 133.0),
    ("zombieshroom", 64.0, 75.0, 0.0, 49.0),
];
/// Cached (w,h,ox,oy) union extents for a monster link (fallback 43x33).
pub fn monster_dims(link: &str) -> (f64, f64, f64, f64) {
    MONSTER_DIMS
        .iter()
        .find(|(n, ..)| *n == link)
        .map(|&(_, w, h, ox, oy)| (w, h, ox, oy))
        .unwrap_or((43.0, 33.0, 0.0, 7.0))
}

/// SWF howmanybows(): 46 bow types, 45 owned-tier values mapped up.
pub fn howmany_bows(yourbow: f64) -> f64 {
    if yourbow == 46.0 {
        47.0
    } else if yourbow > 46.0 {
        yourbow
    } else {
        45.0
    }
}
/// Recompute derived combat stats from level/skills/equipment.
pub fn recompute_stats(s: &mut Save) {
    if s.yourbow > 48.0 {
        let w = WEAPONS[(s.yourbow as usize).saturating_sub(1).min(50)];
        s.watk = as_round((s.alltotalkills / 5000.0).ln() * w.z);
        if s.watk < 144.0 {
            s.watk = 144.0;
        }
    } else {
        let w = WEAPONS[(s.yourbow as usize).saturating_sub(1).min(50)];
        s.watk = w.atk_rep;
    }
    s.watk += s.sk[16];
    s.dex = (s.level + s.dexbonus) * 5.0;
    s.damage = as_round(s.dex * s.watk / 20.0);
}

pub(crate) fn empty_slot() -> SpawnSlot {
    SpawnSlot {
        odds: 9999.0,
        speed: 0.0,
        xp: 0.0,
        hp: 0.0,
        kb: 0.0,
        growth: 1.0,
        ystart: 0.0,
        link: "",
        boss: "",
        fx: 1,
    }
}
