//! The tray glyph, shared by every platform's tray.

/// Side of the square glyph, in pixels.
pub const N: usize = 36;

/// Template glyph matching the app icon: a down arrow landing on a progress
/// bar, about 70% filled. Drawn at 36x36 (@2x of 18pt) with anti-aliased edges
/// via distance fields, from the icon's 1024-unit coordinates (`assets/icon.svg`).
/// With `tint` off it is a black template (macOS tints it itself); with it on
/// it's drawn in the app's orange, which reads on both light and dark taskbars.
pub fn rgba(tint: bool) -> Vec<u8> {
    let c = (N as f32 - 1.) / 2.;
    // Icon units to pixels: the glyph's 536-unit height fills 33 px, centered.
    let s = 33. / 536.;
    let (ox, oy) = (512., 493.);
    let at = |x: f32, y: f32| (c + (x - ox) * s, c + (y - oy) * s);
    // Distance from p to segment ab.
    let seg = |px: f32, py: f32, (ax, ay): (f32, f32), (bx, by): (f32, f32)| {
        let (dx, dy) = (bx - ax, by - ay);
        let t = (((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy)).clamp(0., 1.);
        ((px - ax - t * dx).powi(2) + (py - ay - t * dy).powi(2)).sqrt()
    };
    let (stroke, bar_r) = (76. * s, 42. * s);
    let tip = at(512., 573.);
    let mut px = vec![0u8; N * N * 4];
    for y in 0..N {
        for x in 0..N {
            let (fx, fy) = (x as f32, y as f32);
            let arrow = seg(fx, fy, at(512., 263.), tip).min(seg(fx, fy, at(386., 447.), tip)).min(seg(fx, fy, at(638., 447.), tip))
                - stroke / 2.;
            let fill = seg(fx, fy, at(304., 719.), at(570., 719.)) - bar_r;
            let track = seg(fx, fy, at(304., 719.), at(720., 719.)) - bar_r;
            let cover = |d: f32| (0.5 - d).clamp(0., 1.);
            // The unfilled part of the bar shows faintly.
            let a = cover(arrow.min(fill)).max(cover(track) * 0.35);
            let p = &mut px[(y * N + x) * 4..][..4];
            if tint {
                p[..3].copy_from_slice(&[0xF9, 0x73, 0x16]);
            }
            p[3] = (a * 255.) as u8;
        }
    }
    px
}
