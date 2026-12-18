#![doc = include_str!("../README.md")]

mod aterm;
mod aterm_binary_stream;
mod aterm_builder;
mod aterm_int;
mod aterm_list;
mod aterm_string;
mod concurrent_term_set;
mod garbage_collection_pause;
mod markable;
mod parse_term;
mod protected;
mod random_term;
mod structural_ord;
mod symbol;
mod transmutable;

pub mod storage;

pub(crate) use aterm_int::*;
pub(crate) use aterm_list::*;
pub(crate) use garbage_collection_pause::is_garbage_collection_paused;
pub(crate) use parse_term::parse_term;
#[cfg(test)]
pub(crate) use random_term::*;

// Public API re-exports.
pub use aterm::ATerm;
pub use aterm::ATermArgs;
pub use aterm::ATermIndex;
pub use aterm::ATermRef;
pub use aterm::ATermSend;
pub use aterm::Return;
pub use aterm::Term;
pub use aterm::TermIterator;
pub use aterm_binary_stream::ATermRead;
pub use aterm_binary_stream::ATermStreamable;
pub use aterm_binary_stream::ATermWrite;
pub use aterm_binary_stream::BinaryATermReader;
pub use aterm_binary_stream::BinaryATermWriter;
pub use aterm_builder::ApplyContext;
pub use aterm_builder::ArgStack;
pub use aterm_builder::TermBuilder;
pub use aterm_builder::Yield;
pub use aterm_builder::apply;
pub use aterm_builder::apply_with;
pub use aterm_int::ATermInt;
pub use aterm_int::ATermIntRef;
pub use aterm_int::is_int_term;
pub use aterm_list::ATermList;
pub use aterm_list::ATermListIter;
pub use aterm_list::is_list_term;
pub use aterm_string::ATermString;
pub use aterm_string::ATermStringRef;
pub use concurrent_term_set::ConcurrentTermSet;
pub use concurrent_term_set::ConcurrentTermSetWriter;
pub use garbage_collection_pause::GarbageCollectionPause;
pub use markable::Markable;
pub use parse_term::ParseTermError;
pub use protected::Protected;
pub use protected::ProtectedReadGuard;
pub use protected::ProtectedSend;
pub use protected::ProtectedWriteGuard;
pub use structural_ord::StructuralOrd;
pub use structural_ord::structural_cmp;
pub use symbol::Symb;
pub use symbol::Symbol;
pub use symbol::SymbolIndex;
pub use symbol::SymbolRef;
pub use transmutable::Transmutable;
