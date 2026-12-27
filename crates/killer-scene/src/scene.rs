//! Scene graph: nodes with transforms, meshes, materials, camera, lights.

use crate::math::{Mat4, Quat, Vec3};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
}

impl Color {
    pub const fn rgb(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b }
    }
    pub fn scaled(self, s: f32) -> Color {
        Color::rgb(self.r * s, self.g * s, self.b * s)
    }
    pub fn to_u8(self) -> [u8; 3] {
        [
            (self.r.clamp(0.0, 1.0) * 255.0) as u8,
            (self.g.clamp(0.0, 1.0) * 255.0) as u8,
            (self.b.clamp(0.0, 1.0) * 255.0) as u8,
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    pub color: Color,
    /// 0 = matte, 1 = shiny highlight.
    pub shininess: f32,
    /// Clearcoat layer strength (glossy fruit skin / sunglasses).
    pub clearcoat: f32,
    /// Soft wrap-lighting amount (subsurface feel for fruit bodies).
    pub subsurface: f32,
    /// Self-illumination added after lighting (magic glow).
    pub emissive: Color,
    // --- Killer 2.0 PBR material engine ---
    pub roughness: f32,
    pub metallic: f32,
    pub specular: f32,
    /// Procedural normal-map strength (pores / micro detail).
    pub normal_strength: f32,
    /// Procedural height/bump amount.
    pub height: f32,
    /// Baked ambient-occlusion amount (contact darkness).
    pub ao: f32,
    /// Per-surface color variation amount (natural fruit skin).
    pub variation: f32,
    pub noise_scale: f32,
    pub seed: f32,
}

impl Material {
    pub fn matte(color: Color) -> Self {
        Self { color, shininess: 0.18, clearcoat: 0.08, subsurface: 0.25, emissive: Color::rgb(0.0, 0.0, 0.0), roughness: 0.72, metallic: 0.0, specular: 0.28, normal_strength: 0.15, height: 0.10, ao: 0.35, variation: 0.10, noise_scale: 6.0, seed: 0.0 }
    }
    pub fn shiny(color: Color) -> Self {
        Self { color, shininess: 0.85, clearcoat: 0.9, subsurface: 0.45, emissive: Color::rgb(0.0, 0.0, 0.0), roughness: 0.30, metallic: 0.0, specular: 0.55, normal_strength: 0.22, height: 0.14, ao: 0.30, variation: 0.16, noise_scale: 7.0, seed: 0.0 }
    }
    pub fn glowing(color: Color, glow: Color) -> Self {
        Self { color, shininess: 0.4, clearcoat: 0.35, subsurface: 0.3, emissive: glow, roughness: 0.45, metallic: 0.0, specular: 0.4, normal_strength: 0.1, height: 0.05, ao: 0.2, variation: 0.08, noise_scale: 5.0, seed: 0.0 }
    }
    /// Killer 2.0 PBR constructor: base_color/roughness/metallic/
    /// specular/subsurface/clearcoat (the owner's material table).
    pub fn pbr(color: Color, roughness: f32, metallic: f32, specular: f32, subsurface: f32, clearcoat: f32) -> Self {
        Self { color, shininess: (1.0 - roughness).clamp(0.05, 1.0), clearcoat, subsurface,
               emissive: Color::rgb(0.0,0.0,0.0), roughness, metallic, specular,
               normal_strength: 0.25, height: 0.15, ao: 0.35, variation: 0.15, noise_scale: 7.0, seed: 0.0 }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mesh {
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    /// UV channel (0..1) for every vertex — procedural texture
    /// sampling (albedo/roughness variation) in the renderer.
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<[u32; 3]>,
}

impl Mesh {
    fn push(&mut self, p: Vec3, n: Vec3, uv: [f32; 2]) -> u32 {
        self.positions.push(p); self.normals.push(n); self.uvs.push(uv);
        self.positions.len() as u32 - 1
    }
    /// Axis-aligned bounds (frustum culling / LOD screen-size).
    pub fn bounds(&self) -> (Vec3, Vec3) {
        let mut lo = Vec3::new(f32::INFINITY, f32::INFINITY, f32::INFINITY);
        let mut hi = Vec3::new(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
        for p in &self.positions {
            lo = Vec3::new(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z));
            hi = Vec3::new(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z));
        }
        if self.positions.is_empty() { (Vec3::ZERO, Vec3::ZERO) } else { (lo, hi) }
    }
    pub fn uv(&self, i: usize) -> [f32; 2] { self.uvs.get(i).copied().unwrap_or([0.5, 0.5]) }

    pub fn sphere(radius: f32, segments: u32, rings: u32) -> Mesh {
        // Single pole vertices + fans (no degenerate pole triangles);
        // duplicated UV seam column so texture sampling never smears.
        let segments = segments.max(3); let rings = rings.max(2);
        let mut mesh = Mesh::default();
        mesh.push(Vec3::new(0.0, radius, 0.0), Vec3::Y, [0.5, 0.0]);
        for ring in 1..rings {
            let phi = ring as f32 / rings as f32 * std::f32::consts::PI;
            for seg in 0..=segments {
                let theta = if seg == segments { 0.0 } else { seg as f32 / segments as f32 * std::f32::consts::TAU };
                let n = Vec3::new(phi.sin() * theta.cos(), phi.cos(), phi.sin() * theta.sin());
                mesh.push(n * radius, n, [seg as f32 / segments as f32, ring as f32 / rings as f32]);
            }
        }
        let bottom = mesh.push(Vec3::new(0.0, -radius, 0.0), Vec3::new(0.0,-1.0,0.0), [0.5, 1.0]);
        let row = |ring: u32, seg: u32| 1 + (ring - 1) * (segments + 1) + seg;
        for seg in 0..segments { mesh.indices.push([0, row(1, seg + 1), row(1, seg)]); }
        for ring in 1..rings - 1 {
            for seg in 0..segments {
                let (a, b) = (row(ring, seg), row(ring + 1, seg));
                let (a1, b1) = (row(ring, seg + 1), row(ring + 1, seg + 1));
                mesh.indices.push([a, b1, b]); mesh.indices.push([a, a1, b1]);
            }
        }
        if rings > 1 { for seg in 0..segments { mesh.indices.push([bottom, row(rings - 1, seg), row(rings - 1, seg + 1)]); } }
        mesh
    }

    pub fn box_mesh(size: Vec3) -> Mesh {
        let h = size * 0.5;
        let faces: [(Vec3, [Vec3; 4]); 6] = [
            (Vec3::new(0.0, 0.0, 1.0), [Vec3::new(-h.x, -h.y, h.z), Vec3::new(h.x, -h.y, h.z), Vec3::new(h.x, h.y, h.z), Vec3::new(-h.x, h.y, h.z)]),
            (Vec3::new(0.0, 0.0, -1.0), [Vec3::new(h.x, -h.y, -h.z), Vec3::new(-h.x, -h.y, -h.z), Vec3::new(-h.x, h.y, -h.z), Vec3::new(h.x, h.y, -h.z)]),
            (Vec3::new(1.0, 0.0, 0.0), [Vec3::new(h.x, -h.y, h.z), Vec3::new(h.x, -h.y, -h.z), Vec3::new(h.x, h.y, -h.z), Vec3::new(h.x, h.y, h.z)]),
            (Vec3::new(-1.0, 0.0, 0.0), [Vec3::new(-h.x, -h.y, -h.z), Vec3::new(-h.x, -h.y, h.z), Vec3::new(-h.x, h.y, h.z), Vec3::new(-h.x, h.y, -h.z)]),
            (Vec3::Y, [Vec3::new(-h.x, h.y, h.z), Vec3::new(h.x, h.y, h.z), Vec3::new(h.x, h.y, -h.z), Vec3::new(-h.x, h.y, -h.z)]),
            (Vec3::new(0.0, -1.0, 0.0), [Vec3::new(-h.x, -h.y, -h.z), Vec3::new(h.x, -h.y, -h.z), Vec3::new(h.x, -h.y, h.z), Vec3::new(-h.x, -h.y, h.z)]),
        ];
        let mut mesh = Mesh::default();
        for (normal, corners) in faces {
            let base = mesh.positions.len() as u32;
            for (c, uv) in corners.iter().zip([[0.0,0.0],[1.0,0.0],[1.0,1.0],[0.0,1.0]]) {
                mesh.push(*c, normal, uv);
            }
            mesh.indices.push([base, base + 1, base + 2]);
            mesh.indices.push([base, base + 2, base + 3]);
        }
        mesh
    }

    pub fn cone(radius: f32, height: f32, segments: u32) -> Mesh {
        let mut mesh = Mesh::default();
        let apex = Vec3::new(0.0, height * 0.5, 0.0);
        for seg in 0..segments {
            let a0 = seg as f32 / segments as f32 * std::f32::consts::TAU;
            let a1 = (seg + 1) as f32 / segments as f32 * std::f32::consts::TAU;
            let p0 = Vec3::new(a0.cos() * radius, -height * 0.5, a0.sin() * radius);
            let p1 = Vec3::new(a1.cos() * radius, -height * 0.5, a1.sin() * radius);
            let slope = radius / height.max(0.001);
            let n0 = Vec3::new(a0.cos(), slope, a0.sin()).normalize();
            let n1 = Vec3::new(a1.cos(), slope, a1.sin()).normalize();
            let (u0, u1) = (seg as f32 / segments as f32, (seg + 1) as f32 / segments as f32);
            let base = mesh.positions.len() as u32;
            mesh.push(p0, n0, [u0, 1.0]); mesh.push(p1, n1, [u1, 1.0]);
            mesh.push(apex, (n0 + n1).normalize(), [(u0 + u1) * 0.5, 0.0]);
            mesh.indices.push([base, base + 1, base + 2]);
            let base = mesh.positions.len() as u32;
            mesh.push(p1, Vec3::new(0.0,-1.0,0.0), [0.5 + 0.5 * a1.cos(), 0.5 + 0.5 * a1.sin()]);
            mesh.push(p0, Vec3::new(0.0,-1.0,0.0), [0.5 + 0.5 * a0.cos(), 0.5 + 0.5 * a0.sin()]);
            mesh.push(Vec3::new(0.0, -height * 0.5, 0.0), Vec3::new(0.0,-1.0,0.0), [0.5, 0.5]);
            mesh.indices.push([base, base + 1, base + 2]);
        }
        mesh
    }

    /// Capsule along Y: cylinder with spherical caps (lathe profile).
    pub fn capsule(radius: f32, length: f32, segments: u32) -> Mesh {
        let half = length * 0.5;
        let mut profile: Vec<(f32, f32)> = Vec::new();
        let cap_steps = 6;
        for i in 0..=cap_steps {
            let a = -std::f32::consts::FRAC_PI_2 + (i as f32 / cap_steps as f32) * std::f32::consts::FRAC_PI_2;
            profile.push((radius * a.cos(), -half + radius * a.sin()));
        }
        for i in 1..=cap_steps {
            let a = (i as f32 / cap_steps as f32) * std::f32::consts::FRAC_PI_2;
            profile.push((radius * a.cos(), half + radius * a.sin()));
        }
        let mut mesh = Mesh::default();
        let rows = profile.len();
        for (ri, (r, y)) in profile.iter().enumerate() {
            for seg in 0..=segments {
                let theta = if seg == segments { 0.0 } else { seg as f32 / segments as f32 * std::f32::consts::TAU };
                let p = Vec3::new(r * theta.cos(), *y, r * theta.sin());
                let axis_y = y.clamp(-half, half);
                let n = (p - Vec3::new(0.0, axis_y, 0.0)).normalize();
                mesh.push(p, if n.length() < 0.5 { Vec3::Y } else { n },
                          [seg as f32 / segments as f32, ri as f32 / (rows - 1) as f32]);
            }
        }
        let stride = segments + 1;
        for row in 0..rows - 1 {
            for seg in 0..segments {
                let a = (row as u32) * stride + seg;
                let (a1, b, b1) = (a + 1, a + stride, a + stride + 1);
                for tri in [[a, b, a1], [b, b1, a1]] {
                    let (p0,p1,p2) = (mesh.positions[tri[0] as usize], mesh.positions[tri[1] as usize], mesh.positions[tri[2] as usize]);
                    if (p1-p0).cross(p2-p0).length() > 1e-8 { mesh.indices.push(tri); }
                }
            }
        }
        mesh
    }

    /// Torus in XZ plane (belts, wristbands, headbands, rings).
    pub fn torus(radius: f32, tube: f32, segments: u32, sides: u32) -> Mesh {
        let mut mesh = Mesh::default();
        for i in 0..=segments {
            let a = if i == segments { 0.0 } else { i as f32 / segments as f32 * std::f32::consts::TAU };
            let center = Vec3::new(a.cos() * radius, 0.0, a.sin() * radius);
            for j in 0..=sides {
                let b = if j == sides { 0.0 } else { j as f32 / sides as f32 * std::f32::consts::TAU };
                let radial = Vec3::new(a.cos(), 0.0, a.sin());
                let n = radial * b.cos() + Vec3::Y * b.sin();
                mesh.push(center + n * tube, n.normalize(),
                          [i as f32 / segments as f32, j as f32 / sides as f32]);
            }
        }
        let stride = sides + 1;
        for i in 0..segments {
            for j in 0..sides {
                let a = i * stride + j;
                let (a1, b, b1) = (a + 1, a + stride, a + stride + 1);
                mesh.indices.push([a, b, a1]);
                mesh.indices.push([b, b1, a1]);
            }
        }
        mesh
    }

    /// Cylinder along Y (towers, staffs, pillars).
    pub fn cylinder(radius: f32, height: f32, segments: u32) -> Mesh {
        let mut mesh = Mesh::default();
        for seg in 0..segments {
            let a0 = seg as f32 / segments as f32 * std::f32::consts::TAU;
            let a1 = (seg + 1) as f32 / segments as f32 * std::f32::consts::TAU;
            let (c0, s0, c1, s1) = (a0.cos(), a0.sin(), a1.cos(), a1.sin());
            let hh = height * 0.5;
            let (u0, u1) = (seg as f32 / segments as f32, (seg + 1) as f32 / segments as f32);
            let base = mesh.positions.len() as u32;
            mesh.push(Vec3::new(c0*radius,-hh,s0*radius), Vec3::new(c0,0.0,s0), [u0,0.0]);
            mesh.push(Vec3::new(c1*radius,-hh,s1*radius), Vec3::new(c1,0.0,s1), [u1,0.0]);
            mesh.push(Vec3::new(c1*radius, hh,s1*radius), Vec3::new(c1,0.0,s1), [u1,1.0]);
            mesh.push(Vec3::new(c0*radius, hh,s0*radius), Vec3::new(c0,0.0,s0), [u0,1.0]);
            mesh.indices.push([base, base + 1, base + 2]);
            mesh.indices.push([base, base + 2, base + 3]);
            let base = mesh.positions.len() as u32;
            mesh.push(Vec3::new(0.0,hh,0.0), Vec3::Y, [0.5,0.5]);
            mesh.push(Vec3::new(c0*radius,hh,s0*radius), Vec3::Y, [0.5+0.5*c0,0.5+0.5*s0]);
            mesh.push(Vec3::new(c1*radius,hh,s1*radius), Vec3::Y, [0.5+0.5*c1,0.5+0.5*s1]);
            mesh.push(Vec3::new(0.0,-hh,0.0), Vec3::new(0.0,-1.0,0.0), [0.5,0.5]);
            mesh.push(Vec3::new(c1*radius,-hh,s1*radius), Vec3::new(0.0,-1.0,0.0), [0.5+0.5*c1,0.5+0.5*s1]);
            mesh.push(Vec3::new(c0*radius,-hh,s0*radius), Vec3::new(0.0,-1.0,0.0), [0.5+0.5*c0,0.5+0.5*s0]);
            mesh.indices.push([base, base + 1, base + 2]);
            mesh.indices.push([base + 3, base + 4, base + 5]);
        }
        mesh
    }

    /// Midpoint subdivision with smoothing (Loop-style approximation):
    /// each triangle -> 4, new vertices projected toward the smooth
    /// surface. UVs interpolate with the same weights.
    pub fn subdivided(&self, levels: u32) -> Mesh {
        let mut mesh = self.clone();
        for _ in 0..levels.min(2) {
            let mut positions = mesh.positions.clone();
            let mut normals = mesh.normals.clone();
            let mut uvs = mesh.uvs.clone();
            if uvs.len() != positions.len() { uvs = vec![[0.5,0.5]; positions.len()]; }
            let mut cache: std::collections::HashMap<(u32,u32),u32> = Default::default();
            let mut indices = Vec::new();
            for tri in &mesh.indices {
                let (a,b,c) = (tri[0],tri[1],tri[2]);
                let mut mid = |a: u32, b: u32| -> u32 {
                    let key = if a < b { (a,b) } else { (b,a) };
                    if let Some(&i) = cache.get(&key) { return i; }
                    let pa = mesh.positions[a as usize]; let pb = mesh.positions[b as usize];
                    let n = (mesh.normals[a as usize] + mesh.normals[b as usize]).normalize();
                    let bulge = (pa - pb).length() * 0.06;
                    positions.push((pa + pb) * 0.5 + n * bulge);
                    normals.push(n);
                    let (ua, ub) = (mesh.uv(a as usize), mesh.uv(b as usize));
                    uvs.push([(ua[0]+ub[0])*0.5, (ua[1]+ub[1])*0.5]);
                    let idx = positions.len() as u32 - 1;
                    cache.insert(key, idx);
                    idx
                };
                let ab = mid(a,b); let bc = mid(b,c); let ca = mid(c,a);
                indices.push([a,ab,ca]); indices.push([ab,b,bc]);
                indices.push([ca,bc,c]); indices.push([ab,bc,ca]);
            }
            mesh = Mesh { positions, normals, uvs, indices };
        }
        mesh
    }

    /// Beveled/rounded box (costume armor, shoes): box inflated
    /// toward a sphere — soft edges, no sharp primitive corners.
    pub fn rounded_box(size: Vec3, bevel: f32) -> Mesh {
        Self::rounded_box_lod(size, bevel, 28, 20)
    }
    pub fn rounded_box_lod(size: Vec3, bevel: f32, segments: u32, rings: u32) -> Mesh {
        let mut mesh = Mesh::sphere(0.5, segments, rings);
        for p in &mut mesh.positions {
            let q = Vec3::new(p.x*2.0, p.y*2.0, p.z*2.0);
            let e = bevel.clamp(0.05, 0.9);
            let shaped = Vec3::new(
                q.x.signum() * q.x.abs().powf(1.0 - e*0.55),
                q.y.signum() * q.y.abs().powf(1.0 - e*0.55),
                q.z.signum() * q.z.abs().powf(1.0 - e*0.55),
            );
            *p = Vec3::new(shaped.x*size.x*0.5, shaped.y*size.y*0.5, shaped.z*size.z*0.5);
        }
        mesh.recompute_smooth_normals();
        for (p, n) in mesh.positions.iter().zip(mesh.normals.iter_mut()) {
            if p.dot(*n) < 0.0 { *n = *n * -1.0; }
        }
        mesh
    }

    /// Weighted smooth vertex normals from face areas.
    pub fn recompute_smooth_normals(&mut self) {
        let mut acc = vec![Vec3::ZERO; self.positions.len()];
        for tri in &self.indices {
            let (a,b,c) = (self.positions[tri[0] as usize], self.positions[tri[1] as usize], self.positions[tri[2] as usize]);
            let n = (b-a).cross(c-a);
            for &i in tri { acc[i as usize] = acc[i as usize] + n; }
        }
        for (i,n) in acc.iter().enumerate() {
            if n.length() > 1e-6 { self.normals[i] = n.normalize(); }
        }
    }

    /// Flat disc in XZ plane (ground / shadow catcher look).
    pub fn disc(radius: f32, segments: u32) -> Mesh {
        let mut mesh = Mesh::default();
        mesh.push(Vec3::ZERO, Vec3::Y, [0.5, 0.5]);
        for seg in 0..=segments {
            let a = if seg == segments { 0.0 } else { seg as f32 / segments as f32 * std::f32::consts::TAU };
            mesh.push(Vec3::new(a.cos() * radius, 0.0, a.sin() * radius), Vec3::Y,
                      [0.5 + 0.5 * a.cos(), 0.5 + 0.5 * a.sin()]);
        }
        for seg in 0..segments {
            mesh.indices.push([0, seg + 2, seg + 1]);
        }
        mesh
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Transform {
    pub position: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Default for Transform {
    fn default() -> Self {
        Self { position: Vec3::ZERO, rotation: Quat::IDENTITY, scale: Vec3::ONE }
    }
}

impl Transform {
    pub fn at(position: Vec3) -> Self {
        Self { position, ..Default::default() }
    }
    pub fn matrix(&self) -> Mat4 {
        Mat4::from_trs(self.position, self.rotation, self.scale)
    }
}

#[derive(Clone, Debug)]
pub struct Node {
    pub name: String,
    pub transform: Transform,
    pub mesh: Option<Mesh>,
    pub material: Option<Material>,
    pub children: Vec<Node>,
    pub visible: bool,
}

impl Node {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            transform: Transform::default(),
            mesh: None,
            material: None,
            children: Vec::new(),
            visible: true,
        }
    }
    pub fn with_mesh(mut self, mesh: Mesh, material: Material) -> Self {
        self.mesh = Some(mesh);
        self.material = Some(material);
        self
    }
    pub fn at(mut self, position: Vec3) -> Self {
        self.transform.position = position;
        self
    }
    pub fn scaled(mut self, scale: Vec3) -> Self {
        self.transform.scale = scale;
        self
    }
    pub fn rotated(mut self, rotation: Quat) -> Self {
        self.transform.rotation = rotation;
        self
    }
    pub fn add(mut self, child: Node) -> Self {
        self.children.push(child);
        self
    }

    pub fn find_mut(&mut self, name: &str) -> Option<&mut Node> {
        if self.name == name {
            return Some(self);
        }
        for child in &mut self.children {
            if let Some(found) = child.find_mut(name) {
                return Some(found);
            }
        }
        None
    }
    pub fn find(&self, name: &str) -> Option<&Node> {
        if self.name == name {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find(name))
    }
    pub fn count_nodes(&self) -> usize {
        1 + self.children.iter().map(|c| c.count_nodes()).sum::<usize>()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub position: Vec3,
    pub target: Vec3,
    pub fov_degrees: f32,
    /// Focal length preset (24/35/50/85mm); fov derives from it.
    pub lens_mm: f32,
    /// DOF focus distance; 0 = track target distance.
    pub focus_distance: f32,
    /// DOF strength 0..1 (0 = everything sharp).
    pub aperture: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            position: Vec3::new(0.0, 2.2, 7.5),
            target: Vec3::new(0.0, 1.6, 0.0),
            fov_degrees: 42.0,
            lens_mm: 35.0,
            focus_distance: 0.0,
            aperture: 0.35,
        }
    }
}

impl Camera {
    /// Orbits around the target; angle in radians, height offset in world units.
    pub fn orbit(&mut self, angle: f32, radius: f32, height: f32) {
        self.position = Vec3::new(
            self.target.x + angle.sin() * radius,
            self.target.y + height,
            self.target.z + angle.cos() * radius,
        );
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Light {
    pub direction: Vec3,
    pub color: Color,
    pub intensity: f32,
    /// Area-light approximation: angular radius of the emitter.
    /// Widens specular highlights + softens shadow sampling.
    pub area_radius: f32,
    /// World position for point/area falloff; None = directional.
    pub position: Option<Vec3>,
}

impl Light {
    pub fn sun() -> Self {
        Self {
            direction: Vec3::new(-0.5, -1.0, -0.35).normalize(),
            color: Color::rgb(1.0, 0.96, 0.88),
            intensity: 1.15,
            area_radius: 0.06,
            position: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Scene {
    pub root: Node,
    pub camera: Camera,
    pub lights: Vec<Light>,
    pub sky_top: Color,
    pub sky_bottom: Color,
    pub ambient: f32,
    /// Studio backdrop: radial gradient center/edge + floor color.
    /// When `studio_backdrop` is true the renderer draws a clean
    /// reference-style gradient studio background instead of sky.
    pub studio_backdrop: bool,
    pub backdrop_center: Color,
    pub backdrop_edge: Color,
    pub floor_color: Color,
    /// Reflection-probe / environment approximation: gradient env
    /// sampled by reflection direction (image-based lighting approx).
    pub env_top: Color,
    pub env_horizon: Color,
    pub env_bottom: Color,
    pub env_intensity: f32,
}

impl Scene {
    pub fn new() -> Self {
        Self {
            root: Node::new("Scene"),
            camera: Camera::default(),
            lights: vec![Light::sun()],
            sky_top: Color::rgb(0.35, 0.65, 1.0),
            sky_bottom: Color::rgb(0.85, 0.95, 1.0),
            ambient: 0.42,
            studio_backdrop: false,
            backdrop_center: Color::rgb(0.62, 0.35, 0.95),
            backdrop_edge: Color::rgb(0.32, 0.08, 0.62),
            floor_color: Color::rgb(0.40, 0.14, 0.72),
            env_top: Color::rgb(0.45, 0.65, 1.0),
            env_horizon: Color::rgb(0.90, 0.95, 1.0),
            env_bottom: Color::rgb(0.30, 0.45, 0.28),
            env_intensity: 0.55,
        }
    }
}

impl Default for Scene {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primitives_have_geometry() {
        for mesh in [
            Mesh::sphere(1.0, 16, 12),
            Mesh::box_mesh(Vec3::ONE),
            Mesh::cone(0.5, 1.0, 12),
            Mesh::capsule(0.3, 1.0, 12),
            Mesh::disc(2.0, 24),
            Mesh::torus(1.0, 0.25, 24, 12),
            Mesh::cylinder(0.5, 2.0, 16),
        ] {
            assert!(!mesh.positions.is_empty());
            assert_eq!(mesh.positions.len(), mesh.normals.len());
            assert_eq!(mesh.positions.len(), mesh.uvs.len());
            assert!(mesh.uvs.iter().all(|uv| uv.iter().all(|v| (0.0..=1.0).contains(v))));
            assert!(mesh.indices.iter().all(|t| t.iter().all(|&i| (i as usize) < mesh.positions.len())));
        }
    }
}
