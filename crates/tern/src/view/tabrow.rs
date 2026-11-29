//! Shared tab-row chrome and layout-specific content slots.

use stencil_i18n::tr;
use stencil_kit::{NavGroup, NavGroupHandle, NavRow};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, NodeId, Ui, ui};

use super::Tern;

/// The layout hosting a tab row.
pub(super) enum Layout {
	Bar,
	Vertical,
	Phone,
	Overview,
	Tmux,
}

/// The mounted row and its layout-specific slots.
pub(super) enum Row {
	Bar {
		root:   NodeId,
		icon:   NodeId,
		title:  NodeId,
		sub:    NodeId,
		limits: NodeId,
		meta:   NodeId,
	},
	Vertical(stencil_kit::NavRowHandle),
	Phone {
		root:  NodeId,
		icon:  NodeId,
		title: NodeId,
		sub:   NodeId,
	},
	Overview {
		root:  NodeId,
		view:  NodeId,
		title: NodeId,
		meta:  NodeId,
	},
	Tmux {
		root:  NodeId,
		title: NodeId,
		meta:  NodeId,
	},
}

/// Session group layouts, with a caller-supplied vertical group and heading
/// slots.
pub(super) enum GroupLayout<'a> {
	Vertical(NavGroup<Tern>),
	Phone { name: &'a str, count: usize, current: bool },
	Overview { name: &'a str, counts: &'a str },
}

/// The nodes exposed by a session group.
pub(super) enum Group {
	Vertical(NavGroupHandle),
	Phone {
		tabs:   NodeId,
		select: NodeId,
		add:    NodeId,
	},
	Overview {
		root:    NodeId,
		tabs:    NodeId,
		current: NodeId,
		machine: NodeId,
		dot:     NodeId,
		host:    NodeId,
	},
}

/// Mounts a session heading and the container for its tab rows.
pub(super) fn group(ui: &mut Ui<Tern>, parent: NodeId, layout: GroupLayout<'_>) -> Group {
	match layout {
		GroupLayout::Vertical(group) => Group::Vertical(group.mount(ui, parent)),
		GroupLayout::Phone { name, count, current } => {
			let r = ui!(ui, parent =>
				<section class="dw-space" class:on={current}>
					<div class="dw-sh">
						<button ref=select class="dw-sn" aria-current={if current { "true" } else { "false" }}>
							<span class="lbl">{name.to_owned()}</span>
							<span class="meta">{count.to_string()}</span>
							<span class="dw-chev" aria-hidden="true"><i:chev/></span>
						</button>
						<button ref=add class="icon-btn dw-sadd" aria-label={tr!(
							"stage.tabrow.new_tab_in",
							name = AsRef::<str>::as_ref(&name),
						)}
							title={tr!(
								"stage.tabrow.new_tab_in",
								name = AsRef::<str>::as_ref(&name),
							)}><i:plus/></button>
					</div>
					<div ref=tabs class="dw-tabs" role="list"/>
				</section>
			);
			Group::Phone { tabs: r.tabs, select: r.select, add: r.add }
		},
		GroupLayout::Overview { name, counts } => {
			let r = ui!(ui, parent =>
				<section class="tp-group" aria-label={tr!(
					"stage.tabrow.session",
					name = AsRef::<str>::as_ref(&name),
				)}>
					<h3 class="tp-gh">
						<span class="tp-gn">{name.to_owned()}</span>
						<span ref=current class="tp-gc">{tr!("stage.tabrow.current")}</span>
						<span ref=machine class="tp-gm">
							<span ref=dot aria-hidden="true"/><span ref=host class="nm"/>
						</span>
						<span class="tp-gk">{counts.to_owned()}</span>
					</h3>
					<div ref=tabs class="tp-tabs"/>
				</section>
			);
			Group::Overview {
				root:    r.root,
				tabs:    r.tabs,
				current: r.current,
				machine: r.machine,
				dot:     r.dot,
				host:    r.host,
			}
		},
	}
}

/// Mounts a row; callers own its content, state, actions and layout-specific
/// hooks.
pub(super) fn mount(ui: &mut Ui<Tern>, parent: NodeId, layout: Layout) -> Row {
	match layout {
		Layout::Bar => {
			let r = ui!(ui, parent =>
				<button class="tt kit-tab" role="tab">
					<span ref=icon class="fc" aria-hidden="true"/>
					<span class="tx"><span ref=title class="nm"/><span ref=sub class="sub"/></span>
					<span ref=limits class="tn-lim" aria-hidden="true" hidden><i:gauge/></span>
					<span ref=meta class="mk"/>
					<span class="tn-tc" aria-hidden="true"/>
				</button>
			);
			Row::Bar {
				root:   r.root,
				icon:   r.icon,
				title:  r.title,
				sub:    r.sub,
				limits: r.limits,
				meta:   r.meta,
			}
		},
		Layout::Vertical => Row::Vertical(NavRow::<Tern>::default().label("").mount(ui, parent)),
		Layout::Phone => {
			let r = ui!(ui, parent =>
				<button class="dw-tab" role="listitem">
					<span ref=icon class="dw-dk"/>
					<span class="dw-tx"><span ref=title class="dw-tt"/><span ref=sub class="dw-sub"/></span>
					<span class="tn-tc" aria-hidden="true"/>
				</button>
			);
			Row::Phone { root: r.root, icon: r.icon, title: r.title, sub: r.sub }
		},
		Layout::Overview => {
			let r = ui!(ui, parent =>
				<div class="tp-tab" role="group">
					<div ref=view class="tp-tv"/>
					<div class="tp-cap">
						<span class="tn-tc" aria-hidden="true"/>
						<span ref=title class="tp-t"/><span ref=meta class="tp-ck"/>
					</div>
				</div>
			);
			Row::Overview { root: r.root, view: r.view, title: r.title, meta: r.meta }
		},
		Layout::Tmux => {
			let r = ui!(ui, parent =>
				<button class="tn-tmux-win"><span ref=title class="tn-tmux-lbl"/><span ref=meta class="tn-tmux-fl"/></button>
			);
			Row::Tmux { root: r.root, title: r.title, meta: r.meta }
		},
	}
}
