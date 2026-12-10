//! The Disassembler page: preferences for Tern's binary analysis workspace
//! (`Settings › Disassembler`, [`DisasmSettings`]).

use stencil_disasm::BackendChoice;
use stencil_kit::prefs::{row, section, segmented, switch, text};
#[cfg(native)]
use stencil_ui::ui;

use super::Tern;
use crate::settings::disasm::{DefaultDisasmView, DisasmSettings};

/// Builds the `Settings › Disassembler` preferences page.
pub fn build(app: &mut Tern) {
	general(app);
	storage(app);
	backends(app);
	display(app);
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
fn general(app: &mut Tern) {
	let sec = section(app, "General");
	switch(
		app,
		sec,
		"Open executables in Disassembler workspace",
		"Open ELF, Mach-O, PE, WebAssembly binaries and .i64/.idb/.bndb databases in the \
		 Disassembler block. Quick preview stays on the metadata card.",
		|s| s.disasm.open_executables,
		|s, v| s.disasm.open_executables = v,
	);
	segmented(
		app,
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
		let config = app.session.settings.disasm.backend_config();
		let probes = stencil_disasm::supervisor::probe_all(&config);
		app.disasm.probes = probes.clone();
		for probe in probes {
			let title = probe.backend.label();
			let hint = if let Some(dir) = &probe.install_dir {
				format!("{} — {}", probe.detail, dir.display())
			} else {
				probe.detail.clone()
			};
			let (pill_text, pill_cls) = if probe.available {
				let label = match &probe.version {
					Some(ver) if !ver.is_empty() => format!("Ready · {ver}"),
					_ => String::from("Ready"),
				};
				(label, "da-probe-pill is-ok")
			} else if probe.provisionable {
				(String::from("Auto-provision"), "da-probe-pill is-warn")
			} else {
				(String::from("Not found"), "da-probe-pill is-off")
			};
			let ctl = row(app, sec, title, &hint);
			let ui = &mut app.ui;
			ui!(ui, ctl => <span class={pill_cls}>{pill_text}</span>);
		}
	}
}

/// Storage: shared database store with `omp`/`pi` or custom store location.
fn storage(app: &mut Tern) {
	let sec = section(app, "Storage");
	switch(
		app,
		sec,
		"Share database store with omp/pi (~/.omp/agent)",
		"Reuse .i64, Ghidra projects, and .bndb databases alongside coding agents. When off, stores \
		 databases inside Tern's config directory.",
		|s| s.disasm.share_agent_store,
		|s, v| s.disasm.share_agent_store = v,
	);
	text(
		app,
		sec,
		"Custom store directory",
		"Overrides the default database store location when set.",
		"~/.omp/agent (default)",
		|s| s.disasm.store_dir.clone(),
		|s, v| s.disasm.store_dir = v,
	);
}

/// Backends: explicit install directories and Python interpreters.
fn backends(app: &mut Tern) {
	let sec = section(app, "Backends");
	text(
		app,
		sec,
		"IDA install directory",
		"Directory containing libidalib. Leave empty to auto-detect.",
		"Auto-detect",
		|s| s.disasm.ida_install_dir.clone(),
		|s, v| s.disasm.ida_install_dir = v,
	);
	text(
		app,
		sec,
		"IDA Python",
		"Python interpreter with idapro and ida_domain installed. Leave empty to auto-detect.",
		"Auto-detect",
		|s| s.disasm.ida_python.clone(),
		|s, v| s.disasm.ida_python = v,
	);
	text(
		app,
		sec,
		"Ghidra install directory",
		"Ghidra 12+ installation directory. Leave empty to auto-detect or provision.",
		"Auto-detect",
		|s| s.disasm.ghidra_install_dir.clone(),
		|s, v| s.disasm.ghidra_install_dir = v,
	);
	switch(
		app,
		sec,
		"Auto-provision Ghidra 12 & JDK",
		"Automatically download and configure Ghidra 12, Temurin JDK, and PyGhidra when IDA Pro is \
		 unavailable.",
		|s| s.disasm.auto_provision_ghidra,
		|s, v| s.disasm.auto_provision_ghidra = v,
	);
	text(
		app,
		sec,
		"Binary Ninja install directory",
		"Binary Ninja installation directory or .app bundle. Leave empty to auto-detect.",
		"Auto-detect",
		|s| s.disasm.binja_install_dir.clone(),
		|s, v| s.disasm.binja_install_dir = v,
	);
	text(
		app,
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
fn display(app: &mut Tern) {
	let sec = section(app, "Display");
	segmented(
		app,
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
		app,
		sec,
		"Open Pseudocode split by default",
		"Show the synchronized decompiler beside disassembly on wide panes.",
		|s| s.disasm.split_pseudocode,
		|s, v| s.disasm.split_pseudocode = v,
	);
	switch(
		app,
		sec,
		"Show raw opcode bytes",
		"Display the hex instruction bytes column in Linear Disassembly.",
		|s| s.disasm.show_bytes,
		|s, v| s.disasm.show_bytes = v,
	);
	switch(
		app,
		sec,
		"Demangle symbol names",
		"Display human-readable C++, Rust, and Swift symbol names when available.",
		|s| s.disasm.demangle_names,
		|s, v| s.disasm.demangle_names = v,
	);
}
