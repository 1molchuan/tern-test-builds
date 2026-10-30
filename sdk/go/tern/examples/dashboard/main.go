// Command dashboard is a screen surface in the sans face: a service fleet
// with a stats well, a selectable table, a detail card and an action bar,
// updated live. ↑/↓ or j/k move, Enter deploys, x asks to restart (Enter
// confirms, Esc cancels), r refreshes, Esc or q quits. Outside Tern it
// prints the dashboard once as plain text.
package main

import (
	"context"
	"errors"
	"fmt"
	"math"
	"math/rand/v2"
	"os"
	"slices"
	"sync"
	"time"

	"github.com/stencil-hq/tern-sdk/go/tern"
	"github.com/stencil-hq/tern-sdk/go/tern/ui"
)

// service is one row of the fleet.
type service struct {
	id, name, region, version string
	// state is "up", "degraded", "down" or "pending" (a deploy awaits approval).
	state   string
	cpu     float64
	latency []float64
	rps     int
}

// dashboard is the program's state.
type dashboard struct {
	mu       sync.Mutex
	services []service
	tab      string // "all" or "issues"
	selected string
	confirm  bool // the restart confirm strip is up
	refresh  time.Time
	notice   string
}

// fleet is the starting fleet.
func fleet() []service {
	return []service{
		{id: "api", name: "api", region: "iad1", version: "v2.14.0", state: "up", cpu: .42,
			latency: []float64{38, 41, 40, 44, 39, 42, 47, 43}, rps: 1840},
		{id: "web", name: "web", region: "iad1", version: "v5.2.1", state: "up", cpu: .28,
			latency: []float64{22, 21, 25, 24, 23, 22, 26, 24}, rps: 3120},
		{id: "auth", name: "auth", region: "fra1", version: "v1.9.3", state: "degraded", cpu: .81,
			latency: []float64{60, 72, 95, 110, 98, 120, 131, 126}, rps: 610},
		{id: "billing", name: "billing", region: "fra1", version: "v3.0.0-rc.2", state: "pending",
			cpu: .12, latency: []float64{30, 31, 29, 30, 32, 31, 30, 29}, rps: 95},
		{id: "search", name: "search", region: "sfo1", version: "v0.31.4", state: "down", cpu: 0,
			latency: []float64{80, 85, 90, 0, 0, 0, 0, 0}, rps: 0},
		{id: "media", name: "media", region: "sfo1", version: "v4.4.2", state: "up", cpu: .55,
			latency: []float64{51, 49, 55, 53, 50, 48, 52, 54}, rps: 720},
	}
}

// stateLook is a state's dot tone and label.
var stateLook = map[string]struct {
	tone  ui.Tone
	label string
}{
	"up":       {ui.ToneSuccess, "Healthy"},
	"degraded": {ui.ToneWarning, "Degraded"},
	"down":     {ui.ToneError, "Down"},
	"pending":  {ui.TonePending, "Awaiting deploy"},
}

// visible is the rows the active tab shows.
func (d *dashboard) visible() []service {
	if d.tab != "issues" {
		return d.services
	}
	var out []service
	for _, s := range d.services {
		if s.state != "up" {
			out = append(out, s)
		}
	}
	return out
}

// find is the service with id, or nil.
func (d *dashboard) find(id string) *service {
	for i := range d.services {
		if d.services[i].id == id {
			return &d.services[i]
		}
	}
	return nil
}

// move selects the row delta rows away from the selected one.
func (d *dashboard) move(delta int) {
	rows := d.visible()
	if len(rows) == 0 {
		return
	}
	i := slices.IndexFunc(rows, func(s service) bool { return s.id == d.selected })
	i = min(max(i+delta, 0), len(rows)-1)
	d.selected = rows[i].id
	d.confirm = false
}

// deploy approves the pending deploy of id.
func (d *dashboard) deploy(id string) {
	if s := d.find(id); s != nil && s.state == "pending" {
		s.state = "up"
		d.notice = "Deployed " + s.name + " " + s.version
	}
}

// restart brings id back up.
func (d *dashboard) restart(id string) {
	if s := d.find(id); s != nil {
		s.state, s.cpu = "up", .2
		d.notice = "Restarted " + s.name
	}
	d.confirm = false
}

// tick moves the live figures one step; jitter is a value in [-1, 1).
func (d *dashboard) tick(jitter func() float64) {
	for i := range d.services {
		s := &d.services[i]
		if s.state == "down" {
			s.latency = append(s.latency[1:], 0)
			continue
		}
		last := s.latency[len(s.latency)-1]
		s.latency = append(s.latency[1:], math.Max(5, math.Round(last+jitter()*6)))
		s.cpu = math.Min(1, math.Max(.02, s.cpu+jitter()*.05))
		s.rps = max(0, s.rps+int(jitter()*40))
	}
	d.refresh = time.Now()
}

// selectTab switches the table's tab, keeping the selection when visible.
func (d *dashboard) selectTab(tab string) {
	d.tab = tab
	rows := d.visible()
	if !slices.ContainsFunc(rows, func(s service) bool { return s.id == d.selected }) {
		d.selected = ""
		if len(rows) > 0 {
			d.selected = rows[0].id
		}
	}
	d.confirm = false
}

// view is the whole dashboard; rerender runs after a handler changes state.
func (d *dashboard) view(rerender func()) tern.View {
	on := func(f func()) func() {
		return func() {
			d.mu.Lock()
			f()
			d.mu.Unlock()
			rerender()
		}
	}
	refresh := on(func() { d.tick(func() float64 { return rand.Float64()*2 - 1 }) })

	head := ui.Card{
		Common: ui.Common{Key: "head"},
		Head:   ui.T("Fleet"),
		Icon:   ui.IconServer,
		Meta:   ui.T(fmt.Sprintf("%d services · updated %s", len(d.services), d.refresh.Format("15:04:05"))),
		End: ui.Row{Gap: ui.GapSM, Children: ui.Nodes(
			ui.Tabs{
				Common:  ui.Common{Key: "tabs", OnSelect: func(e *tern.Select) { on(func() { d.selectTab(e.Item) })() }},
				Variant: ui.TabsSegmented,
				Active:  d.tab,
				Items:   []ui.Tab{{ID: "all", Label: ui.T("All")}, {ID: "issues", Label: ui.T("Issues")}},
			},
			ui.Button{
				Common: ui.Common{Key: "refresh", OnClick: func(*tern.Action) { refresh() }},
				Text:   "Refresh", Icon: ui.IconRepeat, Keys: []string{"r"},
			},
		)},
	}

	up, issues, rps := 0, 0, 0
	for _, s := range d.services {
		if s.state == "up" {
			up++
		} else {
			issues++
		}
		rps += s.rps
	}
	issueTone := ui.ToneSuccess
	if issues > 0 {
		issueTone = ui.ToneWarning
	}
	stats := ui.Stats{Common: ui.Common{Key: "stats"}, Items: []ui.Stat{
		{Label: ui.T("Healthy"), Value: ui.T(fmt.Sprintf("%d/%d", up, len(d.services))), Sub: ui.T("services up")},
		{Label: ui.T("Issues"), Value: ui.T(fmt.Sprint(issues)), Tone: issueTone, Sub: ui.T("degraded, down or pending")},
		{Label: ui.T("Traffic"), Value: ui.T(fmt.Sprintf("%d rps", rps)), Sub: ui.T("across regions")},
	}}

	table := ui.Table{
		Common: ui.Common{
			Key:        "services",
			OnSelect:   func(e *tern.Select) { on(func() { d.selected, d.confirm = e.Item, false })() },
			OnActivate: func(e *tern.Activate) { on(func() { d.selected = e.Item; d.deploy(e.Item) })() },
			OnAction: map[string]func(*tern.Action){
				"deploy":  func(e *tern.Action) { on(func() { d.deploy(e.Item) })() },
				"restart": func(e *tern.Action) { on(func() { d.selected, d.confirm = e.Item, true })() },
			},
		},
		Selectable: true,
		Selected:   d.selected,
		Empty:      ui.T("No issues. Every service is healthy."),
		Cols: []ui.Column{
			{ID: "name", Head: ui.T("Service"), Grow: 1},
			{ID: "state", Head: ui.T("Status"), Priority: 3},
			{ID: "region", Head: ui.T("Region"), Priority: 1},
			{ID: "version", Head: ui.T("Version"), Mono: true, Priority: 2},
			{ID: "cpu", Head: ui.T("CPU"), Priority: 2},
			{ID: "latency", Head: ui.T("Latency"), Priority: 1},
			{ID: "rps", Head: ui.T("Req/s"), Align: ui.AlignEnd, Mono: true, Priority: 2},
			{ID: "act", Align: ui.AlignEnd},
		},
	}
	for _, s := range d.visible() {
		look := stateLook[s.state]
		cpu := s.cpu
		row := ui.TableRow{ID: s.id, Menu: []string{"restart"}, Cells: map[string]ui.Cell{
			"name":    ui.TextCell{Text: ui.T(s.name), Dot: look.tone, Title: look.label},
			"state":   ui.BadgeCell{Text: look.label, Tone: look.tone},
			"region":  ui.TextCell{Text: ui.T(s.region), Icon: ui.IconGlobe},
			"version": ui.T(s.version),
			"cpu":     ui.MeterCell{Value: &cpu, Thresholds: &ui.Thresholds{Warn: new(.7), Bad: new(.9)}},
			"latency": ui.SparkCell{Values: s.latency, Tone: look.tone},
			"rps":     ui.T(fmt.Sprint(s.rps)),
		}}
		if s.state == "pending" {
			// One primary per view: only the selected row's action is
			// primary and shows its key.
			act := ui.ButtonCell{Text: "Deploy", Act: "deploy"}
			if s.id == d.selected {
				act.Variant, act.Keys = ui.ButtonPrimary, []string{"enter"}
			}
			row.Cells["act"] = act
		}
		table.Rows = append(table.Rows, row)
	}

	main := tern.Nodes{head, stats, table}
	if s := d.find(d.selected); s != nil {
		main = append(main, d.detail(*s, on))
	}
	if d.notice != "" {
		main = append(main, ui.Toast{Common: ui.Common{Key: "notice"}, Text: d.notice, TTL: new(3000.0)})
	}
	return tern.View{Main: main}
}

// detail is the selected service's card, its action bar and the restart
// confirm strip. The row's Deploy button is the view's primary action, so
// the bar's Deploy stays default.
func (d *dashboard) detail(s service, on func(func()) func()) tern.Element {
	look := stateLook[s.state]
	deploy := ui.Button{
		Common: ui.Common{Key: "deploy", OnClick: func(*tern.Action) { on(func() { d.deploy(s.id) })() }},
		Text:   "Deploy", Icon: ui.IconRocket, Keys: []string{"enter"},
	}
	if s.state != "pending" {
		deploy.Disabled = ui.Because("Nothing to deploy")
	}
	bar := ui.Row{Common: ui.Common{Key: "actions"}, Gap: ui.GapSM, Children: ui.Nodes(
		deploy,
		ui.Button{
			Common: ui.Common{Key: "restart", OnClick: func(*tern.Action) { on(func() { d.confirm = true })() }},
			// A danger trigger only opens the confirm strip.
			Text: "Restart", Icon: ui.IconPower, Keys: []string{"x"}, Variant: ui.ButtonDanger,
			Disabled: func() ui.Disabled {
				if d.confirm {
					return ui.Off
				}
				return ui.Disabled{}
			}(),
		},
	)}
	children := ui.Nodes(
		ui.KV{Common: ui.Common{Key: "kv"}, Items: []ui.Pair{
			{K: ui.T("Status"), V: ui.Spans(ui.Span{T: look.label, S: toneSpan(look.tone)})},
			{K: ui.T("Region"), V: ui.T(s.region)},
			{K: ui.T("Version"), V: ui.Spans(ui.Span{T: s.version, S: "mono"})},
			{K: ui.T("CPU"), V: ui.Spans(ui.Span{T: fmt.Sprintf("%.0f%%", s.cpu*100), S: "num"})},
			{K: ui.T("Latency"), V: ui.Spans(ui.Span{T: fmt.Sprintf("%.0f ms", s.latency[len(s.latency)-1]), S: "num"})},
		}},
		bar,
	)
	if d.confirm {
		// Destructive: an error-toned strip whose confirm is danger.
		children = append(children, ui.Card{
			Common: ui.Common{Key: "confirm", Tone: ui.ToneError},
			Head:   ui.T("Restart " + s.name + "?"),
			Meta:   ui.T("Open connections drop."),
			End: ui.Row{Gap: ui.GapSM, Children: ui.Nodes(
				ui.Button{Common: ui.Common{Key: "cancel", OnClick: func(*tern.Action) { on(func() { d.confirm = false })() }},
					Text: "Cancel", Keys: []string{"esc"}, Variant: ui.ButtonQuiet},
				ui.Button{Common: ui.Common{Key: "yes", OnClick: func(*tern.Action) { on(func() { d.restart(s.id) })() }},
					Text: "Restart", Keys: []string{"enter"}, Variant: ui.ButtonDanger},
			)},
		})
	}
	return ui.Card{
		Common:   ui.Common{Key: "detail"},
		Head:     ui.T(s.name),
		Icon:     ui.IconBox,
		Meta:     ui.T(s.region + " · " + s.version),
		End:      ui.Badge{Text: look.label, Common: ui.Common{Tone: look.tone}},
		Children: children,
	}
}

// toneSpan is the span token of a tone.
func toneSpan(t ui.Tone) string {
	switch t {
	case ui.ToneSuccess, ui.ToneWarning, ui.ToneError:
		return string(t)
	}
	return "muted"
}

// key applies a key; false quits.
func (d *dashboard) key(k tern.Key) bool {
	switch {
	case k.Is("escape"):
		if d.confirm {
			d.confirm = false
			return true
		}
		return false
	case k.Is("q"), k.Is("ctrl+c"):
		return false
	case k.Is("up"), k.Is("k"):
		d.move(-1)
	case k.Is("down"), k.Is("j"):
		d.move(1)
	case k.Is("enter"):
		if d.confirm {
			d.restart(d.selected)
		} else {
			d.deploy(d.selected)
		}
	case k.Is("x"):
		d.confirm = d.find(d.selected) != nil
	case k.Is("r"):
		d.tick(func() float64 { return rand.Float64()*2 - 1 })
	}
	return true
}

func main() {
	d := &dashboard{services: fleet(), tab: "all", selected: "api", refresh: time.Now()}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	s, err := tern.Connect(ctx, tern.Options{})
	if errors.Is(err, tern.ErrUnsupported) {
		fmt.Print(tern.Plain(d.view(func() {}), 0))
		return
	}
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	defer s.Close()
	sf, err := s.Open(tern.SurfaceOptions{Mode: tern.Screen, Title: "dashboard", Font: tern.FontSans})
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		return
	}
	var render func()
	render = func() {
		d.mu.Lock()
		v := d.view(render)
		d.notice = ""
		d.mu.Unlock()
		_ = sf.Render(v)
	}
	render()
	go func() {
		t := time.NewTicker(2 * time.Second)
		defer t.Stop()
		for {
			select {
			case <-ctx.Done():
				return
			case <-t.C:
				d.mu.Lock()
				d.tick(func() float64 { return rand.Float64()*2 - 1 })
				d.mu.Unlock()
				render()
			}
		}
	}()
	_ = s.Run(ctx, func(in tern.Input) error {
		if k, ok := in.(tern.Key); ok {
			d.mu.Lock()
			more := d.key(k)
			d.mu.Unlock()
			if !more {
				return tern.ErrStop
			}
			render()
		}
		return nil
	})
}
