package ui

import "github.com/stencil-hq/tern-sdk/go/tern"

// KV is an aligned key/value list (kind kv).
type KV struct {
	Common
	// Items are the pairs, in order.
	Items []Pair `json:"items,omitzero"`
	// Layout is grid (default) or inline.
	Layout KVLayout `json:"layout,omitzero"`
}

// Pair is one key/value pair.
type Pair struct {
	K Rich `json:"k"`
	V Rich `json:"v"`
}

// KVLayout is how a kv list lays out.
type KVLayout string

// KV layouts.
const (
	KVGrid   KVLayout = "grid"
	KVInline KVLayout = "inline"
)

// Node builds the kv.
func (k KV) Node() tern.Node { return Build(tern.KindKV, k, nil) }

// Stats is a well of stat tiles, side by side (kind stats).
type Stats struct {
	Common
	// Items are the tiles, in order.
	Items []Stat `json:"items,omitzero"`
}

// Stat is one stat tile.
type Stat struct {
	// Label names the figure.
	Label Rich `json:"label"`
	// Value is the figure, large with tabular numbers.
	Value Rich `json:"value"`
	// Sub is a muted line under the value.
	Sub Rich `json:"sub,omitzero"`
	// Tone colors the value.
	Tone Tone `json:"tone,omitzero"`
	// Title is the tooltip.
	Title string `json:"title,omitzero"`
}

// Node builds the stats.
func (s Stats) Node() tern.Node { return Build(tern.KindStats, s, nil) }

// Table is a table with priority-hidden columns and meter cells (kind table).
type Table struct {
	Common
	// Cols are the columns, left to right.
	Cols []Column `json:"cols,omitzero"`
	// Rows are the rows, top to bottom.
	Rows []TableRow `json:"rows,omitzero"`
	// Selectable makes rows take clicks: select on click, activate on
	// double click, each with Item the row id (OnSelect, OnActivate).
	Selectable bool `json:"selectable,omitzero"`
	// Selected is the id of the row drawn selected, kept in view.
	Selected string `json:"selected,omitzero"`
	// Empty shows, muted, while there are no rows.
	Empty Rich `json:"empty,omitzero"`
}

// Column is a table column.
type Column struct {
	// ID is the key of the column's cell in each row.
	ID string `json:"id"`
	// Head is the header text.
	Head Rich `json:"head,omitzero"`
	// Align is start (default), center or end.
	Align Align `json:"align,omitzero"`
	// Truncate is where a cell that doesn't fit is cut.
	Truncate Truncate `json:"truncate,omitzero"`
	// Priority: lower hides first when the table is narrow.
	Priority float64 `json:"priority,omitzero"`
	// Grow is the column's share of spare width.
	Grow float64 `json:"grow,omitzero"`
	// Mono draws the column's cells in the mono face (ids, hashes, paths).
	Mono bool `json:"mono,omitzero"`
}

// TableRow is a table row.
type TableRow struct {
	// ID is the row's identity, unique in the table.
	ID string `json:"id"`
	// Cells hold a Cell per column id.
	Cells map[string]Cell `json:"cells,omitzero"`
	// Disabled dims the row; it takes no select or activate.
	Disabled Disabled `json:"disabled,omitzero"`
	// Menu lists right-click actions; each sends an action event with
	// Item the row id.
	Menu []string `json:"menu,omitzero"`
	// Title is the row's tooltip.
	Title string `json:"title,omitzero"`
}

// Cell is a table cell: Rich, MeterCell, TextCell, BadgeCell, ButtonCell
// or SparkCell.
type Cell interface {
	cell()
}

// TextCell is text led by a status dot or an icon.
type TextCell struct {
	// Text is the cell's text.
	Text Rich `json:"text"`
	// Icon leads the text, colored by Tone.
	Icon IconName `json:"icon,omitzero"`
	// Dot is a status dot of this tone before the text.
	Dot Tone `json:"dot,omitzero"`
	// Tone colors the icon.
	Tone Tone `json:"tone,omitzero"`
	// Title is the tooltip.
	Title string `json:"title,omitzero"`
}

func (TextCell) cell() {}

// BadgeCell is a pill chip in a table cell.
type BadgeCell struct {
	Text  string `json:"text"`
	Tone  Tone   `json:"tone,omitzero"`
	Title string `json:"title,omitzero"`
}

func (BadgeCell) cell() {}

// MarshalJSON wraps the badge in the cell's badge discriminator.
func (b BadgeCell) MarshalJSON() ([]byte, error) {
	type fields BadgeCell
	return tern.Marshal(struct {
		Badge fields `json:"badge"`
	}{Badge: fields(b)})
}

// ButtonCell is a small button in a table cell. A click sends an action
// event with act Act and Item the row id; it does not select the row.
type ButtonCell struct {
	Text     string        `json:"text"`
	Act      string        `json:"act"`
	Icon     IconName      `json:"icon,omitzero"`
	Keys     []string      `json:"keys,omitzero"`
	Variant  ButtonVariant `json:"variant,omitzero"`
	Disabled Disabled      `json:"disabled,omitzero"`
}

func (ButtonCell) cell() {}

// MarshalJSON wraps the button in the cell's button discriminator.
func (b ButtonCell) MarshalJSON() ([]byte, error) {
	type fields ButtonCell
	return tern.Marshal(struct {
		Button fields `json:"button"`
	}{Button: fields(b)})
}

// SparkCell is a sparkline in a table cell.
type SparkCell struct {
	// Values are the points, oldest first.
	Values []float64 `json:"values"`
	// Tone colors the line (default accent).
	Tone Tone `json:"tone,omitzero"`
	// Min and Max fix the scale (default the values' range).
	Min *float64 `json:"min,omitzero"`
	Max *float64 `json:"max,omitzero"`
	// Title is the tooltip.
	Title string `json:"title,omitzero"`
}

func (SparkCell) cell() {}

// MarshalJSON wraps the sparkline in the cell's spark discriminator.
func (s SparkCell) MarshalJSON() ([]byte, error) {
	type fields SparkCell
	return tern.Marshal(struct {
		Spark fields `json:"spark"`
	}{Spark: fields(s)})
}

// MeterCell draws a bar in a table cell.
type MeterCell struct {
	// Value is the fill, 0–1 (default the sum of Parts).
	Value *float64 `json:"value,omitzero"`
	// Parts are stacked fills.
	Parts []Part `json:"parts,omitzero"`
	// Thresholds tint the fill at levels.
	Thresholds *Thresholds `json:"thresholds,omitzero"`
	// Tone tints the fill.
	Tone Tone `json:"tone,omitzero"`
	// Title is the tooltip.
	Title string `json:"title,omitzero"`
}

func (MeterCell) cell() {}

// MarshalJSON wraps the meter props in the table cell's meter discriminator.
func (m MeterCell) MarshalJSON() ([]byte, error) {
	type fields MeterCell
	return tern.Marshal(struct {
		Meter fields `json:"meter"`
	}{Meter: fields(m)})
}

// Part is one stacked fill of a meter.
type Part struct {
	// Value is the part's share of the whole.
	Value float64 `json:"value"`
	// Token is its color: a span or palette token, or "track" for a gap.
	Token string `json:"token,omitzero"`
	// Label names the part in the tooltip.
	Label string `json:"label,omitzero"`
	// Hatch stripes the part.
	Hatch bool `json:"hatch,omitzero"`
}

// Thresholds set data-level warn or bad at these values.
type Thresholds struct {
	Warn *float64 `json:"warn,omitzero"`
	Bad  *float64 `json:"bad,omitzero"`
}

// Node builds the table.
func (t Table) Node() tern.Node { return Build(tern.KindTable, t, nil) }

// Tree is a disclosure tree (kind tree).
type Tree struct {
	Common
	// Nodes are the top-level items.
	Nodes []TreeNode `json:"nodes,omitzero"`
}

// TreeNode is one tree item.
type TreeNode struct {
	// ID is the item's identity, unique in the tree.
	ID string `json:"id"`
	// Label is the row's text.
	Label Rich `json:"label,omitzero"`
	// Icon is shown before the label.
	Icon IconName `json:"icon,omitzero"`
	// Open shows the children.
	Open bool `json:"open,omitzero"`
	// Children are nested items.
	Children []TreeNode `json:"children,omitzero"`
}

// Node builds the tree.
func (t Tree) Node() tern.Node { return Build(tern.KindTree, t, nil) }

// JSON is a JSON value Tern draws natively as a foldable tree (kind json).
// Check the hello reply's kinds for json and fall back to Tree otherwise.
type JSON struct {
	Common
	// Value is any JSON-marshalable value; absent reads as null.
	Value any `json:"value,omitzero"`
	// Open is how many levels of containers start expanded.
	Open int `json:"open,omitzero"`
}

// Node builds the json node.
func (j JSON) Node() tern.Node { return Build(tern.KindJSON, j, nil) }

// Badge is a pill chip (kind badge).
type Badge struct {
	Common
	// Text is the label (plain text).
	Text string `json:"text,omitzero"`
}

// Node builds the badge.
func (b Badge) Node() tern.Node { return Build(tern.KindBadge, b, nil) }

// Kbd is keycaps (kind kbd).
type Kbd struct {
	Common
	// Keys are key names, in order ("cmd", "K").
	Keys []string `json:"keys,omitzero"`
}

// Node builds the kbd.
func (k Kbd) Node() tern.Node { return Build(tern.KindKbd, k, nil) }

// Icon is a named icon (kind icon).
type Icon struct {
	Common
	// Name is an icon name or alias.
	Name IconName `json:"name,omitzero"`
}

// Node builds the icon.
func (i Icon) Node() tern.Node { return Build(tern.KindIcon, i, nil) }

// Image is an image from a blob (kind image).
type Image struct {
	Common
	// Blob is the blob id (Session.Blob returns it).
	Blob string `json:"blob,omitzero"`
	// Builtin is an image Tern ships ("omp").
	Builtin string `json:"builtin,omitzero"`
	// Alt is the accessible name and placeholder.
	Alt string `json:"alt,omitzero"`
	// W and H are the natural size in px.
	W float64 `json:"w,omitzero"`
	H float64 `json:"h,omitzero"`
	// Path is read by the zoom viewer.
	Path string `json:"path,omitzero"`
}

// Node builds the image.
func (i Image) Node() tern.Node { return Build(tern.KindImage, i, nil) }

// Media is a file Tern loads by path and shows in its media viewer (kind media).
type Media struct {
	Common
	// Path is the file: absolute, or relative to the pane's working directory.
	Path string `json:"path"`
	// Rev reads the file from git instead of disk (HEAD, a sha, ":0" for the index).
	Rev string `json:"rev,omitzero"`
	// Link makes media nodes sharing it pan and zoom together.
	Link string `json:"link,omitzero"`
}

// Node builds the media node.
func (m Media) Node() tern.Node { return Build(tern.KindMedia, m, nil) }
