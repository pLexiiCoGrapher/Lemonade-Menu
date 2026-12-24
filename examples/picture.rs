//! Writes pictures of the menu to a folder, to look at the design without the game.

use lemonade::menu::{COLUMNS, Key, Menu};
use lemonade::state::{self, Toggle};
use lemonade::{Status, canvas};

/// A bitmap file with the picture over a plain mid-tone.
fn save(c: &canvas::Canvas, path: &std::path::Path) {
    let (w, h) = (c.width as u32, c.height as u32);
    let mut out = Vec::new();
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(54 + w * h * 4).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    for v in [54, 40, w, h.wrapping_neg()] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&[1, 0, 32, 0]);
    out.extend_from_slice(&[0; 24]);
    for &p in c.pixels() {
        let a = p >> 24;
        let over = |shift: u32, under: u32| (((p >> shift) & 0xFF) + under * (255 - a) / 255).min(255) as u8;
        out.extend_from_slice(&[over(0, 0x90), over(8, 0x78), over(16, 0x60), 255]);
    }
    std::fs::write(path, out).unwrap();
}

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("a folder"));
    state::set(Toggle::GodMode, true);
    state::set(Toggle::InfiniteFocus, true);
    let mut menu = Menu::default();
    menu.toggle_open();
    for (i, _) in COLUMNS.iter().enumerate() {
        menu.pad = i == 1;
        save(&canvas::draw_menu(&menu, Status::Ready, "F8", 1.0), &dir.join(format!("menu{i}.bmp")));
        menu.key(Key::Right, false);
    }
    save(&canvas::draw_menu(&menu, Status::OtherBuild, "F8", 1.5), &dir.join("other-build.bmp"));
    save(&canvas::draw_message("pLexii sent you $98,449", "BuckMe balance: $100,000", 1.0), &dir.join("message.bmp"));
}
