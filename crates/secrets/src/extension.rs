//! [`Accounts`]: the extension owning the `secrets` command word, which
//! lists the account names (never values) of the running driver's store.

#[cfg(not(target_arch = "wasm32"))]
use serde_json::Value as Json;
use stencil_window::Extension;
#[cfg(not(target_arch = "wasm32"))]
use stencil_window::{
	Driver,
	commands::CommandSet,
	grammar::{Form, Token},
	scenario::Args,
};

/// The extension's command word.
#[cfg(not(target_arch = "wasm32"))]
const COMMANDS: CommandSet = CommandSet::new("secrets", &[Form::text(
	"secrets",
	"",
	"the account names (never values) of a headless or development secret store; null for the \
	 system's",
)]);

/// The `secrets` command word on every driver, as an extension the app
/// registers (`#[app(extensions = [..., stencil_secrets::Accounts])]`): the
/// sorted account names of the store [`secrets`](crate::secrets) hands out
/// on the driver's thread (a headless session's in-memory one, a development
/// build's files), `null` for the system's.
#[derive(Debug, Default)]
pub struct Accounts;

impl<A: 'static> Extension<A> for Accounts {
	#[cfg(not(target_arch = "wasm32"))]
	fn commands(&self) -> Option<CommandSet> {
		Some(COMMANDS)
	}

	#[cfg(not(target_arch = "wasm32"))]
	fn command(
		&mut self,
		_driver: &mut dyn Driver,
		_line: &str,
		words: &[Token],
	) -> Result<Option<Json>, String> {
		let a = Args::new(words).ok_or_else(|| String::from("an empty line"))?;
		match a.head {
			"secrets" => {
				a.arity(0)?;
				Ok(Some(crate::secrets().json()))
			},
			head => Err(format!("{head}: not a secrets command")),
		}
	}
}
