//! `lemonade.ini` beside the mod: `key = F8` and `size = 100`. Written with those values if
//! there is none.

use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Config {
    /// Virtual key that opens and closes the menu.
    pub key: u32,
    /// Size of the menu, 1.0 is normal.
    pub size: f32,
}

const DEFAULT: Config = Config { key: 0x77, size: 1.0 };
const TEXT: &str = "; Lemonade. Changes count from the next start of the game.\r\n\
; The key that opens the menu, F1 to F12.\r\nkey = F8\r\n\
; Size of the menu in percent, 50 to 200.\r\nsize = 100\r\n";

fn parse(text: &str) -> Config {
    let mut config = DEFAULT;
    for line in text.lines() {
        let Some((name, value)) = line.split_once('=') else { continue };
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "key" => {
                let n = value.strip_prefix(['F', 'f']).and_then(|n| n.parse::<u32>().ok());
                if let Some(n @ 1..=12) = n {
                    config.key = 0x6F + n;
                }
            }
            "size" => {
                if let Ok(n @ 50..=200) = value.trim_end_matches('%').trim().parse::<u32>() {
                    config.size = n as f32 / 100.0;
                }
            }
            _ => {}
        }
    }
    config
}

pub fn load(path: Option<PathBuf>) -> Config {
    let Some(path) = path else { return DEFAULT };
    match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text),
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                let _ = std::fs::write(&path, TEXT);
            }
            DEFAULT
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_we_write_says_the_defaults() {
        assert_eq!(parse(TEXT), DEFAULT);
    }

    #[test]
    fn values_out_of_range_keep_the_default() {
        assert_eq!(parse("key = F5\nsize = 150%"), Config { key: 0x74, size: 1.5 });
        assert_eq!(parse("key = F13\nsize = 9000\nnonsense"), DEFAULT);
        assert_eq!(parse("key = Q\nsize ="), DEFAULT);
    }
}
