# EE-1 slice A, task 1.1 — collector CLI end-to-end on the real c06907bb shape

Input: fixtures/run-empty.txt + fixtures/list-empty.txt (real `cargo test` and
`cargo test -- --list` runs of a crate with zero tests; the run exits 0 and
prints `test result: ok. 0 passed`).

Command:
  verification-collect --execution-id 208c9781-... --candidate-sha 7aaa683a...
    --run-output run-empty.txt --expected-list list-empty.txt --output manifest-zero.json ...

Observed:
  manifest written: evidence_ok=false issues=2 ; process exit code 2
  issues:
    - "expected enumeration lists zero tests; nothing was verified"
    - "zero tests executed: exit code 0 and `test result: ok` do not prove any expected test ran (c06907bb)"
  manifest fields: complete=false, zero_executed=true, evidence_ok=false, results=[]

Conclusion: exit code 0 with zero executed tests never becomes trusted evidence.
Second CLI run (real sample run with 1 FAILED) also refused: evidence_ok=false, exit 2,
issue "1 test(s) failed; a failed outcome never produces evidence".
