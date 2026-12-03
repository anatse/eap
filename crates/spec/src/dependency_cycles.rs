//! Cycles in the dependencies the lines of a change declare (REQ-ENC-002).
//!
//! One reading for every place that must refuse a cycle: the proposal check and the adoption of a change read the same
//! clause (`common::task_dependencies`) and find the same groups, so what a proposal passes is what adoption can turn
//! into edges. A dependency on a number that is no line of the change is not an edge here: it is another problem, named
//! where the proposal is written.

use crate::ChangeTask;
use std::collections::{BTreeMap, BTreeSet};

/// The groups of lines that depend on each other, directly or through others, as sorted line numbers; the groups are
/// sorted too. A line that depends on itself is a group of one. Lines without a number take no part.
pub fn declared_dependency_cycles(tasks: &[ChangeTask]) -> Vec<Vec<String>> {
    let numbers: BTreeSet<&str> = tasks.iter().filter_map(|task| task.number.as_deref()).collect();
    let mut edges: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for task in tasks {
        let Some(number) = task.number.as_deref() else { continue };
        for dependency in common::task_dependencies::declared_task_dependencies(&task.text) {
            if let Some(known) = numbers.get(dependency.as_str()) {
                edges.entry(number).or_default().push(known);
            }
        }
    }
    strongly_connected_cycles(&numbers, &edges)
}

/// Tarjan's algorithm; a component with two lines or more, or one line with an edge to itself, is a cycle.
fn strongly_connected_cycles<'a>(nodes: &BTreeSet<&'a str>, edges: &BTreeMap<&'a str, Vec<&'a str>>) -> Vec<Vec<String>> {
    struct State<'a, 'b> {
        edges: &'b BTreeMap<&'a str, Vec<&'a str>>,
        index: BTreeMap<&'a str, usize>,
        low: BTreeMap<&'a str, usize>,
        stack: Vec<&'a str>,
        on_stack: BTreeSet<&'a str>,
        cycles: Vec<Vec<String>>,
    }
    fn visit<'a>(state: &mut State<'a, '_>, node: &'a str) {
        let at = state.index.len();
        state.index.insert(node, at);
        state.low.insert(node, at);
        state.stack.push(node);
        state.on_stack.insert(node);
        let successors: Vec<&'a str> = state.edges.get(node).cloned().unwrap_or_default();
        for next in successors.iter().copied() {
            if !state.index.contains_key(next) {
                visit(state, next);
                let low = state.low[node].min(state.low[next]);
                state.low.insert(node, low);
            } else if state.on_stack.contains(next) {
                let low = state.low[node].min(state.index[next]);
                state.low.insert(node, low);
            }
        }
        if state.low[node] == state.index[node] {
            let mut component = Vec::new();
            while let Some(member) = state.stack.pop() {
                state.on_stack.remove(member);
                component.push(member.to_owned());
                if member == node {
                    break;
                }
            }
            if component.len() > 1 || successors.contains(&node) {
                component.sort();
                state.cycles.push(component);
            }
        }
    }
    let mut state = State { edges, index: BTreeMap::new(), low: BTreeMap::new(), stack: Vec::new(), on_stack: BTreeSet::new(), cycles: Vec::new() };
    for node in nodes {
        if !state.index.contains_key(node) {
            visit(&mut state, node);
        }
    }
    state.cycles.sort();
    state.cycles
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(spec: &[(&str, &str)]) -> Vec<ChangeTask> {
        spec.iter()
            .map(|(number, after)| {
                let text = if after.is_empty() { "Do it (Sonnet; REQ-X-001)".to_owned() } else { format!("Do it (Sonnet; зависит от {after}; REQ-X-001)") };
                ChangeTask::new(None, Some((*number).to_owned()), text, false, None)
            })
            .collect()
    }

    #[test]
    fn a_graph_without_a_cycle_has_none() {
        assert!(declared_dependency_cycles(&lines(&[("1.1", ""), ("1.2", "1.1"), ("2.1", "1.1, 1.2")])).is_empty());
    }

    #[test]
    fn two_lines_that_wait_for_each_other_are_one_cycle() {
        assert_eq!(declared_dependency_cycles(&lines(&[("1.1", "2.1"), ("2.1", "1.1")])), vec![vec!["1.1".to_owned(), "2.1".to_owned()]]);
    }

    #[test]
    fn a_line_that_waits_for_itself_is_a_cycle_of_one() {
        assert_eq!(declared_dependency_cycles(&lines(&[("1.1", "1.1")])), vec![vec!["1.1".to_owned()]]);
    }

    #[test]
    fn a_long_cycle_names_every_member_and_not_the_lines_that_only_wait_for_it() {
        let found = declared_dependency_cycles(&lines(&[("1.1", "1.3"), ("1.2", "1.1"), ("1.3", "1.2"), ("2.1", "1.3")]));
        assert_eq!(found, vec![vec!["1.1".to_owned(), "1.2".to_owned(), "1.3".to_owned()]]);
    }

    #[test]
    fn separate_cycles_are_reported_apart() {
        let found = declared_dependency_cycles(&lines(&[("1.1", "1.2"), ("1.2", "1.1"), ("2.1", "2.2"), ("2.2", "2.1")]));
        assert_eq!(found, vec![vec!["1.1".to_owned(), "1.2".to_owned()], vec!["2.1".to_owned(), "2.2".to_owned()]]);
    }

    #[test]
    fn a_dependency_on_a_number_that_is_no_line_of_the_change_is_no_edge() {
        assert!(declared_dependency_cycles(&lines(&[("1.1", "9.9"), ("1.2", "1.1")])).is_empty());
    }
}
