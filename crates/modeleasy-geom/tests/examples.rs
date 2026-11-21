//! Los ejemplos de `examples/` evalúan bien y sus mallas están limpias.

use modeleasy_core::Document;
use modeleasy_geom::{analyze, evaluate};

#[test]
fn examples_evaluate_clean() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples");
    let mut count = 0;
    for entry in std::fs::read_dir(dir).expect("carpeta examples") {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let doc = Document::load(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let scene = evaluate(&doc).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        for o in &scene.objects {
            let r = analyze(&o.mesh);
            // El jarrón de la silla es abierto a propósito (sin tapa arriba).
            let open_ok = r.boundary_edges == 0 || o.name == "jarron";
            assert!(
                open_ok
                    && r.nonmanifold_edges == 0
                    && r.inconsistent_edges == 0
                    && r.self_intersections == 0,
                "{} / {}: {:?}",
                path.display(),
                o.name,
                r.issues()
            );
        }
        // Los niveles de detalle también quedan cerrados y sin cruces.
        for o in &scene.objects {
            for (k, l) in modeleasy_geom::lod::object_levels(&doc, &scene, o.index)
                .iter()
                .flat_map(|l| l.iter())
                .enumerate()
            {
                let r = analyze(&l.mesh);
                assert!(
                    r.boundary_edges == 0 && r.nonmanifold_edges == 0 && r.inconsistent_edges == 0,
                    "{} / {} LOD{}: {:?}",
                    path.display(),
                    o.name,
                    k + 1,
                    r.issues()
                );
            }
        }
        // Las piezas de colisión son sólidos cerrados.
        for o in &scene.objects {
            for part in modeleasy_geom::collision::object_shapes(&doc, &scene, o.index)
                .iter()
                .flat_map(|s| s.parts.iter())
            {
                let r = analyze(part);
                assert!(
                    r.issues().is_empty(),
                    "{} / {} colisión: {:?}",
                    path.display(),
                    o.name,
                    r.issues()
                );
            }
        }
        count += 1;
    }
    assert!(count >= 3, "solo {count} ejemplos");
}
