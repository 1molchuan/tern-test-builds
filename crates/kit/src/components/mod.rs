//! Reusable components mirroring the page's DOM and CSS classes. The contract
//! (DOM, props, handles) is `plan/kit-contract.md`.

mod avatar;
mod badge;
mod button;
mod diagram;
mod kbd;
mod markdown;
mod menu;
mod nav;
mod search;
mod segmented;
mod status;
mod toast;

pub use self::{
	avatar::*, badge::*, button::*, diagram::*, kbd::*, markdown::*, menu::*, nav::*, search::*,
	segmented::*, status::*, toast::*,
};
