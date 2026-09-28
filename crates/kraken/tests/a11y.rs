//! Every golden names every control: no unnamed buttons, tabs, links or
//! fields, and every icon-only button has a `title` tooltip.

#[test]
fn goldens_name_every_control() {
	stencil_window::audit::check_goldens::<stencil_kraken::view::Kraken>();
}
