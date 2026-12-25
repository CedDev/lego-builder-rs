# 🧱 Lego Builder (Rust)

Application desktop native pour créer des modèles Lego pièce par pièce.
Réécriture en Rust (egui) de l'app Streamlit présente dans `CedDev/helloworld-` :
le placement des pièces y est instantané (plus de rechargement de page à chaque clic).

Design **flat** basé sur la palette du [guide des couleurs BrickLink](https://v2.bricklink.com/en-fr/catalog/color-guide).

## Lancer l'app

```bash
cargo run --release
```

Ou directement le binaire : `target/release/lego-builder-rs`.
(Sur cette machine, lancer avec `env -u LD_LIBRARY_PATH` si la variable est positionnée :
elle casse OpenGL/Mesa.)

## Fonctionnalités

- **Grille 20x20 cliquable** : cliquez pour poser (ou retirer) la pièce sélectionnée,
  avec aperçu au survol (couleur = emplacement valide, rouge = invalide)
- **Tenons aux proportions réelles LEGO** (diagramme de cotes : pas 8 mm, tenon
  ⌀ 4,8 mm, hauteur 1,8 mm) : en 3D ce sont de vrais mini-cylindres avec le logo
  « DUBO » dessiné dessus (quand ils sont assez grands à l'écran) ; en 2D des
  disques pleins de rayon 0,3 stud. Hauteurs déjà proportionnelles : brique = 1,2 × pas,
  plaque = 1/3
- **Zoom molette en vue 3D** : molette de la souris pour zoomer (×0,3 à ×4, centré
  sur la vue), double-clic sur la vue pour réinitialiser le zoom
- **Rotation libre du plateau** (curseur 0–360° dans un encadré coloré + boutons
  90/180/270° + reset) : la vue 2D et la vue 3D pivotent, les clics suivent la rotation,
  et le **cadrage est automatique** — tout le plateau reste visible à tout angle
- **Tailles saisies librement** : en plus des presets, on peut taper les dimensions
  (largeur × profondeur, 1 à 20 studs) avec **aperçu visuel mis à jour en direct**
- **Fond d'écran sombre distinct du plateau** clair (plaque de base)
- **Catégorie fusionnée 🧱 Briques & Plaques** : une seule catégorie avec saisie
  **Largeur × Longueur**, et une **Hauteur figée** par un clic « ▬ Passer en plaque /
  🧱 Passer en brique » (1/3 ou 1 brique)
- **Interface à 3 onglets principaux** :
  - **🎨 Design** (construction) : on ne place que des pièces **du stock** —
    le panneau gauche liste les entrées du stock avec leur quantité
    disponible (auto-sélection de la première disponible) ; la pose décrémente
    la disponibilité, le retrait la restaure ; pose refusée si stock épuisé
  - **🧱 Création** (module de création de briques) : choix de la catégorie,
    tailles (presets + saisie libre avec règles de catégorie), couleur,
    rotation, **visualisation 2D et 3D** de la brique en cours, quantité et
    bouton « ➕ Ajouter au stock »
  - **📦 Stock** (page dédiée à la gestion du stock : ajout, modification des
    quantités +/−, suppression, colonnes Stock / Utilisées / Disponibles)
- **Stock persisté dans une base de données SQLite** (`~/.local/share/lego-builder/stock.db`,
  table `stock` avec clé primaire (type, couleur)) : le stock est chargé au démarrage
  et sauvegardé à chaque modification (ajout, +/−, suppression) — il survit aux
  redémarrages de l'application. Fonctions `load_stock_db` / `save_stock_db` dans
  `lego_builder.rs` (testées par `test_stock_db_roundtrip`)
- **Panneaux latéraux redimensionnables et repliables** : panneau outils à gauche
  et panneau inventaire à droite (📋 Posées / 🧮 Utilisées) — glisser le bord pour
  redimensionner, boutons « ⟨ Outils » / « Inventaire ⟩ » dans la barre du haut
  pour replier/déplier
- **Ronds et plaques rondes en vrais cylindres** : ellipse en vue 2D, cylindre à
  facettes avec ombrage continu en vue 3D — y compris pour les tailles saisies
  librement (Rond 3x3, Plaque ronde 3x2…)
- **23 pièces** : briques, plaques, ronds et plaques rondes, et **Sloped Brick**
  (2x2, 2x3,
  2x4 — géométrie revue d'après le plan « Sloped Bricks » : dessus plat avec tenons,
  rampe à **45°** (2x2) ou **26,565°** (2x3) avec **lèvre avant de 1,6 mm** et
  **surface texturée pointillée** en 2D, 3D et aperçu, côtés en pentagone de profil,
  orientable à 0°/90°), rotation 0°/90°
- **Projection 3D cohérente** (axes orthonormés → **proportions réelles LEGO
  préservées**, brique = 1,2 × le pas) à élévation 45° : les rampes des pentes
  restent visibles à **tous** les angles de rotation du plateau ; l'angle des
  rampes est plafonné à **32°** (SLOPE_MAX_DROP) pour rester visible sous cette
  caméra — la 2x3 garde ses 26,565° du plan, seule la 2x2 passe de 45° à 32°
- **Catégorie ✨ Spéciales** : brique **Phare 1x1** avec trou cylindrique traversant
  les faces avant/arrière (⌀ = 0,4 × largeur, d'après le plan LDU) — rendu en
  ellipse sombre avec effet de profondeur en 3D, cercle central en 2D, sans tenon ;
  tailles libres aussi (Phare 2x2…)
- **Catégorie 🔧 Technic Bar** : barres **Technic Bar 1x2 / 1x3 / 1x4** (largeur
  bloquée à 1 stud 🔒) avec **tenons creux** et **trous cylindriques traversants
  réels** sur les grandes faces (⌀ 0,6 stud), **entre les tenons** : longueur − 1
  trous (1x2 → 1 trou, 1x3 → 2, 1x4 → 3…) — on voit les parois internes du
  cylindre et le décor derrière à travers l'ouverture ; tailles libres aussi
  (Technic Bar 1x6…)
- **Module de règles par catégorie** (`category_rules` dans `lego_builder.rs`) :
  contraintes de saisie et particularités déduites de la catégorie — ex. les
  Technic Bar ont `lock_width = 1` (champ Largeur grisé 🔒 dans l'interface),
  `side_holes` (trous entre les tenons) et `hollow_studs` (tenons creux) ;
  extensible à d'autres catégories
- **14 couleurs Lego** aux codes hex du guide BrickLink, sélection par pastilles
- **Outils regroupés** : la section OUTIL contient ➕ Ajouter, ➖ Retirer et
  🎨 Recolorer (vue 2D uniquement) — clic sur une pièce pour lui appliquer la
  couleur sélectionnée (couche active d'abord, puis les couches fantômes du dessous),
  avec surbrillance de la couleur cible au survol. La palette de couleurs est
  dans cette même section
- **Barre de couches en 2D uniquement** : l'encadré vert « Couche » de la barre du
  haut ne s'affiche qu'en vue 2D (en 3D toutes les couches sont visibles)
- **Empilement automatique** : si la case cliquée est occupée sur la couche active,
  la pièce se pose toute seule sur la première couche libre au-dessus, et la vue
  suit la nouvelle couche
- **Couche du dessous en transparence** en vue 2D : les couches inférieures à la
  couche active sont affichées en fantôme (25 % d'opacité) pour faciliter l'alignement
- **Vue 2D** (plateau pivotable) et **vue 3D isométrique** (pivotable aussi)
- **Export / import** : modèle en JSON (format identique à l'app Python),
  liste de pièces en CSV
- **Inventaire** automatique des pièces utilisées

## Fichiers

- `src/main.rs` — application egui (thème flat BrickLink, rendu 2D/3D avec rotation,
  sélecteur par catégorie + popup, export/import)
- `src/lego_builder.rs` — logique métier (pièces, couleurs, collisions, JSON/CSV)
  avec les tests unitaires (`cargo test`, 22 tests)

## Format du modèle JSON

Compatible avec l'app Python (les modèles s'échangent dans les deux sens) :

```json
{
  "meta": {"name": "mon-modele", "grid": [20, 20]},
  "pieces": [
    {"id": "abc12345", "type": "Brique 2x4", "color": "Rouge", "x": 2, "y": 3, "layer": 0, "rot": 0}
  ]
}
```

## Tests

```bash
cargo test
```

22 tests : les 12 tests de la version Python portés en Rust, un test des pentes,
un test des tailles saisies librement, un test de l'empilement automatique,
un test des ronds et plaques rondes, un test de la brique phare (spéciale),
un test des Technic Bar (trous entre les tenons, largeur bloquée),
un test du module de règles par catégorie, un test de la base de données du stock,
un test de l'inventaire disponible,
et un test de compatibilité qui relit un JSON généré par l'app Python.
