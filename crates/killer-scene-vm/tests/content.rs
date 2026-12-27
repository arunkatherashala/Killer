//! Built-in sets, bodies, clips and effects must stay what they were when they
//! were Rust code. The digests were recorded before the move to `.killer`
//! files. A deliberate change of content changes its digest here.

use killer_core::framework::CharacterConfig;
use killer_core::math::Vec3;
use killer_core::scene::Color;
use killer_vm::{backdrop_scene, content};

fn fnv1a(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

const GOLDEN: &[(&str, u64)] = &[
    ("set purple", 0xf6893167995aa109),
    ("set green", 0x5dcb823ff3804d68),
    ("set yellow", 0x88f5f1dd39f221da),
    ("set red", 0x49512d7eb56fca07),
    ("set team", 0x0a7ab43e913fa319),
    ("set apple_king", 0x9864b4937832d4af),
    ("set dark_king", 0x6bc6f0992d20ac84),
    ("set dark_castle", 0x2ba795ae50700131),
    ("set magic_forest", 0x90ac766025bdfa37),
    ("watermelon", 0x74f9162bf1f9a944),
    ("body apple gold solar_blade plain", 0xcfef0aaeecde0045),
    ("body apple gold solar_blade paint", 0x7238c6999e56252d),
    ("body dragon horned void_staff plain", 0x508a7dec0bd78816),
    ("body dragon horned void_staff paint", 0x32a13ffcae1e6ae2),
    ("body apple none none plain", 0x06616e3d29a2a471),
    ("body apple none none paint", 0x92b14ff7a5c1fcd7),
    ("body dragon gold none plain", 0x13a09ac5ee450b07),
    ("body dragon gold none paint", 0xd7b17a3183bf0c4f),
    ("clip attack", 0xa6eaea16de18708c),
    ("clip dance", 0x2b2a0bf7916612d2),
    ("clip defend", 0xcfb60e0b96587c1f),
    ("clip fall", 0xa86746d4d128cfbc),
    ("clip flying_kick", 0x91f8d9784dc1ef2c),
    ("clip idle", 0xbbd3f2c08cb80e63),
    ("clip jump", 0x164f7ed3ac342f58),
    ("clip land", 0x062d4ae7936bc35a),
    ("clip run", 0xbd9e5c886762e768),
    ("clip spin", 0xe6153456233d623e),
    ("clip superhero_landing", 0x5f1b13452a19d62b),
    ("clip walk", 0x55ac13bf2a85a9ac),
    ("standard clip attack", 0xd3e684a83970f214),
    ("standard clip defend", 0xdaaa928a5a280d41),
    ("standard clip idle", 0x2c8682375d8e0137),
    ("standard clip jump", 0x30266044d42a8888),
    ("standard clip poster", 0x131462d50f02ee0c),
    ("standard clip run", 0xb21a347287209885),
    ("standard clip walk", 0x53f74eb831deb188),
    ("effect solar_sword", 0x78697c756c7b17ff),
    ("effect solar_sword at 0.02", 0x3f1fe310bb75befb),
    ("effect solar_sword at 0.3", 0xb8635f9186f51f75),
    ("effect solar_sword at 0.8", 0x12f72d61174bd7e4),
    ("effect solar_sword at 1.5", 0xf98a9aadd4e9ef26),
    ("effect void_portal", 0x5035e38edde3d9b4),
    ("effect void_portal at 0.02", 0x0d21d33a91debf21),
    ("effect void_portal at 0.3", 0x19c01441e4b5d880),
    ("effect void_portal at 0.8", 0xa467267c653c69ac),
    ("effect void_portal at 1.5", 0x83f85bae74d7877e),
    ("effect lightning", 0xf526cbabd8e500bb),
    ("effect lightning at 0.02", 0xcf7d38138d9a1351),
    ("effect lightning at 0.3", 0x0611b20d52b023da),
    ("effect lightning at 0.8", 0x32d3329bf8ab2c6a),
    ("effect lightning at 1.5", 0x3b9ddcfe5cbfcba5),
    ("effect energy_shield", 0xdb2efccb4094d592),
    ("effect energy_shield at 0.02", 0x0f7ba9bbdbeda9d9),
    ("effect energy_shield at 0.3", 0x96d555270627a1e2),
    ("effect energy_shield at 0.8", 0xec3a3a686408131a),
    ("effect energy_shield at 1.5", 0x7fe627766bfadfdd),
    ("effect shockwave", 0x0038434ed5d819cc),
    ("effect shockwave at 0.02", 0xe54a278e47a0148a),
    ("effect shockwave at 0.3", 0x2c86e848cbd03d3c),
    ("effect shockwave at 0.8", 0x8162d26d821d8370),
    ("effect shockwave at 1.5", 0x132e3c15609fd8f7),
    ("effect energy_beam", 0x6f6743c776e2ea0c),
    ("effect energy_beam at 0.02", 0x4419568bb9863031),
    ("effect energy_beam at 0.3", 0x197fae825438405f),
    ("effect energy_beam at 0.8", 0xe546e2302d50cad6),
    ("effect energy_beam at 1.5", 0x0c6334f94ea9484b),
];

fn digests() -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let mut add = |name: String, text: String| out.push((name, fnv1a(&text)));
    let sets = ["purple", "green", "yellow", "red", "team", "apple_king", "dark_king", "dark_castle", "magic_forest"];
    for name in sets {
        add(format!("set {name}"), format!("{:?}", backdrop_scene(name)));
    }
    add("watermelon".into(), format!("{:?}", content::watermelon_superhero()));
    let paint = CharacterConfig {
        skin: Color::rgb(0.1, 0.7, 0.33),
        scale_color: Color::rgb(0.9, 0.2, 0.41),
        brow_tilt: 0.37,
        body_width: 1.13,
        ..Default::default()
    };
    for (body, crown, weapon) in [
        ("apple", "gold", "solar_blade"),
        ("dragon", "horned", "void_staff"),
        ("apple", "none", "none"),
        ("dragon", "gold", "none"),
    ] {
        for (look, config) in [("plain", CharacterConfig::default()), ("paint", paint.clone())] {
            let c = CharacterConfig { body: body.into(), crown: crown.into(), weapon: weapon.into(), ..config };
            add(format!("body {body} {crown} {weapon} {look}"), format!("{:?}", content::character(&c).unwrap()));
        }
    }
    let mut library = content::clip_library();
    library.sort_by(|a, b| a.name.cmp(&b.name));
    library.iter().for_each(|c| add(format!("clip {}", c.name), format!("{c:?}")));
    let standard = content::standard_clips().unwrap();
    let mut names: Vec<_> = standard.keys().collect();
    names.sort();
    names.iter().for_each(|n| add(format!("standard clip {n}"), format!("{:?}", standard[*n])));
    for p in ["solar_sword", "void_portal", "lightning", "energy_shield", "shockwave", "energy_beam"] {
        let e = content::emitter(p).unwrap();
        #[rustfmt::skip]
        let numbers = (e.count, [e.speed, e.spread, e.gravity, e.turbulence, e.lifetime, e.size], e.color, e.core_color,
            e.direction);
        add(format!("effect {p}"), format!("{numbers:?}"));
        for t in [0.02, 0.3, 0.8, 1.5] {
            let node = content::effect_node(p, 7, t, Vec3::new(0.3, 1.5, -0.2)).unwrap();
            add(format!("effect {p} at {t}"), format!("{node:?}"));
        }
    }
    out
}

#[test]
fn built_in_content_is_unchanged() {
    let got = digests();
    let line = |(n, d): &(String, u64)| format!("    (\"{n}\", 0x{d:016x}),\n");
    let wrong: String = got.iter().filter(|(n, d)| !GOLDEN.contains(&(n.as_str(), *d))).map(line).collect();
    assert!(wrong.is_empty() && got.len() == GOLDEN.len(), "changed content:\n{wrong}");
}
