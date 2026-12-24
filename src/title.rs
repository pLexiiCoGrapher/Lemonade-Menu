//! Where things are in the one game executable Lemonade knows. Offsets are for that exact
//! build: `BUILD` tells it from any other before anything is touched.
//!
//! The table comes from the VODKA fork this mod grew out of (GPL-3.0-or-later).

/// What the image header of the known build says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Build {
    pub time_stamp: u32,
    pub size_of_image: u32,
}

pub const BUILD: Build = Build { time_stamp: 0x6AF7_83D4, size_of_image: 0x0B06_D000 };

/// `frame_game_state_ingame_tick_q(state)`: one frame of the game in play, on its main
/// update thread. Every call into the game is made after it returns.
pub const INGAME_TICK: Function = Function { rva: 0x81_2620, entry: &[0x56, 0x48, 0x83, 0xEC, 0x30], rip_relative: &[] };

/// A title function to detour.
#[derive(Debug, Clone, Copy)]
pub struct Function {
    /// Its offset in the image.
    pub rva: usize,
    /// Its first whole instructions, five bytes or more: what the detour's
    /// jump displaces. None is a relative branch or a branch's target.
    pub entry: &'static [u8],
    /// Offsets in `entry` of the 32-bit displacements of RIP-relative
    /// operands.
    pub rip_relative: &'static [usize],
}

/// Built-in cheat dispatcher and player/vehicle state hooks (`crate::cheats`).
#[derive(Debug, Clone, Copy)]
pub struct Cheats {
    /// `can_entity_take_damage(victim, attacker, dmg_info, a4, a5, ignore_proofs_mask) -> u8`:
    /// top-level entity damage gate called by `ApplyDamage` and weapon/collision paths;
    /// returns 0 to reject incoming damage even when `ignore_proofs_mask` is set.
    pub can_take_damage: Function,
    /// `apply_stat_bar_delta(bar, delta: f32, flags: u32)`: adjusts a stat bar (health,
    /// focus, stamina, or vehicle health) by `delta`; negative deltas drain the bar.
    pub apply_stat_bar_delta: Function,
    /// `set_stat_bar_value(bar, value: f32, flags: u32)`: directly overwrites a stat bar's
    /// current value (used by instant-kill/fall/script damage paths bypassing delta).
    pub set_stat_bar_value: Function,
    /// `is_infinite_stamina(ped_tagged) -> u8`: returns 1 when the ped has infinite stamina,
    /// routing stamina updates through the title's own full-refill branch.
    pub is_infinite_stamina: Function,
    /// `update_stat_bar(bar, dt: f32)`: moves a bar by its own rate, which may be negative;
    /// it does not go through `apply_stat_bar_delta`.
    pub update_stat_bar: Function,
    /// `set_wanted_level(ped, level: i32, a3: u8, a4: u8, a5: u8)`: sets a ped's wanted
    /// star level.
    pub set_wanted_level: Function,
    /// `mark_cheat_used()`: marks the current session as cheated (disabling saving and
    /// achievements). Detoured so saving can remain enabled when requested.
    pub mark_cheat_used: Function,
    /// `dent_vehicle_on_contact(body, vehicle, gfx, contact, deform)`: dents a vehicle where it
    /// touches something. Called for each contact, often far too light for a dent.
    pub dent_vehicle_on_contact: Function,
    /// `dent_vehicle(vehicle, hits, params)`: dents a vehicle at a list of points, for crashes
    /// and explosions, and may break parts off there.
    pub dent_vehicle: Function,
    /// `break_vehicle_part(body, part: u32, a3: u8) -> u8`: breaks a part (bumper, door, hood)
    /// loose. Returns 0 if it stays on, as for a part that may not break; every caller takes
    /// that for an answer.
    pub break_vehicle_part: Function,
    pub calls: CheatsCalls,
    pub globals: CheatsGlobals,
}

/// Title functions called on the main update thread by `crate::cheats`.
#[derive(Debug, Clone, Copy)]
pub struct CheatsCalls {
    /// `execute_cheat(cheat_id: *const i32)`: the title's own built-in cheat dispatcher
    /// (heal/repair, wanted +/-, weather cycle).
    pub execute_cheat: usize,
    /// `spawn_cheat_vehicle(model_hash: u64)`: streams the given vehicle model hash and
    /// queues a cheat vehicle spawn in front of the local player.
    pub spawn_cheat_vehicle: usize,
    /// `lookup_model(model_hash: u64, out_idx: *mut u32, ignore_blacklist: u8) -> *const c_void`:
    /// resolves a 64-bit model hash into a `CModelInfo*` and writes its `model_idx`.
    pub lookup_model: usize,
    /// `get_entity_by_id(entity_id: u32) -> *const c_void`: resolves a title entity ID (with
    /// pool and generation validation) into a live `CEntity*`, or null if invalid/deleted.
    pub get_entity_by_id: usize,
    /// `place_vehicle_on_ground(vehicle, params) -> u8`: `CVehicle::PlaceOnGround`, snaps a
    /// vehicle onto the ground surface using caller-specified probe distances (`+0x6C`/`+0x70`).
    pub place_vehicle_on_ground: usize,
    /// `place_on_ground_params_dtor(sub)`: releases the helper sub-object at `params + 0x90`
    /// after `place_vehicle_on_ground` returns.
    pub place_on_ground_params_dtor: usize,
    /// `activate_entity_physics(entity)`: activates an inactive `phInst` (`OBJECTSTATE_INACTIVE`
    /// -> active via `phSimulator::ActivateObject`) or resets an active collider's sleep timer.
    pub activate_entity_physics: usize,
    /// `set_wanted_helper(ped, level: i32)`: convenience wrapper calling `set_wanted_level`
    /// with `(1, 1, 1)`.
    pub set_wanted_helper: usize,
    /// `vehicle_repair(vehicle)`: repairs the given vehicle entity.
    pub vehicle_repair: usize,
    /// `get_vehicle_body_comp(entity_id: u32) -> *const c_void`: the vehicle component with the
    /// state of the body's parts, the `body` of `break_vehicle_part`; null for other entities.
    pub get_vehicle_body_comp: usize,
    /// `get_health_comp(entity_id: u32) -> *const c_void`: ECS component `0x4D` (inner health bar).
    pub get_health_comp: usize,
    /// `get_entity_health_comp(entity_id: u32) -> *const c_void`: ECS component `0x57`
    /// (primary `ApplyDamage` / death `CStatBar*` at `+entity_health_bar_at`).
    pub get_entity_health_comp: usize,
    /// `get_damage_proofs_comp(entity_id: u32) -> *const c_void`: ECS component `0x4F`
    /// (`CEntityDamageProofsComponent`, bit `0x10` at `+damage_proofs_flags_at` = invincible).
    pub get_damage_proofs_comp: usize,
    /// `get_ped_focus_comp(ped_id: u32) -> *const c_void`: returns the ped component with the
    /// bar at `focus_comp_bar_at`. That bar follows the infinite stamina flag; the focus
    /// ability has its own, from `get_ability_bar`.
    pub get_ped_focus_comp: usize,
    /// `refill_stat_bar(bar)`: refills a stat bar to its maximum.
    pub refill_stat_bar: usize,
    /// `set_stat_bar_base(bar, base: f32)`: scales a bar's parts so that their maximums add up
    /// to `base`, before each part's upper limit applies.
    pub set_stat_bar_base: usize,
    /// `get_stamina_comp(ped_id: u32) -> *const c_void`: a ped's stamina component.
    pub get_stamina_comp: usize,
    /// `get_abilities(ped_id: u32) -> *const c_void`: a ped's special abilities.
    pub get_abilities: usize,
    /// `get_ability_bar(ability) -> *const c_void`: the bar an ability drains.
    pub get_ability_bar: usize,
    /// `pause_clock(paused: u8)`: freezes or resumes the in-game time-of-day clock.
    pub pause_clock: usize,
    /// `get_inventory(entity_id: u32) -> *mut Inventory`: a ped's inventory, or null.
    pub get_inventory: usize,
    /// `get_ammo_total(items, ammo_hash: u32) -> i32`, `items` = inventory + `inventory_items_at`.
    pub get_ammo_total: usize,
    /// `set_ammo_total(items, out_tx: *mut u32, ammo_hash: u32, amount: i64, reason: u32)`:
    /// adds or removes the difference as an inventory transaction.
    pub set_ammo_total: usize,
    /// `get_max_ammo(inventory, ammo_hash: u32, def: *const c_void) -> i64`: takes the inventory
    /// itself, not its items; `def` may be null. -1 is a sentinel, not an amount.
    pub get_max_ammo: usize,
    /// `find_weapon_spec(spec_hash: u32) -> *const c_void`: a registered `WEAPONSPEC_*`, or null.
    pub find_weapon_spec: usize,
    /// `max_ammo_for_spec(ped, out: *mut i32, spec_hash: u32) -> u8`: 0 for an unknown hash.
    pub max_ammo_for_spec: usize,
    /// `add_weapon(items, out_tx: *mut u32, request, callback)`: adds a weapon as an inventory
    /// transaction; writes `invalid_transaction` if the weapon is unknown or does not fit.
    pub add_weapon: usize,
    /// `find_item_def(*item_defs, item_hash: u32) -> *const c_void`: an item's definition, or null.
    /// Its `u32` at 0xC says whether the item is counted at all.
    pub find_item_def: usize,
    /// `engine_free(ptr)`: the title's allocator free, for what `add_weapon` leaves in a request.
    pub engine_free: usize,
    /// `clear_heat(ped, stamp: u8)`: frees every police description record held of the ped.
    /// The title's own wanted cheat calls it with 1 (title+0x3011CA0).
    pub clear_heat: usize,
    /// `get_temperament(ped) -> *mut c_void`: the ped's criminal profile, or null. Reads
    /// `temperament_manager` unchecked.
    pub get_temperament: usize,
    /// `lock(lock)` and `unlock(lock)`: the title's recursive lock.
    pub lock: usize,
    pub unlock: usize,
    /// `() -> i64`: the local player's balances, 0 with no player.
    pub get_cash: usize,
    pub get_account: usize,
    pub get_stash: usize,
    /// `get_item_total(inventory, item: u32, slot_set: u32) -> i64`.
    pub get_item_total: usize,
    /// `find_slot_set(hash: u32) -> *const c_void`: `*u32` paths at 8, `u16` count at 0x10.
    pub find_slot_set: usize,
    /// `find_slot_path(hash: u32) -> *const c_void`: `{type, slot}` pairs at 8, `u16` count at 0x10.
    pub find_slot_path: usize,
    /// `place_item(inventory, item: u32, amount: i64, out: *mut list, slot_set: *const c_void,
    /// 0) -> u8`: where in the set the amount fits, no more than there is room for. The list is
    /// `{u32 capacity, u32 count, *entry}` with room for 4 entries of 0x38 at 0x10, which the
    /// pointer is set to unless they were too many: parent GUID, `i64` amount at 0x20, `u32`
    /// slot at 0x30.
    pub place_item: usize,
    /// `build_transaction(out: *mut [u8; 0x1E8], item: u32, amount: i64, parent: *const guid,
    /// slot: u32, 0: u8, reason: u32, guid: *const guid, 0: u64, 1: u8)`, as title+0x2955B60
    /// has it for an amount added.
    pub build_transaction: usize,
    /// `submit_transaction(inventory, out_tx: *mut u32, transaction, 0: u8)`: writes
    /// `invalid_transaction` if refused.
    pub submit_transaction: usize,
    /// `drop_transaction(transaction)`: frees what `build_transaction` made.
    pub drop_transaction: usize,
    pub outfit: OutfitCalls,
}

/// The title's clothing request, as title+0x384FA70 uses it: create, fill from the ped,
/// change the items, resolve, submit. The title streams the clothes and then applies them.
/// A request `h` is a `u32` whose low 16 bits are all set when there is none.
#[derive(Debug, Clone, Copy)]
pub struct OutfitCalls {
    /// `create(out_h: *mut u32, out_flag: *mut u8, kind: u8)`, `kind` 2.
    pub create: usize,
    /// `init_from_ped(ped, h) -> u8`: reads the ped's `get_metaped` unchecked.
    pub init_from_ped: usize,
    /// `items(h) -> *const c_void`: `u32` count at 4, `{hash, tint}` pairs at 8; may be null.
    pub items: usize,
    /// `remove(hash: u32, h) -> u8`.
    pub remove: usize,
    /// `add(pair: *const [u32; 2], h, 0: u8, 0: u8) -> u8`.
    pub add: usize,
    /// `resolve(h, ped, pair, 0, 0, 0: u32) -> u8`: with a null pair, makes the items fit
    /// each other. Reads the ped's `get_ped_kind` unchecked.
    pub resolve: usize,
    /// `submit(h, 1: u8, on_ready, on_release) -> u8`: each callback is `{context, invoke,
    /// copy, drop}`, copied before this returns.
    pub submit: usize,
    /// `release(h)`.
    pub release: usize,
    /// The title's own callbacks (title+0x2798FCE): apply and release `{entity, h}`, release `{h}`.
    pub on_ready: usize,
    pub copy_ready: usize,
    pub on_release: usize,
    pub copy_release: usize,
    pub drop_nothing: usize,
    /// `find_outfit(table: u8, hash: u32) -> *const c_void`: a loaded outfit, or null; `u32`
    /// pair count at 0x3C, pairs at 0x40.
    pub find_outfit: usize,
    /// `has_tag(component_hash: u32, tag: u32, value: u32) -> u8`.
    pub has_tag: usize,
    /// `get_metaped(entity_id: u32)` and `get_ped_kind(entity_id: u32)`: components, or null.
    pub get_metaped: usize,
    pub get_ped_kind: usize,
    /// `is_ready(metaped) -> u8`: whether the ped can take a request.
    pub is_ready: usize,
    /// `get_gender(out: *mut u32, ped)`: name hash of `male` or `female`, 0 if unknown.
    pub get_gender: usize,
}

/// Title globals and struct offsets used by `crate::cheats`.
#[derive(Debug, Clone, Copy)]
pub struct CheatsGlobals {
    /// Global holding the local player `CPed*`.
    pub local_player_ped: usize,
    /// Global holding the local player's current `CVehicle*` (null when on foot).
    pub local_player_vehicle: usize,
    /// Global `u32` entity ID written by the cheat vehicle spawn completion callback
    /// and invalidated (`|= 0x1FFFF`) on despawn.
    pub last_cheat_vehicle_id: usize,
    /// Offset of the `u32` entity ID in `CPed` / `CVehicle`.
    pub entity_id_at: usize,
    /// Offset of the `phInst*` physics instance pointer in `CEntity` / `CVehicle`.
    pub entity_ph_inst_at: usize,
    /// Offset of the inner health object pointer in ECS component `0x4D`.
    pub health_comp_inner_at: usize,
    /// Offset of the `CStatBar*` pointer in the component `0x4D` inner object.
    pub health_inner_bar_at: usize,
    /// Offset of the `CStatBar*` pointer in ECS component `0x57`.
    pub entity_health_bar_at: usize,
    /// Offset of the `u32` proof flags word in `CEntityDamageProofsComponent` (bit `0x10` = invincible).
    pub damage_proofs_flags_at: usize,
    /// Offset of the current `f32` value inside `CStatBar`.
    pub stat_bar_value_at: usize,
    /// `f32` maximum of a stat bar, which the title recomputes with its value.
    pub stat_bar_max_at: usize,
    /// `f32` maximum of a stat bar before the upper limit, which `set_stat_bar_base` sets.
    pub stat_bar_base_at: usize,
    /// `f32` upper limit of a stat bar's maximum.
    pub stat_bar_cap_at: usize,
    /// Offset of the bar inside the stamina component.
    pub stamina_bar_at: usize,
    /// Offset of the two ability pointers inside what `get_abilities` returns.
    pub ability_slots_at: usize,
    /// The table `find_item_def` looks in.
    pub item_defs: usize,
    /// Offset of the inline `CStatBar` inside the ped focus component.
    pub focus_comp_bar_at: usize,
    /// Global pointer to the `CModelInfo*` slot array (indexed by `i * model_info_stride`).
    pub model_info_array: usize,
    /// Global `u32` byte stride between slots in `model_info_array`.
    pub model_info_stride: usize,
    /// Global `u32` total slot count in `model_info_array`.
    pub model_info_count: usize,
    /// Global pointer to the occupancy bitmap for `model_info_array`.
    pub model_info_bitmap: usize,
    /// Offset of the `u64` model hash inside `CModelInfo`.
    pub model_info_hash_at: usize,
    /// Offset of the type byte inside `CModelInfo` (`(byte & 7) == 5` for vehicles).
    pub model_info_type_at: usize,
    /// Offset of the item container inside a ped inventory.
    pub inventory_items_at: usize,
    /// Global 16-byte GUID that stands for no item.
    pub no_item_guid: usize,
    /// Offset of the `u32` item count inside a ped inventory.
    pub inventory_count_at: usize,
    /// Offset of the item pointer array inside a ped inventory.
    pub inventory_array_at: usize,
    /// Global `u32` transaction handle written when nothing was added or removed.
    pub invalid_transaction: usize,
    /// Global pointer to the police description records; `clear_heat` reads it unchecked.
    pub heat_pool: usize,
    /// Global pointer to the criminal profiles.
    pub temperament_manager: usize,
    /// Offset of the `f32` criminal profile value.
    pub temperament_value_at: usize,
    /// Offset of the `i32` criminal profile stage; at 3 the title no longer changes the value.
    pub temperament_stage_at: usize,
    /// The lock the title's scripts hold while they set a criminal profile (title+0x4508D5F).
    pub script_lock: usize,
    /// Global pointer to the ped pool: base at 0, `u32` stride at 8, generations at 0x28.
    pub entity_pool: usize,
}

pub const CHEATS: Cheats = Cheats {
    // push r15; push r14; push rsi; push rdi; push rbp; push rbx; sub rsp, 38h.
    can_take_damage: Function {
        rva: 0x54_0B00,
        entry: &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x38],
        rip_relative: &[],
    },
    // push rsi; push rdi; push rbx; sub rsp, 50h.
    apply_stat_bar_delta: Function {
        rva: 0x08D_C3E0,
        entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x50],
        rip_relative: &[],
    },
    // push rsi; push rdi; push rbx; sub rsp, 50h.
    set_stat_bar_value: Function {
        rva: 0x186_A850,
        entry: &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x50],
        rip_relative: &[],
    },
    // sub rsp, 28h; and rcx, -16.
    is_infinite_stamina: Function {
        rva: 0x197_1320,
        entry: &[0x48, 0x83, 0xEC, 0x28, 0x48, 0x83, 0xE1, 0xF0],
        rip_relative: &[],
    },
    // push r14; push rsi; push rdi; push rbx; sub rsp, 58h.
    update_stat_bar: Function {
        rva: 0x302_5FF0,
        entry: &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x58],
        rip_relative: &[],
    },
    // push r15, r14, r13, r12.
    set_wanted_level: Function {
        rva: 0x236_7480,
        entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54],
        rip_relative: &[],
    },
    // sub rsp, 28h; mov rax, [rip+0x07B4548D] (g_local_player_ped).
    mark_cheat_used: Function {
        rva: 0x301_19A0,
        entry: &[0x48, 0x83, 0xEC, 0x28, 0x48, 0x8B, 0x05, 0x8D, 0x54, 0xB4, 0x07],
        rip_relative: &[7],
    },
    // push r15, r14, r13, r12, rsi, rdi, rbp, rbx.
    dent_vehicle_on_contact: Function {
        rva: 0x061_9080,
        entry: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53],
        rip_relative: &[],
    },
    // push rbp, r15, r14, r13, r12, rsi, rdi, rbx.
    dent_vehicle: Function {
        rva: 0x1EB_53F0,
        entry: &[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53],
        rip_relative: &[],
    },
    // push r15, r14, r13, r12, rsi, rdi, rbp, rbx; sub rsp, 48h.
    break_vehicle_part: Function {
        rva: 0x3CF_DD80,
        entry: &[
            0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x48,
        ],
        rip_relative: &[],
    },
    calls: CheatsCalls {
        execute_cheat: 0x301_35F0,
        spawn_cheat_vehicle: 0x301_1D30,
        lookup_model: 0x00B_F810,
        get_entity_by_id: 0x4DD_0BD0,
        place_vehicle_on_ground: 0x0F2_6870,
        place_on_ground_params_dtor: 0x528_58A0,
        activate_entity_physics: 0x5DA_9CD0,
        set_wanted_helper: 0x3E9_52C0,
        vehicle_repair: 0x1D1_B1C0,
        get_vehicle_body_comp: 0x4DB_7A10,
        get_health_comp: 0x504_9640,
        get_entity_health_comp: 0x0FE_30C0,
        get_damage_proofs_comp: 0x52F_71A0,
        get_ped_focus_comp: 0x4ED_A700,
        refill_stat_bar: 0x186_A7B0,
        set_stat_bar_base: 0x1A4_4990,
        get_stamina_comp: 0x50D_BE50,
        get_abilities: 0x504_FD60,
        get_ability_bar: 0x028_37D0,
        pause_clock: 0x301_3910,
        get_inventory: 0x04D_D470,
        get_ammo_total: 0x0D1_5860,
        set_ammo_total: 0x1DE_4920,
        get_max_ammo: 0x149_E500,
        find_weapon_spec: 0x008_1790,
        max_ammo_for_spec: 0x149_E3F0,
        add_weapon: 0x2EE_4C60,
        find_item_def: 0x0B1_ED80,
        engine_free: 0x4D9_C130,
        clear_heat: 0x2AF_50A0,
        get_temperament: 0x51C_CAF0,
        lock: 0x4B40,
        unlock: 0x4D9_DAB0,
        get_cash: 0x0B7_C9E0,
        get_account: 0x0B7_C910,
        get_stash: 0x0B7_C990,
        get_item_total: 0x0B1_EF00,
        find_slot_set: 0x333_8D40,
        find_slot_path: 0x333_8DB0,
        place_item: 0x08F_8C70,
        build_transaction: 0x2EB_A520,
        submit_transaction: 0x1B1_11B0,
        drop_transaction: 0x0BF_E920,
        outfit: OutfitCalls {
            create: 0x1AD_8D40,
            init_from_ped: 0x1AD_8A60,
            items: 0x114_3140,
            remove: 0x277_7040,
            add: 0x1D8_E120,
            resolve: 0x277_2770,
            submit: 0x279_93D0,
            release: 0x277_24C0,
            on_ready: 0x279_9230,
            copy_ready: 0x236_C450,
            on_release: 0x279_9220,
            copy_release: 0x13B_41F0,
            drop_nothing: 0x4380,
            find_outfit: 0x3E4_79A0,
            has_tag: 0x3E4_7C30,
            get_metaped: 0x50A_16E0,
            get_ped_kind: 0x4E5_9150,
            is_ready: 0x0AB_F950,
            get_gender: 0x1D2_5A40,
        },
    },
    globals: CheatsGlobals {
        local_player_ped: 0xAB5_6E38,
        local_player_vehicle: 0xAB7_60C8,
        last_cheat_vehicle_id: 0x6A9_3230,
        entity_id_at: 0x9C,
        entity_ph_inst_at: 0x38,
        health_comp_inner_at: 0x20,
        health_inner_bar_at: 0x68,
        entity_health_bar_at: 0x10,
        damage_proofs_flags_at: 0x10,
        stat_bar_value_at: 0x40,
        stat_bar_max_at: 0x38,
        stat_bar_base_at: 0x34,
        stat_bar_cap_at: 0x3C,
        stamina_bar_at: 0x18,
        ability_slots_at: 0x70,
        item_defs: 0xABB_75A0,
        focus_comp_bar_at: 0x10D30,
        model_info_array: 0x76D_5C98,
        model_info_stride: 0x76D_5CA0,
        model_info_count: 0x76D_5CA8,
        model_info_bitmap: 0x76D_5CC0,
        model_info_hash_at: 0x60,
        model_info_type_at: 0x99,
        inventory_items_at: 0x190,
        no_item_guid: 0xABB_6900,
        inventory_count_at: 0x3B4,
        inventory_array_at: 0x3B8,
        invalid_transaction: 0xAB3_CD80,
        heat_pool: 0x99A_B288,
        temperament_manager: 0xA94_B7A8,
        temperament_value_at: 0x144,
        temperament_stage_at: 0x148,
        script_lock: 0xAAD_44E0,
        entity_pool: 0xABB_6918,
    },
};
