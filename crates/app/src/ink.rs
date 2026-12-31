//! Shapes that look printed with worn ink, as commands for Slint's `Path`.

use std::fmt::Write;

/// Always the same number, from -1 to 1, for the same place.
fn spot(at: i32, lane: i32) -> f32 {
    let mut n = (at.wrapping_mul(374_761_393) ^ lane.wrapping_mul(668_265_263)) as u32;
    n = (n ^ (n >> 13)).wrapping_mul(1_274_126_177);
    n ^= n >> 16;
    n as f32 / u32::MAX as f32 * 2.0 - 1.0
}

fn noise(at: f32, lane: i32) -> f32 {
    let (cell, t) = (at.floor(), at - at.floor());
    let (a, b) = (spot(cell as i32, lane), spot(cell as i32 + 1, lane));
    a + (b - a) * t * t * (3.0 - 2.0 * t)
}

/// How far the edge moves out at this place. It depends only on the place, so the edge
/// stays still while a shape grows.
fn bump(at: f32, rough: f32, lane: i32) -> f32 {
    let shiver = 0.6 * noise(at / 10.0, lane) + 0.8 * noise(at / 3.2, lane + 1);
    let chip = 4.0 * (noise(at / 6.0, lane + 2) - 0.5).max(0.0);
    rough * (shiver - chip)
}

/// A torn rectangle.
pub fn torn(width: f32, height: f32, rough: f32, seed: i32) -> String {
    const STEP: f32 = 2.5;
    let along = |length: f32| {
        let count = (length / STEP).ceil().max(1.0) as usize;
        (0..count).map(move |i| i as f32 * STEP)
    };
    let lane = seed.wrapping_mul(40);
    let mut path = String::with_capacity(((width + height) * 10.0) as usize + 64);
    let mut point = |x: f32, y: f32| {
        let start = if path.is_empty() { 'M' } else { 'L' };
        let _ = write!(path, "{start}{x:.1} {y:.1}");
    };
    along(width).for_each(|x| point(x, -bump(x, rough, lane)));
    along(height).for_each(|y| point(width + bump(y, rough, lane + 10), y));
    let right: Vec<f32> = along(width).collect();
    point(width, height);
    right
        .iter()
        .rev()
        .for_each(|&x| point(x, height + bump(x, rough, lane + 20)));
    let down: Vec<f32> = along(height).collect();
    down.iter()
        .rev()
        .for_each(|&y| point(-bump(y, rough, lane + 30), y));
    path.push('Z');
    path
}

/// Slanted lines that fill a rectangle.
pub fn stripes(width: f32, height: f32) -> String {
    const GAP: f32 = 5.66;
    let mut path = String::new();
    let mut c = GAP / 2.0;
    while c < width + height {
        let (x, y) = (c.min(width), (c - height).max(0.0));
        let _ = write!(path, "M{x:.1} {:.1}L{y:.1} {:.1}", c - x, c - y);
        c += GAP;
    }
    path
}
