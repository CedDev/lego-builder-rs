//! Logique métier du Lego Builder : pièces, couleurs, modèle et exports.
//! Port Rust de `lego_builder.py` — format JSON identique pour que les modèles
//! soient interchangeables entre l'app Streamlit et l'app desktop Rust.

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// Plateau de construction : 40 x 40 tenons (extensible via ces constantes).
pub const GRID_W: i32 = 40;
pub const GRID_H: i32 = 40;

pub const BRICK_HEIGHT: f32 = 1.0;
pub const PLATE_HEIGHT: f32 = 1.0 / 3.0;
/// Tolérance verticale (en briques) pour les comparaisons de frontières de
/// couches : les sommes f32 (ex. 1 + 1/3 + 1/3) peuvent dépasser la
/// frontière exacte de ~1e-7, ce qui faisait croire à un chevauchement
/// une pièce posée exactement au-dessus d'une autre (ex. brique sur plaque
/// en 4/3 repoussée en 2 au lieu de 5/3). 1e-4 brique ≈ 0,001 mm — très
/// inférieur au plus petit vrai chevauchement possible (1/3 de brique).
pub const Z_EPS: f32 = 1e-4;
/// Géométrie de la porte (Kind::Door), façon pièce réelle Lego 60596
/// « Door 1x4x6 » : un cadre (deux montants latéraux + linteau supérieur)
/// de 1 tenon d'épaisseur, et un panneau central plus fin, en retrait.
/// Unités : studs pour x (épaisseur) et y (largeur), briques pour z.
/// L'empreinte grille reste 1×4 (verrouillée par category_rules).
pub const DOOR_POST_W: f32 = 0.3; // largeur d'un montant latéral (selon y)
pub const DOOR_LINTEL_H: f32 = 0.34; // hauteur du linteau (en briques)
pub const DOOR_PANEL_T: f32 = 0.3; // épaisseur du panneau central (selon x)
/// Géométrie de la clôture (Kind::Fence, pièce 3185 « Fence 1x4x2 Lattice ») :
/// deux lisses (haut et bas) de 1 tenon d'épaisseur, des montants
/// d'extrémité et un treillis de barreaux diagonaux plus fins, centrés en
/// épaisseur. Unités : studs (x, y) et briques (z).
pub const FENCE_RAIL_H: f32 = 1.0 / 6.0; // hauteur d'une lisse (en briques)
pub const FENCE_POST_W: f32 = 0.2; // largeur d'un montant d'extrémité (selon y)
pub const FENCE_BAR_T: f32 = 0.15; // épaisseur des barreaux (selon x)
pub const FENCE_BAR_W: f32 = 0.15; // largeur d'un barreau (dans le plan y-z)
/// Ratio d'unités : 1 couche (hauteur de brique = 9,6 mm) = 1,2 stud (pas de
/// 8 mm). Les rayons verticaux (axe z, en couches) d'un cercle physiquement
/// rond doivent être divisés par ce ratio par rapport à son rayon horizontal
/// (en studs) — sinon le cercle est elliptique (20 % trop haut).
pub const LAYER_IN_STUDS: f32 = 1.2;
/// Diamètre d'un axe Technic (⌀ 4,8 mm) en unités « hauteur de brique »
/// (brique = 9,6 mm = 1,0) : 0,5.
pub const AXLE_HEIGHT: f32 = 0.5;

/// Géométrie du treuil 73037 (Kind::Winch), décodée des fichiers LDraw
/// 3750/3751/3752 composant 73037.dat (20 LDU = 1 stud, 24 LDU = 1 brique).
/// Repère local de la pièce : x ∈ [0, w] (largeur, 2 studs), y ∈ [0, h]
/// (longueur, 4 studs — l'axe du tambour suit y), z en briques depuis le
/// bas. Les rayons verticaux (z) d'un cylindre horizontal se convertissent
/// par / LAYER_IN_STUDS comme partout ailleurs.
pub const WINCH_SLAB_H: f32 = 6.0 / 24.0; // semelle basse : 0,25 brique
pub const WINCH_WALL_T: f32 = 4.0 / 20.0; // épaisseur des parois : 0,2 stud
pub const WINCH_WALL_TOP: f32 = 34.0 / 24.0; // haut des parois d'extrémité
pub const WINCH_SIDE_MID_TOP: f32 = 20.0 / 24.0; // parois latérales au milieu
pub const WINCH_AXLE_Z: f32 = 30.0 / 24.0; // axe du tambour : 1,25 brique
pub const WINCH_AXLE_R: f32 = 4.0 / 20.0; // rayon axe et noyau : 0,2 stud
pub const WINCH_FLANGE_R: f32 = 16.0 / 20.0; // rayon des flasques : 0,8 stud
pub const WINCH_KNOB_R: f32 = 20.0 / 20.0; // rayon du volant : 1 stud
pub const WINCH_CRANK_Z: f32 = 14.0 / 24.0; // hauteur de la poignée
/// Positions le long de y (fractions de h) : supports, flasques, noyau,
/// volant de manivelle et poignée (qui débordent de l'empreinte en +y).
pub const WINCH_SUPPORT_FRAC: f32 = 0.25; // profondeur d'un support (h/4)
pub const WINCH_FLANGE_A0: f32 = 0.2625; // flasque avant (y/h)
pub const WINCH_FLANGE_A1: f32 = 0.2875;
pub const WINCH_FLANGE_B0: f32 = 0.7125; // flasque arrière
pub const WINCH_FLANGE_B1: f32 = 0.7375;
pub const WINCH_KNOB_A: f32 = 1.0125; // volant (déborde en +y)
pub const WINCH_KNOB_B: f32 = 1.1375;
pub const WINCH_PIN_B: f32 = 1.4375; // bout de la poignée de manivelle

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Brick,
    Plate,
    Round,
    RoundPlate,
    Slope,
    Headlight,
    Technic,
    Gear,
    /// Axe / connecteur Technic : tige horizontale à section cruciforme
    Axle,
    /// Crémaillière Technic (gear rack) : barre 1 stud de large avec une
    /// rangée de dents inclinées sur le dessus (pas 0,4 stud = module LEGO,
    /// s'engrène avec les engrenages)
    Rack,
    /// Pin à friction Technic : cheville horizontale avec tête, tige qui
    /// traverse les trous ⌀ 4,8 mm, épaulement de friction et bout chanfreiné
    Pin,
    /// Pente inversée 45° : miroir VERTICAL (z -> z0+z1-z) de la pente
    /// normale — dessus PLEIN avec tenons sur toute la longueur (ceux de
    /// l'avant en anneau, la découpe du dessous passe en dessous), dessous
    /// réduit à la moitié arrière, rampe en sous-face montant vers l'avant,
    /// petit talon en haut de l'avant. Ex. 1x2 : 2 tenons en haut, dessus
    /// de taille 2, dessous de taille 1 (3665, 3660)
    SlopeInv,
    /// Arche 1 brique de haut (ex. 3659 1x4) : brique 1 stud d'épaisseur
    /// avec une découpe en arc sous le dessous, traversant l'épaisseur
    Arch,
    /// Arche 2 briques de haut (ex. 3307 1x6, 3308 1x8)
    ArchTall,
    /// Fenêtre 1x1x1 (ex. 3087c) : brique 1x1 avec ouverture traversante
    /// sur les faces latérales et tenon creux sur le dessus
    Window,
    /// Porte 1x4x6 (ex. 3644) : panneau rainuré 4 studs de large,
    /// 6 briques de haut, avec gond sur un côté
    Door,
    /// Charnière mâle 1x2 (ex. 3830 « Hinge Brick Top ») : brique 1x2
    /// avec un barillet vertical planté AU COIN local (0,0), qui dépasse
    /// du 1x2 (côté -x et bout -y) : disque plein r=0,41 sur le tiers
    /// supérieur + tige r=0,29 avec fente de clip sur les deux tiers
    /// inférieurs — s'emboîte dans la douille de la femelle
    HingeMale,
    /// Charnière femelle 1x2 (ex. 3831 « Hinge Brick Base ») : brique 1x2
    /// avec une douille (tube creux vertical r=0,3..0,4, ouvert en haut)
    /// plantée AU COIN local (0,h), qui dépasse du 1x2 — reçoit le
    /// barillet du mâle. Posés bout à bout (femelle en (x,y), mâle en
    /// (x,y+2), tous deux rot 0), les axes coïncident au coin partagé :
    /// les deux pièces se lient
    HingeFemale,
    /// Support de volet 1x1x2 (ex. 3581) : colonne 1x1 de 2 briques de
    /// haut avec tenon sur le dessus et, sur la face local +x, deux
    /// petits plots verticaux (les « shutter holders ») qui reçoivent les
    /// clips du volet 2x2 (3582) — catégorie Fenêtres
    ShutterHolder,
    /// Clôture à treillis 1x4x2 (ex. 3185 « Fence Lattice ») : deux lisses
    /// (haut et bas) de 1 tenon d'épaisseur avec tenons sur la lisse haute,
    /// des montants d'extrémité et un treillis de barreaux diagonaux à 45°
    /// plus fins, centrés en épaisseur — catégorie Spéciales
    Fence,
    /// Plaque 2x3 avec trou (ex. 3176 « Plate Modified 2x3 with Hole ») :
    /// plaque 1/3 de brique dont la dernière rangée (selon y local) est
    /// arrondie en demi-disque de rayon w/2, avec un trou VERTICAL ⌀ 4,8 mm
    /// (rayon 0,3 stud, comme les trous Technic) centré dans l'arrondi ;
    /// tenons sur les rangées plates seulement — catégorie Briques & Plaques
    PlateHole,
    /// Treuil 2x4x2 avec tambour (ex. 73037 « String Reel Winch ») :
    /// cuvette 2×4 (semelle + parois périmétriques) portant deux supports
    /// avec 4 tenons sur le dessus, et un tambour horizontal dont l'axe
    /// suit la longueur locale y (flasques, noyau) avec un volant de
    /// manivelle et sa poignée qui débordent à l'extrémité local +y —
    /// catégorie Spéciales
    Winch,
}

#[derive(Clone, Copy, Debug)]
pub struct PieceDef {
    pub w: i32,
    pub h: i32,
    pub kind: Kind,
    /// Plaque lisse (sans tenons sur le dessus)
    pub smooth: bool,
    /// Trous Technic sous chaque tenon (variante « 2 trous » au lieu
    /// des trous entre les tenons)
    pub stud_holes: bool,
}

/// Les 14 couleurs Lego : (nom, hex).
/// Codes hex du guide des couleurs BrickLink (v2.bricklink.com/en-fr/catalog/color-guide).
/// Les noms français sont inchangés pour garder la compatibilité JSON avec l'app Python.
pub const LEGO_COLORS: &[(&str, &str)] = &[
    ("Rouge", "#D82424"),        // BrickLink : Red
    ("Bleu", "#196BCF"),         // BrickLink : Blue
    ("Jaune", "#FFDA19"),        // BrickLink : Yellow
    ("Vert", "#009D48"),         // BrickLink : Green
    ("Blanc", "#F3F4EF"),        // BrickLink : White
    ("Noir", "#2E2E2E"),         // BrickLink : Black
    ("Gris clair", "#B9B9B9"),   // BrickLink : Light Bluish Gray
    ("Gris foncé", "#7D7C78"),   // BrickLink : Dark Bluish Gray
    ("Orange", "#FF8D34"),       // BrickLink : Orange
    ("Violet", "#8622A1"),       // BrickLink : Purple
    ("Rose", "#FCB1DB"),         // BrickLink : Bright Pink
    ("Marron", "#7C442C"),       // BrickLink : Reddish Brown
    ("Bleu clair", "#C8D9E1"),   // BrickLink : Light Blue
    ("Vert clair", "#D7EED1"),   // BrickLink : Light Green
    ("Beige", "#E4CD9E"),        // BrickLink : Beige
    // Transparente : hex étendu #RRGGBBAA — teinte « clear » LEGO avec alpha
    // 0x80 (≈ 50 %) ; l'alpha est lu par hex_to_color32 (vues CPU) et
    // color_alpha (passe GPU dédiée).
    ("Transparente", "#C9E4EA80"),
    // Variantes transparentes teintées : même teinte que la couleur opaque
    // de la palette, avec alpha 0x80 (≈ 50 %) — comme les vrais éléments
    // LEGO « Trans » (Trans-Yellow, Trans-Orange, Trans-Blue, Trans-Red).
    ("Transparente jaune", "#FFDA1980"),
    ("Transparente orange", "#FF8D3480"),
    ("Transparente bleu", "#196BCF80"),
    ("Transparente rouge", "#D8242480"),
];

/// Les 14 pièces : (nom, déf) ; hauteur brique = 1, plaque = 1/3.
pub const PIECES: &[(&str, PieceDef)] = &[
    ("Brique 1x1", PieceDef { w: 1, h: 1, kind: Kind::Brick, smooth: false, stud_holes: false }),
    ("Brique 1x2", PieceDef { w: 1, h: 2, kind: Kind::Brick, smooth: false, stud_holes: false }),
    ("Brique 1x3", PieceDef { w: 1, h: 3, kind: Kind::Brick, smooth: false, stud_holes: false }),
    ("Brique 1x4", PieceDef { w: 1, h: 4, kind: Kind::Brick, smooth: false, stud_holes: false }),
    ("Brique 2x2", PieceDef { w: 2, h: 2, kind: Kind::Brick, smooth: false, stud_holes: false }),
    ("Brique 2x3", PieceDef { w: 2, h: 3, kind: Kind::Brick, smooth: false, stud_holes: false }),
    ("Brique 2x4", PieceDef { w: 2, h: 4, kind: Kind::Brick, smooth: false, stud_holes: false }),
    ("Plaque 1x1", PieceDef { w: 1, h: 1, kind: Kind::Plate, smooth: false, stud_holes: false }),
    ("Plaque lisse 1x1", PieceDef { w: 1, h: 1, kind: Kind::Plate, smooth: true, stud_holes: false }),
    ("Plaque 1x2", PieceDef { w: 1, h: 2, kind: Kind::Plate, smooth: false, stud_holes: false }),
    ("Plaque lisse 1x2", PieceDef { w: 1, h: 2, kind: Kind::Plate, smooth: true, stud_holes: false }),
    ("Plaque 1x4", PieceDef { w: 1, h: 4, kind: Kind::Plate, smooth: false, stud_holes: false }),
    ("Plaque lisse 1x4", PieceDef { w: 1, h: 4, kind: Kind::Plate, smooth: true, stud_holes: false }),
    ("Plaque 2x2", PieceDef { w: 2, h: 2, kind: Kind::Plate, smooth: false, stud_holes: false }),
    ("Plaque lisse 2x2", PieceDef { w: 2, h: 2, kind: Kind::Plate, smooth: true, stud_holes: false }),
    ("Plaque 2x4", PieceDef { w: 2, h: 4, kind: Kind::Plate, smooth: false, stud_holes: false }),
    ("Plaque lisse 2x4", PieceDef { w: 2, h: 4, kind: Kind::Plate, smooth: true, stud_holes: false }),
    ("Rond 1x1", PieceDef { w: 1, h: 1, kind: Kind::Round, smooth: false, stud_holes: false }),
    ("Rond 2x2", PieceDef { w: 2, h: 2, kind: Kind::Round, smooth: false, stud_holes: false }),
    ("Plaque ronde 1x1", PieceDef { w: 1, h: 1, kind: Kind::RoundPlate, smooth: false, stud_holes: false }),
    ("Plaque ronde lisse 1x1", PieceDef { w: 1, h: 1, kind: Kind::RoundPlate, smooth: true, stud_holes: false }),
    ("Plaque ronde 2x2", PieceDef { w: 2, h: 2, kind: Kind::RoundPlate, smooth: false, stud_holes: false }),
    ("Plaque ronde lisse 2x2", PieceDef { w: 2, h: 2, kind: Kind::RoundPlate, smooth: true, stud_holes: false }),
    ("Sloped Brick 2x2", PieceDef { w: 2, h: 2, kind: Kind::Slope, smooth: false, stud_holes: false }),
    ("Sloped Brick 2x3", PieceDef { w: 2, h: 3, kind: Kind::Slope, smooth: false, stud_holes: false }),
    ("Sloped Brick 2x4", PieceDef { w: 2, h: 4, kind: Kind::Slope, smooth: false, stud_holes: false }),
    ("Phare 1x1", PieceDef { w: 1, h: 1, kind: Kind::Headlight, smooth: false, stud_holes: false }),
    ("Engrenage 8 dents", PieceDef { w: 1, h: 1, kind: Kind::Gear, smooth: false, stud_holes: false }),
    ("Engrenage 16 dents", PieceDef { w: 2, h: 2, kind: Kind::Gear, smooth: false, stud_holes: false }),
    ("Engrenage 24 dents", PieceDef { w: 3, h: 3, kind: Kind::Gear, smooth: false, stud_holes: false }),
    ("Engrenage 40 dents", PieceDef { w: 5, h: 5, kind: Kind::Gear, smooth: false, stud_holes: false }),
    ("Technic Bar 1x1 (1 trou)", PieceDef { w: 1, h: 1, kind: Kind::Technic, smooth: false, stud_holes: true }),
    ("Technic Bar 1x2", PieceDef { w: 1, h: 2, kind: Kind::Technic, smooth: false, stud_holes: false }),
    ("Technic Bar 1x2 (2 trous)", PieceDef { w: 1, h: 2, kind: Kind::Technic, smooth: false, stud_holes: true }),
    ("Technic Bar 1x3", PieceDef { w: 1, h: 3, kind: Kind::Technic, smooth: false, stud_holes: false }),
    ("Technic Bar 1x4", PieceDef { w: 1, h: 4, kind: Kind::Technic, smooth: false, stud_holes: false }),
    // axes et connecteurs Technic (tiges horizontales à section cruciforme)
    ("Axe Technic 3", PieceDef { w: 1, h: 3, kind: Kind::Axle, smooth: false, stud_holes: false }),
    ("Axe Technic 4", PieceDef { w: 1, h: 4, kind: Kind::Axle, smooth: false, stud_holes: false }),
    ("Axe Technic 5", PieceDef { w: 1, h: 5, kind: Kind::Axle, smooth: false, stud_holes: false }),
    ("Axe Technic 6", PieceDef { w: 1, h: 6, kind: Kind::Axle, smooth: false, stud_holes: false }),
    ("Axe Technic 7", PieceDef { w: 1, h: 7, kind: Kind::Axle, smooth: false, stud_holes: false }),
    ("Axe Technic 8", PieceDef { w: 1, h: 8, kind: Kind::Axle, smooth: false, stud_holes: false }),
    ("Axe Technic 10", PieceDef { w: 1, h: 10, kind: Kind::Axle, smooth: false, stud_holes: false }),
    ("Axe Technic 12", PieceDef { w: 1, h: 12, kind: Kind::Axle, smooth: false, stud_holes: false }),
    ("Axe avec butée", PieceDef { w: 1, h: 4, kind: Kind::Axle, smooth: false, stud_holes: false }),
    ("Connecteur Technic", PieceDef { w: 1, h: 2, kind: Kind::Axle, smooth: false, stud_holes: false }),
    ("Bague Technic", PieceDef { w: 1, h: 1, kind: Kind::Axle, smooth: false, stud_holes: false }),
    // bague à collerettes 3713 « Technic Bush » (LDraw 3713.dat + p/bush*.dat) :
    // tube d'1 tenon de long qui coulisse sur un axe, avec une collerette
    // ⌀ 0,9 stud à chaque bout, un corps central ⌀ 0,7 et un trou traversant
    // ⌀ 0,6 stud (4,8 mm — le diamètre d'un axe Technic) — catégorie
    // Axes & Connecteurs (taille figée 1x1)
    ("Bague à collerettes", PieceDef { w: 1, h: 1, kind: Kind::Axle, smooth: false, stud_holes: false }),
    ("Pneu Technic", PieceDef { w: 2, h: 2, kind: Kind::RoundPlate, smooth: true, stud_holes: false }),
    ("Roue Technic", PieceDef { w: 3, h: 3, kind: Kind::Gear, smooth: true, stud_holes: false }),
    // crémaillères Technic (gear racks) : dents au pas de 0,4 stud (10 dents / 4 studs)
    ("Crémaillière 1x4", PieceDef { w: 1, h: 4, kind: Kind::Rack, smooth: true, stud_holes: false }),
    ("Crémaillière 1x8", PieceDef { w: 1, h: 8, kind: Kind::Rack, smooth: true, stud_holes: false }),
    ("Crémaillière 1x10", PieceDef { w: 1, h: 10, kind: Kind::Rack, smooth: true, stud_holes: false }),
    ("Crémaillière 1x16", PieceDef { w: 1, h: 16, kind: Kind::Rack, smooth: true, stud_holes: false }),
    // pins à friction Technic (chevilles) : axe horizontal, longueur = h
    ("Pin à friction 1x1", PieceDef { w: 1, h: 1, kind: Kind::Pin, smooth: true, stud_holes: false }),
    ("Pin à friction 1x2", PieceDef { w: 1, h: 2, kind: Kind::Pin, smooth: true, stud_holes: false }),
    // pentes inversées 45° (miroir vertical des pentes : dessus plein)
    ("Pente inversée 1x2", PieceDef { w: 1, h: 2, kind: Kind::SlopeInv, smooth: false, stud_holes: false }),
    ("Pente inversée 2x2", PieceDef { w: 2, h: 2, kind: Kind::SlopeInv, smooth: false, stud_holes: false }),
    // arches de château (découpe en arc sous le dessous, traversant l'épaisseur)
    ("Arche 1x4", PieceDef { w: 1, h: 4, kind: Kind::Arch, smooth: false, stud_holes: false }),
    ("Arche 1x6", PieceDef { w: 1, h: 6, kind: Kind::ArchTall, smooth: false, stud_holes: false }),
    ("Arche 1x8", PieceDef { w: 1, h: 8, kind: Kind::ArchTall, smooth: false, stud_holes: false }),
    // fenêtre et porte de château
    ("Fenêtre 1x1", PieceDef { w: 1, h: 1, kind: Kind::Window, smooth: false, stud_holes: false }),
    ("Porte 1x4", PieceDef { w: 1, h: 4, kind: Kind::Door, smooth: true, stud_holes: false }),
    // charnières de château : mâle (tige) et femelle (douille) qui se lient
    ("Charnière à tige 1x2", PieceDef { w: 1, h: 2, kind: Kind::HingeMale, smooth: false, stud_holes: false }),
    ("Charnière à douille 1x2", PieceDef { w: 1, h: 2, kind: Kind::HingeFemale, smooth: false, stud_holes: false }),
    // connecteur double embout type 3673 : collerette centrale qui se coince
    // entre deux pièces, embouts creux à lèvres de retenue (lie deux pièces)
    ("Pin connecteur 1x2", PieceDef { w: 1, h: 2, kind: Kind::Pin, smooth: true, stud_holes: false }),
    // pin axe 3749 : demi-axe cruciforme 1 tenon + collerette centrale +
    // demi-pin lisse avec trou rond borgne — 2 tenons de long au total
    ("Pin axe 1x2", PieceDef { w: 1, h: 2, kind: Kind::Pin, smooth: true, stud_holes: false }),
    // support de volet 3581 : colonne 1x1 de 2 briques avec plots de clips
    // sur la face +x (reçoit le volet 2x2 3582) — catégorie Fenêtres
    ("Support volet 1x1", PieceDef { w: 1, h: 1, kind: Kind::ShutterHolder, smooth: false, stud_holes: false }),
    // clôture à treillis 3185 : 1 tenon d'épaisseur, longueur libre,
    // 2 briques de haut — catégorie Spéciales
    ("Clôture 1x4", PieceDef { w: 1, h: 4, kind: Kind::Fence, smooth: true, stud_holes: false }),
    ("Clôture 1x4 h1", PieceDef { w: 1, h: 4, kind: Kind::Fence, smooth: true, stud_holes: false }),
    ("Plaque trouée 2x3", PieceDef { w: 2, h: 3, kind: Kind::PlateHole, smooth: false, stud_holes: false }),
    // treuil 73037 : cuvette 2x4, tambour à axe longitudinal, manivelle qui
    // déborde à l'extrémité +y — catégorie Spéciales (taille verrouillée 2x4)
    ("Treuil 2x4", PieceDef { w: 2, h: 4, kind: Kind::Winch, smooth: false, stud_holes: false }),
    // connecteur 3651 « Axle and Pin Connector » : corps 1x2 avec manchon
    // creux à trou d'axe cruciforme borgne (vers -y à rot 0), trou à pin
    // traversant selon x, un tenon dessus et un dessous — catégorie
    // Axes & Connecteurs (taille figée 1x2)
    ("Connecteur axe-pin 1x2", PieceDef { w: 1, h: 2, kind: Kind::Axle, smooth: false, stud_holes: false }),
    // pente double 3300 « Slope 33 2x2 Double » (LDraw 3300.dat) : dalle 2x2
    // de 1/6 de brique + toit en pignon sans tenons (faîtage selon x au
    // centre), 7/12 de brique de haut au total — catégorie Slope (taille
    // figée 2x2)
    ("Pente double 2x2", PieceDef { w: 2, h: 2, kind: Kind::Slope, smooth: false, stud_holes: false }),
    ("Plaque biseautée 3x3", PieceDef { w: 3, h: 3, kind: Kind::Plate, smooth: false, stud_holes: false }),
    ("Plaque jumper 1x2", PieceDef { w: 1, h: 2, kind: Kind::Plate, smooth: false, stud_holes: false }),
    // plaque clip 4085b « Plate 1x1 with U Clip Thin (Vertical Grip) »
    // (LDraw 4085b.dat + p/clip10.dat) : plaque 1x1 avec un tenon central
    // et, sur le côté local -y, un clip en U vertical (col, épaules
    // évasées, deux bras, fente à fond arrondi ouverte à l'extrémité) qui
    // déborde de 0,7 stud et couvre toute la hauteur de la plaque —
    // catégorie Briques & Plates (taille figée 1x1)
    ("Plaque clip 1x1", PieceDef { w: 1, h: 1, kind: Kind::Plate, smooth: false, stud_holes: false }),
    // plaque Technic 32001 « Technic Plate 2x6 with 5 Holes » : plaque
    // 2x6 (1/3 de brique) avec 12 tenons et 5 trous VERTICAUX
    // traversants ⌀ 4,8 mm entre les tenons, sur la ligne médiane
    // (frontières de colonnes) — catégorie Briques & Plates (taille
    // figée 2x6)
    ("Plaque Technic 2x6", PieceDef { w: 2, h: 6, kind: Kind::Plate, smooth: false, stud_holes: false }),
];

pub fn color_hex(name: &str) -> &'static str {
    LEGO_COLORS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, h)| *h)
        .unwrap_or("#999999")
}

/// Alpha d'une couleur (1.0 = opaque) : lu dans le hex étendu #RRGGBBAA.
/// Les couleurs « Transparente … » portent un alpha < 1 ; sert à séparer
/// les pièces transparentes dans le maillage GPU (seconde passe avec
/// blending) et à connaître l'alpha uniforme de cette passe.
pub fn color_alpha(name: &str) -> f32 {
    let h = color_hex(name).trim_start_matches('#');
    if h.len() >= 8 {
        u8::from_str_radix(&h[6..8], 16)
            .map(|a| a as f32 / 255.0)
            .unwrap_or(1.0)
    } else {
        1.0
    }
}

pub fn piece_def(piece_type: &str) -> Option<PieceDef> {
    let d = PIECES
        .iter()
        .find(|(n, _)| *n == piece_type)
        .map(|(_, d)| *d)
        .or_else(|| parse_piece_name(piece_type))?;
    // les règles de catégorie s'appliquent partout (ex. largeur Technic = 1)
    let (w, h) = apply_category_rules(d.kind, d.w, d.h);
    // une crémaillière ou un pin n'a jamais de tenons
    let smooth = d.smooth || matches!(d.kind, Kind::Rack | Kind::Pin);
    Some(PieceDef {
        w,
        h,
        kind: d.kind,
        smooth,
        stud_holes: d.stud_holes,
    })
}

/// Préfixe de catégorie utilisé dans les noms de pièces (« Brique 2x4 »).
pub fn kind_prefix(kind: Kind) -> &'static str {
    match kind {
        Kind::Brick => "Brique",
        Kind::Plate => "Plaque",
        Kind::Round => "Rond",
        Kind::RoundPlate => "Plaque ronde",
        Kind::Slope => "Sloped Brick",
        Kind::Headlight => "Phare",
        Kind::Technic => "Technic Bar",
        Kind::Gear => "Engrenage",
        Kind::Axle => "Axe Technic",
        Kind::Rack => "Crémaillière",
        Kind::Pin => "Pin à friction",
        Kind::SlopeInv => "Pente inversée",
        Kind::Arch | Kind::ArchTall => "Arche",
        Kind::Window => "Fenêtre",
        Kind::Door => "Porte",
        Kind::HingeMale => "Charnière à tige",
        Kind::HingeFemale => "Charnière à douille",
        Kind::ShutterHolder => "Support volet",
        Kind::Fence => "Clôture",
        Kind::PlateHole => "Plaque trouée",
        Kind::Winch => "Treuil",
    }
}

/// Suffixe de hauteur optionnel « h<N> » (N en briques, 0,5 à 6) :
/// « Pente 2x3 h2 », « Pente inversée 1x2 h1.5 ». Retourne le nom tronqué
/// et la hauteur ; None si le suffixe est absent ou invalide.
fn strip_height_suffix(name: &str) -> Option<(&str, f32)> {
    let (head, suffix) = name.rsplit_once(' ')?;
    let num = suffix.strip_prefix('h')?;
    let h: f32 = num.parse().ok()?;
    if !(0.5..=6.0).contains(&h) {
        return None;
    }
    Some((head, h))
}

/// Hauteur d'une pièce en briques (1,0 = 1 brique) : suffixe « h<N> » du nom
/// s'il est présent (après retrait des suffixes « coin » et « a<N> »), sinon
/// hauteur par défaut du kind.
pub fn piece_height_of(piece_type: &str) -> f32 {
    let name = strip_corner_suffix(piece_type).unwrap_or(piece_type);
    let name = strip_angle_suffix(name).map(|(n, _)| n).unwrap_or(name);
    if let Some((_, h)) = strip_height_suffix(name) {
        return h;
    }
    // connecteur 3651 : corps de 20 LDU = 5/6 de brique (tenons dessus et
    // dessous dessinés en plus, comme pour les briques)
    if is_connecteur_3651(name) {
        return C3651_CORPS_H;
    }
    // pente double 3300 : 14 LDU = 7/12 de brique (dalle + toit en pignon)
    if is_pente_double(name) {
        return PENTE_DOUBLE_H;
    }
    piece_def(piece_type)
        .map(|d| piece_height(d.kind))
        .unwrap_or(BRICK_HEIGHT)
}

/// Suffixe « h<N> » à ajouter à un nom de pièce pour une hauteur différente
/// de `defaut` briques (chaîne vide si h == defaut, afin de préserver les
/// noms existants : 1 brique pour les pentes, 2 pour la clôture).
pub fn format_height_suffix(h: f32, defaut: f32) -> String {
    if (h - defaut).abs() < 0.01 {
        return String::new();
    }
    if (h - h.round()).abs() < 0.01 {
        format!(" h{}", h.round() as i32)
    } else {
        format!(" h{:.1}", h)
    }
}

/// Angle de rampe par défaut des pentes (°) : tan(32°) / 1,2 ≈ 0,521,
/// lhistorique SLOPE_MAX_DROP.
pub const SLOPE_ANGLE_DEFAULT: f32 = 32.0;

/// Suffixe « a<N> » (angle de rampe en degrés) : parse le dernier token.
fn strip_angle_suffix(name: &str) -> Option<(&str, f32)> {
    let (head, suffix) = name.rsplit_once(' ')?;
    let num = suffix.strip_prefix('a')?;
    let a: f32 = num.parse().ok()?;
    if !(15.0..=85.0).contains(&a) {
        return None;
    }
    Some((head, a))
}

/// Suffixe « coin » (pente à double rampe) : dernier token du nom.
/// « Pente 2x2 h3 a65 coin » → « Pente 2x2 h3 a65 ».
fn strip_corner_suffix(name: &str) -> Option<&str> {
    name.strip_suffix(" coin")
}

/// Pente à double rampe (coin) : suffixe « coin » du nom s'il est présent.
/// Le plat supérieur est réduit à 1×1 stud au coin arrière-gauche et deux
/// faces adjacentes (avant et droite) sont en pente.
pub fn slope_corner_of(piece_type: &str) -> bool {
    strip_corner_suffix(piece_type).is_some()
}

/// Suffixe « coin » à ajouter à un nom de pente pour une double rampe
/// (chaîne vide sinon, afin de préserver les noms existants).
pub fn format_corner_suffix(corner: bool) -> String {
    if corner {
        " coin".to_string()
    } else {
        String::new()
    }
}

/// Angle de rampe d'une pente (°) : suffixe « a<N> » du nom s'il est
/// présent (après retrait du suffixe « coin »), sinon 32° (comportement
/// historique).
pub fn slope_angle_of(piece_type: &str) -> f32 {
    let name = strip_corner_suffix(piece_type).unwrap_or(piece_type);
    strip_angle_suffix(name)
        .map(|(_, a)| a)
        .unwrap_or(SLOPE_ANGLE_DEFAULT)
}

/// Suffixe « a<N> » à ajouter à un nom de pente pour un angle différent de
/// 32° (chaîne vide sinon, afin de préserver les noms existants).
pub fn format_angle_suffix(angle: f32) -> String {
    if (angle - SLOPE_ANGLE_DEFAULT).abs() < 0.5 {
        return String::new();
    }
    format!(" a{}", angle.round() as i32)
}

/// Parse un nom de pièce à taille libre du type « Brique 3x5 ».
/// Permet de saisir des dimensions arbitraires (1 à 32 studs, taille de la grille).
fn parse_piece_name(name: &str) -> Option<PieceDef> {
    // suffixes optionnels en fin de nom : « … coin » (double rampe) puis
    // « … a65 » (angle de rampe) puis « … h2 » (hauteur) — lus aussi via
    // slope_corner_of / slope_angle_of / piece_height_of
    let name = match strip_corner_suffix(name) {
        Some(n) => n,
        None => name,
    };
    let name = match strip_angle_suffix(name) {
        Some((n, _)) => n,
        None => name,
    };
    // suffixe de hauteur optionnel : « Pente 2x3 h2 » (lu via piece_height_of)
    let name = match strip_height_suffix(name) {
        Some((n, _)) => n,
        None => name,
    };
    // variante « 2 trous sous les tenons » : « Technic Bar 1x2 (2 trous) »…
    let (name, stud_holes) = match name
        .strip_suffix(" (2 trous)")
        .or_else(|| name.strip_suffix(" (1 trou)"))
    {
        Some(n) => (n, true),
        None => (name, false),
    };
    // engrenage : « Engrenage 16 dents » → emprise carrée dents/8 studs
    if let Some(nd) = name.strip_suffix(" dents") {
        if let Some((prefix, teeth_s)) = nd.rsplit_once(' ') {
            if prefix == "Engrenage" {
                let teeth: i32 = teeth_s.parse().ok()?;
                if teeth % 8 != 0 || !(8..=160).contains(&teeth) {
                    return None;
                }
                let n = teeth / 8;
                return Some(PieceDef { w: n, h: n, kind: Kind::Gear, smooth: false, stud_holes });
            }
        }
    }
    let (prefix, dims) = name.rsplit_once(' ')?;
    // variante lisse : « Plaque lisse 3x5 », « Plaque ronde lisse 2x2 »…
    let (prefix, smooth) = match prefix.strip_suffix(" lisse") {
        Some(p) => (p, true),
        None => (prefix, false),
    };
    let kind = match prefix {
        "Brique" => Kind::Brick,
        "Plaque" | "Plaque biseautée" | "Plaque jumper" | "Plaque clip" | "Plaque Technic" => Kind::Plate,
        "Rond" => Kind::Round,
        "Plaque ronde" => Kind::RoundPlate,
        "Pente" | "Sloped Brick" | "Pente double" => Kind::Slope,
        "Phare" => Kind::Headlight,
        "Technic" | "Technic Bar" => Kind::Technic,
        "Engrenage" => Kind::Gear,
        "Crémaillière" => Kind::Rack,
        "Pin" | "Pin à friction" | "Pin connecteur" | "Pin axe" => Kind::Pin,
        "Axe" | "Axe Technic" | "Connecteur" | "Connecteur Technic" | "Connecteur axe-pin" | "Bague" | "Bague Technic" | "Bague à collerettes" => {
            Kind::Axle
        }
        "Pente inversée" => Kind::SlopeInv,
        "Arche" => Kind::Arch,
        "Fenêtre" => Kind::Window,
        "Porte" => Kind::Door,
        "Support volet" => Kind::ShutterHolder,
        "Clôture" => Kind::Fence,
        "Plaque trouée" => Kind::PlateHole,
        "Treuil" => Kind::Winch,
        "Charnière à tige" | "Charnière mâle" => Kind::HingeMale,
        "Charnière à douille" | "Charnière femelle" => Kind::HingeFemale,
        _ => return None,
    };
    let (w, h) = dims.split_once('x')?;
    let w: i32 = w.parse().ok()?;
    let h: i32 = h.parse().ok()?;
    if !(1..=GRID_W).contains(&w) || !(1..=GRID_H).contains(&h) {
        return None;
    }
    // connecteur 3651 : géométrie dédiée, taille figée 1x2
    if prefix == "Connecteur axe-pin" && (w, h) != (1, 2) {
        return None;
    }
    // pente double 3300 : géométrie dédiée, taille figée 2x2
    if prefix == "Pente double" && (w, h) != (2, 2) {
        return None;
    }
    // plaque biseautée 2450 : géométrie dédiée, taille figée 3x3
    if prefix == "Plaque biseautée" && (w, h) != (3, 3) {
        return None;
    }
    // plaque jumper 15573 : géométrie dédiée, taille figée 1x2
    if prefix == "Plaque jumper" && (w, h) != (1, 2) {
        return None;
    }
    // plaque clip 4085b : géométrie dédiée, taille figée 1x1
    if prefix == "Plaque clip" && (w, h) != (1, 1) {
        return None;
    }
    // plaque Technic 32001 et variantes 2xN : géométrie dédiée, largeur
    // figée à 2 (trous verticaux sur la ligne médiane entre les tenons),
    // longueur libre
    if prefix == "Plaque Technic" && w != 2 {
        return None;
    }
    // bague à collerettes 3713 : géométrie dédiée, taille figée 1x1
    if prefix == "Bague à collerettes" && (w, h) != (1, 1) {
        return None;
    }
    // arche : 2 briques de haut à partir de 6 studs de long (3307/3308)
    let kind = if kind == Kind::Arch && h >= 6 {
        Kind::ArchTall
    } else {
        kind
    };
    Some(PieceDef { w, h, kind, smooth, stud_holes })
}

/// Module de règles par catégorie : contraintes de saisie et particularités
/// déduites de la catégorie de la pièce (ex. largeur bloquée à 1 pour les
/// Technic Bar, trous traversants entre les tenons, tenons creux…).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CategoryRules {
    /// Largeur imposée en studs (None = saisie libre)
    pub lock_width: Option<i32>,
    /// Longueur imposée en studs (None = saisie libre)
    pub lock_length: Option<i32>,
    /// Trous traversants sur les grandes faces, entre les tenons
    pub side_holes: bool,
    /// Tenons creux sur le dessus
    pub hollow_studs: bool,
}

/// Règles de la catégorie : les Technic Bar ont la largeur bloquée à 1 stud,
/// des trous traversants entre les tenons et des tenons creux.
pub fn category_rules(kind: Kind) -> CategoryRules {
    match kind {
        Kind::Technic => CategoryRules {
            lock_width: Some(1),
            lock_length: None,
            side_holes: true,
            hollow_studs: true,
        },
        // axes et connecteurs : largeur bloquée à 1 stud (tige)
        Kind::Axle => CategoryRules {
            lock_width: Some(1),
            lock_length: None,
            side_holes: false,
            hollow_studs: false,
        },
        // crémaillères : largeur bloquée à 1 stud (barre), longueur libre
        Kind::Rack => CategoryRules {
            lock_width: Some(1),
            lock_length: None,
            side_holes: false,
            hollow_studs: false,
        },
        // pins à friction : largeur bloquée à 1 stud (diamètre), longueur libre
        Kind::Pin => CategoryRules {
            lock_width: Some(1),
            lock_length: None,
            side_holes: false,
            hollow_studs: false,
        },
        // arches et porte : épaisseur bloquée à 1 stud (panneau)
        Kind::Arch | Kind::ArchTall | Kind::Door => CategoryRules {
            lock_width: Some(1),
            lock_length: None,
            side_holes: false,
            hollow_studs: false,
        },
        // fenêtre 1x1 : taille fixe, tenon creux
        Kind::Window => CategoryRules {
            lock_width: Some(1),
            lock_length: Some(1),
            side_holes: false,
            hollow_studs: true,
        },
        // charnières : taille fixe 1x2
        Kind::HingeMale | Kind::HingeFemale => CategoryRules {
            lock_width: Some(1),
            lock_length: Some(2),
            side_holes: false,
            hollow_studs: false,
        },
        // support de volet 3581 : empreinte fixe 1x1
        Kind::ShutterHolder => CategoryRules {
            lock_width: Some(1),
            lock_length: Some(1),
            side_holes: false,
            hollow_studs: false,
        },
        // clôture 3185 : épaisseur fixe 1 tenon, longueur libre
        Kind::Fence => CategoryRules {
            lock_width: Some(1),
            lock_length: None,
            side_holes: false,
            hollow_studs: false,
        },
        // plaque trouée 3176 : largeur bloquée à 2 studs (partie plate +
        // arrondi), longueur libre (l'arrondi et le trou s'adaptent)
        Kind::PlateHole => CategoryRules {
            lock_width: Some(2),
            lock_length: None,
            side_holes: false,
            hollow_studs: false,
        },
        // treuil 73037 : géométrie fixe, empreinte verrouillée 2x4
        Kind::Winch => CategoryRules {
            lock_width: Some(2),
            lock_length: Some(4),
            side_holes: false,
            hollow_studs: false,
        },
        _ => CategoryRules {
            lock_width: None,
            lock_length: None,
            side_holes: false,
            hollow_studs: false,
        },
    }
}

/// Applique les règles de catégorie à une taille (largeur × longueur) :
/// ex. une Technic Bar saisie en 3x4 devient 1x4 (largeur bloquée à 1).
pub fn apply_category_rules(kind: Kind, w: i32, h: i32) -> (i32, i32) {
    if kind == Kind::Gear {
        // engrenage : emprise carrée (diamètre primitif = dents/8 studs)
        let n = w.max(h).clamp(1, 20);
        return (n, n);
    }
    let r = category_rules(kind);
    let w = r.lock_width.unwrap_or(w).clamp(1, GRID_W);
    let h = r.lock_length.unwrap_or(h).clamp(1, GRID_H);
    (w, h)
}

/// Positions locales (le long de la longueur) des trous traversants des
/// grandes faces. Variante standard : entre les tenons, soit longueur − 1
/// trous (1x2 → 1 trou, 1x3 → 2 trous, 1x4 → 3 trous…). Variante
/// « stud_holes » (ex. Technic Bar 1x2 (2 trous)) : un trou sous chaque
/// tenon, soit longueur trous (1x2 → 2 trous en 0,5 et 1,5).
pub fn hole_positions(def: &PieceDef) -> Vec<f32> {
    if !category_rules(def.kind).side_holes {
        return vec![];
    }
    if def.stud_holes {
        (0..def.h).map(|k| k as f32 + 0.5).collect()
    } else {
        (1..def.h).map(|k| k as f32).collect()
    }
}

/// Géométrie d'un engrenage Lego Technic. Module Lego : rayon de pas =
/// dents/16 studs, diamètre primitif = dents/8 studs = emprise carrée n×n
/// avec n = dents/8 (8 dents → 1x1, 16 → 2x2, 24 → 3x3, 40 → 5x5).
#[derive(Clone, Copy, Debug)]
pub struct GearGeom {
    pub teeth: usize,
    /// Rayon primitif — sert à la règle d'engrènement (distance entre axes
    /// = somme des rayons de pas), branchée prochainement.
    #[allow(dead_code)]
    pub r_pitch: f32,
    pub r_tip: f32,
    pub r_root: f32,
    pub r_hub: f32,
}

pub fn gear_geom(n: i32) -> GearGeom {
    let nf = n.max(1) as f32;
    let r_pitch = nf / 2.0;
    GearGeom {
        teeth: (8.0 * nf).round() as usize,
        r_pitch,
        r_tip: r_pitch + 0.12,
        r_root: (r_pitch - 0.12).max(0.15),
        r_hub: 0.3 + 0.08 * nf,
    }
}

/// Contour denté (centre à l'origine, sens anti-horaire) : 4 points par dent
/// (pied, tête, tête, pied) — dents trapézoïdales.
pub fn gear_outline(g: &GearGeom) -> Vec<(f32, f32)> {
    let tau = std::f32::consts::TAU;
    let pitch_ang = tau / g.teeth as f32;
    let half_root = pitch_ang * 0.30;
    let half_tip = pitch_ang * 0.17;
    let mut pts = Vec::with_capacity(g.teeth * 4);
    for i in 0..g.teeth {
        let ac = (i as f32 + 0.5) * pitch_ang;
        for (r, da) in [
            (g.r_root, -half_root),
            (g.r_tip, -half_tip),
            (g.r_tip, half_tip),
            (g.r_root, half_root),
        ] {
            let a = ac + da;
            pts.push((r * a.cos(), r * a.sin()));
        }
    }
    pts
}

/// Trous d'allègement (dx, dy, rayon en studs relatifs au centre) :
/// 8 dents → aucun ; 16/24 dents → 4 trous en 2x2 ; 40 dents et + → 8 en couronne.
pub fn gear_lightening_holes(n: i32) -> Vec<(f32, f32, f32)> {
    let nf = n as f32;
    if n <= 1 {
        vec![]
    } else if n <= 3 {
        let d = 0.22 * nf;
        let r = 0.06 * nf + 0.03;
        vec![(-d, -d, r), (d, -d, r), (-d, d, r), (d, d, r)]
    } else {
        let ring = 0.3 * nf;
        let r = 0.045 * nf;
        (0..8)
            .map(|i| {
                let a = i as f32 / 8.0 * std::f32::consts::TAU + std::f32::consts::FRAC_PI_8;
                (ring * a.cos(), ring * a.sin(), r)
            })
            .collect()
    }
}

/// Croix d'axe Technic (section de l'axe ⌀ 4,8 mm = 0,6 stud) : polygone en
/// plus, centre à l'origine, sens anti-horaire. wa = demi-largeur de bras,
/// la = demi-longueur de bras (studs).
pub fn axle_cross(wa: f32, la: f32) -> Vec<(f32, f32)> {
    vec![
        (wa, la),
        (-wa, la),
        (-wa, wa),
        (-la, wa),
        (-la, -wa),
        (-wa, -wa),
        (-wa, -la),
        (wa, -la),
        (wa, -wa),
        (la, -wa),
        (la, wa),
        (wa, wa),
    ]
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..8].to_string()
}

/// Spécification d'une tige Technic (Kind::Axle) d'après son nom :
/// (diamètre en studs, butée d'arrêt présente). Axe standard ⌀ 0,55 ;
/// connecteur ⌀ 0,9 ; bague ⌀ 1,0 ; « Axe avec butée » = axe + disque d'arrêt.
pub fn axle_spec(name: &str) -> (f32, bool) {
    if is_bague_collerettes(name) {
        (0.9, false) // collerettes ⌀ 0,9 stud (corps central ⌀ 0,7)
    } else if name.starts_with("Connecteur") {
        (0.9, false)
    } else if name.starts_with("Bague") {
        (1.0, false)
    } else if name.starts_with("Axe avec butée") {
        (0.55, true)
    } else {
        (0.55, false)
    }
}

/// Bague à collerettes 3713 « Technic Bush » : tube d'1 tenon de long
/// coulissant sur un axe Technic, avec une collerette à chaque bout.
/// Décodé de LDraw 3713.dat + p/bush.dat + p/bush0/bush1.dat : collerettes
/// de rayon 9 LDU (0,45 stud) sur 3 LDU à chaque bout, chanfreins de 1 LDU,
/// corps central de rayon 7 LDU (0,35 stud), trou traversant de rayon 6 LDU
/// (0,30 stud = ⌀ 4,8 mm, le diamètre d'un axe Technic). Partie symétrique.
pub fn is_bague_collerettes(name: &str) -> bool {
    name.starts_with("Bague à collerettes")
}

/// Profil extérieur de la bague à collerettes : points (t, rayon en studs)
/// le long de l'axe (t = 0..1 sur la longueur d'1 tenon) — collerette
/// r=0,45 aux deux bouts, chanfrein, corps central r=0,35.
pub const BC_PROFIL: &[(f32, f32)] = &[
    (0.00, 0.45),
    (0.15, 0.45),
    (0.20, 0.35),
    (0.80, 0.35),
    (0.85, 0.45),
    (1.00, 0.45),
];

/// Rayon du trou traversant de la bague à collerettes (0,30 stud = ⌀ 4,8 mm,
/// comme les trous Technic — un axe ⌀ 0,55 y coulisse).
pub const BC_TROU_R: f32 = 0.30;

/// Rayon extérieur de la bague à collerettes à la fraction t de sa longueur
/// (interpolation linéaire entre les points de BC_PROFIL).
pub fn bc_rayon(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    for w in BC_PROFIL.windows(2) {
        let (t0, r0) = w[0];
        let (t1, r1) = w[1];
        if t >= t0 && t <= t1 {
            let u = if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.0 };
            return r0 + (r1 - r0) * u;
        }
    }
    BC_PROFIL[BC_PROFIL.len() - 1].1
}

/// Pas des dents d'une crémaillière Technic : 0,4 stud (3,2 mm) — 10 dents
/// sur 4 studs (rack 3743), soit le module des engrenages LEGO (rayon
/// primitif = dents/16 studs → pas circulaire ≈ π/8 stud).
pub const RACK_PITCH: f32 = 0.4;
/// Épaisseur d'une dent à la base (studs, le long de la barre).
pub const RACK_TOOTH_T: f32 = 0.16;
/// Hauteur d'une dent au-dessus du dessus de la barre (couches).
pub const RACK_TOOTH_H: f32 = 0.45;
/// Inclinaison d'une dent : décalage du sommet vers +y (studs).
pub const RACK_TOOTH_LEAN: f32 = 0.12;

/// Bords avant (y local) des dents d'une crémaillière de longueur `len`
/// studs. Le bloc de dents est centré sur la barre en tenant compte de
/// l'inclinaison (le sommet de la dernière dent ne doit pas déborder).
/// Profil d'une dent (plan y-z, extrudé sur toute la largeur) :
/// base (y, z1) → (y+T, z1), sommet (y+lean, z1+H) → (y+T+lean, z1+H).
pub fn rack_teeth(len: f32) -> Vec<f32> {
    let count = (len / RACK_PITCH).floor().max(1.0) as usize;
    let block = (count - 1) as f32 * RACK_PITCH + RACK_TOOTH_T + RACK_TOOTH_LEAN;
    let start = (len - block) / 2.0;
    (0..count).map(|k| start + k as f32 * RACK_PITCH).collect()
}

/// Rayon de la tête d'un pin à friction (studs) : ⌀ 0,8 stud ≈ 6,4 mm.
pub const PIN_HEAD_R: f32 = 0.40;
/// Épaisseur de la tête le long de l'axe (studs).
pub const PIN_HEAD_T: f32 = 0.18;
/// Rayon de la tige : ⌀ 0,55 stud — rentre dans les trous Technic ⌀ 0,6 stud
/// (4,8 mm) avec le même jeu que les axes.
pub const PIN_SHAFT_R: f32 = 0.275;
/// Rayon de l'épaulement de friction : ⌀ 0,64 stud (léger serrage dans le trou).
pub const PIN_RIDGE_R: f32 = 0.32;
/// Rayon du bout chanfreiné.
pub const PIN_TIP_R: f32 = 0.18;

/// Profil d'un pin à friction de longueur `len` studs : liste de points
/// (position axiale t le long de l'axe local y, rayon en studs), de la tête
/// (t=0) au bout chanfreiné (t=len). La surface est obtenue par révolution
/// autour de l'axe ; les disques d'extrémité sont les calottes t=0 (rayon
/// tête) et t=len (rayon du bout).
pub fn pin_profile(len: f32) -> Vec<(f32, f32)> {
    let head_t = PIN_HEAD_T.min(len * 0.35);
    let tip = 0.10f32.min(len * 0.2);
    let ridge_w = 0.12f32.min(len * 0.25);
    let ridge_at = (len - tip - ridge_w - 0.08).max(head_t + 0.05);
    vec![
        (0.0, PIN_HEAD_R),
        (head_t, PIN_HEAD_R),
        (head_t, PIN_SHAFT_R),
        (ridge_at, PIN_SHAFT_R),
        (ridge_at, PIN_RIDGE_R),
        (ridge_at + ridge_w, PIN_RIDGE_R),
        (ridge_at + ridge_w, PIN_SHAFT_R),
        (len - tip, PIN_SHAFT_R),
        (len, PIN_TIP_R),
    ]
}

/// Vrai pour un connecteur double embout type 3673 (nom commençant par
/// « Pin connecteur ») : collerette centrale qui se coince entre deux
/// pièces, deux tiges symétriques à lèvres de retenue, embouts creux.
pub fn is_connecteur(name: &str) -> bool {
    name.starts_with("Pin connecteur")
}

/// Vrai pour un pin axe type 3749 (nom commençant par « Pin axe ») :
/// demi-axe cruciforme + collerette centrale + demi-pin lisse avec trou
/// rond borgne (modèle LDraw 3749.dat / connect8.dat).
pub fn is_axle_pin(name: &str) -> bool {
    name.starts_with("Pin axe")
}

/// Vrai pour le connecteur 3651 « Axle and Pin Connector » (nom commençant
/// par « Connecteur axe-pin ») : corps 1x2 posé sur le plateau, manchon
/// creux à trou d'axe cruciforme borgne dépassant vers -y à rot 0 (le bout
/// à croix fait face à l'observateur Face, comme les pins), trou à pin
/// traversant selon x, un tenon sur le dessus et un sur le dessous.
pub fn is_connecteur_3651(name: &str) -> bool {
    name.starts_with("Connecteur axe-pin")
}

/// Géométrie du connecteur 3651 (décodée de LDraw 3651.dat — 20 LDU = 1
/// stud, 24 LDU = 1 brique). Repère local app : x ∈ [0,1] (largeur),
/// y ∈ [0,2] (longueur, manchon vers y=0), z en briques depuis le dessous
/// du corps. Correspondances LDraw -> app : x_app = (x_l+10)/20,
/// y_app = (10-z_l)/20, z_app = (10-y_l)/24.
pub const C3651_CORPS_H: f32 = 5.0 / 6.0; // hauteur du corps (20 LDU)
pub const C3651_AXE_Z: f32 = 10.0 / 24.0; // hauteur de l'axe (mi-corps)
pub const C3651_PIN_Y: f32 = 1.5; // trou à pin + tenons (LDraw z=-20)
pub const C3651_PIN_R: f32 = 0.3; // rayon du trou à pin (6 LDU)
pub const C3651_PIN_BAGUE_R: f32 = 0.45; // bague d'entrée du trou (9 LDU)
pub const C3651_BARILLET_Y0: f32 = 0.85; // barillet avant (LDraw z≈-7)
pub const C3651_BARILLET_Y1: f32 = 1.417; // arrière du barillet (z_l=-18.34)
pub const C3651_BARILLET_R: f32 = 0.5; // rayon du barillet (10 LDU)
pub const C3651_CONE_Y0: f32 = 0.8; // cône de raccord manchon/corps (z_l=-6)
pub const C3651_MANCHON_R: f32 = 0.3; // rayon du manchon (6 LDU)
pub const C3651_STRIE_R: f32 = 0.35; // rayon des stries de friction (7 LDU)
pub const C3651_COLLIER_Y1: f32 = 0.2; // collerette (LDraw z=+6..+10)
pub const C3651_COLLIER_R: f32 = 0.45; // rayon de la collerette (9 LDU)
pub const C3651_TROU_Y1: f32 = 1.0; // fond borgne du trou d'axe (z_l=-10)
pub const C3651_QUEUE_Y0: f32 = 1.8; // début de l'arrondi arrière (z_l=-26)
pub const C3651_QUEUE_Y1: f32 = 1.95; // fond arrière (z_l=-29)
pub const C3651_TENON_R: f32 = 0.3; // rayon des tenons dessus/dessous (6 LDU)
pub const C3651_CROIX_WA: f32 = 0.114; // demi-largeur de bras de la croix
pub const C3651_CROIX_LA: f32 = 0.3; // demi-longueur de bras (⌀ 4,8 mm)
/// Profil de révolution du manchon + cône + barillet, du bout (y=0) vers
/// le corps : (y local, rayon en studs). Stries de friction modélisées en
/// bourrelet annulaire (même convention que les pins à friction).
pub fn c3651_profil() -> Vec<(f32, f32)> {
    vec![
        (0.0, C3651_COLLIER_R),
        (0.15, C3651_COLLIER_R),
        (C3651_COLLIER_Y1, C3651_STRIE_R),
        (0.75, C3651_STRIE_R),
        (C3651_CONE_Y0, C3651_STRIE_R),
        (C3651_BARILLET_Y0, C3651_BARILLET_R),
        (C3651_BARILLET_Y1, C3651_BARILLET_R),
    ]
}

/// Vrai pour la pente double 3300 « Slope 33 2x2 Double » (nom commençant
/// par « Pente double ») : dalle 2x2 de 1/6 de brique + toit en pignon sans
/// tenons — le faîtage court selon x au centre (y = 1), les égouts sont aux
/// bords y = 0 et y = 2 à hauteur de dalle, 7/12 de brique au total.
pub fn is_pente_double(name: &str) -> bool {
    name.starts_with("Pente double")
}

/// Plaque biseautée 2450 « Wedge Plate 3x3 Cut Corner » : plaque 3x3 dont
/// le coin local (x=3, y=0) est coupé par une diagonale de (1,0) à (3,2)
/// (décodé de ldraw/parts/2450.dat : corps 8 LDU = 1/3 de brique, 6 tenons).
pub fn is_plaque_bisautee(name: &str) -> bool {
    name.starts_with("Plaque biseautée")
}

/// Contour local de la plaque biseautée 2450 (sens anti-horaire, aire
/// positive) : le coin (3,0) est remplacé par l'arête diagonale (1,0)-(3,2).
pub const PB_CONTOUR: [(f32, f32); 5] = [
    (0.0, 0.0),
    (1.0, 0.0),
    (3.0, 2.0),
    (3.0, 3.0),
    (0.0, 3.0),
];

/// Centres des 6 tenons de la plaque biseautée 2450 : les cases dont le
/// centre reste sous la diagonale y = x - 1 (les 3 cases du coin coupé
/// n'en portent pas, confirmées par le décodage LDraw).
pub const PB_TENONS: [(f32, f32); 6] = [
    (0.5, 0.5),
    (0.5, 1.5),
    (0.5, 2.5),
    (1.5, 1.5),
    (1.5, 2.5),
    (2.5, 2.5),
];

/// Plaque jumper 15573 « Plate 1x2 with Groove with 1 Centre Stud » :
/// plaque 1x2 au dessus plat avec UN SEUL tenon central CREUX (tube
/// ⌀0,6 / trou ⌀0,4 stud — ldraw parts/15573.dat + p/stud2.dat « Stud
/// Open ») et une rainure sous le dessous (1,6 x 0,6 stud, profondeur
/// 1/6 de brique). Repère local : x∈[0,1], y∈[0,2] (comme « Plaque 1x2 »).
pub fn is_plaque_jumper(name: &str) -> bool {
    name.starts_with("Plaque jumper")
}

/// Centre du tenon unique de la plaque jumper : milieu de l'arête commune
/// aux deux cases — décalé d'un demi-tenon par rapport aux centres de
/// cases classiques (c'est la particularité de la pièce).
pub const PJ_TENON: (f32, f32) = (0.5, 1.0);

/// Rayon intérieur du trou du tenon creux (0,2 stud ; rayon extérieur =
/// STUD_RADIUS_STUDS = 0,3 stud, comme un tenon normal).
pub const PJ_TROU_R: f32 = 0.2;

/// Rainure du dessous (vue de dessous, décodée LDraw) : rectangle local
/// (x0, y0, x1, y1) en studs — 0,6 stud de large, 1,6 stud de long, centré.
pub const PJ_RAINURE: (f32, f32, f32, f32) = (0.2, 0.2, 0.8, 1.8);

/// Profondeur de la rainure : 4 LDU sur 8 = 1/6 de brique (moitié de
/// l'épaisseur de la plaque).
pub const PJ_RAINURE_PROF: f32 = 1.0 / 6.0;

/// Plaque clip 4085b « Plate 1x1 with U Clip Thin (Vertical Grip) » :
/// plaque 1x1 (1/3 de brique) avec un tenon central et, sur le côté local
/// -y, un clip en U vertical décodé de LDraw 4085b.dat + p/clip10.dat
/// (géométrie vérifiée par rasterisation de la projection de dessus) :
/// col de 0,4 stud de large sur 0,175 stud, épaules évasées jusqu'à
/// 0,656 stud de large, deux bras jusqu'à 0,7 stud au-delà du bord, et
/// une fente traversante (ouverte en haut et en bas) de 0,4 stud de
/// diamètre à fond arrondi (disque r=0,2 centré à 0,5 stud du bord)
/// dont l'ouverture à l'extrémité est plus étroite (0,37 stud) — pince
/// ressort qui retient une barre verticale. Le clip couvre toute la
/// hauteur de la plaque. Repère local : x∈[0,1], y∈[0,1], clip en y<0.
pub fn is_plaque_clip(name: &str) -> bool {
    name.starts_with("Plaque clip")
}

/// Plaque Technic 32001 « Technic Plate 2x6 with 5 Holes » et variantes
/// 2xN (32002 2x8, 32003 2x10…) : plaque de largeur 2 percée de trous
/// VERTICAUX traversants ⌀ 4,8 mm (r = 0,3 stud) situés entre les
/// tenons, sur la ligne médiane, aux frontières des colonnes (géométrie
/// décodée de LDraw 32001.dat, vérifiée par rasterisation numérique) ;
/// chaque trou est renforcé dessous par un tube (couronne r = 0,3..0,4
/// stud sur la moitié basse de la plaque, dans la cavité du dessous).
/// Repère local : x∈[0,2] (largeur), y∈[0,h] (longueur), trous en
/// (1,0 ; k) pour k = 1..h-1.
pub fn is_plaque_technic(name: &str) -> bool {
    name.starts_with("Plaque Technic")
}

/// Rayon des trous traversants verticaux (6 LDU = 0,3 stud = ⌀ 4,8 mm,
/// comme un trou Technic).
pub const PT_TROU_R: f32 = 0.3;

/// Rayon extérieur des tubes de renfort sous les trous (8 LDU = 0,4 stud).
pub const PT_TUBE_R: f32 = 0.4;

/// Positions locales y des trous (frontières de colonnes) pour une
/// plaque Technic de longueur h : 1, 2, …, h-1.
pub fn pt_trous(h: i32) -> Vec<f32> {
    (1..h).map(|k| k as f32).collect()
}

/// Demi-largeur du col du clip (4 LDU = 0,2 stud).
pub const PC_COL_DEMI: f32 = 0.2;
/// Longueur du col avant l'évasement des épaules (3,5 LDU = 0,175 stud).
pub const PC_COL_L: f32 = 0.175;
/// Débord total du clip au-delà du bord local y=0 (14 LDU = 0,7 stud).
pub const PC_DEBORD: f32 = 0.7;
/// Demi-largeur hors tout de la fourche (6,56 LDU ≈ 0,328 stud).
pub const PC_FOURCH_DEMI: f32 = 0.328;
/// Rayon du fond arrondi de la fente (4 LDU = 0,2 stud) ; le disque est
/// centré en (0,5 ; -0,5) en repère local.
pub const PC_ARC_R: f32 = 0.2;
/// Demi-largeur de l'ouverture de la fente aux extrémités des bras
/// (3,70 LDU = 0,185 stud) — plus étroite que le diamètre de la fente
/// (0,4 stud) : c'est la pince ressort qui retient la barre.
pub const PC_OUVERT_DEMI: f32 = 0.185;
/// Ordonnée locale de la jonction entre le fond arrondi et les parois
/// droites de l'ouverture : -0,5 - √(0,2² − 0,185²) ≈ -0,576.
pub const PC_JONCTION_LY: f32 = -0.576;

/// Demi-largeur extérieure du clip à l'ordonnée locale ly (≤ 0) : col
/// droit puis épaules évasées (points relevés sur la projection LDraw),
/// puis parois droites des bras jusqu'à l'extrémité.
pub fn pc_demi_ext(ly: f32) -> f32 {
    // points (ly, demi-largeur) mesurés sur le rendu LDraw
    const PTS: &[(f32, f32)] = &[
        (0.0, PC_COL_DEMI),
        (-PC_COL_L, PC_COL_DEMI),
        (-0.25, 0.2425),
        (-0.30, 0.2875),
        (-0.40, 0.320),
        (-0.45, PC_FOURCH_DEMI),
        (-PC_DEBORD, PC_FOURCH_DEMI),
    ];
    if ly >= 0.0 {
        return PC_COL_DEMI;
    }
    if ly <= -PC_DEBORD {
        return PC_FOURCH_DEMI;
    }
    for w in PTS.windows(2) {
        let (l0, d0) = w[0];
        let (l1, d1) = w[1];
        if ly <= l0 && ly >= l1 {
            let t = (ly - l0) / (l1 - l0);
            return d0 + (d1 - d0) * t;
        }
    }
    PC_FOURCH_DEMI
}

/// Demi-largeur de la fente (vide) à l'ordonnée locale ly : disque de
/// rayon PC_ARC_R centré en (0,5 ;-0,5) pour le fond arrondi (nul au-delà
/// de ly=-0,30, maximal à ly=-0,5), puis canal droit de demi-largeur
/// PC_OUVERT_DEMI vers l'ouverture.
pub fn pc_demi_fente(ly: f32) -> f32 {
    if ly >= PC_JONCTION_LY {
        let dy = ly + 0.5;
        (PC_ARC_R * PC_ARC_R - dy * dy).max(0.0).sqrt()
    } else {
        PC_OUVERT_DEMI
    }
}

/// Intervalles pleins (lx0, lx1) de la section horizontale du clip à
/// l'ordonnée locale ly (≤ 0) : un seul intervalle dans le col et les
/// épaules, deux dans la fourche (bras séparés par la fente).
pub fn pc_intervalles(ly: f32) -> Vec<(f32, f32)> {
    let de = pc_demi_ext(ly);
    let df = pc_demi_fente(ly);
    if df <= 1e-4 {
        vec![(0.5 - de, 0.5 + de)]
    } else {
        vec![(0.5 - de, 0.5 - df), (0.5 + df, 0.5 + de)]
    }
}

/// Découpage du clip en tranches verticales (boîtes locales
/// (lx0, ly0, lx1, ly1), clip en y < 0) pour les rendus 3D : `n` tranches
/// le long de y qui approximent col, épaules, bras et fente à fond
/// arrondi (la fente reste vide entre les bras).
pub fn pc_tranches(n: usize) -> Vec<(f32, f32, f32, f32)> {
    let n = n.max(4);
    let mut v = Vec::new();
    for i in 0..n {
        let ly0 = -PC_DEBORD * (i + 1) as f32 / n as f32;
        let ly1 = -PC_DEBORD * i as f32 / n as f32;
        let lym = (ly0 + ly1) / 2.0;
        for (lx0, lx1) in pc_intervalles(lym) {
            if lx1 - lx0 > 1e-4 {
                v.push((lx0, ly0, lx1, ly1));
            }
        }
    }
    v
}

/// Contour du clip (polyligne ouverte, du coin gauche du col sur le bord
/// de la plaque jusqu'au coin droit) pour les vues de dessus : bord
/// extérieur gauche, extrémité du bras gauche, paroi et fond arrondi de
/// la fente, extrémité du bras droit, bord extérieur droit.
pub fn pc_contour() -> Vec<(f32, f32)> {
    let mut pts: Vec<(f32, f32)> = Vec::new();
    // bord extérieur gauche (col -> épaule -> bras), échantillonné
    let n = 24;
    for i in 0..=n {
        let ly = -PC_DEBORD * i as f32 / n as f32;
        pts.push((0.5 - pc_demi_ext(ly), ly));
    }
    // extrémité du bras gauche puis paroi droite de la fente
    pts.push((0.5 - PC_OUVERT_DEMI, -PC_DEBORD));
    pts.push((0.5 - PC_OUVERT_DEMI, PC_JONCTION_LY));
    // fond arrondi : arc du disque r=PC_ARC_R centré (0,5 ;-0,5), de la
    // jonction gauche (angle ~-158°) à la jonction droite (angle ~-22°
    // moins 2π) en balayant par le sommet (0,5 ;-0,3) côté plaque
    let dy_j = PC_JONCTION_LY + 0.5;
    let a_debut = dy_j.atan2(-PC_OUVERT_DEMI);
    let a_fin = dy_j.atan2(PC_OUVERT_DEMI) - 2.0 * std::f32::consts::PI;
    const NA: usize = 16;
    for k in 1..NA {
        let a = a_debut + (a_fin - a_debut) * k as f32 / NA as f32;
        pts.push((0.5 + PC_ARC_R * a.cos(), -0.5 + PC_ARC_R * a.sin()));
    }
    // paroi droite puis extrémité du bras droit
    pts.push((0.5 + PC_OUVERT_DEMI, PC_JONCTION_LY));
    pts.push((0.5 + PC_OUVERT_DEMI, -PC_DEBORD));
    // bord extérieur droit (bras -> épaule -> col), remontant vers la plaque
    for i in (0..=n).rev() {
        let ly = -PC_DEBORD * i as f32 / n as f32;
        pts.push((0.5 + pc_demi_ext(ly), ly));
    }
    pts
}

/// Hauteur totale de la pente double 3300 (14 LDU = 7/12 de brique).
pub const PENTE_DOUBLE_H: f32 = 7.0 / 12.0;
/// Épaisseur de la dalle de base de la pente double (4 LDU = 1/6 de brique).
pub const PENTE_DOUBLE_DALLE: f32 = 1.0 / 6.0;

/// Demi-envergure de la croix d'axe du pin axe 3749 (studs) : ⌀ 0,6 stud
/// (4,8 mm) comme un axe Technic standard.
pub const PIN_AXLE_LA: f32 = 0.30;
/// Demi-épaisseur d'un bras de la croix (studs).
pub const PIN_AXLE_WA: f32 = 0.114;
/// Rayon de la tige lisse du pin axe (studs) : ⌀ 0,6 (4,8 mm).
pub const PIN_AXLE_SHAFT_R: f32 = 0.30;
/// Rayon du trou rond borgne du pin axe (studs) : ⌀ 0,4 (3,2 mm).
pub const PIN_AXLE_BORE_R: f32 = 0.20;
/// Épaisseur de la collerette centrale du pin axe (studs) : 2 LDU = 0,1.
pub const PIN_AXLE_COLLAR_T: f32 = 0.10;

/// Profil de révolution de la partie pin du pin axe 3749 (collerette +
/// tige lisse), en positions axiales absolues t ∈ [0, len] : la moitié
/// axe cruciforme occupe t ∈ [0, len/2], la collerette t ∈ [len/2,
/// len/2 + 0,1] (rayon PIN_HEAD_R), la tige lisse le reste (rayon
/// PIN_AXLE_SHAFT_R). Le trou borgne (rayon PIN_AXLE_BORE_R) s'ouvre à
/// t = len et descend jusqu'au dos de la collerette — géré à part par
/// les renderers (calotte annulaire + alésage sombre).
pub fn pin_profile_axle(len: f32) -> Vec<(f32, f32)> {
    let half = len / 2.0;
    let ct = PIN_AXLE_COLLAR_T.min(half * 0.5);
    vec![
        (half, PIN_HEAD_R),
        (half + ct, PIN_HEAD_R),
        (half + ct, PIN_AXLE_SHAFT_R),
        (len, PIN_AXLE_SHAFT_R),
    ]
}

/// Rayon de l'alésage des embouts du connecteur (studs) : ⌀0,38 (3 mm).
pub const PIN_BORE_R: f32 = 0.19;

/// Profil d'un connecteur double embout (type 3673) de longueur `len`
/// studs : symétrique de l'embout t=0 à l'embout t=len. Dimensions du
/// modèle LDraw (connect.dat, 1 stud = 20 LDU) : collerette centrale
/// ⌀0,8 stud (r = PIN_HEAD_R) large de 0,2, tiges ⌀0,6 (r=0,30), lèvres
/// de retenue ⌀0,63 (r=0,315) sur les 0,1 derniers studs de chaque
/// embout. Les embouts sont creux (alésage r = PIN_BORE_R) : les
/// calottes d'extrémité sont des anneaux, pas des disques pleins.
pub fn pin_profile_connecteur(len: f32) -> Vec<(f32, f32)> {
    let half = len / 2.0;
    let collar_hw = 0.10_f32.min(half * 0.6); // demi-largeur de la collerette
    let lip = 0.10_f32.min(half * 0.6); // longueur de la lèvre d'embout
    let (r_shaft, r_lip, r_collar) = (0.30, 0.315, PIN_HEAD_R);
    vec![
        (0.0, r_lip),
        (lip, r_lip),
        (lip, r_shaft),
        (half - collar_hw, r_shaft),
        (half - collar_hw, r_collar),
        (half + collar_hw, r_collar),
        (half + collar_hw, r_shaft),
        (len - lip, r_shaft),
        (len - lip, r_lip),
        (len, r_lip),
    ]
}

/// Profil d'un pin selon sa variante : connecteur double embout (3673)
/// si le nom commence par « Pin connecteur », pin à friction classique
/// (tête + cran + bout chanfreiné) sinon.
pub fn pin_profile_of(name: &str, len: f32) -> Vec<(f32, f32)> {
    if is_connecteur(name) {
        pin_profile_connecteur(len)
    } else {
        pin_profile(len)
    }
}

/// Vrai pour un pneu (anneau avec trou central) — nom commençant par « Pneu ».
pub fn is_tire(name: &str) -> bool {
    name.starts_with("Pneu")
}

/// Contour circulaire d'une roue Technic (engrenage lisse) : 48 points sur le
/// rayon de tête, centre à l'origine, sens anti-horaire.
pub fn wheel_outline(g: &GearGeom) -> Vec<(f32, f32)> {
    const N: usize = 48;
    (0..N)
        .map(|i| {
            let a = i as f32 / N as f32 * std::f32::consts::TAU;
            (g.r_tip * a.cos(), g.r_tip * a.sin())
        })
        .collect()
}

/// Trous d'allègement d'une roue Technic : 6 trous en couronne.
pub fn wheel_holes(n: i32) -> Vec<(f32, f32, f32)> {
    let nf = n.max(1) as f32;
    let r_tip = nf / 2.0 + 0.12;
    let ring = 0.55 * r_tip;
    let r = 0.055 * nf + 0.035;
    (0..6)
        .map(|i| {
            let a = i as f32 / 6.0 * std::f32::consts::TAU + std::f32::consts::FRAC_PI_6;
            (ring * a.cos(), ring * a.sin(), r)
        })
        .collect()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Placement {
    #[serde(default = "new_id")]
    pub id: String,
    #[serde(rename = "type")]
    pub piece_type: String,
    pub color: String,
    pub x: i32,
    pub y: i32,
    /// Couche en briques (compatibilité avec les exports existants).
    #[serde(default)]
    pub layer: i32,
    /// Sous-couche en tiers de brique (0, 1 ou 2) : permet de poser une
    /// pièce sur une plaque (hauteur 1/3). Absent des exports si nul pour
    /// rester compatible avec les fichiers et le lecteur Python existants.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub sub: i32,
    #[serde(default)]
    pub rot: i32,
}

fn is_zero(v: &i32) -> bool {
    *v == 0
}

impl Placement {
    /// Base de la pièce en tiers de brique (unité interne des couches).
    pub fn z3(&self) -> i32 {
        self.layer * 3 + self.sub
    }

    /// Base de la pièce en briques (pour le rendu 3D).
    pub fn z0(&self) -> f32 {
        self.layer as f32 + self.sub as f32 / 3.0
    }
}

/// Hauteur d'une pièce en tiers de brique (arrondi au supérieur).
pub fn height_thirds(piece_type: &str) -> i32 {
    (piece_height_of(piece_type) * 3.0).ceil() as i32
}

/// Libellé d'une couche exprimée en tiers : 0, 1/3, 2/3, 1, 4/3, 2…
pub fn format_layer(t: i32) -> String {
    if t % 3 == 0 {
        (t / 3).to_string()
    } else {
        format!("{}/3", t)
    }
}

/// Normalise une rotation autour de z dans {0, 90, 180, 270}.
pub fn norm_rot(rot: i32) -> i32 {
    rot.rem_euclid(360) / 90 * 90
}

/// Mapping local (lx, ly) → décalage plateau pour une rotation autour de z.
/// wl × hl = emprise locale (non tournée). Vérifié cohérent avec rot_normal.
pub fn rot_map(prot: i32, wl: f32, hl: f32, lx: f32, ly: f32) -> (f32, f32) {
    match norm_rot(prot) {
        90 => (ly, wl - lx),
        180 => (wl - lx, hl - ly),
        270 => (hl - ly, lx),
        _ => (lx, ly),
    }
}

/// Rotation d'une normale locale (nx, ny) vers le plateau (composante z
/// inchangée). Cohérent avec rot_map (même rotation).
pub fn rot_normal(prot: i32, nx: f32, ny: f32) -> (f32, f32) {
    match norm_rot(prot) {
        90 => (ny, -nx),
        180 => (-nx, -ny),
        270 => (-ny, nx),
        _ => (nx, ny),
    }
}

pub fn piece_dims(piece_type: &str, rot: i32) -> (i32, i32, Kind) {
    let d = piece_def(piece_type).expect("type de pièce inconnu");
    if matches!(norm_rot(rot), 90 | 270) && d.w != d.h {
        (d.h, d.w, d.kind)
    } else {
        (d.w, d.h, d.kind)
    }
}

/// Indice du preset PIECES correspondant à (w, h, kind, stud_holes) :
/// sert à basculer entre variantes d'une même pièce (ex. Technic Bar
/// 1 trou <-> 2 trous). None si le preset n'existe pas (-> taille libre).
pub fn variant_preset_index(w: i32, h: i32, kind: Kind, stud_holes: bool) -> Option<usize> {
    PIECES.iter().position(|(_, d)| {
        d.w == w && d.h == h && d.kind == kind && d.stud_holes == stud_holes
    })
}

/// Pièce lisse (sans tenons) ?
pub fn piece_smooth(piece_type: &str) -> bool {
    piece_def(piece_type).map(|d| d.smooth).unwrap_or(false)
}

pub fn piece_height(kind: Kind) -> f32 {
    match kind {
        Kind::Plate | Kind::RoundPlate | Kind::Gear => PLATE_HEIGHT,
        Kind::Axle => AXLE_HEIGHT,
        Kind::ArchTall => 2.0 * BRICK_HEIGHT,
        Kind::Door => 6.0 * BRICK_HEIGHT,
        Kind::ShutterHolder => 2.0 * BRICK_HEIGHT,
        Kind::Fence => 2.0 * BRICK_HEIGHT,
        Kind::PlateHole => PLATE_HEIGHT,
        Kind::Winch => 2.0 * BRICK_HEIGHT,
        _ => BRICK_HEIGHT,
    }
}

pub fn contains(p: &Placement, x: i32, y: i32) -> bool {
    let (w, h, _) = piece_dims(&p.piece_type, p.rot);
    p.x <= x && x < p.x + w && p.y <= y && y < p.y + h
}

#[allow(clippy::too_many_arguments)]
pub fn rects_overlap(ax: i32, ay: i32, aw: i32, ah: i32, bx: i32, by: i32, bw: i32, bh: i32) -> bool {
    !(ax + aw <= bx || bx + bw <= ax || ay + ah <= by || by + bh <= ay)
}

/// Pièces dont l'empreinte ET la plage verticale [z0, z1] (en briques)
/// chevauchent la requête. Les couches étant désormais en tiers de brique,
/// deux pièces sur des tiers voisins peuvent se chevaucher verticalement.
pub fn overlapping_z<'a>(
    model: &'a [Placement],
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    z0: f32,
    z1: f32,
) -> Vec<&'a Placement> {
    model
        .iter()
        .filter(|p| {
            let pz0 = p.z0();
            let pz1 = pz0 + piece_height_of(&p.piece_type);
            // tolérance Z_EPS : une frontière exacte peut être dépassée de
            // ~1e-7 par les arrondis f32 (voir Z_EPS)
            if z1 <= pz0 + Z_EPS || pz1 <= z0 + Z_EPS {
                return false;
            }
            let (pw, ph, _) = piece_dims(&p.piece_type, p.rot);
            rects_overlap(x, y, w, h, p.x, p.y, pw, ph)
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub fn fits(
    model: &[Placement],
    piece_type: &str,
    rot: i32,
    x: i32,
    y: i32,
    layer: i32,
    grid_w: i32,
    grid_h: i32,
) -> bool {
    // `layer` est exprimé en tiers de brique (0, 1/3, 2/3, 1, …)
    let (w, h, kind) = piece_dims(piece_type, rot);
    if x < 0 || y < 0 || x + w > grid_w || y + h > grid_h {
        return false;
    }
    let z0 = layer as f32 / 3.0;
    let z1 = z0 + piece_height_of(piece_type);
    let ov = overlapping_z(model, x, y, w, h, z0, z1);
    if ov.is_empty() {
        return true;
    }
    // exception : un pin à friction traverse le trou d'une barre Technic
    // (même case, même couche) — et réciproquement la barre se pose sur un
    // pin déjà présent. Tout autre chevauchement reste refusé.
    ov.iter().all(|p| {
        let other = piece_dims(&p.piece_type, p.rot).2;
        matches!((kind, other), (Kind::Pin, Kind::Technic) | (Kind::Technic, Kind::Pin))
    })
}

#[allow(clippy::too_many_arguments)]
pub fn add_piece(
    model: &mut Vec<Placement>,
    piece_type: &str,
    color: &str,
    x: i32,
    y: i32,
    layer: i32,
    rot: i32,
    overwrite: bool,
) -> Option<Placement> {
    // `layer` est exprimé en tiers de brique
    let (w, h, _) = piece_dims(piece_type, rot);
    let z0 = layer as f32 / 3.0;
    let z1 = z0 + piece_height_of(piece_type);
    if overwrite {
        let ids: Vec<String> = overlapping_z(model, x, y, w, h, z0, z1)
            .iter()
            .map(|p| p.id.clone())
            .collect();
        model.retain(|p| !ids.contains(&p.id));
    }
    // Comme en Python : la vérification de bornes est faite par l'appelant,
    // add_piece ne contrôle que les chevauchements.
    if !fits(model, piece_type, rot, x, y, layer, 1_000_000, 1_000_000) {
        return None;
    }
    let p = Placement {
        id: new_id(),
        piece_type: piece_type.to_string(),
        color: color.to_string(),
        x,
        y,
        layer: layer.div_euclid(3),
        sub: layer.rem_euclid(3),
        rot,
    };
    model.push(p.clone());
    Some(p)
}

/// Couche cible pour poser une pièce avec empilement automatique :
/// la couche `from_layer` si la case y est libre, sinon la première couche
/// au-dessus où la pièce rentre (au pire la première couche vide du modèle).
/// Renvoie None si la pièce dépasse de la grille.
#[allow(clippy::too_many_arguments)]
pub fn stack_target_layer(
    model: &[Placement],
    piece_type: &str,
    rot: i32,
    x: i32,
    y: i32,
    from_layer: i32,
    grid_w: i32,
    grid_h: i32,
) -> Option<i32> {
    let (w, h, _) = piece_dims(piece_type, rot);
    if x < 0 || y < 0 || x + w > grid_w || y + h > grid_h {
        return None; // hors grille
    }
    // couches exprimées en tiers de brique
    if fits(model, piece_type, rot, x, y, from_layer, grid_w, grid_h) {
        return Some(from_layer);
    }
    // sommet du modèle en tiers, en tenant compte de la hauteur des pièces
    // (une porte de 6 briques occupe 18 tiers)
    let top = model
        .iter()
        .map(|p| p.z3() + height_thirds(&p.piece_type))
        .max()
        .unwrap_or(0);
    for l in (from_layer + 1)..=top.max(from_layer + 1) {
        if fits(model, piece_type, rot, x, y, l, grid_w, grid_h) {
            return Some(l);
        }
    }
    None
}

/// Résultat de l'ancrage d'un pin dans les trous d'une pièce Technic.
pub struct PinAnchor {
    /// Couche (en tiers) de la pièce Technic : l'axe du pin (mi-hauteur de
    /// couche) s'aligne alors sur l'axe des trous.
    pub layer: i32,
    /// Position calée (en cases) pour que l'axe du pin soit centré sur la
    /// ligne de trou la plus proche.
    pub x: i32,
    pub y: i32,
}

/// Ancrage d'un pin (Kind::Pin) dans les trous d'une pièce Technic située
/// en dessous. Convention : l'axe du pin est sur le BORD de son empreinte
/// (coordonnée entière, voir les rendus draw_pin_*), comme les trous
/// Technic qui sont entre les tenons (positions entières, cf. hole_positions
/// et le LDraw 3700) — les deux axes peuvent donc coïncider exactement.
/// Renvoie None si ce n'est pas un pin, si aucune pièce Technic recouvrante
/// ne se trouve sous `from_layer`, ou si aucun de ses trous n'est parallèle
/// à l'axe du pin. Sinon : la couche de la pièce Technic la plus haute et
/// la position décalée d'un nombre entier de cases pour centrer l'axe du
/// pin sur la ligne de trou la plus proche.
pub fn pin_anchor(
    model: &[Placement],
    piece_type: &str,
    rot: i32,
    x: i32,
    y: i32,
    from_layer: i32,
) -> Option<PinAnchor> {
    let (w, h, kind) = piece_dims(piece_type, rot);
    if kind != Kind::Pin {
        return None;
    }
    // dimensions locales (non tournées) du pin
    let (wl, hl) = match norm_rot(rot) {
        90 | 270 => (h, w),
        _ => (w, h),
    };
    let (wlf, hlf) = (wl as f32, hl as f32);
    // axe du pin : segment local (0,0)-(0,hl) — bord local x=0 — projeté
    // dans le monde ; direction et coordonnée perpendiculaire (constante)
    let (a0, a1) = rot_map(rot, wlf, hlf, 0.0, 0.0);
    let (b0, b1) = rot_map(rot, wlf, hlf, 0.0, hlf);
    let axis_along_x = (b0 - a0).abs() > (b1 - a1).abs();
    let pin_perp = if axis_along_x {
        y as f32 + a1
    } else {
        x as f32 + a0
    };
    // pièces Technic recouvrantes sous from_layer dont les trous sont
    // parallèles à l'axe du pin ; on retient la couche la plus haute et
    // toutes les lignes de trou de cette couche
    let mut best: Option<(i32, Vec<f32>)> = None;
    for p in model.iter() {
        let (pw, ph, pkind) = piece_dims(&p.piece_type, p.rot);
        if pkind != Kind::Technic || p.z3() > from_layer {
            continue;
        }
        if !rects_overlap(x, y, w, h, p.x, p.y, pw, ph) {
            continue;
        }
        let Some(d) = piece_def(&p.piece_type) else {
            continue;
        };
        // direction des trous (axe local x) dans le monde
        let (nx, ny) = rot_normal(p.rot, 1.0, 0.0);
        let hole_along_x = nx.abs() > ny.abs();
        if hole_along_x != axis_along_x {
            continue; // trous perpendiculaires : le pin ne peut pas y entrer
        }
        // dimensions locales de la barre
        let (bwl, bhl) = match norm_rot(p.rot) {
            90 | 270 => (ph, pw),
            _ => (pw, ph),
        };
        // lignes de trou : points locaux (0, hy) projetés dans le monde ;
        // la coordonnée perpendiculaire est constante le long de la ligne
        let mut lines = Vec::new();
        for hy in hole_positions(&d) {
            let (hx0, hy0) = rot_map(p.rot, bwl as f32, bhl as f32, 0.0, hy);
            let perp = if hole_along_x {
                p.y as f32 + hy0
            } else {
                p.x as f32 + hx0
            };
            lines.push(perp);
        }
        if lines.is_empty() {
            continue;
        }
        match &mut best {
            Some((z3, ls)) if *z3 == p.z3() => ls.extend(lines),
            Some((z3, _)) if *z3 > p.z3() => {}
            _ => best = Some((p.z3(), lines)),
        }
    }
    let (z3, lines) = best?;
    // ligne de trou la plus proche de l'axe du pin -> décalage entier
    let mut target = lines[0];
    for &l in &lines {
        if (l - pin_perp).abs() < (target - pin_perp).abs() {
            target = l;
        }
    }
    let shift = (target - pin_perp).round() as i32;
    let (nx, ny) = if axis_along_x {
        (x, y + shift)
    } else {
        (x + shift, y)
    };
    Some(PinAnchor {
        layer: z3,
        x: nx,
        y: ny,
    })
}

/// Déplace une pièce (repérée par son `id`) vers une nouvelle origine
/// (new_x, new_y), en conservant rotation et couche. Vérifie les limites de
/// la grille et les chevauchements (empreinte + plage verticale) avec les
/// autres pièces — même exception pin <-> barre Technic que fits/rotate_at.
/// Renvoie Ok(()) ou Err(raison).
pub fn move_piece(
    model: &mut Vec<Placement>,
    id: &str,
    new_x: i32,
    new_y: i32,
    grid_w: i32,
    grid_h: i32,
) -> Result<(), String> {
    let idx = model
        .iter()
        .position(|p| p.id == id)
        .ok_or_else(|| "pièce introuvable".to_string())?;
    let (w, h, kind) = piece_dims(&model[idx].piece_type, model[idx].rot);
    if new_x < 0 || new_y < 0 || new_x + w > grid_w || new_y + h > grid_h {
        return Err("hors grille".to_string());
    }
    let pz0 = model[idx].z0();
    let pz1 = pz0 + piece_height_of(&model[idx].piece_type);
    let ok = model.iter().enumerate().all(|(i, q)| {
        if i == idx {
            return true;
        }
        let qz0 = q.z0();
        let qz1 = qz0 + piece_height_of(&q.piece_type);
        if pz1 <= qz0 + Z_EPS || qz1 <= pz0 + Z_EPS {
            return true;
        }
        let (qw, qh, qkind) = piece_dims(&q.piece_type, q.rot);
        if !rects_overlap(new_x, new_y, w, h, q.x, q.y, qw, qh) {
            return true;
        }
        matches!((kind, qkind), (Kind::Pin, Kind::Technic) | (Kind::Technic, Kind::Pin))
    });
    if !ok {
        return Err("chevauchement avec une autre pièce".to_string());
    }
    model[idx].x = new_x;
    model[idx].y = new_y;
    Ok(())
}

pub fn remove_at(model: &mut Vec<Placement>, x: i32, y: i32, layer: i32) -> Option<Placement> {
    // `layer` en tiers de brique ; correspondance exacte sur la couche
    let idx = model
        .iter()
        .position(|p| p.z3() == layer && contains(p, x, y))?;
    Some(model.remove(idx))
}

/// Pivote de +90° autour de z la pièce posée contenant la case (x, y) :
/// couche active d'abord, puis couches du dessous (comme Recolor).
/// Retourne Some((index, nouvelle_rotation)) si la nouvelle emprise tient
/// (dans la grille, sans chevauchement interdit avec les autres pièces),
/// None sinon (pièce absente ou rotation impossible).
pub fn rotate_at(
    model: &mut Vec<Placement>,
    x: i32,
    y: i32,
    layer: i32,
    grid_w: i32,
    grid_h: i32,
) -> Option<(usize, i32)> {
    // `layer` en tiers de brique
    let mut target: Option<usize> = None;
    for l in (0..=layer).rev() {
        if let Some(idx) = model.iter().position(|p| p.z3() == l && contains(p, x, y)) {
            target = Some(idx);
            break;
        }
    }
    let idx = target?;
    let new_rot = norm_rot(model[idx].rot + 90);
    let (w, h, kind) = piece_dims(&model[idx].piece_type, new_rot);
    let (px, py, player) = (model[idx].x, model[idx].y, model[idx].z3());
    if px < 0 || py < 0 || px + w > grid_w || py + h > grid_h {
        return None; // nouvelle emprise hors grille
    }
    // chevauchement empreinte + plage verticale avec les autres pièces
    // (hors elle-même) ; même exception pin <-> barre Technic que fits
    let pz0 = player as f32 / 3.0;
    let pz1 = pz0 + piece_height_of(&model[idx].piece_type);
    let ok = model.iter().enumerate().all(|(i, q)| {
        if i == idx {
            return true;
        }
        let qz0 = q.z0();
        let qz1 = qz0 + piece_height_of(&q.piece_type);
        if pz1 <= qz0 + Z_EPS || qz1 <= pz0 + Z_EPS {
            return true;
        }
        let (qw, qh, qkind) = piece_dims(&q.piece_type, q.rot);
        if !rects_overlap(px, py, w, h, q.x, q.y, qw, qh) {
            return true;
        }
        matches!((kind, qkind), (Kind::Pin, Kind::Technic) | (Kind::Technic, Kind::Pin))
    });
    if !ok {
        return None;
    }
    model[idx].rot = new_rot;
    Some((idx, new_rot))
}

#[derive(Serialize)]
struct ModelRef<'a> {
    meta: serde_json::Value,
    pieces: &'a [Placement],
}

pub fn to_json(model: &[Placement], meta: serde_json::Value) -> String {
    serde_json::to_string_pretty(&ModelRef { meta, pieces: model }).expect("sérialisation JSON")
}

#[derive(Deserialize)]
struct ModelOwned {
    #[serde(default)]
    pieces: Vec<Placement>,
}

pub fn from_json(text: &str) -> Result<Vec<Placement>, serde_json::Error> {
    let data: ModelOwned = serde_json::from_str(text)?;
    Ok(data.pieces)
}

/// Inventaire : (type, couleur, quantité), trié comme en Python.
pub fn parts_list(model: &[Placement]) -> Vec<(String, String, u32)> {
    let mut counts: BTreeMap<(String, String), u32> = BTreeMap::new();
    for p in model {
        *counts
            .entry((p.piece_type.clone(), p.color.clone()))
            .or_insert(0) += 1;
    }
    counts
        .into_iter()
        .map(|((t, c), q)| (t, c, q))
        .collect()
}

/// Inventaire disponible : pour chaque entrée du stock (type, couleur, quantité),
/// déduit les pièces utilisées dans le modèle.
/// Retourne (type, couleur, stock, utilisées, disponibles).
pub fn available_parts(
    stock: &[(String, String, i32)],
    model: &[Placement],
) -> Vec<(String, String, i32, i32, i32)> {
    let used = parts_list(model);
    stock
        .iter()
        .map(|(t, c, q)| {
            let u = used
                .iter()
                .find(|(ut, uc, _)| ut == t && uc == c)
                .map(|(_, _, n)| *n as i32)
                .unwrap_or(0);
            (t.clone(), c.clone(), *q, u, (*q - u).max(0))
        })
        .collect()
}

// ----- Persistance du stock dans une base de données SQLite -----

/// Chemin par défaut de la base de données du stock :
/// ~/.local/share/lego-builder/stock.db
pub fn default_db_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home)
        .join(".local")
        .join("share")
        .join("lego-builder")
        .join("stock.db")
}

/// Ouvre la base (crée le dossier et la table si besoin).
fn open_db(path: &Path) -> Result<Connection, String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("création dossier DB : {e}"))?;
    }
    let conn = Connection::open(path).map_err(|e| format!("ouverture DB : {e}"))?;
    conn.execute(
        "CREATE TABLE IF NOT EXISTS stock (
            piece_type TEXT NOT NULL,
            color TEXT NOT NULL,
            qty INTEGER NOT NULL,
            PRIMARY KEY (piece_type, color)
        )",
        [],
    )
    .map_err(|e| format!("création table : {e}"))?;
    Ok(conn)
}

/// Charge le stock depuis la base SQLite (type, couleur, quantité).
/// Retourne une liste vide si la base est absente ou illisible (jamais de panique).
pub fn load_stock_db(path: &Path) -> Vec<(String, String, i32)> {
    let Ok(conn) = open_db(path) else {
        return vec![];
    };
    let Ok(mut stmt) =
        conn.prepare("SELECT piece_type, color, qty FROM stock ORDER BY piece_type, color")
    else {
        return vec![];
    };
    match stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i32>(2)?,
        ))
    }) {
        Ok(mapped) => mapped.filter_map(|r| r.ok()).collect(),
        Err(_) => vec![],
    }
}

/// Remplace le contenu de la table `stock` par la liste donnée (transaction).
pub fn save_stock_db(path: &Path, stock: &[(String, String, i32)]) -> Result<(), String> {
    let mut conn = open_db(path)?;
    let tx = conn.transaction().map_err(|e| format!("transaction : {e}"))?;
    tx.execute("DELETE FROM stock", [])
        .map_err(|e| format!("effacement : {e}"))?;
    for (t, c, q) in stock {
        tx.execute(
            "INSERT INTO stock (piece_type, color, qty) VALUES (?1, ?2, ?3)",
            rusqlite::params![t, c, q],
        )
        .map_err(|e| format!("insertion : {e}"))?;
    }
    tx.commit().map_err(|e| format!("commit : {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dims_rotation() {
        assert_eq!(piece_dims("Brique 1x4", 0), (1, 4, Kind::Brick));
        assert_eq!(piece_dims("Brique 1x4", 90), (4, 1, Kind::Brick));
        assert_eq!(piece_dims("Brique 2x2", 90), (2, 2, Kind::Brick));
        assert_eq!(piece_height(Kind::Plate), 1.0 / 3.0);
        assert_eq!(piece_height(Kind::Brick), 1.0);
    }

    #[test]
    fn test_add_and_overlap() {
        let mut model = vec![];
        let p = add_piece(&mut model, "Brique 2x4", "Rouge", 0, 0, 0, 0, false);
        assert!(p.is_some() && model.len() == 1);
        // chevauche la brique 2x4 en (1,1)
        assert!(add_piece(&mut model, "Brique 1x1", "Bleu", 1, 1, 0, 0, false).is_none());
        assert_eq!(model.len(), 1);
        // même empreinte mais 1 brique au-dessus (3 tiers) : OK
        assert!(add_piece(&mut model, "Brique 1x1", "Bleu", 1, 1, 3, 0, false).is_some());
        // hors empreinte : OK
        assert!(add_piece(&mut model, "Brique 1x1", "Vert", 5, 5, 0, 0, false).is_some());
        assert_eq!(model.len(), 3);
    }

    #[test]
    fn test_fits_grid_bounds() {
        let model: Vec<Placement> = vec![];
        assert!(!fits(&model, "Brique 2x4", 0, GRID_W - 1, 0, 0, GRID_W, GRID_H));
        assert!(fits(&model, "Brique 2x4", 0, GRID_W - 2, 0, 0, GRID_W, GRID_H));
    }

    #[test]
    fn test_remove_at() {
        let mut model = vec![];
        add_piece(&mut model, "Brique 2x3", "Jaune", 2, 2, 0, 0, false);
        let removed = remove_at(&mut model, 3, 4, 0);
        assert!(removed.is_some() && removed.unwrap().piece_type == "Brique 2x3");
        assert!(remove_at(&mut model, 3, 4, 0).is_none());
        assert!(model.is_empty());
    }

    #[test]
    fn test_contains_and_overlapping() {
        let mut model = vec![];
        let p = add_piece(&mut model, "Plaque 2x2", "Noir", 4, 4, 0, 0, false).unwrap();
        assert!(contains(&p, 4, 4) && contains(&p, 5, 5) && !contains(&p, 6, 6));
        // plaque 2x2 en (4,4) couche 0 : plage z 0..1/3
        assert_eq!(overlapping_z(&model, 5, 5, 1, 1, 0.0, 0.3).len(), 1);
        assert_eq!(overlapping_z(&model, 5, 5, 1, 1, 0.34, 0.6).len(), 0);
    }

    #[test]
    fn test_json_roundtrip() {
        let mut model = vec![];
        add_piece(&mut model, "Rond 2x2", "Blanc", 0, 0, 0, 0, false);
        add_piece(&mut model, "Brique 1x4", "Rouge", 3, 3, 6, 90, false);
        let text = to_json(&model, serde_json::json!({"name": "test"}));
        let data: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(data["meta"]["name"].as_str(), Some("test"));
        let model2 = from_json(&text).unwrap();
        assert_eq!(model2.len(), 2);
        assert!(model2[1].rot == 90 && model2[1].layer == 2);
        assert_eq!(
            to_json(&model2, serde_json::json!({})),
            to_json(&model, serde_json::json!({}))
        );
    }

    #[test]
    fn test_parts_list() {
        let mut model = vec![];
        add_piece(&mut model, "Brique 1x1", "Rouge", 0, 0, 0, 0, false);
        add_piece(&mut model, "Brique 1x1", "Rouge", 1, 0, 0, 0, false);
        add_piece(&mut model, "Brique 1x1", "Bleu", 2, 0, 0, 0, false);
        let parts = parts_list(&model);
        assert!(parts.contains(&("Brique 1x1".to_string(), "Rouge".to_string(), 2)));
        assert!(parts.contains(&("Brique 1x1".to_string(), "Bleu".to_string(), 1)));
    }

    #[test]
    fn test_parts_list_empty() {
        assert!(parts_list(&[]).is_empty());
    }

    #[test]
    fn test_add_piece_overwrite() {
        let mut model = vec![];
        add_piece(&mut model, "Brique 2x2", "Rouge", 0, 0, 0, 0, false);
        add_piece(&mut model, "Brique 1x1", "Bleu", 5, 5, 0, 0, false);
        // sans overwrite : refusé car chevauchement
        assert!(add_piece(&mut model, "Brique 1x1", "Vert", 1, 1, 0, 0, false).is_none());
        assert_eq!(model.len(), 2);
        // avec overwrite : remplace la brique 2x2
        let p = add_piece(&mut model, "Brique 1x1", "Vert", 1, 1, 0, 0, true);
        assert!(p.is_some() && model.len() == 2);
        assert!(model.iter().all(|p2| p2.piece_type != "Brique 2x2"));
    }

    #[test]
    fn test_from_json_defaults() {
        let text = r#"{"pieces": [{"type": "Brique 1x2", "color": "Rouge", "x": 3, "y": 4}]}"#;
        let model = from_json(text).unwrap();
        assert_eq!(model.len(), 1);
        let p = &model[0];
        assert!(!p.id.is_empty() && p.layer == 0 && p.rot == 0);
    }

    #[test]
    fn test_remove_at_wrong_layer() {
        let mut model = vec![];
        add_piece(&mut model, "Brique 1x1", "Rouge", 2, 2, 0, 0, false);
        assert!(remove_at(&mut model, 2, 2, 1).is_none());
        assert_eq!(model.len(), 1);
    }

    #[test]
    fn test_fits_negative_and_edges() {
        let model: Vec<Placement> = vec![];
        assert!(!fits(&model, "Brique 1x1", 0, -1, 0, 0, GRID_W, GRID_H));
        assert!(!fits(&model, "Brique 1x1", 0, 0, -1, 0, GRID_W, GRID_H));
        assert!(fits(&model, "Brique 1x1", 0, GRID_W - 1, GRID_H - 1, 0, GRID_W, GRID_H));
        // rotation 90 d'une 1x4 en bord de grille
        assert!(fits(&model, "Brique 1x4", 90, GRID_W - 4, 0, 0, GRID_W, GRID_H));
        assert!(!fits(&model, "Brique 1x4", 90, GRID_W - 3, 0, 0, GRID_W, GRID_H));
    }

    #[test]
    fn test_headlight() {
        assert_eq!(piece_dims("Phare 1x1", 0), (1, 1, Kind::Headlight));
        assert_eq!(piece_height(Kind::Headlight), 1.0);
        assert_eq!(kind_prefix(Kind::Headlight), "Phare");
        // taille libre
        assert_eq!(piece_dims("Phare 2x2", 0), (2, 2, Kind::Headlight));
        assert_eq!(piece_dims("Phare 2x2", 90), (2, 2, Kind::Headlight));
        let mut model = vec![];
        assert!(add_piece(&mut model, "Phare 1x1", "Jaune", 3, 3, 0, 0, false).is_some());
        // collision sur toute l'emprise
        assert!(add_piece(&mut model, "Brique 1x1", "Rouge", 3, 3, 0, 0, false).is_none());
        let text = to_json(&model, serde_json::json!({}));
        assert_eq!(from_json(&text).unwrap()[0].piece_type, "Phare 1x1");
    }

    #[test]
    fn test_technic() {
        // Technic Bar : largeur bloquée à 1, longueur libre
        assert_eq!(piece_dims("Technic Bar 1x2", 0), (1, 2, Kind::Technic));
        assert_eq!(piece_dims("Technic Bar 1x2", 90), (2, 1, Kind::Technic));
        assert_eq!(piece_height(Kind::Technic), 1.0);
        assert_eq!(kind_prefix(Kind::Technic), "Technic Bar");
        // taille libre : la largeur est forcée à 1 par les règles de catégorie
        assert_eq!(piece_dims("Technic Bar 1x3", 0), (1, 3, Kind::Technic));
        assert_eq!(piece_dims("Technic Bar 3x4", 0), (1, 4, Kind::Technic));
        // compat ancien nom
        assert_eq!(piece_dims("Technic 1x2", 0), (1, 2, Kind::Technic));
        // trous entre les tenons : longueur − 1 (1x2 → 1, 1x3 → 2, 1x4 → 3)
        let d = piece_def("Technic Bar 1x2").unwrap();
        assert_eq!(hole_positions(&d).len(), 1);
        let d = piece_def("Technic Bar 1x3").unwrap();
        assert_eq!(hole_positions(&d).len(), 2);
        let d = piece_def("Technic Bar 1x4").unwrap();
        assert_eq!(hole_positions(&d), vec![1.0, 2.0, 3.0]);
        // 1x1 avec trou : un trou sous l'unique tenon
        let d = piece_def("Technic Bar 1x1 (1 trou)").unwrap();
        assert!(d.stud_holes);
        assert_eq!(hole_positions(&d), vec![0.5]);
        // compat : l'ancien suffixe « (2 trous) » en 1x1 reste parsé
        let d = piece_def("Technic Bar 1x1 (2 trous)").unwrap();
        assert_eq!(hole_positions(&d), vec![0.5]);
        // variante « 2 trous » : un trou sous chaque tenon (1x2 → 2 trous)
        let d = piece_def("Technic Bar 1x2 (2 trous)").unwrap();
        assert!(d.stud_holes);
        assert_eq!(hole_positions(&d), vec![0.5, 1.5]);
        // taille libre avec le suffixe
        let d = piece_def("Technic Bar 1x6 (2 trous)").unwrap();
        assert_eq!(hole_positions(&d).len(), 6);
        // la variante standard n'a pas le drapeau
        assert!(!piece_def("Technic Bar 1x2").unwrap().stud_holes);
        let mut model = vec![];
        assert!(add_piece(&mut model, "Technic Bar 1x2", "Jaune", 2, 2, 0, 0, false).is_some());
        // collision sur toute l'emprise
        assert!(add_piece(&mut model, "Brique 1x1", "Rouge", 2, 2, 0, 0, false).is_none());
        let text = to_json(&model, serde_json::json!({}));
        assert_eq!(from_json(&text).unwrap()[0].piece_type, "Technic Bar 1x2");
    }

    #[test]
    fn test_gears() {
        // presets de l'illustration 2.1 : 8/16/24/40 dents
        assert_eq!(piece_dims("Engrenage 8 dents", 0), (1, 1, Kind::Gear));
        assert_eq!(piece_dims("Engrenage 16 dents", 0), (2, 2, Kind::Gear));
        assert_eq!(piece_dims("Engrenage 24 dents", 0), (3, 3, Kind::Gear));
        assert_eq!(piece_dims("Engrenage 40 dents", 0), (5, 5, Kind::Gear));
        // taille libre : emprise carrée (max des deux dimensions)
        assert_eq!(apply_category_rules(Kind::Gear, 3, 5), (5, 5));
        assert_eq!(piece_dims("Engrenage 32 dents", 0), (4, 4, Kind::Gear));
        // géométrie : rayon de pas = dents/16 studs (module Lego)
        let g = gear_geom(3); // 24 dents
        assert_eq!(g.teeth, 24);
        assert!((g.r_pitch - 1.5).abs() < 1e-6);
        // trous d'allègement : 8 dents → 0, 16/24 → 4, 40 → 8
        assert_eq!(gear_lightening_holes(1).len(), 0);
        assert_eq!(gear_lightening_holes(2).len(), 4);
        assert_eq!(gear_lightening_holes(3).len(), 4);
        assert_eq!(gear_lightening_holes(5).len(), 8);
        // contour : 4 points par dent
        assert_eq!(gear_outline(&g).len(), 24 * 4);
        // Croix d'axe : 12 points
        assert_eq!(axle_cross(0.09, 0.30).len(), 12);
        // hauteur = plaque
        assert_eq!(piece_height(Kind::Gear), PLATE_HEIGHT);
        // préfixe de catégorie
        assert_eq!(kind_prefix(Kind::Gear), "Engrenage");
    }

    #[test]
    fn test_axles_tire_wheel() {
        // presets axes : emprise 1xN, hauteur = diamètre d'axe
        assert_eq!(piece_dims("Axe Technic 3", 0), (1, 3, Kind::Axle));
        assert_eq!(piece_dims("Axe Technic 8", 0), (1, 8, Kind::Axle));
        assert_eq!(piece_dims("Axe Technic 12", 0), (1, 12, Kind::Axle));
        assert_eq!(piece_height(Kind::Axle), AXLE_HEIGHT);
        // taille libre : largeur bloquée à 1 comme les Technic Bar
        assert_eq!(apply_category_rules(Kind::Axle, 3, 5), (1, 5));
        assert_eq!(piece_dims("Axe Technic 1x6", 0), (1, 6, Kind::Axle));
        // rotation : l'axe devient horizontal
        assert_eq!(piece_dims("Axe Technic 8", 90), (8, 1, Kind::Axle));
        // connecteur / bague / butée
        assert_eq!(piece_dims("Connecteur Technic", 0), (1, 2, Kind::Axle));
        assert_eq!(piece_dims("Bague Technic", 0), (1, 1, Kind::Axle));
        assert_eq!(axle_spec("Axe Technic 8"), (0.55, false));
        assert_eq!(axle_spec("Connecteur Technic"), (0.9, false));
        assert_eq!(axle_spec("Bague Technic"), (1.0, false));
        assert_eq!(axle_spec("Axe avec butée"), (0.55, true));
        // bague à collerettes 3713 : preset, parsing figé 1x1, spec ⌀ 0,9
        assert!(is_bague_collerettes("Bague à collerettes"));
        assert!(!is_bague_collerettes("Bague Technic"));
        assert_eq!(piece_dims("Bague à collerettes", 0), (1, 1, Kind::Axle));
        assert!(piece_def("Bague à collerettes").is_some());
        assert!(parse_piece_name("Bague à collerettes 1x1").is_some());
        assert!(parse_piece_name("Bague à collerettes 1x2").is_none());
        assert_eq!(axle_spec("Bague à collerettes"), (0.9, false));
        // profil : collerettes r=0,45 aux bouts, corps r=0,35 au centre,
        // trou traversant r=0,30 (⌀ 4,8 mm = diamètre d'un axe Technic)
        assert!((bc_rayon(0.0) - 0.45).abs() < 1e-6);
        assert!((bc_rayon(0.10) - 0.45).abs() < 1e-6);
        assert!((bc_rayon(0.175) - 0.40).abs() < 1e-6); // milieu du chanfrein
        assert!((bc_rayon(0.50) - 0.35).abs() < 1e-6);
        assert!((bc_rayon(0.90) - 0.45).abs() < 1e-6);
        assert!((bc_rayon(1.0) - 0.45).abs() < 1e-6);
        assert!(BC_TROU_R < 0.35 && BC_TROU_R > 0.25);
        assert!(bc_rayon(0.5) > BC_TROU_R);
        assert_eq!(kind_prefix(Kind::Axle), "Axe Technic");
        assert_eq!(kind_prefix(Kind::Rack), "Crémaillière");
        // crémaillière : presets, parsing taille libre, largeur bloquée à 1
        assert_eq!(piece_dims("Crémaillière 1x8", 0), (1, 8, Kind::Rack));
        assert_eq!(piece_dims("Crémaillière 1x8", 90), (8, 1, Kind::Rack));
        let d = piece_def("Crémaillière 3x5").unwrap(); // largeur bloquée → 1x5
        assert_eq!((d.w, d.h, d.kind), (1, 5, Kind::Rack));
        assert!(d.smooth, "une crémaillière n'a jamais de tenons");
        assert_eq!(piece_height(Kind::Rack), BRICK_HEIGHT);
        // dents : pas de 0,4 stud → 10 dents sur 4 studs (rack 3743)
        let teeth = rack_teeth(4.0);
        assert_eq!(teeth.len(), 10);
        assert!((teeth[1] - teeth[0] - RACK_PITCH).abs() < 1e-6);
        // le bloc de dents (inclinaison comprise) reste dans l'emprise
        let last_top_back = teeth[teeth.len() - 1] + RACK_TOOTH_T + RACK_TOOTH_LEAN;
        assert!(teeth[0] >= 0.0 && last_top_back <= 4.0);
        assert_eq!(rack_teeth(8.0).len(), 20);
        // pin à friction : presets, parsing, largeur bloquée, profil
        assert_eq!(kind_prefix(Kind::Pin), "Pin à friction");
        assert_eq!(piece_dims("Pin à friction 1x2", 0), (1, 2, Kind::Pin));
        assert_eq!(piece_dims("Pin à friction 1x2", 90), (2, 1, Kind::Pin));
        let d = piece_def("Pin à friction 1x3").unwrap();
        assert_eq!((d.w, d.h, d.kind), (1, 3, Kind::Pin));
        assert!(d.smooth, "un pin n'a jamais de tenons");
        let prof = pin_profile(1.0);
        assert_eq!(prof[0], (0.0, PIN_HEAD_R));
        assert_eq!(prof[prof.len() - 1], (1.0, PIN_TIP_R));
        // la tige rentre dans les trous Technic ⌀ 0,6 stud
        assert!(PIN_SHAFT_R < 0.3 && PIN_RIDGE_R > PIN_SHAFT_R);
        // exception de placement : pin dans le trou d'une barre Technic
        let bar = Placement {
            id: "b".to_string(),
            piece_type: "Technic Bar 1x4".to_string(),
            color: "Rouge".to_string(),
            x: 0,
            y: 0,
            layer: 0,
            sub: 0,
            rot: 0,
        };
        let model = vec![bar];
        assert!(fits(&model, "Pin à friction 1x1", 90, 0, 1, 0, GRID_W, GRID_H));
        assert!(!fits(&model, "Brique 1x1", 0, 0, 1, 0, GRID_W, GRID_H));
        // mais pas dans une brique pleine (pas de trou)
        let brick_model = vec![Placement {
            id: "b2".to_string(),
            piece_type: "Brique 1x1".to_string(),
            color: "Rouge".to_string(),
            x: 0,
            y: 1,
            layer: 0,
            sub: 0,
            rot: 0,
        }];
        assert!(!fits(&brick_model, "Pin à friction 1x1", 90, 0, 1, 0, GRID_W, GRID_H));
        // pneu : plaque ronde lisse 2x2 avec trou central
        let d = piece_def("Pneu Technic").unwrap();
        assert_eq!((d.w, d.h, d.kind), (2, 2, Kind::RoundPlate));
        assert!(d.smooth);
        assert!(is_tire("Pneu Technic"));
        assert!(!is_tire("Rond 2x2"));
        // roue : engrenage lisse 3x3, contour circulaire + 6 trous
        let d = piece_def("Roue Technic").unwrap();
        assert_eq!((d.w, d.h, d.kind), (3, 3, Kind::Gear));
        assert!(d.smooth);
        let g = gear_geom(3);
        assert_eq!(wheel_outline(&g).len(), 48);
        assert_eq!(wheel_holes(3).len(), 6);
        // JSON roundtrip
        let mut model = vec![];
        assert!(add_piece(&mut model, "Axe Technic 8", "Noir", 2, 2, 0, 0, false).is_some());
        let text = to_json(&model, serde_json::json!({}));
        assert_eq!(from_json(&text).unwrap()[0].piece_type, "Axe Technic 8");
    }

    #[test]
    fn test_variant_preset_index() {
        // bascule 1 trou <-> 2 trous sur le preset 1x2
        let i1 = variant_preset_index(1, 2, Kind::Technic, false).unwrap();
        assert_eq!(PIECES[i1].0, "Technic Bar 1x2");
        let i2 = variant_preset_index(1, 2, Kind::Technic, true).unwrap();
        assert_eq!(PIECES[i2].0, "Technic Bar 1x2 (2 trous)");
        // pas de preset « 2 trous » en 1x3/1x4 -> None (bascule en taille libre)
        assert!(variant_preset_index(1, 3, Kind::Technic, true).is_none());
        assert!(variant_preset_index(1, 4, Kind::Technic, true).is_none());
        // le preset 1x1 avec trou existe
        let i = variant_preset_index(1, 1, Kind::Technic, true).unwrap();
        assert_eq!(PIECES[i].0, "Technic Bar 1x1 (1 trou)");
        // les autres catégories n'ont pas de variante stud_holes
        assert!(variant_preset_index(2, 4, Kind::Brick, true).is_none());
    }

    #[test]
    fn test_category_rules() {
        let r = category_rules(Kind::Technic);
        assert_eq!(r.lock_width, Some(1));
        assert_eq!(r.lock_length, None);
        assert!(r.side_holes && r.hollow_studs);
        let r = category_rules(Kind::Brick);
        assert_eq!(r.lock_width, None);
        assert!(!r.side_holes && !r.hollow_studs);
        // application des règles
        assert_eq!(apply_category_rules(Kind::Technic, 5, 3), (1, 3));
        assert_eq!(apply_category_rules(Kind::Brick, 5, 3), (5, 3));
        assert_eq!(apply_category_rules(Kind::Technic, 0, 25), (1, 25));
        // pas de trous pour les autres catégories
        let d = piece_def("Brique 2x4").unwrap();
        assert!(hole_positions(&d).is_empty());
    }

    #[test]
    fn test_stock_db_roundtrip() {
        let dir = std::env::temp_dir().join(format!("lego_db_test_{}", new_id()));
        let path = dir.join("stock.db");
        let stock = vec![
            ("Brique 2x4".to_string(), "Rouge".to_string(), 5),
            ("Technic Bar 1x4".to_string(), "Jaune".to_string(), 2),
        ];
        // sauvegarde puis rechargement
        save_stock_db(&path, &stock).unwrap();
        let loaded = load_stock_db(&path);
        assert_eq!(loaded.len(), 2);
        assert!(loaded.contains(&("Brique 2x4".to_string(), "Rouge".to_string(), 5)));
        assert!(loaded.contains(&("Technic Bar 1x4".to_string(), "Jaune".to_string(), 2)));
        // la sauvegarde remplace le contenu de la table
        let stock2 = vec![("Plaque 2x2".to_string(), "Bleu".to_string(), 1)];
        save_stock_db(&path, &stock2).unwrap();
        assert_eq!(
            load_stock_db(&path),
            vec![("Plaque 2x2".to_string(), "Bleu".to_string(), 1)]
        );
        // base absente : liste vide, pas de panique (crée une base vide)
        assert!(load_stock_db(&dir.join("autre.db")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_available_parts() {
        let mut model = vec![];
        add_piece(&mut model, "Brique 2x4", "Rouge", 0, 0, 0, 0, false);
        add_piece(&mut model, "Brique 2x4", "Rouge", 0, 0, 3, 0, false);
        add_piece(&mut model, "Brique 1x1", "Bleu", 5, 5, 0, 0, false);
        let stock = vec![
            ("Brique 2x4".to_string(), "Rouge".to_string(), 5),
            ("Brique 1x1".to_string(), "Bleu".to_string(), 1),
            ("Plaque 2x2".to_string(), "Vert".to_string(), 3),
        ];
        let avail = available_parts(&stock, &model);
        assert_eq!(
            avail[0],
            ("Brique 2x4".to_string(), "Rouge".to_string(), 5, 2, 3)
        );
        assert_eq!(
            avail[1],
            ("Brique 1x1".to_string(), "Bleu".to_string(), 1, 1, 0)
        );
        assert_eq!(
            avail[2],
            ("Plaque 2x2".to_string(), "Vert".to_string(), 3, 0, 3)
        );
    }

    #[test]
    fn test_rounds() {
        assert_eq!(piece_dims("Rond 2x2", 0), (2, 2, Kind::Round));
        assert_eq!(piece_height(Kind::Round), 1.0);
        assert_eq!(piece_dims("Plaque ronde 2x2", 0), (2, 2, Kind::RoundPlate));
        assert_eq!(piece_height(Kind::RoundPlate), 1.0 / 3.0);
        assert_eq!(kind_prefix(Kind::RoundPlate), "Plaque ronde");
        // tailles libres : cylindres de la taille souhaitée
        assert_eq!(piece_dims("Rond 3x3", 0), (3, 3, Kind::Round));
        assert_eq!(piece_dims("Plaque ronde 3x2", 0), (3, 2, Kind::RoundPlate));
        assert_eq!(piece_dims("Plaque ronde 3x2", 90), (2, 3, Kind::RoundPlate));
        // dans le modèle + JSON
        let mut model = vec![];
        assert!(add_piece(&mut model, "Plaque ronde 2x2", "Bleu", 0, 0, 0, 0, false).is_some());
        assert!(add_piece(&mut model, "Rond 1x1", "Rouge", 5, 5, 0, 0, false).is_some());
        let text = to_json(&model, serde_json::json!({}));
        let model2 = from_json(&text).unwrap();
        assert_eq!(model2[0].piece_type, "Plaque ronde 2x2");
        assert_eq!(piece_dims(&model2[0].piece_type, 0).2, Kind::RoundPlate);
    }

    #[test]
    fn test_stack_target_layer() {
        let mut model = vec![];
        add_piece(&mut model, "Brique 2x2", "Rouge", 0, 0, 0, 0, false);
        // case libre sur la couche courante : on reste dessus
        assert_eq!(
            stack_target_layer(&model, "Brique 1x1", 0, 5, 5, 0, GRID_W, GRID_H),
            Some(0)
        );
        // case occupée : empile 1 brique au-dessus (3 tiers)
        assert_eq!(
            stack_target_layer(&model, "Brique 1x1", 0, 0, 0, 0, GRID_W, GRID_H),
            Some(3)
        );
        // déjà quelque chose à +1 brique : monte encore d'une brique
        add_piece(&mut model, "Brique 1x1", "Bleu", 0, 0, 3, 0, false);
        assert_eq!(
            stack_target_layer(&model, "Brique 1x1", 0, 0, 0, 0, GRID_W, GRID_H),
            Some(6)
        );
        // depuis +1 brique, case libre à cette hauteur : on y reste
        assert_eq!(
            stack_target_layer(&model, "Brique 1x1", 0, 5, 5, 3, GRID_W, GRID_H),
            Some(3)
        );
        // hors grille : refusé
        assert_eq!(
            stack_target_layer(&model, "Brique 2x4", 0, GRID_W - 1, 0, 0, GRID_W, GRID_H),
            None
        );
    }

    #[test]
    fn test_stack_target_layer_frontieres_tiers() {
        // régression : les arrondis f32 aux frontières de tiers (1 + 1/3 + 1/3
        // dépasse 5/3 de ~1e-7) ne doivent pas faire croire à un chevauchement.
        // Plaque en 4/3 + brique dessus -> 5/3 (avant le correctif : 2).
        // Une pièce plus haute ailleurs porte le sommet du modèle à 6 tiers,
        // comme dans un modèle réel (sinon la recherche s'arrête à 5 et
        // renvoie None au lieu de décaler la brique à 6).
        let mut model = vec![];
        add_piece(&mut model, "Plaque 2x2", "Rouge", 11, 28, 4, 0, false);
        add_piece(&mut model, "Brique 1x1", "Bleu", 20, 20, 3, 0, false);
        assert_eq!(
            stack_target_layer(&model, "Brique 1x2", 0, 11, 28, 4, GRID_W, GRID_H),
            Some(5)
        );
        // plaque en 1/3 + brique -> 2/3
        let mut model = vec![];
        add_piece(&mut model, "Plaque 2x2", "Rouge", 0, 0, 1, 0, false);
        assert_eq!(
            stack_target_layer(&model, "Brique 1x1", 0, 0, 0, 1, GRID_W, GRID_H),
            Some(2)
        );
        // plaque en 2/3 + brique -> 1
        let mut model = vec![];
        add_piece(&mut model, "Plaque 2x2", "Rouge", 0, 0, 2, 0, false);
        assert_eq!(
            stack_target_layer(&model, "Brique 1x1", 0, 0, 0, 2, GRID_W, GRID_H),
            Some(3)
        );
        // plaque sur brique : frontière exacte 1, pas de dérive
        let mut model = vec![];
        add_piece(&mut model, "Brique 2x2", "Rouge", 0, 0, 0, 0, false);
        assert_eq!(
            stack_target_layer(&model, "Plaque 2x2", 0, 0, 0, 3, GRID_W, GRID_H),
            Some(3)
        );
        // un vrai chevauchement (brique sur plaque à la même couche) reste refusé
        let mut model = vec![];
        add_piece(&mut model, "Plaque 2x2", "Rouge", 0, 0, 4, 0, false);
        assert!(!fits(&model, "Brique 1x1", 0, 0, 0, 4, GRID_W, GRID_H));
        assert!(fits(&model, "Brique 1x1", 0, 0, 0, 5, GRID_W, GRID_H));
    }

    #[test]
    fn test_charniere() {
        assert_eq!(piece_dims("Charnière à tige 1x2", 0), (1, 2, Kind::HingeMale));
        assert_eq!(piece_dims("Charnière à douille 1x2", 0), (1, 2, Kind::HingeFemale));
        assert_eq!(piece_dims("Charnière mâle 1x2", 0), (1, 2, Kind::HingeMale));
        assert_eq!(kind_prefix(Kind::HingeMale), "Charnière à tige");
        assert_eq!(kind_prefix(Kind::HingeFemale), "Charnière à douille");
        assert_eq!(piece_height_of("Charnière à tige 1x2"), BRICK_HEIGHT);
        let r = category_rules(Kind::HingeMale);
        assert_eq!(r.lock_width, Some(1));
        assert_eq!(r.lock_length, Some(2));
        assert_eq!(apply_category_rules(Kind::HingeFemale, 3, 5), (1, 2));
        // liaison : femelle en (0,0) rot 0 + mâle en (0,2) rot 0 -> les deux
        // se posent (empreintes adjacentes) et les barillets sont coaxiaux
        // au coin partagé (0,2) : coin local (0,h) de la femelle = coin
        // local (0,0) du mâle
        let mut model = vec![];
        assert!(add_piece(&mut model, "Charnière à douille 1x2", "Jaune", 0, 0, 0, 0, false).is_some());
        assert!(add_piece(&mut model, "Charnière à tige 1x2", "Jaune", 0, 2, 0, 0, false).is_some());
        assert_eq!(model.len(), 2);
        // une brique sur l'une ou l'autre empreinte reste refusée
        assert!(add_piece(&mut model, "Brique 1x1", "Rouge", 0, 0, 0, 0, false).is_none());
        assert!(add_piece(&mut model, "Brique 1x1", "Rouge", 0, 2, 0, 0, false).is_none());
        assert_eq!(piece_dims("Charnière à tige 1x2", 90), (2, 1, Kind::HingeMale));
    }

    #[test]
    fn test_deplacer() {
        let mut model = vec![];
        add_piece(&mut model, "Brique 1x2", "Rouge", 0, 0, 0, 0, false).unwrap();
        add_piece(&mut model, "Brique 1x1", "Bleu", 5, 5, 0, 0, false).unwrap();
        let id = model[0].id.clone();
        // déplacement libre
        assert!(move_piece(&mut model, &id, 3, 3, GRID_W, GRID_H).is_ok());
        assert_eq!((model[0].x, model[0].y), (3, 3));
        // hors grille (1x2 en y=31 déborderait)
        assert!(move_piece(&mut model, &id, 0, GRID_H - 1, GRID_W, GRID_H).is_err());
        assert!(move_piece(&mut model, &id, -1, 0, GRID_W, GRID_H).is_err());
        // chevauchement avec la brique 1x1 en (5,5) : 1x2 en (5,4) couvre (5,5)
        assert!(move_piece(&mut model, &id, 5, 4, GRID_W, GRID_H).is_err());
        // à côté sans chevauchement : ok
        assert!(move_piece(&mut model, &id, 4, 5, GRID_W, GRID_H).is_ok());
        assert_eq!((model[0].x, model[0].y), (4, 5));
        // id inconnu
        assert!(move_piece(&mut model, "nope", 0, 0, GRID_W, GRID_H).is_err());
        // la rotation et la couche sont conservées
        assert_eq!(model[0].rot, 0);
        assert_eq!(model[0].z3(), 0);
    }

    #[test]
    fn test_couches_tiers() {
        // une plaque (1/3 de brique) puis une brique posée DESSUS à +1 tiers
        let mut model = vec![];
        add_piece(&mut model, "Plaque 2x2", "Rouge", 0, 0, 0, 0, false);
        assert_eq!(
            stack_target_layer(&model, "Brique 1x1", 0, 0, 0, 0, GRID_W, GRID_H),
            Some(1)
        );
        let p = add_piece(&mut model, "Brique 1x1", "Bleu", 0, 0, 1, 0, false).unwrap();
        assert_eq!((p.layer, p.sub), (0, 1));
        assert!((p.z0() - 1.0 / 3.0).abs() < 1e-6);
        // une 2e brique s'empile au-dessus de la 1re (sommet = 1/3 + 1 brique)
        assert_eq!(
            stack_target_layer(&model, "Brique 1x1", 0, 0, 0, 0, GRID_W, GRID_H),
            Some(4)
        );
        // brique sur brique : +3 tiers (1 brique)
        let mut m2 = vec![];
        add_piece(&mut m2, "Brique 2x2", "Rouge", 0, 0, 0, 0, false);
        assert_eq!(
            stack_target_layer(&m2, "Brique 1x1", 0, 0, 0, 0, GRID_W, GRID_H),
            Some(3)
        );
        // collision z-aware : à +1/3 une brique chevauche la brique pleine
        // en dessous ; à +1 brique (3 tiers) ça passe
        assert!(!fits(&m2, "Brique 1x1", 0, 0, 0, 1, GRID_W, GRID_H));
        assert!(fits(&m2, "Brique 1x1", 0, 0, 0, 3, GRID_W, GRID_H));
        // formatage des couches
        assert_eq!(format_layer(0), "0");
        assert_eq!(format_layer(1), "1/3");
        assert_eq!(format_layer(2), "2/3");
        assert_eq!(format_layer(3), "1");
        assert_eq!(format_layer(4), "4/3");
        assert_eq!(format_layer(6), "2");
        // aller-retour JSON avec sous-couche
        let mut m3 = vec![];
        let p = add_piece(&mut m3, "Brique 1x1", "Rouge", 2, 2, 1, 0, false).unwrap();
        assert_eq!((p.layer, p.sub), (0, 1));
        let text = to_json(&m3, serde_json::json!({}));
        assert!(text.contains("\"sub\": 1"));
        let back = from_json(&text).unwrap();
        assert_eq!(back[0].z3(), 1);
        // sans sous-couche le champ est omis (compatibilité anciens exports)
        let mut m4 = vec![];
        add_piece(&mut m4, "Brique 1x1", "Rouge", 2, 2, 0, 0, false);
        assert!(!to_json(&m4, serde_json::json!({})).contains("sub"));
        // z3 / z0
        let p = Placement {
            id: "x".to_string(),
            piece_type: "Brique 1x1".to_string(),
            color: "Rouge".to_string(),
            x: 0,
            y: 0,
            layer: 2,
            sub: 2,
            rot: 0,
        };
        assert_eq!(p.z3(), 8);
        assert!((p.z0() - (2.0 + 2.0 / 3.0)).abs() < 1e-6);
        assert_eq!(height_thirds("Plaque 2x2"), 1);
        assert_eq!(height_thirds("Brique 2x2"), 3);
    }

    #[test]
    fn test_custom_sizes() {
        // tailles saisies librement, parsées depuis le nom de la pièce
        assert_eq!(piece_dims("Brique 3x5", 0), (3, 5, Kind::Brick));
        assert_eq!(piece_dims("Brique 3x5", 90), (5, 3, Kind::Brick));
        assert_eq!(piece_dims("Plaque 2x7", 0), (2, 7, Kind::Plate));
        assert_eq!(piece_dims("Sloped Brick 4x4", 0), (4, 4, Kind::Slope));
        assert_eq!(piece_dims("Pente 4x4", 0), (4, 4, Kind::Slope)); // compat
        assert_eq!(kind_prefix(Kind::Brick), "Brique");
        assert_eq!(kind_prefix(Kind::Slope), "Sloped Brick");
        // noms invalides refusés
        assert!(piece_def("Truc 1x1").is_none());
        assert!(piece_def("Brique 0x3").is_none());
        assert!(piece_def(&format!("Brique 3x{}", GRID_H + 1)).is_none());
        assert!(piece_def(&format!("Brique {}x3", GRID_W + 1)).is_none());
        // jusqu'à la taille de la grille : plaques grande taille OK
        let grande = format!("Plaque {0}x{0}", GRID_W);
        assert_eq!(piece_dims(&grande, 0), (GRID_W, GRID_W, Kind::Plate));
        assert_eq!(piece_dims(&grande, 90), (GRID_W, GRID_W, Kind::Plate));
        let longue = format!("Brique 1x{}", GRID_H);
        assert_eq!(piece_dims(&longue, 0), (1, GRID_H, Kind::Brick));
        assert!(piece_def("Brique abc").is_none());
        // une pièce à taille libre fonctionne dans le modèle
        let mut model = vec![];
        assert!(add_piece(&mut model, "Brique 3x5", "Rouge", 0, 0, 0, 0, false).is_some());
        assert!(add_piece(&mut model, "Brique 1x1", "Bleu", 2, 4, 0, 0, false).is_none());
        let text = to_json(&model, serde_json::json!({}));
        assert_eq!(from_json(&text).unwrap()[0].piece_type, "Brique 3x5");
    }

    #[test]
    fn test_slopes() {
        assert_eq!(piece_dims("Sloped Brick 2x3", 0), (2, 3, Kind::Slope));
        assert_eq!(piece_dims("Sloped Brick 2x3", 90), (3, 2, Kind::Slope));
        assert_eq!(piece_dims("Sloped Brick 2x2", 90), (2, 2, Kind::Slope));
        assert_eq!(piece_height(Kind::Slope), 1.0);
        assert_eq!(kind_prefix(Kind::Slope), "Sloped Brick");
        // compat ancien nom « Pente »
        assert_eq!(piece_dims("Pente 2x3", 0), (2, 3, Kind::Slope));
        let mut model = vec![];
        assert!(add_piece(&mut model, "Sloped Brick 2x3", "Gris foncé", 0, 0, 0, 0, false).is_some());
        // une pente occupe toute son emprise pour les collisions
        assert!(add_piece(&mut model, "Brique 1x1", "Rouge", 1, 2, 0, 0, false).is_none());
        // rotation 90 : emprise tournée (3 large, 2 profond)
        assert!(fits(&model, "Sloped Brick 2x3", 90, 5, 5, 0, GRID_W, GRID_H));
        assert!(!fits(&model, "Sloped Brick 2x3", 90, GRID_W - 2, 5, 0, GRID_W, GRID_H));
        // JSON roundtrip avec une pente
        let text = to_json(&model, serde_json::json!({}));
        let model2 = from_json(&text).unwrap();
        assert_eq!(model2[0].piece_type, "Sloped Brick 2x3");
    }

    /// Compatibilité avec le format JSON généré par l'app Python (Streamlit).
    #[test]
    fn test_python_json_compat() {
        let python_json = r#"{
  "meta": {
    "name": "mon-modele",
    "grid": [
      20,
      20
    ]
  },
  "pieces": [
    {
      "id": "bd8e3d00",
      "type": "Brique 2x4",
      "color": "Rouge",
      "x": 2,
      "y": 3,
      "layer": 0,
      "rot": 0
    },
    {
      "id": "495b50f8",
      "type": "Plaque 2x2",
      "color": "Bleu",
      "x": 0,
      "y": 0,
      "layer": 1,
      "rot": 90
    },
    {
      "id": "64bf004e",
      "type": "Rond 1x1",
      "color": "Jaune",
      "x": 5,
      "y": 5,
      "layer": 0,
      "rot": 0
    }
  ]
}"#;
        let model = from_json(python_json).unwrap();
        assert_eq!(model.len(), 3);
        assert_eq!(model[0].id, "bd8e3d00");
        assert_eq!(model[0].piece_type, "Brique 2x4");
        assert_eq!(model[1].rot, 90);
        assert_eq!(model[1].layer, 1);
        // et dans l'autre sens : le JSON Rust doit se relire en Python
        let rust_json = to_json(
            &model,
            serde_json::json!({"name": "mon-modele", "grid": [GRID_W, GRID_H]}),
        );
        let reparsed = from_json(&rust_json).unwrap();
        assert_eq!(reparsed, model);
    }

    #[test]
    fn test_smooth_parsing() {
        // variantes lisses : présets et tailles libres
        let d = piece_def("Plaque lisse 2x4").unwrap();
        assert!(d.smooth);
        assert_eq!((d.w, d.h, d.kind), (2, 4, Kind::Plate));
        let d = piece_def("Plaque ronde lisse 2x2").unwrap();
        assert!(d.smooth);
        assert_eq!((d.w, d.h, d.kind), (2, 2, Kind::RoundPlate));
        // tailles libres lisses
        let d = piece_def("Plaque lisse 3x5").unwrap();
        assert!(d.smooth);
        assert_eq!((d.w, d.h), (3, 5));
        let d = piece_def("Plaque ronde lisse 4x4").unwrap();
        assert!(d.smooth);
        assert_eq!(d.kind, Kind::RoundPlate);
        // les versions à tenons restent non lisses
        assert!(!piece_def("Plaque 2x4").unwrap().smooth);
        assert!(!piece_def("Plaque ronde 2x2").unwrap().smooth);
        assert!(!piece_def("Brique 2x4").unwrap().smooth);
        assert!(!piece_smooth("Plaque 2x4"));
        assert!(piece_smooth("Plaque lisse 2x4"));
        assert!(piece_smooth("Plaque ronde lisse 1x1"));
        // piece_dims ne change pas avec le lisse
        assert_eq!(piece_dims("Plaque lisse 2x4", 0), piece_dims("Plaque 2x4", 0));
    }

    #[test]
    fn test_rotation_z() {
        // norm_rot
        assert_eq!(norm_rot(0), 0);
        assert_eq!(norm_rot(90), 90);
        assert_eq!(norm_rot(180), 180);
        assert_eq!(norm_rot(270), 270);
        assert_eq!(norm_rot(360), 0);
        assert_eq!(norm_rot(-90), 270);
        assert_eq!(norm_rot(450), 90);
        // piece_dims : 90/270 échangent, 0/180 non
        assert_eq!(piece_dims("Brique 2x4", 0), (2, 4, Kind::Brick));
        assert_eq!(piece_dims("Brique 2x4", 90), (4, 2, Kind::Brick));
        assert_eq!(piece_dims("Brique 2x4", 180), (2, 4, Kind::Brick));
        assert_eq!(piece_dims("Brique 2x4", 270), (4, 2, Kind::Brick));
        // rot_map : coins de l'emprise 2x4 (wl=2, hl=4)
        assert_eq!(rot_map(0, 2.0, 4.0, 0.0, 0.0), (0.0, 0.0));
        assert_eq!(rot_map(90, 2.0, 4.0, 0.0, 0.0), (0.0, 2.0));
        assert_eq!(rot_map(90, 2.0, 4.0, 2.0, 4.0), (4.0, 0.0));
        assert_eq!(rot_map(180, 2.0, 4.0, 0.0, 0.0), (2.0, 4.0));
        assert_eq!(rot_map(270, 2.0, 4.0, 0.0, 0.0), (4.0, 0.0));
        assert_eq!(rot_map(270, 2.0, 4.0, 2.0, 4.0), (0.0, 2.0));
        // rot_normal cohérent avec rot_map (dérivées)
        assert_eq!(rot_normal(90, 1.0, 0.0), (0.0, -1.0));
        assert_eq!(rot_normal(90, 0.0, 1.0), (1.0, 0.0));
        assert_eq!(rot_normal(180, 1.0, 0.0), (-1.0, 0.0));
        assert_eq!(rot_normal(270, 0.0, 1.0), (-1.0, 0.0));
        // rotate_at : cycle complet 0→90→180→270→0 sur un pin 1x2
        let mut model = vec![Placement {
            id: "p".to_string(),
            piece_type: "Pin à friction 1x2".to_string(),
            color: "Rouge".to_string(),
            x: 5,
            y: 5,
            layer: 0,
            sub: 0,
            rot: 0,
        }];
        for expected in [90, 180, 270, 0] {
            let (idx, r) = rotate_at(&mut model, 5, 5, 0, GRID_W, GRID_H).unwrap();
            assert_eq!(idx, 0);
            assert_eq!(r, expected);
            assert_eq!(model[0].rot, expected);
        }
        // emprise tournée : 1x2 rot 90 → 2x1
        assert_eq!(piece_dims(&model[0].piece_type, 90), (2, 1, Kind::Pin));
        // rotation bloquée par un obstacle : barre 1x2 en (0,0) rot 0,
        // brique en (1,0) → passage à 90° (emprise 2x1) chevaucherait
        let mut model2 = vec![
            Placement {
                id: "a".to_string(),
                piece_type: "Technic Bar 1x2".to_string(),
                color: "Rouge".to_string(),
                x: 0,
                y: 0,
                layer: 0,
                sub: 0,
                rot: 0,
            },
            Placement {
                id: "b".to_string(),
                piece_type: "Brique 1x1".to_string(),
                color: "Bleu".to_string(),
                x: 1,
                y: 0,
                layer: 0,
                sub: 0,
                rot: 0,
            },
        ];
        assert!(rotate_at(&mut model2, 0, 0, 0, GRID_W, GRID_H).is_none());
        assert_eq!(model2[0].rot, 0, "rotation refusée : rot inchangé");
        // case vide : None
        assert!(rotate_at(&mut model2, 10, 10, 0, GRID_W, GRID_H).is_none());
        // pin dans le trou d'une barre : la rotation reste autorisée
        let mut model3 = vec![
            Placement {
                id: "bar".to_string(),
                piece_type: "Technic Bar 1x4".to_string(),
                color: "Gris clair".to_string(),
                x: 0,
                y: 0,
                layer: 0,
                sub: 0,
                rot: 0,
            },
            Placement {
                id: "pin".to_string(),
                piece_type: "Pin à friction 1x1".to_string(),
                color: "Jaune".to_string(),
                x: 0,
                y: 1,
                layer: 0,
                sub: 0,
                rot: 90,
            },
        ];
        assert!(rotate_at(&mut model3, 0, 1, 0, GRID_W, GRID_H).is_some());
    }

    #[test]
    fn test_pieces_chateau() {
        // pentes inversées
        assert_eq!(piece_dims("Pente inversée 1x2", 0), (1, 2, Kind::SlopeInv));
        assert_eq!(piece_dims("Pente inversée 2x2", 90), (2, 2, Kind::SlopeInv));
        assert_eq!(piece_height(Kind::SlopeInv), BRICK_HEIGHT);
        assert_eq!(kind_prefix(Kind::SlopeInv), "Pente inversée");
        // taille libre
        assert_eq!(piece_dims("Pente inversée 2x3", 0), (2, 3, Kind::SlopeInv));

        // arches : 1 brique jusqu'à 5 studs, 2 briques à partir de 6
        assert_eq!(piece_dims("Arche 1x4", 0), (1, 4, Kind::Arch));
        assert_eq!(piece_height(Kind::Arch), BRICK_HEIGHT);
        assert_eq!(piece_dims("Arche 1x6", 0), (1, 6, Kind::ArchTall));
        assert_eq!(piece_dims("Arche 1x8", 0), (1, 8, Kind::ArchTall));
        assert_eq!(piece_height(Kind::ArchTall), 2.0 * BRICK_HEIGHT);
        assert_eq!(piece_dims("Arche 1x10", 0), (1, 10, Kind::ArchTall)); // taille libre
        assert_eq!(piece_dims("Arche 1x5", 0), (1, 5, Kind::Arch));
        assert_eq!(kind_prefix(Kind::Arch), "Arche");
        assert_eq!(kind_prefix(Kind::ArchTall), "Arche");
        // épaisseur bloquée à 1 stud
        assert_eq!(piece_dims("Arche 3x4", 0), (1, 4, Kind::Arch));

        // fenêtre 1x1 : taille fixe, tenon creux
        assert_eq!(piece_dims("Fenêtre 1x1", 0), (1, 1, Kind::Window));
        assert_eq!(piece_dims("Fenêtre 3x3", 0), (1, 1, Kind::Window));
        assert_eq!(piece_height(Kind::Window), BRICK_HEIGHT);
        assert!(category_rules(Kind::Window).hollow_studs);

        // porte : 6 briques de haut, épaisseur 1, lisse
        assert_eq!(piece_dims("Porte 1x4", 0), (1, 4, Kind::Door));
        assert_eq!(piece_height(Kind::Door), 6.0 * BRICK_HEIGHT);
        assert_eq!(piece_dims("Porte 2x4", 0), (1, 4, Kind::Door)); // largeur bloquée
        assert!(piece_smooth("Porte 1x4"));
        assert_eq!(kind_prefix(Kind::Door), "Porte");

        // rotation des nouvelles pièces
        assert_eq!(piece_dims("Arche 1x4", 90), (4, 1, Kind::Arch));
        assert_eq!(piece_dims("Porte 1x4", 90), (4, 1, Kind::Door));
    }

    #[test]
    fn test_pente_hauteur_parametrable() {
        // suffixe « h<N> » (briques) parsé dans le nom, hauteur lue par piece_height_of
        assert_eq!(piece_dims("Pente 2x3 h2", 0), (2, 3, Kind::Slope));
        assert_eq!(piece_height_of("Pente 2x3 h2"), 2.0);
        assert_eq!(piece_dims("Pente inversée 1x2 h1.5", 0), (1, 2, Kind::SlopeInv));
        assert_eq!(piece_height_of("Pente inversée 1x2 h1.5"), 1.5);
        assert_eq!(piece_dims("Sloped Brick 2x2 h3", 0), (2, 2, Kind::Slope));
        assert_eq!(piece_height_of("Sloped Brick 2x2 h3"), 3.0);
        assert_eq!(piece_height_of("Pente 2x3 h0.5"), 0.5);
        // rétrocompatibilité : sans suffixe, hauteur par défaut du kind
        assert_eq!(piece_height_of("Pente 2x2"), BRICK_HEIGHT);
        assert_eq!(piece_height_of("Pente inversée 1x2"), BRICK_HEIGHT);
        assert_eq!(piece_height_of("Sloped Brick 2x2"), BRICK_HEIGHT);
        assert_eq!(piece_height_of("Brique 2x4"), BRICK_HEIGHT);
        assert_eq!(piece_height_of("Plaque 2x4"), PLATE_HEIGHT);
        // suffixe hors plage -> nom rejeté (parse échoué)
        assert!(piece_def("Pente 2x3 h99").is_none());
        assert!(piece_def("Pente 2x3 h0").is_none());
        assert!(piece_def("Pente 2x3 h").is_none());
        // formatage du suffixe (vide pour 1 brique : noms existants préservés)
        assert_eq!(format_height_suffix(1.0, 1.0), "");
        assert_eq!(format_height_suffix(2.0, 1.0), " h2");
        assert_eq!(format_height_suffix(1.5, 1.0), " h1.5");
        assert_eq!(format_height_suffix(0.5, 1.0), " h0.5");
        // aller-retour nom -> hauteur -> nom
        let n = format!("Pente inversée 2x2{}", format_height_suffix(2.5, 1.0));
        assert_eq!(n, "Pente inversée 2x2 h2.5");
        assert_eq!(piece_height_of(&n), 2.5);
        assert_eq!(piece_dims(&n, 0), (2, 2, Kind::SlopeInv));
    }

    #[test]
    fn test_slope_angle_suffix() {
        // défaut 32° sans suffixe
        assert_eq!(slope_angle_of("Sloped Brick 2x2"), 32.0);
        assert_eq!(slope_angle_of("Pente 1x2 h3"), 32.0);
        assert_eq!(slope_angle_of("Brique 2x4"), 32.0);
        // suffixe « a<N> » seul ou après le suffixe de hauteur
        assert_eq!(slope_angle_of("Pente 1x2 a65"), 65.0);
        assert_eq!(slope_angle_of("Pente 1x2 h3 a65"), 65.0);
        assert_eq!(slope_angle_of("Pente inversée 2x2 a70"), 70.0);
        // hors plage -> suffixe ignoré (défaut)
        assert_eq!(slope_angle_of("Pente 1x2 a120"), 32.0);
        // formatage (vide pour 32° : noms existants préservés)
        assert_eq!(format_angle_suffix(32.0), "");
        assert_eq!(format_angle_suffix(65.0), " a65");
        // aller-retour nom -> angle + hauteur -> nom
        let n = format!("Pente 1x2{}{}", format_height_suffix(3.0, 1.0), format_angle_suffix(65.0));
        assert_eq!(n, "Pente 1x2 h3 a65");
        assert_eq!(slope_angle_of(&n), 65.0);
        assert_eq!(piece_height_of(&n), 3.0);
        assert_eq!(piece_dims(&n, 0), (1, 2, Kind::Slope));
        assert!(piece_def(&n).is_some());
    }

    #[test]
    fn test_slope_corner_suffix() {
        // pas de suffixe -> pente simple
        assert!(!slope_corner_of("Sloped Brick 2x2"));
        assert!(!slope_corner_of("Pente 1x2 h3 a65"));
        assert!(!slope_corner_of("Brique 2x4"));
        // suffixe « coin » seul ou combiné
        assert!(slope_corner_of("Pente 2x2 coin"));
        assert!(slope_corner_of("Pente 2x2 h3 coin"));
        assert!(slope_corner_of("Pente 2x2 a65 coin"));
        assert!(slope_corner_of("Pente inversée 2x2 h3 a65 coin"));
        // les autres suffixes restent lus après retrait de « coin »
        let n = "Pente 2x2 h3 a65 coin";
        assert_eq!(slope_angle_of(n), 65.0);
        assert_eq!(piece_height_of(n), 3.0);
        assert_eq!(piece_dims(n, 0), (2, 2, Kind::Slope));
        assert!(piece_def(n).is_some());
        // formatage
        assert_eq!(format_corner_suffix(false), "");
        assert_eq!(format_corner_suffix(true), " coin");
        // aller-retour nom -> suffixes -> nom
        let n = format!(
            "Pente 2x2{}{}{}",
            format_height_suffix(3.0, 1.0),
            format_angle_suffix(65.0),
            format_corner_suffix(true)
        );
        assert_eq!(n, "Pente 2x2 h3 a65 coin");
        assert!(slope_corner_of(&n));
        assert_eq!(slope_angle_of(&n), 65.0);
        assert_eq!(piece_height_of(&n), 3.0);
        assert_eq!(piece_dims(&n, 0), (2, 2, Kind::Slope));
    }

    #[test]
    fn test_pin_connecteur() {
        // variante détectée par le préfixe du nom
        assert!(is_connecteur("Pin connecteur 1x2"));
        assert!(!is_connecteur("Pin à friction 1x2"));
        assert!(!is_connecteur("Connecteur 1x4")); // axe, pas un pin
        // preset et parsing
        assert_eq!(piece_dims("Pin connecteur 1x2", 0), (1, 2, Kind::Pin));
        assert_eq!(piece_dims("Pin connecteur 1x2", 90), (2, 1, Kind::Pin));
        assert!(piece_def("Pin connecteur 1x2").is_some());
        assert!(piece_def("Pin connecteur 1x3").is_some()); // taille libre
        // profil symétrique : collerette centrale, lèvres aux embouts
        let prof = pin_profile_connecteur(2.0);
        assert_eq!(prof.first().unwrap().1, 0.315); // lèvre à t=0
        assert_eq!(prof.last().unwrap().1, 0.315); // lèvre à t=len
        let collar: Vec<&(f32, f32)> = prof.iter().filter(|(_, r)| *r == PIN_HEAD_R).collect();
        assert_eq!(collar.len(), 2); // deux points à rayon collerette
        assert_eq!(collar[0].0, 0.9);
        assert_eq!(collar[1].0, 1.1);
        // symétrie du profil (chaque point (t, r) a son miroir (len−t, r)))
        for (t, r) in &prof {
            assert!(
                prof
                    .iter()
                    .any(|(t2, r2)| (*t2 - (2.0 - t)).abs() < 1e-6 && r2 == r),
                "profil non symétrique en t={}",
                t
            );
        }
        // aiguillage du profil selon la variante
        assert_eq!(pin_profile_of("Pin connecteur 1x2", 2.0), prof);
        assert_eq!(pin_profile_of("Pin à friction 1x2", 2.0), pin_profile(2.0));
    }

    #[test]
    fn test_pin_axe_3749() {
        // variante détectée par le préfixe du nom
        assert!(is_axle_pin("Pin axe 1x2"));
        assert!(!is_axle_pin("Pin à friction 1x2"));
        assert!(!is_axle_pin("Pin connecteur 1x2"));
        // preset et parsing
        assert_eq!(piece_dims("Pin axe 1x2", 0), (1, 2, Kind::Pin));
        assert_eq!(piece_dims("Pin axe 1x2", 90), (2, 1, Kind::Pin));
        assert!(piece_def("Pin axe 1x2").is_some());
        // profil de la partie pin : collerette à mi-longueur puis tige lisse
        let prof = pin_profile_axle(2.0);
        assert_eq!(prof.first().unwrap(), &(1.0, PIN_HEAD_R)); // dos de collerette
        assert_eq!(prof[1], (1.0 + PIN_AXLE_COLLAR_T, PIN_HEAD_R));
        assert_eq!(prof[2], (1.0 + PIN_AXLE_COLLAR_T, PIN_AXLE_SHAFT_R));
        assert_eq!(prof.last().unwrap(), &(2.0, PIN_AXLE_SHAFT_R)); // bout lisse
        // la croix d'axe et le trou borgne ont leurs rayons dédiés
        assert!(PIN_AXLE_LA > PIN_AXLE_SHAFT_R - 1e-6); // croix ⌀0,6
        assert!(PIN_AXLE_BORE_R < PIN_AXLE_SHAFT_R); // trou dans la tige
    }

    #[test]
    fn test_connecteur_3651() {
        // variante détectée par le préfixe du nom
        assert!(is_connecteur_3651("Connecteur axe-pin 1x2"));
        assert!(!is_connecteur_3651("Connecteur Technic 1x2"));
        assert!(!is_connecteur_3651("Pin axe 1x2"));
        // preset et parsing (taille figée 1x2)
        assert_eq!(piece_dims("Connecteur axe-pin 1x2", 0), (1, 2, Kind::Axle));
        assert_eq!(piece_dims("Connecteur axe-pin 1x2", 90), (2, 1, Kind::Axle));
        assert!(piece_def("Connecteur axe-pin 1x2").is_some());
        assert!(parse_piece_name("Connecteur axe-pin 1x2").is_some());
        assert!(parse_piece_name("Connecteur axe-pin 1x3").is_none());
        assert!(parse_piece_name("Connecteur axe-pin 2x2").is_none());
        // hauteur du corps : 20 LDU = 5/6 de brique (pas la hauteur d'axe)
        assert!((piece_height_of("Connecteur axe-pin 1x2") - 5.0 / 6.0).abs() < 1e-6);
        // profil de révolution : collerette au bout, stries, cône, barillet
        let prof = c3651_profil();
        assert_eq!(prof.first().unwrap(), &(0.0, C3651_COLLIER_R));
        assert_eq!(prof.last().unwrap(), &(C3651_BARILLET_Y1, C3651_BARILLET_R));
        assert!(C3651_COLLIER_R > C3651_STRIE_R && C3651_STRIE_R > C3651_MANCHON_R);
        assert!(C3651_BARILLET_R > C3651_STRIE_R);
        // le trou d'axe borgne s'arrête avant le trou à pin (pas d'intersection)
        assert!(C3651_TROU_Y1 < C3651_PIN_Y - C3651_PIN_BAGUE_R);
        // la croix du trou d'axe tient dans le manchon
        assert!(C3651_CROIX_LA <= C3651_MANCHON_R + 1e-6);
    }

    #[test]
    fn test_pente_double_3300() {
        // variante détectée par le préfixe du nom
        assert!(is_pente_double("Pente double 2x2"));
        assert!(!is_pente_double("Pente 1x2"));
        assert!(!is_pente_double("Pente inversée 1x2"));
        // preset et parsing (taille figée 2x2)
        assert_eq!(piece_dims("Pente double 2x2", 0), (2, 2, Kind::Slope));
        assert_eq!(piece_dims("Pente double 2x2", 90), (2, 2, Kind::Slope));
        assert!(piece_def("Pente double 2x2").is_some());
        assert!(parse_piece_name("Pente double 2x2").is_some());
        assert!(parse_piece_name("Pente double 2x3").is_none());
        assert!(parse_piece_name("Pente double 1x2").is_none());
        // hauteur : 14 LDU = 7/12 de brique (pas 1 brique comme les pentes)
        assert!((piece_height_of("Pente double 2x2") - 7.0 / 12.0).abs() < 1e-6);
        assert!(PENTE_DOUBLE_DALLE < PENTE_DOUBLE_H);
    }

    #[test]
    fn test_plaque_bisautee_2450() {
        // variante détectée par le préfixe du nom
        assert!(is_plaque_bisautee("Plaque biseautée 3x3"));
        assert!(!is_plaque_bisautee("Plaque 2x2"));
        assert!(!is_plaque_bisautee("Plaque ronde 2x2"));
        // preset et parsing (taille figée 3x3)
        assert_eq!(piece_dims("Plaque biseautée 3x3", 0), (3, 3, Kind::Plate));
        assert_eq!(piece_dims("Plaque biseautée 3x3", 90), (3, 3, Kind::Plate));
        assert!(piece_def("Plaque biseautée 3x3").is_some());
        assert!(parse_piece_name("Plaque biseautée 3x3").is_some());
        assert!(parse_piece_name("Plaque biseautée 2x2").is_none());
        assert!(parse_piece_name("Plaque biseautée 3x4").is_none());
        // hauteur de plaque (1/3 de brique) et tenons présents
        assert!((piece_height_of("Plaque biseautée 3x3") - 1.0 / 3.0).abs() < 1e-6);
        // géométrie : contour pentagonal convexe, 6 tenons sous la diagonale
        assert_eq!(PB_CONTOUR.len(), 5);
        assert_eq!(PB_TENONS.len(), 6);
        for &(lx, ly) in PB_TENONS.iter() {
            assert!(ly > lx - 1.0, "tenon hors pièce : ({lx}, {ly})");
        }
        // aire du contour = 9 - 2 = 7 studs² (coin coupé = triangle 2x2/2)
        let mut aire = 0.0;
        for i in 0..PB_CONTOUR.len() {
            let (x1, y1) = PB_CONTOUR[i];
            let (x2, y2) = PB_CONTOUR[(i + 1) % PB_CONTOUR.len()];
            aire += x1 * y2 - x2 * y1;
        }
        assert!((aire / 2.0 - 7.0).abs() < 1e-6);
    }

    #[test]
    fn test_couleur_transparente() {
        // la couleur « Transparente » existe avec un hex étendu #RRGGBBAA
        assert_eq!(color_hex("Transparente"), "#C9E4EA80");
        assert!(color_alpha("Transparente") > 0.4 && color_alpha("Transparente") < 0.6);
        // les couleurs classiques restent opaques
        assert_eq!(color_alpha("Rouge"), 1.0);
        assert_eq!(color_alpha("Bleu"), 1.0);
        assert_eq!(color_alpha("Inconnue"), 1.0); // repli #999999 sans alpha
        // la palette contient bien l'option
        assert!(LEGO_COLORS.iter().any(|(n, _)| *n == "Transparente"));
        // variantes teintées : même teinte que l'opaque, alpha ≈ 50 %
        for (nom, opaque) in [
            ("Transparente jaune", "Jaune"),
            ("Transparente orange", "Orange"),
            ("Transparente bleu", "Bleu"),
            ("Transparente rouge", "Rouge"),
        ] {
            let h = color_hex(nom);
            assert_eq!(h.len(), 9, "{nom} doit avoir un hex étendu #RRGGBBAA");
            assert!(color_alpha(nom) > 0.4 && color_alpha(nom) < 0.6, "{nom} alpha");
            // teinte identique à la couleur opaque correspondante
            assert_eq!(&h[..7], color_hex(opaque), "{nom} teinte");
            assert!(LEGO_COLORS.iter().any(|(n, _)| *n == nom));
        }
    }

    #[test]
    fn test_plaque_jumper_15573() {
        // variante détectée par le préfixe du nom
        assert!(is_plaque_jumper("Plaque jumper 1x2"));
        assert!(!is_plaque_jumper("Plaque 1x2"));
        assert!(!is_plaque_jumper("Plaque biseautée 3x3"));
        // preset et parsing (taille figée 1x2)
        assert_eq!(piece_dims("Plaque jumper 1x2", 0), (1, 2, Kind::Plate));
        assert_eq!(piece_dims("Plaque jumper 1x2", 90), (2, 1, Kind::Plate));
        assert!(piece_def("Plaque jumper 1x2").is_some());
        assert!(parse_piece_name("Plaque jumper 1x2").is_some());
        assert!(parse_piece_name("Plaque jumper 2x2").is_none());
        assert!(parse_piece_name("Plaque jumper 1x3").is_none());
        // hauteur de plaque et tenon présent (un seul, central creux)
        assert!((piece_height_of("Plaque jumper 1x2") - 1.0 / 3.0).abs() < 1e-6);
        // géométrie : tenon au centre de l'arête commune, trou plus petit
        // que le tenon, rainure centrée dans l'emprise 1x2
        assert_eq!(PJ_TENON, (0.5, 1.0));
        assert!(PJ_TROU_R < 0.3);
        let (x0, y0, x1, y1) = PJ_RAINURE;
        assert!((x0 + x1) / 2.0 - 0.5 < 1e-6 && (y0 + y1) / 2.0 - 1.0 < 1e-6);
        assert!(x0 > 0.0 && y0 > 0.0 && x1 < 1.0 && y1 < 2.0);
        assert!((PJ_RAINURE_PROF - 1.0 / 6.0).abs() < 1e-6);
        // le tenon central tombe dans la rainure vue de dessus (cohérent :
        // la rainure passe sous le tenon)
        assert!(PJ_TENON.0 > x0 && PJ_TENON.0 < x1 && PJ_TENON.1 > y0 && PJ_TENON.1 < y1);
    }

    #[test]
    fn test_plaque_clip_4085b() {
        // variante détectée par le préfixe du nom
        assert!(is_plaque_clip("Plaque clip 1x1"));
        assert!(!is_plaque_clip("Plaque 1x1"));
        assert!(!is_plaque_clip("Plaque jumper 1x2"));
        // preset et parsing (taille figée 1x1)
        assert_eq!(piece_dims("Plaque clip 1x1", 0), (1, 1, Kind::Plate));
        assert_eq!(piece_dims("Plaque clip 1x1", 90), (1, 1, Kind::Plate));
        assert!(piece_def("Plaque clip 1x1").is_some());
        assert!(parse_piece_name("Plaque clip 1x1").is_some());
        assert!(parse_piece_name("Plaque clip 2x2").is_none());
        assert!(parse_piece_name("Plaque clip 1x2").is_none());
        // hauteur de plaque et tenon présent
        assert!((piece_height_of("Plaque clip 1x1") - 1.0 / 3.0).abs() < 1e-6);
        // section du col : un seul intervalle plein de 0,3 à 0,7
        let iv = pc_intervalles(-0.1);
        assert_eq!(iv.len(), 1);
        assert!((iv[0].0 - 0.3).abs() < 1e-4 && (iv[0].1 - 0.7).abs() < 1e-4);
        // section dans la fourche : deux bras séparés par la fente
        let iv = pc_intervalles(-0.6);
        assert_eq!(iv.len(), 2);
        assert!((iv[0].1 - (0.5 - PC_OUVERT_DEMI)).abs() < 1e-4);
        assert!((iv[1].0 - (0.5 + PC_OUVERT_DEMI)).abs() < 1e-4);
        assert!((iv[0].0 - (0.5 - PC_FOURCH_DEMI)).abs() < 1e-4);
        // fond de fente : fermé au-delà de ly=-0,30, diamètre maximal
        // (0,4 stud) au centre du disque (ly=-0,5), ouverture plus
        // étroite (pince ressort) vers l'extrémité
        assert!(pc_demi_fente(-0.29) <= 1e-4);
        assert!((pc_demi_fente(-0.5) - PC_ARC_R).abs() < 1e-4);
        assert!(pc_demi_fente(-0.65) < pc_demi_fente(-0.5));
        assert!((pc_demi_fente(-0.65) - PC_OUVERT_DEMI).abs() < 1e-4);
        // épaules : le col (0,4 de large) s'évase jusqu'à la fourche
        assert!(pc_demi_ext(-0.1) < pc_demi_ext(-0.35));
        assert!((pc_demi_ext(-0.6) - PC_FOURCH_DEMI).abs() < 1e-4);
        // les tranches couvrent tout le débord sans déborder
        let tr = pc_tranches(24);
        assert!(!tr.is_empty());
        for (lx0, ly0, lx1, ly1) in &tr {
            assert!(lx1 > lx0 && ly1 > ly0);
            assert!(*ly0 >= -PC_DEBORD - 1e-4 && *ly1 <= 1e-4);
            assert!(*lx0 >= 0.5 - PC_FOURCH_DEMI - 1e-4);
            assert!(*lx1 <= 0.5 + PC_FOURCH_DEMI + 1e-4);
        }
        // le contour commence et finit sur le bord de la plaque (ly=0)
        let c = pc_contour();
        assert!(c.len() > 20);
        assert!(c[0].1.abs() < 1e-4 && c[c.len() - 1].1.abs() < 1e-4);
        // ... et son point le plus bas est l'extrémité des bras
        let ly_min = c.iter().map(|p| p.1).fold(f32::INFINITY, f32::min);
        assert!((ly_min + PC_DEBORD).abs() < 1e-4);
    }

    #[test]
    fn test_plaque_technic_32001() {
        // variante détectée par le préfixe du nom
        assert!(is_plaque_technic("Plaque Technic 2x6"));
        assert!(!is_plaque_technic("Plaque 2x6"));
        assert!(!is_plaque_technic("Plaque clip 1x1"));
        // preset et parsing (taille figée 2x6)
        assert_eq!(piece_dims("Plaque Technic 2x6", 0), (2, 6, Kind::Plate));
        assert_eq!(piece_dims("Plaque Technic 2x6", 90), (6, 2, Kind::Plate));
        assert!(piece_def("Plaque Technic 2x6").is_some());
        assert!(parse_piece_name("Plaque Technic 2x6").is_some());
        // variantes 2xN : longueur libre, largeur figée à 2
        assert_eq!(piece_dims("Plaque Technic 2x8", 0), (2, 8, Kind::Plate));
        assert_eq!(piece_dims("Plaque Technic 2x4", 0), (2, 4, Kind::Plate));
        assert!(parse_piece_name("Plaque Technic 3x6").is_none());
        assert!(parse_piece_name("Plaque Technic 6x2").is_none());
        // variante lisse combinable : « Plaque Technic lisse 2x6 »
        let d = piece_def("Plaque Technic lisse 2x6").expect("lisse technic");
        assert!(d.smooth && d.kind == Kind::Plate && (d.w, d.h) == (2, 6));
        // hauteur de plaque et tenons présents
        assert!((piece_height_of("Plaque Technic 2x6") - 1.0 / 3.0).abs() < 1e-6);
        // 5 trous aux frontières de colonnes (1..5), rayon 0,3 stud
        let trous = pt_trous(6);
        assert_eq!(trous, vec![1.0, 2.0, 3.0, 4.0, 5.0]);
        assert_eq!(pt_trous(8).len(), 7); // variante 2x8 : 7 trous
        assert!((PT_TROU_R - 0.3).abs() < 1e-6);
        assert!((PT_TUBE_R - 0.4).abs() < 1e-6);
    }

    #[test]
    fn test_support_volet_3581() {
        // preset présent dans le catalogue, catégorie Fenêtres (fusion
        // avec Kind::Window côté interface)
        let preset = PIECES
            .iter()
            .find(|(n, _)| *n == "Support volet 1x1")
            .expect("preset Support volet 1x1 absent");
        assert_eq!(preset.1.kind, Kind::ShutterHolder);
        assert_eq!((preset.1.w, preset.1.h), (1, 1));
        // dimensions et hauteur : empreinte 1x1, 2 briques de haut
        assert_eq!(piece_dims("Support volet 1x1", 0), (1, 1, Kind::ShutterHolder));
        assert_eq!(piece_dims("Support volet 1x1", 90), (1, 1, Kind::ShutterHolder));
        assert_eq!(piece_height_of("Support volet 1x1"), 2.0 * BRICK_HEIGHT);
        // préfixe de catégorie et parsing aller-retour
        assert_eq!(kind_prefix(Kind::ShutterHolder), "Support volet");
        assert_eq!(
            parse_piece_name("Support volet 1x1").map(|d| d.kind),
            Some(Kind::ShutterHolder)
        );
        // règles de catégorie : empreinte verrouillée 1x1 (appliquée dans
        // l'interface, champs Largeur/Longueur grisés à 1)
        let rules = category_rules(Kind::ShutterHolder);
        assert_eq!(rules.lock_width, Some(1));
        assert_eq!(rules.lock_length, Some(1));
    }

    #[test]
    fn test_porte_cadre_panneau() {
        // le cadre + panneau fin tiennent dans l'empreinte 1×4 de la porte
        assert!(DOOR_PANEL_T > 0.0 && DOOR_PANEL_T < 1.0);
        let px0 = (1.0 - DOOR_PANEL_T) / 2.0;
        assert!(px0 > 0.0 && px0 + DOOR_PANEL_T <= 1.0);
        assert!(2.0 * DOOR_POST_W < 4.0); // place pour le panneau entre montants
        assert!(DOOR_LINTEL_H > 0.0 && DOOR_LINTEL_H < 6.0);
        // l'empreinte grille et la hauteur de la porte sont inchangées
        assert_eq!(piece_dims("Porte 1x4", 0), (1, 4, Kind::Door));
        assert_eq!(piece_height_of("Porte 1x4"), 6.0 * BRICK_HEIGHT);
    }

    #[test]
    fn test_cloture_3185() {
        // preset présent dans le catalogue, catégorie Spéciales (fusion
        // avec Kind::Headlight côté interface)
        let preset = PIECES
            .iter()
            .find(|(n, _)| *n == "Clôture 1x4")
            .expect("preset Clôture 1x4 absent");
        assert_eq!(preset.1.kind, Kind::Fence);
        assert_eq!((preset.1.w, preset.1.h), (1, 4));
        // dimensions et hauteur : empreinte 1x4, 2 briques de haut ;
        // rotation 90 → empreinte 4x1
        assert_eq!(piece_dims("Clôture 1x4", 0), (1, 4, Kind::Fence));
        assert_eq!(piece_dims("Clôture 1x4", 90), (4, 1, Kind::Fence));
        assert_eq!(piece_height_of("Clôture 1x4"), 2.0 * BRICK_HEIGHT);
        // préfixe de catégorie et parsing aller-retour
        assert_eq!(kind_prefix(Kind::Fence), "Clôture");
        assert_eq!(
            parse_piece_name("Clôture 1x4").map(|d| d.kind),
            Some(Kind::Fence)
        );
        // règles de catégorie : largeur (épaisseur) verrouillée à 1 tenon,
        // longueur libre (Clôture 1x2, 1x6… possibles)
        let rules = category_rules(Kind::Fence);
        assert_eq!(rules.lock_width, Some(1));
        assert_eq!(rules.lock_length, None);
        // géométrie : lisses + montants + barreaux tiennent dans l'empreinte
        assert!(FENCE_RAIL_H > 0.0 && 2.0 * FENCE_RAIL_H < 2.0);
        assert!(FENCE_POST_W > 0.0 && 2.0 * FENCE_POST_W < 4.0);
        assert!(FENCE_BAR_T > 0.0 && FENCE_BAR_T < 1.0); // centré en épaisseur
        assert!(FENCE_BAR_W > 0.0 && FENCE_BAR_W < 1.0);
    }

    #[test]
    fn test_cloture_hauteur_parametable() {
        // 3633 = clôture 1 brique de haut : preset « Clôture 1x4 h1 »
        let preset = PIECES
            .iter()
            .find(|(n, _)| *n == "Clôture 1x4 h1")
            .expect("preset Clôture 1x4 h1 absent");
        assert_eq!(preset.1.kind, Kind::Fence);
        assert_eq!((preset.1.w, preset.1.h), (1, 4));
        // hauteur lue via le suffixe « h<N> » (défaut clôture = 2 briques)
        assert_eq!(piece_height_of("Clôture 1x4"), 2.0 * BRICK_HEIGHT);
        assert_eq!(piece_height_of("Clôture 1x4 h1"), 1.0 * BRICK_HEIGHT);
        assert_eq!(piece_height_of("Clôture 1x4 h0.5"), 0.5 * BRICK_HEIGHT);
        assert_eq!(piece_height_of("Clôture 1x6 h3"), 3.0 * BRICK_HEIGHT);
        // parsing aller-retour avec suffixe de hauteur
        assert_eq!(
            parse_piece_name("Clôture 1x4 h1").map(|d| (d.w, d.h, d.kind)),
            Some((1, 4, Kind::Fence))
        );
        assert_eq!(piece_dims("Clôture 1x4 h1", 0), (1, 4, Kind::Fence));
        assert_eq!(piece_dims("Clôture 1x4 h1", 90), (4, 1, Kind::Fence));
        // suffixe formaté : omis si hauteur == défaut, présent sinon
        assert_eq!(format_height_suffix(2.0, 2.0), "");
        assert_eq!(format_height_suffix(1.0, 2.0), " h1");
        assert_eq!(format_height_suffix(1.0, 1.0), "");
        assert_eq!(format_height_suffix(0.5, 2.0), " h0.5");
    }

    #[test]
    fn test_plaque_trouee_3176() {
        // preset présent dans le catalogue, catégorie Briques & Plaques
        // (fusion avec Kind::Brick / Kind::Plate côté interface)
        let preset = PIECES
            .iter()
            .find(|(n, _)| *n == "Plaque trouée 2x3")
            .expect("preset Plaque 2x3 trouée absent");
        assert_eq!(preset.1.kind, Kind::PlateHole);
        assert_eq!((preset.1.w, preset.1.h), (2, 3));
        // dimensions et hauteur : empreinte 2x3, 1/3 de brique (plaque) ;
        // rotation 90 → empreinte 3x2
        assert_eq!(piece_dims("Plaque trouée 2x3", 0), (2, 3, Kind::PlateHole));
        assert_eq!(piece_dims("Plaque trouée 2x3", 90), (3, 2, Kind::PlateHole));
        assert_eq!(piece_height_of("Plaque trouée 2x3"), PLATE_HEIGHT);
        // préfixe de catégorie et parsing aller-retour
        assert_eq!(kind_prefix(Kind::PlateHole), "Plaque trouée");
        assert_eq!(
            parse_piece_name("Plaque trouée 2x3").map(|d| d.kind),
            Some(Kind::PlateHole)
        );
        // tailles personnalisées : « Plaque trouée 2x5 »
        assert_eq!(
            parse_piece_name("Plaque trouée 2x5").map(|d| (d.w, d.h, d.kind)),
            Some((2, 5, Kind::PlateHole))
        );
        // règles de catégorie : largeur verrouillée à 2, longueur libre
        let rules = category_rules(Kind::PlateHole);
        assert_eq!(rules.lock_width, Some(2));
        assert_eq!(rules.lock_length, None);
    }

    #[test]
    fn test_treuil_73037() {
        // preset présent dans le catalogue, catégorie Spéciales
        // (fusion avec Kind::Headlight côté interface)
        let preset = PIECES
            .iter()
            .find(|(n, _)| *n == "Treuil 2x4")
            .expect("preset Treuil 2x4 absent");
        assert_eq!(preset.1.kind, Kind::Winch);
        assert_eq!((preset.1.w, preset.1.h), (2, 4));
        // dimensions et hauteur : empreinte 2x4, 2 briques ; rotation 90 → 4x2
        assert_eq!(piece_dims("Treuil 2x4", 0), (2, 4, Kind::Winch));
        assert_eq!(piece_dims("Treuil 2x4", 90), (4, 2, Kind::Winch));
        assert_eq!(piece_height_of("Treuil 2x4"), 2.0 * BRICK_HEIGHT);
        // préfixe de catégorie et parsing aller-retour
        assert_eq!(kind_prefix(Kind::Winch), "Treuil");
        assert_eq!(
            parse_piece_name("Treuil 2x4").map(|d| d.kind),
            Some(Kind::Winch)
        );
        // règles de catégorie : empreinte verrouillée 2x4 (géométrie fixe)
        let rules = category_rules(Kind::Winch);
        assert_eq!(rules.lock_width, Some(2));
        assert_eq!(rules.lock_length, Some(4));
        assert_eq!(apply_category_rules(Kind::Winch, 3, 7), (2, 4));
        // une saisie libre « Treuil 3x7 » est ramenée à 2x4 par piece_def
        let d = piece_def("Treuil 3x7").expect("Treuil 3x7");
        assert_eq!((d.w, d.h, d.kind), (2, 4, Kind::Winch));
        // le treuil porte des tenons sur le dessus (sur les supports)
        assert!(!piece_smooth("Treuil 2x4"));
    }

    #[test]
    fn test_pin_anchor() {
        // barre Technic 1x4 en (2,2) rot 0, couche 1 (z3=3) : empreinte
        // x∈[2,3[, y∈[2,6[ ; trous entre les tenons aux lignes y = 3, 4, 5
        // (axe des trous selon x, à mi-hauteur z = 1,5)
        let mut model = vec![];
        add_piece(&mut model, "Technic Bar 1x4", "Gris", 2, 2, 3, 0, false);
        // pin 1x2 rot 90 (axe selon x, parallèle aux trous) cliqué en (2,3) :
        // axe du pin (bord de l'empreinte) déjà sur la ligne de trou y=4
        let a = pin_anchor(&model, "Pin à friction 1x2", 90, 2, 3, 6).expect("ancrage");
        assert_eq!((a.layer, a.x, a.y), (3, 2, 3));
        // cliqué en (2,5) : axe du pin en y=6, ligne de trou la plus proche
        // y=5 -> décalage d'une case pour centrer l'axe sur le trou
        let a = pin_anchor(&model, "Pin à friction 1x2", 90, 2, 5, 6).expect("ancrage calé");
        assert_eq!((a.layer, a.x, a.y), (3, 2, 4));
        // pin perpendiculaire aux trous (rot 0, axe selon y) : pas d'ancrage
        assert!(pin_anchor(&model, "Pin à friction 1x2", 0, 2, 3, 6).is_none());
        // pas de pièce Technic sous from_layer : pas d'ancrage
        assert!(pin_anchor(&model, "Pin à friction 1x2", 90, 2, 3, 2).is_none());
        // empreinte sans recouvrement : pas d'ancrage
        assert!(pin_anchor(&model, "Pin à friction 1x2", 90, 10, 10, 6).is_none());
        // une brique ordinaire ne déclenche pas l'ancrage
        assert!(pin_anchor(&model, "Brique 1x2", 90, 2, 3, 6).is_none());
        // la barre la plus haute (avec trous parallèles) l'emporte
        add_piece(&mut model, "Technic Bar 1x4", "Noir", 2, 2, 9, 0, false);
        let a = pin_anchor(&model, "Pin à friction 1x2", 90, 2, 3, 12).expect("ancrage haut");
        assert_eq!(a.layer, 9);
        // ... mais pas une barre au-dessus de from_layer
        let a = pin_anchor(&model, "Pin à friction 1x2", 90, 2, 3, 6).expect("ancrage bas");
        assert_eq!(a.layer, 3);
        // barre rot 90 (trous selon y) + pin rot 0 (axe selon y) : parallèle
        let mut model = vec![];
        add_piece(&mut model, "Technic Bar 1x4", "Gris", 2, 2, 0, 90, false);
        // barre rot 90 en (2,2) : empreinte x∈[2,6[, y∈[2,3[ ; trous aux
        // lignes x = 3, 4, 5 (axe selon y)
        let a = pin_anchor(&model, "Pin à friction 1x2", 0, 3, 2, 3).expect("ancrage rot90");
        assert_eq!(a.layer, 0);
        // axe du pin rot 0 : bord local x=0 -> x monde = px ; cliqué en px=3,
        // l'axe est déjà sur la ligne de trou x=3
        assert_eq!((a.x, a.y), (3, 2));
        // cliqué en px=5 : axe en x=5... ligne de trou la plus proche x=5
        let a = pin_anchor(&model, "Pin à friction 1x2", 0, 5, 2, 3).expect("ancrage rot90 bis");
        assert_eq!((a.x, a.y), (5, 2));
        // cliqué en px=2 : axe en x=2, ligne de trou la plus proche x=3
        // -> calage d'une case pour centrer l'axe sur le trou
        let a = pin_anchor(&model, "Pin à friction 1x2", 0, 2, 2, 3).expect("calage rot90");
        assert_eq!((a.x, a.y), (3, 2));
    }
}
