//! DB4S's settings files (Preferences › Export/Import Settings).
//!
//! Qt INI
//! files of every DB4S group, of which the keys a [`SqliteSettings`] field
//! stands for are read and written here (the rest — toolbar styles,
//! language, window geometry, proxy, syntax colors — Tern has no use for).
//! The Databases preferences page offers both.

use std::collections::HashMap;

use super::{CellColors, FileType, IdentQuotes, KeywordCase, Location, SqliteSettings, Wrap};

/// The first line DB4S requires of a settings file
/// (`Settings::isVaildSettingsFile`).
const HEAD: &str = "[%General]";

/// The field types DB4S's `db/defaultfieldtype` indexes.
const FIELD_TYPES: [&str; 5] = ["INTEGER", "TEXT", "BLOB", "REAL", "NUMERIC"];

/// A value as Qt writes it.
enum Val {
	/// `true`/`false`.
	Bool(bool),
	/// A number.
	Int(i64),
	/// A string (quoted and escaped as Qt does).
	Str(String),
	/// A string list (`a, b`; empty: `@Invalid()`).
	List(Vec<String>),
}

/// `s` in DB4S's settings file format: `[%General]` first, then each group
/// with the keys Tern keeps.
pub fn export(s: &SqliteSettings) -> String {
	let b = Val::Bool;
	let i = Val::Int;
	let t = |v: &str| Val::Str(v.to_owned());
	let code = |c: Option<char>| Val::Int(c.map_or(0, |c| i64::from(u32::from(c))));
	let field_type = FIELD_TYPES
		.iter()
		.position(|t| t.eq_ignore_ascii_case(&s.default_field_type))
		.unwrap_or(0);
	let mut entries: Vec<(&str, &str, Val)> = vec![
		("General", "maxRecentFiles", i(i64::from(s.max_recent))),
		("General", "recentfileshortcuts", b(s.recent_ro_keys)),
		("General", "DBFileExtensions", t(&file_types(&s.file_types))),
		("General", "promptsqltabsinnewproject", b(s.ask_sql_tabs)),
		("db", "savedefaultlocation", i(location_index(s.location))),
		("db", "defaultlocation", t(&s.location_dir)),
		("db", "defaultencoding", t(&s.encoding)),
		("db", "foreignkeys", b(s.foreign_keys)),
		("db", "hideschemalinebreaks", b(s.hide_line_breaks)),
		("db", "prefetchsize", i(i64::from(s.prefetch))),
		("db", "defaultfieldtype", i(i64::try_from(field_type).unwrap_or(0))),
		("db", "fontsize", i(i64::from(s.structure_font))),
		("db", "watcher", b(s.watch_read_only)),
		("db", "defaultsqltext", t(&s.startup_sql)),
		("db", "dont_ask_collation", b(s.dont_ask_collation)),
		("databrowser", "fontsize", i(i64::from(s.browse_font_size))),
		("databrowser", "symbol_limit", i(i64::from(s.symbol_limit))),
		("databrowser", "rows_limit", i(i64::try_from(s.rows_limit).unwrap_or(i64::MAX))),
		("databrowser", "complete_threshold", i(i64::from(s.complete_threshold))),
		("databrowser", "image_preview", b(s.image_preview)),
		("databrowser", "cell_word_wrap", b(s.cell_word_wrap)),
		("databrowser", "indent_compact", b(s.indent_compact)),
		("databrowser", "sort_keys", b(s.sort_keys)),
		("databrowser", "auto_switch_mode", b(s.auto_switch_mode)),
		("databrowser", "editor_word_wrap", b(s.editor_word_wrap)),
		("databrowser", "null_text", t(&s.null_text)),
		("databrowser", "blob_text", t(&s.blob_text)),
		("databrowser", "filter_escape", t(&s.filter_escape)),
		("databrowser", "filter_delay", i(i64::from(s.filter_delay_ms))),
		("editor", "fontsize", i(i64::from(s.editor_font_size))),
		("editor", "tabsize", i(i64::from(s.tab_size))),
		("editor", "indentation_use_tabs", b(s.indent_tabs)),
		("editor", "wrap_lines", i(wrap_index(s.wrap))),
		("editor", "identifier_quotes", i(quotes_index(s.quotes))),
		("editor", "auto_completion", b(s.completion)),
		("editor", "upper_keywords", b(s.keyword_case == KeywordCase::Upper)),
		("editor", "error_indicators", b(s.error_indicators)),
		("editor", "horizontal_tiling", b(s.horizontal_tiling)),
		("editor", "close_button_on_tabs", b(s.close_buttons)),
		("log", "fontsize", i(i64::from(s.results_font_size))),
		("extensions", "list", Val::List(s.extensions.clone())),
		("extension", "disableregex", b(s.disable_regex)),
		("extension", "enable_load_extension", b(s.load_extension)),
		("PlotDock", "lineType", i(i64::from(s.plot_line_type))),
		("PlotDock", "pointShape", i(i64::from(s.plot_point_shape))),
		("SchemaDock", "dropSelectQuery", b(s.drop.select_query)),
		("SchemaDock", "dropInsert", b(s.drop.insert)),
		("SchemaDock", "dropQualifiedNames", b(s.drop.qualified)),
		("SchemaDock", "dropEnquotedNames", b(s.drop.quoted)),
		("importcsv", "firstrowheader", b(s.dialogs.csv_header)),
		("importcsv", "trimfields", b(s.dialogs.csv_trim)),
		("importcsv", "separatetables", b(s.dialogs.csv_separate_tables)),
		("importcsv", "separator", code(s.dialogs.csv_separator)),
		("importcsv", "quotecharacter", code(s.dialogs.csv_quote)),
		("importcsv", "encoding", t(&s.dialogs.csv_encoding)),
		("importcsv", "localconventions", b(s.dialogs.csv_local_conventions)),
		("exportcsv", "firstrowheader", b(s.dialogs.export_header)),
		("exportcsv", "separator", code(s.dialogs.export_separator)),
		("exportcsv", "quotecharacter", code(s.dialogs.export_quote)),
		("exportcsv", "newlinecharacters", t(&s.dialogs.export_newline)),
		("exportjson", "prettyprint", b(s.dialogs.json_pretty)),
		("exportsql", "insertcolnames", b(s.dialogs.sql_column_names)),
		("exportsql", "insertmultiple", b(s.dialogs.sql_multi_row)),
		("exportsql", "keeporiginal", b(s.dialogs.sql_keep_original)),
		("exportsql", "oldschema", i(i64::from(!s.dialogs.sql_keep_old_schema))),
	];
	if !s.browse_font.is_empty() {
		entries.push(("databrowser", "font", t(&s.browse_font)));
	}
	if !s.editor_font.is_empty() {
		entries.push(("editor", "font", t(&s.editor_font)));
	}
	for (kind, colors) in [
		(Kind::Null, &s.null_colors),
		(Kind::Bin, &s.blob_colors),
		(Kind::Reg, &s.regular_colors),
		(Kind::Formatted, &s.formatted_colors),
	] {
		if let Some(fg) = &colors.fg {
			entries.push(("databrowser", kind.key(true), t(fg)));
		}
		if let Some(bg) = &colors.bg {
			entries.push(("databrowser", kind.key(false), t(bg)));
		}
	}
	let mut groups: Vec<&str> = Vec::new();
	for (group, ..) in &entries {
		if !groups.contains(group) {
			groups.push(group);
		}
	}
	let mut out = String::new();
	for group in groups {
		if group == "General" {
			out.push_str(HEAD);
		} else {
			out.push('[');
			out.push_str(group);
			out.push(']');
		}
		out.push('\n');
		for (_, key, val) in entries.iter().filter(|(g, ..)| *g == group) {
			out.push_str(key);
			out.push('=');
			out.push_str(&write_val(val));
			out.push('\n');
		}
		out.push('\n');
	}
	out
}

/// A cell kind DB4S colors (`databrowser/<kind>_fg_colour`).
#[derive(Clone, Copy)]
enum Kind {
	/// `NULL` cells.
	Null,
	/// Binary cells.
	Bin,
	/// Plain cells.
	Reg,
	/// Cells under a display format.
	Formatted,
}

impl Kind {
	/// Every kind.
	const ALL: [Self; 4] = [Self::Null, Self::Bin, Self::Reg, Self::Formatted];

	/// Its text (`fg`) or background color's key.
	const fn key(self, fg: bool) -> &'static str {
		match (self, fg) {
			(Self::Null, true) => "null_fg_colour",
			(Self::Null, false) => "null_bg_colour",
			(Self::Bin, true) => "bin_fg_colour",
			(Self::Bin, false) => "bin_bg_colour",
			(Self::Reg, true) => "reg_fg_colour",
			(Self::Reg, false) => "reg_bg_colour",
			(Self::Formatted, true) => "formatted_fg_colour",
			(Self::Formatted, false) => "formatted_bg_colour",
		}
	}

	/// Its colors in `s`.
	const fn colors(self, s: &mut SqliteSettings) -> &mut CellColors {
		match self {
			Self::Null => &mut s.null_colors,
			Self::Bin => &mut s.blob_colors,
			Self::Reg => &mut s.regular_colors,
			Self::Formatted => &mut s.formatted_colors,
		}
	}
}

/// Applies DB4S settings file `text` to `s`; how many keys it took.
///
/// Fails when `text` isn't a DB4S settings file (its first line must be
/// `[%General]`, as DB4S checks); keys Tern has no setting for, and values
/// it can't read, are left out.
pub fn import(s: &mut SqliteSettings, text: &str) -> Result<usize, String> {
	let first = text.lines().next().unwrap_or_default().trim();
	if !first.eq_ignore_ascii_case(HEAD) {
		return Err(String::from(
			"Not a DB Browser for SQLite settings file: it must start with [%General].",
		));
	}
	let values = parse(text);
	let took = values
		.iter()
		.filter(|((group, key), items)| apply(s, group, key, items))
		.count();
	s.clamp();
	Ok(took)
}

/// Puts `v` in `field` when there is one; whether it did.
fn put<T>(field: &mut T, v: Option<T>) -> bool {
	v.map(|v| *field = v).is_some()
}

/// Sets the field `group`/`key` stands for from `items`; whether it did.
fn apply(s: &mut SqliteSettings, group: &str, key: &str, items: &[String]) -> bool {
	let one = items.first().map(String::as_str).unwrap_or_default();
	let text = || Some(one.to_owned());
	let flag = match one.to_ascii_lowercase().as_str() {
		"true" | "1" => Some(true),
		"false" | "0" => Some(false),
		_ => None,
	};
	let int = one.trim().parse::<i64>().ok();
	let at_least = |lo: i64| int.filter(|v| *v >= lo);
	let char_code = int.map(|c| {
		u32::try_from(c)
			.ok()
			.filter(|c| *c != 0)
			.and_then(char::from_u32)
	});
	let d = &mut s.dialogs;
	match (group, key) {
		("General", "maxRecentFiles") => {
			put(&mut s.max_recent, at_least(1).and_then(|v| u8::try_from(v).ok()))
		},
		("General", "recentfileshortcuts") => put(&mut s.recent_ro_keys, flag),
		("General", "DBFileExtensions") => {
			put(&mut s.file_types, Some(read_file_types(&items.join(", "))))
		},
		("General", "promptsqltabsinnewproject") => put(&mut s.ask_sql_tabs, flag),
		("db", "savedefaultlocation") => put(&mut s.location, int.and_then(location_of)),
		("db", "defaultlocation") => put(&mut s.location_dir, text()),
		("db", "defaultencoding") => put(&mut s.encoding, text()),
		("db", "foreignkeys") => put(&mut s.foreign_keys, flag),
		("db", "hideschemalinebreaks") => put(&mut s.hide_line_breaks, flag),
		("db", "prefetchsize") => {
			put(&mut s.prefetch, at_least(1).and_then(|v| u32::try_from(v).ok()))
		},
		("db", "defaultfieldtype") => put(
			&mut s.default_field_type,
			int.and_then(|v| usize::try_from(v).ok())
				.and_then(|v| FIELD_TYPES.get(v))
				.map(|t| (*t).to_owned()),
		),
		("db", "fontsize") => put(&mut s.structure_font, font(int)),
		("db", "watcher") => put(&mut s.watch_read_only, flag),
		("db", "defaultsqltext") => put(&mut s.startup_sql, text()),
		("db", "dont_ask_collation") => put(&mut s.dont_ask_collation, flag),
		("databrowser", "font") => put(&mut s.browse_font, text()),
		("databrowser", "fontsize") => put(&mut s.browse_font_size, font(int)),
		("databrowser", "symbol_limit") => {
			put(&mut s.symbol_limit, at_least(1).and_then(|v| u32::try_from(v).ok()))
		},
		("databrowser", "rows_limit") => {
			put(&mut s.rows_limit, at_least(1).and_then(|v| usize::try_from(v).ok()))
		},
		("databrowser", "complete_threshold") => {
			put(&mut s.complete_threshold, at_least(1).and_then(|v| u32::try_from(v).ok()))
		},
		("databrowser", "image_preview") => put(&mut s.image_preview, flag),
		("databrowser", "cell_word_wrap") => put(&mut s.cell_word_wrap, flag),
		("databrowser", "indent_compact") => put(&mut s.indent_compact, flag),
		("databrowser", "sort_keys") => put(&mut s.sort_keys, flag),
		("databrowser", "auto_switch_mode") => put(&mut s.auto_switch_mode, flag),
		("databrowser", "editor_word_wrap") => put(&mut s.editor_word_wrap, flag),
		("databrowser", "null_text") => put(&mut s.null_text, text()),
		("databrowser", "blob_text") => put(&mut s.blob_text, text()),
		("databrowser", "filter_escape") => put(&mut s.filter_escape, text()),
		("databrowser", "filter_delay") => {
			put(&mut s.filter_delay_ms, at_least(0).and_then(|v| u32::try_from(v).ok()))
		},
		("databrowser", key) => {
			let color = read_color(one);
			Kind::ALL.into_iter().any(|kind| {
				if kind.key(true) == key {
					put(&mut kind.colors(s).fg, color.clone().map(Some))
				} else if kind.key(false) == key {
					put(&mut kind.colors(s).bg, color.clone().map(Some))
				} else {
					false
				}
			})
		},
		("editor", "font") => put(&mut s.editor_font, text()),
		("editor", "fontsize") => put(&mut s.editor_font_size, font(int)),
		("editor", "tabsize") => put(&mut s.tab_size, at_least(1).and_then(|v| u8::try_from(v).ok())),
		("editor", "indentation_use_tabs") => put(&mut s.indent_tabs, flag),
		("editor", "wrap_lines") => put(&mut s.wrap, int.and_then(wrap_of)),
		("editor", "identifier_quotes") => put(&mut s.quotes, int.and_then(quotes_of)),
		("editor", "auto_completion") => put(&mut s.completion, flag),
		("editor", "upper_keywords") => put(
			&mut s.keyword_case,
			flag.map(|up| {
				if up {
					KeywordCase::Upper
				} else {
					KeywordCase::Lower
				}
			}),
		),
		("editor", "error_indicators") => put(&mut s.error_indicators, flag),
		("editor", "horizontal_tiling") => put(&mut s.horizontal_tiling, flag),
		("editor", "close_button_on_tabs") => put(&mut s.close_buttons, flag),
		("log", "fontsize") => put(&mut s.results_font_size, font(int)),
		("extensions", "list") => {
			put(&mut s.extensions, Some(items.iter().filter(|p| !p.is_empty()).cloned().collect()))
		},
		("extension", "disableregex") => put(&mut s.disable_regex, flag),
		("extension", "enable_load_extension") => put(&mut s.load_extension, flag),
		// DB4S's combo indexes: 6 line types, 15 point shapes.
		("PlotDock", "lineType") => put(
			&mut s.plot_line_type,
			at_least(0)
				.and_then(|v| u8::try_from(v).ok())
				.filter(|v| *v < 6),
		),
		("PlotDock", "pointShape") => put(
			&mut s.plot_point_shape,
			at_least(0)
				.and_then(|v| u8::try_from(v).ok())
				.filter(|v| *v < 15),
		),
		("SchemaDock", "dropSelectQuery") => put(&mut s.drop.select_query, flag),
		("SchemaDock", "dropInsert") => put(&mut s.drop.insert, flag),
		("SchemaDock", "dropQualifiedNames") => put(&mut s.drop.qualified, flag),
		("SchemaDock", "dropEnquotedNames") => put(&mut s.drop.quoted, flag),
		("importcsv", "firstrowheader") => put(&mut d.csv_header, flag),
		("importcsv", "trimfields") => put(&mut d.csv_trim, flag),
		("importcsv", "separatetables") => put(&mut d.csv_separate_tables, flag),
		("importcsv", "separator") => put(&mut d.csv_separator, char_code),
		("importcsv", "quotecharacter") => put(&mut d.csv_quote, char_code),
		("importcsv", "encoding") => put(&mut d.csv_encoding, text()),
		("importcsv", "localconventions") => put(&mut d.csv_local_conventions, flag),
		("exportcsv", "firstrowheader") => put(&mut d.export_header, flag),
		("exportcsv", "separator") => put(&mut d.export_separator, char_code),
		("exportcsv", "quotecharacter") => put(&mut d.export_quote, char_code),
		("exportcsv", "newlinecharacters") => {
			put(&mut d.export_newline, text().filter(|n| !n.is_empty()))
		},
		("exportjson", "prettyprint") => put(&mut d.json_pretty, flag),
		("exportsql", "insertcolnames") => put(&mut d.sql_column_names, flag),
		("exportsql", "insertmultiple") => put(&mut d.sql_multi_row, flag),
		("exportsql", "keeporiginal") => put(&mut d.sql_keep_original, flag),
		("exportsql", "oldschema") => put(&mut d.sql_keep_old_schema, int.map(|v| v == 0)),
		_ => false,
	}
}

/// A font size in points, when it is one.
fn font(v: Option<i64>) -> Option<u8> {
	v.and_then(|v| u8::try_from(v).ok())
		.filter(|v| (4..=72).contains(v))
}

/// DB4S's `savedefaultlocation` index of `l`.
const fn location_index(l: Location) -> i64 {
	match l {
		Location::Session => 0,
		Location::Always => 1,
		Location::Remember => 2,
	}
}

/// The policy DB4S's `savedefaultlocation` index `v` names.
fn location_of(v: i64) -> Option<Location> {
	Location::ALL.into_iter().find(|l| location_index(*l) == v)
}

/// DB4S's `wrap_lines` index of `w` (`QsciScintilla::WrapMode`).
const fn wrap_index(w: Wrap) -> i64 {
	match w {
		Wrap::Never => 0,
		Wrap::Word => 1,
		Wrap::Character => 2,
		Wrap::Whitespace => 3,
	}
}

/// The wrap mode DB4S's `wrap_lines` index `v` names.
fn wrap_of(v: i64) -> Option<Wrap> {
	Wrap::ALL.into_iter().find(|w| wrap_index(*w) == v)
}

/// DB4S's `identifier_quotes` index of `q` (`sqlb::escapeQuoting`).
const fn quotes_index(q: IdentQuotes) -> i64 {
	match q {
		IdentQuotes::Double => 0,
		IdentQuotes::Grave => 1,
		IdentQuotes::Square => 2,
	}
}

/// The quotes DB4S's `identifier_quotes` index `v` names.
fn quotes_of(v: i64) -> Option<IdentQuotes> {
	IdentQuotes::ALL.into_iter().find(|q| quotes_index(*q) == v)
}

/// DB4S's `DBFileExtensions`: `description (*.a *.b);;…`.
fn file_types(types: &[FileType]) -> String {
	types
		.iter()
		.map(FileType::filter)
		.collect::<Vec<_>>()
		.join(";;")
}

/// The file types DB4S's `DBFileExtensions` lists.
fn read_file_types(text: &str) -> Vec<FileType> {
	text
		.split(";;")
		.filter_map(|entry| {
			let entry = entry.trim();
			let open = entry.rfind('(')?;
			let close = entry.rfind(')').filter(|c| *c > open)?;
			Some(FileType {
				description: entry[..open].trim().to_owned(),
				patterns:    entry[open + 1..close]
					.split_whitespace()
					.map(str::to_owned)
					.collect(),
			})
		})
		.collect()
}

/// A color DB4S stored: `#rrggbb` text, or Qt's `@Variant(…)` of a
/// `QColor`; `None` for anything else.
fn read_color(raw: &str) -> Option<String> {
	let raw = raw.trim();
	if let Some(hex) = raw.strip_prefix('#')
		&& hex.len() == 6
		&& hex.bytes().all(|b| b.is_ascii_hexdigit())
	{
		return Some(format!("#{}", hex.to_ascii_lowercase()));
	}
	let bytes = unescape_bytes(raw.strip_prefix("@Variant(")?.strip_suffix(')')?);
	// A QVariant of type 67 (QColor): spec, then alpha, red, green and blue
	// as big-endian 16-bit values.
	let rest = bytes.strip_prefix(&[0, 0, 0, 67])?;
	if rest.len() < 9 || rest[0] == 0 {
		return None;
	}
	Some(format!("#{:02x}{:02x}{:02x}", rest[3], rest[5], rest[7]))
}

/// The bytes of Qt's escaped `@Variant` text (`\0`, `\xHH`, `\\` and
/// literal characters).
fn unescape_bytes(text: &str) -> Vec<u8> {
	let mut out = Vec::new();
	let mut chars = text.chars().peekable();
	let mut buf = [0; 4];
	while let Some(c) = chars.next() {
		if c != '\\' {
			out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
			continue;
		}
		match chars.next() {
			Some('0') => out.push(0),
			Some('x') => {
				let mut v: u32 = 0;
				while let Some(d) = chars.peek().and_then(|d| d.to_digit(16)) {
					v = v.wrapping_mul(16).wrapping_add(d);
					chars.next();
				}
				out.push(v.to_le_bytes()[0]);
			},
			Some('n') => out.push(b'\n'),
			Some('r') => out.push(b'\r'),
			Some('t') => out.push(b'\t'),
			Some('a') => out.push(7),
			Some('b') => out.push(8),
			Some('f') => out.push(12),
			Some('v') => out.push(11),
			Some(other) => out.extend_from_slice(other.encode_utf8(&mut buf).as_bytes()),
			None => {},
		}
	}
	out
}

/// `val` as Qt writes it in an INI file.
fn write_val(val: &Val) -> String {
	match val {
		Val::Bool(b) => b.to_string(),
		Val::Int(i) => i.to_string(),
		Val::Str(s) => escape(s),
		Val::List(items) if items.is_empty() => String::from("@Invalid()"),
		Val::List(items) => items
			.iter()
			.map(|i| escape(i))
			.collect::<Vec<_>>()
			.join(", "),
	}
}

/// A string as Qt writes it: quoted when it holds a separator or starts or
/// ends with a space, `\`, `"` and control characters escaped.
fn escape(s: &str) -> String {
	let quote = s.contains([',', ';', '=', '"'])
		|| s.starts_with(' ')
		|| s.ends_with(' ')
		|| s.starts_with('@');
	let mut out = String::with_capacity(s.len() + 2);
	if quote {
		out.push('"');
	}
	for c in s.chars() {
		match c {
			'\\' => out.push_str("\\\\"),
			'"' => out.push_str("\\\""),
			'\n' => out.push_str("\\n"),
			'\r' => out.push_str("\\r"),
			'\t' => out.push_str("\\t"),
			c => out.push(c),
		}
	}
	if quote {
		out.push('"');
	}
	out
}

/// Every `[group]` `key=value` of an INI file, values split into a string
/// list at unquoted commas and unescaped (`[%General]` is the `General`
/// group; `@Variant(…)` values stay raw).
fn parse(text: &str) -> HashMap<(String, String), Vec<String>> {
	let mut out = HashMap::new();
	let mut group = String::from("General");
	for line in text.lines() {
		let line = line.trim();
		if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
			continue;
		}
		if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
			name
				.strip_prefix('%')
				.unwrap_or(name)
				.clone_into(&mut group);
			continue;
		}
		let Some((key, value)) = line.split_once('=') else {
			continue;
		};
		let value = value.trim();
		let items = if value.starts_with("@Variant(") {
			vec![value.to_owned()]
		} else if value == "@Invalid()" {
			Vec::new()
		} else {
			split(value)
		};
		out.insert((group.clone(), key.trim().to_owned()), items);
	}
	out
}

/// A Qt INI value's items: split at unquoted commas, each unquoted and
/// unescaped (a quoted item keeps its spaces).
fn split(value: &str) -> Vec<String> {
	let mut items = Vec::new();
	let mut cur = String::new();
	let mut quoted = false;
	let mut was_quoted = false;
	let mut chars = value.chars();
	let mut finish = |cur: &mut String, was_quoted: &mut bool| {
		let item = std::mem::take(cur);
		items.push(if *was_quoted {
			item
		} else {
			item.trim().to_owned()
		});
		*was_quoted = false;
	};
	while let Some(c) = chars.next() {
		match c {
			'"' => {
				if !quoted && cur.trim().is_empty() {
					cur.clear();
				}
				quoted = !quoted;
				was_quoted = true;
			},
			'\\' => match chars.next() {
				Some('n') => cur.push('\n'),
				Some('r') => cur.push('\r'),
				Some('t') => cur.push('\t'),
				Some(other) => cur.push(other),
				None => {},
			},
			',' if !quoted => finish(&mut cur, &mut was_quoted),
			' ' if !quoted && was_quoted => {},
			c => cur.push(c),
		}
	}
	finish(&mut cur, &mut was_quoted);
	items
}

#[cfg(test)]
mod tests {
	use super::{export, import};
	use crate::settings::sqlite::{
		CellColors, FileType, IdentQuotes, KeywordCase, SqliteSettings, Wrap,
	};

	#[test]
	fn exported_settings_import_back_unchanged() {
		let s = SqliteSettings {
			max_recent: 9,
			startup_sql: String::from("PRAGMA a = 1, b;\n\"x\" \\ "),
			extensions: vec![String::from("/x/a,b.dylib"), String::from("/y.so")],
			wrap: Wrap::Character,
			quotes: IdentQuotes::Square,
			plot_line_type: 3,
			plot_point_shape: 7,
			keyword_case: KeywordCase::Lower,
			null_colors: CellColors { fg: Some(String::from("#ff0000")), bg: None },
			file_types: vec![
				FileType {
					description: String::from("Mine"),
					patterns:    vec![String::from("*.m"), String::from("*.n")],
				},
				FileType { description: String::from("Other"), patterns: vec![String::from("*.o")] },
			],
			..SqliteSettings::default()
		};
		let text = export(&s);
		assert!(text.starts_with("[%General]\n"), "DB4S checks the first line");
		let mut back = SqliteSettings::default();
		assert!(import(&mut back, &text).expect("import") > 40);
		assert_eq!(back, s);
	}

	#[test]
	fn db4s_files_are_read_and_others_refused() {
		let mut s = SqliteSettings::default();
		let text = concat!(
			"[%General]\nlanguage=de_DE\nmaxRecentFiles=7\n\n",
			"[databrowser]\n",
			"null_bg_colour=@Variant(\\0\\0\\0\\x43\\x1\\xff\\xff\\x12\\x12\\x34\\x34\\xab\\xab\\0\\\
			 0)\n",
			"[exportcsv]\nseparator=59\n",
			"[editor]\nupper_keywords=false\n",
		);
		assert_eq!(import(&mut s, text), Ok(4));
		assert_eq!(s.max_recent, 7);
		assert_eq!(s.null_colors.bg.as_deref(), Some("#1234ab"));
		assert_eq!(s.dialogs.export_separator, Some(';'));
		assert_eq!(s.keyword_case, KeywordCase::Lower);
		assert!(import(&mut s, "[General]\nx=1\n").is_err(), "DB4S refuses files without [%General]");
	}
}
