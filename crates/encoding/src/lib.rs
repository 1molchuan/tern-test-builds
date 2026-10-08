//! Binary-to-text encodings for the workspace, one module per encoding, so
//! every crate shares the fastest implementation and its lenient variants
//! instead of growing its own.
//!
//! - [`base64`]: SIMD engines per configuration, [`base64::decode_lenient`] and
//!   [`base64::decode_forgiving`].
//! - [`hex`]: SIMD encoders and strict decoders, appending and fixed-size
//!   variants.

pub mod base64;
pub mod hex;
