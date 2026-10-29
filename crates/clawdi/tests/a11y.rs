//! Every golden (the pet's and its windows') names every control: no
//! unnamed buttons or fields, and every icon-only button has a `title`
//! tooltip.

#[test]
fn goldens_name_every_control() {
	stencil_harness::audit::check_goldens::<stencil_clawdi::pet::Pet>(
		stencil_harness::audit::Shard::ALL,
		&[],
	);
}
