//! Collects the SVG text subtree and resolves its paints around the shared
//! layout.

use std::{mem, ops::Range, sync::Arc};

use stencil_color::Rgba;
use stencil_css::{Keyword as K, Property as P, Value};
use stencil_math::{Affine2, Rect};
use stencil_path::{FillRule, PathBuilder};

use super::{
	self as eval, Attr, DecorationLines, Draw, Element, ElementRef, Evaluator, GroupKind, Host,
	ResolvedFill, ResolvedStroke, Sink, Style, StyleColor, TextSource, TextStep,
	walk::{Environment, style_units},
};
use crate::{
	text::{
		self, CharPosition, DecorationPaint, Shaper, TextDecoration, TextInput, TextLength,
		TextPathInput, TextPathOffset, TextSpanInput, TextWritingMode,
	},
	units::{Axis, UnitsContext, parse_length, parse_length_list, parse_number, parse_number_list},
};

/// The `white-space` presentation hint of an SVG `xml:space` attribute.
/// Apply this below the element's authored CSS declarations.
pub fn xml_space(value: &str) -> Option<&'static str> {
	match value {
		"default" => Some("normal"),
		"preserve" => Some("pre"),
		_ => None,
	}
}

impl<'doc, H: Host> Evaluator<'doc, H> {
	pub(super) fn text<S: Sink<H>>(
		&self,
		draw: &mut Draw<'_, '_, '_, H, S>,
		out: &mut S::Content,
		node: H::Node,
		style: H::Computed<'doc>,
		env: Environment<'_, S::Paint>,
		transform: Affine2,
	) {
		let Some(shaping) = draw.shaping.as_deref_mut() else {
			return;
		};
		self.host.begin_text(node);
		let vertical = eval::writing_mode(&style) != eval::WritingMode::HorizontalTb;
		let mut content = TextContent::new(vertical);
		let mut decoration = Decoration::default();
		if let Some(parent) = self.host.parent(node) {
			let style = self.definition_style_with(parent, env.units, |units, style| {
				decoration.apply(style, 0);
				style_units(units, style)
			});
			decoration.apply(&style, 0);
		}
		decoration.apply(&style, 0);
		content.styles.push(RunStyle {
			node,
			units: env.units,
			path: None,
			opacity: 1.0,
			baseline_shift: baseline_shift(&style, shaping),
			decoration,
			style,
		});
		self.text_children(node, 0, env.depth, env.instance, &mut content, shaping);
		let TextContent { text, mut runs, positions, styles, lengths, .. } = content;
		let root = &styles[0].style;
		let mut input = TextInput::<S::Paint> {
			rendering_mode: eval::text_rendering(root),
			writing_mode: if vertical {
				TextWritingMode::Vertical
			} else {
				TextWritingMode::Horizontal
			},
			direction: eval::direction(root),
			full_text: text,
			positions,
			lengths,
			spans: runs
				.iter_mut()
				.map(|(range, index)| styles[*index].span(mem::take(range)))
				.collect(),
			id: String::new(),
		};
		let Some(layout) = text::position_text(
			&input,
			draw.shaping.as_deref_mut().expect("a shaping backend"),
			env.absolute,
			draw.sink.text_clusters(),
		) else {
			return;
		};
		let bbox = layout.bounding_box();
		let sources: Vec<_> = input
			.spans
			.iter_mut()
			.zip(runs)
			.map(|(span, (_, index))| {
				let data = &styles[index];
				let view = Environment { units: data.units, ..env };
				self.text_paint(draw, span, &data.style, bbox, view);
				if !env.clip_only {
					for (paint, source) in span
						.decoration
						.paints
						.iter_mut()
						.zip(data.decoration.sources)
					{
						let Some(source) = source else { continue };
						if source.owner == index && source.color.is_none() {
							continue;
						}
						let owner = &styles[source.owner];
						let owner_env = Environment { units: owner.units, ..env };
						let rule = eval::fill_rule(&owner.style, P::FillRule);
						let fill = if let Some(color) = source.color {
							Some(ResolvedFill {
								paint: draw.sink.solid(color),
								opacity: color.alpha(),
								rule,
							})
						} else {
							self.resolve_fill(draw, &owner.style, bbox, rule, owner_env)
						};
						let stroke = self.text_stroke(draw, &owner.style, bbox, owner_env);
						*paint = Some(DecorationPaint { fill, stroke });
					}
				}
				TextSource {
					node:           data.node,
					pointer_events: eval::pointer_events(&data.style),
				}
			})
			.collect();
		let mut body = S::Content::default();
		let step = TextStep {
			placement: env.placement(Affine2::IDENTITY),
			rendering: input.rendering_mode,
			clip_only: env.clip_only,
			input:     &input,
			layout:    &layout,
			sources:   &sources,
		};
		draw.sink.text(
			self.host,
			&mut body,
			node,
			&step,
			draw.shaping.as_deref_mut().expect("a shaping backend"),
		);
		if draw.sink.has_content(&body) {
			self.finish_group(
				draw,
				out,
				node,
				root,
				GroupKind::Leaf,
				env,
				transform,
				body,
				Some(bbox),
				None,
			);
		}
	}

	fn text_children(
		&self,
		node: H::Node,
		index: usize,
		depth: usize,
		instance: bool,
		content: &mut TextContent<H::Node, H::Computed<'doc>>,
		shaping: &mut (impl Shaper + ?Sized),
	) {
		let run = &content.styles[index];
		let units = run.units;
		let on_path = run.path.is_some();
		let preserve = eval::preserves_spaces(&run.style);
		let element = self.element(node);
		let kind = self.host.kind(node);
		let positions = PositionList::new(element, units, kind == Element::TextPath);
		if positions.starts_chunk(content.vertical, on_path) {
			content.start_chunk();
		}
		let has_positions = !positions.is_empty();
		if has_positions {
			let start = content.positions.len() + usize::from(content.pending.is_some());
			content.lists.push((start, positions));
		}
		let start = content.text.len() + usize::from(content.pending.is_some());
		if kind == Element::Tref {
			if let Some(target) = self.href(node) {
				self.referenced_characters(target, index, preserve, on_path, depth + 1, content);
			}
			if has_positions {
				content.lists.pop();
			}
			return;
		}
		for child in self.host.children(node) {
			if self.exhausted.get() {
				break;
			}
			let kind = self.host.kind(child);
			if kind == Element::Characters {
				if let Some(value) = self.host.characters(child) {
					content.push(value, index, preserve, on_path);
				}
				continue;
			}
			if !matches!(kind, Element::Tspan | Element::A | Element::TextPath | Element::Tref)
				|| (kind == Element::TextPath && on_path)
				|| !self.conditions(child)
				|| !self.visit(depth + 1)
			{
				continue;
			}
			let parent = &content.styles[index];
			let style = self.style(child, &parent.style, &units, instance);
			if !eval::display(&style) {
				continue;
			}
			let child_units = style_units(units, &style);
			let new_path = kind == Element::TextPath;
			let path = if new_path {
				let Some(path) = self.text_path(child, &child_units) else {
					continue;
				};
				Some(Arc::new(path))
			} else {
				parent.path.clone()
			};
			let child_index = content.styles.len();
			let mut decoration = parent.decoration;
			decoration.apply(&style, child_index);
			let run = RunStyle {
				node: child,
				units: child_units,
				path,
				opacity: parent.opacity * eval::opacity(&style, P::Opacity),
				baseline_shift: parent.baseline_shift + baseline_shift(&style, shaping),
				decoration,
				style,
			};
			if new_path {
				content.start_chunk();
			}
			content.styles.push(run);
			self.text_children(child, child_index, depth + 1, instance, content, shaping);
			if new_path {
				content.start_chunk();
			}
		}
		if has_positions {
			content.lists.pop();
		}
		if start < content.text.len()
			&& let Some(length) = element.attr(Attr::TextLength)
			&& let Some(length) =
				parse_length(&length, if content.vertical { Axis::Y } else { Axis::X }, &units)
			&& length >= 0.0
			&& length.is_finite()
		{
			content.lengths.push(TextLength {
				range: start..content.text.len(),
				length,
				scale_ink: element.attr(Attr::LengthAdjust).as_deref().map(str::trim)
					== Some("spacingAndGlyphs"),
			});
		}
	}

	// Copy the referenced SVG subtree's literal character data. Do not
	// evaluate any elements there, including its own `tref` references.
	fn referenced_characters(
		&self,
		node: H::Node,
		run: usize,
		preserve: bool,
		on_path: bool,
		depth: usize,
		content: &mut TextContent<H::Node, H::Computed<'doc>>,
	) {
		if !self.visit(depth) {
			return;
		}
		match self.host.kind(node) {
			Element::Characters => {
				if let Some(value) = self.host.characters(node) {
					content.push(value, run, preserve, on_path);
				}
			},
			Element::Title
			| Element::Desc
			| Element::Metadata
			| Element::NonElement
			| Element::Tref
			| Element::Foreign
			| Element::Other
			| Element::UnknownFilterPrimitive => {},
			_ => {
				for child in self.host.children(node) {
					if self.exhausted.get() {
						break;
					}
					self.referenced_characters(child, run, preserve, on_path, depth + 1, content);
				}
			},
		}
	}

	fn text_path(&self, node: H::Node, units: &UnitsContext) -> Option<TextPathInput> {
		let element = self.element(node);
		let inline_path = element.attr(Attr::Path).and_then(|data| {
			let mut path = PathBuilder::default();
			path.parse(&data);
			path.finish()
		});
		let (path, path_length) = if let Some(path) = inline_path {
			(path, None)
		} else {
			let target = self.href(node)?;
			let style = self.definition_style_with(target, *units, style_units);
			let path = self.outline(target, &style, *units)?;
			let transform = self.transform(target, &style);
			let length = self
				.element(target)
				.attr(Attr::PathLength)
				.and_then(|length| parse_number(&length))
				.filter(|length| length.is_finite() && *length > 0.0);
			(path.transformed(&transform)?, length)
		};
		let start_offset = element
			.attr(Attr::StartOffset)
			.and_then(|offset| {
				let offset = offset.trim();
				if let Some(percent) = offset.strip_suffix('%') {
					parse_number(percent).map(TextPathOffset::Percent)
				} else {
					parse_length(offset, Axis::Other, units).map(TextPathOffset::Length)
				}
			})
			.unwrap_or(TextPathOffset::Length(0.0));
		Some(TextPathInput {
			path,
			start_offset,
			path_length,
			reverse: element.attr(Attr::Side).as_deref().map(str::trim) == Some("right"),
			stretch: element.attr(Attr::Method).as_deref().map(str::trim) == Some("stretch"),
		})
	}

	fn text_paint<S: Sink<H>>(
		&self,
		draw: &mut Draw<'_, '_, '_, H, S>,
		span: &mut TextSpanInput<S::Paint>,
		style: &impl Style,
		bbox: Rect,
		env: Environment<'_, S::Paint>,
	) {
		if env.clip_only {
			span.fill = Some(ResolvedFill {
				paint:   draw.sink.solid(StyleColor::Concrete(Rgba::BLACK)),
				opacity: 1.0,
				// Glyph outlines are wound for the non-zero rule; `clip-rule` must
				// not punch holes where glyphs or spans overlap.
				rule:    FillRule::NonZero,
			});
			return;
		}
		span.fill = self.resolve_fill(draw, style, bbox, eval::fill_rule(style, P::FillRule), env);
		span.stroke = self.text_stroke(draw, style, bbox, env);
	}

	fn text_stroke<S: Sink<H>>(
		&self,
		draw: &mut Draw<'_, '_, '_, H, S>,
		style: &impl Style,
		bbox: Rect,
		env: Environment<'_, S::Paint>,
	) -> Option<ResolvedStroke<S::Paint>> {
		let width = eval::stroke_width(style);
		if width <= 0.0 {
			return None;
		}
		self
			.resolve_paint(draw, eval::paint(style, P::Stroke), bbox, env)
			.map(|(paint, alpha)| ResolvedStroke {
				paint,
				opacity: eval::opacity(style, P::StrokeOpacity) * alpha,
				viewport_space: eval::non_scaling_stroke(style),
				style: eval::stroke_pen(style, width, || 1.0),
			})
	}
}

fn baseline_shift(style: &impl Style, shaping: &mut (impl Shaper + ?Sized)) -> f32 {
	let size = style.font_size();
	match style.get(P::BaselineShift) {
		Value::Keyword(keyword @ (K::Sub | K::Super)) => {
			let metrics = shaping.metrics(None, &eval::font(style), size);
			if *keyword == K::Sub {
				-metrics.subscript_offset.unwrap_or(size * 0.2)
			} else {
				metrics.superscript_offset.unwrap_or(size * 0.4)
			}
		},
		Value::Length(_) => eval::baseline_shift(style, eval::line_height(style).unwrap_or(size)),
		_ => 0.0,
	}
}

struct RunStyle<N, C> {
	node:           N,
	style:          C,
	units:          UnitsContext,
	path:           Option<Arc<TextPathInput>>,
	opacity:        f32,
	decoration:     Decoration,
	baseline_shift: f32,
}

impl<N, C: Style> RunStyle<N, C> {
	fn span<Server>(&self, range: Range<usize>) -> TextSpanInput<Server> {
		let style = &self.style;
		let [underline, overline, line_through] =
			self.decoration.sources.map(|source| source.is_some());
		TextSpanInput {
			range,
			font: eval::font(style),
			font_size: style.font_size(),
			letter_spacing: eval::spacing(style, P::LetterSpacing),
			word_spacing: eval::spacing(style, P::WordSpacing),
			visible: eval::visible(style),
			fill: None,
			stroke: None,
			paint_order: eval::paint_order(eval::paint_sequence(style)),
			opacity: self.opacity,
			text_anchor: eval::text_anchor(style),
			dominant_baseline: eval::dominant_baseline(style),
			alignment_baseline: eval::alignment_baseline(style),
			baseline_shift: self.baseline_shift,
			decoration: TextDecoration {
				underline,
				overline,
				line_through,
				..TextDecoration::default()
			},
			text_path: self.path.clone(),
			small_caps: eval::small_caps(style),
		}
	}
}

#[derive(Clone, Copy)]
struct DecorationSource {
	owner: usize,
	color: Option<StyleColor>,
}

#[derive(Clone, Copy, Default)]
struct Decoration {
	sources: [Option<DecorationSource>; 3],
}

impl Decoration {
	fn apply(&mut self, style: &impl Style, owner: usize) {
		let DecorationLines { underline, overline, line_through } = eval::decoration_lines(style);
		if underline || overline || line_through {
			let color = eval::color(style, P::TextDecorationColor);
			for (source, enabled) in self
				.sources
				.iter_mut()
				.zip([underline, overline, line_through])
			{
				if enabled {
					*source = Some(DecorationSource { owner, color });
				}
			}
		}
	}
}

struct TextContent<N, C> {
	text:           String,
	positions:      Vec<CharPosition>,
	runs:           Vec<(Range<usize>, usize)>,
	styles:         Vec<RunStyle<N, C>>,
	lengths:        Vec<TextLength>,
	lists:          Vec<(usize, PositionList)>,
	pending:        Option<(CharPosition, usize)>,
	at_chunk_start: bool,
	vertical:       bool,
}

impl<N, C> TextContent<N, C> {
	const fn new(vertical: bool) -> Self {
		Self {
			text: String::new(),
			positions: Vec::new(),
			runs: Vec::new(),
			styles: Vec::new(),
			lengths: Vec::new(),
			lists: Vec::new(),
			pending: None,
			at_chunk_start: true,
			vertical,
		}
	}

	const fn start_chunk(&mut self) {
		self.pending = None;
		self.at_chunk_start = true;
	}

	fn position(&self, on_path: bool) -> CharPosition {
		let index = self.positions.len();
		let mut pos = CharPosition::default();
		for (start, list) in &self.lists {
			let Some(i) = index.checked_sub(*start) else {
				continue;
			};
			pos.x = list.x.get(i).copied().or(pos.x);
			pos.y = list.y.get(i).copied().or(pos.y);
			pos.dx = list.dx.get(i).copied().unwrap_or(pos.dx);
			pos.dy = list.dy.get(i).copied().unwrap_or(pos.dy);
			pos.rotate = list
				.rotate
				.get(i)
				.or_else(|| list.rotate.last())
				.copied()
				.or(pos.rotate);
		}
		if on_path {
			// The inline absolute coordinate seeks along the path; ignore the
			// other one.
			if self.vertical {
				pos.x = None;
			} else {
				pos.y = None;
			}
		}
		pos
	}

	fn push(&mut self, value: &str, run: usize, preserve: bool, on_path: bool) {
		for ch in value.chars() {
			let ch = match ch {
				'\r' | '\n' if !preserve => continue,
				'\t' | '\r' | '\n' => ' ',
				ch => ch,
			};
			if ch == ' ' && !preserve {
				if !self.at_chunk_start && !self.text.ends_with(' ') && self.pending.is_none() {
					self.pending = Some((self.position(on_path), run));
				}
				continue;
			}
			if let Some((pos, owner)) = self.pending.take() {
				self.push_char(' ', pos, owner);
			}
			self.push_char(ch, self.position(on_path), run);
		}
	}

	fn push_char(&mut self, ch: char, position: CharPosition, run: usize) {
		let start = self.text.len();
		self.text.push(ch);
		self.positions.push(position);
		self.at_chunk_start = false;
		if let Some((range, previous)) = self.runs.last_mut()
			&& *previous == run
		{
			range.end = self.text.len();
		} else {
			self.runs.push((start..self.text.len(), run));
		}
	}
}

struct PositionList {
	x:      Vec<f32>,
	y:      Vec<f32>,
	dx:     Vec<f32>,
	dy:     Vec<f32>,
	rotate: Vec<f32>,
}

impl PositionList {
	fn new<H: Host>(node: ElementRef<'_, H>, units: UnitsContext, text_path: bool) -> Self {
		let lengths = |name, axis| {
			node
				.attr(name)
				.map_or_else(Vec::new, |value| parse_length_list(&value, axis, &units))
		};
		Self {
			x:      if text_path {
				Vec::new()
			} else {
				lengths(Attr::X, Axis::X)
			},
			y:      if text_path {
				Vec::new()
			} else {
				lengths(Attr::Y, Axis::Y)
			},
			dx:     if text_path {
				Vec::new()
			} else {
				lengths(Attr::Dx, Axis::X)
			},
			dy:     if text_path {
				Vec::new()
			} else {
				lengths(Attr::Dy, Axis::Y)
			},
			rotate: if text_path {
				Vec::new()
			} else {
				node
					.attr(Attr::Rotate)
					.map_or_else(Vec::new, |value| parse_number_list(&value))
			},
		}
	}

	const fn starts_chunk(&self, vertical: bool, on_path: bool) -> bool {
		(!self.x.is_empty() && (!on_path || !vertical))
			|| (!self.y.is_empty() && (!on_path || vertical))
	}

	const fn is_empty(&self) -> bool {
		self.x.is_empty()
			&& self.y.is_empty()
			&& self.dx.is_empty()
			&& self.dy.is_empty()
			&& self.rotate.is_empty()
	}
}
