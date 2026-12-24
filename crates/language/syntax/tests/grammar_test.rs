use indoc::indoc;
use merc_syntax::DataExpr;
use merc_syntax::MultiAction;
use merc_syntax::StateFrmKind;
use merc_syntax::StateFrmUnaryOp;
use merc_syntax::UntypedDataSpecification;
use pest::Parser;

use merc_syntax::Mcrl2Parser;
use merc_syntax::Rule;
use merc_syntax::SortExpressionKind;
use merc_syntax::UntypedProcessSpecification;
use merc_syntax::UntypedStateFrmSpec;
use merc_syntax::parse_sortexpr;
use merc_utilities::MercError;
use merc_utilities::test_logger;
use test_case::test_case;

/// `DataExprIn`, `DataExprIntDiv`, and `DataExprMod` used to be plain string
/// matches without a negative lookahead (`!Id`). This meant that identifiers
/// whose names *start* with `in`, `div`, or `mod` were incorrectly tokenised
/// as a keyword followed by the rest of the identifier.
#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn keywords_are_not_prefix_of_identifiers() {
    // `index` starts with `in` — must parse as a plain identifier.
    UntypedProcessSpecification::parse("map index: Bool -> Bool;")
        .expect("`index` must not be split into keyword `in` + `dex`");
    // `divides` starts with `div`.
    UntypedProcessSpecification::parse("map divides: Bool -> Bool;")
        .expect("`divides` must not be split into keyword `div` + `ides`");
    // `modern` starts with `mod`.
    UntypedProcessSpecification::parse("map modern: Bool -> Bool;")
        .expect("`modern` must not be split into keyword `mod` + `ern`");
}

/// `Number` used to be a non-atomic rule (`{ ASCII_DIGIT+ }`), which in pest
/// causes implicit whitespace to be absorbed *after* the digits. That meant
/// tokens like `"3 "` could match `Number`, and boundary tests such as
/// `"3 div 2"` could mis-parse because the parser consumed the trailing space
/// as part of the number and left `div` unrecognised as an operator.
#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn number_token_does_not_absorb_whitespace() {
    // A Number followed immediately by a keyword must still parse correctly.
    // Parsing fails on the leading `val(...)` wrapper in a data-specification
    // context, so use a minimal expression that forces a Number-then-keyword
    // boundary: `3 div 2`.
    let parsed = Mcrl2Parser::parse(Rule::Number, "3 extra");
    // The Number rule must match exactly the digit run, not consume the space.
    assert_eq!(
        parsed.unwrap().as_str(),
        "3",
        "Number must not consume trailing whitespace"
    );
}

#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn test_parse_ifthen() {
    let expr = "init a -> b <> b;";

    let result = UntypedProcessSpecification::parse(expr).unwrap();
    assert_eq!(result.to_string(), "\ninit (a -> (b) <> (b));\n");
}

/// `->` binds tighter than `+`: a `then` branch stops at `+` unless an `else` follows, and the
/// `else` branch stops at `+` too.
#[test]
fn test_if_then_else_binds_tighter_than_choice() {
    let parse = |text: &str| {
        UntypedProcessSpecification::parse(text)
            .expect("must parse")
            .to_string()
    };

    assert_eq!(parse("init true -> a + b;"), "\ninit ((true -> (a)) + b);\n");
    assert_eq!(
        parse("init true -> a <> b + c;"),
        "\ninit ((true -> (a) <> (b)) + c);\n"
    );
    assert_eq!(
        parse("init true -> a + b <> c;"),
        "\ninit (true -> ((a + b)) <> (c));\n"
    );
}

/// A long chain of `+`-joined conditional summands parses in linear time. An exponential
/// backtracking grammar makes this test run for minutes instead of failing, so it relies on the
/// test timeout.
#[test]
fn test_long_choice_of_conditions_parses() {
    let summands: Vec<String> = (0..40).map(|i| format!("sum x{i}: Bool. (x{i}) -> a{i}")).collect();

    let spec = UntypedProcessSpecification::parse(&format!("init {};", summands.join(" + "))).expect("must parse");
    assert_eq!(spec.to_string().matches("sum ").count(), 40);
}

#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn test_parse_keywords() {
    let expr = "map or : Boolean # Boolean -> Boolean ;";

    let result = UntypedProcessSpecification::parse(expr).unwrap();
    assert_eq!(
        result.to_string(),
        "map\n   or: ((Boolean # Boolean) -> Boolean);\n\n\n"
    );
}

#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn test_parse_sort_spec() {
    let sort_spec = indoc! {"
        sort D = Bool -> Int -> Bool;
        

        % Test
        F     = struct d1 | d2;
        Error = struct e;
    "};

    let result = UntypedProcessSpecification::parse(sort_spec).unwrap();
    assert_eq!(
        result.to_string(),
        "sort\n   D = (Bool -> (Int -> Bool));\n   F = struct d1 | d2;\n   Error = struct e;\n\n\n"
    );
}

/// A `type_var` block only declares names at the parser level — `merc_syntax` records them in
/// `type_var_declarations` but never itself rewrites a matching identifier occurring in
/// sort-expression position, in a constructor's sort, a map's sort, or a `var`-block binder sort.
/// Every such occurrence still parses as an ordinary [SortExpressionKind::Reference]; rewriting
/// the declared names into [SortExpressionKind::TypeVar] is a semantic pass
/// (`merc_typecheck::resolve_type_var_ids`) that runs later, before type checking, precisely so
/// the parser doesn't need to know which names are in scope as type variables.
#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn test_parse_type_var_spec() {
    let spec = indoc! {"
        type_var S;

        cons []: List(S);
             |>: S # List(S) -> List(S);

        map in: S # List(S) -> Bool;

        var d: S;
            s: List(S);
        eqn in(d, []) = false;
    "};

    let parsed = UntypedProcessSpecification::parse(spec).expect("the type_var spec should parse");
    let data = &parsed.data_specification;

    assert_eq!(data.type_var_declarations.len(), 1);
    assert_eq!(data.type_var_declarations[0].identifier, "S");

    // `|>: S # List(S) -> List(S)`: at the parser level `S` stays a bare `Reference`, both bare
    // and inside `List(...)` — the parser has no notion of `type_var` scoping.
    let cons_sort = &data.constructor_declarations[1].sort;
    let SortExpressionKind::Function { domain, range } = &cons_sort.node else {
        panic!("expected a function sort, got {:?}", cons_sort.node);
    };
    let SortExpressionKind::Product { lhs, rhs } = &domain.node else {
        panic!("expected a product domain, got {:?}", domain.node);
    };
    assert!(matches!(&lhs.node, SortExpressionKind::Reference(name) if name == "S"));
    assert!(is_list_of_reference(rhs, "S"));
    assert!(is_list_of_reference(range, "S"));

    // The `var d: S;` binder sort is left alone the same way.
    assert!(matches!(
        &data.equation_declarations[0].variables[0].sort.node,
        SortExpressionKind::Reference(name) if name == "S"
    ));
}

/// Whether `sort` is `List(Reference(name))`.
fn is_list_of_reference(sort: &merc_syntax::SortExpression, name: &str) -> bool {
    match &sort.node {
        SortExpressionKind::Complex(_, inner) => {
            matches!(&inner.node, SortExpressionKind::Reference(inner_name) if inner_name == name)
        }
        _ => false,
    }
}

#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn test_parse_regular_expression() {
    let spec = "[true++false]true";

    let result = UntypedStateFrmSpec::parse(spec).unwrap();
    assert_eq!(result.to_string(), "\nform [((true)+ + false)]true;\n");
}

/// The condition of a process ends after the `end` that matches its outer `whr`, not after the
/// first `end`.
#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn test_parse_condition_with_nested_where_clauses() {
    UntypedProcessSpecification::parse("act a; init b whr b = c whr c = true end end -> a;")
        .expect("a condition with nested where clauses should parse");
}

#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn test_parse_procexpr() {
    test_logger();

    use indoc::indoc;

    let spec: &str = indoc! {"init
        true -> delta <> delta;
    "};

    let result = UntypedProcessSpecification::parse(spec).unwrap();
    assert_eq!(result.to_string(), "\ninit (true -> (delta) <> (delta));\n");
}

#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn test_parse_statefrm() {
    test_logger();

    use indoc::indoc;

    let spec: &str = indoc! {"<b> <a> exists b: Bool . b && !b"};

    let result = UntypedStateFrmSpec::parse(spec).unwrap();
    assert_eq!(result.to_string(), "\nform <b><a>(exists b: Bool . (b && (! b)));\n");
}

#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn test_sort_precedence() {
    let term = "Bool # Int -> Int -> Bool";

    let sort = parse_sortexpr(Mcrl2Parser::parse(Rule::SortExpr, term).unwrap()).unwrap();
    assert_eq!(sort.to_string(), "((Bool # Int) -> (Int -> Bool))");
}

/// Parses every base data specification shipped in `spec/`; printing is a parse fixpoint.
#[test_case(include_str!("../spec/bool.mcrl2") ; "bool.mcrl2")]
#[test_case(include_str!("../spec/int.mcrl2") ; "int.mcrl2")]
#[test_case(include_str!("../spec/nat.mcrl2") ; "nat.mcrl2")]
#[test_case(include_str!("../spec/pos.mcrl2") ; "pos.mcrl2")]
#[test_case(include_str!("../spec/real.mcrl2") ; "real.mcrl2")]
#[test_case(include_str!("../spec/list.mcrl2") ; "list.mcrl2")]
#[test_case(include_str!("../spec/set.mcrl2") ; "set.mcrl2")]
#[test_case(include_str!("../spec/fset.mcrl2") ; "fset.mcrl2")]
#[test_case(include_str!("../spec/bag.mcrl2") ; "bag.mcrl2")]
#[test_case(include_str!("../spec/fbag.mcrl2") ; "fbag.mcrl2")]
#[cfg_attr(miri, ignore)] // Test is too slow under miri
fn test_data_spec(spec: &str) {
    let printed = UntypedDataSpecification::parse(spec).unwrap().to_string();
    let reparsed = UntypedDataSpecification::parse(&printed).unwrap();
    assert_eq!(reparsed.to_string(), printed, "print/parse is not a fixpoint");
}

/// Parses every machine-number (`*64`) specification, ported from the mCRL2 code-generation `.spec`
/// files; printing is a parse fixpoint.
#[test_case(include_str!("../spec/machine_word.mcrl2") ; "machine_word.mcrl2")]
#[test_case(include_str!("../spec/pos64.mcrl2") ; "pos64.mcrl2")]
#[test_case(include_str!("../spec/nat64.mcrl2") ; "nat64.mcrl2")]
#[test_case(include_str!("../spec/int64.mcrl2") ; "int64.mcrl2")]
#[test_case(include_str!("../spec/real64.mcrl2") ; "real64.mcrl2")]
#[test_case(include_str!("../spec/list64.mcrl2") ; "list64.mcrl2")]
#[test_case(include_str!("../spec/set64.mcrl2") ; "set64.mcrl2")]
#[test_case(include_str!("../spec/fset64.mcrl2") ; "fset64.mcrl2")]
#[test_case(include_str!("../spec/bag64.mcrl2") ; "bag64.mcrl2")]
#[test_case(include_str!("../spec/fbag64.mcrl2") ; "fbag64.mcrl2")]
#[cfg_attr(miri, ignore)] // Test is too slow under miri
fn test_machine_number_spec(spec: &str) {
    let printed = UntypedDataSpecification::parse(spec).unwrap().to_string();
    let reparsed = UntypedDataSpecification::parse(&printed).unwrap();
    assert_eq!(reparsed.to_string(), printed, "print/parse is not a fixpoint");
}

/// `EqnSpec`'s span covers the whole `var ... eqn ...` block.
#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn eqn_spec_span_covers_the_whole_block() {
    let text = "sort D;\nvar x: D;\neqn x = x;";
    let spec = UntypedDataSpecification::parse(text).expect("the specification should parse");
    let eqn_spec = &spec.equation_declarations[0];

    let block = &text[eqn_spec.span.start..eqn_spec.span.end];
    assert_eq!(
        block, "var x: D;\neqn x = x;",
        "span should cover both the `var` and `eqn` sections"
    );
}

/// A block with no `var` section starts its span at `eqn`, not at some earlier declaration.
#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn eqn_spec_span_without_a_var_section_starts_at_eqn() {
    let text = "map f: Bool;\neqn f = true;";
    let spec = UntypedDataSpecification::parse(text).expect("the specification should parse");
    let eqn_spec = &spec.equation_declarations[0];

    let block = &text[eqn_spec.span.start..eqn_spec.span.end];
    assert_eq!(block, "eqn f = true;");
}

/// A grouped declaration (`sort A, B, C;`, and its `cons`/`map`/`var`/`glob`/`act` siblings) gives
/// each identifier its own precise span.
#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn grouped_sort_declarations_get_distinct_precise_spans() {
    let text = "sort A, B, C;";
    let spec = UntypedDataSpecification::parse(text).expect("the specification should parse");
    let spans: Vec<&str> = spec
        .sort_declarations
        .iter()
        .map(|decl| &text[decl.span.start..decl.span.end])
        .collect();
    assert_eq!(spans, ["A", "B", "C"]);
}

/// The `sort A = Bool;` alias form (never grouped — it only ever names one sort) gets a span
/// precisely covering the identifier, not the whole `A = Bool;`.
#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn sort_alias_declaration_span_is_precisely_the_identifier() {
    let text = "sort L = List(Nat);";
    let spec = UntypedDataSpecification::parse(text).expect("the specification should parse");
    let decl = &spec.sort_declarations[0];
    assert_eq!(&text[decl.span.start..decl.span.end], "L");
}

/// A `struct` sort expression's own constructor/projection/recogniser names each get a precise
/// span of their own.
#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn struct_constructor_projection_and_recogniser_get_precise_spans() {
    let text = "sort D = struct c1(a1: Bool, Nat)?is_c1 | c2;";
    let spec = UntypedDataSpecification::parse(text).expect("the specification should parse");
    let merc_syntax::SortExpressionKind::Struct { inner } = &spec.sort_declarations[0].expr.as_ref().unwrap().node
    else {
        panic!("expected a structured sort");
    };

    let c1 = &inner[0];
    assert_eq!(&text[c1.name.span.start..c1.name.span.end], "c1");
    let (a1, _) = &c1.args[0];
    let a1 = a1.as_ref().expect("the first argument names its projection");
    assert_eq!(&text[a1.span.start..a1.span.end], "a1");
    let (anonymous, _) = &c1.args[1];
    assert!(anonymous.is_none(), "the second argument has no projection name");
    let is_c1 = c1.recogniser.as_ref().expect("c1 declares a recogniser");
    assert_eq!(&text[is_c1.span.start..is_c1.span.end], "is_c1");

    let c2 = &inner[1];
    assert_eq!(&text[c2.name.span.start..c2.name.span.end], "c2");
    assert!(c2.recogniser.is_none());
}

#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn grouped_constructor_declarations_get_distinct_precise_spans() {
    let text = "sort D; cons c1, c2: D;";
    let spec = UntypedDataSpecification::parse(text).expect("the specification should parse");
    let spans: Vec<&str> = spec
        .constructor_declarations
        .iter()
        .map(|decl| &text[decl.identifier.span.start..decl.identifier.span.end])
        .collect();
    assert_eq!(spans, ["c1", "c2"]);
}

/// Each `ActDecl` exploded out of a grouped `act a, b: Bool;` gets its own precise identifier
/// span.
#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn grouped_action_declarations_get_distinct_precise_spans() {
    let text = "act a, b: Bool;";
    let spec = UntypedProcessSpecification::parse(text).expect("the specification should parse");
    let identifier_spans: Vec<&str> = spec
        .action_declarations
        .iter()
        .map(|decl| &text[decl.identifier.span.start..decl.identifier.span.end])
        .collect();
    assert_eq!(identifier_spans, ["a", "b"]);
    for decl in &spec.action_declarations {
        assert_eq!(&text[decl.span.start..decl.span.end], "a, b: Bool;");
    }
}

/// `Assignment` (a process instantiation's `x = e`, as in `P(x = 1)`) carries a span precisely
/// covering the identifier.
#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn assignment_span_is_precisely_the_identifier() {
    let text = "proc P(x: Bool) = delta; init P(x = true);";
    let spec = UntypedProcessSpecification::parse(text).expect("the specification should parse");
    let merc_syntax::ProcessExprKind::Id(_, assignments) = &spec.init.expect("the fixture has an init").node else {
        panic!("expected `init` to be a process instantiation");
    };
    let assignment = &assignments[0];
    assert_eq!(&text[assignment.span.start..assignment.span.end], "x");
}

/// `ProcDecl` carries both its own span and the identifier span.
#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn process_declaration_identifier_span_is_precisely_the_identifier() {
    let text = "proc P(x: Bool) = delta;\nproc Q = tau;\ninit P(true);";
    let spec = UntypedProcessSpecification::parse(text).expect("the specification should parse");
    let identifier_spans: Vec<&str> = spec
        .process_declarations
        .iter()
        .map(|decl| &text[decl.identifier.span.start..decl.identifier.span.end])
        .collect();
    assert_eq!(identifier_spans, ["P", "Q"]);
    let whole_spans: Vec<&str> = spec
        .process_declarations
        .iter()
        .map(|decl| &text[decl.span.start..decl.span.end])
        .collect();
    assert_eq!(whole_spans, ["P(x: Bool) = delta;", "Q = tau;"]);
}

/// `PropVarInst` (`X(0)`) carries both its own span, covering `Id(args)` in full, and its
/// `identifier`'s own span, covering only `Id` — mirroring `ActionName`, so a later pass (hover,
/// go-to-definition) can point at just the name rather than the whole instantiation.
#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn prop_var_inst_identifier_span_is_precisely_the_identifier() {
    let text = "pbes mu X(n: Nat) = val(n == n); init X(0);";
    let pbes = merc_syntax::UntypedPbes::parse(text).expect("the specification should parse");
    assert_eq!(&text[pbes.init.span.start..pbes.init.span.end], "X(0)");
    assert_eq!(
        &text[pbes.init.identifier.span.start..pbes.init.identifier.span.end],
        "X"
    );
}

/// `PropVarDecl` carries both its own span and the identifier span
#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn prop_var_decl_identifier_span_is_precisely_the_identifier() {
    let text = "pbes mu X(n: Nat) = val(n == n) && Y; nu Y = val(true); init X(0);";
    let pbes = merc_syntax::UntypedPbes::parse(text).expect("the specification should parse");
    let identifier_spans: Vec<&str> = pbes
        .equations
        .iter()
        .map(|eqn| &text[eqn.variable.identifier.span.start..eqn.variable.identifier.span.end])
        .collect();
    assert_eq!(identifier_spans, ["X", "Y"]);
    let whole_spans: Vec<&str> = pbes
        .equations
        .iter()
        .map(|eqn| &text[eqn.variable.span.start..eqn.variable.span.end])
        .collect();
    assert_eq!(whole_spans, ["X(n: Nat)", "Y"]);
}

/// `EqnSpec`'s span must not absorb whitespace or a following declaration past its own final
/// `;`.
#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn eqn_spec_span_does_not_absorb_trailing_whitespace() {
    let text = "sort D;\nvar x: D;\neqn x = x;\n\nmap g: D;\n";
    let spec = UntypedDataSpecification::parse(text).expect("the specification should parse");
    let eqn_spec = &spec.equation_declarations[0];

    let block = &text[eqn_spec.span.start..eqn_spec.span.end];
    assert_eq!(block, "var x: D;\neqn x = x;");
}

/// The grammar allows empty allow and comm sets, as written by tools that generate them, so they parse to no entries.
#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn empty_allow_and_comm_sets() {
    assert!(merc_syntax::parse_allow_action_names("{}").unwrap().is_empty());
    assert!(merc_syntax::parse_comm_expr_set("{ }\r\n").unwrap().is_empty());
    assert_eq!(merc_syntax::parse_comm_expr_set("{a|b -> c}").unwrap().len(), 1);
}

/// Parses `input` with the parse function of `rule`, and returns the printed result.
fn parse_fragment(rule: Rule, input: &str) -> Result<String, MercError> {
    Ok(match rule {
        Rule::DataExpr => DataExpr::parse(input)?.to_string(),
        Rule::MultAct => MultiAction::parse(input)?.to_string(),
        Rule::CommExprSet => format!("{:?}", merc_syntax::parse_comm_expr_set(input)?),
        Rule::ActIdSet => format!("{:?}", merc_syntax::parse_action_names(input)?),
        Rule::MultActIdSet => format!("{:?}", merc_syntax::parse_allow_action_names(input)?),
        _ => unreachable!("{rule:?} has no parse function of its own"),
    })
}

/// The parse functions for a part of a specification reject input after that part, instead of
/// returning the longest prefix that parses.
#[test_case(Rule::DataExpr, "d1", ") garbage" ; "data expression and bracket")]
#[test_case(Rule::DataExpr, "d1", "d2" ; "data expression and identifier")]
#[test_case(Rule::DataExpr, "g", "[d1, d1 -> true](d1, d1)" ; "data expression and invalid function update")]
#[test_case(Rule::MultAct, "tau", "garbage" ; "tau and identifier")]
#[test_case(Rule::MultAct, "a(tt)", ") garbage" ; "multi action and bracket")]
#[test_case(Rule::MultAct, "a|b", "|" ; "multi action and bar")]
#[test_case(Rule::CommExprSet, "{a|b -> c}", "garbage" ; "comm set and identifier")]
#[test_case(Rule::ActIdSet, "{a, b}", "}" ; "action names and bracket")]
#[test_case(Rule::MultActIdSet, "{a, a|b}", "{c}" ; "allow set and second set")]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn trailing_input_is_rejected(rule: Rule, valid: &str, trailing: &str) {
    parse_fragment(rule, valid).expect("the input without the trailing part should parse");

    let input = format!("{valid} {trailing}");
    if let Ok(result) = parse_fragment(rule, &input) {
        panic!("'{input}' should be rejected, but parses to '{result}'");
    }
}

/// Whitespace and comments around the input do not change the result.
#[test_case(Rule::DataExpr, "f(d1) + 2" ; "data expression")]
#[test_case(Rule::MultAct, "tau" ; "tau")]
#[test_case(Rule::MultAct, "a(1)|b" ; "multi action")]
#[test_case(Rule::CommExprSet, "{a|b -> c}" ; "comm set")]
#[test_case(Rule::ActIdSet, "{a, b}" ; "action names")]
#[test_case(Rule::MultActIdSet, "{a, a|b}" ; "allow set")]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn surrounding_whitespace_is_accepted(rule: Rule, input: &str) {
    let parse =
        |input: &str| parse_fragment(rule, input).unwrap_or_else(|error| panic!("'{input}' should parse: {error}"));

    let expected = parse(input);
    for padded in [format!("{input} \t\r\n"), format!("{input} % comment")] {
        assert_eq!(parse(&padded), expected, "'{padded}' should parse as '{input}'");
    }
    // The result can contain spans, which a leading part shifts, so only check that it parses.
    parse(&format!(" \t\n% comment\n{input}"));
}

/// A prefix operator binds tighter than an infix operator of its own level, so its operand stops
/// before `*` and `.`, as in mCRL2; a quantifier still extends over the rest of the expression.
#[test_case("-a + b", "(-a) + b" ; "minus before addition")]
#[test_case("-a * b", "(-a) * b" ; "minus before multiplication")]
#[test_case("-a * b + c", "((-a) * b) + c" ; "minus before multiplication and addition")]
#[test_case("- - a * b", "(-(-a)) * b" ; "double minus before multiplication")]
#[test_case("-l . 0", "(-l) . 0" ; "minus before element at")]
#[test_case("!a * b", "(!a) * b" ; "negation before multiplication")]
#[test_case("#l . 0", "(#l) . 0" ; "size before element at")]
#[test_case("a * -b * c", "(a * (-b)) * c" ; "minus inside multiplication")]
#[test_case("-f(a) * b", "(-(f(a))) * b" ; "minus before application")]
#[test_case("-a div b", "(-a) div b" ; "minus before integer division")]
#[test_case("!exists d: Bool . d && q", "!(exists d: Bool . (d && q))" ; "negation before quantifier")]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn prefix_operator_binds_tighter_than_infix_operator_of_its_level(input: &str, grouped: &str) {
    assert_eq!(
        DataExpr::parse(input).expect("the input should parse"),
        DataExpr::parse(grouped).expect("the grouped form should parse"),
        "'{input}' should be grouped as '{grouped}'"
    );
}

/// Unary minus in a state formula binds tighter than addition, as in mCRL2.
#[test]
#[cfg_attr(miri, ignore)] // pest calls into psm, which miri does not support.
fn state_formula_unary_minus_binds_tighter_than_addition() {
    let parse = |text: &str| {
        UntypedStateFrmSpec::parse(text)
            .unwrap_or_else(|error| panic!("'{text}' should parse: {error}"))
            .formula
    };

    let formula = parse("-val(a) + val(b)");
    assert_eq!(formula, parse("(-val(a)) + val(b)"));
    assert_ne!(formula, parse("-(val(a) + val(b))"));
    assert_eq!(parse(&formula.to_string()), formula, "printing changes the formula");

    let StateFrmKind::Unary { op, .. } = &parse("-<a>true").node else {
        panic!("'-<a>true' should be a unary formula");
    };
    assert_eq!(*op, StateFrmUnaryOp::Minus);
}
