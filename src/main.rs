//! Lego Builder — application desktop native (Rust + egui).
//! Design flat inspiré de la palette du guide des couleurs BrickLink.
//! Grille 2D cliquable avec rotation libre du plateau (cadrage automatique),
//! vue 3D isométrique, pièces par catégorie + popup, tailles saisies librement
//! avec aperçu visuel, pentes.

mod gl3d;
mod lego_builder;

use eframe::egui::{self, Color32, Pos2, Stroke};
use lego_builder::*;
use std::sync::{Arc, Mutex};

// Proportions réelles LEGO (diagramme de cotes : pas P = 8,0 mm, tenon ⌀ 4,8 mm,
// hauteur de tenon 1,8 mm, brique H = 9,6 mm = 1,2 × P, plaque = H/3)
const STUD_RADIUS_STUDS: f32 = 0.3; // rayon du tenon : (4,8/2) mm / 8 mm = 0,3 stud
const STUD_HEIGHT_LAYERS: f32 = 0.1875; // hauteur tenon : 1,8 mm / 9,6 mm (1 couche = 1 brique)
const STUD_SEGMENTS: usize = 12;
/// Seuil d'inclusion des tenons d'une pièce ronde (sur ex²+ey² normalisés
/// par le demi-côté) : une case porte un tenon si son disque est dans le
/// cylindre ou n'en déborde que négligeablement — comme le vrai rond 2x2
/// (3941) dont les 4 tenons aux centres des cases sont tronqués par la
/// paroi (débord de 0,007 stud, invisible). Au-delà, les tenons seraient
/// franchement coupés par le bord.
fn seuil_tenons_rond(w: f32, h: f32) -> f32 {
    let r_norm = STUD_RADIUS_STUDS / (w.min(h) / 2.0).max(0.5);
    (1.0 - r_norm).powi(2) + 0.02
}
/// Projection iso cohérente (axes orthonormés → proportions réelles LEGO
/// préservées) à élévation 45° : ISO_B = facteur écran de (rx+ry),
/// ISO_D = facteur écran de z, VIEW_Z = direction de vue (1, 1, VIEW_Z)
/// avec VIEW_Z = 2·ISO_B/ISO_D (≈ 1,18).
const ISO_B: f32 = 0.306;
const ISO_D: f32 = 0.52;
const VIEW_Z: f32 = 2.0 * ISO_B / ISO_D;
/// Lèvre avant d'une pente : 1,6 mm / 9,6 mm (1 couche = 1 brique) = 1/6.
pub const SLOPE_LIP: f32 = 1.0 / 6.0;

/// Descente de la rampe d'une pente (en briques) : plafonnée par la lèvre
/// (1/6 de la hauteur) et par l'angle de rampe (tan(angle)/1,2 par stud de
/// course). À 32° et bh = 1, identique à lhistorique SLOPE_MAX_DROP.
pub fn slope_drop(bh: f32, run: f32, angle_deg: f32) -> f32 {
    (bh * (1.0 - SLOPE_LIP)).min(run * angle_deg.to_radians().tan() / LAYER_IN_STUDS)
}

/// Une pente « coin » (double rampe) est-elle applicable à cette empreinte ?
/// Il faut au moins 2×2 studs : plat supérieur 1×1 + une rampe de chaque côté.
pub fn slope_corner_applicable(piece_type: &str, wl: f32, hl: f32) -> bool {
    slope_corner_of(piece_type) && wl >= 2.0 && hl >= 2.0
}

/// Géométrie d'une pente « coin » (double rampe) en coordonnées locales :
/// plat supérieur réduit à s×t au coin arrière-gauche (x ≤ s, y ≤ t),
/// rampe avant descendant vers +y (chute drop_a sur la course hl − t) et
/// rampe droite descendant vers +x (chute drop_b sur la course wl − s).
/// Les deux rampes se rejoignent sur une arête de hanche diagonale.
/// Retourne (s, t, drop_a, drop_b).
pub fn slope_corner_dims(bh: f32, wl: f32, hl: f32, angle_deg: f32) -> (f32, f32, f32, f32) {
    let s = 1.0_f32.min(wl);
    let t = 1.0_f32.min(hl);
    let drop_a = slope_drop(bh, (hl - t).max(0.0), angle_deg);
    let drop_b = slope_drop(bh, (wl - s).max(0.0), angle_deg);
    (s, t, drop_a, drop_b)
}

/// Point de sortie de l'arête de hanche d'une pente « coin » (rencontre des
/// deux rampes) : (x, y, drop) où drop est la dénivellation à ce point.
/// La hanche part du coin du plat supérieur (s, t, z1) et descend jusqu'au
/// bord avant (y = hl, si drop_a ≤ drop_b) ou au bord droit (x = wl, sinon).
pub fn slope_corner_hip(
    s: f32,
    t: f32,
    wl: f32,
    hl: f32,
    drop_a: f32,
    drop_b: f32,
) -> (f32, f32, f32) {
    // pentes effectives des rampes (chute par stud de course)
    let ka = if hl > t { drop_a / (hl - t) } else { 0.0 };
    let kb = if wl > s { drop_b / (wl - s) } else { 0.0 };
    if drop_a <= drop_b && kb > 0.0 {
        // sort par le bord avant : x = s + drop_a / kb (≤ wl)
        (s + drop_a / kb, hl, drop_a)
    } else if ka > 0.0 {
        // sort par le bord droit : y = t + drop_b / ka (< hl)
        (wl, t + drop_b / ka, drop_b)
    } else {
        (wl, hl, drop_a.min(drop_b))
    }
}

// ----- Palette BrickLink (guide des couleurs) -----
const BL_RED: &str = "#D82424"; // Red
const BL_BLUE: &str = "#196BCF"; // Blue
const BL_YELLOW: &str = "#FFDA19"; // Yellow
const BL_GREEN: &str = "#009D48"; // Green
const BL_WHITE: &str = "#F3F4EF"; // White
const BL_BLACK: &str = "#2E2E2E"; // Black
const BL_LBG: &str = "#B9B9B9"; // Light Bluish Gray
const BL_DBG: &str = "#7D7C78"; // Dark Bluish Gray

fn hex_to_color32(hex: &str) -> Color32 {
    let h = hex.trim_start_matches('#');
    let r = u8::from_str_radix(&h[0..2], 16).unwrap_or(153);
    let g = u8::from_str_radix(&h[2..4], 16).unwrap_or(153);
    let b = u8::from_str_radix(&h[4..6], 16).unwrap_or(153);
    // hex étendu #RRGGBBAA (couleur « Transparente ») : alpha optionnel
    let a = if h.len() >= 8 {
        u8::from_str_radix(&h[6..8], 16).unwrap_or(255)
    } else {
        255
    };
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

fn bl(hex: &str) -> Color32 {
    hex_to_color32(hex)
}

fn shade(color: Color32, amt: i32) -> Color32 {
    let f = |v: u8| -> u8 { (v as i32 + amt).clamp(0, 255) as u8 };
    // from_rgba_unmultiplied : préserve l'alpha (couleur « Transparente »)
    Color32::from_rgba_unmultiplied(f(color.r()), f(color.g()), f(color.b()), color.a())
}

fn rotate_pt(p: Pos2, center: Pos2, ang: f32) -> Pos2 {
    let (s, c) = ang.sin_cos();
    let dx = p.x - center.x;
    let dy = p.y - center.y;
    egui::pos2(center.x + dx * c - dy * s, center.y + dx * s + dy * c)
}

fn piece_corners(x0: f32, y0: f32, w: i32, h: i32, cell: f32, center: Pos2, ang: f32) -> Vec<Pos2> {
    let wf = w as f32 * cell;
    let hf = h as f32 * cell;
    [
        egui::pos2(x0, y0),
        egui::pos2(x0 + wf, y0),
        egui::pos2(x0 + wf, y0 + hf),
        egui::pos2(x0, y0 + hf),
    ]
    .iter()
    .map(|c| rotate_pt(*c, center, ang))
    .collect()
}

fn category_indices(kind: Kind) -> Vec<usize> {
    PIECES
        .iter()
        .enumerate()
        // catégories fusionnées : Briques & Plaques, Ronds & Plaques rondes
        .filter(|(_, (_, d))| {
            d.kind == kind
                || (kind == Kind::Brick && d.kind == Kind::Plate)
                || (kind == Kind::Brick && d.kind == Kind::PlateHole)
                || (kind == Kind::Round && d.kind == Kind::RoundPlate)
                || (kind == Kind::Arch && d.kind == Kind::ArchTall)
                || (kind == Kind::Slope && d.kind == Kind::SlopeInv)
                || (kind == Kind::HingeMale && d.kind == Kind::HingeFemale)
                || (kind == Kind::Window && d.kind == Kind::ShutterHolder)
                || (kind == Kind::Headlight && d.kind == Kind::Fence)
                || (kind == Kind::Headlight && d.kind == Kind::Winch)
        })
        .map(|(i, _)| i)
        .collect()
}

/// Catégorie de regroupement du stock (catégories fusionnées, comme
/// category_indices : Plaque→Brique, Plaque ronde→Rond).
fn stock_cat(kind: Kind) -> Kind {
    match kind {
        Kind::Plate => Kind::Brick,
        Kind::RoundPlate => Kind::Round,
        Kind::ArchTall => Kind::Arch,
        Kind::SlopeInv => Kind::Slope,
        Kind::HingeFemale => Kind::HingeMale,
        Kind::ShutterHolder => Kind::Window,
        Kind::Fence => Kind::Headlight,
        Kind::Winch => Kind::Headlight,
        Kind::PlateHole => Kind::Brick,
        k => k,
    }
}

fn category_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Brick => "Briques & Plates",
        Kind::Plate => "Plates",
        Kind::Round => "Ronds & Round plates",
        Kind::RoundPlate => "Round plates",
        Kind::Slope => "🔺 Slope",
        Kind::Headlight => "Spéciales",
        Kind::Technic => "Technic Bar",
        Kind::Gear => "⚙ Engrenages",
        Kind::Axle => "🔧 Axes & Connecteurs",
        Kind::Rack => "📐 Crémaillères",
        Kind::Pin => "📌 Pins",
        Kind::SlopeInv => "🔺 Slope",
        Kind::Arch | Kind::ArchTall => "🏛 Arches",
        Kind::Window => "🪟 Fenêtres",
        Kind::Door => "🚪 Portes",
        Kind::HingeMale | Kind::HingeFemale => "🔗 Charnières",
        Kind::ShutterHolder => "🪟 Fenêtres",
        Kind::Fence => "✨ Spéciales",
        Kind::Winch => "✨ Spéciales",
        Kind::PlateHole => "Briques & Plates",
    }
}

/// Label de hauteur d'une pièce (« 1/3 », « 1 », « 2 », « 6 » briques).
fn height_label(h: f32) -> String {
    if (h - 1.0 / 3.0).abs() < 0.01 {
        "1/3".to_string()
    } else if (h - h.round()).abs() < 0.01 {
        format!("{}", h.round() as i32)
    } else {
        format!("{:.1}", h)
    }
}

/// Mappe des coordonnées locales (origine au coin haut-gauche de l'emprise
/// locale wl × hl) vers les coordonnées du plateau, pour une rotation
/// autour de z quelconque dans {0, 90, 180, 270} (via rot_map).
fn slope_map(x: i32, y: i32, prot: i32, wl: i32, hl: i32, lx: f32, ly: f32) -> (f32, f32) {
    let (ox, oy) = rot_map(prot, wl as f32, hl as f32, lx, ly);
    (x as f32 + ox, y as f32 + oy)
}

/// Lèvre avant d'une pente : 1,6 mm / 9,6 mm (1 couche = 1 brique) = 1/6
/// (définie plus haut, près de slope_drop).

/// Faces 3D d'une pente : (normale, polygone) en coordonnées plateau.
/// Géométrie locale (d'après le plan « Sloped Bricks ») : dos vertical en y=0,
/// dessus plat de profondeur 1 stud (avec tenons) à z1, rampe descendante
/// jusqu'en y=hl au niveau z0 + lèvre (1/6 de la hauteur), puis face avant
/// verticale (la lèvre). Les côtés sont des pentagones (profil exact).
fn slope_faces_3d(
    p: &Placement,
    wl: i32,
    hl: i32,
    z0: f32,
    z1: f32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    inv: bool,
    corner: bool,
) -> Vec<((f32, f32, f32), Vec<Pos2>)> {
    let t = 1.0_f32.min(hl as f32);
    let bh = z1 - z0;
    let run = (hl as f32 - t).max(0.0);
    // dénivellation proportionnelle à la hauteur : la forme de la pente
    // 1 brique est mise à l'échelle verticalement (à bh = 1, identique à
    // avant) ; le plafond par run garde la rampe visible sous la caméra
    let drop = slope_drop(bh, run, slope_angle_of(&p.piece_type));
    let z_lip = z1 - drop;
    let wlf = wl as f32;
    let hlf = hl as f32;
    let pt = |lx: f32, ly: f32, z: f32| {
        // pente inversée : miroir vertical (z -> z0+z1-z) — dessus plein,
        // dessous réduit, rampe en sous-face
        let z = if inv { z0 + z1 - z } else { z };
        let (bx, by) = slope_map(p.x, p.y, p.rot, wl, hl, lx, ly);
        iso(bx, by, z)
    };
    // ----- pente « coin » (double rampe) : mêmes faces que add_slope (gl3d)
    let faces_corner: Vec<((f32, f32, f32), Vec<Pos2>)> = if corner {
        let (sc, tc, drop_a, drop_b) =
            slope_corner_dims(bh, wlf, hlf, slope_angle_of(&p.piece_type));
        let z_lip_a = z1 - drop_a;
        let z_lip_b = z1 - drop_b;
        let (hx, hy, hdrop) = slope_corner_hip(sc, tc, wlf, hlf, drop_a, drop_b);
        let hz = z1 - hdrop;
        let hip_front = drop_a <= drop_b;
        let run_a = (hlf - tc).max(0.0);
        let run_b = (wlf - sc).max(0.0);
        // lèvre avant : sommet = min(z_lip_a, rampe droite)
        let mut lev_a = vec![pt(0.0, hlf, z0), pt(wlf, hlf, z0)];
        if hip_front {
            lev_a.push(pt(wlf, hlf, z_lip_b));
            lev_a.push(pt(hx, hlf, z_lip_a));
        } else {
            lev_a.push(pt(wlf, hlf, z_lip_a));
        }
        lev_a.push(pt(0.0, hlf, z_lip_a));
        // lèvre droite : sommet = min(rampe avant, z_lip_b)
        let mut lev_b = vec![pt(wlf, 0.0, z0), pt(wlf, hlf, z0)];
        if hip_front {
            lev_b.push(pt(wlf, hlf, z_lip_b));
        } else {
            lev_b.push(pt(wlf, hlf, z_lip_a));
            lev_b.push(pt(wlf, hy, z_lip_b));
        }
        lev_b.push(pt(wlf, 0.0, z_lip_b));
        // rampe avant
        let mut rampe_a = vec![pt(0.0, tc, z1), pt(sc, tc, z1), pt(hx, hy, hz)];
        if !hip_front {
            rampe_a.push(pt(wlf, hlf, z_lip_a));
        }
        rampe_a.push(pt(0.0, hlf, z_lip_a));
        // rampe droite
        let mut rampe_b = vec![pt(sc, 0.0, z1), pt(wlf, 0.0, z_lip_b)];
        if hip_front {
            rampe_b.push(pt(wlf, hlf, z_lip_b));
            rampe_b.push(pt(hx, hy, hz));
        } else {
            rampe_b.push(pt(wlf, hy, hz));
        }
        rampe_b.push(pt(sc, tc, z1));
        vec![
            // mur arrière (plein jusqu'à x = s, coupé par la rampe droite)
            (
                (0.0, -1.0, 0.0),
                vec![
                    pt(0.0, 0.0, z0),
                    pt(wlf, 0.0, z0),
                    pt(wlf, 0.0, z_lip_b),
                    pt(sc, 0.0, z1),
                    pt(0.0, 0.0, z1),
                ],
            ),
            // mur gauche (plein jusqu'à y = t, coupé par la rampe avant)
            (
                (-1.0, 0.0, 0.0),
                vec![
                    pt(0.0, 0.0, z0),
                    pt(0.0, hlf, z0),
                    pt(0.0, hlf, z_lip_a),
                    pt(0.0, tc, z1),
                    pt(0.0, 0.0, z1),
                ],
            ),
            ((0.0, 1.0, 0.0), lev_a),
            ((1.0, 0.0, 0.0), lev_b),
            // plat supérieur (s×t au coin arrière-gauche)
            (
                (0.0, 0.0, 1.0),
                vec![pt(0.0, 0.0, z1), pt(sc, 0.0, z1), pt(sc, tc, z1), pt(0.0, tc, z1)],
            ),
            ((0.0, drop_a, run_a), rampe_a),
            ((drop_b, 0.0, run_b), rampe_b),
        ]
    } else {
        Vec::new()
    };
    let faces_simple = vec![
        // dos vertical (normale -y)
        (
            (0.0, -1.0, 0.0),
            vec![pt(0.0, 0.0, z0), pt(wlf, 0.0, z0), pt(wlf, 0.0, z1), pt(0.0, 0.0, z1)],
        ),
        // dessus plat (normale +z)
        (
            (0.0, 0.0, 1.0),
            vec![pt(0.0, 0.0, z1), pt(wlf, 0.0, z1), pt(wlf, t, z1), pt(0.0, t, z1)],
        ),
        // rampe (normale (0, drop, run) : vers le haut et l'avant)
        (
            (0.0, drop, run),
            vec![pt(0.0, t, z1), pt(wlf, t, z1), pt(wlf, hlf, z_lip), pt(0.0, hlf, z_lip)],
        ),
        // face avant verticale = lèvre (normale +y)
        (
            (0.0, 1.0, 0.0),
            vec![pt(0.0, hlf, z_lip), pt(wlf, hlf, z_lip), pt(wlf, hlf, z0), pt(0.0, hlf, z0)],
        ),
        // côté gauche (normale -x) : pentagone de profil
        (
            (-1.0, 0.0, 0.0),
            vec![
                pt(0.0, 0.0, z0),
                pt(0.0, 0.0, z1),
                pt(0.0, t, z1),
                pt(0.0, hlf, z_lip),
                pt(0.0, hlf, z0),
            ],
        ),
        // côté droit (normale +x) : pentagone de profil
        (
            (1.0, 0.0, 0.0),
            vec![
                pt(wlf, 0.0, z0),
                pt(wlf, 0.0, z1),
                pt(wlf, t, z1),
                pt(wlf, hlf, z_lip),
                pt(wlf, hlf, z0),
            ],
        ),
    ];
    let faces = if corner { faces_corner } else { faces_simple };
    let mut faces = if inv {
        // miroir vertical : les normales suivent le même miroir (nz inversé)
        faces
            .into_iter()
            .map(|((nx, ny, nz), poly)| ((nx, ny, -nz), poly))
            .collect::<Vec<_>>()
    } else {
        faces
    };
    if inv {
        // le dessus plein de la pente inversée correspond au dessous de la
        // pente normale (non dessiné) : on l'ajoute après le miroir
        // (pt flippe z, donc z0 -> z1)
        faces.push((
            (0.0, 0.0, 1.0),
            vec![
                pt(0.0, 0.0, z0),
                pt(wlf, 0.0, z0),
                pt(wlf, hlf, z0),
                pt(0.0, hlf, z0),
            ],
        ));
    }
    faces
}

/// Texture pointillée de la rampe (surface texturée du plan « Sloped Bricks ») :
/// une grille de petits points sombres projetés sur le plan de la rampe,
/// uniquement si la rampe est visible et assez grande à l'écran.
fn draw_slope_texture_3d(
    painter: &egui::Painter,
    p: &Placement,
    wl: i32,
    hl: i32,
    z0: f32,
    z1: f32,
    color: Color32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
    cell: f32,
    inv: bool,
) {
    let t = 1.0_f32.min(hl as f32);
    let run = hl as f32 - t;
    if run <= 0.01 {
        return;
    }
    let bh = z1 - z0;
    let drop = slope_drop(bh, run, slope_angle_of(&p.piece_type));
    let z_lip = z1 - drop;
    // pente inversée : la rampe est en sous-face, jamais visible depuis la
    // caméra (toujours au-dessus) — pas de texture pointillée
    if inv {
        return;
    }
    // rampe visible ? normale (0, drop, run) tournée du même angle que le plateau
    let rnx = -drop * s;
    let rny = drop * c;
    if rnx + rny + VIEW_Z * run <= 0.0 {
        return;
    }
    let pt = |lx: f32, ly: f32, z: f32| {
        let (bx, by) = slope_map(p.x, p.y, p.rot, wl, hl, lx, ly);
        iso(bx, by, z)
    };
    // ne texturer que si la rampe est assez grande à l'écran
    let a = pt(0.0, t, z1);
    let b = pt(0.0, hl as f32, z_lip);
    if (b - a).length() < 24.0 {
        return;
    }
    let nu = (wl as f32 * 4.0).round().max(1.0) as i32; // 1 point / 0,25 stud
    let nv = (run * 4.0).round().max(1.0) as i32;
    let dot_r = (0.035 * cell).clamp(0.7_f32, 2.0_f32);
    let dot_col = shade(color, -30);
    for i in 0..nu {
        for j in 0..nv {
            let lx = (i as f32 + 0.5) / nu as f32 * wl as f32;
            let u = (j as f32 + 0.5) / nv as f32;
            let ly = t + u * run;
            let z = z1 - u * drop;
            painter.circle_filled(pt(lx, ly, z), dot_r, dot_col);
        }
    }
}

/// Dessine une brique phare 3D : brique avec un trou cylindrique traversant
/// les faces avant/arrière (axe local y), centré à mi-hauteur.
/// Diamètre du trou = 0,4 × largeur (8 LDU / 20 LDU d'après le plan LDU).
/// Le trou est rendu comme une ellipse sombre avec un effet de profondeur
/// (ellipse plus petite et plus foncée décalée vers l'intérieur).
fn draw_headlight_3d(
    painter: &egui::Painter,
    p: &Placement,
    wl: i32,
    hl: i32,
    z0: f32,
    z1: f32,
    color: Color32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
) {
    let wlf = wl as f32;
    let hlf = hl as f32;
    let pt = |lx: f32, ly: f32, z: f32| {
        let (bx, by) = slope_map(p.x, p.y, p.rot, wl, hl, lx, ly);
        iso(bx, by, z)
    };
    let stroke = Stroke::new(1.0_f32, bl(BL_BLACK));
    let zc = (z0 + z1) / 2.0;
    let r = 0.2 * wlf.min(hlf);
    const N: usize = 20;
    let tau = std::f32::consts::TAU;
    // cercle physiquement rond : composante z (couches) divisée par 1,2
    let circle = |rad: f32, ly: f32| -> Vec<Pos2> {
        (0..N)
            .map(|i| {
                let t = i as f32 / N as f32 * tau;
                pt(
                    wlf / 2.0 + rad * t.cos(),
                    ly,
                    zc + (rad / LAYER_IN_STUDS) * t.sin(),
                )
            })
            .collect()
    };

    // faces simples : dessus et côtés ±x (pas de trou)
    let simple_faces: [((f32, f32, f32), [Pos2; 4]); 3] = [
        (
            (0.0, 0.0, 1.0),
            [pt(0.0, 0.0, z1), pt(wlf, 0.0, z1), pt(wlf, hlf, z1), pt(0.0, hlf, z1)],
        ), // dessus
        (
            (1.0, 0.0, 0.0),
            [pt(wlf, 0.0, z1), pt(wlf, hlf, z1), pt(wlf, hlf, z0), pt(wlf, 0.0, z0)],
        ), // +x
        (
            (-1.0, 0.0, 0.0),
            [pt(0.0, 0.0, z1), pt(0.0, hlf, z1), pt(0.0, hlf, z0), pt(0.0, 0.0, z0)],
        ), // -x
    ];
    for ((nx, ny, nz), poly) in simple_faces {
        let rnx = nx * c - ny * s;
        let rny = nx * s + ny * c;
        if rnx + rny + VIEW_Z * nz <= 0.0 {
            continue;
        }
        let shade_amt = if nx == 0.0 && ny == 0.0 {
            0
        } else if rnx.abs() >= rny.abs() {
            -12
        } else {
            -25
        };
        painter.add(egui::Shape::convex_polygon(
            poly.to_vec(),
            shade(color, shade_amt),
            stroke,
        ));
    }

    // faces ±y avec le trou traversant
    for (ny, lyf) in [(1.0_f32, hlf), (-1.0_f32, 0.0_f32)] {
        let rnx = -ny * s;
        let rny = ny * c;
        if rnx + rny <= 0.0 {
            continue; // face dos à la caméra
        }
        let shade_amt = if rnx.abs() >= rny.abs() { -12 } else { -25 };
        let face = [
            pt(0.0, lyf, z1),
            pt(wlf, lyf, z1),
            pt(wlf, lyf, z0),
            pt(0.0, lyf, z0),
        ];
        painter.add(egui::Shape::convex_polygon(
            face.to_vec(),
            shade(color, shade_amt),
            stroke,
        ));
        // trou : disque sombre + liseré — même rendu que la vue GPU (pas de
        // faux cercle de « profondeur » décalé, qui débordait de l'ouverture
        // et dessinait une tache parasite sur la face)
        painter.add(egui::Shape::convex_polygon(
            circle(r, lyf),
            Color32::from_rgb(30, 30, 30),
            Stroke::NONE,
        ));
        painter.add(egui::Shape::convex_polygon(
            circle(r, lyf),
            Color32::TRANSPARENT,
            Stroke::new(1.5_f32, shade(color, -40)),
        ));
    }
}

/// Dessine une Technic Bar 3D : brique de largeur 1 (axe local x) et de
/// longueur N (axe local y), avec des **trous cylindriques traversants réels**
/// sur les grandes faces (±x local, ⌀ 0,6 stud comme les goupilles Technic),
/// positionnés **entre les tenons** (longueur − 1 trous : 1x2 → 1, 1x3 → 2,
/// 1x4 → 3…) et des tenons creux sur le dessus. Les trous sont de vrais
/// passages : on voit les parois internes du cylindre et ce qui se trouve
/// derrière la pièce à travers l'ouverture.
fn draw_technic_3d(
    painter: &egui::Painter,
    p: &Placement,
    wl: i32,
    hl: i32,
    z0: f32,
    z1: f32,
    color: Color32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
) {
    let wlf = wl as f32;
    let hlf = hl as f32;
    let pt = |lx: f32, ly: f32, z: f32| {
        let (bx, by) = slope_map(p.x, p.y, p.rot, wl, hl, lx, ly);
        iso(bx, by, z)
    };
    let stroke = Stroke::new(1.0_f32, bl(BL_BLACK));
    let zc = (z0 + z1) / 2.0;
    let r = 0.3 * wlf.min(hlf); // trou Technic : ⌀ 4,8 mm = 0,6 stud
    // rayon vertical en couches : 1 couche = 1,2 stud → trou physiquement
    // circulaire (même ⌀ 4,8 mm en y et en z)
    let rz = r / LAYER_IN_STUDS;
    let holes = piece_def(&p.piece_type)
        .map(|d| hole_positions(&d))
        .unwrap_or_default();
    let tau = std::f32::consts::TAU;

    // visibilité d'une normale locale : rotation pièce (rot) puis plateau
    let vis = |nx: f32, ny: f32, nz: f32| -> (bool, f32, f32) {
        let (bx, by) = rot_normal(p.rot, nx, ny);
        let rnx = bx * c - by * s;
        let rny = bx * s + by * c;
        (rnx + rny + VIEW_Z * nz > 0.0, rnx, rny)
    };
    let shade_v = |rnx: f32, rny: f32| -> i32 {
        if rnx.abs() >= rny.abs() {
            -12
        } else {
            -25
        }
    };

    // grandes faces ±x avec les trous traversants
    for (nx, xf) in [(-1.0_f32, 0.0_f32), (1.0_f32, wlf)] {
        let (v, rnx, rny) = vis(nx, 0.0, 0.0);
        if !v {
            continue; // face dos à la caméra
        }
        let face_col = shade(color, shade_v(rnx, rny));

        // 0) intérieur sombre du trou (ombre portée) : sans cela, le fond du
        // plateau se voit à travers l'ouverture et le trou ressemble à une
        // tache grise. Les parois visibles sont dessinées par-dessus.
        for &hy in &holes {
            let circle: Vec<Pos2> = (0..20)
                .map(|i| {
                    let t = i as f32 / 20.0 * tau;
                    pt(xf, hy + r * t.cos(), zc + rz * t.sin())
                })
                .collect();
            painter.add(egui::Shape::convex_polygon(
                circle,
                shade(color, -170),
                Stroke::NONE,
            ));
        }

        // 1) parois internes des trous (visibles à travers l'ouverture) :
        // cylindre d'axe local x, normale entrante (0, -cos t, -sin t)
        const NW: usize = 24;
        for &hy in &holes {
            for i in 0..NW {
                let t0 = i as f32 / NW as f32 * tau;
                let t1 = (i + 1) as f32 / NW as f32 * tau;
                let tm = (t0 + t1) / 2.0;
                // normale entrante de l'ellipse : ∝ (cos t, sin t · r/rz)
                if !vis(0.0, -tm.cos(), -tm.sin() * LAYER_IN_STUDS).0 {
                    continue;
                }
                let wall_col = shade(color, -110); // ombre portée dans le trou
                // paroi raccourcie (0,3 stud depuis la face visible) pour ne
                // pas déborder en rayures sur le dessus de la brique
                let wd = 0.3_f32;
                let (xa, xb) = if nx > 0.0 { (wlf - wd, wlf) } else { (0.0, wd) };
                let quad = vec![
                    pt(xa, hy + r * t0.cos(), zc + rz * t0.sin()),
                    pt(xa, hy + r * t1.cos(), zc + rz * t1.sin()),
                    pt(xb, hy + r * t1.cos(), zc + rz * t1.sin()),
                    pt(xb, hy + r * t0.cos(), zc + rz * t0.sin()),
                ];
                painter.add(egui::Shape::convex_polygon(
                    quad,
                    wall_col,
                    Stroke::new(0.5_f32, wall_col),
                ));
            }
        }

        // 2) face trouée : bandes pleines entre les trous + contour des
        // trous (bandes haut/bas + tranches latérales autour du cercle)
        let mut rects: Vec<(f32, f32, f32, f32)> = vec![]; // (ly0, ly1, za, zb)
        for i in 0..=holes.len() {
            let lo = if i == 0 { 0.0 } else { holes[i - 1] + r };
            let hi = if i == holes.len() { hlf } else { holes[i] - r };
            if hi > lo {
                rects.push((lo, hi, z0, z1)); // bande pleine entre deux trous
            }
        }
        for &hy in &holes {
            rects.push((hy - r, hy + r, z0, zc - rz)); // sous le trou
            rects.push((hy - r, hy + r, zc + rz, z1)); // au-dessus du trou
            const NS: usize = 24;
            for j in 0..NS {
                let za = zc - rz + 2.0 * rz * j as f32 / NS as f32;
                let zb = za + 2.0 * rz / NS as f32;
                let dz = (za + zb) / 2.0 - zc;
                // cercle physique : (dy/r)² + (dz/rz)² = 1 → dy = r·√(1 − (dz/rz)²)
                let dx = r * (1.0 - (dz / rz) * (dz / rz)).max(0.0).sqrt();
                rects.push((hy - r, hy - dx, za, zb)); // à gauche du cercle
                rects.push((hy + dx, hy + r, za, zb)); // à droite du cercle
            }
        }
        for (ly0, ly1, za, zb) in rects {
            if ly1 - ly0 < 0.001 || zb - za < 0.001 {
                continue;
            }
            painter.add(egui::Shape::convex_polygon(
                vec![
                    pt(xf, ly0, za),
                    pt(xf, ly1, za),
                    pt(xf, ly1, zb),
                    pt(xf, ly0, zb),
                ],
                face_col,
                Stroke::NONE,
            ));
        }
        // liseré des ouvertures
        for &hy in &holes {
            let circle: Vec<Pos2> = (0..20)
                .map(|i| {
                    let t = i as f32 / 20.0 * tau;
                    pt(xf, hy + r * t.cos(), zc + rz * t.sin())
                })
                .collect();
            painter.add(egui::Shape::convex_polygon(
                circle,
                Color32::TRANSPARENT,
                Stroke::new(1.2_f32, shade(color, -40)),
            ));
        }
    }

    // dessus
    if vis(0.0, 0.0, 1.0).0 {
        painter.add(egui::Shape::convex_polygon(
            vec![
                pt(0.0, 0.0, z1),
                pt(wlf, 0.0, z1),
                pt(wlf, hlf, z1),
                pt(0.0, hlf, z1),
            ],
            color,
            stroke,
        ));
    }
    // extrémités ±y (faces courtes, sans trou)
    for (ny, lyf) in [(-1.0_f32, 0.0_f32), (1.0_f32, hlf)] {
        let (v, rnx, rny) = vis(0.0, ny, 0.0);
        if !v {
            continue;
        }
        painter.add(egui::Shape::convex_polygon(
            vec![
                pt(0.0, lyf, z1),
                pt(wlf, lyf, z1),
                pt(wlf, lyf, z0),
                pt(0.0, lyf, z0),
            ],
            shade(color, shade_v(rnx, rny)),
            stroke,
        ));
    }

    // tenons creux sur le dessus
    for sx in 0..wl {
        for sy in 0..hl {
            let (bx, by) =
                slope_map(p.x, p.y, p.rot, wl, hl, sx as f32 + 0.5, sy as f32 + 0.5);
            draw_stud_3d(painter, iso, bx, by, z1, color, c, s, true);
        }
    }
}

/// Dessine un tenon 3D : mini-cylindre posé sur `z_top`, avec le logo « DUBO »
/// dessiné dessus quand il est assez grand à l'écran.
/// Proportions réelles : rayon 0,3 stud (⌀ 4,8 mm / pas 8 mm), hauteur 1,8 mm.
fn draw_stud_3d(
    painter: &egui::Painter,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    cx: f32,
    cy: f32,
    z_top: f32,
    color: Color32,
    c: f32,
    s: f32,
    hollow: bool,
) {
    let r = STUD_RADIUS_STUDS;
    let z_stud = z_top + STUD_HEIGHT_LAYERS;
    // côté du tenon : segments visibles uniquement
    for i in 0..STUD_SEGMENTS {
        let t0 = i as f32 / STUD_SEGMENTS as f32 * std::f32::consts::TAU;
        let t1 = (i + 1) as f32 / STUD_SEGMENTS as f32 * std::f32::consts::TAU;
        let tm = (t0 + t1) / 2.0;
        let nx = tm.cos();
        let ny = tm.sin();
        let rnx = nx * c - ny * s;
        let rny = nx * s + ny * c;
        if rnx + rny <= 0.0 {
            continue;
        }
        let dot = (rnx + rny) / 1.4142;
        let shade_amt = (-25.0 + 15.0 * dot).round() as i32;
        let seg_color = shade(color, shade_amt);
        let quad = [
            iso(cx + r * t0.cos(), cy + r * t0.sin(), z_stud),
            iso(cx + r * t1.cos(), cy + r * t1.sin(), z_stud),
            iso(cx + r * t1.cos(), cy + r * t1.sin(), z_top),
            iso(cx + r * t0.cos(), cy + r * t0.sin(), z_top),
        ];
        fill_quad(painter, quad, seg_color);
    }
    // dessus du tenon
    let top: Vec<Pos2> = (0..STUD_SEGMENTS)
        .map(|i| {
            let t = i as f32 / STUD_SEGMENTS as f32 * std::f32::consts::TAU;
            iso(cx + r * t.cos(), cy + r * t.sin(), z_stud)
        })
        .collect();
    painter.add(egui::Shape::convex_polygon(
        top,
        shade(color, 12),
        Stroke::new(1.0_f32, bl(BL_BLACK)),
    ));
    // logo « DUBO » si le tenon est assez grand à l'écran (pas sur un tenon creux)
    if hollow {
        // tenon creux : effet tube — fond sombre au fond du trou, paroi
        // interne visible (segments dont la normale entrante fait face à la
        // caméra) ombrée, puis liseré du bord.
        let rh = r * 0.5;
        let depth = 0.15_f32; // profondeur visuelle du trou (unités z)
        let z_bot = z_stud - depth;
        let tau = std::f32::consts::TAU;
        // 1) fond sombre du trou
        let bottom: Vec<Pos2> = (0..STUD_SEGMENTS)
            .map(|i| {
                let t = i as f32 / STUD_SEGMENTS as f32 * tau;
                iso(cx + rh * t.cos(), cy + rh * t.sin(), z_bot)
            })
            .collect();
        painter.add(egui::Shape::convex_polygon(
            bottom,
            Color32::from_rgb(18, 18, 18),
            Stroke::NONE,
        ));
        // 2) paroi interne visible à travers l'ouverture
        for i in 0..STUD_SEGMENTS {
            let t0 = i as f32 / STUD_SEGMENTS as f32 * tau;
            let t1 = (i + 1) as f32 / STUD_SEGMENTS as f32 * tau;
            let tm = (t0 + t1) / 2.0;
            // normale entrante du segment, tournée comme le plateau
            let nx = -tm.cos();
            let ny = -tm.sin();
            let rnx = nx * c - ny * s;
            let rny = nx * s + ny * c;
            if rnx + rny <= 0.0 {
                continue; // segment dos à la caméra
            }
            let dot = (rnx + rny) / 1.4142;
            // paroi assombrie (ombre portée dans le trou) avec légère
            // variation selon l'orientation
            let wall_col = shade(color, -120 + (40.0 * dot) as i32);
            let quad = vec![
                iso(cx + rh * t0.cos(), cy + rh * t0.sin(), z_stud),
                iso(cx + rh * t1.cos(), cy + rh * t1.sin(), z_stud),
                iso(cx + rh * t1.cos(), cy + rh * t1.sin(), z_bot),
                iso(cx + rh * t0.cos(), cy + rh * t0.sin(), z_bot),
            ];
            painter.add(egui::Shape::convex_polygon(
                quad,
                wall_col,
                Stroke::new(0.5_f32, wall_col),
            ));
        }
        // 3) liseré du bord du trou
        let hole_top: Vec<Pos2> = (0..STUD_SEGMENTS)
            .map(|i| {
                let t = i as f32 / STUD_SEGMENTS as f32 * tau;
                iso(cx + rh * t.cos(), cy + rh * t.sin(), z_stud)
            })
            .collect();
        painter.add(egui::Shape::convex_polygon(
            hole_top,
            Color32::TRANSPARENT,
            Stroke::new(1.0_f32, shade(color, -40)),
        ));
        return;
    }
    let center_px = iso(cx, cy, z_stud);
    let edge_px = iso(cx + r, cy, z_stud);
    let radius_px = (edge_px - center_px).length();
    if radius_px > 6.0 {
        let lum =
            0.299 * color.r() as f32 + 0.587 * color.g() as f32 + 0.114 * color.b() as f32;
        let text_color = if lum > 150.0 { bl(BL_BLACK) } else { bl(BL_WHITE) };
        let font_size = (radius_px * 0.5).clamp(3.0_f32, 8.0_f32);
        painter.text(
            center_px,
            egui::Align2::CENTER_CENTER,
            "DUBO",
            egui::FontId::proportional(font_size),
            text_color,
        );
    }
}

/// Dessine un aperçu 2D (vue de dessus) d'une pièce dans un rect donné.
fn draw_piece_preview(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    w: i32,
    h: i32,
    kind: Kind,
    color: Color32,
    rot: i32,
    smooth: bool,
    name: &str,
) {
    let (dw, dh) = if matches!(norm_rot(rot), 90 | 270) && w != h { (h, w) } else { (w, h) };
    let max_w = (rect.width() - 16.0).max(10.0);
    let max_h = (rect.height() - 16.0).max(10.0);
    let scale = (max_w / dw as f32).min(max_h / dh as f32).min(22.0_f32);
    let pr = egui::Rect::from_center_size(
        rect.center(),
        egui::vec2(dw as f32 * scale, dh as f32 * scale),
    );
    let stroke = Stroke::new(1.5_f32, bl(BL_BLACK));
    let zero = egui::CornerRadius::ZERO;
    if kind == Kind::Gear {
        let g = gear_geom(dw);
        let sc = ((rect.width() - 16.0) / (2.0 * g.r_tip))
            .min((rect.height() - 16.0) / (2.0 * g.r_tip))
            .max(2.0);
        draw_gear_2d(
            ui.painter(),
            rect.center().x,
            rect.center().y,
            dw,
            sc,
            rect.center(),
            0.0,
            color,
            true,
            smooth,
        );
        return;
    }
    if is_connecteur_3651(name) {
        // connecteur 3651 vu de dessus (repère local via rot_map)
        let pt = |lx: f32, ly: f32| {
            let (bx, by) = rot_map(rot, w as f32, h as f32, lx, ly);
            egui::pos2(pr.min.x + bx * scale, pr.min.y + by * scale)
        };
        draw_c3651_dessus(
            ui.painter(),
            &pt,
            scale,
            color,
            stroke,
            Stroke::new(1.0_f32, bl(BL_BLACK)),
            Stroke::new(1.0_f32, Color32::from_black_alpha(120)),
        );
        return;
    }
    if is_bague_collerettes(name) {
        // bague à collerettes 3713 : aperçu de dessus (profil étagé +
        // trou traversant caché en pointillés)
        let pt = |lx: f32, ly: f32| {
            let (bx, by) = rot_map(rot, 1.0, 1.0, lx, ly + 0.5);
            egui::pos2(pr.min.x + bx * scale, pr.min.y + by * scale)
        };
        draw_bc_dessus(
            ui.painter(),
            &pt,
            color,
            stroke,
            Stroke::new(1.0_f32, Color32::from_black_alpha(120)),
        );
        return;
    }
    if kind == Kind::Axle {
        // tige Technic vue de dessus : baguette + sections cruciformes
        let (diam, stop) = axle_spec(name);
        draw_axle_2d(
            ui.painter(),
            pr.min.x,
            pr.min.y,
            dw,
            dh,
            scale,
            diam,
            stop,
            color,
            rect.center(),
            0.0,
            rot,
        );
        return;
    }
    if kind == Kind::Pin {
        // pin vu de dessus (friction ou connecteur double embout)
        draw_pin_2d(ui.painter(), pr.min.x, pr.min.y, dw, dh, scale, color, rect.center(), 0.0, rot, name);
        return;
    }
    if kind == Kind::Rack {
        // crémaillière vue de dessus : barre + dents traversantes
        draw_rack_2d(ui.painter(), pr.min.x, pr.min.y, dw, dh, scale, color, rect.center(), 0.0, rot);
        return;
    }
    if is_plaque_jumper(name) {
        // plaque jumper 15573 : aperçu de dessus (tenon central creux +
        // rainure en pointillés)
        let pt = |lx: f32, ly: f32| {
            let (bx, by) = rot_map(rot, w as f32, h as f32, lx, ly);
            egui::pos2(pr.min.x + bx * scale, pr.min.y + by * scale)
        };
        draw_pj_dessus(
            ui.painter(),
            &pt,
            w as f32,
            h as f32,
            color,
            stroke,
            Stroke::new(1.0_f32, Color32::from_black_alpha(120)),
            STUD_RADIUS_STUDS * scale,
            shade(color, 10),
            Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
            Color32::from_rgb(30, 30, 30),
        );
        return;
    }
    if is_plaque_technic(name) {
        // plaque Technic 32001 : aperçu de dessus (emprise 2x6, tenons,
        // trous traversants sur la ligne médiane + tubes en pointillés)
        let pt = |lx: f32, ly: f32| {
            let (bx, by) = rot_map(rot, w as f32, h as f32, lx, ly);
            egui::pos2(pr.min.x + bx * scale, pr.min.y + by * scale)
        };
        draw_pt_dessus(
            ui.painter(),
            &pt,
            w as f32,
            h as f32,
            color,
            stroke,
            STUD_RADIUS_STUDS * scale,
            shade(color, 10),
            Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
            PT_TROU_R * scale,
            Color32::from_rgb(30, 30, 30),
            PT_TUBE_R * scale,
            Stroke::new(1.0_f32, Color32::from_black_alpha(120)),
            !smooth,
        );
        return;
    }
    if is_plaque_clip(name) {
        // plaque clip 4085b : aperçu de dessus centré sur l'emprise
        // étendue — le clip déborde de 0,7 stud du côté local -y
        let Some(d) = piece_def(name) else {
            return;
        };
        let (wl, hl) = (d.w as f32, d.h as f32);
        let (mnx, mxx, mny, mxy) = emprise_clip_pc(rot, wl, hl);
        let sc = ((rect.width() - 16.0) / (mxx - mnx).max(0.5))
            .min((rect.height() - 16.0) / (mxy - mny).max(0.5))
            .clamp(4.0, 22.0);
        let ox = rect.center().x - (mnx + (mxx - mnx) / 2.0) * sc;
        let oy = rect.center().y - (mny + (mxy - mny) / 2.0) * sc;
        let pt = |lx: f32, ly: f32| {
            let (bx, by) = rot_map(rot, wl, hl, lx, ly);
            egui::pos2(ox + bx * sc, oy + by * sc)
        };
        draw_pc_dessus(
            ui.painter(),
            &pt,
            color,
            stroke,
            (sc * STUD_RADIUS_STUDS).max(2.0),
            shade(color, 10),
            Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
        );
        return;
    }
    if is_plaque_bisautee(name) {
        // plaque biseautée 2450 : aperçu de dessus (pentagone + 6 tenons)
        let pt = |lx: f32, ly: f32| {
            let (bx, by) = rot_map(rot, w as f32, h as f32, lx, ly);
            egui::pos2(pr.min.x + bx * scale, pr.min.y + by * scale)
        };
        draw_pb_dessus(
            ui.painter(),
            &pt,
            color,
            stroke,
            Stroke::new(1.0_f32, bl(BL_BLACK)),
            STUD_RADIUS_STUDS * scale,
            shade(color, 10),
            Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
        );
        return;
    }
    if is_pente_double(name) {
        // pente double 3300 : aperçu de dessus (deux versants + faîtage)
        let pt = |lx: f32, ly: f32| {
            let (bx, by) = rot_map(rot, w as f32, h as f32, lx, ly);
            egui::pos2(pr.min.x + bx * scale, pr.min.y + by * scale)
        };
        draw_pdouble_dessus(
            ui.painter(),
            &pt,
            w as f32,
            h as f32,
            color,
            stroke,
            Stroke::new(1.0_f32, bl(BL_BLACK)),
        );
        return;
    }
    if kind == Kind::Slope || kind == Kind::SlopeInv {
        // aperçu en coin : côté haut à gauche, rampe vers la droite
        // (miroir horizontal pour la pente inversée)
        let inv = kind == Kind::SlopeInv;
        let (ta, tb, tc) = if inv {
            // miroir vertical : plat en haut, rampe en sous-face montant vers la droite
            (
                egui::pos2(pr.min.x, pr.min.y),
                egui::pos2(pr.min.x, pr.max.y),
                egui::pos2(pr.max.x, pr.min.y),
            )
        } else {
            (
                egui::pos2(pr.min.x, pr.max.y),
                egui::pos2(pr.min.x, pr.min.y),
                egui::pos2(pr.max.x, pr.max.y),
            )
        };
        let tri = vec![ta, tb, tc];
        ui.painter().add(egui::Shape::convex_polygon(tri, color, stroke));
        if slope_corner_applicable(name, dw as f32, dh as f32) {
            // double rampe : arête de hanche diagonale depuis le coin haut
            // vers le milieu du bord opposé, pour distinguer l'icône
            let mil = ta + (tc - ta) * 0.5;
            ui.painter().line_segment(
                [tb, mil],
                Stroke::new(1.0_f32, Color32::from_black_alpha(120)),
            );
        }
        if !inv {
            // texture pointillée (surface texturée de la rampe)
            let dot_col = shade(color, -30);
            for i in 0..4 {
                for j in 0..4 {
                    let u = (i as f32 + 0.5) / 4.0 * 0.85;
                    let v = (j as f32 + 0.5) / 4.0 * 0.85;
                    if u + v > 0.9 {
                        continue;
                    }
                    let dp = ta + (tb - ta) * u + (tc - ta) * v;
                    ui.painter().circle_filled(dp, 1.0, dot_col);
                }
            }
        }
        // tenons : bande arrière pour la pente normale, bord supérieur plein
        // pour l'inversée
        let scs: Vec<Pos2> = if inv {
            vec![
                egui::pos2(pr.min.x + pr.width() * 0.25, pr.min.y + scale * 0.2),
                egui::pos2(pr.min.x + pr.width() * 0.75, pr.min.y + scale * 0.2),
            ]
        } else {
            vec![egui::pos2(pr.min.x + scale * 0.5, pr.min.y + scale * 0.5)]
        };
        for sc in scs {
            ui.painter().circle_stroke(
                sc,
                (scale * 0.3).max(2.0),
                Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
            );
        }
    } else if kind == Kind::Round || kind == Kind::RoundPlate {
        // aperçu ellipse (cylindre vu de dessus) — rayon plein : les tenons
        // des cases d'angle (rond 2x2) affleurent le bord sans le couper
        let ra = (pr.width() / 2.0).max(2.0);
        let rb = (pr.height() / 2.0).max(2.0);
        let ccx = pr.center().x;
        let ccy = pr.center().y;
        let ellipse: Vec<Pos2> = (0..32)
            .map(|i| {
                let t = i as f32 / 32.0 * std::f32::consts::TAU;
                egui::pos2(ccx + ra * t.cos(), ccy + rb * t.sin())
            })
            .collect();
        ui.painter().add(egui::Shape::convex_polygon(ellipse, color, stroke));
        if is_tire(name) {
            // pneu : trou central sombre (anneau)
            let inner: Vec<Pos2> = (0..32)
                .map(|i| {
                    let t = i as f32 / 32.0 * std::f32::consts::TAU;
                    egui::pos2(ccx + ra * 0.55 * t.cos(), ccy + rb * 0.55 * t.sin())
                })
                .collect();
            ui.painter().add(egui::Shape::convex_polygon(
                inner,
                Color32::from_rgb(30, 30, 30),
                Stroke::NONE,
            ));
        }
        if !smooth {
            let seuil = seuil_tenons_rond(dw as f32, dh as f32);
            for sx in 0..dw {
                for sy in 0..dh {
                    let lx = sx as f32 + 0.5;
                    let ly = sy as f32 + 0.5;
                    let ex = (lx - dw as f32 / 2.0) / (dw as f32 / 2.0);
                    let ey = (ly - dh as f32 / 2.0) / (dh as f32 / 2.0);
                    if ex * ex + ey * ey <= seuil {
                        let c = egui::pos2(pr.min.x + lx * scale, pr.min.y + ly * scale);
                        ui.painter().circle_stroke(
                            c,
                            (scale * 0.3).max(2.0),
                            Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                        );
                    }
                }
            }
        }
    } else if kind == Kind::PlateHole {
        // aperçu plaque trouée 3176 : empreinte arrondie (demi-disque en bas),
        // tenons sur les rangées plates, trou vertical sombre dans l'arrondi
        let wlf = dw as f32;
        let hlf = dh as f32;
        let r_arr = wlf / 2.0;
        let y_arr = hlf - r_arr;
        let pt = |lx: f32, ly: f32| egui::pos2(pr.min.x + lx * scale, pr.min.y + ly * scale);
        let mut poly: Vec<Pos2> = vec![pt(0.0, 0.0), pt(wlf, 0.0), pt(wlf, y_arr)];
        const NA: i32 = 20;
        for i in 0..=NA {
            let a = i as f32 / NA as f32 * std::f32::consts::PI;
            poly.push(pt(wlf / 2.0 + r_arr * a.cos(), y_arr + r_arr * a.sin()));
        }
        poly.push(pt(0.0, y_arr));
        ui.painter().add(egui::Shape::convex_polygon(poly, color, stroke));
        if !smooth {
            for sx in 0..dw {
                for sy in 0..dh {
                    let ly = sy as f32 + 0.5;
                    if ly >= y_arr {
                        continue;
                    }
                    let c = pt(sx as f32 + 0.5, ly);
                    ui.painter().circle_stroke(
                        c,
                        (scale * 0.3).max(2.0),
                        Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                    );
                }
            }
        }
        let cc = pt(wlf / 2.0, hlf - r_arr / 2.0);
        ui.painter()
            .circle_filled(cc, (scale * 0.3).max(2.0), Color32::from_rgb(30, 30, 30));
    } else if kind == Kind::Winch {
        // aperçu treuil 73037 : dessin de dessus en repère local (via
        // rot_map), centré sur l'emprise étendue — la manivelle déborde
        // en +y local
        let Some(d) = piece_def(name) else {
            return;
        };
        let (wl, hl) = (d.w as f32, d.h as f32);
        let he = hl * WINCH_PIN_B;
        let mut mnx = f32::INFINITY;
        let mut mxx = f32::NEG_INFINITY;
        let mut mny = f32::INFINITY;
        let mut mxy = f32::NEG_INFINITY;
        for (lx, ly) in [(0.0, 0.0), (wl, 0.0), (wl, he), (0.0, he)] {
            let (bx, by) = rot_map(rot, wl, hl, lx, ly);
            mnx = mnx.min(bx);
            mxx = mxx.max(bx);
            mny = mny.min(by);
            mxy = mxy.max(by);
        }
        let sc = ((rect.width() - 16.0) / (mxx - mnx).max(0.5))
            .min((rect.height() - 16.0) / (mxy - mny).max(0.5))
            .clamp(4.0, 22.0);
        let ox = rect.center().x - (mnx + (mxx - mnx) / 2.0) * sc;
        let oy = rect.center().y - (mny + (mxy - mny) / 2.0) * sc;
        let pt = |lx: f32, ly: f32| {
            let (bx, by) = rot_map(rot, wl, hl, lx, ly);
            egui::pos2(ox + bx * sc, oy + by * sc)
        };
        draw_winch_dessus(
            ui.painter(),
            &pt,
            wl,
            hl,
            sc,
            color,
            !smooth,
            stroke,
            Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
        );
        return;
    } else if kind == Kind::Headlight {
        // aperçu brique phare : carré + trou central sombre
        ui.painter().rect_filled(pr, zero, color);
        ui.painter().rect_stroke(pr, zero, stroke, egui::StrokeKind::Middle);
        let hr = (0.2 * dw.min(dh) as f32 * scale).max(2.0);
        let ccx = pr.center().x;
        let ccy = pr.center().y;
        let hole: Vec<Pos2> = (0..20)
            .map(|i| {
                let t = i as f32 / 20.0 * std::f32::consts::TAU;
                egui::pos2(ccx + hr * t.cos(), ccy + hr * t.sin())
            })
            .collect();
        ui.painter().add(egui::Shape::convex_polygon(
            hole,
            Color32::from_rgb(30, 30, 30),
            Stroke::new(1.0_f32, shade(color, -40)),
        ));
    } else if kind == Kind::Pin {
        // aperçu pin : emprise + corps (bandes du profil)
        draw_pin_2d(ui.painter(), pr.min.x, pr.min.y, dw, dh, scale, color, pr.center(), 0.0, rot, name);
    } else if kind == Kind::Rack {
        // aperçu crémaillière : rectangle + dents traversantes
        draw_rack_2d(ui.painter(), pr.min.x, pr.min.y, dw, dh, scale, color, pr.center(), 0.0, rot);
    } else if kind == Kind::Technic {
        // aperçu brique Technic : rectangle + tenons creux (anneau + trou sombre)
        ui.painter().rect_filled(pr, zero, color);
        ui.painter().rect_stroke(pr, zero, stroke, egui::StrokeKind::Middle);
        for sx in 0..dw {
            for sy in 0..dh {
                let cc = egui::pos2(
                    pr.min.x + (sx as f32 + 0.5) * scale,
                    pr.min.y + (sy as f32 + 0.5) * scale,
                );
                let sr = (scale * 0.3).max(2.0);
                ui.painter().circle_stroke(
                    cc,
                    sr,
                    Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                );
                ui.painter()
                    .circle_filled(cc, sr * 0.5, Color32::from_rgb(30, 30, 30));
            }
        }
    } else if kind == Kind::HingeMale || kind == Kind::HingeFemale {
        // charnière vue de dessus : rectangle + tenons + tige/douille au bout
        ui.painter().rect_filled(pr, zero, color);
        ui.painter().rect_stroke(pr, zero, stroke, egui::StrokeKind::Middle);
        if !smooth {
            for sx in 0..dw {
                for sy in 0..dh {
                    let c = egui::pos2(
                        pr.min.x + (sx as f32 + 0.5) * scale,
                        pr.min.y + (sy as f32 + 0.5) * scale,
                    );
                    ui.painter().circle_stroke(
                        c,
                        (scale * 0.3).max(2.0),
                        Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                    );
                }
            }
        }
        // barillet planté au coin (géométrie 3830/3831) : mâle coin (0,0),
        // femelle coin (0,h) — le cadre de l'aperçu est toujours aux dims
        // non tournées
        let d = piece_def(name).expect("pièce inconnue");
        let (lx, ly) = hinge_anchor_local(kind, &d);
        let cc = egui::pos2(pr.min.x + lx * scale, pr.min.y + ly * scale);
        if kind == Kind::HingeMale {
            let r = (0.41 * scale).max(2.0);
            ui.painter().circle_filled(cc, r, shade(color, -25));
            ui.painter().circle_stroke(
                cc,
                r,
                Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
            );
        } else {
            ui.painter().circle_filled(
                cc,
                (0.3 * scale).max(2.0),
                Color32::from_rgb(30, 30, 30),
            );
            ui.painter().circle_stroke(
                cc,
                (0.35 * scale).max(2.0),
                Stroke::new((0.1 * scale).max(1.5), shade(color, -35)),
            );
        }
    } else {
        ui.painter().rect_filled(pr, zero, color);
        ui.painter().rect_stroke(pr, zero, stroke, egui::StrokeKind::Middle);
        if !smooth {
            for sx in 0..dw {
                for sy in 0..dh {
                    let c = egui::pos2(
                        pr.min.x + (sx as f32 + 0.5) * scale,
                        pr.min.y + (sy as f32 + 0.5) * scale,
                    );
                    ui.painter().circle_stroke(
                        c,
                        (scale * 0.3).max(2.0),
                        Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                    );
                }
            }
        }
    }
}

/// Thème flat design basé sur la palette BrickLink : aplats de couleur,
/// coins droits, pas d'ombres.
fn apply_flat_theme(ctx: &egui::Context) {
    let black = bl(BL_BLACK);
    let white = bl(BL_WHITE);
    let blue = bl(BL_BLUE);
    let red = bl(BL_RED);
    let yellow = bl(BL_YELLOW);
    let dbg = bl(BL_DBG);
    let zero = egui::CornerRadius::ZERO;

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = black;
    visuals.window_fill = black;
    visuals.extreme_bg_color = Color32::from_rgb(0x21, 0x21, 0x21);
    visuals.faint_bg_color = Color32::from_rgb(0x3A, 0x3A, 0x3A);
    visuals.window_corner_radius = zero;
    visuals.menu_corner_radius = zero;
    visuals.override_text_color = Some(white);
    visuals.hyperlink_color = yellow;
    visuals.selection.bg_fill = blue.linear_multiply(0.6);
    visuals.selection.stroke = Stroke::new(1.0_f32, white);

    visuals.widgets.noninteractive.bg_fill = black;
    visuals.widgets.noninteractive.weak_bg_fill = black;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, dbg);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, white);
    visuals.widgets.noninteractive.corner_radius = zero;

    visuals.widgets.inactive.bg_fill = Color32::from_rgb(0x3D, 0x3D, 0x3D);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(0x3D, 0x3D, 0x3D);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, dbg);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, white);
    visuals.widgets.inactive.corner_radius = zero;

    visuals.widgets.hovered.bg_fill = blue;
    visuals.widgets.hovered.weak_bg_fill = blue;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, blue);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, white);
    visuals.widgets.hovered.corner_radius = zero;

    visuals.widgets.active.bg_fill = red;
    visuals.widgets.active.weak_bg_fill = red;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, red);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, white);
    visuals.widgets.active.corner_radius = zero;

    visuals.widgets.open.bg_fill = blue;
    visuals.widgets.open.weak_bg_fill = blue;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, blue);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, white);
    visuals.widgets.open.corner_radius = zero;

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.window_margin = egui::Margin::same(10);
    ctx.set_style(style);
}

#[derive(PartialEq, Clone, Copy)]
enum Tool {
    Add,
    Remove,
    Rotate,
    Move,
}

#[derive(PartialEq, Clone, Copy)]
enum MainTab {
    Builder,
    Creation,
    Stock,
}

#[derive(PartialEq, Clone, Copy)]
enum ListView {
    Pieces,
    Used,
}

#[derive(Clone)]
struct StockEntry {
    piece_type: String,
    color: String,
    qty: i32,
}

/// Critère de tri de la page stock.
#[derive(Clone, Copy, PartialEq)]
enum StockSort {
    Name,
    Category,
    Color,
    Qty,
    Dispo,
}

impl StockSort {
    fn label(self) -> &'static str {
        match self {
            StockSort::Name => "Nom (A-Z)",
            StockSort::Category => "Catégorie",
            StockSort::Color => "Couleur",
            StockSort::Qty => "Quantité",
            StockSort::Dispo => "Disponibles",
        }
    }
}

struct LegoApp {
    model: Vec<Placement>,
    tool: Tool,
    category: Kind,
    piece_idx: usize,
    custom_w: i32,
    custom_h: i32,
    custom_active: bool,
    /// Hauteur paramétrée des pentes (en briques, 1,0 = 1 brique).
    custom_height: f32,
    /// Angle de rampe paramétré des pentes (degrés, 32° par défaut).
    custom_angle: f32,
    /// Double rampe (pente « coin ») en saisie libre : plat 1×1 au coin
    /// arrière-gauche, pentes sur les faces avant et droite.
    custom_corner: bool,
    /// Variante inversée de la pente en saisie libre.
    custom_inv: bool,
    plate_mode: bool,
    /// Variante lisse (sans tenons) de la pièce courante (plaques uniquement).
    lisse: bool,
    /// Variante « Technic » (trous verticaux entre les tenons) de la plaque
    /// courante : largeur bloquée à 2, longueur libre (plaques 2xN type 32001).
    technic: bool,
    /// Variante « 2 trous » (un trou sous chaque tenon) — Technic Bar uniquement.
    trous2: bool,
    color_idx: usize,
    rot: i32,
    layer: i32,
    /// Pièce mise en évidence depuis l'inventaire (indice dans le modèle) :
    /// contour jaune dans la vue 2D, effacé au prochain clic sur la grille.
    focus: Option<usize>,
    /// Pièce en cours de déplacement : (id, décalage x, décalage y du clic
    /// de saisie par rapport à l'origine de la pièce).
    moving: Option<(String, i32, i32)>,
    view_3d: bool,
    board_angle: f32,
    zoom_3d: f32,
    size_popup_open: bool,
    main_tab: MainTab,
    list_tab: ListView,
    show_left: bool,
    show_right: bool,
    /// Liste de sélection du stock dans le panneau gauche (vue Design).
    show_stock_list: bool,
    stock: Vec<StockEntry>,
    stock_qty: i32,
    /// Recherche texte de la page stock (nom de pièce ou couleur).
    stock_search: String,
    /// Tri courant de la page stock.
    stock_sort: StockSort,
    /// Page courante de la pagination du stock (0-based).
    stock_page: usize,
    /// Index de l'entrée de stock sélectionnée dans le menu Design.
    design_sel: Option<usize>,
    /// Recherche texte du panneau stock de la vue Design.
    design_search: String,
    status: String,
    status_error: bool,
    /// Rendu 3D logiciel (peintre egui) au lieu du GPU OpenGL — le GPU
    /// est le mode par défaut, cette case l'active à la demande.
    sans_gpu: bool,
    gl_shared: Arc<Mutex<gl3d::Shared>>,
    gl_cb: Arc<dyn std::any::Any + Send + Sync>,
    gl_cache_key: u64,
    gl_cache_verts: Arc<Vec<f32>>,
    gl_cache_verts_trans: Arc<Vec<f32>>,
}

impl LegoApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply_flat_theme(&cc.egui_ctx);
        // charge le stock persisté dans la base de données SQLite
        let stock: Vec<StockEntry> = load_stock_db(&default_db_path())
            .into_iter()
            .map(|(piece_type, color, qty)| StockEntry {
                piece_type,
                color,
                qty,
            })
            .collect();
        let gl_shared = Arc::new(Mutex::new(gl3d::Shared::default()));
        let gl_cb = gl3d::make_callback(gl_shared.clone());
        Self {
            model: vec![],
            tool: Tool::Add,
            category: Kind::Brick,
            piece_idx: 6, // Brique 2x4
            custom_w: 2,
            custom_h: 4,
            custom_active: false,
            custom_height: 1.0,
            custom_angle: SLOPE_ANGLE_DEFAULT,
            custom_corner: false,
            custom_inv: false,
            plate_mode: false,
            lisse: false,
            technic: false,
            trous2: false,
            color_idx: 0, // Rouge
            rot: 0,
            layer: 0,
            focus: None,
            moving: None,
            view_3d: false,
            board_angle: 0.0,
            zoom_3d: 1.0,
            size_popup_open: false,
            main_tab: MainTab::Builder,
            list_tab: ListView::Pieces,
            show_left: true,
            show_right: true,
            show_stock_list: true,
            stock,
            stock_qty: 1,
            stock_search: String::new(),
            stock_sort: StockSort::Name,
            stock_page: 0,
            design_sel: None,
            design_search: String::new(),
            status: String::new(),
            status_error: false,
            sans_gpu: false, // GPU par défaut
            gl_shared,
            gl_cb,
            gl_cache_key: 0,
            gl_cache_verts: Arc::new(Vec::new()),
            gl_cache_verts_trans: Arc::new(Vec::new()),
        }
    }

    /// Kind de la catégorie courante : dans la catégorie fusionnée
    /// Briques & Plaques, le mode brique/plaque décide du kind.
    fn current_kind(&self) -> Kind {
        match self.category {
            Kind::Brick => {
                // dans « Briques & Plaques », la plaque trouée 3176 a son
                // propre type (préfixe, règles, hauteur) dès que son preset
                // est choisi — comme la clôture dans Spéciales
                if PIECES.get(self.piece_idx).map(|(_, d)| d.kind) == Some(Kind::PlateHole) {
                    Kind::PlateHole
                } else if self.plate_mode {
                    Kind::Plate
                } else {
                    Kind::Brick
                }
            }
            Kind::Round => {
                if self.plate_mode {
                    Kind::RoundPlate
                } else {
                    Kind::Round
                }
            }
            // dans « Spéciales », la clôture et le treuil ont leur propre type
            // (préfixe, règles de catégorie, hauteur) dès que leur preset
            // est choisi
            Kind::Headlight => {
                match PIECES.get(self.piece_idx).map(|(_, d)| d.kind) {
                    Some(Kind::Fence) => Kind::Fence,
                    Some(Kind::Winch) => Kind::Winch,
                    _ => Kind::Headlight,
                }
            }
            k => k,
        }
    }

    /// Préfixe de la catégorie courante : dans la catégorie fusionnée
    /// Briques & Plaques, le mode brique/plaque décide du préfixe (et donc
    /// de la hauteur figée : 1 ou 1/3).
    fn current_prefix(&self) -> &'static str {
        // variante « Pin connecteur » (3673) ou « Pin axe » (3749) préservée en
        // saisie libre : si le preset choisi est de ce type, le préfixe le reste
        if self.current_kind() == Kind::Pin {
            if let Some((n, _)) = PIECES.get(self.piece_idx) {
                if is_axle_pin(n) {
                    return "Pin axe";
                }
                if is_connecteur(n) {
                    return "Pin connecteur";
                }
            }
        }
        // variante « Plaque Technic » préservée en saisie libre (case
        // « Technic ») : trous verticaux entre les tenons, largeur 2
        if self.current_kind() == Kind::Plate && self.technic {
            return "Plaque Technic";
        }
        kind_prefix(self.current_kind())
    }

    /// Nom de la pièce sélectionnée. Dans le menu Design : uniquement une
    /// pièce du stock (entrée sélectionnée dans le panneau gauche). Dans les
    /// onglets Création/Stock : preset ou taille saisie librement (avec les
    /// règles de catégorie appliquées, ex. largeur Technic = 1).
    fn selected_piece(&self) -> String {
        if self.main_tab == MainTab::Builder {
            if let Some(i) = self.design_sel {
                if let Some(e) = self.stock.get(i) {
                    return e.piece_type.clone();
                }
            }
            return String::new();
        }
        if self.custom_active {
            let (w, h) =
                apply_category_rules(self.current_kind(), self.custom_w, self.custom_h);
            // variante lisse : « Plaque lisse 3x5 », « Plaque ronde lisse 2x2 »…
            let ck = self.current_kind();
            // variante « Technic » : plaque percée de trous verticaux entre
            // les tenons — largeur bloquée à 2 (plaques Technic réelles 2xN),
            // longueur libre
            let (w, h) = if self.technic && ck == Kind::Plate {
                (2, h)
            } else {
                (w, h)
            };
            if ck == Kind::Gear {
                // engrenage : nom par nombre de dents (emprise carrée = dents/8)
                return format!("Engrenage {} dents", w * 8);
            }
            let lisse_inf = if self.lisse && matches!(ck, Kind::Plate | Kind::RoundPlate) {
                " lisse"
            } else {
                ""
            };
            // variante « 2 trous » : « Technic Bar 1x6 (2 trous) »…
            let trous_inf = if self.trous2 && ck == Kind::Technic {
                if h == 1 {
                    " (1 trou)"
                } else {
                    " (2 trous)"
                }
            } else {
                ""
            };
            // pentes : variante inversée + hauteur paramétrée (« h<N> » en briques)
            // + angle de rampe (« a<N> » en degrés, omis si 32°) + double
            // rampe (« coin », omis sinon) — dans cet ordre en fin de nom
            let (prefix, hauteur_inf, angle_inf, coin_inf) = if ck == Kind::Slope {
                (
                    if self.custom_inv {
                        kind_prefix(Kind::SlopeInv)
                    } else {
                        self.current_prefix()
                    },
                    format_height_suffix(self.custom_height, 1.0),
                    format_angle_suffix(self.custom_angle),
                    // la double rampe exige au moins 2×2 studs
                    format_corner_suffix(self.custom_corner && w >= 2 && h >= 2),
                )
            } else if ck == Kind::Fence {
                // clôture : hauteur paramétrable (« h<N> », défaut 2 briques)
                (
                    self.current_prefix(),
                    format_height_suffix(self.custom_height, 2.0 * BRICK_HEIGHT),
                    String::new(),
                    String::new(),
                )
            } else {
                (self.current_prefix(), String::new(), String::new(), String::new())
            };
            format!(
                "{}{} {}x{}{}{}{}{}",
                prefix, lisse_inf, w, h, trous_inf, hauteur_inf, angle_inf, coin_inf
            )
        } else {
            PIECES[self.piece_idx].0.to_string()
        }
    }

    /// Couleur sélectionnée : dans le menu Design, celle de l'entrée de stock
    /// choisie ; sinon la pastille de couleur active.
    fn selected_color(&self) -> &str {
        if self.main_tab == MainTab::Builder {
            if let Some(i) = self.design_sel {
                if let Some(e) = self.stock.get(i) {
                    return &e.color;
                }
            }
            return "Rouge";
        }
        LEGO_COLORS[self.color_idx].0
    }

    fn set_status(&mut self, msg: String, error: bool) {
        self.status = msg;
        self.status_error = error;
    }

    /// Sommet du modèle en tiers de brique (hauteurs des pièces comprises).
    fn max_layer(&self) -> i32 {
        self.model
            .iter()
            .map(|p| p.z3() + height_thirds(&p.piece_type))
            .max()
            .unwrap_or(0)
    }

    /// Ajoute des pièces au stock (fusionne si la référence existe déjà)
    /// et persiste le stock dans la base de données.
    fn add_to_stock(&mut self, piece_type: String, color: String, qty: i32) {
        let msg = format!("Stock : {} {} ×{}", piece_type, color, qty);
        if let Some(e) = self
            .stock
            .iter_mut()
            .find(|e| e.piece_type == piece_type && e.color == color)
        {
            e.qty += qty;
        } else {
            self.stock.push(StockEntry {
                piece_type,
                color,
                qty,
            });
        }
        self.set_status(msg, false);
        self.persist_stock();
    }

    /// Sauvegarde le stock dans la base de données SQLite.
    fn persist_stock(&mut self) {
        let tuples = self.stock_tuples();
        if let Err(e) = save_stock_db(&default_db_path(), &tuples) {
            self.set_status(format!("Sauvegarde DB impossible : {e}"), true);
        }
    }

    fn stock_tuples(&self) -> Vec<(String, String, i32)> {
        self.stock
            .iter()
            .map(|e| (e.piece_type.clone(), e.color.clone(), e.qty))
            .collect()
    }

    fn click_cell(&mut self, x: i32, y: i32) {
        match self.tool {
            Tool::Add => {
                let piece = self.selected_piece();
                if piece.is_empty() {
                    self.set_status(
                        "Choisissez d'abord une pièce du stock (panneau gauche).".to_string(),
                        true,
                    );
                    return;
                }
                let color = self.selected_color().to_string();
                // menu Design : uniquement les pièces du stock, dans la
                // limite des quantités disponibles
                let dispo = available_parts(&self.stock_tuples(), &self.model)
                    .iter()
                    .find(|(t, c, _, _, _)| *t == piece && *c == color)
                    .map(|e| e.4)
                    .unwrap_or(0);
                if dispo <= 0 {
                    self.set_status(
                        format!("Stock épuisé ou absent : {} {}.", piece, color),
                        true,
                    );
                    return;
                }
                // empilement automatique : si la case est occupée sur la couche
                // active, la pièce se pose sur la première couche libre au-dessus.
                // Cas particulier du pin : il s'ancre dans les trous de la
                // pièce Technic du dessous — couche de la barre (axe du pin
                // aligné sur l'axe des trous) et position calée pour être
                // centré sur la ligne de trou la plus proche.
                let (_, _, kind) = piece_dims(&piece, self.rot);
                let anchor = if kind == Kind::Pin {
                    pin_anchor(&self.model, &piece, self.rot, x, y, self.layer).filter(|a| {
                        fits(&self.model, &piece, self.rot, a.x, a.y, a.layer, GRID_W, GRID_H)
                    })
                } else {
                    None
                };
                let target = anchor
                    .as_ref()
                    .map(|a| (a.layer, a.x, a.y))
                    .or_else(|| {
                        stack_target_layer(
                            &self.model,
                            &piece,
                            self.rot,
                            x,
                            y,
                            self.layer,
                            GRID_W,
                            GRID_H,
                        )
                        .map(|l| (l, x, y))
                    });
                match target {
                    Some((target, tx, ty)) => {
                        add_piece(&mut self.model, &piece, &color, tx, ty, target, self.rot, false);
                        let stacked = target != self.layer;
                        self.layer = target; // la vue suit la nouvelle couche
                        let centre = anchor
                            .as_ref()
                            .map(|a| a.x != x || a.y != y)
                            .unwrap_or(false);
                        self.set_status(
                            format!(
                                "{} {} posée en ({}, {}) — couche {}{}{}{}",
                                piece,
                                color,
                                tx,
                                ty,
                                format_layer(target),
                                if stacked { " (empilée automatiquement)" } else { "" },
                                if anchor.is_some() {
                                    " (ancré dans le trou Technic)"
                                } else {
                                    ""
                                },
                                if centre { " (centré sur le trou)" } else { "" }
                            ),
                            false,
                        );
                    }
                    None => {
                        let (w, h, _) = piece_dims(&piece, self.rot);
                        self.set_status(
                            format!(
                                "Impossible : hors grille (empreinte {}x{} en ({}, {})).",
                                w, h, x, y
                            ),
                            true,
                        );
                    }
                }
            }
            Tool::Remove => {
                if let Some(p) = remove_at(&mut self.model, x, y, self.layer) {
                    self.set_status(
                        format!("{} {} retirée de ({}, {})", p.piece_type, p.color, x, y),
                        false,
                    );
                }
            }
            Tool::Rotate => {
                // une pièce occupe-t-elle la case cliquée (couche active ou
                // en dessous, comme rotate_at) ?
                let piece_here = self
                    .model
                    .iter()
                    .any(|p| p.z3() <= self.layer && contains(p, x, y));
                if !piece_here {
                    // case vide : clic « avant de poser » → on fait pivoter
                    // l'orientation de la PROCHAINE pièce à poser
                    self.rot = norm_rot(self.rot + 90);
                    self.set_status(
                        format!(
                            "Orientation de la prochaine pièce : {}° — passe en ➕ Ajouter pour la poser",
                            self.rot
                        ),
                        false,
                    );
                } else {
                    match rotate_at(&mut self.model, x, y, self.layer, GRID_W, GRID_H) {
                        Some((idx, new_rot)) => {
                            let name = self.model[idx].piece_type.clone();
                            // la rotation appliquée est conservée pour la
                            // prochaine pièce à poser
                            self.rot = new_rot;
                            self.set_status(
                                format!(
                                    "{} pivotée à {}° autour de z — rotation conservée pour la prochaine pièce",
                                    name, new_rot
                                ),
                                false,
                            );
                        }
                        None => {
                            self.set_status(
                                "Rotation impossible ici (hors grille ou chevauchement)."
                                    .to_string(),
                                true,
                            );
                        }
                    }
                }
            }
            Tool::Move => {
                match self.moving.clone() {
                    None => {
                        // saisir la pièce sous le clic (couche active ou dessous)
                        let mut target: Option<usize> = None;
                        for l in (0..=self.layer).rev() {
                            if let Some(idx) = self
                                .model
                                .iter()
                                .position(|p| p.z3() == l && contains(p, x, y))
                            {
                                target = Some(idx);
                                break;
                            }
                        }
                        match target {
                            Some(idx) => {
                                let (id, px, py, name) = {
                                    let p = &self.model[idx];
                                    (p.id.clone(), p.x, p.y, p.piece_type.clone())
                                };
                                self.moving = Some((id, x - px, y - py));
                                self.set_status(
                                    format!(
                                        "{} saisie — clique sur la case de destination (reclique sur la pièce pour annuler)",
                                        name
                                    ),
                                    false,
                                );
                            }
                            None => {
                                self.set_status(
                                    "Aucune pièce ici — clique sur une pièce posée pour la déplacer."
                                        .to_string(),
                                    true,
                                );
                            }
                        }
                    }
                    Some((id, dx, dy)) => {
                        let grabbed = self.model.iter().find(|p| p.id == id).map(|p| {
                            (p.x, p.y, p.rot, p.piece_type.clone())
                        });
                        match grabbed {
                            None => {
                                self.moving = None;
                            }
                            Some((px, py, prot, name)) => {
                                let (w, h, _) = piece_dims(&name, prot);
                                let on_piece =
                                    x >= px && x < px + w && y >= py && y < py + h;
                                if on_piece {
                                    // reclic sur la pièce saisie → annuler
                                    self.moving = None;
                                    self.set_status("Déplacement annulé.".to_string(), false);
                                } else {
                                    let nx = x - dx;
                                    let ny = y - dy;
                                    match move_piece(&mut self.model, &id, nx, ny, GRID_W, GRID_H) {
                                        Ok(()) => {
                                            self.moving = None;
                                            self.set_status(
                                                format!("{} déplacée en ({}, {})", name, nx, ny),
                                                false,
                                            );
                                        }
                                        Err(reason) => {
                                            self.set_status(
                                                format!("Déplacement impossible : {}.", reason),
                                                true,
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fn export_json(&mut self) {
        let meta = serde_json::json!({"name": "mon-modele", "grid": [GRID_W, GRID_H]});
        let text = to_json(&self.model, meta);
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name("modele_lego.json")
            .add_filter("JSON", &["json"])
            .save_file()
        {
            match std::fs::write(&path, text) {
                Ok(_) => self.set_status(format!("Modèle exporté vers {}", path.display()), false),
                Err(e) => self.set_status(format!("Erreur d'écriture : {}", e), true),
            }
        }
    }

    fn export_csv(&mut self) {
        let mut csv = String::from("Pièce,Couleur,Quantité\n");
        for (t, c, q) in parts_list(&self.model) {
            csv.push_str(&format!("{},{},{}\n", t, c, q));
        }
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name("liste_pieces.csv")
            .add_filter("CSV", &["csv"])
            .save_file()
        {
            match std::fs::write(&path, csv) {
                Ok(_) => self.set_status(format!("Liste de pièces exportée vers {}", path.display()), false),
                Err(e) => self.set_status(format!("Erreur d'écriture : {}", e), true),
            }
        }
    }

    fn import_json(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("JSON", &["json"])
            .pick_file()
        {
            match std::fs::read_to_string(&path) {
                Ok(text) => match from_json(&text) {
                    Ok(model) => {
                        let n = model.len();
                        self.model = model;
                        self.layer = 0;
                        self.set_status(format!("{} pièces importées.", n), false);
                    }
                    Err(e) => self.set_status(format!("Fichier invalide : {}", e), true),
                },
                Err(e) => self.set_status(format!("Erreur de lecture : {}", e), true),
            }
        }
    }

    // ----- Vue 2D : plateau pivotable, cadrage automatique -----
    fn show_2d(&mut self, ui: &mut egui::Ui) {
        let avail = ui.available_size();
        let (response, painter) = ui.allocate_painter(avail, egui::Sense::click());
        let rect = response.rect;
        let center = rect.center();
        let ang = self.board_angle.to_radians();
        let (s, c) = ang.sin_cos();
        let zero = egui::CornerRadius::ZERO;

        // fond de l'écran : sombre, distinct du plateau clair
        painter.rect_filled(rect, zero, bl(BL_BLACK));

        // cadrage automatique : le plateau tourné tient dans la zone visible
        let bbox_studs = GRID_W as f32 * (s.abs() + c.abs());
        let margin = 40.0_f32;
        let cell = ((rect.width().min(rect.height()) - margin) / bbox_studs).clamp(6.0_f32, 40.0_f32);
        let board = GRID_W as f32 * cell;
        let origin = center - egui::vec2(board / 2.0, board / 2.0);
        let stud_r = cell * STUD_RADIUS_STUDS; // rayon tenon : 0,3 stud (⌀ 4,8 mm / pas 8 mm)

        // plateau (plaque de base claire) — polygone tourné
        let board_corners = [
            origin,
            origin + egui::vec2(board, 0.0),
            origin + egui::vec2(board, board),
            origin + egui::vec2(0.0, board),
        ];
        let board_poly: Vec<Pos2> = board_corners
            .iter()
            .map(|p| rotate_pt(*p, center, ang))
            .collect();
        painter.add(egui::Shape::convex_polygon(
            board_poly,
            bl(BL_LBG),
            Stroke::new(2.0_f32, bl(BL_DBG)),
        ));

        // grille tournée
        let grid_stroke = Stroke::new(1.0_f32, bl(BL_WHITE).linear_multiply(0.75));
        for i in 0..=GRID_W {
            let t = i as f32 * cell;
            painter.line_segment(
                [
                    rotate_pt(origin + egui::vec2(t, 0.0), center, ang),
                    rotate_pt(origin + egui::vec2(t, board), center, ang),
                ],
                grid_stroke,
            );
            painter.line_segment(
                [
                    rotate_pt(origin + egui::vec2(0.0, t), center, ang),
                    rotate_pt(origin + egui::vec2(board, t), center, ang),
                ],
                grid_stroke,
            );
        }

        // pièces : couches inférieures en transparence, couche active opaque
        let mut draw_list: Vec<(&Placement, bool)> = self
            .model
            .iter()
            .filter(|p| p.z3() <= self.layer)
            .map(|p| (p, self.layer < p.z3() + height_thirds(&p.piece_type)))
            .collect();
        draw_list.sort_by_key(|(p, _)| p.layer);
        // disques de tige des charnières mâles, dessinés en fin de boucle
        // (leur dessus est le point le plus haut : ils doivent passer
        // par-dessus les douilles des femelles liées)
        let mut hinge_discs: Vec<(Pos2, f32, Color32)> = Vec::new();
        for (p, is_active) in draw_list {
            let (w, h, kind) = piece_dims(&p.piece_type, p.rot);
            let smooth = piece_smooth(&p.piece_type);
            let base = hex_to_color32(color_hex(&p.color));
            let is_moving = self.tool == Tool::Move
                && self
                    .moving
                    .as_ref()
                    .map_or(false, |(id, _, _)| id == &p.id);
            let (color, piece_stroke) = if is_moving {
                (base, Stroke::new(2.5_f32, bl(BL_GREEN)))
            } else if is_active {
                (base, Stroke::new(2.0_f32, bl(BL_BLACK)))
            } else {
                // couche du dessous en transparence
                (base.linear_multiply(0.25), Stroke::new(1.0_f32, bl(BL_DBG)))
            };
            let x0 = origin.x + p.x as f32 * cell;
            let y0 = origin.y + p.y as f32 * cell;
            if is_plaque_jumper(&p.piece_type) {
                // plaque jumper 15573 vue de dessus : emprise 1x2, rainure
                // en pointillés, un seul tenon central creux
                let pt = |lx: f32, ly: f32| {
                    let (bx, by) = slope_map(p.x, p.y, p.rot, 1, 2, lx, ly);
                    rotate_pt(origin + egui::vec2(bx * cell, by * cell), center, ang)
                };
                draw_pj_dessus(
                    &painter,
                    &pt,
                    1.0,
                    2.0,
                    color,
                    piece_stroke,
                    Stroke::new(1.0_f32, Color32::from_black_alpha(120)),
                    stud_r,
                    shade(color, 10),
                    Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                    Color32::from_rgb(30, 30, 30),
                );
            } else if is_plaque_clip(&p.piece_type) {
                // plaque clip 4085b vue de dessus : emprise 1x1 + tenon
                // central, clip en U qui déborde du côté local -y (la
                // fente traversante laisse voir ce qui est dessous)
                let pt = |lx: f32, ly: f32| {
                    let (bx, by) = slope_map(p.x, p.y, p.rot, 1, 1, lx, ly);
                    rotate_pt(origin + egui::vec2(bx * cell, by * cell), center, ang)
                };
                draw_pc_dessus(
                    &painter,
                    &pt,
                    color,
                    piece_stroke,
                    stud_r,
                    shade(color, 10),
                    Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                );
            } else if is_plaque_technic(&p.piece_type) {
                // plaque Technic (32001 et variantes 2xN) vue de dessus :
                // emprise, tenons, trous traversants (fond sombre) entre les
                // tenons sur la ligne médiane + tubes cachés en pointillés
                let d = piece_def(&p.piece_type).unwrap_or(PieceDef {
                    w: 2,
                    h: 6,
                    kind: Kind::Plate,
                    smooth: false,
                    stud_holes: false,
                });
                let (wl, hl) = (d.w as f32, d.h as f32);
                let pt = |lx: f32, ly: f32| {
                    let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx, ly);
                    rotate_pt(origin + egui::vec2(bx * cell, by * cell), center, ang)
                };
                draw_pt_dessus(
                    &painter,
                    &pt,
                    wl,
                    hl,
                    color,
                    piece_stroke,
                    stud_r,
                    shade(color, 10),
                    Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                    PT_TROU_R * cell,
                    Color32::from_rgb(30, 30, 30),
                    PT_TUBE_R * cell,
                    Stroke::new(1.0_f32, Color32::from_black_alpha(120)),
                    !d.smooth,
                );
            } else if is_plaque_bisautee(&p.piece_type) {
                // plaque biseautée 2450 vue de dessus : pentagone + 6 tenons
                let pt = |lx: f32, ly: f32| {
                    let (bx, by) = slope_map(p.x, p.y, p.rot, 3, 3, lx, ly);
                    rotate_pt(origin + egui::vec2(bx * cell, by * cell), center, ang)
                };
                draw_pb_dessus(
                    &painter,
                    &pt,
                    color,
                    piece_stroke,
                    Stroke::new(1.0_f32, bl(BL_BLACK)),
                    stud_r,
                    shade(color, 10),
                    Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                );
            } else if is_pente_double(&p.piece_type) {
                // pente double 3300 vue de dessus : deux versants projetés
                // en deux teintes + ligne de faîtage (aucun tenon)
                let d = piece_def(&p.piece_type).expect("pièce inconnue");
                let pt = |lx: f32, ly: f32| {
                    let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx, ly);
                    rotate_pt(origin + egui::vec2(bx * cell, by * cell), center, ang)
                };
                draw_pdouble_dessus(
                    &painter,
                    &pt,
                    d.w as f32,
                    d.h as f32,
                    color,
                    piece_stroke,
                    Stroke::new(1.0_f32, bl(BL_BLACK)),
                );
            } else if kind == Kind::Slope || kind == Kind::SlopeInv {
                let d = piece_def(&p.piece_type).expect("pièce inconnue");
                let (wl, hl) = (d.w, d.h);
                let inv = kind == Kind::SlopeInv;
                let t = 1.0_f32.min(hl as f32);
                // emprise complète
                painter.add(egui::Shape::convex_polygon(
                    piece_corners(x0, y0, w, h, cell, center, ang),
                    color,
                    piece_stroke,
                ));
                let corner = slope_corner_applicable(&p.piece_type, wl as f32, hl as f32);
                if corner && is_active {
                    // double rampe vue de dessus : deux zones de rampe
                    // (avant et droite) séparées par l'arête de hanche
                    // diagonale, plat supérieur 1×1 au coin arrière-gauche
                    let bh = piece_height_of(&p.piece_type);
                    let (sc, tc, drop_a, drop_b) = slope_corner_dims(
                        bh,
                        wl as f32,
                        hl as f32,
                        slope_angle_of(&p.piece_type),
                    );
                    let (hx, hy, _) =
                        slope_corner_hip(sc, tc, wl as f32, hl as f32, drop_a, drop_b);
                    let hip_front = drop_a <= drop_b;
                    let wlf = wl as f32;
                    let hlf = hl as f32;
                    let mp = |lx: f32, ly: f32| {
                        let (bx, by) = slope_map(p.x, p.y, p.rot, wl, hl, lx, ly);
                        rotate_pt(origin + egui::vec2(bx * cell, by * cell), center, ang)
                    };
                    let ramp_color = shade(base, -20);
                    let ramp_stroke = Stroke::new(1.0_f32, bl(BL_BLACK));
                    // zone de rampe avant (projection XY de la face rampe A)
                    let mut zone_a = vec![(0.0, tc), (sc, tc), (hx, hy)];
                    if !hip_front {
                        zone_a.push((wlf, hlf));
                    }
                    zone_a.push((0.0, hlf));
                    painter.add(egui::Shape::convex_polygon(
                        zone_a.iter().map(|&(lx, ly)| mp(lx, ly)).collect(),
                        ramp_color,
                        ramp_stroke,
                    ));
                    // zone de rampe droite (projection XY de la face rampe B)
                    let mut zone_b = vec![(sc, 0.0), (wlf, 0.0)];
                    if hip_front {
                        zone_b.push((wlf, hlf));
                        zone_b.push((hx, hy));
                    } else {
                        zone_b.push((wlf, hy));
                    }
                    zone_b.push((sc, tc));
                    painter.add(egui::Shape::convex_polygon(
                        zone_b.iter().map(|&(lx, ly)| mp(lx, ly)).collect(),
                        ramp_color,
                        ramp_stroke,
                    ));
                    if inv {
                        // dessus plein : tous les tenons, anneaux creux hors
                        // du plat supérieur (la découpe passe en dessous)
                        for sx in 0..wl {
                            for sy in 0..hl {
                                let lx = sx as f32 + 0.5;
                                let ly = sy as f32 + 0.5;
                                let cc = mp(lx, ly);
                                painter.circle(
                                    cc,
                                    stud_r,
                                    shade(color, 10),
                                    Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                                );
                                if lx > sc || ly > tc {
                                    painter.circle_filled(
                                        cc,
                                        stud_r * 0.5,
                                        Color32::from_rgb(30, 30, 30),
                                    );
                                }
                            }
                        }
                    } else {
                        // un seul tenon sur le plat supérieur (coin
                        // arrière-gauche)
                        painter.circle(
                            mp(sc / 2.0, tc / 2.0),
                            stud_r,
                            shade(color, 10),
                            Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                        );
                    }
                } else if inv {
                    // pente inversée vue de dessus : dessus plein avec tous
                    // les tenons (ceux de l'avant en anneau, la découpe du
                    // dessous passe en dessous) + trait marquant le début de
                    // la découpe
                    if is_active {
                        let (bx0, by0) = slope_map(p.x, p.y, p.rot, wl, hl, 0.0, t);
                        let (bx1, by1) = slope_map(p.x, p.y, p.rot, wl, hl, wl as f32, t);
                        painter.line_segment(
                            [
                                rotate_pt(
                                    origin + egui::vec2(bx0 * cell, by0 * cell),
                                    center,
                                    ang,
                                ),
                                rotate_pt(
                                    origin + egui::vec2(bx1 * cell, by1 * cell),
                                    center,
                                    ang,
                                ),
                            ],
                            Stroke::new(1.0_f32, shade(color, -60)),
                        );
                        for sx in 0..wl {
                            for sy in 0..hl {
                                let ly = sy as f32 + 0.5;
                                let (bx, by) =
                                    slope_map(p.x, p.y, p.rot, wl, hl, sx as f32 + 0.5, ly);
                                let cc = rotate_pt(
                                    origin + egui::vec2(bx * cell, by * cell),
                                    center,
                                    ang,
                                );
                                painter.circle(
                                    cc,
                                    stud_r,
                                    shade(color, 10),
                                    Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                                );
                                if ly >= t {
                                    painter.circle_filled(
                                        cc,
                                        stud_r * 0.5,
                                        Color32::from_rgb(30, 30, 30),
                                    );
                                }
                            }
                        }
                    }
                } else if !corner {
                // zone de rampe (plus sombre) : y local ∈ [t, hl]
                let ramp: Vec<Pos2> = [
                    (0.0, t),
                    (wl as f32, t),
                    (wl as f32, hl as f32),
                    (0.0, hl as f32),
                ]
                .iter()
                .map(|(lx, ly)| {
                    let (bx, by) = slope_map(p.x, p.y, p.rot, wl, hl, *lx, *ly);
                    rotate_pt(origin + egui::vec2(bx * cell, by * cell), center, ang)
                })
                .collect();
                let ramp_color = shade(base, -20);
                let ramp_color = if is_active {
                    ramp_color
                } else {
                    ramp_color.linear_multiply(0.25)
                };
                let ramp_stroke = if is_active {
                    Stroke::new(1.0_f32, bl(BL_BLACK))
                } else {
                    Stroke::new(1.0_f32, bl(BL_BLACK).linear_multiply(0.25))
                };
                painter.add(egui::Shape::convex_polygon(ramp, ramp_color, ramp_stroke));
                // texture pointillée sur la zone de rampe (couche active uniquement)
                if is_active && cell >= 10.0 {
                    let dot_col = shade(base, -35);
                    let nu = ((wl as f32) * 2.0).round().max(1.0) as i32;
                    let nv = ((hl as f32 - t) * 2.0).round().max(1.0) as i32;
                    for i in 0..nu {
                        for j in 0..nv {
                            let lx = (i as f32 + 0.5) / nu as f32 * wl as f32;
                            let ly = t + (j as f32 + 0.5) / nv as f32 * (hl as f32 - t);
                            let (bx, by) = slope_map(p.x, p.y, p.rot, wl, hl, lx, ly);
                            let cc =
                                rotate_pt(origin + egui::vec2(bx * cell, by * cell), center, ang);
                            painter.circle_filled(cc, 1.0, dot_col);
                        }
                    }
                }
                // tenons sur la bande plate arrière (couche active uniquement)
                if is_active {
                    for sx in 0..wl {
                        let (bx, by) =
                            slope_map(p.x, p.y, p.rot, wl, hl, sx as f32 + 0.5, 0.5);
                        let cc = rotate_pt(origin + egui::vec2(bx * cell, by * cell), center, ang);
                        painter.circle(
                            cc,
                            stud_r,
                            shade(color, 10),
                            Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                        );
                    }
                }
                }
            } else if kind == Kind::Round || kind == Kind::RoundPlate {
                // cylindre vu de dessus : ellipse inscrite dans l'emprise (rayon
                // plein — les tenons des cases d'angle affleurent le bord)
                let ccx = x0 + w as f32 * cell / 2.0;
                let ccy = y0 + h as f32 * cell / 2.0;
                let ra = (w as f32 * cell / 2.0).max(2.0);
                let rb = (h as f32 * cell / 2.0).max(2.0);
                let ellipse: Vec<Pos2> = (0..32)
                    .map(|i| {
                        let t = i as f32 / 32.0 * std::f32::consts::TAU;
                        rotate_pt(egui::pos2(ccx + ra * t.cos(), ccy + rb * t.sin()), center, ang)
                    })
                    .collect();
                painter.add(egui::Shape::convex_polygon(ellipse, color, piece_stroke));
                if is_tire(&p.piece_type) {
                    // pneu : trou central sombre (anneau)
                    let hole_col = if is_active {
                        Color32::from_rgb(30, 30, 30)
                    } else {
                        Color32::from_rgb(30, 30, 30).linear_multiply(0.25)
                    };
                    let inner: Vec<Pos2> = (0..32)
                        .map(|i| {
                            let t = i as f32 / 32.0 * std::f32::consts::TAU;
                            rotate_pt(
                                egui::pos2(ccx + ra * 0.55 * t.cos(), ccy + rb * 0.55 * t.sin()),
                                center,
                                ang,
                            )
                        })
                        .collect();
                    painter.add(egui::Shape::convex_polygon(inner, hole_col, Stroke::NONE));
                }
                if is_active && !smooth {
                    let mut any_stud = false;
                    let seuil = seuil_tenons_rond(w as f32, h as f32);
                    for sx in 0..w {
                        for sy in 0..h {
                            let lx = sx as f32 + 0.5;
                            let ly = sy as f32 + 0.5;
                            let ex = (lx - w as f32 / 2.0) / (w as f32 / 2.0);
                            let ey = (ly - h as f32 / 2.0) / (h as f32 / 2.0);
                            if ex * ex + ey * ey <= seuil {
                                let cc = rotate_pt(
                                    egui::pos2(x0 + lx * cell, y0 + ly * cell),
                                    center,
                                    ang,
                                );
                                painter.circle(
                                    cc,
                                    stud_r,
                                    shade(color, 10),
                                    Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                                );
                                any_stud = true;
                            }
                        }
                    }
                    if !any_stud {
                        // petit rond : un tenon central
                        let cc = rotate_pt(
                            egui::pos2(
                                x0 + w as f32 * cell / 2.0,
                                y0 + h as f32 * cell / 2.0,
                            ),
                            center,
                            ang,
                        );
                        painter.circle(
                            cc,
                            stud_r,
                            shade(color, 10),
                            Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                        );
                    }
                }
            } else if kind == Kind::Headlight {
                // brique phare : empreinte + trou circulaire central (pas de tenon)
                painter.add(egui::Shape::convex_polygon(
                    piece_corners(x0, y0, w, h, cell, center, ang),
                    color,
                    piece_stroke,
                ));
                let ccx = x0 + w as f32 * cell / 2.0;
                let ccy = y0 + h as f32 * cell / 2.0;
                let hr = (0.2 * w.min(h) as f32 * cell).max(2.0);
                let (hole_col, rim_col) = if is_active {
                    (Color32::from_rgb(30, 30, 30), shade(base, -40))
                } else {
                    (
                        Color32::from_rgb(30, 30, 30).linear_multiply(0.25),
                        shade(base, -40).linear_multiply(0.25),
                    )
                };
                let hole: Vec<Pos2> = (0..20)
                    .map(|i| {
                        let t = i as f32 / 20.0 * std::f32::consts::TAU;
                        rotate_pt(
                            egui::pos2(ccx + hr * t.cos(), ccy + hr * t.sin()),
                            center,
                            ang,
                        )
                    })
                    .collect();
                painter.add(egui::Shape::convex_polygon(
                    hole,
                    hole_col,
                    Stroke::new(1.5_f32, rim_col),
                ));
            } else if kind == Kind::Technic {
                // brique Technic : empreinte + tenons creux (disque + trou sombre)
                painter.add(egui::Shape::convex_polygon(
                    piece_corners(x0, y0, w, h, cell, center, ang),
                    color,
                    piece_stroke,
                ));
                if is_active {
                    for sx in 0..w {
                        for sy in 0..h {
                            let cc = rotate_pt(
                                egui::pos2(
                                    x0 + (sx as f32 + 0.5) * cell,
                                    y0 + (sy as f32 + 0.5) * cell,
                                ),
                                center,
                                ang,
                            );
                            painter.circle(
                                cc,
                                stud_r,
                                shade(color, 10),
                                Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                            );
                            painter.circle_filled(
                                cc,
                                stud_r * 0.5,
                                Color32::from_rgb(30, 30, 30),
                            );
                        }
                    }
                }
            } else if kind == Kind::Gear {
                // engrenage vu de dessus : contour denté, moyeu, croix d'axe, trous
                draw_gear_2d(
                    &painter,
                    x0 + w as f32 * cell / 2.0,
                    y0 + h as f32 * cell / 2.0,
                    w,
                    cell,
                    center,
                    ang,
                    color,
                    is_active,
                    smooth,
                );
            } else if kind == Kind::Pin {
                // pin vu de dessus (friction ou connecteur)
                draw_pin_2d(&painter, x0, y0, w, h, cell, color, center, ang, p.rot, &p.piece_type);
            } else if kind == Kind::Rack {
                // crémaillière vue de dessus : barre + dents traversantes
                draw_rack_2d(&painter, x0, y0, w, h, cell, color, center, ang, p.rot);
            } else if is_connecteur_3651(&p.piece_type) {
                // connecteur 3651 vu de dessus : collerette, manchon strié,
                // cône, corps, tenon ; arêtes cachées en pointillés
                let d = piece_def(&p.piece_type).expect("pièce inconnue");
                let (wl, hl) = (d.w as f32, d.h as f32);
                let pt = |lx: f32, ly: f32| {
                    let (bx, by) = rot_map(p.rot, wl, hl, lx, ly);
                    rotate_pt(
                        origin + egui::vec2((p.x as f32 + bx) * cell, (p.y as f32 + by) * cell),
                        center,
                        ang,
                    )
                };
                draw_c3651_dessus(
                    &painter,
                    &pt,
                    cell,
                    color,
                    piece_stroke,
                    Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                    Stroke::new(1.0_f32, Color32::from_black_alpha(120)),
                );
            } else if is_bague_collerettes(&p.piece_type) {
                // bague à collerettes 3713 vue de dessus : profil étagé
                // (collerettes, corps) + trou traversant en pointillés
                let pt = |lx: f32, ly: f32| {
                    let (bx, by) = slope_map(p.x, p.y, p.rot, 1, 1, lx, ly + 0.5);
                    rotate_pt(origin + egui::vec2(bx * cell, by * cell), center, ang)
                };
                draw_bc_dessus(
                    &painter,
                    &pt,
                    color,
                    piece_stroke,
                    Stroke::new(1.0_f32, Color32::from_black_alpha(120)),
                );
            } else if kind == Kind::Axle {
                // tige Technic vue de dessus
                let (diam, stop) = axle_spec(&p.piece_type);
                draw_axle_2d(&painter, x0, y0, w, h, cell, diam, stop, color, center, ang, p.rot);
            } else if kind == Kind::Arch || kind == Kind::ArchTall {
                // arche vue de dessus : empreinte + tenons + arêtes du
                // tunnel cachées en pointillés (entre les pieds)
                let d = piece_def(&p.piece_type).expect("pièce inconnue");
                painter.add(egui::Shape::convex_polygon(
                    piece_corners(x0, y0, w, h, cell, center, ang),
                    color,
                    piece_stroke,
                ));
                if is_active {
                    // arêtes du tunnel (cachées sous le dessus) en pointillés,
                    // aux lignes où l'arc rejoint le sol (ly = 1 et h - 1)
                    let pointille = Stroke::new(1.0_f32, Color32::from_black_alpha(120));
                    for ly in [1.0_f32, d.h as f32 - 1.0] {
                        let pa = {
                            let (bx, by) = rot_map(p.rot, d.w as f32, d.h as f32, 0.0, ly);
                            rotate_pt(
                                origin + egui::vec2((p.x as f32 + bx) * cell, (p.y as f32 + by) * cell),
                                center,
                                ang,
                            )
                        };
                        let pb = {
                            let (bx, by) =
                                rot_map(p.rot, d.w as f32, d.h as f32, d.w as f32, ly);
                            rotate_pt(
                                origin + egui::vec2((p.x as f32 + bx) * cell, (p.y as f32 + by) * cell),
                                center,
                                ang,
                            )
                        };
                        ligne_pointillee(&painter, pa, pb, pointille);
                    }
                    for sx in 0..w {
                        for sy in 0..h {
                            let cc = rotate_pt(
                                egui::pos2(x0 + (sx as f32 + 0.5) * cell, y0 + (sy as f32 + 0.5) * cell),
                                center,
                                ang,
                            );
                            painter.circle(
                                cc,
                                stud_r,
                                shade(color, 10),
                                Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                            );
                        }
                    }
                }
            } else if kind == Kind::Window {
                // fenêtre vue de dessus : empreinte + tenon creux
                painter.add(egui::Shape::convex_polygon(
                    piece_corners(x0, y0, w, h, cell, center, ang),
                    color,
                    piece_stroke,
                ));
                if is_active {
                    let cc = rotate_pt(
                        egui::pos2(x0 + w as f32 * cell / 2.0, y0 + h as f32 * cell / 2.0),
                        center,
                        ang,
                    );
                    painter.circle(
                        cc,
                        stud_r,
                        shade(color, 10),
                        Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                    );
                    painter.circle_filled(cc, stud_r * 0.5, Color32::from_rgb(30, 30, 30));
                }
            } else if kind == Kind::Door {
                // porte vue de dessus : le dessus du linteau couvre toute
                // l'empreinte (le panneau fin est en retrait dessous) ;
                // seul le gond du montant -y dépasse et reste visible
                painter.add(egui::Shape::convex_polygon(
                    piece_corners(x0, y0, w, h, cell, center, ang),
                    color,
                    piece_stroke,
                ));
                if is_active {
                    let d = piece_def(&p.piece_type).expect("pièce inconnue");
                    let (bx, by) = rot_map(p.rot, d.w as f32, d.h as f32, d.w as f32 / 2.0, 0.0);
                    let cc = rotate_pt(
                        origin + egui::vec2((p.x as f32 + bx) * cell, (p.y as f32 + by) * cell),
                        center,
                        ang,
                    );
                    painter.circle_filled(cc, (0.15 * cell).max(2.0), shade(color, -60));
                }
            } else if kind == Kind::HingeMale || kind == Kind::HingeFemale {
                // charnière vue de dessus : empreinte + tenons + tige (disque
                // plein) ou douille (anneau) centrée sur la face d'extrémité
                let d = piece_def(&p.piece_type).expect("pièce inconnue");
                painter.add(egui::Shape::convex_polygon(
                    piece_corners(x0, y0, w, h, cell, center, ang),
                    color,
                    piece_stroke,
                ));
                if is_active && !smooth {
                    for sx in 0..w {
                        for sy in 0..h {
                            let cc = rotate_pt(
                                egui::pos2(
                                    x0 + (sx as f32 + 0.5) * cell,
                                    y0 + (sy as f32 + 0.5) * cell,
                                ),
                                center,
                                ang,
                            );
                            painter.circle(
                                cc,
                                stud_r,
                                shade(color, 10),
                                Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                            );
                        }
                    }
                }
                if is_active {
                    let (lx, ly) = hinge_anchor_local(kind, &d);
                    let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx, ly);
                    let cc = rotate_pt(
                        origin + egui::vec2(bx * cell, by * cell),
                        center,
                        ang,
                    );
                    if kind == Kind::HingeMale {
                        // disque plein du dessus de la tige (r=0,41), dessiné
                        // en différé pour passer par-dessus les douilles liées
                        hinge_discs.push((cc, (0.41 * cell).max(2.0), shade(color, -25)));
                    } else if !hinge_linked(&self.model, p) {
                        // douille vue de dessus : trou sombre + anneau (r 0,3..0,4)
                        // — masquée quand une tige est emboîtée dessus
                        painter.circle_filled(
                            cc,
                            (0.3 * cell).max(2.0),
                            Color32::from_rgb(30, 30, 30),
                        );
                        painter.circle_stroke(
                            cc,
                            (0.35 * cell).max(2.0),
                            Stroke::new((0.1 * cell).max(1.5), shade(color, -35)),
                        );
                    }
                }
            } else if kind == Kind::ShutterHolder {
                // support de volet 3581 vu de dessus : empreinte + tenon +
                // languette des deux plots sur le bord local +x (les plots
                // du haut et du bas se projettent l'un sur l'autre)
                let d = piece_def(&p.piece_type).expect("pièce inconnue");
                painter.add(egui::Shape::convex_polygon(
                    piece_corners(x0, y0, w, h, cell, center, ang),
                    color,
                    piece_stroke,
                ));
                if is_active {
                    let cc = rotate_pt(
                        egui::pos2(x0 + w as f32 * cell / 2.0, y0 + h as f32 * cell / 2.0),
                        center,
                        ang,
                    );
                    painter.circle(
                        cc,
                        stud_r,
                        shade(color, 10),
                        Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                    );
                    let pts: Vec<Pos2> = [
                        (d.w as f32, d.h as f32 / 2.0 - 0.2),
                        (d.w as f32 + 0.1, d.h as f32 / 2.0 - 0.2),
                        (d.w as f32 + 0.1, d.h as f32 / 2.0 + 0.2),
                        (d.w as f32, d.h as f32 / 2.0 + 0.2),
                    ]
                    .iter()
                    .map(|&(lx, ly)| {
                        let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx, ly);
                        rotate_pt(origin + egui::vec2(bx * cell, by * cell), center, ang)
                    })
                    .collect();
                    painter.add(egui::Shape::convex_polygon(
                        pts,
                        shade(color, -20),
                        piece_stroke,
                    ));
                }
            } else if kind == Kind::Fence {
                // clôture 3185 vue de dessus : la lisse haute couvre toute
                // l'empreinte ; seuls ses tenons (axe local x = w/2) sont
                // visibles, le treillis étant dessous
                let d = piece_def(&p.piece_type).expect("pièce inconnue");
                painter.add(egui::Shape::convex_polygon(
                    piece_corners(x0, y0, w, h, cell, center, ang),
                    color,
                    piece_stroke,
                ));
                if is_active {
                    for k in 1..d.h {
                        let (bx, by) = slope_map(
                            p.x,
                            p.y,
                            p.rot,
                            d.w,
                            d.h,
                            d.w as f32 / 2.0,
                            k as f32,
                        );
                        let cc = rotate_pt(
                            origin + egui::vec2(bx * cell, by * cell),
                            center,
                            ang,
                        );
                        painter.circle(
                            cc,
                            stud_r,
                            shade(color, 10),
                            Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                        );
                        painter.circle_filled(cc, stud_r * 0.5, Color32::from_rgb(30, 30, 30));
                    }
                }
            } else if kind == Kind::PlateHole {
                // plaque trouée 3176 vue de dessus : empreinte arrondie
                // (rectangle + demi-disque de rayon w/2 en bout de y local),
                // tenons sur les rangées plates et trou vertical ⌀4,8 mm
                // (cercle sombre, comme les trous Technic)
                let d = piece_def(&p.piece_type).expect("pièce inconnue");
                let (wl, hl) = (d.w as f32, d.h as f32);
                let r_arr = wl / 2.0;
                let y_arr = hl - r_arr; // centre du demi-disque
                let pt = |lx: f32, ly: f32| {
                    let (bx, by) = rot_map(p.rot, wl, hl, lx, ly);
                    rotate_pt(
                        origin + egui::vec2((p.x as f32 + bx) * cell, (p.y as f32 + by) * cell),
                        center,
                        ang,
                    )
                };
                // polygone de l'empreinte : rectangle puis arc de demi-disque
                let mut poly: Vec<Pos2> = vec![pt(0.0, 0.0), pt(wl, 0.0), pt(wl, y_arr)];
                const NA: i32 = 24;
                for i in 0..=NA {
                    let a = i as f32 / NA as f32 * std::f32::consts::PI;
                    poly.push(pt(wl / 2.0 + r_arr * a.cos(), y_arr + r_arr * a.sin()));
                }
                poly.push(pt(0.0, y_arr));
                painter.add(egui::Shape::convex_polygon(poly, color, piece_stroke));
                if is_active {
                    // tenons sur les rangées plates (avant l'arrondi)
                    for sx in 0..d.w {
                        for sy in 0..d.h {
                            let lx = sx as f32 + 0.5;
                            let ly = sy as f32 + 0.5;
                            if ly >= y_arr {
                                continue;
                            }
                            let cc = pt(lx, ly);
                            painter.circle(
                                cc,
                                stud_r,
                                shade(color, 10),
                                Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                            );
                        }
                    }
                    // trou vertical dans l'arrondi (cercle sombre + contour)
                    let cc = pt(wl / 2.0, hl - r_arr / 2.0);
                    painter.circle_filled(cc, 0.3 * cell, Color32::from_rgb(30, 30, 30));
                    painter.circle_stroke(
                        cc,
                        0.3 * cell,
                        Stroke::new(1.0_f32, Color32::from_black_alpha(120)),
                    );
                }
            } else if kind == Kind::Winch {
                // treuil 73037 vu de dessus : cuvette, supports, tambour,
                // manivelle qui déborde en +y local, tenons sur les supports
                let d = piece_def(&p.piece_type).expect("pièce inconnue");
                let (wl, hl) = (d.w as f32, d.h as f32);
                let pt = |lx: f32, ly: f32| {
                    let (bx, by) = rot_map(p.rot, wl, hl, lx, ly);
                    rotate_pt(
                        origin + egui::vec2((p.x as f32 + bx) * cell, (p.y as f32 + by) * cell),
                        center,
                        ang,
                    )
                };
                draw_winch_dessus(
                    &painter,
                    &pt,
                    wl,
                    hl,
                    cell,
                    color,
                    is_active,
                    piece_stroke,
                    Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                );
            } else {
                painter.add(egui::Shape::convex_polygon(
                    piece_corners(x0, y0, w, h, cell, center, ang),
                    color,
                    piece_stroke,
                ));
                if is_active && !smooth {
                    for sx in 0..w {
                        for sy in 0..h {
                            let cc = rotate_pt(
                                egui::pos2(
                                    x0 + (sx as f32 + 0.5) * cell,
                                    y0 + (sy as f32 + 0.5) * cell,
                                ),
                                center,
                                ang,
                            );
                            painter.circle(
                                cc,
                                stud_r,
                                shade(color, 10),
                                Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
                            );
                        }
                    }
                }
            }
        }

        // disques de tige des charnières mâles (dessus le plus haut)
        for (cc, r, col) in hinge_discs {
            painter.circle_filled(cc, r, col);
            painter.circle_stroke(
                cc,
                r,
                Stroke::new(1.0_f32, Color32::from_black_alpha(80)),
            );
        }

        // pièce focus (cliquée dans l'inventaire) : contour jaune épais
        // par-dessus le dessin, tant qu'elle est sur une couche visible
        if let Some(idx) = self.focus {
            if let Some(p) = self.model.get(idx) {
                if p.z3() <= self.layer {
                    let (w, h, _) = piece_dims(&p.piece_type, p.rot);
                    let x0 = origin.x + p.x as f32 * cell;
                    let y0 = origin.y + p.y as f32 * cell;
                    let corners = piece_corners(x0, y0, w, h, cell, center, ang);
                    painter.add(egui::Shape::convex_polygon(
                        corners.clone(),
                        Color32::TRANSPARENT,
                        Stroke::new(3.0_f32, bl(BL_YELLOW)),
                    ));
                    // petits repères aux coins pour bien voir le contour
                    for c in &corners {
                        painter.circle_filled(*c, 3.0_f32, bl(BL_YELLOW));
                    }
                }
            }
        }

        // transformation inverse : écran -> cellule de la grille
        let to_grid = |pos: Pos2| -> Option<(i32, i32)> {
            let un = rotate_pt(pos, center, -ang);
            let gx = ((un.x - origin.x) / cell).floor() as i32;
            let gy = ((un.y - origin.y) / cell).floor() as i32;
            (gx >= 0 && gy >= 0 && gx < GRID_W && gy < GRID_H).then_some((gx, gy))
        };

        // aperçu au survol
        if let Some(pos) = response.hover_pos() {
            if let Some((gx, gy)) = to_grid(pos) {
                match self.tool {
                    Tool::Add => {
                        let piece = self.selected_piece();
                        if !piece.is_empty() {
                            let (w, h, _) = piece_dims(&piece, self.rot);
                            let color_name = self.selected_color().to_string();
                            let dispo = available_parts(&self.stock_tuples(), &self.model)
                                .iter()
                                .find(|(t, c, _, _, _)| *t == piece && *c == color_name)
                                .map(|e| e.4)
                                .unwrap_or(0);
                            let ok = dispo > 0
                                && fits(
                                    &self.model,
                                    &piece,
                                    self.rot,
                                    gx,
                                    gy,
                                    self.layer,
                                    GRID_W,
                                    GRID_H,
                                );
                            let color = if ok {
                                hex_to_color32(color_hex(&color_name))
                            } else {
                                bl(BL_RED)
                            };
                            let x0 = origin.x + gx as f32 * cell;
                            let y0 = origin.y + gy as f32 * cell;
                            painter.add(egui::Shape::convex_polygon(
                                piece_corners(x0, y0, w, h, cell, center, ang),
                                color.linear_multiply(0.4),
                                Stroke::new(2.0_f32, color),
                            ));
                        }
                    }
                    Tool::Remove => {
                        if let Some(p) = self
                            .model
                            .iter()
                            .find(|p| p.z3() == self.layer && contains(p, gx, gy))
                        {
                            let (w, h, _) = piece_dims(&p.piece_type, p.rot);
                            let x0 = origin.x + p.x as f32 * cell;
                            let y0 = origin.y + p.y as f32 * cell;
                            painter.add(egui::Shape::convex_polygon(
                                piece_corners(x0, y0, w, h, cell, center, ang),
                                Color32::TRANSPARENT,
                                Stroke::new(3.0_f32, bl(BL_RED)),
                            ));
                        }
                    }
                    Tool::Rotate => {
                        // aperçu de la future emprise (+90°) de la pièce survolée
                        let mut found: Option<&Placement> = None;
                        for l in (0..=self.layer).rev() {
                            if let Some(p) = self
                                .model
                                .iter()
                                .find(|p| p.z3() == l && contains(p, gx, gy))
                            {
                                found = Some(p);
                                break;
                            }
                        }
                        if let Some(p) = found {
                            let (w, h, _) = piece_dims(&p.piece_type, norm_rot(p.rot + 90));
                            let x0 = origin.x + p.x as f32 * cell;
                            let y0 = origin.y + p.y as f32 * cell;
                            painter.add(egui::Shape::convex_polygon(
                                piece_corners(x0, y0, w, h, cell, center, ang),
                                Color32::TRANSPARENT,
                                Stroke::new(3.0_f32, bl(BL_GREEN)),
                            ));
                        }
                    }
                    Tool::Move => {
                        match self.moving.clone() {
                            Some((id, dx, dy)) => {
                                // aperçu de la pièce saisie à la destination
                                if let Some(p) = self.model.iter().find(|p| p.id == id) {
                                    let (w, h, _) = piece_dims(&p.piece_type, p.rot);
                                    let nx = gx - dx;
                                    let ny = gy - dy;
                                    let in_bounds = nx >= 0
                                        && ny >= 0
                                        && nx + w <= GRID_W
                                        && ny + h <= GRID_H;
                                    let col = if in_bounds { bl(BL_GREEN) } else { bl(BL_RED) };
                                    let x0 = origin.x + nx as f32 * cell;
                                    let y0 = origin.y + ny as f32 * cell;
                                    painter.add(egui::Shape::convex_polygon(
                                        piece_corners(x0, y0, w, h, cell, center, ang),
                                        Color32::TRANSPARENT,
                                        Stroke::new(3.0_f32, col),
                                    ));
                                }
                            }
                            None => {
                                // surbrillance de la pièce survolée
                                let mut found: Option<&Placement> = None;
                                for l in (0..=self.layer).rev() {
                                    if let Some(p) = self
                                        .model
                                        .iter()
                                        .find(|p| p.z3() == l && contains(p, gx, gy))
                                    {
                                        found = Some(p);
                                        break;
                                    }
                                }
                                if let Some(p) = found {
                                    let (w, h, _) = piece_dims(&p.piece_type, p.rot);
                                    let x0 = origin.x + p.x as f32 * cell;
                                    let y0 = origin.y + p.y as f32 * cell;
                                    painter.add(egui::Shape::convex_polygon(
                                        piece_corners(x0, y0, w, h, cell, center, ang),
                                        Color32::TRANSPARENT,
                                        Stroke::new(3.0_f32, bl(BL_YELLOW)),
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }

        // clic droit : pivoter de 90° la pièce à poser (mode Ajout) — chaque
        // clic droit ajoute 90° ; l'aperçu fantôme suit la rotation
        if response.secondary_clicked() && self.tool == Tool::Add {
            let piece = self.selected_piece();
            if !piece.is_empty() {
                if let Some(pos) = response
                    .interact_pointer_pos()
                    .or_else(|| response.hover_pos())
                {
                    if to_grid(pos).is_some() {
                        self.rot = norm_rot(self.rot + 90);
                        let (w, h, _) = piece_dims(&piece, self.rot);
                        self.set_status(
                            format!(
                                "Pièce pivotée à {}° — {} : empreinte {}x{} \
                                 (clic gauche pour poser)",
                                self.rot, piece, w, h
                            ),
                            false,
                        );
                    }
                }
            }
        }

        // clic : pose ou retrait instantané
        if response.clicked() {
            // un clic sur la grille efface le focus inventaire
            self.focus = None;
            if let Some(pos) = response.interact_pointer_pos() {
                if let Some((gx, gy)) = to_grid(pos) {
                    self.click_cell(gx, gy);
                }
            }
        }
    }

    // ----- Vue 3D isométrique avec rotation et cadrage automatique -----
    fn show_3d(&mut self, ui: &mut egui::Ui) {
        let avail = ui.available_size();
        let (response, painter) = ui.allocate_painter(avail, egui::Sense::hover());
        let rect = ui.min_rect();
        let zero = egui::CornerRadius::ZERO;

        // zoom à la molette quand la souris survole la vue 3D ; double-clic = reset
        if response.hovered() {
            let delta = ui.input(|i| i.smooth_scroll_delta.y);
            if delta != 0.0 {
                self.zoom_3d = (self.zoom_3d * (1.0 + delta * 0.0015)).clamp(0.3_f32, 4.0_f32);
            }
        }
        if response.double_clicked() {
            self.zoom_3d = 1.0;
        }

        // fond de l'écran : sombre, distinct du plateau
        painter.rect_filled(rect, zero, bl(BL_BLACK));

        let ang = self.board_angle.to_radians();
        let (s, c) = ang.sin_cos();
        let ccx = GRID_W as f32 / 2.0;
        let ccy = GRID_H as f32 / 2.0;
        let rot = |px: f32, py: f32| -> (f32, f32) {
            let dx = px - ccx;
            let dy = py - ccy;
            (ccx + dx * c - dy * s, ccy + dx * s + dy * c)
        };

        // hauteur max du modèle (pour cadrer la vue)
        let zmax = self
            .model
            .iter()
            .map(|p| p.z0() + piece_height_of(&p.piece_type))
            .fold(2.0_f32, f32::max);

        // emprise projetée en espace unitaire (cell = 1) sur les 4 coins du plateau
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
        // Y descend avec z : la boîte va de min_uy - zmax*0.6 à max_uy
        let bbox_w = (max_ux - min_ux).max(0.001);
        let bbox_h = (max_uy - min_uy + zmax * ISO_D).max(0.001);
        let margin = 40.0_f32;
        // cadrage automatique × zoom molette (zoom centré sur la vue)
        let fit = ((rect.width() - margin) / bbox_w).min((rect.height() - margin) / bbox_h);
        let cell = (fit * self.zoom_3d).clamp(2.0_f32, 200.0_f32);

        // origine pour centrer la boîte projetée dans le rect
        let unit_cx = (min_ux + max_ux) / 2.0;
        let unit_cy = (min_uy + max_uy - zmax * ISO_D) / 2.0;
        let origin = rect.center() - egui::vec2(unit_cx * cell, unit_cy * cell);

        if !self.sans_gpu {
            // ----- Rendu 3D GPU (défaut) : la scène est dessinée par OpenGL -----
            // dans un callback de peinture egui (z-buffer, éclairage GPU).
            let key = model_hash(&self.model);
            if key != self.gl_cache_key {
                let (vo, vt) = gl3d::build_mesh(&self.model);
                self.gl_cache_verts = Arc::new(vo);
                self.gl_cache_verts_trans = Arc::new(vt);
                self.gl_cache_key = key;
            }
            let cam = gl3d::compute_camera(
                rect.width(),
                rect.height(),
                self.board_angle,
                self.zoom_3d,
                zmax,
            );
            {
                let mut sh = self.gl_shared.lock().unwrap();
                // alpha de la passe transparente : le plus petit alpha des
                // couleurs du modèle (1.0 si aucune pièce transparente)
                let alpha_trans = self
                    .model
                    .iter()
                    .map(|p| color_alpha(&p.color))
                    .fold(1.0_f32, f32::min);
                sh.scene = Some(gl3d::Scene {
                    vertices: self.gl_cache_verts.clone(),
                    vertices_trans: self.gl_cache_verts_trans.clone(),
                    alpha_trans,
                    mvp: cam.mvp,
                    nmat: cam.nmat,
                });
            }
            painter.add(egui::Shape::Callback(egui::PaintCallback {
                rect,
                callback: self.gl_cb.clone(),
            }));
            return;
        }

        let iso = |px: f32, py: f32, pz: f32| -> Pos2 {
            let (rx, ry) = rot(px, py);
            origin
                + egui::vec2(
                    (rx - ry) * 0.866 * cell / 2.0,
                    (rx + ry) * ISO_B * cell - pz * ISO_D * cell,
                )
        };

        // plateau au sol (z=0), couleur claire distincte du fond
        let ground: Vec<Pos2> = [
            (0.0, 0.0),
            (GRID_W as f32, 0.0),
            (GRID_W as f32, GRID_H as f32),
            (0.0, GRID_H as f32),
        ]
        .iter()
        .map(|(px, py)| iso(*px, *py, 0.0))
        .collect();
        painter.add(egui::Shape::convex_polygon(
            ground,
            bl(BL_LBG),
            Stroke::new(2.0_f32, bl(BL_DBG)),
        ));

        // tri « peintre » : profondeur le long de l'axe de vue (1, 1, VIEW_Z),
        // du plus lointain au plus proche. Clé = coin le plus lointain à z0
        // (pas le centre) : une pièce posée SUR une autre a toujours un coin
        // plus proche, donc elle est dessinée après — le tri par centre
        // dessinlait par exemple une plaque par-dessus la brique posée dessus
        // quand la plaque dépassait vers l'observateur.
        let mut sorted: Vec<(&Placement, f32)> = self
            .model
            .iter()
            .map(|p| {
                let (w, h, _) = piece_dims(&p.piece_type, p.rot);
                let mut dmin = f32::INFINITY;
                for (cx, cy) in [
                    (p.x as f32, p.y as f32),
                    (p.x as f32 + w as f32, p.y as f32),
                    (p.x as f32, p.y as f32 + h as f32),
                    (p.x as f32 + w as f32, p.y as f32 + h as f32),
                ] {
                    let (rx, ry) = rot(cx, cy);
                    dmin = dmin.min(rx + ry);
                }
                (p, dmin + VIEW_Z * p.z0())
            })
            .collect();
        sorted.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));

        for (p, _) in sorted {
            let linked = hinge_linked(&self.model, p);
            draw_piece_3d(&painter, p, &iso, c, s, cell, linked);
        }
    }
    // ----- Page stock (interface à part, onglet « 📦 Stock ») -----
    // ----- Onglet Création : aperçus 2D + 3D de la brique en cours -----
    fn show_creation_page(&mut self, ui: &mut egui::Ui) {
        ui.add_space(10.0);
        ui.heading("▣ Création de brique");
        ui.label(
            "Choisissez la catégorie, les tailles et la couleur dans le panneau gauche, \
             puis ajoutez la brique au stock pour l'utiliser dans le menu Design.",
        );
        ui.add_space(10.0);
        let piece_name = self.selected_piece();
        let color = self.selected_color().to_string();
        let (pw, ph, pkind) = piece_dims(&piece_name, self.rot);
        let rot = self.rot;
        let couleur = hex_to_color32(color_hex(&color));
        // pièce synthétique à l'origine : support des projections orthographiques
        let modele_piece = vec![Placement {
            id: String::new(),
            piece_type: piece_name.clone(),
            color: color.clone(),
            x: 0,
            y: 0,
            layer: 0,
            sub: 0,
            rot,
        }];
        let emprise = emprise_modele(&modele_piece);
        // échelle commune aux vues FACE / GAUCHE / DROITE (mêmes proportions)
        const TAILLE_VUE: f32 = 230.0;
        let cell_proj = match emprise {
            Some(e) => {
                let fit = |larg: f32| {
                    ((TAILLE_VUE - MARGE_COTE_H) / larg.max(0.5))
                        .min((TAILLE_VUE - MARGE_COTE_V) / e.hauteur_studs().max(0.5))
                };
                // treuil : la manivelle déborde en +y local — on ajuste le
                // cadrage pour l'inclure dans les vues de côté
                let ph_fit = if pkind == Kind::Winch {
                    ph as f32 * WINCH_PIN_B
                } else {
                    ph as f32
                };
                fit(pw as f32).min(fit(ph_fit)).clamp(2.0, 64.0)
            }
            None => 12.0,
        };
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new("Dessin technique — 4 vues orthographiques").strong(),
                );
                ui.add_space(4.0);
                // ligne 1 : DESSUS (haut-gauche) et DROITE (haut-droit)
                ui.horizontal(|ui| {
                    let (r_dessus, _) = ui.allocate_exact_size(
                        egui::vec2(TAILLE_VUE, TAILLE_VUE),
                        egui::Sense::hover(),
                    );
                    draw_vue_dessus_piece(ui, r_dessus, &piece_name, couleur, rot);
                    ui.add_space(6.0);
                    let (r_droite, _) = ui.allocate_exact_size(
                        egui::vec2(TAILLE_VUE, TAILLE_VUE),
                        egui::Sense::hover(),
                    );
                    draw_vue_ortho(
                        ui,
                        r_droite,
                        VueOrtho::Droite,
                        "DROITE",
                        &modele_piece,
                        emprise,
                        cell_proj,
                    );
                });
                ui.add_space(6.0);
                // ligne 2 : FACE (bas-gauche) et GAUCHE (bas-droit, à droite de la face)
                ui.horizontal(|ui| {
                    let (r_face, _) = ui.allocate_exact_size(
                        egui::vec2(TAILLE_VUE, TAILLE_VUE),
                        egui::Sense::hover(),
                    );
                    draw_vue_ortho(
                        ui,
                        r_face,
                        VueOrtho::Face,
                        "FACE",
                        &modele_piece,
                        emprise,
                        cell_proj,
                    );
                    ui.add_space(6.0);
                    let (r_gauche, _) = ui.allocate_exact_size(
                        egui::vec2(TAILLE_VUE, TAILLE_VUE),
                        egui::Sense::hover(),
                    );
                    draw_vue_ortho(
                        ui,
                        r_gauche,
                        VueOrtho::Gauche,
                        "GAUCHE",
                        &modele_piece,
                        emprise,
                        cell_proj,
                    );
                });
            });
            ui.add_space(24.0);
            ui.vertical(|ui| {
                ui.label(egui::RichText::new("Vue 3D").strong());
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(430.0, 300.0), egui::Sense::hover());
                show_brick_3d_preview(ui, rect, &piece_name, &color, rot);
            });
        });
        ui.add_space(10.0);
        ui.label(format!(
            "{} — empreinte {}×{} studs, hauteur {} brique",
            piece_name,
            pw,
            ph,
            &height_label(piece_height_of(&piece_name))
        ));
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label("Quantité");
            ui.add(egui::DragValue::new(&mut self.stock_qty).range(1..=999));
            if ui
                .add_sized(
                    [280.0, 36.0],
                    egui::Button::new("➕ Ajouter au stock").fill(bl(BL_GREEN)),
                )
                .clicked()
            {
                self.add_to_stock(piece_name.clone(), color.clone(), self.stock_qty);
            }
        });
        ui.add_space(8.0);
        if !self.status.is_empty() {
            let color = if self.status_error { bl(BL_RED) } else { bl(BL_GREEN) };
            ui.colored_label(color, &self.status);
        }
    }

    fn show_stock_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("📦 Gestion du stock");
        ui.label(
            "Configurez la pièce dans le panneau de gauche (catégorie, taille, couleur), puis ajoutez-la au stock.",
        );
        ui.add_space(8.0);

        // formulaire d'ajout
        egui::Frame::NONE
            .fill(Color32::from_rgb(0x3D, 0x3D, 0x3D))
            .stroke(Stroke::new(1.0_f32, bl(BL_DBG)))
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new("Ajouter :").strong());
                    ui.label(format!("{} — {}", self.selected_piece(), self.selected_color()));
                    ui.label("Quantité");
                    ui.add(egui::DragValue::new(&mut self.stock_qty).range(1..=999));
                    if ui
                        .add(egui::Button::new("➕ Ajouter au stock").fill(bl(BL_GREEN)))
                        .clicked()
                    {
                        let piece = self.selected_piece();
                        let color = self.selected_color().to_string();
                        let qty = self.stock_qty;
                        self.add_to_stock(piece, color, qty);
                    }
                });
            });
        ui.add_space(10.0);

        if self.stock.is_empty() {
            ui.label("Le stock est vide. Ajoutez des pièces avec le formulaire ci-dessus.");
            return;
        }

        let rows = available_parts(&self.stock_tuples(), &self.model);
        let total_stock: i32 = self.stock.iter().map(|e| e.qty).sum();
        let total_dispo: i32 = rows.iter().map(|r| r.4).sum();
        ui.label(format!(
            "{} référence(s) — {} pièce(s) en stock, {} disponible(s)",
            self.stock.len(),
            total_stock,
            total_dispo
        ));
        ui.add_space(4.0);

        // ----- recherche + tri -----
        let mut reset_page = false;
        ui.horizontal(|ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.stock_search)
                    .hint_text("Rechercher (pièce, couleur)…")
                    .desired_width(220.0),
            );
            if resp.changed() {
                reset_page = true;
            }
            ui.add_space(6.0);
            ui.label("Trier :");
            let sort_before = self.stock_sort;
            egui::ComboBox::from_id_salt("stock_sort")
                .selected_text(self.stock_sort.label())
                .show_ui(ui, |ui| {
                    for s in [
                        StockSort::Name,
                        StockSort::Category,
                        StockSort::Color,
                        StockSort::Qty,
                        StockSort::Dispo,
                    ] {
                        ui.selectable_value(&mut self.stock_sort, s, s.label());
                    }
                });
            if self.stock_sort != sort_before {
                reset_page = true;
            }
        });

        // indices des références filtrées par la recherche, puis triés
        let search = self.stock_search.trim().to_lowercase();
        let mut idxs: Vec<usize> = (0..self.stock.len())
            .filter(|&i| {
                search.is_empty()
                    || self.stock[i].piece_type.to_lowercase().contains(&search)
                    || self.stock[i].color.to_lowercase().contains(&search)
            })
            .collect();
        match self.stock_sort {
            StockSort::Name => idxs.sort_by(|&a, &b| {
                self.stock[a].piece_type.cmp(&self.stock[b].piece_type)
            }),
            StockSort::Category => idxs.sort_by(|&a, &b| {
                let ka = piece_def(&self.stock[a].piece_type)
                    .map(|d| d.kind as u8)
                    .unwrap_or(255);
                let kb = piece_def(&self.stock[b].piece_type)
                    .map(|d| d.kind as u8)
                    .unwrap_or(255);
                (ka, &self.stock[a].piece_type).cmp(&(kb, &self.stock[b].piece_type))
            }),
            StockSort::Color => idxs.sort_by(|&a, &b| {
                (&self.stock[a].color, &self.stock[a].piece_type)
                    .cmp(&(&self.stock[b].color, &self.stock[b].piece_type))
            }),
            StockSort::Qty => idxs.sort_by(|&a, &b| self.stock[b].qty.cmp(&self.stock[a].qty)),
            StockSort::Dispo => idxs.sort_by(|&a, &b| rows[b].4.cmp(&rows[a].4)),
        }

        // pagination : une page = tout ce qui tient à l'écran (colonnes × lignes)
        let card_w = 176.0_f32;
        let card_h = 218.0_f32;
        let cols = ((ui.available_width() + 8.0) / (card_w + 8.0))
            .floor()
            .max(1.0) as usize;
        let avail_h = (ui.available_height() - 64.0).max(120.0); // 2 lignes de contrôles
        let rows_pp = ((avail_h + 8.0) / (card_h + 8.0)).floor().max(1.0) as usize;
        let page_size = (cols * rows_pp).max(1);
        let n_pages = idxs.len().max(1).div_ceil(page_size);
        let mut page = if reset_page {
            0
        } else {
            self.stock_page.min(n_pages - 1)
        };

        // navigation de pages + info de filtrage
        ui.horizontal(|ui| {
            if !search.is_empty() {
                ui.label(format!(
                    "{} référence(s) trouvée(s) sur {}",
                    idxs.len(),
                    self.stock.len()
                ));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(page + 1 < n_pages, egui::Button::new("▶").small())
                    .clicked()
                {
                    page += 1;
                }
                ui.label(format!("Page {} / {}", page + 1, n_pages));
                if ui
                    .add_enabled(page > 0, egui::Button::new("◀").small())
                    .clicked()
                {
                    page -= 1;
                }
            });
        });
        ui.add_space(4.0);

        let mut qty_change: Option<(usize, i32)> = None;
        let mut to_remove: Option<usize> = None;
        if idxs.is_empty() {
            ui.label("Aucune pièce ne correspond à la recherche.");
        } else {
            let start = page * page_size;
            let end = (start + page_size).min(idxs.len());
            let page_idxs = &idxs[start..end];
            egui::ScrollArea::vertical().show(ui, |ui| {
                egui::Grid::new("stock_cards_grid")
                .num_columns(cols)
                .spacing(egui::vec2(8.0, 8.0))
                .show(ui, |ui| {
                    for (pos, &idx) in page_idxs.iter().enumerate() {
                        let e = &self.stock[idx];
                        let (_, _, _, used, dispo) = &rows[idx];
                        let (used, dispo) = (*used, *dispo);
                        let (card_rect, _) =
                            ui.allocate_exact_size(egui::vec2(card_w, card_h), egui::Sense::hover());
                        // fond de la carte dessiné par le parent (non clippé)
                        ui.painter().rect_filled(
                            card_rect,
                            egui::CornerRadius::same(6),
                            Color32::from_rgb(0x35, 0x35, 0x35),
                        );
                        ui.painter().rect_stroke(
                            card_rect,
                            egui::CornerRadius::same(6),
                            Stroke::new(1.0_f32, bl(BL_DBG)),
                            egui::StrokeKind::Inside,
                        );
                        let inner = card_rect.shrink(6.0);
                        let mut cu = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(inner)
                                .layout(egui::Layout::top_down(egui::Align::LEFT)),
                        );
                        // vignette : vue de face vectorielle de la pièce
                        let (dr, _) = cu.allocate_exact_size(
                            egui::vec2(inner.width(), 92.0),
                            egui::Sense::hover(),
                        );
                        cu.painter().rect_filled(dr, egui::CornerRadius::same(4), bl(BL_BLACK));
                        draw_piece_front(&cu.painter(), dr, &e.piece_type, &e.color);
                        cu.add_space(3.0);
                        cu.label(egui::RichText::new(&e.piece_type).size(12.0).strong());
                        cu.horizontal(|ui| {
                            let (sr, _) = ui.allocate_exact_size(
                                egui::vec2(10.0, 10.0),
                                egui::Sense::hover(),
                            );
                            ui.painter().rect_filled(
                                sr,
                                egui::CornerRadius::same(2),
                                bl(color_hex(&e.color)),
                            );
                            ui.label(egui::RichText::new(&e.color).size(11.0));
                        });
                        cu.horizontal(|ui| {
                            if ui.small_button("➖").clicked() {
                                qty_change = Some((idx, -1));
                            }
                            ui.label(egui::RichText::new(e.qty.to_string()).strong());
                            if ui.small_button("➕").clicked() {
                                qty_change = Some((idx, 1));
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.small_button("🗑").clicked() {
                                        to_remove = Some(idx);
                                    }
                                },
                            );
                        });
                        let txt = format!("dispo {} · util. {}", dispo, used);
                        if dispo == 0 && used > 0 {
                            cu.colored_label(bl(BL_RED), txt);
                        } else {
                            cu.label(egui::RichText::new(txt).size(11.0));
                        }
                        if (pos + 1) % cols == 0 {
                            ui.end_row();
                        }
                    }
                });
            });
        }
        self.stock_page = page;
        if let Some((idx, d)) = qty_change {
            self.stock[idx].qty = (self.stock[idx].qty + d).max(0);
            self.persist_stock();
        }
        if let Some(idx) = to_remove {
            self.stock.remove(idx);
            self.persist_stock();
        }
        if !self.status.is_empty() {
            let color = if self.status_error { bl(BL_RED) } else { bl(BL_GREEN) };
            ui.colored_label(color, &self.status);
        }
    }
}

/// Remplit un polygone étoilé (contour `rim` autour de `center`) par un
/// éventail de triangles explicite (Shape::Mesh) — robuste pour les contours
/// non convexes (engrenages, croix) où le remplissage implicite d'epaint
/// (éventail depuis le 1er point) produit des secteurs manquants.
fn fill_star(painter: &egui::Painter, center: Pos2, rim: &[Pos2], color: Color32) {
    if rim.len() < 3 {
        return;
    }
    let mut mesh = egui::Mesh::default();
    mesh.vertices.push(egui::epaint::Vertex {
        pos: center,
        uv: egui::epaint::WHITE_UV,
        color,
    });
    for p in rim {
        mesh.vertices.push(egui::epaint::Vertex {
            pos: *p,
            uv: egui::epaint::WHITE_UV,
            color,
        });
    }
    let n = rim.len() as u32;
    for i in 0..n {
        mesh.indices.extend_from_slice(&[0, 1 + i, 1 + (i + 1) % n]);
    }
    painter.add(egui::Shape::Mesh(Arc::new(mesh)));
}

/// Trace le contour fermé d'un polygone segment par segment. Un seul
/// Shape::line sur tout le contour créerait des pics « miter » géants aux
/// angles très aigus (dans le tessellateur epaint, normal/length_sq explose
/// quand length_sq → 0) — visible sur les valleys des engrenages.
fn stroke_segments(painter: &egui::Painter, pts: &[Pos2], stroke: Stroke) {
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        painter.add(egui::Shape::line(vec![a, b], stroke));
    }
}

/// Remplit un quad par un Mesh explicite (2 triangles). Évite le tessellateur
/// de chemins epaint (convex_polygon) dont le feathering utilise les normales
/// miter : aux angles écran très aigus (quad vu presque de profil), la normale
/// explose (normal/length_sq) et projette des pics parasites de plusieurs
/// dizaines de pixels.
fn fill_quad(painter: &egui::Painter, quad: [Pos2; 4], color: Color32) {
    let mut mesh = egui::Mesh::default();
    for p in quad {
        mesh.vertices.push(egui::epaint::Vertex {
            pos: p,
            uv: egui::epaint::WHITE_UV,
            color,
        });
    }
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    painter.add(egui::Shape::Mesh(Arc::new(mesh)));
}

// ----- Dessin technique : vues orthographiques projetées et cotées -----

/// Marges réservées aux cotes dans les vues projetées (pixels) : total
/// horizontal (cote verticale à gauche + respirations) et vertical
/// (titre en haut + cote horizontale en bas).
const MARGE_COTE_H: f32 = 76.0;
const MARGE_COTE_V: f32 = 80.0;

/// Fond clair et bordure communs aux vues « dessin technique » de la page
/// Création (4 vues orthographiques + Vue 3D).
const FOND_TECHNIQUE: Color32 = Color32::from_rgb(0xFA, 0xF8, 0xF2);
const BORDURE_TECHNIQUE: Color32 = Color32::from_rgb(0x99, 0x99, 0x99);

/// Peint le fond clair + la bordure d'une vue « dessin technique ».
fn fond_vue_technique(painter: &egui::Painter, rect: egui::Rect) {
    painter.rect_filled(rect, egui::CornerRadius::ZERO, FOND_TECHNIQUE);
    painter.rect_stroke(
        rect,
        egui::CornerRadius::ZERO,
        Stroke::new(1.0_f32, BORDURE_TECHNIQUE),
        egui::StrokeKind::Middle,
    );
}

/// Vue orthographique projetée (observateur à l'infini).
#[derive(Clone, Copy, PartialEq)]
enum VueOrtho {
    /// Observateur devant (−y, regardant +y) : écran = (x, z), x à droite.
    Face,
    /// Observateur à gauche (−x, regardant +x) : écran = (−y, z) — le devant
    /// (y petit) apparaît à droite, comme vu depuis la gauche.
    Gauche,
    /// Observateur à droite (+x, regardant −x) : écran = (y, z) — le devant
    /// (y petit) apparaît à gauche, comme vu depuis la droite.
    Droite,
}

/// Emprise du modèle : cases de grille en x/y, sommet z1 en briques.
#[derive(Clone, Copy)]
struct EmpriseModele {
    x0: i32,
    y0: i32,
    x1: i32, // exclus
    y1: i32, // exclus
    z1: f32, // sommet le plus haut (briques), tenons compris
}

impl EmpriseModele {
    /// Hauteur totale en studs verticaux (1 brique = 1,2 stud = 9,6 mm).
    fn hauteur_studs(&self) -> f32 {
        self.z1 * LAYER_IN_STUDS
    }
}

/// Calcule l'emprise du modèle (None si modèle vide). Le sommet z1 inclut
/// la hauteur des tenons (1,8 mm) des pièces qui en portent.
fn emprise_modele(model: &[Placement]) -> Option<EmpriseModele> {
    let mut e: Option<EmpriseModele> = None;
    for p in model {
        let (w, h, _) = piece_dims(&p.piece_type, p.rot);
        let mut haut = p.z0()
            + piece_height_of(&p.piece_type)
            + if a_tenons_dessus(&p.piece_type) {
                STUD_HEIGHT_LAYERS
            } else {
                0.0
            };
        // tige Technic : la section carrée peut dépasser la hauteur
        // nominale (connecteur ⌀0,9 stud, bague ⌀1,0 stud)
        if let Some(d) = piece_def(&p.piece_type) {
            if d.kind == Kind::Axle {
                let (diam, _) = axle_spec(&p.piece_type);
                haut = haut.max(p.z0() + diam / LAYER_IN_STUDS);
            }
            if is_connecteur_3651(&p.piece_type) {
                // tenon du dessus au-delà du corps (5/6 de brique)
                haut = haut.max(p.z0() + C3651_CORPS_H + STUD_HEIGHT_LAYERS);
            }
            // crémaillière : les dents dépassent au-dessus de la barre
            if d.kind == Kind::Rack {
                haut += RACK_TOOTH_H;
            }
        }
        match &mut e {
            Some(e) => {
                e.x0 = e.x0.min(p.x);
                e.y0 = e.y0.min(p.y);
                e.x1 = e.x1.max(p.x + w);
                e.y1 = e.y1.max(p.y + h);
                e.z1 = e.z1.max(haut);
            }
            None => {
                e = Some(EmpriseModele {
                    x0: p.x,
                    y0: p.y,
                    x1: p.x + w,
                    y1: p.y + h,
                    z1: haut,
                });
            }
        }
    }
    e
}

/// Une pièce porte-t-elle des tenons sur son dessus ? (cohérent avec les
/// vues 2D/3D existantes : pas de tenons sur phares, engrenages, axes,
/// pins, crémaillères, ni sur les variantes lisses).
fn a_tenons_dessus(piece_type: &str) -> bool {
    // pente double 3300 : toit en pignon, aucun tenon sur le dessus
    if is_pente_double(piece_type) {
        return false;
    }
    match piece_def(piece_type) {
        Some(d) => {
            // la clôture porte des tenons sur sa lisse haute malgré son
            // corps lisse (smooth)
            (!d.smooth || d.kind == Kind::Fence)
                && !matches!(
                    d.kind,
                    Kind::Headlight | Kind::Gear | Kind::Axle | Kind::Pin | Kind::Rack
                )
        }
        None => false,
    }
}

/// Pièce projetée dans une vue orthographique (coordonnées en studs).
struct PieceProj {
    idx: usize, // indice dans le modèle (pour les rendus dédiés)
    u0: f32,
    u1: f32, // bande horizontale occupée
    v0: f32,
    v1: f32, // bande verticale (v1 = sommet, tenons compris)
    v_corps: f32, // sommet du corps (sans tenons)
    prof: f32, // profondeur : plus petit = plus proche de l'observateur
    couleur: Color32,
    tenons: Vec<f32>, // centres u des tenons du dessus
}

/// Projette toutes les pièces dans le plan de la vue, triées du plus
/// lointain au plus proche (algorithme du peintre) ; à profondeur égale,
/// du bas vers le haut.
/// Centres u des tenons d'une plaque trouée (Kind::PlateHole) : uniquement
/// les rangées plates (avant l'arrondi), projetés dans la vue et
/// dédoublonnés (plusieurs rangées se projettent au même u).
fn plate_hole_tenons_u(p: &Placement, vue: VueOrtho) -> Vec<f32> {
    let Some(d) = piece_def(&p.piece_type) else {
        return Vec::new();
    };
    let (wl, hl) = (d.w as f32, d.h as f32);
    let y_arr = hl - wl / 2.0;
    let mut us: Vec<f32> = Vec::new();
    for sx in 0..d.w {
        for sy in 0..d.h {
            let ly = sy as f32 + 0.5;
            if ly >= y_arr {
                continue;
            }
            let (bx, by) = rot_map(p.rot, wl, hl, sx as f32 + 0.5, ly);
            let (wx, wy) = (p.x as f32 + bx, p.y as f32 + by);
            let u = match vue {
                VueOrtho::Face => wx,
                VueOrtho::Gauche => -wy,
                VueOrtho::Droite => wy,
            };
            if !us.iter().any(|&v| (v - u).abs() < 0.01) {
                us.push(u);
            }
        }
    }
    us
}

/// Centres u des tenons du treuil (Kind::Winch) : les 4 tenons des
/// supports, projetés dans la vue et dédoublonnés (deux rangées se
/// projettent au même u dans les vues de côté).
fn winch_tenons_u(p: &Placement, vue: VueOrtho) -> Vec<f32> {
    let Some(d) = piece_def(&p.piece_type) else {
        return Vec::new();
    };
    let (wl, hl) = (d.w as f32, d.h as f32);
    let mut us: Vec<f32> = Vec::new();
    for (lx, ly) in winch_studs(wl, hl) {
        let (bx, by) = rot_map(p.rot, wl, hl, lx, ly);
        let (wx, wy) = (p.x as f32 + bx, p.y as f32 + by);
        let u = match vue {
            VueOrtho::Face => wx,
            VueOrtho::Gauche => -wy,
            VueOrtho::Droite => wy,
        };
        if !us.iter().any(|&v| (v - u).abs() < 0.01) {
            us.push(u);
        }
    }
    us
}

/// Centres u des tenons de la plaque biseautée 2450 (6 tenons), projetés
/// dans la vue et dédoublonnés (plusieurs tenons se projettent au même u).
fn pb_tenons_u(p: &Placement, vue: VueOrtho) -> Vec<f32> {
    let mut us: Vec<f32> = Vec::new();
    for &(lx, ly) in PB_TENONS.iter() {
        let (bx, by) = rot_map(p.rot, 3.0, 3.0, lx, ly);
        let (wx, wy) = (p.x as f32 + bx, p.y as f32 + by);
        let u = match vue {
            VueOrtho::Face => wx,
            VueOrtho::Gauche => -wy,
            VueOrtho::Droite => wy,
        };
        if !us.iter().any(|&v| (v - u).abs() < 0.01) {
            us.push(u);
        }
    }
    us
}

/// Centre u du tenon unique de la plaque jumper 15573, projeté dans la vue.
fn pj_tenons_u(p: &Placement, vue: VueOrtho) -> Vec<f32> {
    let (bx, by) = rot_map(p.rot, 1.0, 2.0, PJ_TENON.0, PJ_TENON.1);
    let (wx, wy) = (p.x as f32 + bx, p.y as f32 + by);
    let u = match vue {
        VueOrtho::Face => wx,
        VueOrtho::Gauche => -wy,
        VueOrtho::Droite => wy,
    };
    vec![u]
}

fn projeter_pieces(model: &[Placement], vue: VueOrtho) -> Vec<PieceProj> {
    let mut liste = Vec::new();
    for (idx, p) in model.iter().enumerate() {
        let (w, h, kind) = piece_dims(&p.piece_type, p.rot);
        let z0 = p.z0();
        let v0 = z0 * LAYER_IN_STUDS;
        let v_corps = (z0 + piece_height_of(&p.piece_type)) * LAYER_IN_STUDS;
        let avec_tenons = a_tenons_dessus(&p.piece_type);
        let v1 = v_corps
            + if avec_tenons {
                STUD_HEIGHT_LAYERS * LAYER_IN_STUDS
            } else {
                0.0
            };
        // connecteur 3651 : tenon dessus ET dessous (hors corps)
        let (v0, v1) = if is_connecteur_3651(&p.piece_type) {
            (
                (z0 - STUD_HEIGHT_LAYERS) * LAYER_IN_STUDS,
                (z0 + C3651_CORPS_H + STUD_HEIGHT_LAYERS) * LAYER_IN_STUDS,
            )
        } else {
            (v0, v1)
        };
        let (u0, u1, prof, tenons) = match vue {
            VueOrtho::Face => (
                p.x as f32,
                (p.x + w) as f32,
                p.y as f32,
                (0..w).map(|i| p.x as f32 + i as f32 + 0.5).collect(),
            ),
            VueOrtho::Gauche => (
                -(p.y + h) as f32,
                -(p.y as f32),
                p.x as f32,
                (0..h).map(|j| -(p.y as f32 + j as f32 + 0.5)).collect(),
            ),
            VueOrtho::Droite => (
                p.y as f32,
                (p.y + h) as f32,
                -(p.x as f32),
                (0..h).map(|j| p.y as f32 + j as f32 + 0.5).collect(),
            ),
        };
        // treuil : la manivelle déborde en +y local — on étend la bande u
        // pour inclure le volant et la poignée dans le cadrage de la vue
        let (u0, u1) = if kind == Kind::Winch {
            if let Some(d) = piece_def(&p.piece_type) {
                let (wl, hl) = (d.w as f32, d.h as f32);
                let g = winch_geo(wl, hl);
                let mut a = u0;
                let mut b = u1;
                for ly in [g.knob_a, g.pin_b] {
                    let (bx, by) = rot_map(p.rot, wl, hl, g.cx, ly);
                    let (wx, wy) = (p.x as f32 + bx, p.y as f32 + by);
                    let u = match vue {
                        VueOrtho::Face => wx,
                        VueOrtho::Gauche => -wy,
                        VueOrtho::Droite => wy,
                    };
                    a = a.min(u);
                    b = b.max(u);
                }
                (a, b)
            } else {
                (u0, u1)
            }
        } else {
            (u0, u1)
        };
        // plaque clip 4085b : le clip déborde du côté local -y — on étend
        // la bande u pour inclure la fourche dans le cadrage de la vue
        let (u0, u1) = if is_plaque_clip(&p.piece_type) {
            if let Some(d) = piece_def(&p.piece_type) {
                let (wl, hl) = (d.w as f32, d.h as f32);
                let (mnx, mxx, mny, mxy) = emprise_clip_pc(p.rot, wl, hl);
                let (wx0, wy0) = (p.x as f32 + mnx, p.y as f32 + mny);
                let (wx1, wy1) = (p.x as f32 + mxx, p.y as f32 + mxy);
                let (a, b) = match vue {
                    VueOrtho::Face => (wx0, wx1),
                    VueOrtho::Gauche => (-wy1, -wy0),
                    VueOrtho::Droite => (wy0, wy1),
                };
                (u0.min(a), u1.max(b))
            } else {
                (u0, u1)
            }
        } else {
            (u0, u1)
        };
        let tenons = if kind == Kind::PlateHole && avec_tenons {
            plate_hole_tenons_u(p, vue)
        } else if kind == Kind::Winch && avec_tenons {
            winch_tenons_u(p, vue)
        } else if is_plaque_bisautee(&p.piece_type) && avec_tenons {
            pb_tenons_u(p, vue)
        } else if is_plaque_jumper(&p.piece_type) && avec_tenons {
            pj_tenons_u(p, vue)
        } else {
            tenons
        };
        liste.push(PieceProj {
            idx,
            u0,
            u1,
            v0,
            v1,
            v_corps,
            prof,
            couleur: hex_to_color32(color_hex(&p.color)),
            tenons: if avec_tenons { tenons } else { Vec::new() },
        });
    }
    liste.sort_by(|a, b| b.prof.total_cmp(&a.prof).then(a.v0.total_cmp(&b.v0)));
    liste
}

/// Une pièce projetée est-elle entièrement cachée par une pièce strictement
/// plus proche dont le contour la contient ? (approximation des arêtes
/// cachées, suffisante pour un dessin technique d'atelier).
fn est_cachee(liste: &[PieceProj], i: usize) -> bool {
    let a = &liste[i];
    liste.iter().enumerate().any(|(j, b)| {
        j != i
            && b.prof < a.prof - 0.001
            && b.u0 <= a.u0 + 0.01
            && b.u1 >= a.u1 - 0.01
            && b.v0 <= a.v0 + 0.01
            && b.v1 >= a.v1 - 0.01
    })
}

/// Éclaircit une couleur vers le blanc (part = 0..1) : remplissages
/// pastel des vues techniques.
fn eclaircir(c: Color32, part: f32) -> Color32 {
    let f = |v: u8| (v as f32 + (255.0 - v as f32) * part).round() as u8;
    Color32::from_rgba_unmultiplied(f(c.r()), f(c.g()), f(c.b()), c.a())
}

/// Ligne pointillée (arêtes cachées) entre deux points écran.
fn ligne_pointillee(painter: &egui::Painter, a: Pos2, b: Pos2, stylo: Stroke) {
    let d = b - a;
    let len = d.length();
    if len < 1.0 {
        return;
    }
    let dir = d / len;
    let (dash, gap) = (5.0_f32, 3.0_f32);
    let mut t = 0.0_f32;
    while t < len {
        let t2 = (t + dash).min(len);
        painter.line_segment([a + dir * t, a + dir * t2], stylo);
        t = t2 + gap;
    }
}

/// Cercle en pointillés (arête cachée circulaire, ex. tube de renfort
/// sous une plaque Technic) : segments d'arc alternés.
fn cercle_pointille(painter: &egui::Painter, c: Pos2, r: f32, stylo: Stroke) {
    const N: usize = 24;
    let tau = std::f32::consts::TAU;
    for i in 0..N {
        if i % 2 == 1 {
            continue;
        }
        let a0 = i as f32 / N as f32 * tau;
        let a1 = (i + 1) as f32 / N as f32 * tau;
        painter.line_segment(
            [
                egui::pos2(c.x + r * a0.cos(), c.y + r * a0.sin()),
                egui::pos2(c.x + r * a1.cos(), c.y + r * a1.sin()),
            ],
            stylo,
        );
    }
}

/// Cote style dessin technique entre deux points écran `a` et `b` :
/// lignes d'attache, ligne de cote décalée de `deport` pixels le long de
/// la perpendiculaire (−d.y, d.x), flèches pleines aux deux extrémités et
/// texte centré (horizontal) sur pastille de fond.
fn draw_cote(
    painter: &egui::Painter,
    a: Pos2,
    b: Pos2,
    deport: f32,
    texte: &str,
    col: Color32,
    fond: Color32,
) {
    let d = b - a;
    let len = d.length();
    if len < 2.0 || deport.abs() < 1.0 {
        return;
    }
    let dir = d / len;
    let perp = egui::vec2(-dir.y, dir.x);
    let a2 = a + perp * deport;
    let b2 = b + perp * deport;
    let stylo = Stroke::new(1.0_f32, col);
    let signe = deport.signum();
    // lignes d'attache : petit jeu près de la pièce, dépassement après la cote
    painter.line_segment([a + perp * (signe * 2.0), a2 + perp * (signe * 4.0)], stylo);
    painter.line_segment([b + perp * (signe * 2.0), b2 + perp * (signe * 4.0)], stylo);
    // ligne de cote
    painter.line_segment([a2, b2], stylo);
    // flèches : triangles pleins dont la pointe touche la ligne d'attache
    let fleche = |pointe: Pos2, vers_interieur: egui::Vec2| {
        let base = pointe + vers_interieur * 7.0;
        painter.add(egui::Shape::convex_polygon(
            vec![pointe, base + perp * 2.2, base - perp * 2.2],
            col,
            Stroke::NONE,
        ));
    };
    fleche(a2, dir);
    fleche(b2, -dir);
    // texte centré sur pastille de fond ; pivoté à 90° pour les cotes
    // verticales (convention dessin technique : lecture de bas en haut)
    let galley = painter.layout(
        texte.to_string(),
        egui::FontId::proportional(11.0),
        col,
        f32::INFINITY,
    );
    let milieu = a2 + (b2 - a2) / 2.0;
    let gsz = galley.size();
    if dir.y.abs() > dir.x.abs() {
        // cote verticale : texte pivoté de −90° centré sur le milieu
        let angle = -std::f32::consts::FRAC_PI_2;
        let pos = milieu
            - egui::emath::Rot2::from_angle(angle) * egui::vec2(gsz.x / 2.0, gsz.y / 2.0);
        // empreinte tournée : largeur et hauteur échangées
        let pastille =
            egui::Rect::from_center_size(milieu, egui::vec2(gsz.y + 2.0, gsz.x + 6.0));
        painter.rect_filled(pastille, egui::CornerRadius::ZERO, fond);
        let mut forme = egui::epaint::TextShape::new(pos, galley, col);
        forme.angle = angle;
        painter.add(egui::Shape::Text(forme));
    } else {
        let pastille =
            egui::Rect::from_center_size(milieu, gsz + egui::vec2(6.0, 2.0));
        painter.rect_filled(pastille, egui::CornerRadius::ZERO, fond);
        painter.text(
            milieu,
            egui::Align2::CENTER_CENTER,
            texte,
            egui::FontId::proportional(11.0),
            col,
        );
    }
}

/// Texte d'une cote horizontale en tenons (1 tenon = 8 mm), avec accord.
fn texte_cote_tenons(n: i32) -> String {
    format!(
        "{} tenon{} — {} mm",
        n,
        if n > 1 { "s" } else { "" },
        n * 8
    )
}

/// Texte de la cote verticale : hauteur en briques (9,6 mm) et en mm.
fn texte_cote_hauteur(z1_briques: f32) -> String {
    let mm = z1_briques * 9.6;
    let mm_txt = if (mm - mm.round()).abs() < 0.05 {
        format!("{:.0}", mm)
    } else {
        format!("{:.1}", mm)
    }
    .replace('.', ",");
    let b = z1_briques.round() as i32;
    if (z1_briques - z1_briques.round()).abs() < 0.01 && z1_briques >= 0.999 {
        format!(
            "{} brique{} — {} mm",
            b,
            if b > 1 { "s" } else { "" },
            mm_txt
        )
    } else {
        format!("{} mm", mm_txt)
    }
}

/// Vue de dessus technique d'une pièce (page Création) : contour projeté
/// dans le plan (x, y) — emprise tournée selon `rot` —, tenons en cercles,
/// contours spécifiques par kind (ellipse, engrenage, axe, pin, crémaillère,
/// rampe de pente), et cotes largeur/profondeur en tenons. Style dessin
/// technique : fond clair, traits sombres.
/// Positions clés du treuil 73037 (Kind::Winch) dans le repère local
/// (x ∈ [0,wl], y ∈ [0,hl], z en briques) — voir les constantes WINCH_*
/// dans lego_builder.rs. L'empreinte est verrouillée à 2×4 par les règles
/// de catégorie ; les positions en y sont des fractions de hl.
struct WinchGeo {
    cx: f32,                  // centre en x = axe du tambour
    sup_a: f32,               // support avant : y ∈ [0, sup_a]
    sup_b: f32,               // support arrière : y ∈ [sup_b, hl]
    fl_a0: f32, fl_a1: f32,   // flasque avant
    fl_b0: f32, fl_b1: f32,   // flasque arrière
    knob_a: f32, knob_b: f32, // volant de manivelle (déborde en +y)
    pin_b: f32,               // bout de la poignée de manivelle
    axle_rv: f32,             // rayon vertical axe/noyau (briques)
    flange_rv: f32,           // rayon vertical des flasques (briques)
    knob_rv: f32,             // rayon vertical du volant (briques)
    notch_z: f32,             // bas de l'encoche d'axe (parois d'extrémité)
}

fn winch_geo(wl: f32, hl: f32) -> WinchGeo {
    WinchGeo {
        cx: wl / 2.0,
        sup_a: WINCH_SUPPORT_FRAC * hl,
        sup_b: hl - WINCH_SUPPORT_FRAC * hl,
        fl_a0: WINCH_FLANGE_A0 * hl,
        fl_a1: WINCH_FLANGE_A1 * hl,
        fl_b0: WINCH_FLANGE_B0 * hl,
        fl_b1: WINCH_FLANGE_B1 * hl,
        knob_a: WINCH_KNOB_A * hl,
        knob_b: WINCH_KNOB_B * hl,
        pin_b: WINCH_PIN_B * hl,
        axle_rv: WINCH_AXLE_R / LAYER_IN_STUDS,
        flange_rv: WINCH_FLANGE_R / LAYER_IN_STUDS,
        knob_rv: WINCH_KNOB_R / LAYER_IN_STUDS,
        notch_z: WINCH_AXLE_Z - WINCH_AXLE_R / LAYER_IN_STUDS,
    }
}

/// Les 4 tenons du treuil (sur les supports), en coordonnées locales.
fn winch_studs(wl: f32, hl: f32) -> [(f32, f32); 4] {
    let g = winch_geo(wl, hl);
    [
        (wl / 4.0, g.sup_a / 2.0),
        (3.0 * wl / 4.0, g.sup_a / 2.0),
        (wl / 4.0, (hl + g.sup_b) / 2.0),
        (3.0 * wl / 4.0, (hl + g.sup_b) / 2.0),
    ]
}

/// Treuil 73037 vu de dessus : cuvette pleine, supports aux extrémités,
/// tambour (bande des flasques + noyau plus étroit), volant et poignée de
/// manivelle qui débordent en +y local, tenons sur les supports.
/// `pt` mappe (lx, ly) local → écran, `cell` = pixels par stud.
fn draw_winch_dessus(
    painter: &egui::Painter,
    pt: &impl Fn(f32, f32) -> Pos2,
    wl: f32,
    hl: f32,
    cell: f32,
    couleur: Color32,
    avec_tenons: bool,
    stylo: Stroke,
    stylo_fin: Stroke,
) {
    let g = winch_geo(wl, hl);
    let quad = |x0: f32, y0: f32, x1: f32, y1: f32| -> Vec<Pos2> {
        vec![pt(x0, y0), pt(x1, y0), pt(x1, y1), pt(x0, y1)]
    };
    // cuvette (empreinte pleine)
    painter.add(egui::Shape::convex_polygon(
        quad(0.0, 0.0, wl, hl),
        couleur,
        stylo,
    ));
    // supports aux deux extrémités (plus sombres)
    for (ya, yb) in [(0.0, g.sup_a), (g.sup_b, hl)] {
        painter.add(egui::Shape::convex_polygon(
            quad(0.0, ya, wl, yb),
            shade(couleur, -12),
            stylo_fin,
        ));
    }
    // tambour : bande des flasques, puis noyau plus étroit par-dessus
    painter.add(egui::Shape::convex_polygon(
        quad(g.cx - WINCH_FLANGE_R, g.fl_a0, g.cx + WINCH_FLANGE_R, g.fl_b1),
        shade(couleur, -22),
        stylo_fin,
    ));
    painter.add(egui::Shape::convex_polygon(
        quad(g.cx - WINCH_AXLE_R, g.fl_a1, g.cx + WINCH_AXLE_R, g.fl_b0),
        shade(couleur, -38),
        stylo_fin,
    ));
    // volant de manivelle et poignée (débordent de l'empreinte en +y)
    painter.add(egui::Shape::convex_polygon(
        quad(g.cx - WINCH_KNOB_R, g.knob_a, g.cx + WINCH_KNOB_R, g.knob_b),
        shade(couleur, -22),
        stylo_fin,
    ));
    painter.add(egui::Shape::convex_polygon(
        quad(g.cx - WINCH_AXLE_R, g.knob_b, g.cx + WINCH_AXLE_R, g.pin_b),
        shade(couleur, -38),
        stylo_fin,
    ));
    // tenons sur les supports
    if avec_tenons {
        for (lx, ly) in winch_studs(wl, hl) {
            painter.circle(
                pt(lx, ly),
                STUD_RADIUS_STUDS * cell,
                shade(couleur, 10),
                stylo_fin,
            );
        }
    }
}

fn draw_vue_dessus_piece(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    piece_name: &str,
    couleur: Color32,
    rot: i32,
) {
    let painter = ui.painter().with_clip_rect(rect);
    let zero = egui::CornerRadius::ZERO;
    let fond = FOND_TECHNIQUE;
    let encre = Color32::from_rgb(0x33, 0x33, 0x33);
    fond_vue_technique(&painter, rect);
    painter.text(
        rect.left_top() + egui::vec2(10.0, 7.0),
        egui::Align2::LEFT_TOP,
        "DESSUS",
        egui::FontId::proportional(13.0),
        encre,
    );

    let (w, h, kind) = piece_dims(piece_name, rot);
    // zone utile (hors titre et cotes), mêmes marges que les autres vues
    let zone = egui::Rect::from_min_max(
        rect.left_top() + egui::vec2(56.0, 28.0),
        rect.right_bottom() - egui::vec2(20.0, 52.0),
    );
    // mapping local (non tourné) → emprise tournée, pour les kinds asymétriques
    let d = piece_def(piece_name);
    let (wl, hl) = d.map(|d| (d.w as f32, d.h as f32)).unwrap_or((w as f32, h as f32));
    // emprise de dessin : pour le treuil, la manivelle déborde en +y local —
    // on centre la vue sur l'emprise étendue (coins passés par rot_map)
    let (bw, bh, bx0, by0) = if kind == Kind::Winch {
        let he = hl * WINCH_PIN_B;
        let mut mnx = f32::INFINITY;
        let mut mxx = f32::NEG_INFINITY;
        let mut mny = f32::INFINITY;
        let mut mxy = f32::NEG_INFINITY;
        for (lx, ly) in [(0.0, 0.0), (wl, 0.0), (wl, he), (0.0, he)] {
            let (bx, by) = rot_map(rot, wl, hl, lx, ly);
            mnx = mnx.min(bx);
            mxx = mxx.max(bx);
            mny = mny.min(by);
            mxy = mxy.max(by);
        }
        (mxx - mnx, mxy - mny, mnx, mny)
    } else if is_plaque_clip(piece_name) {
        // plaque clip 4085b : le clip déborde du côté local -y — on
        // centre la vue sur l'emprise étendue (coins passés par rot_map)
        let (mnx, mxx, mny, mxy) = emprise_clip_pc(rot, wl, hl);
        (mxx - mnx, mxy - mny, mnx, mny)
    } else {
        (w as f32, h as f32, 0.0, 0.0)
    };
    let cell = (zone.width() / bw).min(zone.height() / bh).clamp(4.0, 64.0);
    // origine = coin haut-gauche de l'emprise tournée (x → droite, y → bas)
    let ox = zone.center().x - (bx0 + bw / 2.0) * cell;
    let oy = zone.center().y - (by0 + bh / 2.0) * cell;
    let sx = |x: f32| ox + x * cell;
    let sy = |y: f32| oy + y * cell;
    let remplir = eclaircir(couleur, 0.55);
    let stylo = Stroke::new(1.5_f32, encre);
    let stylo_fin = Stroke::new(1.0_f32, encre);
    let stud_r = cell * STUD_RADIUS_STUDS;
    let local = |lx: f32, ly: f32| {
        let (bx, by) = rot_map(rot, wl, hl, lx, ly);
        egui::pos2(sx(bx), sy(by))
    };

    match kind {
        Kind::Round | Kind::RoundPlate => {
            // cylindre vu de dessus : ellipse inscrite dans l'emprise
            // (rayon plein — les tenons des cases d'angle affleurent le bord)
            let ccx = sx(w as f32 / 2.0);
            let ccy = sy(h as f32 / 2.0);
            let ra = (w as f32 * cell / 2.0).max(2.0);
            let rb = (h as f32 * cell / 2.0).max(2.0);
            let ellipse: Vec<Pos2> = (0..32)
                .map(|i| {
                    let t = i as f32 / 32.0 * std::f32::consts::TAU;
                    egui::pos2(ccx + ra * t.cos(), ccy + rb * t.sin())
                })
                .collect();
            painter.add(egui::Shape::convex_polygon(ellipse, remplir, stylo));
            if is_tire(piece_name) {
                // pneu : trou central (anneau)
                let inner: Vec<Pos2> = (0..32)
                    .map(|i| {
                        let t = i as f32 / 32.0 * std::f32::consts::TAU;
                        egui::pos2(ccx + ra * 0.55 * t.cos(), ccy + rb * 0.55 * t.sin())
                    })
                    .collect();
                painter.add(egui::Shape::convex_polygon(inner, fond, stylo_fin));
            } else if a_tenons_dessus(piece_name) {
                // tenons aux centres des cases incluses dans le cylindre
                // (le vrai rond 2x2 3941 en porte 4, tronqués par la paroi)
                let seuil = seuil_tenons_rond(w as f32, h as f32);
                for ix in 0..w {
                    for iy in 0..h {
                        let lx = ix as f32 + 0.5;
                        let ly = iy as f32 + 0.5;
                        let ex = (lx - w as f32 / 2.0) / (w as f32 / 2.0);
                        let ey = (ly - h as f32 / 2.0) / (h as f32 / 2.0);
                        if ex * ex + ey * ey <= seuil {
                            painter.circle(egui::pos2(sx(lx), sy(ly)), stud_r, remplir, stylo_fin);
                        }
                    }
                }
            }
        }
        Kind::Gear => {
            // engrenage vu de dessus : contour denté, moyeu, croix d'axe, trous
            let g = gear_geom(w.max(1));
            let ccx = sx(w as f32 / 2.0);
            let ccy = sy(h as f32 / 2.0);
            // mise à l'échelle pour que les dents tiennent dans l'emprise
            let sc = cell * w as f32 / (2.0 * g.r_tip);
            let pts: Vec<Pos2> = gear_outline(&g)
                .iter()
                .map(|(px, py)| egui::pos2(ccx + px * sc, ccy + py * sc))
                .collect();
            painter.add(egui::Shape::convex_polygon(pts, remplir, stylo));
            for (dx, dy, r) in gear_lightening_holes(w.max(1)) {
                painter.circle(
                    egui::pos2(ccx + dx * sc, ccy + dy * sc),
                    (r * sc).max(1.0),
                    fond,
                    stylo_fin,
                );
            }
            painter.circle(egui::pos2(ccx, ccy), g.r_hub * sc, remplir, stylo_fin);
            let cross: Vec<Pos2> = axle_cross(0.09, 0.28)
                .iter()
                .map(|(px, py)| egui::pos2(ccx + px * sc, ccy + py * sc))
                .collect();
            painter.add(egui::Shape::convex_polygon(cross, encre, Stroke::NONE));
        }
        Kind::Axle if is_connecteur_3651(piece_name) => {
            // connecteur 3651 vu de dessus (dessin technique)
            draw_c3651_dessus(&painter, &local, cell, remplir, stylo, stylo_fin, stylo_fin);
        }
        Kind::Axle if is_bague_collerettes(piece_name) => {
            // bague à collerettes 3713 vue de dessus (dessin technique) :
            // profil étagé + trou traversant caché en pointillés
            let pt = |lx: f32, ly: f32| local(lx, ly + 0.5);
            draw_bc_dessus(&painter, &pt, remplir, stylo, stylo_fin);
        }
        Kind::Axle => {
            // tige Technic vue de dessus : reprise de draw_axle_2d — 3 bandes
            // (ailerons latéraux + âme centrale) avec arêtes à ±la / ±wa,
            // lignes d'extrémité et butée ; la croix de section se voit
            // dans la vue de face (draw_axe_vue).
            let (diam, stop) = axle_spec(piece_name);
            draw_axle_2d(
                &painter,
                sx(0.0),
                sy(0.0),
                w,
                h,
                cell,
                diam,
                stop,
                remplir,
                rect.center(),
                0.0,
                rot,
            );
        }
        Kind::Pin => {
            // pin vu de dessus : reprise de draw_pin_2d (tige, tête,
            // épaulement) — le profil se voit dans les vues de côté
            draw_pin_2d(
                &painter,
                sx(0.0),
                sy(0.0),
                w,
                h,
                cell,
                remplir,
                rect.center(),
                0.0,
                rot,
                piece_name,
            );
        }
        Kind::Rack => {
            // crémaillière vue de dessus : reprise de draw_rack_2d (barre +
            // dents traversantes) — le profil des dents se voit de côté
            draw_rack_2d(
                &painter,
                sx(0.0),
                sy(0.0),
                w,
                h,
                cell,
                remplir,
                rect.center(),
                0.0,
                rot,
            );
        }
        Kind::PlateHole => {
            // plaque trouée 3176 vue de dessus : empreinte arrondie
            // (rectangle + demi-disque de rayon w/2 en bout de y local),
            // tenons sur les rangées plates, trou vertical visible
            // (cercle rempli du fond = on voit à travers)
            let r_arr = wl / 2.0;
            let y_arr = hl - r_arr;
            let mut poly: Vec<Pos2> = vec![local(0.0, 0.0), local(wl, 0.0), local(wl, y_arr)];
            const NA: i32 = 24;
            for i in 0..=NA {
                let a = i as f32 / NA as f32 * std::f32::consts::PI;
                poly.push(local(wl / 2.0 + r_arr * a.cos(), y_arr + r_arr * a.sin()));
            }
            poly.push(local(0.0, y_arr));
            painter.add(egui::Shape::convex_polygon(poly, remplir, stylo));
            for sx in 0..wl as i32 {
                for sy in 0..hl as i32 {
                    let lx = sx as f32 + 0.5;
                    let ly = sy as f32 + 0.5;
                    if ly >= y_arr {
                        continue;
                    }
                    painter.circle(local(lx, ly), stud_r, remplir, stylo_fin);
                }
            }
            let cc = local(wl / 2.0, hl - r_arr / 2.0);
            painter.circle(cc, STUD_RADIUS_STUDS * cell, fond, stylo_fin);
        }
        Kind::Winch => {
            // treuil 73037 vu de dessus : cuvette, supports, tambour,
            // manivelle qui déborde en +y local, tenons sur les supports
            draw_winch_dessus(
                &painter,
                &local,
                wl,
                hl,
                cell,
                remplir,
                a_tenons_dessus(piece_name),
                stylo,
                stylo_fin,
            );
        }
        Kind::Plate if is_plaque_jumper(piece_name) => {
            // plaque jumper 15573 vue de dessus (dessin technique) :
            // emprise, rainure cachée en pointillés, tenon central creux
            draw_pj_dessus(
                &painter, &local, wl, hl, remplir, stylo, stylo_fin, stud_r, remplir, stylo_fin,
                fond,
            );
        }
        Kind::Plate if is_plaque_clip(piece_name) => {
            // plaque clip 4085b vue de dessus (dessin technique) :
            // emprise, tenon central, clip en U (fente traversante
            // laissée vide — on voit le fond au travers)
            draw_pc_dessus(&painter, &local, remplir, stylo, stud_r, remplir, stylo_fin);
        }
        Kind::Plate if is_plaque_technic(piece_name) => {
            // plaque Technic 32001 vue de dessus (dessin technique) :
            // emprise, 12 tenons, 5 trous traversants (fond visible au
            // travers) + tubes de renfort cachés en pointillés
            draw_pt_dessus(
                &painter, &local, wl, hl, remplir, stylo, stud_r, remplir, stylo_fin,
                PT_TROU_R * cell, fond, PT_TUBE_R * cell, stylo_fin, !piece_smooth(piece_name),
            );
        }
        Kind::Plate if is_plaque_bisautee(piece_name) => {
            // plaque biseautée 2450 vue de dessus (dessin technique) :
            // pentagone + arête de coupe + 6 tenons
            draw_pb_dessus(&painter, &local, remplir, stylo, stylo_fin, stud_r, remplir, stylo_fin);
        }
        Kind::Slope | Kind::SlopeInv if is_pente_double(piece_name) => {
            // pente double 3300 vue de dessus (dessin technique) : deux
            // versants en deux teintes + ligne de faîtage
            draw_pdouble_dessus(&painter, &local, wl, hl, remplir, stylo, stylo_fin);
        }
        _ => {
            // pièce rectangulaire : emprise tournée + tenons en cercles
            let r = egui::Rect::from_min_max(
                egui::pos2(sx(0.0), sy(0.0)),
                egui::pos2(sx(w as f32), sy(h as f32)),
            );
            painter.rect_filled(r, zero, remplir);
            painter.rect_stroke(r, zero, stylo, egui::StrokeKind::Middle);
            if kind == Kind::Slope || kind == Kind::SlopeInv {
                if slope_corner_applicable(piece_name, wl, hl) {
                    // double rampe : contour du plat supérieur (carré au coin
                    // arrière-gauche) + arête de hanche diagonale ; visibles
                    // pour une pente normale, cachés (pointillés) sous le
                    // dessus plein d'une pente inversée
                    let bh = piece_height_of(piece_name);
                    let (sc, tc, drop_a, drop_b) =
                        slope_corner_dims(bh, wl, hl, slope_angle_of(piece_name));
                    let (hx, hy, _) = slope_corner_hip(sc, tc, wl, hl, drop_a, drop_b);
                    let traits = [
                        (local(0.0, tc), local(sc, tc)), // bord avant du plat
                        (local(sc, 0.0), local(sc, tc)), // bord droit du plat
                        (local(sc, tc), local(hx, hy)),  // arête de hanche
                    ];
                    for (a, b) in traits {
                        if kind == Kind::SlopeInv {
                            ligne_pointillee(&painter, a, b, stylo_fin);
                        } else {
                            painter.line_segment([a, b], stylo_fin);
                        }
                    }
                } else {
                    // trait marquant le début de la rampe (à 1 stud du bord
                    // arrière) : visible pour une pente normale, caché sous le
                    // dessus plein d'une pente inversée (pointillés)
                    let t = 1.0_f32.min(hl);
                    if kind == Kind::SlopeInv {
                        ligne_pointillee(&painter, local(0.0, t), local(wl, t), stylo_fin);
                    } else {
                        painter.line_segment([local(0.0, t), local(wl, t)], stylo_fin);
                    }
                }
            }
            if kind == Kind::Headlight {
                // phare : trou traversant selon y local, caché vu de dessus
                let r = 0.2 * wl.min(hl);
                for lx in [wl / 2.0 - r, wl / 2.0 + r] {
                    ligne_pointillee(&painter, local(lx, 0.0), local(lx, hl), stylo_fin);
                }
            } else if kind == Kind::Fence {
                // clôture : vu de dessus, la lisse haute couvre toute
                // l'empreinte ; seuls ses tenons (axe local x = wl/2,
                // positions entières 1..hl) sont visibles
                for k in 1..hl as i32 {
                    let cc = local(wl / 2.0, k as f32);
                    painter.circle(cc, stud_r, remplir, stylo_fin);
                }
            } else if a_tenons_dessus(piece_name) {
                if kind == Kind::Slope || kind == Kind::SlopeInv {
                    // plat supérieur : bande arrière pleine largeur pour une
                    // pente simple, carré au coin arrière-gauche pour une
                    // double rampe ; tenons uniquement sur ce plat (pente
                    // normale) ou sur tout le dessus avec anneaux creux hors
                    // du plat (pente inversée, la découpe passe en dessous)
                    let corner = slope_corner_applicable(piece_name, wl, hl);
                    let (sc, tc) = if corner {
                        (1.0_f32.min(wl), 1.0_f32.min(hl))
                    } else {
                        (wl, 1.0_f32.min(hl))
                    };
                    for ix in 0..wl as i32 {
                        for iy in 0..hl as i32 {
                            let lx = ix as f32 + 0.5;
                            let ly = iy as f32 + 0.5;
                            let sur_plat = lx <= sc && ly <= tc;
                            if kind == Kind::Slope && !sur_plat {
                                continue; // rampe : pas de tenon
                            }
                            let cc = local(lx, ly);
                            painter.circle(cc, stud_r, remplir, stylo_fin);
                            if kind == Kind::SlopeInv && !sur_plat {
                                painter.circle_filled(cc, stud_r * 0.5, fond);
                            }
                        }
                    }
                } else {
                    for ix in 0..w {
                        for iy in 0..h {
                            let cc = egui::pos2(sx(ix as f32 + 0.5), sy(iy as f32 + 0.5));
                            painter.circle(cc, stud_r, remplir, stylo_fin);
                            if kind == Kind::Technic {
                                // tenons creux : trou central
                                painter.circle_filled(cc, stud_r * 0.5, fond);
                            }
                        }
                    }
                }
            }
            if kind == Kind::Arch || kind == Kind::ArchTall {
                // arche : arêtes du tunnel traversant (selon x local) cachées
                // vu de dessus, entre les pieds
                let rx = ((hl - 2.0) / 2.0).max(0.3);
                for hy in [hl / 2.0 - rx, hl / 2.0 + rx] {
                    ligne_pointillee(&painter, local(0.0, hy), local(wl, hy), stylo_fin);
                }
            }
            if kind == Kind::Technic {
                // trous Technic (selon x local) cachés vu de dessus
                let r = 0.3 * wl.min(hl);
                if let Some(dd) = piece_def(piece_name) {
                    for hy in hole_positions(&dd) {
                        for yy in [hy - r, hy + r] {
                            ligne_pointillee(&painter, local(0.0, yy), local(wl, yy), stylo_fin);
                        }
                    }
                }
            }
            if kind == Kind::HingeMale || kind == Kind::HingeFemale {
                // barillet vertical planté au coin, qui dépasse de l'emprise :
                // disque plein r=0,41 (mâle, dessus du barillet) ou anneau de
                // douille r=0,3..0,4 ouvert en haut (femelle)
                if let Some(dd) = d {
                    let (alx, aly) = hinge_anchor_local(kind, &dd);
                    let cc = local(alx, aly);
                    if kind == Kind::HingeMale {
                        painter.circle(cc, 0.41 * cell, remplir, stylo_fin);
                    } else {
                        painter.circle(cc, 0.4 * cell, remplir, stylo_fin);
                        painter.circle(cc, 0.3 * cell, fond, stylo_fin);
                    }
                }
            }
            if kind == Kind::ShutterHolder {
                // support de volet 3581 : les deux plots de la face locale
                // +x se projettent l'un sur l'autre vu de dessus — languette
                // de 0,4 tenon de large (centrée), saillie 0,1 tenon
                let tab = [
                    local(wl, hl / 2.0 - 0.2),
                    local(wl + 0.1, hl / 2.0 - 0.2),
                    local(wl + 0.1, hl / 2.0 + 0.2),
                    local(wl, hl / 2.0 + 0.2),
                ];
                painter.add(egui::Shape::convex_polygon(tab.to_vec(), remplir, stylo_fin));
            }
        }
    }

    // cotes : largeur (x) sous la vue, profondeur (y) à gauche
    draw_cote(
        &painter,
        egui::pos2(sx(0.0), sy(h as f32)),
        egui::pos2(sx(w as f32), sy(h as f32)),
        (rect.bottom() - 24.0) - sy(h as f32),
        &texte_cote_tenons(w),
        encre,
        fond,
    );
    draw_cote(
        &painter,
        egui::pos2(sx(0.0), sy(0.0)),
        egui::pos2(sx(0.0), sy(h as f32)),
        sx(0.0) - (rect.left() + 30.0),
        &texte_cote_tenons(h),
        encre,
        fond,
    );
}

/// Dessine une tige Technic (Kind::Axle : axe, connecteur, bague) dans une
/// vue orthographique. Conventions reprises de draw_axle_2d / draw_axle_3d :
/// demi-envergure la = diam/2, demi-épaisseur d'aileron wa = 0,38·la, tige
/// posée sur son aileron inférieur (centre vertical = z0 + la en studs).
/// - vue dans l'axe de la tige → croix de section (+) ; si la butée fait
///   face à l'observateur elle masque la croix (disque ⌀1 stud), sinon son
///   disque dépasse autour de la croix ;
/// - vue perpendiculaire → tige en longueur en 3 bandes (ailerons latéraux
///   sombres + âme centrale claire) avec arêtes longitudinales à ±la / ±wa,
///   lignes d'extrémité et butée le cas échéant.
fn draw_axe_vue(
    painter: &egui::Painter,
    p: &Placement,
    vue: VueOrtho,
    sx: &impl Fn(f32) -> f32,
    sy: &impl Fn(f32) -> f32,
    cell: f32,
    couleur: Color32,
) {
    let (w, h, _) = piece_dims(&p.piece_type, p.rot);
    let (diam, stop) = axle_spec(&p.piece_type);
    let la = diam / 2.0;
    let wa = la * 0.38;
    let horizontal = w >= h; // tige le long de x si vrai, sinon le long de y
    let v_centre = p.z0() * LAYER_IN_STUDS + la;
    let d = piece_def(&p.piece_type).expect("pièce inconnue");
    // position monde du centre du bout portant la butée (local y = 0)
    let (bx, by) = rot_map(p.rot, d.w as f32, d.h as f32, d.w as f32 / 2.0, 0.0);
    let bout = (p.x as f32 + bx, p.y as f32 + by);
    // centre perpendiculaire monde (cp) et plage axiale monde (t0..t1)
    let (cp, t0, t1) = if horizontal {
        (p.y as f32 + h as f32 / 2.0, p.x as f32, p.x as f32 + w as f32)
    } else {
        (p.x as f32 + w as f32 / 2.0, p.y as f32, p.y as f32 + h as f32)
    };

    let sombre = shade(couleur, -16);
    let clair = shade(couleur, 14);
    let stylo = Stroke::new(1.0_f32, shade(couleur, -70));
    let zero = egui::CornerRadius::ZERO;

    // vue dans l'axe de la tige ?
    let dans_axe = match vue {
        VueOrtho::Face => !horizontal,                    // observateur −y
        VueOrtho::Gauche | VueOrtho::Droite => horizontal, // observateurs ±x
    };

    if dans_axe {
        // croix de section ; u = x (Face), −y (Gauche), y (Droite)
        let u_centre = match vue {
            VueOrtho::Face => cp,
            VueOrtho::Gauche => -cp,
            VueOrtho::Droite => cp,
        };
        let centre = egui::pos2(sx(u_centre), sy(v_centre));
        let mid = (t0 + t1) / 2.0;
        let bout_proche = match vue {
            VueOrtho::Face => bout.1 < mid,   // observateur −y : y petit = proche
            VueOrtho::Gauche => bout.0 < mid, // observateur −x
            VueOrtho::Droite => bout.0 > mid, // observateur +x
        };
        if stop && !bout_proche {
            // butée à l'arrière : son disque dépasse autour de la croix
            painter.circle(centre, 0.5 * cell, sombre, stylo);
        }
        if stop && bout_proche {
            // butée devant : disque plein qui masque la croix
            painter.circle(centre, 0.5 * cell, clair, stylo);
        } else {
            let cross = axle_cross(wa, la);
            let pts: Vec<Pos2> = cross
                .iter()
                .map(|(a, b)| egui::pos2(sx(u_centre + a), sy(v_centre + b)))
                .collect();
            painter.add(egui::Shape::convex_polygon(pts, clair, stylo));
        }
        return;
    }

    // vue perpendiculaire : tige en longueur. Plage axiale dans l'écran u
    // (u = x pour Face, −y pour Gauche, y pour Droite).
    let (ua, ub) = match vue {
        VueOrtho::Face => (t0, t1),
        VueOrtho::Gauche => (-t1, -t0),
        VueOrtho::Droite => (t0, t1),
    };
    // rectangle en coordonnées vue (u horizontal, v vertical vers le haut)
    let rect_uv = |u_a: f32, u_b: f32, v_a: f32, v_b: f32| -> egui::Rect {
        egui::Rect::from_min_max(
            egui::pos2(sx(u_a.min(u_b)), sy(v_a.max(v_b))),
            egui::pos2(sx(u_a.max(u_b)), sy(v_a.min(v_b))),
        )
    };
    // 3 bandes : ailerons latéraux (sombres) + âme centrale (claire)
    painter.rect_filled(rect_uv(ua, ub, v_centre - la, v_centre - wa), zero, sombre);
    painter.rect_filled(rect_uv(ua, ub, v_centre - wa, v_centre + wa), zero, clair);
    painter.rect_filled(rect_uv(ua, ub, v_centre + wa, v_centre + la), zero, sombre);
    // arêtes longitudinales à ±la / ±wa et lignes d'extrémité
    for v in [
        v_centre - la,
        v_centre - wa,
        v_centre + wa,
        v_centre + la,
    ] {
        painter.line_segment(
            [egui::pos2(sx(ua), sy(v)), egui::pos2(sx(ub), sy(v))],
            stylo,
        );
    }
    for u in [ua, ub] {
        painter.line_segment(
            [
                egui::pos2(sx(u), sy(v_centre - la)),
                egui::pos2(sx(u), sy(v_centre + la)),
            ],
            stylo,
        );
    }
    // butée d'arrêt : bande perpendiculaire à l'extrémité qui la porte
    if stop {
        let u_bout = match vue {
            VueOrtho::Face => bout.0,   // u = x
            VueOrtho::Gauche => -bout.1, // u = −y
            VueOrtho::Droite => bout.1,  // u = y
        };
        let (u_a, u_b) = if u_bout <= (ua + ub) / 2.0 {
            (u_bout, u_bout + 0.16)
        } else {
            (u_bout - 0.16, u_bout)
        };
        let r = rect_uv(u_a, u_b, v_centre - 0.5, v_centre + 0.5);
        painter.rect_filled(r, zero, clair);
        painter.rect_stroke(r, zero, stylo, egui::StrokeKind::Middle);
    }
}

/// Dessine une pièce dans une vue latérale de la page Création en tenant
/// compte de sa géométrie réelle (conventions reprises des rendus 2D/3D
/// existants) : boîte + tenons pour les pièces pleines, croix de section
/// pour les tiges et pins vus dans leur axe, 3 bandes sinon, profil de
/// pente, dents de crémaillère, ouverture d'arche, trou de phare, trous
/// Technic, ouverture de fenêtre. `proj` porte la projection (boîte
/// englobante, cadrage, tri), `p` la pièce elle-même.
#[allow(clippy::too_many_arguments)]
fn draw_piece_vue_complete(
    painter: &egui::Painter,
    proj: &PieceProj,
    p: &Placement,
    vue: VueOrtho,
    sx: &impl Fn(f32) -> f32,
    sy: &impl Fn(f32) -> f32,
    cell: f32,
    encre: Color32,
    zero: egui::CornerRadius,
) {
    let Some(d) = piece_def(&p.piece_type) else {
        return;
    };
    let kind = d.kind;
    let couleur = eclaircir(proj.couleur, 0.55);
    let (wl, hl) = (d.w as f32, d.h as f32);
    let z0 = p.z0();
    let bh = piece_height_of(&p.piece_type);
    let z1 = z0 + bh;
    // local -> u écran (u = x monde pour Face, −y pour Gauche, y pour Droite)
    let w2u = |lx: f32, ly: f32| -> f32 {
        let (bx, by) = rot_map(p.rot, wl, hl, lx, ly);
        let (wx, wy) = (p.x as f32 + bx, p.y as f32 + by);
        match vue {
            VueOrtho::Face => wx,
            VueOrtho::Gauche => -wy,
            VueOrtho::Droite => wy,
        }
    };
    let z2v = |z: f32| z * LAYER_IN_STUDS;
    // la vue regarde-t-elle dans l'axe local x / y ?
    let (axx, axy) = rot_normal(p.rot, 1.0, 0.0);
    let (ayx, ayy) = rot_normal(p.rot, 0.0, 1.0);
    let (vx, vy) = match vue {
        VueOrtho::Face => (0.0, 1.0),
        VueOrtho::Gauche => (1.0, 0.0),
        VueOrtho::Droite => (-1.0, 0.0),
    };
    let long_x = (vx * axx + vy * axy).abs() > 0.5;
    let long_y = (vx * ayx + vy * ayy).abs() > 0.5;
    // rectangle en coordonnées vue (u horizontal, v vertical vers le haut)
    let rect_uv = |u_a: f32, u_b: f32, v_a: f32, v_b: f32| -> egui::Rect {
        egui::Rect::from_min_max(
            egui::pos2(sx(u_a.min(u_b)), sy(v_a.max(v_b))),
            egui::pos2(sx(u_a.max(u_b)), sy(v_a.min(v_b))),
        )
    };
    let sombre = shade(couleur, -16);
    let clair = shade(couleur, 14);
    let stylo = Stroke::new(1.0_f32, shade(couleur, -70));
    let stylo_fin = Stroke::new(1.0_f32, encre);
    let trou = Color32::from_rgb(0x40, 0x40, 0x40);

    // ----- rendus de remplacement (la boîte générique ne convient pas) -----
    if is_connecteur_3651(&p.piece_type) {
        draw_c3651_vue_ortho(painter, p, vue, sx, sy, cell, couleur, encre);
        return;
    }
    if is_pente_double(&p.piece_type) {
        // pente double 3300 : dalle + versant (vue dans l'axe des versants)
        // ou pignon triangulaire (vue dans l'axe du faîtage)
        draw_pdouble_vue_ortho(painter, p, vue, sx, sy, couleur, encre);
        return;
    }
    if is_bague_collerettes(&p.piece_type) {
        // bague à collerettes 3713 : anneau dans l'axe, profil étagé
        // perpendiculairement (draw_axe_vue ne convient pas)
        draw_bc_vue_ortho(painter, p, vue, sx, sy, cell, couleur, encre);
        return;
    }
    match kind {
        Kind::Axle => {
            draw_axe_vue(painter, p, vue, sx, sy, cell, couleur);
            return;
        }
        Kind::Pin => {
            // axe local y à mi-hauteur (z0 + 0,5 brique), profil de révolution ;
            // l'axe est sur le bord local x=0 (coordonnée entière) — même
            // convention que draw_pin_3d/draw_pin_2d — pour pouvoir coïncider
            // avec les trous Technic, qui sont entre les tenons
            let v_c = z2v(z0 + 0.5);
            if is_axle_pin(&p.piece_type) {
                // pin axe 3749 : moitié axe cruciforme + collerette +
                // tige lisse avec trou borgne
                let len = hl;
                let half = len / 2.0;
                let ct = PIN_AXLE_COLLAR_T.min(half * 0.5);
                if long_y {
                    // vue dans l'axe : extrémité proche (bout axe ou bout pin)
                    let (hx, hy) = rot_map(p.rot, wl, hl, 0.0, 0.0);
                    let (tx, ty) = rot_map(p.rot, wl, hl, 0.0, hl);
                    let (hx, hy) = (p.x as f32 + hx, p.y as f32 + hy);
                    let (tx, ty) = (p.x as f32 + tx, p.y as f32 + ty);
                    let bout_axe_proche = match vue {
                        VueOrtho::Face => hy < ty, // observateur −y
                        VueOrtho::Gauche => hx < tx, // observateur −x
                        VueOrtho::Droite => hx > tx, // observateur +x
                    };
                    let centre = egui::pos2(sx(w2u(0.0, 0.0)), sy(v_c));
                    // collerette centrale (r=0,40) visible autour de l'embout
                    painter.circle(centre, PIN_HEAD_R * cell, sombre, stylo);
                    if bout_axe_proche {
                        // bout axe : croix cruciforme pleine (éventail)
                        let cross = axle_cross(PIN_AXLE_WA, PIN_AXLE_LA);
                        let rim: Vec<Pos2> = cross
                            .iter()
                            .map(|(px, py)| {
                                egui::pos2(centre.x + px * cell, centre.y - py * cell)
                            })
                            .collect();
                        fill_star(painter, centre, &rim, clair);
                        for w in rim.windows(2) {
                            painter.line_segment([w[0], w[1]], stylo);
                        }
                        painter.line_segment([rim[rim.len() - 1], rim[0]], stylo);
                    } else {
                        // bout pin : disque de tige + trou borgne sombre
                        painter.circle(centre, PIN_AXLE_SHAFT_R * cell, clair, stylo);
                        painter.circle_filled(centre, PIN_AXLE_BORE_R * cell, trou);
                    }
                } else {
                    // vue perpendiculaire : bandes le long de l'axe
                    let u_of = |t: f32| w2u(0.0, t);
                    // moitié axe : bande ±LA avec arêtes intérieures ±WA
                    let r_axle =
                        rect_uv(u_of(0.0), u_of(half), v_c - PIN_AXLE_LA, v_c + PIN_AXLE_LA);
                    painter.rect_filled(r_axle, zero, couleur);
                    painter.rect_stroke(r_axle, zero, stylo, egui::StrokeKind::Middle);
                    for du in [-PIN_AXLE_WA, PIN_AXLE_WA] {
                        painter.line_segment(
                            [
                                egui::pos2(sx(u_of(0.0)), sy(v_c + du)),
                                egui::pos2(sx(u_of(half)), sy(v_c + du)),
                            ],
                            stylo_fin,
                        );
                    }
                    // collerette centrale
                    let r_col = rect_uv(
                        u_of(half),
                        u_of(half + ct),
                        v_c - PIN_HEAD_R,
                        v_c + PIN_HEAD_R,
                    );
                    painter.rect_filled(r_col, zero, clair);
                    painter.rect_stroke(r_col, zero, stylo, egui::StrokeKind::Middle);
                    // tige lisse
                    let r_shaft = rect_uv(
                        u_of(half + ct),
                        u_of(len),
                        v_c - PIN_AXLE_SHAFT_R,
                        v_c + PIN_AXLE_SHAFT_R,
                    );
                    painter.rect_filled(r_shaft, zero, couleur);
                    painter.rect_stroke(r_shaft, zero, stylo, egui::StrokeKind::Middle);
                    // trou borgne caché : pointillés à ± rayon sur la tige
                    for du in [-PIN_AXLE_BORE_R, PIN_AXLE_BORE_R] {
                        ligne_pointillee(
                            painter,
                            egui::pos2(sx(u_of(half + ct)), sy(v_c + du)),
                            egui::pos2(sx(u_of(len)), sy(v_c + du)),
                            stylo_fin,
                        );
                    }
                }
                return;
            }
            let connecteur = is_connecteur(&p.piece_type);
            if long_y {
                // vue dans l'axe : disque de l'extrémité la plus proche
                let (hx, hy) = rot_map(p.rot, wl, hl, 0.0, 0.0);
                let (tx, ty) = rot_map(p.rot, wl, hl, 0.0, hl);
                let (hx, hy) = (p.x as f32 + hx, p.y as f32 + hy);
                let (tx, ty) = (p.x as f32 + tx, p.y as f32 + ty);
                let tete_proche = match vue {
                    VueOrtho::Face => hy < ty, // observateur −y
                    VueOrtho::Gauche => hx < tx, // observateur −x
                    VueOrtho::Droite => hx > tx, // observateur +x
                };
                let centre = egui::pos2(sx(w2u(0.0, 0.0)), sy(v_c));
                if connecteur {
                    // double embout symétrique : la collerette centrale
                    // (r=0,40) dépasse autour de l'embout proche (r=0,315),
                    // qui est creux (alésage r=0,19)
                    painter.circle(centre, PIN_HEAD_R * cell, sombre, stylo);
                    painter.circle(centre, 0.315 * cell, clair, stylo);
                    painter.circle_filled(centre, PIN_BORE_R * cell, trou);
                } else if tete_proche {
                    painter.circle(centre, PIN_HEAD_R * cell, clair, stylo);
                } else {
                    // tête à l'arrière : elle dépasse autour du bout chanfreiné
                    painter.circle(centre, PIN_HEAD_R * cell, sombre, stylo);
                    painter.circle(centre, PIN_TIP_R * cell, clair, stylo);
                }
            } else {
                // vue perpendiculaire : profil de révolution (trapèze par
                // segment + arêtes aux points de rupture)
                let prof = pin_profile_of(&p.piece_type, hl);
                for win in prof.windows(2) {
                    let (t1, r1) = win[0];
                    let (t2, r2) = win[1];
                    let quad = [
                        egui::pos2(sx(w2u(0.0, t1)), sy(v_c + r1)),
                        egui::pos2(sx(w2u(0.0, t2)), sy(v_c + r2)),
                        egui::pos2(sx(w2u(0.0, t2)), sy(v_c - r2)),
                        egui::pos2(sx(w2u(0.0, t1)), sy(v_c - r1)),
                    ];
                    painter.add(egui::Shape::convex_polygon(quad.to_vec(), couleur, stylo));
                }
                for &(t, r) in &prof {
                    painter.line_segment(
                        [
                            egui::pos2(sx(w2u(0.0, t)), sy(v_c - r)),
                            egui::pos2(sx(w2u(0.0, t)), sy(v_c + r)),
                        ],
                        stylo,
                    );
                }
                if connecteur {
                    // alésages des embouts (cachés) en pointillés : r=0,19
                    // sur 0,425 stud depuis chaque bout
                    let prof_bore = 0.425_f32.min(hl as f32 / 2.0);
                    for (t_a, t_b) in [(0.0, prof_bore), (hl as f32 - prof_bore, hl as f32)] {
                        for dr in [-PIN_BORE_R, PIN_BORE_R] {
                            ligne_pointillee(
                                painter,
                                egui::pos2(sx(w2u(0.0, t_a)), sy(v_c + dr)),
                                egui::pos2(sx(w2u(0.0, t_b)), sy(v_c + dr)),
                                stylo_fin,
                            );
                        }
                    }
                }
            }
            return;
        }
        Kind::Winch => {
            // treuil 73037 : cuvette 2×4 (semelle + parois périmétriques),
            // deux supports avec 4 tenons, tambour à axe longitudinal
            // (flasques + noyau) et manivelle (volant + poignée) qui
            // déborde en +y local. Vue de côté (long_x) : profil de la
            // paroi latérale, tambour émergeant au-dessus du muret
            // central, manivelle au bout. Vue dans l'axe (long_y) : bout
            // de la cuvette (paroi + encoche + axe + support + tenons)
            // ou, côté manivelle, volant + poignée devant la cuvette.
            let g = winch_geo(wl, hl);
            let cx = g.cx;
            let zt = |dz: f32| z2v(z0 + dz); // hauteur relative → v
            // disque pointillé (arête cachée) dans le plan (u, v)
            let disque_pointille = |cu: f32, cv: f32, r: f32| {
                const ND: usize = 16;
                for i in 0..ND {
                    if i % 2 == 1 {
                        continue;
                    }
                    let t0 = i as f32 / ND as f32 * std::f32::consts::TAU;
                    let t1 = (i + 1) as f32 / ND as f32 * std::f32::consts::TAU;
                    painter.line_segment(
                        [
                            egui::pos2(sx(cu + r * t0.cos()), sy(cv + r * t0.sin())),
                            egui::pos2(sx(cu + r * t1.cos()), sy(cv + r * t1.sin())),
                        ],
                        stylo_fin,
                    );
                }
            };
            // observateur côté +y local (manivelle) ?
            let vers_manivelle = ayx * vx + ayy * vy < 0.0;
            if long_x {
                // ----- vue de côté (perpendiculaire à l'axe du tambour)
                // u ne dépend que de ly ; le treuil est symétrique en x.
                let u_of = |ly: f32| w2u(cx, ly);
                // paroi latérale proche (côté observateur en x local)
                let pres_x = if axx * -vx + axy * -vy > 0.0 { wl } else { 0.0 };
                let uw = |ly: f32| w2u(pres_x, ly);
                // 1) tambour d'abord : flasques et noyau émergeant au-dessus
                //    du muret central (la paroi proche les recouvre dessous)
                let v_muret = zt(WINCH_SIDE_MID_TOP);
                for (ya, yb, r_v, col) in [
                    (g.fl_a0, g.fl_a1, g.flange_rv, sombre),
                    (g.fl_a1, g.fl_b0, g.axle_rv, shade(couleur, -30)),
                    (g.fl_b0, g.fl_b1, g.flange_rv, sombre),
                ] {
                    let r = rect_uv(u_of(ya), u_of(yb), v_muret, zt(WINCH_AXLE_Z + r_v));
                    painter.rect_filled(r, zero, col);
                    painter.rect_stroke(r, zero, stylo_fin, egui::StrokeKind::Middle);
                }
                // 2) paroi latérale proche : 3 rectangles remplis + contour
                for (ya, yb, ztop) in [
                    (0.0, g.sup_a, WINCH_WALL_TOP),
                    (g.sup_a, g.sup_b, WINCH_SIDE_MID_TOP),
                    (g.sup_b, hl, WINCH_WALL_TOP),
                ] {
                    let r = rect_uv(uw(ya), uw(yb), zt(0.0), zt(ztop));
                    painter.rect_filled(r, zero, couleur);
                }
                let profil: [(f32, f32); 8] = [
                    (0.0, 0.0),
                    (hl, 0.0),
                    (hl, WINCH_WALL_TOP),
                    (g.sup_b, WINCH_WALL_TOP),
                    (g.sup_b, WINCH_SIDE_MID_TOP),
                    (g.sup_a, WINCH_SIDE_MID_TOP),
                    (g.sup_a, WINCH_WALL_TOP),
                    (0.0, WINCH_WALL_TOP),
                ];
                for w in profil.windows(2) {
                    painter.line_segment(
                        [
                            egui::pos2(sx(uw(w[0].0)), sy(zt(w[0].1))),
                            egui::pos2(sx(uw(w[1].0)), sy(zt(w[1].1))),
                        ],
                        stylo,
                    );
                }
                painter.line_segment(
                    [
                        egui::pos2(sx(uw(0.0)), sy(zt(WINCH_WALL_TOP))),
                        egui::pos2(sx(uw(0.0)), sy(zt(0.0))),
                    ],
                    stylo,
                );
                // 3) supports au-dessus des parois d'extrémité
                for (ya, yb) in [(0.0, g.sup_a), (g.sup_b, hl)] {
                    let r = rect_uv(uw(ya), uw(yb), zt(WINCH_WALL_TOP), zt(2.0));
                    painter.rect_filled(r, zero, couleur);
                    painter.rect_stroke(r, zero, stylo, egui::StrokeKind::Middle);
                }
                // 4) tenons (les deux rangées se projettent au même u)
                for ly in [g.sup_a / 2.0, (hl + g.sup_b) / 2.0] {
                    let uc = uw(ly);
                    let r = rect_uv(
                        uc - STUD_RADIUS_STUDS,
                        uc + STUD_RADIUS_STUDS,
                        zt(2.0),
                        zt(2.0 + STUD_HEIGHT_LAYERS),
                    );
                    painter.rect_filled(r, zero, couleur);
                    painter.rect_stroke(r, zero, stylo_fin, egui::StrokeKind::Middle);
                }
                // 5) manivelle au bout +y : volant puis poignée
                let rk = rect_uv(
                    u_of(g.knob_a),
                    u_of(g.knob_b),
                    zt(WINCH_AXLE_Z - g.knob_rv),
                    zt(WINCH_AXLE_Z + g.knob_rv),
                );
                painter.rect_filled(rk, zero, clair);
                painter.rect_stroke(rk, zero, stylo, egui::StrokeKind::Middle);
                let rp = rect_uv(
                    u_of(g.knob_b),
                    u_of(g.pin_b),
                    zt(WINCH_CRANK_Z - g.axle_rv),
                    zt(WINCH_CRANK_Z + g.axle_rv),
                );
                painter.rect_filled(rp, zero, clair);
                painter.rect_stroke(rp, zero, stylo, egui::StrokeKind::Middle);
                // 6) axe caché derrière les parois d'extrémité (pointillés)
                for (ya, yb) in [(0.0, g.fl_a0), (g.fl_b1, hl)] {
                    for dz in [WINCH_AXLE_Z - g.axle_rv, WINCH_AXLE_Z + g.axle_rv] {
                        ligne_pointillee(
                            painter,
                            egui::pos2(sx(u_of(ya)), sy(zt(dz))),
                            egui::pos2(sx(u_of(yb)), sy(zt(dz))),
                            stylo_fin,
                        );
                    }
                }
            } else {
                // ----- vue dans l'axe du tambour (bout de la pièce)
                // u ne dépend que de lx
                let u_of = |lx: f32| w2u(lx, 0.0);
                if vers_manivelle {
                    // observateur côté manivelle : cuvette derrière,
                    // volant et poignée devant
                    let r = rect_uv(u_of(0.0), u_of(wl), zt(0.0), zt(2.0));
                    painter.rect_filled(r, zero, couleur);
                    painter.rect_stroke(r, zero, stylo, egui::StrokeKind::Middle);
                    // flasques cachés derrière le volant (pointillés)
                    disque_pointille(u_of(cx), zt(WINCH_AXLE_Z), WINCH_FLANGE_R);
                    // volant (disque de rayon knob_r centré sur l'axe)
                    painter.circle(
                        egui::pos2(sx(u_of(cx)), sy(zt(WINCH_AXLE_Z))),
                        WINCH_KNOB_R * cell,
                        clair,
                        stylo,
                    );
                    // poignée (disque à hauteur crank_z)
                    painter.circle(
                        egui::pos2(sx(u_of(cx)), sy(zt(WINCH_CRANK_Z))),
                        WINCH_AXLE_R * cell,
                        clair,
                        stylo,
                    );
                    // tenons du support proche (dépassent au-dessus du volant)
                    for lx in [wl / 4.0, 3.0 * wl / 4.0] {
                        let r = rect_uv(
                            u_of(lx) - STUD_RADIUS_STUDS,
                            u_of(lx) + STUD_RADIUS_STUDS,
                            zt(2.0),
                            zt(2.0 + STUD_HEIGHT_LAYERS),
                        );
                        painter.rect_filled(r, zero, couleur);
                        painter.rect_stroke(r, zero, stylo_fin, egui::StrokeKind::Middle);
                    }
                } else {
                    // observateur côté paroi d'extrémité : paroi avec
                    // encoche d'axe, support au-dessus, tenons
                    let nh = WINCH_AXLE_R; // demi-largeur de l'encoche
                    for (xa, xb, za, zb) in [
                        (0.0, cx - nh, 0.0, WINCH_WALL_TOP),
                        (cx + nh, wl, 0.0, WINCH_WALL_TOP),
                        (cx - nh, cx + nh, 0.0, g.notch_z),
                    ] {
                        let r = rect_uv(u_of(xa), u_of(xb), zt(za), zt(zb));
                        painter.rect_filled(r, zero, couleur);
                        painter.rect_stroke(r, zero, stylo, egui::StrokeKind::Middle);
                    }
                    // axe dans l'encoche (disque de rayon axle_r)
                    painter.circle(
                        egui::pos2(sx(u_of(cx)), sy(zt(WINCH_AXLE_Z))),
                        WINCH_AXLE_R * cell,
                        clair,
                        stylo,
                    );
                    // support au-dessus de la paroi
                    let r = rect_uv(u_of(0.0), u_of(wl), zt(WINCH_WALL_TOP), zt(2.0));
                    painter.rect_filled(r, zero, couleur);
                    painter.rect_stroke(r, zero, stylo, egui::StrokeKind::Middle);
                    // tenons (deux rangées projetées au même u)
                    for lx in [wl / 4.0, 3.0 * wl / 4.0] {
                        let r = rect_uv(
                            u_of(lx) - STUD_RADIUS_STUDS,
                            u_of(lx) + STUD_RADIUS_STUDS,
                            zt(2.0),
                            zt(2.0 + STUD_HEIGHT_LAYERS),
                        );
                        painter.rect_filled(r, zero, couleur);
                        painter.rect_stroke(r, zero, stylo_fin, egui::StrokeKind::Middle);
                    }
                    // caché derrière : flasques, volant et poignée
                    disque_pointille(u_of(cx), zt(WINCH_AXLE_Z), WINCH_FLANGE_R);
                    disque_pointille(u_of(cx), zt(WINCH_AXLE_Z), WINCH_KNOB_R);
                    disque_pointille(u_of(cx), zt(WINCH_CRANK_Z), WINCH_AXLE_R);
                }
            }
            return;
        }
        Kind::Fence => {
            // clôture 3185 : vue dans l'axe local x (long_x) = face treillis
            // (lisses haute/basse, montants d'extrémité, barreaux en X,
            // tenons sur la lisse haute) ; vue dans l'axe local y = bout
            // plein (lisses + montant d'extrémité remplissent la silhouette,
            // les tenons alignés se projettent en un seul)
            // lisses plafonnées à 30 % de la hauteur (clôtures basses)
            let rail = FENCE_RAIL_H.min(bh * 0.3);
            let post = FENCE_POST_W;
            let v_tenon_haut = z2v(z1 + STUD_HEIGHT_LAYERS);
            if long_x {
                // u suit la longueur locale y
                let u_of = |ly: f32| w2u(0.0, ly);
                // lisses haute et basse (pleine longueur)
                for (za, zb) in [(z0, z0 + rail), (z1 - rail, z1)] {
                    let r = rect_uv(u_of(0.0), u_of(hl), z2v(za), z2v(zb));
                    painter.rect_filled(r, zero, couleur);
                    painter.rect_stroke(r, zero, stylo, egui::StrokeKind::Middle);
                }
                // montants d'extrémité entre les lisses
                for (ya, yb) in [(0.0, post), (hl - post, hl)] {
                    let r = rect_uv(u_of(ya), u_of(yb), z2v(z0 + rail), z2v(z1 - rail));
                    painter.rect_filled(r, zero, couleur);
                    painter.rect_stroke(r, zero, stylo, egui::StrokeKind::Middle);
                }
                // barreaux diagonaux en X entre les lisses
                let z_bot = z0 + rail;
                let z_top = z1 - rail;
                let inner = hl - 2.0 * post;
                if inner > 0.2 {
                    // même trame que la vue 3D : pas ~1,2 tenon
                    let n_x = ((inner / 1.2).round() as i32).max(1);
                    let pitch = inner / n_x as f32;
                    let half = (0.42 * pitch).min(0.75);
                    let bar = Stroke::new((FENCE_BAR_W * cell).max(1.5), shade(couleur, -70));
                    for i in 0..n_x {
                        let cc = post + (i as f32 + 0.5) * pitch;
                        for (ya, za, yb, zb) in [
                            (cc - half, z_bot, cc + half, z_top),
                            (cc - half, z_top, cc + half, z_bot),
                        ] {
                            painter.line_segment(
                                [
                                    egui::pos2(sx(u_of(ya)), sy(z2v(za))),
                                    egui::pos2(sx(u_of(yb)), sy(z2v(zb))),
                                ],
                                bar,
                            );
                        }
                    }
                }
                // tenons sur la lisse haute (axe local x = wl/2)
                for k in 1..hl as i32 {
                    let uc = w2u(wl / 2.0, k as f32);
                    let tenon = rect_uv(
                        uc - STUD_RADIUS_STUDS,
                        uc + STUD_RADIUS_STUDS,
                        z2v(z1),
                        v_tenon_haut,
                    );
                    painter.rect_filled(tenon, zero, couleur);
                    painter.rect_stroke(tenon, zero, stylo_fin, egui::StrokeKind::Middle);
                }
            } else {
                // vue de bout : silhouette pleine sur toute la hauteur
                let r = rect_uv(w2u(0.0, 0.0), w2u(wl, 0.0), z2v(z0), z2v(z1));
                painter.rect_filled(r, zero, couleur);
                painter.rect_stroke(r, zero, Stroke::new(1.5_f32, encre), egui::StrokeKind::Middle);
                // les tenons de la lisse haute, alignés dans l'axe de vue,
                // se projettent en une seule silhouette centrée
                let uc = w2u(wl / 2.0, 0.0);
                let tenon = rect_uv(
                    uc - STUD_RADIUS_STUDS,
                    uc + STUD_RADIUS_STUDS,
                    z2v(z1),
                    v_tenon_haut,
                );
                painter.rect_filled(tenon, zero, couleur);
                painter.rect_stroke(tenon, zero, stylo_fin, egui::StrokeKind::Middle);
            }
            return;
        }
        Kind::Arch | Kind::ArchTall if long_x => {
            // vue dans l'axe du tunnel : la face visible est un rectangle
            // avec une échancrure en arc en bas. Remplissage par tranches
            // verticales (sans traits internes) + contour, pour que le
            // tunnel laisse voir ce qui est derrière (plus de fond sombre).
            let rx = ((hl - 2.0) / 2.0).max(0.3);
            let rz = (rx / LAYER_IN_STUDS).min(bh * 0.75);
            let hauteur_arc = |ly: f32| -> f32 {
                let t = (ly - hl / 2.0) / rx;
                if t.abs() >= 1.0 {
                    0.0
                } else {
                    rz * (1.0 - t * t).sqrt()
                }
            };
            let u_of = |ly: f32| w2u(0.0, ly);
            const N: i32 = 48;
            let y_g = hl / 2.0 - rx;
            let y_d = hl / 2.0 + rx;
            let mut tranches: Vec<(f32, f32, f32)> = Vec::new();
            if y_g > 0.0 {
                tranches.push((0.0, y_g, z0));
            }
            for i in 0..N {
                let ya = y_g + (y_d - y_g) * i as f32 / N as f32;
                let yb = y_g + (y_d - y_g) * (i + 1) as f32 / N as f32;
                tranches.push((ya, yb, z0 + hauteur_arc((ya + yb) / 2.0)));
            }
            if y_d < hl {
                tranches.push((y_d, hl, z0));
            }
            for (ya, yb, za) in &tranches {
                let r = rect_uv(u_of(*ya), u_of(*yb), z2v(*za), z2v(z1));
                painter.rect_filled(r, zero, couleur);
            }
            // contour : dessus, côtés, bas des pieds, arc
            let contour = Stroke::new(1.5_f32, encre);
            let (u_g, u_d) = (u_of(0.0), u_of(hl));
            painter.line_segment(
                [egui::pos2(sx(u_g), sy(z2v(z1))), egui::pos2(sx(u_d), sy(z2v(z1)))],
                contour,
            );
            for u in [u_g, u_d] {
                painter.line_segment(
                    [egui::pos2(sx(u), sy(z2v(z1))), egui::pos2(sx(u), sy(z2v(z0)))],
                    contour,
                );
            }
            if y_g > 0.0 {
                painter.line_segment(
                    [
                        egui::pos2(sx(u_g), sy(z2v(z0))),
                        egui::pos2(sx(u_of(y_g)), sy(z2v(z0))),
                    ],
                    contour,
                );
            }
            if y_d < hl {
                painter.line_segment(
                    [
                        egui::pos2(sx(u_of(y_d)), sy(z2v(z0))),
                        egui::pos2(sx(u_d), sy(z2v(z0))),
                    ],
                    contour,
                );
            }
            let arc: Vec<Pos2> = (0..=N)
                .map(|i| {
                    let a = i as f32 / N as f32 * std::f32::consts::PI;
                    let ly = hl / 2.0 + rx * a.cos();
                    egui::pos2(sx(u_of(ly)), sy(z2v(z0 + rz * a.sin())))
                })
                .collect();
            for seg in arc.windows(2) {
                painter.line_segment([seg[0], seg[1]], contour);
            }
            // tenons sur le dessus
            for &uc in &proj.tenons {
                let tenon = egui::Rect::from_min_max(
                    egui::pos2(sx(uc - STUD_RADIUS_STUDS), sy(proj.v1)),
                    egui::pos2(sx(uc + STUD_RADIUS_STUDS), sy(proj.v_corps)),
                );
                painter.rect_filled(tenon, zero, couleur);
                painter.rect_stroke(tenon, zero, stylo_fin, egui::StrokeKind::Middle);
            }
            return;
        }
        Kind::Slope | Kind::SlopeInv if slope_corner_applicable(&p.piece_type, wl, hl) => {
            // pente « coin » (double rampe) : silhouette en pentagone dans
            // toutes les vues latérales. Construite en orientation « normale »
            // puis miroir vertical (mz) pour la pente inversée. Selon la vue :
            // - observateur côté dos/mur gauche local : le mur proche suit la
            //   silhouette → pentagone sans ligne interne ;
            // - observateur côté lèvre/mur droit local : le mur proche est
            //   plus bas → ligne interne + bande de rampe visible au-dessus.
            let inv = kind == Kind::SlopeInv;
            let (sc, tc, drop_a, drop_b) =
                slope_corner_dims(bh, wl, hl, slope_angle_of(&p.piece_type));
            let z_lip_a = z1 - drop_a;
            let z_lip_b = z1 - drop_b;
            let (hx, hy, _) = slope_corner_hip(sc, tc, wl, hl, drop_a, drop_b);
            let hip_front = drop_a <= drop_b;
            let mz = |z: f32| if inv { z0 + z1 - z } else { z };
            let pv = |u: f32, z: f32| egui::pos2(sx(u), sy(z2v(mz(z))));
            // direction de la vue dans le repère local de la pièce
            let along_x = vx * axx + vy * axy; // > 0 : vue vers +x local
            let along_y = vx * ayx + vy * ayy; // > 0 : vue vers +y local
            let polygone = |pts: Vec<(f32, f32)>| -> Vec<Pos2> {
                // pts en (coordonnée locale le long de l'axe profil, z)
                pts.iter()
                    .map(|&(c, z)| {
                        if long_y {
                            pv(w2u(c, 0.0), z)
                        } else {
                            pv(w2u(0.0, c), z)
                        }
                    })
                    .collect()
            };
            if long_y {
                // profil selon x local : silhouette = min(z1, rampe droite)
                let contour = vec![
                    (0.0, z0),
                    (0.0, z1),
                    (sc, z1),
                    (wl, z_lip_b),
                    (wl, z0),
                ];
                painter.add(egui::Shape::convex_polygon(polygone(contour), couleur, stylo));
                if along_y < 0.0 {
                    // observateur côté +y local : lèvre avant proche, rampe
                    // avant visible au-dessus de son arête sommitale
                    let bande = if hip_front {
                        vec![(0.0, z1), (sc, z1), (hx, z_lip_a), (0.0, z_lip_a)]
                    } else {
                        vec![
                            (0.0, z1),
                            (sc, z1),
                            (wl, z_lip_b),
                            (wl, z_lip_a),
                            (0.0, z_lip_a),
                        ]
                    };
                    painter.add(egui::Shape::convex_polygon(
                        polygone(bande),
                        clair,
                        stylo_fin,
                    ));
                }
            } else {
                // profil selon y local : silhouette = min(z1, rampe avant)
                let contour = vec![
                    (0.0, z0),
                    (0.0, z1),
                    (tc, z1),
                    (hl, z_lip_a),
                    (hl, z0),
                ];
                painter.add(egui::Shape::convex_polygon(polygone(contour), couleur, stylo));
                if along_x < 0.0 {
                    // observateur côté +x local : mur droit proche (coupé par
                    // la rampe droite), rampe droite visible au-dessus
                    let bande = if hip_front {
                        vec![
                            (0.0, z1),
                            (tc, z1),
                            (hl, z_lip_a),
                            (hl, z_lip_b),
                            (0.0, z_lip_b),
                        ]
                    } else {
                        vec![(0.0, z1), (tc, z1), (hy, z_lip_b), (0.0, z_lip_b)]
                    };
                    painter.add(egui::Shape::convex_polygon(
                        polygone(bande),
                        clair,
                        stylo_fin,
                    ));
                }
            }
            // tenons du dessus : un seul sur le plat supérieur (coin
            // arrière-gauche) ; dessus plein pour la pente inversée
            let centres: Vec<f32> = if inv {
                if long_y {
                    (0..wl as i32).map(|i| w2u(i as f32 + 0.5, 0.0)).collect()
                } else {
                    (0..hl as i32).map(|j| w2u(0.0, j as f32 + 0.5)).collect()
                }
            } else {
                vec![w2u(sc / 2.0, tc / 2.0)]
            };
            for uc in centres {
                let r = rect_uv(
                    uc - STUD_RADIUS_STUDS,
                    uc + STUD_RADIUS_STUDS,
                    z2v(z1),
                    z2v(z1 + STUD_HEIGHT_LAYERS),
                );
                painter.rect_filled(r, zero, clair);
                painter.rect_stroke(r, zero, stylo, egui::StrokeKind::Middle);
            }
            return;
        }
        Kind::Slope | Kind::SlopeInv if long_x => {
            // vue perpendiculaire à la rampe : profil en pentagone
            let inv = kind == Kind::SlopeInv;
            let t = 1.0_f32.min(hl);
            let run = (hl - t).max(0.0);
            let drop = slope_drop(bh, run, slope_angle_of(&p.piece_type));
            let z_lip = z1 - drop;
            let mz = |z: f32| if inv { z0 + z1 - z } else { z };
            let pts: Vec<Pos2> = [(0.0, z0), (0.0, z1), (t, z1), (hl, z_lip), (hl, z0)]
                .iter()
                .map(|&(ly, z)| egui::pos2(sx(w2u(0.0, ly)), sy(z2v(mz(z)))))
                .collect();
            painter.add(egui::Shape::convex_polygon(pts, couleur, stylo));
            // tenons sur le dessus plat (bande arrière, ou tout le dessus
            // pour la pente inversée)
            let colonnes = if inv { hl as i32 } else { t as i32 };
            for ly in 0..colonnes.max(0) {
                let uc = w2u(0.0, ly as f32 + 0.5);
                let r = rect_uv(
                    uc - STUD_RADIUS_STUDS,
                    uc + STUD_RADIUS_STUDS,
                    z2v(z1),
                    z2v(z1 + STUD_HEIGHT_LAYERS),
                );
                painter.rect_filled(r, zero, clair);
                painter.rect_stroke(r, zero, stylo, egui::StrokeKind::Middle);
            }
            return;
        }
        _ => {}
    }

    // ----- boîte générique + tenons -----
    let corps = egui::Rect::from_min_max(
        egui::pos2(sx(proj.u0), sy(proj.v_corps)),
        egui::pos2(sx(proj.u1), sy(proj.v0)),
    );
    painter.rect_filled(corps, zero, couleur);
    painter.rect_stroke(corps, zero, Stroke::new(1.5_f32, encre), egui::StrokeKind::Middle);
    for &uc in &proj.tenons {
        let tenon = egui::Rect::from_min_max(
            egui::pos2(sx(uc - STUD_RADIUS_STUDS), sy(proj.v1)),
            egui::pos2(sx(uc + STUD_RADIUS_STUDS), sy(proj.v_corps)),
        );
        painter.rect_filled(tenon, zero, couleur);
        painter.rect_stroke(tenon, zero, stylo_fin, egui::StrokeKind::Middle);
    }

    // ----- surcouches : dents, ouvertures, trous -----
    match kind {
        Kind::Rack => {
            let zb = z2v(z1);
            let zt = z2v(z1 + RACK_TOOTH_H);
            if long_y {
                // vue dans l'axe de la barre : la dent la plus proche de face
                let r = rect_uv(w2u(0.0, 0.0), w2u(wl, 0.0), zb, zt);
                painter.rect_filled(r, zero, clair);
                painter.rect_stroke(r, zero, stylo, egui::StrokeKind::Middle);
            } else {
                // vue de côté : profil des dents (parallélogrammes inclinés)
                for y0 in rack_teeth(hl) {
                    let pts = [
                        egui::pos2(sx(w2u(0.0, y0)), sy(zb)),
                        egui::pos2(sx(w2u(0.0, y0 + RACK_TOOTH_T)), sy(zb)),
                        egui::pos2(sx(w2u(0.0, y0 + RACK_TOOTH_T + RACK_TOOTH_LEAN)), sy(zt)),
                        egui::pos2(sx(w2u(0.0, y0 + RACK_TOOTH_LEAN)), sy(zt)),
                    ];
                    painter.add(egui::Shape::convex_polygon(pts.to_vec(), clair, stylo));
                }
            }
        }
        Kind::Arch | Kind::ArchTall => {
            // vue perpendiculaire au tunnel : arêtes cachées en pointillés
            // (la vue dans l'axe est traitée plus haut, face échancrée)
            let rx = ((hl - 2.0) / 2.0).max(0.3);
            let rz_v = rx.min(bh * 0.75 * LAYER_IN_STUDS); // rayon vertical (studs)
            let v_base = z2v(z0);
            let v_haut = v_base + rz_v;
            let (u0, u1) = (w2u(0.0, 0.0), w2u(wl, 0.0));
            ligne_pointillee(
                painter,
                egui::pos2(sx(u0), sy(v_haut)),
                egui::pos2(sx(u1), sy(v_haut)),
                stylo,
            );
            for u in [u0, u1] {
                ligne_pointillee(
                    painter,
                    egui::pos2(sx(u), sy(v_base)),
                    egui::pos2(sx(u), sy(v_haut)),
                    stylo,
                );
            }
        }
        Kind::PlateHole => {
            // trou VERTICAL ⌀4,8 mm dans l'arrondi : caché dans toutes les
            // vues latérales → deux lignes pointillées verticales à
            // u = centre du trou ± rayon
            let r_arr = wl / 2.0;
            let y_trou = hl - r_arr / 2.0;
            let u_c = w2u(wl / 2.0, y_trou);
            for du in [-STUD_RADIUS_STUDS, STUD_RADIUS_STUDS] {
                ligne_pointillee(
                    painter,
                    egui::pos2(sx(u_c + du), sy(z2v(z0))),
                    egui::pos2(sx(u_c + du), sy(z2v(z1))),
                    stylo,
                );
            }
        }
        Kind::Headlight => {
            // trou traversant selon y local, centré à mi-hauteur
            let r = 0.2 * wl.min(hl);
            let v_c = z2v((z0 + z1) / 2.0);
            if long_y {
                // vue dans l'axe du trou : disque visible
                painter.circle(
                    egui::pos2(sx(w2u(wl / 2.0, 0.0)), sy(v_c)),
                    r * cell,
                    trou,
                    stylo,
                );
            } else {
                // vue perpendiculaire : trou caché (pointillés)
                let (u0, u1) = (w2u(0.0, 0.0), w2u(0.0, hl));
                for v in [v_c - r, v_c + r] {
                    ligne_pointillee(
                        painter,
                        egui::pos2(sx(u0), sy(v)),
                        egui::pos2(sx(u1), sy(v)),
                        stylo,
                    );
                }
                for u in [u0, u1] {
                    ligne_pointillee(
                        painter,
                        egui::pos2(sx(u), sy(v_c - r)),
                        egui::pos2(sx(u), sy(v_c + r)),
                        stylo,
                    );
                }
            }
        }
        Kind::Technic => {
            // trous traversant selon x local, entre les tenons
            let r = 0.3 * wl.min(hl);
            let v_c = z2v((z0 + z1) / 2.0);
            if long_x {
                // vue dans l'axe des trous : disques visibles
                for hy in hole_positions(&d) {
                    painter.circle(
                        egui::pos2(sx(w2u(0.0, hy)), sy(v_c)),
                        r * cell,
                        trou,
                        stylo,
                    );
                }
            } else {
                // vue perpendiculaire : trous cachés (pointillés)
                let (u0, u1) = (w2u(0.0, 0.0), w2u(wl, 0.0));
                for v in [v_c - r, v_c + r] {
                    ligne_pointillee(
                        painter,
                        egui::pos2(sx(u0), sy(v)),
                        egui::pos2(sx(u1), sy(v)),
                        stylo,
                    );
                }
                for u in [u0, u1] {
                    ligne_pointillee(
                        painter,
                        egui::pos2(sx(u), sy(v_c - r)),
                        egui::pos2(sx(u), sy(v_c + r)),
                        stylo,
                    );
                }
            }
        }
        Kind::Window => {
            // ouverture carrée sur chaque face latérale : visible de tout côté
            let zh = 0.3 * bh * LAYER_IN_STUDS; // demi-hauteur (studs)
            let v_c = z2v((z0 + z1) / 2.0);
            let u_c = if long_x {
                w2u(0.0, hl / 2.0)
            } else {
                w2u(wl / 2.0, 0.0)
            };
            let r = rect_uv(u_c - 0.25, u_c + 0.25, v_c - zh, v_c + zh);
            painter.rect_filled(r, zero, trou);
            painter.rect_stroke(r, zero, stylo, egui::StrokeKind::Middle);
        }
        Kind::HingeMale | Kind::HingeFemale => {
            // barillet vertical planté au coin (géométrie 3830/3831) :
            // mâle = tige r=0,29 (deux tiers bas) + disque r=0,41 (tiers
            // haut) ; femelle = tube creux r=0,3..0,4 pleine hauteur.
            // Contour plein si le barillet est du côté de l'observateur,
            // pointillé s'il est derrière le corps.
            if let Some((bx, by)) = hinge_barrel_pos(p) {
                let (w, h, _) = piece_dims(&p.piece_type, p.rot);
                let (cx, cy) = (p.x as f32 + w as f32 / 2.0, p.y as f32 + h as f32 / 2.0);
                let proche = match vue {
                    VueOrtho::Face => by < cy,
                    VueOrtho::Gauche => bx < cx,
                    VueOrtho::Droite => bx > cx,
                };
                let u_c = match vue {
                    VueOrtho::Face => bx,
                    VueOrtho::Gauche => -by,
                    VueOrtho::Droite => by,
                };
                let contour = |r: egui::Rect| {
                    if proche {
                        painter.rect_stroke(r, zero, stylo, egui::StrokeKind::Middle);
                    } else {
                        ligne_pointillee(painter, r.left_top(), r.right_top(), stylo);
                        ligne_pointillee(painter, r.right_top(), r.right_bottom(), stylo);
                        ligne_pointillee(painter, r.right_bottom(), r.left_bottom(), stylo);
                        ligne_pointillee(painter, r.left_bottom(), r.left_top(), stylo);
                    }
                };
                if kind == Kind::HingeMale {
                    let v_mid = z2v(z0 + 0.667 * bh);
                    let tige = rect_uv(u_c - 0.29, u_c + 0.29, z2v(z0), v_mid);
                    painter.rect_filled(tige, zero, couleur);
                    contour(tige);
                    let disque = rect_uv(u_c - 0.41, u_c + 0.41, v_mid, z2v(z1 + 0.02));
                    painter.rect_filled(disque, zero, clair);
                    contour(disque);
                } else {
                    let tube = rect_uv(u_c - 0.4, u_c + 0.4, z2v(z0), z2v(z1));
                    painter.rect_filled(tube, zero, couleur);
                    contour(tube);
                    // trou de la douille caché vu de côté
                    for u in [u_c - 0.3, u_c + 0.3] {
                        ligne_pointillee(
                            painter,
                            egui::pos2(sx(u), sy(z2v(z0))),
                            egui::pos2(sx(u), sy(z2v(z1))),
                            stylo,
                        );
                    }
                }
            }
        }
        Kind::ShutterHolder => {
            // support de volet 3581 : deux plots moulés sur la face locale
            // +x (largeur 0,4 tenon centrée, saillie 0,1 tenon, hauteur 1/6
            // de brique — 4 LDU —, l'un en bas l'autre en haut). Vue dans
            // l'axe de la face : plots projetés sur la face, pleins si la
            // face est côté observateur, pointillés sinon ; vue
            // perpendiculaire : languettes en profil débordant du bord.
            let proche = axx * vx + axy * vy < 0.0;
            let h_plot = 1.0_f32 / 6.0;
            let contour_plot = |r: egui::Rect, plein: bool| {
                if plein {
                    painter.rect_stroke(r, zero, stylo, egui::StrokeKind::Middle);
                } else {
                    ligne_pointillee(painter, r.left_top(), r.right_top(), stylo);
                    ligne_pointillee(painter, r.right_top(), r.right_bottom(), stylo);
                    ligne_pointillee(painter, r.right_bottom(), r.left_bottom(), stylo);
                    ligne_pointillee(painter, r.left_bottom(), r.left_top(), stylo);
                }
            };
            for (za, zb) in [(z0, z0 + h_plot), (z1 - h_plot, z1)] {
                let (r, plein) = if long_x {
                    // vue dans l'axe local x : u suit ly, la saillie est
                    // dans l'axe de vue (invisible)
                    (
                        rect_uv(
                            w2u(wl, hl / 2.0 - 0.2),
                            w2u(wl, hl / 2.0 + 0.2),
                            z2v(za),
                            z2v(zb),
                        ),
                        proche,
                    )
                } else {
                    // vue perpendiculaire : languette en profil sur le bord
                    // +x, qui déborde de la silhouette (toujours visible)
                    (
                        rect_uv(
                            w2u(wl, hl / 2.0),
                            w2u(wl + 0.1, hl / 2.0),
                            z2v(za),
                            z2v(zb),
                        ),
                        true,
                    )
                };
                painter.rect_filled(r, zero, if plein { clair } else { couleur });
                contour_plot(r, plein);
            }
        }
        Kind::Plate if is_plaque_technic(&p.piece_type) => {
            // plaque Technic 32001 : trous verticaux traversants cachés
            // dans les vues de côté -> pointillés. Trous en (wl/2, k),
            // k = 1..hl-1, r = 0,3 stud, pleine hauteur de plaque ;
            // tubes de renfort (r = 0,4) sur la moitié basse (z0..z0+1/6)
            // avec leur plafond. Les trous projetés au même u (vue dans
            // l'axe de la rangée) ne sont tracés qu'une fois.
            let v_bas = z2v(z0);
            let v_haut = z2v(z1);
            let v_tube = z2v(z0 + 1.0 / 6.0);
            let mut us: Vec<f32> = Vec::new();
            for k in pt_trous(d.h) {
                let u = w2u(wl / 2.0, k);
                if !us.iter().any(|&v| (v - u).abs() < 0.01) {
                    us.push(u);
                }
            }
            for &u in &us {
                // parois du trou (pleine hauteur)
                for du in [-PT_TROU_R, PT_TROU_R] {
                    ligne_pointillee(
                        painter,
                        egui::pos2(sx(u + du), sy(v_bas)),
                        egui::pos2(sx(u + du), sy(v_haut)),
                        stylo,
                    );
                }
                // tube de renfort (moitié basse) + son plafond
                for du in [-PT_TUBE_R, PT_TUBE_R] {
                    ligne_pointillee(
                        painter,
                        egui::pos2(sx(u + du), sy(v_bas)),
                        egui::pos2(sx(u + du), sy(v_tube)),
                        stylo,
                    );
                }
                ligne_pointillee(
                    painter,
                    egui::pos2(sx(u - PT_TUBE_R), sy(v_tube)),
                    egui::pos2(sx(u + PT_TUBE_R), sy(v_tube)),
                    stylo,
                );
            }
        }
        Kind::Plate if is_plaque_jumper(&p.piece_type) => {
            // plaque jumper 15573 : rainure du dessous cachée -> arêtes en
            // pointillés (parois verticales aux 4 coins projetés + plafond)
            let (rx0, ry0, rx1, ry1) = PJ_RAINURE;
            let v_plafond = z2v(z0 + PJ_RAINURE_PROF);
            let v_bas = z2v(z0);
            let mut us: Vec<f32> = Vec::new();
            for (lx, ly) in [(rx0, ry0), (rx1, ry0), (rx1, ry1), (rx0, ry1)] {
                let u = w2u(lx, ly);
                if !us.iter().any(|&v| (v - u).abs() < 0.01) {
                    us.push(u);
                }
            }
            for &u in &us {
                ligne_pointillee(
                    painter,
                    egui::pos2(sx(u), sy(v_bas)),
                    egui::pos2(sx(u), sy(v_plafond)),
                    stylo,
                );
            }
            let u_min = us.iter().cloned().fold(f32::INFINITY, f32::min);
            let u_max = us.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
            ligne_pointillee(
                painter,
                egui::pos2(sx(u_min), sy(v_plafond)),
                egui::pos2(sx(u_max), sy(v_plafond)),
                stylo,
            );
        }
        Kind::Plate if is_plaque_bisautee(&p.piece_type) => {
            // plaque biseautée 2450 : faces latérales visibles selon
            // l'observateur (analyse dans le repère local, rot multiple de
            // 90° — l'observateur reste aligné sur un axe local). La
            // silhouette projetée est toujours le rectangle plein (le
            // pentagone convexe couvre toute la bande) ; seules les faces
            // visibles et leurs arêtes changent.
            let obs_local = match vue {
                VueOrtho::Face => rot_normal(-p.rot, 0.0, -1.0),
                VueOrtho::Gauche => rot_normal(-p.rot, -1.0, 0.0),
                VueOrtho::Droite => rot_normal(-p.rot, 1.0, 0.0),
            };
            let faces: [((f32, f32), [(f32, f32); 2]); 5] = [
                ((0.0, -1.0), [(0.0, 0.0), (1.0, 0.0)]), // avant (y=0)
                ((0.7071, -0.7071), [(1.0, 0.0), (3.0, 2.0)]), // coupe 45°
                ((1.0, 0.0), [(3.0, 2.0), (3.0, 3.0)]), // droite (x=3)
                ((0.0, 1.0), [(3.0, 3.0), (0.0, 3.0)]), // arrière (y=3)
                ((-1.0, 0.0), [(0.0, 3.0), (0.0, 0.0)]), // gauche (x=0)
            ];
            for (nrm, coins) in faces {
                let dot = nrm.0 * obs_local.0 + nrm.1 * obs_local.1;
                if dot <= 0.01 {
                    continue;
                }
                let r = rect_uv(
                    w2u(coins[0].0, coins[0].1),
                    w2u(coins[1].0, coins[1].1),
                    z2v(z0),
                    z2v(z1),
                );
                let fill = if dot > 0.99 { couleur } else { shade(couleur, -14) };
                painter.rect_filled(r, zero, fill);
                painter.rect_stroke(r, zero, stylo, egui::StrokeKind::Middle);
            }
            // silhouette renforcée comme les autres pièces
            let silhouette = rect_uv(proj.u0, proj.u1, z2v(z0), z2v(z1));
            painter.rect_stroke(
                silhouette,
                zero,
                Stroke::new(1.5_f32, encre),
                egui::StrokeKind::Middle,
            );
        }
        Kind::Plate if is_plaque_clip(&p.piece_type) => {
            // plaque clip 4085b : arêtes du clip selon la vue. Le clip
            // couvre toute la hauteur de la plaque (z0..z1) et déborde du
            // côté local -y ; la bande u a déjà été étendue dans
            // projeter_pieces pour les vues perpendiculaires.
            let v_bas = z2v(z0);
            let v_haut = z2v(z1);
            // direction de l'observateur en repère local (vers lui)
            let obs_local = match vue {
                VueOrtho::Face => rot_normal(-p.rot, 0.0, -1.0),
                VueOrtho::Gauche => rot_normal(-p.rot, -1.0, 0.0),
                VueOrtho::Droite => rot_normal(-p.rot, 1.0, 0.0),
            };
            // le clip (direction locale (0,-1)) pointe-t-il vers
            // l'observateur, à l'opposé, ou perpendiculairement ?
            let dot = -obs_local.1;
            if dot > 0.5 {
                // clip vers l'observateur : fourche de face (pleine
                // hauteur, devant le corps) et ouverture de la fente
                let r = rect_uv(
                    w2u(0.5 - PC_FOURCH_DEMI, -PC_DEBORD),
                    w2u(0.5 + PC_FOURCH_DEMI, -PC_DEBORD),
                    v_bas,
                    v_haut,
                );
                painter.rect_filled(r, zero, clair);
                painter.rect_stroke(r, zero, stylo, egui::StrokeKind::Middle);
                for lx in [0.5 - PC_OUVERT_DEMI, 0.5 + PC_OUVERT_DEMI] {
                    let u = w2u(lx, -PC_DEBORD);
                    painter.line_segment(
                        [egui::pos2(sx(u), sy(v_bas)), egui::pos2(sx(u), sy(v_haut))],
                        stylo_fin,
                    );
                }
            } else if dot < -0.5 {
                // clip à l'opposé : caché derrière le corps -> pointillés
                for lx in [
                    0.5 - PC_FOURCH_DEMI,
                    0.5 + PC_FOURCH_DEMI,
                    0.5 - PC_OUVERT_DEMI,
                    0.5 + PC_OUVERT_DEMI,
                ] {
                    let u = w2u(lx, -PC_DEBORD);
                    ligne_pointillee(
                        painter,
                        egui::pos2(sx(u), sy(v_bas)),
                        egui::pos2(sx(u), sy(v_haut)),
                        stylo,
                    );
                }
            } else {
                // vue perpendiculaire : le débord est dans la silhouette
                // (bande u étendue) ; jonctions de surface visibles sur le
                // près (épaulement) et fente cachée en pointillés
                for ly in [0.0, -PC_COL_L, -0.45] {
                    let u = w2u(0.5, ly);
                    painter.line_segment(
                        [egui::pos2(sx(u), sy(v_bas)), egui::pos2(sx(u), sy(v_haut))],
                        stylo_fin,
                    );
                }
                let u_fond = w2u(0.5, -0.30);
                ligne_pointillee(
                    painter,
                    egui::pos2(sx(u_fond), sy(v_bas)),
                    egui::pos2(sx(u_fond), sy(v_haut)),
                    stylo,
                );
            }
        }
        _ => {}
    }
}

/// Dessine une vue orthographique projetée style dessin technique :
/// fond clair, contours sombres, tenons en relief sur le dessus des
/// pièces, arêtes cachées en pointillés, ligne de sol et cotes
/// (largeur/profondeur en tenons, hauteur en briques et mm).
fn draw_vue_ortho(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    vue: VueOrtho,
    titre: &str,
    model: &[Placement],
    emprise: Option<EmpriseModele>,
    cell: f32,
) {
    let painter = ui.painter().with_clip_rect(rect);
    let zero = egui::CornerRadius::ZERO;
    let fond = FOND_TECHNIQUE;
    let encre = Color32::from_rgb(0x33, 0x33, 0x33);
    fond_vue_technique(&painter, rect);
    painter.text(
        rect.left_top() + egui::vec2(10.0, 7.0),
        egui::Align2::LEFT_TOP,
        titre,
        egui::FontId::proportional(13.0),
        encre,
    );

    let Some(e) = emprise else {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "Modèle vide",
            egui::FontId::proportional(12.0),
            Color32::from_rgb(0x88, 0x88, 0x88),
        );
        return;
    };

    // zone de dessin utile (hors titre et cotes)
    let zone = egui::Rect::from_min_max(
        rect.left_top() + egui::vec2(56.0, 28.0),
        rect.right_bottom() - egui::vec2(20.0, 52.0),
    );
    let pieces = projeter_pieces(model, vue);
    let u_min = pieces.iter().map(|p| p.u0).fold(f32::INFINITY, f32::min);
    let u_max = pieces
        .iter()
        .map(|p| p.u1)
        .fold(f32::NEG_INFINITY, f32::max);
    let v_max = e.hauteur_studs();
    let larg_px = (u_max - u_min) * cell;
    let haut_px = v_max * cell;
    let cx = zone.center().x;
    let cy = zone.center().y;
    let sx = |u: f32| cx - larg_px / 2.0 + (u - u_min) * cell;
    let sy = |v: f32| cy + haut_px / 2.0 - v * cell;

    // ligne de sol (z = 0)
    painter.line_segment(
        [
            egui::pos2(sx(u_min) - 8.0, sy(0.0)),
            egui::pos2(sx(u_max) + 8.0, sy(0.0)),
        ],
        Stroke::new(1.5_f32, encre),
    );

    // pièces : du plus lointain au plus proche (le proche recouvre le loin)
    for p in &pieces {
        draw_piece_vue_complete(&painter, p, &model[p.idx], vue, &sx, &sy, cell, encre, zero);
    }

    // arêtes cachées : contours pointillés par-dessus tout
    let pointille = Stroke::new(1.0_f32, Color32::from_rgb(0x77, 0x77, 0x77));
    for (i, p) in pieces.iter().enumerate() {
        if est_cachee(&pieces, i) {
            let r = egui::Rect::from_min_max(
                egui::pos2(sx(p.u0), sy(p.v_corps)),
                egui::pos2(sx(p.u1), sy(p.v0)),
            );
            ligne_pointillee(&painter, r.left_top(), r.right_top(), pointille);
            ligne_pointillee(&painter, r.right_top(), r.right_bottom(), pointille);
            ligne_pointillee(&painter, r.right_bottom(), r.left_bottom(), pointille);
            ligne_pointillee(&painter, r.left_bottom(), r.left_top(), pointille);
        }
    }

    // cote horizontale sous la vue : largeur (FACE) ou profondeur (côtés)
    let n = (u_max - u_min).round() as i32;
    draw_cote(
        &painter,
        egui::pos2(sx(u_min), sy(0.0)),
        egui::pos2(sx(u_max), sy(0.0)),
        (rect.bottom() - 24.0) - sy(0.0),
        &texte_cote_tenons(n),
        encre,
        fond,
    );
    // cote verticale à gauche : hauteur totale (tenons compris)
    draw_cote(
        &painter,
        egui::pos2(sx(u_min), sy(0.0)),
        egui::pos2(sx(u_min), sy(v_max)),
        (rect.left() + 30.0) - sx(u_min),
        &texte_cote_hauteur(e.z1),
        encre,
        fond,
    );
}

/// Vue de dessus (ou de face) d'un engrenage : contour denté, trous
/// d'allègement, moyeu central et croix d'axe Technic. `cell` = pixels par
/// stud, (cx, cy) = centre écran ; rotation plateau (center, ang).
fn draw_gear_2d(
    painter: &egui::Painter,
    cx: f32,
    cy: f32,
    n: i32,
    cell: f32,
    center: Pos2,
    ang: f32,
    color: Color32,
    is_active: bool,
    smooth: bool,
) {
    let g = gear_geom(n);
    let rot = |lx: f32, ly: f32| -> Pos2 {
        rotate_pt(egui::pos2(cx + lx * cell, cy + ly * cell), center, ang)
    };
    let edge = Stroke::new(1.0_f32, shade(color, -70));
    let dark = if is_active {
        Color32::from_rgb(30, 30, 30)
    } else {
        Color32::from_rgb(30, 30, 30).linear_multiply(0.25)
    };
    // contour denté (ou circulaire pour une roue lisse)
    let outline = if smooth {
        wheel_outline(&g)
    } else {
        gear_outline(&g)
    };
    let rim: Vec<Pos2> = outline.iter().map(|(lx, ly)| rot(*lx, *ly)).collect();
    fill_star(painter, rot(0.0, 0.0), &rim, color);
    stroke_segments(painter, &rim, edge);
    // trous d'allègement (6 en couronne pour une roue)
    let holes = if smooth {
        wheel_holes(n)
    } else {
        gear_lightening_holes(n)
    };
    for (dx, dy, r) in holes {
        let c = rot(dx, dy);
        painter.circle_filled(c, r * cell, dark);
        painter.circle_stroke(c, r * cell, Stroke::new(1.0_f32, shade(color, -100)));
    }
    // moyeu central
    let hub: Vec<Pos2> = (0..24)
        .map(|i| {
            let t = i as f32 / 24.0 * std::f32::consts::TAU;
            rot(g.r_hub * t.cos(), g.r_hub * t.sin())
        })
        .collect();
    painter.add(egui::Shape::convex_polygon(hub, shade(color, 20), edge));
    // croix d'axe Technic
    let cross = axle_cross(0.09, 0.30);
    let crim: Vec<Pos2> = cross.iter().map(|(lx, ly)| rot(*lx, *ly)).collect();
    fill_star(painter, rot(0.0, 0.0), &crim, dark);
}

/// Vue de dessus d'un pin à friction (Kind::Pin) : emprise + corps du pin
/// (bandes transversales selon le profil : tête large, tige, épaulement).
/// L'axe suit le grand côté de l'emprise.
#[allow(clippy::too_many_arguments)]

// ===== Connecteur 3651 « Axle and Pin Connector » =====

/// Face 3D triée en profondeur (rendu painter iso) : quad ou disque en
/// éventail depuis son centre.
enum Face3d {
    Quad([Pos2; 4], Color32),
    Disc(Pos2, Vec<Pos2>, Color32),
}

/// Ajoute les faces visibles d'une boîte axis-alignée du repère local à la
/// liste triée en profondeur (normales locales : `view` applique la rotation).
#[allow(clippy::too_many_arguments)]
fn push_box3d(
    faces: &mut Vec<(f32, Face3d)>,
    map3: &impl Fn(f32, f32, f32) -> [f32; 3],
    view: &impl Fn(f32, f32, f32) -> f32,
    depth: &impl Fn([f32; 3]) -> f32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    face_col: &impl Fn(f32) -> Color32,
    lx0: f32,
    lx1: f32,
    ly0: f32,
    ly1: f32,
    za: f32,
    zb: f32,
    bottom: bool,
) {
    let mut quad = |n: [f32; 3], q: [[f32; 3]; 4]| {
        let dot = view(n[0], n[1], n[2]);
        if dot <= 0.0 {
            return;
        }
        let pts = q.map(|q| iso(q[0], q[1], q[2]));
        let dep = q.iter().map(|q| depth(*q)).sum::<f32>() / 4.0;
        faces.push((dep, Face3d::Quad(pts, face_col(dot))));
    };
    for (lx, nx) in [(lx0, -1.0f32), (lx1, 1.0f32)] {
        quad(
            [nx, 0.0, 0.0],
            [
                map3(lx, ly0, za),
                map3(lx, ly1, za),
                map3(lx, ly1, zb),
                map3(lx, ly0, zb),
            ],
        );
    }
    for (ly, ny) in [(ly0, -1.0f32), (ly1, 1.0f32)] {
        quad(
            [0.0, ny, 0.0],
            [
                map3(lx0, ly, za),
                map3(lx1, ly, za),
                map3(lx1, ly, zb),
                map3(lx0, ly, zb),
            ],
        );
    }
    quad(
        [0.0, 0.0, 1.0],
        [
            map3(lx0, ly0, zb),
            map3(lx1, ly0, zb),
            map3(lx1, ly1, zb),
            map3(lx0, ly1, zb),
        ],
    );
    if bottom {
        quad(
            [0.0, 0.0, -1.0],
            [
                map3(lx0, ly0, za),
                map3(lx1, ly0, za),
                map3(lx1, ly1, za),
                map3(lx0, ly1, za),
            ],
        );
    }
}

/// Vue de dessus du connecteur 3651 dans le repère local (x ∈ [0,1],
/// y ∈ [0,2], manchon vers y=0) : collerette, manchon strié, cône, corps,
/// tenon du dessus ; arêtes cachées (trou à pin traversant, trou d'axe
/// borgne) en pointillés. `pt` projette (lx, ly) local -> écran.
fn draw_c3651_dessus(
    painter: &egui::Painter,
    pt: &impl Fn(f32, f32) -> Pos2,
    cell: f32,
    couleur: Color32,
    stylo: Stroke,
    stylo_fin: Stroke,
    pointille: Stroke,
) {
    let quad = |x0: f32, y0: f32, x1: f32, y1: f32| -> Vec<Pos2> {
        vec![pt(x0, y0), pt(x1, y0), pt(x1, y1), pt(x0, y1)]
    };
    let sombre = shade(couleur, -16);
    let clair = shade(couleur, 14);
    // corps (bloc + queue) : pleine largeur en vue de dessus
    painter.add(egui::Shape::convex_polygon(
        quad(0.0, C3651_BARILLET_Y0, 1.0, C3651_QUEUE_Y1),
        couleur,
        stylo,
    ));
    // jonction barillet / bloc et début de la queue
    painter.line_segment([pt(0.0, 1.2), pt(1.0, 1.2)], stylo_fin);
    painter.line_segment(
        [pt(0.0, C3651_QUEUE_Y0), pt(1.0, C3651_QUEUE_Y0)],
        stylo_fin,
    );
    // cône de raccord manchon -> barillet (trapèze)
    painter.add(egui::Shape::convex_polygon(
        vec![
            pt(0.15, C3651_CONE_Y0),
            pt(0.85, C3651_CONE_Y0),
            pt(1.0, C3651_BARILLET_Y0),
            pt(0.0, C3651_BARILLET_Y0),
        ],
        couleur,
        stylo_fin,
    ));
    // manchon : tige puis stries latérales (bourrelet vu de dessus)
    painter.add(egui::Shape::convex_polygon(
        quad(0.2, C3651_COLLIER_Y1, 0.8, C3651_CONE_Y0),
        couleur,
        stylo_fin,
    ));
    for (a, b) in [(0.15, 0.2), (0.8, 0.85)] {
        painter.add(egui::Shape::convex_polygon(
            quad(a, C3651_COLLIER_Y1, b, 0.75),
            sombre,
            Stroke::NONE,
        ));
    }
    // collerette au bout du manchon
    painter.add(egui::Shape::convex_polygon(
        quad(0.05, 0.0, 0.95, C3651_COLLIER_Y1),
        sombre,
        stylo,
    ));
    // tenon du dessus (centre de la case arrière)
    painter.circle(pt(0.5, C3651_PIN_Y), C3651_TENON_R * cell, clair, stylo_fin);
    // arêtes cachées : trou à pin traversant selon x
    for dy in [-C3651_PIN_R, C3651_PIN_R] {
        ligne_pointillee(
            painter,
            pt(0.0, C3651_PIN_Y + dy),
            pt(1.0, C3651_PIN_Y + dy),
            pointille,
        );
    }
    // trou d'axe borgne dans le manchon (âme de la croix + fond)
    for dx in [-C3651_CROIX_WA, C3651_CROIX_WA] {
        ligne_pointillee(
            painter,
            pt(0.5 + dx, 0.0),
            pt(0.5 + dx, C3651_TROU_Y1),
            pointille,
        );
    }
    ligne_pointillee(
        painter,
        pt(0.5 - C3651_CROIX_LA, C3651_TROU_Y1),
        pt(0.5 + C3651_CROIX_LA, C3651_TROU_Y1),
        pointille,
    );
}

/// Vues orthographiques (Face / Gauche / Droite) du connecteur 3651.
/// Vue dans l'axe du manchon (Face à rot 0) : collerette + croix du trou
/// d'axe de face. Vue dans l'axe du trou à pin (Gauche/Droite à rot 0) :
/// profil de côté du manchon + trou à pin de face (bague + trou sombre).
fn draw_c3651_vue_ortho(
    painter: &egui::Painter,
    p: &Placement,
    vue: VueOrtho,
    sx: &impl Fn(f32) -> f32,
    sy: &impl Fn(f32) -> f32,
    cell: f32,
    couleur: Color32,
    encre: Color32,
) {
    let Some(d) = piece_def(&p.piece_type) else {
        return;
    };
    let (wl, hl) = (d.w as f32, d.h as f32);
    let z0 = p.z0();
    let zero = egui::CornerRadius::ZERO;
    let w2u = |lx: f32, ly: f32| -> f32 {
        let (bx, by) = rot_map(p.rot, wl, hl, lx, ly);
        let (wx, wy) = (p.x as f32 + bx, p.y as f32 + by);
        match vue {
            VueOrtho::Face => wx,
            VueOrtho::Gauche => -wy,
            VueOrtho::Droite => wy,
        }
    };
    let z2v = |z: f32| z * LAYER_IN_STUDS;
    let (axx, axy) = rot_normal(p.rot, 1.0, 0.0);
    let (ayx, ayy) = rot_normal(p.rot, 0.0, 1.0);
    let (vx, vy) = match vue {
        VueOrtho::Face => (0.0, 1.0),
        VueOrtho::Gauche => (1.0, 0.0),
        VueOrtho::Droite => (-1.0, 0.0),
    };
    let long_x = (vx * axx + vy * axy).abs() > 0.5;
    let long_y = (vx * ayx + vy * ayy).abs() > 0.5;
    let sombre = shade(couleur, -16);
    let clair = shade(couleur, 14);
    let stylo = Stroke::new(1.0_f32, shade(couleur, -70));
    let stylo_fin = Stroke::new(1.0_f32, encre);
    let trou = Color32::from_rgb(0x40, 0x40, 0x40);
    let v_axis = z2v(z0 + C3651_AXE_Z);
    let v_bas = z2v(z0);
    let v_haut = z2v(z0 + C3651_CORPS_H);
    let v_tenon = STUD_HEIGHT_LAYERS * LAYER_IN_STUDS;
    let p_at = |u: f32, v: f32| egui::pos2(sx(u), sy(v));
    let rect_uv = |u_a: f32, u_b: f32, v_a: f32, v_b: f32| -> egui::Rect {
        egui::Rect::from_min_max(
            egui::pos2(sx(u_a.min(u_b)), sy(v_a.max(v_b))),
            egui::pos2(sx(u_a.max(u_b)), sy(v_a.min(v_b))),
        )
    };
    let box_uv = |u_a: f32, u_b: f32, v_a: f32, v_b: f32, fill: Color32, st: Stroke| {
        let r = rect_uv(u_a, u_b, v_a, v_b);
        painter.rect_filled(r, zero, fill);
        painter.rect_stroke(r, zero, st, egui::StrokeKind::Middle);
    };

    if long_y {
        // vue dans l'axe du manchon : bout à croix (ou queue) de face
        let (mx, my) = rot_map(p.rot, wl, hl, 0.5, 0.0);
        let (tx, ty) = rot_map(p.rot, wl, hl, 0.5, hl);
        let manchon_proche = (p.x as f32 + mx) * vx + (p.y as f32 + my) * vy
            < (p.x as f32 + tx) * vx + (p.y as f32 + ty) * vy;
        let (u_a, u_b) = (w2u(0.0, 0.0), w2u(1.0, 0.0));
        let uc = w2u(0.5, 0.0);
        // corps + tenons dessus / dessous
        box_uv(u_a, u_b, v_bas, v_haut, couleur, stylo);
        let (su_a, su_b) = (w2u(0.2, 0.0), w2u(0.8, 0.0));
        box_uv(su_a, su_b, v_haut, v_haut + v_tenon, clair, stylo_fin);
        box_uv(su_a, su_b, v_bas - v_tenon, v_bas, clair, stylo_fin);
        // barillet (cercle inscrit dans le corps)
        painter.circle(p_at(uc, v_axis), C3651_BARILLET_R * cell, shade(couleur, -8), stylo);
        if manchon_proche {
            // manchon de face : tige, collerette, croix du trou d'axe
            painter.circle(p_at(uc, v_axis), C3651_MANCHON_R * cell, couleur, stylo_fin);
            painter.circle(p_at(uc, v_axis), C3651_COLLIER_R * cell, sombre, stylo);
            let centre = p_at(uc, v_axis);
            let cross = axle_cross(C3651_CROIX_WA, C3651_CROIX_LA);
            let rim: Vec<Pos2> = cross
                .iter()
                .map(|(px, py)| egui::pos2(centre.x + px * cell, centre.y - py * cell))
                .collect();
            fill_star(painter, centre, &rim, trou);
            for w in rim.windows(2) {
                painter.line_segment([w[0], w[1]], stylo_fin);
            }
            painter.line_segment([rim[rim.len() - 1], rim[0]], stylo_fin);
        } else {
            // queue de face : face arrière réduite (arrondi vertical)
            box_uv(u_a, u_b, v_axis - 0.172, v_axis + 0.172, sombre, stylo_fin);
        }
        // trou à pin caché (perpendiculaire à la vue)
        for dv in [-C3651_PIN_R, C3651_PIN_R] {
            ligne_pointillee(painter, p_at(u_a, v_axis + dv), p_at(u_b, v_axis + dv), stylo_fin);
        }
    } else if long_x {
        // vue dans l'axe du trou à pin : profil de côté, trou de face
        let u_of = |ly: f32| w2u(0.5, ly);
        // collerette
        box_uv(
            u_of(0.0),
            u_of(C3651_COLLIER_Y1),
            v_axis - C3651_COLLIER_R,
            v_axis + C3651_COLLIER_R,
            sombre,
            stylo,
        );
        // manchon strié (bourrelet) + arêtes de la tige dessous
        box_uv(
            u_of(C3651_COLLIER_Y1),
            u_of(C3651_CONE_Y0),
            v_axis - C3651_STRIE_R,
            v_axis + C3651_STRIE_R,
            couleur,
            stylo,
        );
        for dv in [-C3651_MANCHON_R, C3651_MANCHON_R] {
            painter.line_segment(
                [
                    p_at(u_of(C3651_COLLIER_Y1), v_axis + dv),
                    p_at(u_of(C3651_CONE_Y0), v_axis + dv),
                ],
                stylo_fin,
            );
        }
        // cône de raccord (trapèze)
        painter.add(egui::Shape::convex_polygon(
            vec![
                p_at(u_of(C3651_CONE_Y0), v_axis - C3651_STRIE_R),
                p_at(u_of(C3651_BARILLET_Y0), v_axis - C3651_BARILLET_R),
                p_at(u_of(C3651_BARILLET_Y0), v_axis + C3651_BARILLET_R),
                p_at(u_of(C3651_CONE_Y0), v_axis + C3651_STRIE_R),
            ],
            couleur,
            stylo,
        ));
        // corps (barillet + bloc, même hauteur) puis queue arrondie
        box_uv(
            u_of(C3651_BARILLET_Y0),
            u_of(C3651_QUEUE_Y0),
            v_axis - C3651_BARILLET_R,
            v_axis + C3651_BARILLET_R,
            couleur,
            stylo,
        );
        painter.add(egui::Shape::convex_polygon(
            vec![
                p_at(u_of(C3651_QUEUE_Y0), v_axis - C3651_BARILLET_R),
                p_at(u_of(1.87), v_axis - 0.30),
                p_at(u_of(C3651_QUEUE_Y1), v_axis - 0.172),
                p_at(u_of(C3651_QUEUE_Y1), v_axis + 0.172),
                p_at(u_of(1.87), v_axis + 0.30),
                p_at(u_of(C3651_QUEUE_Y0), v_axis + C3651_BARILLET_R),
            ],
            couleur,
            stylo,
        ));
        // arêtes internes du bloc
        for ly in [1.2f32, C3651_QUEUE_Y0] {
            painter.line_segment([p_at(u_of(ly), v_bas), p_at(u_of(ly), v_haut)], stylo_fin);
        }
        // tenons dessus / dessous
        box_uv(u_of(1.2), u_of(C3651_QUEUE_Y0), v_haut, v_haut + v_tenon, clair, stylo_fin);
        box_uv(u_of(1.2), u_of(C3651_QUEUE_Y0), v_bas - v_tenon, v_bas, clair, stylo_fin);
        // trou à pin de face : bague d'entrée + trou sombre
        let ch = p_at(u_of(C3651_PIN_Y), v_axis);
        painter.circle(ch, C3651_PIN_BAGUE_R * cell, sombre, stylo);
        painter.circle_filled(ch, C3651_PIN_R * cell, trou);
        painter.circle_stroke(ch, C3651_PIN_R * cell, stylo_fin);
        // trou d'axe borgne caché (dans le manchon) : pointillés
        for dv in [-C3651_CROIX_WA, C3651_CROIX_WA] {
            ligne_pointillee(
                painter,
                p_at(u_of(0.0), v_axis + dv),
                p_at(u_of(C3651_TROU_Y1), v_axis + dv),
                stylo_fin,
            );
        }
        ligne_pointillee(
            painter,
            p_at(u_of(C3651_TROU_Y1), v_axis - C3651_MANCHON_R),
            p_at(u_of(C3651_TROU_Y1), v_axis + C3651_MANCHON_R),
            stylo_fin,
        );
    }
}

/// Rendu 3D (painter iso) du connecteur 3651 : surface de révolution du
/// manchon + cône + barillet autour de l'axe horizontal (y local, centré
/// dans la largeur), bloc arrière avec queue arrondie, tenons dessus et
/// dessous, trou à pin simulé par bague + disque sombre sur les faces ±x,
/// croix du trou d'axe sur la face de bout. Faces triées en profondeur.
fn draw_c3651_3d(
    painter: &egui::Painter,
    p: &Placement,
    z0: f32,
    color: Color32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
) {
    let Some(d) = piece_def(&p.piece_type) else {
        return;
    };
    let (wl, hl) = (d.w, d.h);
    let map3 = |lx: f32, ly: f32, z: f32| -> [f32; 3] {
        let (bx, by) = slope_map(p.x, p.y, p.rot, wl, hl, lx, ly);
        [bx, by, z]
    };
    let view = |nx: f32, ny: f32, nz: f32| -> f32 {
        let (nx, ny) = rot_normal(p.rot, nx, ny);
        let rnx = nx * c - ny * s;
        let rny = nx * s + ny * c;
        rnx + rny + VIEW_Z * nz
    };
    let (vx, vy) = (c + s, c - s);
    let depth = |q: [f32; 3]| q[0] * vx + q[1] * vy + q[2] * VIEW_Z;
    let face_col = |dot: f32| shade(color, (-18.0 + 22.0 * dot / 1.4142).round() as i32);
    let mut faces: Vec<(f32, Face3d)> = Vec::new();
    const N: usize = 16;
    let tau = std::f32::consts::TAU;
    let zc = z0 + C3651_AXE_Z;
    let lxc = 0.5;
    let zb = z0 + C3651_CORPS_H;
    let dark = Color32::from_rgb(30, 30, 30);

    // ----- surface de révolution : manchon + cône + barillet -----
    let surf = |t: f32, r: f32, th: f32| -> [f32; 3] {
        map3(lxc + r * th.cos(), t, zc + (r / LAYER_IN_STUDS) * th.sin())
    };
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
            let dot = view(nx / nl, ny / nl, nz / nl);
            if dot <= 0.0 {
                continue;
            }
            let q = [
                surf(t1, r1, th0),
                surf(t1, r1, th1),
                surf(t2, r2, th1),
                surf(t2, r2, th0),
            ];
            let pts = q.map(|q| iso(q[0], q[1], q[2]));
            let dep = q.iter().map(|q| depth(*q)).sum::<f32>() / 4.0;
            faces.push((dep, Face3d::Quad(pts, face_col(dot))));
        }
    }
    // ----- face de bout du manchon : disque + croix sombre du trou -----
    {
        let dot = view(0.0, -1.0, 0.0);
        if dot > 0.0 {
            let c3 = map3(lxc, 0.0, zc);
            let ctr = iso(c3[0], c3[1], c3[2]);
            let rim: Vec<Pos2> = (0..N)
                .map(|i| {
                    let th = i as f32 / N as f32 * tau;
                    let q = map3(
                        lxc + C3651_COLLIER_R * th.cos(),
                        0.0,
                        zc + (C3651_COLLIER_R / LAYER_IN_STUDS) * th.sin(),
                    );
                    iso(q[0], q[1], q[2])
                })
                .collect();
            faces.push((depth(c3), Face3d::Disc(ctr, rim, face_col(dot))));
            let cross = axle_cross(C3651_CROIX_WA, C3651_CROIX_LA);
            let c3b = map3(lxc, -0.02, zc);
            let ctrb = iso(c3b[0], c3b[1], c3b[2]);
            let rimb: Vec<Pos2> = cross
                .iter()
                .map(|(px, py)| {
                    let q = map3(lxc + px, -0.02, zc + py / LAYER_IN_STUDS);
                    iso(q[0], q[1], q[2])
                })
                .collect();
            faces.push((depth(c3b) + 0.01, Face3d::Disc(ctrb, rimb, dark)));
        }
    }
    // ----- bloc arrière -----
    push_box3d(
        &mut faces, &map3, &view, &depth, iso, &face_col, 0.0, 1.0, 1.2, C3651_QUEUE_Y0, z0, zb,
        false,
    );
    // ----- queue arrondie : boîte réduite + chanfreins + flancs -----
    let zq0 = z0 + 0.273;
    let zq1 = z0 + 0.560;
    {
        let mut quad = |n: [f32; 3], q: [[f32; 3]; 4]| {
            let dot = view(n[0], n[1], n[2]);
            if dot <= 0.0 {
                return;
            }
            let pts = q.map(|q| iso(q[0], q[1], q[2]));
            let dep = q.iter().map(|q| depth(*q)).sum::<f32>() / 4.0;
            faces.push((dep, Face3d::Quad(pts, face_col(dot))));
        };
        // face arrière (ly = QUEUE_Y1)
        quad(
            [0.0, 1.0, 0.0],
            [
                map3(0.0, C3651_QUEUE_Y1, zq0),
                map3(1.0, C3651_QUEUE_Y1, zq0),
                map3(1.0, C3651_QUEUE_Y1, zq1),
                map3(0.0, C3651_QUEUE_Y1, zq1),
            ],
        );
        // dessus / dessous de la.queue
        quad(
            [0.0, 0.0, 1.0],
            [
                map3(0.0, C3651_QUEUE_Y0, zq1),
                map3(1.0, C3651_QUEUE_Y0, zq1),
                map3(1.0, C3651_QUEUE_Y1, zq1),
                map3(0.0, C3651_QUEUE_Y1, zq1),
            ],
        );
        quad(
            [0.0, 0.0, -1.0],
            [
                map3(0.0, C3651_QUEUE_Y0, zq0),
                map3(1.0, C3651_QUEUE_Y0, zq0),
                map3(1.0, C3651_QUEUE_Y1, zq0),
                map3(0.0, C3651_QUEUE_Y1, zq0),
            ],
        );
        // chanfrein haut (de zb à zq1) et bas (de z0 à zq0)
        quad(
            [0.0, 0.6, 0.8],
            [
                map3(0.0, C3651_QUEUE_Y0, zb),
                map3(1.0, C3651_QUEUE_Y0, zb),
                map3(1.0, C3651_QUEUE_Y1, zq1),
                map3(0.0, C3651_QUEUE_Y1, zq1),
            ],
        );
        quad(
            [0.0, 0.6, -0.8],
            [
                map3(0.0, C3651_QUEUE_Y0, z0),
                map3(1.0, C3651_QUEUE_Y0, z0),
                map3(1.0, C3651_QUEUE_Y1, zq0),
                map3(0.0, C3651_QUEUE_Y1, zq0),
            ],
        );
        // flancs de la queue (lx = 0 et 1)
        for (lx, nx) in [(0.0f32, -1.0f32), (1.0f32, 1.0f32)] {
            quad(
                [nx, 0.0, 0.0],
                [
                    map3(lx, C3651_QUEUE_Y0, z0),
                    map3(lx, C3651_QUEUE_Y1, zq0),
                    map3(lx, C3651_QUEUE_Y1, zq1),
                    map3(lx, C3651_QUEUE_Y0, zb),
                ],
            );
        }
    }
    // ----- tenons dessus / dessous (cylindres verticaux) -----
    const M: usize = 12;
    for (z_a, z_b, cap_up) in [
        (zb, zb + STUD_HEIGHT_LAYERS, true),
        (z0 - STUD_HEIGHT_LAYERS, z0, false),
    ] {
        for i in 0..M {
            let th0 = i as f32 / M as f32 * tau;
            let th1 = (i + 1) as f32 / M as f32 * tau;
            let thm = (th0 + th1) / 2.0;
            let dot = view(thm.cos(), thm.sin(), 0.0);
            if dot <= 0.0 {
                continue;
            }
            let pp = |th: f32, z: f32| {
                map3(
                    0.5 + C3651_TENON_R * th.cos(),
                    C3651_PIN_Y + C3651_TENON_R * th.sin(),
                    z,
                )
            };
            let q = [pp(th0, z_a), pp(th1, z_a), pp(th1, z_b), pp(th0, z_b)];
            let pts = q.map(|q| iso(q[0], q[1], q[2]));
            let dep = q.iter().map(|q| depth(*q)).sum::<f32>() / 4.0;
            faces.push((dep, Face3d::Quad(pts, face_col(dot))));
        }
        let (z_cap, nz) = if cap_up { (z_b, 1.0f32) } else { (z_a, -1.0f32) };
        let dot = view(0.0, 0.0, nz);
        if dot > 0.0 {
            let c3 = map3(0.5, C3651_PIN_Y, z_cap);
            let ctr = iso(c3[0], c3[1], c3[2]);
            let rim: Vec<Pos2> = (0..M)
                .map(|i| {
                    let th = i as f32 / M as f32 * tau;
                    let q = map3(
                        0.5 + C3651_TENON_R * th.cos(),
                        C3651_PIN_Y + C3651_TENON_R * th.sin(),
                        z_cap,
                    );
                    iso(q[0], q[1], q[2])
                })
                .collect();
            faces.push((depth(c3), Face3d::Disc(ctr, rim, face_col(dot))));
        }
    }
    // ----- trou à pin : bague + disque sombre sur les faces ±x -----
    for (lx, nx) in [(0.0f32, -1.0f32), (1.0f32, 1.0f32)] {
        let dot = view(nx, 0.0, 0.0);
        if dot <= 0.0 {
            continue;
        }
        let lx_d = lx + nx * 0.01; // légèrement en dehors de la face
        let c3 = map3(lx_d, C3651_PIN_Y, zc);
        let ctr = iso(c3[0], c3[1], c3[2]);
        let ring = |r: f32| -> Vec<Pos2> {
            (0..N)
                .map(|i| {
                    let th = i as f32 / N as f32 * tau;
                    let q = map3(
                        lx_d,
                        C3651_PIN_Y + r * th.cos(),
                        zc + (r / LAYER_IN_STUDS) * th.sin(),
                    );
                    iso(q[0], q[1], q[2])
                })
                .collect()
        };
        faces.push((
            depth(c3),
            Face3d::Disc(ctr, ring(C3651_PIN_BAGUE_R), shade(color, -16)),
        ));
        faces.push((depth(c3) + 0.01, Face3d::Disc(ctr, ring(C3651_PIN_R), dark)));
    }
    // ----- tri painter et tracé -----
    faces.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    for (_, f) in &faces {
        match f {
            Face3d::Quad(q, col) => fill_quad(painter, *q, *col),
            Face3d::Disc(ctr, rim, col) => fill_star(painter, *ctr, rim, *col),
        }
    }
}


// ===== Pente double 3300 « Slope 33 2x2 Double » =====

/// Vue de dessus de la pente double 3300 (repère local x∈[0,wl], y∈[0,hl],
/// faîtage selon x à y=hl/2) : les deux versants projetés en deux moitiés de
/// teinte différente, contour et ligne de faîtage. `pt` projette (lx, ly)
/// local -> écran.
fn draw_pdouble_dessus(
    painter: &egui::Painter,
    pt: &impl Fn(f32, f32) -> Pos2,
    wl: f32,
    hl: f32,
    couleur: Color32,
    stylo: Stroke,
    stylo_fin: Stroke,
) {
    let quad = |x0: f32, y0: f32, x1: f32, y1: f32| -> Vec<Pos2> {
        vec![pt(x0, y0), pt(x1, y0), pt(x1, y1), pt(x0, y1)]
    };
    let hm = hl / 2.0;
    // deux versants projetés (moitiés avant / arrière)
    painter.add(egui::Shape::convex_polygon(
        quad(0.0, 0.0, wl, hm),
        couleur,
        Stroke::NONE,
    ));
    painter.add(egui::Shape::convex_polygon(
        quad(0.0, hm, wl, hl),
        shade(couleur, -10),
        Stroke::NONE,
    ));
    // contour de l'emprise + ligne de faîtage
    painter.add(egui::Shape::convex_polygon(
        quad(0.0, 0.0, wl, hl),
        Color32::TRANSPARENT,
        stylo,
    ));
    painter.line_segment([pt(0.0, hm), pt(wl, hm)], stylo_fin);
}

/// Vues orthographiques (Face / Gauche / Droite) de la pente double 3300.
/// Vue dans l'axe des versants (Face à rot 0) : dalle + bande du versant
/// proche. Vue dans l'axe du faîtage (Gauche/Droite à rot 0) : pignon de
/// face (dalle + triangle).
fn draw_pdouble_vue_ortho(
    painter: &egui::Painter,
    p: &Placement,
    vue: VueOrtho,
    sx: &impl Fn(f32) -> f32,
    sy: &impl Fn(f32) -> f32,
    couleur: Color32,
    encre: Color32,
) {
    let Some(d) = piece_def(&p.piece_type) else {
        return;
    };
    let (wl, hl) = (d.w as f32, d.h as f32);
    let z0 = p.z0();
    let zero = egui::CornerRadius::ZERO;
    let w2u = |lx: f32, ly: f32| -> f32 {
        let (bx, by) = rot_map(p.rot, wl, hl, lx, ly);
        let (wx, wy) = (p.x as f32 + bx, p.y as f32 + by);
        match vue {
            VueOrtho::Face => wx,
            VueOrtho::Gauche => -wy,
            VueOrtho::Droite => wy,
        }
    };
    let z2v = |z: f32| z * LAYER_IN_STUDS;
    let (axx, axy) = rot_normal(p.rot, 1.0, 0.0);
    let (ayx, ayy) = rot_normal(p.rot, 0.0, 1.0);
    let (vx, vy) = match vue {
        VueOrtho::Face => (0.0, 1.0),
        VueOrtho::Gauche => (1.0, 0.0),
        VueOrtho::Droite => (-1.0, 0.0),
    };
    let long_x = (vx * axx + vy * axy).abs() > 0.5;
    let long_y = (vx * ayx + vy * ayy).abs() > 0.5;
    let stylo = Stroke::new(1.0_f32, shade(couleur, -70));
    let stylo_fin = Stroke::new(1.0_f32, encre);
    let v_bas = z2v(z0);
    let v_dalle = z2v(z0 + PENTE_DOUBLE_DALLE);
    let v_faite = z2v(z0 + PENTE_DOUBLE_H);
    let p_at = |u: f32, v: f32| egui::pos2(sx(u), sy(v));
    let box_uv = |u_a: f32, u_b: f32, v_a: f32, v_b: f32, fill: Color32, st: Stroke| {
        let r = egui::Rect::from_min_max(
            egui::pos2(sx(u_a.min(u_b)), sy(v_a.max(v_b))),
            egui::pos2(sx(u_a.max(u_b)), sy(v_a.min(v_b))),
        );
        painter.rect_filled(r, zero, fill);
        painter.rect_stroke(r, zero, st, egui::StrokeKind::Middle);
    };

    if long_y {
        // vue dans l'axe des versants : dalle + versant proche projeté
        let (u_a, u_b) = (w2u(0.0, 0.0), w2u(wl, 0.0));
        box_uv(u_a, u_b, v_bas, v_dalle, couleur, stylo);
        box_uv(u_a, u_b, v_dalle, v_faite, shade(couleur, -10), stylo);
        painter.line_segment([p_at(u_a, v_dalle), p_at(u_b, v_dalle)], stylo_fin);
    } else if long_x {
        // vue dans l'axe du faîtage : pignon de face (dalle + triangle)
        let (u_a, u_b) = (w2u(0.0, 0.0), w2u(0.0, hl));
        let u_m = w2u(0.0, hl / 2.0);
        box_uv(u_a, u_b, v_bas, v_dalle, couleur, stylo);
        painter.add(egui::Shape::convex_polygon(
            vec![
                p_at(u_a, v_dalle),
                p_at(u_b, v_dalle),
                p_at(u_m, v_faite),
            ],
            shade(couleur, -10),
            stylo,
        ));
        painter.line_segment([p_at(u_a, v_dalle), p_at(u_b, v_dalle)], stylo_fin);
    }
}

/// Rendu 3D (painter iso) de la pente double 3300 : dalle pleine 2x2 +
/// deux versants + deux pignons triangulaires, faces triées en profondeur.
fn draw_pdouble_3d(
    painter: &egui::Painter,
    p: &Placement,
    z0: f32,
    color: Color32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
) {
    let Some(d) = piece_def(&p.piece_type) else {
        return;
    };
    let (wl, hl) = (d.w, d.h);
    let (wlf, hlf) = (wl as f32, hl as f32);
    let map3 = |lx: f32, ly: f32, z: f32| -> [f32; 3] {
        let (bx, by) = slope_map(p.x, p.y, p.rot, wl, hl, lx, ly);
        [bx, by, z]
    };
    let view = |nx: f32, ny: f32, nz: f32| -> f32 {
        let (nx, ny) = rot_normal(p.rot, nx, ny);
        let rnx = nx * c - ny * s;
        let rny = nx * s + ny * c;
        rnx + rny + VIEW_Z * nz
    };
    let (vx, vy) = (c + s, c - s);
    let depth = |q: [f32; 3]| q[0] * vx + q[1] * vy + q[2] * VIEW_Z;
    let face_col = |dot: f32| shade(color, (-18.0 + 22.0 * dot / 1.4142).round() as i32);
    let mut faces: Vec<(f32, Face3d)> = Vec::new();
    let z_dalle = z0 + PENTE_DOUBLE_DALLE;
    let z_faite = z0 + PENTE_DOUBLE_H;
    let hm = hlf / 2.0;

    // dalle pleine (avec dessous)
    push_box3d(
        &mut faces, &map3, &view, &depth, iso, &face_col, 0.0, wlf, 0.0, hlf, z0, z_dalle, true,
    );

    let mut quad = |n: [f32; 3], q: [[f32; 3]; 4]| {
        let dot = view(n[0], n[1], n[2]);
        if dot <= 0.0 {
            return;
        }
        let pts = q.map(|q| iso(q[0], q[1], q[2]));
        let dep = q.iter().map(|q| depth(*q)).sum::<f32>() / 4.0;
        faces.push((dep, Face3d::Quad(pts, face_col(dot))));
    };
    // versants : normale perpendiculaire à la pente dans le plan (y, z)
    let dz = z_faite - z_dalle;
    let nl = (hm * hm + dz * dz).sqrt().max(1e-6);
    // versant avant (égouts y=0 -> faîtage y=hm), normale (-y, +z)
    quad(
        [0.0, -dz / nl, hm / nl],
        [
            map3(0.0, 0.0, z_dalle),
            map3(wlf, 0.0, z_dalle),
            map3(wlf, hm, z_faite),
            map3(0.0, hm, z_faite),
        ],
    );
    // versant arrière (égouts y=hl -> faîtage), normale (+y, +z)
    quad(
        [0.0, dz / nl, hm / nl],
        [
            map3(0.0, hlf, z_dalle),
            map3(wlf, hlf, z_dalle),
            map3(wlf, hm, z_faite),
            map3(0.0, hm, z_faite),
        ],
    );
    // pignons triangulaires (lx = 0 et lx = wl)
    for (lx, nx) in [(0.0f32, -1.0f32), (wlf, 1.0f32)] {
        let dot = view(nx, 0.0, 0.0);
        if dot <= 0.0 {
            continue;
        }
        let a = map3(lx, 0.0, z_dalle);
        let b = map3(lx, hlf, z_dalle);
        let cc = map3(lx, hm, z_faite);
        let cen = [
            (a[0] + b[0] + cc[0]) / 3.0,
            (a[1] + b[1] + cc[1]) / 3.0,
            (a[2] + b[2] + cc[2]) / 3.0,
        ];
        let rim = vec![
            iso(a[0], a[1], a[2]),
            iso(b[0], b[1], b[2]),
            iso(cc[0], cc[1], cc[2]),
        ];
        let ctr = iso(cen[0], cen[1], cen[2]);
        faces.push((depth(cen), Face3d::Disc(ctr, rim, face_col(dot))));
    }

    faces.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    for (_, f) in &faces {
        match f {
            Face3d::Quad(q, col) => fill_quad(painter, *q, *col),
            Face3d::Disc(ctr, rim, col) => fill_star(painter, *ctr, rim, *col),
        }
    }
}


// ===== Plaque biseautée 2450 « Wedge Plate 3x3 Cut Corner » =====

/// Vue de dessus de la plaque biseautée 2450 : contour pentagonal (coin
/// local (3,0) coupé en diagonale de (1,0) à (3,2)), arête de coupe marquée
/// et 6 tenons. `pt` projette (lx, ly) local -> écran.
fn draw_pb_dessus(
    painter: &egui::Painter,
    pt: &impl Fn(f32, f32) -> Pos2,
    couleur: Color32,
    stylo: Stroke,
    stylo_fin: Stroke,
    stud_r: f32,
    stud_fill: Color32,
    stud_stroke: Stroke,
) {
    let contour: Vec<Pos2> = PB_CONTOUR.iter().map(|&(lx, ly)| pt(lx, ly)).collect();
    painter.add(egui::Shape::convex_polygon(contour, couleur, stylo));
    // arête de la coupe (diagonale) bien marquée
    painter.line_segment([pt(1.0, 0.0), pt(3.0, 2.0)], stylo_fin);
    for &(lx, ly) in PB_TENONS.iter() {
        painter.circle(pt(lx, ly), stud_r, stud_fill, stud_stroke);
    }
}

/// Rendu 3D (painter iso) de la plaque biseautée 2450 : prisme pentagonal
/// + 6 tenons, faces latérales triées en profondeur (dessus toujours
/// visible depuis au-dessus, dessous jamais visible).
fn draw_pb_3d(
    painter: &egui::Painter,
    p: &Placement,
    z0: f32,
    color: Color32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
) {
    let z1 = z0 + piece_height_of(&p.piece_type);
    let map3 = |lx: f32, ly: f32, z: f32| -> [f32; 3] {
        let (bx, by) = slope_map(p.x, p.y, p.rot, 3, 3, lx, ly);
        [bx, by, z]
    };
    let view = |nx: f32, ny: f32, nz: f32| -> f32 {
        let (nx, ny) = rot_normal(p.rot, nx, ny);
        let rnx = nx * c - ny * s;
        let rny = nx * s + ny * c;
        rnx + rny + VIEW_Z * nz
    };
    let (vx, vy) = (c + s, c - s);
    let depth = |q: [f32; 3]| q[0] * vx + q[1] * vy + q[2] * VIEW_Z;
    let face_col = |dot: f32| shade(color, (-18.0 + 22.0 * dot / 1.4142).round() as i32);
    let mut faces: Vec<(f32, Face3d)> = Vec::new();
    let n = PB_CONTOUR.len();
    // faces latérales : normale sortante de chaque arête du contour
    for i in 0..n {
        let (x1, y1) = PB_CONTOUR[i];
        let (x2, y2) = PB_CONTOUR[(i + 1) % n];
        let (dx, dy) = (x2 - x1, y2 - y1);
        let dl = (dx * dx + dy * dy).sqrt().max(1e-6);
        let dot = view(dy / dl, -dx / dl, 0.0);
        if dot <= 0.0 {
            continue;
        }
        let q = [
            map3(x1, y1, z0),
            map3(x2, y2, z0),
            map3(x2, y2, z1),
            map3(x1, y1, z1),
        ];
        let pts = q.map(|q| iso(q[0], q[1], q[2]));
        let dep = q.iter().map(|q| depth(*q)).sum::<f32>() / 4.0;
        faces.push((dep, Face3d::Quad(pts, face_col(dot))));
    }
    // dessus pentagonal (éventail depuis le centroïde)
    {
        let dot = view(0.0, 0.0, 1.0);
        let cx = PB_CONTOUR.iter().map(|c| c.0).sum::<f32>() / n as f32;
        let cy = PB_CONTOUR.iter().map(|c| c.1).sum::<f32>() / n as f32;
        let w = map3(cx, cy, z1);
        let rim: Vec<Pos2> = PB_CONTOUR
            .iter()
            .map(|&(lx, ly)| {
                let q = map3(lx, ly, z1);
                iso(q[0], q[1], q[2])
            })
            .collect();
        faces.push((depth(w), Face3d::Disc(iso(w[0], w[1], w[2]), rim, face_col(dot))));
    }
    faces.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    for (_, f) in &faces {
        match f {
            Face3d::Quad(q, col) => fill_quad(painter, *q, *col),
            Face3d::Disc(ctr, rim, col) => fill_star(painter, *ctr, rim, *col),
        }
    }
    // 6 tenons par-dessus tout (rien ne les masque depuis au-dessus)
    for &(lx, ly) in PB_TENONS.iter() {
        let (bx, by) = slope_map(p.x, p.y, p.rot, 3, 3, lx, ly);
        draw_stud_3d(painter, iso, bx, by, z1, color, c, s, false);
    }
}


// ===== Plaque jumper 15573 =====

/// Vue de dessus de la plaque jumper 15573 : emprise 1x2 pleine, rainure
/// du dessous en pointillés (cachée), et UN SEUL tenon central creux au
/// milieu de l'arête commune aux deux cases. `pt` projette (lx, ly) local
/// -> écran.
#[allow(clippy::too_many_arguments)]
fn draw_pj_dessus(
    painter: &egui::Painter,
    pt: &impl Fn(f32, f32) -> Pos2,
    wl: f32,
    hl: f32,
    couleur: Color32,
    stylo: Stroke,
    pointille: Stroke,
    stud_r: f32,
    stud_fill: Color32,
    stud_stroke: Stroke,
    trou: Color32,
) {
    // emprise pleine
    let quad: Vec<Pos2> = vec![pt(0.0, 0.0), pt(wl, 0.0), pt(wl, hl), pt(0.0, hl)];
    painter.add(egui::Shape::convex_polygon(quad, couleur, stylo));
    // rainure du dessous : cachée vue de dessus -> pointillés
    let (rx0, ry0, rx1, ry1) = PJ_RAINURE;
    let coins = [pt(rx0, ry0), pt(rx1, ry0), pt(rx1, ry1), pt(rx0, ry1)];
    for i in 0..4 {
        ligne_pointillee(painter, coins[i], coins[(i + 1) % 4], pointille);
    }
    // tenon central creux : couronne + trou sombre
    let cc = pt(PJ_TENON.0, PJ_TENON.1);
    painter.circle(cc, stud_r, stud_fill, stud_stroke);
    painter.circle_filled(cc, stud_r * (PJ_TROU_R / STUD_RADIUS_STUDS), trou);
}

/// Rendu 3D (painter iso) de la plaque jumper 15573 : boîte pleine +
/// tenon central creux (effet tube de draw_stud_3d).
fn draw_pj_3d(
    painter: &egui::Painter,
    p: &Placement,
    z0: f32,
    color: Color32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
) {
    let z1 = z0 + piece_height_of(&p.piece_type);
    let map3 = |lx: f32, ly: f32, z: f32| -> [f32; 3] {
        let (bx, by) = slope_map(p.x, p.y, p.rot, 1, 2, lx, ly);
        [bx, by, z]
    };
    let view = |nx: f32, ny: f32, nz: f32| -> f32 {
        let (nx, ny) = rot_normal(p.rot, nx, ny);
        let rnx = nx * c - ny * s;
        let rny = nx * s + ny * c;
        rnx + rny + VIEW_Z * nz
    };
    let (vx, vy) = (c + s, c - s);
    let depth = |q: [f32; 3]| q[0] * vx + q[1] * vy + q[2] * VIEW_Z;
    let face_col = |dot: f32| shade(color, (-18.0 + 22.0 * dot / 1.4142).round() as i32);
    let mut faces: Vec<(f32, Face3d)> = Vec::new();
    push_box3d(
        &mut faces, &map3, &view, &depth, iso, &face_col, 0.0, 1.0, 0.0, 2.0, z0, z1, true,
    );
    faces.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    for (_, f) in &faces {
        match f {
            Face3d::Quad(q, col) => fill_quad(painter, *q, *col),
            Face3d::Disc(ctr, rim, col) => fill_star(painter, *ctr, rim, *col),
        }
    }
    // tenon central creux (effet tube : fond sombre + paroi interne)
    let (bx, by) = slope_map(p.x, p.y, p.rot, 1, 2, PJ_TENON.0, PJ_TENON.1);
    draw_stud_3d(painter, iso, bx, by, z1, color, c, s, true);
}

/// Emprise tournée (mnx, mxx, mny, mxy) d'une plaque clip 4085b :
/// empreinte 1x1 + débord du clip (côté local -y), coins passés par
/// rot_map — utilisée pour centrer les aperçus et étendre les cadrages.
fn emprise_clip_pc(rot: i32, wl: f32, hl: f32) -> (f32, f32, f32, f32) {
    let mut mnx = f32::INFINITY;
    let mut mxx = f32::NEG_INFINITY;
    let mut mny = f32::INFINITY;
    let mut mxy = f32::NEG_INFINITY;
    for (lx, ly) in [
        (0.0, 0.0),
        (wl, 0.0),
        (wl, hl),
        (0.0, hl),
        (0.5 - PC_FOURCH_DEMI, -PC_DEBORD),
        (0.5 + PC_FOURCH_DEMI, -PC_DEBORD),
    ] {
        let (bx, by) = rot_map(rot, wl, hl, lx, ly);
        mnx = mnx.min(bx);
        mxx = mxx.max(bx);
        mny = mny.min(by);
        mxy = mxy.max(by);
    }
    (mnx, mxx, mny, mxy)
}

/// Vue de dessus de la plaque clip 4085b : emprise 1x1 + tenon central,
/// clip en U sur le côté local -y (col, épaules évasées, bras, fente à
/// fond arrondi ouverte à l'extrémité). Remplissage par tranches
/// verticales (la fente traversante reste vide) et contour en polyligne.
/// `pt` mappe le repère local (tourné) vers l'écran.
/// Vue de dessus d'une plaque Technic (32001 et variantes 2xN) :
/// emprise, tenons aux centres des cases, trous verticaux traversants (cercles
/// remplis — on voit le fond au travers) aux frontières de colonnes sur
/// la ligne médiane, et couronnes en pointillés des tubes de renfort
/// cachés dessous (r = 0,4 stud). `pt` mappe le repère local (tourné)
/// vers l'écran ; `trou_r`/`tube_r` sont en pixels écran.
fn draw_pt_dessus(
    painter: &egui::Painter,
    pt: &impl Fn(f32, f32) -> Pos2,
    w: f32,
    h: f32,
    couleur: Color32,
    stylo: Stroke,
    stud_r: f32,
    stud_fill: Color32,
    stud_stroke: Stroke,
    trou_r: f32,
    trou_fill: Color32,
    tube_r: f32,
    pointille: Stroke,
    tenons: bool,
) {
    // emprise
    let quad: Vec<Pos2> = vec![pt(0.0, 0.0), pt(w, 0.0), pt(w, h), pt(0.0, h)];
    painter.add(egui::Shape::convex_polygon(quad, couleur, stylo));
    // tenons aux centres des cases (sauf variante lisse)
    if tenons {
        let mut cx = 0.0;
        while cx < w {
            let mut cy = 0.0;
            while cy < h {
                painter.circle(pt(cx + 0.5, cy + 0.5), stud_r, stud_fill, stud_stroke);
                cy += 1.0;
            }
            cx += 1.0;
        }
    }
    // trous traversants + tubes de renfort cachés (pointillés)
    for k in pt_trous(h as i32) {
        let c = pt(w / 2.0, k);
        painter.circle(c, trou_r, trou_fill, stud_stroke);
        cercle_pointille(painter, c, tube_r, pointille);
    }
}

/// Rendu 3D (painter iso) de la plaque Technic 32001 : plaque 2x6
/// découpée en tranches le long de y, coupées autour des 5 trous
/// verticaux traversants (vrais vides — les parois se voient au
/// travers) ; contour explicite par-dessus les tranches + 12 tenons.
fn draw_pt_3d(
    painter: &egui::Painter,
    p: &Placement,
    z0: f32,
    color: Color32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
) {
    let d = piece_def(&p.piece_type).expect("pièce inconnue");
    let (wlf, hlf) = (d.w as f32, d.h as f32); // 2 x 6
    let z1 = z0 + piece_height_of(&p.piece_type);
    let r_trou = PT_TROU_R;
    let mp = |lx: f32, ly: f32, lz: f32| {
        let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx, ly);
        iso(bx, by, lz)
    };
    let face_shade = |nx: f32, ny: f32, nz: f32| -> Option<i32> {
        let (rx, ry) = rot_normal(p.rot, nx, ny);
        let rnx = rx * c - ry * s;
        let rny = rx * s + ry * c;
        if rnx + rny + VIEW_Z * nz <= 0.0 {
            return None;
        }
        Some(if nx == 0.0 && ny == 0.0 {
            0
        } else if rnx.abs() >= rny.abs() {
            -12
        } else {
            -25
        })
    };
    // boîte locale axis-alignée : 5 faces SANS trait (contour explicite
    // tracé après, pour éviter les lignes internes entre tranches)
    let draw_box = |lx0: f32, ly0: f32, lx1: f32, ly1: f32, za: f32, zb: f32| {
        let faces: [((f32, f32, f32), [Pos2; 4]); 5] = [
            (
                (0.0, 0.0, 1.0),
                [mp(lx0, ly0, zb), mp(lx1, ly0, zb), mp(lx1, ly1, zb), mp(lx0, ly1, zb)],
            ),
            (
                (1.0, 0.0, 0.0),
                [mp(lx1, ly0, zb), mp(lx1, ly1, zb), mp(lx1, ly1, za), mp(lx1, ly0, za)],
            ),
            (
                (-1.0, 0.0, 0.0),
                [mp(lx0, ly0, zb), mp(lx0, ly1, zb), mp(lx0, ly1, za), mp(lx0, ly0, za)],
            ),
            (
                (0.0, 1.0, 0.0),
                [mp(lx0, ly1, zb), mp(lx1, ly1, zb), mp(lx1, ly1, za), mp(lx0, ly1, za)],
            ),
            (
                (0.0, -1.0, 0.0),
                [mp(lx0, ly0, zb), mp(lx1, ly0, zb), mp(lx1, ly0, za), mp(lx0, ly0, za)],
            ),
        ];
        for ((nx, ny, nz), quad) in faces {
            if let Some(sh) = face_shade(nx, ny, nz) {
                painter.add(egui::Shape::convex_polygon(
                    quad.to_vec(),
                    shade(color, sh),
                    Stroke::NONE,
                ));
            }
        }
    };
    // tranches le long de y, coupées autour des trous (x = wl/2 ± dx) ;
    // les trous sont distants d'1 stud : une tranche n'en coupe qu'un
    const N: i32 = 60;
    let mut boites: Vec<(f32, f32, f32, f32)> = Vec::new(); // (xa, xb, ya, yb)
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
                boites.push((0.0, xc - dx, ya, yb));
            }
            if wlf - (xc + dx) > 1e-4 {
                boites.push((xc + dx, wlf, ya, yb));
            }
        } else {
            boites.push((0.0, wlf, ya, yb));
        }
    }
    // tri du plus lointain au plus proche (profondeur caméra du centre)
    let depth = |x: f32, y: f32| {
        let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, x, y);
        let rx2 = bx * c - by * s;
        let ry2 = bx * s + by * c;
        rx2 + ry2
    };
    boites.sort_by(|a, b| {
        depth((a.0 + a.1) / 2.0, (a.2 + a.3) / 2.0)
            .total_cmp(&depth((b.0 + b.1) / 2.0, (b.2 + b.3) / 2.0))
    });
    for (xa, xb, ya, yb) in &boites {
        draw_box(*xa, *ya, *xb, *yb, z0, z1);
    }
    // contour explicite par-dessus les tranches
    let stylo = Stroke::new(1.0_f32, bl(BL_BLACK));
    // bord supérieur de l'emprise (visible en entier depuis une caméra
    // au-dessus)
    let bord: Vec<Pos2> = vec![
        mp(0.0, 0.0, z1),
        mp(wlf, 0.0, z1),
        mp(wlf, hlf, z1),
        mp(0.0, hlf, z1),
        mp(0.0, 0.0, z1),
    ];
    for seg in bord.windows(2) {
        painter.line_segment([seg[0], seg[1]], stylo);
    }
    // cercles des trous sur le dessus (bords des vides)
    for k in pt_trous(d.h) {
        let cercle: Vec<Pos2> = (0..=48)
            .map(|i| {
                let a = i as f32 / 48.0 * std::f32::consts::TAU;
                mp(wlf / 2.0 + r_trou * a.cos(), k + r_trou * a.sin(), z1)
            })
            .collect();
        for seg in cercle.windows(2) {
            painter.line_segment([seg[0], seg[1]], stylo);
        }
    }
    // arêtes verticales visibles (coin dont une face adjacente est visible)
    for (cx, cy, nx, ny) in [
        (0.0_f32, 0.0_f32, -1.0_f32, -1.0_f32),
        (wlf, 0.0, 1.0, -1.0),
        (wlf, hlf, 1.0, 1.0),
        (0.0, hlf, -1.0, 1.0),
    ] {
        if face_shade(nx, 0.0, 0.0).is_some() || face_shade(0.0, ny, 0.0).is_some() {
            painter.line_segment([mp(cx, cy, z0), mp(cx, cy, z1)], stylo);
        }
    }
    // bords du bas visibles (à z0)
    if face_shade(0.0, -1.0, 0.0).is_some() {
        painter.line_segment([mp(0.0, 0.0, z0), mp(wlf, 0.0, z0)], stylo);
    }
    if face_shade(-1.0, 0.0, 0.0).is_some() {
        painter.line_segment([mp(0.0, 0.0, z0), mp(0.0, hlf, z0)], stylo);
    }
    if face_shade(1.0, 0.0, 0.0).is_some() {
        painter.line_segment([mp(wlf, 0.0, z0), mp(wlf, hlf, z0)], stylo);
    }
    if face_shade(0.0, 1.0, 0.0).is_some() {
        painter.line_segment([mp(0.0, hlf, z0), mp(wlf, hlf, z0)], stylo);
    }
    // tenons (12, aux centres des cases)
    if !d.smooth {
        for sx in 0..d.w {
            for sy in 0..d.h {
                let (bx, by) =
                    slope_map(p.x, p.y, p.rot, d.w, d.h, sx as f32 + 0.5, sy as f32 + 0.5);
                draw_stud_3d(painter, iso, bx, by, z1, color, c, s, false);
            }
        }
    }
}

fn draw_pc_dessus(
    painter: &egui::Painter,
    pt: &impl Fn(f32, f32) -> Pos2,
    couleur: Color32,
    stylo: Stroke,
    stud_r: f32,
    stud_fill: Color32,
    stud_stroke: Stroke,
) {
    // emprise 1x1
    let quad: Vec<Pos2> = vec![pt(0.0, 0.0), pt(1.0, 0.0), pt(1.0, 1.0), pt(0.0, 1.0)];
    painter.add(egui::Shape::convex_polygon(quad, couleur, stylo));
    // clip : remplissage par tranches (léger chevauchement pour éviter
    // les coutures d'anticrénelage entre tranches adjacentes)
    for (lx0, ly0, lx1, ly1) in pc_tranches(28) {
        let q = vec![
            pt(lx0, ly0 - 0.004),
            pt(lx1, ly0 - 0.004),
            pt(lx1, ly1 + 0.004),
            pt(lx0, ly1 + 0.004),
        ];
        painter.add(egui::Shape::convex_polygon(q, couleur, Stroke::NONE));
    }
    // contour du clip (polyligne ouverte, du col gauche au col droit)
    let contour: Vec<Pos2> = pc_contour().iter().map(|&(lx, ly)| pt(lx, ly)).collect();
    painter.add(egui::Shape::line(contour, stylo));
    // tenon central
    let cc = pt(0.5, 0.5);
    painter.circle(cc, stud_r, stud_fill, stud_stroke);
}

/// Rendu 3D (painter iso) de la plaque clip 4085b : boîte 1x1 + tenon
/// central + clip en U découpé en tranches verticales (col, épaules,
/// bras ; la fente à fond arrondi reste vide entre les bras).
fn draw_pc_3d(
    painter: &egui::Painter,
    p: &Placement,
    z0: f32,
    color: Color32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
) {
    let z1 = z0 + piece_height_of(&p.piece_type);
    let map3 = |lx: f32, ly: f32, z: f32| -> [f32; 3] {
        let (bx, by) = slope_map(p.x, p.y, p.rot, 1, 1, lx, ly);
        [bx, by, z]
    };
    let view = |nx: f32, ny: f32, nz: f32| -> f32 {
        let (nx, ny) = rot_normal(p.rot, nx, ny);
        let rnx = nx * c - ny * s;
        let rny = nx * s + ny * c;
        rnx + rny + VIEW_Z * nz
    };
    let (vx, vy) = (c + s, c - s);
    let depth = |q: [f32; 3]| q[0] * vx + q[1] * vy + q[2] * VIEW_Z;
    let face_col = |dot: f32| shade(color, (-18.0 + 22.0 * dot / 1.4142).round() as i32);
    let mut faces: Vec<(f32, Face3d)> = Vec::new();
    // corps 1x1
    push_box3d(
        &mut faces, &map3, &view, &depth, iso, &face_col, 0.0, 1.0, 0.0, 1.0, z0, z1, true,
    );
    // clip en tranches verticales
    for (lx0, ly0, lx1, ly1) in pc_tranches(20) {
        push_box3d(
            &mut faces, &map3, &view, &depth, iso, &face_col, lx0, lx1, ly0, ly1, z0, z1, false,
        );
    }
    faces.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    for (_, f) in &faces {
        match f {
            Face3d::Quad(q, col) => fill_quad(painter, *q, *col),
            Face3d::Disc(ctr, rim, col) => fill_star(painter, *ctr, rim, *col),
        }
    }
    // tenon central
    let (bx, by) = slope_map(p.x, p.y, p.rot, 1, 1, 0.5, 0.5);
    draw_stud_3d(painter, iso, bx, by, z1, color, c, s, false);
}

/// Vue de dessus de la bague à collerettes 3713 : tube d'1 tenon de long
/// vu de dessus — profil étagé (collerettes ⌀ 0,9 aux bouts, chanfreins,
/// corps ⌀ 0,7 au centre) et trou traversant caché en pointillés (⌀ 0,6).
/// `pt` mappe le repère local (lx = 0..1 le long de l'axe, ly = -0,5..0,5
/// en travers, centré) vers l'écran.
fn draw_bc_dessus(
    painter: &egui::Painter,
    pt: &impl Fn(f32, f32) -> Pos2,
    couleur: Color32,
    stylo: Stroke,
    pointille: Stroke,
) {
    // 5 bandes convexes le long de l'axe (profil symétrique)
    let bandes: [(f32, f32, f32, f32, i32); 5] = [
        (0.00, 0.15, 0.45, 0.45, 0),   // collerette
        (0.15, 0.20, 0.45, 0.35, -8),  // chanfrein
        (0.20, 0.80, 0.35, 0.35, -14), // corps central (plus bas)
        (0.80, 0.85, 0.35, 0.45, -8),  // chanfrein
        (0.85, 1.00, 0.45, 0.45, 0),   // collerette
    ];
    for (t0, t1, r0, r1, ombre) in bandes {
        let quad = vec![pt(t0, -r0), pt(t1, -r1), pt(t1, r1), pt(t0, r0)];
        painter.add(egui::Shape::convex_polygon(quad, shade(couleur, ombre), Stroke::NONE));
    }
    // contour étagé fermé (les bouts sont les faces d'extrémité vues de bord)
    let moitie: Vec<(f32, f32)> = BC_PROFIL.iter().map(|&(f, r)| (f, -r)).collect();
    let mut contour: Vec<Pos2> = moitie.iter().map(|&(f, r)| pt(f, r)).collect();
    for &(f, r) in BC_PROFIL.iter().rev() {
        contour.push(pt(f, r));
    }
    contour.push(contour[0]);
    painter.add(egui::Shape::line(contour, stylo));
    // trou traversant caché sous la surface : pointillés à ±BC_TROU_R
    for ly in [-BC_TROU_R, BC_TROU_R] {
        ligne_pointillee(painter, pt(0.0, ly), pt(1.0, ly), pointille);
    }
}

/// Bague à collerettes 3713 dans une vue orthographique (FACE/GAUCHE/
/// DROITE) : vue dans l'axe = anneau (collerette ⌀ 0,9, trou ⌀ 0,6
/// visible) ; vue perpendiculaire = profil étagé + trou caché en
/// pointillés. La bague repose sur z0 (centre à z0 + 0,45 stud) et son
/// axe suit la rotation (1x1 : piece_dims ne bascule pas, on déduit
/// l'orientation de rot).
fn draw_bc_vue_ortho(
    painter: &egui::Painter,
    p: &Placement,
    vue: VueOrtho,
    sx: &impl Fn(f32) -> f32,
    sy: &impl Fn(f32) -> f32,
    cell: f32,
    couleur: Color32,
    encre: Color32,
) {
    let r_max = 0.45f32;
    let v_centre = p.z0() * LAYER_IN_STUDS + r_max;
    let horizontal = matches!(norm_rot(p.rot), 0 | 180);
    let (cp, t0, t1) = if horizontal {
        (p.y as f32 + 0.5, p.x as f32, p.x as f32 + 1.0)
    } else {
        (p.x as f32 + 0.5, p.y as f32, p.y as f32 + 1.0)
    };
    let dans_axe = match vue {
        VueOrtho::Face => !horizontal,
        VueOrtho::Gauche | VueOrtho::Droite => horizontal,
    };
    let sombre = shade(couleur, -16);
    let stylo = Stroke::new(1.0_f32, shade(couleur, -70));
    let stylo_fin = Stroke::new(1.0_f32, encre);
    if dans_axe {
        // anneau : collerette pleine + trou traversant visible (le fond
        // ou la pièce derrière se voit au travers du trou)
        let u_centre = match vue {
            VueOrtho::Face => cp,
            VueOrtho::Gauche => -cp,
            VueOrtho::Droite => cp,
        };
        let centre = egui::pos2(sx(u_centre), sy(v_centre));
        const N: usize = 24;
        let tau = std::f32::consts::TAU;
        for i in 0..N {
            let a0 = i as f32 / N as f32 * tau;
            let a1 = (i + 1) as f32 / N as f32 * tau;
            let quad = vec![
                egui::pos2(sx(u_centre + r_max * a0.cos()), sy(v_centre + r_max * a0.sin())),
                egui::pos2(sx(u_centre + r_max * a1.cos()), sy(v_centre + r_max * a1.sin())),
                egui::pos2(sx(u_centre + BC_TROU_R * a1.cos()), sy(v_centre + BC_TROU_R * a1.sin())),
                egui::pos2(sx(u_centre + BC_TROU_R * a0.cos()), sy(v_centre + BC_TROU_R * a0.sin())),
            ];
            painter.add(egui::Shape::convex_polygon(quad, shade(couleur, 14), Stroke::NONE));
        }
        painter.circle(centre, r_max * cell, Color32::TRANSPARENT, stylo_fin);
        painter.circle(centre, BC_TROU_R * cell, Color32::TRANSPARENT, stylo_fin);
        return;
    }
    // vue perpendiculaire : profil étagé le long de u (pièce symétrique :
    // le sens de parcours de ua vers ub importe peu)
    let (ua, ub) = match vue {
        VueOrtho::Face => (t0, t1),
        VueOrtho::Gauche => (-t1, -t0),
        VueOrtho::Droite => (t0, t1),
    };
    let u_of = |f: f32| ua + (ub - ua) * f;
    let bandes: [(f32, f32, f32, f32, Color32); 5] = [
        (0.00, 0.15, r_max, r_max, couleur),
        (0.15, 0.20, r_max, 0.35, sombre),
        (0.20, 0.80, 0.35, 0.35, shade(couleur, -8)),
        (0.80, 0.85, 0.35, r_max, sombre),
        (0.85, 1.00, r_max, r_max, couleur),
    ];
    for (f0, f1, r0, r1, col) in bandes {
        let quad = vec![
            egui::pos2(sx(u_of(f0)), sy(v_centre - r0)),
            egui::pos2(sx(u_of(f1)), sy(v_centre - r1)),
            egui::pos2(sx(u_of(f1)), sy(v_centre + r1)),
            egui::pos2(sx(u_of(f0)), sy(v_centre + r0)),
        ];
        painter.add(egui::Shape::convex_polygon(quad, col, Stroke::NONE));
    }
    // contour étagé (dessus et dessous) + faces d'extrémité
    let haut: Vec<Pos2> = BC_PROFIL
        .iter()
        .map(|&(f, r)| egui::pos2(sx(u_of(f)), sy(v_centre + r)))
        .collect();
    let bas: Vec<Pos2> = BC_PROFIL
        .iter()
        .map(|&(f, r)| egui::pos2(sx(u_of(f)), sy(v_centre - r)))
        .collect();
    painter.add(egui::Shape::line(haut, stylo_fin));
    painter.add(egui::Shape::line(bas, stylo_fin));
    for u in [ua, ub] {
        painter.line_segment(
            [
                egui::pos2(sx(u), sy(v_centre - r_max)),
                egui::pos2(sx(u), sy(v_centre + r_max)),
            ],
            stylo_fin,
        );
    }
    // lignes de jonction aux changements de rayon
    for &(f, _) in &BC_PROFIL[1..BC_PROFIL.len() - 1] {
        let r = bc_rayon(f);
        let u = u_of(f);
        painter.line_segment(
            [
                egui::pos2(sx(u), sy(v_centre - r)),
                egui::pos2(sx(u), sy(v_centre + r)),
            ],
            stylo,
        );
    }
    // trou traversant caché : pointillés longitudinaux à ±BC_TROU_R
    for dv in [-BC_TROU_R, BC_TROU_R] {
        ligne_pointillee(
            painter,
            egui::pos2(sx(ua), sy(v_centre + dv)),
            egui::pos2(sx(ub), sy(v_centre + dv)),
            stylo,
        );
    }
}

/// Rendu 3D (painter iso) de la bague à collerettes 3713 : tube de
/// révolution — surface extérieure étagée (collerettes, chanfreins,
/// corps), surface intérieure du trou traversant (normales vers l'axe)
/// et couronnes d'extrémité. Miroir de add_bc (gl3d).
fn draw_bc_3d(
    painter: &egui::Painter,
    p: &Placement,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
) {
    let color = hex_to_color32(color_hex(&p.color));
    let z0 = p.z0();
    let r_max = 0.45f32;
    let zs = 1.0 / LAYER_IN_STUDS;
    let cz = z0 + r_max * zs; // la bague repose sur z0
    let horizontal = matches!(norm_rot(p.rot), 0 | 180);
    let (cp, t0, t1) = if horizontal {
        (p.y as f32 + 0.5, p.x as f32, p.x as f32 + 1.0)
    } else {
        (p.x as f32 + 0.5, p.y as f32, p.y as f32 + 1.0)
    };
    // map (a, b, t) : a = décalage perpendiculaire (studs), b = vertical
    // (studs, converti en couches), t = position axiale monde
    let map = |a: f32, b: f32, t: f32| -> [f32; 3] {
        if horizontal {
            [t, cp + a, cz + b * zs]
        } else {
            [cp + a, t, cz + b * zs]
        }
    };
    let nrm = |na: f32, nb: f32, nt: f32| -> (f32, f32, f32) {
        if horizontal {
            (nt, na, nb)
        } else {
            (na, nt, nb)
        }
    };
    let view = |nx: f32, ny: f32, nz: f32| -> f32 {
        let rnx = nx * c - ny * s;
        let rny = nx * s + ny * c;
        rnx + rny + VIEW_Z * nz
    };
    let (vx, vy) = (c + s, c - s);
    let depth = |q: [f32; 3]| q[0] * vx + q[1] * vy + q[2] * VIEW_Z;
    let face_col = |dot: f32| shade(color, (-18.0 + 22.0 * dot / 1.4142).round() as i32);
    let mut faces: Vec<(f32, Face3d)> = Vec::new();
    let push_quad = |faces: &mut Vec<(f32, Face3d)>, pts: [[f32; 3]; 4], n: (f32, f32, f32)| {
        let dot = view(n.0, n.1, n.2);
        if dot <= 0.0 {
            return;
        }
        let d = pts.iter().map(|q| depth(*q)).sum::<f32>() / 4.0;
        let quad = [
            iso(pts[0][0], pts[0][1], pts[0][2]),
            iso(pts[1][0], pts[1][1], pts[1][2]),
            iso(pts[2][0], pts[2][1], pts[2][2]),
            iso(pts[3][0], pts[3][1], pts[3][2]),
        ];
        faces.push((d, Face3d::Quad(quad, face_col(dot))));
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
            let n = nrm(am.cos(), am.sin(), 0.0);
            push_quad(
                &mut faces,
                [
                    map(r0 * a0.cos(), r0 * a0.sin(), ta),
                    map(r0 * a1.cos(), r0 * a1.sin(), ta),
                    map(r1 * a1.cos(), r1 * a1.sin(), tb),
                    map(r1 * a0.cos(), r1 * a0.sin(), tb),
                ],
                n,
            );
        }
    }
    // surface intérieure du trou (normales vers l'axe)
    for i in 0..N {
        let a0 = i as f32 / N as f32 * tau;
        let a1 = (i + 1) as f32 / N as f32 * tau;
        let am = (a0 + a1) / 2.0;
        let n = nrm(-am.cos(), -am.sin(), 0.0);
        push_quad(
            &mut faces,
            [
                map(BC_TROU_R * a0.cos(), BC_TROU_R * a0.sin(), t0),
                map(BC_TROU_R * a1.cos(), BC_TROU_R * a1.sin(), t0),
                map(BC_TROU_R * a1.cos(), BC_TROU_R * a1.sin(), t1),
                map(BC_TROU_R * a0.cos(), BC_TROU_R * a0.sin(), t1),
            ],
            n,
        );
    }
    // couronnes d'extrémité (anneaux entre le trou et la collerette)
    for (t, nt) in [(t0, -1.0f32), (t1, 1.0f32)] {
        let n = nrm(0.0, 0.0, nt);
        for i in 0..N {
            let a0 = i as f32 / N as f32 * tau;
            let a1 = (i + 1) as f32 / N as f32 * tau;
            push_quad(
                &mut faces,
                [
                    map(BC_TROU_R * a0.cos(), BC_TROU_R * a0.sin(), t),
                    map(BC_TROU_R * a1.cos(), BC_TROU_R * a1.sin(), t),
                    map(r_max * a1.cos(), r_max * a1.sin(), t),
                    map(r_max * a0.cos(), r_max * a0.sin(), t),
                ],
                n,
            );
        }
    }
    // tri loin -> proche puis dessin
    faces.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    for (_, f) in &faces {
        match f {
            Face3d::Quad(q, col) => fill_quad(painter, *q, *col),
            Face3d::Disc(ctr, rim, col) => fill_star(painter, *ctr, rim, *col),
        }
    }
}

fn draw_pin_2d(
    painter: &egui::Painter,
    ox: f32,
    oy: f32,
    w: i32,
    h: i32,
    cell: f32,
    color: Color32,
    center: Pos2,
    ang: f32,
    prot: i32,
    name: &str,
) {
    let rot = |p: Pos2| rotate_pt(p, center, ang);
    painter.add(egui::Shape::convex_polygon(
        piece_corners(ox, oy, w, h, cell, center, ang),
        color,
        Stroke::new(1.0_f32, bl(BL_BLACK)),
    ));
    // dimensions locales (non tournées) : (w, h) est l'emprise tournée
    let (wl, hl) = match norm_rot(prot) {
        90 | 270 => (h, w),
        _ => (w, h),
    };
    let (wlf, hlf) = (wl as f32, hl as f32);
    // axe du pin : bord local x=0 (même convention que draw_pin_3d) —
    // coordonnée entière, alignable sur les trous Technic entre les tenons.
    // Les extrémités de l'axe dans le repère de l'emprise tournée :
    let (a0, a1) = rot_map(prot, wlf, hlf, 0.0, 0.0);
    let (b0, b1) = rot_map(prot, wlf, hlf, 0.0, hlf);
    let pa = egui::pos2(ox + a0 * cell, oy + a1 * cell);
    let pb = egui::pos2(ox + b0 * cell, oy + b1 * cell);
    // vecteur unitaire le long de l'axe et perpendiculaire (écran)
    let (dx, dy) = (pb.x - pa.x, pb.y - pa.y);
    let lpx = (dx * dx + dy * dy).sqrt().max(1e-6);
    let (ux, uy) = (dx / lpx, dy / lpx);
    let (vx, vy) = (-uy, ux);
    let dark = shade(color, -70); // contraste marqué pour lire le profil vu de dessus
    if is_axle_pin(name) {
        // pin axe 3749 vu de dessus : moitié axe cruciforme (3 bandes),
        // collerette puis tige lisse (quads du profil) ; le trou borgne
        // s'ouvre le long de l'axe → invisible de dessus
        let half = hlf / 2.0;
        let band = |t0: f32, t1: f32, u0: f32, u1: f32, col: Color32| {
            let p1 = egui::pos2(pa.x + ux * t0 * cell, pa.y + uy * t0 * cell);
            let p2 = egui::pos2(pa.x + ux * t1 * cell, pa.y + uy * t1 * cell);
            let quad = [
                rot(egui::pos2(p1.x + vx * u0 * cell, p1.y + vy * u0 * cell)),
                rot(egui::pos2(p2.x + vx * u0 * cell, p2.y + vy * u0 * cell)),
                rot(egui::pos2(p2.x + vx * u1 * cell, p2.y + vy * u1 * cell)),
                rot(egui::pos2(p1.x + vx * u1 * cell, p1.y + vy * u1 * cell)),
            ];
            painter.add(egui::Shape::convex_polygon(quad.to_vec(), col, Stroke::NONE));
        };
        // moitié axe : ailerons latéraux sombres + bande centrale claire
        band(0.0, half, -PIN_AXLE_LA, -PIN_AXLE_WA, shade(color, -30));
        band(0.0, half, -PIN_AXLE_WA, PIN_AXLE_WA, shade(color, 14));
        band(0.0, half, PIN_AXLE_WA, PIN_AXLE_LA, shade(color, -30));
        // collerette + tige lisse
        let prof = pin_profile_axle(hlf);
        for win in prof.windows(2) {
            let (t1, r1) = win[0];
            let (t2, r2) = win[1];
            let r = r1.max(r2);
            band(t1, t2, -r, r, dark);
        }
        // arêtes longitudinales de la croix
        let line = Stroke::new(1.0_f32, dark);
        for u in [-PIN_AXLE_LA, -PIN_AXLE_WA, PIN_AXLE_WA, PIN_AXLE_LA] {
            let p0 = egui::pos2(pa.x + vx * u * cell, pa.y + vy * u * cell);
            let p1 = egui::pos2(
                pa.x + ux * half * cell + vx * u * cell,
                pa.y + uy * half * cell + vy * u * cell,
            );
            painter.line_segment([rot(p0), rot(p1)], line);
        }
        return;
    }
    let prof = pin_profile_of(name, hlf);
    for win in prof.windows(2) {
        let (t1, r1) = win[0];
        let (t2, r2) = win[1];
        let r = r1.max(r2) * cell;
        // quad : de t1 à t2 le long de l'axe, ±r perpendiculairement
        let p1 = egui::pos2(pa.x + ux * t1 * cell, pa.y + uy * t1 * cell);
        let p2 = egui::pos2(pa.x + ux * t2 * cell, pa.y + uy * t2 * cell);
        let quad = [
            rot(egui::pos2(p1.x + vx * r, p1.y + vy * r)),
            rot(egui::pos2(p2.x + vx * r, p2.y + vy * r)),
            rot(egui::pos2(p2.x - vx * r, p2.y - vy * r)),
            rot(egui::pos2(p1.x - vx * r, p1.y - vy * r)),
        ];
        painter.add(egui::Shape::convex_polygon(quad.to_vec(), dark, Stroke::NONE));
    }
}

/// Rendu 3D du pin axe 3749 (Kind::Pin, variante « Pin axe ») : moitié axe
/// cruciforme (prisme de section axle_cross) + collerette et tige lisse
/// (surfaces de révolution) + trou borgne sombre à l'embout pin. Faces
/// triées en profondeur comme draw_pin_3d.
#[allow(clippy::too_many_arguments)]
fn draw_pin_axe_3d(
    painter: &egui::Painter,
    p: &Placement,
    wl: i32,
    hl: i32,
    z0: f32,
    color: Color32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
) {
    let len = hl as f32;
    let half = len / 2.0;
    let lxc = 0.0;
    let zc = z0 + 0.5;
    let map3 = |lx: f32, ly: f32, z: f32| -> [f32; 3] {
        let (bx, by) = slope_map(p.x, p.y, p.rot, wl, hl, lx, ly);
        [bx, by, z]
    };
    let view = |nx: f32, ny: f32, nz: f32| -> f32 {
        let (nx, ny) = rot_normal(p.rot, nx, ny);
        let rnx = nx * c - ny * s;
        let rny = nx * s + ny * c;
        rnx + rny + VIEW_Z * nz
    };
    let (vx, vy) = (c + s, c - s);
    let depth = |q: [f32; 3]| q[0] * vx + q[1] * vy + q[2] * VIEW_Z;
    let face_col = |dot: f32| shade(color, (-18.0 + 22.0 * dot / 1.4142).round() as i32);
    let surf = |t: f32, r: f32, th: f32| -> [f32; 3] {
        map3(lxc + r * th.cos(), t, zc + (r / LAYER_IN_STUDS) * th.sin())
    };
    enum Face {
        Quad([Pos2; 4], Color32),
        Disc(Pos2, Vec<Pos2>, Color32),
    }
    let mut faces: Vec<(f32, Face)> = Vec::new();
    const N: usize = 16;
    let tau = std::f32::consts::TAU;
    // ----- moitié axe cruciforme : prisme de section axle_cross -----
    // point de la section : (px, py) croix → (x = lxc + px, z = zc + py/1,2)
    let cpoint = |px: f32, py: f32, t: f32| -> [f32; 3] {
        map3(lxc + px, t, zc + py / LAYER_IN_STUDS)
    };
    let cross = axle_cross(PIN_AXLE_WA, PIN_AXLE_LA);
    let nc = cross.len();
    for i in 0..nc {
        let (ax, ay) = cross[i];
        let (bx, by) = cross[(i + 1) % nc];
        // normale sortante dans le plan (x, z) : perpendiculaire à l'arête,
        // orientée à l'opposé du centre de la section
        let (ex, ey) = (bx - ax, (by - ay) / LAYER_IN_STUDS);
        let (mx, my) = ((ax + bx) / 2.0, (ay + by) / 2.0 / LAYER_IN_STUDS);
        let (mut nx, mut nz) = (ey, -ex);
        if nx * mx + nz * my < 0.0 {
            nx = -nx;
            nz = -nz;
        }
        let nl = (nx * nx + nz * nz).sqrt().max(1e-6);
        let dot = view(nx / nl, 0.0, nz / nl);
        if dot <= 0.0 {
            continue;
        }
        let q = [
            cpoint(ax, ay, 0.0),
            cpoint(bx, by, 0.0),
            cpoint(bx, by, half),
            cpoint(ax, ay, half),
        ];
        let pts = q.map(|q| iso(q[0], q[1], q[2]));
        let dep = q.iter().map(|q| depth(*q)).sum::<f32>() / 4.0;
        faces.push((dep, Face::Quad(pts, face_col(dot))));
    }
    // calotte de bout de l'axe : croix pleine (éventail depuis le centre,
    // la croix est étoilée par rapport à son centre), normale −y
    {
        let dot = view(0.0, -1.0, 0.0);
        if dot > 0.0 {
            let c3 = map3(lxc, 0.0, zc);
            let ctr = iso(c3[0], c3[1], c3[2]);
            let rim: Vec<Pos2> = cross
                .iter()
                .map(|(px, py)| {
                    let m = cpoint(*px, *py, 0.0);
                    iso(m[0], m[1], m[2])
                })
                .collect();
            faces.push((depth(c3), Face::Disc(ctr, rim, face_col(dot))));
        }
    }
    // ----- collerette + tige lisse : surfaces de révolution -----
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
            let dot = view(nx / nl, ny / nl, nz / nl);
            if dot <= 0.0 {
                continue;
            }
            let q = [
                surf(t1, r1, th0),
                surf(t1, r1, th1),
                surf(t2, r2, th1),
                surf(t2, r2, th0),
            ];
            let pts = q.map(|q| iso(q[0], q[1], q[2]));
            let dep = q.iter().map(|q| depth(*q)).sum::<f32>() / 4.0;
            faces.push((dep, Face::Quad(pts, face_col(dot))));
        }
    }
    // calotte arrière de la collerette (disque r = PIN_HEAD_R, normale −y)
    {
        let dot = view(0.0, -1.0, 0.0);
        if dot > 0.0 {
            let c3 = map3(lxc, half, zc);
            let ctr = iso(c3[0], c3[1], c3[2]);
            let rim: Vec<Pos2> = (0..N)
                .map(|i| {
                    let th = i as f32 / N as f32 * tau;
                    let m = surf(half, PIN_HEAD_R, th);
                    iso(m[0], m[1], m[2])
                })
                .collect();
            faces.push((depth(c3), Face::Disc(ctr, rim, face_col(dot))));
        }
    }
    // calotte de bout de la tige : disque plein + alésage sombre par-dessus
    // (même astuce que le connecteur : disque sombre légèrement plus proche
    // pour passer par-dessus le disque de la calotte au tri en profondeur)
    {
        let dot = view(0.0, 1.0, 0.0);
        if dot > 0.0 {
            let c3 = map3(lxc, len, zc);
            let ctr = iso(c3[0], c3[1], c3[2]);
            let rim: Vec<Pos2> = (0..N)
                .map(|i| {
                    let th = i as f32 / N as f32 * tau;
                    let m = surf(len, PIN_AXLE_SHAFT_R, th);
                    iso(m[0], m[1], m[2])
                })
                .collect();
            faces.push((depth(c3), Face::Disc(ctr, rim, face_col(dot))));
            let rim_b: Vec<Pos2> = (0..N)
                .map(|i| {
                    let th = i as f32 / N as f32 * tau;
                    let m = surf(len, PIN_AXLE_BORE_R, th);
                    iso(m[0], m[1], m[2])
                })
                .collect();
            faces.push((
                depth(c3) + 0.01,
                Face::Disc(ctr, rim_b, Color32::from_rgb(30, 30, 30)),
            ));
        }
    }
    faces.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    for (_, f) in &faces {
        match f {
            Face::Quad(q, col) => fill_quad(painter, *q, *col),
            Face::Disc(ctr, rim, col) => fill_star(painter, *ctr, rim, *col),
        }
    }
}

/// Rendu 3D (painter iso) d'un pin à friction (Kind::Pin) : surface de
/// révolution du profil autour de l'axe horizontal (y local), à mi-hauteur
/// de couche — même axe que les trous des barres Technic. Faces triées en
/// profondeur comme draw_rack_3d.
#[allow(clippy::too_many_arguments)]
fn draw_pin_3d(
    painter: &egui::Painter,
    p: &Placement,
    wl: i32,
    hl: i32,
    z0: f32,
    color: Color32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
) {
    if is_axle_pin(&p.piece_type) {
        draw_pin_axe_3d(painter, p, wl, hl, z0, color, iso, c, s);
        return;
    }
    let len = hl as f32;
    // axe sur le bord local x=0 (coordonnée entière) : les trous Technic
    // étant entre les tenons (positions entières), l'axe du pin peut ainsi
    // coïncider exactement avec l'axe d'un trou (voir pin_anchor)
    let lxc = 0.0;
    let zc = z0 + 0.5; // mi-hauteur de couche = axe des trous Technic
    let map3 = |lx: f32, ly: f32, z: f32| -> [f32; 3] {
        let (bx, by) = slope_map(p.x, p.y, p.rot, wl, hl, lx, ly);
        [bx, by, z]
    };
    let view = |nx: f32, ny: f32, nz: f32| -> f32 {
        let (nx, ny) = rot_normal(p.rot, nx, ny);
        let rnx = nx * c - ny * s;
        let rny = nx * s + ny * c;
        rnx + rny + VIEW_Z * nz
    };
    let (vx, vy) = (c + s, c - s);
    let depth = |q: [f32; 3]| q[0] * vx + q[1] * vy + q[2] * VIEW_Z;
    let face_col = |dot: f32| shade(color, (-18.0 + 22.0 * dot / 1.4142).round() as i32);
    // point de la surface de révolution : t axial (y local), th autour de l'axe
    let surf = |t: f32, r: f32, th: f32| -> [f32; 3] {
        map3(
            lxc + r * th.cos(),
            t,
            zc + (r / LAYER_IN_STUDS) * th.sin(),
        )
    };
    enum Face {
        Quad([Pos2; 4], Color32),
        Disc(Pos2, Vec<Pos2>, Color32),
    }
    let mut faces: Vec<(f32, Face)> = Vec::new();
    const N: usize = 16;
    let tau = std::f32::consts::TAU;
    let connecteur = is_connecteur(&p.piece_type);
    let prof = pin_profile_of(&p.piece_type, len);
    {
        let mut add_quad = |n: [f32; 3], q: [[f32; 3]; 4]| {
            let dot = view(n[0], n[1], n[2]);
            if dot <= 0.0 {
                return;
            }
            // q vient de surf() : coordonnées monde déjà transformées par
            // map3 — ne pas ré-appliquer map3 (sinon double décalage)
            let pts = q.map(|q| iso(q[0], q[1], q[2]));
            let d = q.iter().map(|q| depth(*q)).sum::<f32>() / 4.0;
            faces.push((d, Face::Quad(pts, face_col(dot))));
        };
        for win in prof.windows(2) {
            let (t1, r1) = win[0];
            let (t2, r2) = win[1];
            let dr = (r2 - r1) / (t2 - t1).max(1e-6); // pente axiale du profil
            for i in 0..N {
                let th0 = i as f32 / N as f32 * tau;
                let th1 = (i + 1) as f32 / N as f32 * tau;
                let thm = (th0 + th1) / 2.0;
                // normale locale : radiale (x, z) + axiale (−pente sur y)
                let nx = thm.cos();
                let ny = -dr;
                let nz = thm.sin() / LAYER_IN_STUDS;
                let nl = (nx * nx + ny * ny + nz * nz).sqrt().max(1e-6);
                let q = [
                    surf(t1, r1, th0),
                    surf(t1, r1, th1),
                    surf(t2, r2, th1),
                    surf(t2, r2, th0),
                ];
                add_quad([nx / nl, ny / nl, nz / nl], q);
            }
        }
    }
    // calottes : disque arrière de la tête (t=0, normale −y) et disque de bout
    // ; pour un connecteur double embout, les deux embouts ont le rayon de
    // lèvre et sont creux (alésage sombre par-dessus le disque)
    let caps: Vec<(f32, f32, f32)> = if connecteur {
        let r_bout = prof.first().map(|(_, r)| *r).unwrap_or(0.315);
        vec![(0.0, r_bout, -1.0), (len, r_bout, 1.0)]
    } else {
        vec![(0.0, PIN_HEAD_R, -1.0), (len, PIN_TIP_R, 1.0)]
    };
    for (t, r, ny) in caps {
        let dot = view(0.0, ny, 0.0);
        if dot <= 0.0 {
            continue;
        }
        let c3 = map3(lxc, t, zc);
        let ctr = iso(c3[0], c3[1], c3[2]);
        let rim: Vec<Pos2> = (0..N)
            .map(|i| {
                let th = i as f32 / N as f32 * tau;
                let m = surf(t, r, th);
                iso(m[0], m[1], m[2])
            })
            .collect();
        faces.push((depth(c3), Face::Disc(ctr, rim, face_col(dot))));
        if connecteur {
            // embout creux : alésage sombre (légèrement plus proche pour
            // passer par-dessus le disque de la calotte au tri en profondeur)
            let ctr_b = ctr;
            let rim_b: Vec<Pos2> = (0..N)
                .map(|i| {
                    let th = i as f32 / N as f32 * tau;
                    let m = surf(t, PIN_BORE_R, th);
                    iso(m[0], m[1], m[2])
                })
                .collect();
            faces.push((
                depth(c3) + 0.01,
                Face::Disc(ctr_b, rim_b, shade(color, -70)),
            ));
        }
    }
    faces.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    for (_, f) in &faces {
        match f {
            Face::Quad(q, col) => fill_quad(painter, *q, *col),
            Face::Disc(ctr, rim, col) => fill_star(painter, *ctr, rim, *col),
        }
    }
}

/// Vue de dessus d'une crémaillière (Kind::Rack) : barre + dents
/// traversantes (bandes sombres au pas de 0,4 stud le long du grand axe).
/// (ox, oy) = coin haut-gauche de l'emprise en pixels, cell = pixels par
/// stud, (center, ang) = rotation du plateau.
#[allow(clippy::too_many_arguments)]
fn draw_rack_2d(
    painter: &egui::Painter,
    ox: f32,
    oy: f32,
    w: i32,
    h: i32,
    cell: f32,
    color: Color32,
    center: Pos2,
    ang: f32,
    prot: i32,
) {
    let rot = |p: Pos2| rotate_pt(p, center, ang);
    let flip = matches!(norm_rot(prot), 180 | 270);
    painter.add(egui::Shape::convex_polygon(
        piece_corners(ox, oy, w, h, cell, center, ang),
        color,
        Stroke::new(1.0_f32, bl(BL_BLACK)),
    ));
    // dents : bandes traversantes sombres au pas de 0,4 stud
    let horizontal = w >= h;
    let len = if horizontal { w } else { h } as f32;
    let band = shade(color, -45);
    for y in rack_teeth(len) {
        let (y0, y1) = if flip {
            (len - y - RACK_TOOTH_T, len - y)
        } else {
            (y, y + RACK_TOOTH_T)
        };
        let (a, b) = if horizontal {
            (
                egui::pos2(ox + y0 * cell, oy),
                egui::pos2(ox + y1 * cell, oy + h as f32 * cell),
            )
        } else {
            (
                egui::pos2(ox, oy + y0 * cell),
                egui::pos2(ox + w as f32 * cell, oy + y1 * cell),
            )
        };
        let quad = [
            rot(a),
            rot(egui::pos2(b.x, a.y)),
            rot(b),
            rot(egui::pos2(a.x, b.y)),
        ];
        painter.add(egui::Shape::convex_polygon(quad.to_vec(), band, Stroke::NONE));
    }
}

/// Vue de dessus d'une tige Technic (Kind::Axle : axe, connecteur, bague) :
/// profil en croix (+) vu du dessus — trois bandes longitudinales (aileron
/// central surélevé plus clair, ailerons latéraux plus sombres), arêtes et
/// extrémités marquées, butée d'arrêt le cas échéant.
/// (ox, oy) = coin haut-gauche de l'emprise en pixels (avant rotation
/// plateau), cell = pixels par stud, (center, ang) = rotation du plateau.
#[allow(clippy::too_many_arguments)]
fn draw_axle_2d(
    painter: &egui::Painter,
    ox: f32,
    oy: f32,
    w: i32,
    h: i32,
    cell: f32,
    diam: f32,
    stop: bool,
    color: Color32,
    center: Pos2,
    ang: f32,
    prot: i32,
) {
    let rot = |p: Pos2| rotate_pt(p, center, ang);
    let flip = matches!(norm_rot(prot), 180 | 270);
    let dark = shade(color, -70);
    let la = (diam / 2.0).max(1.0 / cell); // demi-envergure (min 1 px à l'écran)
    let wa = la * 0.38; // demi-épaisseur d'un aileron
    let horizontal = w >= h;
    let cx = ox + w as f32 * cell / 2.0;
    let cy = oy + h as f32 * cell / 2.0;
    // axe de la tige (t0..t1) et centre perpendiculaire (cp)
    let (t0, t1, cp) = if horizontal {
        (ox, ox + w as f32 * cell, cy)
    } else {
        (oy, oy + h as f32 * cell, cx)
    };
    // bande longitudinale entre u0 et u1 (studs relatifs à cp)
    let band = |u0: f32, u1: f32, col: Color32| {
        let (mn, mx) = if horizontal {
            (egui::pos2(t0, cp + u0 * cell), egui::pos2(t1, cp + u1 * cell))
        } else {
            (egui::pos2(cp + u0 * cell, t0), egui::pos2(cp + u1 * cell, t1))
        };
        let quad = [
            rot(mn),
            rot(egui::pos2(mx.x, mn.y)),
            rot(mx),
            rot(egui::pos2(mn.x, mx.y)),
        ];
        fill_quad(painter, quad, col);
    };
    // trois bandes : ailerons latéraux (plus bas, plus sombres) + central (plus haut)
    band(-la, -wa, shade(color, -16));
    band(wa, la, shade(color, -16));
    band(-wa, wa, shade(color, 14));
    // arêtes longitudinales et extrémités
    let line = Stroke::new(1.0_f32, dark);
    for u in [-la, -wa, wa, la] {
        let (p0, p1) = if horizontal {
            (egui::pos2(t0, cp + u * cell), egui::pos2(t1, cp + u * cell))
        } else {
            (egui::pos2(cp + u * cell, t0), egui::pos2(cp + u * cell, t1))
        };
        painter.line_segment([rot(p0), rot(p1)], line);
    }
    for t in [t0, t1] {
        let (p0, p1) = if horizontal {
            (egui::pos2(t, cp - la * cell), egui::pos2(t, cp + la * cell))
        } else {
            (egui::pos2(cp - la * cell, t), egui::pos2(cp + la * cell, t))
        };
        painter.line_segment([rot(p0), rot(p1)], line);
    }
    // butée d'arrêt : bande perpendiculaire à la première extrémité
    if stop {
        let th = 0.16 * cell; // épaisseur de la butée le long de la tige
        let ts = if flip { t1 - th } else { t0 }; // 180/270 : butée à l'autre bout
        let (mn, mx) = if horizontal {
            (egui::pos2(ts, cp - 0.5 * cell), egui::pos2(ts + th, cp + 0.5 * cell))
        } else {
            (egui::pos2(cp - 0.5 * cell, ts), egui::pos2(cp + 0.5 * cell, ts + th))
        };
        let quad = [
            rot(mn),
            rot(egui::pos2(mx.x, mn.y)),
            rot(mx),
            rot(egui::pos2(mn.x, mx.y)),
        ];
        fill_quad(painter, quad, shade(color, -30));
        stroke_segments(painter, &quad, line);
    }
}

/// Rendu 3D (painter iso) d'un engrenage : flanc denté ombré, dessus denté,
/// trous d'allègement sombres, moyeu surélevé et croix d'axe.
fn draw_gear_3d(
    painter: &egui::Painter,
    p: &Placement,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
    smooth: bool,
) {
    let (w, _h, _kind) = piece_dims(&p.piece_type, p.rot);
    let n = w;
    let g = gear_geom(n);
    let color = hex_to_color32(color_hex(&p.color));
    let z0 = p.z0();
    let z1 = z0 + PLATE_HEIGHT;
    let hub_top = z1 + STUD_HEIGHT_LAYERS;
    let cx = p.x as f32 + n as f32 / 2.0;
    let cy = p.y as f32 + n as f32 / 2.0;
    let outline = if smooth {
        wheel_outline(&g)
    } else {
        gear_outline(&g)
    };
    let m = outline.len();
    let tau = std::f32::consts::TAU;
    let dark = Color32::from_rgb(30, 30, 30);

    // 1) flanc denté : quads des segments visibles, du plus loin au plus près
    let mut segs: Vec<(f32, usize)> = Vec::new();
    for i in 0..m {
        let (x0, y0) = outline[i];
        let (x1, y1) = outline[(i + 1) % m];
        let mx = (x0 + x1) / 2.0;
        let my = (y0 + y1) / 2.0;
        let norm = (mx * mx + my * my).sqrt().max(0.0001);
        let (nx, ny) = (mx / norm, my / norm);
        let rnx = nx * c - ny * s;
        let rny = nx * s + ny * c;
        let depth = rnx + rny;
        if depth > 0.0 {
            segs.push((depth, i));
        }
    }
    segs.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    for (depth, i) in segs {
        let (x0, y0) = outline[i];
        let (x1, y1) = outline[(i + 1) % m];
        let dot = depth / 1.4142;
        let seg_col = shade(color, (-25.0 + 15.0 * dot).round() as i32);
        let quad = [
            iso(cx + x0, cy + y0, z0),
            iso(cx + x1, cy + y1, z0),
            iso(cx + x1, cy + y1, z1),
            iso(cx + x0, cy + y0, z1),
        ];
        fill_quad(painter, quad, seg_col);
    }

    // 2) dessus denté (éventail explicite depuis le centre projeté)
    let rim: Vec<Pos2> = outline
        .iter()
        .map(|(lx, ly)| iso(cx + lx, cy + ly, z1))
        .collect();
    fill_star(painter, iso(cx, cy, z1), &rim, color);
    stroke_segments(painter, &rim, Stroke::new(1.0_f32, shade(color, -70)));

    // 3) trous d'allègement (disques sombres sur le dessus)
    let holes = if smooth {
        wheel_holes(n)
    } else {
        gear_lightening_holes(n)
    };
    for (dx, dy, r) in holes {
        let hrim: Vec<Pos2> = (0..16)
            .map(|i| {
                let t = i as f32 / 16.0 * tau;
                iso(cx + dx + r * t.cos(), cy + dy + r * t.sin(), z1 + 0.002)
            })
            .collect();
        fill_star(painter, iso(cx + dx, cy + dy, z1 + 0.002), &hrim, dark);
    }

    // 4) moyeu surélevé : flanc visible puis dessus
    let rh = g.r_hub;
    const NH: usize = 20;
    let mut hsegs: Vec<(f32, usize)> = Vec::new();
    for i in 0..NH {
        let tm = (i as f32 + 0.5) / NH as f32 * tau;
        let (nx, ny) = (tm.cos(), tm.sin());
        let rnx = nx * c - ny * s;
        let rny = nx * s + ny * c;
        let depth = rnx + rny;
        if depth > 0.0 {
            hsegs.push((depth, i));
        }
    }
    hsegs.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    for (depth, i) in hsegs {
        let t0 = i as f32 / NH as f32 * tau;
        let t1 = (i + 1) as f32 / NH as f32 * tau;
        let dot = depth / 1.4142;
        let seg_col = shade(color, (-25.0 + 15.0 * dot).round() as i32);
        let quad = [
            iso(cx + rh * t0.cos(), cy + rh * t0.sin(), z1),
            iso(cx + rh * t1.cos(), cy + rh * t1.sin(), z1),
            iso(cx + rh * t1.cos(), cy + rh * t1.sin(), hub_top),
            iso(cx + rh * t0.cos(), cy + rh * t0.sin(), hub_top),
        ];
        fill_quad(painter, quad, seg_col);
    }
    let hrim: Vec<Pos2> = (0..NH)
        .map(|i| {
            let t = i as f32 / NH as f32 * tau;
            iso(cx + rh * t.cos(), cy + rh * t.sin(), hub_top)
        })
        .collect();
    fill_star(painter, iso(cx, cy, hub_top), &hrim, shade(color, 20));

    // 5) croix d'axe sur le moyeu
    let cross = axle_cross(0.09, 0.30);
    let crim: Vec<Pos2> = cross
        .iter()
        .map(|(lx, ly)| iso(cx + lx, cy + ly, hub_top + 0.002))
        .collect();
    fill_star(painter, iso(cx, cy, hub_top + 0.002), &crim, dark);
}

/// Rendu 3D (painter iso) d'une crémaillière (Kind::Rack) : barre + rangée
/// de dents inclinées sur le dessus (pas 0,4 stud — module des engrenages,
/// s'engrène avec eux). Faces triées en profondeur comme draw_axle_3d.
#[allow(clippy::too_many_arguments)]
fn draw_rack_3d(
    painter: &egui::Painter,
    p: &Placement,
    wl: i32,
    hl: i32,
    z0: f32,
    z1: f32,
    color: Color32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
) {
    let wlf = wl as f32;
    let hlf = hl as f32;
    let map3 = |lx: f32, ly: f32, z: f32| -> [f32; 3] {
        let (bx, by) = slope_map(p.x, p.y, p.rot, wl, hl, lx, ly);
        [bx, by, z]
    };
    // normale locale → plateau (rotation pièce) puis caméra
    let view = |nx: f32, ny: f32, nz: f32| -> f32 {
        let (nx, ny) = rot_normal(p.rot, nx, ny);
        let rnx = nx * c - ny * s;
        let rny = nx * s + ny * c;
        rnx + rny + VIEW_Z * nz
    };
    let (vx, vy) = (c + s, c - s);
    let depth = |q: [f32; 3]| q[0] * vx + q[1] * vy + q[2] * VIEW_Z;
    let face_col = |dot: f32| shade(color, (-18.0 + 22.0 * dot / 1.4142).round() as i32);
    let mut faces: Vec<(f32, [Pos2; 4], Color32)> = Vec::new();
    {
        let mut add = |nx: f32, ny: f32, nz: f32, quad: [[f32; 3]; 4]| {
            let dot = view(nx, ny, nz);
            if dot <= 0.0 {
                return;
            }
            let pts = quad.map(|q| {
                let m = map3(q[0], q[1], q[2]);
                iso(m[0], m[1], m[2])
            });
            let d = quad.iter().map(|q| depth(map3(q[0], q[1], q[2]))).sum::<f32>() / 4.0;
            faces.push((d, pts, face_col(dot)));
        };
        // barre : dessus + 4 côtés (dessous jamais visible)
        add(0.0, 0.0, 1.0, [[0.0, 0.0, z1], [wlf, 0.0, z1], [wlf, hlf, z1], [0.0, hlf, z1]]);
        add(0.0, -1.0, 0.0, [[0.0, 0.0, z0], [wlf, 0.0, z0], [wlf, 0.0, z1], [0.0, 0.0, z1]]);
        add(0.0, 1.0, 0.0, [[0.0, hlf, z0], [wlf, hlf, z0], [wlf, hlf, z1], [0.0, hlf, z1]]);
        add(-1.0, 0.0, 0.0, [[0.0, 0.0, z0], [0.0, hlf, z0], [0.0, hlf, z1], [0.0, 0.0, z1]]);
        add(1.0, 0.0, 0.0, [[wlf, 0.0, z0], [wlf, hlf, z0], [wlf, hlf, z1], [wlf, 0.0, z1]]);
        // dents : prisme au profil paraléllogramme incliné vers +y
        let (t, h, lean) = (RACK_TOOTH_T, RACK_TOOTH_H, RACK_TOOTH_LEAN);
        let nl = (h * h + lean * lean).sqrt();
        let (nfy, nfz) = (-h / nl, lean / nl); // normale face avant (vers −y, inclinée haut)
        let (nby, nbz) = (h / nl, -lean / nl); // normale face arrière (vers +y, inclinée bas)
        for y in rack_teeth(hlf) {
            let (ya, yb) = (y, y + t); // bases avant/arrière
            let (yc, yd) = (y + lean, y + t + lean); // sommets avant/arrière
            let (zt, zb) = (z1 + h, z1);
            // face avant inclinée
            add(0.0, nfy, nfz, [[0.0, ya, zb], [wlf, ya, zb], [wlf, yc, zt], [0.0, yc, zt]]);
            // face arrière inclinée
            add(0.0, nby, nbz, [[0.0, yb, zb], [wlf, yb, zb], [wlf, yd, zt], [0.0, yd, zt]]);
            // dessus de la dent
            add(0.0, 0.0, 1.0, [[0.0, yc, zt], [wlf, yc, zt], [wlf, yd, zt], [0.0, yd, zt]]);
            // joues d'extrémité (±x)
            add(-1.0, 0.0, 0.0, [[0.0, ya, zb], [0.0, yb, zb], [0.0, yd, zt], [0.0, yc, zt]]);
            add(1.0, 0.0, 0.0, [[wlf, ya, zb], [wlf, yb, zb], [wlf, yd, zt], [wlf, yc, zt]]);
        }
    }
    faces.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    for (_, q, col) in &faces {
        fill_quad(painter, *q, *col);
    }
}

/// Rendu 3D (painter iso) d'une tige Technic (Kind::Axle) : profil en croix
/// (+) extrudé sur toute la longueur — les ailerons sont visibles tout le
/// long comme sur un vrai axe Technic. Les faces visibles sont triées en
/// profondeur (le profil en croix n'est pas convexe : elles peuvent se
/// chevaucher à l'écran). Butée d'arrêt le cas échéant.
fn draw_axle_3d(
    painter: &egui::Painter,
    p: &Placement,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
) {
    let (w, h, _) = piece_dims(&p.piece_type, p.rot);
    let (diam, stop) = axle_spec(&p.piece_type);
    let color = hex_to_color32(color_hex(&p.color));
    let z0 = p.z0();
    let x = p.x as f32;
    let y = p.y as f32;
    let horizontal = w >= h;
    let la = diam / 2.0; // demi-envergure des ailerons (studs, horizontal)
    let wa = la * 0.38; // demi-épaisseur d'un aileron
    // section physiquement carrée : composante verticale (couches) convertie
    // depuis les studs (1 couche = 1,2 stud)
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
    // produit scalaire normale · direction de vue (plateau tourné)
    let view = |nx: f32, ny: f32, nz: f32| -> f32 {
        let rnx = nx * c - ny * s;
        let rny = nx * s + ny * c;
        rnx + rny + VIEW_Z * nz
    };
    // direction de vue monde (vers la caméra) pour le tri en profondeur
    let (vx, vy) = (c + s, c - s);
    let depth = |pt: [f32; 3]| pt[0] * vx + pt[1] * vy + pt[2] * VIEW_Z;
    let face_col = |dot: f32| shade(color, (-18.0 + 22.0 * dot / 1.4142).round() as i32);
    enum Face {
        Quad([Pos2; 4], Color32),
        Cap(Pos2, Vec<Pos2>, Color32),
    }
    let mut faces: Vec<(f32, Face)> = Vec::new();
    // faces latérales : chaque arête du profil extrudée le long de la tige
    for i in 0..m {
        let (a0, b0) = cross[i];
        let (a1, b1) = cross[(i + 1) % m];
        let da = a1 - a0;
        let db = (b1 - b0) * zs; // arête mise à l'échelle verticale
        let len = (da * da + db * db).sqrt().max(1e-6);
        let (na, nb) = (db / len, -da / len); // normale sortante (profil CCW)
        let (nx, ny, nz) = if horizontal { (0.0, na, nb) } else { (na, 0.0, nb) };
        let dot = view(nx, ny, nz);
        if dot <= 0.0 {
            continue;
        }
        let pts = [
            map(a0, b0, t0),
            map(a1, b1, t0),
            map(a1, b1, t1),
            map(a0, b0, t1),
        ];
        let d = pts.iter().map(|q| depth(*q)).sum::<f32>() / 4.0;
        let quad = [
            iso(pts[0][0], pts[0][1], pts[0][2]),
            iso(pts[1][0], pts[1][1], pts[1][2]),
            iso(pts[2][0], pts[2][1], pts[2][2]),
            iso(pts[3][0], pts[3][1], pts[3][2]),
        ];
        faces.push((d, Face::Quad(quad, face_col(dot))));
    }
    // faces d'extrémité : éventail du profil en croix (étoilé vu du centre)
    for (t, nt) in [(t0, -1.0f32), (t1, 1.0f32)] {
        let (nx, ny, nz) = if horizontal { (nt, 0.0, 0.0) } else { (0.0, nt, 0.0) };
        let dot = view(nx, ny, nz);
        if dot <= 0.0 {
            continue;
        }
        let cc = map(0.0, 0.0, t);
        let rim: Vec<Pos2> = cross
            .iter()
            .map(|(a, b)| {
                let q = map(*a, *b, t);
                iso(q[0], q[1], q[2])
            })
            .collect();
        faces.push((
            depth(cc),
            Face::Cap(iso(cc[0], cc[1], cc[2]), rim, face_col(dot)),
        ));
    }
    // tri loin -> proche puis dessin
    faces.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    for (_, f) in &faces {
        match f {
            Face::Quad(q, col) => fill_quad(painter, *q, *col),
            Face::Cap(ctr, rim, col) => fill_star(painter, *ctr, rim, *col),
        }
    }
    // butée d'arrêt : petit cylindre à l'extrémité +grande de la tige
    // (extrémité basse pour 180/270, cohérent avec rot_map)
    if stop {
        let dark = Color32::from_rgb(30, 30, 30);
        let te = if matches!(norm_rot(p.rot), 180 | 270) { t0 } else { t1 };
        let (sx, sy) = if horizontal { (te, cp) } else { (cp, te) };
        let r = 0.5_f32;
        let zt = z0 + 0.75;
        const NS: usize = 16;
        let tau = std::f32::consts::TAU;
        for i in 0..NS {
            let u0 = i as f32 / NS as f32 * tau;
            let u1 = (i + 1) as f32 / NS as f32 * tau;
            let tm = (u0 + u1) / 2.0;
            if view(tm.cos(), tm.sin(), 0.0) <= 0.0 {
                continue;
            }
            let dot = view(tm.cos(), tm.sin(), 0.0) / 1.4142;
            let quad = [
                iso(sx + r * u0.cos(), sy + r * u0.sin(), zt),
                iso(sx + r * u1.cos(), sy + r * u1.sin(), zt),
                iso(sx + r * u1.cos(), sy + r * u1.sin(), z0),
                iso(sx + r * u0.cos(), sy + r * u0.sin(), z0),
            ];
            fill_quad(painter, quad, shade(color, (-25.0 + 15.0 * dot).round() as i32));
        }
        let top: Vec<Pos2> = (0..NS)
            .map(|i| {
                let t = i as f32 / NS as f32 * tau;
                iso(sx + r * t.cos(), sy + r * t.sin(), zt)
            })
            .collect();
        painter.add(egui::Shape::convex_polygon(
            top,
            shade(color, 10),
            Stroke::new(1.0_f32, dark),
        ));
    }
}

/// Points d'une ellipse (polygone convexe) pour les vues de face.
fn ellipse_pts(c: Pos2, rx: f32, ry: f32, n: usize) -> Vec<Pos2> {
    (0..n)
        .map(|i| {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            egui::pos2(c.x + rx * a.cos(), c.y + ry * a.sin())
        })
        .collect()
}

/// Vue de face vectorielle d'une pièce (vignette du stock, équivalent SVG :
/// dessin vectoriel net à toutes les tailles, sans fichier image).
/// Proportions réelles : pas P = 8 mm, brique 9,6 mm (1,2 P), plaque 3,2 mm
/// (0,4 P), tenon ⌀ 4,8 mm (0,6 P), trou Technic ⌀ 4,8 mm.
/// Pièces rectangulaires vues par leur grande face (longueur horizontale,
/// rangée de tenons avant, trous Technic entre les tenons), rondes en
/// cylindre (ellipse du dessus + tenon central), pentes de profil.
fn draw_piece_front(painter: &egui::Painter, rect: egui::Rect, piece_type: &str, color_name: &str) {
    const STUD_D: f32 = 0.6; // diamètre tenon (en pas)
    const STUD_H: f32 = 0.225; // hauteur du tenon vue de face : 1,8 mm / 8 mm
    const BRICK_H: f32 = 1.2;
    const PLATE_H: f32 = 0.4;
    const HOLE_D: f32 = 0.6;
    const MAX_S: f32 = 34.0; // échelle max (px par pas) : taille cohérente entre cartes
    let col = bl(color_hex(color_name));
    let edge = shade(col, -70);
    let zero = egui::CornerRadius::ZERO;
    let Some(def) = piece_def(piece_type) else {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "?",
            egui::FontId::proportional(22.0),
            bl(BL_RED),
        );
        return;
    };
    let body_h = match def.kind {
        // pentes : hauteur paramétrée par le suffixe « h<N> » du nom
        // (BRICK_H = hauteur d'1 brique en studs)
        Kind::Slope | Kind::SlopeInv => piece_height_of(piece_type) * BRICK_H,
        Kind::Plate | Kind::RoundPlate => PLATE_H,
        Kind::PlateHole => PLATE_H,
        Kind::ArchTall => 2.0 * BRICK_H,
        Kind::Door => 6.0 * BRICK_H,
        Kind::Fence => piece_height_of(piece_type) * BRICK_H,
        Kind::Winch => 2.0 * BRICK_H,
        _ => BRICK_H,
    };
    let l = def.w.max(def.h) as f32; // longueur de la face visible (en pas)
    let round = matches!(def.kind, Kind::Round | Kind::RoundPlate);
    // le phare n'a pas de tenon (trou traversant sur les faces ±y) ;
    // la clôture a des tenons sur sa lisse haute malgré son corps lisse
    let studs = (!def.smooth && def.kind != Kind::Headlight) || def.kind == Kind::Fence;
    // hauteur totale dessinée : corps + tenons (ou ellipse du cylindre)
    let extra = if round {
        0.18 + if studs { STUD_H } else { 0.0 }
    } else if def.kind == Kind::Rack {
        RACK_TOOTH_H * 1.2 // hauteur des dents : couches → pas (1 couche = 1,2 pas)
    } else if studs {
        STUD_H
    } else {
        0.0
    };
    let total_h = body_h + extra;
    let s = ((rect.width() - 16.0) / l)
        .min((rect.height() - 16.0) / total_h)
        .min(MAX_S)
        .max(4.0);
    let x0 = rect.center().x - l * s / 2.0;
    let y_bottom = rect.center().y + total_h * s / 2.0;
    let y_top = y_bottom - body_h * s;
    let edge_stroke = Stroke::new(1.0_f32, edge);

    if def.kind == Kind::Gear {
        // face de l'engrenage (comme l'illustration 2.1) : contour denté,
        // moyeu, croix d'axe et trous d'allègement
        let n = def.w;
        let g = gear_geom(n);
        let sc = ((rect.width() - 16.0) / (2.0 * g.r_tip))
            .min((rect.height() - 16.0) / (2.0 * g.r_tip))
            .min(MAX_S)
            .max(4.0);
        let ccx = rect.center().x;
        let ccy = rect.center().y;
        let p_at = |lx: f32, ly: f32| egui::pos2(ccx + lx * sc, ccy + ly * sc);
        let dark = Color32::from_rgb(30, 30, 30);
        // contour denté (ou circulaire pour une roue lisse)
        let outline = if def.smooth {
            wheel_outline(&g)
        } else {
            gear_outline(&g)
        };
        let rim: Vec<Pos2> = outline.iter().map(|(lx, ly)| p_at(*lx, *ly)).collect();
        fill_star(painter, p_at(0.0, 0.0), &rim, col);
        stroke_segments(painter, &rim, edge_stroke);
        // trous d'allègement
        let holes = if def.smooth {
            wheel_holes(n)
        } else {
            gear_lightening_holes(n)
        };
        for (dx, dy, r) in holes {
            let c = p_at(dx, dy);
            painter.circle_filled(c, r * sc, shade(col, -170));
            painter.circle_filled(egui::pos2(c.x, c.y + r * sc * 0.15), r * sc * 0.75, shade(col, -110));
        }
        // moyeu central
        painter.add(egui::Shape::convex_polygon(
            ellipse_pts(p_at(0.0, 0.0), g.r_hub * sc, g.r_hub * sc, 24),
            shade(col, 25),
            edge_stroke,
        ));
        // croix d'axe
        let cross = axle_cross(0.09, 0.30);
        let crim: Vec<Pos2> = cross.iter().map(|(lx, ly)| p_at(*lx, *ly)).collect();
        fill_star(painter, p_at(0.0, 0.0), &crim, dark);
        return;
    }

    if def.kind == Kind::Pin && is_axle_pin(piece_type) {
        // pin axe 3749 vu de côté : moitié axe cruciforme (bande + arêtes),
        // collerette centrale, tige lisse, trou borgne en pointillés
        let len = l; // longueur = grand côté (en pas)
        let half = len / 2.0;
        let ct = PIN_AXLE_COLLAR_T.min(half * 0.5);
        let sc = ((rect.width() - 16.0) / len)
            .min((rect.height() - 16.0) / (2.0 * PIN_HEAD_R))
            .min(MAX_S)
            .max(4.0);
        let cx0 = rect.center().x - len * sc / 2.0;
        let cy = rect.center().y;
        let band = |t0: f32, t1: f32, r: f32, col: Color32| {
            let quad = vec![
                egui::pos2(cx0 + t0 * sc, cy - r * sc),
                egui::pos2(cx0 + t1 * sc, cy - r * sc),
                egui::pos2(cx0 + t1 * sc, cy + r * sc),
                egui::pos2(cx0 + t0 * sc, cy + r * sc),
            ];
            painter.add(egui::Shape::convex_polygon(quad, col, Stroke::NONE));
        };
        band(0.0, half, PIN_AXLE_LA, col);
        band(half, half + ct, PIN_HEAD_R, shade(col, 14));
        band(half + ct, len, PIN_AXLE_SHAFT_R, col);
        // contour supérieur/inférieur et arêtes de la croix
        for r in [PIN_AXLE_LA, PIN_HEAD_R, PIN_AXLE_SHAFT_R] {
            let (t0, t1) = if r == PIN_HEAD_R {
                (half, half + ct)
            } else if r == PIN_AXLE_LA {
                (0.0, half)
            } else {
                (half + ct, len)
            };
            for sgn in [-1.0, 1.0] {
                painter.line_segment(
                    [
                        egui::pos2(cx0 + t0 * sc, cy + sgn * r * sc),
                        egui::pos2(cx0 + t1 * sc, cy + sgn * r * sc),
                    ],
                    edge_stroke,
                );
            }
        }
        for du in [-PIN_AXLE_WA, PIN_AXLE_WA] {
            painter.line_segment(
                [
                    egui::pos2(cx0, cy + du * sc),
                    egui::pos2(cx0 + half * sc, cy + du * sc),
                ],
                edge_stroke,
            );
        }
        // bouts verticaux
        for (t, r) in [(0.0, PIN_AXLE_LA), (half, PIN_HEAD_R), (half + ct, PIN_AXLE_SHAFT_R), (len, PIN_AXLE_SHAFT_R)] {
            painter.line_segment(
                [
                    egui::pos2(cx0 + t * sc, cy - r * sc),
                    egui::pos2(cx0 + t * sc, cy + r * sc),
                ],
                edge_stroke,
            );
        }
        // trou borgne caché : pointillés à ± rayon sur la tige
        let pointille = Stroke::new(1.0_f32, shade(col, -70));
        for du in [-PIN_AXLE_BORE_R, PIN_AXLE_BORE_R] {
            ligne_pointillee(
                painter,
                egui::pos2(cx0 + (half + ct) * sc, cy + du * sc),
                egui::pos2(cx0 + len * sc, cy + du * sc),
                pointille,
            );
        }
        return;
    }

    if def.kind == Kind::Pin {
        // pin vu de côté : silhouette du profil (tête, tige, épaulement, bout
        // ; connecteur : collerette centrale et lèvres aux deux embouts)
        let len = l; // longueur = grand côté (en pas)
        let prof = pin_profile_of(piece_type, len);
        let sc = ((rect.width() - 16.0) / len)
            .min((rect.height() - 16.0) / (2.0 * PIN_HEAD_R))
            .min(MAX_S)
            .max(4.0);
        let cx0 = rect.center().x - len * sc / 2.0;
        let cy = rect.center().y;
        for win in prof.windows(2) {
            let (t1, r1) = win[0];
            let (t2, r2) = win[1];
            let quad = vec![
                egui::pos2(cx0 + t1 * sc, cy - r1 * sc),
                egui::pos2(cx0 + t2 * sc, cy - r2 * sc),
                egui::pos2(cx0 + t2 * sc, cy + r2 * sc),
                egui::pos2(cx0 + t1 * sc, cy + r1 * sc),
            ];
            painter.add(egui::Shape::convex_polygon(quad, col, Stroke::NONE));
        }
        // contour : arêtes supérieure et inférieure du profil
        let top: Vec<Pos2> = prof
            .iter()
            .map(|(t, r)| egui::pos2(cx0 + t * sc, cy - r * sc))
            .collect();
        let bot: Vec<Pos2> = prof
            .iter()
            .map(|(t, r)| egui::pos2(cx0 + t * sc, cy + r * sc))
            .collect();
        stroke_segments(painter, &top, edge_stroke);
        stroke_segments(painter, &bot, edge_stroke);
        return;
    }

    if def.kind == Kind::Rack {
        // crémaillière vue de face : barre + dents inclinées sur le bord supérieur
        let body =
            egui::Rect::from_min_max(egui::pos2(x0, y_top), egui::pos2(x0 + l * s, y_bottom));
        painter.rect_filled(body, zero, col);
        painter.rect_stroke(body, zero, edge_stroke, egui::StrokeKind::Middle);
        let (t, h, lean) = (RACK_TOOTH_T, RACK_TOOTH_H * 1.2, RACK_TOOTH_LEAN); // h converti en pas
        for y in rack_teeth(l) {
            let quad = vec![
                egui::pos2(x0 + y * s, y_top),
                egui::pos2(x0 + (y + t) * s, y_top),
                egui::pos2(x0 + (y + t + lean) * s, y_top - h * s),
                egui::pos2(x0 + (y + lean) * s, y_top - h * s),
            ];
            painter.add(egui::Shape::convex_polygon(quad, shade(col, 12), edge_stroke));
        }
        return;
    }

    if is_plaque_jumper(piece_type) {
        // plaque jumper 15573 vue de face (grande face, 2 tenons de long) :
        // corps de plaque, un tenon central creux, rainure cachée en
        // pointillés (plafond à 1/6 de brique = 0,2 stud)
        let v_top = PLATE_HEIGHT * LAYER_IN_STUDS; // 0,4 stud
        let v_trou = PJ_RAINURE_PROF * LAYER_IN_STUDS; // 0,2 stud
        let sc = ((rect.width() - 16.0) / 2.4)
            .min((rect.height() - 16.0) / 0.9)
            .min(MAX_S)
            .max(4.0);
        let ccx = rect.center().x;
        let y_base = rect.center().y + 0.31 * sc;
        let p_at = |u: f32, v: f32| egui::pos2(ccx + u * sc, y_base - v * sc);
        // corps
        let r = egui::Rect::from_min_max(p_at(-1.0, v_top), p_at(1.0, 0.0));
        painter.rect_filled(r, zero, col);
        painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
        // tenon central creux : couronne + trou sombre
        let rt = egui::Rect::from_min_max(
            p_at(-STUD_RADIUS_STUDS, v_top + 0.225),
            p_at(STUD_RADIUS_STUDS, v_top),
        );
        painter.rect_filled(rt, zero, shade(col, 14));
        painter.rect_stroke(rt, zero, edge_stroke, egui::StrokeKind::Middle);
        let rt_int = egui::Rect::from_min_max(
            p_at(-PJ_TROU_R, v_top + 0.225),
            p_at(PJ_TROU_R, v_top + 0.05),
        );
        painter.rect_filled(rt_int, zero, Color32::from_rgb(30, 30, 30));
        // rainure cachée : pointillés (parois à u=±0,8, plafond à v=0,2)
        let pointille = Stroke::new(1.0_f32, Color32::from_black_alpha(120));
        for u in [-0.8, 0.8] {
            ligne_pointillee(painter, p_at(u, 0.0), p_at(u, v_trou), pointille);
        }
        ligne_pointillee(painter, p_at(-0.8, v_trou), p_at(0.8, v_trou), pointille);
        return;
    }

    if is_plaque_clip(piece_type) {
        // plaque clip 4085b vue de face (rot 0, clip vers l'observateur) :
        // corps 1 tenon de large, fourche du clip en avant (pleine
        // hauteur de plaque), ouverture de la fente, tenon central
        let v_top = PLATE_HEIGHT * LAYER_IN_STUDS; // 0,4 stud
        let sc = ((rect.width() - 16.0) / 1.4)
            .min((rect.height() - 16.0) / 0.9)
            .min(MAX_S)
            .max(4.0);
        let ccx = rect.center().x;
        let y_base = rect.center().y + 0.31 * sc;
        let p_at = |u: f32, v: f32| egui::pos2(ccx + u * sc, y_base - v * sc);
        // corps
        let r = egui::Rect::from_min_max(p_at(-0.5, v_top), p_at(0.5, 0.0));
        painter.rect_filled(r, zero, col);
        painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
        // fourche du clip en avant (un peu plus claire)
        let rf =
            egui::Rect::from_min_max(p_at(-PC_FOURCH_DEMI, v_top), p_at(PC_FOURCH_DEMI, 0.0));
        painter.rect_filled(rf, zero, shade(col, 14));
        painter.rect_stroke(rf, zero, edge_stroke, egui::StrokeKind::Middle);
        // ouverture de la fente (parois visibles de face)
        for u in [-PC_OUVERT_DEMI, PC_OUVERT_DEMI] {
            painter.line_segment([p_at(u, 0.0), p_at(u, v_top)], edge_stroke);
        }
        // tenon central sur le dessus
        let rt = egui::Rect::from_min_max(
            p_at(-STUD_RADIUS_STUDS, v_top + 0.225),
            p_at(STUD_RADIUS_STUDS, v_top),
        );
        painter.rect_filled(rt, zero, shade(col, 14));
        painter.rect_stroke(rt, zero, edge_stroke, egui::StrokeKind::Middle);
        return;
    }

    if is_plaque_bisautee(piece_type) {
        // plaque biseautée 2450 vue de face (rot 0) : silhouette 3 tenons
        // de large — face avant (x∈[0,1]) puis face de coupe 45° (x∈[1,3])
        // plus sombre — et 3 tenons projetés sur le dessus
        let v_top = PLATE_HEIGHT * LAYER_IN_STUDS; // 0,4 stud
        let sc = ((rect.width() - 16.0) / 3.4)
            .min((rect.height() - 16.0) / 1.0)
            .min(MAX_S)
            .max(4.0);
        let ccx = rect.center().x;
        let y_base = rect.center().y + 0.31 * sc;
        let p_at = |u: f32, v: f32| egui::pos2(ccx + u * sc, y_base - v * sc);
        for (u0, u1, fill) in [(-1.5, -0.5, col), (-0.5, 1.5, shade(col, -14))] {
            let r = egui::Rect::from_min_max(p_at(u0, v_top), p_at(u1, 0.0));
            painter.rect_filled(r, zero, fill);
            painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
        }
        for uc in [-1.0, 0.0, 1.0] {
            let r = egui::Rect::from_min_max(
                p_at(uc - STUD_RADIUS_STUDS, v_top + 0.225),
                p_at(uc + STUD_RADIUS_STUDS, v_top),
            );
            painter.rect_filled(r, zero, shade(col, 14));
            painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
        }
        return;
    }

    if is_pente_double(piece_type) {
        // pente double 3300 vue de face : pignon (dalle + triangle jusqu'au
        // faîtage) — unités en studs comme le reste de la carte
        let v_dalle = PENTE_DOUBLE_DALLE * LAYER_IN_STUDS;
        let v_faite = PENTE_DOUBLE_H * LAYER_IN_STUDS;
        let sc = ((rect.width() - 16.0) / 2.2)
            .min((rect.height() - 16.0) / (v_faite + 0.2))
            .min(MAX_S)
            .max(4.0);
        let ccx = rect.center().x;
        let y_base = rect.center().y + v_faite * 0.5 * sc;
        let p_at = |u: f32, v: f32| egui::pos2(ccx + u * sc, y_base - v * sc);
        // dalle pleine largeur
        let r = egui::Rect::from_min_max(p_at(-1.0, v_dalle), p_at(1.0, 0.0));
        painter.rect_filled(r, zero, col);
        painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
        // pignon triangulaire (versants vus de bout)
        painter.add(egui::Shape::convex_polygon(
            vec![
                p_at(-1.0, v_dalle),
                p_at(1.0, v_dalle),
                p_at(0.0, v_faite),
            ],
            shade(col, -10),
            edge_stroke,
        ));
        // ligne d'égout entre dalle et pignon
        painter.line_segment(
            [p_at(-1.0, v_dalle), p_at(1.0, v_dalle)],
            Stroke::new(1.0_f32, bl(BL_BLACK)),
        );
        return;
    }

    if is_connecteur_3651(piece_type) {
        // connecteur 3651 vu de face : manchon de face (collerette + croix
        // du trou d'axe), corps et tenons derrière
        let sc = ((rect.width() - 16.0) / 1.1)
            .min((rect.height() - 16.0) / 1.45)
            .min(MAX_S)
            .max(4.0);
        let ccx = rect.center().x;
        let ccy = rect.center().y;
        let p_at = |u: f32, v: f32| egui::pos2(ccx + u * sc, ccy - v * sc);
        let boxf = |u0: f32, u1: f32, v0: f32, v1: f32, fill: Color32| {
            let r = egui::Rect::from_min_max(p_at(u0, v1), p_at(u1, v0));
            painter.rect_filled(r, zero, fill);
            painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
        };
        // corps + tenons dessus / dessous
        boxf(-0.5, 0.5, -0.5, 0.5, col);
        boxf(-0.3, 0.3, 0.5, 0.725, shade(col, 14));
        boxf(-0.3, 0.3, -0.725, -0.5, shade(col, 14));
        // barillet puis manchon de face
        painter.circle(p_at(0.0, 0.0), 0.5 * sc, shade(col, -8), edge_stroke);
        painter.circle(p_at(0.0, 0.0), 0.45 * sc, shade(col, -16), edge_stroke);
        painter.circle(p_at(0.0, 0.0), 0.3 * sc, col, edge_stroke);
        // croix du trou d'axe
        let cross = axle_cross(C3651_CROIX_WA, C3651_CROIX_LA);
        let rim: Vec<Pos2> = cross.iter().map(|(px, py)| p_at(*px, *py)).collect();
        fill_star(painter, p_at(0.0, 0.0), &rim, Color32::from_rgb(30, 30, 30));
        for w in rim.windows(2) {
            painter.line_segment([w[0], w[1]], edge_stroke);
        }
        painter.line_segment([rim[rim.len() - 1], rim[0]], edge_stroke);
        // trou à pin caché (perpendiculaire) : pointillés
        for dv in [-C3651_PIN_R, C3651_PIN_R] {
            ligne_pointillee(painter, p_at(-0.5, dv), p_at(0.5, dv), edge_stroke);
        }
        return;
    }
    if is_bague_collerettes(piece_type) {
        // bague à collerettes 3713 vue de face : profil étagé (collerettes
        // ⌀ 0,9 aux bouts, chanfreins, corps ⌀ 0,7) + trou traversant
        // caché en pointillés (⌀ 0,6)
        let r_max = 0.45f32;
        let cy = (y_top + y_bottom) / 2.0;
        let x_end = x0 + l * s;
        let u_of = |f: f32| x0 + (x_end - x0) * f;
        let v_of = |r: f32| cy - r * s;
        let bandes: [(f32, f32, f32, f32, Color32); 5] = [
            (0.00, 0.15, r_max, r_max, col),
            (0.15, 0.20, r_max, 0.35, shade(col, -16)),
            (0.20, 0.80, 0.35, 0.35, shade(col, -8)),
            (0.80, 0.85, 0.35, r_max, shade(col, -16)),
            (0.85, 1.00, r_max, r_max, col),
        ];
        for (f0, f1, r0, r1, bcol) in bandes {
            let quad = vec![
                egui::pos2(u_of(f0), v_of(-r0)),
                egui::pos2(u_of(f1), v_of(-r1)),
                egui::pos2(u_of(f1), v_of(r1)),
                egui::pos2(u_of(f0), v_of(r0)),
            ];
            painter.add(egui::Shape::convex_polygon(quad, bcol, Stroke::NONE));
        }
        let haut: Vec<Pos2> = BC_PROFIL
            .iter()
            .map(|&(f, r)| egui::pos2(u_of(f), v_of(r)))
            .collect();
        let bas: Vec<Pos2> = BC_PROFIL
            .iter()
            .map(|&(f, r)| egui::pos2(u_of(f), v_of(-r)))
            .collect();
        painter.add(egui::Shape::line(haut, edge_stroke));
        painter.add(egui::Shape::line(bas, edge_stroke));
        for u in [x0, x_end] {
            painter.line_segment(
                [egui::pos2(u, v_of(-r_max)), egui::pos2(u, v_of(r_max))],
                edge_stroke,
            );
        }
        let pointille = Stroke::new(1.0_f32, Color32::from_black_alpha(120));
        for r in [-BC_TROU_R, BC_TROU_R] {
            ligne_pointillee(
                painter,
                egui::pos2(x0, v_of(r)),
                egui::pos2(x_end, v_of(r)),
                pointille,
            );
        }
        return;
    }

    if def.kind == Kind::Axle {
        // tige vue de face : profil en croix (+) — trois bandes longitudinales
        // (aileron horizontal face à nous, aileron vertical vu de côté en haut
        // et en bas, plus sombres), butée d'arrêt le cas échéant
        let (diam, stop) = axle_spec(piece_type);
        let la = (diam / 2.0).max(2.0 / s); // demi-envergure (min 2 px à l'écran)
        let wa = la * 0.38;
        let cy = (y_top + y_bottom) / 2.0;
        let x_end = x0 + l * s;
        let band = |zlo: f32, zhi: f32, bcol: Color32| {
            let r = egui::Rect::from_min_max(
                egui::pos2(x0, cy - zhi * s),
                egui::pos2(x_end, cy - zlo * s),
            );
            painter.rect_filled(r, zero, bcol);
            painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
        };
        band(wa, la, shade(col, -14)); // dessus de l'aileron vertical
        band(-la, -wa, shade(col, -32)); // dessous (ombre)
        band(-wa, wa, col); // aileron horizontal, face à nous
        if stop {
            let c = egui::pos2(x0 + la * s, cy);
            painter.circle_filled(c, 0.5 * s, shade(col, -25));
            painter.circle_stroke(c, 0.5 * s, edge_stroke);
        }
        return;
    }

    if def.kind == Kind::SlopeInv {
        // profil de pente inversée : dessus plein (tenons sur toute la
        // longueur), dessous réduit à l'arrière, rampe en sous-face montant
        // vers l'avant, petit talon en haut de l'avant
        let high = body_h;
        let lip = high / 6.0;
        let t = 1.0_f32.min(l);
        let pts = vec![
            egui::pos2(x0, y_bottom),
            egui::pos2(x0 + t * s, y_bottom),
            egui::pos2(x0 + l * s, y_bottom - (high - lip) * s),
            egui::pos2(x0 + l * s, y_top),
            egui::pos2(x0, y_top),
        ];
        painter.add(egui::Shape::convex_polygon(pts, col, edge_stroke));
        if studs {
            let n = l.round().max(1.0) as usize;
            for i in 0..n {
                let cx = x0 + (i as f32 + 0.5) / n as f32 * l * s;
                let r = egui::Rect::from_min_size(
                    egui::pos2(cx - STUD_D * s / 2.0, y_top - STUD_H * s),
                    egui::vec2(STUD_D * s, STUD_H * s + 1.0),
                );
                painter.rect_filled(r, zero, shade(col, 35));
                painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
                if (i as f32 + 0.5) / n as f32 * l >= t {
                    // tenon avant en anneau : la découpe du dessous passe dessous
                    let inner = egui::Rect::from_center_size(
                        egui::pos2(cx, y_top - STUD_H * s / 2.0),
                        egui::vec2(STUD_D * s * 0.5, STUD_H * s * 0.6),
                    );
                    painter.rect_filled(inner, zero, Color32::from_rgb(30, 30, 30));
                }
            }
        }
        return;
    }

    if def.kind == Kind::Slope {
        // profil de pente : face haute à gauche, rampe 26,565° vers la droite ;
        // mis à l'échelle verticale pour la hauteur paramétrée (k = 1 : inchangé)
        let k = body_h / BRICK_H;
        let high = body_h;
        let low = PLATE_H * k;
        let run = 2.0 * (high - low); // tan 26,565° = 1/2
        let flat = (l - run).max(0.5);
        let pts = vec![
            egui::pos2(x0, y_bottom),
            egui::pos2(x0 + l * s, y_bottom),
            egui::pos2(x0 + l * s, y_bottom - low * s),
            egui::pos2(x0 + flat * s, y_bottom - high * s),
            egui::pos2(x0, y_bottom - high * s),
        ];
        painter.add(egui::Shape::convex_polygon(pts, col, edge_stroke));
        if studs {
            let n = (flat.round() as usize).max(1);
            for i in 0..n {
                let fx = ((i as f32 + 0.5) / n as f32) * flat * s;
                let cx = x0 + fx;
                let r = egui::Rect::from_min_size(
                    egui::pos2(cx - STUD_D * s / 2.0, y_bottom - (high + STUD_H) * s),
                    egui::vec2(STUD_D * s, STUD_H * s + 1.0),
                );
                painter.rect_filled(r, zero, shade(col, 35));
                painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
            }
        }
        return;
    }

    if def.kind == Kind::HingeMale || def.kind == Kind::HingeFemale {
        // charnière vue de face — géométrie réelle 3830/3831 : barillet
        // planté AU COIN qui dépasse du 1x2. Mâle : à gauche (coin local
        // (0,0)), disque large r=0,41 sur le tiers haut + tige fine r=0,29
        // avec fente sur les deux tiers bas. Femelle : à droite (coin local
        // (0,h)), tube creux r=0,3..0,4 ouvert en haut.
        let body =
            egui::Rect::from_min_max(egui::pos2(x0, y_top), egui::pos2(x0 + l * s, y_bottom));
        painter.rect_filled(body, zero, col);
        painter.rect_stroke(body, zero, edge_stroke, egui::StrokeKind::Middle);
        if studs {
            for i in 0..2 {
                let cx = x0 + (i as f32 + 0.5) / 2.0 * l * s;
                let r = egui::Rect::from_min_size(
                    egui::pos2(cx - STUD_D * s / 2.0, y_top - STUD_H * s),
                    egui::vec2(STUD_D * s, STUD_H * s + 1.0),
                );
                painter.rect_filled(r, zero, shade(col, 35));
                painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
            }
        }
        let bh_px = y_bottom - y_top;
        if def.kind == Kind::HingeMale {
            let bcx = x0;
            let r_top = 0.41 * s;
            let r_pin = 0.29 * s;
            let y_third = y_top + bh_px / 3.0;
            let top = egui::Rect::from_min_max(
                egui::pos2(bcx - r_top, y_top),
                egui::pos2(bcx + r_top, y_third),
            );
            painter.rect_filled(top, zero, shade(col, -10));
            painter.rect_stroke(top, zero, edge_stroke, egui::StrokeKind::Middle);
            let pin = egui::Rect::from_min_max(
                egui::pos2(bcx - r_pin, y_third),
                egui::pos2(bcx + r_pin, y_bottom),
            );
            painter.rect_filled(pin, zero, shade(col, -25));
            painter.rect_stroke(pin, zero, edge_stroke, egui::StrokeKind::Middle);
            // fente de clip
            painter.line_segment(
                [
                    egui::pos2(bcx, y_third + 0.08 * bh_px),
                    egui::pos2(bcx, y_bottom - 0.06 * bh_px),
                ],
                Stroke::new(1.5_f32, Color32::from_rgb(30, 30, 30)),
            );
        } else {
            let tcx = x0 + l * s;
            let ro = 0.4 * s;
            let ri = 0.3 * s;
            let rim_y = y_top + 0.08 * bh_px;
            let tube = egui::Rect::from_min_max(
                egui::pos2(tcx - ro, rim_y),
                egui::pos2(tcx + ro, y_bottom),
            );
            painter.rect_filled(tube, zero, shade(col, -10));
            painter.rect_stroke(tube, zero, edge_stroke, egui::StrokeKind::Middle);
            let inner = egui::Rect::from_min_max(
                egui::pos2(tcx - ri, rim_y + 0.05 * bh_px),
                egui::pos2(tcx + ri, y_bottom - 0.03 * bh_px),
            );
            painter.rect_filled(inner, zero, Color32::from_rgb(30, 30, 30));
            // anneau du dessus (ellipse)
            let ec = egui::pos2(tcx, rim_y);
            let outer: Vec<Pos2> = (0..20)
                .map(|i| {
                    let t = i as f32 / 20.0 * std::f32::consts::TAU;
                    egui::pos2(ec.x + ro * t.cos(), ec.y + 0.06 * s * t.sin())
                })
                .collect();
            painter.add(egui::Shape::convex_polygon(outer, shade(col, 20), edge_stroke));
            let inner_e: Vec<Pos2> = (0..20)
                .map(|i| {
                    let t = i as f32 / 20.0 * std::f32::consts::TAU;
                    egui::pos2(ec.x + ri * t.cos(), ec.y + 0.045 * s * t.sin())
                })
                .collect();
            painter.add(egui::Shape::convex_polygon(
                inner_e,
                Color32::from_rgb(30, 30, 30),
                Stroke::NONE,
            ));
        }
        return;
    }

    if def.kind == Kind::Headlight {
        // phare vu de face : boîte + trou traversant sombre au centre de la
        // face (cohérent avec draw_headlight_3d) — pas de tenon
        let body =
            egui::Rect::from_min_max(egui::pos2(x0, y_top), egui::pos2(x0 + l * s, y_bottom));
        painter.rect_filled(body, zero, col);
        painter.rect_stroke(body, zero, edge_stroke, egui::StrokeKind::Middle);
        let hr = 0.2 * def.w.min(def.h) as f32 * s;
        let hc = egui::pos2(x0 + l * s / 2.0, (y_top + y_bottom) / 2.0);
        painter.circle_filled(hc, hr, Color32::from_rgb(30, 30, 30));
        painter.circle_stroke(hc, hr, Stroke::new(1.2_f32, shade(col, -40)));
        return;
    }

    if round {
        // cylindre vu de face : corps + ellipse du dessus + tenon central
        let body =
            egui::Rect::from_min_max(egui::pos2(x0, y_top), egui::pos2(x0 + l * s, y_bottom));
        painter.rect_filled(body, zero, col);
        painter.rect_stroke(body, zero, edge_stroke, egui::StrokeKind::Middle);
        let ry = 0.18 * s;
        let ec = egui::pos2(x0 + l * s / 2.0, y_top);
        painter.add(egui::Shape::convex_polygon(
            ellipse_pts(ec, l * s / 2.0, ry, 28),
            shade(col, 25),
            edge_stroke,
        ));
        if is_tire(piece_type) {
            // pneu : trou central sombre (anneau vu de face)
            painter.add(egui::Shape::convex_polygon(
                ellipse_pts(ec, l * s / 2.0 * 0.55, ry * 0.55, 28),
                Color32::from_rgb(30, 30, 30),
                Stroke::NONE,
            ));
        }
        if studs {
            let r = egui::Rect::from_min_size(
                egui::pos2(ec.x - STUD_D * s / 2.0, y_top - ry - STUD_H * s),
                egui::vec2(STUD_D * s, STUD_H * s + ry + 1.0),
            );
            painter.rect_filled(r, zero, shade(col, 35));
            painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
        }
        return;
    }

    if def.kind == Kind::PlateHole {
        // plaque trouée 3176 vue de face (grande face) : plaque 1/3 avec
        // tenons sur les rangées plates ; le trou vertical est caché →
        // deux lignes pointillées à la position du trou
        let body =
            egui::Rect::from_min_max(egui::pos2(x0, y_top), egui::pos2(x0 + l * s, y_bottom));
        painter.rect_filled(body, zero, col);
        painter.rect_stroke(body, zero, edge_stroke, egui::StrokeKind::Middle);
        // tenons : rangées plates seulement (l'axe horizontal = y local,
        // l = h car la largeur est verrouillée à 2)
        let r_arr = def.w as f32 / 2.0;
        let y_arr = def.h as f32 - r_arr;
        if studs {
            let mut us: Vec<f32> = Vec::new();
            for sy in 0..def.h {
                let ly = sy as f32 + 0.5;
                if ly >= y_arr {
                    continue;
                }
                if !us.iter().any(|&v: &f32| (v - ly).abs() < 0.01) {
                    us.push(ly);
                }
            }
            for ly in us {
                let cx = x0 + ly * s;
                let r = egui::Rect::from_min_size(
                    egui::pos2(cx - STUD_D * s / 2.0, y_top - STUD_H * s),
                    egui::vec2(STUD_D * s, STUD_H * s + 1.0),
                );
                painter.rect_filled(r, zero, shade(col, 35));
                painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
            }
        }
        // trou vertical caché : pointillés verticaux à y_trou ± rayon
        let y_trou = def.h as f32 - r_arr / 2.0;
        let pointille = Stroke::new(1.0_f32, shade(col, -70));
        for dy in [-STUD_RADIUS_STUDS, STUD_RADIUS_STUDS] {
            let cx = x0 + (y_trou + dy) * s;
            ligne_pointillee(
                painter,
                egui::pos2(cx, y_top),
                egui::pos2(cx, y_bottom),
                pointille,
            );
        }
        return;
    }

    if def.kind == Kind::Winch {
        // treuil 73037 vu de côté (grande face = longueur locale y) :
        // profil de la paroi latérale, supports, tambour émergeant au-dessus
        // du muret central, manivelle au bout +y (déborde de l'empreinte —
        // échelle et origine recalculées pour l'inclure)
        let (wl, hl) = (def.w as f32, def.h as f32);
        let g = winch_geo(wl, hl);
        let l_ext = hl * WINCH_PIN_B;
        let total_h = 2.0 * BRICK_H + STUD_H;
        let s2 = ((rect.width() - 16.0) / l_ext)
            .min((rect.height() - 16.0) / total_h)
            .min(MAX_S)
            .max(4.0);
        let x0w = rect.center().x - l_ext * s2 / 2.0;
        let y_bot = rect.center().y + total_h * s2 / 2.0;
        let px = |ly: f32| x0w + ly * s2;
        let py = |z: f32| y_bot - z * BRICK_H * s2; // z en briques
        let rect_yz = |ya: f32, yb: f32, za: f32, zb: f32| -> egui::Rect {
            egui::Rect::from_min_max(egui::pos2(px(ya), py(zb)), egui::pos2(px(yb), py(za)))
        };
        // tambour d'abord (la paroi le recouvre sous son profil)
        for (ya, yb, r_v, cc) in [
            (g.fl_a0, g.fl_a1, g.flange_rv, shade(col, -16)),
            (g.fl_a1, g.fl_b0, g.axle_rv, shade(col, -30)),
            (g.fl_b0, g.fl_b1, g.flange_rv, shade(col, -16)),
        ] {
            let r = rect_yz(ya, yb, WINCH_SIDE_MID_TOP, WINCH_AXLE_Z + r_v);
            painter.rect_filled(r, zero, cc);
            painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
        }
        // paroi latérale : 3 rectangles remplis + contour du profil
        for (ya, yb, ztop) in [
            (0.0, g.sup_a, WINCH_WALL_TOP),
            (g.sup_a, g.sup_b, WINCH_SIDE_MID_TOP),
            (g.sup_b, hl, WINCH_WALL_TOP),
        ] {
            painter.rect_filled(rect_yz(ya, yb, 0.0, ztop), zero, col);
        }
        let profil: [(f32, f32); 8] = [
            (0.0, 0.0),
            (hl, 0.0),
            (hl, WINCH_WALL_TOP),
            (g.sup_b, WINCH_WALL_TOP),
            (g.sup_b, WINCH_SIDE_MID_TOP),
            (g.sup_a, WINCH_SIDE_MID_TOP),
            (g.sup_a, WINCH_WALL_TOP),
            (0.0, WINCH_WALL_TOP),
        ];
        for w in profil.windows(2) {
            painter.line_segment(
                [
                    egui::pos2(px(w[0].0), py(w[0].1)),
                    egui::pos2(px(w[1].0), py(w[1].1)),
                ],
                edge_stroke,
            );
        }
        painter.line_segment(
            [egui::pos2(px(0.0), py(WINCH_WALL_TOP)), egui::pos2(px(0.0), py(0.0))],
            edge_stroke,
        );
        // supports au-dessus des parois d'extrémité
        for (ya, yb) in [(0.0, g.sup_a), (g.sup_b, hl)] {
            let r = rect_yz(ya, yb, WINCH_WALL_TOP, 2.0);
            painter.rect_filled(r, zero, col);
            painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
        }
        // tenons (les deux rangées se projettent au même endroit)
        if studs {
            for ly in [g.sup_a / 2.0, (hl + g.sup_b) / 2.0] {
                let r = egui::Rect::from_min_size(
                    egui::pos2(px(ly) - STUD_D * s2 / 2.0, py(2.0) - STUD_H * s2),
                    egui::vec2(STUD_D * s2, STUD_H * s2 + 1.0),
                );
                painter.rect_filled(r, zero, shade(col, 35));
                painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
            }
        }
        // manivelle au bout +y : volant puis poignée
        let rk = rect_yz(
            g.knob_a,
            g.knob_b,
            WINCH_AXLE_Z - g.knob_rv,
            WINCH_AXLE_Z + g.knob_rv,
        );
        painter.rect_filled(rk, zero, shade(col, 14));
        painter.rect_stroke(rk, zero, edge_stroke, egui::StrokeKind::Middle);
        let rp = rect_yz(
            g.knob_b,
            g.pin_b,
            WINCH_CRANK_Z - g.axle_rv,
            WINCH_CRANK_Z + g.axle_rv,
        );
        painter.rect_filled(rp, zero, shade(col, 14));
        painter.rect_stroke(rp, zero, edge_stroke, egui::StrokeKind::Middle);
        return;
    }

    if def.kind == Kind::Arch || def.kind == Kind::ArchTall {
        // arche vue de face : rectangle avec échancrure en arc en bas —
        // remplissage par tranches + contour, le trou laisse voir le fond
        // de la carte (plus de disque sombre)
        let rx_pas = ((l - 2.0) / 2.0).max(0.3);
        let rz_px = (rx_pas * s).min(body_h * 0.75 * s);
        let hauteur_arc = |lx: f32| -> f32 {
            let t = (lx - l / 2.0) / rx_pas;
            if t.abs() >= 1.0 {
                0.0
            } else {
                rz_px * (1.0 - t * t).sqrt()
            }
        };
        const N: i32 = 48;
        let x_g = l / 2.0 - rx_pas;
        let x_d = l / 2.0 + rx_pas;
        let mut tranches: Vec<(f32, f32, f32)> = Vec::new(); // (lx0, lx1, hauteur px)
        if x_g > 0.0 {
            tranches.push((0.0, x_g, 0.0));
        }
        for i in 0..N {
            let xa = x_g + (x_d - x_g) * i as f32 / N as f32;
            let xb = x_g + (x_d - x_g) * (i + 1) as f32 / N as f32;
            tranches.push((xa, xb, hauteur_arc((xa + xb) / 2.0)));
        }
        if x_d < l {
            tranches.push((x_d, l, 0.0));
        }
        for (xa, xb, h) in &tranches {
            let r = egui::Rect::from_min_max(
                egui::pos2(x0 + xa * s, y_top),
                egui::pos2(x0 + xb * s, y_bottom - h),
            );
            painter.rect_filled(r, zero, col);
        }
        // contour : dessus, côtés, bas des pieds, arc
        painter.line_segment(
            [egui::pos2(x0, y_top), egui::pos2(x0 + l * s, y_top)],
            edge_stroke,
        );
        for x in [x0, x0 + l * s] {
            painter.line_segment([egui::pos2(x, y_top), egui::pos2(x, y_bottom)], edge_stroke);
        }
        if x_g > 0.0 {
            painter.line_segment(
                [egui::pos2(x0, y_bottom), egui::pos2(x0 + x_g * s, y_bottom)],
                edge_stroke,
            );
        }
        if x_d < l {
            painter.line_segment(
                [
                    egui::pos2(x0 + x_d * s, y_bottom),
                    egui::pos2(x0 + l * s, y_bottom),
                ],
                edge_stroke,
            );
        }
        let arc: Vec<Pos2> = (0..=N)
            .map(|i| {
                let a = i as f32 / N as f32 * std::f32::consts::PI;
                egui::pos2(
                    x0 + (l / 2.0 + rx_pas * a.cos()) * s,
                    y_bottom - rz_px * a.sin(),
                )
            })
            .collect();
        for seg in arc.windows(2) {
            painter.line_segment([seg[0], seg[1]], edge_stroke);
        }
        if studs {
            let n = l.round() as usize;
            for i in 0..n {
                let cx = x0 + (i as f32 + 0.5) * s;
                let r = egui::Rect::from_min_size(
                    egui::pos2(cx - STUD_D * s / 2.0, y_top - STUD_H * s),
                    egui::vec2(STUD_D * s, STUD_H * s + 1.0),
                );
                painter.rect_filled(r, zero, shade(col, 35));
                painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
            }
        }
        return;
    }

    if def.kind == Kind::Window {
        // fenêtre 1x1 vue de face : ouverture carrée sombre + tenon creux
        let body =
            egui::Rect::from_min_max(egui::pos2(x0, y_top), egui::pos2(x0 + l * s, y_bottom));
        painter.rect_filled(body, zero, col);
        painter.rect_stroke(body, zero, edge_stroke, egui::StrokeKind::Middle);
        let wc = egui::pos2(x0 + l * s / 2.0, (y_top + y_bottom) / 2.0);
        let wr = egui::Rect::from_center_size(wc, egui::vec2(0.5 * s, 0.4 * s));
        painter.rect_filled(wr, zero, Color32::from_rgb(30, 30, 30));
        painter.rect_stroke(wr, zero, edge_stroke, egui::StrokeKind::Middle);
        // tenon creux (anneau)
        let r = egui::Rect::from_min_size(
            egui::pos2(wc.x - STUD_D * s / 2.0, y_top - STUD_H * s),
            egui::vec2(STUD_D * s, STUD_H * s + 1.0),
        );
        painter.rect_filled(r, zero, shade(col, 35));
        painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
        let inner = egui::Rect::from_center_size(
            egui::pos2(wc.x, y_top - STUD_H * s / 2.0),
            egui::vec2(STUD_D * s * 0.5, STUD_H * s * 0.6),
        );
        painter.rect_filled(inner, zero, Color32::from_rgb(30, 30, 30));
        return;
    }

    if def.kind == Kind::Door {
        // porte vue de face, façon pièce réelle 60596 : cadre (montants
        // latéraux + linteau supérieur) et panneau central plus fin en
        // retrait (plus sombre), avec rainures et gond sur le montant gauche
        let post_px = DOOR_POST_W * s;
        let lintel_px = DOOR_LINTEL_H * BRICK_H * s; // DOOR_LINTEL_H en briques
        let x1 = x0 + l * s;
        // panneau central en retrait, entre les montants et sous le linteau
        let panel = egui::Rect::from_min_max(
            egui::pos2(x0 + post_px, y_top + lintel_px),
            egui::pos2(x1 - post_px, y_bottom),
        );
        painter.rect_filled(panel, zero, shade(col, -18));
        painter.rect_stroke(panel, zero, edge_stroke, egui::StrokeKind::Middle);
        // rainures verticales du panneau
        let nribs = ((l - 2.0 * DOOR_POST_W) * 2.0).round() as usize;
        for i in 1..nribs {
            let rx = x0 + post_px + i as f32 * 0.5 * s;
            if rx < x1 - post_px {
                painter.line_segment(
                    [
                        egui::pos2(rx, y_top + lintel_px + 2.0),
                        egui::pos2(rx, y_bottom - 2.0),
                    ],
                    Stroke::new(1.0_f32, shade(col, -45)),
                );
            }
        }
        // cadre par-dessus : montants latéraux + linteau
        let left_post =
            egui::Rect::from_min_max(egui::pos2(x0, y_top), egui::pos2(x0 + post_px, y_bottom));
        let right_post =
            egui::Rect::from_min_max(egui::pos2(x1 - post_px, y_top), egui::pos2(x1, y_bottom));
        let lintel =
            egui::Rect::from_min_max(egui::pos2(x0, y_top), egui::pos2(x1, y_top + lintel_px));
        for r in [left_post, right_post, lintel] {
            painter.rect_filled(r, zero, col);
            painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
        }
        // gond sur le montant gauche, à mi-hauteur
        let hc = egui::pos2(x0 + post_px / 2.0, (y_top + y_bottom) / 2.0);
        painter.circle_filled(hc, (0.13 * s).max(2.0), shade(col, -25));
        painter.circle_stroke(hc, (0.13 * s).max(2.0), edge_stroke);
        return;
    }

    if def.kind == Kind::Fence {
        // clôture 3185 vue de face (grande face) : lisses haute/basse,
        // montants d'extrémité, barreaux diagonaux en X et tenons sur la
        // lisse haute (positions entières 1..l, comme la pièce réelle)
        // lisses plafonnées à 30 % de la hauteur (clôtures basses)
        let rail_px = FENCE_RAIL_H.min(body_h / BRICK_H * 0.3) * BRICK_H * s;
        let post_px = FENCE_POST_W * s;
        let x1 = x0 + l * s;
        // lisses
        for r in [
            egui::Rect::from_min_max(egui::pos2(x0, y_bottom - rail_px), egui::pos2(x1, y_bottom)),
            egui::Rect::from_min_max(egui::pos2(x0, y_top), egui::pos2(x1, y_top + rail_px)),
        ] {
            painter.rect_filled(r, zero, col);
            painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
        }
        // montants d'extrémité entre les lisses
        for r in [
            egui::Rect::from_min_max(
                egui::pos2(x0, y_top + rail_px),
                egui::pos2(x0 + post_px, y_bottom - rail_px),
            ),
            egui::Rect::from_min_max(
                egui::pos2(x1 - post_px, y_top + rail_px),
                egui::pos2(x1, y_bottom - rail_px),
            ),
        ] {
            painter.rect_filled(r, zero, col);
            painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
        }
        // barreaux en X entre les lisses (même trame que la vue 3D)
        let inner = l - 2.0 * FENCE_POST_W;
        if inner > 0.2 {
            // même trame que la vue 3D : pas ~1,2 tenon
            let n_x = ((inner / 1.2).round() as i32).max(1);
            let pitch = inner / n_x as f32;
            let half = (0.42 * pitch).min(0.75);
            let bar = Stroke::new((FENCE_BAR_W * s).max(1.5), shade(col, -70));
            let y_haut = y_top + rail_px;
            let y_bas = y_bottom - rail_px;
            for i in 0..n_x {
                let cc = FENCE_POST_W + (i as f32 + 0.5) * pitch;
                for (xa, xb) in [(cc - half, cc + half), (cc + half, cc - half)] {
                    painter.line_segment(
                        [egui::pos2(x0 + xa * s, y_bas), egui::pos2(x0 + xb * s, y_haut)],
                        bar,
                    );
                }
            }
        }
        // tenons sur la lisse haute
        for k in 1..l as i32 {
            let cx = x0 + k as f32 * s;
            let r = egui::Rect::from_min_size(
                egui::pos2(cx - STUD_D * s / 2.0, y_top - STUD_H * s),
                egui::vec2(STUD_D * s, STUD_H * s + 1.0),
            );
            painter.rect_filled(r, zero, shade(col, 35));
            painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
        }
        return;
    }

    if is_plaque_technic(piece_type) {
        // plaque Technic (32001 et variantes 2xN) vue de face (rot 0,
        // côté long) : corps, rangée de tenons dessus, trous verticaux
        // traversants cachés en pointillés aux frontières de colonnes
        let (wl, hl) = (def.w as f32, def.h as f32);
        let l = wl.max(hl);
        let v_top = PLATE_H; // 0,4 stud
        let sc = ((rect.width() - 16.0) / (l + 0.4))
            .min((rect.height() - 16.0) / 0.9)
            .min(MAX_S)
            .max(4.0);
        let ccx = rect.center().x;
        let y_base = rect.center().y + 0.31 * sc;
        let p_at = |u: f32, v: f32| egui::pos2(ccx + u * sc, y_base - v * sc);
        // corps
        let r = egui::Rect::from_min_max(p_at(-l / 2.0, v_top), p_at(l / 2.0, 0.0));
        painter.rect_filled(r, zero, col);
        painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
        // trous cachés (pointillés) le long de l'axe long (y local)
        if hl >= wl {
            for k in 1..def.h {
                for du in [-PT_TROU_R, PT_TROU_R] {
                    let u = k as f32 - hl / 2.0 + du;
                    ligne_pointillee(painter, p_at(u, 0.0), p_at(u, v_top), edge_stroke);
                }
            }
        }
        // rangée de tenons
        if studs {
            for i in 0..l as i32 {
                let uc = i as f32 + 0.5 - l / 2.0;
                let rt = egui::Rect::from_min_max(
                    p_at(uc - STUD_RADIUS_STUDS, v_top + STUD_H),
                    p_at(uc + STUD_RADIUS_STUDS, v_top),
                );
                painter.rect_filled(rt, zero, shade(col, 35));
                painter.rect_stroke(rt, zero, edge_stroke, egui::StrokeKind::Middle);
            }
        }
        return;
    }

    // pièce rectangulaire (brique, plaque, technic) : grande face + tenons
    let body = egui::Rect::from_min_max(egui::pos2(x0, y_top), egui::pos2(x0 + l * s, y_bottom));
    painter.rect_filled(body, zero, col);
    painter.rect_stroke(body, zero, edge_stroke, egui::StrokeKind::Middle);
    // trous traversants Technic sur la face (entre les tenons)
    for p in hole_positions(&def) {
        let c = egui::pos2(x0 + p * s, y_top + body_h * s / 2.0);
        let r = HOLE_D * s / 2.0;
        painter.circle_filled(c, r, shade(col, -170));
        painter.circle_filled(egui::pos2(c.x, c.y + r * 0.18), r * 0.72, shade(col, -110));
    }
    // rangée avant de tenons
    if studs {
        let n = l.round() as usize;
        for i in 0..n {
            let cx = x0 + (i as f32 + 0.5) * s;
            let r = egui::Rect::from_min_size(
                egui::pos2(cx - STUD_D * s / 2.0, y_top - STUD_H * s),
                egui::vec2(STUD_D * s, STUD_H * s + 1.0),
            );
            painter.rect_filled(r, zero, shade(col, 35));
            painter.rect_stroke(r, zero, edge_stroke, egui::StrokeKind::Middle);
        }
    }
}

impl eframe::App for LegoApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // les outils Pivoter/Déplacer n'existent qu'en vue 2D
        if self.view_3d && matches!(self.tool, Tool::Rotate | Tool::Move) {
            self.tool = Tool::Add;
            self.moving = None;
        }
        // ----- Barre du haut : titre, vue, rotation, onglets, panneaux repliables -----
        // variables locales pour les fermetures imbriquées (évite les doubles
        // emprunts mutables de self)
        let n_layers = self.max_layer();
        let mut tab = self.main_tab;
        let mut cb_left = self.show_left;
        let mut cb_right = self.show_right;
        let mut cb_stock = self.show_stock_list;
        egui::TopBottomPanel::top("toolbar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("▣ LEGO BUILDER").strong().size(18.0));
                ui.separator();
                // menu Fichier : exports, import, effacement (comme un menu
                // « Fichier » classique, ouvert au clic)
                ui.menu_button("📁 Fichier", |ui| {
                    ui.set_min_width(230.0);
                    if ui.button("💾 Exporter le modèle (JSON)").clicked() {
                        self.export_json();
                    }
                    if ui.button("📊 Exporter la liste (CSV)").clicked() {
                        self.export_csv();
                    }
                    if ui.button("📥 Importer un modèle (JSON)").clicked() {
                        self.import_json();
                    }
                    ui.separator();
                    if ui.button("🗑 Tout effacer").clicked() {
                        self.model.clear();
                        self.layer = 0;
                        self.set_status("Modèle effacé.".to_string(), false);
                    }
                });
                ui.separator();
                // menu Affichage : vues principales + affichage des panneaux
                // (remplace les anciens boutons d'onglets et de repli de la barre)
                ui.menu_button("👁 Affichage", |ui| {
                    ui.set_min_width(250.0);
                    ui.label(egui::RichText::new("VUES").strong().small());
                    ui.selectable_value(&mut tab, MainTab::Builder, "🎨 Design");
                    ui.selectable_value(&mut tab, MainTab::Creation, "▣ Création");
                    ui.selectable_value(&mut tab, MainTab::Stock, "📦 Stock (gérer)");
                    ui.separator();
                    ui.label(egui::RichText::new("PANNEAUX").strong().small());
                    ui.checkbox(&mut cb_left, "🛠 Outils (panneau gauche)");
                    ui.checkbox(&mut cb_stock, "📦 Liste stock (sélection — vue Design)")
                        .on_hover_text(
                            "Affiche/masque la liste des pièces du stock dans le panneau gauche \
                             de la vue Design, pour choisir la pièce à poser.",
                        );
                    ui.checkbox(&mut cb_right, "📋 Inventaire (panneau droit)");
                });
                ui.separator();
                ui.selectable_value(&mut self.view_3d, false, "📐 2D");
                ui.selectable_value(&mut self.view_3d, true, "❄ 3D");
                if self.view_3d {
                    ui.separator();
                    ui.checkbox(&mut self.sans_gpu, "🖥 Sans GPU (rendu logiciel)")
                        .on_hover_text(
                            "Par défaut, la vue 3D utilise le rendu OpenGL GPU (z-buffer, \
                             éclairage par fragment). Cochez pour revenir au rendu logiciel \
                             egui (tri peintre). Rendu GPU : prototype, pièces Technic/phares \
                             simplifiées en boîtes.",
                        );
                }
                ui.separator();
                // champ de rotation dans un encadré coloré, distinct des boutons
                egui::Frame::NONE
                    .fill(bl(BL_BLUE).linear_multiply(0.30))
                    .stroke(Stroke::new(1.0_f32, bl(BL_BLUE)))
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("🔄 Rotation").strong());
                            ui.scope(|ui| {
                                // rail du curseur dans une couleur distincte des boutons
                                ui.style_mut().visuals.widgets.inactive.bg_fill = bl(BL_DBG);
                                ui.style_mut().visuals.widgets.hovered.bg_fill = bl(BL_YELLOW);
                                ui.style_mut().visuals.widgets.active.bg_fill = bl(BL_YELLOW);
                                ui.add_sized(
                                    [120.0, 22.0],
                                    egui::Slider::new(&mut self.board_angle, 0.0..=360.0)
                                        .suffix("°"),
                                );
                            });
                            if ui
                                .button("↺")
                                .on_hover_text("Réinitialiser la rotation (0°)")
                                .clicked()
                            {
                                self.board_angle = 0.0;
                            }
                        });
                    });
                if !self.view_3d {
                    ui.separator();
                    // gestion des couches dans un encadré vert, comme la rotation (bleu)
                    egui::Frame::NONE
                    .fill(bl(BL_GREEN).linear_multiply(0.30))
                    .stroke(Stroke::new(1.0_f32, bl(BL_GREEN)))
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("📚 Couche").strong());
                            // navigation par pas de 1/3 de brique (1 plaque) :
                            // boutons − / +, sans curseur
                            ui.scope(|ui| {
                                ui.style_mut().visuals.widgets.inactive.bg_fill = bl(BL_DBG);
                                ui.style_mut().visuals.widgets.hovered.bg_fill = bl(BL_YELLOW);
                                ui.style_mut().visuals.widgets.active.bg_fill = bl(BL_YELLOW);
                                if ui
                                    .add_sized([26.0, 22.0], egui::Button::new("−"))
                                    .on_hover_text("Couche précédente (pas de 1/3)")
                                    .clicked()
                                {
                                    self.layer = (self.layer - 1).max(0);
                                }
                                if ui
                                    .add_sized([26.0, 22.0], egui::Button::new("+"))
                                    .on_hover_text("Couche suivante (pas de 1/3)")
                                    .clicked()
                                {
                                    self.layer += 1;
                                }
                            });
                            ui.label(format!(
                                "{} / {}",
                                format_layer(self.layer),
                                format_layer(n_layers)
                            ));
                            if ui
                                .button("➕")
                                .on_hover_text("Nouvelle couche au-dessus")
                                .clicked()
                            {
                                self.layer = n_layers.max(self.layer + 1);
                            }
                        });
                    });
                }
            });
        });
        self.show_left = cb_left;
        self.show_right = cb_right;
        self.show_stock_list = cb_stock;
        self.main_tab = tab;

        // ----- Panneau latéral gauche : outils (redimensionnable et repliable) -----
        let mut collapse_left = false;
        if self.show_left {
            egui::SidePanel::left("tools")
                .default_width(250.0)
                .resizable(true)
                .show(ctx, |ui| {
                    // en-tête : titre + bouton « Replier » directement sur le menu
                    ui.horizontal(|ui| {
                        let title = match self.main_tab {
                            MainTab::Builder => "🛠 OUTILS & STOCK",
                            MainTab::Creation | MainTab::Stock => "▣ CRÉATION",
                        };
                        ui.label(egui::RichText::new(title).strong().small());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .small_button("◀ Replier")
                                .on_hover_text(
                                    "Replier ce panneau (rouvrir via le menu 👁 Affichage de la barre d'outils)",
                                )
                                .clicked()
                            {
                                collapse_left = true;
                            }
                        });
                    });
                    ui.separator();
                    match self.main_tab {
                        MainTab::Builder => {
                            // ----- Menu Design : outils + pièces du stock -----
                            ui.add_space(4.0);
                            ui.label(egui::RichText::new("OUTIL").strong().small());
                            let idle = Color32::from_rgb(0x3D, 0x3D, 0x3D);
                            ui.horizontal_wrapped(|ui| {
                                let add_fill = if self.tool == Tool::Add { bl(BL_BLUE) } else { idle };
                                if ui
                                    .add_sized([105.0, 34.0], egui::Button::new("➕ Ajouter").fill(add_fill))
                                    .clicked()
                                {
                                    self.tool = Tool::Add;
                                    self.moving = None;
                                }
                                let rem_fill = if self.tool == Tool::Remove { bl(BL_RED) } else { idle };
                                if ui
                                    .add_sized([105.0, 34.0], egui::Button::new("➖ Retirer").fill(rem_fill))
                                    .clicked()
                                {
                                    self.tool = Tool::Remove;
                                    self.moving = None;
                                }
                                if !self.view_3d {
                                    let rot_fill = if self.tool == Tool::Rotate { bl(BL_GREEN) } else { idle };
                                    if ui
                                        .add_sized([105.0, 34.0], egui::Button::new("🔄 Pivoter").fill(rot_fill))
                                        .on_hover_text("Clic sur une pièce posée : +90° (rotation conservée pour la prochaine pièce) · clic sur une case vide : +90° sur l'orientation de la prochaine pièce à poser")
                                        .clicked()
                                    {
                                        self.tool = Tool::Rotate;
                                        self.moving = None;
                                    }
                                }
                                if !self.view_3d {
                                    let mov_fill = if self.tool == Tool::Move { bl(BL_YELLOW) } else { idle };
                                    if ui
                                        .add_sized([105.0, 34.0], egui::Button::new("✥ Déplacer").fill(mov_fill))
                                        .on_hover_text("Clic sur une pièce posée pour la saisir, puis clic sur la case de destination · reclic sur la pièce saisie pour annuler")
                                        .clicked()
                                    {
                                        if self.tool == Tool::Move && self.moving.is_some() {
                                            self.moving = None;
                                            self.set_status("Déplacement annulé.".to_string(), false);
                                        } else {
                                            self.tool = Tool::Move;
                                            self.moving = None;
                                        }
                                    }
                                }
                            });
                            // Pas de choix de couleur dans le menu Design : la couleur
                            // vient de l'entrée de stock sélectionnée (selected_color).
                            ui.add_space(6.0);
                            if self.tool == Tool::Rotate {
                                ui.label(
                                    egui::RichText::new(
                                        "Pivoter : clic sur une pièce posée → +90° (rotation conservée pour la prochaine pièce) ; clic sur une case vide → +90° sur l'orientation de la prochaine pièce.",
                                    )
                                    .small()
                                    .italics(),
                                );
                                ui.add_space(4.0);
                            }
                            if self.tool == Tool::Move {
                                ui.label(
                                    egui::RichText::new(
                                        "Déplacer : clic sur une pièce posée pour la saisir, puis clic sur la case de destination (reclic sur la pièce saisie pour annuler).",
                                    )
                                    .small()
                                    .italics(),
                                );
                                ui.add_space(4.0);
                            }

                            // valider la sélection courante (même si la liste est masquée)
                            if let Some(i) = self.design_sel {
                                if i >= self.stock.len() {
                                    self.design_sel = None;
                                }
                            }
                            let avail = available_parts(&self.stock_tuples(), &self.model);
                            // sélection automatique de la première pièce disponible
                            if self.design_sel.is_none() {
                                if let Some((i, _)) =
                                    avail.iter().enumerate().find(|(_, e)| e.4 > 0)
                                {
                                    self.design_sel = Some(i);
                                }
                            }
                            if self.show_stock_list {
                                ui.add_space(10.0);
                                ui.label(egui::RichText::new("PIÈCES DU STOCK").strong().small());
                                // zone de recherche
                                ui.add_space(2.0);
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.design_search)
                                        .hint_text("🔍 Rechercher (nom, couleur)…")
                                        .desired_width(f32::INFINITY),
                                );
                                ui.add_space(4.0);
                                let searching = !self.design_search.trim().is_empty();
                                let needle = self.design_search.trim().to_lowercase();
                                let matches = |t: &str, c: &str| {
                                    !searching
                                        || t.to_lowercase().contains(&needle)
                                        || c.to_lowercase().contains(&needle)
                                };
                                let mut clicked: Option<usize> = None;
                                if searching {
                                    // recherche active : liste plate des correspondances
                                    let mut any = false;
                                    egui::ScrollArea::vertical()
                                        .max_height(230.0)
                                        .show(ui, |ui| {
                                            for (i, (t, c, _q, _u, dispo)) in avail.iter().enumerate() {
                                                if !matches(t, c) {
                                                    continue;
                                                }
                                                any = true;
                                                let selected = self.design_sel == Some(i);
                                                let label =
                                                    format!("{} — {}  (dispo {})", t, c, dispo);
                                                let resp = ui.add_enabled(
                                                    *dispo > 0,
                                                    egui::Button::new(label).selected(selected),
                                                );
                                                if resp.clicked() {
                                                    clicked = Some(i);
                                                }
                                            }
                                        });
                                    if !any {
                                        ui.label("Aucune pièce ne correspond à la recherche.");
                                    }
                                } else {
                                    // menus déroulants par catégorie
                                    let cat_order = [
                                        Kind::Brick,
                                        Kind::Round,
                                        Kind::Slope,
                                        Kind::Arch,
                                        Kind::Headlight,
                                        Kind::Window,
                                        Kind::Door,
                                        Kind::HingeMale,
                                        Kind::Technic,
                                        Kind::Gear,
                                        Kind::Axle,
                                        Kind::Rack,
                                        Kind::Pin,
                                    ];
                                    for cat in cat_order {
                                        let idxs: Vec<usize> = avail
                                            .iter()
                                            .enumerate()
                                            .filter(|(_, (t, _, ..))| {
                                                stock_cat(piece_dims(t, 0).2) == cat
                                            })
                                            .map(|(i, _)| i)
                                            .collect();
                                        if idxs.is_empty() {
                                            continue;
                                        }
                                        let sel_in_cat = self.design_sel.filter(|i| idxs.contains(i));
                                        let label = match sel_in_cat {
                                            Some(i) => {
                                                let (t, c, ..) = &avail[i];
                                                format!("{} — {}", t, c)
                                            }
                                            None => {
                                                format!("{}  ({})", category_label(cat), idxs.len())
                                            }
                                        };
                                        egui::ComboBox::from_id_salt(format!("stock_cat_{:?}", cat))
                                            .selected_text(label)
                                            .show_ui(ui, |ui| {
                                                egui::ScrollArea::vertical()
                                                    .max_height(220.0)
                                                    .show(ui, |ui| {
                                                        for i in idxs {
                                                            let (t, c, _q, _u, dispo) = &avail[i];
                                                            let selected = self.design_sel == Some(i);
                                                            let lbl = format!(
                                                                "{} — {}  (dispo {})",
                                                                t, c, dispo
                                                            );
                                                            let resp = ui.add_enabled(
                                                                *dispo > 0,
                                                                egui::Button::new(lbl).selected(selected),
                                                            );
                                                            if resp.clicked() {
                                                                clicked = Some(i);
                                                                ui.close();
                                                            }
                                                        }
                                                    });
                                            });
                                        ui.add_space(2.0);
                                    }
                                }
                                if let Some(i) = clicked {
                                    self.design_sel = Some(i);
                                }
                                if avail.is_empty() {
                                    ui.label("Stock vide : créez des briques dans l'onglet ▣ Création.");
                                } else if self.design_sel.is_none() {
                                    ui.label("Toutes les pièces du stock sont utilisées.");
                                }
                            }


                            ui.add_space(8.0);
                            if !self.status.is_empty() {
                                let color = if self.status_error { bl(BL_RED) } else { bl(BL_GREEN) };
                                ui.colored_label(color, &self.status);
                            }
                        }
                        MainTab::Creation | MainTab::Stock => {
                            // ----- Création de briques : catégorie, taille, couleur -----
                            ui.add_space(4.0);
                            ui.label(egui::RichText::new("CATÉGORIE").strong().small());
                            ui.horizontal_wrapped(|ui| {
                                ui.selectable_value(&mut self.category, Kind::Brick, "▣ Briques & Plates");
                                ui.selectable_value(&mut self.category, Kind::Round, "○ Ronds & Round plates");
                                ui.selectable_value(&mut self.category, Kind::Slope, "🔺 Slope");
                                ui.selectable_value(&mut self.category, Kind::Headlight, "✨ Spéciales");
                                ui.selectable_value(&mut self.category, Kind::Technic, "🔧 Technic Bar");
                                ui.selectable_value(&mut self.category, Kind::Gear, "⚙ Engrenages");
                                ui.selectable_value(&mut self.category, Kind::Axle, "🔧 Axes & Connecteurs");
                                ui.selectable_value(&mut self.category, Kind::Rack, "📐 Crémaillères");
                                ui.selectable_value(&mut self.category, Kind::Pin, "📌 Pins");
                                ui.selectable_value(&mut self.category, Kind::Arch, "🏛 Arches");
                                ui.selectable_value(&mut self.category, Kind::Window, "🪟 Fenêtres");
                                ui.selectable_value(&mut self.category, Kind::Door, "🚪 Portes");
                                ui.selectable_value(&mut self.category, Kind::HingeMale, "🔗 Charnières");
                            });
                            // garder la pièce preset sélectionnée dans la catégorie active
                            let indices = category_indices(self.category);
                            if !indices.contains(&self.piece_idx) {
                                self.piece_idx = indices[0];
                                self.lisse = PIECES[self.piece_idx].1.smooth;
                                self.technic = is_plaque_technic(PIECES[self.piece_idx].0);
                                self.trous2 = PIECES[self.piece_idx].1.stud_holes;
                                self.plate_mode = matches!(
                                    PIECES[self.piece_idx].1.kind,
                                    Kind::Plate | Kind::RoundPlate
                                );
                                self.custom_inv =
                                    PIECES[self.piece_idx].1.kind == Kind::SlopeInv;
                                self.custom_height = piece_height_of(PIECES[self.piece_idx].0);
                                self.custom_angle = SLOPE_ANGLE_DEFAULT;
                                self.custom_corner = false;
                            }

                            ui.add_space(8.0);
                            ui.label(egui::RichText::new("TAILLE").strong().small());
                            // bouton presets -> popup
                            let preset_label = if self.custom_active {
                                "📐 Tailles prédéfinies  ▶".to_string()
                            } else {
                                format!("📐 {}  ▶", PIECES[self.piece_idx].0)
                            };
                            if ui
                                .add_sized([225.0, 30.0], egui::Button::new(preset_label).fill(bl(BL_DBG)))
                                .clicked()
                            {
                                self.size_popup_open = true;
                            }
                            // saisie libre des dimensions (largeur parfois bloquée par
                            // les règles de catégorie, ex. Technic Bar = 1 🔒)
                            ui.add_space(4.0);
                            ui.label("Ou saisir les dimensions (studs) :");
                            let rules = category_rules(self.current_kind());
                            ui.horizontal(|ui| {
                                ui.label("Largeur");
                                // largeur bloquée par les règles de catégorie
                                // ou par la variante « Technic » (plaques 2xN)
                                let lock_w = rules.lock_width.or(if self.technic
                                    && self.current_kind() == Kind::Plate
                                {
                                    Some(2)
                                } else {
                                    None
                                });
                                if let Some(lw) = lock_w {
                                    self.custom_w = lw;
                                    ui.add_enabled(
                                        false,
                                        egui::DragValue::new(&mut self.custom_w).range(1..=GRID_W),
                                    );
                                    ui.label("🔒");
                                } else {
                                    let resp =
                                        ui.add(egui::DragValue::new(&mut self.custom_w).range(1..=GRID_W));
                                    if resp.changed() {
                                        if self.custom_corner {
                                            // double pente : largeur minimale 2 studs
                                            self.custom_w = self.custom_w.max(2);
                                        }
                                        self.custom_active = true;
                                    }
                                }
                                ui.label("Longueur");
                                if let Some(lh) = rules.lock_length {
                                    self.custom_h = lh;
                                    ui.add_enabled(
                                        false,
                                        egui::DragValue::new(&mut self.custom_h).range(1..=GRID_H),
                                    );
                                    ui.label("🔒");
                                } else {
                                    let resp = ui.add(egui::DragValue::new(&mut self.custom_h).range(1..=GRID_H));
                                    if resp.changed() {
                                        if self.custom_corner {
                                            // double pente : longueur minimale 2 studs
                                            self.custom_h = self.custom_h.max(2);
                                        }
                                        self.custom_active = true;
                                    }
                                }
                            });
                            // hauteur paramétrable pour les pentes (normales et
                            // inversées) et les clôtures (3185 = 2 briques,
                            // 3633 = 1 brique, suffixe « h<N> »)
                            let ck_ui = self.current_kind();
                            // pente double 3300 : taille et forme fixes (2x2,
                            // hauteur 7/12 de brique) — pas de réglages
                            let pd_ui = is_pente_double(&self.selected_piece());
                            if (self.category == Kind::Slope && !pd_ui) || ck_ui == Kind::Fence {
                                ui.horizontal(|ui| {
                                    ui.label("Hauteur");
                                    let resp = ui.add(
                                        egui::DragValue::new(&mut self.custom_height)
                                            .range(0.5..=6.0)
                                            .speed(0.1),
                                    );
                                    if resp.changed() {
                                        self.custom_height =
                                            (self.custom_height * 10.0).round() / 10.0;
                                        if !self.custom_active {
                                            // synchroniser la taille avec le preset courant
                                            let (w, h, _) =
                                                piece_dims(&PIECES[self.piece_idx].0, 0);
                                            self.custom_w = w;
                                            self.custom_h = h;
                                        }
                                        self.custom_active = true;
                                    }
                                    ui.label("brique(s)");
                                    if self.category == Kind::Slope
                                        && !pd_ui
                                        && ui.checkbox(&mut self.custom_inv, "🔻 Inversée").changed()
                                    {
                                        if !self.custom_active {
                                            let (w, h, _) =
                                                piece_dims(&PIECES[self.piece_idx].0, 0);
                                            self.custom_w = w;
                                            self.custom_h = h;
                                        }
                                        self.custom_active = true;
                                    }
                                });
                            }
                            if self.category == Kind::Slope && !pd_ui {
                                // angle de rampe paramétrable (pentes raides type 45° et +)
                                ui.horizontal(|ui| {
                                    ui.label("Angle rampe");
                                    let resp = ui.add(
                                        egui::DragValue::new(&mut self.custom_angle)
                                            .range(15.0..=85.0)
                                            .speed(1.0),
                                    );
                                    if resp.changed() {
                                        self.custom_angle = self.custom_angle.round();
                                        if !self.custom_active {
                                            // synchroniser la taille avec le preset courant
                                            let (w, h, _) =
                                                piece_dims(&PIECES[self.piece_idx].0, 0);
                                            self.custom_w = w;
                                            self.custom_h = h;
                                        }
                                        self.custom_active = true;
                                    }
                                    ui.label("°");
                                });
                                // double rampe (pente « coin ») : plat 1×1 au
                                // coin, pentes sur les faces avant et droite
                                ui.horizontal(|ui| {
                                    if ui
                                        .checkbox(&mut self.custom_corner, "◩ Double pente (coin)")
                                        .changed()
                                    {
                                        if !self.custom_active {
                                            // synchroniser la taille avec le preset courant
                                            let (w, h, _) =
                                                piece_dims(&PIECES[self.piece_idx].0, 0);
                                            self.custom_w = w;
                                            self.custom_h = h;
                                        }
                                        if self.custom_corner {
                                            // il faut au moins 2×2 studs :
                                            // plat 1×1 + une rampe de chaque côté
                                            self.custom_w = self.custom_w.max(2);
                                            self.custom_h = self.custom_h.max(2);
                                        }
                                        self.custom_active = true;
                                    }
                                });
                            }
                            // hauteur figée par le mode brique/plaque (catégories fusionnées)
                            if self.category == Kind::Brick || self.category == Kind::Round {
                                ui.horizontal(|ui| {
                                    ui.label("Hauteur");
                                    let h_label = if self.plate_mode { "1/3 🔒" } else { "1 🔒" };
                                    ui.add_enabled(false, egui::Button::new(h_label));
                                    let toggle = if self.category == Kind::Round {
                                        if self.plate_mode {
                                            "○ Passer en rond"
                                        } else {
                                            "○ Passer en plaque ronde"
                                        }
                                    } else if self.plate_mode {
                                        "▣ Passer en brique"
                                    } else {
                                        "▪ Passer en plaque"
                                    };
                                    if ui.button(toggle).clicked() {
                                        self.plate_mode = !self.plate_mode;
                                        self.custom_active = true;
                                    }
                                });
                            }
                            // option « lisse » (sans tenons) pour les plaques
                            let ck = self.current_kind();
                            if matches!(ck, Kind::Plate | Kind::RoundPlate) {
                                ui.horizontal(|ui| {
                                    if ui
                                        .checkbox(&mut self.lisse, "⬜ Lisse (sans tenons)")
                                        .changed()
                                        && !self.custom_active
                                    {
                                        // basculer vers la variante lisse / à tenons
                                        // de la pièce preset courante
                                        let (w, h, k) = piece_dims(&PIECES[self.piece_idx].0, 0);
                                        if let Some(i) = PIECES.iter().position(|(_, d)| {
                                            d.w == w && d.h == h && d.kind == k && d.smooth == self.lisse
                                        }) {
                                            self.piece_idx = i;
                                            self.technic = is_plaque_technic(PIECES[i].0);
                                        }
                                    }
                                });
                            }
                            // option « Technic » (trous verticaux entre les
                            // tenons) pour les plaques : largeur bloquée à 2,
                            // longueur libre (variantes 2xN type 32001)
                            if ck == Kind::Plate {
                                ui.horizontal(|ui| {
                                    if ui
                                        .checkbox(&mut self.technic, "🔧 Technic (trous verticaux)")
                                        .changed()
                                    {
                                        if !self.custom_active {
                                            // basculer vers la variante Technic /
                                            // ordinaire du preset courant ; à
                                            // défaut passer en taille libre
                                            let (w, h, k) =
                                                piece_dims(&PIECES[self.piece_idx].0, 0);
                                            if let Some(i) = PIECES.iter().position(|(n, d)| {
                                                d.w == w
                                                    && d.h == h
                                                    && d.kind == k
                                                    && is_plaque_technic(n) == self.technic
                                                    && d.smooth == self.lisse
                                            }) {
                                                self.piece_idx = i;
                                            } else {
                                                self.custom_w = if self.technic { 2 } else { w };
                                                self.custom_h = h;
                                                self.custom_active = true;
                                            }
                                        } else if self.technic {
                                            self.custom_w = 2;
                                        }
                                    }
                                });
                            }
                            // option « trous sous les tenons » pour les Technic Bar
                            // (en 1x1 : un seul tenon, donc un seul trou possible)
                            let cur_len = if self.custom_active {
                                apply_category_rules(ck, self.custom_w, self.custom_h).1
                            } else {
                                piece_dims(&PIECES[self.piece_idx].0, 0).1
                            };
                            if ck == Kind::Technic {
                                let label = if cur_len == 1 {
                                    "◎ 1 trou (sous le tenon)"
                                } else {
                                    "◎ 2 trous (sous les tenons)"
                                };
                                ui.horizontal(|ui| {
                                    if ui
                                        .checkbox(&mut self.trous2, label)
                                        .changed()
                                        && !self.custom_active
                                    {
                                        // basculer vers la variante à 1 ou 2 trous du
                                        // preset courant ; à défaut, passer en taille
                                        // libre (le suffixe « (2 trous) » est parsé)
                                        let (w, h, k) = piece_dims(&PIECES[self.piece_idx].0, 0);
                                        if let Some(i) = variant_preset_index(w, h, k, self.trous2)
                                        {
                                            self.piece_idx = i;
                                        } else {
                                            self.custom_w = w;
                                            self.custom_h = h;
                                            self.custom_active = true;
                                        }
                                    }
                                });
                            }

                            ui.add_space(8.0);
                            ui.label("Couleur");
                            egui::Grid::new("color_grid")
                                .spacing(egui::vec2(4.0, 4.0))
                                .show(ui, |ui| {
                                    for (i, (name, hex)) in LEGO_COLORS.iter().enumerate() {
                                        if i > 0 && i % 7 == 0 {
                                            ui.end_row();
                                        }
                                        let (rect, resp) = ui.allocate_exact_size(
                                            egui::vec2(28.0, 28.0),
                                            egui::Sense::click(),
                                        );
                                        let resp = resp.on_hover_text(*name);
                                        ui.painter().rect_filled(
                                            rect,
                                            egui::CornerRadius::ZERO,
                                            hex_to_color32(hex),
                                        );
                                        let stroke = if i == self.color_idx {
                                            Stroke::new(3.0_f32, bl(BL_YELLOW))
                                        } else {
                                            Stroke::new(1.0_f32, bl(BL_BLACK))
                                        };
                                        ui.painter().rect_stroke(
                                            rect,
                                            egui::CornerRadius::ZERO,
                                            stroke,
                                            egui::StrokeKind::Middle,
                                        );
                                        if resp.clicked() {
                                            self.color_idx = i;
                                        }
                                    }
                                });

                            // petit aperçu 2D de la pièce en cours
                            let piece_name = self.selected_piece();
                            let (pw, ph, pkind) = piece_dims(&piece_name, self.rot);
                            let (preview_rect, _) =
                                ui.allocate_exact_size(egui::vec2(225.0, 84.0), egui::Sense::hover());
                            ui.painter().rect_filled(
                                preview_rect,
                                egui::CornerRadius::ZERO,
                                Color32::from_rgb(0x21, 0x21, 0x21),
                            );
                            draw_piece_preview(
                                ui,
                                preview_rect,
                                pw,
                                ph,
                                pkind,
                                hex_to_color32(color_hex(self.selected_color())),
                                self.rot,
                                piece_smooth(&piece_name),
                                &piece_name,
                            );
                            ui.label(format!(
                                "{} — empreinte {pw}×{ph} studs, hauteur {} brique",
                                piece_name,
                                &height_label(piece_height_of(&piece_name))
                            ));


                            ui.add_space(8.0);
                            if !self.status.is_empty() {
                                let color = if self.status_error { bl(BL_RED) } else { bl(BL_GREEN) };
                                ui.colored_label(color, &self.status);
                            }
                        }
                    }
                });
        }
        if collapse_left {
            self.show_left = false;
        }

        // ----- Panneau latéral droit : inventaire (redimensionnable et repliable) -----
        let mut collapse_right = false;
        if self.show_right && self.main_tab == MainTab::Builder {
            egui::SidePanel::right("inventory")
                .default_width(290.0)
                .resizable(true)
                .show(ctx, |ui| {
                    // en-tête : titre + bouton « Replier » directement sur le menu
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("📦 INVENTAIRE").strong().small());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .small_button("Replier ▶")
                                .on_hover_text(
                                    "Replier ce panneau (rouvrir via le menu 👁 Affichage de la barre d'outils)",
                                )
                                .clicked()
                            {
                                collapse_right = true;
                            }
                        });
                    });
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        ui.selectable_value(&mut self.list_tab, ListView::Pieces, "📋 Posées");
                        ui.selectable_value(&mut self.list_tab, ListView::Used, "📊 Utilisées");
                        ui.label(format!("({})", self.model.len()));
                    });
                    ui.separator();
                    egui::ScrollArea::vertical().show(ui, |ui| match self.list_tab {
                        ListView::Pieces => {
                            if self.model.is_empty() {
                                ui.label("Aucune pièce pour le moment. Choisissez une pièce et cliquez sur la grille !");
                            } else {
                                // regroupement par couche (z3 en tiers de
                                // brique) : chaque groupe est dépliable /
                                // repliable (état mémorisé par egui via
                                // id_salt, tous dépliés au départ)
                                let mut groups: std::collections::BTreeMap<
                                    i32,
                                    Vec<(usize, String, String, i32, i32)>,
                                > = std::collections::BTreeMap::new();
                                for (i, p) in self.model.iter().enumerate() {
                                    groups.entry(p.z3()).or_default().push((
                                        i,
                                        p.piece_type.clone(),
                                        p.color.clone(),
                                        p.x,
                                        p.y,
                                    ));
                                }
                                for (z3, mut pieces) in groups {
                                    pieces.sort_by_key(|t| (t.4, t.3)); // y puis x
                                    let header = format!(
                                        "📚 Couche {} — {} pièce{}",
                                        format_layer(z3),
                                        pieces.len(),
                                        if pieces.len() > 1 { "s" } else { "" }
                                    );
                                    egui::CollapsingHeader::new(header)
                                        .default_open(true)
                                        .id_salt(("inventaire_couche", z3))
                                        .show(ui, |ui| {
                                            egui::Grid::new(("pieces_grid", z3))
                                                .striped(true)
                                                .show(ui, |ui| {
                                                    ui.strong("Pièce");
                                                    ui.strong("Couleur");
                                                    ui.strong("Position");
                                                    ui.end_row();
                                                    for (idx, nom, couleur, px, py) in pieces {
                                                        // ligne cliquable :
                                                        // montre la pièce dans
                                                        // la vue 2D (couche
                                                        // active + contour
                                                        // jaune de repérage)
                                                        let sel = self.focus == Some(idx);
                                                        let mut clicked = false;
                                                        clicked |= ui
                                                            .selectable_label(sel, &nom)
                                                            .on_hover_text(
                                                                "Cliquez pour montrer cette pièce dans la vue 2D",
                                                            )
                                                            .clicked();
                                                        clicked |= ui
                                                            .selectable_label(sel, &couleur)
                                                            .clicked();
                                                        clicked |= ui
                                                            .selectable_label(
                                                                sel,
                                                                format!("{},{}", px, py),
                                                            )
                                                            .clicked();
                                                        if clicked {
                                                            self.focus = Some(idx);
                                                            self.layer = z3; // la vue suit la couche
                                                            self.view_3d = false; // et passe en 2D
                                                        }
                                                        ui.end_row();
                                                    }
                                                });
                                        });
                                }
                            }
                        }
                        ListView::Used => {
                            let parts = parts_list(&self.model);
                            if parts.is_empty() {
                                ui.label("Aucune pièce utilisée pour le moment.");
                            } else {
                                egui::Grid::new("used_grid").striped(true).show(ui, |ui| {
                                    ui.strong("Pièce");
                                    ui.strong("Couleur");
                                    ui.strong("Qté");
                                    ui.end_row();
                                    for (t, c, q) in &parts {
                                        ui.label(t);
                                        ui.label(c);
                                        ui.label(q.to_string());
                                        ui.end_row();
                                    }
                                });
                                let total: u32 = parts.iter().map(|(_, _, q)| q).sum();
                                ui.label(format!(
                                    "{} pièce(s) utilisée(s) — {} référence(s).",
                                    total,
                                    parts.len()
                                ));
                            }
                        }
                    });
                });
        }
        if collapse_right {
            self.show_right = false;
        }

        // ----- Panneau central : atelier (canvas) ou page stock -----
        egui::CentralPanel::default().show(ctx, |ui| match self.main_tab {
            MainTab::Builder => {
                if self.view_3d {
                    self.show_3d(ui);
                } else {
                    self.show_2d(ui);
                }
            }
            MainTab::Creation => self.show_creation_page(ui),
            MainTab::Stock => self.show_stock_page(ui),
        });

        // ----- Popup de choix de la taille (presets) -----
        if self.size_popup_open {
            let mut open = true;
            let mut chosen: Option<usize> = None;
            let cat = self.category;
            let cur_color = self.selected_color().to_string();
            egui::Window::new(format!("📐 Taille — {}", category_label(cat)))
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                .show(ctx, |ui| {
                    let indices = category_indices(cat);
                    egui::Grid::new("size_grid")
                        .spacing(egui::vec2(10.0, 10.0))
                        .show(ui, |ui| {
                            for (n, &i) in indices.iter().enumerate() {
                                if n > 0 && n % 4 == 0 {
                                    ui.end_row();
                                }
                                ui.vertical(|ui| {
                                    let (w, h, pkind) = piece_dims(PIECES[i].0, 0);
                                    let (r, _) = ui.allocate_exact_size(
                                        egui::vec2(72.0, 72.0),
                                        egui::Sense::hover(),
                                    );
                                    draw_piece_preview(
                                        ui,
                                        r,
                                        w,
                                        h,
                                        pkind,
                                        hex_to_color32(color_hex(&cur_color)),
                                        0,
                                        PIECES[i].1.smooth,
                                        PIECES[i].0,
                                    );
                                    let short = PIECES[i]
                                        .0
                                        .replace("Plaque ronde ", "")
                                        .replace("Sloped Brick ", "")
                                        .replace("Technic Bar ", "")
                                        .replace("Brique ", "")
                                        .replace("Plaque ", "")
                                        .replace("Rond ", "")
                                        .replace("Pente ", "")
                                        .replace("Phare ", "")
                                        .replace("Technic ", "");
                                    if ui.button(short).clicked() {
                                        chosen = Some(i);
                                    }
                                });
                            }
                        });
                });
            if let Some(i) = chosen {
                self.piece_idx = i;
                self.plate_mode = matches!(PIECES[i].1.kind, Kind::Plate | Kind::RoundPlate);
                self.lisse = PIECES[i].1.smooth;
                self.technic = is_plaque_technic(PIECES[i].0);
                self.trous2 = PIECES[i].1.stud_holes;
                self.custom_inv = PIECES[i].1.kind == Kind::SlopeInv;
                // hauteur du preset (suffixe « h<N> » ou défaut du type) pour
                // rester cohérent si l'utilisateur passe en saisie libre
                self.custom_height = piece_height_of(PIECES[i].0);
                self.custom_angle = SLOPE_ANGLE_DEFAULT;
                self.custom_corner = false;
                self.custom_active = false;
                self.size_popup_open = false;
            } else {
                self.size_popup_open = open;
            }
        }
    }
}

/// Dessine une pièce en 3D (toutes catégories) dans la projection `iso`.
/// Factorisé depuis show_3d pour être réutilisé par l'aperçu 3D (onglet Création).
/// Empreinte rapide du modèle pour invalider le cache du maillage 3D GPU.
fn model_hash(model: &[Placement]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    model.len().hash(&mut h);
    for p in model {
        p.id.hash(&mut h);
        p.piece_type.hash(&mut h);
        p.color.hash(&mut h);
        p.x.hash(&mut h);
        p.y.hash(&mut h);
        p.layer.hash(&mut h);
        p.sub.hash(&mut h);
        p.rot.hash(&mut h);
    }
    h.finish()
}

/// Décals 3D d'une arche : ouverture en arc sombre (demi-ellipse) sur les
/// faces ±x visibles — le tunnel traverse l'épaisseur de 1 stud.
/// Arche (Kind::Arch / ArchTall) en vue 3D iso : VRAI tunnel traversant
/// selon x local. La pièce est construite en tranches verticales le long
/// de y, chacune allant du profil de l'arc (demi-ellipse centrée en
/// (hl/2, z0)) jusqu'au dessus z1 — le passage reste libre et on voit à
/// travers (plus de décalque sombre sur une boîte pleine).
fn draw_arch_3d(
    painter: &egui::Painter,
    p: &Placement,
    wl: i32,
    hl: i32,
    z0: f32,
    z1: f32,
    color: Color32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
) {
    let d = piece_def(&p.piece_type).expect("pièce inconnue");
    let (wlf, hlf) = (wl as f32, hl as f32);
    let bh = z1 - z0;
    let mp = |lx: f32, ly: f32, lz: f32| {
        let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx, ly);
        iso(bx, by, lz)
    };
    let face_shade = |nx: f32, ny: f32, nz: f32| -> Option<i32> {
        let (rx, ry) = rot_normal(p.rot, nx, ny);
        let rnx = rx * c - ry * s;
        let rny = rx * s + ry * c;
        if rnx + rny + VIEW_Z * nz <= 0.0 {
            return None;
        }
        Some(if nx == 0.0 && ny == 0.0 {
            0
        } else if rnx.abs() >= rny.abs() {
            -12
        } else {
            -25
        })
    };
    // boîte locale axis-alignée : 5 faces SANS trait (pas de dessous — la
    // voûte du tunnel, normale -z, n'est jamais visible depuis une caméra
    // au-dessus) ; le contour est tracé explicitement après les tranches
    // pour éviter les lignes internes entre tranches
    let draw_box = |lx0: f32, ly0: f32, lx1: f32, ly1: f32, za: f32, zb: f32| {
        let faces: [((f32, f32, f32), [Pos2; 4]); 5] = [
            (
                (0.0, 0.0, 1.0),
                [mp(lx0, ly0, zb), mp(lx1, ly0, zb), mp(lx1, ly1, zb), mp(lx0, ly1, zb)],
            ),
            (
                (1.0, 0.0, 0.0),
                [mp(lx1, ly0, zb), mp(lx1, ly1, zb), mp(lx1, ly1, za), mp(lx1, ly0, za)],
            ),
            (
                (-1.0, 0.0, 0.0),
                [mp(lx0, ly0, zb), mp(lx0, ly1, zb), mp(lx0, ly1, za), mp(lx0, ly0, za)],
            ),
            (
                (0.0, 1.0, 0.0),
                [mp(lx0, ly1, zb), mp(lx1, ly1, zb), mp(lx1, ly1, za), mp(lx0, ly1, za)],
            ),
            (
                (0.0, -1.0, 0.0),
                [mp(lx0, ly0, zb), mp(lx1, ly0, zb), mp(lx1, ly0, za), mp(lx0, ly0, za)],
            ),
        ];
        for ((nx, ny, nz), quad) in faces {
            if let Some(sh) = face_shade(nx, ny, nz) {
                painter.add(egui::Shape::convex_polygon(
                    quad.to_vec(),
                    shade(color, sh),
                    Stroke::NONE,
                ));
            }
        }
    };
    // profil de l'arc : demi-ellipse de rayons rx (selon y) et rz (selon z)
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
    // tranches : pieds pleins + N tranches dans la portée de l'arc
    const N: i32 = 48;
    let y_g = hlf / 2.0 - rx;
    let y_d = hlf / 2.0 + rx;
    let mut tranches: Vec<(f32, f32, f32)> = Vec::new(); // (ly0, ly1, za)
    if y_g > 0.0 {
        tranches.push((0.0, y_g, z0));
    }
    for i in 0..N {
        let ya = y_g + (y_d - y_g) * i as f32 / N as f32;
        let yb = y_g + (y_d - y_g) * (i + 1) as f32 / N as f32;
        tranches.push((ya, yb, z0 + hauteur_arc((ya + yb) / 2.0)));
    }
    if y_d < hlf {
        tranches.push((y_d, hlf, z0));
    }
    // tri du plus lointain au plus proche (profondeur caméra du centre,
    // hors z commun à toutes les tranches)
    let depth = |ly: f32| {
        let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, wlf / 2.0, ly);
        let rx2 = bx * c - by * s;
        let ry2 = bx * s + by * c;
        rx2 + ry2
    };
    tranches.sort_by(|a, b| {
        depth((a.0 + a.1) / 2.0).total_cmp(&depth((b.0 + b.1) / 2.0))
    });
    for (ya, yb, za) in tranches {
        if z1 - za > 1e-4 {
            draw_box(0.0, ya, wlf, yb, za, z1);
        }
    }
    // contour explicite par-dessus les tranches (sans trait) : dessus
    // plein (rectangle convexe) puis arêtes des faces visibles
    let stylo_arc = Stroke::new(1.0_f32, bl(BL_BLACK));
    if let Some(sh) = face_shade(0.0, 0.0, 1.0) {
        painter.add(egui::Shape::convex_polygon(
            vec![
                mp(0.0, 0.0, z1),
                mp(wlf, 0.0, z1),
                mp(wlf, hlf, z1),
                mp(0.0, hlf, z1),
            ],
            shade(color, sh),
            stylo_arc,
        ));
    }
    // faces ±x : contour de la face échancrée (montants, bas des pieds, arc)
    for (lx, nx) in [(0.0_f32, -1.0_f32), (wlf, 1.0_f32)] {
        if face_shade(nx, 0.0, 0.0).is_none() {
            continue;
        }
        for ly in [0.0_f32, hlf] {
            painter.line_segment([mp(lx, ly, z0), mp(lx, ly, z1)], stylo_arc);
        }
        if y_g > 0.0 {
            painter.line_segment([mp(lx, 0.0, z0), mp(lx, y_g, z0)], stylo_arc);
        }
        if y_d < hlf {
            painter.line_segment([mp(lx, y_d, z0), mp(lx, hlf, z0)], stylo_arc);
        }
        let arc: Vec<Pos2> = (0..=N)
            .map(|i| {
                let a = i as f32 / N as f32 * std::f32::consts::PI;
                mp(lx, hlf / 2.0 + rx * a.cos(), z0 + rz * a.sin())
            })
            .collect();
        for seg in arc.windows(2) {
            painter.line_segment([seg[0], seg[1]], stylo_arc);
        }
    }
    // faces ±y (extrémités) : montants et bas
    for (ly, ny) in [(0.0_f32, -1.0_f32), (hlf, 1.0_f32)] {
        if face_shade(0.0, ny, 0.0).is_none() {
            continue;
        }
        for lx in [0.0_f32, wlf] {
            painter.line_segment([mp(lx, ly, z0), mp(lx, ly, z1)], stylo_arc);
        }
        painter.line_segment([mp(0.0, ly, z0), mp(wlf, ly, z0)], stylo_arc);
    }
    // tenons sur le dessus
    if !d.smooth {
        for sx in 0..wl {
            for sy in 0..hl {
                let (bx, by) = slope_map(
                    p.x,
                    p.y,
                    p.rot,
                    d.w,
                    d.h,
                    sx as f32 + 0.5,
                    sy as f32 + 0.5,
                );
                draw_stud_3d(painter, iso, bx, by, z1, color, c, s, false);
            }
        }
    }
}

/// Plaque trouée 3176 (Kind::PlateHole) en vue 3D iso : plaque 1/3 de
/// brique avec extrémité arrondie (demi-disque de rayon w/2 en bout de y
/// local) et trou VERTICAL ⌀ 4,8 mm centré dans l'arrondi. Construite en
/// tranches verticales le long de x (profil du demi-disque, tranches
/// coupées autour du trou) : le trou est un vrai vide traversant, on voit
/// le fond à travers.
fn draw_plate_hole_3d(
    painter: &egui::Painter,
    p: &Placement,
    wl: i32,
    hl: i32,
    z0: f32,
    z1: f32,
    color: Color32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
) {
    let d = piece_def(&p.piece_type).expect("pièce inconnue");
    let (wlf, hlf) = (wl as f32, hl as f32);
    let r_arr = wlf / 2.0; // rayon de l'arrondi (demi-disque en bout de y)
    let y_arr = hlf - r_arr; // centre du demi-disque
    let r_trou = STUD_RADIUS_STUDS; // 0,3 stud = ⌀ 4,8 mm (trou Technic)
    let y_trou = hlf - r_arr / 2.0; // centre du trou (milieu de l'arrondi)
    let mp = |lx: f32, ly: f32, lz: f32| {
        let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx, ly);
        iso(bx, by, lz)
    };
    let face_shade = |nx: f32, ny: f32, nz: f32| -> Option<i32> {
        let (rx, ry) = rot_normal(p.rot, nx, ny);
        let rnx = rx * c - ry * s;
        let rny = rx * s + ry * c;
        if rnx + rny + VIEW_Z * nz <= 0.0 {
            return None;
        }
        Some(if nx == 0.0 && ny == 0.0 {
            0
        } else if rnx.abs() >= rny.abs() {
            -12
        } else {
            -25
        })
    };
    // boîte locale axis-alignée : 5 faces SANS trait (contour explicite
    // tracé après, pour éviter les lignes internes entre tranches)
    let draw_box = |lx0: f32, ly0: f32, lx1: f32, ly1: f32, za: f32, zb: f32| {
        let faces: [((f32, f32, f32), [Pos2; 4]); 5] = [
            (
                (0.0, 0.0, 1.0),
                [mp(lx0, ly0, zb), mp(lx1, ly0, zb), mp(lx1, ly1, zb), mp(lx0, ly1, zb)],
            ),
            (
                (1.0, 0.0, 0.0),
                [mp(lx1, ly0, zb), mp(lx1, ly1, zb), mp(lx1, ly1, za), mp(lx1, ly0, za)],
            ),
            (
                (-1.0, 0.0, 0.0),
                [mp(lx0, ly0, zb), mp(lx0, ly1, zb), mp(lx0, ly1, za), mp(lx0, ly0, za)],
            ),
            (
                (0.0, 1.0, 0.0),
                [mp(lx0, ly1, zb), mp(lx1, ly1, zb), mp(lx1, ly1, za), mp(lx0, ly1, za)],
            ),
            (
                (0.0, -1.0, 0.0),
                [mp(lx0, ly0, zb), mp(lx1, ly0, zb), mp(lx1, ly0, za), mp(lx0, ly0, za)],
            ),
        ];
        for ((nx, ny, nz), quad) in faces {
            if let Some(sh) = face_shade(nx, ny, nz) {
                painter.add(egui::Shape::convex_polygon(
                    quad.to_vec(),
                    shade(color, sh),
                    Stroke::NONE,
                ));
            }
        }
    };
    // profil du dessus : y max à abscisse x (rectangle + demi-disque)
    let y_max = |x: f32| -> f32 {
        let dx = x - wlf / 2.0;
        y_arr + (r_arr * r_arr - dx * dx).max(0.0).sqrt()
    };
    // tranches le long de x, coupées autour du trou vertical
    const N: i32 = 48;
    let mut boites: Vec<(f32, f32, f32, f32)> = Vec::new(); // (xa, xb, ya, yb)
    for i in 0..N {
        let xa = wlf * i as f32 / N as f32;
        let xb = wlf * (i + 1) as f32 / N as f32;
        let xm = (xa + xb) / 2.0;
        let ym = y_max(xm);
        let dx = xm - wlf / 2.0;
        if dx.abs() < r_trou {
            let dy = (r_trou * r_trou - dx * dx).sqrt();
            if y_trou - dy > 1e-4 {
                boites.push((xa, xb, 0.0, (y_trou - dy).min(ym)));
            }
            if ym - (y_trou + dy) > 1e-4 {
                boites.push((xa, xb, y_trou + dy, ym));
            }
        } else if ym > 1e-4 {
            boites.push((xa, xb, 0.0, ym));
        }
    }
    // tri du plus lointain au plus proche (profondeur caméra du centre)
    let depth = |x: f32, y: f32| {
        let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, x, y);
        let rx2 = bx * c - by * s;
        let ry2 = bx * s + by * c;
        rx2 + ry2
    };
    boites.sort_by(|a, b| {
        depth((a.0 + a.1) / 2.0, (a.2 + a.3) / 2.0)
            .total_cmp(&depth((b.0 + b.1) / 2.0, (b.2 + b.3) / 2.0))
    });
    for (xa, xb, ya, yb) in &boites {
        draw_box(*xa, *ya, *xb, *yb, z0, z1);
    }
    // contour explicite par-dessus les tranches
    let stylo = Stroke::new(1.0_f32, bl(BL_BLACK));
    // bord supérieur de l'empreinte (visible en entier depuis une caméra
    // au-dessus) : rectangle + arc du demi-disque, à z1
    let mut bord: Vec<Pos2> = vec![mp(0.0, 0.0, z1), mp(wlf, 0.0, z1), mp(wlf, y_arr, z1)];
    const NA: i32 = 24;
    for i in 0..=NA {
        let a = i as f32 / NA as f32 * std::f32::consts::PI;
        bord.push(mp(wlf / 2.0 + r_arr * a.cos(), y_arr + r_arr * a.sin(), z1));
    }
    bord.push(mp(0.0, y_arr, z1));
    bord.push(mp(0.0, 0.0, z1));
    for seg in bord.windows(2) {
        painter.line_segment([seg[0], seg[1]], stylo);
    }
    // cercle du trou sur le dessus (bord du vide)
    let cercle: Vec<Pos2> = (0..=48)
        .map(|i| {
            let a = i as f32 / 48.0 * std::f32::consts::TAU;
            mp(
                wlf / 2.0 + r_trou * a.cos(),
                y_trou + r_trou * a.sin(),
                z1,
            )
        })
        .collect();
    for seg in cercle.windows(2) {
        painter.line_segment([seg[0], seg[1]], stylo);
    }
    // arêtes verticales visibles (coin dont une face adjacente est visible)
    for (cx, cy, nx, ny) in [
        (0.0_f32, 0.0_f32, -1.0_f32, -1.0_f32),
        (wlf, 0.0, 1.0, -1.0),
        (0.0, y_arr, -1.0, 1.0),
        (wlf, y_arr, 1.0, 1.0),
    ] {
        if face_shade(nx, 0.0, 0.0).is_some() || face_shade(0.0, ny, 0.0).is_some() {
            painter.line_segment([mp(cx, cy, z0), mp(cx, cy, z1)], stylo);
        }
    }
    // bords du bas visibles (à z0)
    if face_shade(0.0, -1.0, 0.0).is_some() {
        painter.line_segment([mp(0.0, 0.0, z0), mp(wlf, 0.0, z0)], stylo);
    }
    if face_shade(-1.0, 0.0, 0.0).is_some() {
        painter.line_segment([mp(0.0, 0.0, z0), mp(0.0, y_arr, z0)], stylo);
    }
    if face_shade(1.0, 0.0, 0.0).is_some() {
        painter.line_segment([mp(wlf, 0.0, z0), mp(wlf, y_arr, z0)], stylo);
    }
    if face_shade(0.0, 1.0, 0.0).is_some() {
        let arc: Vec<Pos2> = (0..=NA)
            .map(|i| {
                let a = i as f32 / NA as f32 * std::f32::consts::PI;
                mp(wlf / 2.0 + r_arr * a.cos(), y_arr + r_arr * a.sin(), z0)
            })
            .collect();
        for seg in arc.windows(2) {
            painter.line_segment([seg[0], seg[1]], stylo);
        }
    }
    // tenons sur les rangées plates (avant l'arrondi)
    if !d.smooth {
        for sx in 0..wl {
            for sy in 0..hl {
                let lx = sx as f32 + 0.5;
                let ly = sy as f32 + 0.5;
                if ly >= y_arr {
                    continue;
                }
                let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx, ly);
                draw_stud_3d(painter, iso, bx, by, z1, color, c, s, false);
            }
        }
    }
}

/// Décals 3D d'une fenêtre 1x1 : ouvertures carrées sombres sur les faces
/// latérales visibles + tenon creux sur le dessus.
fn draw_window_decals_3d(
    painter: &egui::Painter,
    p: &Placement,
    z0: f32,
    z1: f32,
    color: Color32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
) {
    let Some(d) = piece_def(&p.piece_type) else {
        return;
    };
    let (wl, hl) = (d.w as f32, d.h as f32);
    let dark = Color32::from_rgb(30, 30, 30);
    let zc = (z0 + z1) / 2.0;
    let half = 0.25_f32; // demi-côté de l'ouverture (studs)
    let zh = (z1 - z0) * 0.3; // demi-hauteur (couches)
    for (lx, ly, nx, ny) in [
        (0.0_f32, hl / 2.0, -1.0_f32, 0.0_f32),
        (wl, hl / 2.0, 1.0, 0.0),
        (wl / 2.0, 0.0, 0.0, -1.0),
        (wl / 2.0, hl, 0.0, 1.0),
    ] {
        let rnx = nx * c - ny * s;
        let rny = nx * s + ny * c;
        if rnx + rny <= 0.0 {
            continue;
        }
        let (ux, uy) = if nx != 0.0 { (0.0_f32, 1.0_f32) } else { (1.0, 0.0) };
        let quad = [
            (lx - ux * half, ly - uy * half, zc - zh),
            (lx + ux * half, ly + uy * half, zc - zh),
            (lx + ux * half, ly + uy * half, zc + zh),
            (lx - ux * half, ly - uy * half, zc + zh),
        ];
        let poly: Vec<Pos2> = quad
            .iter()
            .map(|(qx, qy, qz)| {
                let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, *qx, *qy);
                iso(bx, by, *qz)
            })
            .collect();
        painter.add(egui::Shape::convex_polygon(poly, dark, Stroke::NONE));
    }
    // tenon creux sur le dessus
    let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, wl / 2.0, hl / 2.0);
    draw_stud_3d(painter, iso, bx, by, z1, color, c, s, true);
}

/// Décals 3D d'une porte : rainures verticales sur les grandes faces ±x
/// visibles + pastille de gond sur le bord à mi-hauteur.
/// Porte (Kind::Door) en vue 3D iso, façon pièce réelle Lego 60596 :
/// cadre (deux montants latéraux + linteau supérieur, 1 tenon d'épaisseur)
/// et panneau central plus fin (DOOR_PANEL_T) en retrait, avec rainures
/// verticales sur le panneau et gond sur le montant -y. Les boîtes sont
/// dessinées dans le repère local de la pièce (tourné par p.rot), avec le
/// même culling/ombrage que le chemin générique de draw_piece_3d.
#[allow(clippy::too_many_arguments)]
fn draw_door_3d(
    painter: &egui::Painter,
    p: &Placement,
    wl: i32,
    hl: i32,
    z0: f32,
    z1: f32,
    color: Color32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
    cell: f32,
) {
    let d = piece_def(&p.piece_type).expect("pièce inconnue");
    let (wlf, hlf) = (wl as f32, hl as f32);
    let stroke = Stroke::new(1.0_f32, bl(BL_BLACK));
    // point local (repère pièce) -> écran
    let mp = |lx: f32, ly: f32, lz: f32| {
        let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx, ly);
        iso(bx, by, lz)
    };
    // normale locale -> monde (rotation pièce) puis plateau (c, s) ;
    // renvoie l'ombrage si la face est tournée vers la caméra
    let face_shade = |nx: f32, ny: f32, nz: f32| -> Option<i32> {
        let (rx, ry) = rot_normal(p.rot, nx, ny);
        let rnx = rx * c - ry * s;
        let rny = rx * s + ry * c;
        if rnx + rny + VIEW_Z * nz <= 0.0 {
            return None;
        }
        Some(if nx == 0.0 && ny == 0.0 {
            0 // dessus plat
        } else if rnx.abs() >= rny.abs() {
            -12
        } else {
            -25
        })
    };
    // boîte locale axis-alignée : 5 faces (pas de dessous), culling + ombrage
    let draw_box = |lx0: f32, ly0: f32, lx1: f32, ly1: f32, za: f32, zb: f32, teinte: i32| {
        let faces: [((f32, f32, f32), [Pos2; 4]); 5] = [
            (
                (0.0, 0.0, 1.0),
                [mp(lx0, ly0, zb), mp(lx1, ly0, zb), mp(lx1, ly1, zb), mp(lx0, ly1, zb)],
            ),
            (
                (1.0, 0.0, 0.0),
                [mp(lx1, ly0, zb), mp(lx1, ly1, zb), mp(lx1, ly1, za), mp(lx1, ly0, za)],
            ),
            (
                (-1.0, 0.0, 0.0),
                [mp(lx0, ly0, zb), mp(lx0, ly1, zb), mp(lx0, ly1, za), mp(lx0, ly0, za)],
            ),
            (
                (0.0, 1.0, 0.0),
                [mp(lx0, ly1, zb), mp(lx1, ly1, zb), mp(lx1, ly1, za), mp(lx0, ly1, za)],
            ),
            (
                (0.0, -1.0, 0.0),
                [mp(lx0, ly0, zb), mp(lx1, ly0, zb), mp(lx1, ly0, za), mp(lx0, ly0, za)],
            ),
        ];
        for ((nx, ny, nz), quad) in faces {
            if let Some(sh) = face_shade(nx, ny, nz) {
                painter.add(egui::Shape::convex_polygon(
                    quad.to_vec(),
                    shade(color, sh + teinte),
                    stroke,
                ));
            }
        }
    };
    let post = DOOR_POST_W;
    let lintel = DOOR_LINTEL_H;
    let px0 = (wlf - DOOR_PANEL_T) / 2.0;
    let px1 = wlf - px0;
    // montants latéraux (sous le linteau) puis linteau pleine empreinte
    draw_box(0.0, 0.0, wlf, post, z0, z1 - lintel, 0);
    draw_box(0.0, hlf - post, wlf, hlf, z0, z1 - lintel, 0);
    draw_box(0.0, 0.0, wlf, hlf, z1 - lintel, z1, 0);
    // panneau central plus fin, en retrait (un peu plus sombre)
    draw_box(px0, post, px1, hlf - post, z0, z1 - lintel, -6);
    // rainures verticales du panneau sur ses faces ±x visibles
    for (fx, nx) in [(px1, 1.0_f32), (px0, -1.0_f32)] {
        if face_shade(nx, 0.0, 0.0).is_none() {
            continue;
        }
        let mut k = 1;
        while (k as f32) * 0.5 < hlf - post {
            let ly = (k as f32) * 0.5;
            if ly > post && ly < hlf - post {
                painter.line_segment(
                    [mp(fx, ly, z0 + 0.05), mp(fx, ly, z1 - lintel - 0.05)],
                    Stroke::new(1.0_f32, shade(color, -45)),
                );
            }
            k += 1;
        }
    }
    // gond : pastille sur la face externe du montant -y, à mi-hauteur
    if face_shade(0.0, -1.0, 0.0).is_some() {
        let cc = mp(wlf / 2.0, 0.0, (z0 + z1) / 2.0);
        let r = (0.12 * cell).max(2.0);
        painter.circle_filled(cc, r, shade(color, -60));
        painter.circle_stroke(cc, r, Stroke::new(1.0_f32, shade(color, -90)));
    }
}

/// Clôture à treillis (Kind::Fence, pièce 3185) en vue 3D iso : lisse
/// basse, lisse haute avec tenons, montants d'extrémité et treillis de
/// barreaux diagonaux en X, plus fins et centrés en épaisseur. Mêmes
/// conventions de culling/ombrage que draw_door_3d.
#[allow(clippy::too_many_arguments)]
fn draw_fence_3d(
    painter: &egui::Painter,
    p: &Placement,
    wl: i32,
    hl: i32,
    z0: f32,
    z1: f32,
    color: Color32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
) {
    let d = piece_def(&p.piece_type).expect("pièce inconnue");
    let (wlf, hlf) = (wl as f32, hl as f32);
    let stroke = Stroke::new(1.0_f32, bl(BL_BLACK));
    let mp = |lx: f32, ly: f32, lz: f32| {
        let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx, ly);
        iso(bx, by, lz)
    };
    let face_shade = |nx: f32, ny: f32, nz: f32| -> Option<i32> {
        let (rx, ry) = rot_normal(p.rot, nx, ny);
        let rnx = rx * c - ry * s;
        let rny = rx * s + ry * c;
        if rnx + rny + VIEW_Z * nz <= 0.0 {
            return None;
        }
        Some(if nx == 0.0 && ny == 0.0 {
            0
        } else if rnx.abs() >= rny.abs() {
            -12
        } else {
            -25
        })
    };
    // boîte locale axis-alignée : 5 faces (pas de dessous)
    let draw_box = |lx0: f32, ly0: f32, lx1: f32, ly1: f32, za: f32, zb: f32| {
        let faces: [((f32, f32, f32), [Pos2; 4]); 5] = [
            (
                (0.0, 0.0, 1.0),
                [mp(lx0, ly0, zb), mp(lx1, ly0, zb), mp(lx1, ly1, zb), mp(lx0, ly1, zb)],
            ),
            (
                (1.0, 0.0, 0.0),
                [mp(lx1, ly0, zb), mp(lx1, ly1, zb), mp(lx1, ly1, za), mp(lx1, ly0, za)],
            ),
            (
                (-1.0, 0.0, 0.0),
                [mp(lx0, ly0, zb), mp(lx0, ly1, zb), mp(lx0, ly1, za), mp(lx0, ly0, za)],
            ),
            (
                (0.0, 1.0, 0.0),
                [mp(lx0, ly1, zb), mp(lx1, ly1, zb), mp(lx1, ly1, za), mp(lx0, ly1, za)],
            ),
            (
                (0.0, -1.0, 0.0),
                [mp(lx0, ly0, zb), mp(lx1, ly0, zb), mp(lx1, ly0, za), mp(lx0, ly0, za)],
            ),
        ];
        for ((nx, ny, nz), quad) in faces {
            if let Some(sh) = face_shade(nx, ny, nz) {
                painter.add(egui::Shape::convex_polygon(
                    quad.to_vec(),
                    shade(color, sh),
                    stroke,
                ));
            }
        }
    };
    // barreau diagonal dans le plan (y, z), extrudé en x (épaisseur centrée)
    let draw_bar = |ya: f32, za: f32, yb: f32, zb: f32| {
        // direction dans le plan en studs (z converti), perpendiculaire
        let dy = yb - ya;
        let dzs = (zb - za) * LAYER_IN_STUDS;
        let len = (dy * dy + dzs * dzs).sqrt().max(1e-6);
        let (uy, uzs) = (dy / len, dzs / len);
        let (py, pzs) = (-uzs, uy);
        let t = FENCE_BAR_W / 2.0;
        let pz = pzs / LAYER_IN_STUDS; // re-converti en briques
        let x0 = (wlf - FENCE_BAR_T) / 2.0;
        let x1 = wlf - x0;
        // 4 coins du barreau dans le plan (y, z en briques)
        let corners = [
            (ya + py * t, za + pz * t),
            (yb + py * t, zb + pz * t),
            (yb - py * t, zb - pz * t),
            (ya - py * t, za - pz * t),
        ];
        // faces avant/arrière (normales ±x)
        for (x, nx) in [(x1, 1.0_f32), (x0, -1.0_f32)] {
            if let Some(sh) = face_shade(nx, 0.0, 0.0) {
                let quad = [
                    mp(x, corners[0].0, corners[0].1),
                    mp(x, corners[1].0, corners[1].1),
                    mp(x, corners[2].0, corners[2].1),
                    mp(x, corners[3].0, corners[3].1),
                ];
                painter.add(egui::Shape::convex_polygon(
                    quad.to_vec(),
                    shade(color, sh),
                    stroke,
                ));
            }
        }
        // 4 faces latérales : normales dans le plan (y, z)
        let sides = [
            ((py, pzs), 0usize, 1usize),
            ((uy, uzs), 1, 2),
            ((-py, -pzs), 2, 3),
            ((-uy, -uzs), 3, 0),
        ];
        for ((ny, nzs), i, j) in sides {
            if let Some(sh) = face_shade(0.0, ny, nzs / LAYER_IN_STUDS) {
                let quad = [
                    mp(x0, corners[i].0, corners[i].1),
                    mp(x1, corners[i].0, corners[i].1),
                    mp(x1, corners[j].0, corners[j].1),
                    mp(x0, corners[j].0, corners[j].1),
                ];
                painter.add(egui::Shape::convex_polygon(
                    quad.to_vec(),
                    shade(color, sh),
                    stroke,
                ));
            }
        }
    };
    // lisses plafonnées à 30 % de la hauteur (clôtures basses type 3633)
    let rail = FENCE_RAIL_H.min((z1 - z0) * 0.3);
    let post = FENCE_POST_W;
    let z_bot = z0 + rail;
    let z_top = z1 - rail;
    let inner = hlf - 2.0 * post;
    // profondeur caméra d'un point local (plus grand = plus proche) : permet
    // d'ordonnancer les montants lointain/proche autour des barreaux
    // (algorithme du peintre — la pièce n'est pas convexe)
    let depth = |lx: f32, ly: f32, lz: f32| {
        let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx, ly);
        let rx = bx * c - by * s;
        let ry = bx * s + by * c;
        rx + ry + VIEW_Z * lz
    };
    let z_mid = (z0 + z1) / 2.0;
    let d_post_a = depth(wlf / 2.0, post / 2.0, z_mid);
    let d_post_b = depth(wlf / 2.0, hlf - post / 2.0, z_mid);
    let draw_posters = |loin_dabord: bool| {
        if loin_dabord {
            draw_box(0.0, 0.0, wlf, post, z0 + rail, z1 - rail);
        } else {
            draw_box(0.0, hlf - post, wlf, hlf, z0 + rail, z1 - rail);
        }
    };
    // ordre de peintre : lisse basse (sol), montant lointain, barreaux,
    // montant proche, lisse haute, tenons
    draw_box(0.0, 0.0, wlf, hlf, z0, z0 + rail);
    draw_posters(d_post_a < d_post_b);
    if inner > 0.2 {
        // trame de croix en X : pas ~1,2 tenon, demi-largeur plafonnée pour
        // que les X restent distincts (treillis de la pièce réelle)
        let n_x = ((inner / 1.2).round() as i32).max(1);
        let pitch = inner / n_x as f32;
        let half = (0.42 * pitch).min(0.75);
        for i in 0..n_x {
            let cc = post + (i as f32 + 0.5) * pitch;
            draw_bar(cc - half, z_bot, cc + half, z_top); // barreau « / »
            draw_bar(cc - half, z_top, cc + half, z_bot); // barreau « \ »
        }
    }
    draw_posters(d_post_a >= d_post_b);
    draw_box(0.0, 0.0, wlf, hlf, z1 - rail, z1);
    // tenons sur la lisse haute (un par position entière de longueur)
    for k in 1..hlf as i32 {
        let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, wlf / 2.0, k as f32);
        draw_stud_3d(painter, iso, bx, by, z1, color, c, s, false);
    }
}

/// Coin local du barillet d'une charnière : (0,0) pour le mâle (tige),
/// (0,h) pour la femelle (douille) — géométrie réelle 3830/3831.
fn hinge_anchor_local(kind: Kind, d: &PieceDef) -> (f32, f32) {
    if kind == Kind::HingeMale {
        (0.0, 0.0)
    } else {
        (0.0, d.h as f32)
    }
}

/// Position plateau (x,y) de l'axe du barillet d'une charnière.
fn hinge_barrel_pos(p: &Placement) -> Option<(f32, f32)> {
    let (_, _, kind) = piece_dims(&p.piece_type, p.rot);
    if kind != Kind::HingeMale && kind != Kind::HingeFemale {
        return None;
    }
    let d = piece_def(&p.piece_type)?;
    let (lx, ly) = hinge_anchor_local(kind, &d);
    Some(slope_map(p.x, p.y, p.rot, d.w, d.h, lx, ly))
}

/// Vrai si la charnière `p` est liée à une charnière de l'autre sexe :
/// barillets coaxiaux (même position plateau à 0,01 stud près).
fn hinge_linked(model: &[Placement], p: &Placement) -> bool {
    let Some((px, py)) = hinge_barrel_pos(p) else {
        return false;
    };
    let (_, _, kind) = piece_dims(&p.piece_type, p.rot);
    model.iter().any(|q| {
        if q.id == p.id {
            return false;
        }
        let (_, _, qk) = piece_dims(&q.piece_type, q.rot);
        let opposite = (kind == Kind::HingeMale && qk == Kind::HingeFemale)
            || (kind == Kind::HingeFemale && qk == Kind::HingeMale);
        if !opposite {
            return false;
        }
        match hinge_barrel_pos(q) {
            Some((qx, qy)) => (qx - px).abs() < 0.01 && (qy - py).abs() < 0.01,
            None => false,
        }
    })
}

/// Charnière 3D (rendu logiciel) — géométrie réelle 3830/3831 : barillet
/// vertical planté AU COIN de la brique 1x2, qui dépasse du 1x2.
/// Mâle (tige) : disque plein r=0,41 sur le tiers supérieur + tige r=0,29
/// (fente de clip) sur les deux tiers inférieurs, au coin local (0,0).
/// Femelle (douille) : tube creux r=0,3..0,4 ouvert en haut au coin local
/// (0,h). Liées bout à bout (femelle en (x,y), mâle en (x,y+2), rot 0),
/// les axes coïncident au coin partagé : la tige s'emboîte dans la douille.
#[allow(clippy::too_many_arguments)]
fn draw_hinge_3d(
    painter: &egui::Painter,
    p: &Placement,
    wl: i32,
    hl: i32,
    z0: f32,
    z1: f32,
    color: Color32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
    male: bool,
    linked: bool,
) {
    const N: usize = 24;
    let tau = std::f32::consts::TAU;
    let dark = Color32::from_rgb(30, 30, 30);
    let bh = z1 - z0;
    let d = piece_def(&p.piece_type).expect("pièce inconnue");
    let kind = if male { Kind::HingeMale } else { Kind::HingeFemale };
    let (ax, ay) = hinge_anchor_local(kind, &d);
    // direction locale du corps (du coin vers le centre) : le quart de
    // barillet dans ce quadrant est moulé dans le corps (invisible)
    let (dx, dy) = (d.w as f32 / 2.0 - ax, d.h as f32 / 2.0 - ay);
    let buried = |px: f32, py: f32| (px - ax) * dx > 0.0 && (py - ay) * dy > 0.0;

    // projection d'un point local (repère de la pièce) vers l'écran
    let mp = |px: f32, py: f32, pz: f32| {
        let (bx, by) = slope_map(p.x, p.y, p.rot, wl, hl, px, py);
        iso(bx, by, pz)
    };
    // normale locale tournée du même angle que le plateau (ombrage + culling)
    let facing = |nx: f32, ny: f32| -> f32 {
        let rnx = nx * c - ny * s;
        let rny = nx * s + ny * c;
        rnx + rny
    };

    // paroi cylindrique verticale (quart moulé dans le corps omis) ;
    // rev = true inverse le culling (paroi interne vue de l'intérieur)
    let wall = |r: f32, za: f32, zb: f32, col: Color32, base: i32, rev: bool| {
        for i in 0..N {
            let t0 = i as f32 / N as f32 * tau;
            let t1 = (i + 1) as f32 / N as f32 * tau;
            let tm = (t0 + t1) / 2.0;
            let (px, py) = (ax + r * tm.cos(), ay + r * tm.sin());
            if buried(px, py) {
                continue;
            }
            let f = facing(tm.cos(), tm.sin());
            if (!rev && f <= 0.0) || (rev && f >= 0.0) {
                continue;
            }
            let seg = shade(col, base + (15.0 * (f.abs() / 1.4142)).round() as i32);
            let quad = [
                mp(ax + r * t0.cos(), ay + r * t0.sin(), zb),
                mp(ax + r * t1.cos(), ay + r * t1.sin(), zb),
                mp(ax + r * t1.cos(), ay + r * t1.sin(), za),
                mp(ax + r * t0.cos(), ay + r * t0.sin(), za),
            ];
            fill_quad(painter, quad, seg);
        }
    };

    // disque horizontal plein (éventail) ; full = aussi sur le quart moulé
    // (dessus au-dessus du corps, réellement visible)
    let disc = |r: f32, z: f32, col: Color32, full: bool| {
        let mut pts: Vec<Pos2> = vec![mp(ax, ay, z)];
        for i in 0..=N {
            let t = i as f32 / N as f32 * tau;
            let (px, py) = (ax + r * t.cos(), ay + r * t.sin());
            if !full && buried(px, py) {
                continue;
            }
            pts.push(mp(px, py, z));
        }
        if pts.len() > 2 {
            painter.add(egui::Shape::convex_polygon(pts, col, Stroke::NONE));
        }
    };

    // anneau horizontal (couronne r_in..r_out), plein 360°
    let ring = |r_in: f32, r_out: f32, z: f32, col: Color32| {
        for i in 0..N {
            let t0 = i as f32 / N as f32 * tau;
            let t1 = (i + 1) as f32 / N as f32 * tau;
            let quad = [
                mp(ax + r_out * t0.cos(), ay + r_out * t0.sin(), z),
                mp(ax + r_out * t1.cos(), ay + r_out * t1.sin(), z),
                mp(ax + r_in * t1.cos(), ay + r_in * t1.sin(), z),
                mp(ax + r_in * t0.cos(), ay + r_in * t0.sin(), z),
            ];
            fill_quad(painter, quad, col);
        }
    };

    if male {
        // disque supérieur plein r=0,41 (tiers haut), dessus à z1+0,02
        let zt = z1 + 0.02;
        wall(0.41, z0 + 0.667 * bh, zt, color, -20, false);
        disc(0.41, zt, shade(color, 8), true);
        if !linked {
            // tige inférieure r=0,29 (deux tiers bas) + fente de clip
            wall(0.29, z0, z0 + 0.667 * bh, color, -30, false);
            let (ox, oy) = (-dx, -dy);
            let ol = (ox * ox + oy * oy).sqrt();
            let (ox, oy) = (ox / ol, oy / ol);
            if facing(ox, oy) > 0.0 {
                let sx0 = ax + 0.29 * ox - 0.03 * oy;
                let sy0 = ay + 0.29 * oy + 0.03 * ox;
                let sx1 = ax + 0.29 * ox + 0.03 * oy;
                let sy1 = ay + 0.29 * oy - 0.03 * ox;
                let slit = [
                    mp(sx0, sy0, z0 + 0.05 * bh),
                    mp(sx1, sy1, z0 + 0.05 * bh),
                    mp(sx1, sy1, z0 + 0.6 * bh),
                    mp(sx0, sy0, z0 + 0.6 * bh),
                ];
                fill_quad(painter, slit, dark);
            }
        }
    } else if linked {
        // liée : seule la paroi externe des deux tiers bas reste visible
        // (le reste est emboîté dans le disque/tige du mâle)
        wall(0.4, z0, z0 + 0.667 * bh, color, -25, false);
    } else {
        // douille seule : paroi externe pleine hauteur + intérieur sombre
        // + dessus (trou sombre + anneau r 0,3..0,4)
        wall(0.4, z0, z1 + 0.002, color, -25, false);
        wall(0.3, z1 - 0.25 * bh, z1, dark, 0, true);
        disc(0.3, z1 + 0.001, dark, true);
        ring(0.3, 0.4, z1 + 0.002, shade(color, 5));
    }
}

/// Plots de retenue du support de volet 3581 (Kind::ShutterHolder) en vue
/// 3D iso : deux petits plots verticaux moulés sur la face locale +x
/// (saillie 0,1 tenon, largeur 0,4 tenon centrée sur la face, hauteur 1/6
/// de brique — 4 LDU —), l'un en bas l'autre en haut ; ils reçoivent les
/// clips du volet 2x2 (3582).
fn draw_shutter_holder_3d(
    painter: &egui::Painter,
    p: &Placement,
    z0: f32,
    z1: f32,
    color: Color32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
) {
    let d = piece_def(&p.piece_type).expect("pièce inconnue");
    let (wl, hl) = (d.w as f32, d.h as f32);
    // projection d'un point local (repère de la pièce) vers l'écran
    let mp = |px: f32, py: f32, pz: f32| {
        let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, px, py);
        iso(bx, by, pz)
    };
    // normale locale tournée du même angle que le plateau (culling)
    let facing = |nx: f32, ny: f32| -> f32 {
        let rnx = nx * c - ny * s;
        let rny = nx * s + ny * c;
        rnx + rny
    };
    let h_plot = 1.0_f32 / 6.0;
    let ly0 = hl / 2.0 - 0.2;
    let ly1 = hl / 2.0 + 0.2;
    for (za, zb) in [(z0, z0 + h_plot), (z1 - h_plot, z1)] {
        // face externe du plot (plan lx = wl + 0,1), normale +x locale
        if facing(1.0, 0.0) > 0.0 {
            let quad = [
                mp(wl + 0.1, ly0, za),
                mp(wl + 0.1, ly1, za),
                mp(wl + 0.1, ly1, zb),
                mp(wl + 0.1, ly0, zb),
            ];
            fill_quad(painter, quad, shade(color, -18));
        }
        // faces latérales du plot (plans ly = ly0 / ly1)
        for (ly, ny) in [(ly0, -1.0_f32), (ly1, 1.0_f32)] {
            if facing(0.0, ny) > 0.0 {
                let quad = [
                    mp(wl, ly, za),
                    mp(wl + 0.1, ly, za),
                    mp(wl + 0.1, ly, zb),
                    mp(wl, ly, zb),
                ];
                fill_quad(painter, quad, shade(color, -32));
            }
        }
        // dessus du plot (déborde du corps, visible depuis le dessus)
        let quad = [
            mp(wl, ly0, zb),
            mp(wl + 0.1, ly0, zb),
            mp(wl + 0.1, ly1, zb),
            mp(wl, ly1, zb),
        ];
        fill_quad(painter, quad, shade(color, 8));
    }
}

/// Treuil 73037 (Kind::Winch) en vue 3D iso : cuvette 2×4 (semelle +
/// parois périmétriques avec encoche d'axe), deux supports avec 4 tenons,
/// tambour horizontal à axe longitudinal (flasques + noyau) et manivelle
/// (volant + poignée) qui déborde en +y local. Faces triées en profondeur
/// comme draw_pin_3d (boîtes + surfaces de révolution autour de l'axe y).
#[allow(clippy::too_many_arguments)]
fn draw_winch_3d(
    painter: &egui::Painter,
    p: &Placement,
    wl: i32,
    hl: i32,
    z0: f32,
    color: Color32,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
) {
    let d = piece_def(&p.piece_type).expect("pièce inconnue");
    let (wlf, hlf) = (wl as f32, hl as f32);
    let g = winch_geo(wlf, hlf);
    let cx = g.cx;
    let stroke = Stroke::new(1.0_f32, bl(BL_BLACK));
    let map3 = |lx: f32, ly: f32, z: f32| -> [f32; 3] {
        let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx, ly);
        [bx, by, z]
    };
    let view = |nx: f32, ny: f32, nz: f32| -> f32 {
        let (nx, ny) = rot_normal(p.rot, nx, ny);
        let rnx = nx * c - ny * s;
        let rny = nx * s + ny * c;
        rnx + rny + VIEW_Z * nz
    };
    let (vx, vy) = (c + s, c - s);
    let depth = |q: [f32; 3]| q[0] * vx + q[1] * vy + q[2] * VIEW_Z;
    let face_col = |dot: f32| shade(color, (-18.0 + 22.0 * dot / 1.4142).round() as i32);
    enum Face {
        Quad([Pos2; 4], Color32, bool), // bool = tracer le contour
        Disc(Pos2, Vec<Pos2>, Color32),
    }
    let mut faces: Vec<(f32, Face)> = Vec::new();
    // boîte locale axis-alignée : 5 faces (pas de dessous)
    let mut add_box = |lx0: f32, ly0: f32, lx1: f32, ly1: f32, za: f32, zb: f32| {
        let boxes: [((f32, f32, f32), [[f32; 3]; 4]); 5] = [
            (
                (0.0, 0.0, 1.0),
                [
                    map3(lx0, ly0, zb),
                    map3(lx1, ly0, zb),
                    map3(lx1, ly1, zb),
                    map3(lx0, ly1, zb),
                ],
            ),
            (
                (1.0, 0.0, 0.0),
                [
                    map3(lx1, ly0, zb),
                    map3(lx1, ly1, zb),
                    map3(lx1, ly1, za),
                    map3(lx1, ly0, za),
                ],
            ),
            (
                (-1.0, 0.0, 0.0),
                [
                    map3(lx0, ly0, zb),
                    map3(lx0, ly1, zb),
                    map3(lx0, ly1, za),
                    map3(lx0, ly0, za),
                ],
            ),
            (
                (0.0, 1.0, 0.0),
                [
                    map3(lx0, ly1, zb),
                    map3(lx1, ly1, zb),
                    map3(lx1, ly1, za),
                    map3(lx0, ly1, za),
                ],
            ),
            (
                (0.0, -1.0, 0.0),
                [
                    map3(lx0, ly0, zb),
                    map3(lx1, ly0, zb),
                    map3(lx1, ly0, za),
                    map3(lx0, ly0, za),
                ],
            ),
        ];
        for (n, q) in boxes {
            let dot = view(n.0, n.1, n.2);
            if dot <= 0.0 {
                continue;
            }
            let pts = q.map(|q| iso(q[0], q[1], q[2]));
            let dep = q.iter().map(|q| depth(*q)).sum::<f32>() / 4.0;
            faces.push((dep, Face::Quad(pts, face_col(dot), true)));
        }
    };
    // semelle basse (empreinte pleine)
    add_box(0.0, 0.0, wlf, hlf, z0, z0 + WINCH_SLAB_H);
    // parois d'extrémité (y ∈ [0,wt] et [hl-wt,hl]) avec encoche d'axe :
    // 3 boîtes chacune (gauche, droite, dessous de l'encoche)
    let wt = WINCH_WALL_T;
    let nh = WINCH_AXLE_R;
    for (ya, yb) in [(0.0, wt), (hlf - wt, hlf)] {
        add_box(0.0, ya, cx - nh, yb, z0 + WINCH_SLAB_H, z0 + WINCH_WALL_TOP);
        add_box(cx + nh, ya, wlf, yb, z0 + WINCH_SLAB_H, z0 + WINCH_WALL_TOP);
        add_box(cx - nh, ya, cx + nh, yb, z0 + WINCH_SLAB_H, z0 + g.notch_z);
    }
    // parois latérales (x ∈ [0,wt] et [wl-wt,wl]) : pleines aux
    // extrémités, muret bas au milieu
    for (xa, xb) in [(0.0, wt), (wlf - wt, wlf)] {
        add_box(xa, 0.0, xb, g.sup_a, z0 + WINCH_SLAB_H, z0 + WINCH_WALL_TOP);
        add_box(xa, g.sup_b, xb, hlf, z0 + WINCH_SLAB_H, z0 + WINCH_WALL_TOP);
        add_box(xa, g.sup_a, xb, g.sup_b, z0 + WINCH_SLAB_H, z0 + WINCH_SIDE_MID_TOP);
    }
    // supports (pleine largeur) au-dessus des parois d'extrémité
    add_box(0.0, 0.0, wlf, g.sup_a, z0 + WINCH_WALL_TOP, z0 + 2.0);
    add_box(0.0, g.sup_b, wlf, hlf, z0 + WINCH_WALL_TOP, z0 + 2.0);
    // ----- tambour : surfaces de révolution autour de l'axe y local -----
    // point de la surface : t axial (y local), th autour de l'axe, à
    // hauteur zc (axe ou poignée)
    let surf = |t: f32, r: f32, th: f32, zc: f32| -> [f32; 3] {
        map3(cx + r * th.cos(), t, zc + (r / LAYER_IN_STUDS) * th.sin())
    };
    const N: usize = 16;
    let tau = std::f32::consts::TAU;
    // segments (y0, y1, rayon, hauteur d'axe)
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
        // surface latérale (facettes sans contour)
        for i in 0..N {
            let th0 = i as f32 / N as f32 * tau;
            let th1 = (i + 1) as f32 / N as f32 * tau;
            let thm = (th0 + th1) / 2.0;
            let nx = thm.cos();
            let nz = thm.sin() / LAYER_IN_STUDS;
            let nl = (nx * nx + nz * nz).sqrt().max(1e-6);
            let dot = view(nx / nl, 0.0, nz / nl);
            if dot <= 0.0 {
                continue;
            }
            let q = [
                surf(t0, r, th0, zc),
                surf(t0, r, th1, zc),
                surf(t1, r, th1, zc),
                surf(t1, r, th0, zc),
            ];
            let pts = q.map(|q| iso(q[0], q[1], q[2]));
            let dep = q.iter().map(|q| depth(*q)).sum::<f32>() / 4.0;
            faces.push((dep, Face::Quad(pts, face_col(dot), false)));
        }
        // calottes (disques pleins aux deux bouts du segment)
        for (t, ny) in [(t0, -1.0_f32), (t1, 1.0_f32)] {
            let dot = view(0.0, ny, 0.0);
            if dot <= 0.0 {
                continue;
            }
            let c3 = map3(cx, t, zc);
            let ctr = iso(c3[0], c3[1], c3[2]);
            let rim: Vec<Pos2> = (0..N)
                .map(|i| {
                    let th = i as f32 / N as f32 * tau;
                    let m = surf(t, r, th, zc);
                    iso(m[0], m[1], m[2])
                })
                .collect();
            faces.push((depth(c3), Face::Disc(ctr, rim, face_col(dot))));
        }
    }
    faces.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    for (_, f) in &faces {
        match f {
            Face::Quad(q, col, contour) => {
                if *contour {
                    painter.add(egui::Shape::convex_polygon(q.to_vec(), *col, stroke));
                } else {
                    fill_quad(painter, *q, *col);
                }
            }
            Face::Disc(ctr, rim, col) => fill_star(painter, *ctr, rim, *col),
        }
    }
    // tenons sur les supports (par-dessus tout, rien ne les masque)
    for (lx, ly) in winch_studs(wlf, hlf) {
        let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx, ly);
        draw_stud_3d(painter, iso, bx, by, z0 + 2.0, color, c, s, false);
    }
}

fn draw_piece_3d(
    painter: &egui::Painter,
    p: &Placement,
    iso: &impl Fn(f32, f32, f32) -> Pos2,
    c: f32,
    s: f32,
    cell: f32,
    linked: bool,
) {

    let (w, h, kind) = piece_dims(&p.piece_type, p.rot);
    let smooth = piece_smooth(&p.piece_type);
    let bh = piece_height_of(&p.piece_type);
    let color = hex_to_color32(color_hex(&p.color));
    let z0 = p.z0();
    let z1 = z0 + bh;
    let (x, y) = (p.x as f32, p.y as f32);
    let (wf, hf) = (w as f32, h as f32);
    let stroke = Stroke::new(1.0_f32, bl(BL_BLACK));

    if kind == Kind::Gear {
        draw_gear_3d(painter, p, iso, c, s, piece_smooth(&p.piece_type));
        return;
    }

    if is_connecteur_3651(&p.piece_type) {
        draw_c3651_3d(painter, p, z0, color, iso, c, s);
        return;
    }

    if is_pente_double(&p.piece_type) {
        draw_pdouble_3d(painter, p, z0, color, iso, c, s);
        return;
    }

    if is_plaque_bisautee(&p.piece_type) {
        draw_pb_3d(painter, p, z0, color, iso, c, s);
        return;
    }

    if is_plaque_jumper(&p.piece_type) {
        draw_pj_3d(painter, p, z0, color, iso, c, s);
        return;
    }

    if is_plaque_clip(&p.piece_type) {
        draw_pc_3d(painter, p, z0, color, iso, c, s);
        return;
    }

    if is_bague_collerettes(&p.piece_type) {
        draw_bc_3d(painter, p, iso, c, s);
        return;
    }

    if is_plaque_technic(&p.piece_type) {
        draw_pt_3d(painter, p, z0, color, iso, c, s);
        return;
    }

    if kind == Kind::Axle {
        draw_axle_3d(painter, p, iso, c, s);
        return;
    }

    if kind == Kind::Round || kind == Kind::RoundPlate {
        // cylindre : segments de côté visibles + ellipse du dessus
        let ccx = x + wf / 2.0;
        let ccy = y + hf / 2.0;
        let ra = wf / 2.0;
        let rb = hf / 2.0;
        const N: usize = 32;
        let tau = std::f32::consts::TAU;
        for i in 0..N {
            let t0 = i as f32 / N as f32 * tau;
            let t1 = (i + 1) as f32 / N as f32 * tau;
            let tm = (t0 + t1) / 2.0;
            // normale de l'ellipse au milieu du segment
            let mut nx = rb * tm.cos();
            let mut ny = ra * tm.sin();
            let norm = (nx * nx + ny * ny).sqrt().max(0.0001);
            nx /= norm;
            ny /= norm;
            let rnx = nx * c - ny * s;
            let rny = nx * s + ny * c;
            if rnx + rny <= 0.0 {
                continue; // segment dos à la caméra
            }
            // ombrage continu selon l'orientation vers la caméra
            let dot = (rnx + rny) / 1.4142;
            let shade_amt = (-25.0 + 15.0 * dot).round() as i32;
            let seg_color = shade(color, shade_amt);
            let quad = [
                iso(ccx + ra * t0.cos(), ccy + rb * t0.sin(), z1),
                iso(ccx + ra * t1.cos(), ccy + rb * t1.sin(), z1),
                iso(ccx + ra * t1.cos(), ccy + rb * t1.sin(), z0),
                iso(ccx + ra * t0.cos(), ccy + rb * t0.sin(), z0),
            ];
            fill_quad(painter, quad, seg_color);
        }
        // dessus (ellipse)
        let top: Vec<Pos2> = (0..N)
            .map(|i| {
                let t = i as f32 / N as f32 * tau;
                iso(ccx + ra * t.cos(), ccy + rb * t.sin(), z1)
            })
            .collect();
        painter.add(egui::Shape::convex_polygon(top, color, stroke));
        if is_tire(&p.piece_type) {
            // pneu : trou central sombre sur le dessus
            let inner: Vec<Pos2> = (0..N)
                .map(|i| {
                    let t = i as f32 / N as f32 * tau;
                    iso(ccx + ra * 0.55 * t.cos(), ccy + rb * 0.55 * t.sin(), z1 + 0.002)
                })
                .collect();
            painter.add(egui::Shape::convex_polygon(
                inner,
                Color32::from_rgb(30, 30, 30),
                Stroke::NONE,
            ));
        }
        if !smooth {
            // tenons sur le dessus (mini-cylindres avec logo LEGO) — seuil
            // adapté : le rond 2x2 porte 4 tenons aux centres des cases
            let mut any_stud = false;
            let seuil = seuil_tenons_rond(wf, hf);
            for sx in 0..w {
                for sy in 0..h {
                    let lx = sx as f32 + 0.5;
                    let ly = sy as f32 + 0.5;
                    let ex = (lx - wf / 2.0) / ra;
                    let ey = (ly - hf / 2.0) / rb;
                    if ex * ex + ey * ey <= seuil {
                        draw_stud_3d(painter, iso, x + lx, y + ly, z1, color, c, s, false);
                        any_stud = true;
                    }
                }
            }
            if !any_stud {
                // petit rond : un tenon central
                draw_stud_3d(painter, iso, x + wf / 2.0, y + hf / 2.0, z1, color, c, s, false);
            }

        }
        return;
    }

    if kind == Kind::Headlight {
        let d = piece_def(&p.piece_type).expect("pièce inconnue");
        draw_headlight_3d(painter, p, d.w, d.h, z0, z1, color, iso, c, s);
        return;
    }

    if kind == Kind::Pin {
        let d = piece_def(&p.piece_type).expect("pièce inconnue");
        draw_pin_3d(painter, p, d.w, d.h, z0, color, iso, c, s);
        return;
    }

    if kind == Kind::Rack {
        let d = piece_def(&p.piece_type).expect("pièce inconnue");
        draw_rack_3d(painter, p, d.w, d.h, z0, z1, color, iso, c, s);
        return;
    }

    if kind == Kind::Technic {
        let d = piece_def(&p.piece_type).expect("pièce inconnue");
        draw_technic_3d(painter, p, d.w, d.h, z0, z1, color, iso, c, s);
        return;
    }

    if kind == Kind::Door {
        let d = piece_def(&p.piece_type).expect("pièce inconnue");
        draw_door_3d(painter, p, d.w, d.h, z0, z1, color, iso, c, s, cell);
        return;
    }

    if kind == Kind::Fence {
        let d = piece_def(&p.piece_type).expect("pièce inconnue");
        draw_fence_3d(painter, p, d.w, d.h, z0, z1, color, iso, c, s);
        return;
    }

    if kind == Kind::Arch || kind == Kind::ArchTall {
        let d = piece_def(&p.piece_type).expect("pièce inconnue");
        draw_arch_3d(painter, p, d.w, d.h, z0, z1, color, iso, c, s);
        return;
    }

    if kind == Kind::PlateHole {
        let d = piece_def(&p.piece_type).expect("pièce inconnue");
        draw_plate_hole_3d(painter, p, d.w, d.h, z0, z1, color, iso, c, s);
        return;
    }

    if kind == Kind::Winch {
        let d = piece_def(&p.piece_type).expect("pièce inconnue");
        draw_winch_3d(painter, p, d.w, d.h, z0, color, iso, c, s);
        return;
    }

    // faces : (normale 3D, polygone) — seules les faces tournées vers
    // la caméra sont dessinées
    let faces: Vec<((f32, f32, f32), Vec<Pos2>)> = if kind == Kind::Slope || kind == Kind::SlopeInv {
        let d = piece_def(&p.piece_type).expect("pièce inconnue");
        slope_faces_3d(
            p,
            d.w,
            d.h,
            z0,
            z1,
            iso,
            kind == Kind::SlopeInv,
            slope_corner_applicable(&p.piece_type, d.w as f32, d.h as f32),
        )
    } else {
        vec![
            (
                (0.0, 0.0, 1.0),
                vec![
                    iso(x, y, z1),
                    iso(x + wf, y, z1),
                    iso(x + wf, y + hf, z1),
                    iso(x, y + hf, z1),
                ],
            ), // dessus
            (
                (1.0, 0.0, 0.0),
                vec![
                    iso(x + wf, y, z1),
                    iso(x + wf, y + hf, z1),
                    iso(x + wf, y + hf, z0),
                    iso(x + wf, y, z0),
                ],
            ), // +x
            (
                (-1.0, 0.0, 0.0),
                vec![
                    iso(x, y, z1),
                    iso(x, y + hf, z1),
                    iso(x, y + hf, z0),
                    iso(x, y, z0),
                ],
            ), // -x
            (
                (0.0, 1.0, 0.0),
                vec![
                    iso(x, y + hf, z1),
                    iso(x + wf, y + hf, z1),
                    iso(x + wf, y + hf, z0),
                    iso(x, y + hf, z0),
                ],
            ), // +y
            (
                (0.0, -1.0, 0.0),
                vec![
                    iso(x, y, z1),
                    iso(x + wf, y, z1),
                    iso(x + wf, y, z0),
                    iso(x, y, z0),
                ],
            ), // -y
        ]
    };

    for ((nx, ny, nz), poly) in faces {
        // normale tournée du même angle que le plateau
        let rnx = nx * c - ny * s;
        let rny = nx * s + ny * c;
        // caméra en direction (1, 1, VIEW_Z) : face visible si le
        // produit scalaire avec la normale tournée est > 0
        if rnx + rny + VIEW_Z * nz <= 0.0 {
            continue;
        }
        let shade_amt = if nx == 0.0 && ny == 0.0 {
            0 // dessus plat
        } else if nz > 0.0 {
            -10 // rampe
        } else if rnx.abs() >= rny.abs() {
            -12
        } else {
            -25
        };
        painter.add(egui::Shape::convex_polygon(poly, shade(color, shade_amt), stroke));
    }

    // décals des pièces château (ouverture d'arche, fenêtre, rainures de porte)
    if kind == Kind::Window {
        draw_window_decals_3d(painter, p, z0, z1, color, iso, c, s);
    } else if kind == Kind::ShutterHolder {
        draw_shutter_holder_3d(painter, p, z0, z1, color, iso, c, s);
    }

    // tenons (mini-cylindres avec logo LEGO)
    if kind == Kind::Slope || kind == Kind::SlopeInv {
        let d = piece_def(&p.piece_type).expect("pièce inconnue");
        let inv = kind == Kind::SlopeInv;
        // surface texturée de la rampe (pointillés)
        let corner = slope_corner_applicable(&p.piece_type, d.w as f32, d.h as f32);
        // surface texturée de la rampe (pointillés) — pas pour la double
        // rampe (deux plans inclinés, la texture ne suffit pas à les distinguer)
        if !corner {
            draw_slope_texture_3d(painter, p, d.w, d.h, z0, z1, color, iso, c, s, cell, inv);
        }
        if inv {
            // dessus plein : tenons sur toute la surface ; anneaux creux hors
            // du plat supérieur (la découpe du dessous passe en dessous) —
            // pour une pente simple le plat est la bande arrière (ly < t)
            let (sc, tc) = if corner {
                (1.0_f32.min(d.w as f32), 1.0_f32.min(d.h as f32))
            } else {
                (d.w as f32, 1.0_f32.min(d.h as f32))
            };
            for sx in 0..d.w {
                for sy in 0..d.h {
                    let lx = sx as f32 + 0.5;
                    let ly = sy as f32 + 0.5;
                    let creux = if corner {
                        lx > sc || ly > tc
                    } else {
                        ly >= tc
                    };
                    let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx, ly);
                    draw_stud_3d(painter, iso, bx, by, z1, color, c, s, creux);
                }
            }
        } else if corner {
            // double rampe : tenons uniquement sur le plat supérieur (coin
            // arrière-gauche), un seul tenon pour une empreinte 2×2
            let sc = 1.0_f32.min(d.w as f32);
            let tc = 1.0_f32.min(d.h as f32);
            for sx in 0..d.w {
                for sy in 0..d.h {
                    let lx = sx as f32 + 0.5;
                    let ly = sy as f32 + 0.5;
                    if lx <= sc && ly <= tc {
                        let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, lx, ly);
                        draw_stud_3d(painter, iso, bx, by, z1, color, c, s, false);
                    }
                }
            }
        } else {
            for sx in 0..d.w {
                let (bx, by) = slope_map(p.x, p.y, p.rot, d.w, d.h, sx as f32 + 0.5, 0.5);
                draw_stud_3d(painter, iso, bx, by, z1, color, c, s, false);
            }
        }
    } else if !smooth && kind != Kind::Window {
        for sx in 0..w {
            for sy in 0..h {
                draw_stud_3d(
                    painter,
                    iso,
                    x + sx as f32 + 0.5,
                    y + sy as f32 + 0.5,
                    z1,
                    color,
                    c,
                    s,
                    false,
                );
            }
        }
    }

    // charnières : tige (mâle) ou douille (femelle) sur la face d'extrémité
    if kind == Kind::HingeMale || kind == Kind::HingeFemale {
        let d = piece_def(&p.piece_type).expect("pièce inconnue");
        draw_hinge_3d(
            painter,
            p,
            d.w,
            d.h,
            z0,
            z1,
            color,
            iso,
            c,
            s,
            kind == Kind::HingeMale,
            linked,
        );
    }
}

/// Aperçu 3D d'une seule pièce (onglet Création) : projection iso centrée
/// dans `rect`, avec un petit plateau sous la pièce.
fn show_brick_3d_preview(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    piece_name: &str,
    color: &str,
    rot: i32,
) {
    let painter = ui.painter_at(rect);
    // même fond clair que les 4 vues techniques, sur toute la surface
    fond_vue_technique(&painter, rect);
    let (w, h, pkind) = piece_dims(piece_name, rot);
    let bh = piece_height_of(piece_name);
    let ztop = bh + STUD_HEIGHT_LAYERS;
    // étendue projetée de la boîte englobante (0..w, 0..h, 0..ztop) ;
    // treuil : la manivelle déborde en +y local → on étend la boîte
    let h_ext = if pkind == Kind::Winch {
        h as f32 * WINCH_PIN_B
    } else {
        h as f32
    };
    let mut min_ux = f32::INFINITY;
    let mut max_ux = f32::NEG_INFINITY;
    let mut min_uy = f32::INFINITY;
    let mut max_uy = f32::NEG_INFINITY;
    for px in [0.0_f32, w as f32] {
        for py in [0.0_f32, h_ext] {
            for pz in [0.0_f32, ztop] {
                let ux = (px - py) * 0.866 / 2.0;
                let uy = (px + py) * ISO_B - pz * ISO_D;
                min_ux = min_ux.min(ux);
                max_ux = max_ux.max(ux);
                min_uy = min_uy.min(uy);
                max_uy = max_uy.max(uy);
            }
        }
    }
    let margin = 16.0_f32;
    let cell = ((rect.width() - margin) / (max_ux - min_ux).max(0.001))
        .min((rect.height() - margin) / (max_uy - min_uy).max(0.001))
        .clamp(2.0_f32, 120.0_f32);
    let unit_cx = (min_ux + max_ux) / 2.0;
    let unit_cy = (min_uy + max_uy) / 2.0;
    let origin = rect.center() - egui::vec2(unit_cx * cell, unit_cy * cell);
    let iso = |px: f32, py: f32, pz: f32| -> Pos2 {
        origin
            + egui::vec2(
                (px - py) * 0.866 * cell / 2.0,
                (px + py) * ISO_B * cell - pz * ISO_D * cell,
            )
    };
    // petit plateau sous la pièce
    let ground: Vec<Pos2> = [(0.0, 0.0), (w as f32, 0.0), (w as f32, h as f32), (0.0, h as f32)]
        .iter()
        .map(|(px, py)| iso(*px, *py, 0.0))
        .collect();
    painter.add(egui::Shape::convex_polygon(
        ground,
        bl(BL_LBG),
        Stroke::new(1.5_f32, bl(BL_DBG)),
    ));
    // la pièce (angle plateau 0 : c=1, s=0)
    let p = Placement {
        id: String::new(),
        piece_type: piece_name.to_string(),
        color: color.to_string(),
        x: 0,
        y: 0,
        layer: 0,
        sub: 0,
        rot,
    };
    draw_piece_3d(&painter, &p, &iso, 1.0, 0.0, cell, false);
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1360.0, 920.0]),
        // buffer de profondeur + MSAA pour le prototype de rendu 3D GPU (gl3d)
        depth_buffer: 24,
        multisampling: 4,
        ..Default::default()
    };
    eframe::run_native(
        "Lego Builder",
        options,
        Box::new(|cc| Ok(Box::new(LegoApp::new(cc)))),
    )
}
