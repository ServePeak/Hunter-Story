//! Combat entity types and arrow/monster shape collision (extracted
//! from sim.rs, cont912 cleanup; behavior-neutral move).

use crate::data::monster_dims;

/// One placed pick-icon (hotkey-configuration slot) on the options panel.
#[derive(Clone, Debug)]
pub struct PickIcon {
    pub st: i32,
    pub x: f64,
    pub y: f64,
    pub putx: f64,
    pub puty: f64,
}

/// Live monster instance: position/velocity, template link, cached
/// collision dims and mask entry (see arrow_shape_hit).
pub struct Monster {
    pub id: u64,
    pub slot: usize,
    pub x: f64,
    pub y: f64,
    pub hp: f64,
    pub hpx: f64,
    pub kb: f64,
    pub xvel: f64,
    pub xvela: f64,
    pub xp: f64,
    pub fx: i32,
    pub link: &'static str, // cont789 LOOP4/5: SpawnSlot links are &'static literals
    pub hurt: i32,
    pub recoil: i32,
    pub kbdist: f64,
    pub kbdistp: f64,
    pub kbdx: f64,
    pub bossres: Option<i32>,
    pub elite: bool,
    pub alpha: f64,
    pub scale: f64,
    pub anim_frame: usize,
    pub snail_frozen: bool, // snail gotoAndStop(1) at hurt-end stops its free-play loop; nothing resumes it (cont641)
    // cont686 H11: cached at spawn from link (dims tuple + mask entry index).
    // Defaults (0,0,0,0,None) trigger a refresh in arrow_shape_hit paths via
    // monster_dims/mask fallback keyed by link, so test literals stay correct
    // even when a test mutates link after construction.
    pub dims_w: f64,
    pub dims_h: f64,
    pub dims_ox: f64,
    pub dims_oy: f64,
    pub mask_idx: Option<usize>,
    // cont789 NEW-16a: cached &'static mask entry (frames slice) resolved at
    // spawn; mask_hit_indexed still does the index/DataOff lookups, so this
    // only removes the per-pixel `index().get` + OnceLock atomics in hot path
    // when set by refresh_monster_cache.
    pub mask_frames: Option<&'static [crate::monster_masks::MaskFrame]>,
}

/// Live arrow instance in flight.
#[derive(Clone, Debug)]
pub struct Arrow {
    pub id: u32,
    pub x: f64,
    pub y: f64,
    pub xvel: f64,
    pub yvel: f64,
    pub dx: f64,
    pub dxboost: f64,
    pub st: i32,
    pub hangtime: f64,
    pub iahits: i32,
    pub iacrits: i32,
    pub hitcounted: bool,
    pub arrowcode: f64,
    pub rot: f64,
    // cont789 LOOP4: sin/cos of rot cached at integrate (same libm values as
    // per-pair recompute; rot changes every tick via atan in integrate).
    pub rot_sin: f64,
    pub rot_cos: f64,
}

/// Floating damage number spawned on a hit.
#[derive(Clone, Debug)]
pub struct DmgNum {
    pub x: f64,
    pub y: f64,
    pub value: f64,
    pub crit: bool,
    pub arrowcode: f64,
    pub st: i32,
    pub life: i32,
}

/// Top-level game phase driving Sim::tick dispatch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Menu,
    Combat,
    Results,
}

/// End-of-mission grading snapshot shown on the Results panel.
#[derive(Clone, Debug)]
pub struct Results {
    pub grade: i32,
    pub accuracy: f64,
    pub repel: f64,
    pub repel_raw: f64,
    pub totalscore: f64,
    pub earnedmeso: f64,
    pub bonusexp: f64,
    pub gp_earned: f64,
    pub failed: bool,
    pub unlocked_bow: Option<String>,
}

// Arrow sprite 1172 local shape: all 14 packed frames share one alpha>20 pixel set (verified
// against assets/pack/atlas.png): 33x8 bitmap, registration (15,1) -> shaft extends +x (tip at
// local x=17), fletching at x -1..4. SWF collision is monster.hitTest(arrow_mc): object-vs-object
// shape overlap (1378 enterFrame), so every arrow pixel is tested, not just the registration point.
/// Arrow sprite 1172's shared alpha>20 pixel set (33x8, registration (15,1)).
pub static ARROW_PX: &[(f64, f64)] = &[
    (-1.0, -1.0),
    (-1.0, 0.0),
    (-1.0, 1.0),
    (-1.0, 2.0),
    (-1.0, 3.0),
    (-1.0, 4.0),
    (-1.0, 5.0),
    (-1.0, 6.0),
    (0.0, -1.0),
    (0.0, 0.0),
    (0.0, 1.0),
    (0.0, 2.0),
    (0.0, 3.0),
    (0.0, 4.0),
    (0.0, 5.0),
    (0.0, 6.0),
    (1.0, 0.0),
    (1.0, 1.0),
    (1.0, 2.0),
    (1.0, 3.0),
    (1.0, 4.0),
    (1.0, 5.0),
    (2.0, -1.0),
    (2.0, 0.0),
    (2.0, 1.0),
    (2.0, 2.0),
    (2.0, 3.0),
    (2.0, 4.0),
    (2.0, 5.0),
    (2.0, 6.0),
    (3.0, -1.0),
    (3.0, 0.0),
    (3.0, 1.0),
    (3.0, 2.0),
    (3.0, 3.0),
    (3.0, 4.0),
    (3.0, 5.0),
    (3.0, 6.0),
    (4.0, 0.0),
    (4.0, 1.0),
    (4.0, 2.0),
    (4.0, 3.0),
    (4.0, 4.0),
    (4.0, 5.0),
    (5.0, 2.0),
    (5.0, 3.0),
    (6.0, 2.0),
    (6.0, 3.0),
    (7.0, 2.0),
    (7.0, 3.0),
    (8.0, 2.0),
    (8.0, 3.0),
    (9.0, 2.0),
    (9.0, 3.0),
    (10.0, 2.0),
    (10.0, 3.0),
    (11.0, 2.0),
    (11.0, 3.0),
    (12.0, 2.0),
    (12.0, 3.0),
    (13.0, 2.0),
    (13.0, 3.0),
    (14.0, 2.0),
    (14.0, 3.0),
    (15.0, 2.0),
    (15.0, 3.0),
    (16.0, 2.0),
    (16.0, 3.0),
    (17.0, 2.0),
    (17.0, 3.0),
];

/// cont789 NEW-14a: boot-computed 0.65^k table for k in [-1..=5] (powf evaluated
/// once per k in-process - bit-identical to per-call powf); fallback outside.
pub(crate) fn pow065_table(e: f64) -> f64 {
    static T: std::sync::LazyLock<[f64; 7]> = std::sync::LazyLock::new(|| {
        let mut a = [0.0f64; 7];
        for (i, v) in a.iter_mut().enumerate() {
            *v = 0.65f64.powf((i as i32 - 1) as f64);
        }
        a
    });
    if (-1.0..=5.0).contains(&e) && (e - e.round()).abs() < 1e-9 {
        T[(e.round() as i32 + 1) as usize]
    } else {
        0.65f64.powf(e)
    }
}
pub(crate) fn refresh_monster_cache(m: &mut Monster) {
    let (w, h, ox, oy) = monster_dims(m.link);
    m.dims_w = w;
    m.dims_h = h;
    m.dims_ox = ox;
    m.dims_oy = oy;
    m.mask_idx = crate::monster_masks::mask_entry_index(m.link);
    // cont789 NEW-16a: cache the &'static frames slice at spawn so the hot
    // pixel loop can skip index().get + DATA_OFF OnceLock lookups.
    m.mask_frames = crate::monster_masks::mask_frames(m.mask_idx);
}

#[cfg(test)]
pub(crate) fn arrow_shape_hit(m: &Monster, a: &Arrow) -> bool {
    arrow_shape_hit_trig(m, a, None)
}

pub(crate) fn arrow_shape_hit_trig(m: &Monster, a: &Arrow, trig: Option<(f64, f64)>) -> bool {
    // SWF 1378: this.hitTest(arrow_mc) - shape vs shape. Arrow local px rotated by a.rot about
    // its registration point (1172 enterFrame: _rotation = atan(yvel/xvel)); each rotated px is
    // tested against the monster alpha mask in monster-local space (scale for bossres).
    // cont686 H11: cached dims/mask index when spawn refreshed them; fallback
    // to link lookups when defaults are present (manual test literals).
    let (mw, mh, mox, moy) = if m.dims_w != 0.0 || m.dims_h != 0.0 {
        (m.dims_w, m.dims_h, m.dims_ox, m.dims_oy)
    } else {
        monster_dims(m.link)
    };
    let sc = if m.bossres.is_some() {
        m.scale.max(0.2)
    } else {
        1.0
    };
    // Cheap registration-distance reject first (arrow extent <= ~19.5px from
    // registration): avoids trig entirely for far pairs. Exact: if the
    // registration point is farther than 19.5px from the monster bbox, no
    // rotated arrow pixel can reach it. Boundary-inclusive margins keep the
    // subsequent rotated-bbox test authoritative.
    {
        let dxr = if a.x < m.x - mox * sc {
            (m.x - mox * sc) - a.x
        } else if a.x > m.x + (mw - mox) * sc {
            a.x - (m.x + (mw - mox) * sc)
        } else {
            0.0
        };
        let dyr = if a.y < m.y - moy * sc {
            (m.y - moy * sc) - a.y
        } else if a.y > m.y + (mh - moy) * sc {
            a.y - (m.y + (mh - moy) * sc)
        } else {
            0.0
        };
        if dxr > 19.5 || dyr > 19.5 {
            return false;
        }
    }
    // cont789 LOOP4: cached (cos,sin) at integrate - same libm values as
    // per-pair sin_cos(rot). Explicit trig arg (tests/render paths) wins.
    let (sin, cos) = trig.unwrap_or((a.rot_sin, a.rot_cos));
    // bbox reject: rotated arrow local bbox (-1..18, -1..7) vs monster bitmap world bbox
    let (mut ax0, mut ay0, mut ax1, mut ay1) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for &(px, py) in &[(-1.0, -1.0), (18.0, -1.0), (-1.0, 7.0), (18.0, 7.0)] {
        let wx = a.x + px * cos - py * sin;
        let wy = a.y + px * sin + py * cos;
        ax0 = ax0.min(wx);
        ax1 = ax1.max(wx);
        ay0 = ay0.min(wy);
        ay1 = ay1.max(wy);
    }
    if ax1 < m.x - mox * sc
        || ax0 > m.x + (mw - mox) * sc
        || ay1 < m.y - moy * sc
        || ay0 > m.y + (mh - moy) * sc
    {
        return false;
    }
    let fidx = (m.anim_frame.saturating_sub(1)).min(1);
    for &(px, py) in ARROW_PX {
        let wx = a.x + px * cos - py * sin;
        let wy = a.y + px * sin + py * cos;
        let hit = if let Some(frames) = m.mask_frames {
            crate::monster_masks::mask_hit_frames(frames, fidx, (wx - m.x) / sc, (wy - m.y) / sc)
        } else if m.dims_w != 0.0 || m.dims_h != 0.0 || m.mask_idx.is_some() {
            crate::monster_masks::mask_hit_indexed(
                m.mask_idx,
                fidx,
                (wx - m.x) / sc,
                (wy - m.y) / sc,
            )
        } else {
            crate::monster_masks::mask_hit(m.link, fidx, (wx - m.x) / sc, (wy - m.y) / sc)
        };
        if hit {
            return true;
        }
    }
    false
}
