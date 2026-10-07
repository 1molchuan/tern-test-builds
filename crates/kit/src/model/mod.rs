//! 3D models (OBJ, PLY, VRML97/X3D Classic, STL, glTF, FBX, USD, 3DS) as
//! elements.
//!
//! [`ModelStage`] draws a model with orbit controls, and [`build`] turns a
//! parsed [`stencil_mesh::Mesh`] (and the [`Textures`] its materials' maps
//! decoded to, by material and slot) into the GPU
//! [`stencil_ui::gfx::Model`] a stage shows.
//!
//! The file viewer (`stencil-editor`) and assistant markdown's model fences
//! share both: a mesh parses on a worker, [`build`] runs there too, and the
//! stage on the UI thread only frames and draws what arrives. `fence` keeps
//! the streaming state of markdown's ```` ```obj ```` / ```` ```ply ```` /
//! ```` ```wrl ```` fences ([`settle_models`] waits for it).
//! ```ignore
//! let stage = ModelStage::new(Wheel::Capture);
//! stage.mount(ui, node);
//! let mesh = stencil_mesh::parse(Format::Obj, bytes, Input::Complete, &Files::default())?;
//! let model = build(&mesh, &Textures::default());
//! stage.show(ui, Some(Arc::new(model)), mesh.viewpoint);
//! ```

mod build;
pub(crate) mod fence;
mod stage;

pub use self::{
	build::{Texture, Textures, build},
	fence::settle_models,
	stage::{ModelStage, Wheel},
};
