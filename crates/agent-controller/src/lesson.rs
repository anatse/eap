//! What the next attempt of a coding chain is told about the one before it
//! (`agent-coding-iteration` REQ-ACI-011). One wording for the worker, which
//! puts it into the next attempt's prompt, and for the platform, which shows
//! the same lesson on the task's attempt chain (REQ-ACI-005).

use serde_json::Value;

fn clip(value: &str, max_chars: usize) -> String {
    let mut clipped: String = value.chars().take(max_chars).collect();
    if value.chars().count() > max_chars {
        clipped.push('…');
    }
    clipped
}

fn quote(text: &str) -> String {
    text.lines().map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n")
}

/// REQ-ACI-011: what the previous attempt of this task failed with, worded from the platform's class.
/// The class picks the sentence; the evidence (a build log, a refusal, the plan's problems) is quoted
/// data. `None` when the pack carries no previous attempt.
pub fn previous_attempt_block(previous: &Value) -> Option<String> {
    let class = previous["class"].as_str()?;
    let data = &previous["data"];
    let quoted = |text: &str| quote(&clip(text, 2_000));
    let (lesson, evidence) = match class {
        "no_edit" => {
            let start = match previous["target"]["path"].as_str() {
                Some(path) => {
                    let ranges: Vec<String> = previous["target"]["line_ranges"].as_array().into_iter().flatten()
                        .filter_map(|range| Some(format!("{}-{}", range[0].as_u64()?, range[1].as_u64()?))).collect();
                    let lines = if ranges.is_empty() { String::new() } else { format!(" (lines {})", ranges.join(", ")) };
                    format!(" Start with workspace__edit_file on {path}{lines}, shown above, and make the smallest change that moves the task forward.")
                }
                None => " Start with workspace__edit_file on the file the task is about.".to_owned(),
            };
            (format!("It ended without a single edit.{start} Do not explore first."), None)
        }
        "invalid_call" => (
            format!("{} of its edit calls were refused by the tool. An old_string must match the file text exactly, once.", data["refused_calls"].as_u64().unwrap_or(0)),
            data["last_refusal"].as_str().map(quoted),
        ),
        "plan_invalid" => (
            "Its plan named places the platform could not find. Name only files and symbols that exist in the context above.".to_owned(),
            Some(quoted(&data["problems"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join("\n"))),
        ),
        // REQ-ACI-032: the evidence test itself did not build, which is another cause than a broken edit.
        "compile_error" if data["stage"] == "prove_red" => (
            format!(
                "Its evidence test{} did not compile, so it was never seen failing. If the error below names a function, method, type or constant that does not exist yet, declare exactly that in product code with a body that fails when called (todo!(), unimplemented!()) and keep the test; if it names an existing declaration that is private to the test's module, widen its visibility to exactly what the test needs and change nothing else in it. Do not implement the behavior there.",
                data["test"].as_str().map(|name| format!(" {}", clip(name, 120))).unwrap_or_default()
            ),
            data["output_tail"].as_str().map(quoted),
        ),
        "compile_error" => ("Its edit did not compile. Fix the error below first.".to_owned(), data["output_tail"].as_str().map(quoted)),
        "test_failed" => ("Its edit compiled but the check failed. Make the check pass without weakening it.".to_owned(), data["output_tail"].as_str().map(quoted)),
        "stuck" => ("It used every round without finishing. Make the first edit early and check it, instead of reading further.".to_owned(), None),
        "task_too_large" => ("Its plan named more places than one attempt may change. Take the smallest part of the task that can be checked on its own.".to_owned(), None),
        "unclear_task" => ("It could not tell what the task asks for.".to_owned(), None),
        // REQ-ACI-034: the model's own last reply shows the name it gave and the platform did not take.
        "test_not_red" => (
            "Its evidence test was not seen failing before the edit. Write a test that checks what the task asks for and must fail on the current code; name it exactly.".to_owned(),
            {
                let parts: Vec<String> = [data["output_tail"].as_str().map(quoted), data["reply_tail"].as_str().map(|tail| format!("Its last reply:\n{}", quote(&clip(tail, 1_000))))]
                    .into_iter().flatten().collect();
                (!parts.is_empty()).then(|| parts.join("\n"))
            },
        ),
        "provider_unavailable" => ("It never got an answer from its model provider (no credits, a rate limit, a server error or silence); nothing it did is at fault. Start as for a first attempt.".to_owned(), None),
        "request_too_large" => ("Its model request was larger than the whole token limit of the deployment; no retry can fit it.".to_owned(), None),
        "evidence_invalid" => ("The declared check of the task ran no test, so it proves nothing; the task needs a person to fix that check.".to_owned(), None),
        other => (format!("It failed with the class {}.", clip(other, 40)), None),
    };
    let head = format!("The previous attempt of this task failed (class {}). {lesson}", clip(class, 40));
    let mut block = match evidence {
        Some(evidence) => format!("{head}\nEvidence, quoted:\n{evidence}"),
        None => head,
    };
    // A provider failure says nothing about the attempt's own work, so what it left is not a lesson.
    if class != "provider_unavailable" {
        if let Some(files) = handoff_block(&previous["handoff"]) {
            block.push('\n');
            block.push_str(&files);
        }
    }
    Some(block)
}

/// REQ-ACI-034 (design D2): what the previous attempt left in its tree, as the platform measured it from
/// that attempt's last checkpoint -- the files it changed and the diff against the base, quoted as data.
fn handoff_block(handoff: &Value) -> Option<String> {
    let files: Vec<String> = handoff["files"].as_array().into_iter().flatten()
        .filter_map(|file| Some(format!("- {} ({}, {} bytes)", clip(file["path"].as_str()?, 300), file["status"].as_str().unwrap_or("?"), file["bytes"].as_u64().unwrap_or(0))))
        .collect();
    let diff = handoff["diff"].as_str().filter(|diff| !diff.is_empty());
    if files.is_empty() && diff.is_none() {
        return None;
    }
    let mut block = "Files of the previous attempt (from its last checkpoint, quoted data):".to_owned();
    for file in &files {
        block.push('\n');
        block.push_str(file);
    }
    if handoff["truncated"]["files"] == true {
        block.push_str("\n- (list cut)");
    }
    if let Some(diff) = diff {
        let cut = match handoff["truncated"]["original_bytes"].as_u64() {
            Some(total) if handoff["truncated"]["diff"] == true => format!(", cut from {total} bytes"),
            _ => String::new(),
        };
        block.push_str(&format!("\nIts diff against the base{cut}:\n{}", quote(&clip(diff, 8 * 1024))));
    }
    Some(block)
}

#[cfg(test)]
mod tests {
    use super::previous_attempt_block;
    use serde_json::json;

    fn quoted_lines(lesson: &str) -> Vec<&str> {
        lesson.lines().filter(|line| line.starts_with("> ")).collect()
    }

    /// REQ-ACI-034: the model's own last reply on `test_not_red` is quoted evidence, so the next attempt
    /// sees the name it gave and why it was not taken.
    #[test]
    fn lesson_test_not_red_quotes_the_reply_tail() {
        let previous = json!({"class": "test_not_red", "data": {"reason": "no test named", "reply_tail": "{\"test\": {\"package\": \"web\", \"name\": \"a b\"}}"}});
        let lesson = previous_attempt_block(&previous).unwrap();
        assert!(quoted_lines(&lesson).iter().any(|line| line.contains("\"name\": \"a b\"")), "{lesson}");
    }

    #[test]
    fn lesson_test_not_red_without_reply_tail_or_handoff_has_no_quote() {
        let previous = json!({"class": "test_not_red", "data": {"reason": "no test named"}});
        let lesson = previous_attempt_block(&previous).unwrap();
        assert!(lesson.starts_with("The previous attempt of this task failed (class test_not_red)."), "{lesson}");
        assert!(quoted_lines(&lesson).is_empty() && !lesson.contains("Evidence, quoted") && !lesson.contains("Files of the previous attempt"), "{lesson}");
    }

    #[test]
    fn lesson_test_not_red_names_the_files_of_the_handoff() {
        let previous = json!({"class": "test_not_red", "data": {"reason": "no test named"}, "handoff": {"files": [{"path": "web/x.test.ts", "status": "A", "bytes": 10}]}});
        let lesson = previous_attempt_block(&previous).unwrap();
        let files = lesson.split_once("Files of the previous attempt").unwrap_or_else(|| panic!("no files block: {lesson}")).1;
        assert!(files.contains("web/x.test.ts"), "{lesson}");
    }

    #[test]
    fn lesson_compile_error_names_the_files_and_quotes_the_diff_of_the_handoff() {
        let previous = json!({"class": "compile_error", "data": {"stage": "edit", "output_tail": "error[E0425]"}, "handoff": {
            "files": [{"path": "crates/a/src/lib.rs", "status": "M", "bytes": 120}],
            "diff": "--- a/crates/a/src/lib.rs\n+++ b/crates/a/src/lib.rs\n+fn broken(",
        }});
        let lesson = previous_attempt_block(&previous).unwrap();
        let files = lesson.split_once("Files of the previous attempt").unwrap_or_else(|| panic!("no files block: {lesson}")).1;
        assert!(files.contains("crates/a/src/lib.rs"), "{lesson}");
        assert!(quoted_lines(files).iter().any(|line| line.contains("+fn broken(")), "the diff must be quoted: {lesson}");
        assert!(quoted_lines(&lesson).iter().any(|line| line.contains("error[E0425]")), "the build log stays: {lesson}");
    }

    /// A provider failure says nothing about the attempt's work, so its files are not a lesson.
    #[test]
    fn lesson_provider_unavailable_gets_no_files() {
        let previous = json!({"class": "provider_unavailable", "data": {}, "handoff": {"files": [{"path": "web/x.test.ts", "status": "A", "bytes": 10}], "diff": "+x"}});
        let lesson = previous_attempt_block(&previous).unwrap();
        assert!(!lesson.contains("web/x.test.ts") && !lesson.contains("Files of the previous attempt"), "{lesson}");
    }
}
