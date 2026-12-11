//! Static tables generated from the SWF (see tools/gen_data.py).

#[derive(Clone, Copy, Debug)]
pub struct WeaponInfo {
    pub name: &'static str,
    pub atk_rep: f64,
    pub cost: f64,
    pub req_s: f64,
    pub z: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct BadgeInfo {
    pub key: &'static str,
    pub name: &'static str,
    pub desc: &'static str,
    pub earn: &'static str,
}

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

pub const SLOTS: usize = 3;

impl MissionInfo {
    pub fn slot(&self, i: usize) -> &SpawnSlot {
        match i {
            0 => &self.a,
            1 => &self.b,
            _ => &self.c,
        }
    }
    pub fn is_boss_mission(&self) -> bool {
        self.a.odds == 13370.0
    }
    pub fn is_placeholder(&self) -> bool {
        self.a.odds == 9999.0
    }
}
