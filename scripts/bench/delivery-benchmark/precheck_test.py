#!/usr/bin/env python3
"""Tests of the discriminativeness precheck's pure half.

Run: python3 -I scripts/bench/delivery-benchmark/precheck_test.py
"""
import importlib.util
import sys
import unittest
from pathlib import Path

HERE = Path(__file__).parent
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("precheck", HERE / "precheck.py")
precheck = importlib.util.module_from_spec(spec)
spec.loader.exec_module(precheck)


class PrecheckTest(unittest.TestCase):
    def test_a_helper_the_test_calls_and_the_task_does_not_name_is_coupling(self):
        code = "pub fn provider_usage_receipt(usage: &serde_json::Value) -> Receipt { todo!() }"
        test = "let receipt = model_core::provider_usage_receipt(&json!({}));"
        self.assertEqual(precheck.coupled_symbols("normalize usage in model-core", [code], test), ["provider_usage_receipt"])

    def test_a_helper_the_task_names_is_not_coupling(self):
        code = "pub fn provider_usage_receipt() {}"
        test = "provider_usage_receipt();"
        self.assertEqual(precheck.coupled_symbols("add provider_usage_receipt to model-core", [code], test), [])

    def test_a_name_only_mentioned_in_prose_does_not_couple_the_test(self):
        code = "pub fn provider_usage_receipt() {}"
        test = "// provider_usage_receipt is implemented elsewhere\nlet x = 1;"
        self.assertEqual(precheck.coupled_symbols("normalize usage", [code], test), [])

    def test_ordinary_rust_words_are_not_treated_as_reference_symbols(self):
        code = "pub fn new() {}\npub fn as_str(&self) {}"
        test = "let value = Thing::new(); value.as_str();"
        self.assertEqual(precheck.coupled_symbols("make a thing", [code], test), [])


if __name__ == "__main__":
    unittest.main()
