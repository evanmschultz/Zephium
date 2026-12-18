//! The QR code a pairing link is shown as, made here: the link holds a
//! device secret, so it never goes to a network service or another program.
//!
//! The code is returned as an SVG path of its dark modules on a grid of
//! `size` modules, for the interface to draw dark on light with a quiet zone
//! of [`QUIET_ZONE`] modules around it.

use qrcodegen::{QrCode, QrCodeEcc};

/// Modules of light margin a scanner needs on each side.
pub const QUIET_ZONE: u32 = 4;

/// A QR code as SVG path data.
#[derive(Clone, PartialEq, Eq)]
pub struct QrPath {
    /// Modules on each side, without the quiet zone.
    pub size: u32,
    /// The dark modules, one `M x y h n v 1 h -n z` rectangle per run.
    pub path: String,
}

impl std::fmt::Debug for QrPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The path draws the link, secret and all.
        f.debug_struct("QrPath")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("the text is too long for a QR code")]
pub struct TooLong;

/// Encodes `text` at medium error correction, which a phone camera reads
/// from a screen at a glance and which still fits a pairing link in a small
/// code.
pub fn encode(text: &str) -> Result<QrPath, TooLong> {
    let code = QrCode::encode_text(text, QrCodeEcc::Medium).map_err(|_| TooLong)?;
    Ok(to_path(code.size(), |x, y| code.get_module(x, y)))
}

/// The SVG path of a `size`-module grid whose dark modules `dark` names.
fn to_path(size: i32, dark: impl Fn(i32, i32) -> bool) -> QrPath {
    let mut path = String::new();
    for y in 0..size {
        let mut x = 0;
        while x < size {
            if !dark(x, y) {
                x += 1;
                continue;
            }
            let start = x;
            while x < size && dark(x, y) {
                x += 1;
            }
            let run = x - start;
            path.push_str(&format!("M{start} {y}h{run}v1h-{run}z"));
        }
    }
    QrPath {
        size: u32::try_from(size).unwrap_or(0),
        path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The modules a path marks dark, read back from its rectangles.
    fn modules(code: &QrPath) -> Vec<Vec<bool>> {
        let size = code.size as usize;
        let mut grid = vec![vec![false; size]; size];
        for rect in code.path.split('z').filter(|rect| !rect.is_empty()) {
            let numbers: Vec<usize> = rect
                .trim_start_matches('M')
                .split(|c: char| !c.is_ascii_digit())
                .filter(|part| !part.is_empty())
                .map(|part| part.parse().unwrap())
                .collect();
            let [x, y, run, one, back] = numbers[..] else {
                panic!("bad rectangle {rect}");
            };
            assert_eq!((one, back), (1, run));
            for cell in &mut grid[y][x..x + run] {
                assert!(!*cell, "rectangles never overlap");
                *cell = true;
            }
        }
        grid
    }

    #[test]
    fn a_pairing_link_becomes_a_square_code_with_finder_patterns() {
        let link = format!(
            "zephium-sync://pair?v=1&mac={}&device={}&host=mac.tail1234.ts.net&ips=100.101.102.103,fd7a:115c:a1e0::1&port=47821&secret={}",
            "m".repeat(26),
            "d".repeat(26),
            "A".repeat(43)
        );
        let code = encode(&link).unwrap();
        assert_eq!((code.size - 17) % 4, 0, "a QR size is 17 + 4 x version");
        assert!(code.size <= 77, "a small code: version 15 or lower");
        let grid = modules(&code);
        // Each corner but the bottom right holds a 7 x 7 finder pattern: a
        // dark ring, a light ring and a dark 3 x 3 core.
        let size = code.size as usize;
        for (left, top) in [(0, 0), (size - 7, 0), (0, size - 7)] {
            for dy in 0..7 {
                for dx in 0..7 {
                    let ring = dx == 0 || dy == 0 || dx == 6 || dy == 6;
                    let core = (2..=4).contains(&dx) && (2..=4).contains(&dy);
                    assert_eq!(grid[top + dy][left + dx], ring || core, "({dx},{dy})");
                }
            }
        }
        assert!(
            !format!("{code:?}").contains('M'),
            "no path in debug output"
        );
    }

    #[test]
    fn runs_merge_and_light_rows_draw_nothing() {
        let rows = [
            [true, true, false, true],
            [false, false, false, false],
            [true, true, true, true],
            [false, true, false, false],
        ];
        let code = to_path(4, |x, y| rows[y as usize][x as usize]);
        assert_eq!(
            code.path,
            "M0 0h2v1h-2zM3 0h1v1h-1zM0 2h4v1h-4zM1 3h1v1h-1z"
        );
        assert_eq!(
            modules(&code),
            rows.iter().map(|row| row.to_vec()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn text_past_the_largest_code_is_refused() {
        assert_eq!(encode(&"x".repeat(4000)), Err(TooLong));
        assert!(encode("").is_ok());
    }
}
