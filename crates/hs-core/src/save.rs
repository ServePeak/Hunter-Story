//! AS2 SharedObject (`keylog1337`) state, field-for-field.
//! Numbers stored as f64 exactly like AS2 (all JS numbers are doubles).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Save value: AS2 loosely-typed fields are f64 or string.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Val {
    Num(f64),
    Bool(bool),
    Str(&'static str),
}

/// Default skill-tree tab on a fresh save.
pub fn default_skilltab() -> usize {
    1
}
/// Graphics quality modes persisted in the save:
/// 0 = Original (640x300 CPU raster / original pixelation),
/// 1 = New (2.0.0 high-DPR vectorized rendering).
/// Legacy SWF quality ids (2 = HIGH, 3 = BEST, etc.) normalise to New.
pub const QUAL_ORIGINAL: u8 = 0;
pub const QUAL_NEW: u8 = 1;

/// Normalise any persisted quality id: 0 stays Original; 1 and legacy
/// HIGH/BEST (2/3) or out-of-range values normalise to New.
pub fn normalise_quality(id: u8) -> u8 {
    if id == QUAL_ORIGINAL {
        QUAL_ORIGINAL
    } else {
        QUAL_NEW
    }
}

/// Default graphics quality id (New / vectorized) on a fresh save.
pub fn default_quality() -> u8 {
    QUAL_NEW
}
/// Default resolution scale mode id on a fresh save (Dynamic).
pub fn default_res_scale() -> u8 {
    RES_DYNAMIC
}
/// Resolution scale modes persisted in the save (shell-applied on
/// desktop native + web + mobile; see surface_viewport/css_fit_size):
/// 0 = 1x (640x300 canvas px), 1 = 2x, 2 = Dynamic (fit the
/// window/canvas box at any size; desktop window is resizable and
/// the user drags its edges). (4x was removed; legacy saves with
/// id 2=4x / 3=Dynamic normalise to Dynamic — see normalise_res_scale.)
pub const RES_1X: u8 = 0;
pub const RES_2X: u8 = 1;
pub const RES_DYNAMIC: u8 = 2;
/// Normalise any persisted res_scale id: valid 0..=2 pass through;
/// legacy 3 (old Dynamic) and anything out of range become Dynamic.
pub fn normalise_res_scale(id: u8) -> u8 {
    if id <= RES_DYNAMIC {
        id
    } else {
        RES_DYNAMIC
    }
}
/// Display label for a resolution scale mode id.
pub fn res_scale_name(id: u8) -> &'static str {
    match normalise_res_scale(id) {
        RES_1X => "1x",
        RES_2X => "2x",
        _ => "Dynamic",
    }
}
/// Exact pixel multiplier for the fixed modes; Dynamic has none
/// (returns 0 — shells fit the available box instead).
pub fn res_scale_factor(id: u8) -> u32 {
    match normalise_res_scale(id) {
        RES_1X => 1,
        RES_2X => 2,
        _ => 0,
    }
}

/// Persistent player save (SharedObject keylog1337 equivalent).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Save {
    pub lastver: f64,
    pub curmissions: f64,
    pub alltotalpoints: f64,
    pub alltotaldamage: f64,
    pub alltotalkills: f64,
    pub alltotalmissions: f64,
    pub alltotalwins: f64,
    pub alltotallosses: f64,
    pub alltotalquits: f64,
    pub alltotalarrows: f64,
    pub alltotalcrits: f64,
    pub canzakum: bool,
    pub totalscore: f64,
    pub skillpoints: f64,
    pub skillpage: bool,
    #[serde(default = "default_skilltab")]
    pub skilltab: usize,
    pub rank1sp: f64,
    pub rank2sp: f64,
    pub rank3sp: f64,
    pub rank4sp: f64,
    pub rank5sp: f64,
    pub rank6sp: f64,
    pub rank7sp: f64,
    pub rank8sp: f64,
    pub rank9sp: f64,
    pub rank9000sp: f64,
    pub crovykicksbutt: bool,
    pub sk: [f64; 26], // index by skill number 1..=25 (0 unused)
    pub bowwindup: f64,
    pub bowwindmax: f64,
    pub scoredisptype: f64,
    pub dynascoretype: bool,
    pub level: f64,
    pub exptotal: f64,
    pub exptnl: f64,
    pub mp: f64,
    pub mprecov: f64,
    pub dex: f64,
    pub watk: f64,
    pub mesos: f64,
    pub damage: f64,
    pub damagex: f64,
    pub damagey: f64,
    pub mshots: f64,
    pub mhit: f64,
    pub mmiss: f64,
    pub pageoffset: f64,
    pub bowpageoffset: f64,
    pub badgepageoffset: f64,
    pub sbadgepageoffset: f64,
    pub yourbow: f64,
    pub spresets: f64,
    pub bowsbought: f64,
    pub totalgp: f64,
    pub badgeviews: f64,
    pub dmggfx: bool,
    #[serde(default = "default_quality")]
    pub quality: u8,
    #[serde(default = "default_res_scale")]
    pub res_scale: u8,
    /// Wall-clock ms (epoch) the save was last persisted. Old saves
    /// deserialize to 0 ("date unknown") via #[serde(default)]; the
    /// transfer compare dialog uses it to tell which side is newer.
    pub saved_at_ms: u64,
    pub oops: bool,
    pub keyconfig: [f64; 6],
    pub keyconfigskno: [String; 6],
    pub skillmax: f64,
    pub expbonus: f64,
    pub mesobonus: f64,
    pub spbonus: f64,
    pub dexbonus: f64,
    pub ascents: f64,
    pub ascentsbu: f64,
    /// btn1565 scaling key: read 5x, NEVER written by shipped SWF (rename bug,
    /// cont355/356). None = undefined (fresh saves) -> NaN X1 scaling, literal parity.
    pub ascends: Option<f64>,
    pub missiongrade77: f64,
    pub curmission: f64,
    pub nagme: bool,
    pub secondchance: bool,
    pub valid83: bool,
    pub lastmission83: f64,
    pub specialty: f64,
    pub badgx: [bool; 4], // badgex1..4 (x4 = "?" key secret)
    pub hasxbadge: bool,
    pub experience: f64,
    pub gradesf: bool,
    pub gradess: f64,
    pub missionid: String,
    pub badges: HashMap<String, bool>,
    #[serde(default)]
    pub badge_seen: HashMap<String, bool>,
    pub missiongrade: HashMap<String, f64>,
    pub missionscore: HashMap<String, f64>,
    // derived skill stats (skXXdamage/mp/arrows/kb/perf), recomputed on demand
}

/// Number of local save slots persisted together (three-save support).
pub const SLOT_COUNT: usize = 3;

/// The local save slots plus the active one, persisted as a single JSON
/// blob at the shell's save location (`hunterstory_save.json` / the
/// `hunterstory_save` localStorage key). `slots[i]` is `None` for an empty
/// slot; the active slot is the save the game runs and auto-saves.
///
/// Legacy single-[`Save`] files/keys (no `hs_save_bank` marker) migrate into
/// slot 1 on load via [`SlotBank::from_json`], so existing installs keep
/// their progress with no separate migration step.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SlotBank {
    /// Format marker; always 1 for a real bank. Distinguishes a bank blob
    /// from a legacy bare `Save` JSON (which has no such field).
    pub hs_save_bank: u8,
    /// Currently active slot index (`0..SLOT_COUNT`).
    pub active: u8,
    /// The slot saves; `None` = an empty slot.
    pub slots: [Option<Save>; SLOT_COUNT],
}

impl Default for SlotBank {
    fn default() -> Self {
        Self {
            hs_save_bank: 1,
            active: 0,
            slots: [None, None, None],
        }
    }
}

impl SlotBank {
    /// Parse the persisted blob. Accepts a current [`SlotBank`] or a legacy
    /// single [`Save`] (moved into slot 1); malformed/empty input yields a
    /// fresh empty bank rather than failing boot.
    pub fn from_json(text: &str) -> SlotBank {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else {
            return SlotBank::default();
        };
        let is_bank = v
            .as_object()
            .and_then(|o| o.get("hs_save_bank"))
            .and_then(|m| m.as_u64())
            == Some(1);
        if is_bank {
            return serde_json::from_value::<SlotBank>(v)
                .map(|mut b| {
                    b.normalize();
                    b
                })
                .unwrap_or_default();
        }
        // Legacy bare save (or an exported save JSON placed at the save
        // location): migrate it into the first slot.
        match serde_json::from_value::<Save>(v) {
            Ok(save) => {
                let mut b = SlotBank::default();
                b.slots[0] = Some(save);
                b
            }
            Err(_) => SlotBank::default(),
        }
    }

    /// Serialize the bank for persistence at the existing save location.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// The active slot's save, or a fresh default save when the active
    /// slot is empty (a new game in that slot).
    pub fn active_save_cloned(&self) -> Save {
        let a = self.active as usize;
        self.slots
            .get(a)
            .and_then(|o| o.as_ref())
            .cloned()
            .unwrap_or_default()
    }

    /// Clamp the active index after load; the slot array length is fixed
    /// by serde.
    fn normalize(&mut self) {
        if self.active as usize >= SLOT_COUNT {
            self.active = 0;
        }
    }
}

impl Default for Save {
    fn default() -> Self {
        let mut s = Save {
            lastver: 0.0,
            curmissions: 0.0,
            alltotalpoints: 0.0,
            alltotaldamage: 0.0,
            alltotalkills: 0.0,
            alltotalmissions: 0.0,
            alltotalwins: 0.0,
            alltotallosses: 0.0,
            alltotalquits: 0.0,
            alltotalarrows: 0.0,
            alltotalcrits: 0.0,
            canzakum: false,
            totalscore: 0.0,
            skillpoints: 0.0,
            skillpage: true,
            skilltab: 1,
            rank1sp: 0.0,
            rank2sp: 0.0,
            rank3sp: 0.0,
            rank4sp: 0.0,
            rank5sp: 0.0,
            rank6sp: 0.0,
            rank7sp: 0.0,
            rank8sp: 0.0,
            rank9sp: 0.0,
            rank9000sp: 0.0,
            crovykicksbutt: true,
            sk: [0.0; 26],
            bowwindup: 0.6,
            bowwindmax: 20.0,
            scoredisptype: 1.0,
            dynascoretype: false,
            level: 1.0,
            exptotal: 0.0,
            exptnl: 6.0,
            mp: 20.0,
            mprecov: 0.12,
            dex: 5.0,
            watk: 20.0,
            mesos: 0.0,
            damage: 0.0,
            damagex: 0.0,
            damagey: 0.0,
            mshots: 0.0,
            mhit: 0.0,
            mmiss: 0.0,
            pageoffset: 0.0,
            bowpageoffset: 0.0,
            badgepageoffset: 0.0,
            sbadgepageoffset: 0.0,
            yourbow: 1.0,
            spresets: 1.0,
            bowsbought: 0.0,
            totalgp: 0.0,
            badgeviews: 0.0,
            dmggfx: true,
            quality: QUAL_NEW,
            res_scale: RES_DYNAMIC,
            saved_at_ms: 0,
            oops: false,
            keyconfig: [1.0; 6],
            keyconfigskno: std::array::from_fn(|_| "00".to_string()),
            skillmax: 0.0,
            expbonus: 0.0,
            mesobonus: 0.0,
            spbonus: 0.0,
            dexbonus: 0.0,
            ascents: 0.0,
            ascentsbu: 0.0,
            ascends: None,
            missiongrade77: 1.0,
            curmission: 0.0,
            nagme: false,
            secondchance: false,
            valid83: false,
            lastmission83: 0.0,
            specialty: 0.0,
            badgx: [false; 4],
            hasxbadge: false,
            experience: 0.0,
            gradesf: false,
            gradess: 0.0,
            missionid: String::new(),
            badges: HashMap::new(),
            badge_seen: HashMap::new(),
            missiongrade: HashMap::new(),
            missionscore: HashMap::new(),
        };
        s.damage = 5.0;
        s.exptnl = 6.0;
        s
    }
}

/// Clock override for wasm shells: wasm32 has no std clock, so web
/// stores `Date.now()` here once at boot and `wall_now_ms` reads it.
/// Native never touches it (the real clock is always available).
static WASM_NOW_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Web shells: make `wall_now_ms` return real time (call at boot with
/// `Date.now()`).
pub fn set_wasm_now_ms(ms: u64) {
    WASM_NOW_MS.store(ms, std::sync::atomic::Ordering::Relaxed);
}

/// Wall clock (ms since epoch) for the frame-1 boot migration and save
/// timestamps. Native: `SystemTime`. Wasm32: the value web shells
/// stored via [`set_wasm_now_ms`] (0 before boot registers it).
/// Matches the SWF `Date.getTime()` semantics.
pub fn wall_now_ms() -> u64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }
    #[cfg(target_arch = "wasm32")]
    {
        WASM_NOW_MS.load(std::sync::atomic::Ordering::Relaxed)
    }
}

// ---------------------------------------------------------------------------
// Save transfer codes (local export / copy-paste / cloud payload).
//
// Format: "HS1." + base64url_nopad( zlib(JSON) || CRC32(JSON)BE )
// The checksum makes truncated/corrupted pastes fail cleanly instead of
// half-loading. JSON is the exact same serde form the shells persist
// (hunterstory_save.json / localStorage), so any code decodes on any shell.
// ---------------------------------------------------------------------------

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn b64url_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(B64[(n >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(B64[n as usize & 63] as char);
        }
    }
    out
}

fn b64url_decode(s: &str) -> Result<Vec<u8>, String> {
    let mut rev = [255u8; 256];
    for (i, &c) in B64.iter().enumerate() {
        rev[c as usize] = i as u8;
    }
    let bytes: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if bytes.len() % 4 == 1 {
        return Err("invalid base64url length".into());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3 + 3);
    for chunk in bytes.chunks(4) {
        let mut vals = [0u32; 4];
        for (i, &b) in chunk.iter().enumerate() {
            let v = rev[b as usize];
            if v == 255 {
                return Err("invalid base64url character".into());
            }
            vals[i] = v as u32;
        }
        let n = (vals[0] << 18) | (vals[1] << 12) | (vals[2] << 6) | vals[3];
        out.push((n >> 16) as u8);
        if chunk.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(n as u8);
        }
    }
    Ok(out)
}

fn crc32(data: &[u8]) -> u32 {
    // IEEE 802.3 CRC32 (reflected, poly 0xEDB88320) - table built const.
    const TABLE: [u32; 256] = {
        let mut table = [0u32; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut k = 0;
            while k < 8 {
                c = if c & 1 != 0 {
                    0xEDB88320 ^ (c >> 1)
                } else {
                    c >> 1
                };
                k += 1;
            }
            table[i] = c;
            i += 1;
        }
        table
    };
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = TABLE[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

/// Encode a save as a single-line transfer code (see module note above).
pub fn encode_save_code(save: &Save) -> Result<String, String> {
    use std::io::Write;
    // Round 7: single writer path (to_string) - identical bytes to the
    // former to_vec, keeps one serde_json writer instantiation.
    let json = save.export_json().into_bytes();
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    enc.write_all(&json).map_err(|e| e.to_string())?;
    let mut payload = enc.finish().map_err(|e| e.to_string())?;
    payload.extend_from_slice(&crc32(&json).to_be_bytes());
    Ok(format!("HS1.{}", b64url_encode(&payload)))
}

/// Decode a transfer code (tolerates surrounding/inner whitespace from
/// paste accidents). Verifies prefix, base64url, zlib stream, and CRC32
/// before parsing - any mismatch is an error, never a partial save.
pub fn decode_save_code(code: &str) -> Result<Save, String> {
    use std::io::Read;
    let compact: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    let body = compact
        .strip_prefix("HS1.")
        .ok_or_else(|| "not an HS1 save code".to_string())?;
    if body.is_empty() {
        return Err("empty save code".into());
    }
    let raw = b64url_decode(body)?;
    if raw.len() < 5 {
        return Err("save code too short".into());
    }
    let (payload, crc_bytes) = raw.split_at(raw.len() - 4);
    let expect_crc = u32::from_be_bytes([crc_bytes[0], crc_bytes[1], crc_bytes[2], crc_bytes[3]]);
    let mut dec = flate2::read::ZlibDecoder::new(payload);
    let mut json = Vec::new();
    dec.read_to_end(&mut json)
        .map_err(|e| format!("corrupt save code (decompress): {e}"))?;
    if crc32(&json) != expect_crc {
        return Err("save code checksum mismatch (corrupted or truncated)".into());
    }
    // Round 7: single reader path (from_str). Encoder output is UTF-8;
    // non-UTF-8 payloads fail here instead of inside serde (same refusals).
    let text = std::str::from_utf8(&json).map_err(|e| format!("save code parse: {e}"))?;
    serde_json::from_str(text).map_err(|e| format!("save code parse: {e}"))
}

impl Save {
    /// Exact persisted JSON (same bytes the shells write to disk /
    /// localStorage) stamped with `now_ms` as the save time: every
    /// persisted artifact carries when it was written, so a later
    /// import can tell which side is newer (BTD6-style compare
    /// dialog). `&self` stays untouched - the copy is what's written.
    pub fn export_json_with_now(&self, now_ms: u64) -> String {
        let mut copy = self.clone();
        copy.saved_at_ms = now_ms;
        serde_json::to_string(&copy).unwrap_or_default()
    }

    /// [`Self::export_json_with_now`] using the platform clock.
    pub fn export_json(&self) -> String {
        self.export_json_with_now(wall_now_ms())
    }

    /// Parse persisted JSON (file import). Errors on malformed input;
    /// callers must not apply a partial save.
    pub fn import_json(text: &str) -> Result<Save, String> {
        serde_json::from_str(text).map_err(|e| format!("invalid save file: {e}"))
    }

    /// Frame-1 boot migration chain (lastver 75 -> 122), verbatim order/effects.
    pub fn migrate(&mut self, rng: &mut dyn FnMut() -> f64) {
        // wasm32-unknown-unknown std has no clock (SystemTime::now panics
        // "time not implemented"); shells there pass the real Date.now()
        // via migrate_with_now / Sim::new_with_now. The 0 fallback keeps
        // wasm migrate() itself panic-free (grants the early-supporter
        // badge, as a pre-release SWF clock would).
        #[cfg(not(target_arch = "wasm32"))]
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        #[cfg(target_arch = "wasm32")]
        let now_ms = 0u64;
        self.migrate_with_now(rng, now_ms);
    }
    /// Frame-1 boot migration chain (lastver 75 -> 122), verbatim order/effects.
    /// `now_ms` = Date.getTime() at boot (frame_1 tail): early-supporter grant below.
    pub fn migrate_with_now(&mut self, rng: &mut dyn FnMut() -> f64, now_ms: u64) {
        if self.lastver < 75.0 {
            // SWF frame1: my_so.clear() then defaults - NOTHING survives from a pre-75 save.
            let keep_rng_state = self.specialty; // specialty re-rolled at <122 below anyway
            let _ = keep_rng_state;
            *self = Save::default();
            self.lastver = 88.0;
            self.skillpage = true;
            for i in 1..=6 {
                self.keyconfig[(i - 1) as usize] = 1.0;
                self.keyconfigskno[0] = "00".to_string(); // SWF verbatim: only slot1 name reset in loop
            }
            // SWF also sets sk00mp=0 per iteration (derived, not stored); other keyconfigskno slots
            // keep the cleared (undefined) value - our serde default "00" is the observable equivalent
            // for slots never read before assignment. Slots 2..6 names are only read after KeyAssign.
        }
        if self.lastver < 96.0 {
            self.lastver = 96.0;
            if self.sk[22] > 0.0 {
                // sk22mp derived on demand; nothing stored
            }
            self.mprecov = 0.12 + 0.0175 * self.sk[14];
            let mut i = 2.0;
            while i <= self.level {
                self.mprecov += 0.004 + i / 50000.0;
                i += 1.0;
            }
        }
        if self.lastver < 101.0 {
            self.skillmax = 0.0;
            self.expbonus = 0.0;
            self.mesobonus = 0.0;
            self.spbonus = 0.0;
            self.dexbonus = 0.0;
            self.ascents = 0.0;
            self.lastver = 101.0;
        }
        if self.lastver < 104.0 {
            for i in 1..100 {
                self.set_badge_raw(&i.to_string(), false);
            } // SWF: badge1..99 = false
            self.missiongrade77 = 1.0;
            self.missiongrade.insert("77".to_string(), 1.0);
            self.badgepageoffset = 0.0;
            self.lastver = 104.0;
        }
        if self.lastver < 110.0 {
            self.bowsbought = (self.yourbow / 1.3).ceil() - 1.0;
            self.lastver = 110.0;
        }
        if self.lastver < 115.0 {
            self.curmission = self.alltotalmissions - 1000.0;
            self.badge_seen.clear(); // SWF: badge1r..99r = false (seen flags reset)
            self.lastver = 115.0;
        }
        if self.lastver < 116.0 {
            self.scoredisptype = 1.0;
            self.dynascoretype = false;
            self.lastver = 116.0;
        }
        if self.lastver < 119.0 {
            if self.ascentsbu > 20.0 {
                self.ascents += self.ascentsbu - 20.0;
            }
            self.totalgp = 0.0;
            for i in 1..90 {
                let g = self
                    .missiongrade
                    .get(&i.to_string())
                    .copied()
                    .unwrap_or(f64::NAN);
                self.totalgp += match g {
                    7.0 => 3.0,
                    6.0 => 5.0,
                    5.0 => 8.0,
                    4.0 => 10.0,
                    3.0 => 12.0,
                    2.0 => 13.0,
                    1.0 => 15.0,
                    _ => 0.0,
                };
            }
            self.lastver = 119.0;
        }
        if self.lastver < 120.0 {
            if self.missiongrade77 == 1.0 {
                self.totalgp -= 15.0;
            }
            self.lastver = 120.0;
        }
        if self.lastver < 121.0 {
            self.valid83 = false;
            self.lastmission83 = 0.0;
            self.lastver = 121.0;
        }
        if self.lastver < 122.0 {
            if self.ascents > 20.0 {
                self.nagme = true;
                self.secondchance = true;
            }
            self.badgx[0] = self.badge("99");
            self.badgx[1] = self.badge("98");
            self.hasxbadge = self.badgx[0] || self.badgx[1];
            self.set_badge_raw("97", false);
            self.set_badge_raw("98", false);
            self.set_badge_raw("99", false);
            self.specialty = (rng() * 16777216.0).floor();
            self.sbadgepageoffset = 0.0;
            self.skillpage = true;
            self.lastver = 122.0;
        }
        // frame_1 tail: var myDate=new Date(); if(myDate.getTime() < releaseTime+3900000)
        // { badgex2=true; hasxbadge=true } — releaseTime=1203900052670 (2008-02-29), runs every boot.
        if now_ms < 1_203_900_052_670 + 3_900_000 {
            self.badgx[1] = true;
            self.hasxbadge = true;
        }
        if self.yourbow == 0.0 {
            self.yourbow = 1.0;
            self.watk = 20.0 + self.sk[16];
        }
    }

    /// Whether badge `k` is earned.
    pub fn badge(&self, k: &str) -> bool {
        self.badges.get(k).copied().unwrap_or(false)
    }
    /// Mark badge `k` earned; repeats are no-ops (preserves first-earn order).
    pub fn set_badge(&mut self, k: &str) {
        // cont789 NEW-86a: entry API - repeat sets (hit-rate badges) skip the
        // String clone; first insert allocates once. Exact same map state.
        self.badges.entry(k.to_string()).or_insert(true);
    }
    fn set_badge_raw(&mut self, k: &str, v: bool) {
        self.badges.insert(k.to_string(), v);
    }
    /// Current rank of skill `n` (0 if untrained).
    pub fn sk(&self, n: usize) -> f64 {
        if n < self.sk.len() {
            self.sk[n]
        } else {
            0.0
        }
    }
    /// Spendable skill points for a tab rank threshold check.
    pub fn ranksp(&self, rank: usize) -> f64 {
        match rank {
            1 => self.rank1sp,
            2 => self.rank2sp,
            3 => self.rank3sp,
            4 => self.rank4sp,
            5 => self.rank5sp,
            6 => self.rank6sp,
            7 => self.rank7sp,
            8 => self.rank8sp,
            9 => self.rank9sp,
            _ => self.rank9000sp,
        }
    }
    /// Add spendable skill points (rank-up awards).
    pub fn add_ranksp(&mut self, rank: usize) {
        match rank {
            1 => self.rank1sp += 1.0,
            2 => self.rank2sp += 1.0,
            3 => self.rank3sp += 1.0,
            4 => self.rank4sp += 1.0,
            5 => self.rank5sp += 1.0,
            6 => self.rank6sp += 1.0,
            7 => self.rank7sp += 1.0,
            8 => self.rank8sp += 1.0,
            9 => self.rank9sp += 1.0,
            _ => self.rank9000sp += 1.0,
        }
    }
    /// Derived active-skill stats, exactly as the skill buttons compute them.
    pub fn sk_damage(&self, n: usize) -> f64 {
        let s = self.sk(n);
        match n {
            3 => s * 16.0 + 115.0,
            4 => s * 6.0 + 55.0,
            9 => s * 4.0 + 60.0,
            10 => s * 4.0 + 20.0,
            12 => s * 12.0 + 150.0,
            13 => s * 2.0 + 40.0,
            15 => {
                if s > 0.0 {
                    200.0
                } else {
                    0.0
                }
            }
            17 => {
                if s > 0.0 {
                    350.0
                } else {
                    0.0
                }
            }
            18 => s * 2.0 + 40.0,
            19 => s * 13.0 + 60.0,
            20 => s * 10.0 + 100.0,
            22 => s * 8.0 + 40.0,
            25 => s * 2.0 + 25.0,
            _ => 100.0,
        }
    }
    /// MP granted by skill tree `n` (0 for non-MP skills).
    pub fn sk_mp(&self, n: usize) -> f64 {
        let s = self.sk(n);
        match n {
            0 => 0.0,
            3 => s + 4.0,
            4 => s + 6.0,
            9 | 10 => (s / 2.0).round() + 10.0,
            12 => (s / 2.0).round() + 13.0,
            13 => (s / 2.0).round() + 15.0,
            15 => 25.0,
            17 => 40.0,
            18 => s + 20.0,
            19 => s + 25.0,
            20 => s + 15.0,
            22 => (s * 1.5).round() + 15.0,
            25 => s * 2.0 + 40.0,
            _ => 0.0,
        }
    }
    /// Bonus arrows granted by skill tree `n`.
    pub fn sk_arrows(&self, n: usize) -> f64 {
        let s = self.sk(n);
        match n {
            6 | 8 | 11 | 23 => s * 2.0,
            18 => (s / 6.0 + 3.0).ceil().min(10.0),
            _ => 0.0,
        }
    }
    /// Knockback granted by skill tree `n`.
    pub fn sk_kb(&self, n: usize) -> f64 {
        match n {
            15 => self.sk(15) * 3.0 + 4.0,
            17 => self.sk(17) * 5.0 + 10.0,
            _ => 0.0,
        }
    }
    /// Skill-25 performance multiplier contribution.
    pub fn sk25perf(&self) -> f64 {
        20.0 + (2.15 * self.sk(25)).round()
    }
    /// Maximum attainable rank of skill `n`.
    pub fn skill_max(&self, n: usize) -> f64 {
        match n {
            1 => 15.0,
            2 | 5 => 10.0,
            3 | 4 | 6 => 10.0 + self.skillmax,
            7 => 20.0 + self.skillmax,
            8 => 15.0 + self.skillmax,
            9..=11 => 20.0 + self.skillmax,
            12 | 13 | 18 | 19 | 20 | 21 | 22 | 23 | 25 => 30.0 + self.skillmax,
            14 => 15.0 + self.skillmax,
            15 | 16 => 20.0,
            17 => 30.0,
            24 => {
                if self.level >= 160.0 {
                    11.0
                } else {
                    10.0
                }
            }
            _ => 0.0,
        }
    }
    /// Whether skill `n`'s prerequisite rank is met.
    pub fn skill_prereq_met(&self, n: usize) -> bool {
        match n {
            8 => self.sk(6) >= 10.0,
            11 => self.sk(8) >= 15.0,
            16 => self.sk(1) >= 15.0,
            17 => self.sk(15) >= 20.0,
            19 => self.sk(9) >= 20.0,
            21 => self.sk(7) == 20.0 + self.skillmax,
            23 => self.sk(11) >= 20.0,
            _ => true,
        }
    }
    /// Rank tier (0..) of skill `n` for tab-unlock thresholds.
    pub fn skill_rank(&self, n: usize) -> usize {
        match n {
            1..=4 | 6 | 8 | 10 => 1,
            5 | 7 | 9 => 2,
            11..=15 | 23 => 3,
            16..=20 => 4,
            21 | 22 | 25 => 5,
            24 => 6,
            _ => 1,
        }
    }
    /// tabschecker(): cumulative rank-SP thresholds 42/87/207/357/447.
    pub fn tabs_unlocked(&self) -> usize {
        // tabschecker(): cumulative rank SP thresholds 42/87/207/357/447
        let mut tab = 1usize;
        let mut acc = self.rank1sp;
        if acc >= 42.0 {
            tab = 2;
        }
        acc += self.rank2sp;
        if acc >= 87.0 {
            tab = 3;
        }
        acc += self.rank3sp;
        if acc >= 207.0 {
            tab = 4;
        }
        acc += self.rank4sp;
        if acc >= 357.0 {
            tab = 5;
        }
        acc += self.rank5sp;
        if acc >= 447.0 {
            tab = 6;
        }
        tab
    }
}

/// skillinfo_mc field contents for skill n (rollOver scripts of btns 1243..1330, verbatim).
/// Returns (name, level_line, mp_cost, info_a, info_b, this_lv, next_lv, ismore, locked_red).
pub struct SkillInfo {
    // cont789 NEW-69a: Cow fields - name/info_a/info_b/mp are &'static table
    // literals (borrowed, zero alloc); level/this_lv/next_lv are formatted.
    pub name: std::borrow::Cow<'static, str>,
    pub level: String,
    pub mp: std::borrow::Cow<'static, str>,
    pub info_a: std::borrow::Cow<'static, str>,
    pub info_b: std::borrow::Cow<'static, str>,
    pub this_lv: String,
    pub next_lv: String,
    pub red: bool, // prereq-locked: header fields red (16729156), this_lv white
}
/// AS2-integer rendering: rounded decimal, no commas.
pub fn r0(v: f64) -> String {
    format!("{}", v.round() as i64)
}
impl Save {
    /// Static per-skill display/cost data (name, requirements, costs).
    pub fn skill_info(&self, n: usize) -> SkillInfo {
        let lv = self.sk(n);
        let mx = self.skill_max(n);
        let (name, info_a, info_b, passive): (&str, &str, &str, bool) = match n {
            1 => ("Bow Mastery", "Increases your minimum damage.", "", true),
            2 => (
                "Critical Force",
                "Increases damage dealt on critical",
                "hits.",
                true,
            ),
            3 => ("Arrow Blow", "Fires one arrow with authority.", "", false),
            4 => ("Double Shot", "Quickly fires two arrows.", "", false),
            5 => (
                "Critical Chance",
                "Increases chance of performing",
                "a critical hit.",
                true,
            ),
            6 => (
                "Bronze Arrows",
                "Begin each mission with a",
                "number of bronze arrows.",
                true,
            ),
            7 => ("Bow Booster", "Increases bow's wind-up speed", "", true),
            8 => (
                "Steel Arrows",
                "Begin each mission with a",
                "number of steel arrows.",
                true,
            ),
            9 => (
                "Iron Arrow",
                "Fires an arrow that will pierce",
                "through monsters",
                false,
            ),
            10 => (
                "Arrow Bomb",
                "On impact, arrow explodes to",
                "damage nearby monsters.",
                false,
            ),
            11 => (
                "Fury Arrows",
                "Begin each mission with a",
                "number of Fury Arrows.",
                true,
            ),
            12 => (
                "Power Arrow",
                "Fires one arrow to strike with",
                "godly power.",
                false,
            ),
            13 => ("Strafe", "Swiftly fires four arrows.", "", false),
            14 => ("MP Recovery", "Increases rate of MP Recovery", "", true),
            15 => (
                "Power Knockback",
                "Can knockback the enemy farther.",
                "The effect is 1/3rd on bosses.",
                false,
            ),
            16 => (
                "Bow Expertise",
                "Increases your minimum damage",
                "as well as your weapon attack.",
                true,
            ),
            17 => (
                "Dragon Pulse",
                "Can knockback the enemy farther.",
                "The effect is 1/3rd on bosses.",
                false,
            ),
            18 => ("Hurricane", "Fire up to 8 arrows all in a row.", "", false),
            19 => (
                "Pierce Arrow",
                "Fires an arrow that will shred",
                "through monsters.",
                false,
            ),
            20 => (
                "B-55 Arrow",
                "Arrow's power increases the",
                "longer it stays airborne.",
                false,
            ),
            21 => (
                "Advanced Booster",
                "Increases bow's wind-up speed",
                "",
                true,
            ),
            22 => (
                "Skip Arrow",
                "Fires an arrow that skips up",
                "upon hitting a monster.",
                false,
            ),
            23 => (
                "Judgment Arrows",
                "Begin each mission with a",
                "number of Judgment Arrows.",
                true,
            ),
            24 => (
                "Go Outside",
                "Seriously, you've been playing far",
                "too much HunterStory. Or cheating.",
                false,
            ),
            25 => (
                "B55 S.PIKE",
                "A B55 arrow that spikes up",
                "upon hitting a monster.",
                false,
            ),
            _ => ("", "", "", true),
        };
        let mut name_s = std::borrow::Cow::Borrowed(name);
        let mut info_as = std::borrow::Cow::Borrowed(info_a);
        let mut info_bs = std::borrow::Cow::Borrowed(info_b);
        let active = !passive;
        let mp_s: std::borrow::Cow<'static, str> = if n == 24 {
            "???".into()
        } else if active {
            "Active".into()
        } else {
            "Passive".into()
        };
        let at_max = lv >= mx;
        let level_s = if at_max {
            format!("Level: {} (MAX)", r0(lv))
        } else {
            format!("Level: {}/{}", r0(lv), r0(mx))
        };
        let mut next_s = String::new();
        if !at_max {
            next_s = match n {
                1 => format!(
                    "Min. damage: {}% of Max.",
                    ((lv + 1.0) * 10.0 / 3.0).round() as i64 + 10
                ), // SWF Math.round(x)+10 (cont404; was +0.5 double-round)
                2 | 5 => format!(
                    "{}% chance; Critical {}% damage",
                    r0((self.sk(5) + 1.0) * 4.0 + 10.0),
                    r0(self.sk(2) * 10.0 + 100.0)
                ),
                3 => format!(
                    "{} MP; {}% damage",
                    r0(lv + 5.0),
                    r0((lv + 1.0) * 16.0 + 115.0)
                ),
                4 => format!(
                    "{} MP; {}% damage (x2)",
                    r0(lv + 7.0),
                    r0((lv + 1.0) * 6.0 + 55.0)
                ),
                6 => format!("{} bronze arrows; 125% damage", r0((lv + 1.0) * 2.0)),
                7 | 21 => format!(
                    "Full power in {}s",
                    r0((100.0 * self.bowwindmax / (30.0 * (self.bowwindup + 0.015))).round())
                ),
                8 => format!("{} steel arrows; 150% damage", r0((lv + 1.0) * 2.0)),
                9 => format!(
                    "{} MP; {}% damage",
                    r0(((lv + 1.0) / 2.0).round() + 10.0),
                    r0((lv + 1.0) * 4.0 + 60.0)
                ),
                10 => format!(
                    "{} MP; {}% splash damage",
                    r0(((lv + 1.0) / 2.0).round() + 10.0),
                    r0((lv + 1.0) * 4.0 + 20.0)
                ),
                11 => format!("{} Fury Arrows; 175% damage", r0((lv + 1.0) * 2.0)),
                12 => format!(
                    "{} MP; {}% damage",
                    r0(((lv + 1.0) / 2.0).round() + 13.0),
                    r0((lv + 1.0) * 12.0 + 150.0)
                ),
                13 => format!(
                    "{} MP; {}% damage (x4)",
                    r0(((lv + 1.0) / 2.0).round() + 15.0),
                    r0((lv + 1.0) * 2.0 + 40.0)
                ),
                14 => format!(
                    "Recharge {}MP per second",
                    ((self.mprecov + 0.0175) * 300.0).round() / 10.0
                ),
                15 => format!(
                    "25 MP; 200% damage; {} KB distance.",
                    r0((lv + 1.0) * 3.0 + 4.0)
                ),
                16 => format!(
                    "Min. damage: {}% of Max. WATK +{}",
                    r0((lv + 1.0) * 1.5 + 60.0),
                    r0(lv + 1.0)
                ),
                17 => format!(
                    "40 MP; 350% damage; {} KB distance.",
                    r0((lv + 1.0) * 5.0 + 10.0)
                ),
                18 => {
                    let b = (((lv + 1.0) / 6.0).ceil() + 3.0).min(10.0);
                    format!(
                        "{} MP; {}% damage (x{})",
                        r0(lv + 21.0),
                        r0((lv + 1.0) * 2.0 + 40.0),
                        r0(b)
                    )
                }
                19 => format!(
                    "{} MP; {}% damage",
                    r0(lv + 26.0),
                    r0((lv + 1.0) * 13.0 + 60.0)
                ),
                20 => format!(
                    "{} MP; {}%+{}% damage/second",
                    r0(lv + 16.0),
                    r0((lv + 1.0) * 10.0 + 100.0),
                    r0(30.0 + 6.0 * (lv + 1.0))
                ),
                22 => format!(
                    "{} MP; {}% damage",
                    r0((lv + 1.0) * 1.5 + 15.0),
                    r0((lv + 1.0) * 8.0 + 40.0)
                ),
                23 => format!("{} Judgment Arrows; 200% damage", r0((lv + 1.0) * 2.0)),
                24 => outside_text((lv + 1.0) as i64).to_string(),
                25 => format!(
                    "{} MP; {}%+{}% damage/second",
                    r0((lv + 1.0) * 2.0 + 40.0),
                    r0((lv + 1.0) * 2.0 + 25.0),
                    r0(20.0 + (2.15 * (lv + 1.0)).round())
                ),
                _ => String::new(),
            };
            // fix 7/21 decimal formatting verbatim: Math.round(x*100)/100 printed as AS2 number
            if n == 7 || n == 21 {
                let v =
                    (100.0 * self.bowwindmax / (30.0 * (self.bowwindup + 0.015))).round() / 100.0;
                next_s = format!("Full power in {}s", fmt_as2(v));
            }
            if n == 14 {
                let v = ((self.mprecov + 0.0175) * 300.0).round() / 10.0;
                next_s = format!("Recharge {}MP per second", fmt_as2(v));
            }
        }
        let mut this_s = String::new();
        let mut red = false;
        match n {
            1 => {
                this_s = format!(
                    "Min. damage: {}% of Max.",
                    (lv * 10.0 / 3.0).round() as i64 + 10
                )
            } // SWF Math.round(x)+10 (cont404)
            2 | 5 => {
                this_s = format!(
                    "{}% chance; Critical {}% damage",
                    r0(self.sk(5) * 4.0 + 10.0),
                    r0(self.sk(2) * 10.0 + 100.0)
                )
            }
            3 | 4 | 9 | 12 => {
                if lv > 0.0 {
                    this_s = format!(
                        "{} MP; {}% damage",
                        r0(self.sk_mp(n)),
                        r0(self.sk_damage(n))
                    );
                    if n == 4 {
                        this_s.push_str(" (x2)");
                    }
                }
            }
            19 => {
                if self.sk(9) < 20.0 {
                    red = true;
                    this_s = "Level 20 Iron Arrow required.".to_string();
                    next_s.clear();
                } else if lv > 0.0 {
                    this_s = format!(
                        "{} MP; {}% damage",
                        r0(self.sk_mp(19)),
                        r0(self.sk_damage(19))
                    );
                }
            } // 1321 prereq block (cont404; was unconditional)
            10 => {
                if lv > 0.0 {
                    this_s = format!(
                        "{} MP; {}% splash damage",
                        r0(self.sk_mp(10)),
                        r0(self.sk_damage(10))
                    );
                }
            }
            13 => {
                if lv > 0.0 {
                    this_s = format!(
                        "{} MP; {}% damage (x4)",
                        r0(self.sk_mp(13)),
                        r0(self.sk_damage(13))
                    );
                }
            }
            18 => {
                if lv > 0.0 {
                    this_s = format!(
                        "{} MP; {}% damage (x{})",
                        r0(self.sk_mp(18)),
                        r0(self.sk_damage(18)),
                        r0(self.sk_arrows(18))
                    );
                }
            }
            20 => {
                if lv > 0.0 {
                    this_s = format!(
                        "{} MP; {}%+{}% damage/second",
                        r0(self.sk_mp(20)),
                        r0(self.sk_damage(20)),
                        r0(30.0 + 6.0 * lv)
                    );
                }
            }
            6 => {
                if lv > 0.0 {
                    this_s = format!("{} bronze arrows; 125% damage", r0(self.sk_arrows(6)));
                }
            }
            7 | 21 => {
                let v = (100.0 * self.bowwindmax / (30.0 * self.bowwindup)).round() / 100.0;
                this_s = format!("Full power in {}s", fmt_as2(v));
            }
            8 => {
                if lv > 0.0 {
                    this_s = format!("{} steel arrows; 150% damage", r0(self.sk_arrows(8)));
                } else if self.sk(6) < 10.0 {
                    red = true;
                    this_s = "Level 10 Bronze Arrows required.".to_string();
                    next_s.clear();
                }
            }
            11 => {
                if lv > 0.0 {
                    this_s = format!("{} Fury Arrows; 175% damage", r0(self.sk_arrows(11)));
                } else if self.sk(8) < 15.0 {
                    red = true;
                    this_s = "Level 15 Steel Arrows required.".to_string();
                    next_s.clear();
                }
            }
            14 => {
                let v = (self.mprecov * 300.0).round() / 10.0;
                this_s = format!("Recharge {}MP per second", fmt_as2(v));
            }
            15 => {
                if lv > 0.0 {
                    this_s = format!("25 MP; 200% damage; {} KB distance.", r0(self.sk_kb(15)));
                }
            }
            16 => {
                if lv > 0.0 {
                    this_s = format!(
                        "Min. damage: {}% of Max. WATK +{}",
                        r0(lv * 1.5 + 60.0),
                        r0(lv)
                    );
                } else if self.sk(1) < 15.0 {
                    red = true;
                    this_s = "Level 15 Bow Mastery required.".to_string();
                    next_s.clear();
                }
            }
            17 => {
                if lv > 0.0 {
                    this_s = format!("40 MP; 350% damage; {} KB distance.", r0(self.sk_kb(17)));
                } else if self.sk(15) < 20.0 {
                    red = true;
                    this_s = "Level 20 Power Knockback required.".to_string();
                    next_s.clear();
                }
            }
            22 => {
                this_s = format!(
                    "{} MP; {}% damage",
                    r0(self.sk_mp(22)),
                    r0(self.sk_damage(22))
                );
            }
            25 => {
                if lv > 0.0 {
                    this_s = format!(
                        "{} MP; {}%+{}% damage/second",
                        r0(self.sk_mp(25)),
                        r0(self.sk_damage(25)),
                        r0(self.sk25perf())
                    );
                }
            }
            23 => {
                if lv > 0.0 {
                    this_s = format!("{} Judgment Arrows; 200% damage", r0(self.sk_arrows(23)));
                } else if self.sk(11) < 20.0 {
                    red = true;
                    this_s = "Level 20 Fury Arrows required.".to_string();
                    next_s.clear();
                }
            }
            24 => {
                if lv > 0.0 {
                    this_s = outside_text(lv as i64).to_string();
                }
                if self.level >= 160.0 && lv >= 10.0 {
                    name_s = "Ascend".into();
                    info_as = "Lets you take the ascendance".into();
                    info_bs = "test from the curiosity shop.".into();
                }
            }
            _ => {}
        }
        if n == 21 {
            // SWF bug verbatim: prereq-red block runs, then unconditional thislv overwrite follows:
            // keep red flag only when prereq unmet AND ... files show thislv always overwritten; replicate final state.
            red = false;
        }
        SkillInfo {
            name: name_s,
            level: level_s,
            mp: mp_s,
            info_a: info_as,
            info_b: info_bs,
            this_lv: this_s,
            next_lv: next_s,
            red,
        }
    }
}
/// AS2 Number::toString: Infinity/-Infinity/NaN spelled out.
pub fn fmt_as2(v: f64) -> String {
    // AS2 Number::toString: Infinity/-Infinity/NaN spelled out (Rust Display gives inf/NaN)
    if v.is_infinite() {
        return if v > 0.0 {
            "Infinity".into()
        } else {
            "-Infinity".into()
        };
    }
    if v.is_nan() {
        return "NaN".into();
    }
    if (v - v.round()).abs() < 0.001 {
        format!("{}", v.round() as i64)
    } else {
        format!("{}", v)
    }
}
/// Skill-info "outside" hint text by skill index.
pub fn outside_text(i: i64) -> &'static str {
    match i {
        1 => "14% chance of making new friends",
        2 => "Passive Vitamin D recovery",
        3 => "MP -0; Calories -200",
        4 => "Increased Social EXP for 1 hour",
        5 => "Tan Level +2",
        6 => "67% chance of finding a 'Fresh Air'",
        7 => "Muscle Strength +10%",
        8 => "Bellyflop Splash -22%",
        9 => "+1 Life",
        10 => "</hunterstory>",
        11 => "<hunterstory>",
        _ => "",
    }
}

#[cfg(test)]
mod partial_load_tests {
    use super::*;
    #[test]
    fn pre75_save_is_cleared_like_sw_f() {
        // SWF frame1: lastver<75 -> my_so.clear() + defaults. Nothing (badges, skills, mesos,
        // mission grades) may survive.
        let j = r#"{"lastver":74.0,"level":99.0,"mesos":123456.0,"yourbow":30.0,"sk":[0,5,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],"badges":{"1":true,"50":true},"missiongrade":{"1":1.0},"missionscore":{"1":9999.0},"alltotalkills":777.0}"#;
        let mut s: Save = serde_json::from_str(j).expect("deserialize");
        s.migrate(&mut || 0.5);
        assert_eq!(s.lastver, 122.0);
        assert_eq!(s.level, 1.0);
        assert_eq!(s.mesos, 0.0);
        assert_eq!(s.sk[1], 0.0);
        assert!(!s.badge("1") && !s.badge("50"));
        // <104 step seeds missiongrade77=1 (SWF verbatim); the pre-75 grade "1" must be gone
        assert_eq!(s.missiongrade.get("1"), None);
        assert_eq!(s.missiongrade.get("77"), Some(&1.0));
        assert!(s.missionscore.is_empty());
        assert_eq!(s.alltotalkills, 0.0);
        assert_eq!(s.yourbow, 1.0);
        assert_eq!(s.watk, 20.0);
    }
    #[test]
    fn migration_115_clears_badge_seen() {
        // SWF <115: badge{i}r=false for i in 1..100 (seen flags)
        let j = r#"{"lastver":114.0,"badge_seen":{"1":true,"2":true},"level":20.0}"#;
        let mut s: Save = serde_json::from_str(j).expect("deserialize");
        s.migrate(&mut || 0.5);
        assert!(s.badge_seen.is_empty());
        assert_eq!(s.lastver, 122.0);
        assert_eq!(s.level, 20.0); // non-<115 effects preserved
    }
    #[test]
    fn early_supporter_badge_time_grant() {
        // SWF frame_1 tail: if(Date.getTime() < releaseTime+3900000) { badgex2=true; hasxbadge=true }
        let mut s = Save {
            lastver: 122.0,
            ..Default::default()
        };
        s.migrate_with_now(&mut || 0.5, 1_203_900_052_670 + 3_899_999);
        assert!(s.badgx[1] && s.hasxbadge, "before limit grants x2");
        let mut s2 = Save {
            lastver: 122.0,
            ..Default::default()
        };
        s2.migrate_with_now(&mut || 0.5, 1_203_900_052_670 + 3_900_000);
        assert!(
            !s2.badgx[1] && !s2.hasxbadge,
            "at/after limit no grant (strict <)"
        );
    }
    #[test]
    fn rich_save_roundtrips_field_for_field() {
        // Serialize a fully-populated save, reload, assert equality on rich fields,
        // and assert migrate() at lastver=122 is a no-op (idempotent).
        let mut s = Save {
            lastver: 122.0,
            level: 137.0,
            mesos: 123456789.0,
            totalgp: 4321.0,
            totalscore: 9.9e12,
            dex: 1234.0,
            watk: 99.0,
            damage: 5432.5,
            expbonus: 3.0,
            mesobonus: 7.0,
            spbonus: 11.0,
            dexbonus: 2.0,
            skillmax: 4.0,
            ascents: 21.0,
            spresets: 6.0,
            bowsbought: 17.0,
            badgeviews: 130.0,
            yourbow: 33.0,
            pageoffset: 15.0,
            bowpageoffset: 20.0,
            badgepageoffset: 2.0,
            alltotalkills: 777777.0,
            alltotaldamage: 8.8e9,
            alltotalpoints: 5.5e11,
            alltotalcrits: 424242.0,
            badgx: [true, false, true, true],
            hasxbadge: true,
            crovykicksbutt: false,
            keyconfig: [14.0, 2.0, 7.0, 1.0, 9.0, 5.0],
            keyconfigskno: [
                "25".into(),
                "03".into(),
                "13".into(),
                "00".into(),
                "17".into(),
                "10".into(),
            ],
            nagme: true,
            secondchance: true,
            specialty: 16777215.0,
            ascends: Some(8.0),
            ..Default::default()
        };
        s.sk[1] = 15.0;
        s.sk[16] = 20.0;
        s.sk[24] = 11.0;
        s.sk[25] = 30.0;
        s.set_badge("1");
        s.set_badge("47");
        s.set_badge("83");
        s.set_badge("86");
        s.badge_seen.insert("1".into(), true);
        s.badge_seen.insert("x3".into(), true);
        s.missiongrade.insert("1".into(), 1.0);
        s.missiongrade.insert("80".into(), 3.0);
        s.missionscore.insert("1".into(), 999999.0);
        s.missionid = "80".into();
        s.canzakum = true;
        let j = serde_json::to_string(&s).unwrap();
        let mut back: Save = serde_json::from_str(&j).unwrap();
        assert_eq!(back.level, 137.0);
        assert_eq!(back.mesos, 123456789.0);
        assert_eq!(back.totalscore, 9.9e12);
        assert_eq!(back.damage, 5432.5);
        assert_eq!(back.ascents, 21.0);
        assert_eq!(back.bowsbought, 17.0);
        assert_eq!(back.alltotalkills, 777777.0);
        assert_eq!(back.alltotalcrits, 424242.0);
        assert_eq!(back.badgx, [true, false, true, true]);
        assert!(back.hasxbadge && !back.crovykicksbutt);
        assert_eq!(back.keyconfig, [14.0, 2.0, 7.0, 1.0, 9.0, 5.0]);
        assert_eq!(back.keyconfigskno[2], "13");
        assert!(back.nagme && back.secondchance);
        assert_eq!(back.specialty, 16777215.0);
        assert_eq!(back.sk(1), 15.0);
        assert_eq!(back.sk(16), 20.0);
        assert_eq!(back.sk(24), 11.0);
        assert!(back.badge("47") && back.badge("83") && back.badge("86"));
        assert!(back.badge_seen.get("1").copied().unwrap_or(false));
        assert!(back.badge_seen.get("x3").copied().unwrap_or(false));
        assert_eq!(back.missiongrade.get("80"), Some(&3.0));
        assert_eq!(back.missionscore.get("1"), Some(&999999.0));
        assert_eq!(back.missionid, "80");
        assert!(back.canzakum);
        assert_eq!(
            back.ascends,
            Some(8.0),
            "legacy ascends key survives JSON round-trip"
        );
        // fresh save: ascends absent/null -> None (undefined semantics preserved)
        let fresh_json = serde_json::to_string(&Save::default()).unwrap();
        let fresh_back: Save = serde_json::from_str(&fresh_json).unwrap();
        assert_eq!(fresh_back.ascends, None);
        let before = serde_json::to_string(&back).unwrap();
        back.migrate(&mut || 0.5);
        assert_eq!(
            serde_json::to_string(&back).unwrap(),
            before,
            "migrate must be idempotent at lastver 122"
        );
    }
    #[test]
    fn partial_json_loads_with_defaults() {
        // older save missing newer fields (quality, skilltab, badges...) must not reset progress
        let j = r#"{"lastver":122.0,"level":42.0,"mesos":777.0,"yourbow":9.0,"exptnl":6.0}"#;
        let s: Save = serde_json::from_str(j).expect("partial save must deserialize");
        assert_eq!(s.level, 42.0);
        assert_eq!(s.mesos, 777.0);
        assert_eq!(s.yourbow, 9.0);
        assert_eq!(s.quality, QUAL_NEW); // container default = Save::default() (New)
        assert_eq!(s.skilltab, 1); // field fn default
        assert!(s.badges.is_empty());
    }

    #[test]
    fn pure_helpers_match_swf_literals() {
        // cont924 cycle6: pin the small pure helpers (defaults, r0, outside_text).
        assert_eq!(default_skilltab(), 1);
        assert_eq!(default_quality(), QUAL_NEW);
        assert_eq!(normalise_quality(0), QUAL_ORIGINAL);
        assert_eq!(normalise_quality(1), QUAL_NEW);
        assert_eq!(normalise_quality(2), QUAL_NEW);
        assert_eq!(normalise_quality(3), QUAL_NEW);
        assert_eq!(r0(2.4), "2");
        assert_eq!(r0(2.5), "3"); // f64::round: half away from zero
        assert_eq!(r0(-2.5), "-3");
        assert_eq!(r0(0.0), "0");
        assert_eq!(outside_text(1), "14% chance of making new friends");
        assert_eq!(outside_text(9), "+1 Life");
        assert_eq!(outside_text(10), "</hunterstory>");
        assert_eq!(outside_text(11), "<hunterstory>");
        assert_eq!(outside_text(0), "");
        assert_eq!(outside_text(12), "");
        assert_eq!(outside_text(-7), "");
    }
}
