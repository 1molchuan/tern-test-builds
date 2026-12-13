//! The Disassembler page: preferences for Tern's binary analysis workspace
//! (`Settings › Disassembler`, [`DisasmSettings`]).

use stencil_disasm::BackendChoice;
#[cfg(native)]
use stencil_kit::prefs::row;
use stencil_kit::prefs::{self as kit, section, segmented, switch, text};
use stencil_ui::Document;
#[cfg(native)]
use stencil_ui::{Tag, ui};

use super::TernPrefsModel;
use crate::settings::disasm::{DefaultDisasmView, DisasmSettings};

/// Builds the `Settings › Disassembler` preferences page.
pub fn build(doc: &mut Document, prefs: kit::Prefs, model: &mut TernPrefsModel) {
	general(doc, prefs, model);
	storage(doc, prefs, model);
	backends(doc, prefs, model);
	display(doc, prefs, model);
}

/// `settings` without text fields edited live while typing so keystrokes never
/// rebuild the page and drop focus.
pub fn discrete(settings: &DisasmSettings) -> DisasmSettings {
	DisasmSettings {
		ida_install_dir: String::new(),
		ida_python: String::new(),
		ghidra_install_dir: String::new(),
		binja_install_dir: String::new(),
		binja_python: String::new(),
		store_dir: String::new(),
		..settings.clone()
	}
}

/// General: opening behavior, backend selection, and live detected backends.
fn general(doc: &mut Document, prefs: kit::Prefs, model: &mut TernPrefsModel) {
	let sec = section(doc, prefs, "General");
	switch(
		doc,
		prefs,
		model,
		sec,
		"Open executables in Disassembler workspace",
		"Open ELF, Mach-O, PE, WebAssembly binaries and .i64/.idb/.bndb databases in the \
		 Disassembler block. Quick preview stays on the metadata card.",
		|s| s.disasm.open_executables,
		|s, v| s.disasm.open_executables = v,
	);
	segmented(
		doc,
		prefs,
		model,
		sec,
		"Active backend",
		"Auto prefers IDA Pro when installed, then Ghidra. Binary Ninja is opt-in.",
		&[
			(BackendChoice::Auto, "Auto"),
			(BackendChoice::Ida, "IDA Pro"),
			(BackendChoice::Ghidra, "Ghidra"),
			(BackendChoice::Binja, "Binary Ninja"),
			(BackendChoice::StaticOnly, "Static"),
		],
		|s| s.disasm.backend,
		|s, v| s.disasm.backend = v,
	);

	#[cfg(native)]
	{
		let config = model.settings.disasm.backend_config();
		let probes = stencil_disasm::supervisor::probe_all(&config);
		let probes_copy = probes.clone();
		crate::view::defer(doc, move |app| {
			app.disasm.probes = probes_copy;
		});
		for probe in probes {
			let title = probe.backend.label();
			let hint = if let Some(dir) = &probe.install_dir {
				format!("{} — {}", probe.detail, dir.display())
			} else {
				probe.detail.clone()
			};
			let (pill_text, tone_cls) = if probe.available {
				let label = match &probe.version {
					Some(ver) if !ver.is_empty() => format!("Ready · {ver}"),
					_ => String::from("Ready"),
				};
				(label, "is-ok")
			} else if probe.provisionable {
				(String::from("Auto-provision"), "is-warn")
			} else {
				(String::from("Not found"), "is-off")
			};
			let ctl = row(doc, prefs, sec, title, &hint);
			let pill = doc.create(Tag::Span);
			doc.append(ctl, pill);
			ui!(patch doc, pill => <span class="da-probe-pill" class={tone_cls}>{pill_text}</span>);
		}
	}
}

/// Storage: shared database store with `omp`/`pi` or custom store location.
fn storage(doc: &mut Document, prefs: kit::Prefs, model: &mut TernPrefsModel) {
	let sec = section(doc, prefs, "Storage");
	switch(
		doc,
		prefs,
		model,
		sec,
		"Share database store with omp/pi (~/.omp/agent)",
		"Reuse .i64, Ghidra projects, and .bndb databases alongside coding agents. When off, stores \
		 databases inside Tern's config directory.",
		|s| s.disasm.share_agent_store,
		|s, v| s.disasm.share_agent_store = v,
	);
	text(
		doc,
		prefs,
		model,
		sec,
		"Custom store directory",
		"Overrides the default database store location when set.",
		"~/.omp/agent (default)",
		|s| s.disasm.store_dir.clone(),
		|s, v| s.disasm.store_dir = v,
	);
}

/// Backends: explicit install directories and Python interpreters.
fn backends(doc: &mut Document, prefs: kit::Prefs, model: &mut TernPrefsModel) {
	let sec = section(doc, prefs, "Backends");
	text(
		doc,
		prefs,
		model,
		sec,
		"IDA install directory",
		"Directory containing libidalib. Leave empty to auto-detect.",
		"Auto-detect",
		|s| s.disasm.ida_install_dir.clone(),
		|s, v| s.disasm.ida_install_dir = v,
	);
	text(
		doc,
		prefs,
		model,
		sec,
		"IDA Python",
		"Python interpreter with idapro and ida_domain installed. Leave empty to auto-detect.",
		"Auto-detect",
		|s| s.disasm.ida_python.clone(),
		|s, v| s.disasm.ida_python = v,
	);
	text(
		doc,
		prefs,
		model,
		sec,
		"Ghidra install directory",
		"Ghidra 12+ installation directory. Leave empty to auto-detect or provision.",
		"Auto-detect",
		|s| s.disasm.ghidra_install_dir.clone(),
		|s, v| s.disasm.ghidra_install_dir = v,
	);
	switch(
		doc,
		prefs,
		model,
		sec,
		"Auto-provision Ghidra 12 & JDK",
		"Automatically download and configure Ghidra 12, Temurin JDK, and PyGhidra when IDA Pro is \
		 unavailable.",
		|s| s.disasm.auto_provision_ghidra,
		|s, v| s.disasm.auto_provision_ghidra = v,
	);
	text(
		doc,
		prefs,
		model,
		sec,
		"Binary Ninja install directory",
		"Binary Ninja installation directory or .app bundle. Leave empty to auto-detect.",
		"Auto-detect",
		|s| s.disasm.binja_install_dir.clone(),
		|s, v| s.disasm.binja_install_dir = v,
	);
	text(
		doc,
		prefs,
		model,
		sec,
		"Binary Ninja Python",
		"Python interpreter with the binaryninja module. Leave empty to auto-detect.",
		"Auto-detect",
		|s| s.disasm.binja_python.clone(),
		|s, v| s.disasm.binja_python = v,
	);
}

/// Display: default workspace surface, split pseudocode, opcode bytes, and
/// demangling.
fn display(doc: &mut Document, prefs: kit::Prefs, model: &mut TernPrefsModel) {
	let sec = section(doc, prefs, "Display");
	segmented(
		doc,
		prefs,
		model,
		sec,
		"Default view",
		"Primary disassembly surface opened for new binaries.",
		&[
			(DefaultDisasmView::Linear, DefaultDisasmView::Linear.label()),
			(DefaultDisasmView::Graph, DefaultDisasmView::Graph.label()),
		],
		|s| s.disasm.default_view,
		|s, v| s.disasm.default_view = v,
	);
	switch(
		doc,
		prefs,
		model,
		sec,
		"Open Pseudocode split by default",
		"Show the synchronized decompiler beside disassembly on wide panes.",
		|s| s.disasm.split_pseudocode,
		|s, v| s.disasm.split_pseudocode = v,
	);
	switch(
		doc,
		prefs,
		model,
		sec,
		"Show raw opcode bytes",
		"Display the hex instruction bytes column in Linear Disassembly.",
		|s| s.disasm.show_bytes,
		|s, v| s.disasm.show_bytes = v,
	);
	switch(
		doc,
		prefs,
		model,
		sec,
		"Demangle symbol names",
		"Display human-readable C++, Rust, and Swift symbol names when available.",
		|s| s.disasm.demangle_names,
		|s, v| s.disasm.demangle_names = v,
	);
}
