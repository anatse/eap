//! The dependencies a task of a change declares in its own text.
//!
//! One reading, shared: the proposal validator checks it when a proposal is written and adoption turns it into
//! edges between the adopted tasks, so the two cannot drift apart.

/// The numbers (`3.1`) of the tasks this task depends on: those in the clause that follows `зависит от` or
/// `depends on`, up to the first `;`, `)` or code span. A number after a code span names a task of another change
/// (`depends on `other-change` 2.1`) and is not read as a task of this one.
pub fn declared_task_dependencies(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    // `to_lowercase` can change byte lengths, so the clause is cut from the lowercased text itself.
    let Some(clause) = ["зависит от", "depends on"].iter().find_map(|marker| lower.find(marker).map(|at| &lower[at + marker.len()..])) else {
        return Vec::new();
    };
    let clause = clause.split(';').next().unwrap_or(clause);
    let clause = clause.split('`').next().unwrap_or(clause);
    let clause = clause.split(')').next().unwrap_or(clause);
    task_numbers(clause)
}

/// Every `N.M` in the text, as a whole word: `1.1`, not the `1.1` inside `v1.1.2` or the `0.1` of `2.0.1`.
pub fn task_numbers(text: &str) -> Vec<String> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let digits_end = |from: usize| { let mut at = from; while at < chars.len() && chars[at].1.is_ascii_digit() { at += 1; } at };
    let mut numbers = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let before_is_word = at > 0 && (word(chars[at - 1].1) || (chars[at - 1].1 == '.' && at > 1 && chars[at - 2].1.is_ascii_digit()));
        if !chars[at].1.is_ascii_digit() || before_is_word {
            at += 1;
            continue;
        }
        let first_end = digits_end(at);
        if first_end + 1 < chars.len() && chars[first_end].1 == '.' && chars[first_end + 1].1.is_ascii_digit() {
            let second_end = digits_end(first_end + 1);
            let after_is_word = second_end < chars.len() && (word(chars[second_end].1) || (chars[second_end].1 == '.' && second_end + 1 < chars.len() && chars[second_end + 1].1.is_ascii_digit()));
            if !after_is_word {
                let end = chars.get(second_end).map(|(i, _)| *i).unwrap_or(text.len());
                numbers.push(text[chars[at].0..end].to_owned());
            }
            at = second_end;
        } else {
            at = first_end;
        }
    }
    numbers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_names_the_tasks_it_depends_on_in_its_clause_and_nowhere_else() {
        let text = "Add the thing (Sonnet; зависит от 1.1, 2.3 и `other-change` 4.1; REQ-A-001; доказательство: 5.5 тестов)";
        assert_eq!(declared_task_dependencies(text), vec!["1.1", "2.3"], "after the code span the numbers are another change's");
        assert_eq!(declared_task_dependencies("Do it (depends on 3.2; version 7.1 of the tool)"), vec!["3.2"], "the clause ends at the semicolon");
        assert_eq!(declared_task_dependencies("Do it (Opus → Sonnet; зависит от 1.2)"), vec!["1.2"]);
        assert!(declared_task_dependencies("Do it with 1.1 tests and 2.2 files").is_empty(), "a number outside the clause is not a dependency");
        assert!(declared_task_dependencies("Do it (зависит от design.md)").is_empty(), "no number, no dependency");
        assert_eq!(declared_task_dependencies("ЗАВИСИТ ОТ 3.1"), vec!["3.1"], "the marker is read in any case");
    }

    #[test]
    fn a_number_is_a_whole_word() {
        assert_eq!(task_numbers("зависит от 1.1–1.4 и v2.0.1 и 10.12"), vec!["1.1", "1.4", "10.12"], "a range gives its ends; a version is not a task");
        assert!(task_numbers("a1.1 1.1b 1.1.2").is_empty());
    }
}
