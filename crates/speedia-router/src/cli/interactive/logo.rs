//! High-resolution half-block `Orbital-S` terminal sprite derived directly from the official
//! `assets/brand/router/speedia-router-transparent-dark.svg` geometry and Petrol & Cyan palette.
//!
//! Packed as 18 pixel rows × 20 columns -> 9 terminal rows using upper/lower half-block glyphs
//! (`▀`, `▄`, `█`) with Petrol-tinted edge anti-aliasing for crisp rendering on dark terminals.

use crossterm::style::{Color, ResetColor, SetBackgroundColor, SetForegroundColor};

const fn rgb(r: u8, g: u8, b: u8) -> Option<Color> {
    Some(Color::Rgb { r, g, b })
}

/// Width in terminal columns of the rendered `Orbital-S` mark.
pub(crate) const LOGO_COLS: usize = 20;

/// Height in terminal lines of the rendered `Orbital-S` mark (`18 / 2`).
pub(crate) const LOGO_ROWS: usize = 9;

#[rustfmt::skip]
const ORBITAL_S_PIXELS: [[Option<Color>; LOGO_COLS]; LOGO_ROWS * 2] = [
    [None, None, None, None, None, None, None, None, rgb(130, 155, 162), rgb(171, 192, 197), rgb(170, 190, 196), rgb(138, 161, 168), None, None, None, None, None, None, None, None],
    [None, rgb(29, 161, 183), rgb(34, 184, 207), rgb(30, 162, 183), None, rgb(18, 87, 104), rgb(68, 119, 132), rgb(220, 237, 240), rgb(236, 251, 254), rgb(236, 251, 254), rgb(236, 251, 254), rgb(236, 251, 254), rgb(232, 248, 251), rgb(170, 192, 198), rgb(33, 96, 112), None, rgb(145, 168, 176), rgb(218, 235, 240), rgb(163, 185, 192), None],
    [None, rgb(34, 184, 207), rgb(34, 184, 207), rgb(34, 184, 207), None, rgb(27, 98, 116), rgb(206, 231, 236), rgb(233, 250, 254), rgb(233, 250, 254), rgb(233, 250, 254), rgb(233, 250, 254), rgb(233, 250, 254), rgb(233, 250, 254), rgb(233, 250, 254), rgb(102, 170, 184), rgb(46, 100, 114), rgb(233, 249, 254), rgb(236, 251, 255), rgb(236, 251, 255), None],
    [None, rgb(33, 178, 202), rgb(34, 184, 207), rgb(32, 180, 201), None, rgb(109, 139, 146), rgb(229, 250, 253), rgb(229, 250, 253), rgb(229, 250, 253), rgb(157, 205, 214), rgb(69, 150, 167), rgb(50, 137, 155), rgb(54, 130, 147), rgb(104, 148, 158), rgb(30, 95, 110), None, rgb(236, 251, 255), rgb(236, 251, 255), rgb(236, 251, 255), None],
    [rgb(20, 115, 133), None, rgb(26, 141, 160), None, None, rgb(143, 170, 177), rgb(225, 249, 253), rgb(225, 249, 253), rgb(176, 218, 226), rgb(27, 111, 131), rgb(21, 89, 106), rgb(19, 94, 111), rgb(21, 96, 114), rgb(18, 84, 101), None, None, rgb(167, 189, 195), rgb(232, 247, 252), rgb(184, 204, 210), None],
    [rgb(25, 142, 163), rgb(29, 172, 196), None, None, None, rgb(100, 163, 178), rgb(222, 248, 253), rgb(222, 248, 253), rgb(188, 217, 223), None, None, None, rgb(18, 81, 97), rgb(21, 95, 113), rgb(19, 91, 109), None, None, None, rgb(59, 145, 161), rgb(70, 169, 185)],
    [rgb(22, 123, 143), rgb(30, 178, 202), None, None, rgb(29, 122, 141), rgb(40, 132, 150), rgb(209, 238, 244), rgb(218, 247, 252), rgb(218, 247, 252), None, None, None, None, None, rgb(20, 94, 111), rgb(21, 94, 112), None, rgb(53, 133, 150), rgb(92, 214, 232), rgb(61, 152, 167)],
    [None, rgb(29, 176, 199), rgb(26, 155, 178), rgb(28, 122, 143), rgb(28, 122, 143), None, rgb(127, 161, 169), rgb(215, 247, 252), rgb(215, 247, 252), rgb(206, 238, 243), None, None, None, None, None, rgb(20, 92, 110), rgb(21, 95, 114), rgb(84, 197, 214), rgb(91, 213, 230), None],
    [None, rgb(24, 138, 159), rgb(30, 178, 202), rgb(29, 141, 163), None, None, None, rgb(152, 187, 194), rgb(211, 246, 252), rgb(211, 246, 252), rgb(208, 243, 248), rgb(133, 169, 177), None, None, None, None, rgb(60, 160, 177), rgb(92, 214, 232), rgb(70, 169, 186), None],
    [None, rgb(25, 110, 129), rgb(30, 170, 194), rgb(28, 174, 198), None, None, None, None, rgb(126, 162, 171), rgb(201, 240, 246), rgb(206, 244, 251), rgb(206, 244, 251), rgb(149, 187, 196), None, None, rgb(57, 143, 159), rgb(92, 214, 231), rgb(81, 196, 214), rgb(22, 86, 102), None],
    [None, rgb(30, 126, 146), rgb(27, 123, 142), rgb(28, 174, 198), rgb(29, 172, 196), None, None, None, None, None, rgb(190, 234, 241), rgb(198, 243, 250), rgb(198, 243, 250), None, rgb(63, 154, 170), rgb(92, 214, 231), rgb(89, 207, 225), rgb(31, 109, 126), rgb(21, 94, 111), None],
    [rgb(23, 98, 116), rgb(30, 126, 146), None, None, rgb(28, 174, 197), rgb(30, 174, 198), rgb(20, 115, 133), None, None, None, rgb(86, 127, 138), rgb(178, 226, 234), rgb(99, 154, 164), rgb(77, 184, 201), rgb(92, 214, 232), rgb(86, 204, 221), None, None, rgb(21, 96, 114), rgb(14, 69, 84)],
    [rgb(26, 107, 126), rgb(29, 123, 143), None, None, None, rgb(29, 169, 193), rgb(30, 178, 202), rgb(25, 146, 167), None, None, None, rgb(65, 154, 170), rgb(88, 208, 226), rgb(92, 214, 232), rgb(82, 192, 211), None, None, None, rgb(21, 96, 114), rgb(17, 78, 93)],
    [rgb(26, 103, 121), rgb(66, 177, 196), None, None, None, None, rgb(25, 144, 165), rgb(26, 140, 161), rgb(34, 132, 151), rgb(62, 157, 173), rgb(87, 205, 223), rgb(88, 207, 225), rgb(51, 127, 142), None, None, None, None, None, rgb(22, 105, 124), rgb(16, 75, 91)],
    [None, rgb(91, 212, 230), rgb(91, 213, 230), rgb(78, 184, 201), rgb(68, 164, 180), rgb(68, 166, 182), rgb(74, 179, 196), rgb(84, 199, 217), rgb(92, 214, 232), rgb(92, 214, 232), rgb(90, 210, 228), rgb(50, 132, 147), rgb(183, 210, 219), rgb(222, 248, 254), rgb(192, 219, 226), None, rgb(20, 110, 128), rgb(28, 167, 189), rgb(28, 165, 188), None],
    [None, rgb(45, 119, 134), rgb(87, 203, 220), rgb(92, 214, 232), rgb(92, 214, 232), rgb(92, 214, 232), rgb(92, 214, 232), rgb(91, 213, 230), rgb(81, 190, 208), rgb(60, 151, 167), rgb(28, 113, 131), None, rgb(222, 248, 254), rgb(222, 248, 254), rgb(222, 248, 254), rgb(71, 129, 142), rgb(30, 178, 202), rgb(29, 175, 200), rgb(21, 119, 137), None],
    [None, None, None, None, rgb(55, 138, 154), rgb(53, 135, 149), None, rgb(76, 140, 153), rgb(114, 179, 193), rgb(144, 218, 230), rgb(128, 198, 210), None, rgb(212, 239, 244), rgb(222, 248, 254), rgb(216, 242, 248), None, rgb(23, 132, 152), None, None, None],
    [None, None, None, None, None, None, None, None, rgb(74, 131, 143), rgb(97, 160, 174), rgb(95, 158, 170), None, None, rgb(161, 189, 199), None, None, None, None, None, None],
];

/// Renders the 9-line `Orbital-S` logo in TrueColor Unicode half-blocks, or a clean ASCII
/// equivalent when color or Unicode output is disabled (`NO_COLOR` / `TERM=dumb`).
pub(crate) fn render_orbital_s(color: bool, unicode: bool) -> Vec<String> {
    if !color || !unicode {
        return vec![
            "     .------.       ".to_owned(),
            "  o / .----'  o     ".to_owned(),
            " / | (   ___   \\    ".to_owned(),
            "|  |  '---. \\   |   ".to_owned(),
            "|   \\  .---' |  |   ".to_owned(),
            " \\   '----. /  /    ".to_owned(),
            "  '----.__.'  o     ".to_owned(),
            "     '------'       ".to_owned(),
            "                    ".to_owned(),
        ];
    }

    let mut rows = Vec::with_capacity(LOGO_ROWS);
    for [top_row, bot_row] in ORBITAL_S_PIXELS.as_chunks::<2>().0 {
        let mut line = String::with_capacity(512);
        for col in 0..LOGO_COLS {
            match (top_row[col], bot_row[col]) {
                (None, None) => line.push(' '),
                (Some(tc), None) => {
                    line.push_str(&format!("{}▀{}", SetForegroundColor(tc), ResetColor));
                }
                (None, Some(bc)) => {
                    line.push_str(&format!("{}▄{}", SetForegroundColor(bc), ResetColor));
                }
                (Some(tc), Some(bc)) if tc == bc => {
                    line.push_str(&format!("{}█{}", SetForegroundColor(tc), ResetColor));
                }
                (Some(tc), Some(bc)) => {
                    line.push_str(&format!(
                        "{}{}▀{}",
                        SetForegroundColor(tc),
                        SetBackgroundColor(bc),
                        ResetColor
                    ));
                }
            }
        }
        rows.push(line);
    }
    rows
}
