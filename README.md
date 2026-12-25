# Lemonade 🍋

*When life gives you lemons.*

A cheat menu for **offline single player**, as one mod file. Press **F8** in the game, or **LB + View** on an Xbox controller.

Lemonade does not need a special build of the runner. It finds the game in memory, puts its own hooks in it, and shows its menu in a window of its own over the game. It never changes a game file.

This repository holds no game files, game code or saves.

## Install

1. Download `lemonade.dll` (and optionally `SHA256SUMS.txt`) from **[GitHub Releases](https://github.com/pLexiiCoGrapher/Lemonade-Menu/releases)**.
   - *(Optional)* Verify the download hash in PowerShell:
     ```powershell
     Get-FileHash -Algorithm SHA256 .\lemonade.dll
     ```
     Compare the output against `SHA256SUMS.txt` from the same release.
2. Put `lemonade.dll` in the `mods` folder:
   - **With VODKA:** drop `lemonade.dll` into the `mods` folder beside `vodka.exe` (create the `mods` folder if there is none).
   - **With other compatible runners (e.g. `larp` forks):** drop `lemonade.dll` into the runner's `mods` folder beside the runner executable. No special runner build is required—any runner that loads DLLs from `mods\` works.
3. Start the game as usual.
4. Press **F8**, or **LB + View**.

To remove it, close the game and delete `lemonade.dll` (and optionally `lemonade.ini` and `lemonade.log`).

## Keys

| Keyboard | Xbox controller | Does |
| --- | --- | --- |
| F8 | LB + View | Opens and closes the menu |
| Left, Right | LB, RB | Changes the column |
| Up, Down | D-pad | Moves in the column |
| Enter | A | Uses the cheat, or switches it on or off |
| Esc, Backspace | B | Closes the menu |

The number pad works too (8, 2, 4, 6 and 5). While the menu is open the game does not get these keys and buttons. It gets all others, and the sticks and triggers, so you can keep moving. There is no mouse support, and PlayStation controllers work only if they show up as Xbox ones.

## Settings

`lemonade.ini` appears beside the mod after the first start. It sets the menu's key (`F1` to `F12`) and size.

## Before you use it

- **Back up your saves.** The game stops saving once one of its built-in cheats is used, unless **Keep saving on** is switched on in the middle column.
- **One version of the game.** The cheats use exact places in one build. With any other build they stay off, and the menu says so.
- **Recording.** The menu is a window over the game. Recorders see it when they record the desktop, not when they record the game alone.
- **Trouble?** `lemonade.log` beside the mod says what happened.

## Build

Needs Rust and the Microsoft C++ build tools.

```powershell
cargo build --release
```

The mod is `target\release\lemonade.dll`.

- `cargo test` runs the tests.
- `cargo run --example picture -- <folder>` draws the menu to picture files.
- `cargo run --example host -- <lemonade.dll> [<prepared game image>]` tries the mod without the game.

## Where things are

| File | Holds |
| --- | --- |
| `src/title.rs` | Every address in the game, and which build they are for |
| `src/cheats.rs` | The hooks, and what each cheat does on the game's main thread |
| `src/state.rs` | The list of cheats, the switches and the queue |
| `src/menu.rs`, `src/canvas.rs`, `src/overlay.rs` | The menu: its logic, its look, its window and keys |
| `src/pad.rs` | Xbox controllers |
| `src/detour.rs` | Puts hooks in the running game, also over a hook that is there already |

## Licence

GPL-3.0-or-later, see `LICENSE`. The cheat code, the hook code and the address table come from a fork of [VODKA](https://github.com/skuza-oss/vodka) by skuza, itself a fork of `larp`, under the same licence.

This is not connected with the game's developer or publisher.
