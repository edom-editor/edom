"""Tests of scripts/check-spec.py against the fixture checkout in scripts/tests/check-spec/.

Run with `python3 -m unittest discover -s scripts/tests` (`just test-scripts`).
"""

import contextlib
import importlib.util
import io
import os
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
FIXTURE = os.path.join(HERE, "check-spec")
SPEC = os.path.join("docs", "spec", "core", "thing.md")

_loader = importlib.util.spec_from_file_location(
    "check_spec", os.path.join(os.path.dirname(HERE), "check-spec.py")
)
check_spec = importlib.util.module_from_spec(_loader)
_loader.loader.exec_module(check_spec)


class CheckSpec(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.specs, cls.src, cls.rep = check_spec.check(FIXTURE)

    def messages(self, kind=None):
        items = self.rep.errors if kind is None else self.rep.warnings.get(kind, [])
        return sorted({(f.replace(os.sep, "/"), msg) for f, _, msg in items})

    def test_rules_are_read_in_every_form(self):
        spec = self.specs["core/thing"]
        self.assertEqual(
            spec.rule_ids(), ["P1", "R1", "R2", "R3a", "R5", "R6", "R7", "R8", "R9", "R10"]
        )
        self.assertEqual(spec.withdrawn, {"R4"})

    def test_the_errors(self):
        self.assertEqual(
            self.messages(),
            [
                ("core/tests/a.rs", "spec: names `core/nothing`, which is no file of docs/spec"),
                (
                    "core/tests/a.rs",
                    "spec: names core/thing#R99, which " + SPEC.replace(os.sep, "/")
                    + " does not define",
                ),
                (SPEC.replace(os.sep, "/"), "no test `missing_test` in core/tests/a.rs"),
                (SPEC.replace(os.sep, "/"), "rule R5 is defined twice (first at line 11)"),
            ],
        )

    def test_a_rule_neither_cited_nor_listed_is_a_warning(self):
        self.assertEqual(
            self.messages("unaccounted"),
            [(SPEC.replace(os.sep, "/"), "R7 has no test cited and is not listed as untested")],
        )

    def test_a_cited_test_without_its_tag_is_a_warning(self):
        self.assertEqual(
            self.messages("untagged"),
            [
                (
                    "core/tests/a.rs",
                    "untagged_test is cited for core/thing#R8 but has no spec: comment for it",
                )
            ],
        )

    def test_a_tag_the_spec_does_not_cite_is_a_warning(self):
        got = self.messages("uncited-tag")
        self.assertEqual(len(got), 1, got)
        self.assertEqual(got[0][0], "lisp/x/tests/y-test.rkt")
        self.assertIn("a case no spec cites", got[0][1])

    def test_tags_above_on_and_inside_a_test_are_read(self):
        tags = {t.name: sorted(r for _, r, _ in t.tags) for t in self.src.tests}
        self.assertEqual(tags["tagged_test"], ["R1", "R2"])
        self.assertEqual(tags["ranged_test"], ["R10", "R9"])
        self.assertEqual(tags["unit_test"], ["P1"])
        self.assertEqual(tags["a case"], ["R3a"])
        self.assertEqual(tags["untagged_test"], [])
        self.assertNotIn("check_invariants", tags)

    def test_the_summary_counts_by_area(self):
        # rules, with a tagged test, cited only by untagged tests, with no test cited
        self.assertEqual(check_spec.summary(self.specs, self.rep)["core"], [10, 6, 1, 3])

    def test_errors_fail_and_warnings_fail_only_when_strict(self):
        with contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(check_spec.main(["--root", FIXTURE, "-q"]), 1)
        self.assertIn("4 errors", out.getvalue())


class Citations(unittest.TestCase):
    def test_rule_ranges_expand(self):
        self.assertEqual(check_spec.expand_rules("R1–R3, R7"), ["R1", "R2", "R3", "R7"])
        self.assertEqual(
            check_spec.expand_rules("R20 to R22", {"R21a": 1}), ["R20", "R21", "R21a", "R22"]
        )

    def test_tags_take_the_file_of_the_id_before(self):
        errors = []
        self.assertEqual(
            check_spec.parse_tags("core/text#R1, R2 #R3 lisp/runtime#P1", "f", 1, errors, {}),
            [("core/text", "R1"), ("core/text", "R2"), ("core/text", "R3"), ("lisp/runtime", "P1")],
        )
        self.assertEqual(errors, [])


if __name__ == "__main__":
    unittest.main()


class CheckSpecInAPackageRepository(unittest.TestCase):
    """A package repository's spec files, sources and tests, with edom's rules as references
    (`--refs`, decision 0182)."""

    @classmethod
    def setUpClass(cls):
        cls.specs, cls.src, cls.rep = check_spec.check(
            os.path.join(HERE, "check-spec-package"), refs=FIXTURE
        )

    def test_its_own_rules_are_checked_and_edoms_only_resolved(self):
        self.assertEqual(sorted(self.specs), ["packages/demo"])
        self.assertEqual(self.rep.warnings.get("unaccounted", []), [])
        errors = sorted(msg for _, _, msg in self.rep.errors)
        self.assertEqual(len(errors), 1, errors)
        self.assertIn("core/thing#R99", errors[0])
