use vibe_cli::testing::{Host, run_sweep, sweep_cases};
use vibe_compiler::{CheckFailure, Compiled, Options, Session, TestResult};

fn session(name: &str) -> Session {
    let path = format!("{}/../../examples/{name}", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"));
    Session::new(name, &text)
}

fn compiled(session: &Session) -> Compiled {
    session
        .compile(&Options { checks: true })
        .unwrap_or_else(|diagnostics| {
            panic!(
                "{}",
                diagnostics
                    .iter()
                    .map(|d| d.render(session.sources()))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        })
}

fn run_tests(name: &str) -> Vec<TestResult> {
    let session = session(name);
    let compiled = compiled(&session);
    let mut host = Host {
        program: &compiled.program,
    };
    session.run_tests(&mut host).expect("tests evaluate")
}

fn assert_all_pass(name: &str, expected: usize) {
    let results = run_tests(name);
    assert_eq!(results.len(), expected);
    for result in results {
        assert!(
            result.passed(),
            "{name}: test \"{}\" failed: {:?} {:?}",
            result.name,
            result.failures,
            result.error
        );
    }
}

fn sweep_failures(name: &str) -> Vec<Vec<CheckFailure>> {
    let session = session(name);
    let compiled = compiled(&session);
    let cases = sweep_cases(&compiled.program);
    run_sweep(&compiled.program, &cases)
}

#[test]
fn supersaw_tests_pass() {
    assert_all_pass("supersaw.vibe", 2);
}

#[test]
fn filter_tests_pass() {
    assert_all_pass("filter.vibe", 2);
}

#[test]
fn eq3_tests_pass() {
    assert_all_pass("eq3.vibe", 3);
}

#[test]
fn shipped_examples_survive_the_generated_sweep() {
    for name in ["filter.vibe", "eq3.vibe"] {
        let failures = sweep_failures(name);
        assert!(failures.iter().all(Vec::is_empty), "{name}: {failures:?}");
    }
}

#[test]
fn a_broken_contract_fails_the_same_way_every_time() {
    let first = sweep_failures("broken_contract.vibe");
    let second = sweep_failures("broken_contract.vibe");
    assert!(
        first.iter().any(|f| !f.is_empty()),
        "the broken contract is caught"
    );
    assert_eq!(first, second);
}

#[test]
fn a_failing_assert_reports_the_measured_value() {
    let text = std::fs::read_to_string(format!(
        "{}/../../examples/filter.vibe",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("readable")
    .replace(
        "assert rms(out, from: 0.5s) < -40dB",
        "assert rms(out, from: 0.5s) < -100dB",
    );
    let session = Session::new("filter.vibe", &text);
    let compiled = compiled(&session);
    let mut host = Host {
        program: &compiled.program,
    };
    let results = session.run_tests(&mut host).expect("tests evaluate");
    let failure = &results[0].failures[0];
    assert!(
        failure.contains("rms(out, from: 0.5s) < -100dB"),
        "{failure}"
    );
    assert!(failure.contains("dB"), "{failure}");
}
