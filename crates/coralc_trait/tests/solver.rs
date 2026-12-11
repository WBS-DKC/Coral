//! Trait environment solving tests.

use coralc_span::{FileId, Span};
use coralc_trait::{ImplDef, MethodInfo, ObjectSafetyIssue, TraitDef, TraitEnv, TypeShape};

fn span(start: u32) -> Span {
    Span {
        file: FileId::new(0),
        start,
        end: start + 1,
    }
}

fn circle() -> TypeShape {
    TypeShape::Adt {
        def: 1,
        args: Vec::new(),
    }
}

fn square() -> TypeShape {
    TypeShape::Adt {
        def: 2,
        args: Vec::new(),
    }
}

fn impl_of(trait_id: u32, self_ty: TypeShape, start: u32) -> ImplDef {
    ImplDef {
        trait_id,
        self_ty,
        has_where: false,
        span: span(start),
    }
}

fn env_with(impls: Vec<ImplDef>) -> TraitEnv {
    let mut env = TraitEnv::default();
    env.traits.insert(
        10,
        TraitDef {
            name: "Area".to_owned(),
            methods: Vec::new(),
        },
    );
    env.impls = impls;
    env
}

#[test]
fn identical_impl_headers_overlap() {
    let env = env_with(vec![impl_of(10, circle(), 0), impl_of(10, circle(), 10)]);
    let overlaps = env.overlapping_impls();
    assert_eq!(overlaps.len(), 1);
    assert_eq!((overlaps[0].first, overlaps[0].second), (0, 1));
}

#[test]
fn blanket_and_concrete_impls_overlap() {
    let env = env_with(vec![
        impl_of(10, TypeShape::Param(0), 0),
        impl_of(10, circle(), 10),
    ]);
    assert_eq!(env.overlapping_impls().len(), 1);
}

#[test]
fn generic_impls_overlap_structurally() {
    let vector_of = |ty: TypeShape| TypeShape::Vec(Box::new(ty));
    let env = env_with(vec![
        impl_of(10, vector_of(TypeShape::Param(0)), 0),
        impl_of(10, vector_of(TypeShape::Uint("8".to_owned())), 10),
    ]);
    assert_eq!(env.overlapping_impls().len(), 1);
}

#[test]
fn distinct_impl_headers_do_not_overlap() {
    let env = env_with(vec![impl_of(10, circle(), 0), impl_of(10, square(), 10)]);
    assert!(env.overlapping_impls().is_empty());

    let vector = |ty: TypeShape| TypeShape::Vec(Box::new(ty));
    let other = env_with(vec![
        impl_of(10, vector(circle()), 0),
        impl_of(10, vector(square()), 10),
    ]);
    assert!(other.overlapping_impls().is_empty());
}

#[test]
fn impls_with_where_clauses_are_skipped() {
    let mut second = impl_of(10, TypeShape::Param(0), 10);
    second.has_where = true;
    let env = env_with(vec![impl_of(10, circle(), 0), second]);
    assert!(env.overlapping_impls().is_empty());
}

#[test]
fn obligations_hold_for_matching_impls() {
    let env = env_with(vec![impl_of(10, circle(), 0)]);
    assert!(env.obligation_holds(10, &circle(), &[]));
    assert!(!env.obligation_holds(10, &square(), &[]));
    assert!(!env.obligation_holds(11, &circle(), &[]));
}

#[test]
fn obligations_hold_through_declared_parameters() {
    let env = TraitEnv::default();
    assert!(env.obligation_holds(10, &TypeShape::Param(2), &[(2, vec![10])]));
    assert!(!env.obligation_holds(10, &TypeShape::Param(2), &[(2, vec![11])]));
    assert!(!env.obligation_holds(10, &TypeShape::Param(2), &[]));
}

#[test]
fn generic_impl_headers_match_rigid_obligations() {
    let env = TraitEnv {
        traits: std::collections::BTreeMap::new(),
        impls: vec![impl_of(
            10,
            TypeShape::Vec(Box::new(TypeShape::Param(0))),
            0,
        )],
    };
    let vector = |ty: TypeShape| TypeShape::Vec(Box::new(ty));
    assert!(env.obligation_holds(10, &vector(circle()), &[]));
    assert!(!env.obligation_holds(10, &circle(), &[]));
}

#[test]
fn object_safety_reports_method_violations() {
    let mut env = TraitEnv::default();
    env.traits.insert(
        1,
        TraitDef {
            name: "Bad".to_owned(),
            methods: vec![MethodInfo {
                name: "f".to_owned(),
                own_generics: true,
                self_by_value: false,
            }],
        },
    );
    assert_eq!(
        env.object_safety(1),
        Some(ObjectSafetyIssue::GenericMethod("f".to_owned()))
    );

    env.traits.insert(
        2,
        TraitDef {
            name: "Move".to_owned(),
            methods: vec![MethodInfo {
                name: "consume".to_owned(),
                own_generics: false,
                self_by_value: true,
            }],
        },
    );
    assert_eq!(
        env.object_safety(2),
        Some(ObjectSafetyIssue::ByValueSelf("consume".to_owned()))
    );

    env.traits.insert(
        3,
        TraitDef {
            name: "Area".to_owned(),
            methods: vec![MethodInfo {
                name: "area".to_owned(),
                own_generics: false,
                self_by_value: false,
            }],
        },
    );
    assert_eq!(env.object_safety(3), None);
}
