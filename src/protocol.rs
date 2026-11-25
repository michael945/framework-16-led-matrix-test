/// Framework 16 LED Matrix protocol & geometry constants.
/// Physical module layout: 9 columns (y = 0..9) x 34 rows (x = 0..34) = 306 LEDs.
pub const MATRIX_WIDTH: usize = 9;
pub const MATRIX_HEIGHT: usize = 34;
pub const PACKED_GRID_BYTES: usize = 39; // ceil(306 / 8) = 39 bytes (312 bits)

pub const FRAMEWORK_VID: u16 = 0x32AC;
pub const FRAMEWORK_PID: u16 = 0x0020;
pub const SERIAL_BAUD_RATE: u32 = 115_200;

pub const CMD_MAGIC_0: u8 = 0x32;
pub const CMD_MAGIC_1: u8 = 0xAC;
pub const CMD_BRIGHTNESS: u8 = 0x00;
pub const CMD_DRAW_BW: u8 = 0x06;

/// 9x34 boolean LED grid: `grid[y][x]` where `y` is 0..9 and `x` is 0..34.
pub type Grid = [[bool; MATRIX_HEIGHT]; MATRIX_WIDTH];

pub const EMPTY_GRID: Grid = [[false; MATRIX_HEIGHT]; MATRIX_WIDTH];
pub const FULL_GRID: Grid = [[true; MATRIX_HEIGHT]; MATRIX_WIDTH];

/// Pack a 9x34 boolean grid into 39 bytes (312 bits), LSB-first with `bit_idx = y + 9 * x`.
/// Matches `pack_grid` in `led_controller_app.py`.
pub fn pack_grid(grid: &Grid) -> [u8; PACKED_GRID_BYTES] {
    let mut data = [0u8; PACKED_GRID_BYTES];
    for (y, row) in grid.iter().enumerate() {
        for (x, &on) in row.iter().enumerate() {
            if on {
                let bit_idx = y + MATRIX_WIDTH * x;
                let byte_idx = bit_idx / 8;
                let bit_pos = bit_idx % 8;
                data[byte_idx] |= 1u8 << bit_pos;
            }
        }
    }
    data
}

/// Build global brightness command packet (`0x32, 0xAC, 0x00, level`).
pub fn build_brightness_packet(level: u8) -> [u8; 4] {
    [CMD_MAGIC_0, CMD_MAGIC_1, CMD_BRIGHTNESS, level]
}

/// Build DrawBW command packet (`0x32, 0xAC, 0x06` + 39 packed bytes = 42 bytes).
pub fn build_draw_bw_packet(grid: &Grid) -> [u8; 3 + PACKED_GRID_BYTES] {
    let mut packet = [0u8; 3 + PACKED_GRID_BYTES];
    packet[0] = CMD_MAGIC_0;
    packet[1] = CMD_MAGIC_1;
    packet[2] = CMD_DRAW_BW;
    packet[3..].copy_from_slice(&pack_grid(grid));
    packet
}

/// Apply vertical (reverse x in each row) and horizontal (reverse y rows) flips.
/// Matches `_apply_flips` in `led_controller_app.py`.
pub fn apply_flips(grid: &Grid, flip_v: bool, flip_h: bool) -> Grid {
    let mut out = *grid;
    if flip_v {
        for row in &mut out {
            row.reverse();
        }
    }
    if flip_h {
        out.reverse();
    }
    out
}

/// Generate large calibration character grid ('L' or 'R') for flash panel alignment test.
pub fn calibration_char_grid(ch: char) -> Grid {
    let mut grid = EMPTY_GRID;
    match ch {
        'L' => {
            for col in [2, 3] {
                for row in 5..29 {
                    grid[col][row] = true;
                }
            }
            for col in [4, 5, 6] {
                for row in 27..29 {
                    grid[col][row] = true;
                }
            }
        }
        'R' => {
            for col in [2, 3] {
                for row in 5..29 {
                    grid[col][row] = true;
                }
            }
            for col in [4, 5, 6] {
                for row in [5, 6] {
                    grid[col][row] = true;
                }
            }
            for col in [6, 7] {
                for row in 7..16 {
                    grid[col][row] = true;
                }
            }
            for col in [4, 5] {
                for row in [15, 16] {
                    grid[col][row] = true;
                }
            }
            for row in 17..29 {
                let col = (4 + ((row - 17) * 3) / 11).clamp(2, 8);
                grid[col][row] = true;
                if col + 1 < MATRIX_WIDTH {
                    grid[col + 1][row] = true;
                }
            }
        }
        _ => {}
    }
    grid
}

/// 4x5 header letter pixel definitions for System Monitor mode: 'C', 'G', 'R', 'D'.
/// Each outer slice corresponds to x_offset = 0..5, containing y_offsets in 0..4.
pub fn status_letter_pixels(ch: char) -> &'static [&'static [usize]] {
    match ch {
        'C' => &[&[0, 1, 2, 3], &[0], &[0], &[0], &[0, 1, 2, 3]],
        'G' => &[&[0, 1, 2, 3], &[0], &[0, 2, 3], &[0, 3], &[0, 1, 2, 3]],
        'R' => &[&[0, 1, 2], &[0, 3], &[0, 1, 2], &[0, 2], &[0, 3]],
        'D' => &[&[0, 1, 2], &[0, 3], &[0, 3], &[0, 3], &[0, 1, 2]],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_grid_matches_lsb_vertical_mapping() {
        let mut grid = EMPTY_GRID;
        // (y=0, x=0) -> bit 0 -> byte 0 bit 0 = 0x01
        grid[0][0] = true;
        // (y=8, x=0) -> bit 8 -> byte 1 bit 0 = 0x01
        grid[8][0] = true;
        // (y=0, x=1) -> bit 9 -> byte 1 bit 1 = 0x02
        grid[0][1] = true;
        // (y=8, x=33) -> bit 8 + 9*33 = 305 -> byte 38 bit 1 = 0x02
        grid[8][33] = true;

        let packed = pack_grid(&grid);
        assert_eq!(packed[0], 0x01);
        assert_eq!(packed[1], 0x03);
        assert_eq!(packed[38], 0x02);
        for i in 2..38 {
            assert_eq!(packed[i], 0x00, "unexpected bit at byte {i}");
        }
    }

    #[test]
    fn full_grid_sets_exactly_306_bits() {
        let packed = pack_grid(&FULL_GRID);
        let ones: u32 = packed.iter().map(|b| b.count_ones()).sum();
        assert_eq!(ones, (MATRIX_WIDTH * MATRIX_HEIGHT) as u32);
        // Byte 38 holds bits 304 and 305 only -> 0b0000_0011
        assert_eq!(packed[38], 0x03);
    }

    #[test]
    fn brightness_and_draw_packets_have_expected_headers() {
        assert_eq!(build_brightness_packet(128), [0x32, 0xAC, 0x00, 128]);
        let pkt = build_draw_bw_packet(&EMPTY_GRID);
        assert_eq!(pkt.len(), 42);
        assert_eq!(&pkt[..3], &[0x32, 0xAC, 0x06]);
    }
}
