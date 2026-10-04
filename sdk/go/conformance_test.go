package tern

import (
	"bytes"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
)

// corpus reads a conformance file into v.
func corpus(t *testing.T, name string, v any) {
	t.Helper()
	b, err := os.ReadFile(filepath.Join("..", "conformance", name))
	if err != nil {
		t.Fatal(err)
	}
	dec := json.NewDecoder(bytes.NewReader(b))
	dec.UseNumber()
	if err := dec.Decode(v); err != nil {
		t.Fatal(err)
	}
}

// generic decodes JSON with numbers kept as text.
func generic(t *testing.T, b []byte) any {
	t.Helper()
	dec := json.NewDecoder(bytes.NewReader(b))
	dec.UseNumber()
	var v any
	if err := dec.Decode(&v); err != nil {
		t.Fatalf("decode %s: %v", b, err)
	}
	return v
}

func TestFramingCorpus(t *testing.T) {
	var file struct {
		Cases []struct {
			Name   string
			Verb   string
			Params [][2]string
			Body   string
			Limit  int
			Chunk  string
			Out    string
			Blob   *struct {
				DataBase64 string `json:"data_base64"`
				Mime       string
			}
		}
	}
	corpus(t, "framing.json", &file)
	if len(file.Cases) == 0 {
		t.Fatal("no cases")
	}
	for _, c := range file.Cases {
		t.Run(c.Name, func(t *testing.T) {
			var params []Param
			for _, p := range c.Params {
				params = append(params, Param{p[0], p[1]})
			}
			if got := string(Encode(c.Verb, params, []byte(c.Body), c.Limit, c.Chunk)); got != c.Out {
				t.Fatalf("Encode:\n got %q\nwant %q", got, c.Out)
			}
			if c.Blob == nil {
				return
			}
			data, err := base64.StdEncoding.DecodeString(c.Blob.DataBase64)
			if err != nil {
				t.Fatal(err)
			}
			out, id, err := EncodeBlob(data, c.Blob.Mime, c.Limit, c.Chunk)
			if err != nil {
				t.Fatal(err)
			}
			if id != c.Params[0][1] || string(out) != c.Out {
				t.Fatalf("EncodeBlob: id %s\n got %q\nwant %q", id, out, c.Out)
			}
		})
	}
}

// feedEntry is one entry of an input or keys case's feed.
type feedEntry struct {
	text  string
	hex   string
	flush bool
}

func (f *feedEntry) UnmarshalJSON(b []byte) error {
	if b[0] == '"' {
		return json.Unmarshal(b, &f.text)
	}
	var o struct {
		Hex   string
		Flush bool
	}
	if err := json.Unmarshal(b, &o); err != nil {
		return err
	}
	f.hex, f.flush = o.Hex, o.Flush
	return nil
}

// bytes is the entry's bytes.
func (f feedEntry) bytes(t *testing.T) []byte {
	if f.hex != "" {
		b, err := hex.DecodeString(f.hex)
		if err != nil {
			t.Fatal(err)
		}
		return b
	}
	return []byte(f.text)
}

func TestInputCorpus(t *testing.T) {
	var file struct {
		Cases []struct {
			Name  string
			Feed  []feedEntry
			Items []struct {
				Keys  *string
				Event json.RawMessage
				Reply json.RawMessage
				DA1   bool `json:"da1"`
			}
		}
	}
	corpus(t, "input.json", &file)
	if len(file.Cases) == 0 {
		t.Fatal("no cases")
	}
	for _, c := range file.Cases {
		t.Run(c.Name, func(t *testing.T) {
			var p Parser
			var items []Item
			for _, f := range c.Feed {
				if f.flush {
					items = append(items, p.Flush()...)
				} else {
					items = append(items, p.Feed(f.bytes(t))...)
				}
			}
			items = append(items, p.Flush()...)
			var joined []Item
			for _, it := range items {
				if n := len(joined); it.Keys != nil && n > 0 && joined[n-1].Keys != nil {
					joined[n-1].Keys = append(joined[n-1].Keys, it.Keys...)
					continue
				}
				joined = append(joined, it)
			}
			if len(joined) != len(c.Items) {
				t.Fatalf("got %d items %+v, want %d", len(joined), joined, len(c.Items))
			}
			for i, want := range c.Items {
				got := joined[i]
				switch {
				case want.Keys != nil:
					if string(got.Keys) != *want.Keys {
						t.Fatalf("item %d: keys %q, want %q", i, got.Keys, *want.Keys)
					}
				case want.Event != nil:
					if got.Event == nil || !reflect.DeepEqual(generic(t, got.Event.Raw()), generic(t, want.Event)) {
						t.Fatalf("item %d: event %+v, want %s", i, got, want.Event)
					}
				case want.Reply != nil:
					if got.Reply == nil || !reflect.DeepEqual(generic(t, got.Reply.Raw), generic(t, want.Reply)) {
						t.Fatalf("item %d: reply %+v, want %s", i, got, want.Reply)
					}
				case want.DA1:
					if !got.DA1 {
						t.Fatalf("item %d: %+v, want DA1", i, got)
					}
				}
			}
		})
	}
}

func TestKeysCorpus(t *testing.T) {
	var file struct {
		Cases []struct {
			Name string
			Feed []feedEntry
			Keys []Key
		}
	}
	corpus(t, "keys.json", &file)
	if len(file.Cases) == 0 {
		t.Fatal("no cases")
	}
	for _, c := range file.Cases {
		t.Run(c.Name, func(t *testing.T) {
			var d KeyDecoder
			var keys []Key
			for _, f := range c.Feed {
				if f.flush {
					keys = append(keys, d.Flush()...)
				} else {
					keys = append(keys, d.Feed(f.bytes(t))...)
				}
			}
			keys = append(keys, d.Flush()...)
			if len(keys) != len(c.Keys) || (len(keys) > 0 && !reflect.DeepEqual(keys, c.Keys)) {
				t.Fatalf("got  %+v\nwant %+v", keys, c.Keys)
			}
		})
	}
}

// nodeOf converts a corpus node {k, p?, c?} to a Node.
func nodeOf(t *testing.T, v any) Node {
	t.Helper()
	m, ok := v.(map[string]any)
	if !ok {
		t.Fatalf("node %v is not an object", v)
	}
	n := Node{Kind: m["k"].(string)}
	if p, ok := m["p"].(map[string]any); ok {
		n.Props = p
	}
	if c, ok := m["c"].([]any); ok {
		for _, child := range c {
			n.Children = append(n.Children, nodeOf(t, child))
		}
	}
	return n
}

// viewOf converts a corpus view (null or {main?, dock?, layer?}) to a View.
func viewOf(t *testing.T, v any) View {
	t.Helper()
	m, _ := v.(map[string]any)
	var view View
	if n, ok := m["main"]; ok && n != nil {
		view.Main = nodeOf(t, n)
	}
	if n, ok := m["dock"]; ok && n != nil {
		view.Dock = nodeOf(t, n)
	}
	if n, ok := m["layer"]; ok && n != nil {
		view.Layer = nodeOf(t, n)
	}
	return view
}

func TestReconcileCorpus(t *testing.T) {
	var file struct {
		Surface string
		Cases   []struct {
			Name   string
			Before any
			After  any
			Ops    json.RawMessage
			Error  bool
		}
	}
	corpus(t, "reconcile.json", &file)
	if len(file.Cases) == 0 {
		t.Fatal("no cases")
	}
	for _, c := range file.Cases {
		t.Run(c.Name, func(t *testing.T) {
			r := NewReconciler(file.Surface)
			if _, err := r.Diff(viewOf(t, c.Before)); err != nil {
				t.Fatalf("before: %v", err)
			}
			ops, err := r.Diff(viewOf(t, c.After))
			if c.Error {
				if err == nil {
					t.Fatalf("accepted with ops %v", ops)
				}
				if !strings.Contains(err.Error(), "duplicate child key") {
					t.Fatalf("error %v", err)
				}
				return
			}
			if err != nil {
				t.Fatal(err)
			}
			got, err := Marshal(ops)
			if err != nil {
				t.Fatal(err)
			}
			if ops == nil {
				got = []byte("[]")
			}
			if !reflect.DeepEqual(generic(t, got), generic(t, c.Ops)) {
				t.Fatalf("ops\n got %s\nwant %s", got, c.Ops)
			}
		})
	}
}
