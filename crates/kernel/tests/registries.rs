// SPDX-License-Identifier: Apache-2.0

//! A `Registrar` over `Registries`: typed services and typed contribution
//! points, as a built-in feature's `register` function uses them.

use std::sync::Arc;

use coqo_kernel::contrib::AlertSource;
use coqo_kernel::{KernelError, ProviderId, Registries, Service, ServiceVersion, points};

/// `test.greeter@1.1`.
trait Greeter: Send + Sync {
    fn greet(&self, name: &str) -> String;
}

impl Service for dyn Greeter {
    const ID: &'static str = "test.greeter";
    const VERSION: ServiceVersion = ServiceVersion::new(1, 1);
}

/// Same id, but a consumer that needs minor version 2.
trait NewerGreeter: Send + Sync {}
impl Service for dyn NewerGreeter {
    const ID: &'static str = "test.greeter";
    const VERSION: ServiceVersion = ServiceVersion::new(1, 2);
}

/// Same id and version as `Greeter`, but a different Rust type.
trait OtherGreeter: Send + Sync {}
impl Service for dyn OtherGreeter {
    const ID: &'static str = "test.greeter";
    const VERSION: ServiceVersion = ServiceVersion::new(1, 0);
}

struct Lang(&'static str);
impl Greeter for Lang {
    fn greet(&self, name: &str) -> String {
        format!("{} {name}", self.0)
    }
}

fn pid(s: &str) -> ProviderId {
    s.parse().unwrap()
}

#[test]
fn services_are_typed_versioned_and_replaceable() {
    let registries = Registries::new();
    let first = registries.registrar(pid("coqo.greeter"));
    let second = registries.registrar(pid("test.greeter"));
    let consumer = registries.registrar(pid("consumer"));

    assert!(matches!(
        consumer.consume::<dyn Greeter>(),
        Err(KernelError::ServiceNotFound(_))
    ));

    first.provide::<dyn Greeter>(Arc::new(Lang("Hello")));
    assert_eq!(
        consumer.consume::<dyn Greeter>().unwrap().greet("Ada"),
        "Hello Ada"
    );

    // A newer minor is required: 1.1 doesn't satisfy 1.2.
    let err = consumer.consume::<dyn NewerGreeter>().err().unwrap();
    assert!(
        matches!(err, KernelError::ServiceVersionMismatch { .. }),
        "{err}"
    );
    assert!(err.to_string().contains("active versions: 1.1"), "{err}");

    // Same service, wrong Rust type.
    let err = consumer.consume::<dyn OtherGreeter>().err().unwrap();
    assert!(
        matches!(err, KernelError::ServiceTypeMismatch { .. }),
        "{err}"
    );

    // A later provider replaces the first; withdrawing it brings the first
    // back.
    second.provide::<dyn Greeter>(Arc::new(Lang("Hej")));
    assert_eq!(
        consumer.consume::<dyn Greeter>().unwrap().greet("Ada"),
        "Hej Ada"
    );
    second.withdraw_service::<dyn Greeter>();
    assert_eq!(
        consumer.consume::<dyn Greeter>().unwrap().greet("Ada"),
        "Hello Ada"
    );
}

#[test]
fn contributions_round_trip() {
    let registries = Registries::new();
    let cx = registries.registrar(pid("ci"));
    let source = |name: &str| AlertSource {
        id: "ci.checks".parse().unwrap(),
        name: name.into(),
        description: None,
    };

    // Contributing the same id again updates in place.
    cx.contribute::<points::AlertSources>(source("CI")).unwrap();
    cx.contribute::<points::AlertSources>(source("CI checks"))
        .unwrap();
    let sources = registries
        .contributions
        .contributions_of::<points::AlertSources>()
        .unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].value.name, "CI checks");
    assert_eq!(sources[0].provider, pid("ci"));

    // Another provider can't take the id.
    let other = registries.registrar(pid("other"));
    assert!(matches!(
        other.contribute::<points::AlertSources>(source("x")),
        Err(KernelError::DuplicateContribution { .. })
    ));

    // Keyless values take an explicit id; a point nobody declared is refused.
    struct Undeclared;
    impl coqo_kernel::ContributionPoint for Undeclared {
        const ID: &'static str = "undeclared";
        type Value = u32;
    }
    assert!(matches!(
        cx.contribute_as::<Undeclared>("one".parse().unwrap(), 1),
        Err(KernelError::UnknownPoint(_))
    ));
    registries.contributions.declare::<Undeclared>().unwrap();
    cx.contribute_as::<Undeclared>("one".parse().unwrap(), 1)
        .unwrap();

    assert!(cx.withdraw::<points::AlertSources>(&"ci.checks".parse().unwrap()));
    assert!(
        registries
            .contributions
            .contributions_of::<points::AlertSources>()
            .unwrap()
            .is_empty()
    );
}
