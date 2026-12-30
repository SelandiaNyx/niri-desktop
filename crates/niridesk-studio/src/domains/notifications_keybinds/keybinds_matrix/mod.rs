//! Shortcuts in Domain 9. The matrix uses a public, argument-free index.
//! Personal commands stay in the explicit editor and never enter Ctrl+K.
//! Editing is delegated to the reviewed single-leaf transaction in sys.

mod card;
mod matrix_render;
pub(super) use card::build_keybinds_matrix_card;
