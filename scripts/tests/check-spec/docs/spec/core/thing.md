# A thing (a fixture of scripts/tests/test_check_spec.py)

## 4. Behaviour

- **R1.** One.
- **R2** Two.

**R3a.** Three a.

- **R4.** *Withdrawn: replaced by R5.*
- **R5.** Five.
- **R5.** Five again: defined twice.
- **R6.** Six, listed as untested.
- **R7.** Seven, neither cited nor listed.
- **R8.** Eight, cited by a test without the tag.
- **R9.** Nine, cited in a range.
- **R10.** Ten, cited in a range.
- **P1** A bound.

## 9. Conformance

`A` is `core/tests/a.rs`, `L` is
`lisp/x/tests/`.

| Rule | Test |
|---|---|
| R1 | `core/tests/a.rs::tagged_test` |
| R2 | A `::tagged_test` (with a note naming `check_invariants`) |
| R3a | `L/y-test.rkt::"a case"` |
| R5 | `core/tests/a.rs::missing_test` |
| R8 | A `untagged_test` |
| R9 to R10 | `core/tests/a.rs::ranged_test` |
| P1 | `core/src/lib.rs::tests::unit_test` |

Rules no test checks yet: R6.
