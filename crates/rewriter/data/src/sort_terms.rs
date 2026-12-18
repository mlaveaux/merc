use std::fmt;
use std::ops::Deref;

use delegate::delegate;

use merc_aterm::ATerm;
use merc_aterm::ATermArgs;
use merc_aterm::ATermIndex;
use merc_aterm::ATermList;
use merc_aterm::ATermRef;
use merc_aterm::ATermString;
use merc_aterm::Markable;
use merc_aterm::Symb;
use merc_aterm::SymbolRef;
use merc_aterm::Term;
use merc_aterm::TermIterator;
use merc_aterm::Transmutable;
use merc_aterm::storage::Marker;
use merc_macros::merc_derive_terms;
use merc_macros::merc_ignore;
use merc_macros::merc_term;

use crate::DATA_SYMBOLS;
use crate::is_basic_sort;
use crate::is_container_sort;
use crate::is_function_sort;
use crate::is_no_value;
use crate::is_sort_alias;
use crate::is_sort_expression;
use crate::is_struct_constructor;
use crate::is_struct_projection;
use crate::is_structured_sort;

/// This module is only used internally to run the proc macro.
#[merc_derive_terms]
mod inner {
    use super::*;

    #[merc_term(is_sort_expression)]
    pub struct SortExpression {
        term: ATerm,
    }

    impl SortExpression {
        /// Returns the name of the sort.
        pub fn name(&self) -> &str {
            self.term.arg(0).get_head_symbol().name()
        }

        /// Creates a basic sort with the unknown value.
        pub fn unknown_sort() -> SortExpression {
            DATA_SYMBOLS.with_borrow(|ds| SortExpression {
                term: ATerm::with_args(ds.basic_sort_symbol.deref(), &[ATermString::new("@no_value@")]).protect(),
            })
        }
    }

    impl fmt::Display for SortExpression {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            // `name()` only makes sense for a basic sort: it reads `arg(0)` as
            // an identifier, which for a `SortArrow`/`SortCons` term is really
            // the domain list/container-kind tag, not a name.
            if is_basic_sort(&self.term) {
                write!(f, "{}", self.name())
            } else if is_function_sort(&self.term) {
                write!(f, "{}", SortArrowRef::from(self.term.copy()))
            } else if is_container_sort(&self.term) {
                write!(f, "{}", SortConsRef::from(self.term.copy()))
            } else if is_structured_sort(&self.term) {
                write!(f, "{}", SortStructRef::from(self.term.copy()))
            } else {
                write!(f, "{}", self.term)
            }
        }
    }

    #[merc_term(is_basic_sort)]
    pub struct BasicSort {
        term: ATerm,
    }

    impl BasicSort {
        /// Creates a basic sort with the given name (`Bool`, `Pos`, `Nat`, `Int`,
        /// `Real`, or a declared sort's name).
        #[merc_ignore]
        pub fn new<N: Into<ATermString>>(name: N) -> BasicSort {
            DATA_SYMBOLS.with_borrow(|ds| BasicSort {
                term: ATerm::with_args(ds.basic_sort_symbol.deref(), &[name.into()]).protect(),
            })
        }

        /// Returns the name of the sort.
        pub fn name(&self) -> &str {
            self.term.arg(0).get_head_symbol().name()
        }
    }

    impl fmt::Display for BasicSort {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{}", self.name())
        }
    }

    /// A function sort `domain_0 # ... # domain_n -> codomain` (mCRL2's `SortArrow`).
    #[merc_term(is_function_sort)]
    pub struct SortArrow {
        term: ATerm,
    }

    impl SortArrow {
        /// Builds the function sort `domain -> codomain`, `domain` a proper
        /// aterm list).
        #[merc_ignore]
        pub fn new(domain: &[SortExpression], codomain: &SortExpression) -> SortArrow {
            DATA_SYMBOLS.with_borrow(|ds| {
                let domain_list: ATermList<SortExpression> = ATermList::from_double_iter(domain.iter().cloned());
                let args: [ATerm; 2] = [domain_list.into(), codomain.clone().into()];
                SortArrow {
                    term: ATerm::with_args(ds.function_sort_symbol.deref(), &args).protect(),
                }
            })
        }

        /// Builds the function sort `domain -> codomain` from an iterator over the domain sorts.
        #[merc_ignore]
        pub fn with_iter<I>(domain: I, codomain: &SortExpression) -> SortArrow
        where
            I: IntoIterator<Item = SortExpression>,
        {
            // A list is built from its last element, so a forward iterator is buffered first.
            let domain: Vec<SortExpression> = domain.into_iter().collect();
            SortArrow::new(&domain, codomain)
        }

        /// Returns the domain sorts, in declaration order.
        pub fn domain(&self) -> ATermList<SortExpression> {
            self.term.arg(0).into()
        }

        /// Returns the codomain (result) sort.
        pub fn codomain(&self) -> SortExpressionRef<'_> {
            self.term.arg(1).into()
        }
    }

    impl fmt::Display for SortArrow {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{} -> {}", self.domain(), self.codomain())
        }
    }

    /// The kind of a container sort, the first argument of a `SortCons` rather
    /// than encoded in its symbol name.
    #[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
    pub enum ContainerSortKind {
        List,
        Set,
        Bag,
        FSet,
        FBag,
    }

    #[merc_ignore]
    impl fmt::Display for ContainerSortKind {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(match self {
                ContainerSortKind::List => "List",
                ContainerSortKind::Set => "Set",
                ContainerSortKind::Bag => "Bag",
                ContainerSortKind::FSet => "FSet",
                ContainerSortKind::FBag => "FBag",
            })
        }
    }

    #[merc_ignore]
    impl ContainerSortKind {
        fn to_term(self) -> ATerm {
            DATA_SYMBOLS.with_borrow(|ds| {
                let symbol = match self {
                    ContainerSortKind::List => ds.list_container_symbol.deref(),
                    ContainerSortKind::Set => ds.set_container_symbol.deref(),
                    ContainerSortKind::Bag => ds.bag_container_symbol.deref(),
                    ContainerSortKind::FSet => ds.fset_container_symbol.deref(),
                    ContainerSortKind::FBag => ds.fbag_container_symbol.deref(),
                };
                ATerm::constant(symbol)
            })
        }

        /// The inverse of [`Self::to_term`]: reads the kind back from the
        /// leaf term stored as a `SortCons`'s first argument.
        fn from_term<'a, 'b, T: Term<'a, 'b>>(term: &'b T) -> ContainerSortKind {
            DATA_SYMBOLS.with_borrow(|ds| {
                let symbol = term.get_head_symbol();
                if symbol == ds.list_container_symbol.copy() {
                    ContainerSortKind::List
                } else if symbol == ds.set_container_symbol.copy() {
                    ContainerSortKind::Set
                } else if symbol == ds.bag_container_symbol.copy() {
                    ContainerSortKind::Bag
                } else if symbol == ds.fset_container_symbol.copy() {
                    ContainerSortKind::FSet
                } else if symbol == ds.fbag_container_symbol.copy() {
                    ContainerSortKind::FBag
                } else {
                    unreachable!("not a container-kind term")
                }
            })
        }
    }

    /// A container sort `kind(element)`, e.g. `List(Nat)`.
    #[merc_term(is_container_sort)]
    pub struct SortCons {
        term: ATerm,
    }

    impl SortCons {
        #[merc_ignore]
        pub fn new(kind: ContainerSortKind, element: SortExpression) -> SortCons {
            DATA_SYMBOLS.with_borrow(|ds| {
                let args: [ATerm; 2] = [kind.to_term(), element.into()];
                SortCons {
                    term: ATerm::with_args(ds.container_sort_symbol.deref(), &args).protect(),
                }
            })
        }

        /// Returns the sort of the container's elements.
        pub fn element_sort(&self) -> SortExpressionRef<'_> {
            self.term.arg(1).into()
        }

        /// Returns the kind of container (`List`, `Set`, `Bag`, `FSet`, `FBag`).
        pub fn kind(&self) -> ContainerSortKind {
            ContainerSortKind::from_term(&self.term.arg(0))
        }
    }

    impl fmt::Display for SortCons {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{}({})", self.kind(), self.element_sort())
        }
    }

    /// A structured sort `struct c_0 | ... | c_n` (mCRL2's `SortStruct`).
    #[merc_term(is_structured_sort)]
    pub struct SortStruct {
        term: ATerm,
    }

    impl SortStruct {
        /// Builds the structured sort with the given constructors.
        #[merc_ignore]
        pub fn new(constructors: &[StructCons]) -> SortStruct {
            DATA_SYMBOLS.with_borrow(|ds| {
                let constructors: ATermList<StructCons> = ATermList::from_double_iter(constructors.iter().cloned());
                let args: [ATerm; 1] = [constructors.into()];
                SortStruct {
                    term: ATerm::with_args(ds.structured_sort_symbol.deref(), &args).protect(),
                }
            })
        }

        /// Returns the constructors, in declaration order.
        pub fn constructors(&self) -> ATermList<StructCons> {
            self.term.arg(0).into()
        }
    }

    impl fmt::Display for SortStruct {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "struct ")?;
            for (index, constructor) in self.constructors().iter().enumerate() {
                if index > 0 {
                    write!(f, " | ")?;
                }
                write!(f, "{constructor}")?;
            }
            Ok(())
        }
    }

    /// A constructor `name(p_0: S_0, ..., p_n: S_n)?recogniser` of a [`SortStruct`] (mCRL2's
    /// `StructCons`).
    #[merc_term(is_struct_constructor)]
    pub struct StructCons {
        term: ATerm,
    }

    impl StructCons {
        /// Builds the constructor `name` with the given arguments and optional recogniser.
        #[merc_ignore]
        pub fn new(name: &str, projections: &[StructProj], recogniser: Option<&str>) -> StructCons {
            DATA_SYMBOLS.with_borrow(|ds| {
                let projections: ATermList<StructProj> = ATermList::from_double_iter(projections.iter().cloned());
                let args: [ATerm; 3] = [
                    ATermString::new(name).into(),
                    projections.into(),
                    // The mCRL2 parser stores the empty string for an absent name.
                    ATermString::new(recogniser.unwrap_or_default()).into(),
                ];
                StructCons {
                    term: ATerm::with_args(ds.struct_constructor_symbol.deref(), &args).protect(),
                }
            })
        }

        /// Returns the name of the constructor.
        pub fn name(&self) -> &str {
            self.term.arg(0).get_head_symbol().name()
        }

        /// Returns the arguments, in declaration order.
        pub fn projections(&self) -> ATermList<StructProj> {
            self.term.arg(1).into()
        }

        /// Returns the name of the recogniser, if it has one.
        pub fn recogniser(&self) -> Option<&str> {
            let recogniser = self.term.arg(2);
            let name = recogniser.get_head_symbol().name();
            // mCRL2 uses both the empty string and `@NoValue` for an absent name.
            (!name.is_empty() && !is_no_value(&recogniser)).then_some(name)
        }
    }

    impl fmt::Display for StructCons {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{}", self.name())?;
            for (index, projection) in self.projections().iter().enumerate() {
                write!(f, "{}{projection}", if index == 0 { "(" } else { ", " })?;
            }
            if !self.projections().is_empty() {
                write!(f, ")")?;
            }
            if let Some(recogniser) = self.recogniser() {
                write!(f, "?{recogniser}")?;
            }
            Ok(())
        }
    }

    /// An argument `name: sort` of a [`StructCons`], where the name is that of its projection
    /// (mCRL2's `StructProj`).
    #[merc_term(is_struct_projection)]
    pub struct StructProj {
        term: ATerm,
    }

    impl StructProj {
        /// Builds the argument of the given sort, with an optional projection.
        #[merc_ignore]
        pub fn new(name: Option<&str>, sort: SortExpression) -> StructProj {
            DATA_SYMBOLS.with_borrow(|ds| {
                // The mCRL2 parser stores the empty string for an absent name.
                let args: [ATerm; 2] = [ATermString::new(name.unwrap_or_default()).into(), sort.into()];
                StructProj {
                    term: ATerm::with_args(ds.struct_projection_symbol.deref(), &args).protect(),
                }
            })
        }

        /// Returns the name of the projection, if it has one.
        pub fn name(&self) -> Option<&str> {
            let projection = self.term.arg(0);
            let name = projection.get_head_symbol().name();
            // mCRL2 uses both the empty string and `@NoValue` for an absent name.
            (!name.is_empty() && !is_no_value(&projection)).then_some(name)
        }

        /// Returns the sort of the argument.
        pub fn sort(&self) -> SortExpressionRef<'_> {
            self.term.arg(1).into()
        }
    }

    impl fmt::Display for StructProj {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            if let Some(name) = self.name() {
                write!(f, "{name}: ")?;
            }
            write!(f, "{}", self.sort())
        }
    }

    /// A sort alias `name = reference` (mCRL2's `SortRef`), e.g. `sort D = List(Nat);`.
    #[merc_term(is_sort_alias)]
    pub struct SortAlias {
        term: ATerm,
    }

    impl SortAlias {
        /// Builds the alias `name = reference`.
        #[merc_ignore]
        pub fn new(name: BasicSort, reference: SortExpression) -> SortAlias {
            DATA_SYMBOLS.with_borrow(|ds| {
                let args: [ATerm; 2] = [name.into(), reference.into()];
                SortAlias {
                    term: ATerm::with_args(ds.sort_alias_symbol.deref(), &args).protect(),
                }
            })
        }

        /// Returns the name being aliased.
        pub fn name(&self) -> BasicSortRef<'_> {
            self.term.arg(0).into()
        }

        /// Returns the sort the name refers to.
        pub fn reference(&self) -> SortExpressionRef<'_> {
            self.term.arg(1).into()
        }
    }

    impl fmt::Display for SortAlias {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{} = {}", self.name(), self.reference())
        }
    }

    #[merc_ignore]
    impl From<BasicSort> for SortExpression {
        fn from(value: BasicSort) -> Self {
            value.term.into()
        }
    }

    #[merc_ignore]
    impl From<SortArrow> for SortExpression {
        fn from(value: SortArrow) -> Self {
            value.term.into()
        }
    }

    #[merc_ignore]
    impl From<SortCons> for SortExpression {
        fn from(value: SortCons) -> Self {
            value.term.into()
        }
    }

    #[merc_ignore]
    impl From<SortStruct> for SortExpression {
        fn from(value: SortStruct) -> Self {
            value.term.into()
        }
    }
}

pub use inner::BasicSort;
pub use inner::BasicSortRef;
pub use inner::ContainerSortKind;
pub use inner::SortAlias;
pub use inner::SortArrow;
pub use inner::SortArrowRef;
pub use inner::SortCons;
pub use inner::SortConsRef;
pub use inner::SortExpression;
pub use inner::SortExpressionRef;
pub use inner::SortStruct;
pub use inner::SortStructRef;
pub use inner::StructCons;
pub use inner::StructConsRef;
pub use inner::StructProj;
pub use inner::StructProjRef;

#[cfg(test)]
mod tests {
    use super::BasicSort;
    use super::ContainerSortKind;
    use super::SortAlias;
    use super::SortArrow;
    use super::SortCons;
    use super::SortExpression;
    use super::SortStruct;
    use super::StructCons;
    use super::StructProj;
    use super::is_container_sort;
    use super::is_function_sort;
    use super::is_sort_expression;
    use crate::is_basic_sort;
    use crate::is_sort_alias;
    use crate::is_structured_sort;
    use crate::no_value;

    fn basic(name: &str) -> SortExpression {
        BasicSort::new(name).into()
    }

    #[test]
    fn test_unknown_sort() {
        let sort = SortExpression::unknown_sort();
        assert_eq!(sort.name(), "@no_value@");
        assert_eq!(format!("{sort}"), "@no_value@");
        assert!(is_sort_expression(&sort));
    }

    #[test]
    fn test_sort_arrow() {
        let domain = [basic("Nat"), basic("Bool")];
        let arrow = SortArrow::new(&domain, &basic("Bool"));

        assert!(is_function_sort(&arrow));
        assert!(!is_basic_sort(&arrow));
        assert_eq!(arrow.domain().to_vec(), domain);
        assert_eq!(arrow.codomain().protect(), basic("Bool"));

        let sort: SortExpression = arrow.into();
        assert!(is_sort_expression(&sort));
    }

    #[test]
    fn test_sort_cons() {
        let list_nat = SortCons::new(ContainerSortKind::List, basic("Nat"));

        assert!(is_container_sort(&list_nat));
        assert_eq!(list_nat.element_sort().protect(), basic("Nat"));
        assert_eq!(list_nat.kind(), ContainerSortKind::List);
        assert_eq!(format!("{list_nat}"), "List(Nat)");

        let sort: SortExpression = list_nat.into();
        assert!(is_sort_expression(&sort));
    }

    #[test]
    fn test_sort_cons_kind_round_trips_for_every_variant() {
        for (kind, keyword) in [
            (ContainerSortKind::List, "List"),
            (ContainerSortKind::Set, "Set"),
            (ContainerSortKind::Bag, "Bag"),
            (ContainerSortKind::FSet, "FSet"),
            (ContainerSortKind::FBag, "FBag"),
        ] {
            let cons = SortCons::new(kind, basic("Nat"));
            assert_eq!(cons.kind(), kind);
            assert_eq!(format!("{cons}"), format!("{keyword}(Nat)"));
        }
    }

    #[test]
    fn test_sort_struct() {
        let projections = [
            StructProj::new(Some("p"), basic("Nat")),
            StructProj::new(None, basic("Bool")),
        ];
        let constructors = [
            StructCons::new("c", &projections, Some("is_c")),
            StructCons::new("d", &[], None),
        ];
        let sort = SortStruct::new(&constructors);

        assert!(is_structured_sort(&sort));
        assert_eq!(sort.constructors().to_vec(), constructors);
        assert_eq!(constructors[0].name(), "c");
        assert_eq!(constructors[0].projections().to_vec(), projections);
        assert_eq!(constructors[0].recogniser(), Some("is_c"));
        assert_eq!(constructors[1].recogniser(), None);
        assert_eq!(projections[0].name(), Some("p"));
        assert_eq!(projections[0].sort().protect(), basic("Nat"));
        assert_eq!(projections[1].name(), None);

        let sort: SortExpression = sort.into();
        assert!(is_sort_expression(&sort));
        assert_eq!(sort.to_string(), "struct c(p: Nat, Bool)?is_c | d");
    }

    /// mCRL2 also stores `@NoValue` for an absent name.
    #[test]
    fn test_no_value_is_an_absent_name() {
        let no_value = no_value();
        assert_eq!(StructProj::new(Some(no_value.value()), basic("Nat")).name(), None);
        assert_eq!(StructCons::new("c", &[], Some(no_value.value())).recogniser(), None);
    }

    #[test]
    fn test_sort_alias() {
        let alias = SortAlias::new(BasicSort::new("D"), basic("Nat"));

        assert!(is_sort_alias(&alias));
        assert_eq!(alias.name().protect(), BasicSort::new("D"));
        assert_eq!(alias.reference().protect(), basic("Nat"));
        assert_eq!(format!("{alias}"), "D = Nat");
    }
}
