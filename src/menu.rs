//! What the menu shows and what its keys do, with no window in it.

use crate::state::{self, Action, CHEATS, CheatEntry, CheatKind, Toggle, VehiclePreset, WeaponPack};

/// A column: its name, its rows, and how many of them come before the "More" line.
pub struct Column {
    pub name: &'static str,
    rows: &'static [CheatKind],
    pub before_more: usize,
}

use CheatKind::{Action as Do, Toggle as Switch};

pub const COLUMNS: [Column; 3] = [
    Column {
        name: "Player",
        rows: &[
            Switch(Toggle::GodMode),
            Switch(Toggle::InfiniteStamina),
            Switch(Toggle::InfiniteFocus),
            Do(Action::ClearWanted),
            Do(Action::RaiseWanted),
            Do(Action::LowerWanted),
            Switch(Toggle::VehicleGodMode),
            Do(Action::RandomOutfit),
            Do(Action::FullHealRepair),
        ],
        before_more: usize::MAX,
    },
    Column {
        name: "Weapons & money",
        rows: &[
            Do(Action::RefillAmmo),
            Do(Action::FillBuckMe),
            Do(Action::GiveWeapons(WeaponPack::Nuttertools)),
            Do(Action::GiveWeapons(WeaponPack::Professionaltools)),
            Do(Action::GiveWeapons(WeaponPack::Thugstools)),
            Switch(Toggle::KeepSaving),
            Switch(Toggle::NeverWanted),
            Do(Action::ClearHeat),
            Do(Action::ResetProfile),
            Do(Action::RepairVehicle),
            Switch(Toggle::FreezeTime),
            Do(Action::CycleWeather),
            Do(Action::ResetAll),
        ],
        before_more: 5,
    },
    Column {
        name: "Car spawns",
        rows: &[
            Do(Action::SpawnVehicle(VehiclePreset::Sports)),
            Do(Action::SpawnVehicle(VehiclePreset::Muscle)),
            Do(Action::SpawnVehicle(VehiclePreset::OffRoad)),
            Do(Action::SpawnVehicle(VehiclePreset::Pickup)),
            Do(Action::SpawnVehicle(VehiclePreset::Motorcycle)),
            Do(Action::SpawnVehicle(VehiclePreset::Police)),
            Do(Action::SpawnVehicle(VehiclePreset::Helicopter)),
            Do(Action::SpawnVehicle(VehiclePreset::Caddy)),
            Do(Action::SpawnVehicle(VehiclePreset::Random)),
        ],
        before_more: usize::MAX,
    },
];

/// The rows of a column.
pub fn rows(column: usize) -> impl ExactSizeIterator<Item = &'static CheatEntry> {
    COLUMNS[column].rows.iter().map(|kind| CHEATS.iter().find(|c| c.kind == *kind).expect("every row is a cheat"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Use,
    Close,
}

impl Key {
    /// The menu keys. While the menu is open the game does not get them.
    pub fn from_virtual(vk: u32) -> Option<Self> {
        Some(match vk {
            0x26 | 0x68 => Self::Up,
            0x28 | 0x62 => Self::Down,
            0x25 | 0x64 => Self::Left,
            0x27 | 0x66 => Self::Right,
            0x0D | 0x65 => Self::Use,
            0x1B | 0x08 => Self::Close,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Menu {
    pub open: bool,
    pub column: usize,
    /// The chosen row of each column.
    chosen: [usize; COLUMNS.len()],
    /// What the last action was, for the bottom line.
    pub note: Option<&'static str>,
    /// Last used with a controller: the hints name its buttons.
    pub pad: bool,
}

impl Menu {
    pub fn row(&self) -> usize {
        self.chosen[self.column]
    }

    pub fn entry(&self) -> &'static CheatEntry {
        rows(self.column).nth(self.row()).expect("the chosen row is one of the column's")
    }

    pub fn toggle_open(&mut self) {
        self.open = !self.open;
        self.note = None;
    }

    /// `held` is a key that repeats: it moves on, but uses a cheat only once.
    pub fn key(&mut self, key: Key, held: bool) {
        if !self.open {
            return;
        }
        let n = rows(self.column).len();
        let row = &mut self.chosen[self.column];
        match key {
            Key::Up => *row = (*row + n - 1) % n,
            Key::Down => *row = (*row + 1) % n,
            Key::Left => self.column = (self.column + COLUMNS.len() - 1) % COLUMNS.len(),
            Key::Right => self.column = (self.column + 1) % COLUMNS.len(),
            Key::Use if held => return,
            Key::Use => return self.use_chosen(),
            Key::Close if held => return,
            Key::Close => self.open = false,
        }
        self.note = None;
    }

    fn use_chosen(&mut self) {
        if !state::is_hooked() {
            return;
        }
        let entry = self.entry();
        match entry.kind {
            CheatKind::Toggle(t) => {
                let on = state::toggle(t);
                tracing::info!(on, "{}", entry.label);
                self.note = None;
            }
            CheatKind::Action(a) => {
                state::trigger(a);
                tracing::info!("{}", entry.label);
                self.note = Some(entry.label);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_cheat_is_in_the_menu_once() {
        for cheat in CHEATS {
            let n = COLUMNS.iter().flat_map(|c| c.rows).filter(|k| **k == cheat.kind).count();
            assert_eq!(n, 1, "{}", cheat.label);
        }
        assert_eq!((0..COLUMNS.len()).map(|c| rows(c).len()).sum::<usize>(), CHEATS.len());
    }

    #[test]
    fn a_closed_menu_takes_no_keys() {
        let mut m = Menu::default();
        m.key(Key::Down, false);
        m.key(Key::Right, false);
        assert_eq!(m, Menu::default());
    }

    #[test]
    fn rows_and_columns_go_round_and_columns_remember_their_row() {
        let mut m = Menu::default();
        m.toggle_open();
        m.key(Key::Up, false);
        assert_eq!(m.row(), rows(0).len() - 1);
        m.key(Key::Down, false);
        m.key(Key::Down, true);
        assert_eq!(m.row(), 1);
        m.key(Key::Left, false);
        assert_eq!((m.column, m.row()), (2, 0));
        m.key(Key::Right, false);
        assert_eq!((m.column, m.row()), (0, 1));
        m.key(Key::Close, true);
        assert!(m.open, "holding the key from before must not close it");
        m.key(Key::Close, false);
        assert!(!m.open);
    }
}
