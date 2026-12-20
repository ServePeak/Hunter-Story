//! 30 Hz combat simulation - 1:1 port of DefineSprite_1444 handlers.

use crate::data::{empty_slot, howmany_bows, recompute_stats};
use crate::data_generated::{MISSIONS, WEAPONS};
#[cfg(test)]
use crate::entities::arrow_shape_hit;
use crate::entities::{arrow_shape_hit_trig, pow065_table, refresh_monster_cache};
pub use crate::entities::{Arrow, DmgNum, Monster, Phase, PickIcon, Results, ARROW_PX};
use crate::save::Save;
use crate::{MissionInfo, SpawnSlot};

/// Arrow gravity per tick^2 (SWF literal).
pub const GRAVITY: f64 = 0.45;
/// Stage width in pixels.
pub const STAGE_W: f64 = 640.0;
/// Stage height in pixels.
pub const STAGE_H: f64 = 300.0;
/// Hunter anchor x on the combat stage.
pub const HUNTER_X: f64 = 32.0;
/// Hunter anchor y on the combat stage.
pub const HUNTER_Y: f64 = 232.0;
/// Ground line y (monster spawn baseline).
pub const GROUND_Y: f64 = 256.0;

/// AS2 Math.round: half rounds toward +infinity.
pub fn as_round(v: f64) -> f64 {
    // Math.round: half rounds toward +infinity
    (v + 0.5).floor()
}

/// Full game state: save, combat entities, timers and panel state.
/// One instance per shell; advanced only via tick()/action methods.
pub struct Sim {
    pub save: Save,
    pub phase: Phase,
    pub rng_state: u64,
    pub frame: u64,
    pub mission: Option<MissionInfo>,
    pub spawna: SpawnSlot,
    pub spawnb: SpawnSlot,
    pub spawnc: SpawnSlot,
    pub killcount: f64,
    pub points: f64,
    pub arrowsout: usize,
    pub bowpower: f64,
    pub shottype: i32,
    pub wantshot: i32,
    pub wantshotno: String,
    pub wantshotmp: f64,
    pub mpout: f64,
    pub expmulti: f64,
    pub mesomulti: f64,
    pub specarrow: f64,
    pub specmult: f64,
    pub mstart: f64,
    pub mend: f64,
    pub mnow: f64,
    pub mlast: f64,
    pub mlast_white: bool, // arrowcounter2 white latch: set only on exact-zero J press, cleared per mission (cont620)
    pub spawndrought: f64,
    pub spawncount: f64,
    pub bossfight: bool,
    /// Last boss hp seen by oven (SWF: bossmonster_mc.hp persists after clip removal;
    /// NaN never satisfies <=0, so bossfight/X1-end never trigger on NaN boss, cont357)
    pub boss_hp_last: f64,
    pub absplash: i32,
    pub absplashx: f64,
    pub maxcounter: i32,
    pub combotime: f64,
    pub falsealarm: bool,
    pub comebacker: bool,
    pub bstrictness: i32,
    pub skillsused: bool,
    pub assassin: bool,
    pub arrowcode: f64,
    pub counter: f64,
    pub cursor_x: f64,
    pub cursor_y: f64,
    pub charging: bool,
    pub shiftkeydown: bool,
    pub indecisive: bool,
    pub indecisiveno: f64,
    pub ascend_guilt: bool,
    pub badluck: bool,
    pub badluck_entry: bool, // transient: true only during unlock_zakum's start_mission (cont421)
    pub monsters: Vec<Monster>,
    pub arrows: Vec<Arrow>,
    // cont686 H11: reusable per-tick scratch (cleared, never reallocated in steady state)
    pub hit_scratch: Vec<(u32, usize)>,
    pub spent_scratch: Vec<u32>,
    // cont789 LOOP4: reusable tick scratch (missed/expired/to_kill were per-tick Vecs)
    pub missed_scratch: Vec<u32>,
    pub expired_scratch: Vec<f64>,
    pub tokill_scratch: Vec<usize>,
    // cont789 LOOP4: cached boss hp readback (id + hp) avoids per-tick find()
    pub boss_monster_id: Option<u64>,
    pub dmgnums: Vec<DmgNum>,
    pub dmg_stack: std::collections::HashMap<i64, f64>,
    pub dmg_crits: std::collections::HashMap<i64, f64>,
    pub next_monster_id: u64,
    pub next_arrow_id: u32,
    pub combo_display: String,
    pub combo_frame: i32,
    pub combo_shot_frame: u64,
    pub fakepoints: f64,
    pub fakexp: f64,
    pub hit_testing: bool,
    pub nag_page: i32,
    pub nag_num: i32,
    pub bonus_point: f64,
    pub pend: [f64; 5],
    pub ascend_msg: String,
    pub intro_page: i32,
    pub fortune_msg: Option<&'static str>,
    pub badge_seen_snap: Vec<bool>, // cont789 NEW-27a: indexed 0=x1..3=x4, 1..=86 regular ids (entry 0 unused); was HashMap<String,bool> clone
    pub sp_reset_done: bool,
    pub dumppts_toggled: bool,
    pub qual_touched: bool,
    pub popup_allows: bool, // btn1330 release rewrote skinfo to "Allows..." (vs rollOver "Lets..."), cont472
    pub now_picking: bool,
    pub chosen_digit: i32,
    pub pick_cursor: (f64, f64),
    pub pick_cursor_st: i32,
    pub pick_icons: Vec<PickIcon>,
    pub results: Option<Results>,
    /// Shell-owned transfer feedback (export/import/cloud status line shown
    /// by the Transfer panel). Core never sets this except via
    /// apply_imported_save's confirmation; shells clear/set it freely.
    pub transfer_msg: String,
    /// Import waiting on the player's choice in the compare dialog
    /// (code/file/cloud read something; they pick which side wins).
    pub pending_import: Option<PendingImport>,
    /// Where the pending save came from ("Google Drive cloud save",
    /// "save code", ...) - shown in the compare dialog.
    pub pending_import_source: String,
    /// The three local save slots plus the active index (persisted bank).
    pub slots: crate::save::SlotBank,
    /// Open slot-picker request (which flow is choosing a slot); None = closed.
    pub slot_picker: Option<SlotPicker>,
}

impl Sim {
    /// Fresh state from save `s` (runs frame-1 migration on first entry).
    pub fn new(save: Save) -> Self {
        Self::new_with_now(save, crate::save::wall_now_ms())
    }

    /// Like [`Sim::new`] with an explicit boot clock (ms since epoch, the
    /// SWF `Date.getTime()`): wasm shells pass `performance`/`Date.now()`
    /// because std has no clock on wasm32-unknown-unknown.
    pub fn new_with_now(save: Save, now_ms: u64) -> Self {
        let mut rng = || 0.5f64;
        let mut save = save;
        save.migrate_with_now(&mut rng, now_ms);
        save.quality = crate::save::normalise_quality(save.quality); // persist Original/New; legacy HIGH/BEST -> New
        save.res_scale = crate::save::normalise_res_scale(save.res_scale); // legacy 4x/Dynamic ids -> Dynamic
        let expmulti = 1.0 + save.expbonus * 0.07;
        let mesomulti = 1.0 + save.mesobonus * 0.15;
        // frame 2 recompute
        let howmany = howmany_bows(save.yourbow);
        let _ = howmany;
        recompute_stats(&mut save);
        Sim {
            save,
            phase: Phase::Menu,
            rng_state: 0x2545F4914F6CDD1D,
            frame: 0,
            mission: None,
            spawna: empty_slot(),
            spawnb: empty_slot(),
            spawnc: empty_slot(),
            killcount: 0.0,
            points: 0.0,
            arrowsout: 0,
            bowpower: 0.0,
            shottype: 1,
            wantshot: 0,
            wantshotno: String::new(),
            wantshotmp: 0.0,
            mpout: 0.0,
            expmulti,
            mesomulti,
            specarrow: 0.0,
            specmult: 1.0,
            mstart: 460.0,
            mend: 125.0,
            mnow: 460.0,
            mlast: 125.0,
            mlast_white: false,
            spawndrought: 0.0,
            spawncount: 0.05,
            bossfight: false,
            boss_hp_last: 0.0,
            absplash: 0,
            absplashx: 0.0,
            maxcounter: 0,
            combotime: 0.0,
            falsealarm: false,
            comebacker: false,
            bstrictness: 3,
            skillsused: false,
            assassin: false,
            arrowcode: 0.0,
            counter: 100000.0,
            cursor_x: HUNTER_X,
            cursor_y: HUNTER_Y,
            charging: false,
            shiftkeydown: false,
            indecisive: false,
            indecisiveno: 0.0,
            ascend_guilt: false,
            badluck: false,
            badluck_entry: false,
            monsters: Vec::new(),
            arrows: Vec::new(),
            hit_scratch: Vec::new(),
            spent_scratch: Vec::new(),
            missed_scratch: Vec::new(),
            expired_scratch: Vec::new(),
            tokill_scratch: Vec::new(),
            boss_monster_id: None,
            dmgnums: Vec::new(),
            dmg_stack: std::collections::HashMap::new(),
            dmg_crits: std::collections::HashMap::new(),
            next_monster_id: 1,
            next_arrow_id: 1,
            combo_display: String::new(),
            combo_frame: 1,
            combo_shot_frame: 0,
            fakepoints: 0.0,
            fakexp: 0.0,
            hit_testing: false,
            nag_page: 1,
            nag_num: 0,
            bonus_point: 0.0,
            pend: [1.0; 5],
            ascend_msg: String::new(),
            intro_page: 1,
            fortune_msg: None,
            sp_reset_done: false,
            badge_seen_snap: vec![false; 87],
            dumppts_toggled: false,
            qual_touched: false,
            popup_allows: false,
            now_picking: false,
            chosen_digit: 0,
            pick_cursor: (0.0, 0.0),
            pick_cursor_st: 1,
            pick_icons: Vec::new(),
            results: None,
            transfer_msg: String::new(),
            pending_import: None,
            pending_import_source: String::new(),
            slots: crate::save::SlotBank::default(),
            slot_picker: None,
        }
    }

    /// xorshift64* PRNG; deterministic substitute for AS2 Math.random().
    pub fn rng(&mut self) -> f64 {
        // xorshift64* - deterministic; AS2 Math.random() source is unseeded in original.
        let mut x = self.rng_state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng_state = x;
        let v = x.wrapping_mul(0x2545F4914F6CDD1D);
        ((v >> 11) as f64) / ((1u64 << 53) as f64)
    }
    /// Random 0..1000 roll (spawn odds are per-1000).
    pub fn rand1000(&mut self) -> f64 {
        self.rng() * 1000.0
    }

    /// Mission definition by key ("1".."90", "X1"), if defined.
    pub fn mission_by_key(&self, key: &str) -> Option<&'static MissionInfo> {
        MISSIONS.iter().find(|m| m.key == key)
    }
    /// Number of missions unlocked by total GP acquired.
    pub fn howmany_missions(&self) -> usize {
        let m81r = MISSIONS
            .iter()
            .find(|m| m.key == "81")
            .map(|m| m.req_gp)
            .unwrap_or(1000.0);
        let m86r = MISSIONS
            .iter()
            .find(|m| m.key == "86")
            .map(|m| m.req_gp)
            .unwrap_or(1100.0);
        if self.save.totalgp >= m86r {
            90
        } else if self.save.totalgp >= m81r {
            85
        } else {
            80
        }
    }
    /// Whether mission `key` may be started (GP gate + zakum gate).
    pub fn mission_unlocked(&self, m: &MissionInfo) -> bool {
        if m.is_placeholder() {
            return false;
        }
        if m.key == "80" && !self.save.canzakum {
            return false;
        }
        if m.key
            .parse::<usize>()
            .map(|n| n > self.howmany_missions())
            .unwrap_or(false)
            && m.key != "X1"
        {
            return false;
        }
        self.save.totalgp >= m.req_gp
    }

    /// Start mission `key` if unlocked (enters combat phase).
    pub fn start_mission(&mut self, key: &str) {
        self.start_mission_inner(key, None);
    }
    /// Start the X1 ascendance mission if its gates are met.
    pub fn start_ascendance(&mut self) {
        // DefineButton2_1565: requires mesos>=99999999, sk24>=11, level>=160; costs 1 meso (bug preserved)
        if self.save.mesos < 99999999.0 || self.save.sk(24) < 11.0 || self.save.level < 160.0 {
            return;
        }
        self.save.mesos -= 1.0;
        let mut a = *MISSIONS.iter().find(|m| m.key == "X1").unwrap().slot(0);
        // btn1565 reads data.ascends (typo key, never written by shipped SWF):
        // undefined -> NaN scaling, literal parity (cont355/356/357). Legacy saves
        // carrying ascends scale by the stale value, as in Flash.
        let asc = self.save.ascends.unwrap_or(f64::NAN);
        a.hp = as_round(a.hp * (1.0 + asc / 8.0));
        let mut b = *MISSIONS.iter().find(|m| m.key == "X1").unwrap().slot(1);
        b.hp = as_round(b.hp * (1.0 + asc / 7.0));
        b.kb = as_round(b.kb * (1.0 + asc / 5.0));
        let mut c = *MISSIONS.iter().find(|m| m.key == "X1").unwrap().slot(2);
        c.hp = as_round(c.hp * (1.0 + asc / 6.0));
        c.kb = as_round(c.kb * (1.0 + asc / 5.0));
        self.start_mission_inner("X1", Some((a, b, c)));
    }
    fn start_mission_inner(
        &mut self,
        key: &str,
        custom: Option<(SpawnSlot, SpawnSlot, SpawnSlot)>,
    ) {
        let m = match custom {
            Some((a, b, c)) => {
                let base = *self.mission_by_key(key).expect("mission");
                let mut mm = base;
                mm.a = a;
                mm.b = b;
                mm.c = c;
                mm
            }
            None => *match self.mission_by_key(key) {
                Some(m) => m,
                None => return,
            },
        };
        // indecisive / badge83 bookkeeping (DefineButton2_1194 + 1200_8 load)
        let mid_num: f64 = key.parse().unwrap_or(0.0);
        if !self.badluck_entry {
            if self.indecisive {
                if mid_num > self.indecisiveno {
                    self.save.set_badge("74");
                }
                if mid_num < self.indecisiveno {
                    self.save.set_badge("73");
                }
            }
            if mid_num > 0.0 {
                if mid_num <= self.save.lastmission83 {
                    self.save.valid83 = false;
                } else {
                    self.save.lastmission83 = mid_num;
                }
            }
        } // badluck Zakum entry (1557) sets fields inline: no 1194 bookkeeping (cont421)
        self.mission = Some(m);
        self.spawna = m.a;
        self.spawnb = m.b;
        self.spawnc = m.c;
        self.mstart = 450.0;
        self.mend = 125.0;
        self.mnow = 450.0; // mlast NOT reset here: SWF only inits at boot (cont493)
        self.mlast_white = false; // arrowcounter2 field reloads green each combat scene (cont620)
        self.save.gradess = m.gs;
        self.save.gradesf = false;
        self.save.mshots = 0.0;
        self.save.mhit = 0.0;
        self.save.mmiss = 0.0;
        self.save.missionid = key.to_string();
        self.phase = Phase::Combat;
        self.results = None;
        // oven load (PlaceObject2_1200_10)
        self.save.alltotalmissions += 1.0;
        self.save.alltotalquits += 1.0;
        self.wantshot = 0;
        self.falsealarm = false;
        self.comebacker = false;
        self.bstrictness = 3;
        self.maxcounter = 0;
        self.combotime = 0.0;
        self.absplash = 0;
        self.combo_display.clear();
        self.combo_frame = 1;
        self.fakepoints = 0.0;
        self.fakexp = self.save.exptotal;
        self.bossfight = false;
        self.spawndrought = 0.0;
        self.spawncount = 0.05;
        self.mpout = as_round(self.save.mp);
        self.save.exptnl =
            as_round(self.save.level * (self.save.level + 1.0) * (self.save.level + 2.0) / 2.0);
        self.arrowsout = 0;
        self.killcount = if key == "X1" { 0.0 } else { 25.0 };
        self.shottype = 1;
        self.bowpower = 0.0;
        self.points = 0.0;
        self.assassin = self.spawna.odds == 13370.0;
        self.skillsused = false;
        // spec arrows
        self.specarrow = 0.0;
        self.specmult = 1.0;
        if self.save.sk(6) > 0.0 {
            self.specarrow = self.save.sk_arrows(6);
            self.specmult = 1.25;
            if self.save.sk(8) > 0.0 {
                self.specarrow = self.save.sk_arrows(8);
                self.specmult = 1.5;
                if self.save.sk(11) > 0.0 {
                    self.specarrow = self.save.sk_arrows(11);
                    self.specmult = 1.75;
                    if self.save.sk(23) > 0.0 {
                        self.specarrow = self.save.sk_arrows(23);
                        self.specmult = 2.0;
                    }
                }
            }
        }
        self.monsters.clear();
        self.arrows.clear();
        self.dmgnums.clear();
        if self.spawna.odds == 13370.0 {
            let a = self.spawna;
            let mut mon = Monster {
                id: self.next_id(),
                slot: 0,
                x: 646.0,
                y: a.ystart,
                hp: a.hp,
                hpx: 1.0,
                kb: a.kb,
                xvel: a.speed,
                xvela: a.speed,
                xp: a.xp,
                fx: a.fx,
                link: a.link,
                hurt: 0,
                recoil: 0,
                kbdist: 0.0,
                kbdistp: 0.0,
                kbdx: 0.0,
                bossres: Some(5),
                elite: false,
                alpha: 100.0,
                scale: a.growth / 100.0, // SWF _xscale is percent (100=1.0x, 200=2.0x)
                anim_frame: 1,
                snail_frozen: false,
                dims_w: 0.0,
                dims_h: 0.0,
                dims_ox: 0.0,
                dims_oy: 0.0,
                mask_idx: None,
                mask_frames: None,
            };
            refresh_monster_cache(&mut mon);
            if key == "X1" {
                mon.x = 400.0;
            }
            self.boss_hp_last = mon.hp;
            self.boss_monster_id = Some(mon.id);
            self.monsters.push(mon);
            self.bossfight = true;
        }
    }
    fn next_id(&mut self) -> u64 {
        let id = self.next_monster_id;
        self.next_monster_id += 1;
        id
    }

    /// Mouse-down firing input (charges bow power, starts aim).
    pub fn press_fire(&mut self) {
        if self.phase != Phase::Combat {
            return;
        }
        if !self.falsealarm {
            self.bowpower = 1.0;
        } else {
            self.falsealarm = false;
        }
        self.charging = true;
    }
    /// Mouse-up firing input (looses arrow at aim point).
    pub fn release_fire(&mut self, mx: f64, my: f64) {
        self.charging = false;
        if self.phase != Phase::Combat {
            return;
        }
        if self.bowpower < 5.0 {
            if !self.falsealarm {
                self.combotime = 0.0;
                self.bowpower = 0.0;
            }
            return;
        }
        if self.falsealarm {
            return;
        } // SWF: no branch matches; bowpower persists untouched
        if mx < 90.0 && my > 232.0 && mx > 32.0 {
            self.save.set_badge("77");
        }
        if mx < 18.0 {
            self.save.set_badge("78");
        }
        let dx = mx - HUNTER_X;
        let dy = my - HUNTER_Y;
        // AS2: atan(dy/dx) - quadrant quirk preserved below via atan2 fallback when dx==0
        let ang = if dx == 0.0 {
            if dy >= 0.0 {
                std::f64::consts::FRAC_PI_2
            } else {
                -std::f64::consts::FRAC_PI_2
            }
        } else {
            (dy / dx).atan()
        };
        let mut pxv = self.bowpower * ang.cos();
        let mut pyv = self.bowpower * ang.sin();
        let rot = ang * 180.0 / std::f64::consts::PI;
        let (mut damagemult, mut shotsleft, mut mpchecker, mut bstrict) =
            (100.0f64, 1i32, 0.0f64, 0i32);
        if self.shottype != 1 {
            self.skillsused = true;
        }
        let st = self.shottype;
        let skn = match st {
            2 => 3,
            3 => 4,
            4 => 9,
            5 => 10,
            6 => 12,
            7 => 13,
            8 => 15,
            9 => 17,
            10 => 18,
            11 => 19,
            12 => 20,
            13 => 22,
            14 => 25,
            _ => 0,
        };
        if skn > 0 {
            damagemult = self.save.sk_damage(skn);
            let cost = self.save.sk_mp(skn);
            self.mpout -= cost;
            mpchecker = cost;
            self.wantshotno = format!("{:02}", skn);
            match st {
                3 => {
                    shotsleft = 2;
                    bstrict = 1;
                }
                7 => {
                    shotsleft = 4;
                    bstrict = 2;
                }
                10 => {
                    shotsleft = self.save.sk_arrows(18) as i32;
                    bstrict = if self.save.sk_arrows(18) >= 8.0 { 3 } else { 2 };
                }
                _ => {}
            }
        }
        if self.bstrictness > bstrict {
            self.bstrictness = bstrict;
        }
        damagemult *= self.specmult;
        // combo
        let mut combo_add = 1.0f64;
        if self.maxcounter > 0 && self.maxcounter <= 5 {
            self.combotime += (5 - self.maxcounter) as f64;
            if self.combotime >= 50.0 {
                self.save.set_badge("84");
                if self.combotime >= 125.0 {
                    self.save.set_badge("85");
                    if self.combotime >= 250.0 {
                        self.save.set_badge("86");
                    }
                }
            }
            combo_add = 1.0 + self.combotime / 40.0;
            self.combo_display = format!("{}x", self.combotime as i64);
            self.combo_frame = (self.maxcounter + 1).clamp(1, 6);
            // btn1443: ccc_mc.gotoAndStop(maxcounter+1) - frame2 restarts burst 1440 per shot
            self.combo_shot_frame = self.frame;
        } else {
            self.combotime = 0.0;
            self.combo_display.clear();
        }
        self.specarrow -= 1.0;
        self.arrowcode += 5.0;
        let code = self.arrowcode;
        for _shot in 0..shotsleft {
            let id = self.next_arrow_id;
            self.next_arrow_id += 1;
            let mut dxboost = 0.0f64;
            if st == 12 {
                dxboost = 1.0 + self.save.sk(20) / 5.0;
            }
            if st == 14 {
                dxboost = self.save.sk25perf() / 30.0;
            }
            dxboost *= self.specmult;
            self.arrows.push(Arrow {
                id,
                x: 18.0,
                y: 232.0,
                xvel: pxv,
                yvel: pyv,
                dx: damagemult * combo_add,
                dxboost,
                st,
                hangtime: 0.0,
                iahits: 6,
                iacrits: 0,
                hitcounted: false,
                arrowcode: code,
                rot,
                rot_sin: rot.to_radians().sin(),
                rot_cos: rot.to_radians().cos(),
            });
            self.save.alltotalarrows += 1.0;
            self.counter += 1.0;
            if st != 10 {
                if st == 7 {
                    let r = self.rng();
                    pxv *= r * 0.15 + 0.925;
                    let r2 = self.rng();
                    pyv *= r2 * 0.15 + 0.925;
                } else {
                    let r = self.rng();
                    pxv *= r * 0.2 + 0.9;
                    let r2 = self.rng();
                    pyv *= r2 * 0.2 + 0.9;
                }
            } else {
                pxv *= 0.98;
            }
            // spec-arrow tier rollover
            if self.specarrow == 0.0 {
                if self.specmult == 1.25 {
                    self.specmult = 1.0;
                    self.specarrow -= 1.0;
                } else if self.specmult == 1.5 {
                    self.specmult = 1.25;
                    self.specarrow = self.save.sk(6) * 2.0;
                } else if self.specmult == 1.75 {
                    self.specmult = 1.5;
                    self.specarrow = self.save.sk(8) * 2.0;
                } else if self.specmult == 2.0 {
                    self.specmult = 1.75;
                    self.specarrow = self.save.sk(11) * 2.0;
                }
            }
        }
        self.arrowsout = self.arrows.len();
        if self.arrowsout >= 10 {
            self.save.set_badge("38");
            if self.arrowsout >= 25 {
                self.save.set_badge("39");
                if self.arrowsout >= 50 {
                    self.save.set_badge("40");
                }
            }
        }
        if mpchecker > self.mpout {
            self.wantshot = self.shottype;
            self.wantshotmp = mpchecker;
            self.shottype = 1;
        }
        self.bowpower = 0.0;
    }
    /// Whether high-DPR vectorized rendering ("New") is active;
    /// false selects the original 640x300 pixelation ("Original").
    pub fn is_vector_quality(&self) -> bool {
        crate::save::normalise_quality(self.save.quality) == crate::save::QUAL_NEW
    }
    /// Toggle quality between New (vectorized) and Original (640x300 raster).
    pub fn cycle_quality(&mut self) {
        self.save.quality = if self.is_vector_quality() {
            crate::save::QUAL_ORIGINAL
        } else {
            crate::save::QUAL_NEW
        };
        self.qual_touched = true;
    }
    /// Quality label shown in the options header ("New" or "Original").
    pub fn qual_display(&self) -> &'static str {
        self.quality_name()
    }
    /// Resolution scale label ("1x"/"2x"/"Dynamic") from the save.
    pub fn res_scale_name(&self) -> &'static str {
        crate::save::res_scale_name(self.save.res_scale)
    }
    /// Cycle resolution scale 1x->2x->Dynamic->1x (Options button).
    pub fn cycle_res_scale(&mut self) {
        let cur = crate::save::normalise_res_scale(self.save.res_scale);
        self.save.res_scale = (cur + 1) % (crate::save::RES_DYNAMIC + 1);
    }
    /// Set resolution scale mode (normalised to the valid range).
    pub fn set_res_scale(&mut self, id: u8) {
        self.save.res_scale = crate::save::normalise_res_scale(id);
    }

    pub fn quality_name(&self) -> &'static str {
        if self.is_vector_quality() {
            "New"
        } else {
            "Original"
        }
    }
    /// Snapshot of earned badges (ids 1..=86, plus secrets) for "new" marks.
    pub fn badge_seen_snapshot(&mut self) -> Vec<bool> {
        // cont789 NEW-27a: Vec<bool> indexed by badge id (1..=86) and
        // x1..x4 at 0..3, built from badge_seen map without cloning it.
        // Snapshot seen-state at panel entry, then mark visible earned seen.
        let mut snap = vec![false; 87];
        for (k, v) in self.save.badge_seen.iter() {
            if let Some(id) = k.strip_prefix('x').and_then(|s| s.parse::<usize>().ok()) {
                if (1..=4).contains(&id) && *v {
                    snap[id - 1] = true;
                }
            } else if let Ok(id) = k.parse::<usize>() {
                if (1..=86).contains(&id) && *v {
                    snap[id] = true;
                }
            }
        }
        let off = self.save.badgepageoffset.clamp(0.0, 20.0) as i32;
        let soff = self.save.sbadgepageoffset.clamp(0.0, 20.0) as i32;
        for j in 0..7 {
            let bid = off * 7 + j + 1;
            let k = bid.to_string();
            if self.save.badge(&k) {
                self.save.badge_seen.insert(k, true);
            }
            let xi = (soff * 7 + j) as usize;
            if xi < 4 && self.save.badgx[xi] {
                self.save
                    .badge_seen
                    .insert(["x1", "x2", "x3", "x4"][xi].to_string(), true);
            }
        }
        snap
    }
    /// Enter badge panel bookkeeping (views counter -> badges 75/76).
    pub fn view_badges(&mut self) {
        // btn 1213: badgeviews++; >=10 badge75, >=100 badge76; then badgemenutest (frame10 load)
        self.save.badgeviews += 1.0;
        if self.save.badgeviews >= 10.0 {
            self.save.set_badge("75");
            if self.save.badgeviews >= 100.0 {
                self.save.set_badge("76");
            }
        }
        self.badgemenutest();
    }
    /// Highest earned numbered badge id (drives badge paging).
    pub fn badge_high(&self) -> i32 {
        // event_mc load: highbadge = max earned badge id (loop 1..=howmanybadges=86)
        // cont789 NEW-27a: integer keys avoid 86 to_string() allocs; get by
        // parsing would still alloc - use a stack buffer key via format into
        // a reused String (same map lookups, exact).
        let mut high = 0i32;
        let mut kb = String::new();
        for k in 1..=86 {
            kb.clear();
            use std::fmt::Write as _;
            let _ = write!(kb, "{k}");
            if self.save.badge(&kb) {
                high = k;
            }
        }
        high
    }
    /// Number of numbered-badge pages (7 per page).
    pub fn badge_pages(&self) -> i32 {
        // event_mc load: badgepages = floor((highbadge-1)/7); if(badgepages==0) badgepages++.
        // highbadge=0 -> floor(-1/7) = -1 (AS2 Math.floor) and -1 != 0, so pages stays -1.
        let mut p = ((self.badge_high() - 1) as f64 / 7.0).floor() as i32;
        if p == 0 {
            p += 1;
        }
        p
    }
    /// Highest earned secret badge id (x1..x4).
    pub fn sbadge_high(&self) -> i32 {
        // frame11 load: highbadge over badgex1..howmanysecretbadges(4)
        let mut high = 0i32;
        for i in 1..=4i32 {
            if self.save.badgx[(i - 1) as usize] {
                high = i;
            }
        }
        high
    }
    /// Number of secret-badge pages.
    pub fn sbadge_pages(&self) -> i32 {
        // frame11 drawBadge: badgepages=floor((highbadge-1)/7); if 0 -> ++ (cont464)
        let mut p = ((self.sbadge_high() - 1) as f64 / 7.0).floor() as i32;
        if p == 0 {
            p += 1;
        }
        p
    }
    /// Page the numbered-badge panel (prev/next with SWF gates).
    pub fn page_badges(&mut self, d: i32) {
        // btn1589/1590 verbatim: prev if offset>0; next if offset<badgepages && highbadge>7
        if d < 0 {
            if self.save.badgepageoffset > 0.0 {
                self.save.badgepageoffset -= 1.0;
            }
        } else if self.save.badgepageoffset < self.badge_pages() as f64 && self.badge_high() > 7 {
            self.save.badgepageoffset += 1.0;
        }
        self.badge_seen_snap = self.badge_seen_snapshot();
    }
    /// Page the secret-badge panel.
    pub fn page_sbadges(&mut self, d: i32) {
        // btn1611/1612 verbatim (sbadgepages from badgex highbadge; next gate highbadge>7 unreachable for >4 secrets)
        if d < 0 {
            if self.save.sbadgepageoffset > 0.0 {
                self.save.sbadgepageoffset -= 1.0;
            }
        } else if self.save.sbadgepageoffset < self.sbadge_pages() as f64 && self.sbadge_high() > 7
        {
            self.save.sbadgepageoffset += 1.0;
        }
        self.badge_seen_snap = self.badge_seen_snapshot();
    }
    /// Mark a mission-click as indecisive (press-without-release state).
    pub fn set_indecisive_mission(&mut self, mid: f64) {
        // btn1194 releaseOutside: indecisive=true, indecisiveno=mid
        self.indecisive = true;
        self.indecisiveno = mid;
    }
    /// Mark the non-mission indecisive state (btn 1460 releaseOutside).
    pub fn set_indecisive(&mut self) {
        // btn1460 releaseOutside: indecisive=true
        self.indecisive = true;
    }
    /// Clear both indecisive flags (mission-list load).
    pub fn reset_indecisive(&mut self) {
        // mlister load (1224_1200_8 / 1496_1200_7): indecisive=false, indecisiveno=0
        self.indecisive = false;
        self.indecisiveno = 0.0;
    }
    /// J-key press (mission shortcut bookkeeping, mlast--).
    pub fn press_j(&mut self) {
        // btn1443 keyPress J: mlast-- unconditionally (may go negative; arrowcounter2 turns white at ==0)
        self.mlast -= 1.0;
        if self.mlast == 0.0 {
            self.mlast_white = true;
        }
    }
    /// Toggle dump-all-points view (Space handler on skills panel).
    pub fn toggle_shiftkeydown(&mut self) {
        // 1333 Space handler + load reset
        self.shiftkeydown = !self.shiftkeydown;
        self.dumppts_toggled = true;
    }
    /// Load-time state for the options panel (frame 6 placements).
    pub fn enter_options_view(&mut self) {
        // SWF 1533 is placed only on main frame 6: leaving Options unloads it
        // (pick icons gone), re-entry load sets nowpicking=false, chosendigit=0 (cont672).
        self.now_picking = false;
        self.pick_icons.clear();
        self.chosen_digit = 0;
    }
    /// Load-time state for the skills panel (resets shiftkeydown).
    pub fn enter_skills_view(&mut self) {
        // 1333 load: shiftkeydown=false (dumppts text/color recomputed in render from state)
        self.shiftkeydown = false;
        self.dumppts_toggled = false;
    }
    /// Pick the hotkey slot being configured (btn 1501 release).
    pub fn key_pick_digit(&mut self, digit: i32) {
        // btn 1501 release: if !nowpicking { nowpicking=true; chosendigit=digit; spawn hotkey icons }
        // curhotkey_mc freezes at click point while picking (1533 enterFrame gates on !nowpicking);
        // its frame is the hovered digit's st from rollOver (1501) = this digit's configured st.
        if self.now_picking {
            return;
        }
        self.now_picking = true;
        self.chosen_digit = digit;
        self.pick_cursor = (self.cursor_x, self.cursor_y - 32.0);
        let st = self.save.keyconfig[(digit - 1).clamp(0, 5) as usize] as i32;
        self.pick_cursor_st = if (1..=14).contains(&st) { st } else { 1 };
        // btn1501 spawn (rel1533 coords; 1533 abs origin (-86.15,29.35), hotkey_mc at rel origin):
        // xstart = curhotkey._x (mouse rel1533 x), puty = curhotkey._y - 2; icons spawn at
        // (_x:xstart, _y:puty) with targets putx (step 36) and puty-32 (1514 load: puty=_y-32).
        // Wrap checks (putx>480 -> putx=xstart, puty-=34) run before st9..14 duplicates.
        let xstart = self.cursor_x + 86.15;
        let mut putx = xstart;
        let mut cur_puty = (self.cursor_y - 32.0 - 29.35) - 2.0;
        self.pick_icons.clear();
        for (cst, _skno) in self.hotkey_choices() {
            if cst >= 9 && putx > 480.0 {
                putx = xstart;
                cur_puty -= 34.0;
            }
            self.pick_icons.push(PickIcon {
                st: cst,
                x: xstart,
                y: cur_puty,
                putx,
                puty: cur_puty - 32.0,
            });
            putx += 36.0;
        }
    }
    /// Assign the picked skill to the chosen hotkey slot (btn 1513).
    pub fn key_assign(&mut self, st: i32) {
        // btn 1513 release: keyconfig[chosen]=st; keyconfigskno[chosen]=skno(st); nowpicking=false
        let d = self.chosen_digit;
        if !(1..=6).contains(&d) {
            return;
        }
        let skno = match st {
            1 => "00",
            2 => "03",
            3 => "04",
            4 => "09",
            5 => "10",
            6 => "12",
            7 => "13",
            8 => "15",
            9 => "17",
            10 => "18",
            11 => "19",
            12 => "20",
            13 => "22",
            14 => "25",
            _ => "00",
        };
        self.save.keyconfig[(d - 1) as usize] = st as f64;
        self.save.keyconfigskno[(d - 1) as usize] = skno.to_string();
        self.now_picking = false;
        self.pick_icons.clear();
    }
    /// Skills offered in the hotkey picker (plain + owned actives).
    pub fn hotkey_choices(&self) -> Vec<(i32, String)> {
        // btn 1501 spawn list: plain always, then owned active skills in order
        let mut v = vec![(1i32, "00".to_string())];
        for (st, sk) in [
            (2, 3),
            (3, 4),
            (4, 9),
            (5, 10),
            (6, 12),
            (7, 13),
            (8, 15),
            (9, 17),
            (10, 18),
            (11, 19),
            (12, 20),
            (13, 22),
            (14, 25),
        ] {
            if self.save.sk(sk) > 0.0 {
                v.push((st, format!("{:02}", sk)));
            }
        }
        v
    }
    /// Activate a configured hotkey (only while combat input is live).
    pub fn select_hotkey(&mut self, slot: usize) {
        // btn1443 (sole carrier of q/w/e/a/s/d keyPress) exists only on the
        // combat frame; in menu the keys do nothing (cont670).
        if self.phase != Phase::Combat {
            return;
        }
        if slot == 0 || slot > 6 {
            return;
        }
        let st = self.save.keyconfig[slot - 1] as i32;
        let skno = self.save.keyconfigskno[slot - 1].to_string();
        if self.bowpower > 5.0 && self.save.oops {
            self.falsealarm = true;
        }
        let skn: usize = skno.parse().unwrap_or(0);
        let cost = if skn == 0 { 0.0 } else { self.save.sk_mp(skn) };
        self.wantshot = st;
        self.wantshotno = skno;
        self.wantshotmp = cost;
        if cost <= self.mpout {
            self.shottype = st;
        }
    }
    /// Abort combat to the Results panel.
    pub fn quit_to_results(&mut self) {
        if self.phase != Phase::Combat {
            return;
        }
        self.save.gradesf = true;
        self.save.alltotallosses -= 1.0; // SWF btn1443 P: unconditional -- (grader ++ nets 0; no clamp)
        self.save.alltotalquits += 1.0;
        self.finish_mission(true);
    }
    /// Current boss (hp, max hp) while a boss fight is active.
    pub fn boss_hp(&self) -> Option<(f64, f64)> {
        // While bossfight persists (incl. after NaN boss clip removal), SWF hpbar reads
        // bossmonster_mc.hp (last value; undefined once removed) - render uses boss_hp_last.
        if self.bossfight {
            Some((self.boss_hp_last, self.spawna.hp))
        } else {
            None
        }
    }
    /// Whether a boss fight is currently active.
    pub fn boss_present(&self) -> bool {
        self.monsters.iter().any(|m| m.bossres.is_some())
    }

    /// Advance the simulation one fixed 30 Hz step (dispatches by phase).
    pub fn tick(&mut self) {
        self.frame += 1;
        // 1514 enterFrame: rise to puty at 6.5/frame, then ease x 20%/frame to putx
        if self.now_picking {
            for ic in self.pick_icons.iter_mut() {
                if ic.puty <= ic.y {
                    ic.y -= 6.5;
                } else {
                    ic.x += 0.2 * (ic.putx - ic.x);
                }
            }
        }
        if self.phase == Phase::Combat {
            self.tick_combat();
        }
    }

    fn tick_combat(&mut self) {
        // pending shot-type activation (oven enterFrame)
        if self.wantshot > 0 {
            let cost = self.wantshotmp;
            if cost <= self.mpout {
                self.shottype = self.wantshot;
                self.wantshot = 0;
            }
        }
        if self.absplash > 0 {
            self.absplash -= 1;
        }
        if self.mpout < self.save.mp {
            self.mpout += self.save.mprecov;
            if self.mpout >= self.save.mp {
                self.mpout = self.save.mp;
            }
        }
        if self.save.missionid != "X1" {
            self.spawndrought += self.spawncount;
        }
        // bowpower charge
        if self.bowpower > 0.0 && self.bowpower < self.save.bowwindmax {
            self.bowpower += self.save.bowwindup;
            self.maxcounter = 0;
            if self.bowpower > self.save.bowwindmax {
                self.bowpower = self.save.bowwindmax;
                self.maxcounter += 1;
            }
        } else {
            self.maxcounter += 1;
        }
        self.save.mp = self.save.mp.max(0.0);
        // monsters + hits: SWF 1378 enterFrame per-monster order is
        // recoil--, hurt--, mnow/mend check, kbdist move, hitTest loop (damage, knockback sets
        // kbdistp/kbdist+kbdx-=kbdx immediate move), splash, THEN this._x -= xvel.
        // Arrows integrate after all monsters (1172 enterFrame). Preserve that order per monster.
        let mut min_x = f64::INFINITY;
        let mut finish = false;
        let n_mon = self.monsters.len();
        for mi in 0..n_mon {
            {
                let m = &mut self.monsters[mi];
                m.recoil -= 1;
                if m.hurt > 0 {
                    m.hurt -= 1;
                    if m.hp <= 0.0 {
                        m.alpha = (m.alpha - 5.0).max(0.0);
                    }
                    if m.hurt == 0 && m.hp > 0.0 {
                        m.xvel = m.xvela;
                        m.snail_frozen = true;
                        m.anim_frame = 1;
                    } // snail gotoAndStop(1): playhead stops, nothing resumes (cont641)
                }
                if m.x < min_x {
                    min_x = m.x;
                }
                if m.x < self.mnow {
                    self.mnow = m.x;
                    if m.x < self.mend {
                        self.save.gradesf = true;
                        finish = true;
                    }
                    if m.x < 300.0 {
                        self.comebacker = true;
                    }
                }
                if m.kbdist > 0.0 {
                    let kdx = m.kbdist.min(10.0);
                    m.kbdx = kdx;
                    if m.x + kdx < 625.0 {
                        m.x += kdx;
                        m.kbdist -= kdx;
                        m.kbdx = 0.0;
                    } else {
                        m.x = 625.0;
                        m.kbdist = 0.0;
                        m.kbdx = 0.0;
                    }
                }
                if m.hurt > 0 {
                    m.anim_frame = 2;
                } else {
                    m.anim_frame = 1;
                } // snail static: 1378 load gotoAndStop(1) lands after attachMovie (frame-end load dispatch), playhead stopped from spawn (cont678; supersedes cont665 free-play)
            }
            if finish {
                break;
            }
            self.resolve_hits_one(mi);
            self.resolve_splash_one(mi);
            {
                let m = &mut self.monsters[mi];
                m.x -= m.xvel;
                if m.x < min_x {
                    min_x = m.x;
                }
            }
        }
        // mnow_mc enterFrame (depth21, after monsters): creep right 0.2/frame toward mstart.
        // _root.mnow (used by grader repel) is this marker's animated position, not raw min-x.
        if self.mnow < self.mstart {
            self.mnow += 0.2;
        }
        if finish {
            self.finish_mission(true);
            return;
        }
        // remove spent monsters (1378 tail: hp<=0 removal happens when hurt hits 0 above;
        // x<-50 removal checked after walk)
        self.monsters
            .retain(|m| !(m.x < -50.0) && !(!(m.hp > 0.0) && m.hurt <= 0)); // SWF hurt-end: remove when !(hp>0) incl. NaN (cont357)
                                                                            // arrows integrate LAST among movers (1172 enterFrame after monster 1378): ground miss here
        for a in self.arrows.iter_mut() {
            a.dx += a.dxboost;
            a.hangtime += 1.0;
            a.x += a.xvel;
            a.y += a.yvel;
            a.yvel += GRAVITY;
            a.rot = (a.yvel / a.xvel).atan() * 180.0 / std::f64::consts::PI;
            // cont789 LOOP4: cache sin/cos of the fresh rot (same libm ops).
            let (sn, cs) = a.rot.to_radians().sin_cos();
            a.rot_sin = sn;
            a.rot_cos = cs;
        }
        // cont789 LOOP4: reusable scratch instead of per-tick Vec::new().
        self.missed_scratch.clear();
        for a in self.arrows.iter() {
            if a.y >= GROUND_Y {
                if !matches!(a.st, 4 | 11 | 13 | 14) || a.iahits == 6 {
                    self.save.mmiss += 1.0;
                }
                self.missed_scratch.push(a.id);
            }
        }
        if !self.missed_scratch.is_empty() {
            let m = std::mem::take(&mut self.missed_scratch);
            self.arrows.retain(|a| !m.contains(&a.id));
        }
        self.arrowsout = self.arrows.len();
        // oven block (depth10, after monsters+arrows): bossfight clear, fakepoints ease,
        // levelup check (same-tick XP), fakexp ease - SWF internal order.
        if self.bossfight {
            // cont789 LOOP4: cached boss id avoids the per-tick find() walk.
            if let Some(bid) = self.boss_monster_id {
                if let Some(b) = self
                    .monsters
                    .iter()
                    .find(|m| m.id == bid && m.bossres.is_some())
                {
                    self.boss_hp_last = b.hp;
                }
            } else if let Some(b) = self.monsters.iter().find(|m| m.bossres.is_some()) {
                self.boss_hp_last = b.hp;
                self.boss_monster_id = Some(b.id);
            }
            if self.boss_hp_last <= 0.0 {
                self.bossfight = false;
            } // NaN never <= 0 (SWF literal, cont357)
        }
        self.fakepoints += (self.points - self.fakepoints) * 0.3;
        if self.points - self.fakepoints <= 5000.0 || self.fakepoints < 100.0 {
            self.fakepoints = self.points;
        }
        if self.save.exptotal >= self.save.exptnl && self.save.exptnl > 0.0 {
            self.levelup();
        }
        self.fakexp += (self.save.exptotal - self.fakexp) / 6.0;
        if self.save.exptotal - self.fakexp <= self.save.exptnl / 1000.0
            || self.fakexp < 10.0
            || self.fakexp > self.save.exptotal
        {
            self.fakexp = self.save.exptotal;
        }
        // spawning
        if self.save.missionid != "X1" {
            self.try_spawn();
        }
        // damage numbers rise/fade; arrowcodelist stack accounting (1410/1432 enterFrame)
        let hi = self.save.dmggfx;
        self.expired_scratch.clear();
        for d in self.dmgnums.iter_mut() {
            d.y -= 2.0;
            d.life -= 1;
            let k = d.arrowcode as i64;
            if let Some(v) = self.dmg_stack.get_mut(&k) {
                *v += 1.0;
            }
            if d.life <= 0 {
                self.expired_scratch.push(d.arrowcode);
            }
        }
        for code in std::mem::take(&mut self.expired_scratch) {
            if let Some(v) = self.dmg_stack.get_mut(&(code as i64)) {
                *v -= if hi { 43.0 } else { 26.0 };
            } // 1410 hi -=43, 1432 lo -=26 (SWF enterFrames; cont424 first attempt swapped wrongly, reverted)
        }
        self.dmgnums.retain(|d| d.life > 0);
        // end check
        if self.killcount <= 0.0 {
            if !self.bossfight {
                self.finish_mission(false);
                return;
            }
            let boss_dead = self.boss_hp_last <= 0.0;
            if boss_dead {
                self.finish_mission(false);
            }
        }
    }

    fn try_spawn(&mut self) {
        let chaos = self.rand1000();
        let slots = [self.spawna, self.spawnb, self.spawnc];
        let mut droughts = [1.0, 2.0, 3.0];
        for (i, s) in slots.iter().enumerate() {
            let thresh = s.odds - droughts[i] * self.spawndrought;
            if chaos >= thresh {
                self.spawndrought = 0.0;
                // SWF oven: slot A duplicates at _x:668, slots B/C at _x:666
                let mut mon = Monster {
                    id: self.next_id(),
                    slot: i,
                    x: if i == 0 { 668.0 } else { 666.0 },
                    y: 235.0,
                    hp: s.hp,
                    hpx: 1.0,
                    kb: s.kb,
                    xvel: s.speed,
                    xvela: s.speed,
                    xp: s.xp,
                    fx: s.fx,
                    link: s.link,
                    hurt: 0,
                    recoil: 0,
                    kbdist: 0.0,
                    kbdistp: 0.0,
                    kbdx: 0.0,
                    bossres: None,
                    elite: false,
                    alpha: 100.0,
                    scale: 1.0,
                    anim_frame: 1,
                    snail_frozen: false,
                    dims_w: 0.0,
                    dims_h: 0.0,
                    dims_ox: 0.0,
                    dims_oy: 0.0,
                    mask_idx: None,
                    mask_frames: None,
                };
                refresh_monster_cache(&mut mon);
                if s.link.is_empty() {
                    return;
                }
                if self.rng() > 0.992 && s.fx == 1 {
                    // SWF: gotoAndStop(5), experience*=3, speed*=1.6 (dead var: walk uses xvel,
                    // xvela=xvel at load), hp*=1.5, hpx*=1.5. xvel unchanged.
                    mon.elite = true;
                    mon.xp *= 3.0;
                    mon.hp *= 1.5;
                    mon.hpx = 1.5; // anim_frame stays 1: elite tint is the elite bool, not the snail frame (cont641)
                }
                self.monsters.push(mon);
                return;
            }
        }
        let _ = &mut droughts;
    }

    fn push_dmg(&mut self, m_x: f64, m_y: f64, pain: f64, crit: bool, mut code: f64, st: i32) {
        // damage_mc/damagelo load: hi crit badge47 check; stack by arrowcode
        if crit && self.save.sk(2) > 0.0 {
            let k = code as i64;
            let c = self
                .dmg_crits
                .entry(k)
                .and_modify(|v| *v += 1.0)
                .or_insert(1.0);
            if *c == self.save.sk_arrows(18) && self.save.sk(18) >= 25.0 {
                self.save.set_badge("47");
            }
        }
        let hi = self.save.dmggfx;
        let key = code as i64;
        let stk = *self.dmg_stack.get(&key).unwrap_or(&0.0);
        let mut x = m_x + 10.0;
        if !hi && stk > 140.0 {
            code += 1.0;
            if st != 4 && st != 11 {
                x += 60.0;
            }
        } // 1410 (lo) only; 1432 hi has no overflow shift (cont423; was hi)
        let key2 = code as i64;
        let stk2 = *self.dmg_stack.get(&key2).unwrap_or(&0.0);
        let y = m_y - 25.0 - stk2;
        self.dmg_stack
            .insert(key2, stk2 + if hi { 28.0 } else { 16.0 });
        // SWF 1410: removed when counter>15 (16th enterFrame); 1432: counter>10 (11th)
        self.dmgnums.push(DmgNum {
            x,
            y,
            value: pain,
            crit,
            arrowcode: code,
            st,
            life: if hi { 16 } else { 11 },
        });
    }
    #[cfg(test)] // batch entry kept for tests/direct calls
    fn resolve_hits(&mut self) {
        // legacy batch entry for tests/direct calls: SWF processes per monster in tick order.
        for mi in 0..self.monsters.len() {
            self.resolve_hits_one(mi);
        }
    }
    fn resolve_hits_one(&mut self, mi: usize) {
        // SWF 1378 arrow loop for ONE monster: hits applied immediately in arrow order,
        // recoil re-tested per arrow (pierce sets recoil=9; subsequent arrows this frame skip).
        // cont686 H11: reusable scratch + per-arrow trig computed once per
        // arrow per monster pass (identical values/order to per-pair sin_cos).
        self.hit_scratch.clear();
        {
            let m = &self.monsters[mi];
            if m.hp > 0.0 {
                for (aidx, a) in self.arrows.iter().enumerate() {
                    if m.recoil > 0 {
                        break;
                    }
                    if arrow_shape_hit_trig(m, a, None) {
                        self.hit_scratch.push((a.id, aidx));
                    }
                }
            }
        }
        // cont789 #5: (id,index) pairs; indices stable within this pass
        // (arrows only shrink in the compaction below).
        let hits = std::mem::take(&mut self.hit_scratch);
        self.spent_scratch.clear();
        let mut spent_arrows = std::mem::take(&mut self.spent_scratch);
        for (aid, aidx0) in hits {
            if mi >= self.monsters.len() {
                continue;
            }
            if self.monsters[mi].recoil > 0 || self.monsters[mi].hp <= 0.0 {
                continue;
            }
            // cont789 #5: index carried from the scan (no position() rescan);
            // guard against stale index after in-pass mutations by id check.
            if aidx0 >= self.arrows.len() || self.arrows[aidx0].id != aid {
                continue;
            }
            let aidx = aidx0;
            let (dx, st, hang, code) = {
                let a = &self.arrows[aidx];
                (a.dx, a.st, a.hangtime, a.arrowcode)
            };
            let (m_x, m_y, m_hpx, m_kb, m_boss_some) = {
                let mon = &self.monsters[mi];
                (mon.x, mon.y, mon.hpx, mon.kb, mon.bossres.is_some())
            };
            if !m_boss_some {
                self.assassin = false;
            }
            // SWF 1378: bossres>1 -> bossres-- and NOTHING else (no crit roll, no iahits--,
            // no pierce effects, no mhit, arrow not spent). Damage path starts only in else.
            let boss_pre = self.monsters[mi].bossres;
            if matches!(boss_pre, Some(r) if r > 1) {
                self.monsters[mi].bossres = boss_pre.map(|r| r - 1);
                continue;
            }
            if boss_pre.is_some() {
                self.monsters[mi].bossres = Some(3);
            }
            let mut critodds = self.rng() * 100.0 + self.save.sk(5) * 4.0 + 10.0;
            if self.save.sk(1) == 0.0 {
                critodds = 0.0;
            }
            let mut dxv = dx;
            self.arrows[aidx].iahits -= 1;
            if critodds > 100.0 {
                self.arrows[aidx].iacrits += 1;
                dxv += self.save.sk(2) * 10.0 * pow065_table((5 - self.arrows[aidx].iahits) as f64);
                self.save.alltotalcrits += 1.0;
            }
            let mut revisehang = hang;
            if revisehang > 80.0 {
                self.save.set_badge("29");
                revisehang = 80.0;
            }
            let multipoint = (m_x + 300.0) / (300.0 - revisehang);
            if st == 8 || st == 9 {
                let mut kbp = if st == 8 {
                    self.save.sk_kb(15) - hang
                } else {
                    self.save.sk_kb(17) - hang
                };
                if m_boss_some {
                    kbp /= 3.0;
                }
                if kbp < 0.0 {
                    kbp = 0.0;
                }
                self.monsters[mi].kbdistp = kbp;
            }
            if st == 5 {
                self.monsters[mi].recoil = 9;
                self.absplash = 6;
                self.absplashx = m_x;
            }
            let pierce = matches!(st, 4 | 11 | 13 | 14);
            if pierce {
                if st == 4 || st == 11 {
                    self.arrows[aidx].dx *= 0.65;
                }
                if st == 13 {
                    self.arrows[aidx].yvel *= -0.9;
                }
                if st == 14 {
                    let adj = self.arrows[aidx].xvel * 0.5;
                    self.arrows[aidx].xvel *= 0.3;
                    self.arrows[aidx].yvel = -0.7 * self.arrows[aidx].yvel.abs() - adj;
                }
                self.monsters[mi].recoil = 9;
                if !self.arrows[aidx].hitcounted {
                    self.arrows[aidx].hitcounted = true;
                    self.save.mhit += 1.0;
                }
                if self.arrows[aidx].iahits <= 0 {
                    if self.arrows[aidx].iacrits == 6 {
                        self.save.set_badge("46");
                    }
                    spent_arrows.push(aidx as u32);
                }
            } else {
                self.save.mhit += 1.0;
                spent_arrows.push(aidx as u32);
            }
            let maxd = self.save.damage * dxv * 0.01;
            let mind = if self.save.sk(16) > 0.0 {
                as_round((self.save.sk(16) * 1.5 + 60.0) * maxd / 100.0)
            } else {
                as_round((self.save.sk(1) * 10.0 / 3.0 + 10.0) * maxd / 100.0)
            };
            let pain = as_round(self.rng() * (maxd - mind) + mind).max(0.0);
            self.save.alltotaldamage += pain;
            self.save.damagex = m_x;
            self.save.damagey = m_y;
            self.push_dmg(m_x, m_y, pain, critodds > 100.0, code, st);
            if self.monsters[mi].hp <= pain {
                // monster_death adds 10*multipoint*hp/hpx once (SWF monsterdeath)
                self.monster_death(mi, multipoint, code, st);
            } else {
                self.monsters[mi].hp -= pain;
                self.points += as_round(10.0 * multipoint * pain / m_hpx);
                if pain >= m_kb && m_kb != 0.0 {
                    self.do_knockback(mi);
                    // SWF after doknockback: kbdist -= kbdx; kbdx = 0 (kbdx from doknockback, cont428)
                    let kbdx = self.monsters[mi].kbdx;
                    self.monsters[mi].kbdist -= kbdx;
                    self.monsters[mi].kbdx = 0.0;
                }
            }
        }
        if !spent_arrows.is_empty() {
            // cont789 #5: compaction by carried indices (unique, ascending scan
            // order from the hit pass) - removes the contains() O(S) scan.
            // spent_arrows holds arrow indices (as u32) in ascending order.
            let mut w = 0usize;
            let mut si = 0usize;
            for r in 0..self.arrows.len() {
                if si < spent_arrows.len() && spent_arrows[si] as usize == r {
                    si += 1;
                    continue;
                }
                if w != r {
                    let a = self.arrows[r].clone();
                    self.arrows[w] = a;
                }
                w += 1;
            }
            self.arrows.truncate(w);
            spent_arrows.clear();
            self.spent_scratch = spent_arrows;
        }
        self.arrowsout = self.arrows.len();
    }

    fn resolve_splash_one(&mut self, m_idx: usize) {
        if self.absplash <= 0 {
            return;
        }
        let abradius = 50.0 + self.save.sk(10) * 2.5;
        self.tokill_scratch.clear();
        let mut to_kill = std::mem::take(&mut self.tokill_scratch);
        for mi in [m_idx] {
            let (m_x, m_y, m_hpx, m_kb, m_boss_some, m_recoil, m_hp) = {
                let mon = &self.monsters[mi];
                (
                    mon.x,
                    mon.y,
                    mon.hpx,
                    mon.kb,
                    mon.bossres.is_some(),
                    mon.recoil,
                    mon.hp,
                )
            };
            if m_recoil > 0 || m_hp <= 0.0 {
                continue;
            }
            if (self.absplashx - m_x).abs() <= abradius && m_y > 50.0 {
                if !m_boss_some {
                    self.assassin = false;
                }
                let multipoint = (m_x + 300.0) / 300.0;
                self.absplash -= 1;
                let critodds = self.rng() * 100.0 + self.save.sk(5) * 4.0 + 10.0;
                let maxd = if critodds > 100.0 {
                    self.save.damage * (self.save.sk_damage(10) + 100.0) * 0.01
                } else {
                    self.save.damage * self.save.sk_damage(10) * 0.01
                };
                if critodds > 100.0 {
                    self.save.alltotalcrits += 1.0;
                }
                let mind = as_round((self.save.sk(1) * 2.5 + 10.0) * maxd / 100.0);
                let pain = as_round(self.rng() * (maxd - mind) + mind).max(0.0);
                self.save.alltotaldamage += pain;
                self.save.damagex = m_x;
                self.save.damagey = m_y;
                self.push_dmg(m_x, m_y, pain, critodds > 100.0, 0.0, 5);
                self.monsters[mi].recoil = 6;
                self.monsters[mi].anim_frame = 2; // splash knockback snail gotoAndStop(2) (cont651)
                if m_hp <= pain {
                    // monster_death adds points (10*multipoint*hp/hpx) - do not double-count here
                    to_kill.push(mi);
                } else {
                    self.monsters[mi].hp -= pain;
                    self.points += as_round(10.0 * multipoint * pain / m_hpx);
                    if pain >= m_kb {
                        self.monsters[mi].hurt = 15;
                        if self.monsters[mi].link == "zakum" {
                            self.save.set_badge("45");
                        }
                        self.monsters[mi].x += 5.0;
                        self.monsters[mi].xvel = 0.0;
                    }
                }
                if self.absplash <= 0 {
                    break;
                }
            }
        }
        for mi in to_kill.iter().rev().copied() {
            let mp = (self.monsters[mi].x + 300.0) / 300.0;
            self.monster_death(mi, mp, 0.0, 5);
        }
        let mut tk = to_kill;
        tk.clear();
        self.tokill_scratch = tk;
    }

    fn do_knockback(&mut self, mi: usize) {
        let m = &mut self.monsters[mi];
        m.hurt = 15;
        m.kbdist += m.kbdistp + 5.0;
        m.kbdistp = 0.0;
        m.kbdx = m.kbdist.min(10.0);
        if m.x + m.kbdx < 625.0 {
            m.x += m.kbdx;
        } // SWF holds kbdx on clip for hit-loop kbdist-=kbdx (cont428; was local)
        m.xvel = 0.0;
        m.anim_frame = 2; // snail_mc.gotoAndStop(2)
        if m.link == "zakum" {
            self.save.set_badge("45");
        } // sprite520 frame2: badge45 on knockback
    }

    fn monster_death(&mut self, mi: usize, multipoint: f64, _code: f64, _st: i32) {
        if mi >= self.monsters.len() {
            return;
        }
        let m = &mut self.monsters[mi];
        self.points += as_round(10.0 * multipoint * m.hp / m.hpx);
        m.hp = 0.0;
        self.killcount -= 1.0;
        self.save.alltotalkills += 1.0;
        m.hurt = 20;
        m.recoil = 20;
        m.xvel = 0.0;
        m.anim_frame = 2; // monsterdeath snail gotoAndStop(2) (cont651)
        self.save.exptotal += as_round(m.xp * self.expmulti);
        if m.bossres.is_some() {
            self.spawncount *= 2.2;
            if self.assassin {
                self.save.set_badge("79");
                if self.save.missionid == "80" {
                    self.save.set_badge("80");
                }
            }
        }
    }

    /// Grade and close the current mission (win/lose -> Results).
    pub fn finish_mission(&mut self, _quit: bool) {
        self.save.alltotalquits -= 1.0; // SWF grader load: unconditional -- (oven ++ nets 0; no clamp)
        self.save.mshots = self.save.mhit + self.save.mmiss;
        if self.save.mshots == 0.0 {
            self.save.mshots = 1.0;
        }
        let accuracy = as_round(1000.0 * self.save.mhit / self.save.mshots) * 0.1;
        let difference = self.mstart - self.mend;
        let markernow = self.mnow - self.mend;
        let mut repel = as_round(1000.0 * markernow / difference) * 0.1;
        let repel_raw = repel;
        let totalscore = as_round(self.points * accuracy * repel * 0.001);
        if repel < 50.0 {
            repel = 50.0;
        }
        if self.save.gradesf {
            repel = 30.0;
        }
        let earnedmeso =
            as_round(self.points.powf(0.72) * repel * accuracy * self.mesomulti * 0.00006);
        let gs = self.save.gradess;
        let mut grade: i32 = 7;
        if totalscore >= gs * 0.36 {
            grade = 6;
        }
        if totalscore >= gs * 0.56 {
            grade = 5;
        }
        if totalscore >= gs * 0.8 {
            grade = 4;
        }
        if totalscore >= gs * 0.9 {
            grade = 3;
        }
        if totalscore >= gs * 0.95 {
            grade = 2;
        }
        if totalscore >= gs {
            grade = 1;
        }
        let failed = self.save.gradesf;
        if failed {
            grade = 0;
        }
        let gp_of = |g: i32| match g {
            7 => 3.0,
            6 => 5.0,
            5 => 8.0,
            4 => 10.0,
            3 => 12.0,
            2 => 13.0,
            1 => 15.0,
            _ => 0.0,
        };
        let mut gp_earned = 0.0f64;
        if !failed {
            self.save.alltotalwins += 1.0;
            if self.save.missionid != "X1" {
                let mid = self.save.missionid.clone();
                let prev_score = self.save.missionscore.get(&mid).copied();
                let prev_grade = self.save.missiongrade.get(&mid).copied();
                if prev_score.is_none() || totalscore > prev_score.unwrap() {
                    match prev_score {
                        None => {
                            self.save.totalscore += totalscore;
                            gp_earned = gp_of(grade);
                            self.save.totalgp += gp_earned;
                        }
                        Some(ps) => {
                            self.save.totalscore += totalscore - ps;
                            // SWF: totalgp -= old_gp; totalgp += new_gp UNCONDITIONALLY in this
                            // branch (a higher-score/worse-grade replay can reduce totalgp);
                            // gpinfo2 displays "+delta" only when delta > 0.
                            let old_gp = gp_of(prev_grade.unwrap_or(7.0) as i32);
                            gp_earned = gp_of(grade) - old_gp;
                            self.save.totalgp += gp_earned;
                        }
                    }
                    self.save.missionscore.insert(mid.clone(), totalscore);
                    self.save.missiongrade.insert(mid, grade as f64);
                }
            }
        } else {
            self.save.alltotallosses += 1.0;
        }
        self.save.mesos += earnedmeso;
        let mut bonusexp = 0.0;
        if grade <= 6 && grade != 0 {
            bonusexp =
                as_round(totalscore * (10.0 - grade as f64) / (20000.0 * self.save.level.sqrt()));
            self.save.exptotal += bonusexp;
        }
        self.save.alltotalpoints += totalscore;
        // bow unlock chain (grader)
        let mut deserve2 = 0;
        let mut deserve3 = 0;
        for k in 1..=(self.howmany_missions()) {
            if let Some(g) = self.save.missiongrade.get(&k.to_string()) {
                if *g <= 2.0 && *g > 0.0 {
                    deserve2 += 1;
                }
                if *g <= 3.0 && *g > 0.0 {
                    deserve3 += 1;
                }
            }
        }
        let mut unlocked: Option<String> = None;
        if deserve3 >= 40 && self.save.yourbow == 45.0 {
            self.save.bowpageoffset = 45.0;
            self.save.yourbow = 46.0;
            self.save.watk = WEAPONS[45].atk_rep + self.save.sk(16);
            self.save.damage = as_round(self.save.dex * self.save.watk / 20.0);
            unlocked = Some(WEAPONS[45].name.to_string());
        }
        if deserve2 >= 55 && self.save.yourbow == 47.0 {
            self.save.yourbow = 48.0;
            self.save.watk = WEAPONS[47].atk_rep + self.save.sk(16);
            self.save.damage = as_round(self.save.dex * self.save.watk / 20.0);
            unlocked = Some(WEAPONS[47].name.to_string());
        }
        let midn: f64 = self.save.missionid.parse().unwrap_or(0.0);
        if midn == 74.0
            && self.save.yourbow == 48.0
            && grade > 0
            && grade < 7
            && self.save.alltotalkills > 10000.0
        {
            self.save.yourbow = 49.0;
            self.save.watk = as_round(self.save.alltotalkills / 100.0) + self.save.sk(16);
            self.save.damage = as_round(self.save.dex * self.save.watk / 20.0);
            unlocked = Some(WEAPONS[48].name.to_string());
        }
        if midn == 79.0 && self.save.yourbow == 49.0 && grade > 0 && grade < 7 {
            self.save.yourbow = 50.0;
            self.save.watk = as_round(self.save.alltotalkills / 88.0) + self.save.sk(16);
            self.save.damage = as_round(self.save.dex * self.save.watk / 20.0);
            unlocked = Some(WEAPONS[49].name.to_string());
        }
        if midn == 80.0 && self.save.yourbow == 50.0 && grade > 0 && grade <= 7 {
            self.save.bowpageoffset = 50.0;
            self.save.yourbow = 51.0;
            self.save.watk = as_round(self.save.alltotalkills / 75.0) + self.save.sk(16);
            self.save.damage = as_round(self.save.dex * self.save.watk / 20.0);
            unlocked = Some(WEAPONS[50].name.to_string());
        }
        self.badgetest(grade, repel_raw, accuracy);
        self.results = Some(Results {
            grade,
            accuracy,
            repel: repel_raw,
            repel_raw,
            totalscore,
            earnedmeso,
            bonusexp,
            gp_earned,
            failed,
            unlocked_bow: unlocked,
        });
        self.phase = Phase::Results;
    }

    fn badgetest(&mut self, grade: i32, repel: f64, accuracy: f64) {
        if self.comebacker && repel == 100.0 {
            self.save.set_badge("71");
        }
        if !self.skillsused && grade <= 6 && self.spawna.odds == 13370.0 {
            self.save.set_badge("28");
        } // frame4: grade0 (failed) also qualifies, verbatim
        if self.save.missionid == "1" && grade == 1 {
            self.save.set_badge("1");
        }
        if repel <= 2.0 && repel > 0.0 {
            self.save.set_badge("21");
        }
        if repel == 100.0 && accuracy == 100.0 && self.spawna.odds == 13370.0 {
            self.save.set_badge("22");
        }
        if grade == 1 && self.spawna.odds != 13370.0 {
            self.save.set_badge("27");
        }
        // killcount here is remaining count at finish (AS2 checks after decrement loop)
        if self.killcount < 25.0 {
            if self.save.missionid == "75" {
                self.save.set_badge("30");
            }
            if self.save.missionid == "89" {
                self.save.set_badge("31");
            }
        }
        if self.bstrictness >= 1 && accuracy == 100.0 && self.save.missionid != "X1" {
            self.save.set_badge("32");
            if self.bstrictness >= 2 {
                self.save.set_badge("33");
                if self.bstrictness >= 3 {
                    self.save.set_badge("34");
                }
            }
        }
        if self.save.mshots >= 100.0 {
            self.save.set_badge("35");
            if self.save.mshots >= 500.0 {
                self.save.set_badge("36");
                if self.save.mshots >= 1000.0 {
                    self.save.set_badge("37");
                }
            }
        }
        if self.save.yourbow == 1.0 && grade > 0 && grade <= 7 {
            let mid: f64 = self.save.missionid.parse().unwrap_or(0.0);
            if mid > 20.0 {
                self.save.set_badge("41");
                if mid > 45.0 {
                    self.save.set_badge("42");
                    if mid > 70.0 {
                        self.save.set_badge("43");
                        if mid == 80.0 {
                            self.save.set_badge("44");
                        }
                    }
                }
            }
        }
    }

    /// Badge-menu bookkeeping run on panel entry.
    pub fn badgemenutest(&mut self) {
        let s = &mut self.save;
        if s.level > 10.0 {
            s.set_badge("2");
            if s.level > 25.0 {
                s.set_badge("3");
                if s.level > 50.0 {
                    s.set_badge("4");
                    if s.level > 100.0 {
                        s.set_badge("5");
                        if s.level > 200.0 {
                            s.set_badge("6");
                            if s.level > 500.0 {
                                s.set_badge("7");
                                if s.level > 1000.0 {
                                    s.set_badge("8");
                                }
                            }
                        }
                    }
                }
            }
        }
        if s.totalscore > 10_000_000.0 {
            s.set_badge("16");
            if s.totalscore > 100_000_000.0 {
                s.set_badge("17");
                if s.totalscore > 1_000_000_000.0 {
                    s.set_badge("18");
                    if s.totalscore > 10_000_000_000.0 {
                        s.set_badge("19");
                        if s.totalscore > 80_000_000_000.0 {
                            s.set_badge("20");
                        }
                    }
                }
            }
        }
        if !s.crovykicksbutt {
            s.badgx[0] = true;
            s.hasxbadge = true;
        }
        if s.alltotalwins > 50.0 {
            s.set_badge("48");
            if s.alltotalwins > 250.0 {
                s.set_badge("49");
                if s.alltotalwins > 1000.0 {
                    s.set_badge("50");
                    if s.alltotalwins > 2500.0 {
                        s.set_badge("51");
                    }
                }
            }
        }
        if s.alltotalkills > 1000.0 {
            s.set_badge("52");
            if s.alltotalkills > 5000.0 {
                s.set_badge("53");
                if s.alltotalkills > 10000.0 {
                    s.set_badge("54");
                    if s.alltotalkills > 50000.0 {
                        s.set_badge("55");
                    }
                }
            }
        }
        if s.alltotaldamage > 1_000_000.0 {
            s.set_badge("56");
            if s.alltotaldamage > 10_000_000.0 {
                s.set_badge("57");
                if s.alltotaldamage > 100_000_000.0 {
                    s.set_badge("58");
                    if s.alltotaldamage > 1_000_000_000.0 {
                        s.set_badge("59");
                        if s.alltotaldamage > 10_000_000_000.0 {
                            s.set_badge("60");
                        }
                    }
                }
            }
        }
        if s.alltotalpoints > 1_000_000_000.0 {
            s.set_badge("61");
            if s.alltotalpoints > 1_000_000_000_000.0 {
                s.set_badge("62");
            }
        }
        if s.alltotalarrows >= 10000.0 {
            s.set_badge("63");
            if s.alltotalarrows >= 100000.0 {
                s.set_badge("64");
                if s.alltotalarrows >= 1_000_000.0 {
                    s.set_badge("65");
                }
            }
        }
        let mut worst = 1.0f64;
        for k in 1..=80 {
            match self.save.missiongrade.get(&k.to_string()) {
                None => worst = 99.0,
                Some(g) => {
                    if *g > worst {
                        worst = *g;
                    }
                }
            }
        }
        if worst <= 7.0 {
            self.save.set_badge("9");
        }
        if worst <= 6.0 {
            self.save.set_badge("10");
        }
        if worst <= 5.0 {
            self.save.set_badge("11");
        }
        if worst <= 4.0 {
            self.save.set_badge("12");
        }
        if worst <= 3.0 {
            self.save.set_badge("13");
        }
        if worst <= 2.0 {
            self.save.set_badge("14");
        }
        if worst == 1.0 {
            self.save.set_badge("15");
        }
    }

    fn levelup(&mut self) {
        let s = &mut self.save;
        s.level += 1.0;
        if s.level == 100.0 {
            if s.rank5sp == 0.0 && s.rank4sp == 0.0 && s.rank3sp == 0.0 {
                s.set_badge("81");
                if s.rank2sp == 0.0 && s.rank1sp == 0.0 {
                    s.set_badge("82");
                }
            }
        }
        s.mp += 3.0 + s.ascents * 0.4;
        s.mprecov += 0.004 + (s.ascents * 50.0 + s.level) / 50000.0;
        self.mpout = as_round(s.mp);
        s.dex += 5.0;
        s.damage = s.dex * s.watk / 20.0;
        s.skillpoints += 3.0;
        s.exptotal -= s.exptnl;
        s.exptnl = as_round(s.level * (s.level + 1.0) * (s.level + 2.0) / 2.0);
    }

    /// SWF rollOver of any other skill rewrites popup fields (clears btn1330-release
    /// "Allows..." variant, cont472). App calls with hovered skill each frame.
    pub fn note_popup_hover(&mut self, hovered: Option<usize>) -> bool {
        let was = self.popup_allows;
        if hovered != Some(24) {
            self.popup_allows = false;
        }
        was && !self.popup_allows // cont686: shells re-render once when the latch flips
    }
    // ---- meta actions (menus) ----
    /// Spend SP on skill `n` (shift = spend all possible).
    pub fn spend_skill(&mut self, n: usize, shift: bool) -> bool {
        if self.save.skillpoints <= 0.0 {
            return false;
        }
        if !self.save.skill_prereq_met(n) {
            return false;
        }
        let max = self.save.skill_max(n);
        let cur = self.save.sk(n);
        if cur >= max {
            return false;
        }
        self.popup_allows = false; // any spend rewrites popup (rollOver-equivalent refresh, cont472)
                                   // btn1330 (sk24 "Go Outside") has no shift logic in SWF: always spends exactly 1
        let mut spend = if shift && n != 24 { 5.0 } else { 1.0 };
        if self.save.skillpoints < spend {
            spend = self.save.skillpoints;
        }
        if cur + spend > max {
            spend = max - cur;
        }
        if spend <= 0.0 {
            return false;
        }
        let rank = self.save.skill_rank(n);
        for _ in 0..spend as i32 {
            self.save.skillpoints -= 1.0;
            self.save.sk[n] += 1.0;
            self.save.add_ranksp(rank);
            match n {
                2 | 5 => {}
                7 | 21 => {
                    self.save.bowwindup += 0.015;
                }
                14 => {
                    self.save.mprecov += 0.0175;
                }
                16 => {
                    self.save.watk += 1.0;
                    self.save.damage = as_round(self.save.dex * self.save.watk / 20.0);
                }
                _ => {}
            }
        }
        if n == 24 && self.save.level >= 160.0 && self.save.sk(24) >= 10.0 {
            self.popup_allows = true;
        } // btn1330 release rename branch (cont472)
        true
    }

    /// Mesos cost of the next bow tier.
    pub fn bow_cost(&self, bid: usize) -> Option<f64> {
        if (bid as f64) <= self.save.yourbow {
            return None;
        }
        let w = WEAPONS.get(bid - 1)?;
        if self.save.totalscore < w.req_s {
            return None;
        }
        let cur = WEAPONS[(self.save.yourbow as usize).saturating_sub(1).min(50)];
        Some(as_round(w.cost - cur.cost * 0.95))
    }
    /// Buy the next bow tier if affordable.
    pub fn buy_bow(&mut self, bid: usize) -> bool {
        let cost = match self.bow_cost(bid) {
            Some(c) => c,
            None => return false,
        };
        if self.save.mesos < cost {
            return false;
        }
        if self.save.mesos >= cost && self.indecisive {
            self.save.set_badge("72");
        }
        self.save.mesos -= cost;
        let w = WEAPONS[bid - 1];
        if bid == 45 {
            if self.save.bowsbought == 43.0 {
                self.save.set_badge("23");
            }
            if self.save.bowsbought <= 15.0 {
                self.save.set_badge("24");
                if self.save.bowsbought <= 8.0 {
                    self.save.set_badge("25");
                    if self.save.bowsbought == 0.0 {
                        self.save.set_badge("26");
                    }
                }
            }
        }
        self.save.yourbow = bid as f64;
        self.save.watk = w.atk_rep + self.save.sk(16);
        self.save.damage = as_round(self.save.dex * self.save.watk / 20.0);
        self.save.bowsbought += 1.0;
        true
    }
    /// Mesos cost formula for a skill-points reset.
    pub fn sp_reset_cost(&self) -> f64 {
        self.save.spresets * self.save.level * 4200.0
    }
    /// Reset all spent skill points for mesos.
    pub fn buy_sp_reset(&mut self) -> bool {
        let cost = self.sp_reset_cost();
        if self.save.mesos < cost {
            return false;
        }
        self.save.mesos -= cost;
        self.save.watk -= self.save.sk(16);
        for i in 0..=self.save.sk.len().min(25) {
            self.save.sk[i] = 0.0;
        }
        self.save.keyconfig.fill(1.0);
        for name in &mut self.save.keyconfigskno {
            *name = "00".to_string();
        }
        self.save.mprecov = 0.12;
        let mut i = 2.0;
        while i <= self.save.level {
            let tg = i + self.save.ascents * 50.0;
            self.save.mprecov += 0.004 + tg / 50000.0;
            i += 1.0;
        }
        self.save.rank1sp = 0.0;
        self.save.rank2sp = 0.0;
        self.save.rank3sp = 0.0;
        self.save.rank4sp = 0.0;
        self.save.rank5sp = 0.0;
        self.save.rank6sp = 0.0;
        self.save.bowwindup = 0.6;
        self.save.skillpoints = (self.save.level - 1.0) * 3.0 + self.save.spbonus * 5.0;
        self.save.skillpage = true;
        self.save.skilltab = 1; // SWF skillpage=1 (cont475)
        self.save.damage = as_round(self.save.watk * self.save.dex / 20.0);
        self.save.spresets += 1.0;
        self.sp_reset_done = true; // btn1541 gotoAndStop(2) on sprite1544: row frame2 message state
        true
    }
    /// Mesos cost of the next fortune draw.
    pub fn fortune_cost(&self) -> f64 {
        1.0
    }
    /// Draw a fortune (random stat bonus, meso sink).
    pub fn buy_fortune(&mut self) -> Option<&'static str> {
        if self.save.mesos < 1.0 {
            return None;
        }
        self.save.mesos -= 1.0;
        let f = self.rand1000();
        let msg = if f < 100.0 {
            "A shining sun signals opportunity."
        } else if f < 200.0 {
            "You will find fortune in unexpected places."
        } else if f < 300.0 {
            "Stay true to yourself and fortune will follow."
        } else if f < 400.0 {
            "Secrets may hide in the shadows."
        } else if f < 500.0 {
            "Love is like a 10% scroll: it works 10% of the time."
        } else if f < 600.0 {
            "Misfortunes will befall you like rain."
        } else if f < 700.0 {
            "You will become (slightly) more experienced."
        } else if f < 800.0 {
            "You will become (slightly) richer."
        } else if f < 900.0 {
            "Today a dark-skinned stranger will defame you."
        } else if f < 980.0 {
            "Go nowhere, and let no monster stand in your way."
        } else {
            "You are about to have a VERY bad day."
        };
        if (600.0..700.0).contains(&f) {
            self.save.experience += 1.0;
        }
        if (700.0..800.0).contains(&f) {
            self.save.mesos += 10.0;
        }
        if f >= 980.0 {
            self.badluck = true;
        }
        self.fortune_msg = Some(msg);
        Some(msg)
    }
    /// Clear the fortune message (panel entry reset).
    pub fn clear_fortune_msg(&mut self) {
        self.fortune_msg = None;
        self.sp_reset_done = false;
    } // 1544/1553 loads reset on panel entry
    /// Curiosity-shop Zakum unlock gate (btn 1557/1558).
    pub fn unlock_zakum(&mut self) -> bool {
        // DefineButton2_1557/1558: curiosity-shop gate; badluck forces Zakum entry
        if !self.badluck {
            return false;
        }
        self.save.canzakum = true;
        self.badluck = false;
        self.badluck_entry = true;
        self.start_mission("80");
        self.badluck_entry = false;
        true
    }
    /// Mesos cost of the next score-type upgrade.
    pub fn score_type_cost(&self) -> f64 {
        if self.save.canzakum && !self.save.dynascoretype && self.save.ascents > 0.0 {
            9_999_999.0
        } else {
            1.0
        }
    }
    /// Buy the next score-type upgrade.
    pub fn buy_score_type(&mut self) -> bool {
        let c = self.score_type_cost();
        if self.save.mesos < c {
            return false;
        }
        self.save.mesos -= c;
        // 1550 buys dynascoretype; 1553 switches the item to score display at 9999999
        self.save.dynascoretype = true;
        self.fortune_msg = Some("Purchased"); // btn1550 gotoAndStop(2) name "Purchased"
        true
    }
    // ---- Ascend flow: frame_13 (nag) + frame_14 (BP alloc), btns 1626/1631/1633/1634/1663-1667/1672/1646/1641 ----
    /// Enter the ascendance nag dialog (frame sequence start).
    pub fn enter_ascend_nag(&mut self) {
        self.nag_page = 1;
        if !self.save.secondchance {
            self.nag_page = 4;
        }
        self.nag_num = if self.save.secondchance { 0 } else { 50 };
        self.ascend_msg.clear();
    }
    /// Advance the ascendance nag dialog.
    pub fn nag_next(&mut self) {
        if self.nag_page < 4 {
            self.nag_page += 1;
        }
    }
    /// Go back one nag dialog frame.
    pub fn nag_prev(&mut self) {
        if self.nag_page > 1 && self.nag_page < 4 {
            self.nag_page -= 1;
        }
    }
    /// Decline ascendance at the nag prompt (may exhaust second chance).
    pub fn nag_no(&mut self) -> bool {
        // true = exhausted nagStr26 -> secondchance=false, entered frame14 alloc
        if self.nag_num < 26 {
            self.nag_num += 1;
            false
        } else {
            self.save.secondchance = false;
            self.enter_ascend_alloc();
            true
        }
    }
    /// Accept ascendance (enters BP-allocation view).
    pub fn nag_yes(&mut self) {
        self.ascend_guilt = true;
        self.enter_ascend_alloc();
    }
    /// Enter the ascension BP-allocation view.
    pub fn enter_ascend_alloc(&mut self) {
        if self.ascend_guilt {
            self.bonus_point = 200.0;
            self.pend = [16.0; 5];
        } else {
            self.bonus_point = (5.0 + self.save.ascents).min(20.0);
            self.pend = [1.0; 5];
        }
        self.ascend_msg = format!(
            "You have {} bonus points to spend; choose wisely.",
            self.bonus_point as i64
        );
    }
    /// Reset allocated BP to the pre-ascension baseline.
    pub fn ascend_reset_bp(&mut self) {
        self.enter_ascend_alloc();
    }
    /// Allocate one ascension BP to stat `k`.
    pub fn ascend_alloc(&mut self, idx: usize) {
        if self.bonus_point <= 0.0 || idx >= 5 {
            return;
        }
        self.bonus_point -= 1.0;
        self.pend[idx] += 1.0;
        self.ascend_msg = if self.bonus_point > 0.0 {
            format!(
                "You have {} bonus points to spend; choose wisely.",
                self.bonus_point as i64
            )
        } else {
            "You have no bonus points left. If you made a mistake, press BP Reset.".to_string()
        };
    }
    /// Confirm ascension allocation (applies and persists).
    pub fn ascend_confirm(&mut self) -> bool {
        if self.bonus_point != 0.0 {
            self.ascend_msg = format!(
                "Please spend your remaining {} bonus points first.",
                self.bonus_point as i64
            );
            return false;
        }
        // pend idx: 0 exp,1 meso,2 dex,3 skill,4 sp (btns 1663-1667); ascend() wants skill,exp,meso,sp,dex
        let p = self.pend;
        self.ascend([p[3], p[0], p[1], p[4], p[2]]);
        true
    }
    /// Clear the save and restart at frame 1 (btn 1537).
    pub fn delete_save(&mut self) {
        // btn 1537: my_so.clear(); gotoAndPlay(1) — frame-1 DoAction re-runs on the empty
        // SharedObject: migration chain to lastver=122 + _root runtime var resets +
        // expmulti/mesomulti recomputed from (zeroed) bonuses. Mirror all of it.
        self.save = Save::default();
        {
            let r = |s: &mut Sim| s.rng();
            let mut save = std::mem::take(&mut self.save);
            // Imported saves must never hit the pre-75 wipe-all branch
            // (desktop smoke-test find): treat unversioned/ancient
            // saves as current-version, then run the upgrade chain.
            if save.lastver < 75.0 {
                save.lastver = 122.0;
            }
            save.migrate(&mut || r(self));
            self.save = save;
        }
        self.phase = Phase::Menu;
        self.results = None;
        self.mission = None;
        self.ascend_guilt = false;
        self.intro_page = 1; // gotoAndPlay(1) restarts intro sprite at frame1
        self.monsters.clear();
        self.arrows.clear();
        self.dmgnums.clear();
        self.points = 0.0;
        self.killcount = 0.0;
        self.shottype = 1;
        self.bowpower = 0.0;
        self.mstart = 460.0;
        self.mnow = 460.0;
        self.mend = 125.0;
        self.mlast = 125.0;
        self.mlast_white = false;
        self.specarrow = 0.0;
        self.specmult = 1.0;
        self.arrowsout = 0;
        self.wantshot = 0;
        self.shiftkeydown = false;
        self.skillsused = false;
        self.bstrictness = 3;
        self.arrowcode = 0.0;
        self.comebacker = false;
        self.indecisive = false;
        self.indecisiveno = 0.0;
        self.assassin = false;
        self.falsealarm = false;
        self.charging = false;
        self.bossfight = false;
        self.recompute_menu(); // expmulti/mesomulti from zeroed bonuses (=1.0), stats recompute=summit defaults
                               // frame-1 re-run runtime resets (cont460): arrowcodelist fresh, counter=100000,
                               // hitdebug color, picking state, quality boot state
        self.counter = 100000.0;
        self.dmg_stack.clear();
        self.dmg_crits.clear();
        self.hit_testing = false;
        self.now_picking = false;
        self.pick_icons.clear();
        self.dumppts_toggled = false;
        self.qual_touched = false;
        self.save.quality = crate::save::QUAL_NEW;
        self.maxcounter = 0;
        self.combotime = 0.0;
        self.absplash = 0;
        self.spawndrought = 0.0;
        self.spawncount = 0.05;
        self.next_monster_id = 1;
        self.next_arrow_id = 1;
    }
    /// Buy the total-stats view access (btn 1561, 1234 mesos).
    pub fn buy_total_stats(&mut self) -> bool {
        // btn 1561: mesos>=1234 -> mesos-=1234 -> frame9
        if self.save.mesos < 1234.0 {
            return false;
        }
        self.save.mesos -= 1234.0;
        true
    }
    /// Cancel ascendance allocation and return to the menu.
    pub fn ascend_cancel(&mut self) {
        self.phase = Phase::Menu;
    }
    /// Current ascendance nag dialog body text.
    pub fn nag_text(&self) -> &'static str {
        if self.nag_page == 4 {
            const S: [&str; 27] = [
                "",
                "Are you sure?",
                "You DON'T want to reset your BP to 200?",
                "I think you misclicked there.",
                "...And again.",
                "No? Alright, just checking. So...",
                "No reset, huh?",
                "Why don't you want to? 200 BP is still a lot.",
                "You can still be powerful! Just, not as much as before.",
                "Look, I'll eventually add more high-level missions.",
                "Which will be challenging enough for MORTALS to enjoy.",
                "If you don't click the green button, it'll be boring for you.",
                "You may as well be playing Red Snerg Rush then.",
                "Look, I'll make it worth your while if you reset your BP.",
                "I'll even throw in a badge!",
                "A *secret* badge. There aren't a lot of those.",
                "You don't want a secret badge?",
                "SECRET badge. You probably don't even have any yet!",
                "They have their own special menu. It's really cool.",
                "Last chance if you want that badge...",
                "And gone. Sorry. No badge for you. But you can still reset now.",
                "Alright, I lied. You can still have the badge.",
                "But this is seriously your only chance to get it.",
                "And I said seriously. That means I'm not lying.",
                "You're determined not to reset your BP, huh?",
                "Well, this is your LAST CHANCE to make the RIGHT choice.",
                "If you regret it later, don't say I didn't warn you...",
            ];
            let n = self.nag_num.clamp(0, 26) as usize;
            if n == 0 {
                "So, what'll it be?"
            } else {
                S[n]
            }
        } else {
            ""
        }
    }
    /// Perform ascension (bonus points awarded, stats reset per SWF).
    pub fn ascend(&mut self, bonus: [f64; 5]) {
        // DefineButton2_1646 (bonuspoint==0 gate handled by shell)
        let speed = self.save.alltotalmissions - self.save.curmissions;
        if self.save.level == 160.0 {
            self.save.set_badge("66");
        }
        if speed < 300.0 {
            self.save.set_badge("67");
            if speed < 150.0 {
                self.save.set_badge("68");
                if speed < 50.0 {
                    self.save.set_badge("69");
                    if speed < 10.0 {
                        self.save.set_badge("70");
                    }
                }
            }
        }
        if self.save.valid83 {
            self.save.set_badge("83");
        }
        // bonus[] is the frame_14 pend* allocation: base 1s (or 16s in guilt mode) plus clicked points.
        let (ask, aexp, ameso, asp, adex) = (bonus[0], bonus[1], bonus[2], bonus[3], bonus[4]);
        if self.ascend_guilt {
            self.save.skillmax = ask;
            self.save.expbonus = aexp;
            self.save.mesobonus = ameso;
            self.save.spbonus = asp;
            self.save.dexbonus = adex;
            if self.save.secondchance {
                self.save.badgx[2] = true;
            }
            self.save.secondchance = false;
            self.save.nagme = false;
            self.ascend_guilt = false;
        } else {
            self.save.skillmax += ask;
            self.save.expbonus += aexp;
            self.save.mesobonus += ameso;
            self.save.spbonus += asp;
            self.save.dexbonus += adex;
        }
        self.save.skillpoints = self.save.spbonus * 3.0;
        self.expmulti = 1.0 + self.save.expbonus * 0.07;
        self.mesomulti = 1.0 + self.save.mesobonus * 0.15;
        self.save.skillpage = true;
        self.save.skilltab = 1; // SWF skillpage=1 (cont475)
        self.save.bowsbought = 0.0;
        self.save.rank1sp = 0.0;
        self.save.rank2sp = 0.0;
        self.save.rank3sp = 0.0;
        self.save.rank4sp = 0.0;
        self.save.rank5sp = 0.0;
        self.save.rank6sp = 0.0;
        self.save.rank7sp = 0.0;
        self.save.rank8sp = 0.0;
        self.save.rank9sp = 0.0;
        self.save.rank9000sp = 0.0;
        for k in self.save.sk.iter_mut() {
            *k = 0.0;
        }
        self.save.bowwindup = 0.6;
        self.save.bowwindmax = 20.0;
        self.save.level = 1.0;
        self.save.exptotal = 0.0;
        self.save.exptnl = 3.0;
        self.save.mp = 20.0;
        self.save.mprecov = 0.12;
        self.save.dex = 5.0 + self.save.dexbonus * 5.0;
        self.save.watk = 20.0;
        self.save.mesos = 0.0;
        self.save.damage = as_round(self.save.dex * self.save.watk / 20.0);
        self.save.pageoffset = 0.0;
        self.save.bowpageoffset = 0.0;
        self.save.yourbow = 1.0;
        self.save.spresets = 1.0;
        self.save.ascents += 1.0;
        self.save.lastmission83 = 0.0;
        self.save.valid83 = true;
        self.save.curmissions = self.save.alltotalmissions;
        self.save.keyconfig.fill(1.0);
        self.save.keyconfigskno[0] = "00".to_string(); // SWF verbatim: only slot1 name reset (cont413)
        self.phase = Phase::Menu;
    }
    /// Refresh menu derived values (GP/mission gating display).
    /// Replace the live save with an imported one (file/code/cloud).
    /// Runs the frame-1 migration on the incoming save (same as boot:
    /// old-version saves upgrade in place) then refreshes menu-derived
    /// state exactly like delete_save's reset tail. Combat entities are
    /// cleared and phase returns to Menu - importing mid-combat would
    /// otherwise leave mission/arrows bound to the old save.
    pub fn apply_imported_save(&mut self, incoming: Save) {
        self.save = incoming;
        {
            let r = |s: &mut Sim| s.rng();
            let mut save = std::mem::take(&mut self.save);
            save.migrate(&mut || r(self));
            self.save = save;
        }
        self.save.quality = crate::save::normalise_quality(self.save.quality); // persist Original/New; legacy HIGH/BEST -> New
        self.phase = Phase::Menu;
        self.results = None;
        self.mission = None;
        self.monsters.clear();
        self.arrows.clear();
        self.dmgnums.clear();
        self.points = 0.0;
        self.killcount = 0.0;
        self.bowpower = 0.0;
        self.arrowsout = 0;
        self.charging = false;
        self.wantshot = 0;
        self.now_picking = false;
        self.pick_icons.clear();
        self.expmulti = 1.0 + self.save.expbonus * 0.07;
        self.mesomulti = 1.0 + self.save.mesobonus * 0.15;
        self.recompute_menu();
        let lv = self.save.level;
        let me = self.save.mesos;
        self.transfer_msg = format!("Imported save: level {lv}, {me} mesos. Saved.");
    }

    /// Begin an imported save (decoded code/file/cloud download): open the
    /// destination-slot picker. The player chooses which of the 3 slots
    /// receives it; an occupied slot then opens the compare dialog.
    pub fn start_import(&mut self, incoming: Save, source: &str) {
        self.slot_picker = Some(SlotPicker {
            flow: SlotFlow::Import {
                incoming: Box::new(incoming),
                source: source.to_string(),
            },
        });
    }

    /// Open the slot picker for a source/switch flow (export, cloud backup,
    /// or active-slot switch).
    pub fn request_slot(&mut self, flow: SlotFlow) {
        self.slot_picker = Some(SlotPicker { flow });
    }

    /// Open Step 2 of Cloud Upload: choose which of the 3 independent Google
    /// Drive cloud slots receives the chosen local save.
    pub fn open_cloud_upload_picker(&mut self, save: Save, local_slot: u8, cloud: CloudSlotBank) {
        self.slot_picker = Some(SlotPicker {
            flow: SlotFlow::CloudUploadTarget {
                save: Box::new(save),
                local_slot,
                cloud: Box::new(cloud),
            },
        });
    }

    /// Open Step 1 of Cloud Download: choose which of the 3 independent Google
    /// Drive cloud slots to download. Returns `false` (and sets `transfer_msg`)
    /// when all 3 cloud slots are empty.
    pub fn open_cloud_download_picker(&mut self, cloud: CloudSlotBank) -> bool {
        if cloud.slots.iter().all(Option::is_none) {
            self.transfer_msg =
                "No cloud saves in your Google Drive app data yet. Cloud upload first.".to_string();
            return false;
        }
        self.slot_picker = Some(SlotPicker {
            flow: SlotFlow::CloudDownloadSource {
                cloud: Box::new(cloud),
            },
        });
        true
    }

    /// Handle a slot-card click in the picker. Runs the core state
    /// transition and returns what the shell must do next (IO, persist,
    /// panel change). `slot` is `0..SLOT_COUNT`.
    pub fn choose_slot(&mut self, slot: u8) -> SlotChoice {
        let Some(picker) = self.slot_picker.take() else {
            return SlotChoice::Invalid;
        };
        let flow = picker.flow;
        let idx = slot as usize;
        if idx >= crate::save::SLOT_COUNT {
            self.slot_picker = Some(SlotPicker { flow });
            return SlotChoice::Invalid;
        }
        match flow {
            SlotFlow::Switch => {
                // Persist the running save into its current slot, then
                // reload the chosen slot as a fresh Sim carrying the bank.
                self.sync_active_to_bank();
                let mut bank = self.slots.clone();
                bank.active = slot;
                let now = crate::save::wall_now_ms();
                *self = Sim::new_with_bank(bank, now);
                SlotChoice::Switched { slot }
            }
            SlotFlow::Import { incoming, source } => {
                let incoming = *incoming;
                // Make the active slot's stored copy the live save before
                // testing occupancy / comparing against it.
                self.sync_active_to_bank();
                let occupied = self.slots.slots[idx].is_some();
                if occupied {
                    // Compare the destination slot's existing save with the
                    // incoming one; Keep/Use resolves via accept/decline.
                    self.pending_import = Some(PendingImport { incoming, slot });
                    self.pending_import_source = source;
                    SlotChoice::Compare { slot }
                } else {
                    // Empty destination: no conflict, apply directly. The
                    // active slot is normally occupied (sync above), so an
                    // empty target is a non-active slot; the active branch
                    // is a defensive fallback that loads the import live.
                    if idx == self.slots.active as usize {
                        self.apply_imported_save(incoming);
                        self.sync_active_to_bank();
                    } else {
                        self.slots.slots[idx] = Some(incoming);
                        self.transfer_msg = format!("Imported save into slot {}. Saved.", slot + 1);
                    }
                    SlotChoice::Imported { slot }
                }
            }
            SlotFlow::ExportCode => self.source_choice(slot, SlotFlow::ExportCode),
            SlotFlow::ExportFile => self.source_choice(slot, SlotFlow::ExportFile),
            SlotFlow::CloudUpload => self.source_choice(slot, SlotFlow::CloudUpload),
            SlotFlow::CloudUploadTarget {
                save,
                local_slot,
                cloud,
            } => {
                let existing_file_id = cloud.write_ids.get(idx).and_then(|o| o.clone());
                SlotChoice::CloudUploadCommit {
                    save,
                    local_slot,
                    cloud_slot: slot,
                    existing_file_id,
                }
            }
            SlotFlow::CloudDownloadSource { cloud } => {
                if let Some(save) = cloud.slots.get(idx).and_then(|o| o.clone()) {
                    let source = format!("Google Drive Cloud Slot {}", slot + 1);
                    self.start_import(save, &source);
                    SlotChoice::CloudDownloadPicked { cloud_slot: slot }
                } else {
                    self.slot_picker = Some(SlotPicker {
                        flow: SlotFlow::CloudDownloadSource { cloud },
                    });
                    self.transfer_msg = format!(
                        "Cloud Slot {} is empty — choose an occupied cloud slot, or Cancel.",
                        slot + 1
                    );
                    SlotChoice::Invalid
                }
            }
        }
    }

    /// Source flows (export/upload): an occupied slot yields its save; an
    /// empty one restores the picker with a message (no IO).
    fn source_choice(&mut self, slot: u8, flow: SlotFlow) -> SlotChoice {
        let idx = slot as usize;
        match self.slots.slots.get(idx).and_then(|o| o.as_ref()) {
            Some(save) => {
                let save = save.clone();
                match flow {
                    SlotFlow::ExportCode => SlotChoice::ExportCode {
                        save: Box::new(save),
                        slot,
                    },
                    SlotFlow::ExportFile => SlotChoice::ExportFile {
                        save: Box::new(save),
                        slot,
                    },
                    SlotFlow::CloudUpload => SlotChoice::Upload {
                        save: Box::new(save),
                        slot,
                    },
                    _ => SlotChoice::Invalid,
                }
            }
            None => {
                self.slot_picker = Some(SlotPicker { flow });
                self.transfer_msg = format!(
                    "Slot {} is empty — choose a slot with a save, or Cancel.",
                    slot + 1
                );
                SlotChoice::Invalid
            }
        }
    }

    /// Dialog choice: use the incoming save. Writes it to the pending
    /// destination slot (applying to the running game when that slot is
    /// active) and returns true so the shell persists the bank.
    pub fn accept_pending_import(&mut self) -> bool {
        let Some(p) = self.pending_import.take() else {
            return false;
        };
        self.pending_import_source.clear();
        let idx = p.slot as usize;
        if idx == self.slots.active as usize {
            self.apply_imported_save(p.incoming);
            self.sync_active_to_bank();
        } else {
            self.slots.slots[idx] = Some(p.incoming);
            self.transfer_msg = format!("Imported save into slot {}. Saved.", idx + 1);
        }
        true
    }

    /// Dialog choice: keep the destination slot's existing save.
    pub fn decline_pending_import(&mut self) {
        if self.pending_import.take().is_some() {
            self.transfer_msg = "Kept the existing slot save.".to_string();
        }
        self.pending_import_source.clear();
    }

    /// Construct a Sim booted from a persisted slot bank: the active slot's
    /// save is migrated/loaded and the whole bank is carried on the Sim.
    pub fn new_with_bank(bank: crate::save::SlotBank, now_ms: u64) -> Self {
        let active_save = bank.active_save_cloned();
        let mut sim = Self::new_with_now(active_save, now_ms);
        sim.slots = bank;
        sim.sync_active_to_bank();
        sim
    }

    /// Write the live running save (`sim.save`) into its active bank slot,
    /// so the persisted bank matches the game before serialization.
    pub fn sync_active_to_bank(&mut self) {
        let a = self.slots.active as usize;
        if a < crate::save::SLOT_COUNT {
            self.slots.slots[a] = Some(self.save.clone());
        }
    }

    pub fn recompute_menu(&mut self) {
        recompute_stats(&mut self.save);
        self.expmulti = 1.0 + self.save.expbonus * 0.07;
        self.mesomulti = 1.0 + self.save.mesobonus * 0.15;
    }
    /// Minimum damage roll used for display/grading.
    pub fn min_damage(&self) -> f64 {
        if self.save.sk(16) > 0.0 {
            as_round(self.save.damage * (self.save.sk(16) * 1.5 + 60.0) * 0.01)
        } else {
            as_round(self.save.damage * (self.save.sk(1) * 10.0 / 3.0 + 10.0) * 0.01)
        }
    }
    /// Maximum damage roll used for display/grading.
    pub fn max_damage(&self) -> f64 {
        as_round(self.save.damage)
    }
}

/// An imported save waiting on the compare dialog's choice.
#[derive(Clone, Debug)]
pub struct PendingImport {
    pub incoming: Save,
    /// Destination local slot (`0..SLOT_COUNT`) the incoming save writes to.
    pub slot: u8,
}

/// Snapshot of the 3 independent Google Drive cloud save slots fetched from
/// `appDataFolder`, plus the file ids to PATCH on overwrite.
#[derive(Clone, Debug, Default)]
pub struct CloudSlotBank {
    pub slots: [Option<Save>; crate::cloud::CLOUD_SLOT_COUNT],
    pub write_ids: [Option<String>; crate::cloud::CLOUD_SLOT_COUNT],
}

/// Which slot-picker flow is open: what the player is choosing a slot FOR.
#[derive(Clone, Debug)]
pub enum SlotFlow {
    /// Load/switch the active local slot (any slot; an empty one starts a new game).
    Switch,
    /// Import a decoded code/file/cloud save into a chosen destination slot.
    Import { incoming: Box<Save>, source: String },
    /// Export a chosen source slot as a transfer code.
    ExportCode,
    /// Export a chosen source slot as a .json file.
    ExportFile,
    /// Back up a chosen local source slot to Google Drive (Step 1).
    CloudUpload,
    /// Choose which of the 3 independent cloud slots receives `save` (Step 2).
    CloudUploadTarget {
        save: Box<Save>,
        local_slot: u8,
        cloud: Box<CloudSlotBank>,
    },
    /// Choose which of the 3 independent cloud slots to download (Step 1).
    CloudDownloadSource { cloud: Box<CloudSlotBank> },
}

impl SlotFlow {
    pub fn is_switch(&self) -> bool {
        matches!(self, SlotFlow::Switch)
    }
    pub fn is_source(&self) -> bool {
        matches!(
            self,
            SlotFlow::ExportCode
                | SlotFlow::ExportFile
                | SlotFlow::CloudUpload
                | SlotFlow::CloudDownloadSource { .. }
        )
    }
    pub fn is_upload(&self) -> bool {
        matches!(self, SlotFlow::CloudUpload)
    }
    pub fn is_cloud_upload_target(&self) -> bool {
        matches!(self, SlotFlow::CloudUploadTarget { .. })
    }
    pub fn is_cloud_download_source(&self) -> bool {
        matches!(self, SlotFlow::CloudDownloadSource { .. })
    }
    pub fn is_cloud_slots(&self) -> bool {
        matches!(
            self,
            SlotFlow::CloudUploadTarget { .. } | SlotFlow::CloudDownloadSource { .. }
        )
    }
    pub fn cloud_slots(&self) -> Option<&[Option<Save>; crate::cloud::CLOUD_SLOT_COUNT]> {
        match self {
            SlotFlow::CloudUploadTarget { cloud, .. } | SlotFlow::CloudDownloadSource { cloud } => {
                Some(&cloud.slots)
            }
            _ => None,
        }
    }
    pub fn cloud_upload_meta(&self) -> Option<(&Save, u8)> {
        match self {
            SlotFlow::CloudUploadTarget {
                save, local_slot, ..
            } => Some((save, *local_slot)),
            _ => None,
        }
    }
    /// The import source label ("save code", "Google Drive cloud save", ...)
    /// for a destination flow, if this is an import.
    pub fn import_source(&self) -> Option<&str> {
        match self {
            SlotFlow::Import { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// The open slot-picker request (rendered by `Panel::SlotPicker`).
#[derive(Clone, Debug)]
pub struct SlotPicker {
    pub flow: SlotFlow,
}

/// Outcome of a slot-card click (`Sim::choose_slot`): tells the shell what
/// IO or transition to perform.
#[derive(Clone, Debug)]
pub enum SlotChoice {
    /// Import wrote directly into an empty destination slot (no compare).
    Imported { slot: u8 },
    /// Destination slot is occupied; the compare dialog is now pending.
    Compare { slot: u8 },
    /// Active slot switched; the Sim was reloaded in place; shell persists.
    Switched { slot: u8 },
    /// Source slot chosen for code export; shell encodes + clipboard.
    ExportCode { save: Box<Save>, slot: u8 },
    /// Source slot chosen for file export; shell writes the file.
    ExportFile { save: Box<Save>, slot: u8 },
    /// Local source slot chosen for cloud backup; shell fetches the 3 cloud slots.
    Upload { save: Box<Save>, slot: u8 },
    /// Target cloud slot chosen; shell uploads `save` to `cloud_slot`.
    CloudUploadCommit {
        save: Box<Save>,
        local_slot: u8,
        cloud_slot: u8,
        existing_file_id: Option<String>,
    },
    /// Occupied cloud slot chosen for download; `slot_picker` is now `SlotFlow::Import`.
    CloudDownloadPicked { cloud_slot: u8 },
    /// Empty/invalid source or bad index; picker stays open with a message.
    Invalid,
}

/// Human "when" for a save timestamp: relative for recent saves,
/// absolute date beyond a month. `at_ms` 0 (save from before
/// timestamps existed) renders "date unknown".
pub fn save_age_text(at_ms: u64, now_ms: u64) -> String {
    if at_ms == 0 {
        return "date unknown".to_string();
    }
    if now_ms == 0 || at_ms > now_ms {
        return save_date_text(at_ms);
    }
    let secs = (now_ms - at_ms) / 1000;
    match secs {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86_399 => format!("{} h ago", secs / 3600),
        86_400..=2_592_000 => {
            let d = secs / 86_400;
            format!("{d} day{} ago", if d == 1 { "" } else { "s" })
        }
        _ => save_date_text(at_ms),
    }
}

/// Absolute UTC date-time for a save timestamp ("2026-12-17 22:38 UTC").
/// Hand-rolled (no chrono dependency): civil-from-days per Howard Hinnant.
pub fn save_date_text(at_ms: u64) -> String {
    if at_ms == 0 {
        return "date unknown".to_string();
    }
    let secs = at_ms / 1000;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (h, m) = (rem / 3600, (rem % 3600) / 60);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
    format!("{year:04}-{month:02}-{d:02} {h:02}:{m:02} UTC")
}

/// One line summarising a save for the compare dialog cards.
pub fn save_summary_text(s: &Save) -> String {
    format!(
        "Level {} / {} mesos / {} missions",
        crate::apply_commas(s.level),
        crate::apply_commas(s.mesos),
        crate::apply_commas(s.curmissions)
    )
}

/// Which save the compare dialog marks "LATEST SAVE": `Some(0)` is
/// this device/current, `Some(1)` the incoming save, `None` means no
/// provable winner. A side with an unknown date (0 - a save written
/// before timestamps existed) cannot be proven older, and an exact
/// tie has no newer side, so the player chooses without a tag.
pub fn latest_side(cur_ms: u64, inc_ms: u64) -> Option<usize> {
    if cur_ms == 0 || inc_ms == 0 || cur_ms == inc_ms {
        return None;
    }
    if inc_ms > cur_ms {
        Some(1)
    } else {
        Some(0)
    }
}

#[cfg(test)]
mod import_dialog_tests {
    use super::*;

    #[test]
    fn latest_side_only_recommends_when_both_dated_and_ordered() {
        assert_eq!(latest_side(100, 200), Some(1));
        assert_eq!(latest_side(200, 100), Some(0));
        assert_eq!(latest_side(100, 100), None);
        assert_eq!(latest_side(0, 200), None);
        assert_eq!(latest_side(100, 0), None);
        assert_eq!(latest_side(0, 0), None);
    }

    #[test]
    fn date_text_matches_known_instants() {
        assert_eq!(save_date_text(0), "date unknown");
        // 2026-12-17T22:38:00Z
        const T: u64 = 1_797_547_080_000;
        assert_eq!(save_date_text(T), "2026-12-17 22:38 UTC");
        assert_eq!(save_age_text(0, T), "date unknown");
        assert_eq!(save_age_text(T - 9_000, T), "just now");
        assert_eq!(save_age_text(T - 7 * 86_400_000, T), "7 days ago");
        assert_eq!(save_age_text(T - 86_400_000, T), "1 day ago");
    }

    #[test]
    fn import_waits_for_choice_and_each_choice_is_final() {
        let base = Save {
            lastver: 122.0,
            level: 10.0,
            ..Save::default()
        };
        let mut sim = Sim::new(base);
        let incoming = Save {
            lastver: 122.0,
            level: 42.0,
            ..Save::default()
        };
        sim.start_import(incoming, "save code");
        let _ = sim.choose_slot(0);
        assert!(sim.pending_import.is_some());
        sim.decline_pending_import();
        assert!(sim.pending_import.is_none());
        assert_eq!(sim.save.level, 10.0);
        let incoming = Save {
            lastver: 122.0,
            level: 42.0,
            ..Save::default()
        };
        sim.start_import(incoming, "Google Drive cloud save");
        let _ = sim.choose_slot(0);
        assert!(sim.accept_pending_import());
        assert_eq!(sim.save.level, 42.0);
        assert!(sim.pending_import.is_none());
        assert!(!sim.accept_pending_import());
    }

    #[test]
    fn persisted_json_carries_save_time_without_touching_live_save() {
        let save = Save::default();
        let json = save.export_json_with_now(1_766_011_080_000);
        let back = Save::import_json(&json).unwrap();
        assert_eq!(back.saved_at_ms, 1_766_011_080_000);
        assert_eq!(save.saved_at_ms, 0, "live save untouched");
        assert_eq!(Save::import_json("{}").unwrap().saved_at_ms, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grade_table() {
        // Perfect repel: mnow stays at mstart (450) -> repel 100; 10/10 hits -> acc 100.
        // totalscore = round(1000 * 100 * 100 * 0.001) = 10000 >= gs -> grade 1.
        let save = Save {
            gradess: 10000.0,
            ..Default::default()
        };
        let mut sim = Sim::new(save);
        sim.mission = MISSIONS.first().copied();
        sim.save.missionid = "1".into();
        sim.save.mhit = 10.0;
        sim.save.mmiss = 0.0;
        sim.points = 1000.0;
        sim.mnow = 450.0;
        sim.mstart = 450.0;
        sim.mend = 125.0;
        sim.finish_mission(false);
        let r = sim.results.unwrap();
        assert_eq!(r.grade, 1);
        assert_eq!(r.totalscore, 10000.0);
    }
    #[test]
    fn ascend_flow_normal() {
        // frame14: ascents=2 -> bonus 7, pend all 1; alloc drains to 0; confirm resets to lvl1
        let save = Save {
            lastver: 122.0,
            level: 160.0,
            ascents: 2.0,
            mesos: 500.0,
            expbonus: 3.0,
            ..Default::default()
        };
        let mut sim = Sim::new(save);
        sim.enter_ascend_alloc();
        assert_eq!(sim.bonus_point, 7.0);
        assert_eq!(sim.pend, [1.0; 5]);
        assert!(!sim.ascend_confirm()); // gate: unspent BP blocks (btn 1646)
        for _ in 0..7 {
            sim.ascend_alloc(0);
        }
        assert_eq!(sim.bonus_point, 0.0);
        assert_eq!(sim.pend[0], 8.0);
        sim.ascend_alloc(0); // no-op at 0
        assert_eq!(sim.pend[0], 8.0);
        assert!(sim.ascend_confirm());
        assert_eq!(sim.save.level, 1.0);
        assert_eq!(sim.save.expbonus, 11.0); // 3 + 8
        assert_eq!(sim.save.ascents, 3.0);
        assert_eq!(sim.save.mesos, 0.0);
    }
    #[test]
    fn ascend_flow_guilt_resets_to_200() {
        // nag yes_btn: ascendGuilt=true -> BP200, pend16 each; confirm overwrites bonuses, badge x3 via secondchance
        let save = Save {
            lastver: 122.0,
            level: 160.0,
            ascents: 30.0,
            expbonus: 9.0,
            secondchance: true,
            nagme: true,
            ..Default::default()
        };
        let mut sim = Sim::new(save);
        sim.nag_page = 4;
        sim.nag_num = 0;
        sim.nag_yes();
        assert!(sim.ascend_guilt);
        assert_eq!(sim.bonus_point, 200.0);
        assert_eq!(sim.pend, [16.0; 5]);
        for _ in 0..200 {
            sim.ascend_alloc(4);
        }
        assert!(sim.ascend_confirm());
        assert_eq!(sim.save.expbonus, 16.0);
        assert_eq!(sim.save.spbonus, 216.0); // 16 + 200
        assert!(sim.save.badgx[2]);
        assert!(!sim.save.secondchance);
        assert!(!sim.save.nagme);
    }
    #[test]
    fn ascend_nag_no_exhausts_to_alloc_without_guilt() {
        let save = Save {
            lastver: 122.0,
            ascents: 25.0,
            secondchance: true,
            nagme: true,
            ..Default::default()
        };
        let mut sim = Sim::new(save);
        sim.enter_ascend_nag();
        assert_eq!(sim.nag_page, 1); // secondchance -> page1 (frame13)
        assert_eq!(sim.nag_num, 0);
        sim.nag_next();
        sim.nag_next();
        sim.nag_next();
        assert_eq!(sim.nag_page, 4);
        assert_eq!(sim.nag_text(), "So, what'll it be?");
        sim.nag_no();
        assert_eq!(sim.nag_num, 1);
        assert_eq!(sim.nag_text(), "Are you sure?");
        for _ in 0..25 {
            sim.nag_no();
        }
        assert_eq!(sim.nag_num, 26);
        sim.nag_no(); // 27th click: secondchance=false -> frame14 normal
        assert!(!sim.save.secondchance);
        assert!(!sim.ascend_guilt);
        assert_eq!(sim.bonus_point, 20.0); // capped (5+25)
    }
    #[test]
    fn ascend_nag_jump_when_no_secondchance() {
        let save = Save {
            lastver: 122.0,
            ascents: 25.0,
            nagme: true,
            secondchance: false,
            ..Default::default()
        };
        let mut sim = Sim::new(save);
        sim.enter_ascend_nag();
        assert_eq!(sim.nag_page, 4);
        assert_eq!(sim.nag_num, 50);
        assert_eq!(
            sim.nag_text(),
            "If you regret it later, don't say I didn't warn you..."
        );
    }
    #[test]
    fn badge75_seen_marked_on_earning_view() {
        // SWF btn1213: badgeviews++ (10th view earns badge75) BEFORE frame10 load;
        // card load then marks visible earned badges seen. Shells now call
        // view_badges() before badge_seen_snapshot() - lock the sim-side contract:
        // after view_badges at count 10, snapshot must (a) report 75 unseen in the
        // returned snap (pre-mark state for THIS render) and (b) have 75 marked seen
        // in save for the NEXT entry.
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            badgeviews: 9.0,
            ..Default::default()
        });
        sim.save.badgepageoffset = 10.0; // page showing bids 71..77
        sim.view_badges();
        assert!(sim.save.badge("75"));
        let snap = sim.badge_seen_snapshot();
        assert!(!snap[75], "first view: unseen (frame3)");
        assert!(
            sim.save.badge_seen.get("75").copied().unwrap_or(false),
            "marked seen by the load"
        );
        let snap2 = sim.badge_seen_snapshot();
        assert!(snap2[75], "second view: seen (frame2)");
        // 100th view -> badge76
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            badgeviews: 99.0,
            ..Default::default()
        });
        sim.view_badges();
        assert!(sim.save.badge("76") && sim.save.badge("75"));
    }
    #[test]
    fn delete_save_resets_to_boot_state() {
        // btn1537 gotoAndPlay(1): frame-1 rerun -> migration to 122 + runtime resets +
        // expmulti/mesomulti back to 1.0. Stale multipliers must not survive a delete.
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            level: 50.0,
            expbonus: 10.0,
            mesobonus: 10.0,
            mesos: 99999.0,
            ..Default::default()
        });
        assert!((sim.expmulti - 1.7).abs() < 1e-9 && (sim.mesomulti - 2.5).abs() < 1e-9);
        sim.points = 12345.0;
        sim.killcount = 7.0;
        sim.delete_save();
        assert_eq!(sim.save.lastver, 122.0);
        assert_eq!(sim.save.level, 1.0);
        assert_eq!(sim.save.mesos, 0.0);
        assert_eq!(sim.save.expbonus, 0.0);
        assert_eq!(sim.expmulti, 1.0);
        assert_eq!(sim.mesomulti, 1.0);
        assert_eq!(sim.points, 0.0);
        assert_eq!(sim.killcount, 0.0);
        assert_eq!(sim.intro_page, 1);
        assert_eq!(sim.shottype, 1);
        assert_eq!(sim.mstart, 460.0);
    }
    #[test]
    fn pierce_transforms_and_badge46_match_swf() {
        // SWF 1378 pierce block: st4/11 dx*=0.65; st13 yvel*=-0.9; st14 xvel*=0.3,
        // yvel=-0.7*abs(yvel)-0.5*xvel_old; recoil=9; mhit once (hitcounted);
        // iahits<=0 -> spend (+badge46 iff iacrits==6). Ground mmiss: pierce counts
        // as miss only if iahits==6 (never hit); non-pierce always counts.
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            level: 10.0,
            damage: 100.0,
            ..Default::default()
        });
        sim.start_mission("1");
        sim.monsters.clear();
        sim.monsters.push(mk_monster(500.0, 235.0));
        sim.killcount = 25.0;
        // st13 bounce
        let mut a = mk_arrow(503.0, 258.0, 0.0);
        a.st = 13;
        a.yvel = 4.0;
        sim.arrows.push(a);
        sim.resolve_hits();
        assert_eq!(sim.arrows.len(), 1, "pierce arrow survives hit");
        assert!(
            (sim.arrows[0].yvel - (-3.6)).abs() < 1e-9,
            "st13 yvel*=-0.9"
        );
        assert_eq!(sim.arrows[0].iahits, 5);
        assert_eq!(sim.save.mhit, 1.0);
        // second hit same arrow: mhit not double-counted
        sim.monsters[0].recoil = 0;
        sim.arrows[0].x = 503.0;
        sim.arrows[0].y = 258.0;
        sim.resolve_hits();
        assert_eq!(sim.save.mhit, 1.0, "hitcounted gates mhit");
        assert_eq!(sim.arrows[0].iahits, 4);
        // badge46: iahits hits 0 with iacrits==6
        sim.arrows[0].iacrits = 6;
        sim.arrows[0].iahits = 1;
        sim.monsters[0].recoil = 0;
        sim.arrows[0].x = 503.0;
        sim.arrows[0].y = 258.0;
        sim.resolve_hits();
        assert!(sim.arrows.is_empty(), "spent at iahits<=0");
        assert!(sim.save.badge("46"));
        // st14 transform
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            level: 10.0,
            damage: 100.0,
            ..Default::default()
        });
        sim.start_mission("1");
        sim.monsters.clear();
        sim.monsters.push(mk_monster(500.0, 235.0));
        sim.killcount = 25.0;
        let mut a = mk_arrow(503.0, 258.0, 0.0);
        a.st = 14;
        a.xvel = 10.0;
        a.yvel = -2.0;
        sim.arrows.push(a);
        sim.resolve_hits();
        let a = &sim.arrows[0];
        assert!((a.xvel - 3.0).abs() < 1e-9);
        assert!(
            (a.yvel - (-0.7 * 2.0 - 5.0)).abs() < 1e-9,
            "yvel=-0.7*|yvel|-0.5*xvel_old"
        );
        // st4 dx decay
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            level: 10.0,
            damage: 100.0,
            ..Default::default()
        });
        sim.start_mission("1");
        sim.monsters.clear();
        sim.monsters.push(mk_monster(500.0, 235.0));
        sim.killcount = 25.0;
        let mut a = mk_arrow(503.0, 258.0, 0.0);
        a.st = 4;
        a.dx = 100.0;
        sim.arrows.push(a);
        sim.resolve_hits();
        assert!((sim.arrows[0].dx - 65.0).abs() < 1e-9);
        // ground miss rule: pierce with iahits<6 does NOT count mmiss; untouched pierce does
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            level: 10.0,
            ..Default::default()
        });
        sim.start_mission("1");
        sim.monsters.clear();
        sim.killcount = 25.0;
        let mut a = mk_arrow(300.0, 255.0, 0.0);
        a.st = 4;
        a.yvel = 5.0;
        a.iahits = 6;
        sim.arrows.push(a);
        sim.tick();
        assert_eq!(sim.save.mmiss, 1.0, "untouched pierce arrow counts as miss");
        let mut a = mk_arrow(300.0, 255.0, 0.0);
        a.st = 4;
        a.yvel = 5.0;
        a.iahits = 3;
        sim.arrows.push(a);
        sim.tick();
        assert_eq!(
            sim.save.mmiss, 1.0,
            "hit pierce arrow does not count as miss"
        );
    }
    #[test]
    fn boss_resist_consumes_no_roll_and_keeps_arrow() {
        // SWF 1378: bossres>1 branch is bossres-- ONLY: no Math.random, no iahits--,
        // no pierce velocity change, no mhit, arrow survives (re-hits next frame).
        let save = Save {
            lastver: 122.0,
            level: 10.0,
            damage: 100.0,
            ..Default::default()
        };
        let mut sim = Sim::new(save);
        sim.start_mission("11");
        let b = sim.monsters.iter().find(|m| m.bossres.is_some()).unwrap();
        let (ax, ay) = (b.x + 27.0 * b.scale, b.y + 0.0 * b.scale);
        let mut a = mk_arrow(ax, ay, 0.0);
        a.st = 4; // pierce: would dx*=0.65 if processed
        sim.arrows.push(a);
        let rng0 = sim.rng_state;
        let mhit0 = sim.save.mhit;
        sim.resolve_hits();
        assert_eq!(sim.rng_state, rng0, "resisted hit consumes zero RNG rolls");
        assert_eq!(sim.arrows.len(), 1, "arrow not spent on resist");
        assert_eq!(sim.arrows[0].iahits, 6, "iahits untouched on resist");
        assert_eq!(
            sim.arrows[0].dx, 100.0,
            "pierce dx change not applied on resist"
        );
        assert_eq!(sim.save.mhit, mhit0);
        assert_eq!(
            sim.monsters
                .iter()
                .find(|m| m.bossres.is_some())
                .unwrap()
                .bossres,
            Some(4)
        );
    }
    #[test]
    fn boss_lifecycle_matches_swf() {
        // SWF oven load: odds==13370 -> bossmonster bossres=5 at (646,ystart) [X1: _x=400], growth scale.
        // 1378 hit: bossres>1 -> bossres-- and NO damage; bossres==1 -> bossres=3 and damage applies.
        // monsterdeath: spawncount*=2.2. Oven: bossfight=false when boss hp<=0; mission ends only
        // when killcount<=0 AND boss dead (X1 killcount=0 from start).
        let save = Save {
            lastver: 122.0,
            level: 10.0,
            damage: 100.0,
            ..Default::default()
        };
        let mut sim = Sim::new(save);
        sim.start_mission("11"); // Slime King, odds 13370
        assert!(sim.bossfight);
        let b = sim
            .monsters
            .iter()
            .find(|m| m.bossres.is_some())
            .expect("boss spawned");
        assert_eq!(b.bossres, Some(5));
        assert_eq!(b.x, 646.0);
        assert_eq!(b.y, sim.spawna.ystart);
        assert!((b.scale - sim.spawna.growth / 100.0).abs() < 1e-9);
        let hp0 = b.hp;
        // 4 resisted hits: bossres 5->1, hp unchanged, arrows still consumed (iahits-- happened)
        // slimeking f0 mask solid px (37,58); new reg (10,58) -> local (27,0); scale 4.0 (cont433)
        let aim = |sim: &Sim| -> (f64, f64) {
            let b = sim.monsters.iter().find(|m| m.bossres.is_some()).unwrap();
            (b.x + 27.0 * b.scale, b.y + 0.0 * b.scale)
        };
        for expect_res in [4, 3, 2, 1] {
            let (ax, ay) = aim(&sim);
            sim.arrows.push(mk_arrow(ax, ay, 0.0));
            sim.resolve_hits();
            sim.arrows.clear(); // SWF resist leaves arrow alive to re-hit next frame; isolate one hit per call here
            let b = sim.monsters.iter().find(|m| m.bossres.is_some()).unwrap();
            assert_eq!(b.bossres, Some(expect_res));
            assert_eq!(b.hp, hp0, "resisted hit must deal no damage");
        }
        // 5th hit: bossres==1 -> set 3, damage applies
        let (ax, ay) = aim(&sim);
        sim.arrows.push(mk_arrow(ax, ay, 0.0));
        sim.resolve_hits();
        sim.arrows.clear();
        let b = sim.monsters.iter().find(|m| m.bossres.is_some()).unwrap();
        assert_eq!(b.bossres, Some(3));
        assert!(b.hp < hp0, "res-- reset to 3 must allow damage");
        // boss death: spawncount *= 2.2 (SWF monsterdeath)
        let sc0 = sim.spawncount;
        sim.monsters
            .iter_mut()
            .find(|m| m.bossres.is_some())
            .unwrap()
            .hp = 1.0;
        // burn res back down first (3->2->1->damage)
        for _ in 0..3 {
            let (ax, ay) = aim(&sim);
            sim.arrows.push(mk_arrow(ax, ay, 0.0));
            sim.resolve_hits();
            sim.arrows.clear();
        }
        assert!(
            (sim.spawncount - sc0 * 2.2).abs() < 1e-9,
            "spawncount {} vs {}",
            sim.spawncount,
            sc0 * 2.2
        );
    }
    #[test]
    fn spawn_slot_bc_x666_elite_speed_dead() {
        // SWF oven: A at _x:668, B/C at _x:666. Force B: drought high but A thresh still > chaos(0..1000 max);
        // chaos<1000 always, so set odds_a=2000 (never), odds_b=0 (always): B spawns at 666.
        let save = Save {
            lastver: 122.0,
            level: 10.0,
            ..Default::default()
        };
        let mut sim = Sim::new(save);
        sim.start_mission("1");
        sim.spawna.odds = 2000.0;
        sim.spawnb.odds = 0.0;
        sim.spawnb = sim.spawna;
        sim.spawnb.odds = 0.0; // mission1 B slot is empty (link ""); give it A's spec
        sim.spawndrought = 0.0;
        let before = sim.monsters.len();
        sim.try_spawn();
        assert_eq!(sim.monsters.len(), before + 1);
        let m = sim.monsters.last().unwrap();
        assert_eq!(m.slot, 1);
        assert_eq!(m.x, 666.0);
        // elite: speed*=1.6 hits dead var in SWF (walk uses xvel) -> xvel must equal spec speed
        let spec_speed = sim.spawnb.speed;
        let mut elite_seen = false;
        for _ in 0..4000 {
            // force elite roll by fx==1 slot; rng stream varies, loop until elite
            sim.spawna.odds = 2000.0;
            sim.spawnb.odds = 0.0;
            sim.spawnb.fx = 1;
            let b = sim.monsters.len();
            sim.try_spawn();
            if sim.monsters.len() > b {
                let m = sim.monsters.last().unwrap();
                if m.elite {
                    elite_seen = true;
                    assert_eq!(
                        m.xvel, spec_speed,
                        "elite xvel must NOT be sped up (SWF speed var is dead)"
                    );
                    assert_eq!(m.xvela, spec_speed);
                    assert_eq!(m.hp, sim.spawnb.hp * 1.5);
                    assert_eq!(m.xp, sim.spawnb.xp * 3.0);
                    break;
                }
            }
        }
        assert!(
            elite_seen,
            "elite roll (0.8%/spawn) should occur within 4000 tries"
        );
    }
    #[test]
    fn spawn_thresholds_match_oven_script() {
        // oven enterFrame: spawnplz_a = odds_a - drought; chaos>=thresh spawns a (x668);
        // else b: odds_b - 2*drought (x666); else c: odds_c - 3*drought (x666). Elite: rng>0.992 & fx==1.
        let save = Save {
            lastver: 122.0,
            level: 10.0,
            ..Default::default()
        };
        let mut sim = Sim::new(save);
        sim.start_mission("1");
        // force drought high: thresh_a = 995 - drought <= 0 -> a always spawns when drought>=995
        sim.spawndrought = 2000.0;
        let before = sim.monsters.len();
        sim.try_spawn();
        assert_eq!(sim.monsters.len(), before + 1);
        let m = sim.monsters.last().unwrap();
        assert_eq!(m.slot, 0);
        assert_eq!(m.x, 668.0);
        assert_eq!(sim.spawndrought, 0.0);
    }
    #[test]
    fn snail_freezes_at_walk_frame_after_first_recovery() {
        // cont641 #7 + cont678 gate: SWF snail holds frame1 from spawn (1378 load
        // gotoAndStop(1) after attachMovie stops playhead; hurt-end same). Ours
        // previously toggled 1<->2 every tick pre-hit = hit-pose flashing at spawn.
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            level: 10.0,
            ..Default::default()
        });
        sim.start_mission("1");
        sim.monsters.clear();
        let mut m = mk_monster(600.0, 235.0);
        m.xvel = 1.0;
        m.xvela = 1.0;
        sim.monsters.push(m);
        sim.killcount = 99.0;
        sim.tick();
        assert_eq!(
            sim.monsters[0].anim_frame, 1,
            "never-hit monster holds walk frame (no spawn switching, cont678)"
        );
        sim.tick();
        assert_eq!(sim.monsters[0].anim_frame, 1);
        sim.do_knockback(0);
        assert_eq!(sim.monsters[0].anim_frame, 2, "knockback pins hit frame");
        for _ in 0..16 {
            sim.tick();
        }
        assert!(
            sim.monsters[0].snail_frozen && sim.monsters[0].anim_frame == 1,
            "frozen at walk frame after recovery"
        );
        for _ in 0..10 {
            sim.tick();
        }
        assert_eq!(
            sim.monsters[0].anim_frame, 1,
            "never toggles again after recovery"
        );
    }
    #[test]
    fn knockback_and_hurt_match_scripts() {
        // doknockback: hurt=15, kbdx=min(kbdist,10), x+=kbdx if <625 else clamp; xvel=0.
        let save = Save {
            lastver: 122.0,
            level: 10.0,
            ..Default::default()
        };
        let mut sim = Sim::new(save);
        sim.start_mission("1");
        sim.monsters.push(Monster {
            id: 999,
            slot: 0,
            x: 600.0,
            y: 235.0,
            hp: 1000.0,
            hpx: 1000.0,
            kb: 5.0,
            xvel: 1.0,
            xvela: 1.0,
            xp: 3.0,
            fx: 1,
            link: "greensnail",
            hurt: 0,
            recoil: 0,
            kbdist: 0.0,
            kbdistp: 0.0,
            kbdx: 0.0,
            bossres: None,
            elite: false,
            alpha: 100.0,
            scale: 1.0,
            anim_frame: 1,
            snail_frozen: false,
            dims_w: 0.0,
            dims_h: 0.0,
            dims_ox: 0.0,
            dims_oy: 0.0,
            mask_idx: None,
            mask_frames: None,
        });
        sim.do_knockback(0);
        let m = &sim.monsters[0];
        assert_eq!(m.hurt, 15);
        assert_eq!(m.xvel, 0.0);
        assert!(m.x > 600.0 && m.x <= 610.0, "kbdx capped 10: x={}", m.x);
        assert_eq!(m.anim_frame, 2);
    }
    #[test]
    fn levelup_formula_matches_1444() {
        // levelup(): level++, mp += 3+ascents*0.4, mprecov += 0.004+(ascents*50+level)/50000,
        // dex+=5, damage=dex*watk/20, skillpoints+=3, exptnl=round(l*(l+1)*(l+2)/2)
        let save = Save {
            lastver: 122.0,
            level: 9.0,
            exptotal: 1000.0,
            exptnl: 1000.0,
            mp: 20.0,
            mprecov: 0.12,
            dex: 45.0,
            watk: 20.0,
            ascents: 2.0,
            skillpoints: 5.0,
            ..Default::default()
        };
        let mut sim = Sim::new(save);
        sim.levelup();
        assert_eq!(sim.save.level, 10.0);
        assert!((sim.save.mp - 23.8).abs() < 1e-9);
        assert!((sim.save.mprecov - (0.12 + 0.004 + (100.0 + 10.0) / 50000.0)).abs() < 1e-12);
        assert_eq!(sim.save.dex, 50.0);
        assert_eq!(sim.save.damage, 50.0);
        assert_eq!(sim.save.skillpoints, 8.0);
        assert_eq!(sim.save.exptnl, 660.0); // 10*11*12/2
        assert_eq!(sim.save.exptotal, 0.0);
    }
    fn mk_monster(x: f64, y: f64) -> Monster {
        Monster {
            id: 998,
            slot: 0,
            x,
            y,
            hp: 100000.0,
            hpx: 100000.0,
            kb: 0.0,
            xvel: 0.0,
            xvela: 0.0,
            xp: 3.0,
            fx: 1,
            link: "greensnail",
            hurt: 0,
            recoil: 0,
            kbdist: 0.0,
            kbdistp: 0.0,
            kbdx: 0.0,
            bossres: None,
            elite: false,
            alpha: 100.0,
            scale: 1.0,
            anim_frame: 1,
            snail_frozen: false,
            dims_w: 0.0,
            dims_h: 0.0,
            dims_ox: 0.0,
            dims_oy: 0.0,
            mask_idx: None,
            mask_frames: None,
        }
    }
    fn mk_arrow(x: f64, y: f64, rot: f64) -> Arrow {
        Arrow {
            id: 501,
            x,
            y,
            xvel: 10.0,
            yvel: 0.0,
            dx: 100.0,
            dxboost: 0.0,
            st: 1,
            hangtime: 0.0,
            iahits: 6,
            iacrits: 0,
            hitcounted: false,
            arrowcode: 5.0,
            rot,
            rot_sin: rot.to_radians().sin(),
            rot_cos: rot.to_radians().cos(),
        }
    }
    #[test]
    fn tick_order_hit_before_walk_kb_accounting() {
        // SWF 1378: kb move -> hitTest -> x-=xvel. KB damage this tick must leave
        // kbdist = (kbdistp+5) - kbdx(head-of-frame kb move, 0 here) and monster must
        // have walked AFTER the hit (hit at pre-walk x).
        let save = Save {
            lastver: 122.0,
            level: 10.0,
            damage: 100.0,
            ..Default::default()
        };
        let mut sim = Sim::new(save);
        sim.start_mission("1");
        sim.monsters.clear();
        sim.arrows.clear();
        sim.monsters.push(Monster {
            kb: 1.0,
            x: 500.0,
            y: 235.0,
            xvel: 2.0,
            xvela: 2.0,
            hp: 100000.0,
            hpx: 100000.0,
            ..mk_monster(500.0, 235.0)
        });
        sim.killcount = 1.0;
        // arrow registration in monster body at pre-walk x=500: shaft tip hits px(20,25)
        sim.arrows.push(mk_arrow(503.0, 258.0, 0.0));
        sim.tick();
        let m = &sim.monsters[0];
        // knockback: hurt=15, xvel=0 -> walk this tick is 0; kbdist gained 5 (kbdistp 0)
        assert_eq!(m.hurt, 15);
        assert!(
            (m.kbdist - 0.0).abs() < 1e-9,
            "kbdist={} (SWF: +5 immediate, -kbdx in hit loop = net 0, cont428)",
            m.kbdist
        );
        assert!(
            (m.x - 505.0).abs() < 1e-9,
            "x={}: doknockback immediate kb move (+5) then xvel=0 walk",
            m.x
        );
        assert_eq!(sim.save.mhit, 1.0);
    }
    #[test]
    fn kbdist_head_move_precedes_hit_test() {
        // monster with kbdist=10 pending: SWF moves kb BEFORE hitTest this tick.
        // Arrow tip at the post-kb-move body position must hit same tick.
        let save = Save {
            lastver: 122.0,
            level: 10.0,
            damage: 100.0,
            ..Default::default()
        };
        let mut sim = Sim::new(save);
        sim.start_mission("1");
        sim.monsters.clear();
        sim.arrows.clear();
        let mut mon = mk_monster(500.0, 235.0);
        mon.kbdist = 10.0;
        mon.xvel = 0.0;
        mon.xvela = 0.0;
        sim.monsters.push(mon);
        sim.killcount = 1.0;
        // post-move x=510; tip target px (20,25) -> reg (513,258)
        sim.arrows.push(mk_arrow(513.0, 258.0, 0.0));
        sim.tick();
        assert_eq!(sim.save.mhit, 1.0, "kb move must precede hitTest");
        assert_eq!(sim.monsters[0].kbdist, 0.0);
    }
    #[test]
    fn arrow_shape_tip_and_tail_hit_but_registration_gap_misses() {
        // SWF 1378 monster.hitTest(arrow_mc): full rotated arrow shape vs monster mask.
        // greensnail frame0 solid body px x 8..35, y 21..32 (monster at (400,235), oy=7).
        let m = mk_monster(400.0, 235.0);
        // arrow registration point in transparent px (5,5) but shaft tip (local 17,2-3) at world
        // (400+12,235+6)... place registration so tip lands on solid px (20,25): reg=(403,258) rot0
        assert!(
            arrow_shape_hit(&m, &mk_arrow(403.0, 258.0, 0.0)),
            "shaft tip must hit solid body"
        );
        // arrow entirely in transparent corner region (above sprite): reg at world (401,229) rot0
        // shaft spans y 228..237 x 400..418 -> local y -7..2: rows 0..2 of bitmap are empty -> miss
        assert!(
            !arrow_shape_hit(&m, &mk_arrow(401.0, 229.0, 0.0)),
            "transparent corner must miss"
        );
        // rotated 90deg (pointing down): tip at local(17,2)->world offset (-2,17) from reg;
        // reg (422,220): tip world (420,237) -> px (20,9) row9 x20 solid -> hit
        assert!(
            arrow_shape_hit(&m, &mk_arrow(422.0, 220.0, 90.0)),
            "rotated tip must hit"
        );
        // rotated -90 (pointing up) from below body: tip offset (2,-17); reg (418,260) tip (420,243) px(20,15) solid
        assert!(
            arrow_shape_hit(&m, &mk_arrow(418.0, 260.0, -90.0)),
            "upward tip must hit"
        );
        // far away: bbox reject
        assert!(!arrow_shape_hit(&m, &mk_arrow(100.0, 100.0, 0.0)));
    }
    #[test]
    fn arrow_hit_in_frame2_only_strip_not_bbox_rejected() {
        // greensnail f2-only canvas px (17,0) -> local (17,-7) (oy=7 both frames, cont433):
        // arrow shaft tip px (17,2) lands there from reg (400,226). Frame1 mask transparent there.
        let mut m2 = mk_monster(400.0, 235.0);
        m2.anim_frame = 2;
        assert!(
            arrow_shape_hit(&m2, &mk_arrow(400.0, 226.0, 0.0)),
            "frame2-only px must hit"
        );
        let m1 = mk_monster(400.0, 235.0);
        assert!(
            !arrow_shape_hit(&m1, &mk_arrow(400.0, 226.0, 0.0)),
            "same local transparent in frame1 mask"
        );
    }
    #[test]
    fn shape_hit_test_misses_transparent_corner() {
        // greensnail sprite corner (top-left of bitmap) is transparent -> arrow there must miss;
        // center mass must hit. Arrow at monster origin area:
        let save = Save {
            lastver: 122.0,
            level: 10.0,
            ..Default::default()
        };
        let mut sim = Sim::new(save);
        sim.start_mission("1");
        sim.monsters.clear();
        sim.monsters.push(Monster {
            id: 998,
            slot: 0,
            x: 400.0,
            y: 235.0,
            hp: 100000.0,
            hpx: 100000.0,
            kb: 0.0,
            xvel: 0.0,
            xvela: 0.0,
            xp: 3.0,
            fx: 1,
            link: "greensnail",
            hurt: 0,
            recoil: 0,
            kbdist: 0.0,
            kbdistp: 0.0,
            kbdx: 0.0,
            bossres: None,
            elite: false,
            alpha: 100.0,
            scale: 1.0,
            anim_frame: 1,
            snail_frozen: false,
            dims_w: 0.0,
            dims_h: 0.0,
            dims_ox: 0.0,
            dims_oy: 0.0,
            mask_idx: None,
            mask_frames: None,
        });
        sim.killcount = 1.0;
        // arrow at top-left corner of sprite bitmap (transparent px (1,1)): screen (401,229)
        sim.arrows.push(Arrow {
            id: 501,
            x: 401.0,
            y: 229.0,
            xvel: 10.0,
            yvel: 0.0,
            dx: 100.0,
            dxboost: 0.0,
            st: 1,
            hangtime: 0.0,
            iahits: 6,
            iacrits: 0,
            hitcounted: false,
            arrowcode: 5.0,
            rot: 0.0,
            rot_sin: 0.0,
            rot_cos: 1.0,
        });
        sim.resolve_hits();
        assert_eq!(sim.save.mhit, 0.0, "transparent corner must miss");
        // arrow at body center px (20,15): screen (420,243) must hit
        sim.arrows.push(Arrow {
            id: 502,
            x: 420.0,
            y: 243.0,
            xvel: 10.0,
            yvel: 0.0,
            dx: 100.0,
            dxboost: 0.0,
            st: 1,
            hangtime: 0.0,
            iahits: 6,
            iacrits: 0,
            hitcounted: false,
            arrowcode: 10.0,
            rot: 0.0,
            rot_sin: 0.0,
            rot_cos: 1.0,
        });
        sim.resolve_hits();
        assert_eq!(sim.save.mhit, 1.0, "body center must hit");
    }
    #[test]
    fn monster_death_lifecycle_matches_swf() {
        // monsterdeath(): points += round(10*multipoint*hp/hpx) ONCE, hp=0, killcount--,
        // alltotalkills++, hurt=20 recoil=20 xvel=0, exptotal += round(xp*expmulti);
        // boss: spawncount*=2.2 (+assassin badges). Dying monster fades _alpha-=5/tick
        // for 20 ticks, removed when hurt hits 0 with hp<=0.
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            level: 10.0,
            ..Default::default()
        });
        sim.start_mission("1");
        sim.killcount = 25.0;
        sim.expmulti = 1.19; // 1 + 2.7? use arbitrary: expbonus path sets 1+expbonus*0.07 at mission start; override post-start
        let mut m = mk_monster(500.0, 235.0);
        m.hp = 400.0;
        m.hpx = 800.0;
        m.xp = 10.0;
        sim.monsters.push(m);
        let (p0, e0, k0) = (sim.points, sim.save.exptotal, sim.killcount);
        let multipoint = (500.0 + 300.0) / 300.0;
        sim.monster_death(0, multipoint, 5.0, 1);
        assert_eq!(sim.points - p0, as_round(10.0 * multipoint * 400.0 / 800.0));
        assert_eq!(sim.save.exptotal - e0, as_round(10.0 * 1.19));
        assert_eq!(sim.killcount, k0 - 1.0);
        assert_eq!(sim.save.alltotalkills, 1.0);
        let m = &sim.monsters[0];
        assert_eq!((m.hurt, m.recoil, m.xvel), (20, 20, 0.0));
        // fade: 19 ticks -> alpha 5, still present; 20th tick -> removed
        for _ in 0..19 {
            sim.tick();
        }
        assert_eq!(sim.monsters.len(), 1, "dying monster persists while hurt>0");
        assert!((sim.monsters[0].alpha - 5.0).abs() < 1e-9);
        sim.tick();
        assert!(sim.monsters.is_empty(), "removed when hurt reaches 0");
        // double-death guard: calling monster_death on hp=0 monster again would double-count in
        // SWF too if re-entered, but hit paths guard hp<=0/recoil - verify via resolve_hits skip:
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            level: 10.0,
            ..Default::default()
        });
        sim.start_mission("1");
        let mut m = mk_monster(500.0, 235.0);
        m.hp = 0.0;
        m.hurt = 20;
        m.recoil = 20;
        sim.monsters.push(m);
        sim.arrows.push(mk_arrow(520.0, 243.0, 0.0));
        let k_before = sim.killcount;
        sim.resolve_hits();
        assert_eq!(
            sim.killcount, k_before,
            "dead monster immune to further death accounting"
        );
    }
    #[test]
    fn splash_trigger_radius_and_decay_match_swf() {
        // btn1378: st5 hit sets absplash=6, absplashx=victim._x, victim recoil=9.
        // Splash (same enterFrame, later monsters): |x-absplashx| <= 50+sk10*2.5 && y>50,
        // recoil=6, absplash--; oven tick also decays absplash by 1/frame.
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            level: 10.0,
            damage: 100.0,
            ..Default::default()
        });
        sim.start_mission("1");
        sim.monsters.clear();
        sim.arrows.clear();
        let mut vic = mk_monster(500.0, 235.0);
        vic.hp = 100000.0;
        let mut near = mk_monster(540.0, 235.0);
        near.id = 997;
        near.hp = 100000.0;
        let mut far = mk_monster(600.0, 235.0);
        far.id = 996;
        far.hp = 100000.0;
        sim.monsters.push(vic);
        sim.monsters.push(near);
        sim.monsters.push(far);
        sim.killcount = 25.0;
        // st5 arrow into victim body (greensnail solid px around (20,25): world (520,243) at x=500)
        let mut a = mk_arrow(503.0, 258.0, 0.0);
        a.st = 5;
        sim.arrows.push(a);
        sim.resolve_hits();
        assert_eq!(sim.absplash, 6);
        assert_eq!(sim.absplashx, 500.0);
        assert_eq!(
            sim.monsters[0].recoil, 9,
            "victim recoil=9 set by st5 branch"
        );
        // splash: near monster (dist 40 <= 50+0) gets hit next splash pass; far (100) does not
        let near_hp0 = sim.monsters[1].hp;
        sim.resolve_splash_one(1);
        assert!(sim.monsters[1].hp < near_hp0, "near monster splashed");
        assert_eq!(sim.monsters[1].recoil, 6);
        let ab0 = sim.absplash;
        sim.resolve_splash_one(2);
        assert_eq!(sim.absplash, ab0, "far monster not splashed, no decrement");
        // y>50 gate: monster at y=40 (boss above) immune
        sim.monsters[1].y = 40.0;
        let hp1 = sim.monsters[1].hp;
        let ab1 = sim.absplash;
        sim.monsters[1].recoil = 0;
        sim.resolve_splash_one(1);
        assert_eq!(sim.monsters[1].hp, hp1);
        assert_eq!(sim.absplash, ab1);
    }
    #[test]
    fn dmgnum_lifetime_and_stack_accounting() {
        // SWF 1410 enterFrame: counter>15 removes (16 ticks), stack+=1 every tick incl removal
        // tick (net expiry -42 for hi / -25 for lo: +1 then -43/-26).
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            dmggfx: true,
            ..Default::default()
        });
        sim.start_mission("1");
        sim.killcount = 99.0;
        sim.push_dmg(400.0, 235.0, 100.0, false, 5.0, 1);
        assert_eq!(sim.dmgnums.len(), 1);
        assert_eq!(sim.dmgnums[0].life, 16);
        assert_eq!(sim.dmg_stack[&5], 28.0);
        for _ in 0..15 {
            sim.tick();
        }
        assert_eq!(sim.dmgnums.len(), 1, "still alive tick 15");
        sim.tick(); // 16th tick: counter>15 in SWF
        assert!(sim.dmgnums.is_empty(), "removed on 16th tick");
        // stack: 28 + 16 increments - 43 = 1 (SWF applies +=1 even on removal tick)
        assert_eq!(sim.dmg_stack[&5], 1.0);
        // lo mode: 11 ticks, stack +16 then -26 net +1-26... initial +16, 11 ticks +11, expiry -26 => 1
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            dmggfx: false,
            ..Default::default()
        });
        sim.start_mission("1");
        sim.killcount = 99.0;
        sim.push_dmg(400.0, 235.0, 100.0, false, 5.0, 1);
        assert_eq!(sim.dmgnums[0].life, 11);
        for _ in 0..11 {
            sim.tick();
        }
        assert!(sim.dmgnums.is_empty());
        assert_eq!(sim.dmg_stack[&5], 1.0);
    }
    #[test]
    fn fakepoints_ease_after_kill_same_tick() {
        // SWF oven (depth10) eases fakepoints AFTER monsters add points this tick:
        // displayed points begin chasing immediately, not next tick.
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            level: 10.0,
            damage: 5000.0,
            ..Default::default()
        });
        sim.start_mission("1");
        sim.monsters.clear();
        sim.arrows.clear();
        let mut m = mk_monster(500.0, 235.0);
        m.hp = 50.0;
        m.hpx = 100.0;
        m.xp = 0.0;
        sim.monsters.push(m);
        sim.killcount = 25.0;
        sim.fakepoints = 0.0;
        sim.arrows.push(mk_arrow(503.0, 258.0, 0.0));
        sim.tick();
        assert!(sim.points > 0.0, "kill scored points");
        assert!(
            sim.fakepoints > 0.0 && sim.fakepoints <= sim.points,
            "fakepoints chased same tick: fake={} pts={}",
            sim.fakepoints,
            sim.points
        );
    }
    #[test]
    fn levelup_applies_same_tick_as_kill_xp() {
        // SWF oven (depth10) runs after monsters/arrows: XP from this tick's kill
        // levels up THIS tick, not next.
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            level: 10.0,
            exptotal: 0.0,
            ..Default::default()
        });
        sim.start_mission("1");
        sim.monsters.clear();
        sim.arrows.clear();
        let mut m = mk_monster(500.0, 235.0);
        m.hp = 1.0;
        m.hpx = 100.0;
        m.xp = 100000.0;
        sim.monsters.push(m);
        sim.killcount = 25.0;
        sim.save.exptnl = 500.0; // will level once (exptotal 100000 after kill -> subtracts 500, still >= next exptnl... one level per tick)
        sim.arrows.push(mk_arrow(503.0, 258.0, 0.0));
        let lvl0 = sim.save.level;
        sim.tick();
        assert_eq!(
            sim.save.level,
            lvl0 + 1.0,
            "levelup applied in the kill tick (oven depth order)"
        );
    }
    #[test]
    fn mnow_marker_creeps_back_at_point2() {
        // 1418_21 enterFrame: if(mnow_mc._x < mstart_mc._x) _x += 0.2; _root.mnow = _x.
        // Monster pushes marker left (1378), marker recovers 0.2/frame toward mstart (450).
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            level: 10.0,
            ..Default::default()
        });
        sim.start_mission("1");
        sim.monsters.clear();
        let mut m = mk_monster(200.0, 235.0);
        m.xvel = 0.0;
        m.xvela = 0.0;
        sim.monsters.push(m);
        sim.killcount = 99.0;
        sim.tick();
        // monster at 200 pushes mnow to 200, then creep +0.2 (marker depth runs after monsters)
        assert!((sim.mnow - 200.2).abs() < 1e-9, "mnow={}", sim.mnow);
        // kill the monster: marker creeps back 0.2/tick, capped by mstart check
        sim.monsters.clear();
        for _ in 0..10 {
            sim.tick();
        }
        assert!((sim.mnow - 202.2).abs() < 1e-9, "mnow={}", sim.mnow);
        sim.mnow = 449.95;
        sim.tick();
        assert!(
            (sim.mnow - 450.15).abs() < 1e-9,
            "overshoot by <0.2 then stops"
        );
        sim.tick();
        assert!((sim.mnow - 450.15).abs() < 1e-9);
    }
    #[test]
    fn pick_icons_wrap_layout_digit6_all_skills() {
        // btn1501 (digit6 center abs (199.85,209.35), all skills owned):
        // xstart rel1533 = 286.0, puty0 = 146.0. Row1 st1-8 putx 286..538 step36;
        // before st9 putx=574>480 -> wrap (putx=xstart, puty-=34 -> spawn 112, target 80);
        // row2 st9-14 putx 286..466. Settled y overshoots by 0.5 (6.5 rise steps).
        let mut save = Save {
            lastver: 122.0,
            ..Default::default()
        };
        for sk in [3usize, 4, 9, 10, 12, 13, 15, 17, 18, 19, 20, 22, 25] {
            save.sk[sk] = 1.0;
        }
        let mut sim = Sim::new(save);
        sim.cursor_x = 199.85;
        sim.cursor_y = 209.35;
        sim.key_pick_digit(6);
        assert_eq!(sim.pick_icons.len(), 14);
        for _ in 0..80 {
            sim.tick();
        }
        let expect: [(f64, f64); 14] = [
            (286.0, 113.5),
            (322.0, 113.5),
            (358.0, 113.5),
            (394.0, 113.5),
            (430.0, 113.5),
            (466.0, 113.5),
            (502.0, 113.5),
            (538.0, 113.5),
            (286.0, 79.5),
            (322.0, 79.5),
            (358.0, 79.5),
            (394.0, 79.5),
            (430.0, 79.5),
            (466.0, 79.5),
        ];
        for (ic, (ex, ey)) in sim.pick_icons.iter().zip(expect.iter()) {
            assert!(
                (ic.x - ex).abs() < 0.05 && (ic.y - ey).abs() < 1e-9,
                "icon st{} at ({},{}) expected ({},{})",
                ic.st,
                ic.x,
                ic.y,
                ex,
                ey
            );
        }
    }
    #[test]
    fn pick_icons_fly_in_like_1514() {
        // btn1501 spawn: icons at (_x:xstart=curhotkey rel1533 x, _y:puty0), targets putx/puty0-32;
        // 1514 enterFrame: rise 6.5/frame while puty<=y, then x += 0.2*(putx-x).
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            ..Default::default()
        });
        sim.save.sk[3] = 1.0;
        sim.save.sk[4] = 1.0;
        sim.cursor_x = 72.0;
        sim.cursor_y = 161.0; // digit1 center abs
        sim.key_pick_digit(1);
        assert_eq!(sim.pick_icons.len(), 3);
        let xstart = 72.0 + 86.15;
        let puty0 = (161.0 - 32.0 - 29.35) - 2.0;
        let ic0 = sim.pick_icons[0].clone();
        assert!((ic0.x - xstart).abs() < 1e-9 && (ic0.y - puty0).abs() < 1e-9);
        assert!((ic0.putx - xstart).abs() < 1e-9 && (ic0.puty - (puty0 - 32.0)).abs() < 1e-9);
        assert!((sim.pick_icons[1].putx - (xstart + 36.0)).abs() < 1e-9);
        assert!((sim.pick_icons[2].putx - (xstart + 72.0)).abs() < 1e-9);
        // rise: 5 ticks * 6.5 = 32.5 > 32 -> overshoot below puty, then ease begins
        for _ in 0..5 {
            sim.tick();
        }
        assert!(
            sim.pick_icons[0].y < puty0 - 32.0,
            "overshoots target by 0.5 like SWF (6.5 steps)"
        );
        assert!(
            (sim.pick_icons[0].x - xstart).abs() < 1e-9,
            "no x ease while rising"
        );
        let y_after = sim.pick_icons[0].y;
        let x_before = sim.pick_icons[1].x;
        sim.tick();
        // icon1: still rising at tick6 (y from puty0-32.5... puty<=y now false since y<puty-32? puty=puty0-32, y=puty0-32.5 < puty -> ease branch: x moves 20% toward putx]
        assert!(
            (sim.pick_icons[0].y - y_after).abs() < 1e-9,
            "y stops once below puty"
        );
        assert!(sim.pick_icons[1].x > x_before, "x eases toward putx");
        // settle: x converges to putx
        for _ in 0..60 {
            sim.tick();
        }
        assert!((sim.pick_icons[2].x - sim.pick_icons[2].putx).abs() < 0.01);
        // assign clears icons
        sim.key_assign(2);
        assert!(sim.pick_icons.is_empty() && !sim.now_picking);
    }
    #[test]
    fn key_pick_freezes_cursor_and_assign_works() {
        // 1533 enterFrame: curhotkey follows mouse only while !nowpicking; btn1501 rollOver sets
        // frame to hovered digit's st. Picking freezes both at click state.
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            ..Default::default()
        });
        sim.cursor_x = 300.0;
        sim.cursor_y = 200.0;
        sim.save.keyconfig[1] = 7.0; // digit2 configured st7
        sim.key_pick_digit(2);
        assert!(sim.now_picking);
        assert_eq!(sim.pick_cursor, (300.0, 168.0));
        assert_eq!(sim.pick_cursor_st, 7);
        // assign st9 (sk17) writes config + skno, clears picking (btn1513)
        sim.key_assign(9);
        assert!(!sim.now_picking);
        assert_eq!(sim.save.keyconfig[1], 9.0);
        assert_eq!(sim.save.keyconfigskno[1], "17");
        // choices: plain always first, then owned skills in st order
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            ..Default::default()
        });
        sim.save.sk[25] = 1.0;
        sim.save.sk[3] = 1.0;
        let ch = sim.hotkey_choices();
        assert_eq!(ch[0].0, 1);
        assert_eq!(ch[1].0, 2);
        assert_eq!(ch[2].0, 14);
        assert_eq!(ch.len(), 3);
    }
    #[test]
    fn generated_tables_match_swf_exact_values() {
        // Locks values the old generator silently 1-sig-fig rounded (:.0 general format).
        // Source: frame_1/DoAction.as weaponlist/levellist assignments.
        let w3 = &WEAPONS[2];
        assert_eq!(w3.cost, 1800.0);
        assert_eq!(w3.req_s, 280000.0);
        assert_eq!(WEAPONS[44].cost, 28000000.0);
        assert_eq!(WEAPONS[44].req_s, 7280000000.0);
        assert_eq!(WEAPONS[45].cost, 33000000.0);
        assert_eq!(WEAPONS[47].cost, 64000000.0);
        assert_eq!(WEAPONS[47].req_s, 7280000000.0);
        assert_eq!(WEAPONS[3].cost, 3400.0);
        assert_eq!(WEAPONS[3].req_s, 400000.0);
        // mission gs/req_gp exact (were 1-sig-fig: e.g. 95000000 -> 1e8)
        let m35 = MISSIONS.iter().find(|m| m.key == "35").unwrap();
        assert_eq!(m35.gs, 95000000.0);
        assert_eq!(m35.req_gp, 400.0);
        let m80 = MISSIONS.iter().find(|m| m.key == "80").unwrap();
        assert_eq!(m80.gs, 6500000000.0); // SWF m80gs exact (was rounded to 6e9)
        assert_eq!(m80.a.hp, 16000000.0);
        // spawn slots were exact (repr formatting) - spot lock odds with drought math
        let m1 = MISSIONS.iter().find(|m| m.key == "1").unwrap();
        assert_eq!(m1.a.odds, 995.0);
        assert_eq!(m1.a.link, "greensnail");
        assert_eq!(MISSIONS.len(), 91);
        assert_eq!(WEAPONS.len(), 51);
        assert_eq!(crate::data_generated::BADGES.len(), 91);
    }
    #[test]
    fn soak_long_combat_stays_finite() {
        // Bounded soak (cont640): 18000 ticks of mission 30 with charged
        // shots + hotkey cycling; state must stay finite, kills accrue,
        // collections stay bounded. No panics/drift/growth.
        let mut sk = [0.0; 26];
        sk[1] = 15.0;
        sk[16] = 20.0;
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            level: 100.0,
            yourbow: 40.0,
            watk: 30.0,
            sk,
            ..Default::default()
        });
        sim.start_mission("30");
        let mut kills0 = sim.save.alltotalkills;
        for t in 0..18000 {
            if t % 90 == 0 {
                sim.press_fire();
            }
            if t % 90 == 45 {
                // Lead the target and aim above its feet: arrows arc under gravity.
                let (ax, ay) = sim
                    .monsters
                    .first()
                    .map(|m| (m.x - m.xvel * 25.0, m.y - 55.0))
                    .unwrap_or((500.0, 150.0));
                sim.release_fire(ax, ay);
            }
            if t % 300 == 0 {
                sim.select_hotkey(1 + (t / 300) % 6);
            }
            sim.tick();
            if t % 6000 == 5999 {
                assert!(sim.save.alltotalkills >= kills0);
                kills0 = sim.save.alltotalkills;
                assert!(
                    sim.points.is_finite() && sim.mpout.is_finite() && sim.bowpower.is_finite()
                );
                assert!(
                    sim.monsters.len() < 200 && sim.arrows.len() < 500 && sim.dmgnums.len() < 500,
                    "collections bounded: m={} a={} d={}",
                    sim.monsters.len(),
                    sim.arrows.len(),
                    sim.dmgnums.len()
                );
            }
        }
        assert!(
            sim.save.alltotalkills > 0.0,
            "soak must actually kill things"
        );
    }
    #[test]
    fn j_press_decrements_below_zero_like_swf() {
        // btn1443 keyPress J: mlast-- unconditional; arrowcounter2 white only
        // from the exact-zero press, latched per mission (cont620).
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            ..Default::default()
        });
        sim.mlast = 2.0;
        sim.press_j();
        assert_eq!(sim.mlast, 1.0);
        assert!(!sim.mlast_white);
        sim.press_j();
        assert_eq!(sim.mlast, 0.0);
        assert!(sim.mlast_white);
        sim.press_j();
        assert_eq!(sim.mlast, -1.0, "SWF has no clamp");
        assert!(sim.mlast_white, "latch persists within mission");
        sim.press_j();
        assert_eq!(sim.mlast, -2.0);
        sim.start_mission("1");
        assert!(
            !sim.mlast_white,
            "field reloads green next mission even though mlast<0"
        );
        assert_eq!(
            sim.mlast, -2.0,
            "mlast itself never resets (boot-only init)"
        );
    }
    #[test]
    fn shot_path_atan_quirk_and_falsealarm_branches() {
        // SWF btn1443 release: angle = atan(dy/dx) (NOT atan2) - aiming left (dx<0) still fires
        // right (cos(atan)>=0); dx==0 -> +-pi/2. Gate: bowpower>=5 && !falsealarm fires;
        // bowpower<5 && !falsealarm resets combo+bowpower; falsealarm blocks and PERSISTS bowpower.
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            level: 10.0,
            ..Default::default()
        });
        sim.start_mission("1");
        sim.bowpower = 20.0;
        sim.release_fire(10.0, 232.0); // dx=-22, dy=0 -> atan(0)=0 -> fires right at rot 0
        assert_eq!(sim.arrows.len(), 1);
        assert!(
            sim.arrows[0].xvel > 0.0,
            "left aim still fires right (atan quirk)"
        );
        assert!(sim.save.badge("78"), "mx<18 badge78");
        // straight up: dx=0, dy<0 -> angle -pi/2, xvel~0, yvel=-bowpower
        sim.bowpower = 20.0;
        sim.release_fire(HUNTER_X, 100.0);
        assert_eq!(sim.arrows.len(), 2);
        let a = &sim.arrows[1];
        assert!(
            a.xvel.abs() < 1e-9 && (a.yvel + 20.0).abs() < 1e-9,
            "up shot vel=({},{})",
            a.xvel,
            a.yvel
        );
        // bowpower<5 && !falsealarm: combo reset + bowpower=0, no arrow
        sim.bowpower = 3.0;
        sim.combotime = 40.0;
        let n = sim.arrows.len();
        sim.release_fire(400.0, 150.0);
        assert_eq!(sim.arrows.len(), n);
        assert_eq!(sim.bowpower, 0.0);
        assert_eq!(sim.combotime, 0.0);
        // falsealarm && bowpower>=5: nothing fires, bowpower persists
        sim.bowpower = 20.0;
        sim.falsealarm = true;
        sim.release_fire(400.0, 150.0);
        assert_eq!(sim.arrows.len(), n);
        assert_eq!(sim.bowpower, 20.0);
        // falsealarm && bowpower<5: else-if gate fails -> bowpower persists too
        sim.bowpower = 3.0;
        sim.release_fire(400.0, 150.0);
        assert_eq!(sim.bowpower, 3.0);
        // press with falsealarm: consumed, bowpower NOT reset to 1 (btn1443 press)
        sim.press_fire();
        assert!(!sim.falsealarm);
        assert_eq!(sim.bowpower, 3.0);
        // press without falsealarm: bowpower=1
        sim.press_fire();
        assert_eq!(sim.bowpower, 1.0);
    }
    #[test]
    fn levelup_hotkey_indecisive_semantics() {
        // SWF levelup(): level++, mp+=3+ascents*0.4, mprecov+=0.004+(ascents*50+level)/50000,
        // dex+=5, damage=dex*watk/20 UNROUNDED, skillpoints+=3, exptotal-=exptnl(recomputed).
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            ..Default::default()
        });
        // set post-construction: Sim::new recomputes dex from level (menu recompute), SWF dex is stateful
        sim.save.level = 99.0;
        sim.save.ascents = 2.0;
        sim.save.dex = 100.0;
        sim.save.watk = 33.0;
        sim.save.mp = 20.0;
        sim.save.mprecov = 0.12;
        sim.save.skillpoints = 5.0;
        sim.save.exptotal = 1000.0;
        sim.save.exptnl = 100.0;
        sim.levelup();
        let s = &sim.save;
        assert_eq!(s.level, 100.0);
        assert!((s.mp - (20.0 + 3.0 + 2.0 * 0.4)).abs() < 1e-9);
        assert!((s.mprecov - (0.12 + 0.004 + (100.0 + 100.0) / 50000.0)).abs() < 1e-9);
        assert_eq!(s.dex, 105.0);
        assert!(
            (s.damage - 105.0 * 33.0 / 20.0).abs() < 1e-9,
            "damage unrounded in SWF levelup"
        );
        assert_eq!(s.skillpoints, 8.0);
        assert_eq!(s.exptotal, 900.0);
        assert_eq!(s.exptnl, as_round(100.0 * 101.0 * 102.0 / 2.0));
        assert!(s.badge("81") && s.badge("82"), "ranksp all zero at lvl100");
        // hotkey: bowpower>5 && oops -> falsealarm; wantshot pending until affordable
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            oops: true,
            level: 10.0,
            ..Default::default()
        });
        sim.start_mission("1"); // pending-shot activation runs in tick_combat
        sim.save.keyconfig = [8.0, 1.0, 1.0, 1.0, 1.0, 1.0];
        sim.save.keyconfigskno = [
            "15".into(),
            "00".into(),
            "00".into(),
            "00".into(),
            "00".into(),
            "00".into(),
        ];
        sim.save.sk[15] = 10.0;
        sim.mpout = 10.0; // sk15mp=25 > mpout: pending, shottype unchanged
        sim.bowpower = 6.0;
        sim.select_hotkey(1);
        assert!(sim.falsealarm);
        assert_eq!(sim.wantshot, 8);
        assert_eq!(sim.shottype, 1);
        sim.falsealarm = false;
        // regen MP -> pending activates in tick (cost<=mpout)
        sim.mpout = 25.0;
        sim.tick();
        assert_eq!(sim.shottype, 8);
        assert_eq!(sim.wantshot, 0);
        // indecisive: mission-number comparisons at start (badges 73/74) + bow buy (72)
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            ..Default::default()
        });
        sim.set_indecisive_mission(50.0);
        sim.start_mission("30");
        assert!(sim.save.badge("73"));
        assert!(!sim.save.badge("74"));
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            ..Default::default()
        });
        sim.set_indecisive_mission(30.0);
        sim.start_mission("50");
        assert!(sim.save.badge("74"));
    }
    #[test]
    fn options_reentry_clears_picking() {
        // cont672 gate: 1533 exists only on main frame 6; re-entering Options
        // reloads it (nowpicking=false, chosendigit=0, pick icons gone).
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            ..Default::default()
        });
        sim.cursor_x = 70.0;
        sim.cursor_y = 160.0;
        sim.key_pick_digit(1);
        assert!(sim.now_picking && !sim.pick_icons.is_empty());
        sim.enter_options_view();
        assert!(!sim.now_picking && sim.pick_icons.is_empty() && sim.chosen_digit == 0);
        sim.key_pick_digit(2); // picking usable again after re-entry
        assert!(sim.now_picking && sim.chosen_digit == 2);
    }
    #[test]
    fn hotkey_select_is_combat_only() {
        // cont670 gate: btn1443 exists only on the combat frame, so q/w/e/a/s/d
        // in menu must not arm wantshot/falsealarm (they would leak into combat:
        // falsealarm suppresses the first press's bowpower=1 init).
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            oops: true,
            ..Default::default()
        });
        sim.save.keyconfig = [8.0, 1.0, 1.0, 1.0, 1.0, 1.0];
        sim.save.keyconfigskno = [
            "15".into(),
            "00".into(),
            "00".into(),
            "00".into(),
            "00".into(),
            "00".into(),
        ];
        sim.bowpower = 6.0;
        sim.select_hotkey(1);
        assert_eq!(sim.wantshot, 0, "menu hotkey must not arm wantshot");
        assert!(!sim.falsealarm, "menu hotkey must not set falsealarm");
        sim.start_mission("1");
        sim.select_hotkey(1);
        assert_eq!(sim.wantshot, 8, "combat hotkey arms wantshot");
    }
    #[test]
    fn ascension_guilt_and_normal_paths_match_swf() {
        // btn1646 guilt: bonuses OVERWRITE (pend bases 16, bonuspoint 200), badgex3 iff secondchance,
        // secondchance+nagme cleared. Normal: bonuses ADD pend (bases 1, bonuspoint min(5+ascents,20)).
        // Both: skillpoints=spbonus*3, full char reset, ascents++, expmnulti from bonuses.
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            level: 160.0,
            ascents: 3.0,
            skillmax: 9.0,
            expbonus: 4.0,
            mesobonus: 2.0,
            spbonus: 5.0,
            dexbonus: 1.0,
            secondchance: true,
            nagme: true,
            alltotalmissions: 500.0,
            curmissions: 490.0,
            ..Default::default()
        });
        sim.enter_ascend_nag();
        assert_eq!(sim.nag_page, 1);
        sim.nag_next();
        sim.nag_next();
        sim.nag_next();
        assert_eq!(sim.nag_page, 4);
        sim.nag_next();
        assert_eq!(sim.nag_page, 4, "page cap 4 (btn1634)");
        sim.nag_prev();
        assert_eq!(
            sim.nag_page, 4,
            "prev disabled on page4 (btn1633 gate page<4)"
        );
        // No x3 -> nagNum 3, still on nag page
        assert!(!sim.nag_no());
        assert!(!sim.nag_no());
        assert!(!sim.nag_no());
        assert_eq!(sim.nag_num, 3);
        assert_eq!(sim.nag_text(), "I think you misclicked there.");
        // Yes (guilt): bonus 200, pend bases 16
        sim.nag_yes();
        assert!(sim.ascend_guilt);
        assert_eq!(sim.bonus_point, 200.0);
        assert_eq!(sim.pend, [16.0; 5]);
        // spend all 200 on idx0 (exp)
        for _ in 0..200 {
            sim.ascend_alloc(0);
        }
        assert_eq!(sim.bonus_point, 0.0);
        assert_eq!(sim.pend[0], 216.0);
        assert!(sim.ascend_confirm());
        // guilt overwrite: expbonus = pendexp(216), others = 16 bases
        assert_eq!(sim.save.expbonus, 216.0);
        assert_eq!(sim.save.mesobonus, 16.0);
        assert_eq!(sim.save.skillmax, 16.0);
        assert_eq!(sim.save.spbonus, 16.0);
        assert_eq!(sim.save.dexbonus, 16.0);
        assert!(sim.save.badgx[2], "secondchance guilt -> badgex3");
        assert!(!sim.save.secondchance && !sim.save.nagme && !sim.ascend_guilt);
        assert_eq!(sim.save.skillpoints, 48.0);
        assert_eq!(sim.save.dex, 5.0 + 16.0 * 5.0);
        assert_eq!(sim.save.ascents, 4.0);
        assert_eq!(sim.save.level, 1.0);
        assert!(sim.save.badge("66"), "level was 160 at confirm");
        assert!(sim.save.badge("67") && sim.save.badge("68") && sim.save.badge("69"));
        assert!(!sim.save.badge("70"), "speed==10 is not <10");
    }
    #[test]
    fn economy_paths_match_swf_buttons() {
        // bow: cost=round(wc - curc*0.95), gates bid>yourbow && totalscore>=req; badges23-26 at bid45
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            mesos: 100_000_000.0,
            totalscore: 1e12,
            yourbow: 44.0,
            bowsbought: 0.0,
            ..Default::default()
        });
        let c = sim.bow_cost(45).unwrap();
        assert_eq!(c, as_round(WEAPONS[44].cost - WEAPONS[43].cost * 0.95));
        assert!(sim.buy_bow(45));
        assert!(!sim.save.badge("23")); // bowsbought was 0, not 43
        assert!(sim.save.badge("24") && sim.save.badge("25") && sim.save.badge("26"));
        assert_eq!(sim.save.yourbow, 45.0);
        assert_eq!(sim.save.bowsbought, 1.0);
        assert!(sim.bow_cost(45).is_none(), "owned bow not buyable");
        // score gate: totalscore < req -> None
        let sim2 = Sim::new(Save {
            lastver: 122.0,
            totalscore: 0.0,
            yourbow: 1.0,
            ..Default::default()
        });
        assert!(sim2.bow_cost(3).is_none());
        // sp reset: cost = spresets*level*4200; full reset semantics (btn1541)
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            level: 10.0,
            mesos: 1e9,
            spresets: 2.0,
            watk: 50.0,
            dex: 20.0,
            ..Default::default()
        });
        sim.save.sk[16] = 13.0;
        sim.save.sk[3] = 5.0;
        sim.save.bowwindup = 1.3;
        sim.save.mprecov = 9.0;
        sim.save.watk = 50.0; // includes +13 from sk16
        sim.save.skillpoints = 3.0;
        assert_eq!(sim.sp_reset_cost(), 2.0 * 10.0 * 4200.0);
        assert!(sim.buy_sp_reset());
        assert_eq!(sim.save.sk[16], 0.0);
        assert_eq!(sim.save.sk[3], 0.0);
        assert_eq!(sim.save.watk, 37.0); // 50 - sk16(13)
        assert_eq!(sim.save.skillpoints, (10.0 - 1.0) * 3.0);
        assert_eq!(sim.save.spresets, 3.0);
        assert!((sim.save.bowwindup - 0.6).abs() < 1e-9);
        assert!(sim.save.mprecov < 1.0 && sim.save.mprecov > 0.12);
        assert!(sim.sp_reset_done);
        // fortune: cost 1, bands + effects (btn1546); deterministic via rng sequence is hard,
        // so verify cost/gates only here; band texts locked by render constants
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            mesos: 0.0,
            ..Default::default()
        });
        assert_eq!(sim.fortune_cost(), 1.0);
        assert!(sim.buy_fortune().is_none());
        // score-type: 9,999,999 only when canzakum && !dynascoretype && ascents>0 (1553 load)
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            mesos: 20_000_000.0,
            canzakum: true,
            ascents: 1.0,
            ..Default::default()
        });
        assert_eq!(sim.score_type_cost(), 9_999_999.0);
        assert!(sim.buy_score_type());
        assert!(sim.save.dynascoretype);
        assert_eq!(sim.score_type_cost(), 1.0); // already owned -> fortune price branch
                                                // total stats 1234 (btn1561)
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            mesos: 1234.0,
            ..Default::default()
        });
        assert!(sim.buy_total_stats());
        assert_eq!(sim.save.mesos, 0.0);
        assert!(!sim.buy_total_stats());
        // zakum unlock gated on badluck (btn1557/1558)
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            ..Default::default()
        });
        assert!(!sim.unlock_zakum());
        sim.badluck = true;
        assert!(sim.unlock_zakum());
        assert!(sim.save.canzakum && !sim.badluck);
        assert_eq!(sim.save.missionid, "80");
    }
    #[test]
    fn sk24_shift_spends_one_only() {
        // SWF btn1330: no spendingsp/shift logic - Always 1 per click even with Shift held.
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            level: 200.0,
            skillpoints: 20.0,
            ..Default::default()
        });
        assert!(sim.spend_skill(24, true));
        assert_eq!(sim.save.sk(24), 1.0);
        assert_eq!(sim.save.skillpoints, 19.0);
        assert_eq!(sim.save.rank6sp, 1.0);
        // normal skill still shift-spends 5
        assert!(sim.spend_skill(1, true));
        assert_eq!(sim.save.sk(1), 5.0);
        assert_eq!(sim.save.skillpoints, 14.0);
    }
    #[test]
    fn skill_tables_match_swf_spend_scripts() {
        // spot-lock every derived formula extracted from btns 1243..1330 assignments
        let mut s = Save {
            lastver: 122.0,
            ..Default::default()
        };
        for v in s.sk.iter_mut().skip(1).take(25) {
            *v = 7.0;
        }
        s.sk[1] = 7.0;
        assert_eq!(s.sk_damage(3), 7.0 * 16.0 + 115.0);
        assert_eq!(s.sk_damage(4), 7.0 * 6.0 + 55.0);
        assert_eq!(s.sk_damage(9), 7.0 * 4.0 + 60.0);
        assert_eq!(s.sk_damage(10), 7.0 * 4.0 + 20.0);
        assert_eq!(s.sk_damage(12), 7.0 * 12.0 + 150.0);
        assert_eq!(s.sk_damage(13), 7.0 * 2.0 + 40.0);
        assert_eq!(s.sk_damage(15), 200.0);
        assert_eq!(s.sk_damage(17), 350.0);
        assert_eq!(s.sk_damage(18), 7.0 * 2.0 + 40.0);
        assert_eq!(s.sk_damage(19), 7.0 * 13.0 + 60.0);
        assert_eq!(s.sk_damage(20), 7.0 * 10.0 + 100.0);
        assert_eq!(s.sk_damage(22), 7.0 * 8.0 + 40.0);
        assert_eq!(s.sk_damage(25), 7.0 * 2.0 + 25.0);
        assert_eq!(s.sk_mp(3), 11.0);
        assert_eq!(s.sk_mp(4), 13.0);
        assert_eq!(s.sk_mp(9), 14.0); // round(7/2)=4 (AS2 .5 up) +10
        assert_eq!(s.sk_mp(12), 17.0);
        assert_eq!(s.sk_mp(13), 19.0);
        assert_eq!(s.sk_mp(15), 25.0);
        assert_eq!(s.sk_mp(17), 40.0);
        assert_eq!(s.sk_mp(18), 27.0);
        assert_eq!(s.sk_mp(19), 32.0);
        assert_eq!(s.sk_mp(20), 22.0);
        assert_eq!(s.sk_mp(22), 26.0); // round(10.5)=11 +15
        assert_eq!(s.sk_mp(25), 54.0);
        assert_eq!(s.sk_arrows(6), 14.0);
        assert_eq!(s.sk_arrows(18), 5.0); // ceil(7/6+3)=ceil(4.166)=5
        assert_eq!(s.sk_kb(15), 25.0);
        assert_eq!(s.sk_kb(17), 45.0);
        assert_eq!(s.sk25perf(), 35.0); // 20+round(15.05)=35
                                        // maxes/prereqs
        s.skillmax = 5.0;
        assert_eq!(s.skill_max(3), 15.0);
        assert_eq!(s.skill_max(15), 20.0); // flat, no skillmax
        assert_eq!(s.skill_max(17), 30.0);
        assert_eq!(s.skill_max(1), 15.0);
        s.skillmax = 0.0;
        s.sk[6] = 9.0;
        s.sk[8] = 0.0;
        assert!(!s.skill_prereq_met(8));
        s.sk[6] = 10.0;
        assert!(s.skill_prereq_met(8));
        s.sk[9] = 19.0;
        assert!(!s.skill_prereq_met(19));
        s.sk[9] = 20.0;
        assert!(s.skill_prereq_met(19));
        s.sk[7] = 19.0;
        s.skillmax = 0.0;
        assert!(!s.skill_prereq_met(21)); // requires == 20+skillmax exactly
        s.sk[7] = 20.0;
        assert!(s.skill_prereq_met(21));
    }
    #[test]
    fn grader_gp_improvement_delta_and_fail_paths() {
        // SWF grader (1190_9 load): first clear adds gp_of(grade); improvement adds delta only
        // (and only when delta>0 is totalgp credited... verbatim: totalgp += new; totalgp -= old
        // unconditionally inside the improvement branch; gpinfo2 shows +(delta) iff delta>0).
        // Non-improving replay changes nothing. Fail: grade 0, no gp/score record, meso w/ repel=30.
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            gradess: 1000.0,
            level: 10.0,
            ..Default::default()
        });
        sim.mission = MISSIONS.first().copied();
        sim.save.missionid = "1".into();
        sim.save.mhit = 10.0;
        sim.save.mmiss = 0.0; // accuracy 100
        sim.mstart = 450.0;
        sim.mend = 125.0;
        sim.mnow = 450.0; // repel 100
        sim.points = 100.0; // totalscore = round(100*100*100*0.001)=1000 -> grade1 (gs=1000)
        sim.finish_mission(false);
        let r = sim.results.clone().unwrap();
        assert_eq!(r.grade, 1);
        assert_eq!(r.gp_earned, 15.0);
        assert_eq!(sim.save.totalgp, 15.0);
        assert_eq!(sim.save.totalscore, 1000.0);
        // replay with lower score (grade7: totalscore 100 < gs*0.36): not > prev -> no changes
        sim.phase = Phase::Combat;
        sim.save.mhit = 10.0;
        sim.save.mmiss = 0.0;
        sim.points = 10.0; // totalscore 100
        sim.finish_mission(false);
        let r2 = sim.results.clone().unwrap();
        assert_eq!(r2.grade, 7);
        assert_eq!(r2.gp_earned, 0.0);
        assert_eq!(sim.save.totalgp, 15.0);
        assert_eq!(sim.save.totalscore, 1000.0);
        assert_eq!(sim.save.missionscore.get("1"), Some(&1000.0));
        // improvement to grade2 (totalscore 1200 >= 1000*0.95=950, <1000? no: >=1000 -> grade1 again;
        // use gs bump: set gradess=1300 -> grade2 at 1200 (950*1.3=1235? 1300*0.95=1235 >1200 -> grade3)
        sim.phase = Phase::Combat;
        sim.save.gradess = 1300.0;
        sim.save.mhit = 10.0;
        sim.save.mmiss = 0.0;
        sim.points = 120.0; // totalscore 1200 > prev 1000 -> improvement branch; grade: 1300*0.9=1170<=1200 -> grade3 (12gp) vs prev grade1 (15gp): delta -3
        sim.finish_mission(false);
        let r3 = sim.results.clone().unwrap();
        assert_eq!(r3.grade, 3);
        // SWF: totalgp -= old(15) then += new(12) unconditionally -> 15-15+12=12; gp_earned reported = delta = -3 (display gated >0 elsewhere)
        assert_eq!(sim.save.totalgp, 12.0);
        assert_eq!(r3.gp_earned, -3.0);
        assert_eq!(sim.save.totalscore, 1200.0);
        // fail path: gradesf -> grade 0, no score/gp write, losses++
        sim.phase = Phase::Combat;
        sim.save.gradesf = true;
        sim.save.mhit = 10.0;
        sim.save.mmiss = 0.0;
        sim.points = 50.0;
        let losses0 = sim.save.alltotallosses;
        sim.finish_mission(true);
        let r4 = sim.results.unwrap();
        assert!(r4.failed);
        assert_eq!(r4.grade, 0);
        assert_eq!(sim.save.alltotallosses, losses0 + 1.0);
        assert_eq!(sim.save.totalgp, 12.0);
        assert_eq!(sim.save.missionscore.get("1"), Some(&1200.0));
    }
    #[test]
    fn grader_edges_zero_shots_repel_floor() {
        // 0 shots: mshots 0->1, accuracy 0; repel raw <50 floored to 50 for meso; totalscore uses raw repel
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            gradess: 10000.0,
            ..Default::default()
        });
        sim.mission = MISSIONS.first().copied();
        sim.save.missionid = "1".into();
        sim.save.mhit = 0.0;
        sim.save.mmiss = 0.0;
        sim.points = 500.0;
        sim.mnow = 200.0;
        sim.mstart = 450.0;
        sim.mend = 125.0;
        sim.finish_mission(false);
        let r = sim.results.unwrap();
        assert_eq!(r.accuracy, 0.0);
        // repel raw = round(1000*(200-125)/325)*0.1 = round(230.76)*0.1 = 23.1
        assert!(
            (r.repel_raw - 23.1).abs() < 0.01,
            "repel_raw={}",
            r.repel_raw
        );
        assert_eq!(r.totalscore, 0.0); // accuracy 0 -> score 0 regardless of repel
        assert_eq!(r.grade, 7);
    }
    #[test]
    fn grader_failed_zeroes_grade_and_texts() {
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            gradess: 100.0,
            ..Default::default()
        });
        sim.mission = MISSIONS.first().copied();
        sim.save.missionid = "1".into();
        sim.save.gradesf = true;
        sim.save.mhit = 10.0;
        sim.points = 1000.0;
        sim.mnow = 450.0;
        sim.mstart = 450.0;
        sim.mend = 125.0;
        sim.finish_mission(false);
        let r = sim.results.unwrap();
        assert_eq!(r.grade, 0);
        assert!(r.failed);
    }
    #[test]
    fn quit_counters_unclamped_like_swf() {
        // Oven load ++quits, grader load --quits: a normal finish nets 0.
        // Shift+P: --losses ++quits, then grader --quits ++losses (gradesf): nets +1 quit, losses unchanged.
        // No SWF clamp exists; at losses=0 the old max(0) clamp wrongly netted +1 loss (cont573).
        let mut sim = Sim::new(Save::default());
        sim.start_mission("1");
        sim.quit_to_results();
        assert_eq!(sim.save.alltotallosses, 0.0);
        assert_eq!(sim.save.alltotalquits, 1.0);
        // Direct grader edge: quits may go negative exactly as AS2 -- does (corrupt-save parity).
        let mut sim2 = Sim::new(Save {
            lastver: 122.0,
            ..Default::default()
        });
        sim2.mission = MISSIONS.first().copied();
        sim2.save.missionid = "1".into();
        sim2.finish_mission(false);
        assert_eq!(sim2.save.alltotalquits, -1.0);
    }
    #[test]
    fn damage_extremes_match_scripts() {
        // sk16>0: mind = round((sk16*1.5+60)*maxd/100); sk01 path: round((sk01*10/3+10)*maxd/100)
        // Sim::new recomputes stats (frame2): level200 -> dex1000; sk16=20 -> watk40, damage2000
        let sim = Sim::new(Save {
            lastver: 122.0,
            level: 200.0,
            sk: {
                let mut a = [0.0; 26];
                a[16] = 20.0;
                a[1] = 15.0;
                a
            },
            ..Default::default()
        });
        assert_eq!(sim.max_damage(), 2000.0);
        assert_eq!(sim.min_damage(), 1800.0); // round(2000*(20*1.5+60)/100)
        let sim2 = Sim::new(Save {
            lastver: 122.0,
            level: 200.0,
            sk: {
                let mut a = [0.0; 26];
                a[1] = 15.0;
                a
            },
            ..Default::default()
        });
        // sk01=15: round(1000*(15*10/3+10)/100) = round(1000*60/100)=600
        assert_eq!(sim2.min_damage(), 600.0);
        assert_eq!(sim2.max_damage(), 1000.0);
    }
    #[test]
    fn spawn_drought_overflow_still_spawns() {
        // drought grows unboundedly in SWF (0.05/tick); thresh = odds - drought goes negative -> chaos(0..1000) >= thresh always
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            level: 10.0,
            ..Default::default()
        });
        sim.start_mission("1");
        sim.spawndrought = 1.0e9;
        let before = sim.monsters.len();
        sim.try_spawn();
        assert_eq!(sim.monsters.len(), before + 1);
        assert!(sim.spawndrought.is_finite());
    }
    #[test]
    fn ascendance_scaling_matches_btn1565() {
        // btn1565 reads data.ascends (typo key, never written by shipped SWF):
        // fresh saves -> undefined -> NaN scaling (literal parity, cont357).
        let mut sk = [0.0; 26];
        sk[24] = 11.0;
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            level: 200.0,
            mesos: 200_000_000.0,
            ascents: 8.0,
            sk,
            ascends: None,
            ..Default::default()
        });
        sim.start_ascendance();
        assert_eq!(sim.phase, Phase::Combat);
        assert!(
            sim.spawna.hp.is_nan() && sim.spawnb.kb.is_nan(),
            "fresh save: ascends undefined -> NaN scaling"
        );
        // legacy save carrying ascends scales by the stale value, as in Flash
        let mut sk = [0.0; 26];
        sk[24] = 11.0;
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            level: 200.0,
            mesos: 200_000_000.0,
            ascents: 8.0,
            sk,
            ascends: Some(8.0),
            ..Default::default()
        });
        sim.start_ascendance();
        assert_eq!(sim.spawna.hp, 42424242.0 * 2.0); // round(42424242*(1+8/8))
        assert_eq!(sim.spawnb.kb, 3.0); // round(1*(1+8/5)) = round(2.6)
    }
    #[test]
    fn nan_x1_boss_removed_at_hurt_end_mission_never_ends() {
        // Literal SWF semantics (cont357): fresh-save X1 boss has NaN hp/kb.
        // First damaging hit: hp<=pain false (NaN), points awarded; at hurt end
        // hp>0 false -> clip removed (no monsterdeath). bossfight stays true
        // (hp<=0 never true for NaN) -> mission never auto-finishes; quit works.
        let mut sk = [0.0; 26];
        sk[24] = 11.0;
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            level: 200.0,
            mesos: 200_000_000.0,
            sk,
            ascends: None,
            ..Default::default()
        });
        sim.start_ascendance();
        assert!(sim.bossfight);
        let aim = |sim: &Sim| -> (f64, f64) {
            let b = sim
                .monsters
                .iter()
                .find(|m| m.bossres.is_some())
                .expect("boss present");
            (b.x + 27.0 * b.scale, b.y + 0.0 * b.scale)
        };
        // burn bossres 5->1 (resisted hits), then damaging hit
        for _ in 0..5 {
            let (ax, ay) = aim(&sim);
            let mut a = mk_arrow(ax, ay, 0.0);
            a.st = 1;
            sim.arrows.push(a);
            sim.resolve_hits();
        }
        assert!(sim.boss_present(), "boss still present after resisted hits");
        for _ in 0..40 {
            sim.tick();
        }
        assert!(
            !sim.boss_present(),
            "NaN boss removed at hurt end after damaging hit"
        );
        assert!(
            sim.bossfight,
            "bossfight stuck true: NaN hp never <= 0 (SWF literal)"
        );
        assert_eq!(
            sim.phase,
            Phase::Combat,
            "mission never auto-finishes on NaN boss"
        );
        sim.quit_to_results();
        assert_eq!(sim.phase, Phase::Results);
        assert_eq!(sim.results.unwrap().grade, 0, "quit gradesf -> grade 0");
    }
    #[test]
    fn badge_pagination_gates_match_btn1590() {
        // btn1590: next iff offset < badgepages && highbadge > 7; badgepages=floor((high-1)/7) (==0 -> ++)
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            ..Default::default()
        });
        assert_eq!(sim.badge_pages(), -1); // high=0: floor(-1/7)=-1, no increment (only ==0 increments)
        sim.page_badges(1);
        assert_eq!(sim.save.badgepageoffset, 0.0);
        for k in 1..=7 {
            sim.save.set_badge(&k.to_string());
        }
        assert_eq!(sim.badge_high(), 7);
        assert_eq!(sim.badge_pages(), 1); // floor(6/7)=0 -> ++ -> 1
        sim.page_badges(1); // highbadge==7 not >7: dead
        assert_eq!(sim.save.badgepageoffset, 0.0);
        sim.save.set_badge("8");
        assert_eq!(sim.badge_pages(), 1);
        sim.page_badges(1); // offset0 <1 && high8>7: advance
        assert_eq!(sim.save.badgepageoffset, 1.0);
        sim.page_badges(1); // offset1 <1 false: stop
        assert_eq!(sim.save.badgepageoffset, 1.0);
        sim.page_badges(-1);
        assert_eq!(sim.save.badgepageoffset, 0.0);
        sim.page_badges(-1); // prev gate offset>0
        assert_eq!(sim.save.badgepageoffset, 0.0);
    }
    #[test]
    fn sbadge_pagination_next_always_dead() {
        // btn1612: highbadge over badgex1..4 max 4, gate >7 unreachable; prev works from any offset
        let mut sim = Sim::new(Save {
            lastver: 122.0,
            ..Default::default()
        });
        sim.save.badgx = [true, true, true, true];
        assert_eq!(sim.sbadge_high(), 4);
        assert_eq!(sim.sbadge_pages(), 1); // floor(3/7)=0 -> SWF ++ bump (cont464)
        sim.page_sbadges(1);
        assert_eq!(sim.save.sbadgepageoffset, 0.0);
        sim.save.sbadgepageoffset = 2.0;
        sim.page_sbadges(-1);
        assert_eq!(sim.save.sbadgepageoffset, 1.0);
    }
    #[test]
    fn apply_commas_like() {
        // spot-check via points formatting path
        assert_eq!(as_round(2.5), 3.0);
        assert_eq!(as_round(-1.5), -1.0);
    }
}

#[cfg(test)]
mod slot_flow_tests {
    use super::*;

    fn dated_save(level: f64, ms: u64) -> Save {
        let mut s = Save {
            lastver: 122.0,
            level,
            ..Save::default()
        };
        s.saved_at_ms = ms;
        s
    }

    #[test]
    fn slot_bank_migrates_legacy_and_roundtrips() {
        // Old persisted blob: a bare Save JSON with no bank marker -> slot 1.
        let legacy = dated_save(7.0, 1_700_000_000_000).export_json();
        let bank = crate::save::SlotBank::from_json(&legacy);
        assert_eq!(bank.active, 0);
        assert_eq!(bank.slots.len(), 3);
        assert!(bank.slots[0].is_some());
        assert!(bank.slots[1].is_none() && bank.slots[2].is_none());
        assert_eq!(bank.slots[0].as_ref().unwrap().level, 7.0);

        // Modern bank JSON round-trips active index + occupied slots.
        let mut bank2 = crate::save::SlotBank {
            active: 2,
            ..crate::save::SlotBank::default()
        };
        bank2.slots[0] = Some(dated_save(1.0, 100));
        bank2.slots[2] = Some(dated_save(3.0, 300));
        let back = crate::save::SlotBank::from_json(&bank2.to_json());
        assert_eq!(back.active, 2);
        assert!(back.slots[0].is_some() && back.slots[1].is_none() && back.slots[2].is_some());
        assert_eq!(back.slots[2].as_ref().unwrap().level, 3.0);

        // Corrupt/non-JSON input yields a fresh empty bank, never a panic.
        let bad = crate::save::SlotBank::from_json("not json");
        assert!(bad.slots.iter().all(Option::is_none));
        assert_eq!(bad.active, 0);
    }

    #[test]
    fn import_into_empty_slot_applies_without_compare() {
        let mut sim = Sim::new(dated_save(10.0, 100));
        let incoming = dated_save(42.0, 200);
        sim.start_import(incoming, "save code");
        let out = sim.choose_slot(1); // slot 1 empty, non-active
        assert!(matches!(out, SlotChoice::Imported { slot: 1 }));
        assert!(sim.pending_import.is_none(), "empty slot needs no compare");
        assert!(sim.slots.slots[1].is_some());
        assert_eq!(sim.slots.slots[1].as_ref().unwrap().level, 42.0);
        // Active game / slot 0 untouched by a non-active import.
        assert_eq!(sim.save.level, 10.0);
        assert_eq!(sim.slots.active, 0);
    }

    #[test]
    fn import_into_occupied_slot_waits_for_compare_and_decline_keeps_it() {
        let mut sim = Sim::new(dated_save(10.0, 100));
        sim.slots.slots[1] = Some(dated_save(5.0, 50));
        let incoming = dated_save(42.0, 200);
        sim.start_import(incoming, "save code");
        let out = sim.choose_slot(1);
        assert!(matches!(out, SlotChoice::Compare { slot: 1 }));
        let p = sim.pending_import.as_ref().expect("compare pending");
        assert_eq!(p.slot, 1);
        // Keep current: incoming discarded, existing slot save unchanged.
        sim.decline_pending_import();
        assert!(sim.pending_import.is_none());
        assert_eq!(sim.slots.slots[1].as_ref().unwrap().level, 5.0);
    }

    #[test]
    fn source_flow_exports_occupied_slot_and_rejects_empty() {
        let mut sim = Sim::new(dated_save(10.0, 100));
        sim.slots.slots[2] = Some(dated_save(9.0, 90));
        sim.request_slot(SlotFlow::ExportCode);

        let bad = sim.choose_slot(1); // slot 1 empty
        assert!(matches!(bad, SlotChoice::Invalid));
        assert!(
            sim.slot_picker.is_some(),
            "picker restored for another choice"
        );

        let ok = sim.choose_slot(2); // occupied source slot
        match ok {
            SlotChoice::ExportCode { save, slot } => {
                assert_eq!(slot, 2);
                assert_eq!(save.level, 9.0);
            }
            other => panic!("expected ExportCode outcome, got {other:?}"),
        }
    }

    #[test]
    fn switch_slot_reloads_active_save_and_carries_bank() {
        let mut sim = Sim::new(dated_save(10.0, 100));
        sim.slots.slots[1] = Some(dated_save(7.0, 70));
        sim.request_slot(SlotFlow::Switch);
        let out = sim.choose_slot(1);
        assert!(matches!(out, SlotChoice::Switched { slot: 1 }));
        assert_eq!(sim.slots.active, 1);
        assert_eq!(sim.save.level, 7.0, "running game reloaded from slot 1");
        assert!(sim.slots.slots[0].is_some() && sim.slots.slots[1].is_some());
    }

    #[test]
    fn quality_toggles_between_new_and_original_and_persists() {
        let mut sim = Sim::new(Save::default());
        assert_eq!(sim.qual_display(), "New");
        assert!(sim.is_vector_quality());

        sim.cycle_quality();
        assert_eq!(sim.qual_display(), "Original");
        assert!(!sim.is_vector_quality());
        assert_eq!(sim.save.quality, crate::save::QUAL_ORIGINAL);

        let reloaded = Sim::new(sim.save.clone());
        assert_eq!(reloaded.qual_display(), "Original");
        assert!(!reloaded.is_vector_quality());

        for legacy in [2u8, 3u8] {
            let s = Save {
                quality: legacy,
                ..Save::default()
            };
            let lsim = Sim::new(s);
            assert_eq!(lsim.qual_display(), "New");
            assert!(lsim.is_vector_quality());
            assert_eq!(lsim.save.quality, crate::save::QUAL_NEW);
        }

        sim.cycle_quality();
        assert_eq!(sim.qual_display(), "New");
        assert!(sim.is_vector_quality());
    }

    #[test]
    fn cloud_upload_target_commits_selected_cloud_slot() {
        let mut sim = Sim::new(dated_save(10.0, 100));
        let mut cloud = CloudSlotBank::default();
        cloud.slots[0] = Some(dated_save(3.0, 30));
        cloud.write_ids[0] = Some("id-slot-1".to_string());

        let local_save = dated_save(25.0, 250);
        sim.open_cloud_upload_picker(local_save, 1, cloud);
        match sim.choose_slot(0) {
            SlotChoice::CloudUploadCommit {
                save,
                local_slot,
                cloud_slot,
                existing_file_id,
            } => {
                assert_eq!(save.level, 25.0);
                assert_eq!(local_slot, 1);
                assert_eq!(cloud_slot, 0);
                assert_eq!(existing_file_id.as_deref(), Some("id-slot-1"));
            }
            other => panic!("expected CloudUploadCommit, got {other:?}"),
        }

        // Empty cloud slot yields existing_file_id = None.
        let mut cloud2 = CloudSlotBank::default();
        cloud2.slots[0] = Some(dated_save(3.0, 30));
        sim.open_cloud_upload_picker(dated_save(25.0, 250), 0, cloud2);
        match sim.choose_slot(2) {
            SlotChoice::CloudUploadCommit {
                cloud_slot,
                existing_file_id,
                ..
            } => {
                assert_eq!(cloud_slot, 2);
                assert!(existing_file_id.is_none());
            }
            other => panic!("expected CloudUploadCommit, got {other:?}"),
        }
    }

    #[test]
    fn cloud_download_source_rejects_empty_and_chains_to_import() {
        let mut sim = Sim::new(dated_save(10.0, 100));
        assert!(!sim.open_cloud_download_picker(CloudSlotBank::default()));
        assert!(sim.transfer_msg.contains("No cloud saves"));

        let mut cloud = CloudSlotBank::default();
        cloud.slots[2] = Some(dated_save(55.0, 550));
        assert!(sim.open_cloud_download_picker(cloud));

        // Empty cloud slot stays on picker.
        assert!(matches!(sim.choose_slot(1), SlotChoice::Invalid));
        assert!(sim
            .slot_picker
            .as_ref()
            .is_some_and(|p| p.flow.is_cloud_download_source()));

        // Occupied cloud slot chains directly into SlotFlow::Import.
        assert!(matches!(
            sim.choose_slot(2),
            SlotChoice::CloudDownloadPicked { cloud_slot: 2 }
        ));
        assert_eq!(
            sim.slot_picker
                .as_ref()
                .and_then(|p| p.flow.import_source()),
            Some("Google Drive Cloud Slot 3")
        );

        // Choosing an empty local slot imports it directly without touching slot 0.
        assert!(matches!(
            sim.choose_slot(1),
            SlotChoice::Imported { slot: 1 }
        ));
        assert_eq!(sim.slots.slots[1].as_ref().unwrap().level, 55.0);
        assert_eq!(sim.save.level, 10.0);
    }
}
