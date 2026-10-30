package ui

import "github.com/stencil-hq/tern-sdk/go/tern"

// Field holds the props editor and input share. The program owns the
// text: answer keys with new Text and Cursor.
type Field struct {
	// Text is the field's text.
	Text string `json:"text,omitzero"`
	// Cursor is the caret in UTF-16 units (default the end).
	Cursor *int `json:"cursor,omitzero"`
	// Anchor is the selection anchor in UTF-16 units.
	Anchor *int `json:"anchor,omitzero"`
	// Decor are styled ranges of the text.
	Decor []Decor `json:"decor,omitzero"`
	// Ghost is an inline completion drawn dim after the caret.
	Ghost string `json:"ghost,omitzero"`
	// Placeholder shows while Text is empty.
	Placeholder Rich `json:"placeholder,omitzero"`
	// Prompt are spans before the first line.
	Prompt []Span `json:"prompt,omitzero"`
	// Mode is a vim mode label; it turns native editing off.
	Mode string `json:"mode,omitzero"`
	// Lang highlights the text as code.
	Lang string `json:"lang,omitzero"`
	// Readonly makes the field not editable.
	Readonly bool `json:"readonly,omitzero"`
	// Sendable says the owner accepts a send event now.
	Sendable bool `json:"sendable,omitzero"`
	// Typeahead says the program cannot read input yet: Tern keeps what is
	// typed into the field and sends it once this clears.
	Typeahead bool `json:"typeahead,omitzero"`
}

// Decor styles UTF-16 range [From, To) of a field's text.
type Decor struct {
	From int    `json:"from"`
	To   int    `json:"to"`
	S    string `json:"s"`
	Fx   Fx     `json:"fx,omitzero"`
}

// Editor is a multi-line text field with a caret (kind editor).
type Editor struct {
	Common
	Field
	// MaxLines caps the height at n lines and scrolls inside.
	MaxLines int `json:"maxLines,omitzero"`
}

// Node builds the editor.
func (e Editor) Node() tern.Node { return Build(tern.KindEditor, e, nil) }

// Input is a single-line text field (kind input).
type Input struct {
	Common
	Field
}

// Node builds the input.
func (i Input) Node() tern.Node { return Build(tern.KindInput, i, nil) }

// Button is a push button (kind button). A click sends an action event
// with act Actions.Click, or "click" when no actions are set; OnClick
// handles it. It never takes focus: Keys show which key does the same.
type Button struct {
	Common
	// Text is the label. Empty with Icon is icon-only (set Title or Aria).
	Text string `json:"text,omitzero"`
	// Icon leads the label.
	Icon IconName `json:"icon,omitzero"`
	// Keys are keycaps drawn after the label, display only ("r", "cmd").
	Keys []string `json:"keys,omitzero"`
	// Variant is the chrome (default ButtonDefault).
	Variant ButtonVariant `json:"variant,omitzero"`
	// Size is SizeMD (28px, default) or SizeSM (22px, inline and rows).
	Size Size `json:"size,omitzero"`
	// On draws a pressed toggle.
	On bool `json:"on,omitzero"`
	// Disabled dims the button; it sends nothing.
	Disabled Disabled `json:"disabled,omitzero"`
	// Busy replaces the icon with a spinner; it sends nothing.
	Busy bool `json:"busy,omitzero"`
}

// ButtonVariant is a button's chrome.
type ButtonVariant string

// Button variants. Keep one primary per view.
const (
	ButtonDefault ButtonVariant = "default"
	ButtonPrimary ButtonVariant = "primary"
	ButtonQuiet   ButtonVariant = "quiet"
	ButtonDanger  ButtonVariant = "danger"
)

// Node builds the button.
func (b Button) Node() tern.Node { return Build(tern.KindButton, b, nil) }

// Disabled turns a control off: Off, or Because with the reason as the
// tooltip. Its zero value is absent (enabled).
type Disabled struct{ v any }

// Off is disabled without a reason.
var Off = Disabled{true}

// Because is disabled with reason as the tooltip.
func Because(reason string) Disabled { return Disabled{reason} }

// IsZero reports whether d is absent.
func (d Disabled) IsZero() bool { return d.v == nil }

// MarshalJSON writes true or the reason.
func (d Disabled) MarshalJSON() ([]byte, error) { return tern.Marshal(d.v) }
