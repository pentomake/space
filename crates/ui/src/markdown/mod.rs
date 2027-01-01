pub(crate) mod inline_code_links;
mod link_destination;
mod link_interaction;
mod link_presentation;
pub mod links;
pub(crate) mod math;
pub use space_markdown::{mend, parser};
pub mod render;
pub mod selection;
pub mod veil;

pub use parser::{
    Block, BlockTree, IncrementalParser, InlineRun, InlineStyle, parse_full, parse_message,
};

pub mod mermaid;
pub(crate) mod mermaid_cache;
