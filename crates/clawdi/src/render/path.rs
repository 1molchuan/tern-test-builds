//! The SVG subset the pose data uses: `M/L/H/V/Z` paths (absolute and
//! relative) and `translate/scale/rotate` transforms, plus the affine
//! helpers the dynamic transforms are written with.
//!
//! Composition follows Core Graphics: `a.post_concat(b)` is Swift's
//! `a.concatenating(b)` (apply `a`, then `b`), and `t.pre_translate(x, y)` is
//! `t.translatedBy(x:y:)` (translate in `t`'s local space).

use stencil_ui::gfx;
use tiny_skia::{Path, PathBuilder, PathSegment, Transform};

/// Why a path's `d` attribute could not be parsed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
	/// A command outside `M/L/H/V/Z` (curves, arcs).
	#[error("unsupported SVG path command `{0}`")]
	UnsupportedCommand(char),
	/// Numbers before any command, a missing coordinate, or stray characters.
	#[error("malformed SVG path data")]
	Malformed,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Token {
	Command(char),
	Number(f32),
}

/// Parses `d` into a path. `Ok(None)` when the data draws nothing (empty, or
/// a lone move).
pub fn parse_path(d: &str) -> Result<Option<Path>, PathError> {
	let tokens = tokenize(d)?;
	let mut builder = PathBuilder::new();
	let mut index = 0;
	let mut current = (0.0f32, 0.0f32);
	let mut start = (0.0f32, 0.0f32);
	let mut command: Option<char> = None;
	let has_number = |index: usize| matches!(tokens.get(index), Some(Token::Number(_)));
	let next_number = |index: &mut usize| match tokens.get(*index) {
		Some(Token::Number(n)) => {
			*index += 1;
			Ok(*n)
		},
		_ => Err(PathError::Malformed),
	};
	while index < tokens.len() {
		if let Token::Command(c) = tokens[index] {
			command = Some(c);
			index += 1;
		}
		let raw = command.ok_or(PathError::Malformed)?;
		let relative = raw.is_ascii_lowercase();
		match raw.to_ascii_uppercase() {
			'M' => {
				let x = next_number(&mut index)?;
				let y = next_number(&mut index)?;
				current = if relative {
					(current.0 + x, current.1 + y)
				} else {
					(x, y)
				};
				builder.move_to(current.0, current.1);
				start = current;
				command = Some(if relative { 'l' } else { 'L' });
			},
			'L' => {
				while has_number(index) {
					let x = next_number(&mut index)?;
					let y = next_number(&mut index)?;
					current = if relative {
						(current.0 + x, current.1 + y)
					} else {
						(x, y)
					};
					builder.line_to(current.0, current.1);
				}
			},
			'H' => {
				while has_number(index) {
					let x = next_number(&mut index)?;
					current.0 = if relative { current.0 + x } else { x };
					builder.line_to(current.0, current.1);
				}
			},
			'V' => {
				while has_number(index) {
					let y = next_number(&mut index)?;
					current.1 = if relative { current.1 + y } else { y };
					builder.line_to(current.0, current.1);
				}
			},
			'Z' => {
				// Numbers straight after a close have no command to feed.
				if has_number(index) {
					return Err(PathError::Malformed);
				}
				builder.close();
				current = start;
			},
			_ => return Err(PathError::UnsupportedCommand(raw)),
		}
	}
	Ok(builder.finish())
}

fn tokenize(d: &str) -> Result<Vec<Token>, PathError> {
	let bytes = d.as_bytes();
	let mut tokens = Vec::new();
	let mut i = 0;
	let digits = |mut j: usize| {
		while j < bytes.len() && bytes[j].is_ascii_digit() {
			j += 1;
		}
		j
	};
	while i < bytes.len() {
		let ch = bytes[i];
		if ch.is_ascii_whitespace() || ch == b',' {
			i += 1;
			continue;
		}
		if ch.is_ascii_alphabetic() {
			tokens.push(Token::Command(char::from(ch)));
			i += 1;
			continue;
		}
		let mut j = i;
		if bytes[j] == b'-' || bytes[j] == b'+' {
			j += 1;
		}
		j = digits(j);
		if j < bytes.len() && bytes[j] == b'.' {
			j = digits(j + 1);
		}
		if j < bytes.len() && (bytes[j] == b'e' || bytes[j] == b'E') {
			j += 1;
			if j < bytes.len() && (bytes[j] == b'-' || bytes[j] == b'+') {
				j += 1;
			}
			j = digits(j);
		}
		if j == i {
			return Err(PathError::Malformed);
		}
		if let Ok(value) = d[i..j].parse::<f32>() {
			tokens.push(Token::Number(value));
		}
		i = j;
	}
	Ok(tokens)
}

/// Parses an SVG `transform` attribute (`translate`, `scale` and `rotate`
/// operations, applied left to right); identity when absent or empty.
pub fn parse_transform(raw: Option<&str>) -> Transform {
	let Some(raw) = raw.filter(|raw| !raw.is_empty()) else {
		return Transform::identity();
	};
	let mut transform = Transform::identity();
	let mut rest = raw;
	while !rest.is_empty() {
		let found = ["translate(", "scale(", "rotate("]
			.iter()
			.filter_map(|op| rest.find(op).map(|at| (at, *op)))
			.min_by_key(|(at, _)| *at);
		let Some((at, op)) = found else { break };
		let args_start = at + op.len();
		let Some(close) = rest[args_start..].find(')') else {
			break;
		};
		let nums = numbers(&rest[args_start..args_start + close]);
		let arg = |i: usize| nums.get(i).copied();
		transform = match op {
			"translate(" => transform.pre_translate(arg(0).unwrap_or(0.0), arg(1).unwrap_or(0.0)),
			"scale(" => {
				let sx = arg(0).unwrap_or(1.0);
				transform.pre_scale(sx, arg(1).unwrap_or(sx))
			},
			_ => {
				let angle = arg(0).unwrap_or(0.0);
				match (arg(1), arg(2)) {
					(Some(cx), Some(cy)) => transform
						.pre_translate(cx, cy)
						.pre_rotate(angle)
						.pre_translate(-cx, -cy),
					_ => transform.pre_rotate(angle),
				}
			},
		};
		rest = &rest[args_start + close + 1..];
	}
	transform
}

/// The numbers in a space/comma separated list, skipping anything that does
/// not parse.
pub fn numbers(raw: &str) -> Vec<f32> {
	raw.split([' ', ','])
		.filter_map(|n| n.parse::<f32>().ok())
		.collect()
}

/// A translation.
pub fn translate(x: f64, y: f64) -> Transform {
	Transform::from_translate(x as f32, y as f32)
}

/// Rotation by `degrees` (clockwise in y-down space) about `(px, py)`.
pub fn rotate_about(degrees: f64, px: f64, py: f64) -> Transform {
	Transform::from_rotate_at(degrees as f32, px as f32, py as f32)
}

/// Scale by `(sx, sy)` about `(px, py)`, with an extra `ty` shift in the
/// scaled space (Swift's `about(_:scaleX:y:translateY:)`).
pub fn about(px: f64, py: f64, sx: f64, sy: f64, ty: f64) -> Transform {
	Transform::from_translate(px as f32, py as f32)
		.pre_scale(sx as f32, sy as f32)
		.pre_translate(0.0, ty as f32)
		.pre_translate(-px as f32, -py as f32)
}

/// Appends `path`'s contours to `builder`: pose geometry is parsed, transformed
/// and hit-tested as tiny-skia paths, then handed to the renderer.
pub(crate) fn push(builder: &mut gfx::PathBuilder, path: &Path) {
	for segment in path.segments() {
		match segment {
			PathSegment::MoveTo(p) => builder.move_to(p.x, p.y),
			PathSegment::LineTo(p) => builder.line_to(p.x, p.y),
			PathSegment::QuadTo(a, p) => builder.quad_to(a.x, a.y, p.x, p.y),
			PathSegment::CubicTo(a, b, p) => builder.cubic_to(a.x, a.y, b.x, b.y, p.x, p.y),
			PathSegment::Close => builder.close(),
		}
	}
}

/// `path` retained for the renderer (built once at load, not per frame).
pub(crate) fn retain(path: &Path) -> Option<gfx::Path> {
	let mut builder = gfx::PathBuilder::with_capacity(path.len(), path.points().len());
	push(&mut builder, path);
	builder.finish()
}

/// Point-in-fill test with the nonzero winding rule; open contours count as
/// closed.
pub fn winding_contains(path: &Path, x: f32, y: f32) -> bool {
	let mut winding = 0i32;
	let mut start = None::<(f32, f32)>;
	let mut last = (0.0f32, 0.0f32);
	let edge = |a: (f32, f32), b: (f32, f32), winding: &mut i32| {
		if a.1 <= y {
			if b.1 > y && cross(a, b, (x, y)) > 0.0 {
				*winding += 1;
			}
		} else if b.1 <= y && cross(a, b, (x, y)) < 0.0 {
			*winding -= 1;
		}
	};
	for segment in path.segments() {
		match segment {
			PathSegment::MoveTo(p) => {
				if let Some(s) = start {
					edge(last, s, &mut winding);
				}
				start = Some((p.x, p.y));
				last = (p.x, p.y);
			},
			PathSegment::LineTo(p) => {
				edge(last, (p.x, p.y), &mut winding);
				last = (p.x, p.y);
			},
			PathSegment::Close => {
				if let Some(s) = start {
					edge(last, s, &mut winding);
					last = s;
				}
				start = None;
			},
			PathSegment::QuadTo(_, p) | PathSegment::CubicTo(_, _, p) => {
				edge(last, (p.x, p.y), &mut winding);
				last = (p.x, p.y);
			},
		}
	}
	if let Some(s) = start {
		edge(last, s, &mut winding);
	}
	winding != 0
}

fn cross(a: (f32, f32), b: (f32, f32), p: (f32, f32)) -> f32 {
	(b.0 - a.0) * (p.1 - a.1) - (p.0 - a.0) * (b.1 - a.1)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_absolute_and_relative_commands() {
		let path = parse_path("M1 1h2v2H1z m4 0 l1 0 0 1Z").unwrap().unwrap();
		let bounds = path.bounds();
		assert_eq!(
			(bounds.left(), bounds.top(), bounds.right(), bounds.bottom()),
			(1.0, 1.0, 6.0, 3.0)
		);
		assert!(parse_path("").unwrap().is_none());
	}

	#[test]
	fn rejects_curves_and_garbage() {
		assert_eq!(parse_path("M0 0C1 1 2 2 3 3").unwrap_err(), PathError::UnsupportedCommand('C'));
		assert_eq!(parse_path("1 2").unwrap_err(), PathError::Malformed);
		assert_eq!(parse_path("M0").unwrap_err(), PathError::Malformed);
	}

	#[test]
	fn transform_ops_compose_left_to_right() {
		let t = parse_transform(Some("translate(14 34) scale(1.18 0.74) translate(-14 -34)"));
		let mut p = [tiny_skia::Point::from_xy(14.0, 34.0), tiny_skia::Point::from_xy(24.0, 44.0)];
		t.map_points(&mut p);
		assert_eq!((p[0].x, p[0].y), (14.0, 34.0));
		assert!((p[1].x - 25.8).abs() < 1e-4 && (p[1].y - 41.4).abs() < 1e-4);
		let r = parse_transform(Some("rotate(90 1 1)"));
		let mut q = [tiny_skia::Point::from_xy(2.0, 1.0)];
		r.map_points(&mut q);
		assert!((q[0].x - 1.0).abs() < 1e-5 && (q[0].y - 2.0).abs() < 1e-5);
		assert!(parse_transform(None).is_identity());
	}

	#[test]
	fn winding_test_matches_fill() {
		let path = parse_path("M0 0H4V4H0Z").unwrap().unwrap();
		assert!(winding_contains(&path, 2.0, 2.0));
		assert!(!winding_contains(&path, 5.0, 2.0));
	}
}
