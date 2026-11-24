//! Mallas poligonales y las operaciones que las construyen.
//!
//! La malla es una lista de vértices y de caras (polígonos de 3 o más vértices,
//! en sentido antihorario visto desde fuera). Las adyacencias se calculan cuando
//! una operación las necesita: es más simple que una estructura half-edge y
//! admite mallas abiertas o no-manifold sin romperse, que es lo que suele
//! aparecer mientras se modela.

// En geometría indexar varios arrays con el mismo índice es lo natural.
#![allow(clippy::needless_range_loop)]

pub mod analysis;
pub mod anim;
pub mod attrs;
pub mod bake;
pub mod brush;
pub mod bevel;
pub mod boolean;
pub mod bvh;
pub mod cache;
pub mod collision;
pub mod constraints;
pub mod curves;
pub mod engine;
pub mod environment;
pub mod eval;
pub mod field;
pub mod hull;
pub mod ik;
pub mod import;
pub mod lod;
pub mod mesh;
pub mod ops;
pub mod plugin;
pub mod primitives;
pub mod report;
pub mod scatter;
pub mod select;
pub mod shape;
pub mod simplify;
pub mod skin;
pub mod subdivide;
pub mod surface;
pub mod texture;
pub mod triangulate;
pub mod trimesh;
pub mod unwrap;
pub mod uv;

pub use analysis::{analyze, MeshReport};
pub use eval::{evaluate, evaluate_object, evaluate_reusing, EvaluatedObject, EvaluatedScene};
pub use mesh::{Face, Mesh, Shading};
pub use trimesh::TriMesh;
