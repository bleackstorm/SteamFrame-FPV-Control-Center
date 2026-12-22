//! Mires vidéo de veille / calibration VR et conversions CPU NV12/RGBA/BGRA (100 % multiplateforme).

/// Dessine la mire animée d'attente de signal vidéo.
pub fn render_standby_pattern(width: u32, height: u32, tick: u32, data: &mut [u8]) {
    let expected_len = (width * height * 4) as usize;
    if data.len() < expected_len {
        return;
    }
    let cx = (width / 2) as i32;
    let cy = (height / 2) as i32;
    let pulse = ((tick % 120) as f32 / 120.0 * std::f32::consts::TAU).sin() * 0.5 + 0.5;
    let accent = (80.0 + pulse * 140.0) as u8;

    for y in 0..height as i32 {
        for x in 0..width as i32 {
            let idx = ((y as u32 * width + x as u32) * 4) as usize;
            let dx = (x - cx).abs();
            let dy = (y - cy).abs();

            let dist_sq = (x - cx) * (x - cx) + (y - cy) * (y - cy);
            let on_crosshair = (dx < 2 && dy < 40) || (dy < 2 && dx < 60);
            let on_ring = (dist_sq - 120 * 120).abs() < 350;

            if on_crosshair || on_ring {
                data[idx] = 0;
                data[idx + 1] = accent;
                data[idx + 2] = 255;
                data[idx + 3] = 255;
            } else {
                data[idx] = 14;
                data[idx + 1] = 18;
                data[idx + 2] = 26;
                data[idx + 3] = 255;
            }
        }
    }
}

/// Génère une mire de calibration VR/FPV complète (grille 16×9, cercles concentriques,
/// repères d'angles aux 4 coins, barres couleurs SMPTE, rampe de gris et curseur animé)
/// pour régler projection Dôme/Cylindre/Flat, distorsion k1/k2, position X/Y, image GPU et OSD
/// sans allumer le véhicule.
pub fn render_test_pattern(width: u32, height: u32, tick: u32, data: &mut [u8]) {
    let expected_len = (width * height * 4) as usize;
    if data.len() < expected_len || width < 16 || height < 16 {
        return;
    }
    let w = width as i32;
    let h = height as i32;
    let cx = w / 2;
    let cy = h / 2;
    let cell_x = (w / 16).max(8);
    let cell_y = (h / 9).max(8);
    let border = (h / 180).clamp(2, 6);
    let corner_len = (h / 9).max(24);
    let r_inner = h / 6;
    let r_outer = (h * 42) / 100;

    let bar_x0 = w / 5;
    let bar_x1 = (w * 4) / 5;
    let bar_w = (bar_x1 - bar_x0).max(8);
    let smpte_y0 = (h * 20) / 100;
    let smpte_y1 = (h * 30) / 100;
    let gray_y0 = (h * 70) / 100;
    let gray_y1 = (h * 78) / 100;

    let scan_y0 = (h * 84) / 100;
    let scan_y1 = (h * 86) / 100;
    let phase = (tick % 120) as i32;
    let norm_pos = if phase < 60 { phase } else { 120 - phase };
    let scan_cx = bar_x0 + (bar_w * norm_pos) / 60;
    let scan_half = (bar_w / 18).max(8);

    const SMPTE: [[u8; 3]; 8] = [
        [235, 235, 235],
        [235, 235, 16],
        [16, 235, 235],
        [16, 235, 16],
        [235, 16, 235],
        [235, 16, 16],
        [16, 16, 235],
        [24, 24, 28],
    ];

    for y in 0..h {
        let dy = y - cy;
        let on_horiz_grid = (y % cell_y) == 0;
        let on_horiz_axis = dy.abs() <= 1;
        let on_top_bot_border = y < border || y >= h - border;
        let near_v_corner = y < corner_len || y >= h - corner_len;
        let in_smpte = y >= smpte_y0 && y < smpte_y1;
        let in_gray = y >= gray_y0 && y < gray_y1;
        let in_scan = y >= scan_y0 && y < scan_y1;

        for x in 0..w {
            let idx = ((y as u32 * width + x as u32) * 4) as usize;
            let dx = x - cx;
            let on_left_right_border = x < border || x >= w - border;
            let near_h_corner = x < corner_len || x >= w - corner_len;

            if (on_top_bot_border && near_h_corner) || (on_left_right_border && near_v_corner) {
                data[idx] = 255;
                data[idx + 1] = 220;
                data[idx + 2] = 40;
                data[idx + 3] = 255;
                continue;
            }
            if on_top_bot_border || on_left_right_border {
                data[idx] = 0;
                data[idx + 1] = 215;
                data[idx + 2] = 255;
                data[idx + 3] = 255;
                continue;
            }

            if x >= bar_x0 && x < bar_x1 {
                if in_smpte {
                    let slot = (((x - bar_x0) * 8) / bar_w).clamp(0, 7) as usize;
                    let c = SMPTE[slot];
                    data[idx] = c[0];
                    data[idx + 1] = c[1];
                    data[idx + 2] = c[2];
                    data[idx + 3] = 255;
                    continue;
                }
                if in_gray {
                    let slot = (((x - bar_x0) * 8) / bar_w).clamp(0, 7);
                    let v = (16 + slot * 31).min(245) as u8;
                    data[idx] = v;
                    data[idx + 1] = v;
                    data[idx + 2] = v;
                    data[idx + 3] = 255;
                    continue;
                }
                if in_scan {
                    let active = (x - scan_cx).abs() <= scan_half;
                    data[idx] = if active { 0 } else { 24 };
                    data[idx + 1] = if active { 235 } else { 32 };
                    data[idx + 2] = if active { 255 } else { 44 };
                    data[idx + 3] = 255;
                    continue;
                }
            }

            let dist_sq = dx * dx + dy * dy;
            let on_inner_circle = (dist_sq - r_inner * r_inner).abs() < r_inner * 3;
            let on_outer_circle = (dist_sq - r_outer * r_outer).abs() < r_outer * 3;
            let on_vert_axis = dx.abs() <= 1;
            let on_vert_grid = (x % cell_x) == 0;

            if on_inner_circle || on_outer_circle {
                data[idx] = 0;
                data[idx + 1] = 225;
                data[idx + 2] = 255;
                data[idx + 3] = 255;
            } else if on_horiz_axis || on_vert_axis {
                data[idx] = 220;
                data[idx + 1] = 235;
                data[idx + 2] = 250;
                data[idx + 3] = 255;
            } else if on_horiz_grid || on_vert_grid {
                data[idx] = 52;
                data[idx + 1] = 72;
                data[idx + 2] = 96;
                data[idx + 3] = 255;
            } else {
                let checker = ((x / cell_x) + (y / cell_y)) & 1;
                let base = if checker == 0 { 16u8 } else { 22u8 };
                data[idx] = base;
                data[idx + 1] = base + 4;
                data[idx + 2] = base + 10;
                data[idx + 3] = 255;
            }
        }
    }
}

/// Convertit une image NV12 compacte en RGBA (ou BGRA si `swap_rb == true`) sur CPU.
pub fn nv12_to_rgba_or_bgra(
    nv12: &[u8],
    width: u32,
    height: u32,
    swap_rb: bool,
    out: &mut Vec<u8>,
) {
    let w = width as usize;
    let h = height as usize;
    if w < 2 || h < 2 || (w & 1) != 0 || (h & 1) != 0 {
        return;
    }
    let Some(y_len) = w.checked_mul(h) else {
        return;
    };
    let uv_len = y_len / 2;
    let Some(total_in) = y_len.checked_add(uv_len) else {
        return;
    };
    if nv12.len() < total_in {
        return;
    }
    let Some(out_len) = y_len.checked_mul(4) else {
        return;
    };
    if out.len() != out_len {
        out.resize(out_len, 255);
    }
    let y_plane = &nv12[..y_len];
    let uv_plane = &nv12[y_len..y_len + uv_len];

    for row in 0..h {
        let y_row = &y_plane[row * w..(row + 1) * w];
        let uv_row = &uv_plane[(row >> 1) * w..((row >> 1) + 1) * w];
        let dst_row = &mut out[row * w * 4..(row + 1) * w * 4];
        for (col, &y_px) in y_row.iter().enumerate().take(w) {
            let y_val = (y_px as i32 - 16).max(0);
            let uv_idx = col & !1;
            let u_val = uv_row[uv_idx] as i32 - 128;
            let v_val = uv_row[uv_idx + 1] as i32 - 128;

            // BT.709 entiers rapides (facteur 256)
            let c = 298 * y_val;
            let r = ((c + 459 * v_val + 128) >> 8).clamp(0, 255) as u8;
            let g = ((c - 55 * u_val - 136 * v_val + 128) >> 8).clamp(0, 255) as u8;
            let b = ((c + 541 * u_val + 128) >> 8).clamp(0, 255) as u8;

            let dst = col * 4;
            if swap_rb {
                dst_row[dst] = b;
                dst_row[dst + 1] = g;
                dst_row[dst + 2] = r;
            } else {
                dst_row[dst] = r;
                dst_row[dst + 1] = g;
                dst_row[dst + 2] = b;
            }
            dst_row[dst + 3] = 255;
        }
    }
}

/// Convertit RGBA -> BGRA directement dans `out` (zéro allocation si la capacité est déjà prête).
pub fn rgba_to_bgra_into(rgba: &[u8], out: &mut Vec<u8>) {
    if out.len() != rgba.len() {
        out.resize(rgba.len(), 255);
    }
    for (src, dst) in rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<4>().0.iter_mut())
    {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = src[3];
    }
}
