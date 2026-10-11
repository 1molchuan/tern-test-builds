//! 3D models (OBJ, PLY, VRML97/X3D Classic, STL, glTF, FBX, USD, 3DS) as
//! elements.
//!
//! [`ModelStage`] draws a model with orbit controls, or runs a live VRML
//! scene ([`stencil_mesh::vrml::World`]) with its animation, sensors,
//! viewpoints and navigation ([`Navigate`]); [`build`] turns a parsed
//! [`stencil_mesh::Mesh`] (and the [`Textures`] its maps and panoramas
//! decoded to) into the [`Built`] GPU model and the state it draws under.
//!
//! The file viewer (`stencil-editor`) and assistant markdown's model fences
//! share both: a mesh parses on a worker, [`build`] runs there too, and the
//! stage on the UI thread only frames and draws what arrives. `fence` keeps
//! the streaming state of markdown's ```` ```obj ```` / ```` ```ply ```` /
//! ```` ```wrl ```` fences ([`settle_models`] waits for it).
//! ```ignore
//! let stage = ModelStage::new(Wheel::Capture);
//! stage.mount(ui, node);
//! let mesh = stencil_mesh::parse(Format::Obj, bytes, Input::Complete,
//! &Files::default())?; let built = build(&mesh, &Textures::default());
//! stage.show(ui, Some(built), mesh.viewpoint);
//! ```

mod build;
pub(crate) mod fence;
mod fonts;
mod stage;
mod walk;

pub use self::{
	build::{Built, Texture, Textures, build},
	fence::settle_models,
	fonts::ModelFonts,
	stage::{ModelStage, Navigate, Wheel, set_wall_clock},
};
