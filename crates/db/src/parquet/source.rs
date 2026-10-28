//! One opened Parquet file: its footer and page index, its top-level fields
//! as SQL columns, and each column's statistics as SQLite values.

use std::{
	collections::HashSet,
	path::{Path, PathBuf},
	sync::{Arc, OnceLock},
};

use arrow_array::{Array as _, ArrayRef, RecordBatchReader as _};
use arrow_schema::{DataType, Field, FieldRef, Schema};
use parking_lot::Mutex;
use parquet::{
	arrow::{
		ProjectionMask,
		arrow_reader::{
			ArrowReaderMetadata, ArrowReaderOptions, ParquetRecordBatchReader,
			ParquetRecordBatchReaderBuilder, RowSelection, statistics::StatisticsConverter,
		},
	},
	basic::{ColumnOrder, SortOrder, Type as PhysicalType},
	file::metadata::{PageIndexPolicy, ParquetMetaData},
};

use crate::parquet::{
	Error,
	cell::{self, Kind, Order},
	compare::Scalar,
	input::Input,
	sort::Sorted,
};

/// An open Parquet file.
#[derive(Debug)]
pub struct Source {
	/// Where it was opened from.
	pub path:    PathBuf,
	input:       Input,
	/// The footer (with the page index when the file has one) and the
	/// Arrow schema the reader decodes into.
	meta:        ArrowReaderMetadata,
	/// The top-level fields, in order.
	pub columns: Vec<Column>,
	/// Row group `i` holds rows `starts[i]..starts[i + 1]`.
	starts:      Vec<u64>,
	/// The last sort served ([`crate::parquet::sort`]).
	pub sorted:  Mutex<Option<Sorted>>,
}

/// A top-level field as an SQL column.
#[derive(Debug)]
pub struct Column {
	/// Its SQL name: the field's, made unique ignoring case.
	pub name:      String,
	/// The field the reader decodes.
	pub field:     FieldRef,
	/// How its values map to SQLite.
	pub kind:      Kind,
	/// Its index among the top-level fields.
	root:          usize,
	/// Its Parquet leaf column, when it is one primitive value whose
	/// statistics describe it.
	leaf:          Option<usize>,
	/// Per row group: what its statistics say, as SQLite values.
	pub groups:    Vec<Bounds>,
	/// Whether the row groups hold disjoint ranges of it, in order (a
	/// sorted or partitioned column): a comparison with it reads few groups.
	pub clustered: bool,
	/// Per row group: what each data page's statistics say, read from the
	/// page index on first use; empty when the file has none.
	pages:         OnceLock<Vec<Vec<Page>>>,
	/// Its decoded size over the file, by the footer.
	pub bytes:     u64,
}

impl Column {
	/// Whether this column is Parquet leaf column `leaf` alone.
	pub fn is_leaf(&self, leaf: usize) -> bool {
		self.leaf == Some(leaf)
	}
}

/// What statistics tell about some rows of a column, in SQLite terms.
#[derive(Clone, Debug, Default)]
pub struct Bounds {
	/// No value is below this; `None` when unknown.
	pub min:   Option<Scalar>,
	/// No value is above this; `None` when unknown.
	pub max:   Option<Scalar>,
	/// How many are `NULL`; `None` when unknown.
	pub nulls: Option<u64>,
	/// How many rows these are.
	pub rows:  u64,
}

/// One data page's [`Bounds`] and the rows it holds (absolute).
#[derive(Clone, Debug)]
pub struct Page {
	pub rows:   std::ops::Range<u64>,
	pub bounds: Bounds,
}

impl Source {
	/// Reads the footer and page index of the file at `path`.
	///
	/// # Errors
	///
	/// The file can't be opened, or its footer isn't a Parquet footer (or
	/// is encrypted or corrupt).
	pub fn open(path: &Path) -> Result<Self, Error> {
		let _span = tracing::debug_span!("parquet_open", path = %path.display()).entered();
		let io = |source| Error::Io { path: path.to_owned(), source };
		let parquet = |source| Error::Parquet { path: path.to_owned(), source };
		let input = Input::open(path).map_err(io)?;
		let indexed = ArrowReaderOptions::new().with_page_index_policy(PageIndexPolicy::Optional);
		let meta = match ArrowReaderMetadata::load(&input, indexed) {
			Ok(meta) => meta,
			Err(error) => {
				tracing::debug!(%error, "unreadable page index; reading without it");
				ArrowReaderMetadata::load(&input, ArrowReaderOptions::new()).map_err(parquet)?
			},
		};
		let meta = with_views(meta);
		let metadata = Arc::clone(meta.metadata());
		let mut starts = Vec::with_capacity(metadata.num_row_groups() + 1);
		let mut row = 0;
		starts.push(0);
		for group in metadata.row_groups() {
			row += group.num_rows().max(0) as u64;
			starts.push(row);
		}
		let leaves = single_leaves(&metadata);
		let mut taken = HashSet::new();
		let columns = meta
			.schema()
			.fields()
			.iter()
			.enumerate()
			.map(|(root, field)| {
				let leaf = leaves[root].filter(|_| !field.data_type().is_nested());
				let kind = Kind::of(field);
				let groups =
					leaf.map_or_else(Vec::new, |leaf| group_bounds(&metadata, leaf, field, &kind));
				let bytes = column_bytes(&metadata, root);
				Column {
					name: unique_name(field.name(), root, &mut taken),
					field: Arc::clone(field),
					kind,
					root,
					leaf,
					clustered: clustered(&groups),
					groups,
					pages: OnceLock::new(),
					bytes,
				}
			})
			.collect();
		Ok(Self { path: path.to_owned(), input, meta, columns, starts, sorted: Mutex::new(None) })
	}

	/// The footer.
	pub fn metadata(&self) -> &Arc<ParquetMetaData> {
		self.meta.metadata()
	}

	/// How many rows the file holds.
	pub fn rows(&self) -> u64 {
		self.starts.last().copied().unwrap_or(0)
	}

	/// The rows of each row group.
	pub fn groups(&self) -> impl Iterator<Item = std::ops::Range<u64>> + '_ {
		self.starts.windows(2).map(|w| w[0]..w[1])
	}

	/// The table's `CREATE TABLE` for `sqlite3_declare_vtab`.
	pub fn declaration(&self) -> String {
		let columns = self
			.columns
			.iter()
			.map(|c| format!("{} {}", quote(&c.name), c.kind.decl))
			.collect::<Vec<_>>()
			.join(", ");
		format!("CREATE TABLE x({columns})")
	}

	/// A reader of column `column` over `rows` (sorted, disjoint, absolute),
	/// `batch` rows at a time.
	pub fn reader(
		&self,
		column: usize,
		rows: impl IntoIterator<Item = std::ops::Range<u64>>,
		batch: usize,
	) -> Result<ParquetRecordBatchReader, Error> {
		let (groups, selection) = self.selection(rows);
		let mask = ProjectionMask::roots(self.metadata().file_metadata().schema_descr(), [self
			.columns[column]
			.root]);
		ParquetRecordBatchReaderBuilder::new_with_metadata(self.input.clone(), self.meta.clone())
			.with_projection(mask)
			.with_row_groups(groups)
			.with_row_selection(selection)
			.with_batch_size(batch.max(1))
			.build()
			.map_err(|source| Error::Parquet { path: self.path.clone(), source })
	}

	/// Every value of column `column` in `rows`, decoded into one array.
	pub fn read(&self, column: usize, rows: &[std::ops::Range<u64>]) -> Result<ArrayRef, Error> {
		let count = rows.iter().map(|r| r.end - r.start).sum::<u64>() as usize;
		let reader = self.reader(column, rows.iter().cloned(), count)?;
		let field = Arc::clone(&self.columns[column].field);
		debug_assert_eq!(reader.schema().field(0).data_type(), field.data_type());
		let mut arrays = Vec::new();
		for batch in reader {
			let batch = batch.map_err(|source| Error::Arrow { path: self.path.clone(), source })?;
			arrays.push(Arc::clone(batch.column(0)));
		}
		match arrays.len() {
			1 => Ok(arrays.swap_remove(0)),
			0 => Ok(arrow_array::new_empty_array(field.data_type())),
			_ => {
				let parts = arrays.iter().map(AsRef::as_ref).collect::<Vec<_>>();
				arrow_select::concat::concat(&parts)
					.map_err(|source| Error::Arrow { path: self.path.clone(), source })
			},
		}
	}

	/// The row groups `rows` touches and the selection of `rows` within
	/// them, as the reader takes them.
	fn selection(
		&self,
		rows: impl IntoIterator<Item = std::ops::Range<u64>>,
	) -> (Vec<usize>, RowSelection) {
		let mut groups = Vec::new();
		let mut picked = Vec::new();
		// Rows of the groups taken so far, where the next group starts in
		// the reader's numbering.
		let mut base = 0_u64;
		let mut group = 0;
		for range in rows {
			let mut start = range.start;
			while start < range.end {
				while self.starts[group + 1] <= start {
					group += 1;
				}
				let (group_start, group_end) = (self.starts[group], self.starts[group + 1]);
				if groups.last() != Some(&group) {
					groups.push(group);
					base += group_end - group_start;
				}
				// The group's first row in the reader's numbering.
				let first = base - (group_end - group_start);
				let end = range.end.min(group_end);
				picked
					.push((first + start - group_start) as usize..(first + end - group_start) as usize);
				start = end;
			}
		}
		(groups, RowSelection::from_consecutive_ranges(picked.into_iter(), base as usize))
	}

	/// Column `column`'s page bounds in row group `group`; empty without a
	/// page index.
	pub fn pages(&self, column: usize, group: usize) -> &[Page] {
		let column = &self.columns[column];
		let pages = column.pages.get_or_init(|| {
			column
				.leaf
				.and_then(|leaf| page_bounds(self, leaf, &column.field, &column.kind))
				.unwrap_or_default()
		});
		pages.get(group).map_or(&[], Vec::as_slice)
	}
}

/// The metadata with string and binary fields read as views, which decode
/// without copying values out of their pages; as it was when the reader
/// can't.
fn with_views(meta: ArrowReaderMetadata) -> ArrowReaderMetadata {
	let schema = meta.schema();
	let viewed = |field: &FieldRef| match field.data_type() {
		DataType::Utf8 | DataType::LargeUtf8 => {
			Arc::new(field.as_ref().clone().with_data_type(DataType::Utf8View))
		},
		DataType::Binary | DataType::LargeBinary => {
			Arc::new(field.as_ref().clone().with_data_type(DataType::BinaryView))
		},
		_ => Arc::clone(field),
	};
	if !schema.fields().iter().any(|f| {
		matches!(
			f.data_type(),
			DataType::Utf8 | DataType::LargeUtf8 | DataType::Binary | DataType::LargeBinary
		)
	}) {
		return meta;
	}
	let fields = schema.fields().iter().map(viewed).collect::<Vec<_>>();
	let schema = Arc::new(Schema::new_with_metadata(fields, schema.metadata().clone()));
	let options = ArrowReaderOptions::new().with_schema(schema);
	match ArrowReaderMetadata::try_new(Arc::clone(meta.metadata()), options) {
		Ok(viewed) => viewed,
		Err(error) => {
			tracing::debug!(%error, "string views refused; decoding plain strings");
			meta
		},
	}
}

/// For each top-level field, its leaf column when it has exactly one.
fn single_leaves(metadata: &ParquetMetaData) -> Vec<Option<usize>> {
	let schema = metadata.file_metadata().schema_descr();
	let mut leaves = vec![None; schema.root_schema().get_fields().len()];
	let mut counts = vec![0_usize; leaves.len()];
	for leaf in 0..schema.num_columns() {
		let root = schema.get_column_root_idx(leaf);
		counts[root] += 1;
		leaves[root] = Some(leaf);
	}
	leaves
		.into_iter()
		.zip(counts)
		.map(|(leaf, count)| leaf.filter(|_| count == 1))
		.collect()
}

/// The decoded size of top-level field `root` over every row group.
fn column_bytes(metadata: &ParquetMetaData, root: usize) -> u64 {
	let schema = metadata.file_metadata().schema_descr();
	let leaves = (0..schema.num_columns())
		.filter(|&leaf| schema.get_column_root_idx(leaf) == root)
		.collect::<Vec<_>>();
	metadata
		.row_groups()
		.iter()
		.flat_map(|group| {
			leaves
				.iter()
				.map(move |&leaf| group.column(leaf).uncompressed_size())
		})
		.map(|size| size.max(0) as u64)
		.sum()
}

/// Whether min/max statistics of leaf `leaf` can bound SQLite's values:
/// the file says which order they follow and it is the type's own, or
/// (files from before column orders) the type compares signed, which is
/// what those writers did. `deprecated`: the statistics are in the old
/// `min`/`max` fields, which also compared signed.
fn trusted_order(metadata: &ParquetMetaData, leaf: usize, deprecated: bool) -> bool {
	let descr = metadata.file_metadata().schema_descr().column(leaf);
	let natural = ColumnOrder::column_order_for_type(
		descr.logical_type_ref(),
		descr.converted_type(),
		descr.physical_type(),
	)
	.sort_order();
	let signed_number = matches!(
		descr.physical_type(),
		PhysicalType::BOOLEAN
			| PhysicalType::INT32
			| PhysicalType::INT64
			| PhysicalType::FLOAT
			| PhysicalType::DOUBLE
	) && matches!(natural, SortOrder::SIGNED | SortOrder::TOTAL_ORDER);
	match metadata.file_metadata().column_order(leaf) {
		ColumnOrder::UNDEFINED => signed_number,
		ColumnOrder::UNKNOWN => false,
		_ => !deprecated || signed_number,
	}
}

/// Row-group statistics of `leaf` as [`Bounds`]; empty when the column's
/// order can't be trusted or Arrow can't read them.
fn group_bounds(
	metadata: &ParquetMetaData,
	leaf: usize,
	field: &Field,
	kind: &Kind,
) -> Vec<Bounds> {
	let groups = metadata.row_groups();
	let schema = metadata.file_metadata().schema_descr();
	let converter = match StatisticsConverter::from_column_index(leaf, field, schema) {
		Ok(converter) => converter
			.with_missing_null_counts_as_zero(false)
			.with_column_orders(metadata.file_metadata().column_orders().map(Vec::as_slice)),
		Err(error) => {
			tracing::debug!(%error, column = field.name(), "no statistics");
			return Vec::new();
		},
	};
	let (Ok(mins), Ok(maxes), Ok(nulls)) = (
		converter.row_group_mins(groups),
		converter.row_group_maxes(groups),
		converter.row_group_null_counts(groups),
	) else {
		return Vec::new();
	};
	let ordered = kind.order != Order::None && trusted_order(metadata, leaf, false);
	let mut scratch = String::new();
	groups
		.iter()
		.enumerate()
		.map(|(i, group)| {
			let deprecated = group
				.column(leaf)
				.statistics()
				.is_some_and(|s| s.is_min_max_deprecated());
			let usable = ordered && (!deprecated || trusted_order(metadata, leaf, true));
			Bounds {
				min:   usable
					.then(|| bound(&mins, i, kind, &mut scratch))
					.flatten(),
				max:   usable
					.then(|| bound(&maxes, i, kind, &mut scratch))
					.flatten(),
				nulls: nulls.is_valid(i).then(|| nulls.value(i)),
				rows:  group.num_rows().max(0) as u64,
			}
		})
		.collect()
}

/// Whether `groups` hold disjoint ranges, ascending or descending.
fn clustered(groups: &[Bounds]) -> bool {
	let before = |a: &Bounds, b: &Bounds| match (&a.max, &b.min) {
		(Some(max), Some(min)) => {
			crate::parquet::compare::compare(max.as_ref(), min.as_ref()).is_some_and(|o| o.is_le())
		},
		_ => false,
	};
	groups.len() > 1
		&& (groups.windows(2).all(|w| before(&w[0], &w[1]))
			|| groups.windows(2).all(|w| before(&w[1], &w[0])))
}

/// Page-index statistics of `leaf`, per row group; `None` without a page
/// index.
fn page_bounds(source: &Source, leaf: usize, field: &Field, kind: &Kind) -> Option<Vec<Vec<Page>>> {
	let metadata = source.metadata();
	let index = metadata.page_index()?;
	let schema = metadata.file_metadata().schema_descr();
	let converter = StatisticsConverter::from_column_index(leaf, field, schema)
		.ok()?
		.with_missing_null_counts_as_zero(false)
		.with_column_orders(metadata.file_metadata().column_orders().map(Vec::as_slice));
	let ordered = kind.order != Order::None && trusted_order(metadata, leaf, false);
	let mut scratch = String::new();
	let mut all = Vec::with_capacity(metadata.num_row_groups());
	for (group, rows) in source.groups().enumerate() {
		let Some(offsets) = index.offset_index(group, leaf) else {
			all.push(Vec::new());
			continue;
		};
		let picked = [group];
		let (Ok(mins), Ok(maxes), Ok(nulls)) = (
			converter.data_page_mins(index.as_ref(), &picked),
			converter.data_page_maxes(index.as_ref(), &picked),
			converter.data_page_null_counts(index.as_ref(), &picked),
		) else {
			all.push(Vec::new());
			continue;
		};
		let locations = offsets.page_locations();
		if mins.len() != locations.len() {
			all.push(Vec::new());
			continue;
		}
		let firsts = locations
			.iter()
			.map(|l| rows.start + l.first_row_index.max(0) as u64);
		let ends = firsts.clone().skip(1).chain(std::iter::once(rows.end));
		let pages = firsts
			.zip(ends)
			.enumerate()
			.map(|(i, (first, end))| Page {
				rows:   first..end,
				bounds: Bounds {
					min:   ordered
						.then(|| bound(&mins, i, kind, &mut scratch))
						.flatten(),
					max:   ordered
						.then(|| bound(&maxes, i, kind, &mut scratch))
						.flatten(),
					nulls: nulls.is_valid(i).then(|| nulls.value(i)),
					rows:  end - first,
				},
			})
			.collect();
		all.push(pages);
	}
	Some(all)
}

/// Statistic `i` of `array` as the SQLite value the column's cells would
/// be; `None` when unknown or out of the range where order holds.
fn bound(array: &ArrayRef, i: usize, kind: &Kind, scratch: &mut String) -> Option<Scalar> {
	if array.is_null(i) {
		return None;
	}
	let value = Scalar::of(cell::value(array.as_ref(), i, kind.uuid, scratch));
	match &value {
		Scalar::Null => None,
		Scalar::Real(r) if r.is_nan() => None,
		Scalar::Text(t) if kind.order == Order::Years && matches!(t.first(), Some(b'-' | b'+')) => {
			None
		},
		_ => Some(value),
	}
}

/// `name` made unique among `taken` ignoring case (SQLite's rule), with
/// `_2`, `_3`, … appended; empty names become `column<n>`.
fn unique_name(name: &str, root: usize, taken: &mut HashSet<String>) -> String {
	let base = if name.is_empty() {
		format!("column{}", root + 1)
	} else {
		name.to_owned()
	};
	let mut candidate = base.clone();
	let mut n = 1;
	while !taken.insert(candidate.to_lowercase()) {
		n += 1;
		candidate = format!("{base}_{n}");
	}
	candidate
}

/// `name` as a double-quoted SQL identifier.
pub fn quote(name: &str) -> String {
	format!("\"{}\"", name.replace('"', "\"\""))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn names_unique_ignoring_case() {
		let mut taken = HashSet::new();
		let names = ["id", "ID", "Id_2", "", "id"]
			.iter()
			.enumerate()
			.map(|(i, n)| unique_name(n, i, &mut taken))
			.collect::<Vec<_>>();
		assert_eq!(names, ["id", "ID_2", "Id_2_2", "column4", "id_3"]);
	}
}
