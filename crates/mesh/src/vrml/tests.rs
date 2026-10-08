use std::fmt::Write;

use super::*;
use crate::{Bounds, Files, Format, MapSource, Part, parse as parse_any};

fn wrl(text: &str) -> Mesh {
	parse_any(Format::Vrml, text.as_bytes(), Input::Complete, &Files::default()).unwrap()
}

fn partial(text: &str) -> Mesh {
	parse_any(Format::Vrml, text.as_bytes(), Input::Partial, &Files::default()).unwrap()
}

#[track_caller]
fn assert_bounds(mesh: &Mesh, min: [f32; 3], max: [f32; 3], tolerance: f32) {
	let Bounds { min: lo, max: hi } = mesh.bounds().expect("bounds");
	for k in 0..3 {
		assert!(
			(lo[k] - min[k]).abs() <= tolerance && (hi[k] - max[k]).abs() <= tolerance,
			"bounds {lo:?}..{hi:?}, expected {min:?}..{max:?}"
		);
	}
}

#[track_caller]
fn assert_near(a: [f32; 3], b: [f32; 3]) {
	assert!(a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-4), "{a:?} vs {b:?}");
}

#[test]
fn box_under_nested_transforms() {
	let mesh = wrl(
		"#VRML V2.0 utf8\nTransform { translation 10 0 0 children Transform { scale 2 2 2 children \
		 Shape { geometry Box { size 1 2 3 } } } }",
	);
	assert_bounds(&mesh, [9.0, -2.0, -3.0], [11.0, 2.0, 3.0], 1e-5);
	assert_eq!(mesh.stats.faces, 6);
	assert_eq!(mesh.stats.triangles, 12);
	assert_eq!(mesh.stats.skipped, 0);
	// Box faces carry their outward normals.
	assert!(
		mesh
			.normals
			.iter()
			.all(|n| n.iter().filter(|c| c.abs() == 1.0).count() == 1)
	);
}

#[test]
fn curved_primitives_land_in_place() {
	let sphere =
		wrl("Transform { translation 0 5 0 children Shape { geometry Sphere { radius 1 } } }");
	assert_bounds(&sphere, [-1.0, 4.0, -1.0], [1.0, 6.0, 1.0], 1e-5);
	let n = sphere.normals[sphere.indices[40] as usize];
	assert!((Vec3::from(n).length() - 1.0).abs() < 1e-5, "smooth sphere normals");

	let cylinder = wrl(
		"Transform { rotation 0 0 1 1.5707963 children Shape { geometry Cylinder { radius 0.5 \
		 height 4 } } }",
	);
	assert_bounds(&cylinder, [-2.0, -0.5, -0.5], [2.0, 0.5, 0.5], 1e-4);
	// Side (32 quads) + two caps.
	assert_eq!(cylinder.stats.faces, 34);

	// Rotated half a turn around Z about (0, 1, 0): y' = 2 − y.
	let cone = wrl(
		"Transform { center 0 1 0 rotation 0 0 1 3.14159265 children Shape { geometry Cone {} } }",
	);
	assert_bounds(&cone, [-1.0, 1.0, -1.0], [1.0, 3.0, 1.0], 1e-4);

	// Scaling along the scale orientation's X (world Y).
	let scaled = wrl(
		"Transform { scale 2 1 1 scaleOrientation 0 0 1 1.5707963 children Shape { geometry Box {} \
		 } }",
	);
	assert_bounds(&scaled, [-1.0, -2.0, -1.0], [1.0, 2.0, 1.0], 1e-4);
}

#[test]
fn def_use_geometry_and_material() {
	let mesh = wrl(
		"Shape { appearance Appearance { material DEF M Material { diffuseColor 1 0 0 } } geometry \
		 DEF G IndexedFaceSet { coord Coordinate { point [0 0 0, 1 0 0, 0 1 0] } coordIndex [0 1 2 \
		 -1] } }
		 Transform { translation 5 0 0 children Shape { appearance Appearance { material USE M } \
		 geometry USE G } }",
	);
	assert_eq!(mesh.stats.triangles, 2);
	assert_eq!(mesh.positions.len(), 6);
	assert_bounds(&mesh, [0.0; 3], [6.0, 1.0, 0.0], 0.0);
	assert_eq!(mesh.parts, [Part {
		primitive: Primitive::Triangles,
		range:     0..6,
		material:  Some(0),
		mapped:    true,
	}]);
	let [m] = &mesh.materials[..] else {
		panic!("{:?}", mesh.materials)
	};
	assert_eq!(m.name, "M");
	assert!(m.defined && !m.unlit);
	assert_eq!(m.diffuse, Some([1.0, 0.0, 0.0]));
}

#[test]
fn materials_share_looks_and_name_themselves() {
	let shape =
		|mat: &str| format!("Shape {{ appearance Appearance {{ {mat} }} geometry Box {{}} }}\n");
	let text = [
		shape("material Material { shininess 0.5 transparency 0.25 specularColor 1 1 1 }"),
		shape("material Material { diffuseColor 0 0 1 emissiveColor 0 0.5 0 }"),
		shape("material Material { shininess 0.5 transparency 0.25 specularColor 1 1 1 }"),
	]
	.concat();
	let mesh = wrl(&text);
	assert_eq!(mesh.parts.len(), 2);
	let [a, b] = &mesh.materials[..] else {
		panic!("{:?}", mesh.materials)
	};
	assert_eq!(a.name, "vrml0");
	assert_eq!(b.name, "vrml1");
	assert_eq!(a.shininess, Some(64.0));
	assert_eq!(a.opacity, 0.75);
	assert_eq!(a.specular, Some([1.0; 3]));
	assert_eq!(a.diffuse, Some([0.8; 3]), "VRML default diffuse");
	assert_eq!(a.emissive, None);
	assert_eq!(b.emissive, Some([0.0, 0.5, 0.0]));
}

#[test]
fn shape_without_material_is_unlit_white() {
	let mesh =
		wrl("Shape { geometry Box {} } Shape { appearance Appearance {} geometry Sphere {} }");
	let [m] = &mesh.materials[..] else {
		panic!("{:?}", mesh.materials)
	};
	assert!(m.unlit && m.defined);
	assert_eq!(m.diffuse, Some([1.0; 3]));
}

#[test]
fn textures_list_local_urls_and_keep_the_material() {
	let mesh = wrl(
		"Shape { appearance Appearance { material Material { diffuseColor 1 0 0 transparency 0.5 } \
		 texture ImageTexture { url [\"http://x.org/a.png\" \"tex/a b.png\" \"b.jpg\"] repeatT \
		 FALSE } } geometry Box {} }",
	);
	let m = &mesh.materials[0];
	let map = m.diffuse_map.as_ref().expect("map");
	assert_eq!(map.source, MapSource::Files(vec!["tex/a b.png".to_owned(), "b.jpg".to_owned()]));
	assert_eq!(map.wrap, [Wrap::Repeat, Wrap::Clamp]);
	assert_eq!(map.blend, Blend::Vrml);
	assert_eq!(m.diffuse, Some([1.0, 0.0, 0.0]), "the authored diffuse stays for the build");
	assert_eq!(m.opacity, 0.5);
	let uvs = mesh.uvs.as_ref().expect("textured shapes have uvs");
	assert!(
		uvs.iter()
			.all(|uv| uv.iter().all(|c| (0.0..=1.0).contains(c)))
	);
	assert!(wrl("Shape { geometry Box {} }").uvs.is_none());

	// Only remote urls: no texture.
	let remote = wrl(
		"Shape { appearance Appearance { texture ImageTexture { url \"https://x.org/a.png\" repeatS \
		 FALSE } } geometry Box {} }",
	);
	assert!(remote.materials[0].diffuse_map.is_none());
	assert!(remote.uvs.is_none());

	// A Color node still whitens the diffuse under a texture.
	let colored = wrl(
		"Shape { appearance Appearance { material Material { diffuseColor 1 0 0 } texture \
		 ImageTexture { url \"a.png\" repeatS FALSE } } geometry IndexedFaceSet { coord Coordinate \
		 { point [0 0 0, 1 0 0, 0 1 0] } coordIndex [0 1 2] color Color { color [0 1 0] } \
		 colorPerVertex FALSE } }",
	);
	let m = &colored.materials[0];
	assert_eq!(m.diffuse, Some([1.0; 3]));
	assert_eq!(m.diffuse_map.as_ref().map(|map| map.wrap), Some([Wrap::Clamp, Wrap::Repeat]));
}

const QUAD: &str =
	"coord Coordinate { point [0 0 0, 1 0 0, 1 1 0, 0 1 0] } coordIndex [0 1 2 -1 0 2 3 -1]";

#[test]
fn per_face_colors_with_and_without_index() {
	let red = Rgba8::new(255, 0, 0, 255);
	let blue = Rgba8::new(0, 0, 255, 255);
	for (index, first, second) in [("", red, blue), ("colorIndex [1 0]", blue, red)] {
		let mesh = wrl(&format!(
			"Shape {{ geometry IndexedFaceSet {{ {QUAD} colorPerVertex FALSE {index} color Color {{ \
			 color [1 0 0, 0 0 1] }} }} }}"
		));
		let colors = mesh.colors.as_ref().unwrap();
		let face = |f: usize| {
			mesh.indices[f * 3..f * 3 + 3]
				.iter()
				.map(|&i| colors[i as usize])
		};
		assert!(face(0).all(|c| c == first), "{index}");
		assert!(face(1).all(|c| c == second), "{index}");
		assert_eq!(mesh.positions.len(), 6, "shared points split by color");
		let m = &mesh.materials[0];
		assert!(m.unlit);
		assert_eq!(m.diffuse, Some([1.0; 3]));
	}
}

#[test]
fn per_vertex_colors_with_index() {
	let mesh = wrl(
		"Shape { appearance Appearance { material Material { diffuseColor 1 1 0 } } geometry \
		 IndexedFaceSet { coord Coordinate { point [0 0 0, 1 0 0, 0 1 0] } coordIndex [0 1 2 -1] \
		 color Color { color [1 0 0, 0 1 0, 0 0 1] } colorIndex [2 1 0 -1] } }",
	);
	let colors = mesh.colors.as_ref().unwrap();
	let at = |point: [f32; 3]| colors[mesh.positions.iter().position(|p| *p == point).unwrap()];
	assert_eq!(at([0.0; 3]), Rgba8::new(0, 0, 255, 255));
	assert_eq!(at([1.0, 0.0, 0.0]), Rgba8::new(0, 255, 0, 255));
	assert_eq!(at([0.0, 1.0, 0.0]), Rgba8::new(255, 0, 0, 255));
	assert_eq!(mesh.materials[0].diffuse, Some([1.0; 3]), "colors replace the diffuse");
	assert!(!mesh.materials[0].unlit);
}

#[test]
fn crease_angle() {
	let roof = |crease: &str| {
		wrl(&format!(
			"Shape {{ geometry IndexedFaceSet {{ coord Coordinate {{ point [0 0 0, 0 0 1, 1 1 0, -1 \
			 1 0] }} coordIndex [0 1 2 -1 1 0 3 -1] {crease} }} }}"
		))
	};
	let flat = roof("");
	assert!(flat.normals.iter().all(|n| *n == [0.0; 3]));
	assert_eq!(flat.positions.len(), 4);

	let smooth = roof("creaseAngle 3.1416");
	assert_eq!(smooth.positions.len(), 4);
	let ridge = smooth.normals[smooth
		.positions
		.iter()
		.position(|p| *p == [0.0; 3])
		.unwrap()];
	assert_near(ridge, [0.0, 1.0, 0.0]);

	// 90° between the faces: below the crease angle they stay sharp.
	let sharp = roof("creaseAngle 0.5");
	assert_eq!(sharp.positions.len(), 6);
	let r = std::f32::consts::FRAC_1_SQRT_2;
	assert!(
		sharp
			.normals
			.iter()
			.all(|n| (n[0].abs() - r).abs() < 1e-5 && (n[1] - r).abs() < 1e-5)
	);
}

#[test]
fn ccw_and_mirroring_set_the_front() {
	let tri = |ccw: &str, scale: &str| {
		let mesh = wrl(&format!(
			"Transform {{ scale {scale} children Shape {{ geometry IndexedFaceSet {{ coord \
			 Coordinate {{ point [0 0 0, 1 0 0, 0 1 0] }} coordIndex [0 1 2] creaseAngle 4 {ccw} }} \
			 }} }}"
		));
		mesh.normals[0][2]
	};
	assert_eq!(tri("", "1 1 1"), 1.0);
	assert_eq!(tri("ccw FALSE", "1 1 1"), -1.0);
	assert_eq!(tri("", "-1 1 1"), 1.0, "a mirror keeps the front");
}

#[test]
fn given_normals_transform_by_inverse_transpose() {
	let mesh = wrl(
		"Transform { scale 1 4 1 children Shape { geometry IndexedFaceSet { coord Coordinate { \
		 point [0 0 0, 1 0 0, 0 1 0] } coordIndex [0 1 2] normal Normal { vector [1 1 0] } \
		 normalPerVertex FALSE } } }",
	);
	let n = Vec3::from(mesh.normals[0]);
	assert!((n - Vec3::new(4.0, 1.0, 0.0).normalize()).length() < 1e-5, "{n}");
}

#[test]
fn emissive_line_color() {
	let mesh = wrl(
		"Shape { appearance Appearance { material Material { emissiveColor 1 0 0 diffuseColor 0 1 0 \
		 } } geometry IndexedLineSet { coord Coordinate { point [0 0 0, 1 0 0, 1 1 0] } coordIndex \
		 [0 1 2] } }",
	);
	assert_eq!(mesh.stats.lines, 2);
	assert_eq!(mesh.indices, [0, 1, 1, 2]);
	assert_eq!(mesh.parts[0].primitive, Primitive::Lines);
	let m = &mesh.materials[0];
	assert!(m.unlit);
	assert_eq!(m.diffuse, Some([1.0, 0.0, 0.0]));
	assert!(mesh.normals.iter().all(|n| *n == [0.0; 3]));
}

#[test]
fn line_colors_per_polyline_and_point_sets() {
	let mesh = wrl(
		"Shape { geometry IndexedLineSet { coord DEF C Coordinate { point [0 0 0, 1 0 0, 1 1 0] } \
		 coordIndex [0 1 -1 1 2 -1] colorPerVertex FALSE color Color { color [1 0 0, 0 1 0] } } }
		 Shape { geometry PointSet { coord USE C color Color { color [0 0 1] } } }",
	);
	assert_eq!((mesh.stats.lines, mesh.stats.points), (2, 3));
	let colors = mesh.colors.unwrap();
	assert_eq!(colors[mesh.indices[0] as usize], Rgba8::new(255, 0, 0, 255));
	assert_eq!(colors[mesh.indices[2] as usize], Rgba8::new(0, 255, 0, 255));
	let points = &mesh.parts[1];
	assert_eq!(points.primitive, Primitive::Points);
	let first = colors[mesh.indices[points.range.start as usize] as usize];
	assert_eq!(first, Rgba8::new(0, 0, 255, 255));
	let last = colors[mesh.indices[points.range.end as usize - 1] as usize];
	assert_eq!(last, WHITE, "points past the colors are white");
}

#[test]
fn switch_and_lod_select() {
	let mesh = wrl(
		"Switch { whichChoice 1 choice [ Shape { geometry Box { size 1 1 1 } } Shape { geometry Box \
		 { size 4 4 4 } } ] }
		 LOD { level [ Shape { geometry Sphere { radius 3 } } Shape { geometry Box { size 9 9 9 } } ] }
		 Switch { choice Shape { geometry Box { size 20 20 20 } } }
		 Group { children Shape { geometry Box { size 1 1 1 } } }",
	);
	assert_bounds(&mesh, [-3.0; 3], [3.0; 3], 1e-4);
	assert_eq!(mesh.stats.faces, 6 + 32 * 16 + 6);
}

#[test]
fn extrusion_of_a_square_is_a_box() {
	let mesh = wrl("Shape { geometry Extrusion { spine [0 0 0, 0 3 0] } }");
	assert_bounds(&mesh, [-1.0, 0.0, -1.0], [1.0, 3.0, 1.0], 1e-6);
	assert_eq!(mesh.stats.faces, 6);
	assert_eq!(mesh.stats.triangles, 12);
	// Along X (collinear spine): the cross-section plane turns to face X.
	let mesh =
		wrl("Shape { geometry Extrusion { spine [0 0 0, 2 0 0] scale [0.5 0.5] beginCap FALSE } }");
	assert_bounds(&mesh, [0.0, -0.5, -0.5], [2.0, 0.5, 0.5], 1e-6);
	assert_eq!(mesh.stats.faces, 5);
	// A bent spine and a closed one stay finite.
	let bent = wrl(
		"Shape { geometry Extrusion { crossSection [1 0, 0 1, -1 0, 0 -1, 1 0] spine [0 0 0, 0 2 0, \
		 2 2 0, 2 2 2] orientation [0 1 0 0.3] creaseAngle 1 } }",
	);
	assert!(bent.positions.iter().flatten().all(|c| c.is_finite()));
	assert_bounds(&bent, [-1.0, -0.0, -1.0], [3.0, 3.0, 2.0], 1.01);
	// A closed spine still has the caps its flags ask for (VRML97 §6.18.5).
	// (Its radius keeps the inner side faces clear of the axis: faces without
	// area are skipped.)
	let ring = |caps: &str| {
		wrl(&format!(
			"Shape {{ geometry Extrusion {{ spine [5 0 0, 0 0 5, -5 0 0, 0 0 -5, 5 0 0] {caps} }} }}"
		))
		.stats
		.faces
	};
	assert_eq!(ring(""), 18);
	assert_eq!(ring("beginCap FALSE"), 17);
	assert_eq!(ring("endCap FALSE scale [1 1, 2 2, 1 1, 2 2, 3 3]"), 17);
	assert_eq!(ring("beginCap FALSE endCap FALSE"), 16);
}

#[test]
fn elevation_grid() {
	let mesh = wrl(
		"Shape { geometry ElevationGrid { xDimension 3 zDimension 2 xSpacing 2 zSpacing 1 height [0 \
		 1 0, 0 2 0] creaseAngle 4 colorPerVertex FALSE color Color { color [1 0 0, 0 1 0] } } }",
	);
	assert_bounds(&mesh, [0.0; 3], [4.0, 2.0, 1.0], 0.0);
	assert_eq!(mesh.stats.triangles, 4);
	assert!(mesh.normals.iter().all(|n| n[1] > 0.0), "faces up");
	let short = wrl(
		"Shape { geometry ElevationGrid { xDimension 2 zDimension 2 height [0 0 0] } } Shape { \
		 geometry Box {} }",
	);
	assert_eq!(short.stats.skipped, 1, "too few heights");
}

#[test]
fn partial_faces_grow_whole() {
	let prefix = "Shape { geometry IndexedFaceSet { coord Coordinate { point [0 0 0, 1 0 0, 1 1 0, \
	              0 1 0] } coordIndex [0 1 2 -1 0 2 3";
	assert_eq!(partial(prefix).stats.triangles, 1);
	assert_eq!(partial(&format!("{prefix} -1")).stats.triangles, 1, "a cut -1 may still be -10");
	assert_eq!(partial(&format!("{prefix} -1 ")).stats.triangles, 2);
	assert_eq!(partial(&format!("{prefix}]")).stats.triangles, 2, "a closed list ends its face");
	let complete = wrl(prefix);
	assert_eq!(complete.stats.triangles, 2);
	assert_eq!(complete.stats.skipped, 3, "list, IndexedFaceSet, Shape never closed");
}

#[test]
fn partial_primitives_wait_for_their_brace() {
	assert!(partial("Shape { geometry Box { size 1 1 1").is_empty());
	assert_eq!(
		partial("Shape { geometry Box { size 1 1 1 }")
			.stats
			.triangles,
		12
	);
	assert!(
		partial("Transform { translation 1 2 3 children [ Shape { geometry Sphere {").is_empty()
	);
	let mesh = partial(
		"Transform { translation 5 0 0 children [ Shape { geometry Box { } } Shape { geometry Cone {",
	);
	assert_bounds(&mesh, [4.0, -1.0, -1.0], [6.0, 1.0, 1.0], 0.0);
}

#[test]
fn partial_drops_a_cut_number() {
	let mesh = partial("Shape { geometry PointSet { coord Coordinate { point [0 0 0, 1 1 1, 2 2 2");
	assert_eq!(mesh.stats.points, 2);
	assert_bounds(&mesh, [0.0; 3], [1.0; 3], 0.0);
}

#[test]
fn versions_and_headers() {
	let err = parse_any(
		Format::Vrml,
		b"#VRML V1.0 ascii\nSeparator { Cube {} }",
		Input::Complete,
		&Files::default(),
	)
	.unwrap_err();
	assert!(matches!(&err, Error::Unsupported(v) if v == "VRML 1.0"));
	assert_eq!(err.to_string(), "VRML 1.0 is not supported");
	assert!(matches!(
		parse_any(Format::Vrml, b"#VRML V1.0 ascii\n", Input::Partial, &Files::default()),
		Err(Error::Unsupported(_))
	));
	assert_eq!(wrl("Shape { geometry Box {} }").stats.triangles, 12, "no header needed");
	assert!(matches!(
		parse_any(
			Format::Vrml,
			b"#VRML V2.0 utf8\nWorldInfo { title \"x\" }\n",
			Input::Complete,
			&Files::default(),
		),
		Err(Error::Empty)
	));
	assert!(partial("#VRML V2.0 utf8\n").is_empty());
}

#[test]
fn unknown_and_skipped_nodes_are_counted() {
	let mesh = wrl(
		"PROTO P [ field SFFloat x 1 ] { Box {} }
		 Viewpoint { position 0 0 10 } DirectionalLight { }
		 Inline { url \"other.wrl\" }
		 		 P { x 2 y 3 }
		 Shape { geometry Text { string \"hi\" } }
		 Shape { geometry IndexedFaceSet { coord Coordinate { point [0 0 0, 1 0 0, 0 1 0] } coordIndex \
		 [0 1 2 -1 0 1 9 -1 0 1 -1] } }
		 ROUTE T.fraction_changed TO I.set_fraction",
	);
	// P's unknown field y, Text, two bad faces.
	assert_eq!(mesh.stats.skipped, 4);
	assert_eq!(mesh.inlines.len(), 1);
	assert_eq!(mesh.stats.triangles, 1);
}

/// A prototype of a colored sphere placed and sized by its fields.
const BALL: &str = "PROTO Ball [
	field SFVec3f at 0 0 0
	field SFVec3f size 1 1 1
	field SFColor coat 0.4 0.35 0.29
	eventIn SFVec3f set_at
] {
	Transform {
		translation IS at
		scale IS size
		set_translation IS set_at
		children [
			Shape {
				appearance Appearance { material Material { diffuseColor IS coat } }
				geometry Sphere { radius 1 }
			}
		]
	}
	Shape { geometry Box { size 100 100 100 } }
}
";

#[test]
fn proto_instances_take_their_fields() {
	let mesh = wrl(&format!(
		"{BALL}Ball {{ at 10 0 0 size 2 2 2 coat 1 0 0 }}\nBall {{ at 0 -5 0 size 0.5 0.5 0.5 coat \
		 0 0 1 }}"
	));
	assert_eq!(mesh.stats.skipped, 0);
	assert_eq!(mesh.stats.faces, 2 * 32 * 16, "only the first body node draws");
	assert_bounds(&mesh, [-0.5, -5.5, -2.0], [12.0, 2.0, 2.0], 1e-4);
	let [red, blue] = &mesh.materials[..] else {
		panic!("{:?}", mesh.materials)
	};
	assert_eq!(red.diffuse, Some([1.0, 0.0, 0.0]));
	assert_eq!(blue.diffuse, Some([0.0, 0.0, 1.0]));
	let red_part = &mesh.parts[0];
	let first = mesh.positions[mesh.indices[red_part.range.start as usize] as usize];
	assert!(first[0] > 7.0, "the red ball is the one at x = 10");
}

#[test]
fn proto_defaults_apply() {
	let mesh = wrl(&format!("{BALL}Ball {{ }}"));
	assert_bounds(&mesh, [-1.0; 3], [1.0; 3], 1e-4);
	assert_eq!(mesh.materials[0].diffuse, Some([0.4, 0.35, 0.29]));
}

#[test]
fn proto_node_fields() {
	let mesh = wrl(
		"PROTO Pack [ field MFNode kids [] field SFNode look NULL field SFNode shape Box {} ] {
			Transform { translation 5 0 0 children IS kids }
		}
		PROTO Solo [ field SFNode look Appearance { material Material { diffuseColor 0 1 0 } } field \
		 SFNode shape Box { } ] {
			Shape { appearance IS look geometry IS shape }
		}
		Pack { kids [ Solo { } Solo { shape Sphere { radius 3 } } ] }",
	);
	// A box (±1) and a sphere (±3), both moved to x = 5.
	assert_bounds(&mesh, [2.0, -3.0, -3.0], [8.0, 3.0, 3.0], 1e-4);
	assert_eq!(mesh.stats.faces, 6 + 32 * 16);
	let [green] = &mesh.materials[..] else {
		panic!("{:?}", mesh.materials)
	};
	assert_eq!(green.diffuse, Some([0.0, 1.0, 0.0]));
}

#[test]
fn proto_using_a_proto() {
	let mesh = wrl(&format!(
		"{BALL}PROTO Pair [ field SFVec3f gap 4 0 0 field SFColor tint 0 1 0 ] {{
			Group {{ children [ Ball {{ coat IS tint }} Ball {{ at IS gap coat IS tint }} ] }}
		}}
		Pair {{ gap 0 6 0 }}"
	));
	assert_bounds(&mesh, [-1.0; 3], [1.0, 7.0, 1.0], 1e-4);
	let [green] = &mesh.materials[..] else {
		panic!("{:?}", mesh.materials)
	};
	assert_eq!(green.diffuse, Some([0.0, 1.0, 0.0]));
	assert_eq!(mesh.stats.skipped, 0);
}

#[test]
fn proto_defs_are_local_per_instance() {
	let mesh = wrl(
		"PROTO Twin [ field SFColor c 1 1 1 field SFVec3f at 0 0 0 ] {
			Transform { translation IS at children [
				DEF M Shape { appearance Appearance { material Material { diffuseColor IS c } } geometry Box { \
		 } }
				Transform { translation 0 3 0 children USE M }
			] }
		}
		DEF M Shape { geometry Sphere { } }
		Twin { c 1 0 0 }
		Twin { c 0 0 1 at 10 0 0 }
		Transform { translation 0 -10 0 children USE M }",
	);
	// Each Twin: two red/blue boxes; the outer M is still the sphere.
	assert_eq!(mesh.stats.faces, 4 * 6 + 2 * 32 * 16);
	assert_bounds(&mesh, [-1.0, -11.0, -1.0], [11.0, 4.0, 1.0], 1e-4);
	let diffuse: Vec<_> = mesh.materials.iter().map(|m| m.diffuse).collect();
	assert_eq!(diffuse, [Some([1.0; 3]), Some([1.0, 0.0, 0.0]), Some([0.0, 0.0, 1.0])]);
	assert_eq!(mesh.stats.skipped, 0);
}

#[test]
fn externproto_instances_are_skipped() {
	let mesh = wrl(
		"EXTERNPROTO Far [ field SFVec3f at ] [ \"lib.wrl#Far\" \"http://x.org/lib.wrl#Far\" ]
		 Far { at 1 2 3 }
		 Shape { geometry Box { } }",
	);
	assert_eq!(mesh.stats.skipped, 1);
	assert_eq!(mesh.stats.faces, 6);
}

#[test]
fn recursive_protos_stay_bounded() {
	let mesh = wrl(
		"PROTO Tree [ ] { Group { children [ Shape { geometry PointSet { coord Coordinate { point \
		 [0 0 0] } } } Tree { } Tree { } ] } }
		 Tree { }",
	);
	assert!(mesh.stats.points > 0);
	assert!(mesh.stats.skipped > 0);
}

#[test]
fn streamed_instances_wait_for_their_brace() {
	let text = format!("{BALL}Ball {{ at 10 0 0 coat 1 0 0 }}\nBall {{ at 0 5 0 size 2 2 2 }}\n");
	let cut = text.rfind('}').unwrap();
	let mesh = partial(&text[..cut]);
	assert_eq!(mesh.stats.faces, 32 * 16, "only the closed instance");
	assert_bounds(&mesh, [9.0, -1.0, -1.0], [11.0, 1.0, 1.0], 1e-4);
	assert_eq!(partial(&text[..=cut]).stats.faces, 2 * 32 * 16);
	// A declaration still open declares nothing.
	let open = &BALL[..BALL.rfind('}').unwrap()];
	assert!(partial(open).is_empty());
	assert!(partial(&format!("{}Ball {{ }}", &BALL[..40])).is_empty());
}

#[test]
fn viewpoint_under_a_transform() {
	let mesh = wrl(
		"Transform { translation 1 2 3 rotation 0 1 0 1.5707963 children [
			Viewpoint { position 0 0 10 orientation 1 0 0 -0.5 fieldOfView 0.6 }
			Shape { geometry Box { } }
		] }
		Viewpoint { position 9 9 9 }",
	);
	let v = mesh.viewpoint.expect("viewpoint");
	// Turned 90° around Y: +Z goes to +X.
	assert_near(v.position, [11.0, 2.0, 3.0]);
	let pitch = Vec3::new(0.0, -0.5f32.sin(), -0.5f32.cos());
	assert_near(v.direction, [pitch.z, pitch.y, -pitch.x]);
	assert_near(v.up, [-(0.5f32.sin()), 0.5f32.cos(), 0.0]);
	assert_eq!(v.fov, 0.6);

	let defaults = wrl("Viewpoint { } Shape { geometry Box { } }")
		.viewpoint
		.unwrap();
	assert_eq!(defaults.position, [0.0, 0.0, 10.0]);
	assert_eq!(defaults.direction, [0.0, 0.0, -1.0]);
	assert_eq!(defaults.up, [0.0, 1.0, 0.0]);
	assert_eq!(defaults.fov, std::f32::consts::FRAC_PI_4);
	assert!(wrl("Shape { geometry Box { } }").viewpoint.is_none());
	assert!(
		partial("Viewpoint { position 1 2 3 } Shape { geometry Box { } }")
			.viewpoint
			.is_some()
	);
	assert!(
		partial("Shape { geometry Box { } } Viewpoint { position 1 2 3 ")
			.viewpoint
			.is_none()
	);
}

#[test]
fn use_bombs_stay_bounded() {
	let mut text =
		String::from("DEF A0 Shape { geometry PointSet { coord Coordinate { point [0 0 0] } } }\n");
	for i in 1..64 {
		writeln!(text, "DEF A{i} Group {{ children [ USE A{p} USE A{p} ] }}", p = i - 1).unwrap();
	}
	let mesh = wrl(&text);
	assert_eq!(mesh.stats.points, MAX_SHAPES);
	assert_eq!(mesh.stats.skipped, 1);
}

#[test]
fn use_bombs_without_geometry_stay_bounded() {
	for leaf in ["Group { }", "Shape { appearance Appearance { } }", "WorldInfo { }"] {
		let mut text = format!("Shape {{ geometry Box {{ }} }}\nDEF A0 {leaf}\n");
		for i in 1..61 {
			writeln!(text, "DEF A{i} Group {{ children [ USE A{p} USE A{p} ] }}", p = i - 1).unwrap();
		}
		text.push_str("Shape { geometry Sphere { } }\n");
		let mesh = wrl(&text);
		assert_eq!(mesh.stats.triangles, 12, "{leaf}: the box before stays, the walk stopped");
		assert_eq!(mesh.stats.skipped, 1, "{leaf}");
	}
}

/// Triangles of `mesh` as corner positions.
fn triangles(mesh: &Mesh) -> Vec<[Vec3; 3]> {
	mesh
		.indices
		.as_chunks::<3>()
		.0
		.iter()
		.map(|t| t.map(|i| Vec3::from(mesh.positions[i as usize])))
		.collect()
}

/// The area of a triangle.
fn area([a, b, c]: [Vec3; 3]) -> f32 {
	(b - a).cross(c - a).length() * 0.5
}

/// Whether (x, y) is inside the U [0, 3]² without (1, 2) × (1, 3).
fn in_u(x: f32, y: f32) -> bool {
	(0.0..=3.0).contains(&x) && (0.0..=3.0).contains(&y) && !(x > 1.0 && x < 2.0 && y > 1.0)
}

const U: [[f32; 2]; 8] =
	[[0.0, 0.0], [3.0, 0.0], [3.0, 3.0], [2.0, 3.0], [2.0, 1.0], [1.0, 1.0], [1.0, 3.0], [0.0, 3.0]];

#[test]
fn concave_faces_fill_only_their_inside() {
	let points = U.iter().fold(String::new(), |mut s, [x, y]| {
		write!(s, "{x} {y} 0, ").unwrap();
		s
	});
	for reversed in [false, true] {
		for first in 0..U.len() {
			let mut order: Vec<usize> = (0..U.len()).map(|k| (first + k) % U.len()).collect();
			if reversed {
				order.reverse();
			}
			let index = order.iter().fold(String::new(), |mut s, k| {
				write!(s, "{k} ").unwrap();
				s
			});
			let mesh = wrl(&format!(
				"Shape {{ appearance Appearance {{ texture ImageTexture {{ url \"t.png\" }} }} \
				 geometry IndexedFaceSet {{ coord Coordinate {{ point [{points}] }} coordIndex \
				 [{index}] convex FALSE solid FALSE }} }}"
			));
			let tris = triangles(&mesh);
			assert_eq!(tris.len(), 6, "start {first}");
			let total: f32 = tris.iter().map(|&t| area(t)).sum();
			assert!((total - 7.0).abs() < 1e-4, "area {total} from {first}");
			for t in &tris {
				let c = (t[0] + t[1] + t[2]) / 3.0;
				assert!(in_u(c.x, c.y), "{t:?} outside");
				// Wound like the polygon.
				let n = (t[1] - t[0]).cross(t[2] - t[0]).z;
				assert_eq!(n > 0.0, !reversed);
			}
			// Each corner keeps its own texture coordinate (the default mapping).
			let uvs = mesh.uvs.as_ref().unwrap();
			for (p, uv) in mesh.positions.iter().zip(uvs) {
				let expected = Vec2::new(p[0], p[1]) / 3.0;
				assert!(Vec2::from(*uv).distance(expected) < 1e-6, "{uv:?} at {p:?}");
			}
		}
	}
	// A polygon without area is skipped.
	let flat = wrl(
		"Shape { geometry IndexedFaceSet { coord Coordinate { point [0 0 0, 1 0 0, 2 0 0, 0 1 0] } \
		 coordIndex [0 1 2 -1 0 1 3 -1] convex FALSE } }",
	);
	assert_eq!((flat.stats.triangles, flat.stats.skipped), (1, 1));
}

#[test]
fn concave_extrusion_caps() {
	let cross: String = U
		.iter()
		.chain(&U[..1])
		.fold(String::new(), |mut s, [x, y]| {
			write!(s, "{x} {y}, ").unwrap();
			s
		});
	let mesh = wrl(&format!(
		"Shape {{ geometry Extrusion {{ crossSection [{cross}] spine [0 0 0, 0 1 0] endCap FALSE }} \
		 }}"
	));
	let cap: Vec<[Vec3; 3]> = triangles(&mesh)
		.into_iter()
		.filter(|t| t.iter().all(|p| p.y == 0.0))
		.collect();
	let total: f32 = cap.iter().map(|&t| area(t)).sum();
	assert!((total - 7.0).abs() < 1e-4, "cap area {total}");
	for t in &cap {
		let c = (t[0] + t[1] + t[2]) / 3.0;
		assert!(in_u(c.x, c.z), "{t:?} outside");
	}
}

#[test]
fn carriage_return_lines() {
	let mesh = wrl("#VRML V2.0 utf8\rShape { # a box\r geometry Box {} }\r");
	assert_eq!(mesh.stats.triangles, 12);
	assert_eq!(mesh.stats.skipped, 0);
}

#[test]
fn creases_are_decided_before_nonuniform_scale() {
	// The roof's faces meet at 90°: sharp under creaseAngle 0.5 even though
	// the scale flattens them to ≈ 11° in world space.
	let mesh = wrl(
		"Transform { scale 1 0.1 1 children Shape { geometry IndexedFaceSet { coord Coordinate { \
		 point [0 0 0, 0 0 1, 1 1 0, -1 1 0] } coordIndex [0 1 2 -1 1 0 3 -1] creaseAngle 0.5 } } }",
	);
	assert_eq!(mesh.positions.len(), 6);
	// Local face normals (∓1, 1, 0) through the inverse transpose.
	let k = 101f32.sqrt();
	assert!(
		mesh
			.normals
			.iter()
			.all(|n| (n[0].abs() - 1.0 / k).abs() < 1e-5 && (n[1] - 10.0 / k).abs() < 1e-5),
		"{:?}",
		mesh.normals
	);
}

#[test]
fn smoothing_follows_edges() {
	// A fan of many coplanar triangles around one point.
	let n = 20_000;
	let mut points = String::from("0 0 0, ");
	let mut index = String::new();
	for i in 0..=n {
		let (s, c) = (std::f32::consts::TAU * i as f32 / n as f32).sin_cos();
		write!(points, "{c} {s} 0, ").unwrap();
		if i > 0 {
			write!(index, "0 {i} {} -1 ", i + 1).unwrap();
		}
	}
	let fan = wrl(&format!(
		"Shape {{ geometry IndexedFaceSet {{ coord Coordinate {{ point [{points}] }} coordIndex \
		 [{index}] creaseAngle 1 }} }}"
	));
	assert_eq!(fan.stats.triangles, n);
	assert_eq!(fan.positions.len(), n + 2);
	assert!(
		fan.normals
			.iter()
			.all(|v| Vec3::from(*v).distance(Vec3::Z) < 1e-5)
	);

	// Two triangles touching at one point only do not smooth together.
	let touching = wrl(
		"Shape { geometry IndexedFaceSet { coord Coordinate { point [0 0 0, 1 0 0, 0 1 0, 0 -1 0, 0 \
		 0 -1] } coordIndex [0 1 2 -1 0 3 4 -1] creaseAngle 4 } }",
	);
	assert_eq!(touching.positions.len(), 6);
	for t in touching.indices.as_chunks::<3>().0 {
		let n = touching.normals[t[0] as usize];
		assert!(t.iter().all(|&i| touching.normals[i as usize] == n));
		assert!(n == [0.0, 0.0, 1.0] || n == [1.0, 0.0, 0.0], "{n:?}");
	}
}

#[test]
fn closed_extrusions_are_seamless() {
	let ring = |n: usize, r: f32, z: bool| -> String {
		(0..=n)
			.map(|i| {
				let (s, c) = (std::f32::consts::TAU * (i % n) as f32 / n as f32).sin_cos();
				if z {
					format!("{} 0 {}, ", c * r, s * r)
				} else {
					format!("{} {}, ", c * r, s * r)
				}
			})
			.collect()
	};
	let mesh = wrl(&format!(
		"Shape {{ appearance Appearance {{ texture ImageTexture {{ url \"t.png\" }} }} geometry \
		 Extrusion {{ crossSection [{}] spine [{}] creaseAngle 1 beginCap FALSE endCap FALSE }} }}",
		ring(16, 1.0, false),
		ring(8, 5.0, true)
	));
	let uvs = mesh.uvs.as_ref().unwrap();
	let mut by_position: FxHashMap<[u32; 3], Vec<usize>> = FxHashMap::default();
	for (i, p) in mesh.positions.iter().enumerate() {
		by_position.entry(p.map(f32::to_bits)).or_default().push(i);
	}
	let mut seams = 0;
	for ids in by_position.values() {
		let n = Vec3::from(mesh.normals[ids[0]]);
		for &i in ids {
			assert!(Vec3::from(mesh.normals[i]).distance(n) < 1e-4, "a lighting seam");
		}
		seams += usize::from(ids.iter().any(|&i| uvs[i] != uvs[ids[0]]));
	}
	assert!(seams > 0, "the texture seam keeps its own coordinates");
}

#[test]
fn texture_transform_moves_coordinates() {
	// uv' = −C · S · R · C · T · uv with C (0.5, 0.5), a quarter turn, S (2, 1)
	// and T (0.25, 0): (1, 0) → (−1.5, 1.25), (0, 0) → (−1.5, 0.25).
	let transform =
		"TextureTransform { center 0.5 0.5 rotation 1.5707963 scale 2 1 translation 0.25 0 }";
	let has = |mesh: &Mesh, part: usize, uv: [f32; 2]| {
		let range = mesh.parts[part].range.clone();
		let uvs = mesh.uvs.as_ref().unwrap();
		mesh.indices[range.start as usize..range.end as usize]
			.iter()
			.any(|&i| Vec2::from(uvs[i as usize]).distance(Vec2::from(uv)) < 1e-5)
	};
	let mesh = wrl(&format!(
		"PROTO T [ field SFVec2f s 2 1 ] {{ TextureTransform {{ center 0.5 0.5 rotation 1.5707963 \
		 scale IS s translation 0.25 0 }} }}
		 Shape {{ appearance Appearance {{ texture DEF I ImageTexture {{ url \"t.png\" }} \
		 textureTransform DEF X {transform} }} geometry IndexedFaceSet {{ coord Coordinate {{ point \
		 [0 0 0, 1 0 0, 0 1 0] }} coordIndex [0 1 2] texCoord TextureCoordinate {{ point [0 0, 1 0, \
		 0 1] }} }} }}
		 Shape {{ appearance Appearance {{ material Material {{ }} texture USE I textureTransform USE X \
		 }} geometry Box {{ }} }}
		 Shape {{ appearance Appearance {{ material Material {{ diffuseColor 1 0 0 }} texture USE I \
		 textureTransform T {{ }} }} geometry Box {{ }} }}"
	));
	let uvs = mesh.uvs.as_ref().unwrap();
	let at = mesh
		.positions
		.iter()
		.position(|p| *p == [1.0, 0.0, 0.0])
		.unwrap();
	assert!(Vec2::from(uvs[at]).distance(Vec2::new(-1.5, 1.25)) < 1e-5, "{:?}", uvs[at]);
	assert_eq!(mesh.parts.len(), 3);
	assert!(has(&mesh, 1, [-1.5, 0.25]), "through USE on a primitive");
	assert!(has(&mesh, 2, [-1.5, 0.25]), "through PROTO/IS");
	assert!(!has(&mesh, 2, [0.0, 0.0]));
	assert_eq!(mesh.stats.skipped, 0);
}

#[test]
fn default_mapping_bounds_the_used_points() {
	let mesh = wrl(
		"Shape { appearance Appearance { texture ImageTexture { url \"t.png\" } } geometry \
		 IndexedFaceSet { coord Coordinate { point [0 0 0, 2 0 0, 0 1 0, 100 -50 100] } coordIndex \
		 [0 1 2] } }",
	);
	let uvs = mesh.uvs.as_ref().unwrap();
	for (p, uv) in mesh.positions.iter().zip(uvs) {
		assert_eq!(*uv, [p[0] / 2.0, p[1] / 2.0]);
	}
}

/// The embedded image of the texture `texture` and the parse's skip count.
fn pixel_texture(texture: &str) -> (Option<Arc<Pixels>>, usize) {
	let mesh =
		wrl(&format!("Shape {{ appearance Appearance {{ texture {texture} }} geometry Box {{ }} }}"));
	let image = match mesh.materials[0].diffuse_map.as_ref().map(|m| &m.source) {
		Some(MapSource::Pixels(image)) => Some(Arc::clone(image)),
		_ => None,
	};
	(image, mesh.stats.skipped)
}

#[test]
fn pixel_textures() {
	let gray = |v: u8, a: u8| Rgba8::new(v, v, v, a);
	let (image, _) = pixel_texture("PixelTexture { image 2 2 1 0x00 0x40 0x80 0xFF repeatS FALSE }");
	let image = image.expect("intensity");
	assert_eq!((image.width, image.height, image.components), (2, 2, 1));
	// The file's bottom row comes first; the image's top row does.
	assert_eq!(image.rgba, [gray(0x80, 255), gray(0xff, 255), gray(0, 255), gray(0x40, 255)]);

	let (image, _) = pixel_texture("PixelTexture { image 1 1 2 0x807F }");
	assert_eq!(image.unwrap().rgba, [gray(0x80, 0x7f)]);
	let (image, _) = pixel_texture("PixelTexture { image 1 1 3 0xFF8000 }");
	assert_eq!(image.unwrap().rgba, [Rgba8::new(255, 128, 0, 255)]);
	let (image, _) = pixel_texture("PixelTexture { image 2 1 4 0x11223344 4278190335 }");
	let image = image.unwrap();
	assert_eq!(image.components, 4);
	assert_eq!(image.rgba, [Rgba8::new(0x11, 0x22, 0x33, 0x44), Rgba8::new(255, 0, 0, 255)]);

	let mesh = wrl(
		"Shape { appearance Appearance { material Material { diffuseColor 0 1 0 } texture \
		 PixelTexture { image 1 1 3 0xFF0000 repeatT FALSE } } geometry Box { } }",
	);
	let m = &mesh.materials[0];
	let map = m.diffuse_map.as_ref().unwrap();
	assert_eq!((map.wrap, map.blend), ([Wrap::Repeat, Wrap::Clamp], Blend::Vrml));
	assert_eq!(m.diffuse, Some([0.0, 1.0, 0.0]));
	assert!(mesh.uvs.is_some());

	for malformed in ["2 2 3 1 2 3", "1 1 5 0", "1 1 1 256", "1 1 1 0.5", "-1 1 1 0", "1 1"] {
		let (image, skipped) = pixel_texture(&format!("PixelTexture {{ image {malformed} }}"));
		assert!(image.is_none(), "{malformed}");
		assert_eq!(skipped, 1, "{malformed}");
	}
	let (image, skipped) = pixel_texture("PixelTexture { image 0 0 0 }");
	assert!(image.is_none());
	assert_eq!(skipped, 0, "an empty image is no texture");
	// Too many pixels: refused before anything is decoded.
	let (image, skipped) = pixel_texture("PixelTexture { image 100000 100000 1 0 }");
	assert!(image.is_none());
	assert_eq!(skipped, 1);
}

#[test]
fn solid_faces_are_one_sided() {
	let mesh = wrl(
		"Shape { geometry IndexedFaceSet { coord DEF C Coordinate { point [0 0 0, 1 0 0, 0 1 0] } \
		 coordIndex [0 1 2] } }
		 Shape { geometry IndexedFaceSet { coord USE C coordIndex [0 1 2] solid FALSE } }
		 Shape { geometry Sphere { } }
		 Shape { geometry ElevationGrid { xDimension 2 zDimension 2 height [0 0 0 0] solid FALSE } }
		 Shape { geometry Extrusion { solid FALSE } }
		 Shape { geometry IndexedLineSet { coord USE C coordIndex [0 1] } }",
	);
	let sides: Vec<bool> = mesh.materials.iter().map(|m| m.one_sided).collect();
	assert_eq!(sides, [true, false]);
	let material = |primitive| {
		mesh
			.parts
			.iter()
			.filter(|p| p.primitive == primitive)
			.map(|p| p.material)
			.collect::<Vec<_>>()
	};
	assert_eq!(material(Primitive::Triangles), [Some(0), Some(1)]);
	assert_eq!(material(Primitive::Lines), [Some(1)], "lines are never culled");
	assert_eq!(mesh.stats.faces, 1 + 1 + 32 * 16 + 1 + 6);
}

#[test]
fn inlines_are_listed_under_their_transforms() {
	let mesh = wrl(
		"Transform { translation 1 2 3 children [
			Inline { url [\"http://x.org/a.wrl\" \"a.wrl\" \"b/c.wrl\"] \
		 bboxSize 1 1 1 }
			Inline { url \"https://x.org/only.wrl\" }
		] }
		Transform { scale 2 2 2 children Inline { url \"d.wrl\" } }
		Shape { geometry Box { } }",
	);
	assert_eq!(mesh.stats.skipped, 0);
	let [a, d] = &mesh.inlines[..] else {
		panic!("{:?}", mesh.inlines)
	};
	assert_eq!(a.urls, ["a.wrl", "b/c.wrl"]);
	assert!(
		a.transform
			.abs_diff_eq(Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0)), 1e-6)
	);
	assert_eq!(d.urls, ["d.wrl"]);
	assert!(
		d.transform
			.abs_diff_eq(Mat4::from_scale(Vec3::splat(2.0)), 1e-6)
	);

	// A world of inlines only is not empty.
	let only = wrl("#VRML V2.0 utf8\nInline { url \"part.wrl\" }");
	assert!(only.is_empty());
	assert_eq!(only.inlines.len(), 1);
	// Streaming: once its brace arrived.
	assert!(partial("Inline { url \"part.wrl\" ").inlines.is_empty());
	assert_eq!(partial("Inline { url \"part.wrl\" }").inlines.len(), 1);
}

#[test]
fn numbers_beyond_f32_are_rejected_where_they_land() {
	let mesh = wrl(
		"Shape { geometry IndexedFaceSet { coord Coordinate { point [0 0 0, 1 0 0, 0 1 0, 1e100 0 \
		 0] } coordIndex [0 1 2 -1 0 1 3 -1] } }
		 Shape { geometry IndexedLineSet { coord Coordinate { point [0 0 0, 1e100 0 0] } coordIndex [0 \
		 1] } }
		 Shape { geometry PointSet { coord Coordinate { point [0 0 0, 1e100 0 0] } } }",
	);
	assert_eq!(mesh.stats.triangles, 1);
	assert_eq!((mesh.stats.lines, mesh.stats.points), (0, 1));
	assert_eq!(mesh.stats.skipped, 3);
	assert!(mesh.positions.iter().flatten().all(|c| c.is_finite()));
	assert!(matches!(
		parse_any(
			Format::Vrml,
			b"Transform { scale 1e100 1 1 children Shape { geometry Box { } } }",
			Input::Complete,
			&Files::default(),
		),
		Err(Error::Empty)
	));

	// A malformed number drops its field instead of shifting the tuples.
	let mesh = wrl(
		"Shape { geometry PointSet { coord Coordinate { point [0 0 0, 1.2.3 5 5, 2 2 2] } } }
		 Shape { geometry Box { } }",
	);
	assert_eq!((mesh.stats.points, mesh.stats.triangles, mesh.stats.skipped), (0, 12, 1));
}

#[test]
fn many_materials() {
	let n = 3000;
	let shape = |i: usize| {
		format!(
			"Shape {{ appearance Appearance {{ material Material {{ diffuseColor {} 0 0 }} }} \
			 geometry USE G }}\n",
			i as f32 / n as f32
		)
	};
	let mut text = String::from(
		"Shape { geometry DEF G IndexedFaceSet { coord Coordinate { point [0 0 0, 1 0 0, 0 1 0] } \
		 coordIndex [0 1 2] } }\n",
	);
	for i in 0..n {
		text.push_str(&shape(i));
	}
	for i in (0..n).rev() {
		text.push_str(&shape(i));
	}
	let mesh = wrl(&text);
	assert_eq!(mesh.materials.len(), n + 1);
	assert_eq!(mesh.parts.len(), n + 1);
	assert_eq!(mesh.stats.triangles, 2 * n + 1);
	assert!(mesh.parts.iter().skip(1).all(|p| p.range.len() == 6));
}

#[test]
fn x3d_classic_vrml() {
	let text = "#X3D V3.3 utf8\nPROFILE Interchange\nCOMPONENT Rendering:3\nMETA \"title\" \
	            \"x\"\nUNIT angle degree 0.0174532925\nShape { geometry Box { } }\nTriangleSet2D { \
	            }\n";
	let mesh = parse_any(Format::Vrml, text.as_bytes(), Input::Complete, &Files::default()).unwrap();
	assert_eq!(mesh.stats.triangles, 12);
	assert_eq!(mesh.stats.skipped, 1, "the X3D-only node");
	assert_eq!(header(b"#X3D V4.0 utf8\n"), Some(Version::X3d));
}

#[test]
fn oversized_geometry_is_refused_before_it_is_built() {
	let mesh = wrl(
		"Shape { geometry Box { } }
		 Shape { geometry ElevationGrid { xDimension 100000 zDimension 100000 } }
		 Shape { geometry Sphere { } }",
	);
	assert_eq!(mesh.stats.triangles, 12);
	assert_eq!(mesh.stats.skipped, 1);
}
