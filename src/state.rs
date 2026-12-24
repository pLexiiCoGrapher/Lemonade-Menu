//! The cheats: their names, their switches and the queue of what is to be done.
//!
//! All state here is thread-safe: the menu toggles flags or enqueues actions
//! from its own thread, hot detours read atomic flags directly with no
//! allocations or locks, and queued actions execute on the title's own main
//! update thread during `frame_game_state_ingame_tick_q`.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// Live ON/OFF cheat toggles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle {
    GodMode,
    VehicleGodMode,
    NeverWanted,
    InfiniteStamina,
    InfiniteFocus,
    FreezeTime,
    KeepSaving,
}

/// Vehicle spawn categories resolved against the title's live `CModelInfo` table
/// before calling `spawn_cheat_vehicle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VehiclePreset {
    Sports,
    Muscle,
    OffRoad,
    Pickup,
    Motorcycle,
    Police,
    Helicopter,
    Caddy,
    Random,
}

impl VehiclePreset {
    /// Ordered candidate model names probed via `lookup_model` (empty for `Random`,
    /// which scans the live `CModelInfo` table directly).
    pub const fn candidates(self) -> &'static [&'static str] {
        match self {
            Self::Sports => &[
                "cheetah", "cheetah2", "cheetah3", "banshee", "banshee2", "coquette",
                "coquette4", "comet2", "comet6", "infernus", "turismo", "turismor",
                "turismo3", "entityxf", "zentorno", "adder", "elegy", "sultan", "jester",
                "carbonizzare", "feltzer2", "rapidgt", "buffalo", "buffalo4", "hemming",
                "reclaimer",
            ],
            Self::Muscle => &[
                "tulip", "tulip2", "dominator", "dominator7", "dominator8", "gauntlet",
                "gauntlet4", "sabregt", "vigero", "vigero2", "impaler", "impaler5",
                "dukes", "phoenix", "ruiner", "buccaneer", "stallion", "tampa",
                "picador", "reclaimerclassic",
            ],
            Self::OffRoad => &[
                "caracara4x4", "kamacho", "sandkingxt", "sandking_4dr", "riata",
                "rebel", "rancher",
            ],
            Self::Pickup => &[
                "yosemite1500", "bison3800", "bison1800", "bison900", "bison",
                "bobcatxl", "contender", "walton", "yosemite", "ganado", "montagnepu",
            ],
            Self::Motorcycle => &[
                "sanchez", "sanchez2", "pcj", "bati", "bati2", "akuma", "hakuchou",
                "manchez", "manchez2", "bf400", "faggio", "faggio2", "enduro",
                "ruffian", "vader", "double", "daemon", "mb210",
            ],
            Self::Police => &[
                "police", "police2", "police3", "police4", "police5", "sheriff",
                "sheriff2", "fbi", "fbi2", "polgauntlet", "polimpaler5", "polgreenwood",
                "poldorado", "polcaracara", "ambulance", "firetruk", "riot",
            ],
            Self::Helicopter => &[
                "buzzard", "buzzard2", "maverick", "frogger", "polmav", "annihilator",
                "annihilator2", "cargobob", "swift", "conada", "sparrow", "havok",
                "valkyrie", "savage",
            ],
            Self::Caddy => &["caddy"],
            Self::Random => &[],
        }
    }
}

/// GTA VI 64-bit case-insensitive model hash (`0x144F66DE0`): MurmurHash3_x64_128
/// (seed 0) over ASCII-lowercased bytes (`\` normalized to `/`), finalized with
/// `len & 0xFF` and `fmix64(h1).wrapping_add(fmix64(h2))`.
pub const fn model_hash(name: &str) -> u64 {
    const C1: u64 = 0x87C3_7B91_1142_53D5;
    const C2: u64 = 0x4CF5_AD43_2745_937F;
    const fn norm(b: u8) -> u8 {
        match b {
            b'A'..=b'Z' => b + 32,
            b'\\' => b'/',
            _ => b,
        }
    }
    const fn fmix64(mut k: u64) -> u64 {
        k ^= k >> 33;
        k = k.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
        k ^= k >> 33;
        k = k.wrapping_mul(0xC4CE_B9FE_1A85_EC53);
        k ^ (k >> 33)
    }

    let bytes = name.as_bytes();
    let len = bytes.len();
    let blocks = len / 16;
    let mut h1: u64 = 0;
    let mut h2: u64 = 0;

    let mut i = 0;
    while i < blocks {
        let base = i * 16;
        let mut k1: u64 = 0;
        let mut k2: u64 = 0;
        let mut j = 0;
        while j < 8 {
            k1 |= (norm(bytes[base + j]) as u64) << (j * 8);
            k2 |= (norm(bytes[base + 8 + j]) as u64) << (j * 8);
            j += 1;
        }
        k1 = k1.wrapping_mul(C1).rotate_left(31).wrapping_mul(C2);
        h1 ^= k1;
        h1 = h1.rotate_left(27).wrapping_add(h2).wrapping_mul(5).wrapping_add(0x52DC_E729);

        k2 = k2.wrapping_mul(C2).rotate_left(33).wrapping_mul(C1);
        h2 ^= k2;
        h2 = h2.rotate_left(31).wrapping_add(h1).wrapping_mul(5).wrapping_add(0x3849_5AB5);
        i += 1;
    }

    let tail = blocks * 16;
    let rem = len & 15;
    if rem > 8 {
        let mut k2: u64 = 0;
        let mut j = 8;
        while j < rem {
            k2 |= (norm(bytes[tail + j]) as u64) << ((j - 8) * 8);
            j += 1;
        }
        k2 = k2.wrapping_mul(C2).rotate_left(33).wrapping_mul(C1);
        h2 ^= k2;
    }
    if rem > 0 {
        let mut k1: u64 = 0;
        let n = if rem < 8 { rem } else { 8 };
        let mut j = 0;
        while j < n {
            k1 |= (norm(bytes[tail + j]) as u64) << (j * 8);
            j += 1;
        }
        k1 = k1.wrapping_mul(C1).rotate_left(31).wrapping_mul(C2);
        h1 ^= k1;
    }

    let len_byte = (len & 0xFF) as u64;
    h1 ^= len_byte;
    h2 ^= len_byte;
    h1 = h1.wrapping_add(h2);
    h2 = h2.wrapping_add(h1);
    fmix64(h1).wrapping_add(fmix64(h2))
}

/// How a weapon in a pack is named, which decides the title function that gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weapon {
    /// A `WEAPONSPEC_*` that takes ammo.
    Gun(&'static str),
    /// A `WEAPONSPEC_*` with no ammo type: the title rejects a request that names an amount.
    Melee(&'static str),
    /// A `WEAPONPRESET_*`: a spec with its attachments.
    Preset(&'static str),
}

impl Weapon {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Gun(n) | Self::Melee(n) | Self::Preset(n) => n,
        }
    }
}

/// Weapon packs in the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WeaponPack {
    Nuttertools,
    Professionaltools,
    Thugstools,
}

impl WeaponPack {
    pub const fn weapons(self) -> &'static [Weapon] {
        use Weapon::{Gun, Melee, Preset};
        match self {
            Self::Nuttertools => &[
                Gun("WEAPONSPEC_PISTOL_CIVILIAN_DEFAULT"),
                Gun("WEAPONSPEC_REVOLVER_COMPACT_DEFAULT"),
                Gun("WEAPONSPEC_SMG_MICRO_DEFAULT"),
                Gun("WEAPONSPEC_SHOTGUN_PUMPACTION_DEFAULT"),
                Gun("WEAPONSPEC_AUTORIFLE_ASSAULT_DEFAULT"),
                Melee("WEAPONSPEC_MELEE_BAT_DEFAULT"),
                Gun("WEAPONSPEC_THROWN_MOLOTOV_DEFAULT"),
            ],
            Self::Professionaltools => &[
                Preset("WEAPONPRESET_PISTOL_SERVICE_MISSION_MNYKIDNP_SUPPRESSED_01"),
                Gun("WEAPONSPEC_SMG_COMBATPDW_DEFAULT"),
                Gun("WEAPONSPEC_SMG_TACTICAL_DEFAULT"),
                Gun("WEAPONSPEC_AUTORIFLE_SPECIAL_DEFAULT"),
                Gun("WEAPONSPEC_TACRIFLE_MARKSMAN_ADV"),
                Melee("WEAPONSPEC_MELEE_SWITCHBLADE_DEFAULT"),
                Gun("WEAPONSPEC_THROWN_FLASHBANG_DEFAULT"),
                Gun("WEAPONSPEC_THROWN_BOMB_DEFAULT"),
            ],
            Self::Thugstools => &[
                Gun("WEAPONSPEC_REVOLVER_MAGNUM_DEFAULT"),
                Gun("WEAPONSPEC_PISTOL_MILITARY_BURST"),
                Gun("WEAPONSPEC_SHOTGUN_DOUBLE_SHORT"),
                Gun("WEAPONSPEC_AUTORIFLE_ASSAULT_SHORT"),
                Gun("WEAPONSPEC_SMG_HEAVY_DEFAULT"),
                Melee("WEAPONSPEC_MELEE_KNUCKLE_DEFAULT"),
                Melee("WEAPONSPEC_MELEE_GOLFCLUB_DEFAULT"),
                Gun("WEAPONSPEC_THROWN_MOLOTOV_DEFAULT"),
            ],
        }
    }
}

/// One-shot built-in cheat actions dispatched on the title's main update thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    FullHealRepair,
    ClearWanted,
    RaiseWanted,
    LowerWanted,
    RepairVehicle,
    CycleWeather,
    SpawnVehicle(VehiclePreset),
    RefillAmmo,
    GiveWeapons(WeaponPack),
    FillBuckMe,
    ClearHeat,
    ResetProfile,
    RandomOutfit,
    ResetAll,
}

/// Internal main-thread operation drained by `crate::cheats::tick`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingOp {
    ExecuteCheat(i32),
    SpawnVehicle(VehiclePreset),
    ClearWanted,
    RepairVehicle,
    PauseClock(bool),
    RefillAmmo,
    GiveWeapon(Weapon),
    GiveArmor,
    FillBuckMe,
    ClearHeat,
    ResetProfile,
    RandomOutfit,
}

/// Kind of entry shown in the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheatKind {
    Toggle(Toggle),
    Action(Action),
}

/// Static metadata for one row in the menu.
#[derive(Clone, Copy, Debug)]
pub struct CheatEntry {
    pub label: &'static str,
    pub about: &'static str,
    pub kind: CheatKind,
}

/// Ordered list of rows displayed in the menu.
pub const CHEATS: &[CheatEntry] = &[
    CheatEntry {
        label: "Infinite health",
        about: "You take no damage. Health goes to the longest bar the game allows and stays full.",
        kind: CheatKind::Toggle(Toggle::GodMode),
    },
    CheatEntry {
        label: "Vehicle invincibility",
        about: "The vehicle you are in takes no damage: no dents, no scratches, no lost parts.",
        kind: CheatKind::Toggle(Toggle::VehicleGodMode),
    },
    CheatEntry {
        label: "Never wanted",
        about: "Clears your wanted level and blocks new wanted stars while enabled.",
        kind: CheatKind::Toggle(Toggle::NeverWanted),
    },
    CheatEntry {
        label: "Infinite stamina",
        about: "Raises stamina to the longest bar the game allows and keeps it full.",
        kind: CheatKind::Toggle(Toggle::InfiniteStamina),
    },
    CheatEntry {
        label: "Infinite focus",
        about: "Raises focus to the longest bar the game allows and keeps it full.",
        kind: CheatKind::Toggle(Toggle::InfiniteFocus),
    },
    CheatEntry {
        label: "Freeze time of day",
        about: "Pauses or resumes the in-game world clock.",
        kind: CheatKind::Toggle(Toggle::FreezeTime),
    },
    CheatEntry {
        label: "Keep saving on",
        about: "Without this the game stops saving once one of its own cheats is used, such as heal or wanted level.",
        kind: CheatKind::Toggle(Toggle::KeepSaving),
    },
    CheatEntry {
        label: "Full health & repair",
        about: "Runs the built-in heal cheat: refills health, armor, stamina, focus, and vehicle.",
        kind: CheatKind::Action(Action::FullHealRepair),
    },
    CheatEntry {
        label: "Clear wanted level",
        about: "Immediately removes all active wanted stars.",
        kind: CheatKind::Action(Action::ClearWanted),
    },
    CheatEntry {
        label: "Wanted level +1",
        about: "Runs the built-in cheat to add one wanted star.",
        kind: CheatKind::Action(Action::RaiseWanted),
    },
    CheatEntry {
        label: "Wanted level -1",
        about: "Runs the built-in cheat to remove one wanted star.",
        kind: CheatKind::Action(Action::LowerWanted),
    },
    CheatEntry {
        label: "Repair current vehicle",
        about: "Instantly repairs the vehicle you are currently in.",
        kind: CheatKind::Action(Action::RepairVehicle),
    },
    CheatEntry {
        label: "Cycle weather",
        about: "Runs the built-in cheat to step to the next weather state.",
        kind: CheatKind::Action(Action::CycleWeather),
    },
    CheatEntry {
        label: "Refill ammo",
        about: "Fills the ammo of every weapon you carry to its maximum.",
        kind: CheatKind::Action(Action::RefillAmmo),
    },
    CheatEntry {
        label: "Nuttertools",
        about: "Body armor, pistol, revolver, micro SMG, pump shotgun, assault rifle, bat and molotovs. Skips what you have no room for.",
        kind: CheatKind::Action(Action::GiveWeapons(WeaponPack::Nuttertools)),
    },
    CheatEntry {
        label: "Professionaltools",
        about: "Body armor, suppressed pistol, PDW, tactical SMG, two rifles, switchblade, flashbangs and bombs. Skips what you have no room for.",
        kind: CheatKind::Action(Action::GiveWeapons(WeaponPack::Professionaltools)),
    },
    CheatEntry {
        label: "Thugstools",
        about: "Body armor, magnum, burst pistol, sawn-off, short rifle, heavy SMG, knuckles, golf club and molotovs. Skips what you have no room for.",
        kind: CheatKind::Action(Action::GiveWeapons(WeaponPack::Thugstools)),
    },
    CheatEntry {
        label: "Add money (BuckMe max)",
        about: "pLexii sends you money: fills your current character's BuckMe account to the most the game allows.",
        kind: CheatKind::Action(Action::FillBuckMe),
    },
    CheatEntry {
        label: "Clear violence meter",
        about: "Makes the police forget the descriptions they hold of you, your outfit and your vehicle.",
        kind: CheatKind::Action(Action::ClearHeat),
    },
    CheatEntry {
        label: "Reset criminal profile",
        about: "Sets your criminal profile to 0. A profile the game has made permanent is left alone.",
        kind: CheatKind::Action(Action::ResetProfile),
    },
    CheatEntry {
        label: "Random clothes",
        about: "Dresses you in another full outfit of your character. Use it on foot and outside missions.",
        kind: CheatKind::Action(Action::RandomOutfit),
    },
    CheatEntry {
        label: "Spawn sports car",
        about: "Spawns a sports car in front of the player (cycles models on repeat use; requires open space).",
        kind: CheatKind::Action(Action::SpawnVehicle(VehiclePreset::Sports)),
    },
    CheatEntry {
        label: "Spawn muscle car",
        about: "Spawns a muscle car in front of the player (cycles models on repeat use; requires open space).",
        kind: CheatKind::Action(Action::SpawnVehicle(VehiclePreset::Muscle)),
    },
    CheatEntry {
        label: "Spawn off-road 4x4",
        about: "Spawns an off-road 4x4 in front of the player (cycles models on repeat use; requires open space).",
        kind: CheatKind::Action(Action::SpawnVehicle(VehiclePreset::OffRoad)),
    },
    CheatEntry {
        label: "Spawn pickup truck",
        about: "Spawns a pickup truck in front of the player (cycles models on repeat use; requires open space).",
        kind: CheatKind::Action(Action::SpawnVehicle(VehiclePreset::Pickup)),
    },
    CheatEntry {
        label: "Spawn motorcycle",
        about: "Spawns a motorcycle in front of the player (cycles models on repeat use; requires open space).",
        kind: CheatKind::Action(Action::SpawnVehicle(VehiclePreset::Motorcycle)),
    },
    CheatEntry {
        label: "Spawn police vehicle",
        about: "Spawns a police or emergency vehicle in front of the player (cycles models on repeat use).",
        kind: CheatKind::Action(Action::SpawnVehicle(VehiclePreset::Police)),
    },
    CheatEntry {
        label: "Spawn helicopter",
        about: "Spawns a helicopter in front of the player (cycles models on repeat use; requires open space).",
        kind: CheatKind::Action(Action::SpawnVehicle(VehiclePreset::Helicopter)),
    },
    CheatEntry {
        label: "Spawn golf cart (Caddy)",
        about: "Spawns a Caddy golf cart in front of the player (requires open space).",
        kind: CheatKind::Action(Action::SpawnVehicle(VehiclePreset::Caddy)),
    },
    CheatEntry {
        label: "Spawn random vehicle",
        about: "Spawns the next vehicle model from the game's loaded model table in front of the player.",
        kind: CheatKind::Action(Action::SpawnVehicle(VehiclePreset::Random)),
    },
    CheatEntry {
        label: "Turn everything off",
        about: "Turns off all active cheat toggles and resumes the world clock.",
        kind: CheatKind::Action(Action::ResetAll),
    },
];

static HOOKED: AtomicBool = AtomicBool::new(false);
static GOD_MODE: AtomicBool = AtomicBool::new(false);
static VEHICLE_GOD_MODE: AtomicBool = AtomicBool::new(false);
static NEVER_WANTED: AtomicBool = AtomicBool::new(false);
static INFINITE_STAMINA: AtomicBool = AtomicBool::new(false);
static INFINITE_FOCUS: AtomicBool = AtomicBool::new(false);
static FREEZE_TIME: AtomicBool = AtomicBool::new(false);
static KEEP_SAVING: AtomicBool = AtomicBool::new(false);

static PENDING: Mutex<VecDeque<PendingOp>> = Mutex::new(VecDeque::new());
static HAS_PENDING: AtomicBool = AtomicBool::new(false);
const MAX_PENDING: usize = 32;

/// Records whether the title's cheat hooks were installed for this build.
pub fn mark_hooked(ready: bool) {
    HOOKED.store(ready, Ordering::Release);
}

/// Whether the title's cheat hooks are active in this run.
pub fn is_hooked() -> bool {
    HOOKED.load(Ordering::Acquire)
}

fn flag(t: Toggle) -> &'static AtomicBool {
    match t {
        Toggle::GodMode => &GOD_MODE,
        Toggle::VehicleGodMode => &VEHICLE_GOD_MODE,
        Toggle::NeverWanted => &NEVER_WANTED,
        Toggle::InfiniteStamina => &INFINITE_STAMINA,
        Toggle::InfiniteFocus => &INFINITE_FOCUS,
        Toggle::FreezeTime => &FREEZE_TIME,
        Toggle::KeepSaving => &KEEP_SAVING,
    }
}

/// Reads the current ON/OFF state of a cheat toggle.
pub fn get(t: Toggle) -> bool {
    flag(t).load(Ordering::Acquire)
}

/// Sets a cheat toggle and queues any corresponding main-thread sync action.
pub fn set(t: Toggle, on: bool) {
    flag(t).store(on, Ordering::Release);
    match t {
        Toggle::NeverWanted if on => push_pending(PendingOp::ClearWanted),
        Toggle::FreezeTime => push_pending(PendingOp::PauseClock(on)),
        _ => {}
    }
}

/// Flips a cheat toggle and returns its new state.
pub fn toggle(t: Toggle) -> bool {
    let next = !get(t);
    set(t, next);
    next
}

/// Enqueues a one-shot cheat action (or resets all toggles for `Action::ResetAll`).
pub fn trigger(action: Action) {
    match action {
        Action::FullHealRepair => push_pending(PendingOp::ExecuteCheat(2)),
        Action::ClearWanted => push_pending(PendingOp::ClearWanted),
        Action::RaiseWanted => push_pending(PendingOp::ExecuteCheat(3)),
        Action::LowerWanted => push_pending(PendingOp::ExecuteCheat(4)),
        Action::RepairVehicle => push_pending(PendingOp::RepairVehicle),
        Action::CycleWeather => push_pending(PendingOp::ExecuteCheat(6)),
        Action::SpawnVehicle(preset) => push_pending(PendingOp::SpawnVehicle(preset)),
        Action::RefillAmmo => push_pending(PendingOp::RefillAmmo),
        Action::FillBuckMe => push_pending(PendingOp::FillBuckMe),
        Action::ClearHeat => push_pending(PendingOp::ClearHeat),
        Action::ResetProfile => push_pending(PendingOp::ResetProfile),
        Action::RandomOutfit => push_pending(PendingOp::RandomOutfit),
        // One weapon a tick, then the ammo: the title adds each as its own transaction.
        Action::GiveWeapons(pack) => {
            push_pending(PendingOp::GiveArmor);
            for &w in pack.weapons() {
                push_pending(PendingOp::GiveWeapon(w));
            }
            push_pending(PendingOp::RefillAmmo);
        }
        Action::ResetAll => {
            let was_frozen = get(Toggle::FreezeTime);
            GOD_MODE.store(false, Ordering::Release);
            VEHICLE_GOD_MODE.store(false, Ordering::Release);
            NEVER_WANTED.store(false, Ordering::Release);
            INFINITE_STAMINA.store(false, Ordering::Release);
            INFINITE_FOCUS.store(false, Ordering::Release);
            FREEZE_TIME.store(false, Ordering::Release);
            KEEP_SAVING.store(false, Ordering::Release);
            if was_frozen {
                push_pending(PendingOp::PauseClock(false));
            }
        }
    }
}

/// Count of currently active gameplay cheat toggles (excludes `KeepSaving`).
pub fn active_count() -> usize {
    [
        Toggle::GodMode,
        Toggle::VehicleGodMode,
        Toggle::NeverWanted,
        Toggle::InfiniteStamina,
        Toggle::InfiniteFocus,
        Toggle::FreezeTime,
    ]
    .into_iter()
    .filter(|&t| get(t))
    .count()
}

/// Every switch that is on, as a bit each.
pub fn switches() -> u32 {
    [
        Toggle::GodMode,
        Toggle::VehicleGodMode,
        Toggle::NeverWanted,
        Toggle::InfiniteStamina,
        Toggle::InfiniteFocus,
        Toggle::FreezeTime,
        Toggle::KeepSaving,
    ]
    .into_iter()
    .fold(0, |bits, t| bits << 1 | u32::from(get(t)))
}

fn push_pending(op: PendingOp) {
    let mut q = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if q.len() >= MAX_PENDING {
        q.pop_front();
    }
    q.push_back(op);
    HAS_PENDING.store(true, Ordering::Release);
}

/// Lock-free check for whether any main-thread cheat operation is queued.
pub fn has_pending() -> bool {
    HAS_PENDING.load(Ordering::Acquire)
}

/// Pops one queued main-thread cheat operation, if any.
pub fn take_pending() -> Option<PendingOp> {
    let mut q = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    let op = q.pop_front();
    if q.is_empty() {
        HAS_PENDING.store(false, Ordering::Release);
    }
    op
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggles_and_actions_queue_expected_ops() {
        while take_pending().is_some() {}
        trigger(Action::ResetAll);
        while take_pending().is_some() {}

        assert!(!get(Toggle::KeepSaving));
        assert!(!get(Toggle::GodMode));
        assert_eq!(active_count(), 0);
        assert!(!has_pending());

        assert!(toggle(Toggle::KeepSaving));
        assert!(get(Toggle::KeepSaving));
        assert_eq!(active_count(), 0);

        assert!(toggle(Toggle::GodMode));
        // The bars are held each tick, with nothing queued.
        assert_eq!(take_pending(), None);
        assert!(!has_pending());
        assert!(toggle(Toggle::NeverWanted));
        assert_eq!(take_pending(), Some(PendingOp::ClearWanted));
        assert!(toggle(Toggle::FreezeTime));
        assert_eq!(take_pending(), Some(PendingOp::PauseClock(true)));
        assert_eq!(active_count(), 3);

        trigger(Action::FullHealRepair);
        assert_eq!(take_pending(), Some(PendingOp::ExecuteCheat(2)));
        trigger(Action::SpawnVehicle(VehiclePreset::OffRoad));
        assert_eq!(take_pending(), Some(PendingOp::SpawnVehicle(VehiclePreset::OffRoad)));

        trigger(Action::FillBuckMe);
        assert_eq!(take_pending(), Some(PendingOp::FillBuckMe));
        trigger(Action::ClearHeat);
        assert_eq!(take_pending(), Some(PendingOp::ClearHeat));
        trigger(Action::RandomOutfit);
        assert_eq!(take_pending(), Some(PendingOp::RandomOutfit));
        trigger(Action::ResetProfile);
        assert_eq!(take_pending(), Some(PendingOp::ResetProfile));
        trigger(Action::GiveWeapons(WeaponPack::Thugstools));
        assert_eq!(take_pending(), Some(PendingOp::GiveArmor));
        for &w in WeaponPack::Thugstools.weapons() {
            assert_eq!(take_pending(), Some(PendingOp::GiveWeapon(w)));
        }
        assert_eq!(take_pending(), Some(PendingOp::RefillAmmo));
        assert!(!has_pending());

        trigger(Action::ResetAll);
        assert_eq!(active_count(), 0);
        assert!(!get(Toggle::KeepSaving));
        assert_eq!(take_pending(), Some(PendingOp::PauseClock(false)));
        assert!(!has_pending());
    }

    #[test]
    fn weapon_names_hash_as_the_title_does_and_are_the_right_kind() {
        // An immediate in the title's own code (title+0x9A0CD2).
        assert_eq!(crate::joaat("WEAPONPRESET_SHOTGUN_PUMPACTION_STANDARD"), 0x097F_53AD);
        for pack in [WeaponPack::Nuttertools, WeaponPack::Professionaltools, WeaponPack::Thugstools] {
            // With the armor and the ammo.
            assert!(pack.weapons().len() + 2 <= MAX_PENDING);
            for w in pack.weapons() {
                let n = w.name();
                assert_eq!(matches!(w, Weapon::Preset(_)), n.starts_with("WEAPONPRESET_"), "{n}");
                assert_eq!(matches!(w, Weapon::Melee(_)), n.starts_with("WEAPONSPEC_MELEE_"), "{n}");
            }
        }
    }

    #[test]
    fn model_hash_matches_title_hashes() {
        // Empty string.
        assert_eq!(model_hash(""), 0);

        // Legacy GTA IV hashes still referenced in the title's execute_cheat table.
        assert_eq!(model_hash("annihilator"), 0x1D27_91CE_E56C_976B);
        assert_eq!(model_hash("nrg900"), 0x3B9B_283A_5603_D341);
        assert_eq!(model_hash("fbi"), 0x4E86_41A5_68EE_2D15);
        assert_eq!(model_hash("jetmax"), 0x71C4_65A1_4056_5342);
        assert_eq!(model_hash("comet"), 0xC39F_87F8_ECBD_A3FB);
        assert_eq!(model_hash("cognoscenti"), 0x76E8_A9BA_E0C0_7D92);
        assert_eq!(model_hash("supergt"), 0x53B4_CEE6_BF57_A0AC);
        assert_eq!(model_hash("sanchez"), 0x10D3_23D5_55AC_74DB);

        // Verified GTA VI vehicle model hashes extracted from the retail binary
        // (covers <8, 8..16, and exact 16-byte block lengths).
        assert_eq!(model_hash("caddy"), 0x7859_CDC2_6928_CE2D);
        assert_eq!(model_hash("caracara4x4"), 0x72FF_33CB_56CB_AFCB);
        assert_eq!(model_hash("kamacho"), 0x42DC_813E_B4C3_3611);
        assert_eq!(model_hash("sandkingxt"), 0x0BC3_14DB_3E5F_F14F);
        assert_eq!(model_hash("riata"), 0x1798_B68C_10F9_C5D6);
        assert_eq!(model_hash("yosemite1500"), 0x896C_98E9_E590_C2EB);
        assert_eq!(model_hash("bison3800"), 0x8F3A_F4A6_D609_6AE5);
        assert_eq!(model_hash("reclaimerclassic"), 0x272C_FEA2_B47C_0A26);

        // Case-insensitivity and backslash-to-slash normalization.
        assert_eq!(model_hash("CARACARA4X4"), model_hash("caracara4x4"));
        assert_eq!(model_hash(r"VEH\CADDY"), model_hash("veh/caddy"));
    }
}
