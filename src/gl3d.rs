//! Prototype de rendu 3D GPU (OpenGL via un callback de peinture egui_glow).
//!
//! La scène est dessinée par le GPU dans un `egui::PaintCallback` : vrai
//! pipeline 3D (z-buffer, backface culling, éclairage directionnel calculé
//! par fragment), au lieu du tri « peintre » CPU de la vue 3D historique.
//! La projection reproduit exactement la projection iso de `show_3d`
//! (mêmes constantes ISO_B / ISO_D / VIEW_Z, même cadrage automatique).
//!
//! Limites du prototype : pièces Technic et phares rendues comme des boîtes
//! (pas de trous traversants), pas de logo « DUBO » sur les tenons, pas de
//! texture pointillée des rampes. La géométrie des pentes (coin + rampe +
//! lèvre) et des ronds (cylindres) est en revanche fidèle.

use std::sync::{Arc, Mutex};

use eframe::egui;
use glow::HasContext;

use crate::lego_builder::{
    axle_cross, axle_spec, color_alpha, color_hex, gear_geom, gear_lightening_holes, gear_outline, hole_positions,
    is_axle_pin, is_connecteur, is_tire, piece_def, piece_dims, piece_height_of, piece_smooth, pin_profile_of,
    pin_profile_axle, rack_teeth, slope_angle_of,
    wheel_holes, norm_rot, rot_normal, wheel_outline, Kind, Placement, GRID_H, GRID_W, LAYER_IN_STUDS,
    DOOR_LINTEL_H, DOOR_PANEL_T, DOOR_POST_W,
    FENCE_BAR_T, FENCE_BAR_W, FENCE_POST_W, FENCE_RAIL_H,
    WINCH_AXLE_R, WINCH_AXLE_Z, WINCH_CRANK_Z, WINCH_FLANGE_R, WINCH_KNOB_R, WINCH_SIDE_MID_TOP,
    WINCH_SLAB_H, WINCH_WALL_T, WINCH_WALL_TOP,
    PIN_AXLE_BORE_R, PIN_AXLE_LA, PIN_AXLE_SHAFT_R, PIN_AXLE_WA,
    PIN_BORE_R, PIN_HEAD_R, PIN_TIP_R, RACK_TOOTH_H, RACK_TOOTH_LEAN, RACK_TOOTH_T,
    is_pente_double, is_bague_collerettes, is_plaque_bisautee, is_plaque_clip, is_plaque_jumper, is_plaque_technic, pc_tranches, BC_PROFIL, BC_TROU_R, PB_CONTOUR, PB_TENONS, PJ_TENON,
    PJ_TROU_R, PT_TROU_R, PENTE_DOUBLE_DALLE, PENTE_DOUBLE_H,
    c3651_profil, is_connecteur_3651, C3651_AXE_Z, C3651_COLLIER_R, C3651_CORPS_H,
    C3651_CROIX_LA, C3651_CROIX_WA, C3651_PIN_BAGUE_R, C3651_PIN_R, C3651_PIN_Y,
    C3651_QUEUE_Y0, C3651_QUEUE_Y1, C3651_TENON_R,
};
use crate::{
    hex_to_color32, slope_corner_applicable, slope_corner_dims, slope_corner_hip, slope_drop,
    slope_map, seuil_tenons_rond, winch_geo, winch_studs, BL_LBG, ISO_B, ISO_D, STUD_HEIGHT_LAYERS, STUD_RADIUS_STUDS, STUD_SEGMENTS, VIEW_Z,
};

/// Floats par sommet : position (3) + normale (3) + couleur (3).
const FLOATS_PER_VERTEX: usize = 9;

/// Direction de la lumière dans l'espace de vue (x = droite écran,
/// y = haut écran, z = vers la caméra) : lampe frontale depuis le
/// haut-gauche, proche de l'axe de vue pour que les parois visibles
/// restent claires (sinon les pièces paraissent enfoncées dans le plateau).
const LIGHT_VIEW: [f32; 3] = [-0.20, 0.30, 0.93];

// ---------------------------------------------------------------------------
// Matrices 4x4 column-major (convention OpenGL)
// ---------------------------------------------------------------------------

fn mat4_translate(x: f32, y: f32, z: f32) -> [f32; 16] {
    [
        1.0, 0.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        x, y, z, 1.0,
    ]
}

fn mat4_rot_z(ang: f32) -> [f32; 16] {
    let (s, c) = ang.sin_cos();
    [
        c, s, 0.0, 0.0, //
        -s, c, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ]
}

/// a * b (column-major).
fn mat4_mul(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut out = [0.0_f32; 16];
    for col in 0..4 {
        for row in 0..4 {
            let mut sum = 0.0;
            for k in 0..4 {
                sum += a[k * 4 + row] * b[col * 4 + k];
            }
            out[col * 4 + row] = sum;
        }
    }
    out
}

fn apply_mat4(m: &[f32; 16], p: [f32; 4]) -> [f32; 4] {
    let mut out = [0.0_f32; 4];
    for row in 0..4 {
        out[row] = m[row] * p[0] + m[4 + row] * p[1] + m[8 + row] * p[2] + m[12 + row] * p[3];
    }
    out
}

// ---------------------------------------------------------------------------
// Caméra : reproduit la projection iso + le cadrage de show_3d
// ---------------------------------------------------------------------------

pub struct Camera {
    pub mvp: [f32; 16],
    /// Matrice normale (partie 3x3 de vue * rotation plateau), column-major.
    pub nmat: [f32; 9],
}

pub fn compute_camera(
    rect_w: f32,
    rect_h: f32,
    board_angle_deg: f32,
    zoom: f32,
    zmax: f32,
) -> Camera {
    let ang = board_angle_deg.to_radians();
    let (s, c) = ang.sin_cos();
    let ccx = GRID_W as f32 / 2.0;
    let ccy = GRID_H as f32 / 2.0;
    let rot = |px: f32, py: f32| -> (f32, f32) {
        let dx = px - ccx;
        let dy = py - ccy;
        (ccx + dx * c - dy * s, ccy + dx * s + dy * c)
    };

    // emprise projetée unitaire (cell = 1), identique à show_3d
    let mut min_ux = f32::INFINITY;
    let mut max_ux = f32::NEG_INFINITY;
    let mut min_uy = f32::INFINITY;
    let mut max_uy = f32::NEG_INFINITY;
    for (px, py) in [
        (0.0, 0.0),
        (GRID_W as f32, 0.0),
        (GRID_W as f32, GRID_H as f32),
        (0.0, GRID_H as f32),
    ] {
        let (rx, ry) = rot(px, py);
        let ux = (rx - ry) * 0.866 / 2.0;
        let uy = (rx + ry) * ISO_B;
        min_ux = min_ux.min(ux);
        max_ux = max_ux.max(ux);
        min_uy = min_uy.min(uy);
        max_uy = max_uy.max(uy);
    }
    let bbox_w = (max_ux - min_ux).max(0.001);
    let bbox_h = (max_uy - min_uy + zmax * ISO_D).max(0.001);
    let margin = 40.0_f32;
    let fit = ((rect_w - margin) / bbox_w).min((rect_h - margin) / bbox_h);
    let cell = (fit * zoom).clamp(2.0_f32, 200.0_f32);
    let unit_cx = (min_ux + max_ux) / 2.0;
    let unit_cy = (min_uy + max_uy - zmax * ISO_D) / 2.0;
    let kx = cell / (rect_w / 2.0).max(1.0);
    let ky = cell / (rect_h / 2.0).max(1.0);

    // Base orthonormée de la vue qui reproduit la projection iso :
    // ux = A * dot(p, r), uy = -B * dot(p, u), profondeur = dot(p, cam).
    let sq2 = std::f32::consts::SQRT_2;
    let r = [1.0 / sq2, -1.0 / sq2, 0.0];
    let u_raw = [-ISO_B, -ISO_B, ISO_D];
    let nu = (u_raw[0] * u_raw[0] + u_raw[1] * u_raw[1] + u_raw[2] * u_raw[2]).sqrt();
    let u = [u_raw[0] / nu, u_raw[1] / nu, u_raw[2] / nu];
    let nc = (1.0 + 1.0 + VIEW_Z * VIEW_Z).sqrt();
    let cam = [1.0 / nc, 1.0 / nc, VIEW_Z / nc];
    let a = 0.866 / 2.0 * sq2; // ux = a * dot(p, r)
    let b = nu; // uy = -b * dot(p, u)

    // T : rotation du plateau autour de son centre
    let t = mat4_mul(
        &mat4_translate(ccx, ccy, 0.0),
        &mat4_mul(&mat4_rot_z(ang), &mat4_translate(-ccx, -ccy, 0.0)),
    );
    // V : lignes r, u, cam (column-major : colonne j = (r[j], u[j], cam[j], 0))
    let v = [
        r[0], u[0], cam[0], 0.0, //
        r[1], u[1], cam[1], 0.0, //
        r[2], u[2], cam[2], 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ];

    // bornes de profondeur sur la boîte du plateau (coins transformés par T)
    let ztop = zmax + STUD_HEIGHT_LAYERS;
    let mut z_min = f32::INFINITY;
    let mut z_max = f32::NEG_INFINITY;
    for px in [0.0, GRID_W as f32] {
        for py in [0.0, GRID_H as f32] {
            for pz in [0.0, ztop] {
                let p = apply_mat4(&t, [px, py, pz, 1.0]);
                let zv = p[0] * cam[0] + p[1] * cam[1] + p[2] * cam[2];
                z_min = z_min.min(zv);
                z_max = z_max.max(zv);
            }
        }
    }
    let zspan = (z_max - z_min).max(0.001);

    // P : (xv, yv, zv) -> clip. Plus proche = zv grand = ndc_z petit.
    let p = [
        a * kx, 0.0, 0.0, 0.0, // col 0
        0.0, b * ky, 0.0, 0.0, // col 1
        0.0, 0.0, -2.0 / zspan, 0.0, // col 2
        -unit_cx * kx,
        unit_cy * ky,
        1.0 + 2.0 * z_min / zspan,
        1.0, // col 3
    ];

    let vt = mat4_mul(&v, &t);
    let mvp = mat4_mul(&p, &vt);
    let nmat = [
        vt[0], vt[1], vt[2], //
        vt[4], vt[5], vt[6], //
        vt[8], vt[9], vt[10],
    ];
    Camera { mvp, nmat }
}

// ---------------------------------------------------------------------------
// Construction du maillage (CPU, mise en cache dans l'app)
// ---------------------------------------------------------------------------

fn rgb(hex: &str) -> [f32; 3] {
    let c = hex_to_color32(hex);
    [
        c.r() as f32 / 255.0,
        c.g() as f32 / 255.0,
        c.b() as f32 / 255.0,
    ]
}

struct MeshBuilder {
    v: Vec<f32>,
}

impl MeshBuilder {
    fn new() -> Self {
        Self { v: Vec::new() }
    }

    fn vert(&mut self, p: [f32; 3], n: [f32; 3], c: [f32; 3]) {
        self.v.extend_from_slice(&p);
        self.v.extend_from_slice(&n);
        self.v.extend_from_slice(&c);
    }

    /// Triangle avec enroulement automatique : CCW vu depuis le côté de la
    /// normale (le backface culling GL élimine ensuite les faces cachées).
    /// Couleurs par sommet (ca, cb, cc) pour les dégradés d'ombre portée.
    fn tri3(
        &mut self,
        a: [f32; 3],
        b: [f32; 3],
        c: [f32; 3],
        n: [f32; 3],
        ca: [f32; 3],
        cb: [f32; 3],
        cc: [f32; 3],
    ) {
        let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let ac = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let cross = [
            ab[1] * ac[2] - ab[2] * ac[1],
            ab[2] * ac[0] - ab[0] * ac[2],
            ab[0] * ac[1] - ab[1] * ac[0],
        ];
        let d = cross[0] * n[0] + cross[1] * n[1] + cross[2] * n[2];
        if d >= 0.0 {
            self.vert(a, n, ca);
            self.vert(b, n, cb);
            self.vert(c, n, cc);
        } else {
            self.vert(a, n, ca);
            self.vert(c, n, cc);
            self.vert(b, n, cb);
        }
    }

    fn tri(&mut self, a: [f32; 3], b: [f32; 3], c: [f32; 3], n: [f32; 3], col: [f32; 3]) {
        self.tri3(a, b, c, n, col, col, col);
    }

    fn quad(&mut self, a: [f32; 3], b: [f32; 3], c: [f32; 3], d: [f32; 3], n: [f32; 3], col: [f32; 3]) {
        self.tri(a, b, c, n, col);
        self.tri(a, c, d, n, col);
    }

    /// Quad à couleurs par sommet (dégradé d'ombre portée), même enroulement.
    fn quad3(
        &mut self,
        a: [f32; 3],
        b: [f32; 3],
        c: [f32; 3],
        d: [f32; 3],
        n: [f32; 3],
        ca: [f32; 3],
        cb: [f32; 3],
        cc: [f32; 3],
        cd: [f32; 3],
    ) {
        self.tri3(a, b, c, n, ca, cb, cc);
        self.tri3(a, c, d, n, ca, cc, cd);
    }

    /// Polygone convexe en éventail depuis pts[0].
    fn poly(&mut self, pts: &[[f32; 3]], n: [f32; 3], col: [f32; 3]) {
        for i in 1..pts.len().saturating_sub(1) {
            self.tri(pts[0], pts[i], pts[i + 1], n, col);
        }
    }
}

/// Multiplie une couleur par un facteur (ombre portée), borné à [0,1].
fn mul_col(col: [f32; 3], f: f32) -> [f32; 3] {
    [
        (col[0] * f).clamp(0.0, 1.0),
        (col[1] * f).clamp(0.0, 1.0),
        (col[2] * f).clamp(0.0, 1.0),
    ]
}

fn add_box(mb: &mut MeshBuilder, x: f32, y: f32, z0: f32, wf: f32, hf: f32, z1: f32, col: [f32; 3]) {
    // Ombre portée : bas des parois assombri, dessus plein, dessous sombre.
    // Sans ce dégradé, les pièces paraissent enfoncées dans le plateau.
    let wall_b = mul_col(col, 0.78);
    let wall_t = col;
    let bottom = mul_col(col, 0.55);
    mb.quad([x, y, z1], [x + wf, y, z1], [x + wf, y + hf, z1], [x, y + hf, z1], [0.0, 0.0, 1.0], col);
    mb.quad([x, y, z0], [x + wf, y, z0], [x + wf, y + hf, z0], [x, y + hf, z0], [0.0, 0.0, -1.0], bottom);
    mb.quad3([x + wf, y, z0], [x + wf, y + hf, z0], [x + wf, y + hf, z1], [x + wf, y, z1], [1.0, 0.0, 0.0], wall_b, wall_b, wall_t, wall_t);
    mb.quad3([x, y, z0], [x, y + hf, z0], [x, y + hf, z1], [x, y, z1], [-1.0, 0.0, 0.0], wall_b, wall_b, wall_t, wall_t);
    mb.quad3([x, y + hf, z0], [x + wf, y + hf, z0], [x + wf, y + hf, z1], [x, y + hf, z1], [0.0, 1.0, 0.0], wall_b, wall_b, wall_t, wall_t);
    mb.quad3([x, y, z0], [x + wf, y, z0], [x + wf, y, z1], [x, y, z1], [0.0, -1.0, 0.0], wall_b, wall_b, wall_t, wall_t);
}

fn add_stud(mb: &mut MeshBuilder, cx: f32, cy: f32, z_top: f32, col: [f32; 3]) {
    let r = STUD_RADIUS_STUDS;
    let zs = z_top + STUD_HEIGHT_LAYERS;
    let n = STUD_SEGMENTS;
    let tau = std::f32::consts::TAU;
    // Dégradé pour que le tenon se lise comme une bosse en relief :
    // base assombrie (ombre portée), dessus légèrement éclairci.
    let wall_b = mul_col(col, 0.70);
    let wall_t = col;
    let cap = mul_col(col, 1.12);
    for i in 0..n {
        let t0 = i as f32 / n as f32 * tau;
        let t1 = (i + 1) as f32 / n as f32 * tau;
        let tm = (t0 + t1) / 2.0;
        let nrm = [tm.cos(), tm.sin(), 0.0];
        mb.quad3(
            [cx + r * t0.cos(), cy + r * t0.sin(), z_top],
            [cx + r * t1.cos(), cy + r * t1.sin(), z_top],
            [cx + r * t1.cos(), cy + r * t1.sin(), zs],
            [cx + r * t0.cos(), cy + r * t0.sin(), zs],
            nrm,
            wall_b,
            wall_b,
            wall_t,
            wall_t,
        );
    }
    // dessus du tenon (éventail)
    let center = [cx, cy, zs];
    for i in 0..n {
        let t0 = i as f32 / n as f32 * tau;
        let t1 = (i + 1) as f32 / n as f32 * tau;
        mb.tri(
            center,
            [cx + r * t0.cos(), cy + r * t0.sin(), zs],
            [cx + r * t1.cos(), cy + r * t1.sin(), zs],
            [0.0, 0.0, 1.0],
            cap,
        );
    }
}

/// Cylindre elliptique (pièces rondes) : côté + dessus.
fn add_cylinder(mb: &mut MeshBuilder, cx: f32, cy: f32, ra: f32, rb: f32, z0: f32, z1: f32, col: [f32; 3]) {
    const N: usize = 32;
    let tau = std::f32::consts::TAU;
    for i in 0..N {
        let t0 = i as f32 / N as f32 * tau;
        let t1 = (i + 1) as f32 / N as f32 * tau;
        let tm = (t0 + t1) / 2.0;
        // normale de l'ellipse au milieu du segment (comme le painter)
        let mut nx = rb * tm.cos();
        let mut ny = ra * tm.sin();
        let norm = (nx * nx + ny * ny).sqrt().max(0.0001);
        nx /= norm;
        ny /= norm;
        mb.quad(
            [cx + ra * t0.cos(), cy + rb * t0.sin(), z0],
            [cx + ra * t1.cos(), cy + rb * t1.sin(), z0],
            [cx + ra * t1.cos(), cy + rb * t1.sin(), z1],
            [cx + ra * t0.cos(), cy + rb * t0.sin(), z1],
            [nx, ny, 0.0],
            col,
        );
    }
    let center = [cx, cy, z1];
    for i in 0..N {
        let t0 = i as f32 / N as f32 * tau;
        let t1 = (i + 1) as f32 / N as f32 * tau;
        mb.tri(
            center,
            [cx + ra * t0.cos(), cy + rb * t0.sin(), z1],
            [cx + ra * t1.cos(), cy + rb * t1.sin(), z1],
            [0.0, 0.0, 1.0],
            col,
        );
    }
}

/// Pente : dos vertical, dessus plat (1 stud) avec tenons, rampe descendante,
/// lèvre avant, côtés en pentagone — même géométrie que slope_faces_3d.
/// Avec `corner` : pente « coin » à double rampe (plat 1×1 au coin
/// arrière-gauche, rampes avant et droite rejointées par une arête de hanche).
fn add_slope(mb: &mut MeshBuilder, p: &Placement, wl: i32, hl: i32, z0: f32, z1: f32, col: [f32; 3], inv: bool, corner: bool) {
    let t = 1.0_f32.min(hl as f32);
    let bh = z1 - z0;
    let run = (hl as f32 - t).max(0.0);
    let drop = slope_drop(bh, run, slope_angle_of(&p.piece_type));
    let z_lip = z1 - drop;
    let wlf = wl as f32;
    let hlf = hl as f32;
    let prot = p.rot;
    let map_pt = |lx: f32, ly: f32, z: f32| -> [f32; 3] {
        // pente inversée : miroir vertical (z -> z0+z1-z) — dessus plein,
        // dessous réduit à l'arrière, rampe en sous-face
        let z = if inv { z0 + z1 - z } else { z };
        let (bx, by) = slope_map(p.x, p.y, prot, wl, hl, lx, ly);
        [bx, by, z]
    };
    // les normales locales subissent la même rotation que les positions
    // (miroir vertical : nz inversé pour la pente inversée)
    let map_n = |nx: f32, ny: f32, nz: f32| -> [f32; 3] {
        let nz = if inv { -nz } else { nz };
        let (rx, ry) = rot_normal(prot, nx, ny);
        [rx, ry, nz]
    };
    if corner {
        // ----- pente « coin » (double rampe) -----
        // plat supérieur s×t au coin arrière-gauche, rampe avant (+y) et
        // rampe droite (+x) rejointes sur une arête de hanche diagonale ;
        // faces construites en orientation « normale », map_pt/map_n
        // appliquent le miroir vertical pour la pente inversée
        let (s, t, drop_a, drop_b) =
            slope_corner_dims(bh, wlf, hlf, slope_angle_of(&p.piece_type));
        let z_lip_a = z1 - drop_a;
        let z_lip_b = z1 - drop_b;
        let (hx, hy, hdrop) = slope_corner_hip(s, t, wlf, hlf, drop_a, drop_b);
        let hz = z1 - hdrop;
        let hip_front = drop_a <= drop_b; // la hanche sort par le bord avant
        let run_a = (hlf - t).max(0.0);
        let run_b = (wlf - s).max(0.0);
        // mur arrière (y = 0) : plein jusqu'à x = s, coupé par la rampe droite
        mb.poly(
            &[
                map_pt(0.0, 0.0, z0),
                map_pt(wlf, 0.0, z0),
                map_pt(wlf, 0.0, z_lip_b),
                map_pt(s, 0.0, z1),
                map_pt(0.0, 0.0, z1),
            ],
            map_n(0.0, -1.0, 0.0),
            col,
        );
        // mur gauche (x = 0) : plein jusqu'à y = t, coupé par la rampe avant
        mb.poly(
            &[
                map_pt(0.0, 0.0, z0),
                map_pt(0.0, hlf, z0),
                map_pt(0.0, hlf, z_lip_a),
                map_pt(0.0, t, z1),
                map_pt(0.0, 0.0, z1),
            ],
            map_n(-1.0, 0.0, 0.0),
            col,
        );
        // lèvre avant (y = hl) : sommet = min(z_lip_a, rampe droite)
        let lev_a: Vec<[f32; 3]> = {
            let mut v = vec![map_pt(0.0, hlf, z0), map_pt(wlf, hlf, z0)];
            if hip_front {
                v.push(map_pt(wlf, hlf, z_lip_b));
                v.push(map_pt(hx, hlf, z_lip_a));
            } else {
                v.push(map_pt(wlf, hlf, z_lip_a));
            }
            v.push(map_pt(0.0, hlf, z_lip_a));
            v
        };
        mb.poly(&lev_a, map_n(0.0, 1.0, 0.0), col);
        // lèvre droite (x = wl) : sommet = min(rampe avant, z_lip_b)
        let lev_b: Vec<[f32; 3]> = {
            let mut v = vec![map_pt(wlf, 0.0, z0), map_pt(wlf, hlf, z0)];
            if hip_front {
                v.push(map_pt(wlf, hlf, z_lip_b));
            } else {
                v.push(map_pt(wlf, hlf, z_lip_a));
                v.push(map_pt(wlf, hy, z_lip_b));
            }
            v.push(map_pt(wlf, 0.0, z_lip_b));
            v
        };
        mb.poly(&lev_b, map_n(1.0, 0.0, 0.0), col);
        // plat supérieur (s×t au coin arrière-gauche)
        mb.quad(
            map_pt(0.0, 0.0, z1),
            map_pt(s, 0.0, z1),
            map_pt(s, t, z1),
            map_pt(0.0, t, z1),
            map_n(0.0, 0.0, 1.0),
            col,
        );
        // rampe avant (normale locale (0, drop_a, run_a))
        let rampe_a: Vec<[f32; 3]> = {
            let mut v = vec![map_pt(0.0, t, z1), map_pt(s, t, z1), map_pt(hx, hy, hz)];
            if !hip_front {
                v.push(map_pt(wlf, hlf, z_lip_a));
            }
            v.push(map_pt(0.0, hlf, z_lip_a));
            v
        };
        mb.poly(&rampe_a, map_n(0.0, drop_a, run_a), col);
        // rampe droite (normale locale (drop_b, 0, run_b))
        let rampe_b: Vec<[f32; 3]> = {
            let mut v = vec![map_pt(s, 0.0, z1), map_pt(wlf, 0.0, z_lip_b)];
            if hip_front {
                v.push(map_pt(wlf, hlf, z_lip_b));
                v.push(map_pt(hx, hy, hz));
            } else {
                v.push(map_pt(wlf, hy, hz));
            }
            v.push(map_pt(s, t, z1));
            v
        };
        mb.poly(&rampe_b, map_n(drop_b, 0.0, run_b), col);
        if inv {
            // dessus plein (miroir du dessous, normale +z explicite comme
            // pour la pente inversée simple) + tenons partout ; anneaux
            // creux hors du plat supérieur (la découpe passe en dessous)
            mb.quad(
                map_pt(0.0, 0.0, z0),
                map_pt(wlf, 0.0, z0),
                map_pt(wlf, hlf, z0),
                map_pt(0.0, hlf, z0),
                [0.0, 0.0, 1.0],
                col,
            );
            let dark = [col[0] * 0.15, col[1] * 0.15, col[2] * 0.15];
            for sx in 0..wl {
                for sy in 0..hl {
                    let lx = sx as f32 + 0.5;
                    let ly = sy as f32 + 0.5;
                    let (bx, by) = slope_map(p.x, p.y, prot, wl, hl, lx, ly);
                    if lx <= s && ly <= t {
                        add_stud(mb, bx, by, z1, col);
                    } else {
                        add_hollow_stud(
                            mb,
                            bx,
                            by,
                            z1,
                            z1 + STUD_HEIGHT_LAYERS,
                            STUD_RADIUS_STUDS,
                            STUD_RADIUS_STUDS * 0.5,
                            col,
                            dark,
                        );
                    }
                }
            }
        } else {
            // tenons uniquement sur le plat supérieur (1 seul en 2×2)
            for sx in 0..wl {
                for sy in 0..hl {
                    let lx = sx as f32 + 0.5;
                    let ly = sy as f32 + 0.5;
                    if lx <= s && ly <= t {
                        let (bx, by) = slope_map(p.x, p.y, prot, wl, hl, lx, ly);
                        add_stud(mb, bx, by, z1, col);
                    }
                }
            }
        }
        return;
    }
    // dos vertical (normale locale -y)
    mb.quad(
        map_pt(0.0, 0.0, z0),
        map_pt(wlf, 0.0, z0),
        map_pt(wlf, 0.0, z1),
        map_pt(0.0, 0.0, z1),
        map_n(0.0, -1.0, 0.0),
        col,
    );
    // dessus plat (normale +z)
    mb.quad(
        map_pt(0.0, 0.0, z1),
        map_pt(wlf, 0.0, z1),
        map_pt(wlf, t, z1),
        map_pt(0.0, t, z1),
        map_n(0.0, 0.0, 1.0),
        col,
    );
    // rampe (normale locale (0, drop, run), vers le haut et l'avant)
    let rl = (drop * drop + run * run).sqrt().max(0.0001);
    mb.quad(
        map_pt(0.0, t, z1),
        map_pt(wlf, t, z1),
        map_pt(wlf, hlf, z_lip),
        map_pt(0.0, hlf, z_lip),
        map_n(0.0, drop / rl, run / rl),
        col,
    );
    // face avant verticale = lèvre (normale locale +y)
    mb.quad(
        map_pt(0.0, hlf, z_lip),
        map_pt(wlf, hlf, z_lip),
        map_pt(wlf, hlf, z0),
        map_pt(0.0, hlf, z0),
        map_n(0.0, 1.0, 0.0),
        col,
    );
    // côtés : pentagones de profil
    let left = [
        map_pt(0.0, 0.0, z0),
        map_pt(0.0, 0.0, z1),
        map_pt(0.0, t, z1),
        map_pt(0.0, hlf, z_lip),
        map_pt(0.0, hlf, z0),
    ];
    mb.poly(&left, map_n(-1.0, 0.0, 0.0), col);
    let right = [
        map_pt(wlf, 0.0, z0),
        map_pt(wlf, 0.0, z1),
        map_pt(wlf, t, z1),
        map_pt(wlf, hlf, z_lip),
        map_pt(wlf, hlf, z0),
    ];
    mb.poly(&right, map_n(1.0, 0.0, 0.0), col);
    if inv {
        // dessus plein : le quad « dessus plat » ci-dessus est devenu le
        // dessous arrière après le miroir vertical, on ajoute le vrai dessus
        // (normal explicite +z, non passé par map_n qui l'inverserait ;
        // map_pt flippe z donc z0 -> z1). tri() ré-enroule le winding selon
        // la normale, l'ordre des sommets n'importe donc pas.
        mb.quad(
            map_pt(0.0, 0.0, z0),
            map_pt(wlf, 0.0, z0),
            map_pt(wlf, hlf, z0),
            map_pt(0.0, hlf, z0),
            [0.0, 0.0, 1.0],
            col,
        );
        // tenons sur tout le dessus ; ceux de l'avant sont des anneaux
        // (la découpe du dessous passe en dessous)
        let dark = [col[0] * 0.15, col[1] * 0.15, col[2] * 0.15];
        for sx in 0..wl {
            for sy in 0..hl {
                let ly = sy as f32 + 0.5;
                let (bx, by) = slope_map(p.x, p.y, prot, wl, hl, sx as f32 + 0.5, ly);
                if ly < t {
                    add_stud(mb, bx, by, z1, col);
                } else {
                    add_hollow_stud(
                        mb,
                        bx,
                        by,
                        z1,
                        z1 + STUD_HEIGHT_LAYERS,
                        STUD_RADIUS_STUDS,
                        STUD_RADIUS_STUDS * 0.5,
                        col,
                        dark,
                    );
                }
            }
        }
    } else {
        // tenons sur la bande plate arrière
        for sx in 0..wl {
            let (bx, by) = slope_map(p.x, p.y, prot, wl, hl, sx as f32 + 0.5, 0.5);
            add_stud(mb, bx, by, z1, col);
        }
    }
}

/// Tenon creux (Technic) : paroi externe + paroi interne du trou + anneau
/// supérieur + fond sombre, dans les coordonnées plateau (cylindre vertical,
/// symétrique de révolution : généré directement dans le repère plateau).
fn add_hollow_stud(
    mb: &mut MeshBuilder,
    cx: f32,
    cy: f32,
    z_base: f32,
    z_top: f32,
    r_out: f32,
    r_in: f32,
    col: [f32; 3],
    dark: [f32; 3],
) {
    const N: usize = 20;
    let tau = std::f32::consts::TAU;
    for i in 0..N {
        let t0 = i as f32 / N as f32 * tau;
        let t1 = (i + 1) as f32 / N as f32 * tau;
        let tm = (t0 + t1) / 2.0;
        // paroi externe (normale sortante)
        mb.quad(
            [cx + r_out * t0.cos(), cy + r_out * t0.sin(), z_base],
            [cx + r_out * t1.cos(), cy + r_out * t1.sin(), z_base],
            [cx + r_out * t1.cos(), cy + r_out * t1.sin(), z_top],
            [cx + r_out * t0.cos(), cy + r_out * t0.sin(), z_top],
            [tm.cos(), tm.sin(), 0.0],
            col,
        );
        // paroi interne du trou (normale entrante, visible par l'ouverture) ;
        // assombrie pour simuler l ombre portée à l intérieur du trou
        let col_in = [col[0] * 0.55, col[1] * 0.55, col[2] * 0.55];
        mb.quad(
            [cx + r_in * t0.cos(), cy + r_in * t0.sin(), z_base],
            [cx + r_in * t1.cos(), cy + r_in * t1.sin(), z_base],
            [cx + r_in * t1.cos(), cy + r_in * t1.sin(), z_top],
            [cx + r_in * t0.cos(), cy + r_in * t0.sin(), z_top],
            [-tm.cos(), -tm.sin(), 0.0],
            col_in,
        );
        // anneau supérieur (entre rayon externe et interne)
        mb.quad(
            [cx + r_out * t0.cos(), cy + r_out * t0.sin(), z_top],
            [cx + r_out * t1.cos(), cy + r_out * t1.sin(), z_top],
            [cx + r_in * t1.cos(), cy + r_in * t1.sin(), z_top],
            [cx + r_in * t0.cos(), cy + r_in * t0.sin(), z_top],
            [0.0, 0.0, 1.0],
            col,
        );
    }
    // fond sombre du trou (disque à la base, très légèrement surélevé pour
    // éviter le z-fighting avec le dessus de la brique)
    let zb = z_base + 0.002;
    let center = [cx, cy, zb];
    for i in 0..N {
        let t0 = i as f32 / N as f32 * tau;
        let t1 = (i + 1) as f32 / N as f32 * tau;
        mb.tri(
            center,
            [cx + r_in * t0.cos(), cy + r_in * t0.sin(), zb],
            [cx + r_in * t1.cos(), cy + r_in * t1.sin(), zb],
            [0.0, 0.0, 1.0],
            dark,
        );
    }
}

/// Engrenage Technic : flanc denté, dessus et dessous en éventail, moyeu
/// surélevé ; trous d'allègement et croix d'axe en disques sombres posés sur
/// le dessus (fake holes v1 — de vraies ouvertures triangulées viendront).
fn add_gear(mb: &mut MeshBuilder, p: &Placement, n: i32, z0: f32, z1: f32, col: [f32; 3], smooth: bool) {
    let g = gear_geom(n);
    let cx = p.x as f32 + n as f32 / 2.0;
    let cy = p.y as f32 + n as f32 / 2.0;
    let outline = if smooth {
        wheel_outline(&g)
    } else {
        gear_outline(&g)
    };
    let m = outline.len();
    let tau = std::f32::consts::TAU;
    let dark = [col[0] * 0.22, col[1] * 0.22, col[2] * 0.22];

    // flanc denté (même winding que add_cylinder)
    for i in 0..m {
        let (x0, y0) = outline[i];
        let (x1, y1) = outline[(i + 1) % m];
        let mx = (x0 + x1) / 2.0;
        let my = (y0 + y1) / 2.0;
        let norm = (mx * mx + my * my).sqrt().max(0.0001);
        let nrm = [mx / norm, my / norm, 0.0];
        mb.quad(
            [cx + x0, cy + y0, z0],
            [cx + x1, cy + y1, z0],
            [cx + x1, cy + y1, z1],
            [cx + x0, cy + y0, z1],
            nrm,
            col,
        );
    }
    // dessus (éventail depuis le centre)
    let center = [cx, cy, z1];
    for i in 0..m {
        let (x0, y0) = outline[i];
        let (x1, y1) = outline[(i + 1) % m];
        mb.tri(
            center,
            [cx + x0, cy + y0, z1],
            [cx + x1, cy + y1, z1],
            [0.0, 0.0, 1.0],
            col,
        );
    }
    // (dessous omis : invisible depuis la caméra au-dessus, et z-fight avec le sol à z0)
    // trous d'allègement : disques sombres juste au-dessus du dessus
    let holes = if smooth {
        wheel_holes(n)
    } else {
        gear_lightening_holes(n)
    };
    for (dx, dy, r) in holes {
        const NH: usize = 16;
        let hc = [cx + dx, cy + dy, z1 + 0.002];
        for i in 0..NH {
            let t0 = i as f32 / NH as f32 * tau;
            let t1 = (i + 1) as f32 / NH as f32 * tau;
            mb.tri(
                hc,
                [cx + dx + r * t0.cos(), cy + dy + r * t0.sin(), z1 + 0.002],
                [cx + dx + r * t1.cos(), cy + dy + r * t1.sin(), z1 + 0.002],
                [0.0, 0.0, 1.0],
                dark,
            );
        }
    }
    // moyeu surélevé
    let hub_top = z1 + STUD_HEIGHT_LAYERS;
    add_cylinder(mb, cx, cy, g.r_hub, g.r_hub, z1, hub_top, col);
    // croix d'axe sur le moyeu (éventail depuis le centre)
    let cross = axle_cross(0.09, 0.30);
    let cc = [cx, cy, hub_top + 0.002];
    for i in 0..cross.len() {
        let (x0, y0) = cross[i];
        let (x1, y1) = cross[(i + 1) % cross.len()];
        mb.tri(
            cc,
            [cx + x0, cy + y0, hub_top + 0.002],
            [cx + x1, cy + y1, hub_top + 0.002],
            [0.0, 0.0, 1.0],
            dark,
        );
    }
}

/// Connecteur 3651 en GPU : révolution du manchon + cône + barillet autour
/// de l'axe horizontal (y local, centré dans la largeur), face de bout avec
/// croix sombre du trou d'axe, bloc arrière + queue arrondie, tenons dessus
/// et dessous, trou à pin simulé par bague + disque sombre sur les faces ±x.
/// Plaque biseautée 2450 « Wedge Plate 3x3 Cut Corner » : prisme
/// pentagonal (coin local (3,0) coupé en diagonale de (1,0) à (3,2),
/// hauteur 1/3 de brique) + 6 tenons.
fn add_pb(mb: &mut MeshBuilder, p: &Placement, wl: i32, hl: i32, z0: f32, z1: f32, col: [f32; 3]) {
    let map_pt = |lx: f32, ly: f32, z: f32| -> [f32; 3] {
        let (bx, by) = slope_map(p.x, p.y, p.rot, wl, hl, lx, ly);
        [bx, by, z]
    };
    let map_n = |nx: f32, ny: f32, nz: f32| -> [f32; 3] {
        let (rx, ry) = rot_normal(p.rot, nx, ny);
        [rx, ry, nz]
    };
    let n = PB_CONTOUR.len();
    // faces latérales : normale sortante de chaque arête du contour
    for i in 0..n {
        let (x1, y1) = PB_CONTOUR[i];
        let (x2, y2) = PB_CONTOUR[(i + 1) % n];
        let (dx, dy) = (x2 - x1, y2 - y1);
        let dl = (dx * dx + dy * dy).sqrt().max(1e-6);
        let nrm = map_n(dy / dl, -dx / dl, 0.0);
        let q = [
            map_pt(x1, y1, z0),
            map_pt(x2, y2, z0),
            map_pt(x2, y2, z1),
            map_pt(x1, y1, z1),
        ];
        mb.quad(q[0], q[1], q[2], q[3], nrm, col);
        mb.quad(q[3], q[2], q[1], q[0], nrm, col); // enroulement inverse
    }
    // dessus pentagonal + dessous (éventails depuis le centroïde)
    let cx = PB_CONTOUR.iter().map(|c| c.0).sum::<f32>() / n as f32;
    let cy = PB_CONTOUR.iter().map(|c| c.1).sum::<f32>() / n as f32;
    for (z, nz, colf) in [(z1, 1.0, col), (z0, -1.0, mul_col(col, 0.55))] {
        let nrm = map_n(0.0, 0.0, nz);
        let c3 = map_pt(cx, cy, z);
        for i in 0..n {
            let (x1, y1) = PB_CONTOUR[i];
            let (x2, y2) = PB_CONTOUR[(i + 1) % n];
            let a = map_pt(x1, y1, z);
            let b = map_pt(x2, y2, z);
            mb.tri(c3, a, b, nrm, colf);
            mb.tri(c3, b, a, nrm, colf); // enroulement inverse
        }
    }
    // 6 tenons
    for &(lx, ly) in PB_TENONS.iter() {
        let (bx, by) = slope_map(p.x, p.y, p.rot, wl, hl, lx, ly);
        add_stud(mb, bx, by, z1, col);
    }
}

/// Pente double 3300 « Slope 33 2x2 Double » : dalle pleine 2x2 (1/6 de
/// brique) + toit en pignon — deux versants rejoignant une arête de faîtage
/// selon x à mi-profondeur, pignons triangulaires aux bouts x=0 et x=wl.
/// Aucun tenon sur le dessus. Faîtage à 7/12 de brique, égouts à 1/6.
fn add_pdouble(mb: &mut MeshBuilder, p: &Placement, wl: i32, hl: i32, z0: f32, col: [f32; 3]) {
    let map_pt = |lx: f32, ly: f32, z: f32| -> [f32; 3] {
        let (bx, by) = slope_map(p.x, p.y, p.rot, wl, hl, lx, ly);
        [bx, by, z]
    };
    let map_n = |nx: f32, ny: f32, nz: f32| -> [f32; 3] {
        let (rx, ry) = rot_normal(p.rot, nx, ny);
        [rx, ry, nz]
    };
    let (wlf, hlf) = (wl as f32, hl as f32);
    let z_dalle = z0 + PENTE_DOUBLE_DALLE;
    let z_faite = z0 + PENTE_DOUBLE_H;
    let hm = hlf / 2.0;
    // Normale des versants : tangente (0, hm, dz*LAYER_IN_STUDS) en unités
    // studs — la composante z est convertie pour un angle d'éclairage juste.
    let dzs = (z_faite - z_dalle) * LAYER_IN_STUDS;
    let nl = (hm * hm + dzs * dzs).sqrt().max(1e-6);

    let mut quad = |n: [f32; 3], q: [[f32; 3]; 4], colr: [f32; 3]| {
        let nw = map_n(n[0], n[1], n[2]);
        mb.quad(q[0], q[1], q[2], q[3], nw, colr);
        mb.quad(q[3], q[2], q[1], q[0], nw, colr); // enroulement inverse
    };

    // ----- dalle pleine (dessous compris) -----
    for (lx, nx) in [(0.0f32, -1.0f32), (wlf, 1.0f32)] {
        quad(
            [nx, 0.0, 0.0],
            [
                map_pt(lx, 0.0, z0),
                map_pt(lx, hlf, z0),
                map_pt(lx, hlf, z_dalle),
                map_pt(lx, 0.0, z_dalle),
            ],
            col,
        );
    }
    for (ly, ny) in [(0.0f32, -1.0f32), (hlf, 1.0f32)] {
        quad(
            [0.0, ny, 0.0],
            [
                map_pt(0.0, ly, z0),
                map_pt(wlf, ly, z0),
                map_pt(wlf, ly, z_dalle),
                map_pt(0.0, ly, z_dalle),
            ],
            col,
        );
    }
    quad(
        [0.0, 0.0, -1.0],
        [
            map_pt(0.0, 0.0, z0),
            map_pt(wlf, 0.0, z0),
            map_pt(wlf, hlf, z0),
            map_pt(0.0, hlf, z0),
        ],
        mul_col(col, 0.55),
    );

    // ----- versants du toit -----
    // versant avant (égout y=0 -> faîtage y=hm), normale (-y, +z)
    quad(
        [0.0, -dzs / nl, hm / nl],
        [
            map_pt(0.0, 0.0, z_dalle),
            map_pt(wlf, 0.0, z_dalle),
            map_pt(wlf, hm, z_faite),
            map_pt(0.0, hm, z_faite),
        ],
        col,
    );
    // versant arrière (égout y=hl -> faîtage), normale (+y, +z)
    quad(
        [0.0, dzs / nl, hm / nl],
        [
            map_pt(0.0, hlf, z_dalle),
            map_pt(wlf, hlf, z_dalle),
            map_pt(wlf, hm, z_faite),
            map_pt(0.0, hm, z_faite),
        ],
        col,
    );

    // ----- pignons triangulaires (lx = 0 et lx = wl) -----
    for (lx, nx) in [(0.0f32, -1.0f32), (wlf, 1.0f32)] {
        let n = map_n(nx, 0.0, 0.0);
        let a = map_pt(lx, 0.0, z_dalle);
        let b = map_pt(lx, hlf, z_dalle);
        let c = map_pt(lx, hm, z_faite);
        mb.tri(a, b, c, n, col);
        mb.tri(a, c, b, n, col); // enroulement inverse
    }
}

fn add_c3651(mb: &mut MeshBuilder, p: &Placement, wl: i32, hl: i32, z0: f32, col: [f32; 3]) {
    let map_pt = |lx: f32, ly: f32, z: f32| -> [f32; 3] {
        let (bx, by) = slope_map(p.x, p.y, p.rot, wl, hl, lx, ly);
        [bx, by, z]
    };
    let map_n = |nx: f32, ny: f32, nz: f32| -> [f32; 3] {
        let (rx, ry) = rot_normal(p.rot, nx, ny);
        [rx, ry, nz]
    };
    let zc = z0 + C3651_AXE_Z;
    let lxc = 0.5;
    let zb = z0 + C3651_CORPS_H;
    let dark = [col[0] * 0.15, col[1] * 0.15, col[2] * 0.15];
    let sombre = mul_col(col, 0.7);
    const N: usize = 16;
    let tau = std::f32::consts::TAU;
    let surf = |t: f32, r: f32, th: f32| -> [f32; 3] {
        map_pt(lxc + r * th.cos(), t, zc + (r / LAYER_IN_STUDS) * th.sin())
    };
    // ----- révolution manchon + cône + barillet -----
    let prof = c3651_profil();
    for win in prof.windows(2) {
        let (t1, r1) = win[0];
        let (t2, r2) = win[1];
        let dr = (r2 - r1) / (t2 - t1).max(1e-6);
        for i in 0..N {
            let th0 = i as f32 / N as f32 * tau;
            let th1 = (i + 1) as f32 / N as f32 * tau;
            let thm = (th0 + th1) / 2.0;
            let nx = thm.cos();
            let ny = -dr;
            let nz = thm.sin() / LAYER_IN_STUDS;
            let nl = (nx * nx + ny * ny + nz * nz).sqrt().max(1e-6);
            let n = map_n(nx / nl, ny / nl, nz / nl);
            let q = [
                surf(t1, r1, th0),
                surf(t1, r1, th1),
                surf(t2, r2, th1),
                surf(t2, r2, th0),
            ];
            mb.quad(q[0], q[1], q[2], q[3], n, col);
            mb.quad(q[3], q[2], q[1], q[0], n, col); // enroulement inverse
        }
    }
    // ----- face de bout (ly=0) : disque + croix sombre -----
    {
        let n = map_n(0.0, -1.0, 0.0);
        let c3 = map_pt(lxc, 0.0, zc);
        for i in 0..N {
            let th0 = i as f32 / N as f32 * tau;
            let th1 = (i + 1) as f32 / N as f32 * tau;
            let a = map_pt(
                lxc + C3651_COLLIER_R * th0.cos(),
                0.0,
                zc + (C3651_COLLIER_R / LAYER_IN_STUDS) * th0.sin(),
            );
            let b = map_pt(
                lxc + C3651_COLLIER_R * th1.cos(),
                0.0,
                zc + (C3651_COLLIER_R / LAYER_IN_STUDS) * th1.sin(),
            );
            mb.tri(c3, a, b, n, col);
            mb.tri(c3, b, a, n, col);
        }
        let cross = axle_cross(C3651_CROIX_WA, C3651_CROIX_LA);
        let nc = cross.len();
        let c3b = map_pt(lxc, -0.02, zc);
        for i in 0..nc {
            let (ax, ay) = cross[i];
            let (bx, by) = cross[(i + 1) % nc];
            let a = map_pt(lxc + ax, -0.02, zc + ay / LAYER_IN_STUDS);
            let b = map_pt(lxc + bx, -0.02, zc + by / LAYER_IN_STUDS);
            mb.tri(c3b, a, b, n, dark);
            mb.tri(c3b, b, a, n, dark);
        }
    }
    // ----- boîte locale (faces avec normale locale) -----
    let mut boxf = |lx0: f32, lx1: f32, ly0: f32, ly1: f32, za: f32, zb2: f32, bottom: bool| {
        let mut quad = |n: [f32; 3], q: [[f32; 3]; 4], colr: [f32; 3]| {
            let nw = map_n(n[0], n[1], n[2]);
            mb.quad(q[0], q[1], q[2], q[3], nw, colr);
            mb.quad(q[3], q[2], q[1], q[0], nw, colr);
        };
        for (lx, nx) in [(lx0, -1.0f32), (lx1, 1.0f32)] {
            quad(
                [nx, 0.0, 0.0],
                [
                    map_pt(lx, ly0, za),
                    map_pt(lx, ly1, za),
                    map_pt(lx, ly1, zb2),
                    map_pt(lx, ly0, zb2),
                ],
                col,
            );
        }
        for (ly, ny) in [(ly0, -1.0f32), (ly1, 1.0f32)] {
            quad(
                [0.0, ny, 0.0],
                [
                    map_pt(lx0, ly, za),
                    map_pt(lx1, ly, za),
                    map_pt(lx1, ly, zb2),
                    map_pt(lx0, ly, zb2),
                ],
                col,
            );
        }
        quad(
            [0.0, 0.0, 1.0],
            [
                map_pt(lx0, ly0, zb2),
                map_pt(lx1, ly0, zb2),
                map_pt(lx1, ly1, zb2),
                map_pt(lx0, ly1, zb2),
            ],
            col,
        );
        if bottom {
            quad(
                [0.0, 0.0, -1.0],
                [
                    map_pt(lx0, ly0, za),
                    map_pt(lx1, ly0, za),
                    map_pt(lx1, ly1, za),
                    map_pt(lx0, ly1, za),
                ],
                mul_col(col, 0.55),
            );
        }
    };
    // bloc arrière
    boxf(0.0, 1.0, 1.2, C3651_QUEUE_Y0, z0, zb, false);
    // queue : boîte réduite (sans face -y, contre le bloc)
    let zq0 = z0 + 0.273;
    let zq1 = z0 + 0.560;
    {
        let mut quad = |n: [f32; 3], q: [[f32; 3]; 4], colr: [f32; 3]| {
            let nw = map_n(n[0], n[1], n[2]);
            mb.quad(q[0], q[1], q[2], q[3], nw, colr);
            mb.quad(q[3], q[2], q[1], q[0], nw, colr);
        };
        quad(
            [0.0, 1.0, 0.0],
            [
                map_pt(0.0, C3651_QUEUE_Y1, zq0),
                map_pt(1.0, C3651_QUEUE_Y1, zq0),
                map_pt(1.0, C3651_QUEUE_Y1, zq1),
                map_pt(0.0, C3651_QUEUE_Y1, zq1),
            ],
            col,
        );
        quad(
            [0.0, 0.0, 1.0],
            [
                map_pt(0.0, C3651_QUEUE_Y0, zq1),
                map_pt(1.0, C3651_QUEUE_Y0, zq1),
                map_pt(1.0, C3651_QUEUE_Y1, zq1),
                map_pt(0.0, C3651_QUEUE_Y1, zq1),
            ],
            col,
        );
        quad(
            [0.0, 0.0, -1.0],
            [
                map_pt(0.0, C3651_QUEUE_Y0, zq0),
                map_pt(1.0, C3651_QUEUE_Y0, zq0),
                map_pt(1.0, C3651_QUEUE_Y1, zq0),
                map_pt(0.0, C3651_QUEUE_Y1, zq0),
            ],
            mul_col(col, 0.55),
        );
        quad(
            [0.0, 0.6, 0.8],
            [
                map_pt(0.0, C3651_QUEUE_Y0, zb),
                map_pt(1.0, C3651_QUEUE_Y0, zb),
                map_pt(1.0, C3651_QUEUE_Y1, zq1),
                map_pt(0.0, C3651_QUEUE_Y1, zq1),
            ],
            col,
        );
        quad(
            [0.0, 0.6, -0.8],
            [
                map_pt(0.0, C3651_QUEUE_Y0, z0),
                map_pt(1.0, C3651_QUEUE_Y0, z0),
                map_pt(1.0, C3651_QUEUE_Y1, zq0),
                map_pt(0.0, C3651_QUEUE_Y1, zq0),
            ],
            col,
        );
        for (lx, nx) in [(0.0f32, -1.0f32), (1.0f32, 1.0f32)] {
            quad(
                [nx, 0.0, 0.0],
                [
                    map_pt(lx, C3651_QUEUE_Y0, z0),
                    map_pt(lx, C3651_QUEUE_Y1, zq0),
                    map_pt(lx, C3651_QUEUE_Y1, zq1),
                    map_pt(lx, C3651_QUEUE_Y0, zb),
                ],
                col,
            );
        }
    }
    // ----- tenons dessus / dessous -----
    const M: usize = 12;
    for (z_a, z_b, cap_up) in [
        (zb, zb + STUD_HEIGHT_LAYERS, true),
        (z0 - STUD_HEIGHT_LAYERS, z0, false),
    ] {
        for i in 0..M {
            let th0 = i as f32 / M as f32 * tau;
            let th1 = (i + 1) as f32 / M as f32 * tau;
            let thm = (th0 + th1) / 2.0;
            let n = map_n(thm.cos(), thm.sin(), 0.0);
            let pp = |th: f32, z: f32| {
                map_pt(
                    0.5 + C3651_TENON_R * th.cos(),
                    C3651_PIN_Y + C3651_TENON_R * th.sin(),
                    z,
                )
            };
            let q = [pp(th0, z_a), pp(th1, z_a), pp(th1, z_b), pp(th0, z_b)];
            mb.quad(q[0], q[1], q[2], q[3], n, col);
            mb.quad(q[3], q[2], q[1], q[0], n, col);
        }
        let (z_cap, nz) = if cap_up { (z_b, 1.0f32) } else { (z_a, -1.0f32) };
        let n = map_n(0.0, 0.0, nz);
        let c3 = map_pt(0.5, C3651_PIN_Y, z_cap);
        for i in 0..M {
            let th0 = i as f32 / M as f32 * tau;
            let th1 = (i + 1) as f32 / M as f32 * tau;
            let a = map_pt(
                0.5 + C3651_TENON_R * th0.cos(),
                C3651_PIN_Y + C3651_TENON_R * th0.sin(),
                z_cap,
            );
            let b = map_pt(
                0.5 + C3651_TENON_R * th1.cos(),
                C3651_PIN_Y + C3651_TENON_R * th1.sin(),
                z_cap,
            );
            mb.tri(c3, a, b, n, col);
            mb.tri(c3, b, a, n, col);
        }
    }
    // ----- trou à pin : bague + disque sombre sur les faces ±x -----
    for (lx, nx) in [(0.0f32, -1.0f32), (1.0f32, 1.0f32)] {
        let n = map_n(nx, 0.0, 0.0);
        let lx_d = lx + nx * 0.01;
        let c3 = map_pt(lx_d, C3651_PIN_Y, zc);
        let ring = |r: f32, i: usize| -> [f32; 3] {
            let th = i as f32 / N as f32 * tau;
            map_pt(
                lx_d,
                C3651_PIN_Y + r * th.cos(),
                zc + (r / LAYER_IN_STUDS) * th.sin(),
            )
        };
        for i in 0..N {
            let a = ring(C3651_PIN_BAGUE_R, i);
            let b = ring(C3651_PIN_BAGUE_R, i + 1);
            mb.tri(c3, a, b, n, sombre);
            mb.tri(c3, b, a, n, sombre);
            let a2 = ring(C3651_PIN_R, i);
            let b2 = ring(C3651_PIN_R, i + 1);
            mb.tri(c3, a2, b2, n, dark);
            mb.tri(c3, b2, a2, n, dark);
        }
    }
}

/// Tige Technic (Kind::Axle) en GPU : profil en croix (+) extrudé sur toute
/// la longueur — les ailerons sont visibles tout le long comme sur un vrai
/// axe Technic. Butée d'arrêt le cas échéant. Miroir de draw_axle_3d.
fn add_axle(mb: &mut MeshBuilder, p: &Placement, z0: f32, col: [f32; 3]) {
    let (w, h, _) = piece_dims(&p.piece_type, p.rot);
    let (diam, stop) = axle_spec(&p.piece_type);
    let la = diam / 2.0; // demi-envergure des ailerons (studs, horizontal)
    let wa = la * 0.38; // demi-épaisseur d'un aileron
    let x = p.x as f32;
    let y = p.y as f32;
    let horizontal = w >= h;
    // section physiquement carrée : la composante verticale (b, en couches)
    // est convertie depuis les studs (1 couche = 1,2 stud)
    let zs = 1.0 / LAYER_IN_STUDS;
    let rz = la * zs; // demi-envergure verticale (couches)
    let cz = z0 + rz; // la tige repose sur son aileron inférieur
    let cross = axle_cross(wa, la);
    let m = cross.len();
    // centre perpendiculaire (cp) et plage axiale (t0..t1) ; le profil (a, b)
    // est dans le plan perpendiculaire à la tige : a = horizontal, b = vertical
    let (cp, t0, t1) = if horizontal {
        (y + h as f32 / 2.0, x, x + w as f32)
    } else {
        (x + w as f32 / 2.0, y, y + h as f32)
    };
    let map = |a: f32, b: f32, t: f32| -> [f32; 3] {
        if horizontal {
            [t, cp + a, cz + b * zs]
        } else {
            [cp + a, t, cz + b * zs]
        }
    };
    let nmap = |na: f32, nb: f32, nt: f32| -> [f32; 3] {
        if horizontal {
            [nt, na, nb]
        } else {
            [na, nt, nb]
        }
    };
    // faces latérales : chaque arête du profil extrudée le long de la tige
    for i in 0..m {
        let (a0, b0) = cross[i];
        let (a1, b1) = cross[(i + 1) % m];
        let da = a1 - a0;
        let db = (b1 - b0) * zs; // arête mise à l'échelle verticale
        let len = (da * da + db * db).sqrt().max(1e-6);
        let n = nmap(db / len, -da / len, 0.0); // normale sortante (profil CCW)
        mb.quad(
            map(a0, b0, t0),
            map(a1, b1, t0),
            map(a1, b1, t1),
            map(a0, b0, t1),
            n,
            col,
        );
    }
    // faces d'extrémité : éventail du profil en croix (étoilé vu du centre)
    for (t, nt) in [(t0, -1.0f32), (t1, 1.0f32)] {
        let n = nmap(0.0, 0.0, nt);
        let cc = map(0.0, 0.0, t);
        for i in 0..m {
            let (a0, b0) = cross[i];
            let (a1, b1) = cross[(i + 1) % m];
            mb.tri(cc, map(a0, b0, t), map(a1, b1, t), n, col);
        }
    }
    // butée d'arrêt : petit cylindre à l'extrémité +grande de la tige
    if stop {
        // extrémité basse pour 180/270 (cohérent avec rot_map)
        let te = if matches!(norm_rot(p.rot), 180 | 270) { t0 } else { t1 };
        let (sx, sy) = if horizontal { (te, cp) } else { (cp, te) };
        add_cylinder(mb, sx, sy, 0.5, 0.5, z0, z0 + 0.75, col);
    }
}

/// Bague à collerettes 3713 en GPU : tube de révolution — surface
/// extérieure étagée (collerettes ⌀ 0,9 aux bouts, chanfreins, corps
/// ⌀ 0,7), surface intérieure du trou traversant ⌀ 0,6 (normales vers
/// l'axe) et couronnes d'extrémité. Miroir de draw_bc_3d. L'axe suit la
/// rotation (1x1 : piece_dims ne bascule pas, on déduit de rot).
fn add_bc(mb: &mut MeshBuilder, p: &Placement, z0: f32, col: [f32; 3]) {
    let r_max = 0.45f32;
    let zs = 1.0 / LAYER_IN_STUDS;
    let cz = z0 + r_max * zs; // la bague repose sur z0
    let horizontal = matches!(norm_rot(p.rot), 0 | 180);
    let (cp, t0, t1) = if horizontal {
        (p.y as f32 + 0.5, p.x as f32, p.x as f32 + 1.0)
    } else {
        (p.x as f32 + 0.5, p.y as f32, p.y as f32 + 1.0)
    };
    let map = |a: f32, b: f32, t: f32| -> [f32; 3] {
        if horizontal {
            [t, cp + a, cz + b * zs]
        } else {
            [cp + a, t, cz + b * zs]
        }
    };
    let nmap = |na: f32, nb: f32, nt: f32| -> [f32; 3] {
        if horizontal {
            [nt, na, nb]
        } else {
            [na, nt, nb]
        }
    };
    const N: usize = 16;
    let tau = std::f32::consts::TAU;
    let t_of = |f: f32| t0 + (t1 - t0) * f;
    // surface extérieure étagée (normales radiales sortantes)
    for w in BC_PROFIL.windows(2) {
        let (f0, r0) = w[0];
        let (f1, r1) = w[1];
        let (ta, tb) = (t_of(f0), t_of(f1));
        for i in 0..N {
            let a0 = i as f32 / N as f32 * tau;
            let a1 = (i + 1) as f32 / N as f32 * tau;
            let am = (a0 + a1) / 2.0;
            let n = nmap(am.cos(), am.sin(), 0.0);
            mb.quad(
                map(r0 * a0.cos(), r0 * a0.sin(), ta),
                map(r0 * a1.cos(), r0 * a1.sin(), ta),
                map(r1 * a1.cos(), r1 * a1.sin(), tb),
                map(r1 * a0.cos(), r1 * a0.sin(), tb),
                n,
                col,
            );
        }
    }
    // surface intérieure du trou traversant (normales vers l'axe)
    let col_in = mul_col(col, 0.85);
    for i in 0..N {
        let a0 = i as f32 / N as f32 * tau;
        let a1 = (i + 1) as f32 / N as f32 * tau;
        let am = (a0 + a1) / 2.0;
        let n = nmap(-am.cos(), -am.sin(), 0.0);
        mb.quad(
            map(BC_TROU_R * a0.cos(), BC_TROU_R * a0.sin(), t0),
            map(BC_TROU_R * a1.cos(), BC_TROU_R * a1.sin(), t0),
            map(BC_TROU_R * a1.cos(), BC_TROU_R * a1.sin(), t1),
            map(BC_TROU_R * a0.cos(), BC_TROU_R * a0.sin(), t1),
            n,
            col_in,
        );
    }
    // couronnes d'extrémité (anneaux entre le trou et la collerette)
    for (t, nt) in [(t0, -1.0f32), (t1, 1.0f32)] {
        let n = nmap(0.0, 0.0, nt);
        for i in 0..N {
            let a0 = i as f32 / N as f32 * tau;
            let a1 = (i + 1) as f32 / N as f32 * tau;
            mb.quad(
                map(BC_TROU_R * a0.cos(), BC_TROU_R * a0.sin(), t),
                map(BC_TROU_R * a1.cos(), BC_TROU_R * a1.sin(), t),
                map(r_max * a1.cos(), r_max * a1.sin(), t),
                map(r_max * a0.cos(), r_max * a0.sin(), t),
                n,
                col,
            );
        }
    }
}

/// Barre Technic redessinée comme la brique réelle : vrais trous traversants
/// sur les grandes faces ±x locales (face triangulée autour de chaque
/// ouverture + tube interne visible à travers) et tenons creux sur le dessus.
/// Géométrie locale identique à draw_technic_3d (mapping slope_map).
fn add_technic(mb: &mut MeshBuilder, p: &Placement, wl: i32, hl: i32, z0: f32, z1: f32, col: [f32; 3]) {
    let wlf = wl as f32;
    let hlf = hl as f32;
    let prot = p.rot;
    let map_pt = |lx: f32, ly: f32, z: f32| -> [f32; 3] {
        let (bx, by) = slope_map(p.x, p.y, prot, wl, hl, lx, ly);
        [bx, by, z]
    };
    let map_n = |nx: f32, ny: f32, nz: f32| -> [f32; 3] {
        let (rx, ry) = rot_normal(prot, nx, ny);
        [rx, ry, nz]
    };
    let zc = (z0 + z1) / 2.0;
    let r = 0.3 * wlf.min(hlf); // trou Technic : ⌀ 4,8 mm = 0,6 stud
    // rayon vertical en couches : 1 couche = 1,2 stud → rz = r / 1,2 pour que
    // le trou soit physiquement circulaire (⌀ 4,8 mm dans les deux axes)
    let rz = r / LAYER_IN_STUDS;
    let holes = piece_def(&p.piece_type)
        .map(|d| hole_positions(&d))
        .unwrap_or_default();
    let tau = std::f32::consts::TAU;
    const NR: usize = 24; // segments des cercles de trou

    // ----- faces pleines : dessus, dessous, extrémités ±y -----
    mb.quad(
        map_pt(0.0, 0.0, z1),
        map_pt(wlf, 0.0, z1),
        map_pt(wlf, hlf, z1),
        map_pt(0.0, hlf, z1),
        map_n(0.0, 0.0, 1.0),
        col,
    );
    mb.quad(
        map_pt(0.0, 0.0, z0),
        map_pt(wlf, 0.0, z0),
        map_pt(wlf, hlf, z0),
        map_pt(0.0, hlf, z0),
        map_n(0.0, 0.0, -1.0),
        col,
    );
    mb.quad(
        map_pt(0.0, 0.0, z0),
        map_pt(wlf, 0.0, z0),
        map_pt(wlf, 0.0, z1),
        map_pt(0.0, 0.0, z1),
        map_n(0.0, -1.0, 0.0),
        col,
    );
    mb.quad(
        map_pt(0.0, hlf, z0),
        map_pt(wlf, hlf, z0),
        map_pt(wlf, hlf, z1),
        map_pt(0.0, hlf, z1),
        map_n(0.0, 1.0, 0.0),
        col,
    );

    // ----- grandes faces lx=0 et lx=wlf, trouées -----
    for (nx, lx) in [(-1.0_f32, 0.0_f32), (1.0_f32, wlf)] {
        let n = map_n(nx, 0.0, 0.0);
        // bandes pleines entre les tranches de trou (pleine hauteur)
        let mut edges: Vec<f32> = vec![0.0];
        for &hy in &holes {
            edges.push(hy - r);
            edges.push(hy + r);
        }
        edges.push(hlf);
        for i in 0..holes.len() + 1 {
            let lo = edges[2 * i];
            let hi = edges[2 * i + 1];
            if hi - lo > 0.001 {
                mb.quad(
                    map_pt(lx, lo, z0),
                    map_pt(lx, hi, z0),
                    map_pt(lx, hi, z1),
                    map_pt(lx, lo, z1),
                    n,
                    col,
                );
            }
        }
        // autour de chaque trou : anneau du cercle projeté radialement sur le
        // bord de sa tranche [hy-r, hy+r] × [z0, z1]
        for &hy in &holes {
            let (ly0, ly1) = (hy - r, hy + r);
            let mut ring: Vec<[f32; 2]> = Vec::with_capacity(NR);
            let mut bnd: Vec<[f32; 2]> = Vec::with_capacity(NR);
            for i in 0..NR {
                let t = i as f32 / NR as f32 * tau;
                let (dy, dz) = (t.cos(), t.sin());
                // direction radiale mise à l'échelle : (r·dy en studs, rz·dz en couches)
                let (ey, ez) = (r * dy, rz * dz);
                ring.push([hy + ey, zc + ez]);
                let mut tbest = f32::INFINITY;
                if ey > 1e-6 {
                    tbest = tbest.min((ly1 - hy) / ey);
                }
                if ey < -1e-6 {
                    tbest = tbest.min((ly0 - hy) / ey);
                }
                if ez > 1e-6 {
                    tbest = tbest.min((z1 - zc) / ez);
                }
                if ez < -1e-6 {
                    tbest = tbest.min((z0 - zc) / ez);
                }
                bnd.push([hy + tbest * ey, zc + tbest * ez]);
            }
            for i in 0..NR {
                let j = (i + 1) % NR;
                mb.quad(
                    map_pt(lx, ring[i][0], ring[i][1]),
                    map_pt(lx, ring[j][0], ring[j][1]),
                    map_pt(lx, bnd[j][0], bnd[j][1]),
                    map_pt(lx, bnd[i][0], bnd[i][1]),
                    n,
                    col,
                );
            }
        }
    }

    // ----- tubes internes des trous (axe local x, paroi entrante) -----
    // paroi assombrie : simule l'ombre portée à l'intérieur du trou
    let col_tube = [col[0] * 0.45, col[1] * 0.45, col[2] * 0.45];
    for &hy in &holes {
        for i in 0..NR {
            let t0 = i as f32 / NR as f32 * tau;
            let t1 = (i + 1) as f32 / NR as f32 * tau;
            let tm = (t0 + t1) / 2.0;
            // normale entrante de l'ellipse : ∝ (cos t / r, sin t / rz) en (y, z),
            // soit (cos t, sin t · r/rz) après mise à l'échelle par r
            let n_in = map_n(0.0, -tm.cos(), -tm.sin() * LAYER_IN_STUDS);
            mb.quad(
                map_pt(0.0, hy + r * t0.cos(), zc + rz * t0.sin()),
                map_pt(0.0, hy + r * t1.cos(), zc + rz * t1.sin()),
                map_pt(wlf, hy + r * t1.cos(), zc + rz * t1.sin()),
                map_pt(wlf, hy + r * t0.cos(), zc + rz * t0.sin()),
                n_in,
                col_tube,
            );
        }
    }

    // ----- tenons creux sur le dessus -----
    let rs = STUD_RADIUS_STUDS;
    let ri = rs * 0.5;
    let zs = z1 + STUD_HEIGHT_LAYERS;
    let dark = [col[0] * 0.22, col[1] * 0.22, col[2] * 0.22];
    for sx in 0..wl {
        for sy in 0..hl {
            let (cx, cy) = slope_map(p.x, p.y, prot, wl, hl, sx as f32 + 0.5, sy as f32 + 0.5);
            add_hollow_stud(mb, cx, cy, z1, zs, rs, ri, col, dark);
        }
    }
}

/// Pin à friction (Kind::Pin) en GPU : surface de révolution du profil autour
/// de l'axe horizontal (y local) à mi-hauteur de couche (axe des trous
/// Technic). Les quads et triangles sont émis dans les DEUX enroulements :
/// avec le backface culling actif, exactement un des deux est dessiné —
/// robustesse garantie quel que soit le sens de winding.
fn add_pin(mb: &mut MeshBuilder, p: &Placement, wl: i32, hl: i32, z0: f32, col: [f32; 3]) {
    if is_axle_pin(&p.piece_type) {
        add_pin_axe(mb, p, wl, hl, z0, col);
        return;
    }
    let len = hl as f32;
    // axe sur le bord local x=0 (même convention que draw_pin_3d) : alignable
    // sur les trous Technic, qui sont entre les tenons (positions entières)
    let lxc = 0.0;
    let zc = z0 + 0.5;
    let prot = p.rot;
    let map_pt = |lx: f32, ly: f32, z: f32| -> [f32; 3] {
        let (bx, by) = slope_map(p.x, p.y, prot, wl, hl, lx, ly);
        [bx, by, z]
    };
    let map_n = |nx: f32, ny: f32, nz: f32| -> [f32; 3] {
        let (rx, ry) = rot_normal(prot, nx, ny);
        [rx, ry, nz]
    };
    let surf = |t: f32, r: f32, th: f32| -> [f32; 3] {
        map_pt(lxc + r * th.cos(), t, zc + (r / LAYER_IN_STUDS) * th.sin())
    };
    const N: usize = 16;
    let tau = std::f32::consts::TAU;
    let connecteur = is_connecteur(&p.piece_type);
    let prof = pin_profile_of(&p.piece_type, len);
    for win in prof.windows(2) {
        let (t1, r1) = win[0];
        let (t2, r2) = win[1];
        let dr = (r2 - r1) / (t2 - t1).max(1e-6);
        for i in 0..N {
            let th0 = i as f32 / N as f32 * tau;
            let th1 = (i + 1) as f32 / N as f32 * tau;
            let thm = (th0 + th1) / 2.0;
            let nx = thm.cos();
            let ny = -dr;
            let nz = thm.sin() / LAYER_IN_STUDS;
            let nl = (nx * nx + ny * ny + nz * nz).sqrt().max(1e-6);
            let n = map_n(nx / nl, ny / nl, nz / nl);
            let q = [
                surf(t1, r1, th0),
                surf(t1, r1, th1),
                surf(t2, r2, th1),
                surf(t2, r2, th0),
            ];
            mb.quad(q[0], q[1], q[2], q[3], n, col);
            mb.quad(q[3], q[2], q[1], q[0], n, col); // enroulement inverse
        }
    }
    // calottes : disque arrière de la tête et disque de bout (éventails) ;
    // pour un connecteur double embout, les deux embouts ont le rayon de
    // lèvre et sont creux : anneau (alésage..lèvre) + disque sombre de
    // l'alésage dans le même plan (régions complémentaires, pas de z-fight)
    let caps: Vec<(f32, f32, f32)> = if connecteur {
        let r_bout = prof.first().map(|(_, r)| *r).unwrap_or(0.315);
        vec![(0.0, r_bout, -1.0), (len, r_bout, 1.0)]
    } else {
        vec![(0.0, PIN_HEAD_R, -1.0), (len, PIN_TIP_R, 1.0)]
    };
    for (t, r, ny) in caps {
        let n = map_n(0.0, ny, 0.0);
        let c3 = map_pt(lxc, t, zc);
        for i in 0..N {
            let th0 = i as f32 / N as f32 * tau;
            let th1 = (i + 1) as f32 / N as f32 * tau;
            if connecteur {
                let a0 = surf(t, PIN_BORE_R, th0);
                let a1 = surf(t, PIN_BORE_R, th1);
                let b0 = surf(t, r, th0);
                let b1 = surf(t, r, th1);
                // anneau de la face d'embout
                mb.quad(a0, a1, b1, b0, n, col);
                mb.quad(b0, b1, a1, a0, n, col); // enroulement inverse
                // alésage : disque sombre
                let dark = [col[0] * 0.15, col[1] * 0.15, col[2] * 0.15];
                mb.tri(c3, a0, a1, n, dark);
                mb.tri(c3, a1, a0, n, dark); // enroulement inverse
            } else {
                let a = surf(t, r, th0);
                let b = surf(t, r, th1);
                mb.tri(c3, a, b, n, col);
                mb.tri(c3, b, a, n, col); // enroulement inverse
            }
        }
    }
}

/// Pin axe 3749 en GPU : moitié axe cruciforme (prisme de section
/// axle_cross) + collerette et tige lisse (révolution) + trou borgne
/// (anneau + disque sombre à l'embout, comme le connecteur). Mêmes volumes
/// que draw_pin_axe_3d ; les deux enroulements sont émis (culling GPU).
fn add_pin_axe(mb: &mut MeshBuilder, p: &Placement, wl: i32, hl: i32, z0: f32, col: [f32; 3]) {
    let len = hl as f32;
    let half = len / 2.0;
    let lxc = 0.0;
    let zc = z0 + 0.5;
    let prot = p.rot;
    let map_pt = |lx: f32, ly: f32, z: f32| -> [f32; 3] {
        let (bx, by) = slope_map(p.x, p.y, prot, wl, hl, lx, ly);
        [bx, by, z]
    };
    let map_n = |nx: f32, ny: f32, nz: f32| -> [f32; 3] {
        let (rx, ry) = rot_normal(prot, nx, ny);
        [rx, ry, nz]
    };
    let surf = |t: f32, r: f32, th: f32| -> [f32; 3] {
        map_pt(lxc + r * th.cos(), t, zc + (r / LAYER_IN_STUDS) * th.sin())
    };
    let cpoint = |px: f32, py: f32, t: f32| -> [f32; 3] {
        map_pt(lxc + px, t, zc + py / LAYER_IN_STUDS)
    };
    const N: usize = 16;
    let tau = std::f32::consts::TAU;
    let dark = [col[0] * 0.15, col[1] * 0.15, col[2] * 0.15];
    // ----- moitié axe cruciforme -----
    let cross = axle_cross(PIN_AXLE_WA, PIN_AXLE_LA);
    let nc = cross.len();
    for i in 0..nc {
        let (ax, ay) = cross[i];
        let (bx, by) = cross[(i + 1) % nc];
        let (ex, ey) = (bx - ax, (by - ay) / LAYER_IN_STUDS);
        let (mx, my) = ((ax + bx) / 2.0, (ay + by) / 2.0 / LAYER_IN_STUDS);
        let (mut nx, mut nz) = (ey, -ex);
        if nx * mx + nz * my < 0.0 {
            nx = -nx;
            nz = -nz;
        }
        let nl = (nx * nx + nz * nz).sqrt().max(1e-6);
        let n = map_n(nx / nl, 0.0, nz / nl);
        let q = [
            cpoint(ax, ay, 0.0),
            cpoint(bx, by, 0.0),
            cpoint(bx, by, half),
            cpoint(ax, ay, half),
        ];
        mb.quad(q[0], q[1], q[2], q[3], n, col);
        mb.quad(q[3], q[2], q[1], q[0], n, col); // enroulement inverse
    }
    // calotte de bout de l'axe (croix pleine, éventail depuis le centre)
    {
        let n = map_n(0.0, -1.0, 0.0);
        let c3 = map_pt(lxc, 0.0, zc);
        for i in 0..nc {
            let (ax, ay) = cross[i];
            let (bx, by) = cross[(i + 1) % nc];
            let a = cpoint(ax, ay, 0.0);
            let b = cpoint(bx, by, 0.0);
            mb.tri(c3, a, b, n, col);
            mb.tri(c3, b, a, n, col); // enroulement inverse
        }
    }
    // ----- collerette + tige lisse : révolution -----
    let prof = pin_profile_axle(len);
    for win in prof.windows(2) {
        let (t1, r1) = win[0];
        let (t2, r2) = win[1];
        let dr = (r2 - r1) / (t2 - t1).max(1e-6);
        for i in 0..N {
            let th0 = i as f32 / N as f32 * tau;
            let th1 = (i + 1) as f32 / N as f32 * tau;
            let thm = (th0 + th1) / 2.0;
            let nx = thm.cos();
            let ny = -dr;
            let nz = thm.sin() / LAYER_IN_STUDS;
            let nl = (nx * nx + ny * ny + nz * nz).sqrt().max(1e-6);
            let n = map_n(nx / nl, ny / nl, nz / nl);
            let q = [
                surf(t1, r1, th0),
                surf(t1, r1, th1),
                surf(t2, r2, th1),
                surf(t2, r2, th0),
            ];
            mb.quad(q[0], q[1], q[2], q[3], n, col);
            mb.quad(q[3], q[2], q[1], q[0], n, col); // enroulement inverse
        }
    }
    // calotte arrière de la collerette (disque r = PIN_HEAD_R, normale −y)
    {
        let n = map_n(0.0, -1.0, 0.0);
        let c3 = map_pt(lxc, half, zc);
        for i in 0..N {
            let th0 = i as f32 / N as f32 * tau;
            let th1 = (i + 1) as f32 / N as f32 * tau;
            let a = surf(half, PIN_HEAD_R, th0);
            let b = surf(half, PIN_HEAD_R, th1);
            mb.tri(c3, a, b, n, col);
            mb.tri(c3, b, a, n, col);
        }
    }
    // calotte de bout de la tige : anneau (alésage..tige) + disque sombre
    // de l'alésage dans le même plan (régions complémentaires)
    {
        let n = map_n(0.0, 1.0, 0.0);
        let c3 = map_pt(lxc, len, zc);
        for i in 0..N {
            let th0 = i as f32 / N as f32 * tau;
            let th1 = (i + 1) as f32 / N as f32 * tau;
            let a0 = surf(len, PIN_AXLE_BORE_R, th0);
            let a1 = surf(len, PIN_AXLE_BORE_R, th1);
            let b0 = surf(len, PIN_AXLE_SHAFT_R, th0);
            let b1 = surf(len, PIN_AXLE_SHAFT_R, th1);
            mb.quad(a0, a1, b1, b0, n, col);
            mb.quad(b0, b1, a1, a0, n, col); // enroulement inverse
            mb.tri(c3, a0, a1, n, dark);
            mb.tri(c3, a1, a0, n, dark); // enroulement inverse
        }
    }
}

/// Crémaillière (Kind::Rack) en GPU : barre + dents inclinées sur le dessus
/// (même géométrie que draw_rack_3d ; enroulement des quads calqué sur
/// add_box pour rester cohérent avec front_face CW).
fn add_rack(mb: &mut MeshBuilder, p: &Placement, wl: i32, hl: i32, z0: f32, z1: f32, col: [f32; 3]) {
    let wlf = wl as f32;
    let hlf = hl as f32;
    let prot = p.rot;
    let map_pt = |lx: f32, ly: f32, z: f32| -> [f32; 3] {
        let (bx, by) = slope_map(p.x, p.y, prot, wl, hl, lx, ly);
        [bx, by, z]
    };
    let map_n = |nx: f32, ny: f32, nz: f32| -> [f32; 3] {
        let (rx, ry) = rot_normal(prot, nx, ny);
        [rx, ry, nz]
    };
    // barre : 6 faces
    mb.quad(map_pt(0.0, 0.0, z1), map_pt(wlf, 0.0, z1), map_pt(wlf, hlf, z1), map_pt(0.0, hlf, z1), map_n(0.0, 0.0, 1.0), col);
    mb.quad(map_pt(0.0, 0.0, z0), map_pt(wlf, 0.0, z0), map_pt(wlf, hlf, z0), map_pt(0.0, hlf, z0), map_n(0.0, 0.0, -1.0), col);
    mb.quad(map_pt(wlf, 0.0, z0), map_pt(wlf, hlf, z0), map_pt(wlf, hlf, z1), map_pt(wlf, 0.0, z1), map_n(1.0, 0.0, 0.0), col);
    mb.quad(map_pt(0.0, 0.0, z0), map_pt(0.0, hlf, z0), map_pt(0.0, hlf, z1), map_pt(0.0, 0.0, z1), map_n(-1.0, 0.0, 0.0), col);
    mb.quad(map_pt(0.0, hlf, z0), map_pt(wlf, hlf, z0), map_pt(wlf, hlf, z1), map_pt(0.0, hlf, z1), map_n(0.0, 1.0, 0.0), col);
    mb.quad(map_pt(0.0, 0.0, z0), map_pt(wlf, 0.0, z0), map_pt(wlf, 0.0, z1), map_pt(0.0, 0.0, z1), map_n(0.0, -1.0, 0.0), col);
    // dents : prisme au profil paraléllogramme incliné vers +y local
    let (t, h, lean) = (RACK_TOOTH_T, RACK_TOOTH_H, RACK_TOOTH_LEAN);
    let nl = (h * h + lean * lean).sqrt();
    let (nfy, nfz) = (-h / nl, lean / nl); // face avant (vers −y, inclinée haut)
    let (nby, nbz) = (h / nl, -lean / nl); // face arrière (vers +y, inclinée bas)
    for y in rack_teeth(hlf) {
        let (ya, yb, yc, yd) = (y, y + t, y + lean, y + t + lean);
        let (zt, zb) = (z1 + h, z1);
        mb.quad(map_pt(0.0, ya, zb), map_pt(wlf, ya, zb), map_pt(wlf, yc, zt), map_pt(0.0, yc, zt), map_n(0.0, nfy, nfz), col);
        mb.quad(map_pt(0.0, yb, zb), map_pt(wlf, yb, zb), map_pt(wlf, yd, zt), map_pt(0.0, yd, zt), map_n(0.0, nby, nbz), col);
        mb.quad(map_pt(0.0, yc, zt), map_pt(wlf, yc, zt), map_pt(wlf, yd, zt), map_pt(0.0, yd, zt), map_n(0.0, 0.0, 1.0), col);
        mb.quad(map_pt(0.0, ya, zb), map_pt(0.0, yb, zb), map_pt(0.0, yd, zt), map_pt(0.0, yc, zt), map_n(-1.0, 0.0, 0.0), col);
        mb.quad(map_pt(wlf, ya, zb), map_pt(wlf, yb, zb), map_pt(wlf, yd, zt), map_pt(wlf, yc, zt), map_n(1.0, 0.0, 0.0), col);
    }
}

/// Maillage complet de la scène (plateau + modèle), en coordonnées plateau :
/// x/y en studs, z en hauteurs de brique (comme la vue painter).
/// Maillage de la scène en DEUX tampons : (opaque, transparent). Les pièces
/// dont la couleur a un alpha < 1 (« Transparente ») vont dans le second,
/// dessiné en seconde passe avec blending (voir paint).
pub fn build_mesh(model: &[Placement]) -> (Vec<f32>, Vec<f32>) {
    let mut mb = MeshBuilder::new();
    let mut mbt = MeshBuilder::new();
    // plateau au sol
    let g = rgb(BL_LBG);
    mb.quad(
        [0.0, 0.0, 0.0],
        [GRID_W as f32, 0.0, 0.0],
        [GRID_W as f32, GRID_H as f32, 0.0],
        [0.0, GRID_H as f32, 0.0],
        [0.0, 0.0, 1.0],
        g,
    );
    for p in model {
        let (w, h, kind) = piece_dims(&p.piece_type, p.rot);
        let smooth = piece_smooth(&p.piece_type);
        let bh = piece_height_of(&p.piece_type);
        let z0 = p.z0();
        let z1 = z0 + bh;
        let col = rgb(color_hex(&p.color));
        // pièces transparentes -> second tampon (passe blending dédiée)
        let mut mb: &mut MeshBuilder = if color_alpha(&p.color) < 0.99 {
            &mut mbt
        } else {
            &mut mb
        };
        let (x, y) = (p.x as f32, p.y as f32);
        let (wf, hf) = (w as f32, h as f32);
        if is_plaque_bisautee(&p.piece_type) {
            // plaque biseautée 2450 : prisme pentagonal + 6 tenons
            if let Some(d) = piece_def(&p.piece_type) {
                add_pb(&mut mb, p, d.w, d.h, z0, z1, col);
            }
            continue;
        }
        if is_plaque_jumper(&p.piece_type) {
            // plaque jumper 15573 : boîte + un tenon central creux
            // (trou simulé par un disque sombre sur le dessus du tenon)
            add_box(&mut mb, x, y, z0, wf, hf, z1, col);
            let (bx, by) = slope_map(p.x, p.y, p.rot, 1, 2, PJ_TENON.0, PJ_TENON.1);
            add_stud(&mut mb, bx, by, z1, col);
            let dark = [col[0] * 0.12, col[1] * 0.12, col[2] * 0.12];
            let zt = z1 + STUD_HEIGHT_LAYERS + 0.002;
            let n = STUD_SEGMENTS;
            let tau = std::f32::consts::TAU;
            let c3 = [bx, by, zt];
            for i in 0..n {
                let t0 = i as f32 / n as f32 * tau;
                let t1 = (i + 1) as f32 / n as f32 * tau;
                let a = [bx + PJ_TROU_R * t0.cos(), by + PJ_TROU_R * t0.sin(), zt];
                let b = [bx + PJ_TROU_R * t1.cos(), by + PJ_TROU_R * t1.sin(), zt];
                mb.tri(c3, a, b, [0.0, 0.0, 1.0], dark);
                mb.tri(c3, b, a, [0.0, 0.0, 1.0], dark); // enroulement inverse
            }
            continue;
        }
        if is_plaque_clip(&p.piece_type) {
            // plaque clip 4085b : boîte 1x1 + tenon central + clip en U
            // découpé en tranches verticales (col, épaules, bras ; la
            // fente à fond arrondi reste vide entre les bras)
            add_box(&mut mb, x, y, z0, wf, hf, z1, col);
            let (sx, sy) = slope_map(p.x, p.y, p.rot, 1, 1, 0.5, 0.5);
            add_stud(&mut mb, sx, sy, z1, col);
            for (lx0, ly0, lx1, ly1) in pc_tranches(24) {
                let (ax, ay) = slope_map(p.x, p.y, p.rot, 1, 1, lx0, ly0);
                let (bx, by) = slope_map(p.x, p.y, p.rot, 1, 1, lx1, ly1);
                add_box(
                    &mut mb,
                    ax.min(bx),
                    ay.min(by),
                    z0,
                    (bx - ax).abs(),
                    (by - ay).abs(),
                    z1,
                    col,
                );
            }
            continue;
        }
        if is_plaque_technic(&p.piece_type) {
            // plaque Technic 32001 : plaque 2x6 découpée en tranches le
            // long de y, coupées autour des 5 trous verticaux
            // traversants ⌀ 4,8 mm (vrais vides traversants, z-buffer
            // GPU) + 12 tenons aux centres des cases
            let d = piece_def(&p.piece_type).expect("pièce inconnue");
            let (wlf, hlf) = (d.w as f32, d.h as f32);
            let r_trou = PT_TROU_R;
            let add_local = |mb: &mut MeshBuilder, lx0: f32, ly0: f32, lx1: f32, ly1: f32| {
                let (ax, ay) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx0, ly0);
                let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx1, ly1);
                add_box(
                    mb,
                    ax.min(bx),
                    ay.min(by),
                    z0,
                    (bx - ax).abs(),
                    (by - ay).abs(),
                    z1,
                    col,
                );
            };
            // les trous sont distants d'1 stud : une tranche n'en coupe qu'un
            const N: i32 = 60;
            for i in 0..N {
                let ya = hlf * i as f32 / N as f32;
                let yb = hlf * (i + 1) as f32 / N as f32;
                let ym = (ya + yb) / 2.0;
                let k = ym.round();
                let dy = ym - k;
                if k >= 1.0 && k <= hlf - 1.0 && dy.abs() < r_trou {
                    let dx = (r_trou * r_trou - dy * dy).sqrt();
                    let xc = wlf / 2.0;
                    if xc - dx > 1e-4 {
                        add_local(&mut mb, 0.0, ya, xc - dx, yb);
                    }
                    if wlf - (xc + dx) > 1e-4 {
                        add_local(&mut mb, xc + dx, ya, wlf, yb);
                    }
                } else {
                    add_local(&mut mb, 0.0, ya, wlf, yb);
                }
            }
            if !smooth {
                for sx in 0..d.w {
                    for sy in 0..d.h {
                        let (bx, by) = slope_map(
                            p.x,
                            p.y,
                            p.rot,
                            d.w,
                            d.h,
                            sx as f32 + 0.5,
                            sy as f32 + 0.5,
                        );
                        add_stud(&mut mb, bx, by, z1, col);
                    }
                }
            }
            continue;
        }
        match kind {
            Kind::Round | Kind::RoundPlate => {
                let cx = x + wf / 2.0;
                let cy = y + hf / 2.0;
                let ra = wf / 2.0;
                let rb = hf / 2.0;
                add_cylinder(&mut mb, cx, cy, ra, rb, z0, z1, col);
                if is_tire(&p.piece_type) {
                    // pneu : disque sombre central sur le dessus (trou simulé)
                    let dark = [col[0] * 0.22, col[1] * 0.22, col[2] * 0.22];
                    let hc = [cx, cy, z1 + 0.002];
                    const NH: usize = 20;
                    let tau = std::f32::consts::TAU;
                    for i in 0..NH {
                        let t0 = i as f32 / NH as f32 * tau;
                        let t1 = (i + 1) as f32 / NH as f32 * tau;
                        mb.tri(
                            hc,
                            [cx + ra * 0.55 * t0.cos(), cy + rb * 0.55 * t0.sin(), z1 + 0.002],
                            [cx + ra * 0.55 * t1.cos(), cy + rb * 0.55 * t1.sin(), z1 + 0.002],
                            [0.0, 0.0, 1.0],
                            dark,
                        );
                    }
                }
                if !smooth {
                    // tenons sur le dessus (même règle que le painter :
                    // seuil adapté, le rond 2x2 porte 4 tenons)
                    let mut any = false;
                    let seuil = seuil_tenons_rond(wf, hf);
                    for sx in 0..w {
                        for sy in 0..h {
                            let lx = sx as f32 + 0.5;
                            let ly = sy as f32 + 0.5;
                            let ex = (lx - wf / 2.0) / ra;
                            let ey = (ly - hf / 2.0) / rb;
                            if ex * ex + ey * ey <= seuil {
                                add_stud(&mut mb, x + lx, y + ly, z1, col);
                                any = true;
                            }
                        }
                    }
                    if !any {
                        add_stud(&mut mb, cx, cy, z1, col);
                    }
                }
            }
            Kind::Slope | Kind::SlopeInv => {
                if is_pente_double(&p.piece_type) {
                    // pente double 3300 : dalle + toit en pignon (pas de tenons)
                    if let Some(d) = piece_def(&p.piece_type) {
                        add_pdouble(&mut mb, p, d.w, d.h, z0, col);
                    }
                } else if let Some(d) = piece_def(&p.piece_type) {
                    add_slope(
                        &mut mb,
                        p,
                        d.w,
                        d.h,
                        z0,
                        z1,
                        col,
                        kind == Kind::SlopeInv,
                        slope_corner_applicable(&p.piece_type, d.w as f32, d.h as f32),
                    );
                }
            }
            Kind::Technic => {
                if let Some(d) = piece_def(&p.piece_type) {
                    add_technic(&mut mb, p, d.w, d.h, z0, z1, col);
                }
            }
            Kind::Rack => {
                if let Some(d) = piece_def(&p.piece_type) {
                    add_rack(&mut mb, p, d.w, d.h, z0, z1, col);
                }
            }
            Kind::Pin => {
                if let Some(d) = piece_def(&p.piece_type) {
                    add_pin(&mut mb, p, d.w, d.h, z0, col);
                }
            }
            Kind::Gear => {
                add_gear(&mut mb, p, w, z0, z1, col, smooth);
            }
            Kind::Axle => {
                if is_bague_collerettes(&p.piece_type) {
                    add_bc(&mut mb, p, z0, col);
                } else if is_connecteur_3651(&p.piece_type) {
                    if let Some(d) = piece_def(&p.piece_type) {
                        add_c3651(&mut mb, p, d.w, d.h, z0, col);
                    }
                } else {
                    add_axle(&mut mb, p, z0, col);
                }
            }
            Kind::Headlight => {
                // phare : boîte + trou traversant simulé par un disque sombre sur
                // les faces ±y (miroir de draw_headlight_3d) — pas de tenon,
                // comme les autres vues
                add_box(&mut mb, x, y, z0, wf, hf, z1, col);
                let dark = [col[0] * 0.22, col[1] * 0.22, col[2] * 0.22];
                let r = 0.2 * wf.min(hf);
                let rz = r / LAYER_IN_STUDS; // cercle physiquement rond (z en couches)
                let zc = (z0 + z1) / 2.0;
                let cxh = x + wf / 2.0;
                const NH: usize = 20;
                let tau = std::f32::consts::TAU;
                for (fy, ny) in [(y, -1.0f32), (y + hf, 1.0f32)] {
                    let off = if ny > 0.0 { 0.002 } else { -0.002 };
                    let cc = [cxh, fy + off, zc];
                    for i in 0..NH {
                        let t0 = i as f32 / NH as f32 * tau;
                        let t1 = (i + 1) as f32 / NH as f32 * tau;
                        mb.tri(
                            cc,
                            [cxh + r * t0.cos(), fy + off, zc + rz * t0.sin()],
                            [cxh + r * t1.cos(), fy + off, zc + rz * t1.sin()],
                            [0.0, ny, 0.0],
                            dark,
                        );
                    }
                }
            }
            Kind::Arch | Kind::ArchTall => {
                // VRAI tunnel traversant selon x local : tranches verticales
                // le long de y local, chacune du profil de l'arc jusqu'au
                // dessus — le passage reste libre (plus de décalque sombre)
                let d = piece_def(&p.piece_type).expect("pièce inconnue");
                let (wlf, hlf) = (d.w as f32, d.h as f32);
                let bh = z1 - z0;
                let rx = ((hlf - 2.0) / 2.0).max(0.3);
                let rz = (rx / LAYER_IN_STUDS).min(bh * 0.75);
                let hauteur_arc = |ly: f32| -> f32 {
                    let t = (ly - hlf / 2.0) / rx;
                    if t.abs() >= 1.0 {
                        0.0
                    } else {
                        rz * (1.0 - t * t).sqrt()
                    }
                };
                // boîte locale -> monde (rot multiple de 90° : reste alignée)
                let add_local = |mb: &mut MeshBuilder, lx0: f32, ly0: f32, lx1: f32, ly1: f32,
                                 za: f32, zb: f32| {
                    let (ax, ay) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx0, ly0);
                    let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx1, ly1);
                    add_box(
                        mb,
                        ax.min(bx),
                        ay.min(by),
                        za,
                        (bx - ax).abs(),
                        (by - ay).abs(),
                        zb,
                        col,
                    );
                };
                const N: i32 = 48;
                let y_g = hlf / 2.0 - rx;
                let y_d = hlf / 2.0 + rx;
                if y_g > 0.0 {
                    add_local(&mut mb, 0.0, 0.0, wlf, y_g, z0, z1);
                }
                for i in 0..N {
                    let ya = y_g + (y_d - y_g) * i as f32 / N as f32;
                    let yb = y_g + (y_d - y_g) * (i + 1) as f32 / N as f32;
                    let za = z0 + hauteur_arc((ya + yb) / 2.0);
                    if z1 - za > 1e-4 {
                        add_local(&mut mb, 0.0, ya, wlf, yb, za, z1);
                    }
                }
                if y_d < hlf {
                    add_local(&mut mb, 0.0, y_d, wlf, hlf, z0, z1);
                }
                if !smooth {
                    for sx in 0..d.w {
                        for sy in 0..d.h {
                            let (bx, by) = slope_map(
                                p.x,
                                p.y,
                                p.rot,
                                d.w,
                                d.h,
                                sx as f32 + 0.5,
                                sy as f32 + 0.5,
                            );
                            add_stud(&mut mb, bx, by, z1, col);
                        }
                    }
                }
            }
            Kind::PlateHole => {
                // plaque trouée 3176 : extrémité arrondie (demi-disque de
                // rayon w/2 en bout de y local) + trou VERTICAL ⌀4,8 mm
                // centré dans l'arrondi. Tranches le long de x coupées
                // autour du trou : vrai vide traversant (z-buffer GPU).
                let d = piece_def(&p.piece_type).expect("pièce inconnue");
                let (wlf, hlf) = (d.w as f32, d.h as f32);
                let r_arr = wlf / 2.0;
                let y_arr = hlf - r_arr;
                let r_trou = STUD_RADIUS_STUDS;
                let y_trou = hlf - r_arr / 2.0;
                let y_max = |x: f32| -> f32 {
                    let dx = x - wlf / 2.0;
                    y_arr + (r_arr * r_arr - dx * dx).max(0.0).sqrt()
                };
                let add_local = |mb: &mut MeshBuilder, lx0: f32, ly0: f32, lx1: f32, ly1: f32,
                                 za: f32, zb: f32| {
                    let (ax, ay) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx0, ly0);
                    let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx1, ly1);
                    add_box(
                        mb,
                        ax.min(bx),
                        ay.min(by),
                        za,
                        (bx - ax).abs(),
                        (by - ay).abs(),
                        zb,
                        col,
                    );
                };
                const N: i32 = 48;
                for i in 0..N {
                    let xa = wlf * i as f32 / N as f32;
                    let xb = wlf * (i + 1) as f32 / N as f32;
                    let xm = (xa + xb) / 2.0;
                    let ym = y_max(xm);
                    let dx = xm - wlf / 2.0;
                    if dx.abs() < r_trou {
                        let dy = (r_trou * r_trou - dx * dx).sqrt();
                        if y_trou - dy > 1e-4 {
                            add_local(&mut mb, xa, 0.0, xb, (y_trou - dy).min(ym), z0, z1);
                        }
                        if ym - (y_trou + dy) > 1e-4 {
                            add_local(&mut mb, xa, y_trou + dy, xb, ym, z0, z1);
                        }
                    } else if ym > 1e-4 {
                        add_local(&mut mb, xa, 0.0, xb, ym, z0, z1);
                    }
                }
                if !smooth {
                    for sx in 0..d.w {
                        for sy in 0..d.h {
                            let lx = sx as f32 + 0.5;
                            let ly = sy as f32 + 0.5;
                            if ly >= y_arr {
                                continue;
                            }
                            let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx, ly);
                            add_stud(&mut mb, bx, by, z1, col);
                        }
                    }
                }
            }
            Kind::Winch => {
                // treuil 73037 : cuvette (semelle + parois avec encoche
                // d'axe), supports avec tenons, tambour à axe longitudinal
                // (flasques + noyau) et manivelle (volant + poignée) qui
                // déborde en +y local. Mêmes volumes que draw_winch_3d.
                let d = piece_def(&p.piece_type).expect("pièce inconnue");
                let (wlf, hlf) = (d.w as f32, d.h as f32);
                let g = winch_geo(wlf, hlf);
                let cx = g.cx;
                let add_local = |mb: &mut MeshBuilder, lx0: f32, ly0: f32, lx1: f32, ly1: f32,
                                 za: f32, zb: f32| {
                    let (ax, ay) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx0, ly0);
                    let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx1, ly1);
                    add_box(
                        mb,
                        ax.min(bx),
                        ay.min(by),
                        za,
                        (bx - ax).abs(),
                        (by - ay).abs(),
                        zb,
                        col,
                    );
                };
                let mp = |lx: f32, ly: f32, lz: f32| -> [f32; 3] {
                    let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx, ly);
                    [bx, by, lz]
                };
                let mn = |nx: f32, ny: f32, nz: f32| -> [f32; 3] {
                    let (rx, ry) = rot_normal(p.rot, nx, ny);
                    [rx, ry, nz]
                };
                // semelle basse
                add_local(&mut mb, 0.0, 0.0, wlf, hlf, z0, z0 + WINCH_SLAB_H);
                // parois d'extrémité avec encoche d'axe (3 boîtes chacune)
                let wt = WINCH_WALL_T;
                let nh = WINCH_AXLE_R;
                for (ya, yb) in [(0.0, wt), (hlf - wt, hlf)] {
                    add_local(&mut mb, 0.0, ya, cx - nh, yb, z0 + WINCH_SLAB_H, z0 + WINCH_WALL_TOP);
                    add_local(&mut mb, cx + nh, ya, wlf, yb, z0 + WINCH_SLAB_H, z0 + WINCH_WALL_TOP);
                    add_local(&mut mb, cx - nh, ya, cx + nh, yb, z0 + WINCH_SLAB_H, z0 + g.notch_z);
                }
                // parois latérales : pleines aux extrémités, muret bas au milieu
                for (xa, xb) in [(0.0, wt), (wlf - wt, wlf)] {
                    add_local(&mut mb, xa, 0.0, xb, g.sup_a, z0 + WINCH_SLAB_H, z0 + WINCH_WALL_TOP);
                    add_local(&mut mb, xa, g.sup_b, xb, hlf, z0 + WINCH_SLAB_H, z0 + WINCH_WALL_TOP);
                    add_local(&mut mb, xa, g.sup_a, xb, g.sup_b, z0 + WINCH_SLAB_H, z0 + WINCH_SIDE_MID_TOP);
                }
                // supports (pleine largeur)
                add_local(&mut mb, 0.0, 0.0, wlf, g.sup_a, z0 + WINCH_WALL_TOP, z0 + 2.0);
                add_local(&mut mb, 0.0, g.sup_b, wlf, hlf, z0 + WINCH_WALL_TOP, z0 + 2.0);
                // tambour : surfaces de révolution autour de l'axe y local ;
                // les deux enroulements sont émis (le culling GPU tranche)
                let surf = |t: f32, r: f32, th: f32, zc: f32| -> [f32; 3] {
                    mp(cx + r * th.cos(), t, zc + (r / LAYER_IN_STUDS) * th.sin())
                };
                const N: usize = 16;
                let tau = std::f32::consts::TAU;
                let segments: [(f32, f32, f32, f32); 7] = [
                    (0.0, g.fl_a0, WINCH_AXLE_R, z0 + WINCH_AXLE_Z),
                    (g.fl_a0, g.fl_a1, WINCH_FLANGE_R, z0 + WINCH_AXLE_Z),
                    (g.fl_a1, g.fl_b0, WINCH_AXLE_R, z0 + WINCH_AXLE_Z),
                    (g.fl_b0, g.fl_b1, WINCH_FLANGE_R, z0 + WINCH_AXLE_Z),
                    (g.fl_b1, g.knob_a, WINCH_AXLE_R, z0 + WINCH_AXLE_Z),
                    (g.knob_a, g.knob_b, WINCH_KNOB_R, z0 + WINCH_AXLE_Z),
                    (g.knob_b, g.pin_b, WINCH_AXLE_R, z0 + WINCH_CRANK_Z),
                ];
                for (t0, t1, r, zc) in segments {
                    for i in 0..N {
                        let th0 = i as f32 / N as f32 * tau;
                        let th1 = (i + 1) as f32 / N as f32 * tau;
                        let thm = (th0 + th1) / 2.0;
                        let n = mn(thm.cos(), 0.0, thm.sin() / LAYER_IN_STUDS);
                        let q = [
                            surf(t0, r, th0, zc),
                            surf(t0, r, th1, zc),
                            surf(t1, r, th1, zc),
                            surf(t1, r, th0, zc),
                        ];
                        mb.quad(q[0], q[1], q[2], q[3], n, col);
                        mb.quad(q[3], q[2], q[1], q[0], n, col);
                    }
                    for (t, ny) in [(t0, -1.0_f32), (t1, 1.0_f32)] {
                        let n = mn(0.0, ny, 0.0);
                        let c3 = mp(cx, t, zc);
                        for i in 0..N {
                            let th0 = i as f32 / N as f32 * tau;
                            let th1 = (i + 1) as f32 / N as f32 * tau;
                            let a = surf(t, r, th0, zc);
                            let b = surf(t, r, th1, zc);
                            mb.tri(c3, a, b, n, col);
                            mb.tri(c3, b, a, n, col);
                        }
                    }
                }
                // tenons sur les supports
                for (lx, ly) in winch_studs(wlf, hlf) {
                    let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx, ly);
                    add_stud(&mut mb, bx, by, z0 + 2.0, col);
                }
            }
            Kind::Window => {
                add_box(&mut mb, x, y, z0, wf, hf, z1, col);
                // ouvertures carrées sombres sur les 4 faces latérales
                let dark = [col[0] * 0.15, col[1] * 0.15, col[2] * 0.15];
                let zc = (z0 + z1) / 2.0;
                let half = 0.25_f32;
                let zh = (z1 - z0) * 0.3;
                for (fx, fy, nx, ny) in [
                    (x, y + hf / 2.0, -1.0f32, 0.0f32),
                    (x + wf, y + hf / 2.0, 1.0, 0.0),
                    (x + wf / 2.0, y, 0.0, -1.0),
                    (x + wf / 2.0, y + hf, 0.0, 1.0),
                ] {
                    let (ux, uy) = if nx != 0.0 { (0.0f32, 1.0f32) } else { (1.0, 0.0) };
                    let ox = fx + nx * 0.002;
                    let oy = fy + ny * 0.002;
                    mb.quad(
                        [ox - ux * half, oy - uy * half, zc - zh],
                        [ox + ux * half, oy + uy * half, zc - zh],
                        [ox + ux * half, oy + uy * half, zc + zh],
                        [ox - ux * half, oy - uy * half, zc + zh],
                        [nx, ny, 0.0],
                        dark,
                    );
                }
                // tenon creux sur le dessus
                add_hollow_stud(
                    &mut mb,
                    x + wf / 2.0,
                    y + hf / 2.0,
                    z1,
                    z1 + STUD_HEIGHT_LAYERS,
                    STUD_RADIUS_STUDS,
                    STUD_RADIUS_STUDS * 0.5,
                    col,
                    dark,
                );
            }
            Kind::Door => {
                // porte façon pièce réelle 60596 : cadre (montants latéraux
                // + linteau, 1 tenon d'épaisseur) + panneau central plus fin
                // (DOOR_PANEL_T) en retrait, rainures et gond. Boîtes locales
                // (repère pièce) mappées en monde — rot multiple de 90° donc
                // les boîtes restent alignées sur les axes.
                let d = piece_def(&p.piece_type).expect("pièce inconnue");
                let (wlf, hlf) = (d.w as f32, d.h as f32);
                let mut add_local = |lx0: f32, ly0: f32, lx1: f32, ly1: f32, za: f32, zb: f32,
                                     col: [f32; 3]| {
                    let (ax, ay) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx0, ly0);
                    let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx1, ly1);
                    add_box(
                        &mut mb,
                        ax.min(bx),
                        ay.min(by),
                        za,
                        (bx - ax).abs(),
                        (by - ay).abs(),
                        zb,
                        col,
                    );
                };
                let post = DOOR_POST_W;
                let lintel = DOOR_LINTEL_H;
                let px0 = (wlf - DOOR_PANEL_T) / 2.0;
                let px1 = wlf - px0;
                // montants (sous le linteau) + linteau pleine empreinte
                add_local(0.0, 0.0, wlf, post, z0, z1 - lintel, col);
                add_local(0.0, hlf - post, wlf, hlf, z0, z1 - lintel, col);
                add_local(0.0, 0.0, wlf, hlf, z1 - lintel, z1, col);
                // panneau central plus fin, en retrait (un peu plus sombre)
                let panel_col = [col[0] * 0.85, col[1] * 0.85, col[2] * 0.85];
                add_local(px0, post, px1, hlf - post, z0, z1 - lintel, panel_col);
                // rainures verticales sombres sur les faces ±x du panneau
                let dark = [col[0] * 0.6, col[1] * 0.6, col[2] * 0.6];
                let mut k = 1;
                while (k as f32) * 0.5 < hlf - post {
                    let ly = (k as f32) * 0.5;
                    if ly > post && ly < hlf - post {
                        add_local(px1, ly - 0.02, px1 + 0.015, ly + 0.02, z0 + 0.05, z1 - lintel - 0.05, dark);
                        add_local(px0 - 0.015, ly - 0.02, px0, ly + 0.02, z0 + 0.05, z1 - lintel - 0.05, dark);
                    }
                    k += 1;
                }
                // gond : petit bloc qui dépasse du montant -y à mi-hauteur
                let zc = (z0 + z1) / 2.0;
                add_local(wlf / 2.0 - 0.1, -0.15, wlf / 2.0 + 0.1, 0.0, zc - 0.15, zc + 0.15, col);
            }
            Kind::Fence => {
                // clôture à treillis 3185 : lisses haute/basse de 1 tenon
                // d'épaisseur, montants d'extrémité, barreaux diagonaux en X
                // plus fins centrés en épaisseur, tenons sur la lisse haute
                let d = piece_def(&p.piece_type).expect("pièce inconnue");
                let (wlf, hlf) = (d.w as f32, d.h as f32);
                let add_local = |mb: &mut MeshBuilder, lx0: f32, ly0: f32, lx1: f32, ly1: f32,
                                 za: f32, zb: f32, col: [f32; 3]| {
                    let (ax, ay) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx0, ly0);
                    let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx1, ly1);
                    add_box(
                        mb,
                        ax.min(bx),
                        ay.min(by),
                        za,
                        (bx - ax).abs(),
                        (by - ay).abs(),
                        zb,
                        col,
                    );
                };
                let mp = |lx: f32, ly: f32, lz: f32| -> [f32; 3] {
                    let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx, ly);
                    [bx, by, lz]
                };
                let mn = |nx: f32, ny: f32, nz: f32| -> [f32; 3] {
                    let (rx, ry) = rot_normal(p.rot, nx, ny);
                    [rx, ry, nz]
                };
                // lisses plafonnées à 30 % de la hauteur (clôtures basses)
                let rail = FENCE_RAIL_H.min((z1 - z0) * 0.3);
                let post = FENCE_POST_W;
                // lisses et montants (boîtes axis-alignées)
                add_local(&mut mb, 0.0, 0.0, wlf, hlf, z0, z0 + rail, col);
                add_local(&mut mb, 0.0, 0.0, wlf, hlf, z1 - rail, z1, col);
                add_local(&mut mb, 0.0, 0.0, wlf, post, z0 + rail, z1 - rail, col);
                add_local(&mut mb, 0.0, hlf - post, wlf, hlf, z0 + rail, z1 - rail, col);
                // barreau diagonal dans le plan (y, z), extrudé en x ;
                // les deux enroulements sont émis (le culling GPU tranche)
                let draw_bar = |mb: &mut MeshBuilder, ya: f32, za: f32, yb: f32, zb: f32| {
                    let dy = yb - ya;
                    let dzs = (zb - za) * LAYER_IN_STUDS;
                    let len = (dy * dy + dzs * dzs).sqrt().max(1e-6);
                    let (uy, uzs) = (dy / len, dzs / len);
                    let (py, pzs) = (-uzs, uy);
                    let t = FENCE_BAR_W / 2.0;
                    let pz = pzs / LAYER_IN_STUDS;
                    let x0 = (wlf - FENCE_BAR_T) / 2.0;
                    let x1 = wlf - x0;
                    let corners = [
                        (ya + py * t, za + pz * t),
                        (yb + py * t, zb + pz * t),
                        (yb - py * t, zb - pz * t),
                        (ya - py * t, za - pz * t),
                    ];
                    let quad = |mb: &mut MeshBuilder, pts: [[f32; 3]; 4], n: [f32; 3]| {
                        mb.quad(pts[0], pts[1], pts[2], pts[3], n, col);
                        mb.quad(pts[3], pts[2], pts[1], pts[0], n, col);
                    };
                    // faces avant/arrière (normales ±x locales)
                    for (x, nx) in [(x1, 1.0_f32), (x0, -1.0_f32)] {
                        let n = mn(nx, 0.0, 0.0);
                        quad(
                            mb,
                            [
                                mp(x, corners[0].0, corners[0].1),
                                mp(x, corners[1].0, corners[1].1),
                                mp(x, corners[2].0, corners[2].1),
                                mp(x, corners[3].0, corners[3].1),
                            ],
                            n,
                        );
                    }
                    // 4 faces latérales
                    let sides = [
                        ((py, pzs), 0usize, 1usize),
                        ((uy, uzs), 1, 2),
                        ((-py, -pzs), 2, 3),
                        ((-uy, -uzs), 3, 0),
                    ];
                    for ((ny, nzs), i, j) in sides {
                        let n = mn(0.0, ny, nzs / LAYER_IN_STUDS);
                        quad(
                            mb,
                            [
                                mp(x0, corners[i].0, corners[i].1),
                                mp(x1, corners[i].0, corners[i].1),
                                mp(x1, corners[j].0, corners[j].1),
                                mp(x0, corners[j].0, corners[j].1),
                            ],
                            n,
                        );
                    }
                };
                // treillis : croix en X entre les lisses
                let z_bot = z0 + rail;
                let z_top = z1 - rail;
                let inner = hlf - 2.0 * post;
                if inner > 0.2 {
                    // même trame que le rendu logiciel : pas ~1,2 tenon
                    let n_x = ((inner / 1.2).round() as i32).max(1);
                    let pitch = inner / n_x as f32;
                    let half = (0.42 * pitch).min(0.75);
                    for i in 0..n_x {
                        let cc = post + (i as f32 + 0.5) * pitch;
                        draw_bar(&mut mb, cc - half, z_bot, cc + half, z_top);
                        draw_bar(&mut mb, cc - half, z_top, cc + half, z_bot);
                    }
                }
                // tenons sur la lisse haute
                for k in 1..hlf as i32 {
                    let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, wlf / 2.0, k as f32);
                    add_stud(&mut mb, bx, by, z1, col);
                }
            }
            Kind::HingeMale | Kind::HingeFemale => {
                add_box(&mut mb, x, y, z0, wf, hf, z1, col);
                if !smooth {
                    for sx in 0..w {
                        for sy in 0..h {
                            add_stud(&mut mb, x + sx as f32 + 0.5, y + sy as f32 + 0.5, z1, col);
                        }
                    }
                }
                // géométrie réelle 3830/3831 : barillet vertical planté AU
                // COIN qui dépasse du 1x2. Mâle : coin local (0,0), disque
                // plein r=0,41 (tiers haut) + tige r=0,29 (deux tiers bas,
                // fente de clip). Femelle : coin local (0,h), tube creux
                // r=0,3..0,4 ouvert en haut. Liées bout à bout, les axes
                // coïncident : la tige s'emboîte dans la douille.
                let dark = [col[0] * 0.15, col[1] * 0.15, col[2] * 0.15];
                let d = piece_def(&p.piece_type).expect("pièce inconnue");
                let bh = z1 - z0;
                let (alx, aly) = if kind == Kind::HingeMale {
                    (0.0_f32, 0.0_f32)
                } else {
                    (0.0_f32, d.h as f32)
                };
                let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, alx, aly);
                if kind == Kind::HingeMale {
                    add_cylinder(&mut mb, bx, by, 0.41, 0.41, z0 + 0.667 * bh, z1 + 0.02, col);
                    add_cylinder(&mut mb, bx, by, 0.29, 0.29, z0 + 0.002, z0 + 0.667 * bh, col);
                    // fente de clip : rainure sombre côté extérieur (opposé
                    // au centre du corps)
                    let (ox, oy) = (alx - d.w as f32 / 2.0, aly - d.h as f32 / 2.0);
                    let ol = (ox * ox + oy * oy).sqrt();
                    let (slx, sly) = (alx + 0.29 * ox / ol, aly + 0.29 * oy / ol);
                    let (sx, sy) = slope_map(p.x, p.y, p.rot, d.w, d.h, slx, sly);
                    add_box(
                        &mut mb,
                        sx - 0.03,
                        sy - 0.03,
                        z0 + 0.05 * bh,
                        0.06,
                        0.06,
                        z0 + 0.6 * bh,
                        dark,
                    );
                } else {
                    add_hollow_stud(&mut mb, bx, by, z0 + 0.002, z1 + 0.002, 0.4, 0.3, col, dark);
                }
            }
            Kind::ShutterHolder => {
                // support de volet 3581 : boîte 1x1 de 2 briques + tenon +
                // deux plots moulés sur la face locale +x (saillie 0,1 tenon,
                // largeur 0,4 tenon centrée, hauteur 1/6 de brique — 4 LDU
                // —), l'un en bas l'autre en haut ; ils reçoivent les clips
                // du volet 2x2 (3582)
                add_box(&mut mb, x, y, z0, wf, hf, z1, col);
                if !smooth {
                    for sx in 0..w {
                        for sy in 0..h {
                            add_stud(&mut mb, x + sx as f32 + 0.5, y + sy as f32 + 0.5, z1, col);
                        }
                    }
                }
                let d = piece_def(&p.piece_type).expect("pièce inconnue");
                let (wl, hl) = (d.w as f32, d.h as f32);
                let h_plot = 1.0_f32 / 6.0;
                // coin min/max du plot dans le repère monde (rot multiple
                // de 90° : la boîte reste alignée sur les axes)
                let (c0x, c0y) = slope_map(p.x, p.y, p.rot, d.w, d.h, wl, hl / 2.0 - 0.2);
                let (c1x, c1y) =
                    slope_map(p.x, p.y, p.rot, d.w, d.h, wl + 0.1, hl / 2.0 + 0.2);
                let (px, py) = (c0x.min(c1x), c0y.min(c1y));
                let (pw, ph) = ((c1x - c0x).abs(), (c1y - c0y).abs());
                for (za, zb) in [(z0, z0 + h_plot), (z1 - h_plot, z1)] {
                    add_box(&mut mb, px, py, za, pw, ph, zb, col);
                }
            }
            _ => {
                // Briques et plaques : boîte + tenons pleins
                add_box(&mut mb, x, y, z0, wf, hf, z1, col);
                if !smooth {
    for sx in 0..w {
                        for sy in 0..h {
                            add_stud(&mut mb, x + sx as f32 + 0.5, y + sy as f32 + 0.5, z1, col);
                        }
                    }
                }
            }
        }
    }
    (mb.v, mbt.v)
}

// ---------------------------------------------------------------------------
// Renderer OpenGL (créé paresseusement au premier callback, contexte GL requis)
// ---------------------------------------------------------------------------

pub struct Scene {
    pub vertices: Arc<Vec<f32>>,
    /// Pièces transparentes (couleur à alpha < 1), dessinées en seconde passe.
    pub vertices_trans: Arc<Vec<f32>>,
    /// Alpha uniforme de la passe transparente (1.0 si aucune pièce).
    pub alpha_trans: f32,
    pub mvp: [f32; 16],
    pub nmat: [f32; 9],
}

#[derive(Default)]
pub struct Shared {
    renderer: Option<Renderer>,
    failed: bool,
    pub scene: Option<Scene>,
}

struct Renderer {
    prog: glow::NativeProgram,
    vao: glow::NativeVertexArray,
    vbo: glow::NativeBuffer,
    u_mvp: glow::NativeUniformLocation,
    u_nmat: glow::NativeUniformLocation,
    u_light: glow::NativeUniformLocation,
    u_alpha: glow::NativeUniformLocation,
}

fn parse_gl_version(s: &str) -> (u32, u32) {
    let s = s.strip_prefix("OpenGL ES ").unwrap_or(s);
    let mut it = s.split(|ch: char| ch == '.' || ch == ' ');
    let major = it.next().and_then(|t| t.parse().ok()).unwrap_or(2);
    let minor = it.next().and_then(|t| t.parse().ok()).unwrap_or(0);
    (major, minor)
}

fn shader_sources(modern: bool) -> (&'static str, &'static str) {
    if modern {
        (
            r#"#version 150
in vec3 a_pos;
in vec3 a_nrm;
in vec3 a_col;
uniform mat4 u_mvp;
uniform mat3 u_nmat;
out vec3 v_nrm;
out vec3 v_col;
void main() {
    gl_Position = u_mvp * vec4(a_pos, 1.0);
    v_nrm = u_nmat * a_nrm;
    v_col = a_col;
}
"#,
            r#"#version 150
in vec3 v_nrm;
in vec3 v_col;
uniform vec3 u_light;
uniform float u_alpha;
out vec4 f_col;
void main() {
    vec3 n = normalize(v_nrm);
    float diff = max(dot(n, normalize(u_light)), 0.0);
    vec3 c = v_col * (0.45 + 0.55 * diff);
    f_col = vec4(c, u_alpha);
}
"#,
        )
    } else {
        (
            r#"#version 120
attribute vec3 a_pos;
attribute vec3 a_nrm;
attribute vec3 a_col;
uniform mat4 u_mvp;
uniform mat3 u_nmat;
varying vec3 v_nrm;
varying vec3 v_col;
void main() {
    gl_Position = u_mvp * vec4(a_pos, 1.0);
    v_nrm = u_nmat * a_nrm;
    v_col = a_col;
}
"#,
            r#"#version 120
varying vec3 v_nrm;
varying vec3 v_col;
uniform vec3 u_light;
uniform float u_alpha;
void main() {
    vec3 n = normalize(v_nrm);
    float diff = max(dot(n, normalize(u_light)), 0.0);
    vec3 c = v_col * (0.45 + 0.55 * diff);
    gl_FragColor = vec4(c, u_alpha);
}
"#,
        )
    }
}

impl Renderer {
    fn new(gl: &glow::Context) -> Result<Self, String> {
        // Toutes les appels glow sont unsafe ; regroupés dans un seul bloc.
        unsafe {
            let version = gl.get_parameter_string(glow::VERSION);
            let (major, minor) = parse_gl_version(&version);
            let modern = (major, minor) >= (3, 2);
            let (vs_src, fs_src) = shader_sources(modern);

            let compile = |gl: &glow::Context, kind: u32, src: &str| -> Result<glow::NativeShader, String> {
                let sh = gl.create_shader(kind)?;
                gl.shader_source(sh, src);
                gl.compile_shader(sh);
                if !gl.get_shader_compile_status(sh) {
                    let log = gl.get_shader_info_log(sh);
                    gl.delete_shader(sh);
                    return Err(format!("compilation shader (GL {major}.{minor}) : {log}"));
                }
                Ok(sh)
            };
            let vs = compile(gl, glow::VERTEX_SHADER, vs_src)?;
            let fs = compile(gl, glow::FRAGMENT_SHADER, fs_src)?;

            let prog = gl.create_program()?;
            gl.attach_shader(prog, vs);
            gl.attach_shader(prog, fs);
            gl.link_program(prog);
            if !gl.get_program_link_status(prog) {
                return Err(format!("link programme : {}", gl.get_program_info_log(prog)));
            }
            gl.detach_shader(prog, vs);
            gl.detach_shader(prog, fs);
            gl.delete_shader(vs);
            gl.delete_shader(fs);

            let u_mvp = gl.get_uniform_location(prog, "u_mvp").ok_or("uniform u_mvp introuvable")?;
            let u_nmat = gl.get_uniform_location(prog, "u_nmat").ok_or("uniform u_nmat introuvable")?;
            let u_light = gl.get_uniform_location(prog, "u_light").ok_or("uniform u_light introuvable")?;
            let u_alpha = gl.get_uniform_location(prog, "u_alpha").ok_or("uniform u_alpha introuvable")?;
            let a_pos = gl.get_attrib_location(prog, "a_pos").ok_or("attrib a_pos introuvable")?;
            let a_nrm = gl.get_attrib_location(prog, "a_nrm").ok_or("attrib a_nrm introuvable")?;
            let a_col = gl.get_attrib_location(prog, "a_col").ok_or("attrib a_col introuvable")?;

            let vao = gl.create_vertex_array()?;
            let vbo = gl.create_buffer()?;
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            let stride = (FLOATS_PER_VERTEX * 4) as i32;
            gl.enable_vertex_attrib_array(a_pos);
            gl.vertex_attrib_pointer_f32(a_pos, 3, glow::FLOAT, false, stride, 0);
            gl.enable_vertex_attrib_array(a_nrm);
            gl.vertex_attrib_pointer_f32(a_nrm, 3, glow::FLOAT, false, stride, 12);
            gl.enable_vertex_attrib_array(a_col);
            gl.vertex_attrib_pointer_f32(a_col, 3, glow::FLOAT, false, stride, 24);
            gl.bind_vertex_array(None);

            Ok(Self {
                prog,
                vao,
                vbo,
                u_mvp,
                u_nmat,
                u_light,
                u_alpha,
            })
        }
    }
}

/// Callback de peinture egui_glow prêt à être mis dans un `egui::PaintCallback`.
pub fn make_callback(shared: Arc<Mutex<Shared>>) -> Arc<dyn std::any::Any + Send + Sync> {
    Arc::new(egui_glow::CallbackFn::new(
        move |info: egui::PaintCallbackInfo, painter: &egui_glow::Painter| {
            paint(&info, painter, &shared);
        },
    ))
}

fn paint(_info: &egui::PaintCallbackInfo, painter: &egui_glow::Painter, shared: &Arc<Mutex<Shared>>) {
    let gl = painter.gl();
    let mut sh = match shared.lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    unsafe {
        if sh.renderer.is_none() && !sh.failed {
            match Renderer::new(gl) {
                Ok(r) => sh.renderer = Some(r),
                Err(e) => {
                    eprintln!("[gl3d] initialisation OpenGL échouée : {e}");
                    sh.failed = true;
                    return;
                }
            }
        }
        let Some(r) = sh.renderer.as_ref() else {
            return;
        };
        let Some(scene) = sh.scene.as_ref() else {
            return;
        };
        let verts = &scene.vertices;
        if verts.is_empty() {
            return;
        }

        // upload du maillage (orphaning : simple et suffisant pour le prototype)
        gl.bind_vertex_array(Some(r.vao));
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(r.vbo));
        let bytes =
            std::slice::from_raw_parts(verts.as_ptr() as *const u8, verts.len() * size_of::<f32>());
        gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes, glow::STREAM_DRAW);

        // état GL pour la scène 3D (egui_glow restaurera le sien après)
        gl.enable(glow::DEPTH_TEST);
        gl.depth_func(glow::LEQUAL);
        gl.depth_mask(true);
        gl.clear(glow::DEPTH_BUFFER_BIT); // limité au rectangle de clip (scissor)
        gl.disable(glow::BLEND);
        gl.enable(glow::CULL_FACE);
        gl.cull_face(glow::BACK);
        // det(MVP) < 0 (vue miroir) : les triangles CCW vus de l'extérieur
        // (tri() les ré-enroule ainsi) apparaissent CW dans la fenêtre.
        gl.front_face(glow::CW);

        gl.use_program(Some(r.prog));
        gl.uniform_matrix_4_f32_slice(Some(&r.u_mvp), false, &scene.mvp);
        gl.uniform_matrix_3_f32_slice(Some(&r.u_nmat), false, &scene.nmat);
        gl.uniform_3_f32(Some(&r.u_light), LIGHT_VIEW[0], LIGHT_VIEW[1], LIGHT_VIEW[2]);
        gl.uniform_1_f32(Some(&r.u_alpha), 1.0);
        gl.draw_arrays(
            glow::TRIANGLES,
            0,
            (verts.len() / FLOATS_PER_VERTEX) as i32,
        );

        // ----- seconde passe : pièces transparentes (blending alpha) -----
        let tv = &scene.vertices_trans;
        if !tv.is_empty() {
            gl.enable(glow::BLEND);
            gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
            // pas d'écriture dans le z-buffer : les transparents ne masquent
            // pas ce qui est derrière eux
            gl.depth_mask(false);
            gl.uniform_1_f32(Some(&r.u_alpha), scene.alpha_trans);
            let tbytes =
                std::slice::from_raw_parts(tv.as_ptr() as *const u8, tv.len() * size_of::<f32>());
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, tbytes, glow::STREAM_DRAW);
            gl.draw_arrays(
                glow::TRIANGLES,
                0,
                (tv.len() / FLOATS_PER_VERTEX) as i32,
            );
            gl.depth_mask(true);
            gl.disable(glow::BLEND);
            gl.uniform_1_f32(Some(&r.u_alpha), 1.0);
        }

        // restauration sommaire (prepare_painting d'egui_glow suit de toute façon)
        gl.bind_vertex_array(None);
        gl.use_program(None);
        gl.disable(glow::CULL_FACE);
        gl.disable(glow::DEPTH_TEST);
        gl.enable(glow::BLEND);
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    /// Régression : les croix d'extrémité d'un axe vertical ne doivent pas
    /// être transposées (bug x/y qui projetait la croix à (y_fin, x_centre)
    /// hors de l'emprise de la pièce).
    #[test]
    fn axle_vertical_geometry_stays_in_footprint() {
        let p = Placement {
            id: "t".to_string(),
            piece_type: "Axe Technic 10".to_string(),
            color: "Noir".to_string(),
            x: 3,
            y: 3,
            layer: 0,
            sub: 0,
            rot: 0,
        };
        let (mesh, _) = build_mesh(std::slice::from_ref(&p));
        let n_vert = mesh.len() / 9;
        for v in 0..n_vert {
            let o = v * 9;
            let (x, y, z) = (mesh[o], mesh[o + 1], mesh[o + 2]);
            // ignorer le plateau (z == 0 et grande étendue)
            if z == 0.0 && (x < 2.0 || x > 14.0 || y < 2.0 || y > 14.0) {
                continue;
            }
            assert!(
                x >= 2.9 && x <= 4.1 && y >= 2.9 && y <= 13.1 && z >= -0.01 && z <= 0.47,
                "sommet hors emprise axe vertical : ({x:.3}, {y:.3}, {z:.3})"
            );
        }
    }
}





