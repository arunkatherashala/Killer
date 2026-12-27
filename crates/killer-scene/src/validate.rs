//! Mesh validation (Killer 2.0 engineering phase).
//! Scientific geometry QA: counts, degenerate faces, non-manifold /
//! boundary edges (after position welding, so UV seams don't false-
//! positive), invalid normals, duplicate vertices, missing UVs.

use std::collections::HashMap;
use crate::scene::{Mesh, Node};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeshReport {
    pub vertices: usize,
    pub faces: usize,
    pub degenerate_faces: usize,
    pub non_manifold_edges: usize,
    pub boundary_edges: usize,
    pub invalid_normals: usize,
    pub duplicate_vertices: usize,
    pub uv_errors: usize,
    pub index_errors: usize,
}
impl MeshReport {
    pub fn errors(&self) -> usize {
        self.degenerate_faces + self.non_manifold_edges + self.invalid_normals + self.index_errors
    }
    pub fn merge(&mut self, o: &MeshReport) {
        self.vertices += o.vertices; self.faces += o.faces;
        self.degenerate_faces += o.degenerate_faces;
        self.non_manifold_edges += o.non_manifold_edges;
        self.boundary_edges += o.boundary_edges;
        self.invalid_normals += o.invalid_normals;
        self.duplicate_vertices += o.duplicate_vertices;
        self.uv_errors += o.uv_errors; self.index_errors += o.index_errors;
    }
}

fn key(p: crate::math::Vec3) -> (i64, i64, i64) {
    ((p.x * 1e5).round() as i64, (p.y * 1e5).round() as i64, (p.z * 1e5).round() as i64)
}

pub fn validate_mesh(mesh: &Mesh) -> MeshReport {
    let mut r = MeshReport { vertices: mesh.positions.len(), faces: mesh.indices.len(), ..Default::default() };
    // Weld by quantized position for topology checks.
    let mut weld: HashMap<(i64,i64,i64), u32> = HashMap::new();
    let mut welded = Vec::with_capacity(mesh.positions.len());
    for p in &mesh.positions {
        let next = weld.len() as u32;
        let id = *weld.entry(key(*p)).or_insert(next);
        if id as usize != welded.len() && mesh.positions.iter().filter(|q| key(**q) == key(*p)).count() > 1 {}
        welded.push(id);
    }
    r.duplicate_vertices = mesh.positions.len() - weld.len();
    // UV channel: missing/short/non-finite/out-of-range counts as error.
    r.uv_errors = mesh.positions.len().abs_diff(mesh.uvs.len())
        + mesh.uvs.iter().filter(|uv| uv.iter().any(|v| !v.is_finite() || *v < -0.001 || *v > 1.001)).count();
    for (i, n) in mesh.normals.iter().enumerate() {
        let _ = i;
        if !n.x.is_finite() || !n.y.is_finite() || !n.z.is_finite() || (n.length() - 1.0).abs() > 0.05 {
            r.invalid_normals += 1;
        }
    }
    if mesh.normals.len() != mesh.positions.len() {
        r.invalid_normals += mesh.positions.len().abs_diff(mesh.normals.len());
    }
    let mut edges: HashMap<(u32, u32), usize> = HashMap::new();
    for tri in &mesh.indices {
        if tri.iter().any(|&i| i as usize >= mesh.positions.len()) { r.index_errors += 1; continue; }
        let (a, b, c) = (mesh.positions[tri[0] as usize], mesh.positions[tri[1] as usize], mesh.positions[tri[2] as usize]);
        if (b - a).cross(c - a).length() < 1e-10 { r.degenerate_faces += 1; }
        let w = [welded[tri[0] as usize], welded[tri[1] as usize], welded[tri[2] as usize]];
        for e in [(w[0], w[1]), (w[1], w[2]), (w[2], w[0])] {
            if e.0 == e.1 { continue; }
            *edges.entry(if e.0 < e.1 { e } else { (e.1, e.0) }).or_insert(0) += 1;
        }
    }
    for &count in edges.values() {
        if count == 1 { r.boundary_edges += 1; }
        else if count > 2 { r.non_manifold_edges += 1; }
    }
    r
}

pub fn validate_scene(root: &Node) -> MeshReport {
    let mut total = MeshReport::default();
    fn walk(node: &Node, total: &mut MeshReport) {
        if let Some(mesh) = &node.mesh { total.merge(&validate_mesh(mesh)); }
        for c in &node.children { walk(c, total); }
    }
    walk(root, &mut total);
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::Vec3;
    #[test]
    fn primitives_have_no_degenerate_or_nonmanifold() {
        for mesh in [Mesh::sphere(1.0, 24, 16), Mesh::capsule(0.3, 1.0, 16),
                     Mesh::torus(1.0, 0.25, 24, 12), Mesh::box_mesh(Vec3::ONE),
                     Mesh::cylinder(0.5, 2.0, 16), Mesh::cone(0.5, 1.0, 16)] {
            let r = validate_mesh(&mesh);
            assert_eq!(r.degenerate_faces, 0, "{r:?}");
            assert_eq!(r.non_manifold_edges, 0, "{r:?}");
            assert_eq!(r.invalid_normals, 0, "{r:?}");
            assert_eq!(r.uv_errors, 0, "{r:?}");
        }
    }
    #[test]
    fn closed_primitives_have_no_boundary_edges() {
        for mesh in [Mesh::sphere(0.35,28,21), Mesh::capsule(0.2,0.6,22),
            Mesh::torus(0.24,0.05,28,14), Mesh::box_mesh(Vec3::ONE),
            Mesh::cylinder(0.5,2.0,16), Mesh::cone(0.5,1.0,16),
            Mesh::rounded_box(Vec3::ONE,0.55)] {
            assert_eq!(validate_mesh(&mesh).boundary_edges, 0);
        }
        // Open disc: boundary is exactly its rim.
        assert_eq!(validate_mesh(&Mesh::disc(2.0, 24)).boundary_edges, 24);
    }
    #[test]
    fn detects_broken_mesh() {
        let mut m = Mesh::box_mesh(Vec3::ONE);
        m.indices.push([0, 0, 1]); // degenerate
        m.normals[0] = Vec3::ZERO; // invalid
        let r = validate_mesh(&m);
        assert!(r.degenerate_faces >= 1 && r.invalid_normals >= 1);
    }
}
