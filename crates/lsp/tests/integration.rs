//! Full end-to-end stdio JSON-RPC integration test exercising `LspManager` and
//! `LspClient` against a real child process speaking LSP 3.17 over
//! stdin/stdout.
//!
//! When invoked with `STENCIL_MOCK_LSP=1`, this binary acts as the mock LSP
//! server; otherwise it runs the integration test suite spawning itself as the
//! server.

use std::{io::BufWriter, sync::Arc, time::Duration};

use serde_json::{Value, json};
use stencil_lsp::{
	LspConfig, LspManager, ManagerEvent, ServerOverride, ServerStatus,
	position::text_edits_to_changeset,
	rpc::{IncomingMessage, OutgoingNotification, OutgoingResponse, read_frame, write_frame},
	types::{CompletionContext, CompletionTriggerKind, FormattingOptions, Position, Range},
};
use stencil_textbuf::{ChangeSet, Rope};

fn main() {
	if std::env::var_os("STENCIL_MOCK_LSP").is_some() {
		run_mock_server();
		return;
	}
	run_tests();
}

/// Runs a real LSP 3.17 mock server over stdin/stdout.
fn run_mock_server() {
	let stdin = std::io::stdin();
	let stdout = std::io::stdout();
	let mut reader = stdin.lock();
	let mut writer = BufWriter::new(stdout.lock());
	let mut doc_text = String::new();
	let mut doc_uri = String::new();

	while let Ok(Some(msg)) = read_frame(&mut reader) {
		match msg {
			IncomingMessage::Request { id, method, params } => {
				let result: Value = match method.as_str() {
					"initialize" => json!({
						"capabilities": {
							"textDocumentSync": 2,
							"completionProvider": {
								"resolveProvider": true,
								"triggerCharacters": [".", ":"],
							},
							"hoverProvider": true,
							"signatureHelpProvider": {
								"triggerCharacters": ["(", ","],
							},
							"definitionProvider": true,
							"declarationProvider": true,
							"typeDefinitionProvider": true,
							"implementationProvider": true,
							"referencesProvider": true,
							"documentHighlightProvider": true,
							"codeActionProvider": true,
							"renameProvider": { "prepareProvider": true },
							"documentSymbolProvider": true,
							"workspaceSymbolProvider": true,
							"documentFormattingProvider": true,
							"documentRangeFormattingProvider": true,
							"inlayHintProvider": true,
						}
					}),
					"shutdown" => Value::Null,
					"textDocument/completion" => json!({
						"isIncomplete": false,
						"items": [
							{
								"label": "println!",
								"kind": 3,
								"detail": "macro_rules! println",
								"insertText": "println!(\"$1\")",
								"insertTextFormat": 2,
								"data": { "id": 1 }
							},
							{
								"label": "parse",
								"kind": 2,
								"detail": "fn parse<F: FromStr>(&self) -> Result<F, F::Err>"
							}
						]
					}),
					"completionItem/resolve" => {
						let mut item = params;
						if let Some(obj) = item.as_object_mut() {
							obj.insert(
								"documentation".to_owned(),
								json!({ "kind": "markdown", "value": "Prints to stdout with a newline." }),
							);
						}
						item
					},
					"textDocument/hover" => json!({
						"contents": {
							"kind": "markdown",
							"value": "```rust\nfn greet(name: &str) -> String\n```\nGreets a user."
						},
						"range": {
							"start": { "line": 0, "character": 3 },
							"end": { "line": 0, "character": 8 }
						}
					}),
					"textDocument/signatureHelp" => json!({
						"signatures": [{
							"label": "fn greet(name: &str, excited: bool) -> String",
							"parameters": [
								{ "label": "name: &str" },
								{ "label": "excited: bool" }
							]
						}],
						"activeSignature": 0,
						"activeParameter": 1
					}),
					"textDocument/definition"
					| "textDocument/declaration"
					| "textDocument/typeDefinition"
					| "textDocument/implementation" => json!({
						"uri": doc_uri,
						"range": {
							"start": { "line": 0, "character": 3 },
							"end": { "line": 0, "character": 8 }
						}
					}),
					"textDocument/references" => json!([
						{
							"uri": doc_uri,
							"range": {
								"start": { "line": 0, "character": 3 },
								"end": { "line": 0, "character": 8 }
							}
						},
						{
							"uri": doc_uri,
							"range": {
								"start": { "line": 1, "character": 4 },
								"end": { "line": 1, "character": 9 }
							}
						}
					]),
					"textDocument/documentHighlight" => json!([{
						"range": {
							"start": { "line": 0, "character": 3 },
							"end": { "line": 0, "character": 8 }
						},
						"kind": 2
					}]),
					"textDocument/prepareRename" => json!({
						"range": {
							"start": { "line": 0, "character": 3 },
							"end": { "line": 0, "character": 8 }
						},
						"placeholder": "greet"
					}),
					"textDocument/rename" => {
						let new_name = params
							.get("newName")
							.and_then(Value::as_str)
							.unwrap_or("renamed");
						json!({
							"changes": {
								doc_uri.clone(): [
									{
										"range": {
											"start": { "line": 0, "character": 3 },
											"end": { "line": 0, "character": 8 }
										},
										"newText": new_name
									},
									{
										"range": {
											"start": { "line": 1, "character": 4 },
											"end": { "line": 1, "character": 9 }
										},
										"newText": new_name
									}
								]
							}
						})
					},
					"textDocument/codeAction" => json!([{
						"title": "Fix typo",
						"kind": "quickfix",
						"isPreferred": true,
						"edit": {
							"changes": {
								doc_uri.clone(): [{
									"range": {
										"start": { "line": 0, "character": 0 },
										"end": { "line": 0, "character": 2 }
									},
									"newText": "pub fn"
								}]
							}
						}
					}]),
					"textDocument/documentSymbol" => json!([{
						"name": "greet",
						"kind": 12,
						"range": {
							"start": { "line": 0, "character": 0 },
							"end": { "line": 2, "character": 1 }
						},
						"selectionRange": {
							"start": { "line": 0, "character": 3 },
							"end": { "line": 0, "character": 8 }
						}
					}]),
					"workspace/symbol" => json!([{
						"name": "greet",
						"kind": 12,
						"location": {
							"uri": doc_uri,
							"range": {
								"start": { "line": 0, "character": 3 },
								"end": { "line": 0, "character": 8 }
							}
						}
					}]),
					"textDocument/formatting" | "textDocument/rangeFormatting" => json!([{
						"range": {
							"start": { "line": 0, "character": 0 },
							"end": { "line": 0, "character": 0 }
						},
						"newText": "// formatted\n"
					}]),
					"textDocument/inlayHint" => json!([{
						"position": { "line": 0, "character": 12 },
						"label": ": &str",
						"kind": 1,
						"paddingLeft": false,
						"paddingRight": false
					}]),
					_ => Value::Null,
				};
				let _ = write_frame(&mut writer, &OutgoingResponse {
					jsonrpc: "2.0",
					id,
					result: Some(result),
					error: None,
				});
			},
			IncomingMessage::Notification { method, params } => match method.as_str() {
				"textDocument/didOpen" => {
					params["textDocument"]["uri"]
						.as_str()
						.unwrap_or_default()
						.clone_into(&mut doc_uri);
					params["textDocument"]["text"]
						.as_str()
						.unwrap_or_default()
						.clone_into(&mut doc_text);
					publish_diag(&mut writer, &doc_uri, &doc_text);
				},
				"textDocument/didChange" => {
					if let Some(changes) = params["contentChanges"].as_array() {
						for ch in changes {
							if let Some(text) = ch["text"].as_str() {
								if ch.get("range").is_some() {
									doc_text.push_str(text);
								} else {
									text.clone_into(&mut doc_text);
								}
							}
						}
					}
					publish_diag(&mut writer, &doc_uri, &doc_text);
				},
				"exit" => break,
				_ => {},
			},
			IncomingMessage::Response { .. } => {},
		}
	}
}

fn publish_diag<W: std::io::Write>(writer: &mut W, uri: &str, text: &str) {
	let diags = if text.contains("ERR") {
		json!([{
			"range": {
				"start": { "line": 0, "character": 0 },
				"end": { "line": 0, "character": 3 }
			},
			"severity": 1,
			"source": "mock",
			"message": "found ERR marker"
		}])
	} else {
		json!([{
			"range": {
				"start": { "line": 0, "character": 3 },
				"end": { "line": 0, "character": 8 }
			},
			"severity": 2,
			"source": "mock",
			"message": "unused function greet"
		}])
	};
	let _ = write_frame(writer, &OutgoingNotification {
		jsonrpc: "2.0",
		method:  "textDocument/publishDiagnostics",
		params:  Some(json!({ "uri": uri, "diagnostics": diags })),
	});
}

fn run_tests() {
	let exe = std::env::current_exe().expect("current_exe");
	let dir = std::env::temp_dir().join(format!("stencil-lsp-integ-{}", std::process::id()));
	std::fs::create_dir_all(&dir).unwrap();
	std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
	let file = dir.join("main.rs");
	let initial = "fn greet() {\n    greet();\n}\n";
	std::fs::write(&file, initial).unwrap();

	// 1. Default config MUST be disabled and spawn zero servers.
	let default_cfg = LspConfig::default();
	assert!(!default_cfg.enabled, "LSP must be default OFF");
	let mgr = LspManager::new(default_cfg);
	mgr.did_open(file.clone(), 1, Rope::from(initial));
	assert!(mgr.client_for(&file).is_none(), "no server may spawn when LSP is disabled");
	assert!(mgr.events().try_recv().is_err(), "no events emitted when disabled");

	// 2. Enable LSP with our mock server override: must immediately start &
	//    attach open doc!
	let mut enabled_cfg = LspConfig { enabled: true, ..LspConfig::default() };
	enabled_cfg
		.servers
		.insert("rust".to_owned(), ServerOverride {
			command: Some("/usr/bin/env".to_owned()),
			args: Some(vec!["STENCIL_MOCK_LSP=1".to_owned(), exe.to_string_lossy().into_owned()]),
			..ServerOverride::default()
		});
	mgr.set_config(enabled_cfg.clone());

	// Wait for Ready status and initial published diagnostics.
	let mut saw_ready = false;
	let mut saw_diag = false;
	let deadline = std::time::Instant::now() + Duration::from_secs(10);
	while !(saw_ready && saw_diag) && std::time::Instant::now() < deadline {
		if let Ok(ev) = mgr.events().recv_timeout(Duration::from_millis(200)) {
			match ev {
				ManagerEvent::Status { status: ServerStatus::Ready, capabilities, .. } => {
					let caps = capabilities.expect("capabilities on Ready");
					assert!(caps.incremental_sync);
					assert!(caps.completion);
					assert!(caps.completion_resolve);
					assert!(caps.hover);
					assert!(caps.inlay_hint);
					saw_ready = true;
				},
				ManagerEvent::Diagnostics { path, diagnostics } => {
					assert_eq!(path, file);
					assert_eq!(diagnostics.len(), 1);
					assert_eq!(diagnostics[0].message, "unused function greet");
					saw_diag = true;
				},
				_ => {},
			}
		}
	}
	assert!(saw_ready, "expected server Ready event");
	assert!(saw_diag, "expected initial publishDiagnostics");

	let client = mgr.client_for(&file).expect("ready client");

	// 3. Completion + completionItem/resolve.
	let comp = client
		.completion(
			&file,
			Position::new(1, 4),
			Some(CompletionContext {
				trigger_kind:      CompletionTriggerKind::Invoked,
				trigger_character: None,
			}),
		)
		.expect("completion");
	assert_eq!(comp.items.len(), 2);
	let resolved = client.completion_resolve(&comp.items[0]).expect("resolve");
	assert!(resolved.documentation.is_some());

	// 4. Hover.
	let hover = client
		.hover(&file, Position::new(0, 4))
		.expect("hover")
		.expect("some hover");
	assert!(hover.contents.to_markdown().contains("fn greet"));

	// 5. Signature Help.
	let sig = client
		.signature_help(&file, Position::new(1, 10))
		.expect("sig")
		.expect("some sig");
	assert_eq!(sig.active_parameter, Some(1));

	// 6. Definition, References, DocumentHighlight.
	let defs = client.definition(&file, Position::new(1, 5)).expect("def");
	assert_eq!(defs.len(), 1);
	let refs = client
		.references(&file, Position::new(0, 4), true)
		.expect("refs");
	assert_eq!(refs.len(), 2);
	let hl = client
		.document_highlight(&file, Position::new(0, 4))
		.expect("hl");
	assert_eq!(hl.len(), 1);

	// 7. PrepareRename + Rename + WorkspaceEdit → ChangeSet roundtrip.
	let prep = client
		.prepare_rename(&file, Position::new(0, 4))
		.expect("prep");
	assert!(prep.is_some());
	let edit = client
		.rename(&file, Position::new(0, 4), "hello")
		.expect("rename")
		.expect("workspace edit");
	let by_uri = edit.file_edits();
	assert_eq!(by_uri.len(), 1);
	let rope = Rope::from(initial);
	let cs = text_edits_to_changeset(&rope, by_uri.values().next().unwrap());
	let mut renamed = rope;
	cs.apply(&mut renamed);
	assert_eq!(renamed.to_string(), "fn hello() {\n    hello();\n}\n");

	// 8. Code actions, document symbols, workspace symbols, formatting, inlay
	//    hints.
	let actions = client
		.code_action(&file, Range::new(Position::new(0, 0), Position::new(0, 5)), &[])
		.expect("code actions");
	assert_eq!(actions.len(), 1);
	let syms = client.document_symbol(&file).expect("doc symbols");
	assert!(syms.is_some());
	let wsyms = client.workspace_symbol("greet").expect("workspace symbols");
	assert_eq!(wsyms.len(), 1);
	let fmt = client
		.formatting(&file, &FormattingOptions {
			tab_size:                 4,
			insert_spaces:            false,
			trim_trailing_whitespace: Some(true),
			insert_final_newline:     Some(true),
		})
		.expect("format");
	assert_eq!(fmt.len(), 1);
	let hints = client
		.inlay_hint(&file, Range::new(Position::new(0, 0), Position::new(2, 1)))
		.expect("inlay hints");
	assert_eq!(hints.len(), 1);
	assert_eq!(hints[0].label.text(), ": &str");

	// 9. Incremental didChange updates diagnostics.
	let before = Rope::from(initial);
	let change = ChangeSet::from_edits(before.len(), vec![(0..0, Arc::from("// ERR\n"))]).unwrap();
	let mut after = before.clone();
	change.apply(&mut after);
	mgr.did_change(&file, 2, &before, &change, after);
	let mut saw_err_diag = false;
	let deadline = std::time::Instant::now() + Duration::from_secs(5);
	while !saw_err_diag && std::time::Instant::now() < deadline {
		if let Ok(ManagerEvent::Diagnostics { diagnostics, .. }) =
			mgr.events().recv_timeout(Duration::from_millis(200))
			&& diagnostics.iter().any(|d| d.message == "found ERR marker")
		{
			saw_err_diag = true;
		}
	}
	assert!(saw_err_diag, "expected updated diagnostics after didChange");

	// 10. Toggle OFF: shuts down servers and clears diagnostics!
	mgr.set_config(LspConfig { enabled: false, ..enabled_cfg.clone() });
	assert!(mgr.client_for(&file).is_none());
	let mut saw_cleared = false;
	let deadline = std::time::Instant::now() + Duration::from_secs(5);
	while !saw_cleared && std::time::Instant::now() < deadline {
		if let Ok(ManagerEvent::Diagnostics { diagnostics, .. }) =
			mgr.events().recv_timeout(Duration::from_millis(200))
			&& diagnostics.is_empty()
		{
			saw_cleared = true;
		}
	}
	assert!(saw_cleared, "toggling LSP off must clear diagnostics");

	// 11. Toggle back ON: re-spawns server and re-opens tracked file!
	mgr.set_config(enabled_cfg);
	let mut saw_restarted_ready = false;
	let deadline = std::time::Instant::now() + Duration::from_secs(10);
	while !saw_restarted_ready && std::time::Instant::now() < deadline {
		if let Ok(ManagerEvent::Status { status: ServerStatus::Ready, .. }) =
			mgr.events().recv_timeout(Duration::from_millis(200))
		{
			saw_restarted_ready = true;
		}
	}
	assert!(saw_restarted_ready, "toggling LSP back on must restart server");

	mgr.shutdown_all();
	let _ = std::fs::remove_dir_all(&dir);
}
