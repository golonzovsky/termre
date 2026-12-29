//! termre's PDF engine, in Rust. The modules mirror `re/*.blood`; the C interface in `cabi` is the one in `re.h`.
pub mod cabi;
pub mod ccitt;
pub mod cff;
pub mod doc;
pub mod extract;
pub mod font;
pub mod image;
pub mod jbig2;
pub mod lex;
pub mod names;
pub mod nav;
pub mod raster;
pub mod render;
pub mod shade;
pub mod text;
pub mod type1;
#[cfg(test)]
mod render_tests;
