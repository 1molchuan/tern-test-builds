//! The phone pill's changes chip ([`crate::file::FileView::set_touch`]):
//! `● 3 changes` in the warn tone with ‹ › stepping the hunks, where the
//! desktop's chip reads `3 vs index`.

use stencil_code::Feel;
use stencil_i18n::tr;
use stencil_icons::Icon;
use stencil_ui::{NodeId, Ui, ui};

use crate::{EditorHost, file::step_change};

/// Mounts the hunk steppers (`.ed-ph.ed-ph-steps`: only the pill shows
/// them) into `parent` before `before`.
pub fn mount_steps<A: EditorHost>(
	ui: &mut Ui<A>,
	id: u64,
	parent: NodeId,
	before: NodeId,
) -> NodeId {
	let r = ui!(ui, parent =>
		<span class="ed-ph ed-ph-steps"
			on:pointerdown={|_app: &mut A, ev| ev.stop()}>
			<button class="ed-ph-step tp-press tp-btn" aria-label={tr!("file_git.previous")}
				on:click={move |app: &mut A, _| step(app, id, true)}><i:chev-up/></button>
			<button class="ed-ph-step next tp-press tp-btn" aria-label={tr!("file_git.next")}
				on:click={move |app: &mut A, _| step(app, id, false)}><i:chev-up/></button>
		</span>
	);
	ui.insert_before(parent, r.root, Some(before));
	ui.set_attr(r.root, "hidden", true);
	r.root
}

/// Fills the chip for `n` changes in the pill's words.
pub fn fill_chip<A: 'static>(ui: &mut Ui<A>, chip: NodeId, n: usize) {
	ui.set_attr(chip, "title", tr!("file_git.phone_hint", count = n));
	ui!(ui, chip => <span class="ed-chip-dot" aria-hidden="true">"●"</span>);
	ui!(ui, chip => <span class="ed-chip-n">{n.to_string()}</span>);
	ui!(ui, chip => <span>{tr!("file_git.change", count = n)}</span>);
}

/// ‹ ›: the previous or next hunk, a discrete step (Selection).
fn step<A: EditorHost>(app: &mut A, id: u64, back: bool) {
	step_change(app, id, back);
	app.feel(Feel::Selection);
}
