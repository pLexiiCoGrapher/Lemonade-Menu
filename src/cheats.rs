//! Hooks in the game's code and what the cheats do there (`crate::title`, `crate::state`).
//!
//! Hot detours (`can_take_damage`, `apply_stat_bar_delta`, `set_stat_bar_value`,
//! `is_infinite_stamina`, `set_wanted_level`, `mark_cheat_used`) perform only
//! lock-free atomic checks against cached entity/bar pointers refreshed once per
//! frame on the title's main update thread (`tick`). Native damage-proof bit
//! updates and queued actions (built-in cheats, vehicle spawns, wanted clear,
//! vehicle repair, bar refills, clock freeze) execute exclusively inside `tick`
//! after the frame's job graph has completed.

use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::joaat;
use crate::state::{PendingOp, Toggle, VehiclePreset, Weapon, model_hash};
use crate::title::{self, Cheats};

/// Native invincible bit in `CEntityDamageProofsComponent` (`+damage_proofs_flags_at`).
const PROOF_INVINCIBLE: u32 = 0x10;
/// Lower 22-bit sentinel returned by `lookup_model` when a hash is not in the model table.
const MODEL_IDX_INVALID: u32 = 0x3F_FFFF;
/// Low 3-bit model type tag in `CModelInfo` (`+model_info_type_at`) for vehicles.
const MODEL_TYPE_VEHICLE: u8 = 5;
/// Low 17-bit index mask / invalid sentinel for title entity IDs.
const ENTITY_ID_INDEX_MASK: u32 = 0x1_FFFF;
/// Max in-game ticks (~5 s at 60 fps) to wait for an async cheat vehicle spawn to finish streaming.
const VEHICLE_SETTLE_TIMEOUT_TICKS: u32 = 300;
/// Ground probe distances (m) when settling cheat-spawned vehicles (`0x143011FA0` spawns
/// at `player_z + 2.0 m`, outside `CVehicle::SetOnGroundProperly`'s default ±1.0 m probe).
const VEHICLE_GROUND_UP_DIST: f32 = 0.5;
const VEHICLE_GROUND_DOWN_DIST: f32 = 100.0;

/// Parameter block passed to `CVehicle::PlaceOnGround` (`0x140F26870`), matching the
/// 240-byte, 16-byte-aligned stack layout built by `0x141CC8570` / `0x144C36EC0`.
#[repr(C, align(16))]
struct PlaceOnGroundParams {
    mat: [[f32; 4]; 4],
    _flag_40: u8,
    _pad_41: [u8; 3],
    model_idx: u32,
    _ptr_48: u64,
    _flag_50: u8,
    _pad_51: [u8; 7],
    _vec_58: [u8; 16],
    _u32_68: u32,
    up_dist: f32,
    down_dist: f32,
    _u32_74: u32,
    flags_78: u16,
    flags_7a: [u8; 4],
    _pad_7e: [u8; 2],
    _neg1_80: u32,
    _flag_84: u8,
    _pad_85: [u8; 3],
    mode: u32,
    _pad_8c: u32,
    sub_mat: [[f32; 4]; 4],
    sub_ptr: u64,
    _sub_pad_d8: u64,
    extra_e0: u64,
    _pad_e8: u64,
}

impl PlaceOnGroundParams {
    fn new(up_dist: f32, down_dist: f32) -> Self {
        let identity = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 0.0],
        ];
        Self {
            mat: identity,
            _flag_40: 0,
            _pad_41: [0; 3],
            model_idx: MODEL_IDX_INVALID,
            _ptr_48: 0,
            _flag_50: 0,
            _pad_51: [0; 7],
            _vec_58: [0; 16],
            _u32_68: 0,
            up_dist,
            down_dist,
            _u32_74: 0,
            flags_78: 0x0100,
            flags_7a: [0; 4],
            _pad_7e: [0; 2],
            _neg1_80: u32::MAX,
            _flag_84: 0,
            _pad_85: [0; 3],
            mode: 0,
            _pad_8c: 0,
            sub_mat: identity,
            sub_ptr: 0,
            _sub_pad_d8: 0,
            extra_e0: 0,
            _pad_e8: 0,
        }
    }
}

/// Reason the title gives for items it hands to a ped (title+0x2D2F99E).
const REASON_GIVEN: u32 = 0x9311_19C0;
/// Most items and ammo kinds read from an inventory; past these it is not one.
const MAX_ITEMS: usize = 1024;
const MAX_AMMO_SLOTS: usize = 64;
/// What `get_max_ammo` answers for ammo without a limit.
const NO_LIMIT: i64 = -1;
/// What a refill gives of ammo without a limit.
const UNLIMITED_REFILL: i64 = 999;
/// The kind of item the title does not count, at `find_item_def` + 0xC (title+0x43C002B).
const ITEM_UNCOUNTED: u32 = 0x52C1_A636;

/// Criminal profile stage at which the title itself no longer changes the value.
const PROFILE_PERMANENT: i32 = 3;
/// The title's money item, `currency_cash`.
const ITEM_CASH: u32 = 0x7C40_7083;
/// The slot set of the BuckMe account: the title counts what changes in it (title+0x18D6B57)
/// as the amount it then reports under the hash of `buckme` (title+0xB7CE23).
const BUCKME_SLOT_SET: u32 = 0x545A_A73A;
/// Slot sets money is kept in, as the title's balance getters name them, for the probe.
const MONEY_SLOT_SETS: [u32; 5] = [0x96F2_DE61, BUCKME_SLOT_SET, 0x3CC9_BCDC, 0x0606_76CB, 0xA176_8710];
/// Who the message says the BuckMe money is from.
const BUCKME_SENDER: &str = "pLexii";
/// The balance to reach if the title has no limit, or a higher one.
const MOST_MONEY: i64 = 999_999_999;
/// Ticks between two reads of the probe.
const PROBE_TICKS: usize = 60;

/// The clothing tag that says what a component is (title+0x3E47C30).
const TAG_TYPE: u32 = 0x2D49_7CDB;
/// Most items read from an outfit; the title itself refuses a request of more.
const MAX_OUTFIT_ITEMS: usize = 0xFF;
/// A top, a bottom and shoes.
const MIN_GARMENTS: usize = 3;

/// A callback the title copies: a context and the title functions that use it.
#[repr(C)]
struct TitleCallback {
    context: usize,
    invoke: usize,
    copy: usize,
    drop: usize,
}

/// Request of `add_weapon`, as the title's own callers build it (title+0x2D2F810).
#[repr(C, align(16))]
struct AddWeaponRequest {
    /// 1 when the title has put a table in the request, which its caller frees.
    has_table: u8,
    _01: [u8; 0x17],
    table: usize,
    _20: [u8; 0x40],
    /// A `WEAPONPRESET_*`, which names the spec itself; 0 to go by `spec_hash`.
    preset_hash: u32,
    spec_hash: u32,
    _68: [u8; 8],
    reason: u32,
    ammo: i32,
    flags: u32,
    _7c: [u8; 0x14],
}

impl AddWeaponRequest {
    fn new(preset_hash: u32, spec_hash: u32, ammo: i32) -> Self {
        Self {
            has_table: 0,
            _01: [0; 0x17],
            table: 0,
            _20: [0; 0x40],
            preset_hash,
            spec_hash,
            _68: [0; 8],
            reason: REASON_GIVEN,
            ammo,
            flags: 0xA121_2100,
            _7c: [0; 0x14],
        }
    }
}

/// An empty callback for `add_weapon`: its three functions, at 0x50, are null.
#[repr(C, align(16))]
struct NoCallback([u8; 0x70]);

/// A place for an item, as `place_item` lists them.
#[repr(C)]
#[derive(Clone, Copy)]
struct ItemPlace {
    parent: [u64; 2],
    _10: [u64; 2],
    amount: i64,
    _28: u64,
    slot: u32,
    _34: u32,
}

/// The list `place_item` fills: its entries are in the list itself until they are too many.
#[repr(C, align(16))]
struct ItemPlaces {
    capacity: u32,
    count: u32,
    entries: *mut ItemPlace,
    own: [ItemPlace; 4],
}

/// Storage for the title's item transaction, which is 0x1E8 bytes.
#[repr(C, align(16))]
struct Transaction([u8; 0x1F0]);

/// A 16-byte item GUID, aligned as the title reads them.
#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct Guid([u64; 2]);

struct At {
    c: Cheats,
    base: usize,
}

static AT: OnceLock<At> = OnceLock::new();

// Original trampolines populated by `crate::detour`.
static ORIG_CAN_TAKE_DAMAGE: AtomicUsize = AtomicUsize::new(0);
static ORIG_APPLY_STAT_BAR_DELTA: AtomicUsize = AtomicUsize::new(0);
static ORIG_SET_STAT_BAR_VALUE: AtomicUsize = AtomicUsize::new(0);
static ORIG_IS_INFINITE_STAMINA: AtomicUsize = AtomicUsize::new(0);
static ORIG_UPDATE_STAT_BAR: AtomicUsize = AtomicUsize::new(0);
static ORIG_SET_WANTED_LEVEL: AtomicUsize = AtomicUsize::new(0);
static ORIG_MARK_CHEAT_USED: AtomicUsize = AtomicUsize::new(0);
static ORIG_DENT_VEHICLE_ON_CONTACT: AtomicUsize = AtomicUsize::new(0);
static ORIG_DENT_VEHICLE: AtomicUsize = AtomicUsize::new(0);
static ORIG_BREAK_VEHICLE_PART: AtomicUsize = AtomicUsize::new(0);

// Cached local player entity & stat bar pointers refreshed each in-game tick.
static PLAYER_PED: AtomicUsize = AtomicUsize::new(0);
static PLAYER_VEH: AtomicUsize = AtomicUsize::new(0);
static PLAYER_HEALTH_BAR: AtomicUsize = AtomicUsize::new(0);

// The player bars kept full now, by slot, 0 where none. See `At::hold_bars`.
static HELD_BARS: [AtomicUsize; BAR_SLOTS] = [const { AtomicUsize::new(0) }; BAR_SLOTS];
// The bars whose maximum was raised, to give it back.
static RAISED_BARS: Mutex<[Raised; BAR_SLOTS]> = Mutex::new([Raised::NONE; BAR_SLOTS]);
static ANY_RAISED: AtomicBool = AtomicBool::new(false);

static PLAYER_VEH_HEALTH_BAR: AtomicUsize = AtomicUsize::new(0);
static PLAYER_VEH_HEALTH_BAR_57: AtomicUsize = AtomicUsize::new(0);
/// The vehicle's body component, by which the title breaks parts off.
static PLAYER_VEH_BODY: AtomicUsize = AtomicUsize::new(0);
/// The invincible vehicle was hit since the last tick. Set from the title's physics threads.
static PLAYER_VEH_HIT: AtomicBool = AtomicBool::new(false);
static TOUCH_UP: Mutex<TouchUp> = Mutex::new(TouchUp::NONE);

// Body armor of the weapon packs: health points it still absorbs, as `f32` bits, and the
// entity ID of the ped it was given to. The title's own armor only works through worn
// clothes, so this one is kept here and lives until used up, death or a change of ped.
static ARMOR: AtomicU32 = AtomicU32::new(0);
static ARMOR_PED: AtomicU32 = AtomicU32::new(0);

// Packed state for native `PROOF_INVINCIBLE` tracking on ped / vehicle:
// 0 => not active; otherwise `(1 << 33) | ((had_native as u64) << 32) | (entity_id as u64)`.
static GOD_PROOF_PED: AtomicU64 = AtomicU64::new(0);
static GOD_PROOF_VEH: AtomicU64 = AtomicU64::new(0);

// Packed state for post-spawn cheat vehicle ground-snap + physics-wake watcher:
// 0 => idle; otherwise `((remaining_ticks as u64) << 32) | (prev_entity_id as u64)`.
static PENDING_VEHICLE_SETTLE: AtomicU64 = AtomicU64::new(0);

// Rotating cursors so repeated vehicle spawns cycle through available models.
static PRESET_SPAWN_CURSOR: AtomicUsize = AtomicUsize::new(0);
static POOL_SPAWN_CURSOR: AtomicUsize = AtomicUsize::new(0);

/// Ticks without a hit before the invincible vehicle is touched up.
const TOUCH_UP_QUIET_TICKS: u32 = 15;
/// Most ticks from a hit to the touch-up, for a vehicle that is hit all the time.
const TOUCH_UP_MAX_TICKS: u32 = 90;

/// When to repair the invincible vehicle after a hit. Dents and lost parts are prevented, but
/// a hit still marks the paint, and the title's repair takes those marks away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TouchUp {
    /// Ticks since the first hit that is not repaired yet, 0 if there is none.
    since_first: u32,
    /// Ticks since the last hit.
    since_last: u32,
}

impl TouchUp {
    const NONE: Self = Self { since_first: 0, since_last: 0 };

    /// Counts a tick; true when the vehicle is to be repaired in it.
    fn step(&mut self, hit: bool) -> bool {
        if self.since_first == 0 && !hit {
            return false;
        }
        self.since_first += 1;
        self.since_last = if hit { 0 } else { self.since_last + 1 };
        let due = self.since_last >= TOUCH_UP_QUIET_TICKS || self.since_first >= TOUCH_UP_MAX_TICKS;
        if due {
            *self = Self::NONE;
        }
        due
    }
}

/// Health (two), stamina (two) and one per ability.
const BAR_SLOTS: usize = 6;
/// Most a bar grows, for one whose upper limit is no real limit.
const MAX_RAISE: f32 = 4.0;

/// A bar whose base maximum was raised.
#[derive(Clone, Copy)]
struct Raised {
    bar: usize,
    /// Its base before.
    original: f32,
    /// Its base as the title stored it after.
    raised: f32,
}

impl Raised {
    const NONE: Self = Self { bar: 0, original: 0.0, raised: 0.0 };

    /// Whether this is still the bar as we left it, not a new one or one the title has set.
    fn is_current(&self, bar: usize, base: f32) -> bool {
        self.bar != 0 && self.bar == bar && (base - self.raised).abs() <= self.raised.abs() * 0.001
    }
}

/// The base that brings a bar to the title's own upper limit; `base` if there is no room.
fn raised_base(base: f32, cap: f32) -> f32 {
    if base.is_finite() && base > 0.0 && cap > base { cap.min(base * MAX_RAISE) } else { base }
}

/// Splits a loss of `delta` (negative) health between `armor` and the ped: the armor left,
/// and the loss that goes through.
fn absorb(armor: f32, delta: f32) -> (f32, f32) {
    let taken = armor.min(-delta);
    (armor - taken, delta + taken)
}

/// Whether ammo of which the ped has `have` is to be filled, and to what amount. `most` is
/// what `get_max_ammo` answers; `counted` is whether the title counts the item at all.
fn refill_target(have: i64, most: i64, counted: bool) -> Option<i64> {
    let target = if most == NO_LIMIT && counted { UNLIMITED_REFILL } else { most };
    (target > have && target <= i64::from(i32::MAX)).then_some(target)
}

/// What to add to a balance of `have` to fill it, if anything. `most` is what
/// `get_max_ammo` answers for money: 0 when the slot set does not take it.
fn money_to_add(have: i64, most: i64) -> Option<i64> {
    let target = if most == NO_LIMIT { MOST_MONEY } else { most.min(MOST_MONEY) };
    (have >= 0 && target > have).then(|| target - have)
}

/// How many ticks a payment may take to show up in the balance.
const PAYMENT_TIMEOUT_TICKS: u32 = 300;

/// Money submitted to the title that its balance does not show yet.
struct Payment {
    ped_id: u32,
    have: i64,
    placed: i64,
    ticks: u32,
}

#[derive(Debug, PartialEq)]
enum Arrival {
    Wait,
    Came { added: i64, now: i64 },
    Missing,
}

impl Payment {
    /// One tick with the balance `now`, or none if the character is gone.
    fn step(&mut self, now: Option<i64>) -> Arrival {
        let Some(now) = now else { return Arrival::Missing };
        self.ticks = self.ticks.saturating_sub(1);
        let added = now - self.have;
        // It can come in parts: wait for all of it, and settle for less at the end.
        if added >= self.placed || (self.ticks == 0 && added > 0) {
            Arrival::Came { added, now }
        } else if self.ticks == 0 {
            Arrival::Missing
        } else {
            Arrival::Wait
        }
    }
}

static AWAITED_PAYMENT: Mutex<Option<Payment>> = Mutex::new(None);
static PAYMENT_AWAITED: AtomicBool = AtomicBool::new(false);

fn awaited_payment() -> std::sync::MutexGuard<'static, Option<Payment>> {
    AWAITED_PAYMENT.lock().unwrap_or_else(|e| e.into_inner())
}

/// `amount` as `$1,234,567`.
fn dollars(amount: i64) -> String {
    let digits = amount.unsigned_abs().to_string();
    let mut out = String::from(if amount < 0 { "-$" } else { "$" });
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn pack_proof_state(entity_id: u32, had_native: bool) -> u64 {
    (1u64 << 33) | (u64::from(had_native) << 32) | u64::from(entity_id)
}

fn unpack_proof_state(raw: u64) -> Option<(u32, bool)> {
    (raw != 0).then_some((raw as u32, (raw >> 32) & 1 != 0))
}

fn pack_settle_state(remaining_ticks: u32, prev_id: u32) -> u64 {
    if remaining_ticks == 0 {
        0
    } else {
        (u64::from(remaining_ticks) << 32) | u64::from(prev_id)
    }
}

fn unpack_settle_state(raw: u64) -> Option<(u32, u32)> {
    let remaining = (raw >> 32) as u32;
    (remaining != 0).then_some((remaining, raw as u32))
}

/// # Safety
/// `addr` must be readable for `T`.
unsafe fn read_unaligned<T: Copy>(addr: usize) -> T {
    unsafe { (addr as *const T).read_unaligned() }
}

/// # Safety
/// `addr` must be writable for `T`.
unsafe fn write_unaligned<T: Copy>(addr: usize, value: T) {
    unsafe { (addr as *mut T).write_unaligned(value) }
}

impl At {
    fn ptr(&self, rva: usize) -> usize {
        self.base + rva
    }

    unsafe fn execute_cheat(&self, cheat_id: i32) {
        let f: extern "system" fn(*const i32) =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.execute_cheat)) };
        f(&raw const cheat_id);
    }

    unsafe fn spawn_cheat_vehicle(&self, hash: u64) {
        let f: extern "system" fn(u64) =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.spawn_cheat_vehicle)) };
        f(hash);
    }

    unsafe fn lookup_model(&self, hash: u64, out_idx: &mut u32) -> usize {
        let f: extern "system" fn(u64, *mut u32, u8) -> usize =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.lookup_model)) };
        *out_idx = MODEL_IDX_INVALID;
        f(hash, out_idx, 0)
    }

    unsafe fn get_entity_by_id(&self, entity_id: u32) -> usize {
        let f: extern "system" fn(u32) -> usize =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.get_entity_by_id)) };
        f(entity_id)
    }

    unsafe fn place_vehicle_on_ground(&self, vehicle: usize, up_dist: f32, down_dist: f32) -> bool {
        let place: extern "system" fn(usize, *const PlaceOnGroundParams) -> u8 =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.place_vehicle_on_ground)) };
        let dtor: extern "system" fn(*mut [[f32; 4]; 4]) =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.place_on_ground_params_dtor)) };
        let mut params = PlaceOnGroundParams::new(up_dist, down_dist);
        let ok = place(vehicle, &raw const params) != 0;
        dtor(&raw mut params.sub_mat);
        ok
    }

    unsafe fn activate_entity_physics(&self, entity: usize) {
        let f: extern "system" fn(usize) =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.activate_entity_physics)) };
        f(entity);
    }

    unsafe fn set_wanted_helper(&self, ped: usize, level: i32) {
        let f: extern "system" fn(usize, i32) =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.set_wanted_helper)) };
        f(ped, level);
    }

    /// The body component of `vehicle`, 0 if there is none.
    unsafe fn vehicle_body_of(&self, vehicle: usize) -> usize {
        if vehicle == 0 {
            return 0;
        }
        // SAFETY: a live vehicle entity on the title's main thread, as in `health_bars_of`.
        unsafe {
            let id = read_unaligned::<u32>(vehicle + self.c.globals.entity_id_at);
            let f: extern "system" fn(u32) -> usize =
                std::mem::transmute(self.ptr(self.c.calls.get_vehicle_body_comp));
            f(id)
        }
    }

    unsafe fn vehicle_repair(&self, vehicle: usize) {
        let f: extern "system" fn(usize) =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.vehicle_repair)) };
        f(vehicle);
    }

    unsafe fn get_health_comp(&self, entity_id: u32) -> usize {
        let f: extern "system" fn(u32) -> usize =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.get_health_comp)) };
        f(entity_id)
    }

    unsafe fn get_entity_health_comp(&self, entity_id: u32) -> usize {
        let f: extern "system" fn(u32) -> usize =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.get_entity_health_comp)) };
        f(entity_id)
    }

    unsafe fn get_damage_proofs_comp(&self, entity_id: u32) -> usize {
        let f: extern "system" fn(u32) -> usize =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.get_damage_proofs_comp)) };
        f(entity_id)
    }

    unsafe fn get_ped_focus_comp(&self, ped_id: u32) -> usize {
        let f: extern "system" fn(u32) -> usize =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.get_ped_focus_comp)) };
        f(ped_id)
    }

    unsafe fn refill_stat_bar(&self, bar: usize) {
        let f: extern "system" fn(usize) =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.refill_stat_bar)) };
        f(bar);
    }

    unsafe fn pause_clock(&self, paused: bool) {
        let f: extern "system" fn(u8) =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.pause_clock)) };
        f(u8::from(paused));
    }

    /// The inventory of `ped`, or 0.
    unsafe fn inventory_of(&self, ped: usize) -> usize {
        let f: extern "system" fn(u32) -> usize =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.get_inventory)) };
        f(unsafe { read_unaligned::<u32>(ped + self.c.globals.entity_id_at) })
    }

    /// The hashes of the ammo the weapons in `inv` take, each once.
    unsafe fn carried_ammo(&self, inv: usize) -> Vec<u32> {
        let g = &self.c.globals;
        let count = unsafe { read_unaligned::<u32>(inv + g.inventory_count_at) } as usize;
        let items = unsafe { read_unaligned::<usize>(inv + g.inventory_array_at) };
        let mut kinds = Vec::new();
        if items == 0 || count > MAX_ITEMS {
            return kinds;
        }
        // Item, its spec, its type, and the type's ammo slots, as title+0x4AB4C7C reads them.
        let field = |p: usize, at: usize| if p == 0 { 0 } else { unsafe { read_unaligned::<usize>(p + at) } };
        for i in 0..count {
            let kind = field(field(field(items, i * 8), 0x78), 0x28);
            if kind == 0 {
                continue;
            }
            let slots = field(kind, 0x110);
            let n = unsafe { read_unaligned::<u16>(kind + 0x118) } as usize;
            if slots == 0 || n > MAX_AMMO_SLOTS {
                continue;
            }
            for s in 0..n {
                let ammo = field(field(slots, s * 8), 0x28);
                if ammo == 0 {
                    continue;
                }
                let hash = unsafe { read_unaligned::<u32>(ammo + 0x20) };
                if hash != 0 && !kinds.contains(&hash) {
                    kinds.push(hash);
                }
            }
        }
        kinds
    }

    /// Fills every kind of ammo the ped's weapons take to its maximum.
    unsafe fn refill_ammo(&self, ped: usize) {
        let inv = unsafe { self.inventory_of(ped) };
        if inv == 0 {
            tracing::warn!("cheats: refill ammo: the player has no inventory");
            return;
        }
        let total: extern "system" fn(usize, u32) -> i32 =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.get_ammo_total)) };
        let max: extern "system" fn(usize, u32, usize) -> i64 =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.get_max_ammo)) };
        let set: extern "system" fn(usize, *mut u32, u32, i64, u32) =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.set_ammo_total)) };
        let find_def: extern "system" fn(usize, u32) -> usize =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.find_item_def)) };
        let defs = unsafe { read_unaligned::<usize>(self.ptr(self.c.globals.item_defs)) };
        let items = inv + self.c.globals.inventory_items_at;
        // Listed in full first: setting an amount may change what the list is read from.
        let kinds = unsafe { self.carried_ammo(inv) };
        let mut filled = 0;
        let mut detail = String::new();
        for &hash in &kinds {
            use std::fmt::Write;
            let (have, most) = (i64::from(total(items, hash)), max(inv, hash, 0));
            let def = if defs == 0 { 0 } else { find_def(defs, hash) };
            let counted = def != 0 && unsafe { read_unaligned::<u32>(def + 0xC) } != ITEM_UNCOUNTED;
            let _ = write!(detail, " {hash:08X}:{have}/{most}");
            if let Some(target) = refill_target(have, most, counted) {
                let mut tx = 0u32;
                set(items, &raw mut tx, hash, target, REASON_GIVEN);
                let now = total(items, hash);
                filled += usize::from(i64::from(now) > have);
                let _ = write!(detail, "->{now}");
            } else if !counted {
                detail.push_str("(uncounted)");
            }
        }
        tracing::info!(kinds = kinds.len(), filled, "cheats: refilled ammo:{detail}");
    }

    /// Fills the BuckMe account of `ped`, as the title adds money: it says where the amount
    /// fits, and each part is a transaction of its own (title+0x2EC47E0, title+0x2955A30).
    unsafe fn fill_buckme(&self, ped: usize) {
        // The balance does not show a payment on its way: a second one would go over the limit.
        if PAYMENT_AWAITED.load(Ordering::Acquire) {
            tracing::info!("cheats: BuckMe: the last payment is still on its way");
            return;
        }
        let c = &self.c.calls;
        let inv = unsafe { self.inventory_of(ped) };
        let find_set: extern "system" fn(u32) -> usize =
            unsafe { std::mem::transmute(self.ptr(c.find_slot_set)) };
        let set = find_set(BUCKME_SLOT_SET);
        let defs = unsafe { read_unaligned::<usize>(self.ptr(self.c.globals.item_defs)) };
        if inv == 0 || set == 0 || defs == 0 {
            tracing::warn!(inventory = inv != 0, slot_set = set != 0, "cheats: BuckMe: not loaded yet");
            return;
        }
        let total: extern "system" fn(usize, u32, u32) -> i64 =
            unsafe { std::mem::transmute(self.ptr(c.get_item_total)) };
        let most: extern "system" fn(usize, u32, usize) -> i64 =
            unsafe { std::mem::transmute(self.ptr(c.get_max_ammo)) };
        let place: extern "system" fn(usize, u32, i64, *mut ItemPlaces, usize, usize) -> u8 =
            unsafe { std::mem::transmute(self.ptr(c.place_item)) };
        let build: extern "system" fn(
            *mut Transaction, u32, i64, *const Guid, u32, u8, u32, *const Guid, u64, u8,
        ) -> usize = unsafe { std::mem::transmute(self.ptr(c.build_transaction)) };
        let submit: extern "system" fn(usize, *mut u32, *mut Transaction, u8) =
            unsafe { std::mem::transmute(self.ptr(c.submit_transaction)) };
        let release: extern "system" fn(*mut Transaction) =
            unsafe { std::mem::transmute(self.ptr(c.drop_transaction)) };

        let have = total(inv, ITEM_CASH, BUCKME_SLOT_SET);
        let limit = most(inv, ITEM_CASH, set);
        let Some(wanted) = money_to_add(have, limit) else {
            tracing::info!(have, limit, "cheats: BuckMe: nothing to add");
            return;
        };

        let empty = ItemPlace { parent: [0; 2], _10: [0; 2], amount: 0, _28: 0, slot: 0, _34: 0 };
        let mut list = ItemPlaces { capacity: 4, count: 0, entries: std::ptr::null_mut(), own: [empty; 4] };
        let own = (&raw mut list.own).cast::<ItemPlace>();
        list.entries = own;
        let found = place(inv, ITEM_CASH, wanted, &raw mut list, set, 0) != 0;
        let places: Vec<ItemPlace> = if found && !list.entries.is_null() {
            (0..(list.count as usize).min(16)).map(|i| unsafe { list.entries.add(i).read_unaligned() }).collect()
        } else {
            Vec::new()
        };
        if !list.entries.is_null() && list.entries != own {
            let free: extern "system" fn(*mut ItemPlace) =
                unsafe { std::mem::transmute(self.ptr(c.engine_free)) };
            free(list.entries);
        }

        let invalid = unsafe { read_unaligned::<u32>(self.ptr(self.c.globals.invalid_transaction)) };
        let no_item = Guid(unsafe { read_unaligned(self.ptr(self.c.globals.no_item_guid)) });
        let (mut placed, mut refused) = (0, 0);
        for p in &places {
            if p.parent.contains(&0) || p.slot == 0 || p.amount <= 0 {
                continue;
            }
            let parent = Guid(p.parent);
            let mut tx = Transaction([0; 0x1F0]);
            let mut id = invalid;
            build(&raw mut tx, ITEM_CASH, p.amount, &raw const parent, p.slot, 0, REASON_GIVEN, &raw const no_item, 0, 1);
            submit(inv, &raw mut id, &raw mut tx, 0);
            release(&raw mut tx);
            if id == invalid {
                refused += 1;
            } else {
                placed += p.amount;
            }
        }
        if placed == 0 {
            tracing::warn!(have, limit, wanted, places = places.len(), refused, "cheats: BuckMe: no money added");
            return;
        }
        tracing::info!(have, limit, wanted, placed, places = places.len(), refused, "cheats: BuckMe: money sent");
        let ped_id = unsafe { read_unaligned::<u32>(ped + self.c.globals.entity_id_at) };
        *awaited_payment() = Some(Payment { ped_id, have, placed, ticks: PAYMENT_TIMEOUT_TICKS });
        PAYMENT_AWAITED.store(true, Ordering::Release);
    }

    /// Says that the BuckMe money is there once the title has carried out the transactions,
    /// which it does some ticks after they are submitted.
    unsafe fn poll_payment(&self, ped: usize) {
        let mut awaited = awaited_payment();
        let Some(payment) = awaited.as_mut() else {
            PAYMENT_AWAITED.store(false, Ordering::Release);
            return;
        };
        let inv = if ped == 0 { 0 } else { unsafe { self.inventory_of(ped) } };
        let same = inv != 0
            && unsafe { read_unaligned::<u32>(ped + self.c.globals.entity_id_at) } == payment.ped_id;
        let now = same.then(|| {
            let total: extern "system" fn(usize, u32, u32) -> i64 =
                unsafe { std::mem::transmute(self.ptr(self.c.calls.get_item_total)) };
            total(inv, ITEM_CASH, BUCKME_SLOT_SET)
        });
        let have = payment.have;
        match payment.step(now) {
            Arrival::Wait => return,
            Arrival::Came { added, now } => {
                tracing::info!(have, added, now, "cheats: BuckMe: money added");
                crate::overlay::show_message(
                    format!("{BUCKME_SENDER} sent you {}", dollars(added)),
                    format!("BuckMe balance: {}", dollars(now)),
                );
            }
            Arrival::Missing => tracing::warn!(have, ?now, "cheats: BuckMe: the money did not show up"),
        }
        *awaited = None;
        PAYMENT_AWAITED.store(false, Ordering::Release);
    }

    /// Clears the police descriptions of `ped`.
    unsafe fn clear_heat(&self, ped: usize) {
        if unsafe { read_unaligned::<usize>(self.ptr(self.c.globals.heat_pool)) } == 0 {
            tracing::warn!("cheats: clear violence meter: not loaded yet");
            return;
        }
        let f: extern "system" fn(usize, u8) = unsafe { std::mem::transmute(self.ptr(self.c.calls.clear_heat)) };
        f(ped, 1);
        tracing::info!("cheats: cleared violence meter");
    }

    /// The criminal profile of `ped`, or 0.
    unsafe fn profile_of(&self, ped: usize) -> usize {
        if unsafe { read_unaligned::<usize>(self.ptr(self.c.globals.temperament_manager)) } == 0 {
            return 0;
        }
        let f: extern "system" fn(usize) -> usize =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.get_temperament)) };
        f(ped)
    }

    /// Sets the criminal profile of `ped` to 0, as the title's setter stores it
    /// (title+0x450FB88), unless the title has made it permanent.
    unsafe fn reset_profile(&self, ped: usize) {
        let g = &self.c.globals;
        let lock: extern "system" fn(usize) = unsafe { std::mem::transmute(self.ptr(self.c.calls.lock)) };
        let unlock: extern "system" fn(usize) = unsafe { std::mem::transmute(self.ptr(self.c.calls.unlock)) };
        lock(self.ptr(g.script_lock));
        let profile = unsafe { self.profile_of(ped) };
        let before = (profile != 0).then(|| unsafe {
            let value = read_unaligned::<f32>(profile + g.temperament_value_at);
            let stage = read_unaligned::<i32>(profile + g.temperament_stage_at);
            if stage != PROFILE_PERMANENT {
                write_unaligned::<f32>(profile + g.temperament_value_at, 0.0);
            }
            (value, stage)
        });
        unlock(self.ptr(g.script_lock));
        match before {
            None => tracing::warn!("cheats: the player has no criminal profile"),
            Some((value, PROFILE_PERMANENT)) => {
                tracing::warn!(value, "cheats: the criminal profile is permanent; left alone");
            }
            Some((value, stage)) => tracing::info!(value, stage, "cheats: reset criminal profile to 0"),
        }
    }

    /// What `LEMONADE_PROBE=1` logs of `ped`: balances, their caps, and the criminal
    /// profile. Only reads.
    unsafe fn probe(&self, ped: usize) -> Option<String> {
        use std::fmt::Write;
        let inv = unsafe { self.inventory_of(ped) };
        if inv == 0 {
            return None;
        }
        let c = &self.c.calls;
        let balance = |rva: usize| {
            let f: extern "system" fn() -> i64 = unsafe { std::mem::transmute(self.ptr(rva)) };
            f()
        };
        let total: extern "system" fn(usize, u32, u32) -> i64 =
            unsafe { std::mem::transmute(self.ptr(c.get_item_total)) };
        // The same query as for ammo: the most of an item, here in one slot set.
        let most: extern "system" fn(usize, u32, usize) -> i64 =
            unsafe { std::mem::transmute(self.ptr(c.get_max_ammo)) };
        let find_set: extern "system" fn(u32) -> usize =
            unsafe { std::mem::transmute(self.ptr(c.find_slot_set)) };
        let find_path: extern "system" fn(u32) -> usize =
            unsafe { std::mem::transmute(self.ptr(c.find_slot_path)) };
        let mut out = format!(
            "cash={} account={} stash={}",
            balance(c.get_cash), balance(c.get_account), balance(c.get_stash)
        );
        // A list of a slot table: its pointer at 8 and its count at 0x10.
        let list = |p: usize| unsafe {
            let n = read_unaligned::<u16>(p + 0x10) as usize;
            let at = read_unaligned::<usize>(p + 8);
            (at, if at == 0 { 0 } else { n.min(16) })
        };
        for hash in MONEY_SLOT_SETS {
            let set = find_set(hash);
            if set == 0 {
                let _ = write!(out, " | {hash:08X}: none");
                continue;
            }
            let _ = write!(out, " | {hash:08X}: has={} max={} slots=", total(inv, ITEM_CASH, hash), most(inv, ITEM_CASH, set));
            let (paths, n) = list(set);
            for i in 0..n {
                let path = find_path(unsafe { read_unaligned::<u32>(paths + i * 4) });
                let (steps, n) = if path == 0 { (0, 0) } else { list(path) };
                out.push('[');
                for s in 0..n {
                    let kind = unsafe { read_unaligned::<u32>(steps + s * 8) };
                    let slot = unsafe { read_unaligned::<u32>(steps + s * 8 + 4) };
                    let _ = write!(out, "{kind:08X}:{slot:08X} ");
                }
                out.push(']');
            }
        }
        let profile = unsafe { self.profile_of(ped) };
        if profile != 0 {
            let g = &self.c.globals;
            let value = unsafe { read_unaligned::<f32>(profile + g.temperament_value_at) };
            let stage = unsafe { read_unaligned::<i32>(profile + g.temperament_stage_at) };
            let _ = write!(out, " | profile={value} stage={stage}");
        }
        Some(out)
    }

    /// The garments of the outfit `hash`, or none if any part of it is not loaded.
    unsafe fn garments_of(&self, hash: u32) -> Vec<[u32; 2]> {
        let o = &self.c.calls.outfit;
        let find: extern "system" fn(u8, u32) -> usize = unsafe { std::mem::transmute(self.ptr(o.find_outfit)) };
        let outfit = find(0, hash);
        if outfit == 0 {
            return Vec::new();
        }
        let count = unsafe { read_unaligned::<u32>(outfit + 0x3C) } as usize;
        let pairs = unsafe { read_unaligned::<usize>(outfit + 0x40) };
        if pairs == 0 || count > MAX_OUTFIT_ITEMS {
            return Vec::new();
        }
        (0..count)
            .map(|i| unsafe { read_unaligned::<[u32; 2]>(pairs + i * 8) })
            .filter(|p| unsafe { self.is_garment(p[0]) })
            .collect()
    }

    unsafe fn is_garment(&self, component: u32) -> bool {
        let has: extern "system" fn(u32, u32, u32) -> u8 =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.outfit.has_tag)) };
        has(component, TAG_TYPE, joaat("garment")) != 0
    }

    /// Takes the garments off `ped` and puts on those of another preset of the same lead,
    /// as one request the title streams and applies. Changes nothing if any step fails.
    unsafe fn random_outfit(&self, ped: usize) {
        static LAST: AtomicUsize = AtomicUsize::new(0);
        let (o, g) = (&self.c.calls.outfit, &self.c.globals);
        let id = unsafe { read_unaligned::<u32>(ped + g.entity_id_at) };
        let component = |rva: usize| {
            let f: extern "system" fn(u32) -> usize = unsafe { std::mem::transmute(self.ptr(rva)) };
            f(id)
        };
        let metaped = component(o.get_metaped);
        let ready: extern "system" fn(usize) -> u8 = unsafe { std::mem::transmute(self.ptr(o.is_ready)) };
        if metaped == 0 || component(o.get_ped_kind) == 0 || ready(metaped) == 0 {
            tracing::warn!("cheats: random dress set: the player cannot change clothes now");
            return;
        }
        let gender: extern "system" fn(*mut u32, usize) = unsafe { std::mem::transmute(self.ptr(o.get_gender)) };
        let mut sex = 0u32;
        gender(&raw mut sex, ped);
        let presets = if sex == joaat("male") {
            crate::outfits::MALE
        } else if sex == joaat("female") {
            crate::outfits::FEMALE
        } else {
            tracing::warn!("cheats: random dress set: not one of the two leads");
            return;
        };

        // From a random place, the first preset that is loaded and is not the last one.
        let last = LAST.load(Ordering::Relaxed) as u32;
        let start = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos() as usize / 100);
        let picked = (0..presets.len())
            .map(|i| presets[(start + i) % presets.len()])
            .filter(|&hash| hash != last)
            .find_map(|hash| {
                let garments = unsafe { self.garments_of(hash) };
                (garments.len() >= MIN_GARMENTS).then_some((hash, garments))
            });
        let Some((hash, garments)) = picked else {
            tracing::warn!("cheats: random dress set: no preset of this lead is loaded");
            return;
        };

        let create: extern "system" fn(*mut u32, *mut u8, u8) = unsafe { std::mem::transmute(self.ptr(o.create)) };
        let init: extern "system" fn(usize, u32) -> u8 = unsafe { std::mem::transmute(self.ptr(o.init_from_ped)) };
        let items: extern "system" fn(u32) -> usize = unsafe { std::mem::transmute(self.ptr(o.items)) };
        let remove: extern "system" fn(u32, u32) -> u8 = unsafe { std::mem::transmute(self.ptr(o.remove)) };
        let add: extern "system" fn(*const [u32; 2], u32, u8, u8) -> u8 =
            unsafe { std::mem::transmute(self.ptr(o.add)) };
        let resolve: extern "system" fn(u32, usize, usize, usize, usize, u32) -> u8 =
            unsafe { std::mem::transmute(self.ptr(o.resolve)) };
        let submit: extern "system" fn(u32, u8, *const TitleCallback, *const TitleCallback) -> u8 =
            unsafe { std::mem::transmute(self.ptr(o.submit)) };
        let release: extern "system" fn(u32) = unsafe { std::mem::transmute(self.ptr(o.release)) };

        let (mut h, mut flag) = (u32::MAX, 0u8);
        create(&raw mut h, &raw mut flag, 2);
        if h & 0xFFFF == 0xFFFF {
            tracing::warn!("cheats: random dress set: the title has no free clothing request");
            return;
        }
        // Copied before the first removal, which moves the title's list.
        let worn: Vec<u32> = if init(ped, h) == 0 {
            Vec::new()
        } else {
            let list = items(h);
            let count = if list == 0 { 0 } else { (unsafe { read_unaligned::<u32>(list + 4) }) as usize };
            let pairs = if count == 0 { 0 } else { unsafe { read_unaligned::<usize>(list + 8) } };
            if pairs == 0 || count > MAX_OUTFIT_ITEMS {
                Vec::new()
            } else {
                (0..count)
                    .map(|i| unsafe { read_unaligned::<u32>(pairs + i * 8) })
                    .filter(|&c| unsafe { self.is_garment(c) })
                    .collect()
            }
        };
        if worn.is_empty() {
            release(h);
            tracing::warn!("cheats: random dress set: found nothing the player wears; left alone");
            return;
        }
        for &garment in &worn {
            remove(garment, h);
        }
        let added = garments.iter().filter(|&pair| add(pair, h, 0, 0) != 0).count();
        if added < MIN_GARMENTS {
            release(h);
            tracing::warn!(added, "cheats: random dress set: the title refused the preset; left alone");
            return;
        }
        resolve(h, ped, 0, 0, 0, 0);

        // The title's reference to an entity: its place in the pool and that place's generation.
        let pool = unsafe { read_unaligned::<usize>(self.ptr(g.entity_pool)) };
        let place = unsafe { (ped - read_unaligned::<usize>(pool)) / read_unaligned::<u32>(pool + 8) as usize };
        let place = place & ENTITY_ID_INDEX_MASK as usize;
        let generation = unsafe { read_unaligned::<u32>(read_unaligned::<usize>(pool + 0x28) + place * 4) };
        let on_ready = [(generation & !ENTITY_ID_INDEX_MASK) | place as u32, h];
        let ready = TitleCallback {
            context: on_ready.as_ptr() as usize,
            invoke: self.ptr(o.on_ready),
            copy: self.ptr(o.copy_ready),
            drop: self.ptr(o.drop_nothing),
        };
        let done = TitleCallback {
            context: (&raw const h) as usize,
            invoke: self.ptr(o.on_release),
            copy: self.ptr(o.copy_release),
            drop: self.ptr(o.drop_nothing),
        };
        let accepted = submit(h, 1, &raw const ready, &raw const done) != 0;
        if accepted {
            LAST.store(hash as usize, Ordering::Relaxed);
        } else {
            release(h);
        }
        tracing::info!(
            preset = format_args!("{hash:#010x}"),
            removed = worn.len(), added, accepted, "cheats: random dress set"
        );
    }

    /// Gives `ped` body armor worth one full health bar. It replaces what is left of an
    /// earlier one, so armor does not add up.
    unsafe fn give_armor(&self, ped: usize, health_bar: usize) {
        let g = &self.c.globals;
        let most = if health_bar == 0 { 0.0 } else { unsafe { read_unaligned::<f32>(health_bar + g.stat_bar_max_at) } };
        if !(most.is_finite() && most > 0.0) {
            tracing::warn!(most, "cheats: body armor: the player has no health bar");
            return;
        }
        ARMOR_PED.store(unsafe { read_unaligned::<u32>(ped + g.entity_id_at) }, Ordering::Release);
        ARMOR.store(most.to_bits(), Ordering::Release);
        tracing::info!(absorbs = most, "cheats: gave body armor");
    }

    /// Gives `ped` one weapon, if the title knows it and the ped has room for it.
    unsafe fn give_weapon(&self, ped: usize, weapon: Weapon) {
        let (name, hash) = (weapon.name(), joaat(weapon.name()));
        let inv = unsafe { self.inventory_of(ped) };
        if inv == 0 {
            tracing::warn!(name, "cheats: the player has no inventory");
            return;
        }
        // `add_weapon` looks a preset up itself, and refuses one it does not know.
        let is_preset = matches!(weapon, Weapon::Preset(_));
        if !is_preset {
            let find: extern "system" fn(u32) -> usize =
                unsafe { std::mem::transmute(self.ptr(self.c.calls.find_weapon_spec)) };
            let spec = find(hash);
            if spec == 0 || unsafe { read_unaligned::<u8>(spec + 0x19) } != 1 {
                tracing::warn!(name, hash = format_args!("{hash:#010x}"), "cheats: the title has no such weapon");
                return;
            }
        }
        let mut ammo = 0i32;
        if let Weapon::Gun(_) = weapon {
            let most: extern "system" fn(usize, *mut i32, u32) -> u8 =
                unsafe { std::mem::transmute(self.ptr(self.c.calls.max_ammo_for_spec)) };
            if most(ped, &raw mut ammo, hash) == 0 {
                ammo = 0;
            }
        }
        let add: extern "system" fn(usize, *mut u32, *mut AddWeaponRequest, *mut NoCallback) =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.add_weapon)) };
        let none = unsafe { read_unaligned::<u32>(self.ptr(self.c.globals.invalid_transaction)) };
        let mut tx = none;
        let (preset, spec) = if is_preset { (hash, 0) } else { (0, hash) };
        let mut request = AddWeaponRequest::new(preset, spec, ammo.max(0));
        let mut callback = NoCallback([0; 0x70]);
        add(inv + self.c.globals.inventory_items_at, &raw mut tx, &raw mut request, &raw mut callback);
        if request.has_table == 1 && request.table != 0 {
            let free: extern "system" fn(usize) =
                unsafe { std::mem::transmute(self.ptr(self.c.calls.engine_free)) };
            free(request.table);
        }
        if tx == none {
            tracing::warn!(name, ammo, "cheats: the title refused the weapon (unknown, or no room for it)");
        } else {
            tracing::info!(name, ammo, "cheats: gave weapon");
        }
    }

    /// Resolves both health `CStatBar*` pointers for `entity`:
    /// `(component_0x4D_inner_bar, component_0x57_bar)`.
    unsafe fn health_bars_of(&self, entity: usize) -> (usize, usize) {
        if entity == 0 {
            return (0, 0);
        }
        let g = &self.c.globals;
        let entity_id = unsafe { read_unaligned::<u32>(entity + g.entity_id_at) };
        let bar_4d = {
            let comp = unsafe { self.get_health_comp(entity_id) };
            let inner = if comp != 0 {
                unsafe { read_unaligned::<usize>(comp + g.health_comp_inner_at) }
            } else {
                0
            };
            if inner != 0 {
                unsafe { read_unaligned::<usize>(inner + g.health_inner_bar_at) }
            } else {
                0
            }
        };
        let bar_57 = {
            let comp = unsafe { self.get_entity_health_comp(entity_id) };
            if comp != 0 {
                unsafe { read_unaligned::<usize>(comp + g.entity_health_bar_at) }
            } else {
                0
            }
        };
        (bar_4d, bar_57)
    }

    /// The bars of `ped` by slot, for the cheats named; no bar is listed twice.
    unsafe fn player_bars(&self, ped: usize, health: (usize, usize), god: bool, stamina: bool, focus: bool) -> [usize; BAR_SLOTS] {
        let mut bars = [0; BAR_SLOTS];
        if ped == 0 {
            return bars;
        }
        let g = &self.c.globals;
        let id = unsafe { read_unaligned::<u32>(ped + g.entity_id_at) };
        if god {
            (bars[0], bars[1]) = health;
        }
        if stamina {
            let get: extern "system" fn(u32) -> usize =
                unsafe { std::mem::transmute(self.ptr(self.c.calls.get_stamina_comp)) };
            let comp = get(id);
            bars[2] = if comp != 0 { comp + g.stamina_bar_at } else { 0 };
        }
        if stamina || focus {
            let comp = unsafe { self.get_ped_focus_comp(id) };
            bars[3] = if comp != 0 { comp + g.focus_comp_bar_at } else { 0 };
        }
        if focus {
            let get: extern "system" fn(u32) -> usize =
                unsafe { std::mem::transmute(self.ptr(self.c.calls.get_abilities)) };
            let bar_of: extern "system" fn(usize) -> usize =
                unsafe { std::mem::transmute(self.ptr(self.c.calls.get_ability_bar)) };
            let abilities = get(id);
            for i in 0..2 {
                let ability = if abilities != 0 {
                    unsafe { read_unaligned::<usize>(abilities + g.ability_slots_at + i * 8) }
                } else {
                    0
                };
                bars[4 + i] = if ability != 0 { bar_of(ability) } else { 0 };
            }
        }
        for i in 1..BAR_SLOTS {
            if bars[..i].contains(&bars[i]) {
                bars[i] = 0;
            }
        }
        bars
    }

    /// Raises the bars of the cheats that are on to the title's upper limit and keeps them
    /// full; gives a bar its own maximum back once its cheat is off.
    unsafe fn hold_bars(&self, ped: usize, health: (usize, usize)) {
        const NAMES: [&str; BAR_SLOTS] = ["health", "health 2", "stamina", "stamina 2", "focus", "focus 2"];
        let g = &self.c.globals;
        let set_base: extern "system" fn(usize, f32) =
            unsafe { std::mem::transmute(self.ptr(self.c.calls.set_stat_bar_base)) };
        let on = crate::state::get;
        let bars = unsafe {
            self.player_bars(ped, health, on(Toggle::GodMode), on(Toggle::InfiniteStamina), on(Toggle::InfiniteFocus))
        };
        let mut raised = RAISED_BARS.lock().unwrap_or_else(|e| e.into_inner());

        // A cheat went off: its bar is only touched if the ped still has it.
        if raised.iter().zip(&bars).any(|(r, &bar)| r.bar != 0 && bar == 0) {
            let still_there = unsafe { self.player_bars(ped, health, true, true, true) };
            for (slot, &bar) in raised.iter_mut().zip(&bars) {
                if slot.bar == 0 || bar != 0 {
                    continue;
                }
                if still_there.contains(&slot.bar) {
                    let base = unsafe { read_unaligned::<f32>(slot.bar + g.stat_bar_base_at) };
                    if slot.is_current(slot.bar, base) && slot.original != slot.raised {
                        set_base(slot.bar, slot.original);
                    }
                }
                *slot = Raised::NONE;
            }
        }

        for (i, (slot, &bar)) in raised.iter_mut().zip(&bars).enumerate() {
            HELD_BARS[i].store(bar, Ordering::Release);
            if bar == 0 {
                continue;
            }
            let read = |at: usize| unsafe { read_unaligned::<f32>(bar + at) };
            // Filling the bar of a dead ped would not bring it back.
            if i < 2 && read(g.stat_bar_value_at) <= 0.0 {
                continue;
            }
            let base = read(g.stat_bar_base_at);
            if !slot.is_current(bar, base) {
                let (value, cap) = (read(g.stat_bar_value_at), read(g.stat_bar_cap_at));
                let target = raised_base(base, cap);
                if target > base {
                    set_base(bar, target);
                }
                let new = Raised { bar, original: base, raised: read(g.stat_bar_base_at) };
                // The title may set a bar again and again: one line for each new bar.
                if slot.bar != bar {
                    tracing::info!(bar = NAMES[i], value, base, cap, max = read(g.stat_bar_max_at), "cheats: holding bar full");
                }
                *slot = new;
            }
            if read(g.stat_bar_value_at) < read(g.stat_bar_max_at) {
                unsafe { self.refill_stat_bar(bar) };
            }
        }
        ANY_RAISED.store(raised.iter().any(|r| r.bar != 0), Ordering::Release);
    }

    /// Synchronizes the native `PROOF_INVINCIBLE` flag (`0x10`) on an entity's
    /// `CEntityDamageProofsComponent` (ECS component `0x4F`), preserving any
    /// pre-existing native flag when turning god mode off or switching entities.
    unsafe fn sync_invincible_proof(&self, slot: &AtomicU64, entity: usize, want_on: bool) {
        let g = &self.c.globals;
        let cur_id = if entity != 0 {
            Some(unsafe { read_unaligned::<u32>(entity + g.entity_id_at) })
        } else {
            None
        };
        let prev = unpack_proof_state(slot.load(Ordering::Relaxed));

        // Release previously tracked entity when toggled off, despawned, or switched.
        if let Some((prev_id, had_native)) = prev
            && (!want_on || cur_id != Some(prev_id))
        {
            if !had_native {
                let comp = unsafe { self.get_damage_proofs_comp(prev_id) };
                if comp != 0 {
                    let addr = comp + g.damage_proofs_flags_at;
                    let flags = unsafe { read_unaligned::<u32>(addr) };
                    if flags & PROOF_INVINCIBLE != 0 {
                        unsafe { write_unaligned::<u32>(addr, flags & !PROOF_INVINCIBLE) };
                    }
                }
            }
            slot.store(0, Ordering::Release);
        }

        if !want_on {
            return;
        }
        let Some(entity_id) = cur_id else { return };
        let comp = unsafe { self.get_damage_proofs_comp(entity_id) };
        if comp == 0 {
            return;
        }
        let addr = comp + g.damage_proofs_flags_at;
        let flags = unsafe { read_unaligned::<u32>(addr) };
        let already_tracked = matches!(unpack_proof_state(slot.load(Ordering::Relaxed)), Some((id, _)) if id == entity_id);
        if !already_tracked {
            let had_native = flags & PROOF_INVINCIBLE != 0;
            slot.store(pack_proof_state(entity_id, had_native), Ordering::Release);
            if !had_native {
                unsafe { write_unaligned::<u32>(addr, flags | PROOF_INVINCIBLE) };
            }
        } else if flags & PROOF_INVINCIBLE == 0 {
            // Game script cleared the flag while god mode is on; re-assert it and
            // record that we own the bit so disabling god mode restores it.
            slot.store(pack_proof_state(entity_id, false), Ordering::Release);
            unsafe { write_unaligned::<u32>(addr, flags | PROOF_INVINCIBLE) };
        }
    }

    unsafe fn is_vehicle_model_info(&self, mi: usize) -> bool {
        mi != 0 && (unsafe { read_unaligned::<u8>(mi + self.c.globals.model_info_type_at) } & 7) == MODEL_TYPE_VEHICLE
    }

    /// Scans the live `CModelInfo` pool starting from a rotating cursor and returns
    /// `(hash, model_idx)` for the next occupied vehicle model indexed in the lookup table.
    unsafe fn scan_vehicle_model(&self) -> Option<(u64, u32)> {
        let g = &self.c.globals;
        let array = unsafe { read_unaligned::<usize>(self.ptr(g.model_info_array)) };
        let bitmap = unsafe { read_unaligned::<usize>(self.ptr(g.model_info_bitmap)) };
        let stride = unsafe { read_unaligned::<u32>(self.ptr(g.model_info_stride)) } as usize;
        let count = unsafe { read_unaligned::<u32>(self.ptr(g.model_info_count)) } as usize;
        if array == 0 || bitmap == 0 || stride == 0 || count == 0 {
            return None;
        }
        let start = POOL_SPAWN_CURSOR.load(Ordering::Relaxed) % count;
        for step in 0..count {
            let idx = (start + step) % count;
            let byte = unsafe { read_unaligned::<u8>(bitmap + (idx >> 3)) };
            if (byte >> (idx & 7)) & 1 == 0 {
                continue;
            }
            let mi = unsafe { read_unaligned::<usize>(array + idx * stride) };
            if !unsafe { self.is_vehicle_model_info(mi) } {
                continue;
            }
            let hash = unsafe { read_unaligned::<u64>(mi + g.model_info_hash_at) };
            if hash == 0 {
                continue;
            }
            let mut model_idx = MODEL_IDX_INVALID;
            let resolved = unsafe { self.lookup_model(hash, &mut model_idx) };
            if resolved == mi && (model_idx & MODEL_IDX_INVALID) != MODEL_IDX_INVALID {
                POOL_SPAWN_CURSOR.store((idx + 1) % count, Ordering::Relaxed);
                return Some((hash, model_idx));
            }
        }
        None
    }

    /// Invokes `spawn_cheat_vehicle(hash)` and arms the post-spawn settle watcher so the
    /// spawned vehicle is snapped onto the ground and its physics are activated once ready.
    unsafe fn spawn_cheat_vehicle_and_settle(&self, hash: u64) {
        let id_addr = self.ptr(self.c.globals.last_cheat_vehicle_id);
        let prev_id = unsafe { read_unaligned::<u32>(id_addr) };
        unsafe { self.spawn_cheat_vehicle(hash) };
        let after_id = unsafe { read_unaligned::<u32>(id_addr) };
        // If `spawn_cheat_vehicle` invalidated the prior cheat vehicle ID while streaming,
        // wait for any valid entity ID; otherwise wait for an ID distinct from `prev_id`
        // (handling synchronous completion when the model is already resident).
        let watch_prev = if (after_id & ENTITY_ID_INDEX_MASK) == ENTITY_ID_INDEX_MASK {
            ENTITY_ID_INDEX_MASK
        } else {
            prev_id
        };
        PENDING_VEHICLE_SETTLE.store(
            pack_settle_state(VEHICLE_SETTLE_TIMEOUT_TICKS, watch_prev),
            Ordering::Release,
        );
    }

    /// Watches for a newly spawned cheat vehicle to finish streaming, then snaps it onto
    /// the ground with a wider downward probe and activates its physics so it drops instead
    /// of floating at `player_z + 2.0 m`.
    unsafe fn poll_vehicle_settle(&self) {
        let Some((remaining, prev_id)) =
            unpack_settle_state(PENDING_VEHICLE_SETTLE.load(Ordering::Relaxed))
        else {
            return;
        };
        let g = &self.c.globals;
        let cur_id = unsafe { read_unaligned::<u32>(self.ptr(g.last_cheat_vehicle_id)) };
        let is_new_valid =
            (cur_id & ENTITY_ID_INDEX_MASK) != ENTITY_ID_INDEX_MASK && cur_id != prev_id;
        if !is_new_valid {
            PENDING_VEHICLE_SETTLE.store(pack_settle_state(remaining - 1, prev_id), Ordering::Release);
            return;
        }

        let veh = unsafe { self.get_entity_by_id(cur_id) };
        if veh == 0 {
            PENDING_VEHICLE_SETTLE.store(0, Ordering::Release);
            return;
        }
        let ph_inst = unsafe { read_unaligned::<usize>(veh + g.entity_ph_inst_at) };
        if ph_inst == 0 {
            PENDING_VEHICLE_SETTLE.store(pack_settle_state(remaining - 1, prev_id), Ordering::Release);
            return;
        }

        let placed = unsafe {
            self.place_vehicle_on_ground(veh, VEHICLE_GROUND_UP_DIST, VEHICLE_GROUND_DOWN_DIST)
        };
        unsafe { self.activate_entity_physics(veh) };
        PENDING_VEHICLE_SETTLE.store(0, Ordering::Release);
        tracing::info!(
            entity_id = format_args!("{cur_id:#x}"),
            placed,
            "cheats: settled spawned vehicle onto ground"
        );
    }

    /// Resolves `preset` to a real vehicle model present in the title's model table,
    /// then invokes `spawn_cheat_vehicle(hash)`.
    unsafe fn spawn_vehicle_preset(&self, preset: VehiclePreset) {
        let candidates = preset.candidates();
        if !candidates.is_empty() {
            let start = PRESET_SPAWN_CURSOR.load(Ordering::Relaxed) % candidates.len();
            for step in 0..candidates.len() {
                let idx = (start + step) % candidates.len();
                let name = candidates[idx];
                let hash = model_hash(name);
                let mut model_idx = MODEL_IDX_INVALID;
                let mi = unsafe { self.lookup_model(hash, &mut model_idx) };
                if (model_idx & MODEL_IDX_INVALID) != MODEL_IDX_INVALID
                    && unsafe { self.is_vehicle_model_info(mi) }
                {
                    PRESET_SPAWN_CURSOR.store(idx + 1, Ordering::Relaxed);
                    tracing::info!(
                        ?preset,
                        model = name,
                        hash = format_args!("{hash:#018x}"),
                        model_idx = format_args!("{model_idx:#x}"),
                        "cheats: spawning vehicle"
                    );
                    unsafe { self.spawn_cheat_vehicle_and_settle(hash) };
                    return;
                }
            }
            tracing::warn!(
                ?preset,
                "cheats: no candidate model found in title table; falling back to live vehicle pool"
            );
        }

        if let Some((hash, model_idx)) = unsafe { self.scan_vehicle_model() } {
            tracing::info!(
                ?preset,
                hash = format_args!("{hash:#018x}"),
                model_idx = format_args!("{model_idx:#x}"),
                "cheats: spawning vehicle from live model table"
            );
            unsafe { self.spawn_cheat_vehicle_and_settle(hash) };
        } else {
            tracing::warn!(?preset, "cheats: no vehicle models available in title model table");
        }
    }
}

/// Whether `bar` is a player bar that a cheat keeps full.
fn is_held_bar(bar: usize) -> bool {
    bar != 0 && HELD_BARS.iter().any(|held| held.load(Ordering::Acquire) == bar)
}

fn is_protected_bar(bar: usize) -> bool {
    if bar == 0 {
        return false;
    }
    if is_held_bar(bar) {
        return true;
    }
    if crate::state::get(Toggle::VehicleGodMode)
        && (bar == PLAYER_VEH_HEALTH_BAR.load(Ordering::Acquire)
            || bar == PLAYER_VEH_HEALTH_BAR_57.load(Ordering::Acquire))
    {
        return true;
    }
    false
}

/// Whether `entity` is the vehicle the player is in, with vehicle invincibility on.
fn is_invincible_vehicle(entity: usize) -> bool {
    entity != 0
        && crate::state::get(Toggle::VehicleGodMode)
        && entity == PLAYER_VEH.load(Ordering::Acquire)
}

extern "system" fn dent_vehicle_on_contact_detour(
    body: usize,
    vehicle: usize,
    gfx: usize,
    contact: usize,
    deform: usize,
) {
    // Not counted as a hit: the title asks for the lightest touch as well.
    if is_invincible_vehicle(vehicle & !0xF) {
        return;
    }
    let orig: extern "system" fn(usize, usize, usize, usize, usize) =
        unsafe { std::mem::transmute(ORIG_DENT_VEHICLE_ON_CONTACT.load(Ordering::Acquire)) };
    orig(body, vehicle, gfx, contact, deform);
}

extern "system" fn dent_vehicle_detour(vehicle: usize, hits: usize, params: usize) {
    if is_invincible_vehicle(vehicle & !0xF) {
        PLAYER_VEH_HIT.store(true, Ordering::Release);
        return;
    }
    let orig: extern "system" fn(usize, usize, usize) =
        unsafe { std::mem::transmute(ORIG_DENT_VEHICLE.load(Ordering::Acquire)) };
    orig(vehicle, hits, params);
}

extern "system" fn break_vehicle_part_detour(body: usize, part: u32, a3: u8) -> u8 {
    if body != 0
        && crate::state::get(Toggle::VehicleGodMode)
        && body == PLAYER_VEH_BODY.load(Ordering::Acquire)
    {
        PLAYER_VEH_HIT.store(true, Ordering::Release);
        return 0;
    }
    let orig: extern "system" fn(usize, u32, u8) -> u8 =
        unsafe { std::mem::transmute(ORIG_BREAK_VEHICLE_PART.load(Ordering::Acquire)) };
    orig(body, part, a3)
}

extern "system" fn can_take_damage_detour(
    victim: usize,
    attacker: usize,
    dmg_info: usize,
    a4: usize,
    a5: u8,
    ignore_mask: usize,
) -> u8 {
    let entity = victim & !0xF;
    if entity != 0 {
        if crate::state::get(Toggle::GodMode) && entity == PLAYER_PED.load(Ordering::Acquire) {
            return 0;
        }
        if is_invincible_vehicle(entity) {
            PLAYER_VEH_HIT.store(true, Ordering::Release);
            return 0;
        }
    }
    let orig: extern "system" fn(usize, usize, usize, usize, u8, usize) -> u8 =
        unsafe { std::mem::transmute(ORIG_CAN_TAKE_DAMAGE.load(Ordering::Acquire)) };
    orig(victim, attacker, dmg_info, a4, a5, ignore_mask)
}

extern "system" fn apply_stat_bar_delta_detour(bar: usize, delta: f32, flags: u32) {
    if (delta < 0.0 || delta.is_nan()) && is_protected_bar(bar) {
        return;
    }
    let mut delta = delta;
    if delta < 0.0 && ARMOR.load(Ordering::Acquire) != 0 && bar != 0 && bar == PLAYER_HEALTH_BAR.load(Ordering::Acquire) {
        // The title may take health from more than one thread.
        let before = ARMOR.fetch_update(Ordering::AcqRel, Ordering::Acquire, |bits| {
            Some(absorb(f32::from_bits(bits), delta).0.to_bits())
        });
        delta = absorb(f32::from_bits(before.unwrap_or(0)), delta).1;
        if delta >= 0.0 {
            return;
        }
    }
    let orig: extern "system" fn(usize, f32, u32) =
        unsafe { std::mem::transmute(ORIG_APPLY_STAT_BAR_DELTA.load(Ordering::Acquire)) };
    orig(bar, delta, flags);
}

extern "system" fn set_stat_bar_value_detour(bar: usize, new_val: f32, flags: u32) {
    if is_protected_bar(bar)
        && let Some(at) = AT.get()
    {
        // SAFETY: `set_stat_bar_value` reads `[rcx + stat_bar_value_at]` unconditionally.
        let cur = unsafe { read_unaligned::<f32>(bar + at.c.globals.stat_bar_value_at) };
        if new_val < cur || new_val.is_nan() {
            return;
        }
    }
    let orig: extern "system" fn(usize, f32, u32) =
        unsafe { std::mem::transmute(ORIG_SET_STAT_BAR_VALUE.load(Ordering::Acquire)) };
    orig(bar, new_val, flags);
}

extern "system" fn update_stat_bar_detour(bar: usize, dt: f32) {
    // A held bar is filled each tick; its own rate could only drain it.
    if is_held_bar(bar) {
        return;
    }
    let orig: extern "system" fn(usize, f32) =
        unsafe { std::mem::transmute(ORIG_UPDATE_STAT_BAR.load(Ordering::Acquire)) };
    orig(bar, dt);
}

extern "system" fn is_infinite_stamina_detour(ped_tagged: usize) -> u8 {
    if crate::state::get(Toggle::InfiniteStamina) {
        let ped = ped_tagged & !0xF;
        if ped != 0 && ped == PLAYER_PED.load(Ordering::Acquire) {
            return 1;
        }
    }
    let orig: extern "system" fn(usize) -> u8 =
        unsafe { std::mem::transmute(ORIG_IS_INFINITE_STAMINA.load(Ordering::Acquire)) };
    orig(ped_tagged)
}

extern "system" fn set_wanted_level_detour(ped: usize, level: i32, a3: u8, a4: u8, a5: u8) {
    let ped_addr = ped & !0xF;
    let level = if crate::state::get(Toggle::NeverWanted)
        && level > 0
        && ped_addr != 0
        && ped_addr == PLAYER_PED.load(Ordering::Acquire)
    {
        0
    } else {
        level
    };
    let orig: extern "system" fn(usize, i32, u8, u8, u8) =
        unsafe { std::mem::transmute(ORIG_SET_WANTED_LEVEL.load(Ordering::Acquire)) };
    orig(ped, level, a3, a4, a5);
}

extern "system" fn mark_cheat_used_detour() {
    if crate::state::get(Toggle::KeepSaving) {
        return;
    }
    let orig: extern "system" fn() =
        unsafe { std::mem::transmute(ORIG_MARK_CHEAT_USED.load(Ordering::Acquire)) };
    orig();
}

/// `frame_game_state_ingame_tick_q` as it was, or as the runner left it.
static ORIG_INGAME_TICK: AtomicUsize = AtomicUsize::new(0);

extern "system" fn ingame_tick_detour(state: usize) -> usize {
    let orig: extern "system" fn(usize) -> usize =
        unsafe { std::mem::transmute(ORIG_INGAME_TICK.load(Ordering::Acquire)) };
    let result = orig(state);
    // A fault of ours must not take the game with it: the cheats go off instead.
    if std::panic::catch_unwind(tick).is_err() {
        crate::state::mark_hooked(false);
        tracing::error!("cheats: stopped after an internal error");
    }
    result
}

/// Puts the cheat hooks in the known game image at `base`. The game is running, so all of
/// them go in at once with its threads stopped (`crate::detour::place`), or none does.
pub fn install(base: usize) -> Result<(), crate::detour::DetourError> {
    let c = title::CHEATS;
    let hooks = [
        ("can_entity_take_damage", c.can_take_damage, can_take_damage_detour as *const () as usize, &ORIG_CAN_TAKE_DAMAGE),
        ("apply_stat_bar_delta", c.apply_stat_bar_delta, apply_stat_bar_delta_detour as *const () as usize, &ORIG_APPLY_STAT_BAR_DELTA),
        ("set_stat_bar_value", c.set_stat_bar_value, set_stat_bar_value_detour as *const () as usize, &ORIG_SET_STAT_BAR_VALUE),
        ("is_infinite_stamina", c.is_infinite_stamina, is_infinite_stamina_detour as *const () as usize, &ORIG_IS_INFINITE_STAMINA),
        ("update_stat_bar", c.update_stat_bar, update_stat_bar_detour as *const () as usize, &ORIG_UPDATE_STAT_BAR),
        ("set_wanted_level", c.set_wanted_level, set_wanted_level_detour as *const () as usize, &ORIG_SET_WANTED_LEVEL),
        ("mark_cheat_used", c.mark_cheat_used, mark_cheat_used_detour as *const () as usize, &ORIG_MARK_CHEAT_USED),
        ("dent_vehicle_on_contact", c.dent_vehicle_on_contact, dent_vehicle_on_contact_detour as *const () as usize, &ORIG_DENT_VEHICLE_ON_CONTACT),
        ("dent_vehicle", c.dent_vehicle, dent_vehicle_detour as *const () as usize, &ORIG_DENT_VEHICLE),
        ("break_vehicle_part", c.break_vehicle_part, break_vehicle_part_detour as *const () as usize, &ORIG_BREAK_VEHICLE_PART),
        ("ingame_tick", title::INGAME_TICK, ingame_tick_detour as *const () as usize, &ORIG_INGAME_TICK),
    ];
    // Before the first hook can run.
    let _ = AT.set(At { c, base });
    // SAFETY: the image is the known build (its header says so, and `place` compares every
    // entry), and each hook has the signature of its function.
    unsafe { crate::detour::place(base, &hooks) }?;
    crate::state::mark_hooked(true);
    Ok(())
}

/// `LEMONADE_PROBE=1`: logs the player's balances, caps and criminal profile each time
/// one changes, to find which slot is BuckMe before any cheat writes to it.
fn probe_tick(at: &At) {
    static ON: OnceLock<bool> = OnceLock::new();
    static TICKS: AtomicUsize = AtomicUsize::new(0);
    static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    if !*ON.get_or_init(|| std::env::var("LEMONADE_PROBE").is_ok_and(|v| v.trim() == "1"))
        || !TICKS.fetch_add(1, Ordering::Relaxed).is_multiple_of(PROBE_TICKS)
    {
        return;
    }
    // SAFETY: the title's main update thread, as in `tick`; the ped is checked.
    let now = unsafe {
        let ped = read_unaligned::<usize>(at.ptr(at.c.globals.local_player_ped)) & !0xF;
        if ped == 0 { None } else { at.probe(ped) }
    };
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(now) = now && *last != now {
        tracing::info!("cheat probe: {now}");
        *last = now;
    }
}

/// Runs once per in-game frame on the title's main update thread (from
/// `ingame_tick_detour`) to refresh cached local-player pointers, sync native
/// invincibility proofs, and drain queued cheat actions safely.
pub fn tick() {
    let Some(at) = AT.get() else { return };
    if !crate::state::is_hooked() {
        return;
    }
    probe_tick(at);

    let needs_proof_cleanup =
        GOD_PROOF_PED.load(Ordering::Relaxed) != 0 || GOD_PROOF_VEH.load(Ordering::Relaxed) != 0;
    let needs_vehicle_settle = PENDING_VEHICLE_SETTLE.load(Ordering::Relaxed) != 0;

    // Stay completely idle (no global reads or title component calls) while no gameplay
    // cheats are active, no proof flags need restoring, no spawned vehicle is settling, and
    // no actions are queued.
    if crate::state::active_count() == 0
        && ARMOR.load(Ordering::Relaxed) == 0
        && !ANY_RAISED.load(Ordering::Relaxed)
        && !crate::state::has_pending()
        && !needs_proof_cleanup
        && !needs_vehicle_settle
        && !PAYMENT_AWAITED.load(Ordering::Acquire)
    {
        if PLAYER_PED.load(Ordering::Relaxed) != 0 || PLAYER_VEH.load(Ordering::Relaxed) != 0 {
            PLAYER_PED.store(0, Ordering::Release);
            PLAYER_VEH.store(0, Ordering::Release);
            PLAYER_HEALTH_BAR.store(0, Ordering::Release);
            for held in &HELD_BARS {
                held.store(0, Ordering::Release);
            }
            PLAYER_VEH_HEALTH_BAR.store(0, Ordering::Release);
            PLAYER_VEH_HEALTH_BAR_57.store(0, Ordering::Release);
            PLAYER_VEH_BODY.store(0, Ordering::Release);
        }
        return;
    }

    // SAFETY: called on the title's main update thread during in-game ticks;
    // every pointer dereference is null-checked.
    unsafe {
        let g = &at.c.globals;
        let ped = read_unaligned::<usize>(at.ptr(g.local_player_ped)) & !0xF;
        let veh = read_unaligned::<usize>(at.ptr(g.local_player_vehicle)) & !0xF;
        PLAYER_PED.store(ped, Ordering::Release);
        let last_veh = PLAYER_VEH.swap(veh, Ordering::AcqRel);
        PLAYER_VEH_BODY.store(at.vehicle_body_of(veh), Ordering::Release);

        at.sync_invincible_proof(&GOD_PROOF_PED, ped, crate::state::get(Toggle::GodMode));
        at.sync_invincible_proof(&GOD_PROOF_VEH, veh, crate::state::get(Toggle::VehicleGodMode));

        let (health_bar, health_bar_57) = at.health_bars_of(ped);
        PLAYER_HEALTH_BAR.store(health_bar, Ordering::Release);
        at.hold_bars(ped, (health_bar, health_bar_57));

        // Armor ends with the ped it was given to, or with that ped's death.
        if ARMOR.load(Ordering::Relaxed) != 0
            && (health_bar == 0
                || read_unaligned::<u32>(ped + g.entity_id_at) != ARMOR_PED.load(Ordering::Relaxed)
                || read_unaligned::<f32>(health_bar + g.stat_bar_value_at) <= 0.0)
        {
            ARMOR.store(0, Ordering::Release);
            tracing::info!("cheats: body armor ended with its wearer");
        }

        let (veh_health_bar, veh_health_bar_57) = at.health_bars_of(veh);
        PLAYER_VEH_HEALTH_BAR.store(veh_health_bar, Ordering::Release);
        PLAYER_VEH_HEALTH_BAR_57.store(veh_health_bar_57, Ordering::Release);

        let hit = PLAYER_VEH_HIT.swap(false, Ordering::AcqRel);
        let mut touch_up = TOUCH_UP.lock().unwrap_or_else(|e| e.into_inner());
        if veh == 0 || veh != last_veh || !crate::state::get(Toggle::VehicleGodMode) {
            *touch_up = TouchUp::NONE;
        } else if touch_up.step(hit) {
            at.vehicle_repair(veh);
        }
        drop(touch_up);

        if needs_vehicle_settle {
            if ped != 0 {
                at.poll_vehicle_settle();
            } else {
                PENDING_VEHICLE_SETTLE.store(0, Ordering::Release);
            }
        }

        if PAYMENT_AWAITED.load(Ordering::Acquire) {
            at.poll_payment(ped);
        }

        // Execute at most one queued cheat operation per tick, and only when the
        // player ped is spawned in the world (except clock pause, which is global).
        let Some(op) = crate::state::take_pending() else {
            return;
        };
        match op {
            PendingOp::PauseClock(paused) => at.pause_clock(paused),
            PendingOp::ExecuteCheat(id) => {
                if ped != 0 {
                    at.execute_cheat(id);
                }
            }
            PendingOp::SpawnVehicle(preset) => {
                if ped != 0 {
                    at.spawn_vehicle_preset(preset);
                }
            }
            PendingOp::ClearWanted => {
                if ped != 0 {
                    at.set_wanted_helper(ped, 0);
                }
            }
            PendingOp::RefillAmmo => {
                if ped != 0 {
                    at.refill_ammo(ped);
                }
            }
            PendingOp::GiveWeapon(weapon) => {
                if ped != 0 {
                    at.give_weapon(ped, weapon);
                }
            }
            PendingOp::GiveArmor => {
                if ped != 0 {
                    at.give_armor(ped, health_bar);
                }
            }
            PendingOp::RandomOutfit => {
                if ped != 0 && veh == 0 {
                    at.random_outfit(ped);
                } else {
                    tracing::warn!("cheats: random dress set: only on foot");
                }
            }
            PendingOp::ClearHeat => {
                if ped != 0 {
                    at.clear_heat(ped);
                }
            }
            PendingOp::FillBuckMe => {
                if ped != 0 {
                    at.fill_buckme(ped);
                }
            }
            PendingOp::ResetProfile => {
                if ped != 0 {
                    at.reset_profile(ped);
                }
            }
            PendingOp::RepairVehicle => {
                if veh != 0 {
                    at.vehicle_repair(veh);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proof_state_packing_round_trips_entity_id_and_native_flag() {
        assert_eq!(unpack_proof_state(0), None);
        for id in [0u32, 1, 0x1_2345, u32::MAX] {
            for had_native in [false, true] {
                let packed = pack_proof_state(id, had_native);
                assert_ne!(packed, 0);
                assert_eq!(unpack_proof_state(packed), Some((id, had_native)));
            }
        }
    }

    #[test]
    fn a_hit_vehicle_is_touched_up_once_the_hits_stop() {
        let mut t = TouchUp::NONE;
        assert!((0..500).all(|_| !t.step(false)), "nothing to repair without a hit");
        assert!(!t.step(true));
        let due: Vec<u32> = (1..=200).filter(|_| t.step(false)).collect();
        assert_eq!(due, [TOUCH_UP_QUIET_TICKS], "one repair for one hit");
    }

    #[test]
    fn a_vehicle_hit_all_the_time_is_still_touched_up() {
        let mut t = TouchUp::NONE;
        let due: Vec<u32> = (1..=2 * TOUCH_UP_MAX_TICKS).filter(|_| t.step(true)).collect();
        assert_eq!(due, [TOUCH_UP_MAX_TICKS, 2 * TOUCH_UP_MAX_TICKS]);
    }

    #[test]
    fn settle_state_packing_round_trips_ticks_and_prev_id() {
        assert_eq!(pack_settle_state(0, 0x1234), 0);
        assert_eq!(unpack_settle_state(0), None);
        for ticks in [1u32, 2, VEHICLE_SETTLE_TIMEOUT_TICKS, u32::MAX] {
            for prev_id in [0u32, 1, ENTITY_ID_INDEX_MASK, 0x0040_0012, u32::MAX] {
                let packed = pack_settle_state(ticks, prev_id);
                assert_ne!(packed, 0);
                assert_eq!(unpack_settle_state(packed), Some((ticks, prev_id)));
            }
        }
    }

    #[test]
    fn bars_rise_to_the_title_limit_and_no_further() {
        assert_eq!(raised_base(100.0, 250.0), 250.0);
        assert_eq!(raised_base(100.0, 100.0), 100.0);
        assert_eq!(raised_base(100.0, 80.0), 100.0);
        assert_eq!(raised_base(100.0, f32::MAX), 100.0 * MAX_RAISE);
        assert_eq!(raised_base(100.0, f32::NAN), 100.0);
        assert_eq!(raised_base(0.0, 100.0), 0.0);
    }

    #[test]
    fn a_raised_bar_is_only_ours_while_unchanged() {
        let r = Raised { bar: 0x1000, original: 100.0, raised: 250.0 };
        assert!(r.is_current(0x1000, 250.0));
        assert!(r.is_current(0x1000, 250.01));
        assert!(!r.is_current(0x1000, 100.0));
        assert!(!r.is_current(0x2000, 250.0));
        assert!(!Raised::NONE.is_current(0, 0.0));
    }

    #[test]
    fn armor_absorbs_until_used_up_and_lets_the_rest_through() {
        assert_eq!(absorb(100.0, -30.0), (70.0, 0.0));
        assert_eq!(absorb(70.0, -70.0), (0.0, 0.0));
        assert_eq!(absorb(20.0, -50.0), (0.0, -30.0));
        assert_eq!(absorb(0.0, -5.0), (0.0, -5.0));
        // Used-up armor must read as none in the hook's quick check.
        assert_eq!(absorb(70.0, -70.0).0.to_bits(), 0);
        assert_eq!(absorb(20.0, -50.0).0.to_bits(), 0);
    }

    #[test]
    fn refill_fills_to_the_limit_or_a_fixed_amount_without_one() {
        assert_eq!(refill_target(10, 120, true), Some(120));
        assert_eq!(refill_target(120, 120, true), None);
        assert_eq!(refill_target(10, NO_LIMIT, true), Some(UNLIMITED_REFILL));
        assert_eq!(refill_target(2000, NO_LIMIT, true), None);
        assert_eq!(refill_target(0, NO_LIMIT, false), None);
        assert_eq!(refill_target(0, 0, true), None);
        assert_eq!(refill_target(0, i64::MAX, true), None);
    }

    #[test]
    fn money_fills_up_to_the_limit() {
        assert_eq!(money_to_add(250, 1_000), Some(750));
        assert_eq!(money_to_add(1_000, 1_000), None);
        assert_eq!(money_to_add(1_500, 1_000), None);
        assert_eq!(money_to_add(1, NO_LIMIT), Some(MOST_MONEY - 1));
        assert_eq!(money_to_add(0, i64::MAX), Some(MOST_MONEY));
        assert_eq!(money_to_add(MOST_MONEY, NO_LIMIT), None);
        // The set does not take money, or the balance is not one.
        assert_eq!(money_to_add(0, 0), None);
        assert_eq!(money_to_add(-1, 1_000), None);
    }

    #[test]
    fn a_payment_is_announced_once_all_of_it_is_there() {
        let payment = |ticks| Payment { ped_id: 1, have: 1_551, placed: 98_449, ticks };
        let mut p = payment(5);
        assert_eq!(p.step(Some(1_551)), Arrival::Wait);
        assert_eq!(p.step(Some(50_000)), Arrival::Wait);
        assert_eq!(p.step(Some(100_000)), Arrival::Came { added: 98_449, now: 100_000 });
        assert_eq!(payment(1).step(Some(50_000)), Arrival::Came { added: 48_449, now: 50_000 });
        assert_eq!(payment(1).step(Some(1_551)), Arrival::Missing);
        assert_eq!(payment(5).step(None), Arrival::Missing);
    }

    #[test]
    fn dollars_are_grouped_by_thousands() {
        for (amount, text) in [(0, "$0"), (999, "$999"), (1_000, "$1,000"), (MOST_MONEY, "$999,999,999"), (-1_234, "-$1,234")] {
            assert_eq!(dollars(amount), text);
        }
    }

    #[test]
    fn item_lists_have_the_layout_of_the_title() {
        assert_eq!(size_of::<ItemPlace>(), 0x38);
        assert_eq!(std::mem::offset_of!(ItemPlace, amount), 0x20);
        assert_eq!(std::mem::offset_of!(ItemPlace, slot), 0x30);
        assert_eq!(std::mem::offset_of!(ItemPlaces, entries), 8);
        assert_eq!(std::mem::offset_of!(ItemPlaces, own), 0x10);
        assert!(size_of::<Transaction>() >= 0x1E8);
        assert_eq!(joaat("currency_cash"), ITEM_CASH);
    }

    #[test]
    fn add_weapon_request_matches_title_abi_layout() {
        use std::mem::{offset_of, size_of};
        assert_eq!(size_of::<AddWeaponRequest>(), 0x90);
        assert_eq!(offset_of!(AddWeaponRequest, table), 0x18);
        assert_eq!(offset_of!(AddWeaponRequest, preset_hash), 0x60);
        assert_eq!(offset_of!(AddWeaponRequest, spec_hash), 0x64);
        assert_eq!(offset_of!(AddWeaponRequest, reason), 0x70);
        assert_eq!(offset_of!(AddWeaponRequest, ammo), 0x74);
        assert_eq!(offset_of!(AddWeaponRequest, flags), 0x78);
        assert_eq!(size_of::<NoCallback>(), 0x70);
    }

    #[test]
    fn place_on_ground_params_matches_title_abi_layout() {
        assert_eq!(std::mem::size_of::<PlaceOnGroundParams>(), 0xF0);
        assert_eq!(std::mem::align_of::<PlaceOnGroundParams>(), 16);
        assert_eq!(std::mem::offset_of!(PlaceOnGroundParams, model_idx), 0x44);
        assert_eq!(std::mem::offset_of!(PlaceOnGroundParams, up_dist), 0x6C);
        assert_eq!(std::mem::offset_of!(PlaceOnGroundParams, down_dist), 0x70);
        assert_eq!(std::mem::offset_of!(PlaceOnGroundParams, flags_78), 0x78);
        assert_eq!(std::mem::offset_of!(PlaceOnGroundParams, flags_7a), 0x7A);
        assert_eq!(std::mem::offset_of!(PlaceOnGroundParams, _neg1_80), 0x80);
        assert_eq!(std::mem::offset_of!(PlaceOnGroundParams, mode), 0x88);
        assert_eq!(std::mem::offset_of!(PlaceOnGroundParams, sub_mat), 0x90);
        assert_eq!(std::mem::offset_of!(PlaceOnGroundParams, sub_ptr), 0xD0);
        assert_eq!(std::mem::offset_of!(PlaceOnGroundParams, extra_e0), 0xE0);

        let p = PlaceOnGroundParams::new(VEHICLE_GROUND_UP_DIST, VEHICLE_GROUND_DOWN_DIST);
        assert_eq!(p.model_idx, MODEL_IDX_INVALID);
        assert_eq!(p.up_dist, VEHICLE_GROUND_UP_DIST);
        assert_eq!(p.down_dist, VEHICLE_GROUND_DOWN_DIST);
        assert_eq!(p.flags_78, 0x0100);
        assert_eq!(p._neg1_80, u32::MAX);
        assert_eq!(p.sub_ptr, 0);
        assert_eq!(p.extra_e0, 0);
    }
}
