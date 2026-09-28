//! Tern: a native multiplexing terminal on the Stencil engine and design
//! system.
//!
//! Tabs of split panes, each a shell on a pseudoterminal parsed by
//! `stencil-term` and drawn by `stencil-termview`, in the kit's inverted-L
//! shell: tabs and panes in the sidebar, the focused pane's directory and
//! running command in the topbar, a ⌘K palette over every command, find in
//! scrollback, shell-integration alerts (bells and long commands finishing
//! out of sight) and keyboard control of splits, focus and zoom.
//!
//! [`layout`] is the split tree, [`session`] the tabs, panes and their
//! programs, [`profile`] the baked-in setup (font, colours, glass,
//! shell), [`settings`] what persists, [`view`] the document.

pub mod layout;
pub mod profile;
pub mod session;
pub mod settings;
pub mod view;
