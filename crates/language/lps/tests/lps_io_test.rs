use merc_aterm::ATermString;
use merc_data::BasicSort;
use merc_data::DataApplication;
use merc_data::DataEquation;
use merc_data::DataExpression;
use merc_data::DataFunctionSymbol;
use merc_data::DataVariable;
use merc_data::Mcrl2DataSpecification;
use merc_data::SortAlias;
use merc_data::SortArrow;
use merc_data::SortExpression;
use merc_lowering::lower_data_specification;
use merc_lps::Action;
use merc_lps::ActionLabel;
use merc_lps::ActionSummand;
use merc_lps::DeadlockSummand;
use merc_lps::LinearProcessSpecification;
use merc_lps::MultiAction;
use merc_lps::read_lps;
use merc_lps::write_lps;
use merc_syntax::UntypedDataSpecification;
use merc_syntax::UntypedProcessSpecification;
use merc_typecheck::DataSpecification;
use merc_utilities::random_test;

/// `act a: Bool; proc P(b: Bool, c: Bool) = sum d: Bool . b -> a(d) . P(b = d) + c -> delta; init P(true, false);`
fn example() -> LinearProcessSpecification {
    let bool_sort = SortExpression::bool();
    let variable = |name: &str| DataVariable::with_sort(name, bool_sort.copy());
    let (b, c, d) = (variable("b"), variable("c"), variable("d"));
    let label = ActionLabel::new(ATermString::new("a"), vec![bool_sort.clone()]);

    LinearProcessSpecification {
        data_specification: Mcrl2DataSpecification::default(),
        action_labels: vec![label.clone()],
        global_variables: Vec::new(),
        process_parameters: vec![b.clone(), c.clone()],
        action_summands: vec![ActionSummand::new(
            vec![d.clone()],
            b.clone().into(),
            MultiAction::untimed(vec![Action::new(label, vec![d.clone().into()])]),
            // `c` is left unchanged, so it is not written as an assignment.
            vec![Some(d.into()), None],
        )],
        deadlock_summands: vec![DeadlockSummand {
            summation_variables: Vec::new(),
            condition: c.into(),
            time: Some(merc_data::undefined_real()),
        }],
        initial_state: vec![DataExpression::bool_literal(true), DataExpression::bool_literal(false)],
    }
}

#[test]
#[cfg_attr(miri, ignore)]
fn test_lps_round_trip() {
    let lps = example();
    let mut bytes = Vec::new();
    write_lps(&lps, &mut bytes).unwrap();
    let reread = read_lps(&bytes[..]).unwrap();

    assert_eq!(lps.action_labels, reread.action_labels);
    assert_eq!(lps.global_variables, reread.global_variables);
    assert_eq!(lps.process_parameters, reread.process_parameters);
    assert_eq!(lps.action_summands, reread.action_summands);
    assert_eq!(lps.initial_state, reread.initial_state);
    // The undefined real is how mCRL2 encodes "no time", so it is read back as `None`.
    assert_eq!(reread.deadlock_summands[0].time, None);
    assert_eq!(
        lps.deadlock_summands[0].condition,
        reread.deadlock_summands[0].condition
    );
}

/// With `sort E = Bool`, every `E` in [example] is read back as `Bool`.
#[test]
#[cfg_attr(miri, ignore)]
fn test_lps_is_read_with_normalised_sorts() {
    let expected = example();
    let mut lps = example();
    let alias: SortExpression = BasicSort::new("E").into();
    lps.data_specification = Mcrl2DataSpecification::new(
        Vec::new(),
        vec![SortAlias::new(BasicSort::new("E"), SortExpression::bool())],
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    let b = DataVariable::with_sort("b", alias.copy());
    lps.process_parameters[0] = b.clone();
    lps.action_summands[0].condition = b.into();

    let mut bytes = Vec::new();
    write_lps(&lps, &mut bytes).unwrap();
    let read = read_lps(&bytes[..]).unwrap();

    assert_eq!(read.process_parameters, expected.process_parameters);
    assert_eq!(read.action_summands, expected.action_summands);
    read.check_well_typed().unwrap();
}

/// Reading completes the data specification, and neither writing nor printing shows the system defined
/// part, also not after reading it again.
#[test]
#[cfg_attr(miri, ignore)]
fn test_lps_is_read_with_complete_data_specification() {
    let nat = SortExpression::nat();
    let x = DataVariable::with_sort("x", nat.copy());
    let f = DataFunctionSymbol::with_sort(
        "f",
        SortExpression::from(SortArrow::new(std::slice::from_ref(&nat), &nat)).copy(),
    );
    let equation = DataEquation::new(
        std::slice::from_ref(&x),
        None,
        DataApplication::with_args(&f, &[DataExpression::from(x.clone())]).into(),
        x.clone().into(),
    );
    let mut lps = example();
    lps.data_specification = Mcrl2DataSpecification::new(
        Vec::new(),
        Vec::new(),
        Vec::new(),
        vec![f.clone()],
        vec![equation.clone()],
    );
    lps.deadlock_summands[0].time = None;

    let mut read = lps.clone();
    for _ in 0..2 {
        let mut bytes = Vec::new();
        write_lps(&read, &mut bytes).unwrap();
        read = read_lps(&bytes[..]).unwrap();

        let data = &read.data_specification;
        assert_eq!(data.user_defined().constructors(), []);
        assert_eq!(data.user_defined().mappings(), std::slice::from_ref(&f));
        assert_eq!(data.user_defined().equations(), std::slice::from_ref(&equation));
        for constant in ["true", "false", "@c0"] {
            let declared = data
                .constructors()
                .iter()
                .filter(|symbol| symbol.name().value() == constant);
            assert_eq!(declared.count(), 1, "{constant} is declared once");
        }
        assert_eq!(read.to_string(), lps.to_string());
    }
}

#[test]
#[cfg_attr(miri, ignore)]
fn test_lps_garbage_is_rejected() {
    assert!(read_lps(&b"not an lps"[..]).is_err());
}

#[test]
#[cfg_attr(miri, ignore)]
fn test_lps_display() {
    let mut lps = example();
    lps.deadlock_summands[0].time = None;
    assert_eq!(
        lps.to_string(),
        "act a: Bool;\nproc P(b: Bool, c: Bool) =\n    sum d: Bool. b -> a(d) . P(b = d)\n  + c -> delta;\ninit P(true, false);\n"
    );
}

/// Property: for every generated untyped LPS AST, the printed form parses,
/// and printing the reparsed AST yields exactly the same string (a fixpoint).
///
/// This catches Display/grammar mismatches without depending on `PartialEq`
/// surviving parenthesization. Uses `random_test` to generate 100 random LPS
/// specs automatically with a reproducible seed (set via MERC_SEED env var).
#[test]
#[cfg_attr(miri, ignore)] // Test is too slow under miri
fn random_lps_print_parse_fixpoint() {
    random_test(100, |rng| {
        let spec = merc_syntax::random_lps(rng, 4, 3, 0.6);
        let printed = format!("{spec}");
        let reparsed = UntypedProcessSpecification::parse(&printed)
            .unwrap_or_else(|e| panic!("failed to reparse generated LPS:\n{printed}\nerror: {e}"));
        assert_eq!(printed, format!("{reparsed}"), "LPS print/parse not a fixpoint");
    });
}

/// A lowered specification that is written and read again has every constructor once, also when only
/// a separately declared constructor makes a structured sort non-empty.
#[test]
#[cfg_attr(miri, ignore)]
fn test_structured_sort_round_trip() {
    for (text, expected) in [
        ("sort D = struct c(D) | d; cons e: D;", vec!["c", "d", "e"]),
        ("sort D = struct c(p: D)?is_c | d; cons e: D;", vec!["c", "d", "e"]),
        ("sort D = struct c(D); cons e: D;", vec!["c", "e"]),
    ] {
        let typed = DataSpecification::from_untyped(UntypedDataSpecification::parse(text).unwrap()).unwrap();
        let mut lps = example();
        lps.data_specification = lower_data_specification(&typed);

        let mut bytes = Vec::new();
        write_lps(&lps, &mut bytes).unwrap();
        let read = read_lps(&bytes[..]).unwrap();

        let data = &read.data_specification;
        let mut constructors: Vec<String> = data
            .constructors()
            .iter()
            .filter(|symbol| ["c", "d", "e"].contains(&symbol.name().value()))
            .map(|symbol| symbol.name().value().to_string())
            .collect();
        constructors.sort();
        assert_eq!(constructors, expected, "{text}");
        assert_eq!(data.user_defined().constructors().len(), 1, "only e is stored: {text}");
        assert_eq!(data.aliases(), lps.data_specification.aliases());
    }
}
